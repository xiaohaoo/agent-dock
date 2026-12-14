use super::{
    snapshot_read_service::poll_cancel, webdav_probe_service::prepare_connection,
    webdav_publication_service::WebdavPublicationService,
};
use crate::{
    domain::{
        CommandError,
        portable_preview::fingerprint,
        remote_index::{RemoteHead, RemoteIndex},
        webdav_snapshot::*,
    },
    platform::credential::CredentialStore,
    repository::Database,
    sync::webdav::{WebdavConnection, WebdavObjectKey, WebdavTransport},
};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

pub(crate) struct WebdavSnapshotPrepared {
    pub connection: WebdavConnection,
    pub review: Option<WebdavSnapshotReview>,
}

pub(crate) struct WebdavSnapshotService;
impl WebdavSnapshotService {
    pub fn prepare(
        database: &Database,
        store: &dyn CredentialStore,
        request: &WebdavSnapshotRequest,
        download: Option<&WebdavSnapshotDownloadRequest>,
    ) -> Result<WebdavSnapshotPrepared, CommandError> {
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
        let review = database.snapshot_read_prepare(
            request,
            download,
            crate::domain::snapshot_read::SnapshotReadKind::Webdav,
        )?;
        Ok(WebdavSnapshotPrepared { connection, review })
    }

    pub async fn review(
        database: Arc<Database>,
        store: Arc<dyn CredentialStore>,
        transport: Arc<WebdavTransport>,
        request: WebdavSnapshotRequest,
        connection: WebdavConnection,
    ) -> Result<WebdavSnapshotReview, CommandError> {
        let cancel = CancellationToken::new();
        let result = tokio::select! {
            result = async {
                let database = database.clone(); let id = request.operation_id;
                tauri::async_runtime::spawn_blocking(move || database.snapshot_read_checkpoint(id, 0)).await.map_err(|_| CommandError::internal("快照审查任务中断"))??;
                WebdavPublicationService::read_head(&transport, &connection, &cancel).await
            } => result,
            error = poll_cancel(database.clone(), request.operation_id) => { cancel.cancel(); Err(error) }
        };
        tauri::async_runtime::spawn_blocking(move || {
            super::snapshot_read_service::finish_review(
                &database,
                store.as_ref(),
                &request,
                result,
                &cancel,
            )
        })
        .await
        .map_err(|_| CommandError::internal("快照审查结果保存任务中断"))?
    }

    pub async fn download(
        database: Arc<Database>,
        store: Arc<dyn CredentialStore>,
        transport: Arc<WebdavTransport>,
        request: WebdavSnapshotDownloadRequest,
        prepared: WebdavSnapshotPrepared,
    ) -> Result<Vec<u8>, CommandError> {
        let cancel = CancellationToken::new();
        let operation_id = request.source.operation_id;
        // 读取或取消分支结束后统一保存终态；网络返回错误不含响应正文和认证字段。
        let result = tokio::select! {
            result = async {
                let database = database.clone();
                tauri::async_runtime::spawn_blocking(move || database.snapshot_read_checkpoint(operation_id, 1)).await.map_err(|_| CommandError::internal("快照下载任务中断"))??;
                read_archive(&transport, &prepared, &cancel).await
            } => result,
            error = poll_cancel(database.clone(), operation_id) => { cancel.cancel(); Err(error) }
        };
        super::snapshot_read_service::complete_download(
            database,
            store,
            request,
            prepared.review,
            result,
            cancel,
        )
        .await
    }
}

async fn read_archive(
    transport: &WebdavTransport,
    prepared: &WebdavSnapshotPrepared,
    cancel: &CancellationToken,
) -> Result<Zeroizing<Vec<u8>>, CommandError> {
    let review = prepared
        .review
        .as_ref()
        .ok_or_else(|| CommandError::conflict("快照下载审查缺失"))?;
    let head = review
        .head
        .as_ref()
        .ok_or_else(|| CommandError::conflict("远端没有快照"))?;
    verify_head(transport, &prepared.connection, head, cancel).await?;
    // 网络等待之间的取消由异步轮询处理；同步检查由最终事务再次确认。
    let archive = transport
        .get_object(
            &prepared.connection,
            &WebdavObjectKey::Snapshot(head.index.snapshot_id),
            None,
            cancel,
        )
        .await
        .map_err(|failure| failure.error)?
        .ok_or_else(|| CommandError::conflict("远端快照归档已缺失，请重新审查"))?;
    let archive = Zeroizing::new(archive.byte_array);
    if archive.len() as u64 != head.index.archive_size {
        return Err(CommandError::conflict("远端归档大小与索引不一致"));
    }
    verify_head(transport, &prepared.connection, head, cancel).await?;
    Ok(archive)
}

async fn verify_head(
    transport: &WebdavTransport,
    connection: &WebdavConnection,
    head: &RemoteHead,
    cancel: &CancellationToken,
) -> Result<(), CommandError> {
    let current = transport
        .get_object(
            connection,
            &WebdavObjectKey::Index,
            Some(&head.etag),
            cancel,
        )
        .await
        .map_err(|failure| failure.error)?
        .ok_or_else(|| CommandError::conflict("远端索引已删除，请重新审查"))?;
    if current.etag != head.etag || RemoteIndex::decode(&current.byte_array)? != head.index {
        return Err(CommandError::conflict("远端索引已变化，请重新审查"));
    }
    Ok(())
}
