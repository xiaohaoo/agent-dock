use crate::{
    AppState,
    application::cli_service::CliService,
    domain::{
        CommandError,
        cli::{CliInstallRequest, CliOperationResult, CliPage, CliQuery, CliUpdateRequest},
    },
};
use tauri::State;
use uuid::Uuid;

#[tauri::command]
pub async fn cli_check_latest(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: crate::domain::cli::CliLatestRequest,
) -> Result<CliPage, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    let context = state.context()?;
    crate::application::cli_release_service::CliReleaseService::check(
        &context.cli_release_checks,
        context.database.clone(),
        context.paths.clone(),
        request,
    )
    .await
}

#[tauri::command]
pub fn cli_cancel_check(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    operation_id: Uuid,
) -> Result<bool, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state.context()?.cli_release_checks.cancel(operation_id)
}

#[tauri::command]
pub async fn cli_list(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    query: Option<CliQuery>,
) -> Result<CliPage, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            CliService::list(
                &context.database,
                &context.paths,
                &query.unwrap_or_default(),
            )
        })
        .await
}

#[tauri::command]
pub async fn cli_check_update(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    query: Option<CliQuery>,
) -> Result<CliPage, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            CliService::check_update(
                &context.database,
                &context.paths,
                &query.unwrap_or_default(),
            )
        })
        .await
}

#[tauri::command]
pub fn cli_install(
    _state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: CliInstallRequest,
) -> Result<CliOperationResult, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    request.validate()?;
    Err(CommandError::new(
        crate::domain::ErrorCode::UnsupportedVersion,
        "CLI 安装来源和目标版本尚未核实，当前只允许发现与版本检查",
    ))
}

#[tauri::command]
pub fn cli_update(
    _state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: CliUpdateRequest,
) -> Result<CliOperationResult, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    request.validate()?;
    Err(CommandError::new(
        crate::domain::ErrorCode::UnsupportedVersion,
        "CLI 升级来源和替换契约尚未核实，当前只允许发现与版本检查",
    ))
}
