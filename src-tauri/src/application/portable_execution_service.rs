use super::{
    export_safety_service::ExportSafetyService,
    portable_import_service::{PortableImportPreparation, PortableImportService},
    portable_preview_service::PortablePreviewStore,
    portable_resource_backup_service::PortableResourceBackupService,
    portable_resource_publish_service::PortableResourcePublishService,
    portable_resource_stage_service::PortableResourceStageService,
    portable_snapshot_service::PortableSnapshotService,
};
use crate::{
    domain::{
        CommandError, ErrorCode,
        portable_commit::PortableMetadataCommitRequest,
        portable_execution::*,
        portable_import::{PortableImportPlan, PortableImportPlanRequest},
        portable_preview::{PortableObjectKind, ReassociationReason, fingerprint},
    },
    platform::{AppPaths, credential::CredentialStore},
    repository::Database,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[derive(Clone, Default)]
pub(crate) struct PortableImportRuntime(Arc<Mutex<Option<(Uuid, CancellationToken)>>>);

pub(crate) struct ImportLease {
    runtime: PortableImportRuntime,
    pub cancel: CancellationToken,
}
impl PortableImportRuntime {
    pub fn reserve(&self, id: Uuid) -> Result<ImportLease, CommandError> {
        if id.get_version_num() != 4 {
            return Err(CommandError::invalid("导入操作 ID 必须为 UUID v4"));
        }
        let mut active = self
            .0
            .lock()
            .map_err(|_| CommandError::internal("导入任务锁不可用"))?;
        if active.is_some() {
            return Err(CommandError::new(
                ErrorCode::OperationInProgress,
                "已有完整导入执行或审查正在运行",
            ));
        }
        let cancel = CancellationToken::new();
        *active = Some((id, cancel.clone()));
        Ok(ImportLease {
            runtime: self.clone(),
            cancel,
        })
    }
    pub fn cancel(&self, id: Uuid) -> Result<(), CommandError> {
        if let Some((active, cancel)) = &*self
            .0
            .lock()
            .map_err(|_| CommandError::internal("导入任务锁不可用"))?
        {
            if *active == id {
                cancel.cancel();
            }
        }
        Ok(())
    }
}
impl Drop for ImportLease {
    fn drop(&mut self) {
        if let Ok(mut active) = self.runtime.0.lock() {
            *active = None;
        }
    }
}

pub(crate) struct PortableExecutionService;
impl PortableExecutionService {
    pub fn review(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        previews: &PortablePreviewStore,
        request: &PortableImportPlanRequest,
        archive: &[u8],
        cancel: &CancellationToken,
    ) -> Result<PortableImportReview, CommandError> {
        let preparation = PortableImportService::prepare(
            database, paths, store, previews, request, archive, cancel,
        )?;
        build_review(database, &preparation)
    }

    pub fn start(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        previews: &PortablePreviewStore,
        request: &PortableImportExecuteRequest,
        archive: &[u8],
        cancel: &CancellationToken,
    ) -> Result<PortableImportExecutionView, CommandError> {
        request.validate()?;
        if let Some(record) = database.import_execution(request.operation_id)? {
            if fingerprint(&record.request)? != fingerprint(request)? {
                return Err(CommandError::new(
                    ErrorCode::OperationIdConflict,
                    "导入操作 ID 已绑定其他选择或授权",
                ));
            }
            return Self::resume(
                database,
                paths,
                store,
                request.operation_id,
                archive,
                cancel,
            );
        }
        let (record, local, content) =
            Self::prepare(database, paths, store, previews, request, archive, cancel)?;
        if !request.plan.selection_list.iter().any(|selection| {
            selection.choice == crate::domain::portable_import::PortableImportChoice::UseIncoming
        }) {
            return Err(CommandError::invalid("没有选择需要导入的对象"));
        }
        let guard = database
            .credential_write_lock
            .try_lock()
            .map_err(|_| CommandError::new(ErrorCode::LockBusy, "凭据正在变更"))?;
        let safety = ExportSafetyService::new(database, store, cancel, &guard)?;
        safety.guard.inspect_json(
            &serde_json::to_value(&record)
                .map_err(|_| CommandError::internal("导入计划检查编码失败"))?,
        )?;
        safety.verify(cancel)?;
        checkpoint(cancel)?;
        database.begin_import_execution(&record, &local.snapshot)?;
        drop(safety);
        drop(guard);
        drop(local);
        drop(content);
        Self::resume(
            database,
            paths,
            store,
            request.operation_id,
            archive,
            cancel,
        )
    }

    /// 生成受审查授权约束的候选记录，不写入数据库或发布文件；供联合登记复用。
    pub(crate) fn prepare(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        previews: &PortablePreviewStore,
        request: &PortableImportExecuteRequest,
        archive: &[u8],
        cancel: &CancellationToken,
    ) -> Result<
        (
            PortableImportExecution,
            super::portable_snapshot_service::PortableSnapshotContent,
            super::portable_snapshot_service::PortableSnapshotContent,
        ),
        CommandError,
    > {
        request.validate()?;
        let preparation = PortableImportService::prepare(
            database,
            paths,
            store,
            previews,
            &request.plan,
            archive,
            cancel,
        )?;
        let review = build_review(database, &preparation)?;
        if request.review_sha256 != review.review_sha256
            || request.credential_owner_set != review.credential_owner_set
            || request.project_directory_map != review.project_directory_map
            || (!review.unlinked_item_list.is_empty() && !request.accept_unlinked_credentials)
        {
            return Err(CommandError::conflict(
                "请重新审查选择并逐项确认凭据保留、项目逻辑目录和缺失凭据",
            ));
        }
        let mut record = PortableImportExecution {
            action: "portable_import_execute".into(),
            identity_sha256: String::new(),
            request: request.clone(),
            commit_request: PortableMetadataCommitRequest {
                incoming: preparation.incoming_snapshot,
                selection_list: request.plan.selection_list.clone(),
                credential_owner_set: request.credential_owner_set.clone(),
                project_directory_map: request.project_directory_map.clone(),
            },
            credential_inventory_sha256: fingerprint(&database.export_credential_inventory()?)?,
            backup_id: Uuid::new_v4(),
            stage_id: Uuid::new_v4(),
            publication_id: Uuid::new_v4(),
        };
        record.identity_sha256 = record.identity()?;
        let local = PortableSnapshotService::capture(database, paths, cancel, |_, _| {})?;
        // 完整父记录进入 SQLite 前也须经过共享秘密检查，不能只依赖稍后的资源阶段。
        let guard = database
            .credential_write_lock
            .try_lock()
            .map_err(|_| CommandError::new(ErrorCode::LockBusy, "凭据正在变更"))?;
        let safety = ExportSafetyService::new(database, store, cancel, &guard)?;
        safety.guard.inspect_json(
            &serde_json::to_value(&record)
                .map_err(|_| CommandError::internal("导入计划检查编码失败"))?,
        )?;
        safety.verify(cancel)?;
        checkpoint(cancel)?;
        Ok((record, local, preparation.content))
    }

    pub fn resume(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        id: Uuid,
        archive: &[u8],
        cancel: &CancellationToken,
    ) -> Result<PortableImportExecutionView, CommandError> {
        database.verify_sync_local_gate(id)?;
        let record = database
            .import_execution(id)?
            .ok_or_else(|| CommandError::not_found("导入操作不存在"))?;
        let view = database.import_execution_view(id)?;
        if view.receipt.is_some() {
            database.finish_import_execution(id, "committed", None)?;
            return database.import_execution_view(id);
        }
        if matches!(
            view.status.status,
            crate::domain::operation::OperationStatus::Cancelled
                | crate::domain::operation::OperationStatus::RolledBack
        ) {
            return Ok(view);
        }
        let attempted = (|| {
            if view.publication_started {
                if view.status.cancel_requested {
                    let _ = database.request_operation_cancel(record.publication_id);
                }
                PortableResourcePublishService::resume(
                    database,
                    paths,
                    store,
                    record.publication_id,
                    cancel,
                )?;
                return Ok(());
            }
            database.import_execution_checkpoint(id, 0)?;
            checkpoint(cancel)?;
            if archive.is_empty() {
                return Err(CommandError::invalid(
                    "准备阶段中断，请重新选择 SHA-256 相同的完整归档",
                ));
            }
            let (_, incoming) = PortableSnapshotService::decode(
                archive,
                &record.request.plan.archive_sha256,
                cancel,
            )?;
            if fingerprint(&incoming.snapshot)? != fingerprint(&record.commit_request.incoming)? {
                return Err(CommandError::new(
                    ErrorCode::ExternalModified,
                    "重选归档的来件内容与已确认操作不同",
                ));
            }
            let local = PortableSnapshotService::capture(database, paths, cancel, |_, _| {})?;
            database.verify_import_execution_baseline(&record, &local.snapshot)?;
            let plan = PortableImportPlan::build(
                &record.commit_request.incoming,
                &local.snapshot,
                &record.commit_request.selection_list,
            )?;
            {
                let guard = database
                    .credential_write_lock
                    .try_lock()
                    .map_err(|_| CommandError::new(ErrorCode::LockBusy, "凭据正在变更"))?;
                let safety = ExportSafetyService::new(database, store, cancel, &guard)?;
                safety.guard.inspect_json(
                    &serde_json::to_value(&record)
                        .map_err(|_| CommandError::internal("导入计划检查编码失败"))?,
                )?;
                safety.guard.inspect_json(
                    &serde_json::to_value(&plan.snapshot)
                        .map_err(|_| CommandError::internal("导入目标检查编码失败"))?,
                )?;
                for content in incoming.resource_map.values() {
                    checkpoint(cancel)?;
                    safety.guard.inspect_bytes(content)?;
                }
                safety.verify(cancel)?;
            }
            PortableResourceBackupService::prepare(
                database,
                paths,
                store,
                record.backup_id,
                &local.snapshot,
                &plan,
                cancel,
            )?;
            database.import_execution_checkpoint(id, 1)?;
            checkpoint(cancel)?;
            PortableResourceStageService::prepare(
                database,
                paths,
                store,
                record.stage_id,
                &local.snapshot,
                &plan,
                &incoming.resource_map,
                cancel,
            )?;
            database.import_execution_checkpoint(id, 2)?;
            checkpoint(cancel)?;
            PortableResourcePublishService::import(
                database,
                paths,
                store,
                record.publication_id,
                record.backup_id,
                record.stage_id,
                &record.commit_request,
                cancel,
            )?;
            Ok(())
        })();
        Self::finish(database, id, attempted)
    }

    pub fn rollback(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        id: Uuid,
    ) -> Result<PortableImportExecutionView, CommandError> {
        let record = database
            .import_execution(id)?
            .ok_or_else(|| CommandError::not_found("导入操作不存在"))?;
        let view = database.import_execution_view(id)?;
        if view.receipt.is_some() {
            return Err(CommandError::conflict("完整导入已提交，不能单独回滚文件"));
        }
        if matches!(
            view.status.status,
            crate::domain::operation::OperationStatus::Cancelled
                | crate::domain::operation::OperationStatus::RolledBack
        ) {
            return Ok(view);
        }
        if view.publication_started {
            PortableResourcePublishService::rollback(
                database,
                paths,
                store,
                record.publication_id,
            )?;
        }
        database.finish_import_execution(id, "rolled_back", None)?;
        database.import_execution_view(id)
    }

    fn finish(
        database: &Database,
        id: Uuid,
        attempted: Result<(), CommandError>,
    ) -> Result<PortableImportExecutionView, CommandError> {
        let view = database.import_execution_view(id)?;
        if view.receipt.is_some() {
            database.finish_import_execution(id, "committed", None)?;
            return database.import_execution_view(id);
        }
        let record = database
            .import_execution(id)?
            .ok_or_else(|| CommandError::not_found("导入操作不存在"))?;
        let publication = if !view.publication_started {
            None
        } else {
            Some(database.portable_resource_publish_record(record.publication_id)?)
        };
        let status = if publication.as_ref().is_some_and(|value| value.is_terminal) {
            if publication
                .as_ref()
                .is_some_and(|value| value.was_cancelled)
            {
                "cancelled"
            } else {
                "rolled_back"
            }
        } else if publication.is_none()
            && attempted
                .as_ref()
                .err()
                .is_some_and(|error| matches!(error.code, ErrorCode::Cancelled))
        {
            "cancelled"
        } else {
            "recovery_required"
        };
        database.finish_import_execution(id, status, attempted.as_ref().err())?;
        if let Err(mut error) = attempted {
            error.operation_id = Some(id);
            return Err(error);
        }
        database.import_execution_view(id)
    }
}

pub(super) fn build_review(
    database: &Database,
    preparation: &PortableImportPreparation,
) -> Result<PortableImportReview, CommandError> {
    let inventory = database.portable_preview_credentials()?;
    let selected_set = preparation
        .selected_item_list
        .iter()
        .map(|item| (item.kind, item.identity.as_str()))
        .collect::<BTreeSet<_>>();
    let credential_owner_set = inventory
        .slot_list
        .iter()
        .filter_map(|slot| {
            let kind = match slot.owner_kind.as_str() {
                "provider" => PortableObjectKind::Provider,
                "mcp" => PortableObjectKind::Mcp,
                _ => return None,
            };
            selected_set
                .contains(&(kind, slot.owner_id.to_string().as_str()))
                .then_some((kind, slot.owner_id))
        })
        .collect::<BTreeSet<_>>();
    let project_directory_map = preparation
        .content
        .snapshot
        .project_list
        .iter()
        .filter(|project| {
            selected_set.contains(&(PortableObjectKind::Project, project.id.to_string().as_str()))
        })
        .map(|project| (project.id, project.directory_id.clone()))
        .collect::<BTreeMap<_, _>>();
    let unlinked_item_list = preparation
        .selected_item_list
        .iter()
        .filter(|item| {
            matches!(
                item.kind,
                PortableObjectKind::Provider | PortableObjectKind::Mcp
            ) && item.reassociation_list.iter().any(|requirement| {
                matches!(
                    requirement.reason,
                    ReassociationReason::MissingLocal
                        | ReassociationReason::MissingSlot
                        | ReassociationReason::ConnectionChanged
                        | ReassociationReason::Pending
                )
            })
        })
        .cloned()
        .collect::<Vec<_>>();
    let review_sha256 = fingerprint(&(
        &preparation.plan_sha256,
        &preparation.selection_sha256,
        &credential_owner_set,
        &project_directory_map,
        &unlinked_item_list,
    ))?;
    Ok(PortableImportReview {
        review_sha256,
        object_count: preparation.selected_item_list.len(),
        credential_owner_set,
        project_directory_map,
        unlinked_item_list,
    })
}
fn checkpoint(cancel: &CancellationToken) -> Result<(), CommandError> {
    if cancel.is_cancelled() {
        Err(CommandError::new(ErrorCode::Cancelled, "完整导入已取消"))
    } else {
        Ok(())
    }
}
