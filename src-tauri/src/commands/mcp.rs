use crate::domain::mcp::native::*;
use crate::{
    AppState,
    application::{mcp_credential_service::McpCredentialService, mcp_service::McpService},
    domain::{credential::CredentialRecoveryView, mcp::*, *},
};
use tauri::ipc::{InvokeBody, Request};
use tauri::{State, WebviewWindow};
use uuid::Uuid;

#[tauri::command]
pub async fn mcp_tool_operation_status(
    state: State<'_, AppState>,
    window: WebviewWindow,
    operation_id: Uuid,
    tool_id: ToolId,
    mcp_id: Option<Uuid>,
) -> Result<crate::domain::operation::OperationStatusResponse, CommandError> {
    require_main_window(&window)?;
    state
        .execute(move |context| {
            crate::application::mcp_tool_sync_service::McpToolSyncService::operation_status(
                &context.database,
                operation_id,
                &tool_id,
                mcp_id,
            )
        })
        .await
}

#[tauri::command]
pub async fn mcp_tool_batch_preview(
    state: State<'_, AppState>,
    window: WebviewWindow,
    selection: crate::domain::mcp::tool_sync::McpToolBatchSelection,
) -> Result<crate::domain::mcp::tool_sync::McpToolBatchPreview, CommandError> {
    require_main_window(&window)?;
    state
        .execute(move |context| {
            crate::application::mcp_tool_sync_service::McpToolSyncService::batch_preview(
                &context.database,
                &context.paths,
                context.credential_store.as_ref(),
                selection,
            )
        })
        .await
}

#[tauri::command]
pub async fn mcp_tool_batch_execute(
    state: State<'_, AppState>,
    window: WebviewWindow,
    request: crate::domain::mcp::tool_sync::McpToolBatchRequest,
) -> Result<OperationAccepted, CommandError> {
    require_main_window(&window)?;
    state
        .execute(move |context| {
            crate::application::mcp_tool_sync_service::McpToolSyncService::batch_execute(
                &context.database,
                &context.paths,
                context.credential_store.as_ref(),
                request,
            )
        })
        .await
}

#[tauri::command]
pub async fn mcp_tool_sync_preview(
    state: State<'_, AppState>,
    window: WebviewWindow,
    selection: crate::domain::mcp::tool_sync::McpToolSyncSelection,
) -> Result<crate::domain::mcp::tool_sync::McpToolSyncPreview, CommandError> {
    require_main_window(&window)?;
    state
        .execute(move |context| {
            crate::application::mcp_tool_sync_service::McpToolSyncService::preview(
                &context.database,
                &context.paths,
                context.credential_store.as_ref(),
                selection,
            )
        })
        .await
}

#[tauri::command]
pub async fn mcp_tool_sync_execute(
    state: State<'_, AppState>,
    window: WebviewWindow,
    request: crate::domain::mcp::tool_sync::McpToolSyncRequest,
) -> Result<OperationAccepted, CommandError> {
    require_main_window(&window)?;
    state
        .execute(move |context| {
            crate::application::mcp_tool_sync_service::McpToolSyncService::execute(
                &context.database,
                &context.paths,
                context.credential_store.as_ref(),
                request,
            )
        })
        .await
}

#[tauri::command]
pub async fn mcp_native_import_preview(
    state: State<'_, AppState>,
    window: WebviewWindow,
    request: Request<'_>,
) -> Result<NativeMcpPreview, CommandError> {
    require_main_window(&window)?;
    let payload = match request.body() {
        InvokeBody::Raw(bytes) if bytes.len() <= 2 * 1024 * 1024 => {
            crate::platform::credential::SecretValue::new(bytes.clone())
        }
        InvokeBody::Raw(_) => {
            return Err(CommandError::new(
                ErrorCode::BodyTooLarge,
                "原生MCP输入最多2MiB",
            ));
        }
        InvokeBody::Json(_) => return Err(CommandError::invalid("原生MCP导入只接受二进制正文")),
    };
    state
        .execute(move |context| {
            context.native_mcp_importer.preview(
                &context.database,
                context.credential_store.as_ref(),
                payload.bytes(),
            )
        })
        .await
}

#[tauri::command]
pub async fn mcp_codex_import_preview(
    state: State<'_, AppState>,
    window: WebviewWindow,
    request: Request<'_>,
) -> Result<NativeMcpPreview, CommandError> {
    require_main_window(&window)?;
    let payload = match request.body() {
        InvokeBody::Raw(bytes) if bytes.len() <= 2 * 1024 * 1024 => {
            crate::platform::credential::SecretValue::new(bytes.clone())
        }
        InvokeBody::Raw(_) => {
            return Err(CommandError::new(
                ErrorCode::BodyTooLarge,
                "原生MCP输入最多2MiB",
            ));
        }
        InvokeBody::Json(_) => return Err(CommandError::invalid("原生MCP导入只接受二进制正文")),
    };
    state
        .execute(move |context| {
            context.native_mcp_importer.preview_codex(
                &context.database,
                context.credential_store.as_ref(),
                payload.bytes(),
            )
        })
        .await
}

#[tauri::command]
pub async fn mcp_native_discover_preview(
    state: State<'_, AppState>,
    window: WebviewWindow,
    tool_id: ToolId,
) -> Result<NativeMcpDiscoveryPreview, CommandError> {
    require_main_window(&window)?;
    state
        .execute(move |context| {
            context.native_mcp_importer.discover(
                &context.database,
                &context.paths,
                context.credential_store.as_ref(),
                tool_id,
            )
        })
        .await
}

#[tauri::command]
pub async fn mcp_native_import_execute(
    state: State<'_, AppState>,
    window: WebviewWindow,
    request: NativeMcpImportRequest,
) -> Result<NativeMcpImportResult, CommandError> {
    require_main_window(&window)?;
    state
        .execute(move |context| {
            context.native_mcp_importer.execute(
                &context.database,
                context.credential_store.as_ref(),
                &request,
            )
        })
        .await
}

#[tauri::command]
pub async fn mcp_native_import_discard(
    state: State<'_, AppState>,
    window: WebviewWindow,
    preview_id: Uuid,
) -> Result<(), CommandError> {
    require_main_window(&window)?;
    state
        .execute(move |context| context.native_mcp_importer.discard(preview_id))
        .await
}

#[tauri::command]
pub async fn mcp_native_import_recover(
    state: State<'_, AppState>,
    window: WebviewWindow,
    operation_id: Uuid,
    confirm: bool,
) -> Result<usize, CommandError> {
    require_main_window(&window)?;
    if operation_id.get_version_num() != 4 || !confirm {
        return Err(CommandError::invalid("导入恢复需要原UUID v4和明确确认"));
    }
    state
        .execute(move |context| {
            crate::application::mcp_native_import_service::NativeMcpImporter::recover(
                &context.database,
                context.credential_store.as_ref(),
                Some(operation_id),
            )
        })
        .await
}

#[tauri::command]
pub async fn mcp_native_import_pending(
    state: State<'_, AppState>,
    window: WebviewWindow,
) -> Result<Vec<crate::domain::operation::OperationStatusResponse>, CommandError> {
    require_main_window(&window)?;
    state
        .execute(move |context| {
            context
                .database
                .pending_native_mcp_imports()?
                .into_iter()
                .map(|plan| context.database.operation_status(plan.operation_id))
                .collect()
        })
        .await
}

#[tauri::command]
pub async fn mcp_list(
    state: State<'_, AppState>,
    window: WebviewWindow,
    request: McpListRequest,
) -> Result<Page<McpView>, CommandError> {
    require_main_window(&window)?;
    state
        .execute(move |context| McpService::list(&context.database, &request))
        .await
}

#[tauri::command]
pub async fn mcp_get(
    state: State<'_, AppState>,
    window: WebviewWindow,
    mcp_id: Uuid,
) -> Result<McpView, CommandError> {
    require_main_window(&window)?;
    state
        .execute(move |context| McpService::get(&context.database, mcp_id))
        .await
}

#[tauri::command]
pub async fn mcp_snapshot_export(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
) -> Result<McpExport, CommandError> {
    crate::commands::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            McpService::export(&context.database, context.credential_store.as_ref())
        })
        .await
}

#[tauri::command]
pub async fn mcp_snapshot_import(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: McpImportRequest,
) -> Result<McpImportResult, CommandError> {
    crate::commands::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            McpService::import(
                &context.database,
                context.credential_store.as_ref(),
                &request,
            )
        })
        .await
}

#[tauri::command]
pub async fn mcp_save(
    state: State<'_, AppState>,
    window: WebviewWindow,
    request: McpWriteRequest,
) -> Result<McpView, CommandError> {
    require_main_window(&window)?;
    state
        .execute(move |context| {
            McpService::save(
                &context.database,
                context.credential_store.as_ref(),
                &request,
            )
        })
        .await
}

#[tauri::command]
pub async fn mcp_set_enabled(
    state: State<'_, AppState>,
    window: WebviewWindow,
    request: McpSetEnabledRequest,
) -> Result<McpView, CommandError> {
    require_main_window(&window)?;
    state
        .execute(move |context| McpService::set_enabled(&context.database, &request))
        .await
}

#[tauri::command]
pub async fn mcp_set_bindings_enabled(
    state: State<'_, AppState>,
    window: WebviewWindow,
    request: McpSetBindingsEnabledRequest,
) -> Result<McpView, CommandError> {
    require_main_window(&window)?;
    state
        .execute(move |context| McpService::set_bindings_enabled(&context.database, &request))
        .await
}

#[tauri::command]
pub async fn mcp_delete(
    state: State<'_, AppState>,
    window: WebviewWindow,
    operation_id: Uuid,
    mcp_id: Uuid,
    expected_revision: u64,
    confirm: bool,
) -> Result<(), CommandError> {
    require_main_window(&window)?;
    state
        .execute(move |context| {
            McpCredentialService::delete(
                context.database.as_ref(),
                context.credential_store.as_ref(),
                operation_id,
                mcp_id,
                expected_revision,
                confirm,
            )
        })
        .await
}

fn require_main_window(window: &WebviewWindow) -> Result<(), CommandError> {
    if window.label() != "main" {
        return Err(CommandError::invalid("凭据操作仅允许来自主窗口"));
    }
    Ok(())
}

#[tauri::command]
pub fn mcp_credential_input_prepare(
    state: State<'_, AppState>,
    window: WebviewWindow,
    request: McpCredentialInputRequest,
) -> Result<Uuid, CommandError> {
    require_main_window(&window)?;
    state.credential_inputs.prepare_mcp(request)
}

#[tauri::command]
pub async fn mcp_credential_update(
    state: State<'_, AppState>,
    window: WebviewWindow,
    request: McpCredentialUpdateRequest,
) -> Result<McpCredentialUpdateView, CommandError> {
    require_main_window(&window)?;
    let input_store = state.credential_inputs.clone();
    state
        .execute(move |context| {
            McpCredentialService::update(
                &context.database,
                context.credential_store.as_ref(),
                &input_store,
                request,
            )
        })
        .await
}

#[tauri::command]
pub async fn mcp_credential_status(
    state: State<'_, AppState>,
    window: WebviewWindow,
    mcp_id: Uuid,
) -> Result<McpCredentialStatusView, CommandError> {
    require_main_window(&window)?;
    state
        .execute(move |context| {
            McpCredentialService::status(
                &context.database,
                context.credential_store.as_ref(),
                mcp_id,
            )
        })
        .await
}

#[tauri::command]
pub async fn mcp_credential_recover(
    state: State<'_, AppState>,
    window: WebviewWindow,
    confirm: bool,
) -> Result<CredentialRecoveryView, CommandError> {
    require_main_window(&window)?;
    if !confirm {
        return Err(CommandError::invalid("恢复需要明确确认"));
    }
    state
        .execute(move |context| {
            McpCredentialService::recover(&context.database, context.credential_store.as_ref())
        })
        .await
}

#[tauri::command]
pub fn mcp_import(
    _state: State<'_, AppState>,
    window: WebviewWindow,
    _request: McpWriteRequest,
) -> Result<McpView, CommandError> {
    require_main_window(&window)?;
    Err(CommandError::new(
        ErrorCode::UnsupportedVersion,
        "工具原生 MCP 路径尚未核实，当前只能使用已验证的 MCP 数据结构保存",
    ))
}

#[tauri::command]
pub fn mcp_sync(
    _state: State<'_, AppState>,
    window: WebviewWindow,
    request: McpSyncRequest,
) -> Result<OperationAccepted, CommandError> {
    require_main_window(&window)?;
    validate_operation_id(
        request.operation_id,
        request.expected_revision,
        request.confirm,
    )?;
    if request.mcp_id.is_nil() {
        return Err(CommandError::invalid("MCP ID 无效"));
    }
    Err(CommandError::new(
        ErrorCode::UnsupportedVersion,
        "旧同步请求缺少配置预览和来源版本，请使用 MCP 工具同步预览流程",
    ))
}
