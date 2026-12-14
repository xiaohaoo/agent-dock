use super::{
    export_safety_service::ExportSafetyService,
    portable_export_service::{ExportLease, capture_checked, content_hash},
    portable_snapshot_service::PortableSnapshotService,
    remote_publication_service::{PublicationRemote, RemotePublicationService},
    webdav_probe_service::prepare_connection,
};
use crate::{
    domain::{
        CommandError, ErrorCode,
        portable_preview::fingerprint,
        remote_index::{RemoteIndex, RemotePublicationPlan},
        snapshot_read::SnapshotReadKind,
        snapshot_upload::*,
        unix_millis,
    },
    platform::{AppPaths, credential::CredentialStore, sync_archive},
    repository::Database,
    sync::{
        s3::{S3Connection, S3Transport},
        webdav::{WebdavConnection, WebdavTransport},
    },
};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use zeroize::Zeroizing;

pub(crate) struct SnapshotUploadService;
impl SnapshotUploadService {
    /// 返回 None 表示同一授权的历史操作，只查询状态，不重新采集或发布。
    pub fn prepare(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        lease: ExportLease,
        request: &SnapshotUploadRequest,
    ) -> Result<Option<WebdavConnection>, CommandError> {
        Self::prepare_for(
            database,
            paths,
            store,
            lease,
            request,
            SnapshotReadKind::Webdav,
        )?
        .map(|connection| match connection {
            UploadConnection::Webdav(connection) => Ok(connection),
            _ => Err(CommandError::internal("上传协议不匹配")),
        })
        .transpose()
    }

    pub(crate) fn prepare_for(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        lease: ExportLease,
        request: &SnapshotUploadRequest,
        kind: SnapshotReadKind,
    ) -> Result<Option<UploadConnection>, CommandError> {
        request.validate()?;
        let id = request.remote.source.operation_id;
        let cancel = lease.cancellation(id)?;
        match database.snapshot_upload_request(id, kind) {
            Ok(original) => {
                if fingerprint(&original)? != fingerprint(request)? {
                    return Err(CommandError::new(
                        ErrorCode::OperationIdConflict,
                        "原上传 ID 的确认参数不同",
                    ));
                }
                return Ok(None);
            }
            Err(error) if matches!(error.code, ErrorCode::NotFound) => {}
            Err(error) => return Err(error),
        }
        let credential_guard = database
            .credential_write_lock
            .try_lock()
            .map_err(|_| CommandError::new(ErrorCode::LockBusy, "凭据正在变更，请稍后上传"))?;
        let connection = match kind {
            SnapshotReadKind::Webdav => UploadConnection::Webdav(prepare_connection(
                database,
                store,
                request.remote.source.target_id,
                request.remote.source.expected_revision,
            )?),
            SnapshotReadKind::S3 => {
                UploadConnection::S3(super::s3_probe_service::prepare_connection(
                    database,
                    store,
                    request.remote.source.target_id,
                    request.remote.source.expected_revision,
                )?)
            }
        };
        let base = database.snapshot_upload_begin(request, kind)?;
        let prepared = (|| {
            let content = capture_checked(database, paths, store, &credential_guard, &cancel)?;
            if content_hash(&content)? != request.expected_content_sha256 {
                return Err(CommandError::new(
                    ErrorCode::ExternalModified,
                    "本机内容已偏离导出审查，请重新确认",
                ));
            }
            let archive = PortableSnapshotService::encode(&content, &cancel)?;
            let bytes = Zeroizing::new(archive.archive);
            inspect_archive(
                database,
                store,
                &credential_guard,
                &cancel,
                &bytes,
                &archive.archive_sha256,
            )?;
            if cancel.is_cancelled() {
                return Err(CommandError::new(ErrorCode::Cancelled, "上传已取消"));
            }
            let plan = RemotePublicationPlan {
                operation_id: id,
                target_id: request.remote.source.target_id,
                target_revision: request.remote.source.expected_revision,
                next: RemoteIndex {
                    format: "ADIX/1".into(),
                    revision: base
                        .as_ref()
                        .map(|head| head.index.revision.checked_add(1))
                        .unwrap_or(Some(1))
                        .ok_or_else(|| CommandError::conflict("远端版本溢出"))?,
                    publication_id: id,
                    snapshot_id: archive.snapshot_id,
                    manifest_sha256: archive.manifest_sha256,
                    archive_sha256: archive.archive_sha256,
                    archive_size: bytes.len() as u64,
                    published_at: unix_millis()?,
                    previous_index_sha256: base
                        .as_ref()
                        .map(|head| head.index.sha256())
                        .transpose()?,
                },
                base,
            };
            let safety = ExportSafetyService::new(database, store, &cancel, &credential_guard)?;
            safety.guard.inspect_json(
                &serde_json::to_value(&plan)
                    .map_err(|_| CommandError::internal("上传计划检查失败"))?,
            )?;
            safety.verify(&cancel)?;
            database.snapshot_upload_promote(request, kind, &plan)?;
            // 晋升后只使用已冻结的计划；私有文件发布失败保留 I29 恢复依据。
            RemotePublicationService::prepare(database, paths, &plan, &bytes)?;
            Ok(())
        })();
        if let Err(mut error) = prepared {
            database.snapshot_upload_prepare_failed(id, &error)?;
            error.operation_id = Some(id);
            return Err(error);
        }
        Ok(Some(connection))
    }

    pub fn resume_prepare(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        id: Uuid,
    ) -> Result<Option<WebdavConnection>, CommandError> {
        Self::resume_prepare_for(database, paths, store, id, SnapshotReadKind::Webdav)?
            .map(|connection| match connection {
                UploadConnection::Webdav(connection) => Ok(connection),
                _ => Err(CommandError::internal("上传协议不匹配")),
            })
            .transpose()
    }

    pub(crate) fn resume_prepare_for(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        id: Uuid,
        kind: SnapshotReadKind,
    ) -> Result<Option<UploadConnection>, CommandError> {
        let view = database.snapshot_upload_view(id, kind)?;

        let Some(journal) = view.publication else {
            return Err(CommandError::conflict(
                "上传尚无持久发布计划，请查询状态并重新审查",
            ));
        };
        if journal.stage.is_terminal() {
            return Ok(None);
        }
        if !matches!(
            view.status.status,
            crate::domain::operation::OperationStatus::Accepted
                | crate::domain::operation::OperationStatus::RecoveryRequired
                | crate::domain::operation::OperationStatus::CancelRequested
        ) {
            return Err(CommandError::new(
                ErrorCode::OperationInProgress,
                "上传仍有执行任务，请等待实际状态",
            ));
        }
        let credential_guard = database
            .credential_write_lock
            .try_lock()
            .map_err(|_| CommandError::new(ErrorCode::LockBusy, "凭据正在变更，请稍后恢复上传"))?;
        let connection = match kind {
            SnapshotReadKind::Webdav => UploadConnection::Webdav(prepare_connection(
                database,
                store,
                view.target_id,
                view.target_revision,
            )?),
            SnapshotReadKind::S3 => {
                UploadConnection::S3(super::s3_probe_service::prepare_connection(
                    database,
                    store,
                    view.target_id,
                    view.target_revision,
                )?)
            }
        };
        if !view.status.cancel_requested
            || journal.index_write_started
            || journal.stage == crate::domain::remote_index::PublicationStage::UploadingArchive
        {
            sync_archive::ensure_published(paths, &journal.plan, None)?;
            let bytes = Zeroizing::new(sync_archive::read(paths, &journal.plan)?);
            inspect_archive(
                database,
                store,
                &credential_guard,
                &CancellationToken::new(),
                &bytes,
                &journal.plan.next.archive_sha256,
            )?;
        }
        Ok(Some(connection))
    }

    pub async fn run(
        database: Arc<Database>,
        paths: &AppPaths,
        store: Arc<dyn CredentialStore>,
        transport: &WebdavTransport,
        connection: &WebdavConnection,
        id: Uuid,
    ) -> Result<SnapshotUploadView, CommandError> {
        RemotePublicationService::run_with_credentials(
            database.clone(),
            paths,
            transport,
            connection,
            id,
            &CancellationToken::new(),
            Some(store),
        )
        .await?;
        tauri::async_runtime::spawn_blocking(move || database.webdav_upload_view(id))
            .await
            .map_err(|_| CommandError::internal("上传状态读取任务中断"))?
    }
    pub(crate) async fn run_s3(
        database: Arc<Database>,
        paths: &AppPaths,
        store: Arc<dyn CredentialStore>,
        transport: &Arc<S3Transport>,
        connection: &S3Connection,
        id: Uuid,
    ) -> Result<SnapshotUploadView, CommandError> {
        let read_database = database.clone();
        let view = tauri::async_runtime::spawn_blocking(move || {
            read_database.snapshot_upload_view(id, SnapshotReadKind::S3)
        })
        .await
        .map_err(|_| CommandError::internal("上传状态读取任务中断"))??;
        let size = view
            .publication
            .as_ref()
            .ok_or_else(|| CommandError::conflict("上传尚无持久计划"))?
            .plan
            .next
            .archive_size;
        RemotePublicationService::run_remote(
            database.clone(),
            paths,
            PublicationRemote::S3 {
                transport,
                connection,
                archive_size: size,
            },
            id,
            &CancellationToken::new(),
            Some(store),
        )
        .await?;
        tauri::async_runtime::spawn_blocking(move || {
            database.snapshot_upload_view(id, SnapshotReadKind::S3)
        })
        .await
        .map_err(|_| CommandError::internal("上传状态读取任务中断"))?
    }
}

pub(super) fn inspect_archive(
    database: &Database,
    store: &dyn CredentialStore,
    guard: &std::sync::MutexGuard<'_, ()>,
    cancel: &CancellationToken,
    bytes: &[u8],
    hash: &str,
) -> Result<super::portable_snapshot_service::PortableSnapshotContent, CommandError> {
    let (manifest, content) = PortableSnapshotService::decode(bytes, hash, cancel)?;
    let safety = ExportSafetyService::new(database, store, cancel, guard)?;
    safety.guard.inspect_bytes(bytes)?;
    safety.guard.inspect_json(
        &serde_json::to_value(&manifest).map_err(|_| CommandError::internal("上传清单检查失败"))?,
    )?;
    safety.guard.inspect_json(
        &serde_json::to_value(&content.snapshot)
            .map_err(|_| CommandError::internal("上传元数据检查失败"))?,
    )?;
    for (path, bytes) in &content.resource_map {
        if cancel.is_cancelled() {
            return Err(CommandError::new(
                ErrorCode::Cancelled,
                "上传内容检查已取消",
            ));
        }
        safety.guard.inspect_bytes(path.as_bytes())?;
        safety.guard.inspect_bytes(bytes)?;
    }
    safety.verify(cancel)?;
    Ok(content)
}

pub(crate) enum UploadConnection {
    Webdav(WebdavConnection),
    S3(S3Connection),
}
