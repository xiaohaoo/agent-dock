use super::{PublicationIntent, read_intent};
use crate::{
    domain::{
        CommandError, ErrorCode, ToolId, backup::ToolRestorePointPlan,
        mcp::tool_sync::McpToolOwnership, portable_snapshot::PortableSkillFile,
        project::ProjectApplyResult, prompt_sync::PromptSyncManifest, unix_millis,
    },
    repository::{Database, ProjectApplyPlan, ProjectPublicationFile},
};
use rusqlite::{OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};

// 完成收据包含原意图、结果和归属；写入与重放必须采用相同预算。
const MAX_COMPLETION_BYTES: usize = 16 * 1024 * 1024;

/// 只保存既有原生归属格式，不保存文件正文、Prompt 正文或凭据值。
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProjectNativeReceipts {
    pub mcp_ownership_list: Vec<McpToolOwnership>,
    pub prompt_manifest_list: Vec<PromptSyncManifest>,
    pub skill_ownership_list: Vec<ProjectSkillOwnership>,
}

/// 项目提交后保留的 Skills 目录归属摘要；只包含清单和哈希，不包含文件正文。
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ProjectSkillOwnership {
    pub tool_id: ToolId,
    pub skill_id: uuid::Uuid,
    pub target_path: String,
    pub file_list: Vec<PortableSkillFile>,
    pub source_hash: String,
    pub target_hash: String,
}

impl Database {
    /// 首次执行的原ID重试必须核对完整请求与预检意图，待完成操作不在此处续交。
    pub(crate) fn project_publication_start_result(
        &self,
        request: &crate::domain::project::ProjectNativeApplyRequest,
    ) -> Result<Option<ProjectApplyResult>, CommandError> {
        self.transaction(|transaction| {
            let row: Option<(String, Option<String>)> = transaction.query_row(
                "SELECT status,CASE WHEN length(CAST(cursor_json AS BLOB))<=?2 THEN cursor_json END FROM operations WHERE operation_id=?1",
                params![request.application.operation_id.to_string(), MAX_COMPLETION_BYTES as u64],
                |row| Ok((row.get(0)?, row.get(1)?)),
            ).optional()?;
            let Some((status, cursor)) = row else { return Ok(None) };
            let cursor: serde_json::Value = serde_json::from_str(&cursor.ok_or_else(|| CommandError::conflict("项目操作记录超过大小上限"))?)
                .map_err(|_| CommandError::conflict("项目操作记录无法读取"))?;
            let intent: PublicationIntent = serde_json::from_value(cursor["targetState"]["projectPublicationIntent"].clone())
                .map_err(|_| CommandError::new(ErrorCode::OperationIdConflict, "原操作ID已用于其他业务"))?;
            if intent.version != 1
                || super::request_hash(&intent.request)? != super::request_hash(&request.application)?
                || super::request_hash(&intent)? != request.expected_intent_hash
            {
                return Err(CommandError::new(ErrorCode::OperationIdConflict, "原项目操作请求或确认意图不同"));
            }
            if status == "committed" {
                return completed_result(transaction, &intent)?.map(Some)
                    .ok_or_else(|| CommandError::conflict("项目完成结果不完整"));
            }
            Err(CommandError::new(ErrorCode::RecoveryRequired, "原项目操作尚未完成或已回滚，请查看状态并明确续交或回滚"))
        })
    }

    pub(crate) fn project_first_restore_point(
        &self,
        file: &ProjectPublicationFile,
    ) -> Result<Option<ToolRestorePointPlan>, CommandError> {
        self.transaction(|transaction| {
            let first = crate::repository::provider_switch_repository::read_first_restore_point(transaction, &file.tool_id, &file.path_id)?;
            let existing_count: u64 = transaction.query_row(
                "SELECT COUNT(*) FROM backup_records WHERE tool_id=?1 AND (source_path_id=?2 OR (?3 AND source_path_id=?2 COLLATE NOCASE)) AND backup_type='tool_first_write'",
                params![file.tool_id.as_str(), file.path_id, cfg!(windows) && file.path_id.starts_with(&format!("{}.skill.", file.tool_id.as_str()))], |row| row.get(0),
            )?;
            if existing_count > 1 || (existing_count == 1 && first.is_none()) {
                return Err(CommandError::new(ErrorCode::BackupUnavailable, "项目已有首写恢复点不可核验或不唯一，禁止用当前文件替代原始依据"));
            }
            if let Some(first) = &first {
                let indexed: bool = transaction.query_row(
                    "SELECT EXISTS(SELECT 1 FROM backup_records WHERE id=?1 AND backup_path=?2 AND envelope_version=1)",
                    params![first.backup_id.to_string(), first.relative_path()], |row| row.get(0),
                )?;
                if !indexed { return Err(CommandError::new(ErrorCode::BackupUnavailable, "项目首写恢复点索引不一致")); }
            }
            Ok(first)
        })
    }

    /// 续交重试优先读取最终收据，不再依赖原来源、文件或密钥链。
    pub(crate) fn completed_project_publication_recovery(
        &self,
        operation_id: uuid::Uuid,
    ) -> Result<Option<ProjectApplyResult>, CommandError> {
        self.transaction(|transaction| {
            let cursor: Option<Option<String>> = transaction.query_row(
                "SELECT CASE WHEN length(CAST(cursor_json AS BLOB))<=?2 THEN cursor_json END FROM operations WHERE operation_id=?1 AND operation_kind='config_publish' AND owner_kind='project' AND status='committed'",
                params![operation_id.to_string(), MAX_COMPLETION_BYTES as u64], |row| row.get(0),
            ).optional()?;
            let Some(cursor) = cursor else { return Ok(None) };
            let cursor: serde_json::Value = serde_json::from_str(&cursor.ok_or_else(|| CommandError::conflict("项目完成收据超过大小上限"))?)
                .map_err(|_| CommandError::conflict("项目完成收据无法读取"))?;
            let intent: PublicationIntent = serde_json::from_value(cursor["targetState"]["projectPublicationIntent"].clone())
                .map_err(|_| CommandError::conflict("项目完成收据缺少原生发布意图"))?;
            if intent.version != 1 || intent.request.operation_id != operation_id {
                return Err(CommandError::conflict("项目完成意图身份或版本不一致"));
            }
            // 重放只验证持久意图和完成摘要，不重新解析已变化或已删除的工具路径。
            completed_result(transaction, &intent)?.map(Some)
                .ok_or_else(|| CommandError::conflict("项目完成结果不完整"))
        })
    }

    pub(crate) fn completed_project_publication(
        &self,
        plan: &ProjectApplyPlan,
        file_list: &[ProjectPublicationFile],
    ) -> Result<Option<ProjectApplyResult>, CommandError> {
        let intent = PublicationIntent::from_plan(plan, file_list)?;
        self.transaction(|transaction| completed_result(transaction, &intent))
    }

    /// 调用方持有全部目标锁及凭据锁，verify 在事务前后核对真实文件与凭据。
    /// 此入口不能通过通用配置完成函数调用，也不接受 IPC 归属正文。
    pub(crate) fn commit_project_publication(
        &self,
        plan: &ProjectApplyPlan,
        file_list: &[ProjectPublicationFile],
        receipts: &ProjectNativeReceipts,
        verify: impl Fn(&Transaction<'_>) -> Result<(), CommandError>,
    ) -> Result<ProjectApplyResult, CommandError> {
        let expected = PublicationIntent::from_plan(plan, file_list)?;
        self.transaction(|transaction| {
            if let Some(result) = completed_result(transaction, &expected)? {
                return Ok(result);
            }
            let (stored, operation) = read_intent(transaction, plan.request.operation_id)?;
            if super::request_hash(&stored)? != super::request_hash(&expected)?
                || !matches!(operation.status, crate::domain::operation::OperationStatus::Running)
            {
                return Err(CommandError::conflict("项目联合提交与原发布意图或阶段不一致"));
            }
            let ready: bool = transaction.query_row(
                "SELECT EXISTS(SELECT 1 FROM pending_operations p JOIN operations o USING(operation_id) WHERE p.operation_id=?1 AND p.phase='files_published' AND o.phase='files_published' AND NOT EXISTS(SELECT 1 FROM pending_operation_files f WHERE f.operation_id=p.operation_id AND f.phase<>'published'))",
                [plan.request.operation_id.to_string()], |row| row.get(0),
            )?;
            if !ready {
                return Err(CommandError::conflict("项目全部文件尚未形成发布读回收据"));
            }
            super::revalidate_prepared_plan(transaction, plan)?;
            verify(transaction)?;
            let now = unix_millis()?;
            for file in &expected.file_list {
                record_file_snapshot(transaction, plan, file, now)?;
            }
            super::super::apply_internal_project_snapshot(transaction, plan.snapshot())?;

            // 原生节点不含版本号；归属应反映同事务提交后的实际绑定版本。
            let mut receipt_value = serde_json::to_value(receipts)
                .map_err(|_| CommandError::internal("项目归属收据无法编码"))?;
            for entry in receipt_value["mcpOwnershipList"].as_array_mut()
                .ok_or_else(|| CommandError::internal("项目 MCP 归属集合无效"))? {
                let source = &entry["source"];
                let revision: Option<u64> = transaction.query_row(
                    "SELECT revision FROM mcp_bindings WHERE mcp_id=?1 AND tool_id=?2",
                    params![source["mcpId"].as_str(), source["toolId"].as_str()], |row| row.get(0),
                ).optional()?;
                if let Some(revision) = revision {
                    entry["source"]["bindingRevision"] = revision.into();
                }
            }
            let result = ProjectApplyResult {
                status: "committed".into(),
                native_projection_pending: false,
                native_projection_block_reason: None,
                ..plan.review.clone()
            };
            let result_json = serde_json::to_string(&result)
                .map_err(|_| CommandError::internal("项目联合提交结果无法编码"))?;
            let receipt_json = receipt_value.to_string();
            let intent_hash = super::request_hash(&expected)?;
            let cursor_size: u64 = transaction.query_row(
                "SELECT length(CAST(json_set(cursor_json,'$.result',json(?2),'$.projectNativeReceipts',json(?3),'$.projectCompletionIntentHash',?4) AS BLOB)) FROM operations WHERE operation_id=?1",
                params![plan.request.operation_id.to_string(), result_json, receipt_json, intent_hash],
                |row| row.get(0),
            )?;
            if cursor_size > MAX_COMPLETION_BYTES as u64 {
                return Err(CommandError::new(ErrorCode::BodyTooLarge, "项目完成收据超过 16 MiB 上限"));
            }
            transaction.execute(
                "INSERT INTO config_operation_results(operation_id,tool_id,request_hash,result,revision,completed_at) VALUES(?1,NULL,?2,'committed',NULL,?3)",
                params![plan.request.operation_id.to_string(), plan.request_hash, now],
            )?;
            let changed = transaction.execute(
                "UPDATE operations SET phase='completed',status='committed',recovery_state='completed',cancellable=0,error_code=NULL,error_message=NULL,completed_at=?2,updated_at=?2,cursor_json=json_set(cursor_json,'$.result',json(?3),'$.projectNativeReceipts',json(?4),'$.projectCompletionIntentHash',?5) WHERE operation_id=?1 AND status='running' AND phase='files_published'",
                params![plan.request.operation_id.to_string(), now, result_json, receipt_json, intent_hash],
            )?;
            if changed != 1 {
                return Err(CommandError::conflict("项目操作在联合提交期间变化"));
            }
            transaction.execute("DELETE FROM pending_operations WHERE operation_id=?1", [plan.request.operation_id.to_string()])?;
            verify(transaction)?;
            Ok(result)
        })
    }
}

fn completed_result(
    transaction: &Transaction<'_>,
    intent: &PublicationIntent,
) -> Result<Option<ProjectApplyResult>, CommandError> {
    let record: Option<(Option<String>, String, String)> = transaction.query_row(
        "SELECT CASE WHEN length(CAST(o.cursor_json AS BLOB))<=?3 THEN o.cursor_json END,r.request_hash,r.result FROM operations o JOIN config_operation_results r USING(operation_id) WHERE o.operation_id=?1 AND o.operation_kind='config_publish' AND o.owner_kind='project' AND o.owner_id=?2 AND o.status='committed' AND o.phase='completed' AND r.tool_id IS NULL AND r.revision IS NULL",
        params![intent.request.operation_id.to_string(), intent.request.project_id.to_string(), MAX_COMPLETION_BYTES as u64],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    ).optional()?;
    let Some((cursor, hash, status)) = record else {
        return Ok(None);
    };
    let cursor = cursor.ok_or_else(|| CommandError::conflict("项目完成收据超过大小上限"))?;
    let cursor: serde_json::Value = serde_json::from_str(&cursor)
        .map_err(|_| CommandError::conflict("项目完成收据无法读取"))?;
    if status != "committed"
        || hash != super::request_hash(&intent.request)?
        || cursor["requestHash"].as_str() != Some(hash.as_str())
        || cursor["projectCompletionIntentHash"].as_str()
            != Some(super::request_hash(intent)?.as_str())
    {
        return Err(CommandError::new(
            ErrorCode::OperationIdConflict,
            "项目完成收据与原发布意图不一致",
        ));
    }
    let result: ProjectApplyResult = serde_json::from_value(cursor["result"].clone())
        .map_err(|_| CommandError::conflict("项目完成结果无法读取"))?;
    if result.operation_id != intent.request.operation_id
        || result.project_id != intent.request.project_id
        || result.snapshot_id != intent.request.snapshot_id
        || result.status != "committed"
        || result.native_projection_pending
        || result.native_projection_block_reason.is_some()
    {
        return Err(CommandError::conflict("项目完成结果身份或状态不一致"));
    }
    Ok(Some(result))
}

pub(super) fn indexed_file_restore_points(
    transaction: &Transaction<'_>,
    plan: &ProjectApplyPlan,
    file: &ProjectPublicationFile,
) -> Result<(Option<ToolRestorePointPlan>, Vec<ToolRestorePointPlan>), CommandError> {
    let changed = file.before_exists && (!file.after_exists || file.before_hash != file.after_hash);
    let first = crate::repository::provider_switch_repository::read_first_restore_point(
        transaction,
        &file.tool_id,
        &file.path_id,
    )?;
    let first_count: u64 = transaction.query_row(
        "SELECT COUNT(*) FROM backup_records WHERE tool_id=?1 AND (source_path_id=?2 OR (?3 AND source_path_id=?2 COLLATE NOCASE)) AND backup_type='tool_first_write'",
        params![file.tool_id.as_str(), file.path_id, cfg!(windows) && file.path_id.starts_with(&format!("{}.skill.", file.tool_id.as_str()))],
        |row| row.get(0),
    )?;
    if first_count > 1 || (first_count == 1 && first.is_none()) {
        return Err(CommandError::new(
            ErrorCode::BackupUnavailable,
            "项目历史首写恢复点不可核验或不唯一",
        ));
    }
    if let Some(first) = &first {
        let indexed: bool = transaction.query_row(
            "SELECT EXISTS(SELECT 1 FROM backup_records WHERE id=?1 AND backup_path=?2 AND envelope_version=1)",
            params![first.backup_id.to_string(),first.relative_path()], |row| row.get(0),
        )?;
        if !indexed {
            return Err(CommandError::new(
                ErrorCode::BackupUnavailable,
                "项目首写恢复点路径或信封版本不一致",
            ));
        }
    }
    let mut point_list = Vec::new();
    if changed {
        let (json, rollback_id): (Option<String>, Option<String>) = transaction.query_row(
            "SELECT CASE WHEN length(CAST(backup_plan_json AS BLOB))<=65536 THEN backup_plan_json END,rollback_backup_id FROM pending_operation_files WHERE operation_id=?1 AND file_path=?2",
            params![plan.request.operation_id.to_string(), file.file_path], |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let json = json.ok_or_else(|| {
            CommandError::new(ErrorCode::BackupUnavailable, "项目恢复点计划超过大小上限")
        })?;
        let backup_list: Vec<ToolRestorePointPlan> = serde_json::from_str(&json)
            .map_err(|_| CommandError::new(ErrorCode::BackupUnavailable, "项目恢复点计划损坏"))?;
        if !(1..=2).contains(&backup_list.len()) {
            return Err(CommandError::new(
                ErrorCode::BackupUnavailable,
                "项目恢复点计划数量无效",
            ));
        }
        let mut type_set = std::collections::HashSet::new();
        for backup in &backup_list {
            backup.validate()?;
            let indexed: bool = transaction.query_row(
                "SELECT EXISTS(SELECT 1 FROM backup_records WHERE id=?1 AND operation_id=?2 AND tool_id=?3 AND source_path_id=?4 AND backup_type=?5 AND content_hash=?6 AND file_size=?7 AND keychain_ref_json=?8 AND backup_path=?9 AND envelope_version=1 AND storage_format='encrypted' AND key_wrap_mode='keychain' AND verified_at IS NOT NULL)",
                params![backup.backup_id.to_string(), plan.request.operation_id.to_string(), file.tool_id.as_str(), file.path_id, backup.backup_type.as_str(), backup.envelope_hash, backup.file_size, serde_json::to_string(&backup.keychain_ref).map_err(|_| CommandError::internal("恢复点引用无法编码"))?,backup.relative_path()],
                |row| row.get(0),
            )?;
            if !indexed
                || backup.operation_id != plan.request.operation_id
                || backup.tool_id != file.tool_id
                || backup.path_id != file.path_id
                || !matches!(
                    backup.backup_type,
                    crate::domain::backup::ToolRestorePointKind::ToolFirstWrite
                        | crate::domain::backup::ToolRestorePointKind::OperationRollback
                )
                || !type_set.insert(backup.backup_type.as_str())
            {
                return Err(CommandError::new(
                    ErrorCode::BackupUnavailable,
                    "项目恢复点未封存或索引不一致",
                ));
            }
        }
        if first.is_none()
            || !backup_list.iter().any(|backup| {
                backup.backup_type == crate::domain::backup::ToolRestorePointKind::OperationRollback
                    && Some(backup.backup_id.to_string()) == rollback_id
            })
        {
            return Err(CommandError::new(
                ErrorCode::BackupUnavailable,
                "项目首写或操作回滚恢复点缺失",
            ));
        }
        point_list = backup_list;
    }
    Ok((first, point_list))
}

fn record_file_snapshot(
    transaction: &Transaction<'_>,
    plan: &ProjectApplyPlan,
    file: &ProjectPublicationFile,
    now: i64,
) -> Result<(), CommandError> {
    let changed = !file.after_exists || !file.before_exists || file.before_hash != file.after_hash;
    let (first, _) = indexed_file_restore_points(transaction, plan, file)?;
    let source = plan
        .publication_sources()
        .and_then(|sources| {
            sources
                .tool_list()
                .iter()
                .find(|source| source.tool.tool_id == file.tool_id)
        })
        .ok_or_else(|| CommandError::conflict("项目文件快照来源缺失"))?;
    let mut stored_path = None;
    for snapshot in &source.file_snapshot_list {
        let snapshot: serde_json::Value = serde_json::from_slice(snapshot.bytes())
            .map_err(|_| CommandError::conflict("工具文件快照记录损坏"))?;
        let path = snapshot["filePath"]
            .as_str()
            .ok_or_else(|| CommandError::conflict("工具文件快照缺少目标路径"))?;
        if crate::platform::lock::normalize_target_path(std::path::Path::new(path))?
            == file.file_path
        {
            if stored_path.is_some() {
                return Err(CommandError::conflict("工具文件快照包含重复目标身份"));
            }
            stored_path = Some(path.to_owned());
        }
    }
    // 来源已在同一事务重新核对；保留旧键更新，避免为同一文件留下陈旧的别名快照。
    let snapshot_path = stored_path.as_deref().unwrap_or(&file.file_path);
    let revision: Option<u64> = transaction
        .query_row(
            "SELECT revision FROM tool_snapshots WHERE tool_id=?1 AND file_path=?2",
            params![file.tool_id.as_str(), snapshot_path],
            |row| row.get(0),
        )
        .optional()?;
    if revision.is_some_and(|value| value >= i64::MAX as u64) {
        return Err(CommandError::conflict("项目文件快照版本达到上限"));
    }
    let projection = if file.path_id.ends_with(".prompt_user") {
        "prompt-markdown-v1"
    } else {
        "project-native-v1"
    };
    if !file.after_exists {
        transaction.execute(
            "DELETE FROM tool_snapshots WHERE tool_id=?1 AND file_path=?2",
            params![file.tool_id.as_str(), snapshot_path],
        )?;
        return Ok(());
    }
    transaction.execute(
        "INSERT INTO tool_snapshots(tool_id,file_path,file_hash,desired_hash,projection_version,last_written_at,last_verified_at,revision,restore_backup_id,sync_status) VALUES(?1,?2,?3,?3,?4,?5,?6,1,?7,'synced') ON CONFLICT(tool_id,file_path) DO UPDATE SET file_hash=?3,desired_hash=?3,projection_version=?4,last_written_at=COALESCE(?5,last_written_at),last_verified_at=?6,revision=revision+1,restore_backup_id=?7,sync_status='synced'",
        params![file.tool_id.as_str(), snapshot_path, file.after_hash, projection, changed.then_some(now), now, first.map(|backup| backup.backup_id.to_string())],
    )?;
    Ok(())
}
