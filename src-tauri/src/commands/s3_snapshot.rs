use crate::{
    AppState,
    application::s3_snapshot_service::S3SnapshotService,
    domain::{CommandError, snapshot_read::*},
};
use tauri::{State, WebviewWindow};

#[tauri::command]
pub(crate) async fn s3_snapshot_review(
    state: State<'_, AppState>,
    window: WebviewWindow,
    request: SnapshotRequest,
) -> Result<SnapshotReview, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    let context = state.context()?;
    let _permit = context.s3_transport.try_probe_slot()?;
    let prepare_request = request.clone();
    let prepared = state
        .execute(move |context| {
            S3SnapshotService::prepare(
                &context.database,
                context.credential_store.as_ref(),
                &prepare_request,
                None,
            )
        })
        .await?;
    S3SnapshotService::review(
        context.database.clone(),
        context.credential_store.clone(),
        context.s3_transport.clone(),
        request,
        prepared.connection,
    )
    .await
}

#[tauri::command]
pub(crate) async fn s3_snapshot_download(
    state: State<'_, AppState>,
    window: WebviewWindow,
    request: SnapshotDownloadRequest,
) -> Result<tauri::ipc::Response, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    let context = state.context()?;
    let _permit = context.s3_transport.try_probe_slot()?;
    let prepare_request = request.clone();
    let prepared = state
        .execute(move |context| {
            S3SnapshotService::prepare(
                &context.database,
                context.credential_store.as_ref(),
                &prepare_request.source,
                Some(&prepare_request),
            )
        })
        .await?;
    let archive = S3SnapshotService::download(
        context.database.clone(),
        context.credential_store.clone(),
        context.s3_transport.clone(),
        request,
        prepared,
    )
    .await?;
    Ok(tauri::ipc::Response::new(archive))
}
