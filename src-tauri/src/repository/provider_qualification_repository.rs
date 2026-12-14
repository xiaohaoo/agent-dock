use super::{Database, credential_repository::read_refs, provider_repository::{ensure_no_credential_pending, find_provider, operation_result, request_hash, store_operation}};
use crate::domain::{*, provider_probe::*, provider_qualification::*};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ProbeIdentity {
    connection_hash: String,
    model_row_id: String,
    model_revision: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ModelGrant {
    model_id: String,
    identity: ProbeIdentity,
    probe_operation_id: Uuid,
    checked_at: i64,
    expires_at: i64,
    evidence_version: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct QualificationRecord {
    account_kind: ProviderAccountKind,
    connection_hash: Option<String>,
    grant_list: Vec<ModelGrant>,
}

pub(super) fn qualification_key(provider_id: Uuid) -> String {
    format!("provider.route_qualification.{provider_id}")
}

fn connection_hash(connection: &Connection, provider_id: Uuid) -> Result<String, CommandError> {
    let identity: (String, String, String, String) = connection.query_row(
        "SELECT category,protocol,base_url,auth_type FROM providers WHERE id=?1", [provider_id.to_string()],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    )?;
    request_hash(&(provider_id, identity, read_refs(connection, provider_id)?))
}

pub(crate) fn probe_identity(connection: &Connection, provider_id: Uuid, model_id: &str) -> Result<ProbeIdentity, CommandError> {
    let (model_row_id, model_revision) = connection.query_row(
        "SELECT id,revision FROM provider_models WHERE provider_id=?1 AND model_id=?2", params![provider_id.to_string(), model_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    ).optional()?.ok_or_else(|| CommandError::conflict("诊断模型已移除，请重新加载"))?;
    Ok(ProbeIdentity { connection_hash: connection_hash(connection, provider_id)?, model_row_id, model_revision })
}

fn read_record(connection: &Connection, provider_id: Uuid) -> Result<(QualificationRecord, u64), CommandError> {
    let row: Option<(String, u64)> = connection.query_row("SELECT value_json,revision FROM settings WHERE key=?1", [qualification_key(provider_id)], |row| Ok((row.get(0)?, row.get(1)?))).optional()?;
    match row {
        None => Ok((QualificationRecord::default(), 0)),
        Some((json, revision)) => Ok((serde_json::from_str(&json).map_err(|_| CommandError::internal("本机模型资格记录无效"))?, revision)),
    }
}

fn save_record(connection: &Connection, provider_id: Uuid, record: &QualificationRecord, revision: u64, now: i64) -> Result<(), CommandError> {
    let next = revision.checked_add(1).filter(|revision| *revision <= i64::MAX as u64).ok_or_else(|| CommandError::conflict("模型资格版本已达到上限"))?;
    connection.execute("INSERT INTO settings(key,value_json,revision,updated_at) VALUES(?1,?2,?3,?4) ON CONFLICT(key) DO UPDATE SET value_json=excluded.value_json,revision=excluded.revision,updated_at=excluded.updated_at", params![qualification_key(provider_id),serde_json::to_string(record).map_err(|_| CommandError::internal("模型资格无法编码"))?,next,now])?;
    Ok(())
}

pub(super) fn invalidate_qualification(connection: &Connection, provider_id: Uuid) -> Result<(), CommandError> {
    let (record, revision) = read_record(connection, provider_id)?;
    // 保留递增修订墓碑，旧草稿和旧声明不能在失效后重新匹配。
    if record.account_kind != ProviderAccountKind::Unknown || record.connection_hash.is_some() || !record.grant_list.is_empty() {
        save_record(connection, provider_id, &QualificationRecord::default(), revision, unix_millis()?)?;
    }
    Ok(())
}

fn declaration_is_current(connection: &Connection, provider_id: Uuid, record: &QualificationRecord) -> Result<bool, CommandError> {
    if !matches!(record.account_kind, ProviderAccountKind::ApiService | ProviderAccountKind::LocalService) {
        return Ok(false);
    }
    let (enabled, category, auth_type): (bool, String, String) = connection.query_row("SELECT enabled,category,auth_type FROM providers WHERE id=?1", [provider_id.to_string()], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?)))?;
    if !enabled || !matches!(auth_type.as_str(), "api_key" | "none") || (record.account_kind == ProviderAccountKind::LocalService && category != "local") {
        return Ok(false);
    }
    let pending: bool = connection.query_row("SELECT EXISTS(SELECT 1 FROM credential_pending_operations WHERE owner_kind='provider' AND owner_id=?1)", [provider_id.to_string()], |row| row.get(0))?;
    if pending { return Ok(false); }
    let bindings = read_refs(connection, provider_id)?;
    if (auth_type == "api_key" && (bindings.len() != 1 || bindings[0].kind != credential::CredentialKind::ApiKey || !bindings[0].slot.is_empty())) || (auth_type == "none" && !bindings.is_empty()) {
        return Ok(false);
    }
    if record.account_kind == ProviderAccountKind::LocalService {
        let permitted: bool = connection.query_row("SELECT COALESCE((SELECT json_extract(value_json,'$.allowLocalProvider') FROM settings WHERE key='app.preferences'),0)=1", [], |row| row.get(0))?;
        if !permitted { return Ok(false); }
    }
    Ok(record.connection_hash.as_deref() == Some(connection_hash(connection, provider_id)?.as_str()))
}

fn grant_is_current(connection: &Connection, provider_id: Uuid, grant: &ModelGrant, now: i64) -> Result<bool, CommandError> {
    if grant.evidence_version != 1 || grant.checked_at <= 0 || grant.checked_at > now || grant.expires_at != grant.checked_at.checked_add(QUALIFICATION_LIFETIME_MS).unwrap_or(0) || now >= grant.expires_at {
        return Ok(false);
    }
    let model: Option<(String, u64)> = connection.query_row("SELECT id,revision FROM provider_models WHERE provider_id=?1 AND model_id=?2", params![provider_id.to_string(),grant.model_id], |row| Ok((row.get(0)?,row.get(1)?))).optional()?;
    Ok(model.is_some_and(|(id,revision)| id == grant.identity.model_row_id && revision == grant.identity.model_revision) && grant.identity.connection_hash == connection_hash(connection, provider_id)?)
}

pub(super) fn has_qualification(connection: &Connection, provider_id: Uuid, model_id: Option<&str>, now: i64) -> Result<bool, CommandError> {
    let (record, _) = read_record(connection, provider_id)?;
    if !declaration_is_current(connection, provider_id, &record)? { return Ok(false); }
    for grant in &record.grant_list {
        if model_id.is_none_or(|model| model == grant.model_id) && grant_is_current(connection, provider_id, grant, now)? { return Ok(true); }
    }
    Ok(false)
}

pub(super) fn read_view(connection: &Connection, provider_id: Uuid, now: i64) -> Result<ProviderQualificationView, CommandError> {
    let (record, revision) = read_record(connection, provider_id)?;
    let is_current = declaration_is_current(connection, provider_id, &record)?;
    let mut model_list = Vec::new();
    for grant in &record.grant_list {
        model_list.push(ProviderModelQualificationView { model_id: grant.model_id.clone(), probe_operation_id: grant.probe_operation_id, checked_at: grant.checked_at, expires_at: grant.expires_at, is_effective: is_current && grant_is_current(connection, provider_id, grant, now)? });
    }
    let mut statement = connection.prepare("SELECT json_extract(cursor_json,'$.probeOutcome') FROM operations WHERE owner_kind='provider' AND owner_id=?1 AND json_extract(cursor_json,'$.action')='provider_protocol_probe' AND status='completed' AND json_extract(cursor_json,'$.probeOutcome.profile')='text_and_streaming_tools' ORDER BY completed_at DESC,operation_id LIMIT 20")?;
    let recent_probe_list = statement.query_map([provider_id.to_string()], |row| row.get::<_, String>(0))?.map(|row| serde_json::from_str(&row?).map_err(|_| CommandError::internal("诊断历史结果无效"))).collect::<Result<Vec<_>, CommandError>>()?;
    Ok(ProviderQualificationView { provider_id, revision, account_kind: record.account_kind, model_list, recent_probe_list })
}

pub(super) fn apply_summary(connection: &Connection, provider: &mut ProviderView) -> Result<(), CommandError> {
    let view = read_view(connection, provider.provider_id, unix_millis()?)?;
    let allowed = view.model_list.iter().any(|grant| grant.is_effective);
    provider.route_eligibility = if allowed { RouteEligibility::Allowed } else if view.account_kind == ProviderAccountKind::OfficialSubscription || is_official_subscription(&provider.category, provider.auth_type) { RouteEligibility::Denied } else { RouteEligibility::Unknown };
    provider.verification_state = if allowed { VerificationState::Verified } else if !view.model_list.is_empty() { VerificationState::Expired } else { VerificationState::Unverified };
    Ok(())
}

impl Database {
    pub fn provider_qualification(&self, provider_id: Uuid) -> Result<ProviderQualificationView, CommandError> {
        let connection = self.connection.lock().map_err(|_| CommandError::internal("数据库锁不可用"))?;
        find_provider(&connection, provider_id)?;
        read_view(&connection, provider_id, unix_millis()?)
    }

    pub fn require_model_qualification(&self, provider_id: Uuid, model_id: &str) -> Result<(), CommandError> {
        let connection = self.connection.lock().map_err(|_| CommandError::internal("数据库锁不可用"))?;
        if !has_qualification(&connection, provider_id, Some(model_id), unix_millis()?)? { return Err(CommandError::new(ErrorCode::RouteNotFound, "目标模型缺少有效的本机路由资格")); }
        Ok(())
    }

    pub(crate) fn change_provider_qualification(&self, request: &ProviderQualificationRequest) -> Result<ProviderQualificationView, CommandError> {
        request.validate()?;
        self.transaction(|transaction| {
            let hash = request_hash(&("provider_model_qualification", request))?;
            if let Some(view) = operation_result(transaction, request.operation_id, &hash)? { return Ok(view); }
            ensure_no_credential_pending(transaction, request.provider_id)?;
            let provider = find_provider(transaction, request.provider_id)?;
            let (mut record, revision) = read_record(transaction, request.provider_id)?;
            if provider.revision != request.expected_provider_revision || revision != request.expected_revision { return Err(CommandError::conflict("Provider 或模型资格已变化，请重新加载")); }
            let now = unix_millis()?;
            match &request.change {
                ProviderQualificationAction::Declare { account_kind } => {
                    record = QualificationRecord { account_kind: *account_kind, connection_hash: Some(connection_hash(transaction, request.provider_id)?), grant_list: Vec::new() };
                }
                ProviderQualificationAction::Revoke { model_id } => record.grant_list.retain(|grant| grant.model_id != *model_id),
                ProviderQualificationAction::Grant { probe_operation_id } => {
                    if !declaration_is_current(transaction, request.provider_id, &record)? { return Err(CommandError::new(ErrorCode::UnsupportedVersion, "请先声明支持的API或本地服务账号；未知、订阅或失效声明不可授予")); }
                    let cursor: Option<String> = transaction.query_row("SELECT cursor_json FROM operations WHERE operation_id=?1 AND owner_kind='provider' AND owner_id=?2 AND status='completed' AND json_extract(cursor_json,'$.action')='provider_protocol_probe'", params![probe_operation_id.to_string(), request.provider_id.to_string()], |row| row.get(0)).optional()?;
                    let cursor: serde_json::Value = serde_json::from_str(&cursor.ok_or_else(|| CommandError::conflict("请选择当前Provider已成功完成的六步诊断"))?).map_err(|_| CommandError::internal("诊断证据无效"))?;
                    let outcome: ProviderProbeOutcome = serde_json::from_value(cursor["probeOutcome"].clone()).map_err(|_| CommandError::conflict("诊断结果缺失"))?;
                    let identity: ProbeIdentity = serde_json::from_value(cursor["qualificationIdentity"].clone()).map_err(|_| CommandError::conflict("旧诊断缺少冻结身份，请重新进行六步诊断"))?;
                    let current = probe_identity(transaction, request.provider_id, &outcome.model_id)?;
                    if outcome.operation_id != *probe_operation_id || outcome.provider_id != request.provider_id || outcome.protocol != provider.protocol || outcome.status != ProviderProbeStatus::Passed || outcome.profile != ProviderProbeProfile::TextAndStreamingTools || outcome.completed_step_count != 6 || outcome.error_code.is_some() || outcome.checked_at <= 0 || outcome.checked_at > now || now - outcome.checked_at > PROBE_MAX_AGE_MS || identity.connection_hash != current.connection_hash || identity.model_row_id != current.model_row_id || identity.model_revision != current.model_revision {
                        return Err(CommandError::conflict("诊断范围、身份或时效不满足模型资格，请重新检查"));
                    }
                    record.grant_list.retain(|grant| grant.model_id != outcome.model_id);
                    record.grant_list.push(ModelGrant { model_id: outcome.model_id, identity, probe_operation_id: *probe_operation_id, checked_at: outcome.checked_at, expires_at: outcome.checked_at.checked_add(QUALIFICATION_LIFETIME_MS).ok_or_else(|| CommandError::conflict("资格时间超出范围"))?, evidence_version: 1 });
                }
            }
            save_record(transaction, request.provider_id, &record, revision, now)?;
            let view = read_view(transaction, request.provider_id, now)?;
            let allowed = view.model_list.iter().any(|model| model.is_effective);
            let denied = record.account_kind == ProviderAccountKind::OfficialSubscription;
            transaction.execute("UPDATE providers SET route_eligibility=?2,verification_state=?3,verified_at=?4,verification_source=?5 WHERE id=?1", params![request.provider_id.to_string(),if allowed {"allowed"} else if denied {"denied"} else {"unknown"},if allowed {"verified"} else {"unverified"},allowed.then_some(now),allowed.then_some("local-model-evidence-v1")])?;
            store_operation(transaction, request.operation_id, "provider", Some(request.provider_id), &hash, &view, now)?;
            Ok(view)
        })
    }
}
