use crate::{
    AppState,
    application::sync_target_service::SyncTargetService,
    domain::{CommandError, credential::CredentialRecoveryView, sync_target::*},
};
use tauri::{State, WebviewWindow};
use uuid::Uuid;

#[tauri::command]
pub async fn sync_target_s3_probe(
    state: State<'_, AppState>,
    window: WebviewWindow,
    request: crate::domain::s3_probe::S3ProbeRequest,
) -> Result<crate::domain::s3_probe::S3ProbeOutcome, CommandError> {
    use crate::application::s3_probe_service::{S3ProbePrepared, S3ProbeService};
    require_main(&window)?;
    let context = state.context()?;
    let _permit = context.s3_transport.try_probe_slot()?;
    let prepare_request = request.clone();
    let prepared = state
        .execute(move |context| {
            S3ProbeService::prepare(
                &context.database,
                context.credential_store.as_ref(),
                &prepare_request,
            )
        })
        .await?;
    match prepared {
        S3ProbePrepared::Replay(outcome) => Ok(outcome),
        S3ProbePrepared::Ready(connection) => {
            S3ProbeService::run(
                context.database.clone(),
                context.credential_store.clone(),
                context.s3_transport.clone(),
                request,
                connection,
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn sync_target_probe(
    state: State<'_, AppState>,
    window: WebviewWindow,
    request: crate::domain::webdav_probe::WebdavProbeRequest,
) -> Result<crate::domain::webdav_probe::WebdavProbeOutcome, CommandError> {
    use crate::application::webdav_probe_service::{WebdavProbePrepared, WebdavProbeService};
    require_main(&window)?;
    let context = state.context()?;
    let _permit = context.webdav_transport.try_probe_slot()?;
    let prepare_request = request.clone();
    let prepared = state
        .execute(move |context| {
            WebdavProbeService::prepare(
                &context.database,
                context.credential_store.as_ref(),
                &prepare_request,
            )
        })
        .await?;
    match prepared {
        WebdavProbePrepared::Replay(outcome) => Ok(outcome),
        WebdavProbePrepared::Ready(connection) => {
            WebdavProbeService::run(
                context.database.clone(),
                context.webdav_transport.clone(),
                request,
                connection,
            )
            .await
        }
    }
}

fn require_main(window: &WebviewWindow) -> Result<(), CommandError> {
    if window.label() != "main" {
        return Err(CommandError::invalid("同步目标与凭据操作仅允许来自主窗口"));
    }
    Ok(())
}

#[tauri::command]
pub async fn sync_target_list(
    state: State<'_, AppState>,
    window: WebviewWindow,
) -> Result<Vec<SyncTargetView>, CommandError> {
    require_main(&window)?;
    state
        .execute(|context| SyncTargetService::list(&context.database))
        .await
}

#[tauri::command]
pub async fn sync_target_save(
    state: State<'_, AppState>,
    window: WebviewWindow,
    request: SyncTargetWriteRequest,
) -> Result<SyncTargetView, CommandError> {
    require_main(&window)?;
    state
        .execute(move |context| SyncTargetService::save(&context.database, &request))
        .await
}

#[tauri::command]
pub async fn sync_target_delete(
    state: State<'_, AppState>,
    window: WebviewWindow,
    request: SyncTargetDeleteRequest,
) -> Result<SyncCredentialUpdateView, CommandError> {
    require_main(&window)?;
    state
        .execute(move |context| {
            SyncTargetService::delete(
                &context.database,
                context.credential_store.as_ref(),
                &request,
            )
        })
        .await
}

#[tauri::command]
pub fn sync_credential_input_prepare(
    state: State<'_, AppState>,
    window: WebviewWindow,
    request: SyncCredentialInputRequest,
) -> Result<Uuid, CommandError> {
    require_main(&window)?;
    state.credential_inputs.prepare_sync(request)
}

#[tauri::command]
pub async fn sync_credential_status(
    state: State<'_, AppState>,
    window: WebviewWindow,
    target_id: Uuid,
) -> Result<SyncCredentialStatusView, CommandError> {
    require_main(&window)?;
    state
        .execute(move |context| {
            SyncTargetService::status(
                &context.database,
                context.credential_store.as_ref(),
                target_id,
            )
        })
        .await
}

#[tauri::command]
pub async fn sync_credential_update(
    state: State<'_, AppState>,
    window: WebviewWindow,
    request: SyncCredentialUpdateRequest,
) -> Result<SyncCredentialUpdateView, CommandError> {
    require_main(&window)?;
    let input_store = state.credential_inputs.clone();
    state
        .execute(move |context| {
            SyncTargetService::update_credential(
                &context.database,
                context.credential_store.as_ref(),
                &input_store,
                request,
            )
        })
        .await
}

#[tauri::command]
pub async fn sync_credential_recover(
    state: State<'_, AppState>,
    window: WebviewWindow,
    confirm: bool,
) -> Result<CredentialRecoveryView, CommandError> {
    require_main(&window)?;
    if !confirm {
        return Err(CommandError::invalid("恢复需要明确确认"));
    }
    state
        .execute(|context| {
            SyncTargetService::recover(&context.database, context.credential_store.as_ref())
        })
        .await
}
