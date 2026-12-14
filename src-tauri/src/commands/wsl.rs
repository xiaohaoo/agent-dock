use crate::{
    AppState,
    application::wsl_service::WslService,
    domain::{
        CommandError,
        wsl::{WslDiscoveryView, WslPathPreviewRequest, WslPathPreviewView},
    },
};
use tauri::State;

#[tauri::command]
pub async fn wsl_discover(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
) -> Result<WslDiscoveryView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state.execute(|_| WslService::discover()).await
}

#[tauri::command]
pub async fn wsl_preview_path(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: WslPathPreviewRequest,
) -> Result<WslPathPreviewView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    request.validate()?;
    state
        .execute(move |_| WslService::preview_path(&request))
        .await
}
