use super::{
    Database,
    provider_repository::{operation_result, request_hash, store_operation},
};
use crate::domain::{CommandError, ErrorCode, sync_target::*, unix_millis};
use rusqlite::{Connection, OptionalExtension, params};
use uuid::Uuid;

pub(super) fn read_record(
    connection: &Connection,
    target_id: Uuid,
) -> Result<Option<(SyncTargetRecord, u64)>, CommandError> {
    let row: Option<(String, u64)> = connection
        .query_row(
            "SELECT value_json,revision FROM settings WHERE key=?1",
            [format!("sync.target.{target_id}")],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    row.map(|(json, revision)| {
        let record: SyncTargetRecord =
            serde_json::from_str(&json).map_err(|_| CommandError::internal("同步目标格式无效"))?;
        record.config.validate()?;
        for binding in &record.credential_ref_list {
            validate_sync_binding(binding, target_id)?;
            if record.config.slot_kind(&binding.slot).as_ref() != Some(&binding.kind) {
                return Err(CommandError::internal("同步凭据与目标配置不匹配"));
            }
        }
        Ok((record, revision))
    })
    .transpose()
}

fn pending(connection: &Connection, target_id: Uuid) -> Result<bool, CommandError> {
    Ok(connection.query_row("SELECT EXISTS(SELECT 1 FROM credential_pending_operations WHERE owner_kind='sync' AND owner_id=?1)", [target_id.to_string()], |row| row.get(0))?)
}

pub(super) fn ensure_idle(connection: &Connection, target_id: Uuid) -> Result<(), CommandError> {
    ensure_idle_with_parent(connection, target_id, None)
}

pub(super) fn ensure_idle_for_operation(
    connection: &Connection,
    target_id: Uuid,
    operation_id: Uuid,
) -> Result<(), CommandError> {
    let parent =
        super::sync_execution_repository::parent_for_child(connection, target_id, operation_id)?;
    ensure_idle_with_parent(connection, target_id, parent)
}

fn ensure_idle_with_parent(
    connection: &Connection,
    target_id: Uuid,
    allowed_parent: Option<Uuid>,
) -> Result<(), CommandError> {
    if pending(connection, target_id)? {
        return Err(CommandError::new(
            ErrorCode::RecoveryRequired,
            "同步目标有待恢复的凭据操作，请先恢复",
        ));
    }
    let referenced: bool = connection.query_row("SELECT EXISTS(SELECT 1 FROM operations WHERE operation_kind='sync' AND owner_kind='sync' AND owner_id=?1 AND (status NOT IN ('completed','committed','failed','cancelled','rolled_back') OR recovery_state IN ('pending','required')))", [target_id.to_string()], |row| row.get(0))?;
    if referenced {
        return Err(CommandError::new(
            ErrorCode::OperationInProgress,
            "同步目标仍有进行中或待恢复的同步操作",
        ));
    }
    let remote_cleanup: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM operations cleanup JOIN operations publication ON publication.operation_id=json_extract(cleanup.cursor_json,'$.request.publicationOperationId') WHERE cleanup.operation_kind='sync' AND cleanup.owner_kind='app' AND json_extract(cleanup.cursor_json,'$.action')='sync_remote_archive_cleanup' AND publication.owner_id=?1 AND cleanup.status NOT IN ('completed','failed','cancelled'))",
        [target_id.to_string()],
        |row| row.get(0),
    )?;
    if remote_cleanup {
        return Err(CommandError::new(
            ErrorCode::OperationInProgress,
            "该同步目标有进行中的远端归档清理，请先完成或恢复原操作",
        ));
    }
    let importing: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM operations WHERE operation_kind='sync' AND owner_kind='app' AND json_extract(cursor_json,'$.action')='portable_import_execute' AND json_extract(cursor_json,'$.request.remoteSource.download.source.targetId')=?1 AND (status NOT IN ('committed','cancelled','rolled_back') OR recovery_state<>'completed'))",
        [target_id.to_string()], |row| row.get(0),
    )?;
    if importing {
        return Err(CommandError::new(
            ErrorCode::OperationInProgress,
            "该同步目标的云端导入尚未结束，请先完成或恢复原导入",
        ));
    }
    let mut statement = connection.prepare("SELECT operation_id FROM operations WHERE operation_kind='sync' AND owner_kind='app' AND owner_id=?1 AND json_extract(cursor_json,'$.action')='sync_bidirectional_execute' AND (status NOT IN ('completed','failed','cancelled','rolled_back') OR recovery_state IN ('pending','required'))")?;
    let id_list = statement
        .query_map([target_id.to_string()], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    for id in id_list {
        let id = Uuid::parse_str(&id).map_err(|_| CommandError::conflict("同步预约身份无效"))?;
        super::sync_execution_repository::read(connection, id)?;
        if Some(id) != allowed_parent {
            return Err(CommandError::new(
                ErrorCode::OperationInProgress,
                "该目标有未完成的双向同步，请先继续或放弃原任务",
            ));
        }
    }
    Ok(())
}

fn view(
    connection: &Connection,
    target_id: Uuid,
    record: SyncTargetRecord,
    revision: u64,
) -> Result<SyncTargetView, CommandError> {
    Ok(SyncTargetView {
        target_id,
        name: record.name,
        config: record.config,
        revision,
        configured_slot_list: record
            .credential_ref_list
            .into_iter()
            .map(|binding| binding.slot)
            .collect(),
        pending: pending(connection, target_id)?,
        last_probe: super::webdav_probe_repository::last_probe(connection, target_id, revision)?,
        last_s3_probe: super::s3_probe_repository::last_probe(connection, target_id, revision)?,
    })
}

impl Database {
    pub fn sync_target_list(&self) -> Result<Vec<SyncTargetView>, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let mut statement = connection.prepare(
            "SELECT key FROM settings WHERE key GLOB 'sync.target.*' ORDER BY key LIMIT 65",
        )?;
        let key_list = statement
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        if key_list.len() > 64 {
            return Err(CommandError::internal("同步目标数量超过上限"));
        }
        let mut target_list = Vec::new();
        for key in key_list {
            let target_id = Uuid::parse_str(key.trim_start_matches("sync.target."))
                .map_err(|_| CommandError::internal("同步目标 ID 无效"))?;
            let (record, revision) = read_record(&connection, target_id)?
                .ok_or_else(|| CommandError::not_found("同步目标不存在"))?;
            target_list.push(view(&connection, target_id, record, revision)?);
        }
        target_list.sort_by(|a, b| a.name.cmp(&b.name).then(a.target_id.cmp(&b.target_id)));
        Ok(target_list)
    }

    pub(crate) fn sync_target_record(
        &self,
        target_id: Uuid,
    ) -> Result<(SyncTargetRecord, u64), CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        read_record(&connection, target_id)?
            .ok_or_else(|| CommandError::not_found("同步目标不存在"))
    }

    pub fn sync_target_pending(&self, target_id: Uuid) -> Result<bool, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        pending(&connection, target_id)
    }

    pub fn save_sync_target(
        &self,
        request: &SyncTargetWriteRequest,
    ) -> Result<SyncTargetView, CommandError> {
        self.transaction(|transaction| {
            let hash = request_hash(request)?;
            if let Some(result) = operation_result(transaction, request.operation_id, &hash)? { return Ok(result); }
            ensure_idle(transaction, request.target_id)?;
            let old = read_record(transaction, request.target_id)?;
            if old.as_ref().map(|(_, revision)| *revision).unwrap_or(0) != request.expected_revision { return Err(CommandError::conflict("同步目标已变化，请重新加载")); }
            if old.is_none() {
                let count: u64 = transaction.query_row("SELECT count(*) FROM settings WHERE key GLOB 'sync.target.*'", [], |row| row.get(0))?;
                if count >= 64 { return Err(CommandError::invalid("最多保存 64 个同步目标")); }
            }
            if let Some((record, _)) = &old { if !record.credential_ref_list.is_empty() && !record.config.same_credential_owner(&request.config) { return Err(CommandError::new(ErrorCode::CredentialConflict, "修改同步端点、认证方式或账号前请先清空凭据")); } }
            let record = SyncTargetRecord { name: request.name.trim().into(), config: request.config.clone(), credential_ref_list: old.map(|(record, _)| record.credential_ref_list).unwrap_or_default() };
            let now = unix_millis()?;
            let revision = request.expected_revision + 1;
            transaction.execute("INSERT INTO settings(key,value_json,revision,updated_at) VALUES(?1,?2,?3,?4) ON CONFLICT(key) DO UPDATE SET value_json=excluded.value_json,revision=excluded.revision,updated_at=excluded.updated_at", params![format!("sync.target.{}", request.target_id), serde_json::to_string(&record).map_err(|_| CommandError::internal("同步目标编码失败"))?,revision,now])?;
            let result = view(transaction, request.target_id, record, revision)?;
            store_operation(transaction, request.operation_id, "sync", Some(request.target_id), &hash, &result, now)?;
            Ok(result)
        })
    }

    pub(crate) fn sync_credential_prepare(
        &self,
        plan: &SyncCredentialPlan,
    ) -> Result<(), CommandError> {
        for binding in plan.previous_ref_list.iter().chain(&plan.target_ref_list) {
            validate_sync_binding(binding, plan.target_id)?;
        }
        if plan.target_id.is_nil()
            || plan.expected_revision >= i64::MAX as u64
            || (plan.delete_owner && !plan.target_ref_list.is_empty())
        {
            return Err(CommandError::invalid("同步凭据计划无效"));
        }
        self.transaction(|transaction| {
            ensure_idle(transaction, plan.target_id)?;
            let (record, revision) = read_record(transaction, plan.target_id)?.ok_or_else(|| CommandError::not_found("同步目标不存在"))?;
            if revision != plan.expected_revision || record.credential_ref_list != plan.previous_ref_list { return Err(CommandError::conflict("同步目标或凭据已变化")); }
            for binding in &plan.target_ref_list { if record.config.slot_kind(&binding.slot).as_ref() != Some(&binding.kind) { return Err(CommandError::invalid("同步认证槽位未声明")); } }
            let exists: bool = transaction.query_row("SELECT EXISTS(SELECT 1 FROM operations WHERE operation_id=?1)", [plan.operation_id.to_string()], |row| row.get(0))?;
            if exists { return Err(CommandError::new(ErrorCode::OperationIdConflict, "凭据操作 ID 已存在")); }
            let now = unix_millis()?;
            transaction.execute("INSERT INTO operations(operation_id,operation_kind,owner_kind,owner_id,phase,status,recovery_state,cursor_json,created_at,updated_at) VALUES(?1,'credential','sync',?2,'preparing','accepted','pending',?3,?4,?4)", params![plan.operation_id.to_string(),plan.target_id.to_string(),serde_json::json!({"requestHash":plan.request_hash,"syncCredentialPlan":plan}).to_string(),now])?;
            transaction.execute("INSERT INTO credential_pending_operations(operation_id,owner_kind,owner_id,operation_type,previous_refs_json,target_refs_json,phase,created_at,updated_at) VALUES(?1,'sync',?2,?3,?4,?5,'prepared',?6,?6)", params![plan.operation_id.to_string(),plan.target_id.to_string(),if plan.delete_owner {"delete"} else {"update"},serde_json::json!(plan.previous_ref_list).to_string(),serde_json::json!(plan.target_ref_list).to_string(),now])?;
            Ok(())
        })
    }

    pub(crate) fn sync_credential_commit(
        &self,
        plan: &SyncCredentialPlan,
    ) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            let valid: bool = transaction.query_row("SELECT EXISTS(SELECT 1 FROM credential_pending_operations p JOIN operations o USING(operation_id) WHERE p.operation_id=?1 AND p.owner_kind='sync' AND p.owner_id=?2 AND p.phase='secrets_staged' AND json_extract(o.cursor_json,'$.abortRequired') IS NOT 1 AND json_extract(o.cursor_json,'$.syncCredentialPlan')=json(?3) AND p.previous_refs_json=?4 AND p.target_refs_json=?5 AND p.operation_type=?6)", params![plan.operation_id.to_string(),plan.target_id.to_string(),serde_json::json!(plan).to_string(),serde_json::json!(plan.previous_ref_list).to_string(),serde_json::json!(plan.target_ref_list).to_string(),if plan.delete_owner {"delete"} else {"update"}], |row| row.get(0))?;
            if !valid { return Err(CommandError::conflict("同步凭据提交阶段或计划不匹配")); }
            let (mut record, revision) = read_record(transaction, plan.target_id)?.ok_or_else(|| CommandError::not_found("同步目标不存在"))?;
            if revision != plan.expected_revision || record.credential_ref_list != plan.previous_ref_list { return Err(CommandError::conflict("同步目标或凭据已变化")); }
            let now = unix_millis()?;
            if plan.delete_owner {
                transaction.execute("DELETE FROM settings WHERE key=?1", [format!("sync.target.{}", plan.target_id)])?;
            } else {
                record.credential_ref_list = plan.target_ref_list.clone();
                transaction.execute("UPDATE settings SET value_json=?2,revision=?3,updated_at=?4 WHERE key=?1", params![format!("sync.target.{}", plan.target_id),serde_json::json!(record).to_string(),revision+1,now])?;
            }
            transaction.execute("UPDATE credential_pending_operations SET phase='database_committed',updated_at=?2 WHERE operation_id=?1", params![plan.operation_id.to_string(),now])?;
            transaction.execute("UPDATE operations SET phase='committing',status='committed',revision=?2,recovery_state='pending',updated_at=?3 WHERE operation_id=?1", params![plan.operation_id.to_string(),revision+1,now])?;
            Ok(())
        })
    }

    pub(crate) fn sync_credential_finish(
        &self,
        plan: &SyncCredentialPlan,
        cleanup_failed: bool,
    ) -> Result<SyncCredentialUpdateView, CommandError> {
        self.transaction(|transaction| {
            let result = SyncCredentialUpdateView { operation_id: plan.operation_id, target_id: plan.target_id, revision: plan.expected_revision + 1, cleanup_required: cleanup_failed };
            let now = unix_millis()?;
            // 更新清理结果，使恢复完成后的同 ID 重放不再返回过期的 pending 状态。
            transaction.execute("UPDATE operations SET cursor_json=json_set(cursor_json,'$.result',json(?2)),phase=?3,status=?4,cleanup_status=?5,recovery_state=?6,completed_at=?7,updated_at=?7 WHERE operation_id=?1", params![plan.operation_id.to_string(),serde_json::json!(result).to_string(),if cleanup_failed {"cleaning"} else {"completed"},if cleanup_failed {"committed"} else {"completed"},if cleanup_failed {"failed"} else {"completed"},if cleanup_failed {"pending"} else {"completed"},now])?;
            if cleanup_failed { transaction.execute("UPDATE credential_pending_operations SET phase='cleanup_required',updated_at=?2 WHERE operation_id=?1", params![plan.operation_id.to_string(),now])?; }
            else { transaction.execute("DELETE FROM credential_pending_operations WHERE operation_id=?1", [plan.operation_id.to_string()])?; }
            Ok(result)
        })
    }

    pub(crate) fn sync_credential_rollback(
        &self,
        plan: &SyncCredentialPlan,
    ) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            let (record, revision) = read_record(transaction, plan.target_id)?.ok_or_else(|| CommandError::conflict("旧同步目标不存在"))?;
            if revision != plan.expected_revision || record.credential_ref_list != plan.previous_ref_list { return Err(CommandError::conflict("无法证明旧同步凭据仍生效")); }
            let error = CommandError::new(ErrorCode::CredentialConflict,"同步凭据未完整保存，已保留旧凭据，请重新输入");
            transaction.execute("UPDATE operations SET phase='completed',status='rolled_back',cleanup_status='completed',recovery_state='completed',cursor_json=json_set(cursor_json,'$.error',json(?2)),updated_at=?3,completed_at=?3 WHERE operation_id=?1",params![plan.operation_id.to_string(),serde_json::json!(error).to_string(),unix_millis()?])?;
            transaction.execute("DELETE FROM credential_pending_operations WHERE operation_id=?1",[plan.operation_id.to_string()])?;
            Ok(())
        })
    }

    pub(crate) fn sync_credential_pending_plans(
        &self,
    ) -> Result<Vec<(SyncCredentialPlan, String, bool)>, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let mut statement = connection.prepare("SELECT p.operation_id,p.owner_id,p.operation_type,p.previous_refs_json,p.target_refs_json,p.phase,o.cursor_json FROM credential_pending_operations p JOIN operations o USING(operation_id) WHERE p.owner_kind='sync' ORDER BY p.created_at,p.operation_id")?;
        let row_list = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, String>(6)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        row_list
            .into_iter()
            .map(
                |(operation_id, owner, kind, previous, target, phase, cursor)| {
                    let cursor: serde_json::Value = serde_json::from_str(&cursor)
                        .map_err(|_| CommandError::internal("同步凭据恢复记录无效"))?;
                    let plan: SyncCredentialPlan = serde_json::from_value(
                        cursor
                            .get("syncCredentialPlan")
                            .cloned()
                            .unwrap_or_default(),
                    )
                    .map_err(|_| {
                        CommandError::new(ErrorCode::RecoveryRequired, "同步凭据计划无法读取")
                    })?;
                    if plan.operation_id.to_string() != operation_id
                        || plan.target_id.to_string() != owner
                        || plan.delete_owner != (kind == "delete")
                        || serde_json::json!(plan.previous_ref_list).to_string() != previous
                        || serde_json::json!(plan.target_ref_list).to_string() != target
                        || plan.expected_revision >= i64::MAX as u64
                        || cursor
                            .get("requestHash")
                            .and_then(serde_json::Value::as_str)
                            != Some(plan.request_hash.as_str())
                        || plan.delete_owner && !plan.target_ref_list.is_empty()
                    {
                        return Err(CommandError::new(
                            ErrorCode::RecoveryRequired,
                            "同步凭据恢复元数据不一致",
                        ));
                    }
                    for binding in plan.previous_ref_list.iter().chain(&plan.target_ref_list) {
                        validate_sync_binding(binding, plan.target_id)?;
                    }
                    Ok((
                        plan,
                        phase,
                        cursor
                            .get("abortRequired")
                            .and_then(serde_json::Value::as_bool)
                            .unwrap_or(false),
                    ))
                },
            )
            .collect()
    }
}
