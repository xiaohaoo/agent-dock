use crate::{
    AppState,
    application::provider_switch_service::ProviderSwitchService,
    domain::{
        CommandError, OperationAccepted,
        provider_switch::{
            DirectProviderPreview, DirectProviderSelection, DirectProviderSwitchRequest,
        },
    },
};
use tauri::State;

#[tauri::command]
pub async fn provider_direct_preview(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    selection: DirectProviderSelection,
) -> Result<DirectProviderPreview, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            ProviderSwitchService::preview(
                &context.database,
                &context.paths,
                context.credential_store.as_ref(),
                selection,
            )
        })
        .await
}

#[tauri::command]
pub async fn provider_direct_switch(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: DirectProviderSwitchRequest,
) -> Result<OperationAccepted, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            ProviderSwitchService::execute(
                &context.database,
                &context.paths,
                context.credential_store.as_ref(),
                request,
            )
        })
        .await
}
