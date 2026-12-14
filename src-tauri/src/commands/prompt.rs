use crate::{
    AppState,
    application::prompt_service::PromptService,
    domain::{prompt::*, *},
};
use tauri::State;
use uuid::Uuid;

#[tauri::command]
pub async fn prompt_operation_status(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    operation_id: Uuid,
    selection: crate::domain::prompt_sync::PromptSyncSelection,
    operation_type: crate::domain::prompt_sync::PromptOperationType,
) -> Result<crate::domain::operation::OperationStatusResponse, CommandError> {
    crate::commands::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            context
                .database
                .prompt_operation_status(operation_id, &selection, operation_type)
        })
        .await
}

#[tauri::command]
pub async fn prompt_native_status(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    operation_id: Uuid,
) -> Result<crate::domain::operation::OperationStatusResponse, CommandError> {
    crate::commands::snapshot::require_snapshot_window(&window)?;
    if operation_id.get_version_num() != 4 {
        return Err(CommandError::invalid("初始导入操作 ID 无效"));
    }
    state
        .execute(move |context| context.database.prompt_native_status(operation_id))
        .await
}

#[tauri::command]
pub async fn prompt_native_preview(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    selection: crate::domain::prompt_sync::PromptSyncSelection,
) -> Result<crate::domain::prompt_sync::PromptNativePreview, CommandError> {
    crate::commands::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            crate::application::prompt_native_import_service::PromptNativeImportService::preview(
                &context.database,
                &context.paths,
                context.credential_store.as_ref(),
                selection,
            )
        })
        .await
}

#[tauri::command]
pub async fn prompt_native_import(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: crate::domain::prompt_sync::PromptSyncRequest,
) -> Result<OperationAccepted, CommandError> {
    crate::commands::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            crate::application::prompt_native_import_service::PromptNativeImportService::execute(
                &context.database,
                &context.paths,
                context.credential_store.as_ref(),
                request,
            )
        })
        .await
}

#[tauri::command]
pub async fn prompt_source_preview(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    selection: crate::domain::prompt_sync::PromptSyncSelection,
) -> Result<crate::domain::prompt_sync::PromptSourcePreview, CommandError> {
    crate::commands::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            crate::application::prompt_source_service::PromptSourceService::preview(
                &context.database,
                &context.paths,
                context.credential_store.as_ref(),
                selection,
            )
        })
        .await
}

#[tauri::command]
pub async fn prompt_source_reimport(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: crate::domain::prompt_sync::PromptSyncRequest,
) -> Result<crate::domain::prompt_sync::PromptSourceResult, CommandError> {
    crate::commands::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            crate::application::prompt_source_service::PromptSourceService::execute(
                &context.database,
                &context.paths,
                context.credential_store.as_ref(),
                request,
            )
        })
        .await
}

#[tauri::command]
pub async fn prompt_tool_sync_preview(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    selection: crate::domain::prompt_sync::PromptSyncSelection,
) -> Result<crate::domain::prompt_sync::PromptSyncPreview, CommandError> {
    crate::commands::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            crate::application::prompt_sync_service::PromptSyncService::preview(
                &context.database,
                &context.paths,
                context.credential_store.as_ref(),
                selection,
            )
        })
        .await
}
#[tauri::command]
pub async fn prompt_tool_sync_execute(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: crate::domain::prompt_sync::PromptSyncRequest,
) -> Result<OperationAccepted, CommandError> {
    crate::commands::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            crate::application::prompt_sync_service::PromptSyncService::execute(
                &context.database,
                &context.paths,
                context.credential_store.as_ref(),
                request,
            )
        })
        .await
}

#[tauri::command]
pub async fn prompt_list(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: PromptListRequest,
) -> Result<Page<PromptView>, CommandError> {
    crate::commands::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| PromptService::list(&context.database, &request))
        .await
}
#[tauri::command]
pub async fn prompt_snapshot_export(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
) -> Result<PromptExport, CommandError> {
    crate::commands::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            PromptService::export(&context.database, context.credential_store.as_ref())
        })
        .await
}
#[tauri::command]
pub async fn prompt_snapshot_import(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: PromptImportRequest,
) -> Result<PromptImportResult, CommandError> {
    crate::commands::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            PromptService::import(
                &context.database,
                context.credential_store.as_ref(),
                &request,
            )
        })
        .await
}
#[tauri::command]
pub async fn prompt_get(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    prompt_id: Uuid,
) -> Result<PromptView, CommandError> {
    crate::commands::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| PromptService::get(&context.database, prompt_id))
        .await
}
#[tauri::command]
pub async fn prompt_save(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: PromptWriteRequest,
) -> Result<PromptView, CommandError> {
    crate::commands::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            PromptService::save(
                &context.database,
                context.credential_store.as_ref(),
                &request,
            )
        })
        .await
}

#[tauri::command]
pub async fn prompt_set_enabled(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: PromptSetEnabledRequest,
) -> Result<PromptView, CommandError> {
    crate::commands::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            PromptService::set_enabled(
                &context.database,
                context.credential_store.as_ref(),
                &request,
            )
        })
        .await
}
#[tauri::command]
pub async fn prompt_set_bindings_enabled(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: PromptSetBindingsEnabledRequest,
) -> Result<PromptView, CommandError> {
    crate::commands::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            PromptService::set_bindings_enabled(
                &context.database,
                context.credential_store.as_ref(),
                &request,
            )
        })
        .await
}
#[tauri::command]
pub async fn prompt_delete(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    operation_id: Uuid,
    prompt_id: Uuid,
    expected_revision: u64,
    confirm: bool,
) -> Result<(), CommandError> {
    crate::commands::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            PromptService::delete(
                &context.database,
                operation_id,
                prompt_id,
                expected_revision,
                confirm,
            )
        })
        .await
}
#[tauri::command]
pub fn prompt_sync(
    _state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    _prompt_id: Uuid,
    _tool_id: ToolId,
    _confirm: bool,
) -> Result<OperationAccepted, CommandError> {
    crate::commands::snapshot::require_snapshot_window(&window)?;
    Err(CommandError::new(
        ErrorCode::UnsupportedVersion,
        "此入口缺少完整目标预览摘要，请从 Prompt 工具同步预览后确认发布",
    ))
}
