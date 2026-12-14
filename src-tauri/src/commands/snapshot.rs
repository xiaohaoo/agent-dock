use crate::application::portable_export_service::PortableExportService;
use crate::application::portable_preview_service::PortablePreviewService;
use crate::domain::portable_export::{PortableExportRequest, PortableExportReview};
use crate::domain::portable_preview::{
    PortablePreviewInput, PortablePreviewPage, PortablePreviewQuery,
};
use crate::{
    AppState,
    application::snapshot_service::SnapshotService,
    domain::{CommandError, snapshot::*},
};
use tauri::{
    State, WebviewWindow,
    ipc::{InvokeBody, Request},
};
use uuid::Uuid;

#[tauri::command]
pub async fn export_snapshot(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
) -> Result<SnapshotExportArtifact, CommandError> {
    require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            SnapshotService::export(&context.database, context.credential_store.as_ref())
        })
        .await
}

#[tauri::command]
pub async fn import_snapshot(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: SnapshotImportRequest,
) -> Result<SnapshotImportResult, CommandError> {
    require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            SnapshotService::import(
                &context.database,
                context.credential_store.as_ref(),
                &request,
            )
        })
        .await
}

pub(crate) fn require_snapshot_window(window: &WebviewWindow) -> Result<(), CommandError> {
    if window.label() != "main" {
        return Err(CommandError::invalid("快照操作仅允许来自主窗口"));
    }
    Ok(())
}

#[tauri::command]
pub(crate) async fn portable_snapshot_export_review(
    state: State<'_, AppState>,
    window: WebviewWindow,
    operation_id: Uuid,
) -> Result<PortableExportReview, CommandError> {
    require_snapshot_window(&window)?;
    let lease = state.context()?.portable_exports.reserve(operation_id)?;
    state
        .execute(move |context| {
            PortableExportService::review(
                &context.database,
                &context.paths,
                context.credential_store.as_ref(),
                lease,
            )
        })
        .await
}

#[tauri::command]
pub(crate) async fn portable_snapshot_export_download(
    state: State<'_, AppState>,
    window: WebviewWindow,
    request: PortableExportRequest,
) -> Result<tauri::ipc::Response, CommandError> {
    require_snapshot_window(&window)?;
    request.validate()?;
    let lease = state
        .context()?
        .portable_exports
        .reserve(request.operation_id)?;
    let archive = state
        .execute(move |context| {
            PortableExportService::download(
                &context.database,
                &context.paths,
                context.credential_store.as_ref(),
                lease,
                &request,
            )
        })
        .await?;
    Ok(tauri::ipc::Response::new(archive.archive))
}

#[tauri::command]
pub async fn portable_snapshot_preview(
    state: State<'_, AppState>,
    window: WebviewWindow,
    request: Request<'_>,
) -> Result<PortablePreviewPage, CommandError> {
    require_snapshot_window(&window)?;
    if request
        .headers()
        .get("x-agent-dock-preview")
        .and_then(|value| value.to_str().ok())
        != Some("true")
    {
        return Err(CommandError::invalid("选择快照预览需要明确确认"));
    }
    let operation_id = request
        .headers()
        .get("x-agent-dock-operation")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| Uuid::parse_str(value).ok())
        .ok_or_else(|| CommandError::invalid("缺少快照预览操作 ID"))?;
    let archive_sha256 = request
        .headers()
        .get("x-agent-dock-sha256")
        .and_then(|value| value.to_str().ok())
        .ok_or_else(|| CommandError::invalid("缺少快照 SHA-256"))?
        .to_owned();
    let InvokeBody::Raw(bytes) = request.body() else {
        return Err(CommandError::invalid("完整快照预览只接受二进制 ZIP"));
    };
    if bytes.len() > 64 * 1024 * 1024 {
        return Err(CommandError::new(
            crate::domain::ErrorCode::BodyTooLarge,
            "完整快照超过 64 MiB",
        ));
    }
    let context = state.context()?;
    // 限制并发后再复制 IPC 正文，避免为排队任务累积多份大归档。
    let lease = context.portable_previews.reserve(PortablePreviewInput {
        operation_id,
        archive_sha256,
    })?;
    let archive = bytes.clone();
    state
        .execute(move |context| {
            PortablePreviewService::run(&context.database, &context.paths, lease, &archive)
        })
        .await
}

#[tauri::command]
pub fn portable_snapshot_preview_page(
    state: State<'_, AppState>,
    window: WebviewWindow,
    query: PortablePreviewQuery,
) -> Result<PortablePreviewPage, CommandError> {
    require_snapshot_window(&window)?;
    state.context()?.portable_previews.page(&query)
}

#[tauri::command]
pub fn portable_snapshot_preview_forget(
    state: State<'_, AppState>,
    window: WebviewWindow,
    operation_id: Uuid,
) -> Result<(), CommandError> {
    require_snapshot_window(&window)?;
    state.context()?.portable_previews.forget(operation_id)
}
