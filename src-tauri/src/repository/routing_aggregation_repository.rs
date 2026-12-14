use super::{Database, provider_repository, routing_repository::read_routing_config};
use crate::domain::{
    CommandError, ErrorCode, RouteEligibility, ToolId, ToolMode, VerificationState,
    is_official_subscription, routing::*,
};
use rusqlite::{Connection, OptionalExtension, params};
use uuid::Uuid;

impl Database {
    pub fn get_routing_aggregation(
        &self,
        tool_id: &ToolId,
    ) -> Result<RoutingAggregationView, CommandError> {
        ensure_aggregation_tool(tool_id)?;
        self.transaction(|transaction| read_aggregation(transaction, tool_id))
    }

    pub fn save_routing_aggregation(
        &self,
        request: &RoutingAggregationWriteRequest,
    ) -> Result<RoutingAggregationView, CommandError> {
        request.validate()?;
        self.transaction(|transaction| {
            let request_hash = provider_repository::request_hash(request)?;
            if let Some(view) = provider_repository::operation_result::<RoutingAggregationView>(transaction, request.operation_id, &request_hash)? {
                return Ok(view);
            }
            super::routing_takeover_repository::ensure_no_native_takeover(transaction, Some(&request.tool_id))?;
            let tool_pending: bool = transaction.query_row("SELECT EXISTS(SELECT 1 FROM credential_pending_operations WHERE owner_kind='tool' AND owner_id=?1)",[request.tool_id.as_str()],|row|row.get(0))?;
            if tool_pending {
                return Err(CommandError::new(ErrorCode::RecoveryRequired,"工具凭据待恢复，请先完成恢复"));
            }
            let current = read_aggregation(transaction, &request.tool_id)?;
            if current.config.revision != request.expected_revision || current.binding_revision != request.expected_binding_revision {
                return Err(CommandError::conflict("聚合成员、路由策略或工具默认项已变化，请重新加载"));
            }
            if matches!(current.mode, ToolMode::Aggregation) && request.default_provider_id.is_none() {
                return Err(CommandError::conflict("请先选择替代默认项或退出聚合，再移除最后一个启用成员"));
            }
            for member in &request.member_list {
                let provider = provider_repository::find_provider(transaction, member.provider_id)?;
                if provider.revision != member.expected_provider_revision {
                    return Err(CommandError::conflict("聚合成员的Provider已变化，请重新加载"));
                }
                if member.enabled {
                    provider_repository::ensure_no_credential_pending(transaction, member.provider_id)?;
                    if !provider.enabled || !matches!(provider.route_eligibility, RouteEligibility::Allowed)
                        || !matches!(provider.verification_state, VerificationState::Verified)
                        || is_official_subscription(&provider.category, provider.auth_type)
                        || !super::provider_qualification_repository::has_qualification(transaction, member.provider_id, None, crate::domain::unix_millis()?)? {
                        return Err(CommandError::conflict("仅启用且路由资格核实通过的Provider可启用聚合"));
                    }
                }
            }
            let enabled_id_list: Vec<String> = request.member_list.iter().filter(|member| member.enabled).map(|member|member.provider_id.to_string()).collect();
            let enabled_json = serde_json::to_string(&enabled_id_list).map_err(|_| CommandError::internal("聚合成员编码失败"))?;
            let referenced: bool = transaction.query_row("SELECT EXISTS(SELECT 1 FROM routing_model_aliases WHERE tool_id=?1 AND provider_id NOT IN (SELECT value FROM json_each(?2)))",params![request.tool_id.as_str(), enabled_json],|row|row.get(0))?;
            if referenced {
                return Err(CommandError::conflict("移除或禁用的成员仍被模型别名引用，请先删除相应别名"));
            }
            let conflict: bool = transaction.query_row("SELECT EXISTS(SELECT 1 FROM routing_model_aliases a JOIN provider_models m ON m.model_id=a.alias WHERE a.tool_id=?1 AND m.provider_id=?2)",params![request.tool_id.as_str(),request.default_provider_id.map(|id|id.to_string())],|row|row.get(0))?;
            if conflict {
                return Err(CommandError::new(ErrorCode::PathConflict,"默认Provider的原始模型与聚合别名重名，请先调整别名"));
            }
            let revision = request.expected_revision.checked_add(1).filter(|revision|*revision<=i64::MAX as u64).ok_or_else(||CommandError::conflict("路由配置版本已达上限"))?;
            let now = crate::domain::unix_millis()?;
            transaction.execute("INSERT INTO routing_configs(tool_id,revision,updated_at) VALUES(?1,?2,?3) ON CONFLICT(tool_id) DO UPDATE SET revision=excluded.revision,updated_at=excluded.updated_at",params![request.tool_id.as_str(),revision,now])?;
            transaction.execute("DELETE FROM routing_members WHERE tool_id=?1 AND member_type='aggregation'",[request.tool_id.as_str()])?;
            for (index, member) in request.member_list.iter().enumerate() {
                transaction.execute("INSERT INTO routing_members(tool_id,provider_id,member_type,sort_order,enabled,is_default,revision) VALUES(?1,?2,'aggregation',?3,?4,?5,?6)",params![request.tool_id.as_str(),member.provider_id.to_string(),index as u64,member.enabled,request.default_provider_id==Some(member.provider_id),revision])?;
            }
            // 只改变聚合模式内部归属，不能覆盖直连或Routing所选Provider。
            if matches!(current.mode, ToolMode::Aggregation) {
                let binding_revision = current.binding_revision.and_then(|revision|revision.checked_add(1)).filter(|revision|*revision<=i64::MAX as u64).ok_or_else(||CommandError::conflict("工具绑定版本已达上限"))?;
                transaction.execute("UPDATE tool_bindings SET current_provider_id=?2,route_provider_id=?2,revision=?3,updated_at=?4 WHERE tool_id=?1",params![request.tool_id.as_str(),request.default_provider_id.map(|id|id.to_string()),binding_revision,now])?;
            }
            let view = read_aggregation(transaction, &request.tool_id)?;
            provider_repository::store_operation(transaction,request.operation_id,"tool",None,&request_hash,&view,now)?;
            Ok(view)
        })
    }
}

fn ensure_aggregation_tool(tool_id: &ToolId) -> Result<(), CommandError> {
    if !matches!(tool_id, ToolId::ClaudeCode | ToolId::Codex) {
        return Err(CommandError::new(
            ErrorCode::UnsupportedFormat,
            "此工具不支持聚合成员",
        ));
    }
    Ok(())
}

fn read_aggregation(
    connection: &Connection,
    tool_id: &ToolId,
) -> Result<RoutingAggregationView, CommandError> {
    let config = read_routing_config(connection, tool_id)?;
    let binding: Option<(String, u64)> = connection
        .query_row(
            "SELECT mode,revision FROM tool_bindings WHERE tool_id=?1",
            [tool_id.as_str()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let (mode, binding_revision) = match binding {
        Some((mode, revision)) => (
            serde_json::from_value(serde_json::Value::String(mode))
                .map_err(|_| CommandError::internal("工具模式无效"))?,
            Some(revision),
        ),
        None => (ToolMode::Direct, None),
    };
    let mut statement = connection.prepare("SELECT provider_id,enabled,revision,is_default FROM routing_members WHERE tool_id=?1 AND member_type='aggregation' ORDER BY sort_order,provider_id")?;
    let mut default_provider_id = None;
    let member_list = statement
        .query_map([tool_id.as_str()], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, bool>(1)?,
                row.get::<_, u64>(2)?,
                row.get::<_, bool>(3)?,
            ))
        })?
        .map(|row| {
            let (id, enabled, revision, is_default) = row?;
            let provider_id =
                Uuid::parse_str(&id).map_err(|_| CommandError::internal("聚合成员引用无效"))?;
            if is_default && enabled {
                default_provider_id = Some(provider_id);
            }
            Ok(RoutingQueueMember {
                provider: provider_repository::find_provider(connection, provider_id)?,
                enabled,
                revision,
            })
        })
        .collect::<Result<Vec<_>, CommandError>>()?;
    Ok(RoutingAggregationView {
        config,
        member_list,
        default_provider_id,
        mode,
        binding_revision,
    })
}
