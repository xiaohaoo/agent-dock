use crate::{
    AppState,
    application::portable_execution_service::PortableExecutionService,
    domain::{CommandError, portable_execution::*, portable_import::PortableImportPlanRequest},
};
use tauri::{
    State, WebviewWindow,
    ipc::{InvokeBody, Request},
};
use uuid::Uuid;

#[tauri::command]
pub(crate) async fn portable_snapshot_import_review(
    state: State<'_, AppState>,
    window: WebviewWindow,
    request: Request<'_>,
) -> Result<PortableImportReview, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    let InvokeBody::Raw(bytes) = request.body() else {
        return Err(CommandError::invalid("导入审查仅接受二进制参数帧"));
    };
    let (plan, archive) = decode_import_frame::<PortableImportPlanRequest>(bytes)?;
    plan.validate()?;
    let lease = state
        .context()?
        .portable_imports
        .reserve(plan.preview_operation_id)?;
    let archive = archive.to_vec();
    state
        .execute(move |context| {
            PortableExecutionService::review(
                &context.database,
                &context.paths,
                context.credential_store.as_ref(),
                &context.portable_previews,
                &plan,
                &archive,
                &lease.cancel,
            )
        })
        .await
}

#[tauri::command]
pub(crate) async fn portable_snapshot_import_execute(
    state: State<'_, AppState>,
    window: WebviewWindow,
    request: Request<'_>,
) -> Result<PortableImportExecutionView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    let InvokeBody::Raw(bytes) = request.body() else {
        return Err(CommandError::invalid("导入执行仅接受二进制参数帧"));
    };
    let (input, archive) = decode_import_frame::<PortableImportExecuteRequest>(bytes)?;
    input.validate()?;
    let lease = state
        .context()?
        .portable_imports
        .reserve(input.operation_id)?;
    let archive = archive.to_vec();
    state
        .execute(move |context| {
            PortableExecutionService::start(
                &context.database,
                &context.paths,
                context.credential_store.as_ref(),
                &context.portable_previews,
                &input,
                &archive,
                &lease.cancel,
            )
        })
        .await
}

#[tauri::command]
pub(crate) async fn portable_snapshot_import_resume(
    state: State<'_, AppState>,
    window: WebviewWindow,
    request: Request<'_>,
) -> Result<PortableImportExecutionView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    let InvokeBody::Raw(bytes) = request.body() else {
        return Err(CommandError::invalid("导入恢复仅接受二进制参数帧"));
    };
    let (input, archive) = decode_import_frame::<PortableImportResumeRequest>(bytes)?;
    let lease = state
        .context()?
        .portable_imports
        .reserve(input.operation_id)?;
    let archive = archive.to_vec();
    state
        .execute(move |context| {
            PortableExecutionService::resume(
                &context.database,
                &context.paths,
                context.credential_store.as_ref(),
                input.operation_id,
                &archive,
                &lease.cancel,
            )
        })
        .await
}

#[tauri::command]
pub(crate) async fn portable_snapshot_import_rollback(
    state: State<'_, AppState>,
    window: WebviewWindow,
    operation_id: Uuid,
    confirmed: bool,
) -> Result<PortableImportExecutionView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    if !confirmed {
        return Err(CommandError::invalid("放弃导入需要明确确认"));
    }
    let lease = state.context()?.portable_imports.reserve(operation_id)?;
    state
        .execute(move |context| {
            let _lease = lease;
            PortableExecutionService::rollback(
                &context.database,
                &context.paths,
                context.credential_store.as_ref(),
                operation_id,
            )
        })
        .await
}

#[tauri::command]
pub(crate) async fn portable_snapshot_import_status(
    state: State<'_, AppState>,
    window: WebviewWindow,
    operation_id: Uuid,
) -> Result<PortableImportExecutionView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| context.database.import_execution_view(operation_id))
        .await
}

#[tauri::command]
pub(crate) async fn portable_snapshot_import_pending(
    state: State<'_, AppState>,
    window: WebviewWindow,
) -> Result<Vec<PortableImportExecutionView>, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| context.database.pending_import_executions())
        .await
}
