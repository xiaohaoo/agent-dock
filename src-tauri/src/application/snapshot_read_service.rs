use super::{
    export_safety_service::ExportSafetyService, portable_snapshot_service::PortableSnapshotService,
};
use crate::{
    domain::{
        CommandError, ErrorCode, portable_preview::fingerprint, remote_index::RemoteHead,
        snapshot_read::*, unix_millis,
    },
    platform::credential::CredentialStore,
    repository::Database,
};
use std::{sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

pub(crate) fn finish_review(
    database: &Database,
    store: &dyn CredentialStore,
    request: &SnapshotRequest,
    result: Result<Option<RemoteHead>, CommandError>,
    cancel: &CancellationToken,
) -> Result<SnapshotReview, CommandError> {
    let credential_guard = database
        .credential_write_lock
        .lock()
        .map_err(|_| CommandError::internal("凭据操作锁不可用"))?;
    let result = result.and_then(|head| {
        let safety = ExportSafetyService::new(database, store, cancel, &credential_guard)?;
        safety.guard.inspect_json(
            &serde_json::to_value(&head)
                .map_err(|_| CommandError::internal("远端索引检查编码失败"))?,
        )?;
        safety.verify(cancel)?;
        let now = unix_millis()?;
        let review = SnapshotReview {
            operation_id: request.operation_id,
            target_id: request.target_id,
            target_revision: request.expected_revision,
            head_sha256: fingerprint(&head)?,
            head,
            created_at: now,
            expires_at: now
                .checked_add(600_000)
                .ok_or_else(|| CommandError::internal("审查有效期溢出"))?,
        };
        review.validate()?;
        safety.guard.inspect_json(
            &serde_json::to_value(&review)
                .map_err(|_| CommandError::internal("审查收据检查编码失败"))?,
        )?;
        Ok(review)
    });
    database.snapshot_read_finish(request, result.clone().map(|review| (Some(review), None)))?;
    result
}

pub(crate) async fn complete_download(
    database: Arc<Database>,
    store: Arc<dyn CredentialStore>,
    request: SnapshotDownloadRequest,
    review: Option<SnapshotReview>,
    result: Result<Zeroizing<Vec<u8>>, CommandError>,
    cancel: CancellationToken,
) -> Result<Vec<u8>, CommandError> {
    let operation_id = request.source.operation_id;
    let check_database = database.clone();
    let check_request = request.clone();
    let check_cancel = cancel.clone();
    // 内容检查在阻塞线程执行，取消轮询仍继续运行，不能通过 drop JoinHandle 假装检查停止。
    let mut check_task = tauri::async_runtime::spawn_blocking(move || {
        let mut finish_attempted = false;
        let result = result.and_then(|mut archive| {
            check_database.snapshot_read_checkpoint(operation_id, 2)?;
            let review = review
                .as_ref()
                .ok_or_else(|| CommandError::conflict("下载审查缺失"))?;
            let head = review
                .head
                .as_ref()
                .ok_or_else(|| CommandError::conflict("远端没有快照"))?;
            let (manifest, content) = PortableSnapshotService::decode(
                &archive,
                &head.index.archive_sha256,
                &check_cancel,
            )?;
            if archive.len() as u64 != head.index.archive_size
                || manifest.snapshot_id != head.index.snapshot_id
                || manifest.manifest_sha256 != head.index.manifest_sha256
            {
                return Err(CommandError::conflict("归档身份或清单与远端审查不一致"));
            }
            let credential_guard = check_database
                .credential_write_lock
                .lock()
                .map_err(|_| CommandError::internal("凭据操作锁不可用"))?;
            let safety = ExportSafetyService::new(
                &check_database,
                store.as_ref(),
                &check_cancel,
                &credential_guard,
            )?;
            safety.guard.inspect_json(
                &serde_json::to_value(review)
                    .map_err(|_| CommandError::internal("下载审查内容编码失败"))?,
            )?;
            safety.guard.inspect_bytes(&archive)?;
            safety.guard.inspect_json(
                &serde_json::to_value(&manifest)
                    .map_err(|_| CommandError::internal("快照清单检查编码失败"))?,
            )?;
            safety.guard.inspect_json(
                &serde_json::to_value(&content.snapshot)
                    .map_err(|_| CommandError::internal("快照内容检查编码失败"))?,
            )?;
            for (path, bytes) in &content.resource_map {
                checkpoint(&check_cancel)?;
                safety.guard.inspect_bytes(path.as_bytes())?;
                safety.guard.inspect_bytes(bytes)?;
            }
            safety.verify(&check_cancel)?;
            check_database.snapshot_read_checkpoint(operation_id, 3)?;
            let receipt = SnapshotDownloadReceipt {
                review_operation_id: check_request.review_operation_id,
                head_sha256: check_request.expected_head_sha256.clone(),
                snapshot_id: manifest.snapshot_id,
                archive_sha256: head.index.archive_sha256.clone(),
                manifest_sha256: manifest.manifest_sha256,
                file_size: archive.len() as u64,
            };
            safety.guard.inspect_json(
                &serde_json::to_value(&receipt)
                    .map_err(|_| CommandError::internal("下载收据检查编码失败"))?,
            )?;
            checkpoint(&check_cancel)?;
            finish_attempted = true;
            check_database
                .snapshot_read_finish(&check_request.source, Ok((None, Some(receipt))))?;
            Ok(std::mem::take(&mut *archive))
        });
        if !finish_attempted {
            if let Err(error) = &result {
                check_database.snapshot_read_finish(&check_request.source, Err(error.clone()))?;
            }
        }
        result
    });
    let checked = tokio::select! {
        joined = &mut check_task => joined.map_err(|_| CommandError::internal("快照内容检查任务中断"))?,
        _error = poll_cancel(database.clone(), operation_id) => {
            cancel.cancel();
            check_task.await.map_err(|_| CommandError::internal("快照内容检查任务中断"))?
        }
    };
    checked
}

pub(crate) async fn poll_cancel(database: Arc<Database>, operation_id: uuid::Uuid) -> CommandError {
    loop {
        tokio::time::sleep(Duration::from_millis(100)).await;
        let database = database.clone();
        match tauri::async_runtime::spawn_blocking(move || {
            database.snapshot_read_checkpoint(operation_id, 0)
        })
        .await
        {
            Ok(Ok(())) => {}
            Ok(Err(error)) => return error,
            Err(_) => return CommandError::internal("快照读取取消状态不可用"),
        }
    }
}
fn checkpoint(cancel: &CancellationToken) -> Result<(), CommandError> {
    if cancel.is_cancelled() {
        Err(CommandError::new(ErrorCode::Cancelled, "快照读取已取消"))
    } else {
        Ok(())
    }
}
