use super::{
    Database,
    credential_repository::read_refs,
    provider_repository::{ensure_no_credential_pending, find_provider, request_hash},
};
use crate::domain::{
    CommandError, ErrorCode,
    credential::{CredentialBinding, CredentialKind},
    quota::*,
    unix_millis,
};
use rusqlite::{Connection, OptionalExtension, params};
use uuid::Uuid;

pub(crate) struct QuotaSnapshot {
    pub binding: Option<CredentialBinding>,
    pub source: QuotaSource,
}

impl Database {
    pub(crate) fn quota_get(&self, provider_id: Uuid) -> Result<QuotaView, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let provider = find_provider(&connection, provider_id)?;
        let unknown = QuotaView::unknown(&provider);
        if !unknown.can_refresh {
            return Ok(unknown);
        }
        let pending: bool = connection.query_row("SELECT EXISTS(SELECT 1 FROM credential_pending_operations WHERE owner_kind='provider' AND owner_id=?1)", [provider_id.to_string()], |row| row.get(0))?;
        if pending {
            return Ok(unknown);
        }
        let json: Option<String> = connection.query_row(
            "SELECT cursor_json FROM operations WHERE operation_kind='quota' AND owner_kind='provider' AND owner_id=?1 AND json_extract(cursor_json,'$.action')='provider_quota_refresh' AND json_type(cursor_json,'$.quota')='object' ORDER BY rowid DESC LIMIT 1",
            [provider_id.to_string()], |row| row.get(0),
        ).optional()?;
        let Some(json) = json else {
            return Ok(unknown);
        };
        let cursor = decode(&json)?;
        if let Err(error) = verify_current(&connection, &cursor) {
            return match error.code {
                ErrorCode::Conflict | ErrorCode::RecoveryRequired | ErrorCode::NotFound => {
                    Ok(unknown)
                }
                _ => Err(error),
            };
        }
        let Some(mut quota) = cursor.quota else {
            return Ok(unknown);
        };
        quota.is_stale = quota.collected_at.is_some_and(|time| {
            unix_millis()
                .map(|now| now.saturating_sub(time) >= 300_000)
                .unwrap_or(true)
        });
        Ok(quota)
    }

    pub(crate) fn quota_refresh_begin(
        &self,
        request: &QuotaRefreshRequest,
    ) -> Result<Option<QuotaSnapshot>, CommandError> {
        request.validate()?;
        let hash = request_hash(
            &serde_json::json!({"action":"provider_quota_refresh","request":request}),
        )?;
        self.transaction(|transaction| {
            let old: Option<String> = transaction.query_row("SELECT cursor_json FROM operations WHERE operation_id=?1", [request.operation_id.to_string()], |row| row.get(0)).optional()?;
            if let Some(json) = old {
                let cursor = decode(&json).map_err(|_| CommandError::new(ErrorCode::OperationIdConflict,"操作 ID 已被其他请求占用"))?;
                if cursor.request_hash != hash { return Err(CommandError::new(ErrorCode::OperationIdConflict,"原余额刷新请求不同")); }
                return Ok(None);
            }
            let provider = find_provider(transaction, request.provider_id)?;
            if provider.revision != request.expected_revision { return Err(CommandError::conflict("Provider 已变化，请重新加载")); }
            let source = QuotaSource::for_provider(&provider).ok_or_else(|| CommandError::new(ErrorCode::UnsupportedVersion,"该连接没有已核实的余额或额度数据源"))?;
            ensure_no_credential_pending(transaction, request.provider_id)?;
            let active_count: u32 = transaction.query_row("SELECT count(*) FROM operations WHERE operation_kind='quota' AND status IN ('accepted','running','cancel_requested')", [], |row| row.get(0))?;
            let has_active_refresh: bool = transaction.query_row("SELECT EXISTS(SELECT 1 FROM operations WHERE operation_kind='quota' AND owner_kind='provider' AND owner_id=?1 AND status IN ('accepted','running','cancel_requested'))", [request.provider_id.to_string()], |row| row.get(0))?;
            let last: Option<i64> = transaction.query_row("SELECT created_at FROM operations WHERE operation_kind='quota' AND owner_kind='provider' AND owner_id=?1 AND json_extract(cursor_json,'$.action')='provider_quota_refresh' ORDER BY rowid DESC LIMIT 1", [request.provider_id.to_string()], |row| row.get(0)).optional()?;
            let now = unix_millis()?;
            if active_count >= 4 || has_active_refresh {
                return Err(CommandError::new(ErrorCode::OperationInProgress,"余额刷新任务正在进行，请先查询或取消"));
            }
            if let Some(time) = last.filter(|time| now.saturating_sub(*time) < 60_000) {
                let mut error = CommandError::new(ErrorCode::LockBusy,"同一 Provider 的余额刷新至少间隔 60 秒");
                error.details = serde_json::json!({"retry_after_seconds": (60_000 - now.saturating_sub(time) + 999) / 1000});
                return Err(error);
            }
            let binding_list = read_refs(transaction, request.provider_id)?;
            let binding = binding_list.iter().find(|binding| binding.kind == CredentialKind::ApiKey && binding.slot.is_empty()).cloned();
            if let Some(binding) = &binding { binding.validate(request.provider_id)?; }
            let cursor = QuotaCursor { action: "provider_quota_refresh".into(), request: request.clone(), request_hash: hash, credential_hash: request_hash(&binding_list)?, quota: None };
            transaction.execute("INSERT INTO operations(operation_id,operation_kind,owner_kind,owner_id,phase,status,progress_total,cancellable,cursor_json,created_at,updated_at) VALUES(?1,'quota','provider',?2,'preparing','running',1,1,?3,?4,?4)",params![request.operation_id.to_string(),request.provider_id.to_string(),serde_json::to_string(&cursor).map_err(|_|CommandError::internal("余额刷新记录编码失败"))?,now])?;
            Ok(Some(QuotaSnapshot { binding, source }))
        })
    }

    pub(crate) fn quota_refresh_status(&self, id: Uuid) -> Result<QuotaRefreshView, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let cursor = read(&connection, id)?;
        Ok(QuotaRefreshView {
            request: cursor.request,
            status: super::read_operation_status(&connection, id)?,
            quota: cursor.quota,
        })
    }

    pub(crate) fn quota_refresh_latest(
        &self,
        provider_id: Uuid,
    ) -> Result<Option<QuotaRefreshView>, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        find_provider(&connection, provider_id)?;
        let id: Option<String> = connection.query_row(
            "SELECT operation_id FROM operations WHERE operation_kind='quota' AND owner_kind='provider' AND owner_id=?1 AND json_extract(cursor_json,'$.action')='provider_quota_refresh' ORDER BY CASE WHEN status IN ('accepted','running','cancel_requested') THEN 0 ELSE 1 END,rowid DESC LIMIT 1",
            [provider_id.to_string()], |row| row.get(0),
        ).optional()?;
        let Some(id) = id else {
            return Ok(None);
        };
        let id = Uuid::parse_str(&id).map_err(|_| CommandError::internal("余额任务身份无效"))?;
        let cursor = read(&connection, id)?;
        if cursor.request.provider_id != provider_id {
            return Err(CommandError::conflict("最近余额任务归属不匹配"));
        }
        Ok(Some(QuotaRefreshView {
            request: cursor.request,
            status: super::read_operation_status(&connection, id)?,
            quota: cursor.quota,
        }))
    }

    pub(crate) fn quota_refresh_checkpoint(&self, id: Uuid) -> Result<(), CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let cursor = read(&connection, id)?;
        let (status, cancelled): (String, bool) = connection.query_row(
            "SELECT status,cancel_requested FROM operations WHERE operation_id=?1",
            [id.to_string()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        if cancelled {
            return Err(CommandError::new(ErrorCode::Cancelled, "余额刷新已取消"));
        }
        if status != "running" {
            return Err(CommandError::conflict("余额刷新已结束"));
        }
        verify_current(&connection, &cursor)
    }

    pub(crate) fn quota_refresh_finish(
        &self,
        id: Uuid,
        result: Result<QuotaView, ErrorCode>,
    ) -> Result<QuotaRefreshView, CommandError> {
        self.transaction(|transaction| {
            let cursor = read(transaction,id)?;
            let (status,cancelled):(String,bool) = transaction.query_row("SELECT status,cancel_requested FROM operations WHERE operation_id=?1",[id.to_string()],|row|Ok((row.get(0)?,row.get(1)?)))?;
            if !matches!(status.as_str(),"running"|"cancel_requested") { return Err(CommandError::conflict("余额刷新已结束")); }
            let result = if cancelled { Err(ErrorCode::Cancelled) } else if let Err(error) = verify_current(transaction,&cursor) { Err(error.code) } else { result };
            let provider = match find_provider(transaction,cursor.request.provider_id) {
                Ok(provider) => Some(provider),
                Err(error) if matches!(error.code,ErrorCode::NotFound) => None,
                Err(error) => return Err(error),
            };
            let mut quota = provider.as_ref().map(QuotaView::unknown).unwrap_or_else(|| QuotaView {
                provider_id:cursor.request.provider_id,account_id:None,quota_kind:"provider_balance_and_subscription".into(),remaining:None,reset_at:None,collected_at:None,source:None,status:QuotaStatus::Unavailable,provider_revision:Some(cursor.request.expected_revision),can_refresh:false,is_stale:false,is_balance_sufficient:None,balance_list:Vec::new(),allowance_list:Vec::new(),error_code:None,
            });
            quota.provider_revision = Some(cursor.request.expected_revision);
            let result = result.and_then(|known| {
                if known.provider_id != cursor.request.provider_id || known.provider_revision != Some(cursor.request.expected_revision) || known.source != quota.source || known.quota_kind != quota.quota_kind { return Err(ErrorCode::Conflict); }
                Ok(known)
            });
            let state = match result {
                Ok(known) => { quota = known; "completed" },
                Err(code) => { quota.status = if matches!(code,ErrorCode::CredentialConflict) { QuotaStatus::AuthenticationRequired } else { QuotaStatus::Unavailable }; quota.error_code=Some(code.clone()); if matches!(code,ErrorCode::Cancelled) {"cancelled"} else {"failed"} },
            };
            let error = quota.error_code.as_ref().map(serde_json::to_value).transpose().map_err(|_|CommandError::internal("余额错误编码失败"))?;
            let now=unix_millis()?;
            transaction.execute("UPDATE operations SET status=?2,phase=CASE WHEN ?2='completed' THEN 'completed' ELSE 'failed' END,cancellable=0,progress_current=CASE WHEN ?2='completed' THEN 1 ELSE 0 END,error_code=?3,updated_at=?4,completed_at=?4,revision=revision+1,cursor_json=json_set(cursor_json,'$.quota',json(?5)) WHERE operation_id=?1",params![id.to_string(),state,error.and_then(|value|value.as_str().map(str::to_owned)),now,serde_json::to_string(&quota).map_err(|_|CommandError::internal("余额结果编码失败"))?])?;
            Ok(())
        })?;
        self.quota_refresh_status(id)
    }

    pub(crate) fn recover_quota_refreshes(&self) -> Result<usize, CommandError> {
        let id_list = {
            let connection = self
                .connection
                .lock()
                .map_err(|_| CommandError::internal("数据库锁不可用"))?;
            let mut statement=connection.prepare("SELECT operation_id FROM operations WHERE operation_kind='quota' AND json_extract(cursor_json,'$.action')='provider_quota_refresh' AND status IN ('accepted','running','cancel_requested')")?;
            statement
                .query_map([], |row| row.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?
        };
        for id in &id_list {
            self.quota_refresh_finish(
                Uuid::parse_str(id).map_err(|_| CommandError::internal("余额刷新身份无效"))?,
                Err(ErrorCode::RuntimeUnconfirmed),
            )?;
        }
        Ok(id_list.len())
    }
}

fn decode(json: &str) -> Result<QuotaCursor, CommandError> {
    if json.len() > 16 * 1024 {
        return Err(CommandError::internal("余额记录超过上限"));
    }
    let cursor: QuotaCursor =
        serde_json::from_str(json).map_err(|_| CommandError::internal("余额记录无效"))?;
    cursor.request.validate()?;
    if cursor.action != "provider_quota_refresh"
        || cursor.request_hash
            != request_hash(
                &serde_json::json!({"action":"provider_quota_refresh","request":cursor.request}),
            )?
    {
        return Err(CommandError::conflict("余额记录身份不匹配"));
    }
    Ok(cursor)
}

fn read(connection: &Connection, id: Uuid) -> Result<QuotaCursor, CommandError> {
    let json:Option<String>=connection.query_row("SELECT cursor_json FROM operations WHERE operation_id=?1 AND operation_kind='quota' AND owner_kind='provider' AND owner_id=json_extract(cursor_json,'$.request.providerId') AND json_extract(cursor_json,'$.action')='provider_quota_refresh'",[id.to_string()],|row|row.get(0)).optional()?;
    let cursor = decode(&json.ok_or_else(|| CommandError::not_found("余额刷新操作不存在"))?)?;
    if cursor.request.operation_id != id {
        return Err(CommandError::conflict("余额刷新操作身份不匹配"));
    }
    Ok(cursor)
}

fn verify_current(connection: &Connection, cursor: &QuotaCursor) -> Result<(), CommandError> {
    let provider = find_provider(connection, cursor.request.provider_id)?;
    ensure_no_credential_pending(connection, cursor.request.provider_id)?;
    if provider.revision != cursor.request.expected_revision
        || QuotaSource::for_provider(&provider).is_none()
        || request_hash(&read_refs(connection, provider.provider_id)?)? != cursor.credential_hash
    {
        return Err(CommandError::conflict("余额查询期间 Provider 或凭据已变化"));
    }
    Ok(())
}
