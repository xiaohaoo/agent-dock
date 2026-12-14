use super::{
    Database, provider_repository::request_hash, skill_repository::insert_install_metadata,
};
use crate::{
    domain::{CommandError, ErrorCode, Page, skill::*, unix_millis},
    platform::skills::ScannedSkill,
};
use rusqlite::{OptionalExtension, params};
use uuid::Uuid;

pub(crate) struct SkillRecoveryRecord {
    pub operation_id: Uuid,
    pub skill_id: Uuid,
    pub cursor: serde_json::Value,
    pub updated_at: i64,
    pub has_metadata: bool,
}

impl Database {
    pub(crate) fn classify_interrupted_skill_installs(&self) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            transaction.execute("UPDATE operations SET status='failed',phase='failed',cancellable=0,recovery_state='none',error_code='recovery_required',error_message='Skills 版本检查中断，请明确新建检查',completed_at=?1,updated_at=?1 WHERE operation_kind='skill_install' AND owner_kind='app' AND json_extract(cursor_json,'$.action')='check' AND status IN ('accepted','running','cancel_requested')", [unix_millis()?])?;
            transaction.execute("UPDATE operations SET status='recovery_required',phase='recovery_required',recovery_state='required',cancellable=0,error_code='recovery_required',error_message='安装中断，请核验后恢复',updated_at=?1 WHERE operation_kind='skill_install' AND owner_kind='skill' AND status IN ('accepted','running','cancel_requested')", [unix_millis()?])?;
            transaction.execute("UPDATE operations SET status='recovery_required',phase='recovery_required',recovery_state='required',cancellable=0,error_code='recovery_required',error_message='批量 Skill 更新中断，请使用原操作 ID 继续',updated_at=?1 WHERE operation_kind='skill_install' AND owner_kind='app' AND json_extract(cursor_json,'$.action')='apply' AND status IN ('accepted','running','cancel_requested')", [unix_millis()?])?;
            Ok(())
        })
    }

    pub(crate) fn read_skill_recovery(
        &self,
        operation_id: Uuid,
    ) -> Result<SkillRecoveryRecord, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let (owner, cursor, updated_at, has_metadata): (String, String, i64, bool) = connection.query_row("SELECT owner_id,cursor_json,updated_at,EXISTS(SELECT 1 FROM skills WHERE skills.id=operations.owner_id) FROM operations WHERE operation_id=?1 AND operation_kind='skill_install' AND owner_kind='skill' AND status='recovery_required'", [operation_id.to_string()], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?))).optional()?.ok_or_else(|| CommandError::not_found("待恢复安装不存在或已经结束"))?;
        let mut decoded_cursor: serde_json::Value =
            serde_json::from_str(&cursor).map_err(|_| CommandError::internal("安装记录无效"))?;
        if let Some(active) = decoded_cursor
            .get("activeRecoveryOperationId")
            .and_then(|value| value.as_str())
        {
            let pending: bool = connection.query_row("SELECT EXISTS(SELECT 1 FROM operations WHERE operation_id=?1 AND status IN ('running','recovery_required'))", [active], |row| row.get(0))?;
            if !pending {
                if let Some(cursor_map) = decoded_cursor.as_object_mut() {
                    cursor_map.remove("activeRecoveryRequest");
                }
            }
        }
        Ok(SkillRecoveryRecord {
            operation_id,
            skill_id: Uuid::parse_str(&owner)
                .map_err(|_| CommandError::internal("安装归属无效"))?,
            cursor: decoded_cursor,
            updated_at,
            has_metadata,
        })
    }

    pub(crate) fn list_skill_recovery_ids(
        &self,
        query: &SkillRecoveryQuery,
    ) -> Result<Page<Uuid>, CommandError> {
        let offset = query.offset()?;
        let next_offset = offset
            .checked_add(query.limit)
            .ok_or_else(|| CommandError::invalid("Skill 恢复分页游标超出范围"))?;
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let mut statement = connection.prepare("SELECT operation_id FROM operations WHERE operation_kind='skill_install' AND owner_kind='skill' AND status='recovery_required' ORDER BY created_at,operation_id LIMIT ?1 OFFSET ?2")?;
        let mut id_list = statement
            .query_map(params![query.limit + 1, offset], |row| {
                row.get::<_, String>(0)
            })?
            .map(|row| {
                Uuid::parse_str(&row?).map_err(|_| CommandError::internal("安装操作 ID 无效"))
            })
            .collect::<Result<Vec<_>, CommandError>>()?;
        let has_more = id_list.len() > query.limit as usize;
        id_list.truncate(query.limit as usize);
        let next_cursor = has_more.then(|| next_offset.to_string());
        Ok(Page {
            items: id_list,
            has_more,
            next_cursor,
        })
    }

    pub(crate) fn begin_skill_install_recovery(
        &self,
        request: &SkillRecoveryRequest,
    ) -> Result<Option<SkillRecoveryResult>, CommandError> {
        self.transaction(|transaction| {
            super::portable_resource_publish_repository::require_no_resource_publication(transaction)?;
            let hash = request_hash(request)?;
            let existing: Option<String> = transaction.query_row("SELECT cursor_json FROM operations WHERE operation_id=?1", [request.operation_id.to_string()], |row| row.get(0)).optional()?;
            if let Some(cursor) = existing {
                let cursor: serde_json::Value = serde_json::from_str(&cursor).map_err(|_| CommandError::internal("恢复记录无效"))?;
                if cursor.get("requestHash").and_then(|value| value.as_str()) != Some(&hash) { return Err(CommandError::new(ErrorCode::OperationIdConflict, "恢复操作 ID 已用于不同参数")); }
                if let Some(result) = cursor.get("result") { return serde_json::from_value(result.clone()).map(Some).map_err(|_| CommandError::internal("恢复结果无效")); }
            }
            let (owner, cursor): (String, String) = transaction.query_row("SELECT owner_id,cursor_json FROM operations WHERE operation_id=?1 AND operation_kind='skill_install' AND owner_kind='skill' AND status='recovery_required'", [request.install_operation_id.to_string()], |row| Ok((row.get(0)?, row.get(1)?))).optional()?.ok_or_else(|| CommandError::conflict("原安装已结束或尚在运行，请刷新状态"))?;
            let cursor: serde_json::Value = serde_json::from_str(&cursor).map_err(|_| CommandError::internal("安装记录无效"))?;
            if let Some(active) = cursor.get("activeRecoveryOperationId").and_then(|value| value.as_str()) {
                if active != request.operation_id.to_string() {
                    let running: bool = transaction.query_row("SELECT EXISTS(SELECT 1 FROM operations WHERE operation_id=?1 AND status IN ('running','recovery_required'))", [active], |row| row.get(0))?;
                    if running { return Err(CommandError::new(ErrorCode::OperationInProgress, "已有恢复动作，请使用原操作 ID 重试")); }
                }
            }
            let now = unix_millis()?;
            let action_cursor = serde_json::json!({"command":"skill_install_recovery","requestHash":hash,"installOperationId":request.install_operation_id});
            transaction.execute("INSERT INTO operations(operation_id,operation_kind,owner_kind,owner_id,phase,status,cancellable,cursor_json,created_at,updated_at) VALUES(?1,'skill_sync','skill',?2,'preparing','running',0,?3,?4,?4) ON CONFLICT(operation_id) DO UPDATE SET status='running',phase='preparing',error_code=NULL,error_message=NULL,completed_at=NULL,updated_at=excluded.updated_at", params![request.operation_id.to_string(), owner, action_cursor.to_string(), now])?;
            transaction.execute("UPDATE operations SET cursor_json=json_set(cursor_json,'$.activeRecoveryOperationId',?2,'$.activeRecoveryRequest',json(?4)),updated_at=?3 WHERE operation_id=?1", params![request.install_operation_id.to_string(), request.operation_id.to_string(), now, serde_json::to_string(request).map_err(|_| CommandError::internal("恢复请求编码失败"))?])?;
            Ok(None)
        })
    }

    pub(crate) fn finish_skill_install_recovery(
        &self,
        request: &SkillRecoveryRequest,
        plan: Option<&SkillInstallPlan>,
        scanned: Option<&ScannedSkill>,
    ) -> Result<SkillRecoveryResult, CommandError> {
        self.transaction(|transaction| {
            let now = unix_millis()?;
            let (owner, cursor, has_metadata): (String, String, bool) = transaction.query_row("SELECT owner_id,cursor_json,EXISTS(SELECT 1 FROM skills WHERE skills.id=operations.owner_id) FROM operations WHERE operation_id=?1 AND status='recovery_required' AND operation_kind='skill_install' AND owner_kind='skill'", [request.install_operation_id.to_string()], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
            let cursor: serde_json::Value = serde_json::from_str(&cursor).map_err(|_| CommandError::internal("安装记录无效"))?;
            if cursor.get("activeRecoveryOperationId").and_then(|value| value.as_str()) != Some(request.operation_id.to_string().as_str()) { return Err(CommandError::conflict("恢复归属已变化")); }
            if has_metadata { return Err(CommandError::conflict("Skill 已存在元数据，请重新核验")); }
            match plan {
                Some(plan) if plan.result.operation_id == request.install_operation_id
                    && plan.result.skill_id.to_string() == owner
                    && cursor.get("installPlan") == Some(&serde_json::to_value(plan).map_err(|_| CommandError::internal("安装计划编码失败"))?) => {}
                None if cursor.get("installPlan").is_none() => {}
                _ => return Err(CommandError::conflict("安装计划或归属已变化")),
            }
            let action_matches: bool = transaction.query_row("SELECT EXISTS(SELECT 1 FROM operations WHERE operation_id=?1 AND operation_kind='skill_sync' AND owner_kind='skill' AND owner_id=?2 AND status='running' AND json_extract(cursor_json,'$.requestHash')=?3)", params![request.operation_id.to_string(), owner, request_hash(request)?], |row| row.get(0))?;
            if !action_matches { return Err(CommandError::conflict("恢复动作状态已变化")); }
            let outcome = match request.action {
                SkillRecoveryAction::Complete => {
                    let plan = plan.ok_or_else(|| CommandError::conflict("缺少安装计划"))?;
                    insert_install_metadata(transaction, &plan.result, scanned.ok_or_else(|| CommandError::conflict("缺少实体扫描"))?, now)?;
                    transaction.execute("UPDATE operations SET cursor_json=json_set(cursor_json,'$.result',json(?2)) WHERE operation_id=?1", params![request.install_operation_id.to_string(), serde_json::to_string(&plan.result).map_err(|_| CommandError::internal("安装结果编码失败"))?])?;
                    "completed"
                }
                SkillRecoveryAction::Discard => "not_published",
            };
            transaction.execute("UPDATE operations SET status=?2,phase='completed',cancellable=0,recovery_state='completed',cleanup_status='completed',error_code=NULL,error_message=NULL,completed_at=?3,updated_at=?3 WHERE operation_id=?1", params![request.install_operation_id.to_string(), outcome, now])?;
            let result = SkillRecoveryResult { operation_id: request.operation_id, install_operation_id: request.install_operation_id, outcome: outcome.into() };
            let result_cursor = serde_json::json!({"command":"skill_install_recovery","requestHash":request_hash(request)?,"installOperationId":request.install_operation_id,"result":result});
            if transaction.execute("UPDATE operations SET status='completed',phase='completed',recovery_state='completed',cursor_json=?2,error_code=NULL,error_message=NULL,completed_at=?3,updated_at=?3 WHERE operation_id=?1 AND status='running'", params![request.operation_id.to_string(), result_cursor.to_string(), now])? != 1 { return Err(CommandError::conflict("恢复动作状态已变化")); }
            Ok(result)
        })
    }
}
