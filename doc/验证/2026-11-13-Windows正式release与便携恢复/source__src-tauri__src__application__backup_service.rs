use crate::{
    domain::{
        CommandError, ErrorCode, backup::*, operation::OperationStatusResponse,
        settings::BackupPolicy, unix_millis,
    },
    platform::{AppPaths, backup, credential::CredentialStore, filesystem},
    repository::Database,
};
use std::path::Component;
use std::path::Path;
pub struct BackupService;

const MAX_BACKUP_TOTAL_BYTES: u64 = 2 * 1024 * 1024 * 1024;

impl BackupService {
    pub fn pending_operations(
        database: &Database,
    ) -> Result<Vec<OperationStatusResponse>, CommandError> {
        database.pending_backup_operations()
    }

    pub fn storage_usage(paths: &AppPaths) -> BackupStorageUsage {
        backup::storage_usage(paths)
    }

    pub fn recover_database_backups(
        database: &Database,
        paths: &AppPaths,
    ) -> Result<usize, CommandError> {
        let candidate_list = database.pending_database_backup_recoveries()?;
        let mut unavailable_count = 0;
        for candidate in candidate_list {
            if !matches!(
                candidate.phase.as_str(),
                "preparing" | "files_published" | "recovery_required"
            ) {
                database.require_database_backup_recovery(
                    candidate.operation_id,
                    "数据库备份操作阶段无法识别，已保留恢复依据",
                )?;
                unavailable_count += 1;
                continue;
            }
            let backup_path = paths
                .database_backup_dir
                .join(format!("{}.db", candidate.backup_id));
            let expected_stage_path = filesystem::FilePublishPlan::temporary_path_for(
                &backup_path,
                candidate.operation_id,
            )?;
            let expected_stage_relative = format!(
                "backups/database/{}",
                expected_stage_path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .ok_or_else(|| CommandError::new(
                        ErrorCode::BackupUnavailable,
                        "数据库备份暂存名无效",
                    ))?
            );
            let recovery_result = (|| {
                let (publication_hash, publication_size) =
                    if filesystem::regular_file_exists(&backup_path)? {
                        if candidate.content_hash.is_none() || candidate.file_size.is_none() {
                            return Err(CommandError::new(
                                ErrorCode::BackupUnavailable,
                                "数据库备份缺少发布前哈希依据，已保留恢复记录",
                            ));
                        }
                        verify_database_backup_file(&backup_path)?
                    } else {
                        if candidate.stage_path.as_deref() != Some(&expected_stage_relative)
                            || !filesystem::regular_file_exists(&expected_stage_path)?
                        {
                            return Err(CommandError::new(
                                ErrorCode::BackupUnavailable,
                                "数据库备份发布文件缺失，已保留恢复记录",
                            ));
                        }
                        filesystem::remove_sqlite_sidecars(&expected_stage_path)?;
                        let (hash, size) = verify_database_backup_file(&expected_stage_path)?;
                        let publish_plan = filesystem::FilePublishPlan::new_with_lock(
                            &backup_path,
                            None,
                            &hash,
                            candidate.operation_id,
                            &paths.lock_dir,
                        )?;
                        publish_plan.publish().map_err(|failure| failure.error)?;
                        let (published_hash, published_size) =
                            verify_database_backup_file(&backup_path)?;
                        if published_hash != hash || published_size != size {
                            return Err(CommandError::new(
                                ErrorCode::BackupUnavailable,
                                "数据库备份发布后校验不一致，已保留恢复记录",
                            ));
                        }
                        (hash, size)
                    };
                database.complete_database_backup_recovery(
                    &candidate,
                    &publication_hash,
                    publication_size,
                )?;
                Ok(())
            })();
            if let Err(error) = recovery_result {
                database
                    .require_database_backup_recovery(candidate.operation_id, &error.message)?;
                unavailable_count += 1;
            }
        }
        Ok(unavailable_count)
    }

    pub fn cleanup(
        database: &Database,
        paths: &AppPaths,
        request: &BackupCleanupRequest,
    ) -> Result<BackupCleanupResult, CommandError> {
        if request.operation_id.get_version_num() != 4 || !request.confirm {
            return Err(CommandError::invalid("清理备份需要 UUID v4 和明确确认"));
        }
        let _guard = database
            .backup_write_lock
            .lock()
            .map_err(|_| CommandError::internal("备份操作锁不可用"))?;
        const KEEP_COUNT: usize = 20;
        const MAX_AGE_MILLIS: i64 = 30 * 24 * 60 * 60 * 1000;
        let now = unix_millis()?;
        let candidate_list = database.database_backup_cleanup_candidates()?;
        let mut remaining_bytes: u64 = candidate_list.iter().map(|item| item.file_size).sum();
        let protected_count = candidate_list.iter().filter(|item| item.protected).count() as u64;
        let mut removed_count = 0_u64;
        let mut removed_bytes = 0_u64;
        let mut failed_count = 0_u64;
        for (index, candidate) in candidate_list.iter().enumerate() {
            if candidate.protected
                || (index < KEEP_COUNT
                    && remaining_bytes <= MAX_BACKUP_TOTAL_BYTES
                    && now.saturating_sub(candidate.created_at) < MAX_AGE_MILLIS)
            {
                continue;
            }
            let Some(path) = safe_database_backup_path(paths, candidate) else {
                failed_count += 1;
                continue;
            };
            let removable = match std::fs::symlink_metadata(&path) {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    match database.delete_database_backup_record(candidate.backup_id) {
                        Ok(true) => {
                            removed_count += 1;
                            remaining_bytes = remaining_bytes.saturating_sub(candidate.file_size);
                        }
                        Ok(false) | Err(_) => failed_count += 1,
                    }
                    continue;
                }
                Err(_) => false,
                Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_file() => false,
                Ok(_) => filesystem::sha256_file(&path)
                    .map(|hash| hash == candidate.content_hash)
                    .unwrap_or(false),
            };
            if !removable {
                failed_count += 1;
                continue;
            }
            if path.exists() && std::fs::remove_file(&path).is_err() {
                failed_count += 1;
                continue;
            }
            match database.delete_database_backup_record(candidate.backup_id) {
                Ok(true) => {
                    removed_count += 1;
                    removed_bytes += candidate.file_size;
                    remaining_bytes = remaining_bytes.saturating_sub(candidate.file_size);
                }
                Ok(false) | Err(_) => failed_count += 1,
            }
        }
        Ok(BackupCleanupResult {
            operation_id: request.operation_id,
            removed_count,
            removed_bytes,
            remaining_bytes,
            protected_count,
            failed_count,
        })
    }

    pub fn cleanup_tool_restore_points(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        request: &BackupCleanupRequest,
    ) -> Result<ToolBackupCleanupResult, CommandError> {
        if request.operation_id.get_version_num() != 4 || !request.confirm {
            return Err(CommandError::invalid("清理备份需要 UUID v4 和明确确认"));
        }
        let _guard = database
            .backup_write_lock
            .lock()
            .map_err(|_| CommandError::internal("备份操作锁不可用"))?;
        const KEEP_COUNT_PER_TYPE: usize = 20;
        const MAX_AGE_MILLIS: i64 = 30 * 24 * 60 * 60 * 1000;
        let now = unix_millis()?;
        let candidate_list = database.tool_backup_cleanup_candidates()?;
        let mut remaining_bytes: u64 = candidate_list.iter().map(|item| item.file_size).sum();
        let protected_count = candidate_list.iter().filter(|item| item.protected).count() as u64;
        let mut kept_count_map = std::collections::HashMap::<&str, usize>::new();
        let mut removed_count = 0_u64;
        let mut removed_bytes = 0_u64;
        let mut failed_count = 0_u64;
        for candidate in &candidate_list {
            let kept_count = kept_count_map
                .entry(candidate.backup_type.as_str())
                .or_default();
            if candidate.protected
                || (*kept_count < KEEP_COUNT_PER_TYPE
                    && remaining_bytes <= MAX_BACKUP_TOTAL_BYTES
                    && now.saturating_sub(candidate.created_at) < MAX_AGE_MILLIS)
            {
                *kept_count += 1;
                continue;
            }
            let Some(path) = safe_tool_backup_path(paths, candidate) else {
                failed_count += 1;
                continue;
            };
            if !verify_tool_backup_body(&path, candidate)? {
                failed_count += 1;
                continue;
            }
            if path.exists() && std::fs::remove_file(&path).is_err() {
                failed_count += 1;
                continue;
            }
            if backup::validate_keychain_ref(&candidate.keychain_ref).is_err()
                || store.delete(&candidate.keychain_ref).is_err()
            {
                failed_count += 1;
                continue;
            }
            match database.delete_tool_backup_record(candidate.backup_id) {
                Ok(true) => {
                    removed_count += 1;
                    removed_bytes += candidate.file_size;
                    remaining_bytes = remaining_bytes.saturating_sub(candidate.file_size);
                }
                Ok(false) | Err(_) => failed_count += 1,
            }
        }
        Ok(ToolBackupCleanupResult {
            operation_id: request.operation_id,
            removed_count,
            removed_bytes,
            remaining_bytes,
            protected_count,
            failed_count,
        })
    }

    pub fn automatic_once(
        database: &Database,
        paths: &AppPaths,
    ) -> Result<Option<BackupView>, CommandError> {
        Self::automatic_once_internal(database, paths, None)
    }

    pub fn automatic_once_with_store(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
    ) -> Result<Option<BackupView>, CommandError> {
        Self::automatic_once_internal(database, paths, Some(store))
    }

    fn automatic_once_internal(
        database: &Database,
        paths: &AppPaths,
        store: Option<&dyn CredentialStore>,
    ) -> Result<Option<BackupView>, CommandError> {
        let settings = database.settings()?;
        if settings.backup_policy == BackupPolicy::Manual {
            return Ok(None);
        }
        let (latest_backup, latest_operation) = database.backup_schedule_state()?;
        let now = unix_millis()?;
        let due = match settings.backup_policy {
            BackupPolicy::OnChange => {
                latest_backup.is_none() || latest_operation > latest_backup.unwrap_or(0)
            }
            BackupPolicy::Daily => {
                latest_backup.is_none()
                    || now.saturating_sub(latest_backup.unwrap_or(0)) >= 24 * 60 * 60 * 1000
            }
            BackupPolicy::Manual => false,
        };
        if !due {
            return Ok(None);
        }
        // 已达到容量上限时先清理可删除的旧恢复点；清理后仍无法确认有空间，
        // 由创建入口拒绝写入，避免在磁盘不足时留下半成品操作。
        if backup::storage_usage(paths).total_bytes >= MAX_BACKUP_TOTAL_BYTES {
            let _ = Self::cleanup(
                database,
                paths,
                &BackupCleanupRequest {
                    operation_id: uuid::Uuid::new_v4(),
                    confirm: true,
                },
            );
        }
        let backup = Self::create(
            database,
            paths,
            &BackupCreateRequest {
                operation_id: uuid::Uuid::new_v4(),
                backup_type: "database".into(),
                confirm: true,
            },
        )?;
        // 清理是独立的补偿动作；清理失败不能把已经校验成功的备份报告为失败。
        let _ = Self::cleanup(
            database,
            paths,
            &BackupCleanupRequest {
                operation_id: uuid::Uuid::new_v4(),
                confirm: true,
            },
        );
        if let Some(store) = store {
            let _ = Self::cleanup_tool_restore_points(
                database,
                paths,
                store,
                &BackupCleanupRequest {
                    operation_id: uuid::Uuid::new_v4(),
                    confirm: true,
                },
            );
        }
        Ok(Some(backup))
    }

    pub fn list(
        database: &Database,
        request: &BackupListRequest,
    ) -> Result<BackupPage, CommandError> {
        database.list_backups(request)
    }
    pub fn create(
        database: &Database,
        paths: &AppPaths,
        request: &BackupCreateRequest,
    ) -> Result<BackupView, CommandError> {
        request.validate()?;
        let _guard = database
            .backup_write_lock
            .lock()
            .map_err(|_| CommandError::internal("备份操作锁不可用"))?;
        let usage = backup::storage_usage(paths);
        if usage.issue_count > 0 {
            return Err(CommandError::new(
                ErrorCode::BackupUnavailable,
                "无法完整核实备份目录，已停止创建恢复点",
            ));
        }
        if usage.total_bytes >= MAX_BACKUP_TOTAL_BYTES {
            return Err(CommandError::new(
                ErrorCode::BackupUnavailable,
                "备份目录已达到容量上限，请先清理旧恢复点",
            ));
        }
        database.create_database_backup(paths, request)
    }

    pub fn capture_tool_file(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        candidate: &ToolRestorePointPlan,
        source_path: &Path,
    ) -> Result<BackupView, CommandError> {
        let guard = database
            .backup_write_lock
            .lock()
            .map_err(|_| CommandError::internal("备份操作锁不可用"))?;
        Self::capture_tool_file_under_lock(database, paths, store, candidate, source_path, &guard)
    }

    /// 配置发布持有备份锁到终态，统一备份锁→目标锁的顺序，避免回滚与清理交错。
    pub(crate) fn capture_tool_file_under_lock(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        candidate: &ToolRestorePointPlan,
        source_path: &Path,
        _guard: &std::sync::MutexGuard<'_, ()>,
    ) -> Result<BackupView, CommandError> {
        let file_path = source_path
            .to_str()
            .ok_or_else(|| CommandError::invalid("源路径必须为有效 Unicode"))?;
        let (plan, source_hash) = database.plan_tool_restore_point(candidate, file_path)?;
        let result = finish_tool_restore_point(
            database,
            paths,
            store,
            plan.clone(),
            source_path,
            &source_hash,
        );
        if let Err(error) = &result {
            database.mark_tool_restore_point_failure(plan.operation_id, error)?;
        }
        result
    }

    /// 启动只恢复恢复点自身，不提交或重放工具配置；单项不可用保留 pending。
    pub fn recover_tool_restore_points(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
    ) -> Result<usize, CommandError> {
        let _guard = database
            .backup_write_lock
            .lock()
            .map_err(|_| CommandError::internal("备份操作锁不可用"))?;
        let mut unavailable_count = 0;
        for (file_path, plan, source_hash) in database.pending_tool_restore_points()? {
            let result = finish_tool_restore_point(
                database,
                paths,
                store,
                plan.clone(),
                Path::new(&file_path),
                &source_hash,
            );
            if let Err(error) = result {
                database.mark_tool_restore_point_failure(plan.operation_id, &error)?;
                unavailable_count += 1;
            }
        }
        Ok(unavailable_count)
    }
}

fn verify_database_backup_file(path: &Path) -> Result<(String, u64), CommandError> {
    if !filesystem::regular_file_exists(path)? {
        return Err(CommandError::new(
            ErrorCode::BackupUnavailable,
            "数据库备份不是普通文件",
        ));
    }
    let file_name = path
        .file_name()
        .ok_or_else(|| CommandError::new(ErrorCode::BackupUnavailable, "数据库备份路径无效"))?;
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut sidecar_name = file_name.to_os_string();
        sidecar_name.push(suffix);
        if path.with_file_name(sidecar_name).symlink_metadata().is_ok() {
            return Err(CommandError::new(
                ErrorCode::BackupUnavailable,
                "数据库备份存在未登记的 SQLite 辅助文件",
            ));
        }
    }
    let (integrity, version, table_count) = {
        let connection =
            rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
                .map_err(|_| {
                    CommandError::new(ErrorCode::BackupUnavailable, "无法打开数据库备份")
                })?;
        let integrity: String = connection
            .query_row("PRAGMA integrity_check", [], |row| row.get(0))
            .map_err(|_| {
                CommandError::new(ErrorCode::BackupUnavailable, "数据库备份完整性检查失败")
            })?;
        let version: u32 = connection
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .map_err(|_| CommandError::new(ErrorCode::BackupUnavailable, "数据库备份版本无效"))?;
        let table_count: i64 = connection.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name IN ('backup_records','pending_operations','pending_operation_files','config_operation_results','credential_pending_operations','routing_model_aliases','session_files','usage_dedup','usage_daily_rollups')",
            [],
            |row| row.get(0),
        ).map_err(|_| CommandError::new(ErrorCode::BackupUnavailable, "数据库备份结构无效"))?;
        (integrity, version, table_count)
    };
    if integrity != "ok" || !(5..=10).contains(&version) || table_count != 9 {
        return Err(CommandError::new(
            ErrorCode::BackupUnavailable,
            "数据库备份版本或完整性校验失败",
        ));
    }
    let file_size = std::fs::metadata(path)
        .map_err(|_| CommandError::new(ErrorCode::BackupUnavailable, "无法读取数据库备份大小"))?
        .len();
    Ok((filesystem::sha256_file(path)?, file_size))
}

fn safe_database_backup_path(
    paths: &AppPaths,
    candidate: &DatabaseBackupCleanupCandidate,
) -> Option<std::path::PathBuf> {
    let relative = Path::new(&candidate.relative_path);
    let expected_name = format!("{}.db", candidate.backup_id);
    let file_name = relative.file_name()?.to_str()?;
    if relative.is_absolute()
        || relative.components().any(|component| {
            matches!(
                component,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
        || file_name != expected_name
    {
        return None;
    }
    let path = paths.config_dir.join(relative);
    if path.parent() != Some(paths.database_backup_dir.as_path()) {
        return None;
    }
    let parent_metadata = std::fs::symlink_metadata(&paths.database_backup_dir).ok()?;
    if parent_metadata.file_type().is_symlink() || !parent_metadata.is_dir() {
        return None;
    }
    Some(path)
}

fn safe_tool_backup_path(
    paths: &AppPaths,
    candidate: &crate::repository::ToolBackupCleanupCandidate,
) -> Option<std::path::PathBuf> {
    let relative = Path::new(&candidate.relative_path);
    let expected_name = format!("{}.adbk", candidate.backup_id);
    let file_name = relative.file_name()?.to_str()?;
    if relative.is_absolute()
        || relative.components().any(|component| {
            matches!(
                component,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
        || file_name != expected_name
        || relative.parent()?.to_str()? != "backups\\encrypted"
            && relative.parent()?.to_str()? != "backups/encrypted"
    {
        return None;
    }
    let path = paths.config_dir.join(relative);
    if path.parent() != Some(paths.encrypted_backup_dir.as_path()) {
        return None;
    }
    let parent_metadata = std::fs::symlink_metadata(&paths.encrypted_backup_dir).ok()?;
    if parent_metadata.file_type().is_symlink() || !parent_metadata.is_dir() {
        return None;
    }
    Some(path)
}

fn verify_tool_backup_body(
    path: &Path,
    candidate: &crate::repository::ToolBackupCleanupCandidate,
) -> Result<bool, CommandError> {
    let metadata = match std::fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(true),
        Err(_) => return Ok(false),
        Ok(metadata) => metadata,
    };
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Ok(false);
    }
    if metadata.len() != candidate.file_size {
        return Ok(false);
    }
    Ok(filesystem::sha256_file(path)? == candidate.content_hash)
}

fn finish_tool_restore_point(
    database: &Database,
    paths: &AppPaths,
    store: &dyn CredentialStore,
    mut plan: ToolRestorePointPlan,
    source_path: &Path,
    source_hash: &str,
) -> Result<BackupView, CommandError> {
    plan.validate()?;
    let file_path = source_path
        .to_str()
        .ok_or_else(|| CommandError::invalid("源路径必须为有效 Unicode"))?;
    let backup_path = paths.encrypted_backup_path(plan.backup_id);
    let indexed = database.tool_restore_point_is_indexed(&plan)?;
    if !filesystem::regular_file_exists(&backup_path)? {
        if indexed {
            return Err(unavailable());
        }
        if plan.envelope_hash.is_none() {
            let placeholder = filesystem::FilePublishPlan::new(
                &backup_path,
                None,
                &filesystem::sha256_bytes(&[]),
                plan.operation_id,
            )?;
            if filesystem::regular_file_exists(placeholder.temporary_path())? {
                return Err(unavailable());
            }
            let source = filesystem::read_sensitive_file(source_path, backup::MAX_SOURCE_SIZE)?;
            if filesystem::sha256_bytes(source.bytes()) != source_hash {
                return Err(CommandError::new(
                    ErrorCode::ExternalModified,
                    "原文件与 pending 的备份源版本不符，未创建恢复点",
                ));
            }
            let normalized_path = filesystem::normalized_existing_file_path(source_path)?;
            if store
                .get(&plan.keychain_ref)
                .map_err(|_| unavailable())?
                .is_some()
            {
                return Err(unavailable());
            }
            let key = backup::generate_data_key()?;
            let envelope = backup::encrypt_with_keychain(
                &key,
                &plan.keychain_ref,
                source.bytes(),
                &normalized_path,
                source_hash,
                true,
            )?;
            plan = database.seal_tool_restore_point_plan(
                &plan,
                file_path,
                &filesystem::sha256_bytes(&envelope),
                envelope.len() as u64,
            )?;
            // 先冻结候选密文，再触碰密钥链；回读不一致后不能用另一把密钥重建计划。
            store
                .set(&plan.keychain_ref, &key)
                .map_err(|_| unavailable())?;
            let readback = store
                .get(&plan.keychain_ref)
                .map_err(|_| unavailable())?
                .ok_or_else(unavailable)?;
            if readback.bytes() != key.bytes() {
                return Err(unavailable());
            }
            let publish = filesystem::FilePublishPlan::new_with_lock(
                &backup_path,
                None,
                plan.envelope_hash.as_deref().ok_or_else(unavailable)?,
                plan.operation_id,
                &paths.lock_dir,
            )?;
            publish
                .prepare(&envelope)
                .map_err(|failure| failure.error)?;
            publish.publish().map_err(|failure| failure.error)?;
        } else {
            let publish = filesystem::FilePublishPlan::new_with_lock(
                &backup_path,
                None,
                plan.envelope_hash.as_deref().ok_or_else(unavailable)?,
                plan.operation_id,
                &paths.lock_dir,
            )?;
            publish.verify_staged().map_err(|_| unavailable())?;
            verify_tool_restore_point_file(
                store,
                &plan,
                publish.temporary_path(),
                source_path,
                source_hash,
            )?;
            publish.publish().map_err(|failure| failure.error)?;
        }
    }
    // 即使索引已存在也重新读取密文并解密，不能只依据 verified_at 放行覆盖。
    verify_tool_restore_point_file(store, &plan, &backup_path, source_path, source_hash)?;
    database.commit_tool_restore_point(&plan, file_path)
}

fn verify_tool_restore_point_file(
    store: &dyn CredentialStore,
    plan: &ToolRestorePointPlan,
    envelope_path: &Path,
    source_path: &Path,
    source_hash: &str,
) -> Result<(), CommandError> {
    let envelope = filesystem::read_sensitive_file(envelope_path, backup::MAX_ENVELOPE_SIZE)?;
    if plan.envelope_hash.as_deref() != Some(&filesystem::sha256_bytes(envelope.bytes()))
        || plan.file_size != Some(envelope.bytes().len() as u64)
    {
        return Err(unavailable());
    }
    let restored = backup::decrypt_with_keychain(store, &plan.keychain_ref, envelope.bytes())?;
    if restored.source_hash != source_hash
        || !restored.existed
        || restored.normalized_path != filesystem::normalized_existing_file_path(source_path)?
    {
        return Err(unavailable());
    }
    Ok(())
}

fn unavailable() -> CommandError {
    CommandError::new(
        ErrorCode::BackupUnavailable,
        "加密恢复点未确认可用，已保留计划和文件并停止配置发布",
    )
}
