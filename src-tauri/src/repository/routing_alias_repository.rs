use super::{Database, provider_repository};
use crate::domain::{CommandError, ToolId, routing::*};
use rusqlite::{OptionalExtension, params};
use uuid::Uuid;

impl Database {
    pub fn list_routing_model_aliases(
        &self,
        tool_id: &ToolId,
    ) -> Result<Vec<RoutingModelAliasView>, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let mut statement = connection.prepare(
            "SELECT alias,provider_id,model_id,revision FROM routing_model_aliases WHERE tool_id=?1 ORDER BY alias",
        )?;
        statement
            .query_map([tool_id.as_str()], |row| {
                let provider_id = Uuid::parse_str(&row.get::<_, String>(1)?).map_err(|error| {
                    rusqlite::Error::FromSqlConversionFailure(
                        1,
                        rusqlite::types::Type::Text,
                        Box::new(error),
                    )
                })?;
                Ok(RoutingModelAliasView {
                    tool_id: tool_id.clone(),
                    alias: row.get(0)?,
                    provider_id,
                    model_id: row.get(2)?,
                    revision: row.get(3)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    pub fn save_routing_model_alias(
        &self,
        request: &RoutingModelAliasWriteRequest,
    ) -> Result<RoutingModelAliasView, CommandError> {
        request.validate()?;
        self.transaction(|transaction| {
            let request_hash = provider_repository::request_hash(request)?;
            if let Some(result) = provider_repository::operation_result::<RoutingModelAliasView>(
                transaction,
                request.operation_id,
                &request_hash,
            )? {
                return Ok(result);
            }
            super::routing_takeover_repository::ensure_no_native_takeover(transaction, Some(&request.tool_id))?;
            let provider_exists: bool = transaction.query_row(
                "SELECT EXISTS(SELECT 1 FROM providers p JOIN provider_models m ON m.provider_id=p.id WHERE p.id=?1 AND m.model_id=?2 AND p.enabled=1 AND p.route_eligibility='allowed' AND p.verification_state='verified' AND NOT (p.category='official' AND p.auth_type='oauth'))",
                params![request.provider_id.to_string(), request.model_id],
                |row| row.get(0),
            )?;
            if !provider_exists || !super::provider_qualification_repository::has_qualification(transaction, request.provider_id, Some(&request.model_id), crate::domain::unix_millis()?)? {
                return Err(CommandError::new(
                    crate::domain::ErrorCode::RouteNotFound,
                    "Provider 未启用、未核实或不包含目标模型",
                ));
            }
            let member_exists: bool = transaction.query_row(
                "SELECT EXISTS(SELECT 1 FROM routing_members WHERE tool_id=?1 AND provider_id=?2 AND member_type='aggregation' AND enabled=1)",
                params![request.tool_id.as_str(), request.provider_id.to_string()],
                |row| row.get(0),
            )?;
            if !member_exists {
                return Err(CommandError::conflict("目标 Provider 尚未加入启用的聚合成员"));
            }
            provider_repository::ensure_no_credential_pending(transaction, request.provider_id)?;
            let conflicts_with_default: bool = transaction.query_row(
                "SELECT EXISTS(SELECT 1 FROM routing_members r JOIN provider_models m ON m.provider_id=r.provider_id WHERE r.tool_id=?1 AND r.member_type='aggregation' AND r.enabled=1 AND r.is_default=1 AND m.model_id=?2)",
                params![request.tool_id.as_str(), request.alias], |row| row.get(0),
            )?;
            if conflicts_with_default {
                return Err(CommandError::new(crate::domain::ErrorCode::PathConflict,"聚合别名与默认Provider原始模型重名"));
            }
            let existing: Option<u64> = transaction
                .query_row(
                    "SELECT revision FROM routing_model_aliases WHERE tool_id=?1 AND alias=?2",
                    params![request.tool_id.as_str(), request.alias],
                    |row| row.get(0),
                )
                .optional()?;
            let revision = match existing {
                Some(current) => {
                    if current != request.expected_revision {
                        return Err(CommandError::conflict("模型别名已变化，请重新加载"));
                    }
                    let next = current
                        .checked_add(1)
                        .ok_or_else(|| CommandError::invalid("模型别名版本超出范围"))?;
                    transaction.execute(
                        "UPDATE routing_model_aliases SET provider_id=?3,model_id=?4,revision=?5,updated_at=?6 WHERE tool_id=?1 AND alias=?2 AND revision=?7",
                        params![request.tool_id.as_str(), request.alias, request.provider_id.to_string(), request.model_id, next, crate::domain::unix_millis()?, current],
                    )?;
                    next
                }
                None => {
                    if request.expected_revision != 0 {
                        return Err(CommandError::conflict("模型别名不存在，请重新加载"));
                    }
                    let next = 1_u64;
                    transaction.execute(
                        "INSERT INTO routing_model_aliases(tool_id,alias,provider_id,model_id,revision,updated_at) VALUES(?1,?2,?3,?4,?5,?6)",
                        params![request.tool_id.as_str(), request.alias, request.provider_id.to_string(), request.model_id, next, crate::domain::unix_millis()?],
                    )?;
                    next
                }
            };
            let view = RoutingModelAliasView {
                tool_id: request.tool_id.clone(),
                alias: request.alias.clone(),
                provider_id: request.provider_id,
                model_id: request.model_id.clone(),
                revision,
            };
            provider_repository::store_operation(
                transaction,
                request.operation_id,
                "tool",
                None,
                &request_hash,
                &view,
                crate::domain::unix_millis()?,
            )?;
            Ok(view)
        })
    }

    pub fn delete_routing_model_alias(
        &self,
        request: &RoutingModelAliasDeleteRequest,
    ) -> Result<(), CommandError> {
        request.validate()?;
        self.transaction(|transaction| {
            let request_hash = provider_repository::request_hash(request)?;
            if provider_repository::operation_result::<()>(
                transaction,
                request.operation_id,
                &request_hash,
            )?
            .is_some()
            {
                return Ok(());
            }
            super::routing_takeover_repository::ensure_no_native_takeover(
                transaction,
                Some(&request.tool_id),
            )?;
            let changed = transaction.execute(
                "DELETE FROM routing_model_aliases WHERE tool_id=?1 AND alias=?2 AND revision=?3",
                params![
                    request.tool_id.as_str(),
                    request.alias,
                    request.expected_revision
                ],
            )?;
            if changed == 0 {
                return Err(CommandError::conflict("模型别名不存在或版本已变化"));
            }
            provider_repository::store_operation(
                transaction,
                request.operation_id,
                "tool",
                None,
                &request_hash,
                &(),
                crate::domain::unix_millis()?,
            )?;
            Ok(())
        })
    }
}
