use super::{
    s3_probe_service::prepare_connection,
    snapshot_read_service::{complete_download, finish_review, poll_cancel},
};
use crate::{
    domain::{
        CommandError, ErrorCode,
        portable_preview::fingerprint,
        remote_index::{RemoteHead, RemoteIndex},
        snapshot_read::*,
    },
    platform::credential::CredentialStore,
    repository::Database,
    sync::s3::{S3Connection, S3ObjectKey, S3Transport},
};
use std::{sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

pub(crate) struct S3SnapshotPrepared {
    pub connection: S3Connection,
    pub review: Option<SnapshotReview>,
}
pub(crate) struct S3SnapshotService;
impl S3SnapshotService {
    pub fn prepare(
        database: &Database,
        store: &dyn CredentialStore,
        request: &SnapshotRequest,
        download: Option<&SnapshotDownloadRequest>,
    ) -> Result<S3SnapshotPrepared, CommandError> {
        request.validate()?;
        if let Some(download) = download {
            download.validate()?;
            if fingerprint(request)? != fingerprint(&download.source)? {
                return Err(CommandError::invalid("下载请求与目标参数不一致"));
            }
        }
        let _guard = database
            .credential_write_lock
            .lock()
            .map_err(|_| CommandError::internal("凭据操作锁不可用"))?;
        let connection = prepare_connection(
            database,
            store,
            request.target_id,
            request.expected_revision,
        )?;
        let review = database.snapshot_read_prepare(request, download, SnapshotReadKind::S3)?;
        Ok(S3SnapshotPrepared { connection, review })
    }

    pub async fn review(
        database: Arc<Database>,
        store: Arc<dyn CredentialStore>,
        transport: Arc<S3Transport>,
        request: SnapshotRequest,
        connection: S3Connection,
    ) -> Result<SnapshotReview, CommandError> {
        let cancel = CancellationToken::new();
        let result = tokio::select! {
            result=async {
                let database=database.clone();let id=request.operation_id;
                tauri::async_runtime::spawn_blocking(move ||database.snapshot_read_checkpoint(id,0)).await.map_err(|_|CommandError::internal("S3 审查任务中断"))??;
                transport.read_index(&connection,&cancel).await.map(|report|report.head).map_err(|failure|failure.error)
            }=>result,
            error=poll_cancel(database.clone(),request.operation_id)=>{cancel.cancel();Err(error)}
        };
        tauri::async_runtime::spawn_blocking(move || {
            finish_review(&database, store.as_ref(), &request, result, &cancel)
        })
        .await
        .map_err(|_| CommandError::internal("S3 审查结果保存任务中断"))?
    }

    pub async fn download(
        database: Arc<Database>,
        store: Arc<dyn CredentialStore>,
        transport: Arc<S3Transport>,
        request: SnapshotDownloadRequest,
        prepared: S3SnapshotPrepared,
    ) -> Result<Vec<u8>, CommandError> {
        let cancel = CancellationToken::new();
        let id = request.source.operation_id;
        let result = tokio::select! {
            result=async {
                let database=database.clone();
                tauri::async_runtime::spawn_blocking(move ||database.snapshot_read_checkpoint(id,1)).await.map_err(|_|CommandError::internal("S3 下载任务中断"))??;
                tokio::time::timeout(Duration::from_secs(90),read_archive(&transport,&prepared,&cancel)).await.map_err(|_|CommandError::new(ErrorCode::UpstreamTimeout,"S3 快照下载超时"))?
            }=>result,
            error=poll_cancel(database.clone(),id)=>{cancel.cancel();Err(error)}
        };
        complete_download(database, store, request, prepared.review, result, cancel).await
    }
}

async fn read_archive(
    transport: &Arc<S3Transport>,
    prepared: &S3SnapshotPrepared,
    cancel: &CancellationToken,
) -> Result<Zeroizing<Vec<u8>>, CommandError> {
    let head = prepared
        .review
        .as_ref()
        .and_then(|review| review.head.as_ref())
        .ok_or_else(|| CommandError::conflict("S3 下载审查没有快照"))?;
    verify_head(transport, &prepared.connection, head, cancel).await?;
    let archive = transport
        .get_object(
            &prepared.connection,
            &S3ObjectKey::Snapshot {
                snapshot_id: head.index.snapshot_id,
                expected_size: head.index.archive_size,
            },
            None,
            cancel,
        )
        .await
        .map_err(|failure| failure.error)?
        .ok_or_else(|| CommandError::conflict("S3 快照归档缺失，请重新审查"))?;
    let archive = Zeroizing::new(archive.byte_array);
    if archive.len() as u64 != head.index.archive_size {
        return Err(CommandError::conflict("S3 归档大小与审查不符"));
    }
    verify_head(transport, &prepared.connection, head, cancel).await?;
    Ok(archive)
}
async fn verify_head(
    transport: &Arc<S3Transport>,
    connection: &S3Connection,
    head: &RemoteHead,
    cancel: &CancellationToken,
) -> Result<(), CommandError> {
    let object = transport
        .get_object(connection, &S3ObjectKey::Index, Some(&head.etag), cancel)
        .await
        .map_err(|failure| failure.error)?
        .ok_or_else(|| CommandError::conflict("S3 索引已删除，请重新审查"))?;
    if object.etag != head.etag || RemoteIndex::decode(&object.byte_array)? != head.index {
        return Err(CommandError::conflict("S3 索引已变化，请重新审查"));
    }
    Ok(())
}
