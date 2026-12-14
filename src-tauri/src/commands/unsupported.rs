use crate::{
    AppState,
    domain::{CommandError, ErrorCode},
};
use tauri::State;
use uuid::Uuid;

#[tauri::command]
pub fn skill_sync(
    _state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: crate::domain::skill::SkillSyncRequest,
) -> Result<crate::domain::OperationAccepted, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    request.validate()?;
    Err(CommandError::new(
        ErrorCode::UnsupportedVersion,
        "工具版本与原生 Skills 路径尚未核实，暂不发布 Skill 到工具目录",
    ))
}

#[tauri::command]
pub async fn sync_preview(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: crate::domain::sync::SyncRequest,
) -> Result<crate::domain::sync::SyncPreview, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    let context = state.context()?;
    let _permit = match request.target {
        crate::domain::sync::SyncTarget::Webdav { .. } => {
            context.webdav_transport.try_probe_slot()?
        }
        crate::domain::sync::SyncTarget::S3 { .. } => context.s3_transport.try_probe_slot()?,
    };
    let lease = context.portable_exports.reserve(request.operation_id)?;
    let cancel = lease.cancellation(request.operation_id)?;
    let prepare_cancel = cancel.clone();
    let request_for_prepare = request.clone();
    let prepared = state
        .execute(move |context| {
            crate::application::sync_preview_service::SyncPreviewService::prepare_local(
                &context.database,
                &context.paths,
                context.credential_store.as_ref(),
                &request_for_prepare,
                &prepare_cancel,
            )
        })
        .await?;
    crate::application::sync_preview_service::SyncPreviewService::run(
        context.database.clone(),
        context.credential_store.clone(),
        prepared,
        context.webdav_transport.clone(),
        context.s3_transport.clone(),
        cancel,
    )
    .await
}

#[tauri::command]
pub async fn sync_execute(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: crate::domain::sync::SyncRequest,
) -> Result<crate::domain::OperationAccepted, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            crate::application::sync_target_service::SyncTargetService::validate_sync_request(
                &context.database,
                &request,
            )?;
            Err(CommandError::new(
                ErrorCode::UnsupportedVersion,
                "旧版同步请求缺少远端来源、逐项选择和合并内容授权，请使用 sync_execute_v2",
            ))
        })
        .await
}

#[tauri::command]
pub async fn sync_status(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    operation_id: Uuid,
) -> Result<crate::domain::sync::SyncStatusView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute_control(move |context| {
            crate::application::operation_service::OperationService::sync_status(
                &context.database,
                operation_id,
            )
        })
        .await
}

#[tauri::command]
pub async fn task_cancel(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    operation_id: Uuid,
) -> Result<crate::domain::operation::OperationStatusResponse, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute_control(move |context| {
            if let Some(status) = context
                .database
                .cancel_sync_execution_if_known(operation_id)?
            {
                if status.cancel_requested {
                    context.portable_imports.cancel(operation_id)?;
                }
                return Ok(status);
            }
            context.portable_imports.cancel(operation_id)?;
            // 导出/上传租约可能先于操作行登记，提前发出取消，避免排队期间的取消丢失。
            context.portable_exports.cancel_registered(operation_id)?;
            let status = crate::application::operation_service::OperationService::cancel(
                &context.database,
                operation_id,
            )?;
            if status.cancel_requested {
                context.portable_previews.cancel_registered(operation_id)?;
            }
            Ok(status)
        })
        .await
}
