use crate::{
    domain::{
        CommandError, ErrorCode,
        sync_target::{SyncTargetConfig, WebdavAuth},
        webdav_probe::*,
    },
    platform::credential::CredentialStore,
    repository::Database,
    sync::webdav::{WebdavConnection, WebdavTransport},
};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;

pub(crate) enum WebdavProbePrepared {
    Replay(WebdavProbeOutcome),
    Ready(WebdavConnection),
}
pub struct WebdavProbeService;
impl WebdavProbeService {
    pub(crate) fn prepare(
        database: &Database,
        store: &dyn CredentialStore,
        request: &WebdavProbeRequest,
    ) -> Result<WebdavProbePrepared, CommandError> {
        request.validate()?;
        // 检查与删除请求的字段形状相同，必须把动作纳入幂等哈希，避免跨命令重放。
        let hash = Database::credential_request_hash(
            &serde_json::json!({"action":"webdav_probe","request":request}),
        )?;
        let _guard = database
            .credential_write_lock
            .lock()
            .map_err(|_| CommandError::internal("凭据操作锁不可用"))?;
        if let Some(outcome) = database.credential_replay(request.operation_id, &hash)? {
            return Ok(WebdavProbePrepared::Replay(outcome));
        }
        let connection = prepare_connection(
            database,
            store,
            request.target_id,
            request.expected_revision,
        )?;
        // 登记完成前一直持有凭据锁；此后进行中操作会阻止目标修改和凭据删除。
        database.webdav_probe_prepare(request, &hash)?;
        Ok(WebdavProbePrepared::Ready(connection))
    }

    pub(crate) async fn run(
        database: Arc<Database>,
        transport: Arc<WebdavTransport>,
        request: WebdavProbeRequest,
        connection: WebdavConnection,
    ) -> Result<WebdavProbeOutcome, CommandError> {
        let started = Instant::now();
        let start_database = database.clone();
        let operation_id = request.operation_id;
        let is_cancelled = tauri::async_runtime::spawn_blocking(move || {
            start_database.webdav_probe_start(operation_id)
        })
        .await
        .map_err(|_| CommandError::internal("WebDAV 检查任务意外中断"))??;
        let cancel = CancellationToken::new();
        let result = if is_cancelled {
            Err(CommandError::new(
                ErrorCode::Cancelled,
                "WebDAV 连接检查已取消",
            ))
        } else {
            let cancel_database = database.clone();
            let poll_cancel = async {
                loop {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    let database = cancel_database.clone();
                    match tauri::async_runtime::spawn_blocking(move || {
                        database.webdav_probe_cancel_requested(operation_id)
                    })
                    .await
                    {
                        Ok(Ok(false)) => {}
                        Ok(Ok(true)) => {
                            return CommandError::new(
                                ErrorCode::Cancelled,
                                "WebDAV 连接检查已取消",
                            );
                        }
                        Ok(Err(error)) => return error,
                        Err(_) => return CommandError::internal("WebDAV 检查取消状态不可用"),
                    }
                }
            };
            tokio::select! { report=transport.probe(&connection,&cancel)=>report.map(|report|report.status_code), error=poll_cancel=>{cancel.cancel();Err(error)} }
        };
        let duration_ms = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
        tauri::async_runtime::spawn_blocking(move || {
            database.webdav_probe_finish(&request, result, duration_ms)
        })
        .await
        .map_err(|_| CommandError::internal("WebDAV 检查结果保存任务意外中断"))??
    }
}

/// 调用方须持有凭据锁，直到只读操作登记完成。
pub(crate) fn prepare_connection(
    database: &Database,
    store: &dyn CredentialStore,
    target_id: uuid::Uuid,
    expected_revision: u64,
) -> Result<WebdavConnection, CommandError> {
    let (record, revision) = database.sync_target_record(target_id)?;
    if revision != expected_revision {
        return Err(CommandError::conflict("同步目标已变化，请重新加载"));
    }
    if database.sync_target_pending(target_id)? {
        return Err(CommandError::new(
            ErrorCode::RecoveryRequired,
            "同步凭据需要先恢复",
        ));
    }
    let SyncTargetConfig::Webdav { auth, .. } = &record.config else {
        return Err(CommandError::invalid("连接检查只支持 WebDAV 目标"));
    };
    let slot = match auth {
        WebdavAuth::None => None,
        WebdavAuth::Basic => Some("password"),
        WebdavAuth::Bearer => Some("token"),
    };
    let secret = if let Some(slot) = slot {
        let binding = record
            .credential_ref_list
            .iter()
            .find(|binding| binding.slot == slot)
            .ok_or_else(|| {
                CommandError::new(ErrorCode::CredentialConflict, "请先设置 WebDAV 认证凭据")
            })?;
        Some(store.get(&binding.reference)?.ok_or_else(|| {
            CommandError::new(
                ErrorCode::CredentialConflict,
                "WebDAV 密钥链条目缺失，请重新设置",
            )
        })?)
    } else {
        None
    };
    WebdavConnection::new(&record.config, secret)
}
