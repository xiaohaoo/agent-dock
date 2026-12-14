use crate::{
    AppState,
    application::settings_service::SettingsService,
    domain::{CommandError, settings::*},
};
use tauri::State;

#[tauri::command]
pub async fn settings_get(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
) -> Result<SettingsView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(|context| SettingsService::read(&context.database))
        .await
}

#[tauri::command]
pub async fn settings_update(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: SettingsWriteRequest,
) -> Result<SettingsView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| SettingsService::save(&context.database, &request))
        .await
}
