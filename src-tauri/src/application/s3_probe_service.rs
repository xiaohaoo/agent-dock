use super::export_safety_service::ExportSafetyService;
use crate::{
    domain::{CommandError, ErrorCode, s3_probe::*, sync_target::SyncTargetConfig},
    platform::credential::CredentialStore,
    repository::Database,
    sync::s3::{S3Connection, S3Transport},
};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;

pub(crate) enum S3ProbePrepared {
    Replay(S3ProbeOutcome),
    Ready(S3Connection),
}
pub struct S3ProbeService;
impl S3ProbeService {
    pub(crate) fn prepare(
        database: &Database,
        store: &dyn CredentialStore,
        request: &S3ProbeRequest,
    ) -> Result<S3ProbePrepared, CommandError> {
        request.validate()?;
        let hash = Database::credential_request_hash(
            &serde_json::json!({"action":"s3_probe","request":request}),
        )?;
        let _guard = database
            .credential_write_lock
            .lock()
            .map_err(|_| CommandError::internal("凭据操作锁不可用"))?;
        if let Some(outcome) = database.credential_replay(request.operation_id, &hash)? {
            return Ok(S3ProbePrepared::Replay(outcome));
        }
        let connection = prepare_connection(
            database,
            store,
            request.target_id,
            request.expected_revision,
        )?;
        // 凭据锁持续到登记；进行中的 sync 操作继续保护目标及其凭据引用。
        database.s3_probe_prepare(request, &hash)?;
        Ok(S3ProbePrepared::Ready(connection))
    }

    pub(crate) async fn run(
        database: Arc<Database>,
        store: Arc<dyn CredentialStore>,
        transport: Arc<S3Transport>,
        request: S3ProbeRequest,
        connection: S3Connection,
    ) -> Result<S3ProbeOutcome, CommandError> {
        let started = Instant::now();
        let start_database = database.clone();
        let operation_id = request.operation_id;
        let is_cancelled = tauri::async_runtime::spawn_blocking(move || {
            start_database.s3_probe_start(operation_id)
        })
        .await
        .map_err(|_| CommandError::internal("S3 检查任务意外中断"))??;
        let cancel = CancellationToken::new();
        let result = if is_cancelled {
            Err(CommandError::new(ErrorCode::Cancelled, "S3 索引检查已取消").into())
        } else {
            let cancel_database = database.clone();
            let poll_cancel = async {
                loop {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    let database = cancel_database.clone();
                    match tauri::async_runtime::spawn_blocking(move || {
                        database.s3_probe_cancel_requested(operation_id)
                    })
                    .await
                    {
                        Ok(Ok(false)) => {}
                        Ok(Ok(true)) => {
                            return CommandError::new(ErrorCode::Cancelled, "S3 索引检查已取消");
                        }
                        Ok(Err(error)) => return error,
                        Err(_) => return CommandError::internal("S3 检查取消状态不可用"),
                    }
                }
            };
            tokio::select! { report = transport.read_index(&connection, &cancel) => report, error = poll_cancel => { cancel.cancel(); Err(error.into()) } }
        };
        let duration_ms = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
        tauri::async_runtime::spawn_blocking(move || {
            let credential_guard = database
                .credential_write_lock
                .lock()
                .map_err(|_| CommandError::internal("凭据操作锁不可用"))?;
            let result = result
                .map_err(|failure| S3ProbeFailure {
                    error: failure.error,
                    response_status: failure.response_status,
                })
                .and_then(|report| {
                    let inspect = || -> Result<S3ProbeSummary, CommandError> {
                        let safety = ExportSafetyService::new(
                            &database,
                            store.as_ref(),
                            &cancel,
                            &credential_guard,
                        )?;
                        // 不可信索引和 ETag 仅在内存审查；只持久化固定摘要字段。
                        safety.guard.inspect_json(
                            &serde_json::to_value(&report.head)
                                .map_err(|_| CommandError::internal("S3 索引审查编码失败"))?,
                        )?;
                        safety.verify(&cancel)?;
                        let summary = S3ProbeSummary {
                            response_status: report.status_code,
                            index_revision: report.head.as_ref().map(|head| head.index.revision),
                            index_sha256: report
                                .head
                                .as_ref()
                                .map(|head| head.index.sha256())
                                .transpose()?,
                        };
                        safety.guard.inspect_json(
                            &serde_json::to_value(&summary)
                                .map_err(|_| CommandError::internal("S3 摘要审查编码失败"))?,
                        )?;
                        Ok(summary)
                    };
                    inspect().map_err(|error| S3ProbeFailure {
                        error,
                        response_status: Some(report.status_code),
                    })
                });
            // 最终事务重新检查取消；结果提交失败时保留操作，启动时标记中断，不重发请求。
            database.s3_probe_finish(&request, result, duration_ms)
        })
        .await
        .map_err(|_| CommandError::internal("S3 检查结果保存任务意外中断"))??
    }
}

/// 调用方须持有凭据锁，直到远端只读操作登记完成。
pub(crate) fn prepare_connection(
    database: &Database,
    store: &dyn CredentialStore,
    target_id: uuid::Uuid,
    expected_revision: u64,
) -> Result<S3Connection, CommandError> {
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
    if !matches!(record.config, SyncTargetConfig::S3 { .. }) {
        return Err(CommandError::invalid("索引检查只支持 S3 目标"));
    }
    let read_secret = |slot: &str| {
        record
            .credential_ref_list
            .iter()
            .find(|binding| binding.slot == slot)
            .map(|binding| {
                store.get(&binding.reference)?.ok_or_else(|| {
                    CommandError::new(
                        ErrorCode::CredentialConflict,
                        "S3 密钥链条目缺失，请重新设置",
                    )
                })
            })
            .transpose()
    };
    let secret = read_secret("secret_access_key")?.ok_or_else(|| {
        CommandError::new(
            ErrorCode::CredentialConflict,
            "请先设置 S3 Secret access key",
        )
    })?;
    let connection = S3Connection::new(&record.config, secret, read_secret("session_token")?)?;
    Ok(connection)
}
