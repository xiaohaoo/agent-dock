use crate::{
    AppState,
    application::snapshot_upload_service::{SnapshotUploadService, UploadConnection},
    domain::{CommandError, snapshot_read::SnapshotReadKind, snapshot_upload::*},
};
use tauri::{State, WebviewWindow};
use uuid::Uuid;

#[tauri::command]
pub(crate) async fn s3_upload_start(
    state: State<'_, AppState>,
    window: WebviewWindow,
    request: SnapshotUploadRequest,
) -> Result<SnapshotUploadView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    request.validate()?;
    let context = state.context()?;
    let _permit = context.s3_transport.try_probe_slot()?;
    let id = request.remote.source.operation_id;
    let lease = context.portable_exports.reserve(id)?;
    let connection = state
        .execute(move |context| {
            SnapshotUploadService::prepare_for(
                &context.database,
                &context.paths,
                context.credential_store.as_ref(),
                lease,
                &request,
                SnapshotReadKind::S3,
            )
        })
        .await?;
    if let Some(UploadConnection::S3(connection)) = connection {
        SnapshotUploadService::run_s3(
            context.database.clone(),
            &context.paths,
            context.credential_store.clone(),
            &context.s3_transport,
            &connection,
            id,
        )
        .await
    } else if connection.is_some() {
        Err(CommandError::internal("上传协议不匹配"))
    } else {
        state
            .execute(move |context| {
                context
                    .database
                    .snapshot_upload_view(id, SnapshotReadKind::S3)
            })
            .await
    }
}

#[tauri::command]
pub(crate) async fn s3_upload_status(
    state: State<'_, AppState>,
    window: WebviewWindow,
    operation_id: Uuid,
) -> Result<SnapshotUploadView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            context
                .database
                .snapshot_upload_view(operation_id, SnapshotReadKind::S3)
        })
        .await
}

#[tauri::command]
pub(crate) async fn s3_upload_pending(
    state: State<'_, AppState>,
    window: WebviewWindow,
) -> Result<Vec<SnapshotUploadView>, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            context
                .database
                .pending_snapshot_uploads(SnapshotReadKind::S3)
        })
        .await
}

#[tauri::command]
pub(crate) async fn s3_upload_resume(
    state: State<'_, AppState>,
    window: WebviewWindow,
    operation_id: Uuid,
    confirm: bool,
) -> Result<SnapshotUploadView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    if !confirm {
        return Err(CommandError::invalid("继续原上传需要明确确认"));
    }
    let context = state.context()?;
    let _permit = context.s3_transport.try_probe_slot()?;
    let connection = state
        .execute(move |context| {
            SnapshotUploadService::resume_prepare_for(
                &context.database,
                &context.paths,
                context.credential_store.as_ref(),
                operation_id,
                SnapshotReadKind::S3,
            )
        })
        .await?;
    if let Some(UploadConnection::S3(connection)) = connection {
        SnapshotUploadService::run_s3(
            context.database.clone(),
            &context.paths,
            context.credential_store.clone(),
            &context.s3_transport,
            &connection,
            operation_id,
        )
        .await
    } else if connection.is_some() {
        Err(CommandError::internal("上传协议不匹配"))
    } else {
        state
            .execute(move |context| {
                context
                    .database
                    .snapshot_upload_view(operation_id, SnapshotReadKind::S3)
            })
            .await
    }
}
