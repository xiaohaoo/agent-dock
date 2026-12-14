use crate::{AppState, application::tool_service::ToolService, domain::*};
use tauri::State;

#[tauri::command]
pub async fn tool_detect(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
) -> Result<Vec<ToolDetection>, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(|context| ToolService::detect(&context.database, &context.paths))
        .await
}

#[tauri::command]
pub async fn tool_pending_operations(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
) -> Result<Vec<ToolPendingOperationView>, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(|context| ToolService::pending_operations(&context.database))
        .await
}

#[tauri::command]
pub async fn tool_recover_pending(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: ConfigRecoveryRequest,
) -> Result<OperationAccepted, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    let context = state.context()?;
    let control_guard = context
        .routing_runtime
        .control_gate
        .clone()
        .lock_owned()
        .await;
    state
        .execute(move |context| {
            // 等待方取消不会中断阻塞回滚，控制锁必须随实际任务持有。
            let _control = control_guard;
            ToolService::rollback_pending(
                &context.database,
                &context.paths,
                context.credential_store.as_ref(),
                &request,
            )
        })
        .await
}

#[tauri::command]
pub async fn tool_read_config(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    tool_id: ToolId,
) -> Result<crate::domain::ToolConfigReadView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    // 未核实的工具只返回只读发现快照，不传出原始认证字段。
    state
        .execute(move |context| {
            ToolService::read_config(&context.database, &context.paths, tool_id)
        })
        .await
}

#[tauri::command]
pub async fn tool_preview_config(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: ToolConfigPreviewRequest,
) -> Result<ToolConfigPreviewView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            ToolService::preview_config(&context.database, &context.paths, request)
        })
        .await
}

#[tauri::command]
pub async fn tool_publish_config(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: ToolConfigPublishRequest,
) -> Result<OperationAccepted, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            ToolService::publish_config(
                &context.database,
                &context.paths,
                context.credential_store.as_ref(),
                request,
            )
        })
        .await
}

#[tauri::command]
pub async fn tool_get_binding(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    tool_id: ToolId,
) -> Result<ToolBindingView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| ToolService::binding(&context.database, &tool_id))
        .await
}

#[tauri::command]
pub async fn tool_set_mode(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: ConfigWriteRequest,
) -> Result<OperationAccepted, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| ToolService::set_mode(&context.database, &request))
        .await
}
