use std::{
    fs, io,
    os::windows::ffi::OsStrExt,
    path::{Component, Path, Prefix},
};

/// 原生 Win32 文件接口不具备 std::fs 的长路径转换；只转换调用参数，不改变持久化身份。
pub(super) fn encode_file_path(path: &Path) -> io::Result<Vec<u16>> {
    let invalid = || {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "原生文件接口需要有效磁盘绝对路径",
        )
    };
    if !path.is_absolute()
        || path.to_str().is_none_or(|text| text.contains('\0'))
        || path.components().any(|component| {
            matches!(component, Component::ParentDir | Component::CurDir)
                || matches!(component, Component::Prefix(prefix) if !matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
        })
    {
        return Err(invalid());
    }
    let file_name = path.file_name().ok_or_else(invalid)?;
    // 目标可能尚不存在，只解析已存在的父目录；保留最终文件名的大小写和 Unicode。
    let native = fs::canonicalize(path.parent().ok_or_else(invalid)?)?.join(file_name);
    if !matches!(native.components().next(), Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::VerbatimDisk(_)))
    {
        return Err(invalid());
    }
    let mut path_array = native.as_os_str().encode_wide().collect::<Vec<_>>();
    if path_array.len() >= 32_767 {
        return Err(invalid());
    }
    path_array.push(0);
    Ok(path_array)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{ffi::OsString, os::windows::ffi::OsStringExt};
    use uuid::Uuid;

    #[test]
    fn windows_native_path_encoding_preserves_unicode_and_case_without_changing_the_source_path() {
        let root = std::env::temp_dir().join(format!("agent-dock-native-path-{}", Uuid::new_v4()));
        let parent = root.join("父目录-CaSe");
        fs::create_dir_all(&parent).unwrap();
        let source = parent.join("MiXeD-文件.json");
        let encoded = encode_file_path(&source).unwrap();
        assert_eq!(encoded.last(), Some(&0));
        let converted =
            std::path::PathBuf::from(OsString::from_wide(&encoded[..encoded.len() - 1]));
        assert_eq!(
            converted,
            fs::canonicalize(&parent).unwrap().join("MiXeD-文件.json")
        );
        assert!(!source.exists());
        assert_eq!(source.file_name().unwrap(), "MiXeD-文件.json");
        assert_eq!(encode_file_path(&converted).unwrap(), encoded);
        fs::remove_dir(&parent).unwrap();
        fs::remove_dir(&root).unwrap();
    }

    #[test]
    fn windows_native_path_encoding_rejects_relative_device_nul_missing_parent_and_oversized_inputs()
     {
        for path in [
            "relative.json",
            r"C:relative.json",
            r"\\server\share\config.json",
            r"\\?\UNC\server\share\config.json",
            r"\\.\C:\config.json",
            r"C:\parent\..\config.json",
            "C:\\config\0.json",
            r"C:\",
        ] {
            assert_eq!(
                encode_file_path(Path::new(path)).unwrap_err().kind(),
                io::ErrorKind::InvalidInput
            );
        }
        let missing = std::env::temp_dir()
            .join(format!("agent-dock-missing-{}", Uuid::new_v4()))
            .join("config.json");
        assert_eq!(
            encode_file_path(&missing).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        let oversized = std::env::temp_dir().join("a".repeat(32_767));
        assert_eq!(
            encode_file_path(&oversized).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
    }
}
