use super::{
    AppPaths,
    filesystem::{self, FilePublishPlan},
    lock::TargetLock,
    private_file,
};
use crate::domain::{
    CommandError, ErrorCode,
    cli_artifact::{CliArtifact, CodexWindowsRelease},
};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use uuid::Uuid;

pub(crate) struct CliArtifactWorkspace {
    root: PathBuf,
    operation_id: Uuid,
    _budget_lock: Arc<TargetLock>,
}

impl CliArtifactWorkspace {
    pub fn open_existing(paths: &AppPaths, operation_id: Uuid) -> Result<Self, CommandError> {
        if operation_id.get_version_num() != 4 {
            return Err(CommandError::invalid("CLI候选准备操作需要UUID v4"));
        }
        let cli_root = paths.config_dir.join("cli");
        let root = cli_root.join("staging").join(operation_id.to_string());
        // 只读发现不能创建丢失的候选目录，也不因其他缓存占满预算而隐藏当前版本。
        if !filesystem::regular_file_exists(&root.join("codex.exe"))? {
            return Err(path_error());
        }
        let budget_lock =
            TargetLock::acquire_for_path(&paths.lock_dir, &cli_root.join("artifact-budget"))?;
        Ok(Self {
            root,
            operation_id,
            _budget_lock: Arc::new(budget_lock),
        })
    }

    pub fn open(
        paths: &AppPaths,
        operation_id: Uuid,
        artifact_list: &[CliArtifact],
    ) -> Result<Self, CommandError> {
        if operation_id.get_version_num() != 4 {
            return Err(CommandError::invalid("CLI载荷准备需要UUID v4"));
        }
        let cli_root = paths.config_dir.join("cli");
        create_directory(&cli_root)?;
        let budget_lock =
            TargetLock::acquire_for_path(&paths.lock_dir, &cli_root.join("artifact-budget"))?;
        let staging_root = cli_root.join("staging");
        create_directory(&staging_root)?;
        let root = staging_root.join(operation_id.to_string());
        let has_root = match fs::symlink_metadata(&root) {
            Ok(_) => true,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            Err(_) => return Err(path_error()),
        };
        if has_root {
            create_directory(&root)?;
        }
        let workspace = Self {
            root,
            operation_id,
            _budget_lock: Arc::new(budget_lock),
        };
        let mut additional_bytes = 0_u64;
        let mut additional_entries = if has_root { 0 } else { 1 };
        for artifact in artifact_list {
            if !has_root || !workspace.is_ready(artifact)? {
                let plan = if has_root {
                    Some(workspace.plan(artifact, operation_id)?)
                } else {
                    None
                };
                let existing_bytes = if let Some(plan) = plan
                    && filesystem::regular_file_exists(plan.temporary_path())?
                {
                    let file = filesystem::open_checked_file(plan.temporary_path(), false, false)?;
                    private_file::verify(&file).map_err(|_| path_error())?;
                    let size = file.metadata().map_err(|_| path_error())?.len();
                    if size > artifact.size {
                        return Err(path_error());
                    }
                    size
                } else {
                    additional_entries += 1;
                    0
                };
                additional_bytes = additional_bytes
                    .checked_add(artifact.size - existing_bytes)
                    .ok_or_else(path_error)?;
            }
        }
        check_budget(&staging_root, additional_bytes, additional_entries)?;
        create_directory(&workspace.root)?;
        Ok(workspace)
    }
    pub fn is_ready(&self, artifact: &CliArtifact) -> Result<bool, CommandError> {
        let path = self.root.join(artifact.kind.file_name());
        if !filesystem::regular_file_exists(&path)? {
            return Ok(false);
        }
        let file = filesystem::open_checked_file(&path, false, false)?;
        private_file::verify(&file).map_err(|_| path_error())?;
        if file.metadata().map_err(|_| path_error())?.len() != artifact.size
            || filesystem::sha256_file(&path)? != artifact.sha256
        {
            return Err(path_error());
        }
        Ok(true)
    }
    pub fn begin(
        &self,
        artifact: &CliArtifact,
        operation_id: Uuid,
    ) -> Result<CliArtifactWriter, CommandError> {
        if self.is_ready(artifact)? {
            return Err(CommandError::new(
                ErrorCode::AlreadyExists,
                "CLI载荷已完整发布，请直接复核复用",
            ));
        }
        let plan = self.plan(artifact, operation_id)?;
        let file = private_file::create(plan.temporary_path()).map_err(|_| path_error())?;
        private_file::verify(&file).map_err(|_| path_error())?;
        Ok(CliArtifactWriter {
            file: tokio::fs::File::from_std(file),
            plan,
            digest: Sha256::new(),
            received: 0,
            artifact: artifact.clone(),
            budget_lock: self._budget_lock.clone(),
        })
    }
    fn plan(
        &self,
        artifact: &CliArtifact,
        operation_id: Uuid,
    ) -> Result<FilePublishPlan, CommandError> {
        if operation_id != self.operation_id {
            return Err(CommandError::conflict("CLI载荷必须沿原操作恢复"));
        }
        FilePublishPlan::new(
            &self.root.join(artifact.kind.file_name()),
            None,
            &artifact.sha256,
            operation_id,
        )
    }
    pub async fn resume(
        &self,
        artifact: &CliArtifact,
        operation_id: Uuid,
    ) -> Result<CliArtifactWriter, CommandError> {
        let plan = self.plan(artifact, operation_id)?;
        if !filesystem::regular_file_exists(plan.temporary_path())? {
            return self.begin(artifact, operation_id);
        }
        if self.is_ready(artifact)? {
            return Err(CommandError::conflict("CLI载荷已发布，请复核复用"));
        }
        // Windows检查句柄禁止其他写入和删除，读取与后续追加共用同一文件位置。
        let file = filesystem::open_checked_file(plan.temporary_path(), false, true)?;
        private_file::verify(&file).map_err(|_| path_error())?;
        let size = file.metadata().map_err(|_| path_error())?.len();
        if size > artifact.size {
            return Err(path_error());
        }
        let mut file = tokio::fs::File::from_std(file);
        let mut digest = Sha256::new();
        let mut received = 0;
        // 续传future会被安装编排逐层持有，缓冲放堆上避免Windows默认线程栈溢出。
        let mut byte_array = vec![0_u8; 64 * 1024];
        loop {
            let count = file.read(&mut byte_array).await.map_err(|_| path_error())?;
            if count == 0 {
                break;
            }
            received += count as u64;
            if received > size {
                return Err(path_error());
            }
            digest.update(&byte_array[..count]);
        }
        if received != size {
            return Err(path_error());
        }
        Ok(CliArtifactWriter {
            file,
            plan,
            digest,
            received,
            artifact: artifact.clone(),
            budget_lock: self._budget_lock.clone(),
        })
    }

    pub fn protect_release(
        &self,
        release: &CodexWindowsRelease,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Result<CliReleaseLease, CommandError> {
        release.validate()?;
        let mut file_list = Vec::new();
        for artifact in &release.artifact_list {
            let mut file = filesystem::open_checked_file(
                &self.root.join(artifact.kind.file_name()),
                false,
                false,
            )?;
            private_file::verify(&file).map_err(|_| path_error())?;
            if file.metadata().map_err(|_| path_error())?.len() != artifact.size {
                return Err(path_error());
            }
            let mut digest = Sha256::new();
            let mut received = 0;
            let mut byte_array = [0_u8; 64 * 1024];
            loop {
                if cancel.is_cancelled() {
                    return Err(CommandError::new(ErrorCode::Cancelled, "CLI候选核实已取消"));
                }
                let count = file.read(&mut byte_array).map_err(|_| path_error())?;
                if count == 0 {
                    break;
                }
                received += count as u64;
                if received > artifact.size {
                    return Err(path_error());
                }
                digest.update(&byte_array[..count]);
            }
            if received != artifact.size || format!("{:x}", digest.finalize()) != artifact.sha256 {
                return Err(CommandError::new(
                    ErrorCode::ExternalModified,
                    "CLI候选完整载荷与原清单不一致",
                ));
            }
            file_list.push(file);
        }
        Ok(CliReleaseLease {
            _file_list: file_list,
            _budget_lock: self._budget_lock.clone(),
        })
    }

    pub fn verify_codex_version(
        &self,
        release: &CodexWindowsRelease,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Result<(), CommandError> {
        super::cli::verify_codex_release_version(
            &self.root.join("codex.exe"),
            &release.version,
            cancel,
        )
    }
}

/// 完整文件句柄和容量租约必须跨过选用结果提交，不能只返回一个已核验的路径。
pub(crate) struct CliReleaseLease {
    _file_list: Vec<fs::File>,
    _budget_lock: Arc<TargetLock>,
}

pub(crate) struct CliArtifactWriter {
    file: tokio::fs::File,
    plan: FilePublishPlan,
    digest: Sha256,
    received: u64,
    artifact: CliArtifact,
    budget_lock: Arc<TargetLock>,
}
impl CliArtifactWriter {
    pub fn received(&self) -> u64 {
        self.received
    }
    pub async fn append(&mut self, chunk: &[u8]) -> Result<(), CommandError> {
        if chunk.len() as u64 > self.artifact.size.saturating_sub(self.received) {
            return Err(CommandError::new(
                ErrorCode::BodyTooLarge,
                "CLI载荷超过官方声明大小",
            ));
        }
        self.file.write_all(chunk).await.map_err(|_| path_error())?;
        // 等待后台写入结束再更新进度；失败/取消后不留下仍持有文件的待写缓冲。
        self.file.flush().await.map_err(|_| path_error())?;
        self.digest.update(chunk);
        self.received += chunk.len() as u64;
        Ok(())
    }
    pub async fn finish(self) -> Result<(), CommandError> {
        if self.received != self.artifact.size
            || format!("{:x}", self.digest.finalize()) != self.artifact.sha256
        {
            return Err(CommandError::new(
                ErrorCode::ExternalModified,
                "CLI载荷大小或SHA256与官方清单不一致",
            ));
        }
        self.file.sync_all().await.map_err(|_| path_error())?;
        drop(self.file);
        // 发布器再次从磁盘核对正文；结果不明时保留临时/最终文件供原操作恢复。
        tokio::task::spawn_blocking(move || {
            let _budget_lock = self.budget_lock;
            self.plan
                .publish()
                .map(|_| ())
                .map_err(|failure| failure.error)
        })
        .await
        .map_err(|_| CommandError::internal("CLI载荷发布任务中断"))?
    }
}

fn create_directory(path: &Path) -> Result<(), CommandError> {
    // check_path核对所有现有父级及Windows重解析点，不能只检查最后一个目录。
    filesystem::regular_file_exists(
        &path
            .parent()
            .ok_or_else(path_error)?
            .join(".agent-dock-directory-check"),
    )?;
    let builder = fs::DirBuilder::new();
    #[cfg(unix)]
    let builder = {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = builder;
        builder.mode(0o700);
        builder
    };
    match builder.create(path) {
        Ok(()) => filesystem::sync_directory(path.parent().ok_or_else(path_error)?)?,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => (),
        Err(_) => return Err(path_error()),
    }
    let metadata = fs::symlink_metadata(path).map_err(|_| path_error())?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Err(path_error());
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return Err(path_error());
        }
    }
    filesystem::regular_file_exists(&path.join(".agent-dock-directory-check"))?;
    Ok(())
}
fn check_budget(
    root: &Path,
    additional: u64,
    additional_entries: usize,
) -> Result<(), CommandError> {
    let mut pending_list = vec![root.to_path_buf()];
    let mut count = additional_entries;
    let mut bytes = additional;
    while let Some(directory) = pending_list.pop() {
        for entry in fs::read_dir(directory).map_err(|_| path_error())? {
            count += 1;
            if count > 256 {
                return Err(CommandError::new(
                    ErrorCode::BodyTooLarge,
                    "CLI暂存条目超过256项",
                ));
            }
            let path = entry.map_err(|_| path_error())?.path();
            let metadata = fs::symlink_metadata(&path).map_err(|_| path_error())?;
            if metadata.file_type().is_symlink() {
                return Err(path_error());
            }
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                if metadata.file_attributes() & 0x400 != 0 {
                    return Err(path_error());
                }
            }
            if metadata.is_dir() {
                pending_list.push(path);
            } else if metadata.is_file() {
                filesystem::open_checked_file(&path, false, false)?;
                bytes = bytes.checked_add(metadata.len()).ok_or_else(path_error)?;
            } else {
                return Err(path_error());
            }
        }
    }
    if bytes > 2 * 1024 * 1024 * 1024 || count > 256 {
        return Err(CommandError::new(
            ErrorCode::BodyTooLarge,
            "CLI暂存超过2GiB预算，请保留待恢复文件",
        ));
    }
    Ok(())
}
fn path_error() -> CommandError {
    CommandError::new(
        ErrorCode::PathConflict,
        "CLI载荷暂存路径、权限或内容不符合原操作清单，已保留现场",
    )
}
