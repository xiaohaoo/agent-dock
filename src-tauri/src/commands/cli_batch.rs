use crate::{
    AppState,
    application::cli_batch_service::CliBatchService,
    domain::{
        CommandError, Page,
        cli_batch::{CliBatchReviewRequest, CliBatchView},
        cli_install::CliManagedInstallRequest,
    },
};
use tauri::State;
use uuid::Uuid;

#[tauri::command]
pub async fn cli_batch_review(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: CliBatchReviewRequest,
) -> Result<CliBatchView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            CliBatchService::review(
                &context.cli_installs,
                context.database.clone(),
                context.paths.clone(),
                request,
            )
        })
        .await
}
#[tauri::command]
pub async fn cli_batch_start(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: CliManagedInstallRequest,
    resume: bool,
) -> Result<CliBatchView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            CliBatchService::start(
                &context.cli_installs,
                context.database.clone(),
                context.paths.clone(),
                request,
                resume,
            )
        })
        .await
}
#[tauri::command]
pub async fn cli_batch_status(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    operation_id: Uuid,
) -> Result<CliBatchView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute_control(move |context| context.database.cli_batch_status(operation_id))
        .await
}
#[tauri::command]
pub async fn cli_batch_list(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    cursor: Option<Uuid>,
    limit: usize,
    pending_only: Option<bool>,
) -> Result<Page<CliBatchView>, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            context
                .database
                .cli_batch_list(cursor, limit, pending_only.unwrap_or(false))
        })
        .await
}
#[tauri::command]
pub async fn cli_batch_cancel(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    operation_id: Uuid,
) -> Result<CliBatchView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute_control(move |context| {
            CliBatchService::cancel(
                &context.cli_installs,
                &context.database,
                &context.paths,
                operation_id,
            )
        })
        .await
}
