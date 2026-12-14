use crate::{
    AppState,
    application::hermes_service::HermesService,
    domain::{
        CommandError,
        hermes::{HermesMemoryView, HermesMemoryWriteRequest, HermesMemoryWriteResult},
    },
};
use tauri::State;

#[tauri::command]
pub async fn hermes_memory_status(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    operation_id: uuid::Uuid,
) -> Result<crate::domain::hermes::HermesMemoryWriteStatus, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| HermesService::write_status(&context.database, operation_id))
        .await
}

#[tauri::command]
pub async fn hermes_memory_read(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
) -> Result<HermesMemoryView, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(|context| {
            HermesService::read_memory(&context.database, context.credential_store.as_ref())
        })
        .await
}

#[tauri::command]
pub async fn hermes_memory_write(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: HermesMemoryWriteRequest,
) -> Result<HermesMemoryWriteResult, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    state
        .execute(move |context| {
            HermesService::write_memory(
                &context.database,
                &context.paths,
                context.credential_store.as_ref(),
                request,
            )
        })
        .await
}
