use crate::{
    AppState,
    application::deep_link_service::{DeepLinkPreview, DeepLinkService},
    domain::CommandError,
};
use tauri::State;
use uuid::Uuid;

#[tauri::command]
pub async fn deep_link_preview(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    url: String,
) -> Result<DeepLinkPreview, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            DeepLinkService::preview(&context.database, context.credential_store.as_ref(), &url)
        })
        .await
}

#[tauri::command]
pub async fn deep_link_import(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    operation_id: Uuid,
    url: String,
    confirm: bool,
) -> Result<serde_json::Value, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            DeepLinkService::import(
                &context.database,
                context.credential_store.as_ref(),
                operation_id,
                &url,
                confirm,
            )
        })
        .await
}
