use super::{
    export_safety_service::ExportSafetyService,
    portable_execution_service::{PortableExecutionService, build_review},
    portable_export_service::content_hash,
    portable_import_service::PortableImportService,
    portable_preview_service::PortablePreviewStore,
    portable_snapshot_service::PortableSnapshotService,
    remote_publication_service::{PublicationRemote, RemotePublicationService},
    snapshot_upload_service::{UploadConnection, inspect_archive},
};
use crate::{
    domain::{
        CommandError, ErrorCode,
        portable_import::PortableImportPlan,
        portable_preview::{fingerprint, metadata_fingerprint},
        remote_index::{RemoteIndex, RemotePublicationPlan},
        snapshot_read::SnapshotReadKind,
        sync_execution::*,
        unix_millis,
    },
    platform::{AppPaths, credential::CredentialStore, sync_archive},
    repository::Database,
    sync::{s3::S3Transport, webdav::WebdavTransport},
};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use zeroize::Zeroizing;

pub(crate) struct SyncExecutionService;
impl SyncExecutionService {
    pub fn review(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        previews: &PortablePreviewStore,
        request: &SyncMergeReviewRequest,
        archive: &[u8],
        cancel: &CancellationToken,
    ) -> Result<SyncMergeReview, CommandError> {
        request.remote_source.validate()?;
        database
            .verified_remote_import_head(&request.remote_source, &request.plan.archive_sha256)?;
        let mut preparation = PortableImportService::prepare(
            database,
            paths,
            store,
            previews,
            &request.plan,
            archive,
            cancel,
        )?;
        let import_review = build_review(database, &preparation)?;
        let local = PortableSnapshotService::capture(database, paths, cancel, |_, _| {})?;
        if fingerprint(&local.snapshot)? != request.plan.expected_local_snapshot_sha256 {
            return Err(changed());
        }
        let mut merged = PortableImportPlan::build(
            &preparation.incoming_snapshot,
            &local.snapshot,
            &request.plan.selection_list,
        )?;
        merged.rebase_versions(&local.snapshot, &preparation.incoming_snapshot)?;
        preparation.content.snapshot = merged.snapshot;
        Ok(SyncMergeReview {
            import_review,
            merged_content_sha256: content_hash(&preparation.content)?,
        })
    }

    pub fn start(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        previews: &PortablePreviewStore,
        request: &SyncExecutionRequest,
        archive: &[u8],
        cancel: &CancellationToken,
    ) -> Result<SyncExecutionView, CommandError> {
        request.validate()?;
        match database.sync_execution_plan(request.operation_id) {
            Ok(plan) => {
                if fingerprint(&plan.request)? != fingerprint(request)? {
                    return Err(CommandError::new(
                        ErrorCode::OperationIdConflict,
                        "原同步 ID 的选择或授权不同",
                    ));
                }
                return Self::resume_local(
                    database,
                    paths,
                    store,
                    request.operation_id,
                    archive,
                    cancel,
                );
            }
            Err(error) if matches!(error.code, ErrorCode::NotFound) => {}
            Err(error) => return Err(error),
        }
        let (import_execution, local, mut content) = PortableExecutionService::prepare(
            database,
            paths,
            store,
            previews,
            &request.import_request,
            archive,
            cancel,
        )?;
        let mut merged = PortableImportPlan::build(
            &import_execution.commit_request.incoming,
            &local.snapshot,
            &request.import_request.plan.selection_list,
        )?;
        merged.rebase_versions(&local.snapshot, &import_execution.commit_request.incoming)?;
        content.snapshot = merged.snapshot;
        if content_hash(&content)? != request.expected_content_sha256 {
            return Err(changed());
        }
        let source = request
            .import_request
            .remote_source
            .as_ref()
            .ok_or_else(|| CommandError::invalid("缺少远端来源"))?;
        let base = database
            .verified_remote_import_head(source, &request.import_request.plan.archive_sha256)?;
        let encoded = PortableSnapshotService::encode(&content, cancel)?;
        let bytes = Zeroizing::new(encoded.archive);
        let publication_id = Uuid::new_v4();
        let mut plan = SyncExecutionPlan {
            action: "sync_bidirectional_execute".into(),
            identity_sha256: String::new(),
            request: request.clone(),
            import_execution,
            publication_plan: RemotePublicationPlan {
                operation_id: publication_id,
                target_id: source.download.source.target_id,
                target_revision: source.download.source.expected_revision,
                next: RemoteIndex {
                    format: "ADIX/1".into(),
                    revision: base
                        .index
                        .revision
                        .checked_add(1)
                        .ok_or_else(|| CommandError::conflict("远端版本溢出"))?,
                    publication_id,
                    snapshot_id: encoded.snapshot_id,
                    manifest_sha256: encoded.manifest_sha256,
                    archive_sha256: encoded.archive_sha256,
                    archive_size: bytes.len() as u64,
                    published_at: unix_millis()?,
                    previous_index_sha256: Some(base.index.sha256()?),
                },
                base: Some(base),
            },
            expected_metadata_sha256: metadata_fingerprint(&content.snapshot)?,
        };
        plan.identity_sha256 = plan.identity()?;
        plan.validate()?;
        let guard = database
            .credential_write_lock
            .try_lock()
            .map_err(|_| CommandError::new(ErrorCode::LockBusy, "凭据正在变更"))?;
        let safety = ExportSafetyService::new(database, store, cancel, &guard)?;
        safety.guard.inspect_json(
            &serde_json::to_value(&plan)
                .map_err(|_| CommandError::internal("同步计划检查编码失败"))?,
        )?;
        inspect_archive(
            database,
            store,
            &guard,
            cancel,
            &bytes,
            &plan.publication_plan.next.archive_sha256,
        )?;
        safety.verify(cancel)?;
        checkpoint(cancel)?;
        database.begin_sync_execution(&plan, &local.snapshot)?;
        let frozen = (|| {
            sync_archive::ensure_published(paths, &plan.publication_plan, Some(&bytes))?;
            database.mark_sync_archive_frozen(request.operation_id)
        })();
        drop(safety);
        drop(guard);
        drop(bytes);
        drop(content);
        drop(local);
        if let Err(mut error) = frozen {
            database.finish_sync_execution(request.operation_id, Some(&error), false)?;
            error.operation_id = Some(request.operation_id);
            return Err(error);
        }
        Self::resume_local(
            database,
            paths,
            store,
            request.operation_id,
            archive,
            cancel,
        )
    }

    pub fn resume_local(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        id: Uuid,
        archive: &[u8],
        cancel: &CancellationToken,
    ) -> Result<SyncExecutionView, CommandError> {
        let plan = database.sync_execution_plan(id)?;
        let view = database.sync_execution_view(id)?;
        if matches!(
            view.status.status,
            crate::domain::operation::OperationStatus::Completed
                | crate::domain::operation::OperationStatus::Failed
                | crate::domain::operation::OperationStatus::Cancelled
        ) {
            return Ok(view);
        }
        let attempted = (|| {
            if view.abandon_requested || view.status.cancel_requested && view.remote.is_none() {
                database.begin_sync_abandon(id)?;
                if view.local.receipt.is_none() {
                    PortableExecutionService::rollback(
                        database,
                        paths,
                        store,
                        plan.import_execution.request.operation_id,
                    )?;
                }
                database.finish_sync_execution(id, None, true)?;
                return Ok(());
            }
            if !view.archive_frozen {
                sync_archive::ensure_published(paths, &plan.publication_plan, None)?;
            }
            let bytes = Zeroizing::new(sync_archive::read(paths, &plan.publication_plan)?);
            {
                let guard = database
                    .credential_write_lock
                    .try_lock()
                    .map_err(|_| CommandError::new(ErrorCode::LockBusy, "凭据正在变更"))?;
                let content = inspect_archive(
                    database,
                    store,
                    &guard,
                    cancel,
                    &bytes,
                    &plan.publication_plan.next.archive_sha256,
                )?;
                if content_hash(&content)? != plan.request.expected_content_sha256
                    || metadata_fingerprint(&content.snapshot)? != plan.expected_metadata_sha256
                {
                    return Err(changed());
                }
                database.mark_sync_archive_frozen(id)?;
            }
            PortableExecutionService::resume(
                database,
                paths,
                store,
                plan.import_execution.request.operation_id,
                archive,
                cancel,
            )?;
            let local =
                database.import_execution_view(plan.import_execution.request.operation_id)?;
            if local.receipt.is_none() {
                return Ok(());
            }
            checkpoint(cancel)?;
            RemotePublicationService::prepare(database, paths, &plan.publication_plan, &bytes)?;
            Ok(())
        })();
        database.finish_sync_execution(id, attempted.as_ref().err(), false)?;
        if let Err(mut error) = attempted {
            error.operation_id = Some(id);
            return Err(error);
        }
        database.sync_execution_view(id)
    }

    pub fn connection(
        database: &Database,
        store: &dyn CredentialStore,
        id: Uuid,
    ) -> Result<Option<UploadConnection>, CommandError> {
        let view = database.sync_execution_view(id)?;
        if view
            .remote
            .as_ref()
            .is_none_or(|journal| journal.stage.is_terminal())
        {
            return Ok(None);
        }
        let guard = database
            .credential_write_lock
            .try_lock()
            .map_err(|_| CommandError::new(ErrorCode::LockBusy, "凭据正在变更"))?;
        let source = &view.remote_source.download.source;
        let connection = match view.remote_source.protocol {
            SnapshotReadKind::Webdav => {
                UploadConnection::Webdav(super::webdav_probe_service::prepare_connection(
                    database,
                    store,
                    source.target_id,
                    source.expected_revision,
                )?)
            }
            SnapshotReadKind::S3 => {
                UploadConnection::S3(super::s3_probe_service::prepare_connection(
                    database,
                    store,
                    source.target_id,
                    source.expected_revision,
                )?)
            }
        };
        drop(guard);
        Ok(Some(connection))
    }

    pub async fn run(
        database: Arc<Database>,
        paths: &AppPaths,
        store: Arc<dyn CredentialStore>,
        webdav: &WebdavTransport,
        s3: &Arc<S3Transport>,
        connection: &UploadConnection,
        id: Uuid,
    ) -> Result<SyncExecutionView, CommandError> {
        let read_database = database.clone();
        let plan =
            tauri::async_runtime::spawn_blocking(move || read_database.sync_execution_plan(id))
                .await
                .map_err(|_| CommandError::internal("同步计划读取任务中断"))??;
        let remote = match connection {
            UploadConnection::Webdav(connection) => PublicationRemote::Webdav {
                transport: webdav,
                connection,
            },
            UploadConnection::S3(connection) => PublicationRemote::S3 {
                transport: s3,
                connection,
                archive_size: plan.publication_plan.next.archive_size,
            },
        };
        let outcome = RemotePublicationService::run_remote(
            database.clone(),
            paths,
            remote,
            plan.publication_plan.operation_id,
            &CancellationToken::new(),
            Some(store),
        )
        .await;
        tauri::async_runtime::spawn_blocking(move || {
            database.finish_sync_execution(id, outcome.as_ref().err(), false)?;
            outcome?;
            database.sync_execution_view(id)
        })
        .await
        .map_err(|_| CommandError::internal("同步结果保存任务中断"))?
    }

    pub fn abandon(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        id: Uuid,
    ) -> Result<SyncExecutionView, CommandError> {
        let plan = database.sync_execution_plan(id)?;
        let view = database.sync_execution_view(id)?;
        if view
            .remote
            .as_ref()
            .is_some_and(|journal| !journal.stage.is_terminal())
        {
            return Err(CommandError::new(
                ErrorCode::RecoveryRequired,
                "远端子操作仍有待确认结果，请取消并继续原操作恢复后再放弃",
            ));
        }
        if view.local.receipt.is_none() {
            database.begin_sync_abandon(id)?;
            PortableExecutionService::rollback(
                database,
                paths,
                store,
                plan.import_execution.request.operation_id,
            )?;
        } else {
            database.begin_sync_abandon(id)?;
        }
        database.finish_sync_execution(id, None, true)?;
        database.sync_execution_view(id)
    }
}

fn checkpoint(cancel: &CancellationToken) -> Result<(), CommandError> {
    if cancel.is_cancelled() {
        return Err(CommandError::new(
            ErrorCode::Cancelled,
            "双向同步已请求取消",
        ));
    }
    Ok(())
}
fn changed() -> CommandError {
    CommandError::new(
        ErrorCode::ExternalModified,
        "合并内容偏离审查，请重新预览并确认",
    )
}
