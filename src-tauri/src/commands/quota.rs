use crate::{
    AppState,
    application::quota_service::QuotaService,
    domain::{CommandError, OperationAccepted, quota::*},
};
use tauri::{State, WebviewWindow};
use uuid::Uuid;

#[tauri::command]
pub(crate) async fn quota_get(
    state: State<'_, AppState>,
    window: WebviewWindow,
    provider_id: Uuid,
) -> Result<QuotaView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| QuotaService::get(&context.database, provider_id))
        .await
}

#[tauri::command]
pub(crate) async fn quota_refresh(
    state: State<'_, AppState>,
    window: WebviewWindow,
    request: QuotaRefreshRequest,
) -> Result<OperationAccepted, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            QuotaService::start(
                context.database.clone(),
                context.credential_store.clone(),
                request,
            )
        })
        .await
}

#[tauri::command]
pub(crate) async fn quota_refresh_status(
    state: State<'_, AppState>,
    window: WebviewWindow,
    operation_id: Uuid,
) -> Result<QuotaRefreshView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| QuotaService::status(&context.database, operation_id))
        .await
}

#[tauri::command]
pub(crate) async fn quota_refresh_latest(
    state: State<'_, AppState>,
    window: WebviewWindow,
    provider_id: Uuid,
) -> Result<Option<QuotaRefreshView>, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| QuotaService::latest(&context.database, provider_id))
        .await
}
