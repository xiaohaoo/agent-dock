use crate::{
    AppState,
    application::{routing_service::RoutingService, tool_service::ToolService},
    domain::{
        CommandError, ConfigWriteRequest, OperationAccepted, ToolId,
        routing::*,
        usage::{RequestLogPage, UsageQuery},
    },
};
use tauri::State;

#[tauri::command]
pub async fn routing_token_status(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    tool_id: ToolId,
) -> Result<crate::domain::route_token::RouteTokenStatusView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            crate::application::route_token_service::RouteTokenService::status(
                &context.database,
                context.credential_store.as_ref(),
                &tool_id,
            )
        })
        .await
}

#[tauri::command]
pub async fn routing_token_prepare(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: crate::domain::route_token::RouteTokenWriteRequest,
) -> Result<crate::domain::route_token::RouteTokenWriteView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            crate::application::route_token_service::RouteTokenService::prepare(
                &context.database,
                context.credential_store.as_ref(),
                &request,
            )
        })
        .await
}

#[tauri::command]
pub async fn routing_token_recover(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: crate::domain::route_token::RouteTokenRecoveryRequest,
) -> Result<OperationAccepted, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            crate::application::route_token_service::RouteTokenService::recover_operation(
                &context.database,
                context.credential_store.as_ref(),
                &request,
            )
        })
        .await
}

#[tauri::command]
pub async fn routing_switch_provider(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: ConfigWriteRequest,
) -> Result<OperationAccepted, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| ToolService::switch_routing_provider(&context.database, &request))
        .await
}

#[tauri::command]
pub async fn routing_get_queue(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    tool_id: ToolId,
) -> Result<RoutingQueueView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| RoutingService::queue(&context.database, &tool_id))
        .await
}

#[tauri::command]
pub async fn routing_get_aggregation(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    tool_id: ToolId,
) -> Result<RoutingAggregationView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| RoutingService::aggregation(&context.database, &tool_id))
        .await
}

#[tauri::command]
pub async fn routing_save_aggregation(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: RoutingAggregationWriteRequest,
) -> Result<RoutingAggregationView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| RoutingService::save_aggregation(&context.database, &request))
        .await
}

#[tauri::command]
pub async fn routing_save_queue(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: RoutingQueueWriteRequest,
) -> Result<RoutingQueueView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| RoutingService::save_queue(&context.database, &request))
        .await
}

#[tauri::command]
pub async fn routing_get_config(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    tool_id: ToolId,
) -> Result<RoutingConfigView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| RoutingService::get_config(&context.database, &tool_id))
        .await
}

#[tauri::command]
pub async fn routing_update_config(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: RoutingConfigWriteRequest,
) -> Result<RoutingConfigView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| RoutingService::update_config(&context.database, &request))
        .await
}

#[tauri::command]
pub async fn routing_get_health(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    tool_id: ToolId,
) -> Result<Vec<ProviderHealthView>, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| RoutingService::health(&context.database, &tool_id))
        .await
}

#[tauri::command]
pub async fn routing_get_logs(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    query: UsageQuery,
) -> Result<RequestLogPage, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| RoutingService::logs(&context.database, &query))
        .await
}

#[tauri::command]
pub async fn routing_get_model_aliases(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    tool_id: ToolId,
) -> Result<Vec<RoutingModelAliasView>, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| RoutingService::model_aliases(&context.database, &tool_id))
        .await
}

#[tauri::command]
pub async fn routing_save_model_alias(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: RoutingModelAliasWriteRequest,
) -> Result<RoutingModelAliasView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| RoutingService::save_model_alias(&context.database, &request))
        .await
}

#[tauri::command]
pub async fn routing_suggest_model_alias(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: RoutingModelAliasSuggestionRequest,
) -> Result<RoutingModelAliasSuggestion, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| RoutingService::suggest_model_alias(&context.database, &request))
        .await
}

#[tauri::command]
pub async fn routing_delete_model_alias(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: RoutingModelAliasDeleteRequest,
) -> Result<(), CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| RoutingService::delete_model_alias(&context.database, &request))
        .await
}
