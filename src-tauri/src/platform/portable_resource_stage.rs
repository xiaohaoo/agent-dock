use super::{
    AppPaths,
    credential::SecretValue,
    filesystem::{self, FilePublishPlan},
    lock::TargetLock,
    private_file,
};
use crate::domain::{
    CommandError, ErrorCode,
    incoming_cleanup::{IncomingCleanupFile, IncomingFileOutcome, cleanup_file_list},
    portable_resource_stage::{PortableResourceStagePlan, PortableStagedFile},
    portable_snapshot::MAX_RESOURCE_FILE_BYTES,
};
use std::{
    collections::BTreeSet,
    fs,
    io::Read,
    path::{Path, PathBuf},
};
use uuid::Uuid;

const MAX_STORAGE_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const MAX_STORAGE_FILES: usize = 40_000;
const MAX_STORAGE_DIRECTORIES: usize = 4096;

/// 预算锁一直持有到调用方登记最终状态；这里不写 Skill 的生效目录。
pub(crate) struct ResourceStageWorkspace {
    root: PathBuf,
    lock_dir: PathBuf,
    operation_id: Uuid,
    remaining_bytes: u64,
    remaining_files: usize,
    _budget_lock: TargetLock,
}

impl ResourceStageWorkspace {
    pub fn open(paths: &AppPaths, plan: &PortableResourceStagePlan) -> Result<Self, CommandError> {
        plan.validate()?;
        if paths.config_dir != paths.executable_dir.join("config")
            || paths.sync_dir != paths.config_dir.join("sync")
            || paths.lock_dir != paths.config_dir.join("locks")
        {
            return Err(conflict());
        }
        for ancestor in paths.sync_dir.ancestors() {
            verify_directory(ancestor)?;
        }
        let incoming = paths.sync_dir.join("incoming");
        create_directory(&incoming)?;
        let budget_lock =
            TargetLock::acquire_for_path(&paths.lock_dir, &incoming.join("resource-budget"))?;
        let root = incoming.join(plan.operation_id.to_string());
        let (bytes, files, directory_count) = storage_usage(&incoming)?;
        if !exists(&root)? && directory_count == MAX_STORAGE_DIRECTORIES {
            return Err(budget_exceeded());
        }
        // 目录配额核验在创建前完成，失败重试不能不断增加空操作目录。
        create_directory(&root)?;
        let workspace = Self {
            root,
            lock_dir: paths.lock_dir.clone(),
            operation_id: plan.operation_id,
            remaining_bytes: MAX_STORAGE_BYTES - bytes,
            remaining_files: MAX_STORAGE_FILES - files,
            _budget_lock: budget_lock,
        };
        workspace.verify_inventory(plan)?;
        Ok(workspace)
    }

    pub fn ensure_file(
        &mut self,
        skill_id: Uuid,
        file: &PortableStagedFile,
        content: Option<&[u8]>,
    ) -> Result<SecretValue, CommandError> {
        let target = self.root.join(file.storage_name(skill_id)?);
        let _target_lock = TargetLock::acquire_for_recovery(&self.lock_dir, &target)?;
        let publish = FilePublishPlan::new(&target, None, &file.source.sha256, self.operation_id)?;
        if let Some(content) = content {
            if content.len() as u64 != file.source.size
                || filesystem::sha256_bytes(content) != file.source.sha256
            {
                return Err(CommandError::new(
                    ErrorCode::ExternalModified,
                    "资源字节与登记清单不一致",
                ));
            }
        }
        let target_exists = exists(&target)?;
        if file.is_ready && !target_exists {
            return Err(CommandError::new(
                ErrorCode::RecoveryRequired,
                "已就绪资源丢失，不能重新生成或覆盖恢复现场",
            ));
        }
        if target_exists {
            if exists(publish.temporary_path())? {
                // Unix 不覆盖式发布可中断在双名阶段；只清理同操作、完整且私有的临时文件。
                read_verified(&target, file, true)?;
                publish.cleanup_staged()?;
            }
            let content = read_verified(&target, file, false)?;
            filesystem::sync_directory(&self.root)?;
            return Ok(content);
        }
        if exists(publish.temporary_path())? {
            read_verified(publish.temporary_path(), file, false)?;
            publish.verify_staged()?;
        } else {
            let content = content.ok_or_else(|| {
                CommandError::new(
                    ErrorCode::RecoveryRequired,
                    "资源及完整临时文件不存在，请重新提交相同归档与选择",
                )
            })?;
            if content.len() as u64 > self.remaining_bytes || self.remaining_files == 0 {
                return Err(budget_exceeded());
            }
            self.remaining_bytes -= content.len() as u64;
            self.remaining_files -= 1;
            publish.prepare(content).map_err(|failure| failure.error)?;
        }
        publish.publish().map_err(|failure| failure.error)?;
        read_verified(&target, file, false)
    }

    pub fn verify_inventory(&self, plan: &PortableResourceStagePlan) -> Result<(), CommandError> {
        if self.operation_id != plan.operation_id {
            return Err(conflict());
        }
        verify_directory(&self.root)?;
        let mut allowed_name_set = BTreeSet::new();
        for skill in &plan.skill_list {
            for file in &skill.file_list {
                let name = file.storage_name(skill.skill_id)?;
                let target = self.root.join(&name);
                allowed_name_set.insert(name);
                // 就绪登记之前已完成临时项清理；其后出现的同名临时项不属于正常恢复路径。
                if !file.is_ready {
                    let temporary =
                        FilePublishPlan::temporary_path_for(&target, self.operation_id)?;
                    let temporary_name = temporary
                        .file_name()
                        .and_then(|name| name.to_str())
                        .ok_or_else(conflict)?;
                    allowed_name_set.insert(temporary_name.to_owned());
                }
            }
        }
        for entry in fs::read_dir(&self.root).map_err(|_| conflict())? {
            let entry = entry.map_err(|_| conflict())?;
            let name = entry
                .file_name()
                .to_str()
                .map(str::to_owned)
                .ok_or_else(conflict)?;
            let metadata = fs::symlink_metadata(entry.path()).map_err(|_| conflict())?;
            reject_link(&metadata)?;
            if !metadata.is_file() || !allowed_name_set.contains(&name) {
                return Err(conflict());
            }
        }
        Ok(())
    }

    /// 返回同一受控句柄读出的正文，交由 Application 再次执行内容检查。
    pub fn read_file(
        &self,
        skill_id: Uuid,
        file: &PortableStagedFile,
    ) -> Result<SecretValue, CommandError> {
        read_verified(&self.root.join(file.storage_name(skill_id)?), file, false)
    }
}

/// 与暂存写入共用预算锁，直到删除结果与原 stage 清理状态一并提交。
pub(crate) struct IncomingCleanupGuard {
    incoming: PathBuf,
    root: PathBuf,
    stage_id: Uuid,
    _budget_lock: TargetLock,
}
impl IncomingCleanupGuard {
    pub fn acquire(paths: &AppPaths, stage_id: Uuid) -> Result<Self, CommandError> {
        if stage_id.get_version_num() != 4
            || paths.config_dir != paths.executable_dir.join("config")
            || paths.sync_dir != paths.config_dir.join("sync")
            || paths.lock_dir != paths.config_dir.join("locks")
        {
            return Err(conflict());
        }
        for ancestor in paths.sync_dir.ancestors() {
            verify_directory(ancestor)?;
        }
        let incoming = paths.sync_dir.join("incoming");
        create_directory(&incoming)?;
        let budget_lock =
            TargetLock::acquire_for_path(&paths.lock_dir, &incoming.join("resource-budget"))?;
        Ok(Self {
            root: incoming.join(stage_id.to_string()),
            incoming,
            stage_id,
            _budget_lock: budget_lock,
        })
    }

    pub fn verify(
        &self,
        plan: &PortableResourceStagePlan,
        completed: usize,
        mut checkpoint: impl FnMut() -> Result<(), CommandError>,
    ) -> Result<(), CommandError> {
        plan.validate()?;
        if plan.operation_id != self.stage_id {
            return Err(conflict());
        }
        self.verify_parents()?;
        let file_list = cleanup_file_list(plan)?;
        if completed > file_list.len() {
            return Err(conflict());
        }
        if !exists(&self.root)? {
            return checkpoint();
        }
        verify_directory(&self.root)?;
        let mut allowed_name_set = BTreeSet::new();
        for (index, file) in file_list.iter().enumerate() {
            checkpoint()?;
            let path = self.file_path(file)?;
            if index >= completed {
                allowed_name_set.insert(path.file_name().ok_or_else(conflict)?.to_owned());
                if exists(&path)? {
                    read_verified(&path, file.source, false)?;
                }
            } else if exists(&path)? {
                return Err(CommandError::new(
                    ErrorCode::ExternalModified,
                    "已登记清理的暂存文件重新出现，已保留现场",
                ));
            }
        }
        for entry in fs::read_dir(&self.root).map_err(|_| conflict())? {
            checkpoint()?;
            let entry = entry.map_err(|_| conflict())?;
            let metadata = fs::symlink_metadata(entry.path()).map_err(|_| conflict())?;
            reject_link(&metadata)?;
            if !metadata.is_file() || !allowed_name_set.contains(&entry.file_name()) {
                return Err(conflict());
            }
        }
        Ok(())
    }

    pub fn remove(
        &self,
        file: &IncomingCleanupFile<'_>,
    ) -> Result<IncomingFileOutcome, CommandError> {
        self.verify_parents()?;
        if !exists(&self.root)? {
            return Ok(IncomingFileOutcome::AlreadyAbsent);
        }
        verify_directory(&self.root)?;
        let path = self.file_path(file)?;
        if !exists(&path)? {
            filesystem::sync_directory(&self.root)?;
            return Ok(IncomingFileOutcome::AlreadyAbsent);
        }
        read_verified(&path, file.source, false)?;
        filesystem::remove_file_if_hash(&path, &file.source.source.sha256)?;
        Ok(IncomingFileOutcome::Removed)
    }

    pub fn finish_directory(&self) -> Result<(), CommandError> {
        self.verify_parents()?;
        if exists(&self.root)? {
            verify_directory(&self.root)?;
            // 只允许空目录；出现外部文件时不能递归删除。
            fs::remove_dir(&self.root).map_err(|_| conflict())?;
        }
        filesystem::sync_directory(&self.incoming)
    }

    fn file_path(&self, file: &IncomingCleanupFile<'_>) -> Result<PathBuf, CommandError> {
        let target = self.root.join(&file.storage_name);
        if file.is_temporary {
            FilePublishPlan::temporary_path_for(&target, self.stage_id)
        } else {
            Ok(target)
        }
    }
    fn verify_parents(&self) -> Result<(), CommandError> {
        for ancestor in self.incoming.ancestors() {
            verify_directory(ancestor)?;
        }
        Ok(())
    }
}

fn read_verified(
    path: &Path,
    file: &PortableStagedFile,
    allow_hard_link: bool,
) -> Result<SecretValue, CommandError> {
    let mut handle = filesystem::open_checked_file(path, allow_hard_link, true)?;
    private_file::verify(&handle).map_err(|_| conflict())?;
    if handle.metadata().map_err(|_| conflict())?.len() != file.source.size
        || file.source.size > MAX_RESOURCE_FILE_BYTES
    {
        return Err(conflict());
    }
    let mut content = zeroize::Zeroizing::new(Vec::with_capacity(file.source.size as usize));
    (&mut handle)
        .take(file.source.size + 1)
        .read_to_end(&mut content)
        .map_err(|_| conflict())?;
    if content.len() as u64 != file.source.size
        || filesystem::sha256_bytes(&content) != file.source.sha256
    {
        return Err(conflict());
    }
    handle.sync_all().map_err(|_| conflict())?;
    Ok(SecretValue::new(std::mem::take(&mut *content)))
}

fn storage_usage(root: &Path) -> Result<(u64, usize, usize), CommandError> {
    verify_directory(root)?;
    let mut total_bytes = 0_u64;
    let mut file_count = 0;
    let mut directory_count = 0;
    let mut pending_list = vec![root.to_path_buf()];
    while let Some(directory) = pending_list.pop() {
        verify_directory(&directory)?;
        for entry in fs::read_dir(&directory).map_err(|_| conflict())? {
            let path = entry.map_err(|_| conflict())?.path();
            let metadata = fs::symlink_metadata(&path).map_err(|_| conflict())?;
            reject_link(&metadata)?;
            if metadata.is_dir() {
                directory_count += 1;
                if directory != root || directory_count > MAX_STORAGE_DIRECTORIES {
                    return Err(budget_exceeded());
                }
                pending_list.push(path);
            } else if metadata.is_file() {
                // 每个目录项都计入预算；当前操作硬链接的归属由 ensure_file 严格核验。
                let handle = filesystem::open_checked_file(&path, true, false)?;
                total_bytes = total_bytes
                    .checked_add(handle.metadata().map_err(|_| conflict())?.len())
                    .ok_or_else(budget_exceeded)?;
                file_count += 1;
                if total_bytes > MAX_STORAGE_BYTES || file_count > MAX_STORAGE_FILES {
                    return Err(budget_exceeded());
                }
            } else {
                return Err(conflict());
            }
        }
    }
    Ok((total_bytes, file_count, directory_count))
}

fn create_directory(path: &Path) -> Result<(), CommandError> {
    if !exists(path)? {
        let builder = fs::DirBuilder::new();
        #[cfg(unix)]
        let builder = {
            use std::os::unix::fs::DirBuilderExt;
            let mut builder = builder;
            builder.mode(0o700);
            builder
        };
        match builder.create(path) {
            Ok(()) => filesystem::sync_directory(path.parent().ok_or_else(conflict)?)?,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => (),
            Err(_) => return Err(conflict()),
        }
    }
    verify_directory(path)
}

fn verify_directory(path: &Path) -> Result<(), CommandError> {
    let metadata = fs::symlink_metadata(path).map_err(|_| conflict())?;
    reject_link(&metadata)?;
    if !metadata.is_dir() {
        return Err(conflict());
    }
    Ok(())
}

fn reject_link(metadata: &fs::Metadata) -> Result<(), CommandError> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return Err(conflict());
        }
    }
    if metadata.file_type().is_symlink() {
        return Err(conflict());
    }
    Ok(())
}

fn exists(path: &Path) -> Result<bool, CommandError> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(conflict()),
    }
}

fn conflict() -> CommandError {
    CommandError::new(
        ErrorCode::PathConflict,
        "导入暂存资源、权限或目录与计划不一致，已保留现场",
    )
}

fn budget_exceeded() -> CommandError {
    CommandError::new(
        ErrorCode::BodyTooLarge,
        "导入暂存容量、文件或目录数量超过预算，未删除已有资源",
    )
}
