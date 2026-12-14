use crate::{
    AppState,
    application::{
        remote_archive_cleanup_service::RemoteArchiveCleanupService,
        sync_archive_service::SyncArchiveService,
    },
    domain::{CommandError, remote_archive_cleanup::*, sync_archive::*},
};
use tauri::{State, WebviewWindow};
use uuid::Uuid;

#[tauri::command]
pub(crate) async fn sync_archive_list(
    state: State<'_, AppState>,
    window: WebviewWindow,
    cursor: Option<String>,
    limit: u32,
) -> Result<SyncArchivePage, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| SyncArchiveService::list(&context.database, cursor, limit))
        .await
}
#[tauri::command]
pub(crate) async fn sync_archive_cleanup(
    state: State<'_, AppState>,
    window: WebviewWindow,
    request: ArchiveCleanupRequest,
) -> Result<ArchiveCleanupView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            SyncArchiveService::cleanup(&context.database, &context.paths, &request)
        })
        .await
}
#[tauri::command]
pub(crate) async fn sync_archive_cleanup_resume(
    state: State<'_, AppState>,
    window: WebviewWindow,
    operation_id: Uuid,
    confirm: bool,
) -> Result<ArchiveCleanupView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            SyncArchiveService::resume(&context.database, &context.paths, operation_id, confirm)
        })
        .await
}
#[tauri::command]
pub(crate) async fn sync_archive_cleanup_status(
    state: State<'_, AppState>,
    window: WebviewWindow,
    operation_id: Uuid,
) -> Result<ArchiveCleanupView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| SyncArchiveService::status(&context.database, operation_id))
        .await
}
#[tauri::command]
pub(crate) async fn sync_archive_cleanup_pending(
    state: State<'_, AppState>,
    window: WebviewWindow,
) -> Result<Vec<ArchiveCleanupView>, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| SyncArchiveService::pending(&context.database))
        .await
}

#[tauri::command]
pub(crate) async fn sync_archive_remote_cleanup(
    state: State<'_, AppState>,
    window: WebviewWindow,
    request: RemoteArchiveCleanupRequest,
) -> Result<RemoteArchiveCleanupView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    request.validate()?;
    let context = state.context()?;
    let connection = state
        .execute({
            let request = request.clone();
            move |context| {
                RemoteArchiveCleanupService::prepare(
                    &context.database,
                    context.credential_store.as_ref(),
                    &request,
                )
            }
        })
        .await?;
    if let Some(connection) = connection {
        RemoteArchiveCleanupService::run(
            context.database.clone(),
            &context.webdav_transport,
            &context.s3_transport,
            connection,
            request.operation_id,
        )
        .await
    } else {
        state
            .execute(move |context| {
                RemoteArchiveCleanupService::status(&context.database, request.operation_id)
            })
            .await
    }
}

#[tauri::command]
pub(crate) async fn sync_archive_remote_cleanup_resume(
    state: State<'_, AppState>,
    window: WebviewWindow,
    operation_id: Uuid,
    confirm: bool,
) -> Result<RemoteArchiveCleanupView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    if !confirm {
        return Err(CommandError::invalid("恢复原远端清理需要明确确认"));
    }
    let context = state.context()?;
    let connection = state
        .execute(move |context| {
            RemoteArchiveCleanupService::resume_prepare(
                &context.database,
                context.credential_store.as_ref(),
                operation_id,
            )
        })
        .await?;
    if let Some(connection) = connection {
        RemoteArchiveCleanupService::run(
            context.database.clone(),
            &context.webdav_transport,
            &context.s3_transport,
            connection,
            operation_id,
        )
        .await
    } else {
        state
            .execute(move |context| {
                RemoteArchiveCleanupService::status(&context.database, operation_id)
            })
            .await
    }
}

#[tauri::command]
pub(crate) async fn sync_archive_remote_cleanup_status(
    state: State<'_, AppState>,
    window: WebviewWindow,
    operation_id: Uuid,
) -> Result<RemoteArchiveCleanupView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            RemoteArchiveCleanupService::status(&context.database, operation_id)
        })
        .await
}

#[tauri::command]
pub(crate) async fn sync_archive_remote_cleanup_pending(
    state: State<'_, AppState>,
    window: WebviewWindow,
) -> Result<Vec<RemoteArchiveCleanupView>, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| RemoteArchiveCleanupService::pending(&context.database))
        .await
}
