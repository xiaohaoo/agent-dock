use crate::{
    AppState,
    application::webdav_upload_service::WebdavUploadService,
    domain::{CommandError, webdav_upload::*},
};
use tauri::{State, WebviewWindow};
use uuid::Uuid;

#[tauri::command]
pub(crate) async fn webdav_upload_start(
    state: State<'_, AppState>,
    window: WebviewWindow,
    request: WebdavUploadRequest,
) -> Result<WebdavUploadView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    request.validate()?;
    let context = state.context()?;
    let _permit = context.webdav_transport.try_probe_slot()?;
    let id = request.remote.source.operation_id;
    let lease = context.portable_exports.reserve(id)?;
    let connection = state
        .execute(move |context| {
            WebdavUploadService::prepare(
                &context.database,
                &context.paths,
                context.credential_store.as_ref(),
                lease,
                &request,
            )
        })
        .await?;
    if let Some(connection) = connection {
        WebdavUploadService::run(
            context.database.clone(),
            &context.paths,
            context.credential_store.clone(),
            &context.webdav_transport,
            &connection,
            id,
        )
        .await
    } else {
        state
            .execute(move |context| context.database.webdav_upload_view(id))
            .await
    }
}

#[tauri::command]
pub(crate) async fn webdav_upload_status(
    state: State<'_, AppState>,
    window: WebviewWindow,
    operation_id: Uuid,
) -> Result<WebdavUploadView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| context.database.webdav_upload_view(operation_id))
        .await
}

#[tauri::command]
pub(crate) async fn webdav_upload_pending(
    state: State<'_, AppState>,
    window: WebviewWindow,
) -> Result<Vec<WebdavUploadView>, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| context.database.pending_webdav_uploads())
        .await
}

#[tauri::command]
pub(crate) async fn webdav_upload_resume(
    state: State<'_, AppState>,
    window: WebviewWindow,
    operation_id: Uuid,
    confirm: bool,
) -> Result<WebdavUploadView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    if !confirm {
        return Err(CommandError::invalid("继续原上传需要明确确认"));
    }
    let context = state.context()?;
    let _permit = context.webdav_transport.try_probe_slot()?;
    let connection = state
        .execute(move |context| {
            WebdavUploadService::resume_prepare(
                &context.database,
                &context.paths,
                context.credential_store.as_ref(),
                operation_id,
            )
        })
        .await?;
    if let Some(connection) = connection {
        WebdavUploadService::run(
            context.database.clone(),
            &context.paths,
            context.credential_store.clone(),
            &context.webdav_transport,
            &connection,
            operation_id,
        )
        .await
    } else {
        state
            .execute(move |context| context.database.webdav_upload_view(operation_id))
            .await
    }
}
