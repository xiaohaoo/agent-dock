use super::{
    remote_publication_service::PublicationRemote, s3_probe_service, webdav_probe_service,
};
use crate::{
    domain::{
        CommandError, ErrorCode, portable_preview::fingerprint, remote_archive_cleanup::*,
        sync_target::SyncTargetConfig,
    },
    platform::credential::CredentialStore,
    repository::Database,
    sync::{
        s3::S3Transport,
        webdav::{WebdavObjectKey, WebdavTransport},
    },
};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub(crate) struct RemoteArchiveCleanupService;

pub(crate) enum RemoteCleanupConnection {
    Webdav(crate::sync::webdav::WebdavConnection),
    S3(crate::sync::s3::S3Connection),
}

impl RemoteArchiveCleanupService {
    pub fn prepare(
        database: &Database,
        store: &dyn CredentialStore,
        request: &RemoteArchiveCleanupRequest,
    ) -> Result<Option<RemoteCleanupConnection>, CommandError> {
        request.validate()?;
        match database.remote_archive_cleanup_cursor(request.operation_id) {
            Ok(original) => {
                if original.request_sha256 != fingerprint(request)? {
                    return Err(CommandError::new(
                        ErrorCode::OperationIdConflict,
                        "同一远端清理 ID 的授权不同",
                    ));
                }
                return Ok(None);
            }
            Err(error) if matches!(error.code, ErrorCode::NotFound) => {}
            Err(error) => return Err(error),
        }
        let _credential_guard = database
            .credential_write_lock
            .try_lock()
            .map_err(|_| CommandError::new(ErrorCode::LockBusy, "凭据正在变更，请稍后清理"))?;
        let journal = database.remote_publication_journal(request.publication_operation_id)?;
        let connection = Self::connection(
            database,
            store,
            journal.plan.target_id,
            journal.plan.target_revision,
        )?;
        if !database.remote_archive_cleanup_begin(request)? {
            return Ok(None);
        }
        Ok(Some(connection))
    }

    pub fn resume_prepare(
        database: &Database,
        store: &dyn CredentialStore,
        id: Uuid,
    ) -> Result<Option<RemoteCleanupConnection>, CommandError> {
        let view = database.remote_archive_cleanup_view(id)?;
        if matches!(
            view.status.status,
            crate::domain::operation::OperationStatus::Completed
                | crate::domain::operation::OperationStatus::Failed
                | crate::domain::operation::OperationStatus::Cancelled
        ) {
            return Ok(None);
        }
        let _credential_guard = database
            .credential_write_lock
            .try_lock()
            .map_err(|_| CommandError::new(ErrorCode::LockBusy, "凭据正在变更，请稍后恢复清理"))?;
        let journal = database.remote_publication_journal(view.request.publication_operation_id)?;
        let connection = Self::connection(
            database,
            store,
            journal.plan.target_id,
            journal.plan.target_revision,
        )?;
        database.remote_archive_cleanup_resume(id)?;
        Ok(Some(connection))
    }

    fn connection(
        database: &Database,
        store: &dyn CredentialStore,
        target_id: Uuid,
        target_revision: u64,
    ) -> Result<RemoteCleanupConnection, CommandError> {
        let (record, revision) = database.sync_target_record(target_id)?;
        if revision != target_revision {
            return Err(CommandError::conflict("同步目标与原远端清理计划不一致"));
        }
        match record.config {
            SyncTargetConfig::Webdav { .. } => Ok(RemoteCleanupConnection::Webdav(
                webdav_probe_service::prepare_connection(
                    database,
                    store,
                    target_id,
                    target_revision,
                )?,
            )),
            SyncTargetConfig::S3 { .. } => Ok(RemoteCleanupConnection::S3(
                s3_probe_service::prepare_connection(database, store, target_id, target_revision)?,
            )),
        }
    }

    pub async fn run(
        database: Arc<Database>,
        webdav_transport: &Arc<WebdavTransport>,
        s3_transport: &Arc<S3Transport>,
        connection: RemoteCleanupConnection,
        id: Uuid,
    ) -> Result<RemoteArchiveCleanupView, CommandError> {
        let read_database = database.clone();
        let (request, journal) = tauri::async_runtime::spawn_blocking(move || {
            let cursor = read_database.remote_archive_cleanup_cursor(id)?;
            let journal = read_database
                .remote_publication_journal(cursor.request.publication_operation_id)?;
            Ok::<_, CommandError>((cursor.request, journal))
        })
        .await
        .map_err(|_| CommandError::internal("远端清理计划读取任务中断"))??;
        let remote = match &connection {
            RemoteCleanupConnection::Webdav(connection) => PublicationRemote::Webdav {
                transport: webdav_transport,
                connection,
            },
            RemoteCleanupConnection::S3(connection) => PublicationRemote::S3 {
                transport: s3_transport,
                connection,
                archive_size: request.archive_size,
            },
        };
        let cancel = CancellationToken::new();
        let result = async {
            let _permit = match &connection {
                RemoteCleanupConnection::Webdav(_) => webdav_transport.try_probe_slot()?,
                RemoteCleanupConnection::S3(_) => s3_transport.try_probe_slot()?,
            };
            let key = WebdavObjectKey::Snapshot(journal.plan.next.snapshot_id);
            let object = remote
                .get_object(&key, Some(&request.expected_archive_etag), &cancel)
                .await
                .map_err(|failure| failure.error)?;
            let outcome = if let Some(object) = object {
                if object.etag != request.expected_archive_etag {
                    return Err(CommandError::conflict("远端归档 ETag 已变化，拒绝删除"));
                }
                journal.plan.verify_archive(&object.byte_array)?;
                RemoteArchiveCleanupOutcome::Removed
            } else {
                RemoteArchiveCleanupOutcome::AlreadyAbsent
            };
            let start_database = database.clone();
            tauri::async_runtime::spawn_blocking(move || {
                start_database.remote_archive_cleanup_start_deletion(id)
            })
            .await
            .map_err(|_| CommandError::internal("远端清理登记任务中断"))??;
            if matches!(outcome, RemoteArchiveCleanupOutcome::Removed) {
                remote
                    .delete_object(
                        &key,
                        &request.expected_archive_etag,
                        &CancellationToken::new(),
                    )
                    .await
                    .map_err(|failure| failure.error)?;
            }
            let finish_database = database.clone();
            tauri::async_runtime::spawn_blocking(move || {
                finish_database.remote_archive_cleanup_finish(id, outcome)
            })
            .await
            .map_err(|_| CommandError::internal("远端清理结果保存任务中断"))?
        }
        .await;
        match result {
            Ok(view) => Ok(view),
            Err(mut error) => {
                let failed_database = database.clone();
                let failure = error.clone();
                let _ = tauri::async_runtime::spawn_blocking(move || {
                    failed_database.remote_archive_cleanup_failed(id, &failure)
                })
                .await;
                error.operation_id = Some(id);
                Err(error)
            }
        }
    }

    pub fn status(database: &Database, id: Uuid) -> Result<RemoteArchiveCleanupView, CommandError> {
        database.remote_archive_cleanup_view(id)
    }

    pub fn pending(database: &Database) -> Result<Vec<RemoteArchiveCleanupView>, CommandError> {
        database.remote_archive_cleanup_pending()
    }
}
