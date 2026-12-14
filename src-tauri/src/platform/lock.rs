#[cfg(windows)]
mod windows;
use crate::domain::{CommandError, ErrorCode};
use std::{
    fs::{File, OpenOptions},
    path::Path,
};

/// File::try_lock 使用操作系统锁；句柄销毁后由系统释放，不依赖 PID 文件。
pub struct InstanceLock {
    _file: File,
}

impl InstanceLock {
    pub fn acquire(path: &Path) -> Result<Self, CommandError> {
        if path
            .symlink_metadata()
            .is_ok_and(|metadata| metadata.file_type().is_symlink())
        {
            return Err(CommandError::new(
                ErrorCode::PathConflict,
                "锁文件不能是符号链接",
            ));
        }
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.share_mode(0);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(path).map_err(|error| {
            #[cfg(windows)]
            if error.raw_os_error() == Some(32) || error.raw_os_error() == Some(33) {
                return CommandError::new(
                    ErrorCode::LockBusy,
                    "此配置目录已被其他 Agent Dock 实例占用",
                );
            }
            let _ = error;
            CommandError::new(
                ErrorCode::PermissionDenied,
                "无法创建实例锁，请将程序移动到可写目录",
            )
        })?;
        file.try_lock().map_err(|_| {
            CommandError::new(
                ErrorCode::LockBusy,
                "此配置目录已被其他 Agent Dock 实例占用",
            )
        })?;
        Ok(Self { _file: file })
    }
}

/// 针对规范化目标文件的跨进程锁。句柄必须由调用方持有到 pending
/// 状态和数据库结果登记完成，不能用超时或 PID 推断锁已失效。
pub struct TargetLock {
    _file: File,
    #[cfg(windows)]
    _shared: std::os::windows::io::OwnedHandle,
    normalized_target_path: String,
}

impl TargetLock {
    /// 仅供固定 Skills 根内的受管发布使用；调用方同时持有实例锁和整棵 Skill 根锁。
    pub(super) fn acquire_managed_resource(
        lock_dir: &Path,
        skills_root: &Path,
        relative_path: &str,
    ) -> Result<Self, CommandError> {
        crate::domain::portable_snapshot::validate_relative_path(relative_path)?;
        let root = skills_root
            .canonicalize()
            .map_err(|_| CommandError::new(ErrorCode::PathConflict, "无法核实受管资源根目录"))?;
        #[cfg(windows)]
        windows::require_local_fixed_volume(&root)?;
        let path = root.join(relative_path);
        let text = path
            .to_str()
            .ok_or_else(|| CommandError::invalid("受管资源路径编码无效"))?;
        #[cfg(windows)]
        let normalized = text.to_lowercase();
        #[cfg(not(windows))]
        let normalized = text.to_owned();
        Self::acquire_normalized(lock_dir, normalized)
    }

    pub fn acquire(lock_dir: &Path, normalized_target_path: &str) -> Result<Self, CommandError> {
        if normalized_target_path.is_empty()
            || normalized_target_path.len() > 32_768
            || normalized_target_path.chars().any(char::is_control)
            || !Path::new(normalized_target_path).is_absolute()
        {
            return Err(CommandError::invalid("目标锁路径必须是规范化绝对路径"));
        }
        let normalized_target_path = normalize_target_path(Path::new(normalized_target_path))?;
        Self::acquire_normalized(lock_dir, normalized_target_path)
    }

    // 只由已登记的内部归档恢复调用；原文件和同操作暂存项仍由恢复层逐份核验。
    pub(super) fn acquire_for_recovery(
        lock_dir: &Path,
        target_path: &Path,
    ) -> Result<Self, CommandError> {
        Self::acquire_normalized(
            lock_dir,
            normalize_target_path_with_links(target_path, true)?,
        )
    }

    fn acquire_normalized(
        lock_dir: &Path,
        normalized_target_path: String,
    ) -> Result<Self, CommandError> {
        #[cfg(windows)]
        let shared = windows::acquire_shared(&normalized_target_path)?;
        if lock_dir
            .symlink_metadata()
            .is_ok_and(|metadata| metadata.file_type().is_symlink())
        {
            return Err(CommandError::new(
                ErrorCode::PathConflict,
                "目标锁目录不能是符号链接",
            ));
        }
        let lock_path = lock_dir.join(format!(
            "{}.lock",
            crate::platform::filesystem::sha256_bytes(normalized_target_path.as_bytes())
        ));
        if lock_path
            .symlink_metadata()
            .is_ok_and(|metadata| metadata.file_type().is_symlink())
        {
            return Err(CommandError::new(
                ErrorCode::PathConflict,
                "目标锁文件不能是符号链接",
            ));
        }
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.share_mode(0);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        // 锁目录的全部父路径也必须是真实目录，不能通过 junction 指向其他锁域。
        crate::platform::filesystem::normalized_existing_file_path(&lock_path)?;
        let file = options.open(&lock_path).map_err(|error| {
            #[cfg(windows)]
            if matches!(error.raw_os_error(), Some(32 | 33)) {
                return CommandError::new(
                    ErrorCode::LockBusy,
                    "目标文件正在由其他 Agent Dock 实例发布",
                );
            }
            let _ = error;
            CommandError::new(ErrorCode::PermissionDenied, "无法创建目标锁")
        })?;
        file.try_lock().map_err(|_| {
            CommandError::new(
                ErrorCode::LockBusy,
                "目标文件正在由其他 Agent Dock 实例发布",
            )
        })?;
        Ok(Self {
            _file: file,
            #[cfg(windows)]
            _shared: shared,
            normalized_target_path,
        })
    }

    pub fn acquire_for_path(lock_dir: &Path, target_path: &Path) -> Result<Self, CommandError> {
        let target_path = target_path
            .to_str()
            .ok_or_else(|| CommandError::invalid("目标文件路径必须为有效 Unicode"))?;
        Self::acquire(lock_dir, target_path)
    }

    pub(crate) fn verify_target(&self, target_path: &Path) -> Result<(), CommandError> {
        if self.normalized_target_path != normalize_target_path(target_path)? {
            return Err(CommandError::new(
                ErrorCode::PathConflict,
                "发布目标与已持有的目标锁不匹配",
            ));
        }
        Ok(())
    }
}

pub(crate) fn normalize_target_path(path: &Path) -> Result<String, CommandError> {
    normalize_target_path_with_links(path, false)
}

fn normalize_target_path_with_links(
    path: &Path,
    allow_hard_link: bool,
) -> Result<String, CommandError> {
    #[cfg(windows)]
    windows::require_local_fixed_volume(path)?;
    #[cfg(windows)]
    if !path
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| {
            name.to_lowercase() == name.to_ascii_lowercase()
                && name.to_uppercase() == name.to_ascii_uppercase()
        })
    {
        return Err(CommandError::new(
            ErrorCode::UnsupportedVersion,
            "尚未核实此目标文件名的 Unicode 大小写身份",
        ));
    }
    let normalized = crate::platform::filesystem::normalized_existing_file_path(path)?;
    let exists = match path.symlink_metadata() {
        Ok(_) => true,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(_) => {
            return Err(CommandError::new(
                ErrorCode::PermissionDenied,
                "无法核实目标文件状态",
            ));
        }
    };
    if exists {
        let _identity =
            crate::platform::filesystem::open_checked_file(path, allow_hard_link, false)?;
        // 解析已有文件本身，统一 Windows 8.3 短名等别名；普通文件身份/硬链接已核实。
        let canonical = path
            .canonicalize()
            .map_err(|_| CommandError::new(ErrorCode::PermissionDenied, "无法解析目标文件身份"))?;
        #[cfg(windows)]
        windows::require_local_fixed_volume(&canonical)?;
        #[cfg(windows)]
        if !canonical
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| {
                name.to_lowercase() == name.to_ascii_lowercase()
                    && name.to_uppercase() == name.to_ascii_uppercase()
            })
        {
            return Err(CommandError::new(
                ErrorCode::UnsupportedVersion,
                "尚未核实此目标文件名的 Unicode 大小写身份",
            ));
        }
        let text = canonical
            .to_str()
            .ok_or_else(|| CommandError::invalid("目标文件路径必须为有效 Unicode"))?;
        #[cfg(windows)]
        return Ok(text.to_lowercase());
        #[cfg(not(windows))]
        return Ok(text.to_owned());
    }
    Ok(normalized)
}

#[cfg(test)]
mod tests {
    use super::TargetLock;
    use std::fs;
    use uuid::Uuid;

    #[test]
    fn target_lock_is_stable_and_serializes_other_handles() {
        let root = std::env::temp_dir().join(format!("agent-dock-lock-{}", Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        let target = root.join("tool-config.json");
        let normalized = target.to_string_lossy().into_owned();
        let first = TargetLock::acquire(&root, &normalized).unwrap();
        let second = TargetLock::acquire(&root, &normalized);
        assert!(second.is_err());
        drop(first);
        assert!(TargetLock::acquire(&root, &normalized).is_ok());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn target_lock_rejects_non_normalized_or_symlink_paths() {
        let root = std::env::temp_dir().join(format!("agent-dock-lock-{}", Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        assert!(TargetLock::acquire(&root, "relative/file.json").is_err());
        #[cfg(unix)]
        {
            let target = root.join("target");
            std::os::unix::fs::symlink(&root, &target).unwrap();
            assert!(TargetLock::acquire(&target, &target.to_string_lossy()).is_err());
        }
        let _ = fs::remove_dir_all(&root);
    }
}
