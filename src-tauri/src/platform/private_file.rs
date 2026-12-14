use std::{fs::File, io, path::Path};

#[cfg(unix)]
pub fn create(path: &Path) -> io::Result<File> {
    use std::{fs::OpenOptions, os::unix::fs::OpenOptionsExt};
    OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

#[cfg(unix)]
pub fn verify(file: &File) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    if file.metadata()?.permissions().mode() & 0o777 != 0o600 {
        return Err(io::Error::other("临时文件权限已变化"));
    }
    Ok(())
}

#[cfg(windows)]
mod windows {
    use super::*;
    use std::{
        ffi::c_void,
        os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
        ptr,
    };
    use windows_sys::Win32::{
        Foundation::{
            ERROR_ALREADY_EXISTS, GENERIC_READ, GENERIC_WRITE, GetLastError, INVALID_HANDLE_VALUE,
            LocalFree, SetLastError,
        },
        Security::{
            Authorization::{
                ConvertSecurityDescriptorToStringSecurityDescriptorW, ConvertSidToStringSidW,
                ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo,
                SDDL_REVISION_1, SE_FILE_OBJECT, SE_KERNEL_OBJECT, SE_OBJECT_TYPE,
            },
            DACL_SECURITY_INFORMATION, GetTokenInformation, SECURITY_ATTRIBUTES, TOKEN_QUERY,
            TOKEN_USER, TokenUser,
        },
        Storage::FileSystem::{CREATE_NEW, CreateFileW, FILE_ATTRIBUTE_NORMAL},
        System::Threading::{CreateMutexW, GetCurrentProcess, MUTEX_ALL_ACCESS, OpenProcessToken},
    };

    struct LocalMemory(*mut c_void);
    impl Drop for LocalMemory {
        fn drop(&mut self) {
            unsafe {
                LocalFree(self.0);
            }
        }
    }

    fn wide_string(pointer: *const u16) -> String {
        let mut length = 0;
        // 指针来自 Windows 的以零结尾字符串分配，调用期间由 LocalMemory 保持存活。
        unsafe {
            while *pointer.add(length) != 0 {
                length += 1;
            }
            String::from_utf16_lossy(std::slice::from_raw_parts(pointer, length))
        }
    }

    fn private_dacl(object_type: SE_OBJECT_TYPE) -> io::Result<String> {
        let mut raw_token = ptr::null_mut();
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw_token) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let token = unsafe { OwnedHandle::from_raw_handle(raw_token) };
        let mut length = 0;
        unsafe {
            GetTokenInformation(
                token.as_raw_handle(),
                TokenUser,
                ptr::null_mut(),
                0,
                &mut length,
            );
        }
        if length < std::mem::size_of::<TOKEN_USER>() as u32 || length > 65536 {
            return Err(io::Error::other("无法读取当前用户身份"));
        }
        // TOKEN_USER 含指针，使用足够对齐的缓冲区，不把 Vec<u8> 强转成结构体引用。
        let mut buffer = vec![0usize; (length as usize).div_ceil(std::mem::size_of::<usize>())];
        if unsafe {
            GetTokenInformation(
                token.as_raw_handle(),
                TokenUser,
                buffer.as_mut_ptr().cast(),
                length,
                &mut length,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        let user = unsafe { &*buffer.as_ptr().cast::<TOKEN_USER>() };
        let mut sid = ptr::null_mut();
        if unsafe { ConvertSidToStringSidW(user.User.Sid, &mut sid) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let _sid_memory = LocalMemory(sid.cast());
        // 内核对象会将文件 FA 掩码规范为自身权限，创建和核验使用确切的对象权限。
        let access = if object_type == SE_KERNEL_OBJECT {
            format!("0x{MUTEX_ALL_ACCESS:x}")
        } else {
            "FA".into()
        };
        Ok(format!(
            "D:P(A;;{access};;;SY)(A;;{access};;;{})",
            wide_string(sid)
        ))
    }

    fn with_private_security<T>(
        object_type: SE_OBJECT_TYPE,
        action: impl FnOnce(&SECURITY_ATTRIBUTES) -> io::Result<T>,
    ) -> io::Result<T> {
        let descriptor_text: Vec<u16> = private_dacl(object_type)?
            .encode_utf16()
            .chain(Some(0))
            .collect();
        let mut descriptor = ptr::null_mut();
        if unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                descriptor_text.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                ptr::null_mut(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        let _descriptor_memory = LocalMemory(descriptor);
        let attributes = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor,
            bInheritHandle: 0,
        };
        action(&attributes)
    }

    pub fn create(path: &Path) -> io::Result<File> {
        let path_array = super::super::windows_path::encode_file_path(path)?;
        with_private_security(SE_FILE_OBJECT, |attributes| {
            let handle = unsafe {
                CreateFileW(
                    path_array.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    0,
                    attributes,
                    CREATE_NEW,
                    FILE_ATTRIBUTE_NORMAL,
                    ptr::null_mut(),
                )
            };
            if handle == INVALID_HANDLE_VALUE {
                return Err(io::Error::last_os_error());
            }
            Ok(unsafe { File::from_raw_handle(handle) })
        })
    }

    pub fn verify(file: &File) -> io::Result<()> {
        verify_handle(file.as_raw_handle(), SE_FILE_OBJECT)
    }

    fn verify_handle(handle: *mut c_void, object_type: SE_OBJECT_TYPE) -> io::Result<()> {
        let mut descriptor = ptr::null_mut();
        let error = unsafe {
            GetSecurityInfo(
                handle,
                object_type,
                DACL_SECURITY_INFORMATION,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                &mut descriptor,
            )
        };
        if error != 0 {
            return Err(io::Error::from_raw_os_error(error as i32));
        }
        let _descriptor_memory = LocalMemory(descriptor);
        let mut text = ptr::null_mut();
        if unsafe {
            ConvertSecurityDescriptorToStringSecurityDescriptorW(
                descriptor,
                SDDL_REVISION_1,
                DACL_SECURITY_INFORMATION,
                &mut text,
                ptr::null_mut(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        let _text_memory = LocalMemory(text.cast());
        if wide_string(text) != private_dacl(object_type)? {
            return Err(io::Error::other("临时文件访问控制已变化"));
        }
        Ok(())
    }
    /// 以命名内核对象的唯一创建/最后句柄关闭作为跨线程、跨进程租约。
    /// 不取得线程 mutex 所有权，避免同线程递归或跨线程 Drop 破坏互斥。
    pub(crate) fn create_target_mutex(name: &[u16]) -> io::Result<OwnedHandle> {
        with_private_security(SE_KERNEL_OBJECT, |attributes| {
            // 在成功创建新对象时也能确定读取到的不是先前调用遗留的错误码。
            unsafe {
                SetLastError(0);
            }
            let raw = unsafe { CreateMutexW(attributes, 0, name.as_ptr()) };
            let error = unsafe { GetLastError() };
            if raw.is_null() {
                return Err(io::Error::from_raw_os_error(error as i32));
            }
            let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
            if error == ERROR_ALREADY_EXISTS {
                return Err(io::Error::from(io::ErrorKind::WouldBlock));
            }
            verify_handle(handle.as_raw_handle(), SE_KERNEL_OBJECT)?;
            Ok(handle)
        })
    }
}

#[cfg(windows)]
pub(super) use windows::create_target_mutex;
#[cfg(windows)]
pub use windows::{create, verify};

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, io::Write};
    use uuid::Uuid;

    #[test]
    fn private_access_is_set_on_empty_file_before_any_bytes_are_written() {
        let directory = std::env::temp_dir().join(format!("agent-dock-private-{}", Uuid::new_v4()));
        fs::create_dir(&directory).unwrap();
        let path = directory.join("fixture");
        let mut file = create(&path).unwrap();
        assert_eq!(file.metadata().unwrap().len(), 0);
        verify(&file).expect("创建时即具有私有权限");
        file.write_all(b"fixture-content").unwrap();
        file.sync_all().unwrap();
        drop(file);
        assert!(create(&path).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"fixture-content");
        fs::remove_file(path).unwrap();
        fs::remove_dir(directory).unwrap();
    }
}
