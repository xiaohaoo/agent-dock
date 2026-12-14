use crate::{
    AppState,
    application::sync_execution_service::SyncExecutionService,
    domain::{
        CommandError, portable_execution::decode_import_frame, snapshot_read::SnapshotReadKind,
        sync_execution::*,
    },
};
use tauri::{
    State, WebviewWindow,
    ipc::{InvokeBody, Request},
};
use uuid::Uuid;

#[tauri::command]
pub(crate) async fn sync_merge_review(
    state: State<'_, AppState>,
    window: WebviewWindow,
    request: Request<'_>,
) -> Result<SyncMergeReview, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    let InvokeBody::Raw(bytes) = request.body() else {
        return Err(CommandError::invalid("同步审查仅接受有界二进制参数帧"));
    };
    let (input, archive) = decode_import_frame::<SyncMergeReviewRequest>(bytes)?;
    let lease = state
        .context()?
        .portable_imports
        .reserve(input.plan.preview_operation_id)?;
    let archive = archive.to_vec();
    state
        .execute(move |context| {
            SyncExecutionService::review(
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
pub(crate) async fn sync_execute_v2(
    state: State<'_, AppState>,
    window: WebviewWindow,
    request: Request<'_>,
) -> Result<SyncExecutionView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    let InvokeBody::Raw(bytes) = request.body() else {
        return Err(CommandError::invalid("同步执行仅接受有界二进制参数帧"));
    };
    let (input, archive) = decode_import_frame::<SyncExecutionRequest>(bytes)?;
    input.validate()?;
    let source = input
        .import_request
        .remote_source
        .as_ref()
        .ok_or_else(|| CommandError::invalid("缺少同步来源"))?;
    let context = state.context()?;
    let _permit = match source.protocol {
        SnapshotReadKind::Webdav => context.webdav_transport.try_probe_slot()?,
        SnapshotReadKind::S3 => context.s3_transport.try_probe_slot()?,
    };
    let id = input.operation_id;
    let lease = context.portable_imports.reserve(id)?;
    let cancel = lease.cancel.clone();
    let archive = archive.to_vec();
    let (view, connection) = state
        .execute(move |context| {
            let view = SyncExecutionService::start(
                &context.database,
                &context.paths,
                context.credential_store.as_ref(),
                &context.portable_previews,
                &input,
                &archive,
                &cancel,
            )?;
            let connection = SyncExecutionService::connection(
                &context.database,
                context.credential_store.as_ref(),
                id,
            )?;
            Ok((view, connection))
        })
        .await?;
    let _lease = lease;
    if let Some(connection) = connection {
        SyncExecutionService::run(
            context.database.clone(),
            &context.paths,
            context.credential_store.clone(),
            &context.webdav_transport,
            &context.s3_transport,
            &connection,
            id,
        )
        .await
    } else {
        Ok(view)
    }
}

#[tauri::command]
pub(crate) async fn sync_execution_resume(
    state: State<'_, AppState>,
    window: WebviewWindow,
    request: Request<'_>,
) -> Result<SyncExecutionView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    let InvokeBody::Raw(bytes) = request.body() else {
        return Err(CommandError::invalid("同步恢复仅接受有界二进制参数帧"));
    };
    let (input, archive) = decode_import_frame::<SyncExecutionResumeRequest>(bytes)?;
    if !input.confirm {
        return Err(CommandError::invalid("继续原同步需要明确确认"));
    }
    let id = input.operation_id;
    let protocol = state
        .execute(move |context| Ok(context.database.sync_execution_plan(id)?.source()?.protocol))
        .await?;
    let context = state.context()?;
    let _permit = match protocol {
        SnapshotReadKind::Webdav => context.webdav_transport.try_probe_slot()?,
        SnapshotReadKind::S3 => context.s3_transport.try_probe_slot()?,
    };
    let lease = context.portable_imports.reserve(id)?;
    let cancel = lease.cancel.clone();
    let archive = archive.to_vec();
    let (view, connection) = state
        .execute(move |context| {
            let view = SyncExecutionService::resume_local(
                &context.database,
                &context.paths,
                context.credential_store.as_ref(),
                id,
                &archive,
                &cancel,
            )?;
            let connection = SyncExecutionService::connection(
                &context.database,
                context.credential_store.as_ref(),
                id,
            )?;
            Ok((view, connection))
        })
        .await?;
    let _lease = lease;
    if let Some(connection) = connection {
        SyncExecutionService::run(
            context.database.clone(),
            &context.paths,
            context.credential_store.clone(),
            &context.webdav_transport,
            &context.s3_transport,
            &connection,
            id,
        )
        .await
    } else {
        Ok(view)
    }
}

#[tauri::command]
pub(crate) async fn sync_execution_status(
    state: State<'_, AppState>,
    window: WebviewWindow,
    operation_id: Uuid,
) -> Result<SyncExecutionView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| context.database.sync_execution_view(operation_id))
        .await
}

#[tauri::command]
pub(crate) async fn sync_execution_pending(
    state: State<'_, AppState>,
    window: WebviewWindow,
) -> Result<Vec<SyncExecutionView>, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| context.database.pending_sync_executions())
        .await
}

#[tauri::command]
pub(crate) async fn sync_execution_abandon(
    state: State<'_, AppState>,
    window: WebviewWindow,
    operation_id: Uuid,
    confirmed: bool,
) -> Result<SyncExecutionView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    if !confirmed {
        return Err(CommandError::invalid("放弃同步需要明确确认"));
    }
    let lease = state.context()?.portable_imports.reserve(operation_id)?;
    state
        .execute(move |context| {
            let _lease = lease;
            SyncExecutionService::abandon(
                &context.database,
                &context.paths,
                context.credential_store.as_ref(),
                operation_id,
            )
        })
        .await
}
