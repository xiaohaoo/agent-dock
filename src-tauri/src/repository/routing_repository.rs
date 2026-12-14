use super::Database;
use crate::domain::routing_log::{RoutingAttempt, RoutingLogEvent};
use crate::domain::{CommandError, ToolId, routing::*};
use rusqlite::{OptionalExtension, params};
use uuid::Uuid;

fn sqlite_revision(value: u64, message: &'static str) -> Result<i64, CommandError> {
    i64::try_from(value).map_err(|_| CommandError::conflict(message))
}

fn next_sqlite_revision(value: u64, message: &'static str) -> Result<i64, CommandError> {
    let next = value
        .checked_add(1)
        .ok_or_else(|| CommandError::conflict(message))?;
    sqlite_revision(next, message)
}

pub(super) fn next_setting_revision(
    transaction: &rusqlite::Transaction<'_>,
    key: &str,
    message: &'static str,
) -> Result<i64, CommandError> {
    let current: Option<u64> = transaction
        .query_row("SELECT revision FROM settings WHERE key=?1", [key], |row| {
            row.get(0)
        })
        .optional()?;
    match current {
        Some(value) => next_sqlite_revision(value, message),
        None => Ok(0),
    }
}

// 只保存健康状态；丢失的请求明细继续由采集缺口提示，不能据此补造日志。
pub(crate) struct PendingCircuitHealth {
    state: String,
    consecutive_failures: u64,
    consecutive_successes: u64,
    total_requests: u64,
    failed_requests: u64,
    opened_at: Option<i64>,
    last_error: Option<String>,
    updated_at: i64,
    circuit_epoch: u64,
    probe_token: Option<String>,
}

fn persist_pending_health(
    database: &Database,
    pending_health_map: &mut std::collections::HashMap<(String, Uuid), PendingCircuitHealth>,
) -> Result<(), CommandError> {
    if pending_health_map.is_empty() {
        return Ok(());
    }
    database.transaction(|transaction| {
        for ((tool_id, provider_id), health) in pending_health_map.iter() {
            transaction.execute(
                "INSERT INTO provider_health(tool_id,provider_id,state,consecutive_failures,consecutive_successes,total_requests,failed_requests,opened_at,last_error,updated_at,circuit_epoch,probe_token) SELECT ?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12 WHERE EXISTS(SELECT 1 FROM providers WHERE id=?2) ON CONFLICT(tool_id,provider_id) DO UPDATE SET state=excluded.state,consecutive_failures=excluded.consecutive_failures,consecutive_successes=excluded.consecutive_successes,total_requests=excluded.total_requests,failed_requests=excluded.failed_requests,opened_at=excluded.opened_at,last_error=excluded.last_error,updated_at=excluded.updated_at,circuit_epoch=excluded.circuit_epoch,probe_token=excluded.probe_token",
                params![tool_id,provider_id.to_string(),health.state,health.consecutive_failures,health.consecutive_successes,health.total_requests,health.failed_requests,health.opened_at,health.last_error,health.updated_at,health.circuit_epoch,health.probe_token],
            )?;
        }
        Ok(())
    })?;
    // 只有事务明确提交后才移除快照；提交失败时下次同步继续使用同一份状态。
    pending_health_map.clear();
    Ok(())
}

fn prepare_attempt_health(
    transaction: &rusqlite::Transaction<'_>,
    record: &RoutingAttempt,
) -> Result<PendingCircuitHealth, CommandError> {
    let attempt_id = record.attempt_id;
    let tool_id = &record.tool_id;
    let provider_id = record.provider_id;
    let status_code = record.status_code;
    let is_success = record.is_success;
    let error_code = record.error_code.as_deref();
    let circuit_permit = record.circuit_permit.as_ref();
    // 已存在的尝试不可再计入健康，失败也不覆盖先前真实结果。
    let already_recorded: bool = transaction.query_row(
        "SELECT EXISTS(SELECT 1 FROM request_logs WHERE attempt_id=?1)",
        [attempt_id.to_string()],
        |row| row.get(0),
    )?;
    if already_recorded {
        return Err(CommandError::conflict("路由尝试已经持久化"));
    }
    let now = record.created_at;
    let failure_increment = if is_success == Some(false) {
        1_i64
    } else {
        0_i64
    };
    transaction.execute("INSERT INTO provider_health(tool_id,provider_id,total_requests,failed_requests,updated_at) VALUES(?1,?2,1,?3,?4) ON CONFLICT(tool_id,provider_id) DO UPDATE SET total_requests=provider_health.total_requests+1,failed_requests=provider_health.failed_requests+excluded.failed_requests,updated_at=?4", params![tool_id.as_str(),provider_id.to_string(),failure_increment,now])?;
    let (state,epoch,probe_token):(String,u64,Option<String>)=transaction.query_row(
                "SELECT state,circuit_epoch,probe_token FROM provider_health WHERE tool_id=?1 AND provider_id=?2",
                params![tool_id.as_str(),provider_id.to_string()], |row|Ok((row.get(0)?,row.get(1)?,row.get(2)?)))?;
    // 旧代次只记历史，不允许迟到的成功/失败修改新熔断状态。
    let matches_permit = circuit_permit.map_or(state == "closed", |permit| {
        permit.epoch == epoch && permit.probe_token.map(|token| token.to_string()) == probe_token
    });
    if matches_permit {
        let config = read_routing_config(transaction, tool_id)?;
        let circuit_failure = matches!(status_code, Some(429 | 500 | 502 | 503 | 504))
            || matches!(
                error_code,
                Some("upstream_unavailable" | "upstream_timeout" | "upstream_result_unknown")
            );
        let succeeded = is_success == Some(true);
        transaction.execute(
                    "UPDATE provider_health SET consecutive_failures=CASE WHEN ?3 THEN consecutive_failures+1 WHEN ?4 THEN 0 ELSE consecutive_failures END,consecutive_successes=CASE WHEN ?4 THEN consecutive_successes+1 WHEN ?3 OR (?5 AND state='half_open') THEN 0 ELSE consecutive_successes END,last_error=?6,probe_token=NULL WHERE tool_id=?1 AND provider_id=?2",
                    params![tool_id.as_str(),provider_id.to_string(),circuit_failure,succeeded,error_code!=Some("cancelled"),error_code],
                )?;
        if circuit_failure && (state == "closed" || state == "half_open") {
            transaction.execute(
                        "UPDATE provider_health SET state='open',opened_at=?3,circuit_epoch=circuit_epoch+1 WHERE tool_id=?1 AND provider_id=?2 AND (state='half_open' OR consecutive_failures>=?4)",
                        params![tool_id.as_str(),provider_id.to_string(),now,config.circuit_failure_threshold],
                    )?;
        } else if succeeded && state == "half_open" {
            transaction.execute(
                        "UPDATE provider_health SET state='closed',opened_at=NULL,circuit_epoch=circuit_epoch+1 WHERE tool_id=?1 AND provider_id=?2 AND consecutive_successes>=?3",
                        params![tool_id.as_str(),provider_id.to_string(),config.circuit_success_threshold],
                    )?;
        }
    }
    // 先计算健康变化；日志失败回滚后，仍保留真实故障的最新快照。
    let health_snapshot = transaction.query_row(
                "SELECT state,consecutive_failures,consecutive_successes,total_requests,failed_requests,opened_at,last_error,updated_at,circuit_epoch,probe_token FROM provider_health WHERE tool_id=?1 AND provider_id=?2",
                params![tool_id.as_str(),provider_id.to_string()],
                |row| Ok(PendingCircuitHealth {
                    state:row.get(0)?, consecutive_failures:row.get(1)?,
                    consecutive_successes:row.get(2)?, total_requests:row.get(3)?,
                    failed_requests:row.get(4)?, opened_at:row.get(5)?,
                    last_error:row.get(6)?, updated_at:row.get(7)?,
                    circuit_epoch:row.get(8)?, probe_token:row.get(9)?,
                }),
            )?;
    Ok(health_snapshot)
}

fn insert_attempt_log(
    transaction: &rusqlite::Transaction<'_>,
    record: &RoutingAttempt,
) -> Result<(), CommandError> {
    let RoutingAttempt {
        attempt_id,
        request_id,
        tool_id,
        provider_id,
        requested_model,
        status_code,
        latency_ms,
        first_byte_ms,
        is_success,
        error_code,
        billing,
        metadata,
        created_at: now,
        ..
    } = record;
    let latency_ms = *latency_ms;
    let status_code = *status_code;
    let is_success = *is_success;
    let first_byte_ms = *first_byte_ms;
    let error_code = error_code.as_deref();
    let metadata = metadata.as_ref();
    let billing = billing.as_ref();
    let latency_ms =
        i64::try_from(latency_ms).map_err(|_| CommandError::invalid("路由延迟超出存储范围"))?;
    let first_byte_ms = first_byte_ms
        .map(i64::try_from)
        .transpose()
        .map_err(|_| CommandError::invalid("路由首字节延迟超出存储范围"))?;
    transaction.execute("INSERT INTO request_logs(attempt_id,request_id,tool_id,data_source,provider_id,requested_model,is_final_attempt,is_success,status_code,latency_ms,first_byte_ms,request_latency_ms,request_first_byte_ms,pricing_status,pricing_snapshot_json,error_code,error_summary,created_at) VALUES(?1,?2,?3,'routing',?4,?5,1,?6,?7,?8,?11,?8,?11,'unpriced','{}',?9,?9,?10)", params![attempt_id.to_string(), request_id.to_string(), tool_id.as_str(), provider_id.to_string(), requested_model, is_success, status_code.map(i64::from), latency_ms, error_code, now, first_byte_ms])?;
    if let Some(billing) = billing {
        let usage = &billing.measurement.usage;
        let snapshot = serde_json::json!({"formatVersion":1,"quote":billing.snapshot,"reason":billing.reason,"rounding":"half_up_once_per_attempt","pricingModelSource":billing.pricing_model_source,"pricingModel":billing.pricing_model,"usage":usage}).to_string();
        transaction.execute("UPDATE request_logs SET actual_model=?2,pricing_model=?3,input_tokens=?4,output_tokens=?5,cache_read_tokens=?6,cache_write_tokens=?7,cost_nano_usd=?8,pricing_status=?9,pricing_snapshot_json=?10 WHERE attempt_id=?1", params![attempt_id.to_string(),billing.measurement.actual_model,billing.pricing_model,usage.input_tokens,usage.output_tokens,usage.cache_read_tokens,usage.cache_write_tokens,billing.cost_nano_usd,if billing.cost_nano_usd.is_some(){"priced"}else{"unpriced"},snapshot])?;
    }
    if let Some(metadata) = metadata {
        transaction.execute(
                    "UPDATE request_logs SET attempt_number=?2,dispatch_state=?3,is_final_attempt=?4,request_latency_ms=?5,request_first_byte_ms=?6,request_outcome=?7,request_error_code=?8 WHERE attempt_id=?1",
                    params![attempt_id.to_string(),metadata.attempt_number,metadata.dispatch_state.as_str(),metadata.is_final_attempt,metadata.request_latency_ms,metadata.request_first_byte_ms,metadata.request_outcome.as_ref().map(RequestOutcome::as_str),metadata.request_error_code],
                )?;
        if matches!(metadata.dispatch_state, DispatchState::NotDispatched) {
            transaction.execute("UPDATE request_logs SET input_tokens=0,output_tokens=0,cache_read_tokens=0,cache_write_tokens=0,cost_nano_usd=0,pricing_status='not_billable',pricing_snapshot_json='{\"reason\":\"not_dispatched\"}' WHERE attempt_id=?1",[attempt_id.to_string()])?;
        }
    }
    Ok(())
}

fn save_routing_restore_intent(
    transaction: &rusqlite::Transaction<'_>,
) -> Result<(), CommandError> {
    let mut intent_list = {
        let mut statement = transaction.prepare(
            "SELECT tool_id,mode,current_provider_id,direct_provider_id,revision FROM tool_bindings WHERE mode IN ('routing','aggregation') ORDER BY tool_id",
        )?;
        statement
            .query_map([], |row| {
                Ok(serde_json::json!({
                    "toolId": row.get::<_, String>(0)?,
                    "mode": row.get::<_, String>(1)?,
                    "currentProviderId": row.get::<_, Option<String>>(2)?,
                    "directProviderId": row.get::<_, Option<String>>(3)?,
                    "bindingRevision": row.get::<_, u64>(4)?,
                }))
            })?
            .collect::<Result<Vec<_>, _>>()?
    };
    for intent in &intent_list {
        let tool_id = intent
            .get("toolId")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| CommandError::internal("路由恢复意图缺少工具标识"))?;
        let mode = intent
            .get("mode")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| CommandError::internal("路由恢复意图缺少模式"))?;
        validate_restore_intent_tool(tool_id, mode)?;
    }
    let active_operation_id: Option<String> = transaction
        .query_row(
            "SELECT json_extract(value_json,'$.request.operationId') FROM settings WHERE key='routing.active_takeover.codex'",
            [],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(operation_id) = active_operation_id {
        for intent in &mut intent_list {
            if intent["toolId"] == "codex" {
                intent["nativeTakeoverOperationId"] =
                    serde_json::Value::String(operation_id.clone());
            }
        }
    }
    // 已恢复直连的原生意图不能被其他工具的关闭准备或关闭重试覆盖。
    let value: Option<String> = transaction
        .query_row(
            "SELECT value_json FROM settings WHERE key='routing.restore_modes'",
            [],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(value) = value {
        let previous_list: Vec<serde_json::Value> = serde_json::from_str(&value)
            .map_err(|_| CommandError::internal("路由恢复意图格式无效"))?;
        for intent in previous_list {
            if intent.get("nativeTakeoverOperationId").is_some()
                && !intent_list
                    .iter()
                    .any(|current| current["toolId"] == intent["toolId"])
            {
                intent_list.push(intent);
            }
        }
    }
    let now = crate::domain::unix_millis()?;
    let revision = next_setting_revision(
        transaction,
        "routing.restore_modes",
        "路由恢复意图版本已达上限",
    )?;
    transaction.execute(
        "INSERT INTO settings(key,value_json,revision,updated_at) VALUES('routing.restore_modes',?1,?2,?3) ON CONFLICT(key) DO UPDATE SET value_json=excluded.value_json,revision=excluded.revision,updated_at=excluded.updated_at",
        rusqlite::params![serde_json::Value::Array(intent_list).to_string(), revision, now],
    )?;
    Ok(())
}

pub(super) fn validate_restore_intent_tool(tool_id: &str, mode: &str) -> Result<(), CommandError> {
    let tool_id: ToolId = serde_json::from_value(serde_json::Value::String(tool_id.into()))
        .map_err(|_| CommandError::internal("路由恢复意图工具标识无效"))?;
    if !tool_id.supports_routing() {
        return Err(CommandError::new(
            crate::domain::ErrorCode::UnsupportedFormat,
            "路由恢复意图包含不支持路由的工具",
        ));
    }
    if mode == "aggregation" && !matches!(tool_id, ToolId::ClaudeCode | ToolId::Codex) {
        return Err(CommandError::new(
            crate::domain::ErrorCode::UnsupportedFormat,
            "路由恢复意图包含不支持聚合的工具",
        ));
    }
    if !matches!(mode, "routing" | "aggregation") {
        return Err(CommandError::internal("路由恢复意图模式无效"));
    }
    Ok(())
}

fn clear_routing_restore_intent(
    transaction: &rusqlite::Transaction<'_>,
    preserve_native: bool,
) -> Result<(), CommandError> {
    let value = if preserve_native {
        let stored: Option<String> = transaction
            .query_row(
                "SELECT value_json FROM settings WHERE key='routing.restore_modes'",
                [],
                |row| row.get(0),
            )
            .optional()?;
        let mut intent_list: Vec<serde_json::Value> = stored
            .map(|value| serde_json::from_str(&value))
            .transpose()
            .map_err(|_| CommandError::internal("路由恢复意图格式无效"))?
            .unwrap_or_default();
        intent_list.retain(|intent| intent.get("nativeTakeoverOperationId").is_some());
        serde_json::Value::Array(intent_list).to_string()
    } else {
        "[]".into()
    };
    let now = crate::domain::unix_millis()?;
    let revision = next_setting_revision(
        transaction,
        "routing.restore_modes",
        "路由恢复意图版本已达上限",
    )?;
    transaction.execute(
        "INSERT INTO settings(key,value_json,revision,updated_at) VALUES('routing.restore_modes',?1,?2,?3) ON CONFLICT(key) DO UPDATE SET value_json=excluded.value_json,revision=excluded.revision,updated_at=excluded.updated_at",
        params![value, revision, now],
    )?;
    Ok(())
}

fn write_routing_restore_error(
    transaction: &rusqlite::Transaction<'_>,
    message: Option<&str>,
) -> Result<(), CommandError> {
    let now = crate::domain::unix_millis()?;
    let value = serde_json::to_string(&message.map(str::to_owned))
        .map_err(|_| CommandError::internal("路由恢复错误状态编码失败"))?;
    let revision = next_setting_revision(
        transaction,
        "routing.restore_error",
        "路由恢复错误版本已达上限",
    )?;
    transaction.execute(
        "INSERT INTO settings(key,value_json,revision,updated_at) VALUES('routing.restore_error',?1,?2,?3) ON CONFLICT(key) DO UPDATE SET value_json=excluded.value_json,revision=excluded.revision,updated_at=excluded.updated_at",
        rusqlite::params![value, revision, now],
    )?;
    Ok(())
}

impl Database {
    /// 判断是否存在待重启接管的路由恢复意图。
    pub fn has_routing_restore_intent(&self) -> Result<bool, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let value: Option<String> = connection
            .query_row(
                "SELECT value_json FROM settings WHERE key='routing.restore_modes'",
                [],
                |row| row.get(0),
            )
            .optional()?;
        let Some(value) = value else {
            return Ok(false);
        };
        let list: Vec<serde_json::Value> = serde_json::from_str(&value)
            .map_err(|_| CommandError::internal("路由恢复意图格式无效"))?;
        Ok(!list.is_empty())
    }

    pub fn routing_restore_error(&self) -> Result<Option<String>, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let value: Option<String> = connection
            .query_row(
                "SELECT value_json FROM settings WHERE key='routing.restore_error'",
                [],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        value
            .map(|value| serde_json::from_str::<Option<String>>(&value))
            .transpose()
            .map_err(|_| CommandError::internal("路由恢复错误状态格式无效"))
            .map(Option::flatten)
    }

    pub fn set_routing_restore_error(&self, message: Option<&str>) -> Result<(), CommandError> {
        self.transaction(|transaction| write_routing_restore_error(transaction, message))
    }

    /// 退出前把当前路由或聚合绑定恢复为内部直连状态，同时保留恢复意图供下次启动接管。
    pub fn prepare_routing_shutdown(&self) -> Result<usize, CommandError> {
        self.transaction(|transaction| {
            super::routing_takeover_repository::ensure_no_native_takeover(transaction, None)?;
            let tool_binding_list = {
                let mut statement = transaction.prepare(
                    "SELECT tool_id,revision FROM tool_bindings WHERE mode IN ('routing','aggregation') ORDER BY tool_id",
                )?;
                statement
                    .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, u64>(1)?)))?
                    .map(|binding| {
                        let (tool_id, revision) = binding?;
                        let next_revision = next_sqlite_revision(revision, "工具绑定版本已达上限")?;
                        Ok((tool_id, revision, next_revision))
                    })
                    .collect::<Result<Vec<_>, CommandError>>()?
            };
            if !tool_binding_list.is_empty() {
                save_routing_restore_intent(transaction)?;
            }
            let now = crate::domain::unix_millis()?;
            for (tool_id, revision, next_revision) in &tool_binding_list {
                let changed = transaction.execute(
                    "UPDATE tool_bindings SET mode='direct',current_provider_id=direct_provider_id,revision=?1,updated_at=?2 WHERE tool_id=?3 AND mode IN ('routing','aggregation') AND revision=?4",
                    params![next_revision, now, tool_id, sqlite_revision(*revision, "工具绑定版本无效")?],
                )?;
                if changed != 1 {
                    return Err(CommandError::conflict("工具绑定退出恢复冲突，请重新加载"));
                }
            }
            Ok(tool_binding_list.len())
        })
    }

    pub fn prepare_routing_shutdown_intent(&self) -> Result<(), CommandError> {
        self.transaction(save_routing_restore_intent)
    }

    /// 启动时按上次退出保存的恢复意图重新接管内部绑定。
    pub fn restore_routing_intent(&self) -> Result<usize, CommandError> {
        self.transaction(|transaction| {
            let value: Option<String> = transaction
                .query_row(
                    "SELECT value_json FROM settings WHERE key='routing.restore_modes'",
                    [],
                    |row| row.get(0),
                )
                .optional()?;
            let Some(value) = value else {
                return Ok(0);
            };
            let intent_list: Vec<serde_json::Value> = serde_json::from_str(&value)
                .map_err(|_| CommandError::internal("路由恢复意图格式无效"))?;
            let mut restored_count = 0;
            for intent in intent_list {
                let tool_id = intent
                    .get("toolId")
                    .and_then(serde_json::Value::as_str)
                    .ok_or_else(|| CommandError::internal("路由恢复意图缺少工具标识"))?;
                let mode = intent
                    .get("mode")
                    .and_then(serde_json::Value::as_str)
                    .filter(|value| matches!(*value, "routing" | "aggregation"))
                    .ok_or_else(|| CommandError::internal("路由恢复意图模式无效"))?;
                validate_restore_intent_tool(tool_id, mode)?;
                if let Some(operation_id) = intent.get("nativeTakeoverOperationId") {
                    let operation_id = operation_id.as_str()
                        .filter(|value| Uuid::parse_str(value).is_ok())
                        .ok_or_else(|| CommandError::internal("原生路由恢复意图身份无效"))?;
                    let is_active: bool = transaction.query_row(
                        "SELECT EXISTS(SELECT 1 FROM settings WHERE key=?1 AND json_extract(value_json,'$.request.operationId')=?2)",
                        params![format!("routing.active_takeover.{tool_id}"), operation_id], |row| row.get(0))?;
                    if !is_active {
                        return Err(CommandError::new(
                            crate::domain::ErrorCode::RecoveryRequired,
                            "已保留原生路由恢复意图；需要重新审查并接管工具配置，当前保持直连",
                        ));
                    }
                }
                let original_revision = intent
                    .get("bindingRevision")
                    .and_then(serde_json::Value::as_u64)
                    .ok_or_else(|| CommandError::internal("路由恢复意图版本无效"))?;
                let expected_revision = original_revision
                    .checked_add(1)
                    .ok_or_else(|| CommandError::internal("路由恢复意图版本无效"))?;
                sqlite_revision(expected_revision, "路由恢复意图版本无效")?;
                let current_provider_id = intent
                    .get("currentProviderId")
                    .and_then(serde_json::Value::as_str);
                let direct_provider_id = intent
                    .get("directProviderId")
                    .and_then(serde_json::Value::as_str);
                let row: Option<(String, Option<String>, Option<String>, u64)> = transaction
                    .query_row(
                        "SELECT mode,current_provider_id,direct_provider_id,revision FROM tool_bindings WHERE tool_id=?1",
                        [tool_id],
                        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
                    )
                    .optional()?;
                let Some((current_mode, current_provider, current_direct, revision)) = row else {
                    return Err(CommandError::conflict("路由恢复意图引用的工具绑定不存在"));
                };
                // 正常退出与启动恢复各递增一次，重启或重复恢复必须识别已恢复状态。
                if current_mode == mode
                    && (revision == original_revision
                        || expected_revision.checked_add(1) == Some(revision))
                    && current_provider.as_deref() == current_provider_id
                    && current_direct.as_deref() == direct_provider_id
                {
                    restored_count += 1;
                    continue;
                }
                if current_mode != "direct"
                    || revision != expected_revision
                    || current_provider.as_deref() != direct_provider_id
                    || current_direct.as_deref() != direct_provider_id
                {
                    return Err(CommandError::conflict(
                        "工具绑定已在退出后变化，停止自动恢复路由意图",
                    ));
                }
                let restored_revision =
                    next_sqlite_revision(revision, "工具绑定版本已达上限")?;
                let now = crate::domain::unix_millis()?;
                let changed = transaction.execute(
                    "UPDATE tool_bindings SET mode=?1,current_provider_id=?2,revision=?3,updated_at=?4 WHERE tool_id=?5 AND mode='direct' AND revision=?6",
                    params![
                        mode,
                        current_provider_id,
                        restored_revision,
                        now,
                        tool_id,
                        sqlite_revision(expected_revision, "路由恢复意图版本无效")?,
                    ],
                )?;
                if changed != 1 {
                    return Err(CommandError::conflict("工具绑定恢复并发冲突，请重新加载"));
                }
                restored_count += 1;
            }
            Ok(restored_count)
        })
    }

    pub fn begin_routing_control(
        &self,
        request: &RoutingControlRequest,
    ) -> Result<Option<crate::domain::RuntimeStatusView>, CommandError> {
        self.transaction(|transaction| {
            let operation_id = request.operation_id.to_string();
            let cursor = serde_json::json!({
                "command": "routing_listener",
                "requestHash": super::provider_repository::request_hash(request)?,
                "toolId": request.tool_id.as_str(),
                "action": serde_json::to_value(&request.action)
                    .map_err(|_| CommandError::internal("路由控制动作编码失败"))?,
            });
            let existing: Option<(String, String)> = transaction
                .query_row(
                    "SELECT status,cursor_json FROM operations WHERE operation_id=?1",
                    [&operation_id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;
            if let Some((status, existing_cursor)) = existing {
                let existing_cursor: serde_json::Value = serde_json::from_str(&existing_cursor)
                    .map_err(|_| CommandError::internal("路由控制操作记录损坏"))?;
                if existing_cursor.get("requestHash") != cursor.get("requestHash") {
                    return Err(CommandError::new(
                        crate::domain::ErrorCode::OperationIdConflict,
                        "操作 ID 已用于其他路由控制请求",
                    ));
                }
                return match status.as_str() {
                    "committed" | "completed" => existing_cursor.get("result")
                        .cloned()
                        .map(serde_json::from_value)
                        .transpose()
                        .map_err(|_| CommandError::internal("路由控制结果记录损坏"))?
                        .map(Some)
                        .ok_or_else(|| CommandError::internal("路由控制缺少持久化结果")),
                    "accepted" | "running" => Err(CommandError::new(
                        crate::domain::ErrorCode::OperationInProgress,
                        "路由控制操作仍在执行",
                    )),
                    _ => {
                        let Some(error_value) = existing_cursor.get("error") else {
                            return Err(CommandError::conflict(
                                "路由控制操作已结束，请使用新的操作 ID 重试",
                            ));
                        };
                        let error: CommandError = serde_json::from_value(error_value.clone())
                            .map_err(|_| CommandError::internal("路由控制错误记录损坏"))?;
                        Err(error)
                    }
                };
            }
            let config = read_routing_config(transaction, &request.tool_id)?;
            if config.revision != request.expected_revision {
                return Err(CommandError::conflict("路由策略已变化，请重新加载"));
            }
            if matches!(request.action, RoutingAction::Stop) && transaction.query_row(
                "SELECT EXISTS(SELECT 1 FROM tool_bindings WHERE mode IN ('routing','aggregation'))",
                [], |row| row.get::<_, bool>(0),
            )? {
                return Err(CommandError::new(crate::domain::ErrorCode::UnsupportedVersion, "仍有工具指向路由，直连恢复管线完成前不能停止监听"));
            }
            if matches!(request.action, RoutingAction::Start) {
                save_routing_restore_intent(transaction)?;
            }
            let now = crate::domain::unix_millis()?;
            transaction.execute(
                "INSERT INTO operations(operation_id,operation_kind,owner_kind,phase,status,cursor_json,created_at,updated_at) VALUES(?1,'config_publish','tool','preparing','accepted',?2,?3,?3)",
                params![operation_id, cursor.to_string(), now],
            )?;
            transaction.execute(
                "UPDATE operations SET phase='running',status='running',updated_at=?2 WHERE operation_id=?1",
                params![request.operation_id.to_string(), now],
            )?;
            Ok(None)
        })
    }

    pub fn finish_routing_control(
        &self,
        operation_id: Uuid,
        result: Result<&crate::domain::RuntimeStatusView, &CommandError>,
    ) -> Result<(), CommandError> {
        let mut pending_health_map = self
            .pending_circuit_health_map
            .lock()
            .map_err(|_| CommandError::internal("健康快照锁不可用"))?;
        persist_pending_health(self, &mut pending_health_map)?;
        self.transaction(|transaction| {
            let now = crate::domain::unix_millis()?;
            let action: Option<String> = transaction
                .query_row(
                    "SELECT json_extract(cursor_json,'$.action') FROM operations WHERE operation_id=?1",
                    [operation_id.to_string()],
                    |row| row.get(0),
                )
                .optional()?;
            match result {
                Ok(result) => {
                    transaction.execute(
                        "UPDATE provider_health SET state='closed',consecutive_failures=0,consecutive_successes=0,opened_at=NULL,last_error=NULL,circuit_epoch=circuit_epoch+1,probe_token=NULL,updated_at=?2 WHERE tool_id=(SELECT json_extract(cursor_json,'$.toolId') FROM operations WHERE operation_id=?1 AND json_extract(cursor_json,'$.action')='reset_circuit')",
                        params![operation_id.to_string(), now],
                    )?;
                    transaction.execute(
                        "UPDATE operations SET phase='completed',status='completed',recovery_state='completed',cursor_json=json_set(cursor_json,'$.result',json(?3)),completed_at=?2,updated_at=?2 WHERE operation_id=?1",
                        params![operation_id.to_string(), now, serde_json::to_string(result).map_err(|_| CommandError::internal("路由控制结果编码失败"))?],
                    )?;
                    if action.as_deref() == Some("stop") {
                        clear_routing_restore_intent(transaction, false)?;
                    }
                    if action.as_deref() == Some("start") {
                        write_routing_restore_error(transaction, None)?;
                    }
                }
                Err(error) => {
                    let error_code = serde_json::to_value(&error.code)
                        .ok()
                        .and_then(|value| value.as_str().map(str::to_owned));
                    transaction.execute(
                        "UPDATE operations SET phase='failed',status='failed',error_code=?2,error_message=?3,cursor_json=json_set(cursor_json,'$.error',json(?5)),completed_at=?4,updated_at=?4 WHERE operation_id=?1",
                        params![operation_id.to_string(), error_code, error.message, now, serde_json::to_string(error).map_err(|_| CommandError::internal("路由控制错误编码失败"))?],
                    )?;
                    if action.as_deref() == Some("start") {
                        clear_routing_restore_intent(transaction, true)?;
                        write_routing_restore_error(transaction, Some(&error.message))?;
                    }
                }
            }
            Ok(())
        })
    }

    pub fn route_credential(
        &self,
        tool_id: &ToolId,
    ) -> Result<Option<RouteCredential>, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let row: Option<(String, Option<String>, Option<String>)> = connection.query_row(
            "SELECT auth_mode,keychain_service,keychain_account FROM route_credentials WHERE tool_id=?1 AND NOT EXISTS(SELECT 1 FROM credential_pending_operations WHERE owner_kind='tool' AND owner_id=?1)",
            [tool_id.as_str()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        ).optional()?;
        Ok(row.map(|(auth_mode, service, account)| RouteCredential {
            auth_mode,
            credential_ref: service.zip(account).map(|(service, account)| {
                crate::domain::credential::CredentialRef { service, account }
            }),
        }))
    }

    pub fn record_routing_attempt(
        &self,
        attempt_id: Uuid,
        request_id: Uuid,
        tool_id: &ToolId,
        provider_id: Uuid,
        requested_model: &str,
        status_code: Option<u16>,
        latency_ms: u64,
        first_byte_ms: Option<u64>,
        is_success: Option<bool>,
        error_code: Option<&str>,
        billing: Option<&crate::domain::billing::AttemptBilling>,
        circuit_permit: Option<&CircuitPermit>,
        metadata: Option<&RoutingAttemptMetadata>,
    ) -> Result<(), CommandError> {
        self.record_routing_log_batch(&[RoutingLogEvent::Attempt(RoutingAttempt {
            attempt_id,
            request_id,
            tool_id: tool_id.clone(),
            provider_id,
            requested_model: requested_model.to_owned(),
            status_code,
            latency_ms,
            first_byte_ms,
            is_success,
            error_code: error_code.map(str::to_owned),
            billing: billing.cloned(),
            circuit_permit: circuit_permit.cloned(),
            metadata: metadata.cloned(),
            created_at: crate::domain::unix_millis()?,
        })])
    }

    pub fn finalize_routing_request(
        &self,
        request_id: Uuid,
        attempt_id: Uuid,
        metadata: &RoutingAttemptMetadata,
    ) -> Result<(), CommandError> {
        self.record_routing_log_batch(&[RoutingLogEvent::Finalize {
            request_id,
            attempt_id,
            metadata: metadata.clone(),
        }])
    }

    pub fn record_routing_log_batch(
        &self,
        event_list: &[RoutingLogEvent],
    ) -> Result<(), CommandError> {
        if event_list.is_empty() || event_list.len() > 100 {
            return Err(CommandError::invalid("日志批次必须为 1～100 项"));
        }
        for event in event_list {
            event.validate()?;
        }
        let mut pending_health_map = self
            .pending_circuit_health_map
            .lock()
            .map_err(|_| CommandError::internal("健康快照锁不可用"))?;
        persist_pending_health(self, &mut pending_health_map)?;
        let mut snapshot_map = std::collections::HashMap::new();
        let result=self.transaction(|transaction| {
            let mut attempt_id_set=std::collections::HashSet::new();
            // 先计算整批真实健康事实，日志失败时也不丢失后续成员的已知结果。
            for event in event_list {
                if let RoutingLogEvent::Attempt(record)=event {
                    if !attempt_id_set.insert(record.attempt_id) {
                        return Err(CommandError::conflict("同批次不能重复记录尝试"));
                    }
                    let snapshot=prepare_attempt_health(transaction,record)?;
                    snapshot_map.insert((record.tool_id.as_str().to_owned(),record.provider_id),snapshot);
                }
            }
            for event in event_list {
                match event {
                    RoutingLogEvent::Attempt(record)=>insert_attempt_log(transaction,record)?,
                    RoutingLogEvent::Finalize {request_id,attempt_id,metadata}=> {
            let changed=transaction.execute(
                "UPDATE request_logs SET is_final_attempt=1,request_latency_ms=?3,request_first_byte_ms=?4,request_outcome=?5,request_error_code=?6 WHERE request_id=?1 AND attempt_id=?2 AND data_source='routing' AND is_final_attempt=0",
                params![request_id.to_string(),attempt_id.to_string(),metadata.request_latency_ms,metadata.request_first_byte_ms,metadata.request_outcome.as_ref().map(RequestOutcome::as_str),metadata.request_error_code],
            )?;
            if changed!=1 { return Err(CommandError::conflict("路由尝试已结束或尚未持久化")); }
                    }
                }
            }
            Ok(())
        });
        if result.is_err() {
            pending_health_map.extend(snapshot_map);
        }
        result
    }

    pub fn select_route_provider(
        &self,
        tool_id: &ToolId,
        model_id: &str,
        excluded_provider_id_list: &[Uuid],
    ) -> Result<RouteProvider, CommandError> {
        if model_id.is_empty()
            || excluded_provider_id_list.len() > 3
            || model_id.chars().count() > 200
            || model_id.chars().any(char::is_control)
        {
            return Err(CommandError::invalid("请求模型标识无效"));
        }
        let mut pending_health_map = self
            .pending_circuit_health_map
            .lock()
            .map_err(|_| CommandError::internal("健康快照锁不可用"))?;
        persist_pending_health(self, &mut pending_health_map)?;
        self.transaction(|connection| {
        let config=read_routing_config(connection,tool_id)?;
        let now=crate::domain::unix_millis()?;
        let cooled_before=now.saturating_sub(i64::from(config.circuit_open_seconds)*1000);
        let excluded_json=serde_json::to_string(excluded_provider_id_list)
            .map_err(|_| CommandError::internal("路由候选编码失败"))?;
        let mode: Option<String> = connection
            .query_row(
                "SELECT mode FROM tool_bindings WHERE tool_id=?1",
                [tool_id.as_str()],
                |row| row.get(0),
            )
            .optional()?;
        let member_type = match mode.as_deref() {
            Some("routing") => "failover",
            Some("aggregation") if excluded_provider_id_list.is_empty() && matches!(tool_id, ToolId::ClaudeCode | ToolId::Codex) => "aggregation",
            _ => {
                return Err(CommandError::new(
                    crate::domain::ErrorCode::RouteNotFound,
                    "所选工具未启用路由模式",
                ));
            }
        };
        let default_provider_id: Option<String> = if member_type == "aggregation" {
            Some(connection.query_row(
                "SELECT provider_id FROM routing_members WHERE tool_id=?1 AND member_type='aggregation' AND enabled=1 AND is_default=1",
                [tool_id.as_str()], |row| row.get(0),
            ).optional()?.ok_or_else(|| CommandError::new(crate::domain::ErrorCode::RouteNotFound,"聚合模式缺少启用的默认Provider"))?)
        } else { None };
        // 聚合别名不参与普通Routing队列；原始模型只能归属聚合默认项。
        let alias_target: Option<(String, String)> = if member_type == "aggregation" { connection
            .query_row(
                "SELECT provider_id,model_id FROM routing_model_aliases WHERE tool_id=?1 AND alias=?2",
                params![tool_id.as_str(), model_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()? } else { None };
        if alias_target.is_some() && connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM provider_models WHERE provider_id=?1 AND model_id=?2)",
            params![default_provider_id, model_id], |row| row.get::<_,bool>(0),
        )? {
            return Err(CommandError::new(crate::domain::ErrorCode::PathConflict,"聚合别名与默认Provider原始模型重名，请修正配置"));
        }
        let resolved_model_id = alias_target
            .as_ref()
            .map(|(_, model)| model.as_str())
            .unwrap_or(model_id);
        let target_provider_id = alias_target.as_ref().map(|(provider, _)| provider.as_str()).or(default_provider_id.as_deref());
        let mut statement = connection.prepare(
                "SELECT p.id,p.protocol,p.base_url,p.auth_type,m.model_id,p.category FROM routing_members r JOIN providers p ON p.id=r.provider_id JOIN provider_models m ON m.provider_id=p.id AND m.model_id=?2 LEFT JOIN tool_bindings b ON b.tool_id=r.tool_id LEFT JOIN provider_health h ON h.tool_id=r.tool_id AND h.provider_id=p.id WHERE r.tool_id=?1 AND r.enabled=1 AND p.enabled=1 AND p.route_eligibility='allowed' AND p.verification_state='verified' AND NOT (p.category='official' AND p.auth_type='oauth') AND r.member_type=?3 AND (h.state IS NULL OR h.state='closed' OR (h.state='half_open' AND h.probe_token IS NULL) OR (h.state='open' AND h.opened_at IS NOT NULL AND h.opened_at<=?4)) AND p.id NOT IN (SELECT value FROM json_each(?5)) AND (?6 IS NULL OR p.id=?6) AND NOT EXISTS(SELECT 1 FROM credential_pending_operations c WHERE c.owner_kind='provider' AND c.owner_id=p.id) ORDER BY CASE WHEN r.member_type='aggregation' THEN r.is_default WHEN r.member_type='failover' AND p.id=b.route_provider_id THEN 1 ELSE 0 END DESC,r.sort_order,p.id",
        )?;
        let candidate_list = statement.query_map(
                params![tool_id.as_str(), resolved_model_id, member_type,cooled_before,excluded_json,target_provider_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?)),
            )?
            .collect::<Result<Vec<(String,String,String,String,String,String)>,_>>()?;
        let mut provider_row = None;
        for candidate in candidate_list {
            let id = Uuid::parse_str(&candidate.0).map_err(|_| CommandError::internal("路由Provider引用无效"))?;
            if super::provider_qualification_repository::has_qualification(connection, id, Some(&candidate.4), now)? {
                provider_row = Some(candidate);
                break;
            }
        }
        let Some((provider_id, protocol, base_url, auth_type, actual_model_id, category)) = provider_row else {
            return Err(CommandError::new(
                crate::domain::ErrorCode::RouteNotFound,
                "没有可用的路由 Provider",
            ));
        };
        let provider_id = Uuid::parse_str(&provider_id)
            .map_err(|_| CommandError::internal("路由 Provider 引用无效"))?;
        let protocol = serde_json::from_value(serde_json::Value::String(protocol))
            .map_err(|_| CommandError::internal("路由协议无效"))?;
        let auth_type = serde_json::from_value(serde_json::Value::String(auth_type))
            .map_err(|_| CommandError::internal("路由认证类型无效"))?;
        let category = serde_json::from_value(serde_json::Value::String(category))
            .map_err(|_| CommandError::internal("路由 Provider 分类无效"))?;
        let credential_ref = connection.query_row("SELECT keychain_service,keychain_account FROM provider_credentials WHERE provider_id=?1 AND credential_kind='api_key' ORDER BY slot LIMIT 1", [provider_id.to_string()], |row| Ok(crate::domain::credential::CredentialRef { service: row.get(0)?, account: row.get(1)? })).optional()?;
        let base_url = reqwest::Url::parse(&base_url)
            .map_err(|_| CommandError::invalid("Provider Base URL 无效"))?;
        if !["http", "https"].contains(&base_url.scheme())
            || base_url.host_str().is_none()
            || !base_url.username().is_empty()
            || base_url.password().is_some()
            || base_url.query().is_some()
            || base_url.fragment().is_some()
        {
            return Err(CommandError::invalid(
                "Provider Base URL 不能包含凭据或查询参数",
            ));
        }
        connection.execute("INSERT INTO provider_health(tool_id,provider_id,updated_at) VALUES(?1,?2,?3) ON CONFLICT(tool_id,provider_id) DO NOTHING", params![tool_id.as_str(),provider_id.to_string(),now])?;
        connection.execute("UPDATE provider_health SET state='half_open',consecutive_successes=0,circuit_epoch=circuit_epoch+1,updated_at=?3 WHERE tool_id=?1 AND provider_id=?2 AND state='open'",params![tool_id.as_str(),provider_id.to_string(),now])?;
        let (epoch,is_probe):(u64,bool)=connection.query_row("SELECT circuit_epoch,state='half_open' FROM provider_health WHERE tool_id=?1 AND provider_id=?2",params![tool_id.as_str(),provider_id.to_string()],|row|Ok((row.get(0)?,row.get(1)?)))?;
        let probe_token=is_probe.then(Uuid::new_v4);
        if let Some(probe_token)=probe_token {
            connection.execute("UPDATE provider_health SET probe_token=?3,updated_at=?4 WHERE tool_id=?1 AND provider_id=?2",params![tool_id.as_str(),provider_id.to_string(),probe_token.to_string(),now])?;
        }
        Ok(RouteProvider {
            provider_id,
            model_id: actual_model_id,
            protocol,
            base_url: base_url.to_string(),
            category,
            auth_type,
            credential_ref,
            circuit_permit: CircuitPermit { epoch,probe_token },
            is_failover_member: member_type=="failover",
        })
        })
    }

    pub fn release_circuit_probe(
        &self,
        tool_id: &ToolId,
        provider_id: Uuid,
        permit: &CircuitPermit,
    ) -> Result<(), CommandError> {
        let Some(token) = permit.probe_token else {
            return Ok(());
        };
        let mut pending_health_map = self
            .pending_circuit_health_map
            .lock()
            .map_err(|_| CommandError::internal("健康快照锁不可用"))?;
        persist_pending_health(self, &mut pending_health_map)?;
        self.transaction(|transaction| {
            transaction.execute("UPDATE provider_health SET probe_token=NULL WHERE tool_id=?1 AND provider_id=?2 AND circuit_epoch=?3 AND probe_token=?4",params![tool_id.as_str(),provider_id.to_string(),permit.epoch,token.to_string()])?;
            Ok(())
        })
    }

    pub fn get_routing_config(&self, tool_id: &ToolId) -> Result<RoutingConfigView, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        read_routing_config(&connection, tool_id)
    }

    pub fn save_routing_config(
        &self,
        request: &RoutingConfigWriteRequest,
    ) -> Result<RoutingConfigView, CommandError> {
        crate::domain::validate_operation_id(
            request.operation_id,
            request.expected_revision,
            request.confirm,
        )?;
        request.patch.validate()?;
        let expected_revision =
            sqlite_revision(request.expected_revision, "路由配置版本超出 SQLite 范围")?;
        self.transaction(|transaction| {
            let request_hash = super::provider_repository::request_hash(request)?;
            if let Some(result) = super::provider_repository::operation_result::<RoutingConfigView>(transaction, request.operation_id, &request_hash)? {
                return Ok(result);
            }
            let tool_id = request.tool_id.as_str();
            let exists: Option<u64> = transaction.query_row("SELECT revision FROM routing_configs WHERE tool_id=?1", [tool_id], |row| row.get(0)).optional()?;
            match exists {
                Some(current_revision) => {
                    if current_revision != request.expected_revision {
                        return Err(CommandError::conflict("路由配置已被其他操作修改，请重新加载"));
                    }
                    let next_revision = next_sqlite_revision(
                        current_revision,
                        "路由配置版本已达上限",
                    )?;
                    if transaction.execute("UPDATE routing_configs SET max_attempts=?2,first_byte_timeout_seconds=?3,idle_timeout_seconds=?4,request_timeout_seconds=?5,failover_enabled=?6,circuit_failure_threshold=?7,circuit_success_threshold=?8,circuit_cooldown_seconds=?9,half_open_max_probes=?10,pricing_model_source=?11,revision=?12,updated_at=?13 WHERE tool_id=?1 AND revision=?14", params![tool_id, request.patch.max_attempts, request.patch.first_byte_timeout_seconds, request.patch.idle_timeout_seconds, request.patch.logical_timeout_seconds, request.patch.failover_enabled, request.patch.circuit_failure_threshold, request.patch.circuit_success_threshold, request.patch.circuit_open_seconds, request.patch.half_open_max_probes, serde_json::to_value(&request.patch.pricing_model_source).map_err(|_| CommandError::internal("路由计价策略编码失败"))?.as_str(), next_revision, crate::domain::unix_millis()?, expected_revision])? != 1 {
                        return Err(CommandError::conflict("路由配置已被其他操作修改，请重新加载"));
                    }
                }
                None => {
                    if request.expected_revision != 0 { return Err(CommandError::conflict("路由配置不存在，请重新加载")); }
                    transaction.execute("INSERT INTO routing_configs(tool_id,max_attempts,first_byte_timeout_seconds,idle_timeout_seconds,request_timeout_seconds,failover_enabled,circuit_failure_threshold,circuit_success_threshold,circuit_cooldown_seconds,half_open_max_probes,pricing_model_source,revision,updated_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,1,?12)", params![tool_id, request.patch.max_attempts, request.patch.first_byte_timeout_seconds, request.patch.idle_timeout_seconds, request.patch.logical_timeout_seconds, request.patch.failover_enabled, request.patch.circuit_failure_threshold, request.patch.circuit_success_threshold, request.patch.circuit_open_seconds, request.patch.half_open_max_probes, serde_json::to_value(&request.patch.pricing_model_source).map_err(|_| CommandError::internal("路由计价策略编码失败"))?.as_str(), crate::domain::unix_millis()?])?;
                }
            }
            let view = read_routing_config(transaction, &request.tool_id)?;
            super::provider_repository::store_operation(transaction, request.operation_id, "tool", None, &request_hash, &view, crate::domain::unix_millis()?)?;
            Ok(view)
        })
    }

    pub fn list_provider_health(
        &self,
        tool_id: &ToolId,
    ) -> Result<Vec<ProviderHealthView>, CommandError> {
        let mut pending_health_map = self
            .pending_circuit_health_map
            .lock()
            .map_err(|_| CommandError::internal("健康快照锁不可用"))?;
        persist_pending_health(self, &mut pending_health_map)?;
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let mut statement = connection.prepare("SELECT provider_id,state,consecutive_failures,consecutive_successes,total_requests,failed_requests,opened_at,last_error,updated_at,probe_token IS NOT NULL FROM provider_health WHERE tool_id=?1 ORDER BY provider_id")?;
        statement
            .query_map([tool_id.as_str()], |row| {
                let provider_id: String = row.get(0)?;
                Ok((
                    provider_id,
                    row.get::<_, String>(1)?,
                    row.get::<_, u64>(2)?,
                    row.get::<_, u64>(3)?,
                    row.get::<_, u64>(4)?,
                    row.get::<_, u64>(5)?,
                    row.get(6)?,
                    row.get(7)?,
                    row.get(8)?,
                    row.get(9)?,
                ))
            })?
            .map(|row| {
                row.map_err(CommandError::from).and_then(
                    |(
                        provider_id,
                        state,
                        consecutive_failures,
                        consecutive_successes,
                        total_requests,
                        failed_requests,
                        opened_at,
                        last_error,
                        updated_at,
                        probe_in_flight,
                    )| {
                        Ok(ProviderHealthView {
                            tool_id: tool_id.clone(),
                            provider_id: Uuid::parse_str(&provider_id)
                                .map_err(|_| CommandError::internal("Provider 健康记录引用无效"))?,
                            state,
                            consecutive_failures,
                            consecutive_successes,
                            total_requests,
                            failed_requests,
                            opened_at,
                            last_error,
                            updated_at,
                            probe_in_flight,
                        })
                    },
                )
            })
            .collect()
    }
}

pub(super) fn read_routing_config(
    connection: &rusqlite::Connection,
    tool_id: &ToolId,
) -> Result<RoutingConfigView, CommandError> {
    let row: Option<(u32,u32,u32,u32,bool,u32,u32,u32,u32,String,u64)> = connection.query_row("SELECT max_attempts,first_byte_timeout_seconds,idle_timeout_seconds,request_timeout_seconds,failover_enabled,circuit_failure_threshold,circuit_success_threshold,circuit_cooldown_seconds,half_open_max_probes,pricing_model_source,revision FROM routing_configs WHERE tool_id=?1", [tool_id.as_str()], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?,row.get(4)?,row.get(5)?,row.get(6)?,row.get(7)?,row.get(8)?,row.get(9)?,row.get(10)?))).optional()?;
    let (
        max_attempts,
        first_byte_timeout_seconds,
        idle_timeout_seconds,
        logical_timeout_seconds,
        failover_enabled,
        circuit_failure_threshold,
        circuit_success_threshold,
        circuit_open_seconds,
        half_open_max_probes,
        pricing_model_source,
        revision,
    ) = row.unwrap_or((3, 60, 120, 600, false, 3, 2, 60, 1, "response".into(), 0));
    let pricing_model_source =
        serde_json::from_value(serde_json::Value::String(pricing_model_source))
            .map_err(|_| CommandError::internal("路由计价策略无效"))?;
    Ok(RoutingConfigView {
        tool_id: tool_id.clone(),
        max_attempts,
        first_byte_timeout_seconds,
        idle_timeout_seconds,
        logical_timeout_seconds,
        failover_enabled,
        circuit_failure_threshold,
        circuit_success_threshold,
        circuit_open_seconds,
        half_open_max_probes,
        pricing_model_source,
        revision,
    })
}
