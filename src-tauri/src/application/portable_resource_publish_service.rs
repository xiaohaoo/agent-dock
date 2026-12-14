use super::export_safety_service::ExportSafetyService;
use crate::{
    domain::{
        CommandError, ErrorCode,
        portable_commit::{
            PortableMetadataCommitIntent, PortableMetadataCommitReceipt,
            PortableMetadataCommitRequest,
        },
        portable_import::PortableImportPlan,
        portable_preview::fingerprint,
        portable_resource_publish::{PortableResourcePublishPlan, ResourcePublishDirection},
        portable_snapshot::{MAX_RESOURCE_BYTES, MAX_RESOURCE_FILES, PortableSnapshot},
    },
    platform::{
        AppPaths, credential::CredentialStore, portable_resource_backup,
        portable_resource_publish::ResourcePublishSession,
        portable_resource_stage::ResourceStageWorkspace, snapshot_resources,
    },
    repository::{Database, ResourcePublishRecord},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use zeroize::Zeroize;

/// 共用受管发布锁和恢复方向，按预先登记的意图选择资源准备或元数据联合提交。
pub(crate) struct PortableResourcePublishService;
impl PortableResourcePublishService {
    pub fn prepare(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        operation_id: Uuid,
        backup_id: Uuid,
        stage_id: Uuid,
        cancel: &CancellationToken,
    ) -> Result<PortableResourcePublishPlan, CommandError> {
        Self::execute(
            database,
            paths,
            store,
            operation_id,
            Some((backup_id, stage_id)),
            None,
            false,
            cancel,
        )
    }

    pub fn resume(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        operation_id: Uuid,
        cancel: &CancellationToken,
    ) -> Result<PortableResourcePublishPlan, CommandError> {
        Self::execute(
            database,
            paths,
            store,
            operation_id,
            None,
            None,
            false,
            cancel,
        )
    }

    pub fn import(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        operation_id: Uuid,
        backup_id: Uuid,
        stage_id: Uuid,
        request: &PortableMetadataCommitRequest,
        cancel: &CancellationToken,
    ) -> Result<PortableMetadataCommitReceipt, CommandError> {
        request.validate()?;
        let replay =
            database.portable_metadata_import_replay(operation_id, backup_id, stage_id, request)?;
        Self::execute(
            database,
            paths,
            store,
            operation_id,
            if replay {
                None
            } else {
                Some((backup_id, stage_id))
            },
            if replay { None } else { Some(request) },
            false,
            cancel,
        )?;
        database
            .portable_resource_publish_record(operation_id)?
            .metadata_receipt
            .ok_or_else(|| CommandError::conflict("此导入已经回滚，未提交元数据"))
    }

    pub fn rollback(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        operation_id: Uuid,
    ) -> Result<PortableResourcePublishPlan, CommandError> {
        Self::execute(
            database,
            paths,
            store,
            operation_id,
            None,
            None,
            true,
            &CancellationToken::new(),
        )
    }

    fn execute(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        operation_id: Uuid,
        preparation: Option<(Uuid, Uuid)>,
        metadata_request: Option<&PortableMetadataCommitRequest>,
        should_rollback: bool,
        cancel: &CancellationToken,
    ) -> Result<PortableResourcePublishPlan, CommandError> {
        let _skill_guard = database
            .skill_recovery_lock
            .try_lock()
            .map_err(|_| busy())?;
        let credential_guard = database
            .credential_write_lock
            .try_lock()
            .map_err(|_| busy())?;
        let _backup_guard = database.backup_write_lock.try_lock().map_err(|_| busy())?;
        let (mut record, session) = if let Some((backup_id, stage_id)) = preparation {
            checkpoint(cancel)?;
            let backup = database.portable_resource_backup_plan(backup_id)?;
            let stage = database.portable_resource_stage_plan(stage_id)?;
            let session = ResourcePublishSession::acquire(paths, &backup, &stage)?;
            let directory_map = session.source_directories(&backup, &stage)?;
            let candidate =
                PortableResourcePublishPlan::build(operation_id, backup, stage, directory_map)?;
            let local = verify_source(database, paths, &candidate, cancel)?;
            let record = if let Some(request) = metadata_request {
                let intent =
                    PortableMetadataCommitIntent::build(request.clone(), &local, &candidate)?;
                let safety = ExportSafetyService::new(database, store, cancel, &credential_guard)?;
                inspect_commit(&safety, &intent, &local, &candidate)?;
                safety.verify(cancel)?;
                checkpoint(cancel)?;
                database.begin_portable_metadata_import(&candidate, &intent, &local)?
            } else {
                database.begin_portable_resource_publish(&candidate)?
            };
            (record, session)
        } else {
            let record = database.portable_resource_publish_record(operation_id)?;
            if record.is_terminal {
                if should_rollback && record.metadata_receipt.is_some() {
                    return Err(CommandError::conflict("导入已联合提交，不能只回滚资源文件"));
                }
                return terminal(record);
            }
            let session = match ResourcePublishSession::acquire(
                paths,
                &record.plan.backup,
                &record.plan.stage,
            ) {
                Ok(session) => session,
                Err(error) => {
                    database.finish_resource_publication(operation_id, Some(&error))?;
                    return Err(error);
                }
            };
            (record, session)
        };
        if should_rollback {
            record = database.request_resource_rollback(operation_id, false)?;
        }
        let attempted = if record.direction == ResourcePublishDirection::Forward {
            (|| {
                checkpoint(cancel)?;
                let safety = ExportSafetyService::new(database, store, cancel, &credential_guard)?;
                let workspace = ResourceStageWorkspace::open(paths, &record.plan.stage)?;
                // 所有恢复点和目标字节先通过检查，再开始第一次目录/文件改动。
                verify_backups(paths, store, &record.plan)?;
                workspace.verify_inventory(&record.plan.stage)?;
                for skill in &record.plan.stage.skill_list {
                    for file in &skill.file_list {
                        checkpoint(cancel)?;
                        safety
                            .guard
                            .inspect_bytes(workspace.read_file(skill.skill_id, file)?.bytes())?;
                    }
                }
                let local = verify_source(database, paths, &record.plan, cancel)?;
                if let Some(intent) = &record.metadata_intent {
                    inspect_commit(&safety, intent, &local, &record.plan)?;
                }
                safety.verify(cancel)?;
                Self::publish_files(
                    database,
                    paths,
                    store,
                    &session,
                    &record,
                    Some(&workspace),
                    cancel,
                )?;
                let local = verify_source(database, paths, &record.plan, cancel)?;
                safety.verify(cancel)?;
                checkpoint(cancel)?;
                session.verify_final(&record.plan, ResourcePublishDirection::Forward)?;
                // incoming 预算锁和所有目标锁保持到最终状态事务完成。
                if record.metadata_intent.is_some() {
                    database
                        .commit_portable_resource_import(operation_id, &local)
                        .map(|_| ())
                } else {
                    database.finish_resource_publication(operation_id, None)
                }
            })()
        } else {
            Self::restore(database, paths, store, &session, &record)
        };
        match attempted {
            Ok(()) => terminal(record),
            Err(error)
                if matches!(error.code, ErrorCode::Cancelled)
                    && record.direction == ResourcePublishDirection::Forward =>
            {
                // 必须先持久化方向；下次启动只能继续回滚，不可重新向前发布。
                record = database.request_resource_rollback(operation_id, true)?;
                if let Err(restore_error) = Self::restore(database, paths, store, &session, &record)
                {
                    database.finish_resource_publication(operation_id, Some(&restore_error))?;
                    return Err(restore_error);
                }
                Err(error)
            }
            Err(error) => {
                database.finish_resource_publication(operation_id, Some(&error))?;
                Err(error)
            }
        }
    }

    fn restore(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        session: &ResourcePublishSession<'_>,
        record: &ResourcePublishRecord,
    ) -> Result<(), CommandError> {
        // 回滚只依赖独立恢复点密钥；无关 Provider 凭据丢失不能阻止恢复原文件。
        verify_backups(paths, store, &record.plan)?;
        Self::publish_files(
            database,
            paths,
            store,
            session,
            record,
            None,
            &CancellationToken::new(),
        )?;
        database.finish_resource_publication(record.plan.operation_id, None)
    }

    fn publish_files(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        session: &ResourcePublishSession<'_>,
        record: &ResourcePublishRecord,
        workspace: Option<&ResourceStageWorkspace>,
        cancel: &CancellationToken,
    ) -> Result<(), CommandError> {
        let plan = &record.plan;
        let forward = record.direction == ResourcePublishDirection::Forward;
        let check = || {
            if forward {
                checkpoint(cancel)?;
            }
            database.resource_publish_checkpoint(plan.operation_id)
        };
        check()?;
        session.verify_current(plan)?;
        session.cleanup_temporaries(plan)?;
        let mut progress = 0;
        // 先删除不再保留的文件，随后完成目录形状转换，再写入新增/变化文件。
        for skill in &plan.stage.skill_list {
            let before = if forward {
                plan.before_file_map(skill.skill_id)
            } else {
                plan.after_file_map(skill.skill_id)
            };
            let after = if forward {
                plan.after_file_map(skill.skill_id)
            } else {
                plan.before_file_map(skill.skill_id)
            };
            for (path, file) in &before {
                if !after.contains_key(path) {
                    check()?;
                    session.remove_file(skill.skill_id, file)?;
                    progress += 1;
                    database.mark_resource_publish_progress(plan.operation_id, progress)?;
                }
            }
        }
        check()?;
        session.prepare_directories(plan, record.direction)?;
        for skill in &plan.stage.skill_list {
            let before = if forward {
                plan.before_file_map(skill.skill_id)
            } else {
                plan.after_file_map(skill.skill_id)
            };
            let after = if forward {
                plan.after_file_map(skill.skill_id)
            } else {
                plan.before_file_map(skill.skill_id)
            };
            for (path, file) in after {
                let old = before.get(path).copied();
                if old == Some(file) {
                    continue;
                }
                check()?;
                let content = if forward {
                    let staged = skill
                        .file_list
                        .iter()
                        .find(|entry| entry.source.relative_path == path)
                        .ok_or_else(|| CommandError::conflict("发布文件不属于暂存计划"))?;
                    workspace
                        .ok_or_else(|| CommandError::internal("发布缺少暂存会话"))?
                        .read_file(skill.skill_id, staged)?
                } else {
                    let backup = plan
                        .backup
                        .file_list
                        .iter()
                        .find(|entry| {
                            entry.skill_id == skill.skill_id && entry.source.relative_path == path
                        })
                        .ok_or_else(|| CommandError::conflict("回滚文件缺少恢复点"))?;
                    portable_resource_backup::read_for_resource_restore(paths, store, backup)?
                };
                session.write_file(
                    plan,
                    record.direction,
                    skill.skill_id,
                    old,
                    file,
                    content.bytes(),
                )?;
                progress += 1;
                database.mark_resource_publish_progress(plan.operation_id, progress)?;
            }
        }
        check()?;
        session.verify_final(plan, record.direction)
    }
}

fn verify_backups(
    paths: &AppPaths,
    store: &dyn CredentialStore,
    plan: &PortableResourcePublishPlan,
) -> Result<(), CommandError> {
    for file in &plan.backup.file_list {
        portable_resource_backup::read_for_resource_restore(paths, store, file)?;
    }
    Ok(())
}
fn inspect_commit(
    safety: &ExportSafetyService<'_>,
    intent: &PortableMetadataCommitIntent,
    local: &PortableSnapshot,
    resource: &PortableResourcePublishPlan,
) -> Result<(), CommandError> {
    intent.verify_source(local, resource)?;
    safety.guard.inspect_json(
        &serde_json::to_value(&intent.request)
            .map_err(|_| CommandError::internal("导入提交内容检查编码失败"))?,
    )?;
    let mut plan = PortableImportPlan::build(
        &intent.request.incoming,
        local,
        &intent.request.selection_list,
    )?;
    plan.rebase_versions(local, &intent.request.incoming)?;
    safety.guard.inspect_json(
        &serde_json::to_value(&plan.snapshot)
            .map_err(|_| CommandError::internal("导入目标内容检查编码失败"))?,
    )
}

fn verify_source(
    database: &Database,
    paths: &AppPaths,
    plan: &PortableResourcePublishPlan,
    cancel: &CancellationToken,
) -> Result<PortableSnapshot, CommandError> {
    let mut current = database.collect_portable_metadata()?;
    for skill in &mut current.skill_list {
        checkpoint(cancel)?;
        if let Some(source) = plan
            .backup
            .source_list
            .iter()
            .find(|entry| entry.skill_id == skill.id)
        {
            skill.file_list = source.file_list.clone();
        } else {
            let mut captured = snapshot_resources::capture_skill(
                paths,
                skill.id,
                &skill.content_hash,
                MAX_RESOURCE_FILES,
                MAX_RESOURCE_BYTES,
                || checkpoint(cancel),
            )?;
            for body in captured.content_map.values_mut() {
                body.zeroize();
            }
            skill.file_list = captured.file_list;
        }
    }
    if fingerprint(&current)? != plan.stage.source_snapshot_sha256 {
        return Err(CommandError::new(
            ErrorCode::ExternalModified,
            "资源发布来源快照已变化，请重新核验",
        ));
    }
    Ok(current)
}
fn terminal(record: ResourcePublishRecord) -> Result<PortableResourcePublishPlan, CommandError> {
    if record.was_cancelled {
        return Err(CommandError::new(
            ErrorCode::Cancelled,
            "资源发布已取消并恢复原文件",
        ));
    }
    Ok(record.plan)
}
fn checkpoint(cancel: &CancellationToken) -> Result<(), CommandError> {
    if cancel.is_cancelled() {
        Err(CommandError::new(
            ErrorCode::Cancelled,
            "资源发布已请求取消",
        ))
    } else {
        Ok(())
    }
}
fn busy() -> CommandError {
    CommandError::new(ErrorCode::LockBusy, "资源或凭据正在变更，请稍后重试")
}
