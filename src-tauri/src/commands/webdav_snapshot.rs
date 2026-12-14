use crate::{
    AppState,
    application::webdav_snapshot_service::WebdavSnapshotService,
    domain::{CommandError, webdav_snapshot::*},
};
use tauri::{State, WebviewWindow};

#[tauri::command]
pub(crate) async fn webdav_snapshot_review(
    state: State<'_, AppState>,
    window: WebviewWindow,
    request: WebdavSnapshotRequest,
) -> Result<WebdavSnapshotReview, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    let context = state.context()?;
    let _permit = context.webdav_transport.try_probe_slot()?;
    let prepare_request = request.clone();
    let prepared = state
        .execute(move |context| {
            WebdavSnapshotService::prepare(
                &context.database,
                context.credential_store.as_ref(),
                &prepare_request,
                None,
            )
        })
        .await?;
    WebdavSnapshotService::review(
        context.database.clone(),
        context.credential_store.clone(),
        context.webdav_transport.clone(),
        request,
        prepared.connection,
    )
    .await
}

#[tauri::command]
pub(crate) async fn webdav_snapshot_download(
    state: State<'_, AppState>,
    window: WebviewWindow,
    request: WebdavSnapshotDownloadRequest,
) -> Result<tauri::ipc::Response, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    let context = state.context()?;
    let _permit = context.webdav_transport.try_probe_slot()?;
    let prepare_request = request.clone();
    let prepared = state
        .execute(move |context| {
            WebdavSnapshotService::prepare(
                &context.database,
                context.credential_store.as_ref(),
                &prepare_request.source,
                Some(&prepare_request),
            )
        })
        .await?;
    let archive = WebdavSnapshotService::download(
        context.database.clone(),
        context.credential_store.clone(),
        context.webdav_transport.clone(),
        request,
        prepared,
    )
    .await?;
    Ok(tauri::ipc::Response::new(archive))
}
