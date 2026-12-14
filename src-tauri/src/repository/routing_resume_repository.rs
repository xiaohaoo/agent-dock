use super::{Database, provider_repository::request_hash};
use crate::domain::{
    CommandError, ErrorCode, ToolId,
    routing_takeover::{
        RoutingRestoreRequest, RoutingResumePlan, RoutingTakeoverRecord, RoutingTakeoverRequest,
    },
    unix_millis,
};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::Value;
use uuid::Uuid;

fn read_intent_list(connection: &Connection) -> Result<Vec<Value>, CommandError> {
    let json: Option<String> = connection
        .query_row(
            "SELECT value_json FROM settings WHERE key='routing.restore_modes'",
            [],
            |row| row.get(0),
        )
        .optional()?;
    let intent_list = json
        .map(|json| serde_json::from_str::<Vec<Value>>(&json))
        .transpose()
        .map_err(|_| CommandError::new(ErrorCode::RecoveryRequired, "路由恢复意图无法解析"))?
        .unwrap_or_default();
    for intent in &intent_list {
        let tool_id = intent
            .get("toolId")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                CommandError::new(ErrorCode::RecoveryRequired, "路由恢复意图缺少工具标识")
            })?;
        let mode = intent.get("mode").and_then(Value::as_str).ok_or_else(|| {
            CommandError::new(ErrorCode::RecoveryRequired, "路由恢复意图缺少模式")
        })?;
        super::routing_repository::validate_restore_intent_tool(tool_id, mode)?;
    }
    Ok(intent_list)
}

pub(super) fn prepare_resume_plan(
    transaction: &Transaction<'_>,
    restore: &RoutingRestoreRequest,
    record: &RoutingTakeoverRecord,
    after_hash: &str,
) -> Result<(), CommandError> {
    let mut intent_list = read_intent_list(transaction)?;
    let mut has_plan = false;
    for intent in &mut intent_list {
        if intent["toolId"] != "codex" || intent.get("nativeTakeoverOperationId").is_none() {
            continue;
        }
        if has_plan
            || intent["nativeTakeoverOperationId"] != record.request.operation_id.to_string()
            || intent["bindingRevision"] != record.binding_revision
            || intent["currentProviderId"] != record.request.provider_id.to_string()
            || intent["mode"] != "routing"
        {
            return Err(CommandError::conflict("原生恢复意图与活动接管不一致"));
        }
        let expected_binding_revision = record
            .binding_revision
            .checked_add(1)
            .ok_or_else(|| CommandError::conflict("原生路由绑定修订达到上限"))?;
        let plan = RoutingResumePlan {
            format_version: 1,
            previous_takeover_operation_id: record.request.operation_id,
            restore_operation_id: restore.operation_id,
            file_path: record.file_path.clone(),
            request: RoutingTakeoverRequest {
                operation_id: Uuid::new_v4(),
                expected_binding_revision,
                expected_token_revision: record.token.revision,
                expected_config_hash: after_hash.into(),
                ..record.request.clone()
            },
        };
        plan.validate()?;
        let plan_json = serde_json::to_value(&plan)
            .map_err(|_| CommandError::internal("原生重接管计划无法编码"))?;
        intent["nativeResumePlan"] = plan_json.clone();
        transaction.execute(
            "UPDATE operations SET cursor_json=json_set(cursor_json,'$.routingResumePlan',json(?2)) WHERE operation_id=?1",
            params![restore.operation_id.to_string(), plan_json.to_string()],
        )?;
        has_plan = true;
    }
    if has_plan {
        let revision = super::routing_repository::next_setting_revision(
            transaction,
            "routing.restore_modes",
            "路由恢复意图版本已达上限",
        )?;
        transaction.execute(
            "UPDATE settings SET value_json=?1,revision=?2,updated_at=?3 WHERE key='routing.restore_modes'",
            params![serde_json::Value::Array(intent_list).to_string(), revision, unix_millis()?],
        )?;
    }
    Ok(())
}

pub(super) fn read_resume_plan(
    connection: &Connection,
) -> Result<Option<RoutingResumePlan>, CommandError> {
    let intent_list = read_intent_list(connection)?;
    let mut plan = None;
    let mut has_native_intent = false;
    for intent in &intent_list {
        if intent.get("nativeTakeoverOperationId").is_none() {
            continue;
        }
        if has_native_intent || intent["toolId"] != "codex" || intent["mode"] != "routing" {
            return Err(CommandError::conflict(
                "原生路由恢复意图重复或工具模式不支持",
            ));
        }
        has_native_intent = true;
        if intent.get("nativeResumePlan").is_none() {
            let is_active: bool = connection.query_row(
                "SELECT EXISTS(SELECT 1 FROM settings WHERE key='routing.active_takeover.codex' AND json_extract(value_json,'$.request.operationId')=?1)",
                [intent["nativeTakeoverOperationId"].as_str()], |row| row.get(0),
            )?;
            if is_active {
                continue;
            }
        }
        let current: RoutingResumePlan =
            serde_json::from_value(intent.get("nativeResumePlan").cloned().ok_or_else(|| {
                CommandError::new(
                    ErrorCode::RecoveryRequired,
                    "历史原生恢复意图缺少已提交的重接管计划，请重新审查",
                )
            })?)
            .map_err(|_| {
                CommandError::new(ErrorCode::RecoveryRequired, "原生重接管计划无法解析")
            })?;
        current.validate()?;
        if intent["nativeTakeoverOperationId"] != current.previous_takeover_operation_id.to_string()
            || intent["currentProviderId"] != current.request.provider_id.to_string()
            || intent["bindingRevision"]
                .as_u64()
                .and_then(|revision| revision.checked_add(1))
                != Some(current.request.expected_binding_revision)
        {
            return Err(CommandError::conflict("原生重接管计划与恢复意图不一致"));
        }
        let previous = super::routing_takeover_repository::read_committed_record(
            connection,
            current.previous_takeover_operation_id,
        )?;
        if previous.request.provider_id != current.request.provider_id
            || previous.request.model_id != current.request.model_id
            || previous.request.listen_port != current.request.listen_port
            || previous.binding_revision.checked_add(1)
                != Some(current.request.expected_binding_revision)
            || previous.token.revision != current.request.expected_token_revision
            || previous.file_path != current.file_path
        {
            return Err(CommandError::conflict(
                "原生重接管计划与原接管完成记录不一致",
            ));
        }
        let completed: Option<(String, String, String)> = connection.query_row(
            "SELECT o.cursor_json,r.request_hash,json_extract(o.cursor_json,'$.targetState.routingRestoreRequest') FROM operations o JOIN config_operation_results r USING(operation_id) WHERE o.operation_id=?1 AND o.status='committed' AND o.phase='completed' AND r.tool_id='codex' AND r.result='committed' AND r.revision=?2",
            params![current.restore_operation_id.to_string(),current.request.expected_binding_revision],
            |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?)),
        ).optional()?;
        let (cursor_json, restore_hash, restore_json) = completed.ok_or_else(|| {
            CommandError::new(ErrorCode::RecoveryRequired, "原生直连恢复完成收据缺失")
        })?;
        let cursor: Value = serde_json::from_str(&cursor_json)
            .map_err(|_| CommandError::conflict("原生直连恢复记录损坏"))?;
        let restore: RoutingRestoreRequest = serde_json::from_str(&restore_json)
            .map_err(|_| CommandError::conflict("原生直连恢复请求损坏"))?;
        restore.validate()?;
        if restore.operation_id != current.restore_operation_id
            || restore.takeover_operation_id != current.previous_takeover_operation_id
            || restore.expected_binding_revision != previous.binding_revision
            || request_hash(&restore)? != restore_hash
            || cursor["routingResumePlan"] != intent["nativeResumePlan"]
            || cursor["targetState"]["filePath"] != current.file_path
            || cursor["targetState"]["afterHash"] != current.request.expected_config_hash
        {
            return Err(CommandError::conflict("原生重接管计划与直连恢复收据不一致"));
        }
        let direct_provider_id = intent["directProviderId"]
            .as_str()
            .ok_or_else(|| CommandError::conflict("原生恢复意图缺少直连Provider"))?;
        let matches: bool = connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM tool_bindings b JOIN tool_snapshots s ON s.tool_id=b.tool_id WHERE b.tool_id='codex' AND b.mode='direct' AND b.revision=?1 AND b.current_provider_id=?2 AND b.direct_provider_id=?2 AND b.route_provider_id=?3 AND s.file_path=?4 AND s.file_hash=?5 AND s.desired_hash=?5 AND s.projection_version=?6 AND s.restore_backup_id=?7 AND s.sync_status='synced' AND s.last_verified_at IS NOT NULL)",
            params![current.request.expected_binding_revision,direct_provider_id,current.request.provider_id.to_string(),current.file_path,current.request.expected_config_hash,format!("codex-direct-restored-v1:{}",current.request.expected_binding_revision),previous.restore_point.backup_id.to_string()], |row| row.get(0),
        )?;
        if !matches
            || super::route_token_repository::read_current(connection, &ToolId::Codex)?
                != Some(previous.token)
        {
            return Err(CommandError::conflict("原生直连绑定、令牌或恢复快照已变化"));
        }
        let is_terminal: bool = connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM config_operation_results WHERE operation_id=?1)",
            [current.request.operation_id.to_string()],
            |row| row.get(0),
        )?;
        if is_terminal {
            return Err(CommandError::new(
                ErrorCode::RecoveryRequired,
                "原生重接管计划已有终态，需重新审查，不能自动创建新操作绕过",
            ));
        }
        plan = Some(current);
    }
    Ok(plan)
}

pub(super) fn commit_resume_intent(
    transaction: &Transaction<'_>,
    plan: &RoutingResumePlan,
    revision: u64,
) -> Result<(), CommandError> {
    let mut intent_list = read_intent_list(transaction)?;
    let mut changed = false;
    for intent in &mut intent_list {
        if intent["toolId"] != "codex" {
            continue;
        }
        if changed
            || intent["nativeResumePlan"]
                != serde_json::to_value(plan)
                    .map_err(|_| CommandError::internal("原生计划无法编码"))?
        {
            return Err(CommandError::conflict("原生重接管意图在提交前变化"));
        }
        let object = intent
            .as_object_mut()
            .ok_or_else(|| CommandError::conflict("原生意图格式无效"))?;
        object.remove("nativeResumePlan");
        object.insert(
            "nativeTakeoverOperationId".into(),
            Value::String(plan.request.operation_id.to_string()),
        );
        object.insert("bindingRevision".into(), Value::from(revision));
        changed = true;
    }
    if !changed {
        return Err(CommandError::conflict("原生重接管意图已丢失"));
    }
    let revision = super::routing_repository::next_setting_revision(
        transaction,
        "routing.restore_modes",
        "路由恢复意图版本已达上限",
    )?;
    transaction.execute("UPDATE settings SET value_json=?1,revision=?2,updated_at=?3 WHERE key='routing.restore_modes'",params![Value::Array(intent_list).to_string(),revision,unix_millis()?])?;
    Ok(())
}

impl Database {
    pub(crate) fn routing_resume_plan(&self) -> Result<Option<RoutingResumePlan>, CommandError> {
        self.transaction(|transaction| read_resume_plan(transaction))
    }
}
