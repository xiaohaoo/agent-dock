use super::{backup_service::BackupService, export_safety_service::ExportSafetyService};
use crate::{
    domain::{
        CommandError, ErrorCode, ToolId,
        backup::{ToolRestorePointKind, ToolRestorePointPlan},
        hermes::{HermesMemoryView, HermesMemoryWriteRequest, HermesMemoryWriteResult},
    },
    platform::credential::CredentialStore,
    platform::{
        AppPaths,
        filesystem::{self, FilePublishPlan},
        hermes,
        lock::TargetLock,
        tool_paths,
    },
    repository::Database,
};

pub struct HermesService;

impl HermesService {
    pub fn write_status(
        database: &Database,
        operation_id: uuid::Uuid,
    ) -> Result<crate::domain::hermes::HermesMemoryWriteStatus, CommandError> {
        if operation_id.get_version_num() != 4 {
            return Err(CommandError::invalid("Hermes 原操作需要 UUID v4"));
        }
        database.hermes_memory_status(operation_id)
    }
    pub fn read_memory(
        database: &Database,
        store: &dyn CredentialStore,
    ) -> Result<HermesMemoryView, CommandError> {
        // 整批正文通过当前凭据检查后才返回，避免只读预览绕过输出边界。
        ExportSafetyService::json(database, store, hermes::read_memory)
    }

    pub fn write_memory(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        request: HermesMemoryWriteRequest,
    ) -> Result<HermesMemoryWriteResult, CommandError> {
        hermes::validate_write_request(&request)?;
        // 与原生 Prompt 发布保持凭据锁→备份锁→目标锁的固定顺序。
        let credential_guard = database
            .credential_write_lock
            .try_lock()
            .map_err(|_| CommandError::new(ErrorCode::LockBusy, "凭据正在变更，请稍后保存记忆"))?;
        let cancel = tokio_util::sync::CancellationToken::new();
        let safety = ExportSafetyService::new(database, store, &cancel, &credential_guard)?;
        safety.guard.inspect_bytes(request.content.as_bytes())?;
        let view = hermes::read_memory()?;
        safety.guard.inspect_json(
            &serde_json::to_value(&view)
                .map_err(|_| CommandError::internal("Hermes 记忆检查无法编码"))?,
        )?;
        safety.verify(&cancel)?;
        if !view.write_supported {
            return Err(CommandError::new(
                ErrorCode::UnsupportedVersion,
                &view.write_block_reason,
            ));
        }
        let file = view
            .file_list
            .iter()
            .find(|file| file.kind == request.kind)
            .ok_or_else(|| CommandError::internal("Hermes 记忆文件类型缺失"))?;
        let after_hash = filesystem::sha256_bytes(request.content.as_bytes());
        let request_hash = filesystem::sha256_bytes(
            &serde_json::to_vec(&serde_json::json!({
                "command": "hermes_memory_write",
                "request": &request,
            }))
            .map_err(|_| CommandError::internal("Hermes 写入请求无法编码"))?,
        );
        if let Some(result) =
            database.completed_config_operation_result(request.operation_id, &request_hash)?
        {
            return Ok(HermesMemoryWriteResult {
                operation_id: request.operation_id,
                kind: request.kind,
                path_id: file.path_id.clone(),
                status: result,
                existed_before: file.exists,
                content_hash: after_hash,
            });
        }
        if file.content_hash.as_deref() != request.expected_hash.as_deref() {
            return Err(CommandError::new(
                ErrorCode::ExternalModified,
                "Hermes 记忆文件已发生外部变化，请重新读取后再保存",
            ));
        }
        if file.content_hash.as_deref() == Some(after_hash.as_str()) {
            return Ok(HermesMemoryWriteResult {
                operation_id: request.operation_id,
                kind: request.kind,
                path_id: file.path_id.clone(),
                status: "unchanged".into(),
                existed_before: file.exists,
                content_hash: after_hash,
            });
        }
        let root = tool_paths::resolve(&ToolId::Hermes, "{hermes_home}/memories")?;
        let target = root.join(request.kind.file_name());
        let backup_guard = database
            .backup_write_lock
            .lock()
            .map_err(|_| CommandError::internal("备份操作锁不可用"))?;
        let target_lock = TargetLock::acquire_for_path(&paths.lock_dir, &target)?;
        // 备份身份遵循工具前缀规则，并隔离不同 profile 的同名文件。
        let backup_path_id = format!(
            "hermes.memory.{}",
            filesystem::sha256_bytes(
                crate::platform::lock::normalize_target_path(&target)?.as_bytes()
            )
        );
        let before_hash = file.content_hash.clone();
        let path_id = file.path_id.clone();
        let pending = crate::repository::config_operation_repository::ConfigPendingPlan {
            operation_id: request.operation_id,
            owner: crate::repository::config_operation_repository::ConfigPendingOwner::Tool(
                ToolId::Hermes.clone(),
            ),
            operation_type: "tool_config_publish".into(),
            request_hash: request_hash.clone(),
            target_provider_id: None,
            target_state_json: serde_json::json!({
                "kind": request.kind,
                "afterHash": after_hash,
                "beforeHash": before_hash,
                "pathId": path_id,
            })
            .to_string(),
            expected_revision: 0,
            source_versions_json: serde_json::json!({
                "verifiedVersion": "0.22.2",
                "pathId": path_id,
            })
            .to_string(),
            file_list: vec![
                crate::repository::config_operation_repository::ConfigPendingFile {
                    tool_id: crate::domain::ToolId::Hermes,
                    file_path: target
                        .to_str()
                        .ok_or_else(|| CommandError::invalid("Hermes 目标路径编码无效"))?
                        .into(),
                    before_hash: before_hash.clone(),
                    after_hash: after_hash.clone(),
                    temp_path: Some(
                        FilePublishPlan::temporary_path_for(&target, request.operation_id)?
                            .to_str()
                            .ok_or_else(|| CommandError::invalid("Hermes 暂存路径编码无效"))?
                            .into(),
                    ),
                    rollback_temp_path: None,
                },
            ],
        };
        safety.verify(&cancel)?;
        database.create_config_pending(&pending)?;
        let publication = (|| -> Result<HermesMemoryWriteResult, CommandError> {
            if before_hash.is_some() {
                if !database.has_tool_first_write_restore_point(&ToolId::Hermes, &backup_path_id)? {
                    let first = ToolRestorePointPlan::new(
                        request.operation_id,
                        ToolId::Hermes,
                        backup_path_id.clone(),
                        ToolRestorePointKind::ToolFirstWrite,
                    );
                    BackupService::capture_tool_file_under_lock(
                        database,
                        paths,
                        store,
                        &first,
                        &target,
                        &backup_guard,
                    )?;
                }
                let rollback = ToolRestorePointPlan::new(
                    request.operation_id,
                    ToolId::Hermes,
                    backup_path_id.clone(),
                    ToolRestorePointKind::OperationRollback,
                );
                BackupService::capture_tool_file_under_lock(
                    database,
                    paths,
                    store,
                    &rollback,
                    &target,
                    &backup_guard,
                )?;
            }
            database.set_config_pending_phase(request.operation_id, "prepared")?;
            // 备份或外部密钥链调用期间的凭据变化必须在明文暂存前拒绝。
            safety.verify(&cancel)?;
            database.set_config_pending_phase(request.operation_id, "publishing")?;
            hermes::write_memory_with_lock(paths, &request, &target_lock)
        })();
        let result = match publication {
            Ok(result) => result,
            Err(error) => {
                let _ = database.mark_config_pending_recovery(request.operation_id, &error);
                return Err(error);
            }
        };
        let file_path = target
            .to_str()
            .ok_or_else(|| CommandError::invalid("Hermes 目标路径编码无效"))?;
        if let Err(error) = database
            .mark_config_file_published(request.operation_id, file_path, &result.content_hash)
            .and_then(|_| safety.verify(&cancel))
            .and_then(|_| {
                database.set_config_pending_phase(request.operation_id, "files_published")
            })
            .and_then(|_| {
                database.transaction(|transaction| {
                    safety.verify_in_transaction(transaction, &cancel)?;
                    Database::complete_config_pending_in_transaction(
                        transaction,
                        request.operation_id,
                        &request_hash,
                        "committed",
                        None,
                    )?;
                    safety.verify_in_transaction(transaction, &cancel)
                })
            })
        {
            let _ = database.mark_config_pending_recovery(request.operation_id, &error);
            return Err(error);
        }
        Ok(result)
    }
}
