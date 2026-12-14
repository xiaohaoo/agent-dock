use crate::{
    AppState,
    application::credential_service::CredentialService,
    domain::{CommandError, credential::*},
};
use tauri::{
    State, WebviewWindow,
    ipc::{InvokeBody, Request},
};
use uuid::Uuid;

fn require_main_window(window: &WebviewWindow) -> Result<(), CommandError> {
    if window.label() != "main" {
        return Err(CommandError::invalid("凭据操作仅允许来自主窗口"));
    }
    Ok(())
}

#[tauri::command]
pub fn credential_input_prepare(
    state: State<'_, AppState>,
    window: WebviewWindow,
    request: CredentialInputRequest,
) -> Result<Uuid, CommandError> {
    require_main_window(&window)?;
    state.credential_inputs.prepare(request)
}

#[tauri::command]
pub fn credential_input_upload(
    state: State<'_, AppState>,
    window: WebviewWindow,
    request: Request<'_>,
) -> Result<(), CommandError> {
    require_main_window(&window)?;
    let handle = request
        .headers()
        .get("x-agent-dock-input")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| Uuid::parse_str(value).ok())
        .ok_or_else(|| CommandError::invalid("缺少有效的凭据输入句柄"))?;
    match request.body() {
        InvokeBody::Raw(byte_array) => state.credential_inputs.upload(handle, byte_array),
        InvokeBody::Json(_) => Err(CommandError::invalid("凭据上传只接受二进制正文")),
    }
}

#[tauri::command]
pub fn credential_input_cancel(
    state: State<'_, AppState>,
    window: WebviewWindow,
    input_handle: Uuid,
) -> Result<(), CommandError> {
    require_main_window(&window)?;
    state.credential_inputs.cancel(input_handle)
}

#[tauri::command]
pub async fn credential_update(
    state: State<'_, AppState>,
    window: WebviewWindow,
    request: CredentialUpdateRequest,
) -> Result<CredentialUpdateView, CommandError> {
    require_main_window(&window)?;
    let input_store = state.credential_inputs.clone();
    state
        .execute(move |context| {
            CredentialService::update(
                &context.database,
                context.credential_store.as_ref(),
                &input_store,
                request,
            )
        })
        .await
}

#[tauri::command]
pub async fn credential_status(
    state: State<'_, AppState>,
    window: WebviewWindow,
    provider_id: Uuid,
) -> Result<CredentialProviderStatusView, CommandError> {
    require_main_window(&window)?;
    state
        .execute(move |context| {
            CredentialService::status(
                &context.database,
                context.credential_store.as_ref(),
                provider_id,
            )
        })
        .await
}

#[tauri::command]
pub async fn credential_recover(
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
            CredentialService::recover(&context.database, context.credential_store.as_ref())
        })
        .await
}
