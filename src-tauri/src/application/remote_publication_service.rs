use crate::{
    domain::{CommandError, ErrorCode, remote_index::*, sync_target::SyncTargetConfig},
    platform::{AppPaths, sync_archive},
    repository::{Database, PublicationLease},
    sync::{
        s3::{S3Connection, S3ObjectKey, S3Transport},
        webdav::{
            PublishCondition, WebdavConnection, WebdavDownload, WebdavFailure, WebdavObjectKey,
            WebdavTransport,
        },
    },
};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub(crate) struct RemotePublicationService;

impl RemotePublicationService {
    pub(crate) fn prepare(
        database: &Database,
        paths: &AppPaths,
        plan: &RemotePublicationPlan,
        archive: &[u8],
    ) -> Result<PublicationJournal, CommandError> {
        plan.validate()?;
        plan.verify_archive(archive)?;
        let journal = database.prepare_remote_publication(plan)?;
        if journal.stage.is_terminal() {
            return Ok(journal);
        }
        let prepared = (|| {
            sync_archive::ensure_published(paths, plan, Some(archive))?;
            database.mark_remote_archive_ready(plan.operation_id)
        })();
        if let Err(error) = &prepared {
            database.defer_remote_archive(plan.operation_id, &error.code)?;
        }
        prepared
    }

    pub(crate) async fn read_head(
        transport: &WebdavTransport,
        connection: &WebdavConnection,
        cancel: &CancellationToken,
    ) -> Result<Option<RemoteHead>, CommandError> {
        PublicationRemote::Webdav {
            transport,
            connection,
        }
        .read_head(cancel)
        .await
    }

    /// 仅供完整快照编排调用；此层核验载荷哈希，不替代 ADSN/1 内容和秘密排除校验。
    pub(crate) async fn run(
        database: Arc<Database>,
        paths: &AppPaths,
        transport: &WebdavTransport,
        connection: &WebdavConnection,
        operation_id: Uuid,
        cancel: &CancellationToken,
    ) -> Result<PublicationJournal, CommandError> {
        Self::run_with_credentials(
            database,
            paths,
            transport,
            connection,
            operation_id,
            cancel,
            None,
        )
        .await
    }

    pub(crate) async fn run_with_credentials(
        database: Arc<Database>,
        paths: &AppPaths,
        transport: &WebdavTransport,
        connection: &WebdavConnection,
        operation_id: Uuid,
        cancel: &CancellationToken,
        credential_store: Option<Arc<dyn crate::platform::credential::CredentialStore>>,
    ) -> Result<PublicationJournal, CommandError> {
        Self::run_remote(
            database,
            paths,
            PublicationRemote::Webdav {
                transport,
                connection,
            },
            operation_id,
            cancel,
            credential_store,
        )
        .await
    }

    pub(crate) async fn run_remote(
        database: Arc<Database>,
        paths: &AppPaths,
        remote: PublicationRemote<'_>,
        operation_id: Uuid,
        cancel: &CancellationToken,
        credential_store: Option<Arc<dyn crate::platform::credential::CredentialStore>>,
    ) -> Result<PublicationJournal, CommandError> {
        let read_database = database.clone();
        let paths = paths.clone();
        let (journal, config, archive) = tauri::async_runtime::spawn_blocking(move || {
            let mut journal = read_database.remote_publication_journal(operation_id)?;
            if journal.stage.is_terminal() {
                return Ok((journal, None, Vec::new()));
            }
            let (target, revision) = read_database.sync_target_record(journal.plan.target_id)?;
            if revision != journal.plan.target_revision {
                return Err(CommandError::conflict("同步目标与发布计划不一致"));
            }
            let cancelled = read_database
                .operation_status(operation_id)?
                .cancel_requested;
            if cancelled
                && !journal.index_write_started
                && journal.stage != PublicationStage::UploadingArchive
            {
                return Ok((journal, Some(target.config), Vec::new()));
            }
            let archive = (|| {
                if journal.local_archive_state != LocalArchiveState::Ready {
                    sync_archive::ensure_published(&paths, &journal.plan, None)?;
                    journal = read_database.mark_remote_archive_ready(operation_id)?;
                }
                sync_archive::read(&paths, &journal.plan)
            })();
            if let Err(error) = &archive {
                read_database.defer_remote_archive(operation_id, &error.code)?;
            }
            Ok((journal, Some(target.config), archive?))
        })
        .await
        .map_err(|_| CommandError::internal("发布计划读取任务意外中断"))??;
        if journal.stage.is_terminal() {
            return Ok(journal);
        }
        if !config
            .as_ref()
            .is_some_and(|config| remote.matches_target(config))
        {
            return Err(CommandError::conflict("远端连接与发布目标不一致"));
        }
        let claim_database = database.clone();
        let lease = tauri::async_runtime::spawn_blocking(move || {
            claim_database.claim_remote_publication(operation_id)
        })
        .await
        .map_err(|_| CommandError::internal("远端发布登记任务意外中断"))??;
        let mut execution = PublicationExecution {
            database,
            remote,
            cancel,
            lease,
            credential_store,
        };
        execution
            .checkpoint(execution.lease.journal.clone(), false)
            .await?;
        if execution.lease.journal.stage == PublicationStage::Cancelled {
            return Ok(execution.lease.journal);
        }
        if let Err(error) = execution.publish(&archive).await {
            let mut next = execution.lease.journal.clone();
            let recovery_required;
            if matches!(error.code, ErrorCode::Conflict) {
                next.stage = PublicationStage::Conflict;
                recovery_required = false;
            } else if matches!(error.code, ErrorCode::Cancelled)
                && !next.index_write_started
                && next.stage != PublicationStage::UploadingArchive
            {
                next.stage = PublicationStage::Cancelled;
                recovery_required = false;
            } else if !next.archive_write_started
                && !next.index_write_started
                && next.archive_etag.is_none()
            {
                next.stage = PublicationStage::Failed;
                recovery_required = false;
            } else {
                recovery_required = true;
            }
            next.error_code = Some(error.code);
            execution.checkpoint(next, recovery_required).await?;
        }
        Ok(execution.lease.journal)
    }
}

struct PublicationExecution<'a> {
    database: Arc<Database>,
    remote: PublicationRemote<'a>,
    cancel: &'a CancellationToken,
    lease: PublicationLease,
    credential_store: Option<Arc<dyn crate::platform::credential::CredentialStore>>,
}

impl PublicationExecution<'_> {
    async fn checkpoint(
        &mut self,
        next: PublicationJournal,
        recovery_required: bool,
    ) -> Result<(), CommandError> {
        let database = self.database.clone();
        let lease = self.lease.clone();
        let credential_store = self.credential_store.clone();
        self.lease = tauri::async_runtime::spawn_blocking(move || {
            if let Some(store) = credential_store {
                super::export_safety_service::ExportSafetyService::json(
                    &database,
                    store.as_ref(),
                    || Ok(next.clone()),
                )?;
            }
            database.checkpoint_remote_publication(&lease, &next, recovery_required)
        })
        .await
        .map_err(|_| CommandError::internal("远端发布阶段保存任务意外中断"))??;
        Ok(())
    }

    async fn verify_remote_archive(&self) -> Result<WebdavEtag, CommandError> {
        let object = self
            .remote
            .get_object(
                &WebdavObjectKey::Snapshot(self.lease.journal.plan.next.snapshot_id),
                None,
                self.cancel,
            )
            .await
            .map_err(|failure| failure.error)?
            .ok_or_else(|| {
                CommandError::new(
                    ErrorCode::RecoveryRequired,
                    "远端索引引用的归档暂不可用，保留发布依据",
                )
            })?;
        self.lease.journal.plan.verify_archive(&object.byte_array)?;
        object.etag.require_strong()?;
        Ok(object.etag)
    }

    async fn publish(&mut self, archive: &[u8]) -> Result<(), CommandError> {
        let observed = self.remote.read_head(self.cancel).await?;
        let plan = self.lease.journal.plan.clone();
        // 索引已是本次提交时仅核验，不重复发送 PUT；数据库终态失败也走同一路径。
        if let Some(head) = &observed {
            if head.index == plan.next {
                let archive_etag = self.verify_remote_archive().await?;
                let mut next = self.lease.journal.clone();
                next.archive_etag = Some(archive_etag);
                next.index_etag = Some(head.etag.clone());
                next.index_write_started = true;
                next.stage = PublicationStage::Completed;
                next.error_code = None;
                self.checkpoint(next, false).await?;
                return Ok(());
            }
        }
        if observed != plan.base || self.lease.journal.index_etag.is_some() {
            return Err(CommandError::conflict(
                "远端索引已偏离原预览或已确认的发布结果，请重新预览",
            ));
        }
        let object = self
            .remote
            .get_object(
                &WebdavObjectKey::Snapshot(plan.next.snapshot_id),
                None,
                self.cancel,
            )
            .await
            .map_err(|failure| failure.error)?;
        let archive_etag = if let Some(object) = object {
            plan.verify_archive(&object.byte_array)?;
            object.etag.require_strong()?;
            object.etag
        } else {
            if self.cancel.is_cancelled() && !self.lease.journal.index_write_started {
                return Err(CommandError::new(
                    ErrorCode::Cancelled,
                    "远端发布已在写入前取消",
                ));
            }
            // 任何远端写入都必须在发送前登记；失败或进程中断后据此先核验远端。
            let mut next = self.lease.journal.clone();
            next.stage = PublicationStage::UploadingArchive;
            next.archive_write_started = true;
            next.error_code = None;
            self.checkpoint(next, false).await?;
            if self.lease.journal.stage == PublicationStage::Cancelled {
                return Ok(());
            }
            match self
                .remote
                .put_object(
                    &WebdavObjectKey::Snapshot(plan.next.snapshot_id),
                    archive.to_vec(),
                    PublishCondition::Create,
                    &CancellationToken::new(),
                )
                .await
            {
                Ok(etag) => etag,
                Err(failure) => {
                    // 创建竞争的 412 也先留待 GET 核验，不能把已存在的同内容归档当作失败重传。
                    return Err(
                        if failure.remote_may_have_changed
                            || matches!(failure.error.code, ErrorCode::Conflict)
                        {
                            CommandError::new(
                                ErrorCode::RecoveryRequired,
                                "归档上传结果需要重新核验，未自动重试",
                            )
                        } else {
                            failure.error
                        },
                    );
                }
            }
        };
        let mut next = self.lease.journal.clone();
        next.archive_etag = Some(archive_etag);
        // 恢复索引未知结果时，不能因重新核验归档而退回可取消阶段。
        next.stage = if next.index_write_started {
            PublicationStage::PublishingIndex
        } else {
            PublicationStage::ArchiveUploaded
        };
        next.error_code = None;
        self.checkpoint(next, false).await?;
        if self.lease.journal.stage == PublicationStage::Cancelled {
            return Ok(());
        }
        if self.cancel.is_cancelled() && !self.lease.journal.index_write_started {
            return Err(CommandError::new(
                ErrorCode::Cancelled,
                "远端发布已在索引提交前取消",
            ));
        }
        let mut next = self.lease.journal.clone();
        next.stage = PublicationStage::PublishingIndex;
        next.index_write_started = true;
        self.checkpoint(next, false).await?;
        if self.lease.journal.stage == PublicationStage::Cancelled {
            return Ok(());
        }
        let condition = plan
            .base
            .as_ref()
            .map(|head| PublishCondition::Replace(head.etag.clone()))
            .unwrap_or(PublishCondition::Create);
        let index_etag = self
            .remote
            .put_object(
                &WebdavObjectKey::Index,
                plan.next.encode()?,
                condition,
                &CancellationToken::new(),
            )
            .await
            .map_err(|failure| failure.error)?;
        let mut next = self.lease.journal.clone();
        next.index_etag = Some(index_etag.clone());
        next.stage = PublicationStage::IndexPublished;
        self.checkpoint(next, false).await?;
        let readback = self
            .remote
            .get_object(&WebdavObjectKey::Index, Some(&index_etag), self.cancel)
            .await
            .map_err(|failure| failure.error)?
            .ok_or_else(|| {
                CommandError::new(ErrorCode::RecoveryRequired, "发布后的索引暂不可读取")
            })?;
        if RemoteIndex::decode(&readback.byte_array)? != plan.next || readback.etag != index_etag {
            return Err(CommandError::conflict(
                "发布后的索引与提交依据不一致，请重新预览",
            ));
        }
        let archive_etag = self.verify_remote_archive().await?;
        let mut next = self.lease.journal.clone();
        next.archive_etag = Some(archive_etag);
        next.stage = PublicationStage::Completed;
        next.error_code = None;
        self.checkpoint(next, false).await
    }
}

/// 只统一发布状态机需要的两类对象，不开放任意网络地址、对象键或请求选项。
pub(crate) enum PublicationRemote<'a> {
    Webdav {
        transport: &'a WebdavTransport,
        connection: &'a WebdavConnection,
    },
    S3 {
        transport: &'a Arc<S3Transport>,
        connection: &'a S3Connection,
        archive_size: u64,
    },
}
impl PublicationRemote<'_> {
    pub fn matches_target(&self, config: &SyncTargetConfig) -> bool {
        match self {
            Self::Webdav { connection, .. } => connection.matches_target(config),
            Self::S3 { connection, .. } => connection.matches_target(config),
        }
    }
    pub async fn get_object(
        &self,
        key: &WebdavObjectKey,
        etag: Option<&WebdavEtag>,
        cancel: &CancellationToken,
    ) -> Result<Option<WebdavDownload>, WebdavFailure> {
        match self {
            Self::Webdav {
                transport,
                connection,
            } => transport.get_object(connection, key, etag, cancel).await,
            Self::S3 {
                transport,
                connection,
                archive_size,
            } => {
                let key = match key {
                    WebdavObjectKey::Index => S3ObjectKey::Index,
                    WebdavObjectKey::Snapshot(id) => S3ObjectKey::Snapshot {
                        snapshot_id: *id,
                        expected_size: *archive_size,
                    },
                };
                transport
                    .get_object(connection, &key, etag, cancel)
                    .await
                    .map(|object| {
                        object.map(|object| WebdavDownload {
                            byte_array: object.byte_array,
                            etag: object.etag,
                        })
                    })
                    .map_err(|error| WebdavFailure {
                        error: error.error,
                        remote_may_have_changed: error.remote_may_have_changed,
                    })
            }
        }
    }
    pub async fn put_object(
        &self,
        key: &WebdavObjectKey,
        bytes: Vec<u8>,
        condition: PublishCondition,
        cancel: &CancellationToken,
    ) -> Result<WebdavEtag, WebdavFailure> {
        match self {
            Self::Webdav {
                transport,
                connection,
            } => {
                transport
                    .put_object(connection, key, bytes, condition, cancel)
                    .await
            }
            Self::S3 {
                transport,
                connection,
                archive_size,
            } => {
                let key = match key {
                    WebdavObjectKey::Index => S3ObjectKey::Index,
                    WebdavObjectKey::Snapshot(id) => S3ObjectKey::Snapshot {
                        snapshot_id: *id,
                        expected_size: *archive_size,
                    },
                };
                transport
                    .put_object(connection, &key, bytes, condition, cancel)
                    .await
                    .map_err(|error| WebdavFailure {
                        error: error.error,
                        remote_may_have_changed: error.remote_may_have_changed,
                    })
            }
        }
    }

    pub async fn delete_object(
        &self,
        key: &WebdavObjectKey,
        expected: &WebdavEtag,
        cancel: &CancellationToken,
    ) -> Result<(), WebdavFailure> {
        match self {
            Self::Webdav {
                transport,
                connection,
            } => {
                transport
                    .delete_object(connection, key, expected, cancel)
                    .await
            }
            Self::S3 {
                transport,
                connection,
                archive_size,
            } => {
                let key = match key {
                    WebdavObjectKey::Index => {
                        return Err(WebdavFailure {
                            error: CommandError::invalid("远端清理不允许删除索引"),
                            remote_may_have_changed: false,
                        });
                    }
                    WebdavObjectKey::Snapshot(id) => S3ObjectKey::Snapshot {
                        snapshot_id: *id,
                        expected_size: *archive_size,
                    },
                };
                transport
                    .delete_object(connection, &key, expected, cancel)
                    .await
                    .map_err(|error| WebdavFailure {
                        error: error.error,
                        remote_may_have_changed: error.remote_may_have_changed,
                    })
            }
        }
    }
    pub async fn read_head(
        &self,
        cancel: &CancellationToken,
    ) -> Result<Option<crate::domain::remote_index::RemoteHead>, CommandError> {
        self.get_object(&WebdavObjectKey::Index, None, cancel)
            .await
            .map_err(|error| error.error)?
            .map(|object| {
                let head = crate::domain::remote_index::RemoteHead {
                    index: crate::domain::remote_index::RemoteIndex::decode(&object.byte_array)?,
                    etag: object.etag,
                };
                head.validate()?;
                Ok(head)
            })
            .transpose()
    }
}
