use crate::{
    AppState,
    application::backup_service::BackupService,
    domain::{CommandError, backup::*},
};
use tauri::State;

#[tauri::command]
pub fn backup_recovery_candidates(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
) -> Result<Vec<crate::domain::backup::DatabaseRecoveryCandidate>, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    let paths = state.bootstrap_paths.clone()?;
    crate::platform::database_recovery::list_candidates(&paths)
}

#[tauri::command]
pub async fn backup_storage_usage(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
) -> Result<crate::domain::backup::BackupStorageUsage, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| Ok(BackupService::storage_usage(&context.paths)))
        .await
}

#[tauri::command]
pub async fn backup_pending_operations(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
) -> Result<Vec<crate::domain::operation::OperationStatusResponse>, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| BackupService::pending_operations(&context.database))
        .await
}

#[tauri::command]
pub async fn backup_list(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: BackupListRequest,
) -> Result<BackupPage, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| BackupService::list(&context.database, &request))
        .await
}
#[tauri::command]
pub async fn backup_create(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: BackupCreateRequest,
) -> Result<BackupView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| BackupService::create(&context.database, &context.paths, &request))
        .await
}

#[tauri::command]
pub async fn backup_cleanup(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: BackupCleanupRequest,
) -> Result<BackupCleanupResult, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| BackupService::cleanup(&context.database, &context.paths, &request))
        .await
}

#[tauri::command]
pub async fn backup_cleanup_tool(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: BackupCleanupRequest,
) -> Result<ToolBackupCleanupResult, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            BackupService::cleanup_tool_restore_points(
                &context.database,
                &context.paths,
                context.credential_store.as_ref(),
                &request,
            )
        })
        .await
}

#[tauri::command]
pub fn backup_restore(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: crate::domain::backup::DatabaseRecoveryRequest,
) -> Result<crate::domain::backup::DatabaseRecoveryResult, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    if state.context().is_ok() {
        return Err(CommandError::new(
            crate::domain::ErrorCode::OperationInProgress,
            "数据库仍在当前实例中打开，请先关闭其他实例后恢复",
        ));
    }
    let paths = state.bootstrap_paths.clone()?;
    let _instance_lock = crate::platform::lock::InstanceLock::acquire(
        &paths.lock_dir.join("agent-dock.instance.lock"),
    )?;
    crate::platform::database_recovery::recover_pending(&paths)?;
    crate::platform::database_recovery::restore(&paths, &request)
}
