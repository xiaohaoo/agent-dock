use super::{
    Database,
    config_operation_repository::{ConfigPendingFile, ConfigPendingPlan},
    credential_repository::read_refs,
    provider_repository::{ensure_no_credential_pending, find_provider, request_hash},
    route_token_repository::read_current,
    routing_repository::read_routing_config,
};
use crate::{
    domain::{
        AuthType, CommandError, ErrorCode, Protocol, RouteEligibility, ToolId, VerificationState,
        backup::{ToolRestorePointKind, ToolRestorePointPlan},
        credential::{CredentialBinding, CredentialKind},
        is_official_subscription,
        route_token::RouteTokenRecord,
        routing_takeover::{
            RoutingResumePlan, RoutingTakeoverRecord, RoutingTakeoverRequest, is_sha256,
        },
        unix_millis,
    },
    platform::filesystem::sha256_bytes,
};
use rusqlite::{Connection, OptionalExtension, params};
use uuid::Uuid;

const ACTIVE_KEY: &str = "routing.active_takeover.codex";

pub(crate) struct RoutingTakeoverSource {
    pub sha256: String,
    pub token: RouteTokenRecord,
    pub credential_list: Vec<CredentialBinding>,
    pub first_restore_point: Option<ToolRestorePointPlan>,
    pub resume_plan: Option<RoutingResumePlan>,
}

/// 在同一事务内冻结所有可进入故障转移队列的来源，不能只检查首选项。
fn read_source(
    connection: &Connection,
    request: &RoutingTakeoverRequest,
    own_operation: Option<Uuid>,
) -> Result<RoutingTakeoverSource, CommandError> {
    request.validate()?;
    let resume_plan = super::routing_resume_repository::read_resume_plan(connection)?;
    if resume_plan
        .as_ref()
        .is_some_and(|plan| plan.request != *request)
    {
        return Err(CommandError::new(
            ErrorCode::RecoveryRequired,
            "存在已冻结的原生重接管计划，不能使用其他请求绕过",
        ));
    }
    let occupied: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM settings WHERE key=?1) OR EXISTS(SELECT 1 FROM pending_operations WHERE tool_id=?2 AND (?3 IS NULL OR operation_id<>?3))",
        params![ACTIVE_KEY,request.tool_id.as_str(),own_operation.map(|id|id.to_string())],|row|row.get(0))?;
    if occupied {
        return Err(CommandError::new(
            ErrorCode::RecoveryRequired,
            "工具存在活动接管或其他待完成配置",
        ));
    }
    let binding: (String, Option<String>, Option<String>, Option<String>, u64) = connection
        .query_row(
            "SELECT mode,current_provider_id,direct_provider_id,route_provider_id,revision FROM tool_bindings WHERE tool_id=?1",
            [request.tool_id.as_str()],
            |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?,row.get(4)?)),
        ).optional()?.ok_or_else(|| CommandError::conflict("接管前必须建立直连绑定"))?;
    if binding.0 != "direct"
        || binding.1.is_none()
        || binding.1 != binding.2
        || binding.4 != request.expected_binding_revision
    {
        return Err(CommandError::conflict("直连绑定已变化，请重新审查接管"));
    }
    let token = read_current(connection, &request.tool_id)?
        .ok_or_else(|| CommandError::conflict("接管前必须准备工具入口令牌"))?;
    if token.revision != request.expected_token_revision {
        return Err(CommandError::conflict("工具入口令牌已变化"));
    }
    let pending_token: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM credential_pending_operations WHERE owner_kind='tool' AND owner_id=?1)",
        [request.tool_id.as_str()], |row| row.get(0))?;
    if pending_token {
        return Err(CommandError::new(
            ErrorCode::RecoveryRequired,
            "工具入口令牌仍待恢复",
        ));
    }
    let port: Option<(String, u64)> = connection
        .query_row(
            "SELECT value_json,revision FROM settings WHERE key='routing.listen_port'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let configured_port = port
        .as_ref()
        .map(|(json, _)| serde_json::from_str::<u16>(json))
        .transpose()
        .map_err(|_| CommandError::conflict("路由端口记录无效"))?
        .unwrap_or(15721);
    if configured_port != request.listen_port {
        return Err(CommandError::conflict("路由监听端口已变化"));
    }
    let config = read_routing_config(connection, &request.tool_id)?;
    let alias_collision: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM routing_model_aliases WHERE tool_id=?1 AND alias=?2)",
        params![request.tool_id.as_str(), request.model_id],
        |row| row.get(0),
    )?;
    if alias_collision {
        return Err(CommandError::conflict(
            "接管模型与聚合别名重名，请先明确模型归属",
        ));
    }
    let member_list: Vec<(String, String, bool, i64, bool, u64)> = {
        let mut statement = connection.prepare(
            "SELECT provider_id,member_type,enabled,sort_order,is_default,revision FROM routing_members WHERE tool_id=?1 ORDER BY member_type,sort_order,provider_id")?;
        statement
            .query_map([request.tool_id.as_str()], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?
    };
    let mut provider_list = Vec::new();
    let mut source_credential_list = Vec::new();
    let mut has_selected_member = false;
    for (id, kind, enabled, _, _, _) in &member_list {
        if kind != "failover" || !enabled {
            continue;
        }
        let provider_id =
            Uuid::parse_str(id).map_err(|_| CommandError::conflict("路由成员身份无效"))?;
        let provider = find_provider(connection, provider_id)?;
        if !provider.enabled
            || !matches!(provider.route_eligibility, RouteEligibility::Allowed)
            || !matches!(provider.verification_state, VerificationState::Verified)
            || is_official_subscription(&provider.category, provider.auth_type)
            || !matches!(provider.protocol, Protocol::OpenaiResponses)
            || !matches!(provider.auth_type, AuthType::ApiKey)
            || !provider.models.contains(&request.model_id)
            || !super::provider_qualification_repository::has_qualification(connection, provider_id, Some(&request.model_id), crate::domain::unix_millis()?)?
        {
            return Err(CommandError::new(
                ErrorCode::UnsupportedVersion,
                "启用的路由成员尚未满足Responses/API Key及模型资格",
            ));
        }
        ensure_no_credential_pending(connection, provider_id)?;
        let credential_list: Vec<CredentialBinding> = read_refs(connection, provider_id)?;
        for credential in &credential_list {
            credential.validate(provider_id)?;
        }
        if credential_list.len() != 1 || credential_list[0].kind != CredentialKind::ApiKey {
            return Err(CommandError::conflict("路由成员必须具有唯一API Key引用"));
        }
        has_selected_member |= provider_id == request.provider_id;
        source_credential_list.extend(credential_list.iter().cloned());
        let model_revision_list: Vec<(String, u64)> = {
            let mut statement = connection.prepare("SELECT model_id,revision FROM provider_models WHERE provider_id=?1 ORDER BY model_id")?;
            statement
                .query_map([provider_id.to_string()], |row| {
                    Ok((row.get(0)?, row.get(1)?))
                })?
                .collect::<Result<Vec<_>, _>>()?
        };
        let qualification = super::provider_qualification_repository::read_view(connection, provider_id, crate::domain::unix_millis()?)?;
        provider_list.push((provider, credential_list, model_revision_list, qualification));
    }
    if !has_selected_member {
        return Err(CommandError::conflict(
            "首选Provider不在启用的故障转移队列中",
        ));
    }
    let snapshot_list: Vec<(String, u64)> = {
        let mut statement = connection.prepare(
            "SELECT file_path,revision FROM tool_snapshots WHERE tool_id=?1 ORDER BY file_path",
        )?;
        statement
            .query_map([request.tool_id.as_str()], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })?
            .collect::<Result<Vec<_>, _>>()?
    };
    if snapshot_list
        .iter()
        .any(|(_, revision)| *revision >= i64::MAX as u64)
    {
        return Err(CommandError::conflict("工具文件快照版本已达到上限"));
    }
    let mut sha256 = sha256_bytes(
        &serde_json::to_vec(&(
            &binding,
            &token,
            &port,
            &config,
            &member_list,
            &provider_list,
            &snapshot_list,
        ))
        .map_err(|_| CommandError::internal("路由接管来源无法编码"))?,
    );
    if let Some(plan) = &resume_plan {
        sha256 = request_hash(&(&sha256, plan))?;
    }
    let first_restore_point = super::provider_switch_repository::read_first_restore_point(
        connection,
        &request.tool_id,
        "codex.config",
    )?;
    Ok(RoutingTakeoverSource {
        sha256,
        token,
        credential_list: source_credential_list,
        first_restore_point,
        resume_plan,
    })
}

/// pending 也算受管状态；文件发布后数据库尚未提交时同样不能停止监听。
pub(super) fn ensure_no_native_takeover(
    connection: &Connection,
    tool_id: Option<&ToolId>,
) -> Result<(), CommandError> {
    let occupied: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM settings WHERE key='routing.active_takeover.codex' AND (?1 IS NULL OR ?1='codex')) OR EXISTS(SELECT 1 FROM pending_operations WHERE operation_type IN ('routing_takeover','routing_restore') AND (?1 IS NULL OR tool_id=?1))",
        [tool_id.map(ToolId::as_str)], |row| row.get(0))?;
    if occupied {
        return Err(CommandError::new(
            ErrorCode::RecoveryRequired,
            "原生路由接管尚未恢复直连，不能执行此操作",
        ));
    }
    Ok(())
}

pub(super) fn verify_backup(
    connection: &Connection,
    plan: &ToolRestorePointPlan,
) -> Result<(), CommandError> {
    plan.validate()?;
    if plan
        .envelope_hash
        .as_deref()
        .is_none_or(|hash| !is_sha256(hash))
        || plan.file_size.is_none()
    {
        return Err(CommandError::new(
            ErrorCode::BackupUnavailable,
            "恢复点尚未封存",
        ));
    }
    let matches: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM backup_records WHERE id=?1 AND operation_id=?2 AND backup_type=?3 AND tool_id=?4 AND source_path_id=?5 AND backup_path=?6 AND content_hash=?7 AND file_size=?8 AND storage_format='encrypted' AND envelope_version=1 AND key_wrap_mode='keychain' AND keychain_ref_json=?9 AND verified_at IS NOT NULL)",
        params![plan.backup_id.to_string(),plan.operation_id.to_string(),plan.backup_type.as_str(),plan.tool_id.as_str(),plan.path_id,plan.relative_path(),plan.envelope_hash,plan.file_size,
            serde_json::to_string(&plan.keychain_ref).map_err(|_| CommandError::internal("恢复点引用无法编码"))?], |row| row.get(0))?;
    if !matches {
        return Err(CommandError::new(
            ErrorCode::BackupUnavailable,
            "接管恢复点与完整备份索引不一致",
        ));
    }
    Ok(())
}

impl Database {
    pub(crate) fn routing_takeover_source(
        &self,
        request: &RoutingTakeoverRequest,
    ) -> Result<RoutingTakeoverSource, CommandError> {
        self.transaction(|transaction| read_source(transaction, request, None))
    }

    pub(crate) fn routing_takeover_publishing_source(
        &self,
        request: &RoutingTakeoverRequest,
    ) -> Result<RoutingTakeoverSource, CommandError> {
        self.transaction(|transaction| {
            read_source(transaction, request, Some(request.operation_id))
        })
    }

    pub(crate) fn begin_routing_takeover(
        &self,
        request: &RoutingTakeoverRequest,
        source_sha256: &str,
        file: ConfigPendingFile,
    ) -> Result<(), CommandError> {
        request.validate()?;
        if file.before_hash.as_deref() != Some(&request.expected_config_hash)
            || !is_sha256(source_sha256)
        {
            return Err(CommandError::conflict("接管原文件或来源摘要与审查不一致"));
        }
        self.transaction(|transaction| {
            let existing: Option<(String,String,String,String,String)> = transaction.query_row(
                "SELECT p.request_hash,p.source_versions_json,p.target_state_json,f.before_hash,f.after_hash FROM pending_operations p JOIN pending_operation_files f USING(operation_id) WHERE p.operation_id=?1 AND p.operation_type='routing_takeover' AND f.file_path=?2 AND (SELECT COUNT(*) FROM pending_operation_files WHERE operation_id=p.operation_id)=1",
                params![request.operation_id.to_string(),file.file_path],|row|Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?,row.get(4)?))).optional()?;
            if let Some((stored_hash, source_json, target_json, before_hash, after_hash)) = existing {
                if stored_hash != request_hash(request)? { return Err(CommandError::new(ErrorCode::OperationIdConflict,"接管操作ID参数不一致")); }
                let source: serde_json::Value = serde_json::from_str(&source_json).map_err(|_|CommandError::conflict("接管来源记录无效"))?;
                let target: serde_json::Value = serde_json::from_str(&target_json).map_err(|_|CommandError::conflict("接管目标记录无效"))?;
                if source["sourceSha256"] != source_sha256 || before_hash != request.expected_config_hash || after_hash != file.after_hash
                    || target["routingTakeoverRequest"] != serde_json::to_value(request).map_err(|_|CommandError::internal("接管请求无法编码"))? {
                    return Err(CommandError::conflict("重复接管计划与原记录不一致"));
                }
                return Ok(());
            }
            let source = read_source(transaction, request, None)?;
            if source.sha256 != source_sha256 { return Err(CommandError::conflict("接管来源已变化")); }
            Self::create_config_pending_in_transaction(transaction, &ConfigPendingPlan {
                operation_id: request.operation_id, owner: crate::repository::config_operation_repository::ConfigPendingOwner::Tool(request.tool_id.clone()),
                operation_type: "routing_takeover".into(), request_hash: request_hash(request)?,
                target_provider_id: Some(request.provider_id), expected_revision: request.expected_binding_revision,
                target_state_json: serde_json::json!({"routingTakeoverRequest":request,"filePath":file.file_path,"afterHash":file.after_hash}).to_string(),
                source_versions_json: serde_json::json!({"sourceSha256":source.sha256}).to_string(), file_list: vec![file],
            })
        })
    }

    pub(crate) fn commit_routing_takeover(
        &self,
        request: &RoutingTakeoverRequest,
        source_sha256: &str,
        file_path: &str,
        after_hash: &str,
    ) -> Result<RoutingTakeoverRecord, CommandError> {
        request.validate()?;
        if !is_sha256(after_hash) || !is_sha256(source_sha256) {
            return Err(CommandError::invalid("接管发布摘要无效"));
        }
        self.transaction(|transaction| {
            let hash = request_hash(request)?;
            let completed: Option<(String,String)> = transaction.query_row(
                "SELECT request_hash,result FROM config_operation_results WHERE operation_id=?1",[request.operation_id.to_string()],|row|Ok((row.get(0)?,row.get(1)?))).optional()?;
            if let Some((stored_hash, outcome)) = completed {
                if stored_hash != hash { return Err(CommandError::new(ErrorCode::OperationIdConflict,"接管操作ID参数不一致")); }
                if outcome != "committed" { return Err(CommandError::conflict("接管已回滚，不能重新提交")); }
                let record = read_committed_record(transaction, request.operation_id)?;
                if record.source_sha256 != source_sha256 || record.file_path != file_path || record.after_hash != after_hash {
                    return Err(CommandError::conflict("接管重放收据不一致"));
                }
                return Ok(record);
            }
            // 自己的pending由下方精确校验，不把它当作另一个活动接管。
            let own_pending: bool = transaction.query_row("SELECT EXISTS(SELECT 1 FROM pending_operations WHERE operation_id=?1 AND tool_id=?2 AND operation_type='routing_takeover')",params![request.operation_id.to_string(),request.tool_id.as_str()],|row|row.get(0))?;
            if !own_pending { return Err(CommandError::conflict("接管计划不存在")); }
            let source = read_source(transaction, request, Some(request.operation_id))?;
            if source.sha256 != source_sha256 { return Err(CommandError::conflict("接管来源已变化，保留待恢复文件")); }
            let row: Option<(String,String,String,Option<String>,String)> = transaction.query_row(
                "SELECT f.before_hash,f.backup_plan_json,p.target_state_json,f.rollback_backup_id,f.after_hash FROM pending_operations p JOIN pending_operation_files f USING(operation_id) JOIN operations o USING(operation_id) WHERE p.operation_id=?1 AND p.tool_id=?2 AND p.operation_type='routing_takeover' AND p.target_provider_id=?3 AND p.request_hash=?4 AND p.expected_revision=?5 AND p.phase='files_published' AND o.status='running' AND f.phase='published' AND f.file_path=?6 AND json_extract(p.source_versions_json,'$.sourceSha256')=?7 AND (SELECT COUNT(*) FROM pending_operation_files WHERE operation_id=p.operation_id)=1",
                params![request.operation_id.to_string(),request.tool_id.as_str(),request.provider_id.to_string(),hash,request.expected_binding_revision,file_path,source_sha256],
                |row|Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?,row.get(4)?))).optional()?;
            let (before_hash, plan_json, target_json, rollback_id, stored_after) = row.ok_or_else(||CommandError::conflict("接管发布收据不完整"))?;
            let target: serde_json::Value = serde_json::from_str(&target_json).map_err(|_|CommandError::conflict("接管目标记录无效"))?;
            if stored_after != after_hash || target["afterHash"] != after_hash || target["filePath"] != file_path
                || target["routingTakeoverRequest"] != serde_json::to_value(request).map_err(|_|CommandError::internal("接管请求无法编码"))? {
                return Err(CommandError::conflict("接管发布收据与计划不一致"));
            }
            let plan_list: Vec<ToolRestorePointPlan> = serde_json::from_str(&plan_json).map_err(|_|CommandError::new(ErrorCode::BackupUnavailable,"接管恢复点计划无效"))?;
            let mut kind_set = std::collections::HashSet::new();
            for plan in &plan_list {
                if plan.operation_id != request.operation_id || plan.tool_id != request.tool_id || plan.path_id != "codex.config" || !kind_set.insert(plan.backup_type.as_str()) {
                    return Err(CommandError::new(ErrorCode::BackupUnavailable,"接管恢复点归属不一致"));
                }
                verify_backup(transaction, plan)?;
            }
            let takeover = plan_list.iter().find(|plan|plan.backup_type == ToolRestorePointKind::ToolTakeover)
                .ok_or_else(||CommandError::new(ErrorCode::BackupUnavailable,"缺少本次接管恢复点"))?;
            let rollback = plan_list.iter().find(|plan|plan.backup_type == ToolRestorePointKind::OperationRollback)
                .ok_or_else(||CommandError::new(ErrorCode::BackupUnavailable,"缺少操作回滚点"))?;
            if rollback_id != Some(rollback.backup_id.to_string()) {
                return Err(CommandError::new(ErrorCode::BackupUnavailable,"回滚点指针不一致"));
            }
            let first = super::provider_switch_repository::read_first_restore_point(transaction,&request.tool_id,"codex.config")?
                .ok_or_else(||CommandError::new(ErrorCode::BackupUnavailable,"缺少首次写入恢复点"))?;
            verify_backup(transaction, &first)?;
            let now = unix_millis()?;
            let mut token = source.token;
            token.auth_mode = "api_key_token".into();
            token.revision = token
                .revision
                .checked_add(1)
                .ok_or_else(|| CommandError::conflict("路由令牌修订达到上限"))?;
            transaction.execute("UPDATE route_credentials SET auth_mode=?2,revision=?3,updated_at=?4 WHERE tool_id=?1",params![request.tool_id.as_str(),token.auth_mode,token.revision,now])?;
            let revision = request
                .expected_binding_revision
                .checked_add(1)
                .ok_or_else(|| CommandError::conflict("工具绑定修订达到上限"))?;
            if let Some(plan) = &source.resume_plan {
                super::routing_resume_repository::commit_resume_intent(transaction,plan,revision)?;
            }
            transaction.execute("UPDATE tool_bindings SET mode='routing',current_provider_id=?2,route_provider_id=?2,revision=?3,updated_at=?4 WHERE tool_id=?1",params![request.tool_id.as_str(),request.provider_id.to_string(),revision,now])?;
            transaction.execute("INSERT INTO tool_snapshots(tool_id,file_path,file_hash,desired_hash,projection_version,last_written_at,last_verified_at,revision,restore_backup_id,sync_status) VALUES(?1,?2,?3,?3,?4,?5,?5,1,?6,'synced') ON CONFLICT(tool_id,file_path) DO UPDATE SET file_hash=?3,desired_hash=?3,projection_version=?4,last_written_at=?5,last_verified_at=?5,restart_required=NULL,revision=revision+1,restore_backup_id=?6,sync_status='synced'",
                params![request.tool_id.as_str(),file_path,after_hash,format!("codex-routing-v1:{revision}"),now,takeover.backup_id.to_string()])?;
            let record = RoutingTakeoverRecord { format_version:1,request:request.clone(),source_sha256:source_sha256.into(),file_path:file_path.into(),before_hash,after_hash:after_hash.into(),binding_revision:revision,token,restore_point:takeover.clone() };
            let json = serde_json::to_string(&record).map_err(|_|CommandError::internal("接管记录无法编码"))?;
            transaction.execute("INSERT INTO settings(key,value_json,revision,updated_at) VALUES(?1,?2,1,?3)",params![ACTIVE_KEY,json,now])?;
            transaction.execute("UPDATE operations SET cursor_json=json_set(cursor_json,'$.routingTakeoverRecord',json(?2)) WHERE operation_id=?1",params![request.operation_id.to_string(),json])?;
            Self::complete_config_pending_in_transaction(transaction,request.operation_id,&hash,"committed",Some(revision))?;
            Ok(record)
        })
    }

    pub(crate) fn active_routing_takeover(
        &self,
    ) -> Result<Option<RoutingTakeoverRecord>, CommandError> {
        self.transaction(|transaction| {
            let json: Option<String> = transaction.query_row("SELECT value_json FROM settings WHERE key=?1",[ACTIVE_KEY],|row|row.get(0)).optional()?;
            let Some(json) = json else { return Ok(None); };
            let record: RoutingTakeoverRecord = serde_json::from_str(&json).map_err(|_|CommandError::new(ErrorCode::RecoveryRequired,"活动接管记录无法解析"))?;
            record.request.validate()?;
            if record.format_version != 1
                || record.request.expected_binding_revision.checked_add(1)
                    != Some(record.binding_revision)
                || record.token.auth_mode != "api_key_token"
                || record.request.expected_token_revision.checked_add(1)
                    != Some(record.token.revision)
                || record.restore_point.backup_type != ToolRestorePointKind::ToolTakeover
                || record.restore_point.operation_id != record.request.operation_id || record.restore_point.tool_id != record.request.tool_id
                || record.restore_point.path_id != "codex.config"
                || !is_sha256(&record.source_sha256) || !is_sha256(&record.before_hash) || !is_sha256(&record.after_hash)
                || read_committed_record(transaction,record.request.operation_id)? != record {
                return Err(CommandError::new(ErrorCode::RecoveryRequired,"活动接管身份与完成记录不一致"));
            }
            record.token.validate(&record.request.tool_id)?;
            verify_backup(transaction,&record.restore_point)?;
            let matches: bool = transaction.query_row(
                "SELECT EXISTS(SELECT 1 FROM tool_bindings b JOIN tool_snapshots s ON s.tool_id=b.tool_id JOIN config_operation_results r ON r.tool_id=b.tool_id WHERE b.tool_id=?1 AND b.mode='routing' AND b.revision=?2 AND b.current_provider_id=?3 AND b.route_provider_id=?3 AND s.file_path=?4 AND s.file_hash=?5 AND s.desired_hash=?5 AND s.projection_version=?6 AND s.restore_backup_id=?7 AND s.sync_status='synced' AND s.last_verified_at IS NOT NULL AND r.operation_id=?8 AND r.request_hash=?9 AND r.result='committed' AND r.revision=?2)",
                params![record.request.tool_id.as_str(),record.binding_revision,record.request.provider_id.to_string(),record.file_path,record.after_hash,format!("codex-routing-v1:{}",record.binding_revision),record.restore_point.backup_id.to_string(),record.request.operation_id.to_string(),request_hash(&record.request)?],|row|row.get(0))?;
            if !matches || read_current(transaction,&record.request.tool_id)? != Some(record.token.clone()) {
                return Err(CommandError::new(ErrorCode::RecoveryRequired,"活动接管绑定、令牌或快照已变化"));
            }
            Ok(Some(record))
        })
    }

    pub(crate) fn ensure_native_routing_restored(&self) -> Result<(), CommandError> {
        self.transaction(|transaction| ensure_no_native_takeover(transaction, None))
    }
}

pub(super) fn read_committed_record(
    connection: &Connection,
    operation_id: Uuid,
) -> Result<RoutingTakeoverRecord, CommandError> {
    let json: Option<String> = connection.query_row(
        "SELECT json_extract(cursor_json,'$.routingTakeoverRecord') FROM operations WHERE operation_id=?1 AND operation_kind='config_publish' AND status='committed' AND phase='completed'",[operation_id.to_string()],|row|row.get(0)).optional()?.flatten();
    serde_json::from_str(
        &json.ok_or_else(|| CommandError::new(ErrorCode::RecoveryRequired, "接管完成记录缺失"))?,
    )
    .map_err(|_| CommandError::new(ErrorCode::RecoveryRequired, "接管完成记录无效"))
}
