use crate::{AppState, application::provider_service::ProviderService, domain::*};
use tauri::State;
use uuid::Uuid;

#[tauri::command]
pub async fn provider_qualification_get(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    provider_id: Uuid,
) -> Result<crate::domain::provider_qualification::ProviderQualificationView, CommandError> {
    crate::commands::snapshot::require_snapshot_window(&window)?;
    state.execute(move |context| crate::application::provider_qualification_service::ProviderQualificationService::read(&context.database, provider_id)).await
}

#[tauri::command]
pub async fn provider_qualification_change(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: crate::domain::provider_qualification::ProviderQualificationRequest,
) -> Result<crate::domain::provider_qualification::ProviderQualificationView, CommandError> {
    crate::commands::snapshot::require_snapshot_window(&window)?;
    state.execute(move |context| crate::application::provider_qualification_service::ProviderQualificationService::change(&context.database, &request)).await
}

#[tauri::command]
pub async fn provider_protocol_probe(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: crate::domain::provider_probe::ProviderProbeRequest,
) -> Result<OperationAccepted, CommandError> {
    crate::commands::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            crate::application::provider_probe_service::ProviderProbeService::start(
                context.database.clone(),
                context.credential_store.clone(),
                request,
            )
        })
        .await
}

#[tauri::command]
pub async fn provider_protocol_probe_result(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    operation_id: Uuid,
) -> Result<Option<crate::domain::provider_probe::ProviderProbeOutcome>, CommandError> {
    crate::commands::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| context.database.provider_probe_result(operation_id))
        .await
}

#[tauri::command]
pub async fn provider_preset_list(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    query: Option<String>,
) -> Result<Vec<crate::domain::preset::ProviderPresetView>, CommandError> {
    crate::commands::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |_| ProviderService::presets(query.as_deref()))
        .await
}

#[tauri::command]
pub async fn provider_preset_apply(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: crate::domain::preset::ProviderPresetApplyRequest,
) -> Result<ProviderView, CommandError> {
    crate::commands::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| ProviderService::apply_preset(&context.database, &request))
        .await
}

#[tauri::command]
pub async fn provider_preset_update_preview(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    provider_id: Uuid,
) -> Result<Option<crate::domain::preset::ProviderPresetUpdatePreview>, CommandError> {
    crate::commands::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            ProviderService::preset_update_preview(&context.database, provider_id)
        })
        .await
}

#[tauri::command]
pub async fn provider_preset_update(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: crate::domain::preset::ProviderPresetUpdateRequest,
) -> Result<ProviderView, CommandError> {
    crate::commands::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| ProviderService::update_preset(&context.database, &request))
        .await
}

#[tauri::command]
pub async fn provider_list(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    query: Option<String>,
    cursor: Option<String>,
    limit: u32,
) -> Result<Page<ProviderView>, CommandError> {
    crate::commands::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            ProviderService::list(
                &context.database,
                query.as_deref(),
                cursor.as_deref(),
                limit,
            )
        })
        .await
}

#[tauri::command]
pub async fn provider_export(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
) -> Result<ProviderExport, CommandError> {
    crate::commands::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            ProviderService::export(&context.database, context.credential_store.as_ref())
        })
        .await
}

#[tauri::command]
pub async fn provider_import(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: ProviderImportRequest,
) -> Result<ProviderImportResult, CommandError> {
    crate::commands::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| ProviderService::import(&context.database, &request))
        .await
}

#[tauri::command]
pub async fn provider_create(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: ProviderWriteRequest,
) -> Result<ProviderView, CommandError> {
    crate::commands::snapshot::require_snapshot_window(&window)?;
    if request.provider_id.is_some() {
        return Err(CommandError::invalid("新增操作不能携带现有 Provider ID"));
    }
    state
        .execute(move |context| ProviderService::save(&context.database, &request))
        .await
}

#[tauri::command]
pub async fn provider_update(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: ProviderWriteRequest,
) -> Result<ProviderView, CommandError> {
    crate::commands::snapshot::require_snapshot_window(&window)?;
    if request.provider_id.is_none() {
        return Err(CommandError::invalid("编辑操作必须携带 Provider ID"));
    }
    state
        .execute(move |context| ProviderService::save(&context.database, &request))
        .await
}

#[tauri::command]
pub async fn provider_delete(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: ProviderDeleteRequest,
) -> Result<(), CommandError> {
    crate::commands::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            ProviderService::delete(
                &context.database,
                context.credential_store.as_ref(),
                &request,
            )
        })
        .await
}

#[tauri::command]
pub async fn provider_get(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    provider_id: Uuid,
) -> Result<ProviderView, CommandError> {
    crate::commands::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| ProviderService::get(&context.database, provider_id))
        .await
}

#[tauri::command]
pub async fn provider_reorder(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: ProviderReorderRequest,
) -> Result<Vec<ProviderView>, CommandError> {
    crate::commands::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| ProviderService::reorder(&context.database, &request))
        .await
}

#[tauri::command]
pub async fn provider_switch(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    provider_id: Uuid,
    tool_id: String,
    confirm: bool,
) -> Result<OperationAccepted, CommandError> {
    crate::commands::snapshot::require_snapshot_window(&window)?;
    if !confirm || tool_id.trim().is_empty() {
        return Err(CommandError::invalid("切换需要工具和明确确认"));
    }
    let tool_id: ToolId = serde_json::from_value(serde_json::Value::String(tool_id))
        .map_err(|_| CommandError::invalid("工具标识无效"))?;
    state
        .execute(move |context| {
            let binding = context.database.tool_binding(&tool_id)?;
            let request = ConfigWriteRequest {
                operation_id: Uuid::new_v4(),
                tool_id,
                expected_revision: binding.revision,
                expected_file_hashes: Vec::new(),
                intent: ConfigIntent::SetProvider { provider_id },
                confirm: true,
            };
            crate::application::tool_service::ToolService::switch_routing_provider(
                &context.database,
                &request,
            )
        })
        .await
}

#[tauri::command]
pub fn provider_import_live(
    _state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    _request: serde_json::Value,
) -> Result<OperationAccepted, CommandError> {
    crate::commands::snapshot::require_snapshot_window(&window)?;
    Err(CommandError {
        code: ErrorCode::UnsupportedVersion,
        message: "工具契约尚未核实，当前仅支持路径与哈希发现".into(),
        retryable: false,
        operation_id: None,
        details: serde_json::json!({}),
    })
}

#[tauri::command]
pub async fn provider_test_connection(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: ConnectionTestRequest,
) -> Result<ConnectionTestResult, CommandError> {
    crate::commands::snapshot::require_snapshot_window(&window)?;
    let context = state.context()?;
    ProviderService::test_connection(
        &context.database,
        context.credential_store.as_ref(),
        &request,
    )
    .await
}

#[tauri::command]
pub async fn operation_status(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    operation_id: Uuid,
) -> Result<crate::domain::operation::OperationStatusResponse, CommandError> {
    crate::commands::snapshot::require_snapshot_window(&window)?;
    state
        .execute_control(move |context| {
            crate::application::operation_service::OperationService::status(
                &context.database,
                operation_id,
            )
        })
        .await
}
