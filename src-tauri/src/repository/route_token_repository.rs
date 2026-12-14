use super::Database;
use crate::domain::{
    CommandError, ErrorCode, ToolId, credential::CredentialRef, route_token::*, unix_millis,
};
use rusqlite::{Connection, OptionalExtension, params};
use uuid::Uuid;

pub(super) fn read_current(
    connection: &Connection,
    tool_id: &ToolId,
) -> Result<Option<RouteTokenRecord>, CommandError> {
    let row: Option<(String, Option<String>, Option<String>, u64)> = connection.query_row(
        "SELECT auth_mode,keychain_service,keychain_account,revision FROM route_credentials WHERE tool_id=?1",
        [tool_id.as_str()], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    ).optional()?;
    let Some((auth_mode, service, account, revision)) = row else {
        return Ok(None);
    };
    if auth_mode == "loopback_untrusted" {
        return Err(CommandError::new(
            ErrorCode::UnsupportedVersion,
            "无令牌认证模式不能自动转换，请先明确工具认证契约",
        ));
    }
    let record = RouteTokenRecord {
        auth_mode,
        reference: CredentialRef {
            service: service.ok_or_else(|| {
                CommandError::new(ErrorCode::RecoveryRequired, "路由令牌引用缺失")
            })?,
            account: account.ok_or_else(|| {
                CommandError::new(ErrorCode::RecoveryRequired, "路由令牌引用缺失")
            })?,
        },
        revision,
    };
    record.validate(tool_id)?;
    Ok(Some(record))
}

fn ensure_idle(connection: &Connection, tool_id: &ToolId) -> Result<(), CommandError> {
    super::routing_takeover_repository::ensure_no_native_takeover(connection, Some(tool_id))?;
    let active: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM tool_bindings WHERE tool_id=?1 AND mode IN ('routing','aggregation')) OR EXISTS(SELECT 1 FROM pending_operations WHERE tool_id=?1)",
        [tool_id.as_str()], |row| row.get(0),
    )?;
    if active {
        return Err(CommandError::new(
            ErrorCode::RecoveryRequired,
            "工具正在使用路由或有配置待完成，不能更换入口令牌",
        ));
    }
    Ok(())
}

fn read_plan(
    connection: &Connection,
    operation_id: Uuid,
) -> Result<Option<(RouteTokenPlan, String)>, CommandError> {
    let row: Option<(String,String,String,String,String,String,String)> = connection.query_row(
        "SELECT p.owner_id,p.operation_type,p.previous_refs_json,p.target_refs_json,p.phase,o.cursor_json,o.owner_id FROM credential_pending_operations p JOIN operations o USING(operation_id) WHERE p.operation_id=?1 AND p.owner_kind='tool' AND o.owner_kind='tool' AND o.operation_kind='credential'",
        [operation_id.to_string()], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?,row.get(4)?,row.get(5)?,row.get(6)?)),
    ).optional()?;
    let Some((owner, kind, previous, target, phase, cursor, operation_owner)) = row else {
        return Ok(None);
    };
    let invalid = || CommandError::new(ErrorCode::RecoveryRequired, "路由令牌恢复记录不一致");
    let cursor: serde_json::Value = serde_json::from_str(&cursor).map_err(|_| invalid())?;
    let plan: RouteTokenPlan =
        serde_json::from_value(cursor.get("routeTokenPlan").cloned().ok_or_else(invalid)?)
            .map_err(|_| invalid())?;
    plan.validate().map_err(|_| invalid())?;
    let previous: Option<RouteTokenRecord> =
        serde_json::from_str(&previous).map_err(|_| invalid())?;
    let target: RouteTokenRecord = serde_json::from_str(&target).map_err(|_| invalid())?;
    if plan.request.operation_id != operation_id
        || plan.request.tool_id.as_str() != owner
        || owner != operation_owner
        || kind != "update"
        || previous != plan.previous
        || target != plan.target
        || cursor.get("command").and_then(|value| value.as_str()) != Some("route_token")
        || cursor.get("requestHash").and_then(|value| value.as_str()) != Some(&plan.request_hash)
        || Database::credential_request_hash(&plan.request)? != plan.request_hash
    {
        return Err(invalid());
    }
    Ok(Some((plan, phase)))
}

impl Database {
    pub(crate) fn route_token_recovery(&self, operation_id: Uuid) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            let now = unix_millis()?;
            // 保留已经提交的事实，不能在引用异常时误将已提交操作当作可回滚准备。
            transaction.execute("UPDATE credential_pending_operations SET phase=CASE WHEN phase IN ('database_committed','cleanup_required') THEN phase ELSE 'recovery_required' END,updated_at=?2 WHERE operation_id=?1 AND owner_kind='tool' AND EXISTS(SELECT 1 FROM operations o WHERE o.operation_id=credential_pending_operations.operation_id AND o.operation_kind='credential' AND o.owner_kind='tool' AND json_extract(o.cursor_json,'$.command')='route_token')", params![operation_id.to_string(),now])?;
            transaction.execute("UPDATE operations SET phase='recovery_required',status='recovery_required',recovery_state='required',updated_at=?2 WHERE operation_id=?1 AND operation_kind='credential' AND owner_kind='tool' AND json_extract(cursor_json,'$.command')='route_token' AND EXISTS(SELECT 1 FROM credential_pending_operations p WHERE p.operation_id=operations.operation_id AND p.owner_kind='tool')",params![operation_id.to_string(),now])?;
            Ok(())
        })
    }
    pub(crate) fn route_token_outcome(&self, operation_id: Uuid) -> Result<String, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        connection.query_row("SELECT status FROM operations WHERE operation_id=?1 AND operation_kind='credential' AND owner_kind='tool' AND json_extract(cursor_json,'$.command')='route_token' AND status IN ('completed','rolled_back')",[operation_id.to_string()],|row|row.get(0)).optional()?.ok_or_else(||CommandError::not_found("此操作不是已完成的路由令牌操作"))
    }
    pub(crate) fn route_token_current(
        &self,
        tool_id: &ToolId,
    ) -> Result<Option<RouteTokenRecord>, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        read_current(&connection, tool_id)
    }

    pub(crate) fn route_token_pending_id(
        &self,
        tool_id: &ToolId,
    ) -> Result<Option<Uuid>, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let value: Option<String> = connection.query_row("SELECT operation_id FROM credential_pending_operations WHERE owner_kind='tool' AND owner_id=?1", [tool_id.as_str()], |row| row.get(0)).optional()?;
        value
            .map(|value| {
                Uuid::parse_str(&value).map_err(|_| {
                    CommandError::new(ErrorCode::RecoveryRequired, "路由令牌操作ID损坏")
                })
            })
            .transpose()
    }

    pub(crate) fn route_token_pending_ids(&self) -> Result<Vec<Uuid>, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let mut statement = connection.prepare("SELECT operation_id FROM credential_pending_operations WHERE owner_kind='tool' ORDER BY created_at,operation_id")?;
        let value_list = statement
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        value_list
            .iter()
            .map(|value| {
                Uuid::parse_str(value).map_err(|_| {
                    CommandError::new(ErrorCode::RecoveryRequired, "路由令牌操作ID损坏")
                })
            })
            .collect()
    }

    pub(crate) fn route_token_plan(
        &self,
        operation_id: Uuid,
    ) -> Result<Option<(RouteTokenPlan, String)>, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        read_plan(&connection, operation_id)
    }

    pub(crate) fn route_token_replay(
        &self,
        request: &RouteTokenWriteRequest,
    ) -> Result<Option<RouteTokenWriteView>, CommandError> {
        {
            let connection = self
                .connection
                .lock()
                .map_err(|_| CommandError::internal("数据库锁不可用"))?;
            let command: Option<String> = connection.query_row("SELECT json_extract(cursor_json,'$.command') FROM operations WHERE operation_id=?1", [request.operation_id.to_string()], |row| row.get::<_,Option<String>>(0)).optional()?.flatten();
            let exists: bool = connection.query_row(
                "SELECT EXISTS(SELECT 1 FROM operations WHERE operation_id=?1)",
                [request.operation_id.to_string()],
                |row| row.get(0),
            )?;
            if exists && command.as_deref() != Some("route_token") {
                return Err(CommandError::new(
                    ErrorCode::OperationIdConflict,
                    "操作ID已用于其他业务",
                ));
            }
        }
        self.credential_replay(
            request.operation_id,
            &Self::credential_request_hash(request)?,
        )
    }

    pub(crate) fn route_token_begin(&self, plan: &RouteTokenPlan) -> Result<(), CommandError> {
        plan.validate()?;
        if Self::credential_request_hash(&plan.request)? != plan.request_hash {
            return Err(CommandError::invalid("路由令牌请求摘要无效"));
        }
        self.transaction(|transaction| {
            let exists: bool = transaction.query_row("SELECT EXISTS(SELECT 1 FROM operations WHERE operation_id=?1)",[plan.request.operation_id.to_string()],|row|row.get(0))?;
            if exists { return Err(CommandError::new(ErrorCode::OperationInProgress, "请按原操作ID恢复令牌准备")); }
            ensure_idle(transaction, &plan.request.tool_id)?;
            let pending: bool = transaction.query_row("SELECT EXISTS(SELECT 1 FROM credential_pending_operations WHERE owner_kind='tool' AND owner_id=?1)",[plan.request.tool_id.as_str()],|row|row.get(0))?;
            if pending { return Err(CommandError::new(ErrorCode::RecoveryRequired, "此工具有待恢复令牌操作")); }
            if read_current(transaction, &plan.request.tool_id)? != plan.previous { return Err(CommandError::conflict("路由令牌修订已变化，请重新加载")); }
            let now = unix_millis()?;
            let cursor = serde_json::json!({"command":"route_token","requestHash":plan.request_hash,"routeTokenPlan":plan}).to_string();
            transaction.execute("INSERT INTO operations(operation_id,operation_kind,owner_kind,owner_id,phase,status,recovery_state,cursor_json,created_at,updated_at) VALUES(?1,'credential','tool',?2,'preparing','accepted','pending',?3,?4,?4)",params![plan.request.operation_id.to_string(),plan.request.tool_id.as_str(),cursor,now])?;
            transaction.execute("INSERT INTO credential_pending_operations(operation_id,owner_kind,owner_id,operation_type,previous_refs_json,target_refs_json,phase,created_at,updated_at) VALUES(?1,'tool',?2,'update',?3,?4,'prepared',?5,?5)",params![plan.request.operation_id.to_string(),plan.request.tool_id.as_str(),serde_json::json!(plan.previous).to_string(),serde_json::json!(plan.target).to_string(),now])?;
            Ok(())
        })
    }

    pub(crate) fn route_token_commit(&self, plan: &RouteTokenPlan) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            let Some((persisted, phase)) = read_plan(transaction, plan.request.operation_id)? else { return Err(CommandError::conflict("令牌计划不存在")); };
            if serde_json::json!(persisted) != serde_json::json!(plan) || phase != "secrets_staged" { return Err(CommandError::conflict("令牌计划或阶段已变化")); }
            ensure_idle(transaction, &plan.request.tool_id)?;
            if read_current(transaction, &plan.request.tool_id)? != plan.previous { return Err(CommandError::conflict("旧路由令牌引用已变化")); }
            let now = unix_millis()?;
            transaction.execute("INSERT INTO route_credentials(tool_id,auth_mode,keychain_service,keychain_account,revision,updated_at) VALUES(?1,?2,?3,?4,?5,?6) ON CONFLICT(tool_id) DO UPDATE SET auth_mode=excluded.auth_mode,keychain_service=excluded.keychain_service,keychain_account=excluded.keychain_account,revision=excluded.revision,updated_at=excluded.updated_at",params![plan.request.tool_id.as_str(),plan.target.auth_mode,plan.target.reference.service,plan.target.reference.account,plan.target.revision,now])?;
            transaction.execute("UPDATE credential_pending_operations SET phase='database_committed',updated_at=?2 WHERE operation_id=?1",params![plan.request.operation_id.to_string(),now])?;
            transaction.execute("UPDATE operations SET phase='committing',status='committed',revision=?2,updated_at=?3 WHERE operation_id=?1",params![plan.request.operation_id.to_string(),plan.target.revision,now])?;
            Ok(())
        })
    }

    pub(crate) fn route_token_ensure_unused(
        &self,
        reference: &CredentialRef,
    ) -> Result<(), CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let used: bool = connection.query_row("SELECT EXISTS(SELECT 1 FROM route_credentials WHERE keychain_service=?1 AND keychain_account=?2)",params![reference.service,reference.account],|row|row.get(0))?;
        if used {
            return Err(CommandError::new(
                ErrorCode::RecoveryRequired,
                "令牌引用仍在使用，拒绝清理",
            ));
        }
        Ok(())
    }

    pub(crate) fn route_token_finish(
        &self,
        plan: &RouteTokenPlan,
        cleanup_required: bool,
    ) -> Result<RouteTokenWriteView, CommandError> {
        self.transaction(|transaction| {
            let Some((persisted, _)) = read_plan(transaction, plan.request.operation_id)? else { return Err(CommandError::conflict("令牌计划不存在")); };
            if serde_json::json!(persisted) != serde_json::json!(plan) || read_current(transaction,&plan.request.tool_id)? != Some(plan.target.clone()) { return Err(CommandError::new(ErrorCode::RecoveryRequired,"当前令牌与恢复计划不一致")); }
            let view = RouteTokenWriteView { operation_id: plan.request.operation_id, tool_id: plan.request.tool_id.clone(), revision: plan.target.revision, cleanup_required };
            let now = unix_millis()?;
            transaction.execute("UPDATE operations SET cursor_json=json_set(cursor_json,'$.result',json(?2)),phase=?3,status=?4,cleanup_status=?5,recovery_state=?6,completed_at=?7,updated_at=?7 WHERE operation_id=?1",params![plan.request.operation_id.to_string(),serde_json::json!(view).to_string(),if cleanup_required{"cleaning"}else{"completed"},if cleanup_required{"committed"}else{"completed"},if cleanup_required{"failed"}else{"completed"},if cleanup_required{"pending"}else{"completed"},now])?;
            if cleanup_required { transaction.execute("UPDATE credential_pending_operations SET phase='cleanup_required',updated_at=?2 WHERE operation_id=?1",params![plan.request.operation_id.to_string(),now])?; }
            else { transaction.execute("DELETE FROM credential_pending_operations WHERE operation_id=?1 AND owner_kind='tool'",[plan.request.operation_id.to_string()])?; }
            Ok(view)
        })
    }

    pub(crate) fn route_token_rollback(&self, plan: &RouteTokenPlan) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            let Some((persisted, phase)) = read_plan(transaction, plan.request.operation_id)? else { return Err(CommandError::conflict("令牌计划不存在")); };
            if serde_json::json!(persisted) != serde_json::json!(plan) || matches!(phase.as_str(),"database_committed"|"cleanup_required") || read_current(transaction,&plan.request.tool_id)? != plan.previous { return Err(CommandError::new(ErrorCode::RecoveryRequired,"无法证明旧令牌仍生效")); }
            let error = CommandError::new(ErrorCode::CredentialConflict,"新路由令牌未保存，已保留原引用，请重新准备");
            let now = unix_millis()?;
            transaction.execute("UPDATE operations SET phase='completed',status='rolled_back',recovery_state='completed',cleanup_status='completed',cursor_json=json_set(cursor_json,'$.error',json(?2)),updated_at=?3,completed_at=?3 WHERE operation_id=?1",params![plan.request.operation_id.to_string(),serde_json::json!(error).to_string(),now])?;
            transaction.execute("DELETE FROM credential_pending_operations WHERE operation_id=?1 AND owner_kind='tool'",[plan.request.operation_id.to_string()])?;
            Ok(())
        })
    }
}
