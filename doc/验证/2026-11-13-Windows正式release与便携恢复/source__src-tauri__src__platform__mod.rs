pub mod backup;
pub mod cli;
pub(crate) mod cli_artifact;
pub mod credential;
pub mod database_recovery;
pub mod filesystem;
pub mod hermes;
pub mod lock;
pub(crate) mod native_skills;
pub(crate) mod network;
pub(crate) mod portable_resource_backup;
pub(crate) mod portable_resource_publish;
pub(crate) mod portable_resource_stage;
mod private_file;
pub(crate) mod sessions;
pub mod skill_archive;
pub mod skill_recovery;
pub mod skills;
pub(crate) mod snapshot_resources;
#[cfg(any(windows, target_os = "linux"))]
pub(crate) mod startup;
pub(crate) mod sync_archive;
pub mod tool_paths;
#[cfg(windows)]
mod windows_path;
pub mod wsl;

use crate::domain::{AppPathsView, CommandError, ErrorCode};
use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug)]
pub struct AppPaths {
    pub executable_dir: PathBuf,
    pub config_dir: PathBuf,
    pub webview_dir: PathBuf,
    pub database_path: PathBuf,
    pub backup_dir: PathBuf,
    pub database_backup_dir: PathBuf,
    pub live_backup_dir: PathBuf,
    pub encrypted_backup_dir: PathBuf,
    pub recovery_dir: PathBuf,
    pub database_recovery_stage_dir: PathBuf,
    pub database_recovery_quarantine_dir: PathBuf,
    pub lock_dir: PathBuf,
    pub log_dir: PathBuf,
    pub skills_dir: PathBuf,
    pub sessions_dir: PathBuf,
    pub sync_dir: PathBuf,
    pub sync_archive_dir: PathBuf,
}

impl AppPaths {
    pub fn encrypted_backup_path(&self, backup_id: uuid::Uuid) -> PathBuf {
        self.encrypted_backup_dir.join(format!("{backup_id}.adbk"))
    }

    pub fn open_directory(
        &self,
        directory: &crate::domain::AppDirectory,
    ) -> Result<(), CommandError> {
        let path = match directory {
            crate::domain::AppDirectory::Config => &self.config_dir,
            crate::domain::AppDirectory::Backups => &self.backup_dir,
            crate::domain::AppDirectory::Logs => &self.log_dir,
            crate::domain::AppDirectory::Skills => &self.skills_dir,
            crate::domain::AppDirectory::Sessions => &self.sessions_dir,
        };
        tauri_plugin_opener::open_path(path, None::<&str>).map_err(|_| {
            CommandError::new(
                ErrorCode::PermissionDenied,
                "无法通过系统文件管理器打开固定目录",
            )
        })
    }
    pub fn from_current_executable() -> Result<Self, CommandError> {
        #[cfg(windows)]
        if std::env::var_os("WEBVIEW2_USER_DATA_FOLDER").is_some() {
            return Err(CommandError::invalid(
                "检测到 WEBVIEW2_USER_DATA_FOLDER 覆盖，请移除该环境变量后重试。Agent Dock 仅使用程序旁的 config/webview。",
            ));
        }
        let executable =
            std::env::current_exe().map_err(|_| CommandError::internal("无法定位程序目录"))?;
        let root = executable
            .parent()
            .ok_or_else(|| CommandError::internal("程序目录无效"))?
            .to_path_buf();
        Self::from_root(root)
    }

    pub fn from_root(root: PathBuf) -> Result<Self, CommandError> {
        #[cfg(target_os = "linux")]
        if root.to_str().is_none() {
            // Wry 会将 Linux 数据目录有损转换为 UTF-8，不能让缓存落到另一个路径。
            return Err(CommandError::new(
                ErrorCode::PathConflict,
                "Linux 程序目录必须是有效 UTF-8 路径，请移动程序后重试。",
            ));
        }
        let config = root.join("config");
        let paths = Self {
            executable_dir: root,
            webview_dir: config.join("webview"),
            database_path: config.join("config.db"),
            backup_dir: config.join("backups"),
            database_backup_dir: config.join("backups/database"),
            live_backup_dir: config.join("backups/live-first-write"),
            encrypted_backup_dir: config.join("backups/encrypted"),
            recovery_dir: config.join("recovery"),
            database_recovery_stage_dir: config.join("recovery/stage"),
            database_recovery_quarantine_dir: config.join("recovery/quarantine"),
            lock_dir: config.join("locks"),
            log_dir: config.join("logs"),
            skills_dir: config.join("skills"),
            sessions_dir: config.join("sessions"),
            sync_dir: config.join("sync"),
            sync_archive_dir: config.join("sync/outgoing"),
            config_dir: config,
        };
        for path in [
            &paths.config_dir,
            &paths.webview_dir,
            &paths.backup_dir,
            &paths.database_backup_dir,
            &paths.live_backup_dir,
            &paths.encrypted_backup_dir,
            &paths.recovery_dir,
            &paths.database_recovery_stage_dir,
            &paths.database_recovery_quarantine_dir,
            &paths.lock_dir,
            &paths.log_dir,
            &paths.skills_dir,
            &paths.sessions_dir,
            &paths.sync_dir,
            &paths.sync_archive_dir,
        ] {
            if path.symlink_metadata().is_ok_and(|metadata| {
                #[cfg(windows)]
                {
                    use std::os::windows::fs::MetadataExt;
                    // Junction 等重解析点也可能把固定缓存移到 config 之外。
                    metadata.file_attributes()
                        & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
                        != 0
                }
                #[cfg(not(windows))]
                metadata.file_type().is_symlink()
            }) {
                return Err(CommandError::new(
                    ErrorCode::PathConflict,
                    "固定数据目录不能是符号链接或重解析点，请检查程序旁的 config 目录",
                ));
            }
            fs::create_dir_all(path).map_err(|_| {
                CommandError::new(
                    ErrorCode::PermissionDenied,
                    "程序目录不可写，请移动程序后重试",
                )
            })?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(path, fs::Permissions::from_mode(0o700)).map_err(|_| {
                    CommandError::new(ErrorCode::PermissionDenied, "无法设置数据目录的私有权限")
                })?;
            }
            ensure_directory_writable(path)?;
        }
        Ok(paths)
    }

    pub fn view(&self) -> AppPathsView {
        AppPathsView {
            config_dir: self.config_dir.display().to_string(),
            database_path: self.database_path.display().to_string(),
            backup_dir: self.backup_dir.display().to_string(),
            log_dir: self.log_dir.display().to_string(),
            skills_dir: self.skills_dir.display().to_string(),
            sessions_dir: self.sessions_dir.display().to_string(),
        }
    }
}

/// 目录已存在时，`create_dir_all` 不会验证后续写入权限；启动阶段用一次临时文件写入和同步确认固定目录可写。
fn ensure_directory_writable(path: &Path) -> Result<(), CommandError> {
    let probe_path = path.join(format!(".agent-dock-write-probe-{}", uuid::Uuid::new_v4()));
    let result = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&probe_path)
            .map_err(|_| {
                CommandError::new(
                    ErrorCode::PermissionDenied,
                    "程序目录不可写，请移动程序后重试",
                )
            })?;
        file.write_all(b"probe")
            .and_then(|_| file.sync_all())
            .map_err(|_| {
                CommandError::new(
                    ErrorCode::PermissionDenied,
                    "程序目录不可写，请移动程序后重试",
                )
            })?;
        Ok::<(), CommandError>(())
    })();
    let remove_result = fs::remove_file(&probe_path);
    result?;
    remove_result
        .map_err(|_| CommandError::new(ErrorCode::PermissionDenied, "无法清理数据目录写入探针"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn non_utf8_linux_root_is_rejected_before_creating_any_directory() {
        use std::{ffi::OsString, os::unix::ffi::OsStringExt};

        let root = std::env::temp_dir()
            .join(format!("agent-dock-webview-{}", uuid::Uuid::new_v4()))
            .join(OsString::from_vec(vec![b'p', 0xff]));
        let error = AppPaths::from_root(root.clone()).expect_err("拒绝有损路径转换");
        assert!(matches!(error.code, ErrorCode::PathConflict));
        assert!(!root.exists());
        assert!(!root.parent().expect("测试目录父路径").exists());
    }

    #[test]
    fn webview_directory_is_fixed_and_reopening_preserves_existing_cache() {
        let root =
            std::env::temp_dir().join(format!("agent-dock-webview-{}", uuid::Uuid::new_v4()));
        let paths = AppPaths::from_root(root.clone()).expect("创建固定目录");
        assert_eq!(paths.webview_dir, root.join("config/webview"));
        assert!(paths.webview_dir.is_dir());
        let cache_path = paths.webview_dir.join("existing-cache");
        fs::write(&cache_path, b"keep").expect("写入已有缓存");
        let reopened = AppPaths::from_root(root.clone()).expect("重复创建固定目录");
        assert_eq!(reopened.webview_dir, paths.webview_dir);
        assert_eq!(fs::read(cache_path).expect("读取已有缓存"), b"keep");
        fs::remove_dir_all(root).expect("清理测试目录");
    }

    #[test]
    fn webview_file_conflict_is_rejected_without_replacing_the_file() {
        let root =
            std::env::temp_dir().join(format!("agent-dock-webview-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(root.join("config")).expect("创建测试目录");
        let cache_path = root.join("config/webview");
        fs::write(&cache_path, b"keep").expect("创建冲突文件");
        assert!(AppPaths::from_root(root.clone()).is_err());
        assert_eq!(fs::read(cache_path).expect("读取冲突文件"), b"keep");
        assert!(!root.join("config/config.db").exists());
        fs::remove_dir_all(root).expect("清理测试目录");
    }

    #[cfg(unix)]
    #[test]
    fn webview_symlink_conflict_preserves_the_external_directory() {
        let root =
            std::env::temp_dir().join(format!("agent-dock-webview-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(root.join("config")).expect("创建测试目录");
        let external = root.join("external");
        fs::create_dir(&external).expect("创建外部目录");
        fs::write(external.join("keep"), b"keep").expect("写入外部文件");
        std::os::unix::fs::symlink(&external, root.join("config/webview")).expect("创建目录链接");
        let error = AppPaths::from_root(root.clone()).expect_err("应拒绝链接");
        assert!(matches!(error.code, ErrorCode::PathConflict));
        assert_eq!(
            fs::read(external.join("keep")).expect("读取外部文件"),
            b"keep"
        );
        fs::remove_dir_all(root).expect("清理测试目录");
    }

    #[test]
    fn writable_probe_is_removed_after_success() {
        let root =
            std::env::temp_dir().join(format!("agent-dock-path-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&root).expect("创建测试目录");
        ensure_directory_writable(&root).expect("验证测试目录可写");
        let probe_count = fs::read_dir(&root)
            .expect("读取测试目录")
            .filter_map(Result::ok)
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".agent-dock-write-probe-")
            })
            .count();
        assert_eq!(probe_count, 0);
        fs::remove_dir_all(root).expect("清理测试目录");
    }
}
