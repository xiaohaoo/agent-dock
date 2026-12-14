use super::authorization::ProjectPublicationAuthorization;
use super::*;
use crate::{
    domain::{ConfigRecoveryRequest, backup::ToolRestorePointKind, project::ProjectApplyResult},
    platform::{
        AppPaths, backup,
        filesystem::{self, FilePublishPlan},
    },
};

impl ProjectProjectionService {
    pub(crate) fn resume(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        request: &ConfigRecoveryRequest,
        cancel: &CancellationToken,
    ) -> Result<ProjectApplyResult, CommandError> {
        Self::resume_with_authorization(database, paths, store, request, cancel, |file_list| {
            ProjectPublicationAuthorization::resolve(database, paths, file_list)
        })
    }

    /// 隔离测试只替换外部CLI/路径授权，仍执行真实密文、锁、原子发布与SQLite事务。
    #[cfg(test)]
    pub(crate) fn resume_in_isolation(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        request: &ConfigRecoveryRequest,
        cancel: &CancellationToken,
        expected_file_list: Vec<ProjectPublicationFile>,
    ) -> Result<ProjectApplyResult, CommandError> {
        Self::resume_with_authorization(database, paths, store, request, cancel, |_| {
            Ok(ProjectPublicationAuthorization {
                tool_list: Vec::new(),
                isolated_file_list: Some(expected_file_list),
            })
        })
    }

    fn resume_with_authorization(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        request: &ConfigRecoveryRequest,
        cancel: &CancellationToken,
        resolve: impl FnOnce(
            &[ProjectPublicationFile],
        ) -> Result<ProjectPublicationAuthorization, CommandError>,
    ) -> Result<ProjectApplyResult, CommandError> {
        crate::domain::validate_operation_id(request.operation_id, 0, request.confirm)?;
        if let Some(result) =
            database.completed_project_publication_recovery(request.operation_id)?
        {
            return Ok(result);
        }
        checkpoint(cancel)?;
        let initial = database.read_project_publication_checkpoint(request.operation_id)?;
        let preparation = ProjectPreparation {
            cancel,
            pending: Some((database, request.operation_id)),
        };
        preparation.check()?;
        let authorization = resolve(&initial.file_list)?;
        let credential_guard = database
            .credential_write_lock
            .lock()
            .map_err(|_| CommandError::internal("凭据锁不可用"))?;
        let backup_guard = database
            .backup_write_lock
            .lock()
            .map_err(|_| CommandError::internal("备份锁不可用"))?;
        // 同ID调用可能刚刚提交，取得串行锁后重新重放，避免重复发布。
        if let Some(result) =
            database.completed_project_publication_recovery(request.operation_id)?
        {
            return Ok(result);
        }
        let saved = database.read_project_publication_checkpoint(request.operation_id)?;
        preparation.check()?;
        authorization.verify(&saved.file_list, None)?;
        let file_list = &saved.file_list;
        let plan = &saved.plan;
        database.enable_project_publication_review_cancel(plan, file_list)?;
        let result = (|| {
            let lock_list = file_list
                .iter()
                .map(|file| {
                    preparation.check()?;
                    lock::TargetLock::acquire_for_path(&paths.lock_dir, Path::new(&file.file_path))
                })
                .collect::<Result<Vec<_>, _>>()?;
            let safety = ExportSafetyService::new(database, store, cancel, &credential_guard)?;
            let point_list = database.project_publication_restore_points(plan, file_list)?;
            let mut input_list = Vec::with_capacity(file_list.len());
            let mut actual_hash_list = Vec::with_capacity(file_list.len());
            let mut actual_exists_list = Vec::with_capacity(file_list.len());
            let mut original_bytes = 0usize;
            let mut publish_list = Vec::with_capacity(file_list.len());
            // 在改变阶段或创建任何暂存前核对整组实际文件与所有已有暂存。
            for ((file, point_list), target_lock) in
                file_list.iter().zip(&point_list).zip(&lock_list)
            {
                preparation.check()?;
                let target = Path::new(&file.file_path);
                target_lock.verify_target(target)?;
                let actual_exists = filesystem::regular_file_exists(target)?;
                let (bytes, hash) = match reader::read_source(target) {
                    Ok(source) => source,
                    Err(error)
                        if matches!(error.code, ErrorCode::NotFound)
                            && (!file.before_exists || !file.after_exists) =>
                    {
                        (Vec::new(), sha256_bytes(&[]))
                    }
                    Err(error) => return Err(error),
                };
                let current = SecretValue::new(bytes);
                if !file.before_exists && !file.after_exists && actual_exists {
                    return Err(CommandError::new(
                        ErrorCode::ExternalModified,
                        "项目原先缺失的删除目标重新出现",
                    ));
                }
                if !file.before_exists
                    && hash == file.before_hash
                    && hash != file.after_hash
                    && actual_exists
                {
                    return Err(CommandError::new(
                        ErrorCode::ExternalModified,
                        "项目恢复目标已被外部修改",
                    ));
                }
                if hash != file.before_hash && hash != file.after_hash {
                    return Err(CommandError::new(
                        ErrorCode::ExternalModified,
                        "项目恢复目标已被外部修改",
                    ));
                }
                let mut rollback_original = None;
                for point in point_list {
                    preparation.check()?;
                    let envelope = filesystem::read_sensitive_file(
                        &paths.encrypted_backup_path(point.backup_id),
                        backup::MAX_ENVELOPE_SIZE,
                    )?;
                    if point.envelope_hash.as_deref()
                        != Some(sha256_bytes(envelope.bytes()).as_str())
                        || point.file_size != Some(envelope.bytes().len() as u64)
                    {
                        return Err(backup_unavailable());
                    }
                    let restored = backup::decrypt_with_keychain(
                        store,
                        &point.keychain_ref,
                        envelope.bytes(),
                    )?;
                    if !restored.existed
                        || ((point.backup_type == ToolRestorePointKind::OperationRollback
                            || point.operation_id == request.operation_id)
                            && restored.source_hash != file.before_hash)
                        || restored.normalized_path
                            != filesystem::normalized_existing_file_path(target)?
                    {
                        return Err(backup_unavailable());
                    }
                    if point.backup_type == ToolRestorePointKind::OperationRollback {
                        rollback_original = Some(restored.content);
                    }
                }
                let original = if !file.before_exists {
                    SecretValue::new(Vec::new())
                } else if file.before_hash == file.after_hash {
                    current
                } else {
                    rollback_original.ok_or_else(backup_unavailable)?
                };
                original_bytes = original_bytes
                    .checked_add(original.bytes().len())
                    .filter(|size| *size <= MAX_TOTAL_BYTES)
                    .ok_or_else(|| {
                        CommandError::new(ErrorCode::BodyTooLarge, "项目恢复原文件超过64MiB总预算")
                    })?;
                let publish = FilePublishPlan::new(
                    target,
                    file.before_exists.then_some(file.before_hash.as_str()),
                    &file.after_hash,
                    request.operation_id,
                )?;
                if file.after_exists && filesystem::regular_file_exists(publish.temporary_path())? {
                    publish.verify_staged()?;
                }
                publish_list.push(publish);
                actual_hash_list.push(hash);
                actual_exists_list.push(actual_exists);
                input_list.push(ProjectProjectionInput {
                    tool_id: file.tool_id.clone(),
                    path_id: file.path_id.clone(),
                    file_path: file.file_path.clone(),
                    original,
                    before_exists: file.before_exists,
                    contract_version: file.contract_version,
                    observed_version: file.observed_version.clone(),
                    cli_revision: file.cli_revision,
                });
            }
            let projection = Self::compose_with_safety(
                database,
                store,
                plan,
                input_list,
                &safety,
                Some(paths),
                &preparation,
            )?;
            // 意图按路径排序，重组输出按工具排序，显式对齐后再交给联合提交。
            let mut projected_file_list = projection.file_list;
            projected_file_list
                .sort_by(|left, right| left.plan.file_path.cmp(&right.plan.file_path));
            let projection = ProjectProjectionResult {
                file_list: projected_file_list,
                skill_ownership_list: projection.skill_ownership_list,
            };
            super::publication::verify_before_skill_modes(&projection, file_list, &lock_list)?;
            let regenerated_file_list: Vec<_> = projection
                .file_list
                .iter()
                .map(|file| file.plan.clone())
                .collect();
            if serde_json::to_value(&regenerated_file_list)
                .map_err(|_| conflict("项目重组计划无法编码"))?
                != serde_json::to_value(file_list).map_err(|_| conflict("项目原计划无法编码"))?
            {
                return Err(conflict("项目重组正文、凭据或完整文件集与原发布意图不同"));
            }
            preparation.check()?;
            database.resume_project_publication(
                plan,
                file_list,
                &actual_hash_list,
                &actual_exists_list,
                |transaction| {
                    authorization.verify(file_list, Some(transaction))?;
                    verify_actual_files(
                        file_list,
                        &actual_hash_list,
                        &lock_list,
                        request.operation_id,
                    )?;
                    safety.verify_in_transaction(transaction, cancel)
                },
            )?;
            for ((file, publish), actual_hash) in projection
                .file_list
                .iter()
                .zip(&publish_list)
                .zip(&actual_hash_list)
            {
                checkpoint(cancel)?;
                if (!file.plan.after_exists
                    && !filesystem::regular_file_exists(Path::new(&file.plan.file_path))?)
                    || (file.plan.after_exists
                        && filesystem::regular_file_exists(Path::new(&file.plan.file_path))?
                        && *actual_hash == file.plan.after_hash)
                {
                    super::publication::restore_skill_executable(&projection, &file.plan)?;
                    continue;
                }
                if file.plan.after_exists && super::publication::needs_file_publication(&file.plan)
                {
                    // 续交也必须重新核验并创建缺失的 Skill 父目录；目录可能在中断后被外部清理。
                    super::publication::ensure_skill_parent(&file.plan)?;
                }
                if file.plan.after_exists
                    && filesystem::regular_file_exists(publish.temporary_path())?
                {
                    publish.verify_staged()?;
                } else if file.plan.after_exists {
                    publish
                        .prepare(file.content.bytes())
                        .map_err(|failure| failure.error)?;
                }
                database.set_config_file_phase(
                    request.operation_id,
                    &file.plan.file_path,
                    "staged",
                )?;
            }
            checkpoint(cancel)?;
            safety.verify(cancel)?;
            database.revalidate_project_apply_plan(plan)?;
            authorization.verify(file_list, None)?;
            verify_actual_files(
                file_list,
                &actual_hash_list,
                &lock_list,
                request.operation_id,
            )?;
            super::publication::verify_before_skill_modes(&projection, file_list, &lock_list)?;
            // 从此处开始不可取消；每个原子发布仍单独重核原哈希并读回。
            for ((((file, publish), actual_hash), actual_exists), target_lock) in projection
                .file_list
                .iter()
                .zip(&publish_list)
                .zip(&actual_hash_list)
                .zip(&actual_exists_list)
                .zip(&lock_list)
            {
                authorization.verify(file_list, None)?;
                target_lock.verify_target(Path::new(&file.plan.file_path))?;
                super::publication::verify_before_skill_modes(&projection, file_list, &lock_list)?;
                // 不存在与空文件的摘要相同；存在性必须独立判断，已完成的删除无需再次登记。
                if *actual_exists != file.plan.after_exists
                    || (file.plan.after_exists && *actual_hash != file.plan.after_hash)
                {
                    if file.plan.after_exists {
                        publish.publish().map_err(|failure| failure.error)?;
                    } else if file.plan.before_exists
                        && filesystem::regular_file_exists(Path::new(&file.plan.file_path))?
                    {
                        filesystem::remove_file_if_hash(
                            Path::new(&file.plan.file_path),
                            &file.plan.before_hash,
                        )?;
                    }
                    database.mark_config_file_published(
                        request.operation_id,
                        &file.plan.file_path,
                        &file.plan.after_hash,
                    )?;
                }
                super::publication::restore_skill_executable(&projection, &file.plan)?;
            }
            database.set_config_pending_phase(request.operation_id, "files_published")?;
            authorization.verify(file_list, None)?;
            for publish in &publish_list {
                publish.cleanup_staged()?;
            }
            Self::complete_with_check(
                database,
                store,
                plan,
                &projection,
                &backup_guard,
                &credential_guard,
                &lock_list,
                |transaction| authorization.verify(file_list, Some(transaction)),
                Some(paths),
            )
        })();
        if let Err(error) = &result {
            let _ = database.mark_config_pending_recovery(request.operation_id, error);
        }
        result
    }
}

fn verify_actual_files(
    file_list: &[ProjectPublicationFile],
    hash_list: &[String],
    lock_list: &[lock::TargetLock],
    operation_id: uuid::Uuid,
) -> Result<(), CommandError> {
    for ((file, expected_hash), target_lock) in file_list.iter().zip(hash_list).zip(lock_list) {
        let target = Path::new(&file.file_path);
        target_lock.verify_target(target)?;
        let publish = FilePublishPlan::new(
            target,
            file.before_exists.then_some(file.before_hash.as_str()),
            &file.after_hash,
            operation_id,
        )?;
        let actual_hash = publish.inspect_target()?.0;
        let is_missing_new_file = !file.before_exists
            && expected_hash.as_str() == file.before_hash
            && actual_hash.is_none();
        let is_missing_deleted_file = !file.after_exists && actual_hash.is_none();
        if !is_missing_new_file
            && !is_missing_deleted_file
            && actual_hash.as_deref() != Some(expected_hash.as_str())
        {
            return Err(CommandError::new(
                ErrorCode::ExternalModified,
                "项目恢复目标在核验后变化",
            ));
        }
    }
    Ok(())
}

fn checkpoint(cancel: &CancellationToken) -> Result<(), CommandError> {
    if cancel.is_cancelled() {
        return Err(CommandError::new(
            ErrorCode::Cancelled,
            "项目续交已取消，待完成操作与恢复点已保留",
        ));
    }
    Ok(())
}

fn backup_unavailable() -> CommandError {
    CommandError::new(
        ErrorCode::BackupUnavailable,
        "项目加密回滚点与原文件身份不一致",
    )
}
