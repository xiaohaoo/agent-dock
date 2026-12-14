use super::{Database, provider_repository, routing_repository::read_routing_config};
use crate::domain::{
    CommandError, RouteEligibility, ToolId, VerificationState, is_official_subscription, routing::*,
};
use rusqlite::{Connection, params};
use uuid::Uuid;

impl Database {
    pub fn get_routing_queue(&self, tool_id: &ToolId) -> Result<RoutingQueueView, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        read_queue(&connection, tool_id)
    }

    pub fn save_routing_queue(
        &self,
        request: &RoutingQueueWriteRequest,
    ) -> Result<RoutingQueueView, CommandError> {
        request.validate()?;
        self.transaction(|transaction| {
            let request_hash = provider_repository::request_hash(request)?;
            if let Some(result) = provider_repository::operation_result::<RoutingQueueView>(
                transaction, request.operation_id, &request_hash,
            )? {
                return Ok(result);
            }
            let config = read_routing_config(transaction, &request.tool_id)?;
            if config.revision != request.expected_revision {
                return Err(CommandError::conflict("路由策略或队列已变化，请重新加载"));
            }
            for member in &request.member_list {
                let provider = provider_repository::find_provider(transaction, member.provider_id)?;
                if provider.revision != member.expected_provider_revision {
                    return Err(CommandError::conflict("队列中的 Provider 已变化，请重新加载"));
                }
                if member.enabled {
                    provider_repository::ensure_no_credential_pending(transaction, member.provider_id)?;
                    if !provider.enabled
                        || !matches!(provider.route_eligibility, RouteEligibility::Allowed)
                        || !matches!(provider.verification_state, VerificationState::Verified)
                        || is_official_subscription(&provider.category, provider.auth_type)
                        || !super::provider_qualification_repository::has_qualification(transaction, member.provider_id, None, crate::domain::unix_millis()?)?
                    {
                        return Err(CommandError::conflict("仅已启用且路由资格核实通过的 Provider 可以启用"));
                    }
                }
            }
            let now = crate::domain::unix_millis()?;
            // 与策略共用版本，空队列也保留版本，防止删除后重建绕过旧草稿检查。
            let revision = request.expected_revision.checked_add(1)
                .filter(|value| *value <= i64::MAX as u64)
                .ok_or_else(|| CommandError::conflict("路由版本已达上限"))?;
            transaction.execute(
                "INSERT INTO routing_configs(tool_id,revision,updated_at) VALUES(?1,?2,?3) ON CONFLICT(tool_id) DO UPDATE SET revision=excluded.revision,updated_at=excluded.updated_at",
                params![request.tool_id.as_str(), revision, now],
            )?;
            transaction.execute("DELETE FROM routing_members WHERE tool_id=?1 AND member_type='failover'", [request.tool_id.as_str()])?;
            for (sort_order, member) in request.member_list.iter().enumerate() {
                transaction.execute(
                    "INSERT INTO routing_members(tool_id,provider_id,member_type,sort_order,enabled,is_default,revision) VALUES(?1,?2,'failover',?3,?4,0,?5)",
                    params![request.tool_id.as_str(),member.provider_id.to_string(),sort_order as i64,member.enabled,revision],
                )?;
            }
            let result = read_queue(transaction, &request.tool_id)?;
            provider_repository::store_operation(transaction,request.operation_id,"tool",None,&request_hash,&result,now)?;
            Ok(result)
        })
    }
}

fn read_queue(connection: &Connection, tool_id: &ToolId) -> Result<RoutingQueueView, CommandError> {
    let config = read_routing_config(connection, tool_id)?;
    let mut statement = connection.prepare(
        "SELECT provider_id,enabled,revision FROM routing_members WHERE tool_id=?1 AND member_type='failover' ORDER BY sort_order,provider_id",
    )?;
    let member_list = statement
        .query_map([tool_id.as_str()], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, bool>(1)?,
                row.get::<_, u64>(2)?,
            ))
        })?
        .map(|row| {
            let (provider_id, enabled, revision) = row?;
            let provider_id = Uuid::parse_str(&provider_id)
                .map_err(|_| CommandError::internal("路由成员引用无效"))?;
            Ok(RoutingQueueMember {
                provider: provider_repository::find_provider(connection, provider_id)?,
                enabled,
                revision,
            })
        })
        .collect::<Result<Vec<_>, CommandError>>()?;
    Ok(RoutingQueueView {
        config,
        member_list,
    })
}
