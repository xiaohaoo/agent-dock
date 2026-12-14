use crate::{
    AppState,
    application::{
        skill_install_service::SkillInstallService, skill_recovery_service::SkillRecoveryService,
        skill_search_service::SkillSearchService, skill_service::SkillService,
    },
    domain::{CommandError, skill::*},
};
use tauri::State;

#[tauri::command]
pub async fn skill_get(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    skill_id: uuid::Uuid,
) -> Result<SkillView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| context.database.skill(skill_id))
        .await
}

#[tauri::command]
pub async fn skill_native_sync_preview(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    selection: crate::domain::skill_sync::SkillSyncSelection,
) -> Result<crate::domain::skill_sync::SkillSyncPreview, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            crate::application::skill_sync_service::SkillSyncService::preview(
                &context.database,
                &context.paths,
                context.credential_store.as_ref(),
                selection,
            )
        })
        .await
}

#[tauri::command]
pub async fn skill_native_sync_execute(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: crate::domain::skill_sync::SkillSyncExecuteRequest,
) -> Result<crate::domain::OperationAccepted, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            crate::application::skill_sync_service::SkillSyncService::execute(
                &context.database,
                &context.paths,
                context.credential_store.as_ref(),
                request,
            )
        })
        .await
}

#[tauri::command]
pub async fn skill_native_sync_recover(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: crate::domain::skill_sync::SkillSyncRecoveryRequest,
) -> Result<crate::domain::OperationAccepted, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            crate::application::skill_sync_service::SkillSyncService::recover(
                &context.database,
                &context.paths,
                context.credential_store.as_ref(),
                request,
            )
        })
        .await
}

#[tauri::command]
pub async fn skill_native_sync_pending(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
) -> Result<Vec<crate::domain::skill_sync::SkillSyncRecoveryRequest>, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| context.database.skill_sync_pending())
        .await
}

#[tauri::command]
pub async fn skill_native_sync_record(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    operation_id: uuid::Uuid,
    skill_id: uuid::Uuid,
    tool_id: crate::domain::ToolId,
    target_path: String,
) -> Result<crate::domain::skill_sync::SkillSyncRecoveryRequest, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            context
                .database
                .skill_native_sync_record(operation_id, skill_id, tool_id, &target_path)
        })
        .await
}

#[tauri::command]
pub async fn skill_native_sync_status(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    operation_id: uuid::Uuid,
    selection: crate::domain::skill_sync::SkillSyncSelection,
) -> Result<crate::domain::operation::OperationStatusResponse, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    selection.validate()?;
    state
        .execute(move |context| {
            context
                .database
                .skill_native_sync_status(operation_id, &selection)
        })
        .await
}

#[tauri::command]
pub async fn skill_update_recovery_list(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
) -> Result<Vec<SkillUpdateRecoveryView>, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| SkillRecoveryService::list_updates(&context.database))
        .await
}

#[tauri::command]
pub async fn skill_cleanup_list(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
) -> Result<Vec<SkillCleanupRecoveryView>, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| SkillRecoveryService::list_cleanup_updates(&context.database))
        .await
}

#[tauri::command]
pub async fn skill_cleanup_backups(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: SkillCleanupRequest,
) -> Result<SkillCleanupResult, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            SkillRecoveryService::cleanup_updates(&context.database, &context.paths, request)
        })
        .await
}

#[tauri::command]
pub async fn skill_recovery_list(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: SkillRecoveryQuery,
) -> Result<crate::domain::Page<SkillRecoveryView>, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            SkillRecoveryService::list(&context.database, &context.paths, &request)
        })
        .await
}

#[tauri::command]
pub async fn skill_recover(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: SkillRecoveryRequest,
) -> Result<SkillRecoveryResult, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            SkillRecoveryService::recover(&context.database, &context.paths, request)
        })
        .await
}

#[tauri::command]
pub async fn skill_search(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: SkillSearchRequest,
) -> Result<SkillPage, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| SkillService::search(&context.database, &request))
        .await
}

#[tauri::command]
pub async fn skill_set_enabled(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: SkillBindingWriteRequest,
) -> Result<SkillView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| SkillService::set_binding(&context.database, &request))
        .await
}

#[tauri::command]
pub async fn skill_set_bindings_enabled(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: SkillSetBindingsEnabledRequest,
) -> Result<SkillView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| SkillService::set_bindings_enabled(&context.database, &request))
        .await
}

#[tauri::command]
pub async fn skill_scan(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: SkillScanRequest,
) -> Result<SkillScanResult, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| SkillService::scan(&context.database, &context.paths, &request))
        .await
}

#[tauri::command]
pub async fn skill_search_remote(
    window: tauri::WebviewWindow,
    request: SkillRemoteSearchRequest,
) -> Result<SkillRemoteSearchResult, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    SkillSearchService::search(request).await
}

#[tauri::command]
pub async fn skill_source_resolve(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: SkillSourceResolveRequest,
) -> Result<SkillSourceResolveView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    SkillInstallService::resolve_source(&state.context()?.skill_directories, request).await
}

#[tauri::command]
pub async fn skill_github_directories(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: SkillGithubDirectoriesRequest,
) -> Result<SkillGithubDirectoriesView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    SkillInstallService::directories(&state.context()?.skill_directories, request).await
}

#[tauri::command]
pub fn skill_github_directories_cancel(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    operation_id: uuid::Uuid,
) -> Result<bool, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state.context()?.skill_directories.cancel(operation_id)
}

#[tauri::command]
pub async fn skill_install(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: SkillInstallRequest,
) -> Result<SkillInstallResult, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    if matches!(request.origin, SkillInstallOrigin::ZipArchive { .. }) {
        return state
            .execute(move |context| {
                tauri::async_runtime::block_on(SkillInstallService::install(
                    &context.database,
                    &context.paths,
                    request,
                ))
            })
            .await;
    }
    let context = state.context()?;
    SkillInstallService::install(&context.database, &context.paths, request).await
}

#[tauri::command]
pub async fn skill_update_status(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    operation_id: uuid::Uuid,
) -> Result<SkillUpdateStatusView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            SkillRecoveryService::update_status(&context.database, operation_id)
        })
        .await
}

#[tauri::command]
pub async fn skill_update_list(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    query: SkillUpdateListQuery,
) -> Result<crate::domain::Page<SkillUpdateHistoryView>, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| SkillRecoveryService::update_history(&context.database, query))
        .await
}

#[tauri::command]
pub async fn skill_update(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: SkillUpdateRequest,
) -> Result<SkillUpdateResult, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    let context = state.context()?;
    SkillInstallService::update(&context.database, &context.paths, request).await
}
