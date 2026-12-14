use crate::{
    AppState,
    application::incoming_cleanup_service::IncomingCleanupService,
    domain::{CommandError, incoming_cleanup::*},
};
use tauri::{State, WebviewWindow};
use uuid::Uuid;

#[tauri::command]
pub(crate) async fn sync_incoming_list(
    state: State<'_, AppState>,
    window: WebviewWindow,
    cursor: Option<String>,
    limit: u32,
) -> Result<IncomingPage, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| IncomingCleanupService::list(&context.database, cursor, limit))
        .await
}
#[tauri::command]
pub(crate) async fn sync_incoming_cleanup(
    state: State<'_, AppState>,
    window: WebviewWindow,
    request: IncomingCleanupRequest,
) -> Result<IncomingCleanupView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            IncomingCleanupService::cleanup(&context.database, &context.paths, &request)
        })
        .await
}
#[tauri::command]
pub(crate) async fn sync_incoming_cleanup_resume(
    state: State<'_, AppState>,
    window: WebviewWindow,
    operation_id: Uuid,
    confirm: bool,
) -> Result<IncomingCleanupView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            IncomingCleanupService::resume(&context.database, &context.paths, operation_id, confirm)
        })
        .await
}
#[tauri::command]
pub(crate) async fn sync_incoming_cleanup_status(
    state: State<'_, AppState>,
    window: WebviewWindow,
    operation_id: Uuid,
) -> Result<IncomingCleanupView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| context.database.incoming_cleanup_view(operation_id))
        .await
}
#[tauri::command]
pub(crate) async fn sync_incoming_cleanup_pending(
    state: State<'_, AppState>,
    window: WebviewWindow,
) -> Result<Vec<IncomingCleanupView>, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| context.database.incoming_cleanup_pending())
        .await
}
