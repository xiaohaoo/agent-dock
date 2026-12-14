use super::Database;
use crate::domain::{
    CommandError, ConfigIntent, ConfigWriteRequest, OperationAccepted, ToolBindingView, ToolId,
    ToolMode,
};
use rusqlite::{OptionalExtension, params};

fn sqlite_revision(value: u64) -> Result<i64, CommandError> {
    i64::try_from(value).map_err(|_| CommandError::invalid("工具绑定版本超出 SQLite 范围"))
}

fn next_revision(value: u64) -> Result<u64, CommandError> {
    value
        .checked_add(1)
        .filter(|revision| *revision <= i64::MAX as u64)
        .ok_or_else(|| CommandError::conflict("工具绑定版本已达上限"))
}

impl Database {
    /// 只提交 Agent Dock 内部工具模式，原生文件投影仍保持待处理状态。
    pub fn set_tool_mode(
        &self,
        request: &ConfigWriteRequest,
    ) -> Result<OperationAccepted, CommandError> {
        crate::domain::validate_operation_id(
            request.operation_id,
            request.expected_revision,
            request.confirm,
        )?;
        if !request.expected_file_hashes.is_empty() {
            return Err(CommandError::invalid("内部模式切换不接受原生文件哈希"));
        }
        let mode = match &request.intent {
            ConfigIntent::SetMode { mode } => mode,
            _ => return Err(CommandError::invalid("模式切换必须使用 SetMode 操作")),
        };
        if matches!(mode, ToolMode::Routing) && !request.tool_id.supports_routing() {
            return Err(CommandError::new(
                crate::domain::ErrorCode::UnsupportedFormat,
                "此工具不支持本地路由模式",
            ));
        }
        let expected_revision = sqlite_revision(request.expected_revision)?;
        let revision = next_revision(request.expected_revision)?;
        self.transaction(|transaction| {
            let request_hash = super::provider_repository::request_hash(request)?;
            if let Some(result) = super::provider_repository::operation_result::<OperationAccepted>(
                transaction,
                request.operation_id,
                &request_hash,
            )? {
                return Ok(result);
            }
            if matches!(mode, ToolMode::Routing | ToolMode::Aggregation) && transaction.query_row("SELECT EXISTS(SELECT 1 FROM credential_pending_operations WHERE owner_kind='tool' AND owner_id=?1)",[request.tool_id.as_str()],|row|row.get::<_,bool>(0))? {
                return Err(CommandError::new(crate::domain::ErrorCode::RecoveryRequired,"请先恢复此工具的路由令牌操作"));
            }
            super::routing_takeover_repository::ensure_no_native_takeover(transaction, Some(&request.tool_id))?;
            let row: Option<(String, Option<String>, Option<String>, Option<String>)> =
                transaction
                    .query_row(
                        "SELECT mode,current_provider_id,direct_provider_id,route_provider_id FROM tool_bindings WHERE tool_id=?1 AND revision=?2",
                        params![request.tool_id.as_str(), expected_revision],
                        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
                    )
                    .optional()?;
            let Some((_current_mode, _current_provider, direct_provider, mut route_provider)) = row
            else {
                return Err(CommandError::conflict("工具绑定不存在或版本已变化，请重新加载"));
            };
            if matches!(mode, ToolMode::Aggregation) {
                if !matches!(request.tool_id, ToolId::ClaudeCode | ToolId::Codex) {
                    return Err(CommandError::new(crate::domain::ErrorCode::UnsupportedFormat,"此工具不支持聚合模式"));
                }
                let provider_id: String = transaction.query_row(
                    "SELECT p.id FROM routing_members r JOIN providers p ON p.id=r.provider_id WHERE r.tool_id=?1 AND r.member_type='aggregation' AND r.is_default=1 AND r.enabled=1 AND p.enabled=1 AND p.route_eligibility='allowed' AND p.verification_state='verified' AND NOT (p.category='official' AND p.auth_type='oauth')",
                    [request.tool_id.as_str()],|row|row.get(0),
                ).optional()?.ok_or_else(|| CommandError::conflict("请先在聚合管理中保存有效的默认成员"))?;
                let parsed_id = uuid::Uuid::parse_str(&provider_id).map_err(|_|CommandError::internal("聚合默认Provider引用无效"))?;
                super::provider_repository::ensure_no_credential_pending(transaction,parsed_id)?;
                let alias_conflict: bool = transaction.query_row("SELECT EXISTS(SELECT 1 FROM routing_model_aliases a JOIN provider_models m ON m.model_id=a.alias WHERE a.tool_id=?1 AND m.provider_id=?2)",params![request.tool_id.as_str(),provider_id],|row|row.get(0))?;
                if alias_conflict {
                    return Err(CommandError::new(crate::domain::ErrorCode::PathConflict,"聚合默认Provider原始模型与别名重名，请先调整别名"));
                }
                route_provider = Some(provider_id);
            }
            let mode_value = serde_json::to_value(mode)
                .ok()
                .and_then(|value| value.as_str().map(str::to_owned))
                .ok_or_else(|| CommandError::internal("工具模式编码失败"))?;
            let current_provider = match mode {
                ToolMode::Direct => direct_provider,
                ToolMode::Routing | ToolMode::Aggregation => route_provider.clone(),
            };
            let now = crate::domain::unix_millis()?;
            let changed = transaction.execute(
                "UPDATE tool_bindings SET mode=?1,current_provider_id=?2,route_provider_id=?6,revision=revision+1,updated_at=?3 WHERE tool_id=?4 AND revision=?5",
                params![
                    mode_value,
                    current_provider,
                    now,
                    request.tool_id.as_str(),
                    expected_revision,
                    route_provider
                ],
            )?;
            if changed != 1 {
                return Err(CommandError::conflict("工具绑定已变化，请重新加载"));
            }
            let result = OperationAccepted {
                operation_id: request.operation_id,
                status: "committed_pending_native_projection".into(),
            };
            let cursor = serde_json::json!({
                "requestHash": request_hash,
                "result": result,
                "revision": revision,
                "toolId": request.tool_id.as_str(),
                "nativeProjectionPending": true,
            })
            .to_string();
            transaction.execute(
                "INSERT INTO operations(operation_id,operation_kind,owner_kind,phase,status,recovery_state,cursor_json,created_at,updated_at,completed_at) VALUES(?1,'config_publish','tool','completed','committed','none',?2,?3,?3,?3)",
                params![request.operation_id.to_string(), cursor, now],
            )?;
            Ok(result)
        })
    }

    pub fn switch_routing_provider(
        &self,
        request: &ConfigWriteRequest,
    ) -> Result<OperationAccepted, CommandError> {
        crate::domain::validate_operation_id(
            request.operation_id,
            request.expected_revision,
            request.confirm,
        )?;
        if !request.expected_file_hashes.is_empty() {
            return Err(CommandError::invalid("路由内部切换不接受原生文件哈希"));
        }
        let provider_id = match &request.intent {
            ConfigIntent::SetProvider { provider_id } => *provider_id,
            _ => return Err(CommandError::invalid("路由切换必须使用 SetProvider 操作")),
        };
        if provider_id.is_nil() {
            return Err(CommandError::invalid("Provider ID 无效"));
        }
        if !request.tool_id.supports_routing() {
            return Err(CommandError::new(
                crate::domain::ErrorCode::UnsupportedFormat,
                "此工具不支持本地路由 Provider 切换",
            ));
        }
        let expected_revision = sqlite_revision(request.expected_revision)?;
        let revision = next_revision(request.expected_revision)?;
        self.transaction(|transaction| {
            let request_hash = super::provider_repository::request_hash(request)?;
            if let Some(result) = super::provider_repository::operation_result::<OperationAccepted>(
                transaction,
                request.operation_id,
                &request_hash,
            )? {
                return Ok(result);
            }
            super::routing_takeover_repository::ensure_no_native_takeover(transaction, Some(&request.tool_id))?;
            let mode: String = transaction
                .query_row(
                    "SELECT mode FROM tool_bindings WHERE tool_id=?1 AND revision=?2",
                    params![request.tool_id.as_str(), expected_revision],
                    |row| row.get(0),
                )
                .optional()?
                .ok_or_else(|| CommandError::conflict("工具绑定不存在或版本已变化，请重新加载"))?;
            if mode != "routing" && mode != "aggregation" {
                return Err(CommandError::conflict("只有内部路由或聚合模式支持 Provider 切换"));
            }
            let provider_state: Option<(bool, String, String)> = transaction
                .query_row(
                    "SELECT enabled,route_eligibility,verification_state FROM providers WHERE id=?1",
                    [provider_id.to_string()],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()?;
            let Some((enabled, eligibility, verification)) = provider_state else {
                return Err(CommandError::not_found("Provider 不存在"));
            };
            if !enabled || eligibility != "allowed" || verification != "verified" {
                return Err(CommandError::conflict("Provider 尚未通过路由资格核实"));
            }
            super::provider_repository::ensure_no_credential_pending(transaction, provider_id)?;
            let member_type = if mode == "aggregation" {
                "aggregation"
            } else {
                "failover"
            };
            let member_enabled: Option<bool> = transaction
                .query_row(
                    "SELECT enabled FROM routing_members WHERE tool_id=?1 AND provider_id=?2 AND member_type=?3",
                    params![request.tool_id.as_str(), provider_id.to_string(), member_type],
                    |row| row.get(0),
                )
                .optional()?;
            if member_enabled != Some(true) {
                return Err(CommandError::conflict("Provider 不是当前工具启用的路由成员"));
            }
            if mode == "aggregation" {
                let alias_conflict: bool = transaction.query_row(
                    "SELECT EXISTS(SELECT 1 FROM routing_model_aliases a JOIN provider_models m ON m.model_id=a.alias WHERE a.tool_id=?1 AND m.provider_id=?2)",
                    params![request.tool_id.as_str(),provider_id.to_string()], |row| row.get(0),
                )?;
                if alias_conflict {
                    return Err(CommandError::new(crate::domain::ErrorCode::PathConflict,"新默认Provider的原始模型与聚合别名重名，请先调整别名"));
                }
                transaction.execute(
                    "UPDATE routing_members SET is_default=0 WHERE tool_id=?1 AND member_type='aggregation'",
                    [request.tool_id.as_str()],
                )?;
                transaction.execute(
                    "UPDATE routing_members SET is_default=1 WHERE tool_id=?1 AND provider_id=?2 AND member_type='aggregation'",
                    params![request.tool_id.as_str(), provider_id.to_string()],
                )?;
            }
            let changed = transaction.execute(
                "UPDATE tool_bindings SET current_provider_id=?1,route_provider_id=?1,revision=revision+1,updated_at=?2 WHERE tool_id=?3 AND revision=?4",
                params![provider_id.to_string(), crate::domain::unix_millis()?, request.tool_id.as_str(), expected_revision],
            )?;
            if changed != 1 {
                return Err(CommandError::conflict("工具绑定已变化，请重新加载"));
            }
            let result = OperationAccepted {
                operation_id: request.operation_id,
                status: "committed".into(),
            };
            let cursor = serde_json::json!({
                "requestHash": request_hash,
                "result": {
                    "operationId": result.operation_id,
                    "status": result.status.clone(),
                    "revision": revision,
                },
                "providerId": provider_id,
            })
            .to_string();
            transaction.execute(
                "INSERT INTO operations(operation_id,operation_kind,owner_kind,phase,status,cursor_json,created_at,updated_at,completed_at) VALUES(?1,'config_publish','tool','completed','committed',?2,?3,?3,?3)",
                params![request.operation_id.to_string(), cursor, crate::domain::unix_millis()?],
            )?;
            Ok(result)
        })
    }

    pub fn active_routing_tools(&self) -> Result<Vec<String>, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let mut statement = connection.prepare(
            "SELECT tool_id FROM tool_bindings WHERE mode IN ('routing','aggregation') ORDER BY tool_id",
        )?;
        Ok(statement
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?)
    }

    pub fn tool_binding(&self, tool: &ToolId) -> Result<ToolBindingView, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let row = connection.query_row("SELECT mode,current_provider_id,direct_provider_id,route_provider_id,revision FROM tool_bindings WHERE tool_id=?1",[tool.as_str()],|row|Ok((row.get::<_,String>(0)?,row.get::<_,Option<String>>(1)?,row.get::<_,Option<String>>(2)?,row.get::<_,Option<String>>(3)?,row.get::<_,u64>(4)?))).optional()?;
        let Some((mode, current, direct, route, revision)) = row else {
            return Err(CommandError::not_found("该工具尚无已发布的绑定"));
        };
        let mode: ToolMode = serde_json::from_value(serde_json::Value::String(mode))
            .map_err(|_| CommandError::internal("工具模式无效"))?;
        let projection_marker = format!("provider-direct-v1:{revision}");
        let snapshot: Option<(Option<String>, Option<bool>, Option<String>, String, Option<String>)> = connection.query_row(
            "SELECT file_hash,restart_required,projection_version,sync_status,desired_hash FROM tool_snapshots WHERE tool_id=?1 ORDER BY CASE WHEN projection_version=?2 AND sync_status='synced' THEN 0 ELSE 1 END,last_verified_at DESC,file_path LIMIT 1",
            params![tool.as_str(), projection_marker], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?))).optional()?;
        let (config_hash, restart_required, projection_version, sync_status, desired_hash) =
            snapshot.unwrap_or_default();
        let is_current_direct_projection = matches!(&mode, ToolMode::Direct)
            && projection_version.as_deref() == Some(projection_marker.as_str())
            && sync_status == "synced"
            && config_hash.is_some()
            && config_hash == desired_hash;
        let native_projection_pending: bool = connection.query_row("SELECT EXISTS(SELECT 1 FROM operations WHERE operation_kind='config_publish' AND owner_kind='tool' AND status='committed' AND json_extract(cursor_json,'$.toolId')=?1 AND json_extract(cursor_json,'$.nativeProjectionPending')=1)",[tool.as_str()],|row|row.get(0))?;
        let native_projection_pending = native_projection_pending && !is_current_direct_projection;
        let parse_id = |value: Option<String>| {
            value
                .map(|id| uuid::Uuid::parse_str(&id))
                .transpose()
                .map_err(|_| CommandError::internal("工具绑定引用无效"))
        };
        Ok(ToolBindingView {
            tool_id: tool.clone(),
            mode,
            current_provider_id: parse_id(current)?,
            direct_provider_id: parse_id(direct)?,
            route_provider_id: parse_id(route)?,
            revision,
            runtime_status: "unknown".into(),
            restart_required,
            config_hash,
            native_projection_pending,
        })
    }
}
