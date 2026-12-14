use crate::{
    AppState,
    application::{session_index_service::SessionIndexService, session_service::SessionService},
    domain::{CommandError, Page, session::*},
};
use tauri::State;
use uuid::Uuid;

#[tauri::command]
pub async fn session_index(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: SessionIndexRequest,
) -> Result<SessionIndexResult, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            SessionIndexService::index(
                &context.database,
                context.credential_store.as_ref(),
                &context.paths,
                &request,
            )
        })
        .await
}

#[tauri::command]
pub async fn session_discover(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
) -> Result<Vec<SessionFileView>, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            SessionIndexService::discover(&context.database, &context.paths.sessions_dir)
        })
        .await
}

#[tauri::command]
pub async fn session_discover_report(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
) -> Result<SessionDiscoveryReport, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            SessionIndexService::discover_report(&context.database, &context.paths.sessions_dir)
        })
        .await
}

#[tauri::command]
pub async fn session_index_status(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    operation_id: Uuid,
) -> Result<SessionIndexTaskView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| SessionIndexService::status(&context.database, operation_id))
        .await
}

#[tauri::command]
pub async fn session_index_latest(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    tool_id: crate::domain::ToolId,
    relative_path: String,
) -> Result<Option<SessionIndexTaskView>, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            SessionIndexService::latest(&context.database, &tool_id, &relative_path)
        })
        .await
}

#[tauri::command]
pub async fn session_search(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    query: SessionQuery,
) -> Result<Page<SessionView>, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| SessionService::search(&context.database, &query))
        .await
}
#[tauri::command]
pub async fn session_get(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    session_id: Uuid,
) -> Result<SessionView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| SessionService::get(&context.database, session_id))
        .await
}

#[tauri::command]
pub async fn session_directories(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    query: SessionDirectoryQuery,
) -> Result<Page<SessionDirectoryView>, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| SessionService::directories(&context.database, &query))
        .await
}

#[tauri::command]
pub async fn session_messages(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    query: SessionMessageQuery,
) -> Result<Page<SessionMessageView>, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| SessionService::messages(&context.database, &query))
        .await
}

#[tauri::command]
pub async fn session_outline(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    query: SessionOutlineQuery,
) -> Result<Page<SessionOutlineEntry>, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| SessionService::outline(&context.database, &query))
        .await
}

#[tauri::command]
pub async fn session_message_window(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: SessionMessageWindowRequest,
) -> Result<SessionMessageWindow, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| SessionService::message_window(&context.database, &request))
        .await
}

#[tauri::command]
pub async fn session_export_markdown(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: SessionExportRequest,
) -> Result<SessionExportArtifact, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            SessionService::export_markdown(
                &context.database,
                context.credential_store.as_ref(),
                &request,
            )
        })
        .await
}

#[tauri::command]
pub async fn session_export_markdown_task(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: SessionExportTaskRequest,
) -> Result<SessionExportTaskResult, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            SessionService::export_task(
                &context.database,
                context.credential_store.as_ref(),
                &request,
            )
        })
        .await
}

#[tauri::command]
pub async fn session_copy_event(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: SessionEventCopyRequest,
) -> Result<SessionExportArtifact, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            SessionService::copy_event(
                &context.database,
                context.credential_store.as_ref(),
                &request,
            )
        })
        .await
}

#[tauri::command]
pub async fn session_copy_markdown(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: SessionCopyRequest,
) -> Result<SessionExportArtifact, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            SessionService::copy_markdown(
                &context.database,
                context.credential_store.as_ref(),
                &request,
            )
        })
        .await
}

#[tauri::command]
pub async fn session_restore_command(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    session_id: Uuid,
) -> Result<SessionRestoreCommandView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            SessionService::restore_command(&context.database, &context.paths, session_id)
        })
        .await
}

#[tauri::command]
pub async fn session_delete_preview(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: SessionDeletePreviewRequest,
) -> Result<SessionDeletePreview, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| SessionService::preview_delete(&context.database, &request))
        .await
}

#[tauri::command]
pub async fn session_delete(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: SessionDeleteRequest,
) -> Result<crate::domain::OperationAccepted, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| SessionService::delete(&context.database, &request))
        .await
}

#[tauri::command]
pub async fn session_delete_status(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    operation_id: Uuid,
) -> Result<SessionDeleteTaskView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| SessionService::delete_status(&context.database, operation_id))
        .await
}
