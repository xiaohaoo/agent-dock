use crate::{
    AppState,
    application::project_service::ProjectService,
    domain::{CommandError, project::*},
};
use tauri::State;

#[tauri::command]
pub async fn project_get(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    project_id: uuid::Uuid,
) -> Result<ProjectView, CommandError> {
    crate::commands::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| ProjectService::get(&context.database, project_id))
        .await
}

#[tauri::command]
pub async fn project_capture(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    tool_id_list: Vec<crate::domain::ToolId>,
) -> Result<ProjectSnapshot, CommandError> {
    crate::commands::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| ProjectService::capture(&context.database, &tool_id_list))
        .await
}

#[tauri::command]
pub async fn project_list(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: ProjectQuery,
) -> Result<ProjectPage, CommandError> {
    crate::commands::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| ProjectService::list(&context.database, &request))
        .await
}

#[tauri::command]
pub async fn project_snapshot_export(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
) -> Result<ProjectExport, CommandError> {
    crate::commands::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            ProjectService::export(&context.database, context.credential_store.as_ref())
        })
        .await
}

#[tauri::command]
pub async fn project_snapshot_import(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: ProjectImportRequest,
) -> Result<ProjectImportResult, CommandError> {
    crate::commands::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| ProjectService::import(&context.database, &request))
        .await
}

#[tauri::command]
pub async fn project_save(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: ProjectSaveRequest,
) -> Result<ProjectView, CommandError> {
    crate::commands::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| ProjectService::save(&context.database, &request))
        .await
}

#[tauri::command]
pub async fn project_apply(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: ProjectApplyRequest,
) -> Result<ProjectApplyResult, CommandError> {
    crate::commands::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| ProjectService::apply(&context.database, &request))
        .await
}

#[tauri::command]
pub async fn project_apply_rollback(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: ProjectApplyRollbackRequest,
) -> Result<ProjectApplyRollbackResult, CommandError> {
    crate::commands::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| ProjectService::rollback_apply(&context.database, &request))
        .await
}

#[tauri::command]
pub async fn project_pending_applies(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
) -> Result<Vec<ProjectPendingApplyView>, CommandError> {
    crate::commands::snapshot::require_snapshot_window(&window)?;
    state
        .execute(|context| ProjectService::pending_applies(&context.database))
        .await
}

#[tauri::command]
pub async fn project_native_preview(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: ProjectApplyRequest,
    preparation_id: Option<uuid::Uuid>,
) -> Result<ProjectNativePreview, CommandError> {
    crate::commands::snapshot::require_snapshot_window(&window)?;
    let lease = state.context()?.project_preparations.reserve(
        preparation_id.unwrap_or_else(uuid::Uuid::new_v4),
        request.operation_id,
        request.project_id,
        crate::application::project_preparation_runtime::ProjectNativeAction::Preview,
    )?;
    state
        .execute(move |context| {
            ProjectService::preview_native(
                &context.database,
                &context.paths,
                context.credential_store.as_ref(),
                &request,
                lease.cancellation(),
            )
        })
        .await
}

#[tauri::command]
pub async fn project_native_apply(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: ProjectNativeApplyRequest,
    preparation_id: Option<uuid::Uuid>,
) -> Result<ProjectApplyResult, CommandError> {
    crate::commands::snapshot::require_snapshot_window(&window)?;
    let context = state.context()?;
    let lease = context.project_preparations.reserve(
        preparation_id.unwrap_or_else(uuid::Uuid::new_v4),
        request.application.operation_id,
        request.application.project_id,
        crate::application::project_preparation_runtime::ProjectNativeAction::Publish,
    )?;
    let control_gate = context.routing_runtime.control_gate.clone();
    let control_guard = tokio::select! {
        guard = control_gate.lock_owned() => guard,
        _ = lease.cancellation().cancelled() => return Err(CommandError::new(crate::domain::ErrorCode::Cancelled, "项目准备排队已取消")),
    };
    state
        .execute(move |context| {
            let _control = control_guard;
            ProjectService::apply_native(
                &context.database,
                &context.paths,
                context.credential_store.as_ref(),
                &request,
                lease.cancellation(),
            )
        })
        .await
}

#[tauri::command]
pub async fn project_native_cancel_preparation(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    preparation_id: uuid::Uuid,
) -> Result<ProjectNativePreparationCancelResult, CommandError> {
    crate::commands::snapshot::require_snapshot_window(&window)?;
    state
        .execute_control(move |context| {
            context
                .project_preparations
                .cancel(&context.database, preparation_id)
        })
        .await
}

#[tauri::command]
pub async fn project_native_resume(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: crate::domain::ConfigRecoveryRequest,
) -> Result<ProjectApplyResult, CommandError> {
    crate::commands::snapshot::require_snapshot_window(&window)?;
    let control_guard = state
        .context()?
        .routing_runtime
        .control_gate
        .clone()
        .lock_owned()
        .await;
    state
        .execute(move |context| {
            let _control = control_guard;
            ProjectService::resume_publication(
                &context.database,
                &context.paths,
                context.credential_store.as_ref(),
                &request,
                &tokio_util::sync::CancellationToken::new(),
            )
        })
        .await
}

#[tauri::command]
pub async fn project_native_pending(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
) -> Result<Vec<ProjectNativePendingView>, CommandError> {
    crate::commands::snapshot::require_snapshot_window(&window)?;
    state
        .execute(|context| ProjectService::pending_native(&context.database))
        .await
}
