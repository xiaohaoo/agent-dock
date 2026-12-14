use crate::{
    AppState,
    application::routing_service::RoutingService,
    domain::{CommandError, RuntimeStatusView, routing::*},
};
use tauri::State;

#[tauri::command]
pub(crate) async fn routing_codex_preview(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: crate::domain::routing_takeover::RoutingNativePreviewRequest,
) -> Result<crate::domain::routing_takeover::RoutingNativePreviewView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            tokio::runtime::Handle::current().block_on(
                crate::application::routing_native_service::RoutingNativeService::preview(
                    &context.database,
                    &context.paths,
                    context.credential_store.as_ref(),
                    &context.routing_runtime,
                    &request,
                ),
            )
        })
        .await
}

#[tauri::command]
pub(crate) async fn routing_codex_publish(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: crate::domain::routing_takeover::RoutingNativePublishRequest,
) -> Result<crate::domain::OperationAccepted, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            tokio::runtime::Handle::current().block_on(
                crate::application::routing_native_service::RoutingNativeService::publish(
                    &context.database,
                    &context.paths,
                    context.credential_store.as_ref(),
                    &context.routing_runtime,
                    &request,
                ),
            )
        })
        .await
}

#[tauri::command]
pub async fn routing_start(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: RoutingControlRequest,
) -> Result<RuntimeStatusView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    if !matches!(request.action, RoutingAction::Start) {
        return Err(CommandError::invalid("启动命令必须使用 start 动作"));
    }
    let context = state.context()?;
    RoutingService::control(context.database.clone(), &context.routing_runtime, &request).await
}

#[tauri::command]
pub async fn routing_stop(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: RoutingControlRequest,
) -> Result<RuntimeStatusView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    if !matches!(request.action, RoutingAction::Stop) {
        return Err(CommandError::invalid("停止命令必须使用 stop 动作"));
    }
    let context = state.context()?;
    RoutingService::control(context.database.clone(), &context.routing_runtime, &request).await
}

#[tauri::command]
pub async fn routing_get_status(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
) -> Result<RuntimeStatusView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(|context| {
            crate::application::app_service::AppService::runtime(
                &context.database,
                &context.routing_runtime,
            )
        })
        .await
}

#[tauri::command]
pub async fn routing_reset_circuit(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: RoutingControlRequest,
) -> Result<RuntimeStatusView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    if !matches!(request.action, RoutingAction::ResetCircuit) {
        return Err(CommandError::invalid("重置命令必须使用 reset_circuit 动作"));
    }
    let context = state.context()?;
    RoutingService::control(context.database.clone(), &context.routing_runtime, &request).await
}
