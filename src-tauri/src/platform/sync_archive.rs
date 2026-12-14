use super::{
    AppPaths,
    filesystem::{self, FilePublishPlan},
    lock::TargetLock,
    private_file,
};
use crate::domain::{
    CommandError, ErrorCode,
    remote_index::RemotePublicationPlan,
    sync_archive::{ArchiveCleanupOutcome, ArchiveCleanupRequest},
};
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
};

const MAX_STORAGE_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const MAX_STORAGE_FILES: usize = 4096;

fn archive_path(paths: &AppPaths, plan: &RemotePublicationPlan) -> Result<PathBuf, CommandError> {
    plan.validate()?;
    archive_path_for_id(paths, plan.operation_id)
}

fn archive_path_for_id(paths: &AppPaths, id: uuid::Uuid) -> Result<PathBuf, CommandError> {
    if id.get_version_num() != 4 {
        return Err(CommandError::invalid("归档操作 ID 必须为 UUID v4"));
    }
    if paths.config_dir != paths.executable_dir.join("config")
        || paths.lock_dir != paths.config_dir.join("locks")
        || paths.sync_dir != paths.config_dir.join("sync")
        || paths.sync_archive_dir != paths.sync_dir.join("outgoing")
    {
        return Err(CommandError::new(
            ErrorCode::PathConflict,
            "同步归档只能使用程序固定目录",
        ));
    }
    Ok(paths.sync_archive_dir.join(format!("{id}.adsn.zip")))
}

/// 与归档创建共用锁域；锁持续覆盖核验、删除意图和 SQLite 结果提交。
pub(crate) struct ArchiveCleanupGuard {
    _budget_lock: TargetLock,
    _target_lock: TargetLock,
    target: PathBuf,
    publication_id: uuid::Uuid,
}
impl ArchiveCleanupGuard {
    pub fn acquire(paths: &AppPaths, id: uuid::Uuid) -> Result<Self, CommandError> {
        let target = archive_path_for_id(paths, id)?;
        let budget_lock = TargetLock::acquire_for_path(
            &paths.lock_dir,
            &paths.sync_archive_dir.join("archive-budget"),
        )?;
        let target_lock = TargetLock::acquire_for_recovery(&paths.lock_dir, &target)?;
        Ok(Self {
            _budget_lock: budget_lock,
            _target_lock: target_lock,
            target,
            publication_id: id,
        })
    }
    pub fn verify(&self, request: &ArchiveCleanupRequest) -> Result<bool, CommandError> {
        request.validate()?;
        if request.publication_operation_id != self.publication_id {
            return Err(CommandError::conflict("清理锁与原归档身份不同"));
        }
        if !path_exists(&self.target)? {
            return Ok(false);
        }
        let file = filesystem::open_checked_file(&self.target, false, false)?;
        private_file::verify(&file).map_err(|_| {
            CommandError::new(ErrorCode::PermissionDenied, "归档权限无法确认，已保留")
        })?;
        if file
            .metadata()
            .map_err(|_| CommandError::new(ErrorCode::PermissionDenied, "无法核实归档大小"))?
            .len()
            != request.archive_size
        {
            return Err(CommandError::new(
                ErrorCode::ExternalModified,
                "归档大小已变化，已保留",
            ));
        }
        drop(file);
        if filesystem::sha256_file(&self.target)? != request.archive_sha256 {
            return Err(CommandError::new(
                ErrorCode::ExternalModified,
                "归档哈希已变化，已保留",
            ));
        }
        Ok(true)
    }
    pub fn remove(
        &self,
        request: &ArchiveCleanupRequest,
    ) -> Result<ArchiveCleanupOutcome, CommandError> {
        let outcome = if self.verify(request)? {
            filesystem::remove_file_if_hash(&self.target, &request.archive_sha256)?;
            ArchiveCleanupOutcome::Removed
        } else {
            ArchiveCleanupOutcome::AlreadyAbsent
        };
        sync_directory(
            self.target
                .parent()
                .ok_or_else(|| CommandError::invalid("归档缺少父目录"))?,
        )?;
        Ok(outcome)
    }
}

/// 调用方须先登记不可变计划。None 仅恢复已经存在的完整文件，不重新生成正文。
pub(crate) fn ensure_published(
    paths: &AppPaths,
    plan: &RemotePublicationPlan,
    content: Option<&[u8]>,
) -> Result<(), CommandError> {
    let target = archive_path(paths, plan)?;
    if let Some(content) = content {
        plan.verify_archive(content)?;
    }
    // 预算锁覆盖扫描、写入和发布，避免多个协作写入者同时通过剩余容量检查。
    let _budget_lock = TargetLock::acquire_for_path(
        &paths.lock_dir,
        &paths.sync_archive_dir.join("archive-budget"),
    )?;
    let _target_lock = TargetLock::acquire_for_recovery(&paths.lock_dir, &target)?;
    let file_plan =
        FilePublishPlan::new(&target, None, &plan.next.archive_sha256, plan.operation_id)?;
    if path_exists(&target)? {
        // Unix 不覆盖式发布可能中断在创建目标硬链接之后；仅在两份内容完整时清理同操作临时项。
        if path_exists(file_plan.temporary_path())? {
            read_verified(&target, plan, true, true)?;
            file_plan.cleanup_staged()?;
        }
        read_verified(&target, plan, false, true)?;
        return sync_directory(&paths.sync_archive_dir);
    }
    if path_exists(file_plan.temporary_path())? {
        read_verified(file_plan.temporary_path(), plan, false, true)?;
        file_plan.verify_staged()?;
    } else {
        let content = content.ok_or_else(|| {
            CommandError::new(
                ErrorCode::RecoveryRequired,
                "同步归档及完整暂存文件不存在，请重新准备原快照",
            )
        })?;
        check_storage_budget(
            &paths.sync_archive_dir,
            content.len() as u64,
            MAX_STORAGE_BYTES,
            MAX_STORAGE_FILES,
        )?;
        file_plan
            .prepare(content)
            .map_err(|failure| failure.error)?;
    }
    file_plan.publish().map_err(|failure| failure.error)?;
    read_verified(&target, plan, false, false)?;
    Ok(())
}

/// 本次传输使用同一有界读取产生的正文；不把历史 ready 状态当作当前文件完整性的证明。
pub(crate) fn read(
    paths: &AppPaths,
    plan: &RemotePublicationPlan,
) -> Result<Vec<u8>, CommandError> {
    let target = archive_path(paths, plan)?;
    read_verified(&target, plan, false, false)
}

fn read_verified(
    path: &Path,
    plan: &RemotePublicationPlan,
    allow_hard_link: bool,
    sync_contents: bool,
) -> Result<Vec<u8>, CommandError> {
    let mut file = filesystem::open_checked_file(path, allow_hard_link, sync_contents)?;
    private_file::verify(&file).map_err(|_| {
        CommandError::new(ErrorCode::PermissionDenied, "无法核实同步归档的私有权限")
    })?;
    let size = file
        .metadata()
        .map_err(|_| CommandError::new(ErrorCode::PermissionDenied, "无法核实同步归档大小"))?
        .len();
    if size != plan.next.archive_size {
        return Err(CommandError::new(
            ErrorCode::ExternalModified,
            "同步归档大小与登记计划不一致，已保留现场",
        ));
    }
    let mut byte_array = Vec::with_capacity(size as usize);
    (&mut file)
        .take(size + 1)
        .read_to_end(&mut byte_array)
        .map_err(|_| CommandError::new(ErrorCode::PermissionDenied, "无法读取同步归档"))?;
    plan.verify_archive(&byte_array).map_err(|_| {
        CommandError::new(
            ErrorCode::ExternalModified,
            "同步归档内容与登记计划不一致，已保留现场",
        )
    })?;
    if sync_contents {
        file.sync_all().map_err(|_| {
            CommandError::new(
                ErrorCode::PermissionDenied,
                "无法刷新已核验的同步归档，未确认 ready",
            )
        })?;
    }
    Ok(byte_array)
}

fn path_exists(path: &Path) -> Result<bool, CommandError> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(CommandError::new(
            ErrorCode::PermissionDenied,
            "无法核实同步归档文件状态",
        )),
    }
}

fn sync_directory(directory: &Path) -> Result<(), CommandError> {
    filesystem::sync_directory(directory)
        .map_err(|_| CommandError::new(ErrorCode::PermissionDenied, "无法刷新同步归档目录"))
}

fn check_storage_budget(
    directory: &Path,
    additional_bytes: u64,
    byte_limit: u64,
    file_limit: usize,
) -> Result<(), CommandError> {
    let entry_list = fs::read_dir(directory)
        .map_err(|_| CommandError::new(ErrorCode::PermissionDenied, "无法读取同步归档容量"))?;
    let mut total_bytes = additional_bytes;
    let mut file_count = 0;
    for entry in entry_list {
        file_count += 1;
        if file_count >= file_limit {
            return Err(CommandError::new(
                ErrorCode::BodyTooLarge,
                "同步归档文件数已达上限，请保留待恢复文件并清理已确认的旧归档",
            ));
        }
        let path = entry
            .map_err(|_| CommandError::new(ErrorCode::PermissionDenied, "无法读取同步归档目录项"))?
            .path();
        let metadata = fs::symlink_metadata(path).map_err(|_| {
            CommandError::new(ErrorCode::PermissionDenied, "无法核实同步归档目录项")
        })?;
        let is_link = metadata.file_type().is_symlink();
        #[cfg(windows)]
        let is_link = {
            use std::os::windows::fs::MetadataExt;
            is_link || metadata.file_attributes() & 0x400 != 0
        };
        if is_link || !metadata.is_file() {
            return Err(CommandError::new(
                ErrorCode::PathConflict,
                "同步归档目录含链接或未知类型，未新增文件",
            ));
        }
        total_bytes = total_bytes
            .checked_add(metadata.len())
            .ok_or_else(|| CommandError::new(ErrorCode::BodyTooLarge, "同步归档容量超出范围"))?;
        if total_bytes > byte_limit {
            return Err(CommandError::new(
                ErrorCode::BodyTooLarge,
                "同步归档容量超过 2 GiB，未新增文件",
            ));
        }
    }
    if total_bytes > byte_limit {
        return Err(CommandError::new(
            ErrorCode::BodyTooLarge,
            "同步归档容量超过 2 GiB，未新增文件",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn archive_budget_counts_unregistered_files_and_stops_before_exceeding_limits() {
        let root = std::env::temp_dir().join(format!(
            "agent-dock-archive-budget-{}",
            uuid::Uuid::new_v4()
        ));
        fs::create_dir(&root).unwrap();
        fs::write(root.join("unregistered.tmp"), b"1234").unwrap();
        assert!(check_storage_budget(&root, 6, 10, 2).is_ok());
        assert!(matches!(
            check_storage_budget(&root, 7, 10, 2).err().unwrap().code,
            ErrorCode::BodyTooLarge
        ));
        assert!(matches!(
            check_storage_budget(&root, 0, 10, 1).err().unwrap().code,
            ErrorCode::BodyTooLarge
        ));
        assert_eq!(fs::read(root.join("unregistered.tmp")).unwrap(), b"1234");
        fs::remove_dir_all(root).unwrap();
    }
}
