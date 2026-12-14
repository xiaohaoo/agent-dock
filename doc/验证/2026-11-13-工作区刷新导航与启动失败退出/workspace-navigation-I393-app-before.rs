use crate::{
    AppState,
    domain::{AppPathsView, CommandError, RuntimeStatusView},
};
use tauri::State;

#[tauri::command]
pub fn app_initialize(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
) -> Result<AppPathsView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    Ok(state.context()?.paths.view())
}

#[tauri::command]
pub fn app_get_paths(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
) -> Result<AppPathsView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    Ok(state.context()?.paths.view())
}

#[tauri::command]
pub async fn app_open_directory(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    directory: crate::domain::AppDirectory,
) -> Result<(), CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            crate::application::app_service::AppService::open_directory(&context.paths, directory)
        })
        .await
}

#[tauri::command]
pub async fn app_get_runtime_status(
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

/// 退出前先恢复内部直连绑定，再排空并停止本地路由。
#[tauri::command]
pub async fn app_prepare_close(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
) -> Result<RuntimeStatusView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    let context = state.context()?;
    context.cli_installs.prepare_close()?;
    let outcome = crate::application::app_service::AppService::prepare_close(
        context.database.clone(),
        &context.paths,
        context.credential_store.as_ref(),
        &context.routing_runtime,
    )
    .await;
    if outcome.is_err() {
        context.cli_installs.reopen();
    }
    outcome
}
