use crate::{
    AppState,
    application::{pricing_service::PricingService, usage_service::UsageService},
    domain::{CommandError, pricing::*, usage::*},
};
use tauri::State;
use uuid::Uuid;

#[tauri::command]
pub async fn pricing_import_preview_status(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    operation_id: Uuid,
) -> Result<crate::domain::pricing_import::PriceImportPreviewTaskView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            PricingService::import_preview_status(&context.database, operation_id)
        })
        .await
}

#[tauri::command]
pub async fn pricing_import_status(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    operation_id: Uuid,
) -> Result<crate::domain::pricing_import::PriceImportTaskView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| PricingService::import_status(&context.database, operation_id))
        .await
}

#[tauri::command]
pub async fn pricing_import_source(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    query: PricingQuery,
) -> Result<Option<crate::domain::pricing_import::PriceImportSourceView>, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| PricingService::import_source(&context.database, &query))
        .await
}

#[tauri::command]
pub async fn pricing_import_preview(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    operation_id: Uuid,
) -> Result<crate::domain::pricing_import::PriceImportPreview, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    if let Some(preview) = state
        .execute(move |context| {
            PricingService::replay_import_preview(&context.database, operation_id)
        })
        .await?
    {
        return Ok(preview);
    }
    let context = state.context()?;
    let byte_array = context.pricing_importer.download(operation_id).await?;
    state
        .execute(move |context| {
            PricingService::prepare_import_preview(&context.database, operation_id, &byte_array)
        })
        .await
}

#[tauri::command]
pub fn pricing_import_cancel(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    operation_id: Uuid,
) -> Result<bool, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    crate::domain::validate_operation_id(operation_id, 0, true)?;
    state.context()?.pricing_importer.cancel(operation_id)
}

#[tauri::command]
pub async fn pricing_import_apply(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: crate::domain::pricing_import::PriceImportRequest,
) -> Result<crate::domain::pricing_import::PriceImportResult, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| PricingService::apply_import(&context.database, &request))
        .await
}
#[tauri::command]
pub async fn usage_summary(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    query: UsageQuery,
) -> Result<UsageSummaryView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| UsageService::summary(&context.database, &query))
        .await
}
#[tauri::command]
pub async fn usage_details(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    query: UsageQuery,
) -> Result<RequestLogPage, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| UsageService::details(&context.database, &query))
        .await
}
#[tauri::command]
pub async fn usage_trend(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    query: UsageQuery,
) -> Result<Vec<UsageTrendPoint>, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| UsageService::trend(&context.database, &query))
        .await
}
#[tauri::command]
pub async fn usage_request_detail(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    attempt_id: Uuid,
) -> Result<UsageRequestDetailView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| UsageService::request_detail(&context.database, attempt_id))
        .await
}
#[tauri::command]
pub async fn pricing_get(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    query: PricingQuery,
) -> Result<PricingView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| PricingService::get(&context.database, &query))
        .await
}
#[tauri::command]
pub async fn pricing_update(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    operation_id: Uuid,
    patch: PricingPatch,
) -> Result<PricingView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| PricingService::save(&context.database, operation_id, &patch))
        .await
}

#[tauri::command]
pub async fn pricing_update_status(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    operation_id: Uuid,
) -> Result<crate::domain::pricing::PricingUpdateTaskView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| PricingService::update_status(&context.database, operation_id))
        .await
}
