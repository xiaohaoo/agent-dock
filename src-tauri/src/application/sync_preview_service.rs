use super::{
    portable_export_service::{capture_checked, content_hash},
    remote_publication_service::RemotePublicationService,
    s3_probe_service::prepare_connection as prepare_s3_connection,
    snapshot_read_service::{finish_review, poll_cancel},
    sync_target_service::SyncTargetService,
    webdav_probe_service::prepare_connection as prepare_webdav_connection,
};
use crate::{
    domain::{
        CommandError,
        snapshot_read::{SnapshotReadKind, SnapshotRequest},
        sync::{SyncPreview, SyncPreviewStatus, SyncRequest, SyncTarget},
    },
    platform::{AppPaths, credential::CredentialStore},
    repository::Database,
    sync::{s3::S3Transport, webdav::WebdavTransport},
};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

/// 只读同步预览：重新采集本机 ADSN/1 内容并读取远端索引，不创建或修改远端对象。
pub(crate) struct SyncPreviewService;

impl SyncPreviewService {
    pub(crate) fn prepare_local(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        request: &SyncRequest,
        cancel: &CancellationToken,
    ) -> Result<PreparedSyncPreview, CommandError> {
        SyncTargetService::validate_sync_request(database, request)?;
        let credential_guard = database
            .credential_write_lock
            .lock()
            .map_err(|_| CommandError::internal("凭据操作锁不可用"))?;
        let target = match request.target {
            SyncTarget::Webdav { target_id } => PreparedTarget::Webdav(prepare_webdav_connection(
                database,
                store,
                target_id,
                request.expected_revision,
            )?),
            SyncTarget::S3 { target_id } => PreparedTarget::S3(prepare_s3_connection(
                database,
                store,
                target_id,
                request.expected_revision,
            )?),
        };
        // 检查未压缩的资源正文和相对路径，不能用压缩 ZIP 的扫描替代内容检查。
        let content = capture_checked(database, paths, store, &credential_guard, cancel)?;
        let local_content_sha256 = content_hash(&content)?;
        database.snapshot_read_prepare(&source(request), None, read_kind(request.target))?;
        Ok(PreparedSyncPreview {
            target,
            local_content_sha256,
            request: request.clone(),
        })
    }

    pub(crate) async fn run(
        database: Arc<Database>,
        store: Arc<dyn CredentialStore>,
        prepared: PreparedSyncPreview,
        webdav_transport: Arc<WebdavTransport>,
        s3_transport: Arc<S3Transport>,
        cancel: CancellationToken,
    ) -> Result<SyncPreview, CommandError> {
        let PreparedSyncPreview {
            target,
            local_content_sha256,
            request,
        } = prepared;
        let operation_id = request.operation_id;
        let result = tokio::select! {
            result = async {
                let check_database = database.clone();
                tauri::async_runtime::spawn_blocking(move || check_database.snapshot_read_checkpoint(operation_id, 0))
                    .await.map_err(|_| CommandError::internal("同步预览任务中断"))??;
                if cancel.is_cancelled() {
                    return Err(CommandError::new(crate::domain::ErrorCode::Cancelled, "同步预览已取消"));
                }
                match target {
                    PreparedTarget::Webdav(connection) => RemotePublicationService::read_head(&webdav_transport, &connection, &cancel).await,
                    PreparedTarget::S3(connection) => s3_transport.read_index(&connection, &cancel).await.map(|report| report.head).map_err(|failure| failure.error),
                }
            } => result,
            error = poll_cancel(database.clone(), operation_id) => { cancel.cancel(); Err(error) }
        };
        tauri::async_runtime::spawn_blocking(move || {
            // 复用持久化只读审查：检查远端字段中的秘密、最终取消和收据提交。
            let review = finish_review(
                &database,
                store.as_ref(),
                &source(&request),
                result,
                &cancel,
            )?;
            let status = match &review.head {
                None => SyncPreviewStatus::RemoteEmpty,
                Some(head) if head.index.snapshot_id == request.snapshot_id => {
                    SyncPreviewStatus::RemoteIdentityMatches
                }
                Some(_) => SyncPreviewStatus::ConflictsDetected,
            };
            // 索引匹配只证明远端身份未变化；不能推断本机内容一致或允许写入。
            Ok(SyncPreview {
                operation_id: request.operation_id,
                direction: request.direction,
                conflict_policy: request.conflict_policy,
                target_id: request.target.target_id(),
                snapshot_id: request.snapshot_id,
                status,
                conflict_count: u32::from(status == SyncPreviewStatus::ConflictsDetected),
                manifest_hash: review
                    .head
                    .as_ref()
                    .map(|head| head.index.manifest_sha256.clone()),
                remote_snapshot_id: review.head.as_ref().map(|head| head.index.snapshot_id),
                local_content_sha256,
            })
        })
        .await
        .map_err(|_| CommandError::internal("同步预览结果保存任务中断"))?
    }
}

enum PreparedTarget {
    Webdav(crate::sync::webdav::WebdavConnection),
    S3(crate::sync::s3::S3Connection),
}

pub(crate) struct PreparedSyncPreview {
    target: PreparedTarget,
    local_content_sha256: String,
    request: SyncRequest,
}

fn source(request: &SyncRequest) -> SnapshotRequest {
    SnapshotRequest {
        operation_id: request.operation_id,
        target_id: request.target.target_id(),
        expected_revision: request.expected_revision,
        confirm: request.confirm,
    }
}

fn read_kind(target: SyncTarget) -> SnapshotReadKind {
    match target {
        SyncTarget::Webdav { .. } => SnapshotReadKind::Webdav,
        SyncTarget::S3 { .. } => SnapshotReadKind::S3,
    }
}
