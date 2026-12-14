use crate::{
    AppState,
    domain::{CommandError, ErrorCode, account::*},
};
use tauri::State;

#[tauri::command]
pub fn account_authenticate(
    _state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: AccountAuthenticateRequest,
) -> Result<AccountOperationResult, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    request.validate()?;
    Err(CommandError::new(
        ErrorCode::UnsupportedVersion,
        "账号认证协议和 Provider 数据源尚未核实",
    ))
}

#[tauri::command]
pub fn account_refresh(
    _state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    request: AccountRefreshRequest,
) -> Result<AccountOperationResult, CommandError> {
    super::snapshot::require_snapshot_window(&window)?;
    request.validate()?;
    Err(CommandError::new(
        ErrorCode::UnsupportedVersion,
        "账号刷新协议和 Provider 数据源尚未核实",
    ))
}
