use super::routing_runtime::RoutingRuntime;
use crate::{
    domain::{CommandError, ToolId, routing::*},
    repository::Database,
};

fn ensure_routing_tool(tool_id: &ToolId) -> Result<(), CommandError> {
    if tool_id.supports_routing() {
        return Ok(());
    }
    Err(CommandError::new(
        crate::domain::ErrorCode::UnsupportedFormat,
        "此工具不支持本地路由策略",
    ))
}

pub struct RoutingService;

impl RoutingService {
    pub fn aggregation(
        database: &Database,
        tool_id: &ToolId,
    ) -> Result<RoutingAggregationView, CommandError> {
        ensure_routing_tool(tool_id)?;
        database.get_routing_aggregation(tool_id)
    }

    pub fn save_aggregation(
        database: &Database,
        request: &RoutingAggregationWriteRequest,
    ) -> Result<RoutingAggregationView, CommandError> {
        ensure_routing_tool(&request.tool_id)?;
        database.save_routing_aggregation(request)
    }

    pub fn queue(database: &Database, tool_id: &ToolId) -> Result<RoutingQueueView, CommandError> {
        ensure_routing_tool(tool_id)?;
        database.get_routing_queue(tool_id)
    }

    pub fn save_queue(
        database: &Database,
        request: &RoutingQueueWriteRequest,
    ) -> Result<RoutingQueueView, CommandError> {
        ensure_routing_tool(&request.tool_id)?;
        database.save_routing_queue(request)
    }

    pub fn get_config(
        database: &Database,
        tool_id: &ToolId,
    ) -> Result<RoutingConfigView, CommandError> {
        ensure_routing_tool(tool_id)?;
        database.get_routing_config(tool_id)
    }

    pub fn update_config(
        database: &Database,
        request: &RoutingConfigWriteRequest,
    ) -> Result<RoutingConfigView, CommandError> {
        ensure_routing_tool(&request.tool_id)?;
        crate::domain::validate_operation_id(
            request.operation_id,
            request.expected_revision,
            request.confirm,
        )?;
        request.patch.validate()?;
        database.save_routing_config(request)
    }

    pub fn health(
        database: &Database,
        tool_id: &ToolId,
    ) -> Result<Vec<ProviderHealthView>, CommandError> {
        ensure_routing_tool(tool_id)?;
        database.list_provider_health(tool_id)
    }

    pub fn logs(
        database: &Database,
        query: &crate::domain::usage::UsageQuery,
    ) -> Result<crate::domain::usage::RequestLogPage, CommandError> {
        if query
            .data_source
            .is_some_and(|source| !matches!(source, crate::domain::usage::UsageDataSource::Routing))
        {
            return Err(CommandError::new(
                crate::domain::ErrorCode::UnsupportedFormat,
                "路由日志只支持 routing 数据源",
            ));
        }
        if let Some(tool_id) = query.tool.as_ref() {
            ensure_routing_tool(tool_id)?;
        }
        database.routing_logs(query)
    }

    pub fn model_aliases(
        database: &Database,
        tool_id: &ToolId,
    ) -> Result<Vec<RoutingModelAliasView>, CommandError> {
        ensure_routing_tool(tool_id)?;
        database.list_routing_model_aliases(tool_id)
    }

    pub fn save_model_alias(
        database: &Database,
        request: &RoutingModelAliasWriteRequest,
    ) -> Result<RoutingModelAliasView, CommandError> {
        ensure_routing_tool(&request.tool_id)?;
        database.save_routing_model_alias(request)
    }

    pub fn suggest_model_alias(
        database: &Database,
        request: &RoutingModelAliasSuggestionRequest,
    ) -> Result<RoutingModelAliasSuggestion, CommandError> {
        request.validate()?;
        let aggregation = database.get_routing_aggregation(&request.tool_id)?;
        let member = aggregation
            .member_list
            .iter()
            .find(|member| member.provider.provider_id == request.provider_id)
            .ok_or_else(|| CommandError::conflict("请先将目标 Provider 加入聚合成员"))?;
        let provider = &member.provider;
        if provider.revision != request.expected_provider_revision {
            return Err(CommandError::conflict(
                "Provider 已变化，请重新加载后生成别名",
            ));
        }
        if !member.enabled
            || !provider.enabled
            || !matches!(
                provider.route_eligibility,
                crate::domain::RouteEligibility::Allowed
            )
            || !matches!(
                provider.verification_state,
                crate::domain::VerificationState::Verified
            )
            || crate::domain::is_official_subscription(&provider.category, provider.auth_type)
            || !provider.models.contains(&request.model_id)
        {
            return Err(CommandError::new(
                crate::domain::ErrorCode::RouteNotFound,
                "目标聚合成员未启用、未核实或不包含模型",
            ));
        }
        database.require_model_qualification(request.provider_id, &request.model_id)?;
        if database.credential_pending(request.provider_id)? {
            return Err(CommandError::new(
                crate::domain::ErrorCode::RecoveryRequired,
                "Provider 凭据待恢复，请先完成恢复",
            ));
        }
        if aggregation.default_provider_id == Some(request.provider_id) {
            return Err(CommandError::conflict(
                "默认 Provider 使用原始模型 ID，无需生成别名",
            ));
        }
        let default_model_list = aggregation
            .member_list
            .iter()
            .find(|member| {
                member.enabled
                    && Some(member.provider.provider_id) == aggregation.default_provider_id
            })
            .map(|member| member.provider.models.as_slice())
            .unwrap_or_default();
        // 候选不预留命名空间；实际保存必须在原事务中重新核实全部冲突和成员资格。
        request.suggest(
            &provider.name,
            &database.list_routing_model_aliases(&request.tool_id)?,
            default_model_list,
        )
    }

    pub fn delete_model_alias(
        database: &Database,
        request: &RoutingModelAliasDeleteRequest,
    ) -> Result<(), CommandError> {
        ensure_routing_tool(&request.tool_id)?;
        database.delete_routing_model_alias(request)
    }

    pub async fn control(
        database: std::sync::Arc<Database>,
        runtime: &RoutingRuntime,
        request: &RoutingControlRequest,
    ) -> Result<crate::domain::RuntimeStatusView, CommandError> {
        ensure_routing_tool(&request.tool_id)?;
        crate::domain::validate_operation_id(
            request.operation_id,
            request.expected_revision,
            request.confirm,
        )?;
        let _guard = runtime.control_gate.lock().await;
        let database_for_begin = database.clone();
        let request_for_begin = request.clone();
        let (settings, replay) = tokio::task::spawn_blocking(move || {
            let settings = database_for_begin.settings()?;
            let replay = database_for_begin.begin_routing_control(&request_for_begin)?;
            Ok::<_, CommandError>((settings, replay))
        })
        .await
        .map_err(|_| CommandError::internal("路由控制准备任务中断"))??;
        if let Some(result) = replay {
            return Ok(result);
        }
        let was_listening = runtime.status(settings.listen_port).listening;
        let result = match request.action {
            RoutingAction::Start => runtime.start(settings.listen_port).await,
            RoutingAction::Stop => runtime.stop(settings.listen_port).await,
            RoutingAction::ResetCircuit => Ok(runtime.status(settings.listen_port)),
        };
        let result_for_commit = result.clone();
        let operation_id = request.operation_id;
        let completion = tokio::task::spawn_blocking(move || {
            database.finish_routing_control(operation_id, result_for_commit.as_ref())
        })
        .await
        .map_err(|_| CommandError::internal("路由控制完成任务中断"))?;
        if let Err(mut error) = completion {
            // 监听成功但记录失败时撤回本次新监听，不停止此前已经存在的监听器。
            if matches!(request.action, RoutingAction::Start) && !was_listening {
                let _ = runtime.stop(settings.listen_port).await;
            }
            error.operation_id = Some(operation_id);
            return Err(error);
        }
        result
    }
}
