use crate::{
    AppState,
    application::cli_install_service::CliInstallService,
    domain::{
        CommandError,
        cli_install::{
            CliInstallIntent, CliInstallPage, CliManagedInstallRequest, CliManagedInstallView,
        },
    },
};
use tauri::State;
use uuid::Uuid;

#[tauri::command]
pub async fn cli_managed_install_review(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    operation_id: Uuid,
    intent: Option<CliInstallIntent>,
) -> Result<CliManagedInstallView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    let context = state.context()?;
    CliInstallService::review(&context.database, operation_id, intent.unwrap_or_default()).await
}

#[tauri::command]
pub async fn cli_managed_install_start(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: CliManagedInstallRequest,
) -> Result<CliManagedInstallView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            CliInstallService::start(
                &context.cli_installs,
                context.database.clone(),
                context.paths.clone(),
                request,
                false,
            )
        })
        .await
}

#[tauri::command]
pub async fn cli_managed_install_resume(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: CliManagedInstallRequest,
) -> Result<CliManagedInstallView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            CliInstallService::start(
                &context.cli_installs,
                context.database.clone(),
                context.paths.clone(),
                request,
                true,
            )
        })
        .await
}

#[tauri::command]
pub async fn cli_managed_install_status(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    operation_id: Uuid,
) -> Result<CliManagedInstallView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute_control(move |context| context.database.cli_install_view(operation_id))
        .await
}

#[tauri::command]
pub async fn cli_managed_install_list(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    cursor: Option<Uuid>,
    limit: usize,
    pending_only: bool,
) -> Result<CliInstallPage, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            context
                .database
                .cli_install_list(cursor, limit, pending_only)
        })
        .await
}

#[tauri::command]
pub async fn cli_managed_install_cancel(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    operation_id: Uuid,
) -> Result<CliManagedInstallView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute_control(move |context| {
            context
                .database
                .require_cli_install_owner(operation_id, None)?;
            context.database.cancel_cli_install(operation_id)
        })
        .await
}
