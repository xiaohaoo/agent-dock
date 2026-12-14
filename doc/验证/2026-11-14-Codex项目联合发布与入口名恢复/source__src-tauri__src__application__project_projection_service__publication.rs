use super::{authorization::ProjectPublicationAuthorization, *};
use crate::{
    application::{backup_service::BackupService, project_service::ProjectService},
    domain::{
        backup::{ToolRestorePointKind, ToolRestorePointPlan},
        project::*,
    },
    platform::{
        AppPaths, backup,
        filesystem::{self, FilePublishPlan},
    },
};

impl ProjectProjectionService {
    pub(crate) fn preview_publication(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        request: &ProjectApplyRequest,
        cancel: &CancellationToken,
    ) -> Result<ProjectNativePreview, CommandError> {
        checkpoint(cancel)?;
        let plan = ProjectService::prepare_apply(database, request)?;
        let tool_id_list: Vec<_> = plan
            .snapshot()
            .tool_list
            .iter()
            .map(|tool| tool.tool_id.clone())
            .collect();
        let authorization =
            ProjectPublicationAuthorization::for_tools(database, paths, &tool_id_list)?;
        Self::preview_with_authorization(database, paths, store, &plan, cancel, authorization)
    }

    fn preview_with_authorization(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        plan: &ProjectApplyPlan,
        cancel: &CancellationToken,
        authorization: ProjectPublicationAuthorization,
    ) -> Result<ProjectNativePreview, CommandError> {
        checkpoint(cancel)?;
        let preparation = ProjectPreparation {
            cancel,
            pending: None,
        };
        let credential_guard = database
            .credential_write_lock
            .lock()
            .map_err(|_| CommandError::internal("凭据锁不可用"))?;
        let target_list = authorization.targets(database, paths, plan.snapshot(), &preparation)?;
        let lock_list = acquire_locks(paths, &target_list)?;
        let safety = ExportSafetyService::new(database, store, cancel, &credential_guard)?;
        let input_list = read_inputs(&target_list, &lock_list, cancel)?;
        let projection = Self::compose_with_safety(
            database,
            store,
            plan,
            input_list,
            &safety,
            Some(paths),
            &preparation,
        )?;
        let file_list = publication_files(&projection);
        authorization.verify(&file_list, None)?;
        verify_before_projection(&projection, &lock_list)?;
        safety.verify(cancel)?;
        database.revalidate_project_apply_plan(plan)?;
        let intent_hash = Database::project_publication_intent_hash(plan, &file_list)?;
        Ok(ProjectNativePreview {
            intent_hash,
            review: plan.review().clone(),
            file_list: file_list
                .iter()
                .map(|file| ProjectNativeFilePreview {
                    tool_id: file.tool_id.clone(),
                    path_id: file.path_id.clone(),
                    before_hash: file.before_hash.clone(),
                    after_exists: file.after_exists,
                    after_hash: file.after_hash.clone(),
                    contract_version: file.contract_version,
                    observed_version: file.observed_version.clone(),
                    cli_revision: file.cli_revision,
                    has_change: needs_file_publication(file),
                })
                .collect(),
        })
    }

    pub(crate) fn publish(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        request: &ProjectNativeApplyRequest,
        cancel: &CancellationToken,
    ) -> Result<ProjectApplyResult, CommandError> {
        validate_request(request)?;
        if let Some(result) = database.project_publication_start_result(request)? {
            return Ok(result);
        }
        checkpoint(cancel)?;
        let plan = ProjectService::prepare_apply(database, &request.application)?;
        let tool_id_list: Vec<_> = plan
            .snapshot()
            .tool_list
            .iter()
            .map(|tool| tool.tool_id.clone())
            .collect();
        let authorization =
            ProjectPublicationAuthorization::for_tools(database, paths, &tool_id_list)?;
        Self::publish_with_authorization(
            database,
            paths,
            store,
            request,
            &plan,
            cancel,
            authorization,
        )
    }

    fn publish_with_authorization(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        request: &ProjectNativeApplyRequest,
        plan: &ProjectApplyPlan,
        cancel: &CancellationToken,
        authorization: ProjectPublicationAuthorization,
    ) -> Result<ProjectApplyResult, CommandError> {
        checkpoint(cancel)?;
        let preparation = ProjectPreparation {
            cancel,
            pending: None,
        };
        let credential_guard = database
            .credential_write_lock
            .lock()
            .map_err(|_| CommandError::internal("凭据锁不可用"))?;
        let backup_guard = database
            .backup_write_lock
            .lock()
            .map_err(|_| CommandError::internal("备份锁不可用"))?;
        if let Some(result) = database.project_publication_start_result(request)? {
            return Ok(result);
        }
        let target_list = authorization.targets(database, paths, plan.snapshot(), &preparation)?;
        let lock_list = acquire_locks(paths, &target_list)?;
        let safety = ExportSafetyService::new(database, store, cancel, &credential_guard)?;
        let input_list = read_inputs(&target_list, &lock_list, cancel)?;
        let mut projection = Self::compose_with_safety(
            database,
            store,
            plan,
            input_list,
            &safety,
            Some(paths),
            &preparation,
        )?;
        projection
            .file_list
            .sort_by(|left, right| left.plan.file_path.cmp(&right.plan.file_path));
        let file_list = publication_files(&projection);
        authorization.verify(&file_list, None)?;
        if Database::project_publication_intent_hash(plan, &file_list)?
            != request.expected_intent_hash
        {
            return Err(CommandError::new(
                ErrorCode::ExternalModified,
                "项目完整发布意图与预检不同，请重新预检",
            ));
        }
        // 先验证已有首写点；损坏或指向旧目录时不能创建新点覆盖历史依据。
        let mut first_point_list = Vec::with_capacity(file_list.len());
        for file in &file_list {
            checkpoint(cancel)?;
            let first = database.project_first_restore_point(file)?;
            if let Some(point) = &first {
                verify_restore_point(paths, store, point, file, false)?;
            }
            first_point_list.push(first);
        }
        verify_before_projection(&projection, &lock_list)?;
        safety.verify(cancel)?;
        database.register_project_publication(plan, &file_list)?;
        let result = (|| {
            let mut publish_list = Vec::with_capacity(file_list.len());
            for (file, first) in file_list.iter().zip(&first_point_list) {
                checkpoint(cancel)?;
                database.check_project_publication_preparing(plan.operation_id())?;
                if file.before_exists && (!file.after_exists || file.before_hash != file.after_hash)
                {
                    let mut kind_list = vec![ToolRestorePointKind::OperationRollback];
                    if first.is_none() && file.before_exists {
                        kind_list.insert(0, ToolRestorePointKind::ToolFirstWrite);
                    }
                    for kind in kind_list {
                        let point = ToolRestorePointPlan::new(
                            plan.operation_id(),
                            file.tool_id.clone(),
                            file.path_id.clone(),
                            kind,
                        );
                        BackupService::capture_tool_file_under_lock(
                            database,
                            paths,
                            store,
                            &point,
                            Path::new(&file.file_path),
                            &backup_guard,
                        )?;
                    }
                }
                let publish = FilePublishPlan::new(
                    Path::new(&file.file_path),
                    file.before_exists.then_some(file.before_hash.as_str()),
                    &file.after_hash,
                    plan.operation_id(),
                )?;
                // 首次执行不信任预先存在的同ID暂存；必须走明确恢复核验。
                if filesystem::regular_file_exists(publish.temporary_path())? {
                    return Err(conflict("项目首次发布发现已有暂存，请保留现场并恢复"));
                }
                publish_list.push(publish);
            }
            for (file, publish) in projection.file_list.iter().zip(&publish_list) {
                checkpoint(cancel)?;
                database.check_project_publication_preparing(plan.operation_id())?;
                if !needs_file_publication(&file.plan) {
                    continue;
                }
                if file.plan.after_exists {
                    ensure_skill_parent(&file.plan)?;
                    publish
                        .prepare(file.content.bytes())
                        .map_err(|failure| failure.error)?;
                }
                database.set_config_file_phase(
                    plan.operation_id(),
                    &file.plan.file_path,
                    "staged",
                )?;
            }
            checkpoint(cancel)?;
            let point_list = database.project_publication_restore_points(plan, &file_list)?;
            for (file, points) in file_list.iter().zip(&point_list) {
                checkpoint(cancel)?;
                for point in points {
                    verify_restore_point(
                        paths,
                        store,
                        point,
                        file,
                        point.backup_type == ToolRestorePointKind::OperationRollback
                            || point.operation_id == plan.operation_id(),
                    )?;
                }
            }
            for (file, publish) in file_list.iter().zip(&publish_list) {
                if needs_file_publication(file) {
                    if file.after_exists {
                        publish.verify_staged()?;
                    }
                }
            }
            verify_before_projection(&projection, &lock_list)?;
            authorization.verify(&file_list, None)?;
            safety.verify(cancel)?;
            database.revalidate_project_apply_plan(plan)?;
            database.begin_project_publication(plan, &file_list, |transaction| {
                for (file, publish) in file_list.iter().zip(&publish_list) {
                    if needs_file_publication(file) && file.after_exists {
                        publish.verify_staged()?;
                    }
                }
                verify_before_projection(&projection, &lock_list)?;
                authorization.verify(&file_list, Some(transaction))?;
                safety.verify_in_transaction(transaction, cancel)
            })?;
            // 此后不再检查取消：每次原子发布及最终COMMIT保持可恢复且不可强行中断。
            for ((file, publish), target_lock) in
                file_list.iter().zip(&publish_list).zip(&lock_list)
            {
                authorization.verify(&file_list, None)?;
                target_lock.verify_target(Path::new(&file.file_path))?;
                if needs_file_publication(file) {
                    if file.after_exists {
                        publish.publish().map_err(|failure| failure.error)?;
                    } else if file.before_exists {
                        filesystem::remove_file_if_hash(
                            Path::new(&file.file_path),
                            &file.before_hash,
                        )?;
                    }
                }
                restore_skill_metadata(&projection, file)?;
                // 无变化文件也有真实after读回事实，必须登记完整文件集收据。
                let published = if file.after_exists {
                    publish.inspect_target()?.0.as_deref() == Some(file.after_hash.as_str())
                } else {
                    publish.inspect_target()?.0.is_none()
                };
                if !published {
                    return Err(CommandError::new(
                        ErrorCode::ExternalModified,
                        "项目发布后的完整文件集读回不一致",
                    ));
                }
                database.mark_config_file_published(
                    plan.operation_id(),
                    &file.file_path,
                    &file.after_hash,
                )?;
            }
            database.set_config_pending_phase(plan.operation_id(), "files_published")?;
            Self::complete_with_check(
                database,
                store,
                plan,
                &projection,
                &backup_guard,
                &credential_guard,
                &lock_list,
                |transaction| authorization.verify(&file_list, Some(transaction)),
                Some(paths),
            )
        })();
        if let Err(error) = &result {
            let _ = database.mark_config_pending_recovery(plan.operation_id(), error);
        }
        result
    }

    #[cfg(test)]
    pub(crate) fn preview_publication_in_isolation(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        plan: &ProjectApplyPlan,
        file_list: Vec<ProjectPublicationFile>,
        cancel: &CancellationToken,
    ) -> Result<ProjectNativePreview, CommandError> {
        Self::preview_with_authorization(
            database,
            paths,
            store,
            plan,
            cancel,
            ProjectPublicationAuthorization {
                tool_list: Vec::new(),
                isolated_file_list: Some(file_list),
            },
        )
    }

    #[cfg(test)]
    pub(crate) fn publish_in_isolation(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        request: &ProjectNativeApplyRequest,
        file_list: Vec<ProjectPublicationFile>,
        cancel: &CancellationToken,
    ) -> Result<ProjectApplyResult, CommandError> {
        validate_request(request)?;
        if let Some(result) = database.project_publication_start_result(request)? {
            return Ok(result);
        }
        let plan = ProjectService::prepare_apply(database, &request.application)?;
        Self::publish_with_authorization(
            database,
            paths,
            store,
            request,
            &plan,
            cancel,
            ProjectPublicationAuthorization {
                tool_list: Vec::new(),
                isolated_file_list: Some(file_list),
            },
        )
    }
}

pub(super) fn ensure_skill_parent(file: &ProjectPublicationFile) -> Result<(), CommandError> {
    if !is_skill_path_id(&file.tool_id, &file.path_id) {
        return Ok(());
    }
    let parent = Path::new(&file.file_path)
        .parent()
        .ok_or_else(|| conflict("项目 Skill 目标缺少父目录"))?;
    // 首次发布可能面对尚不存在的 Skill 目录；沿用原生 Skill
    // 同步的逐级目录核验，拒绝链接和重解析点后再创建父目录。
    crate::platform::native_skills::directory(parent, true)
}

pub(super) fn needs_file_publication(file: &ProjectPublicationFile) -> bool {
    (file.after_exists && (!file.before_exists || file.before_hash != file.after_hash))
        || (!file.after_exists && file.before_exists)
}

pub(super) fn restore_skill_metadata(
    projection: &ProjectProjectionResult,
    file: &ProjectPublicationFile,
) -> Result<(), CommandError> {
    if !is_skill_path_id(&file.tool_id, &file.path_id) {
        return Ok(());
    }
    if !file.after_exists {
        return Ok(());
    }
    ProjectProjectionService::restore_skill_file_name(
        &file.tool_id,
        &file.path_id,
        &file.file_path,
        &file.after_hash,
    )?;
    let is_executable = projection
        .file_list
        .iter()
        .find(|projected| projected.plan.file_path == file.file_path)
        .map(|projected| projected.is_executable)
        .ok_or_else(|| conflict("项目 Skill 执行权限计划缺失"))?;
    filesystem::set_executable(Path::new(&file.file_path), is_executable)
}

fn validate_request(request: &ProjectNativeApplyRequest) -> Result<(), CommandError> {
    crate::domain::validate_operation_id(
        request.application.operation_id,
        0,
        request.application.confirm,
    )?;
    if request.expected_intent_hash.len() != 64
        || !request
            .expected_intent_hash
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(invalid("项目发布必须携带有效预检意图摘要"));
    }
    Ok(())
}

fn publication_files(projection: &ProjectProjectionResult) -> Vec<ProjectPublicationFile> {
    let mut file_list: Vec<_> = projection
        .file_list
        .iter()
        .map(|file| file.plan.clone())
        .collect();
    file_list.sort_by(|left, right| left.file_path.cmp(&right.file_path));
    file_list
}

fn acquire_locks(
    paths: &AppPaths,
    target_list: &[ProjectProjectionPathInput],
) -> Result<Vec<lock::TargetLock>, CommandError> {
    if target_list.is_empty()
        || target_list.len() > MAX_FILES
        || target_list
            .windows(2)
            .any(|pair| pair[0].file_path >= pair[1].file_path)
    {
        return Err(CommandError::new(
            ErrorCode::PathConflict,
            "项目目标必须为按规范路径排序的唯一完整文件集",
        ));
    }
    target_list
        .iter()
        .map(|target| {
            lock::TargetLock::acquire_for_path(&paths.lock_dir, Path::new(&target.file_path))
        })
        .collect()
}

fn read_inputs(
    target_list: &[ProjectProjectionPathInput],
    lock_list: &[lock::TargetLock],
    cancel: &CancellationToken,
) -> Result<Vec<ProjectProjectionInput>, CommandError> {
    let mut input_list = Vec::with_capacity(target_list.len());
    let mut total_bytes = 0usize;
    for (target, target_lock) in target_list.iter().zip(lock_list) {
        checkpoint(cancel)?;
        let path = Path::new(&target.file_path);
        target_lock.verify_target(path)?;
        let (bytes, hash, before_exists) = match reader::read_source(path) {
            Ok((bytes, hash)) => (bytes, hash, true),
            Err(error)
                if target.expected_hash.is_some() && matches!(error.code, ErrorCode::NotFound) =>
            {
                return Err(CommandError::new(
                    ErrorCode::ExternalModified,
                    "项目 Skill 目标文件在授权后被删除",
                ));
            }
            Err(error) if matches!(error.code, ErrorCode::NotFound) => {
                (Vec::new(), sha256_bytes(&[]), false)
            }
            Err(error) => return Err(error),
        };
        if target
            .expected_hash
            .as_deref()
            .is_some_and(|expected| expected != hash)
        {
            return Err(CommandError::new(
                ErrorCode::ExternalModified,
                "项目 Skill 目标文件在授权后发生变化",
            ));
        }
        let original = SecretValue::new(bytes);
        total_bytes = total_bytes
            .checked_add(original.bytes().len())
            .filter(|size| *size <= MAX_TOTAL_BYTES)
            .ok_or_else(|| {
                CommandError::new(ErrorCode::BodyTooLarge, "项目原文件超过64MiB总预算")
            })?;
        input_list.push(ProjectProjectionInput {
            tool_id: target.tool_id.clone(),
            path_id: target.path_id.clone(),
            file_path: target.file_path.clone(),
            original,
            before_exists,
            contract_version: target.contract_version,
            observed_version: target.observed_version.clone(),
            cli_revision: target.cli_revision,
        });
    }
    Ok(input_list)
}

fn verify_before(
    file_list: &[ProjectPublicationFile],
    lock_list: &[lock::TargetLock],
) -> Result<(), CommandError> {
    for (file, target_lock) in file_list.iter().zip(lock_list) {
        target_lock.verify_target(Path::new(&file.file_path))?;
        let target = Path::new(&file.file_path);
        let exists = filesystem::regular_file_exists(target)?;
        if exists != file.before_exists
            || (file.before_exists && filesystem::sha256_file(target)? != file.before_hash)
        {
            return Err(CommandError::new(
                ErrorCode::ExternalModified,
                "项目文件在预备期间被外部修改，请重新预检",
            ));
        }
    }
    Ok(())
}

/// 内容哈希仍处于 before 时，执行位也必须仍是组合阶段观察到的值。
/// after 状态由续交逻辑负责恢复执行位，因此这里不把 after 文件误判为外部修改。
pub(super) fn verify_before_skill_modes(
    projection: &ProjectProjectionResult,
    file_list: &[ProjectPublicationFile],
    lock_list: &[lock::TargetLock],
) -> Result<(), CommandError> {
    for projected in &projection.file_list {
        if !projected.before_exists
            || !is_skill_path_id(&projected.plan.tool_id, &projected.plan.path_id)
        {
            continue;
        }
        let file_index = file_list
            .iter()
            .position(|file| file.file_path == projected.plan.file_path)
            .ok_or_else(|| conflict("项目 Skill 执行权限计划缺失"))?;
        let target = Path::new(&projected.plan.file_path);
        if !filesystem::regular_file_exists(target)?
            || filesystem::sha256_file(target)? != projected.plan.before_hash
        {
            continue;
        }
        lock_list
            .get(file_index)
            .ok_or_else(|| conflict("项目目标锁集合不完整"))?
            .verify_target(target)?;
        let expected = projected
            .before_is_executable
            .ok_or_else(|| conflict("项目 Skill 原始执行权限计划缺失"))?;
        if filesystem::is_executable(target)? != expected {
            return Err(CommandError::new(
                ErrorCode::ExternalModified,
                "项目 Skill 目标文件执行权限已被外部修改",
            ));
        }
    }
    Ok(())
}

fn verify_before_projection(
    projection: &ProjectProjectionResult,
    lock_list: &[lock::TargetLock],
) -> Result<(), CommandError> {
    let file_list: Vec<_> = projection
        .file_list
        .iter()
        .map(|file| file.plan.clone())
        .collect();
    let mut file_list = file_list;
    file_list.sort_by(|left, right| left.file_path.cmp(&right.file_path));
    verify_before(&file_list, lock_list)?;
    verify_before_skill_modes(projection, &file_list, lock_list)
}

fn verify_restore_point(
    paths: &AppPaths,
    store: &dyn CredentialStore,
    point: &ToolRestorePointPlan,
    file: &ProjectPublicationFile,
    require_before: bool,
) -> Result<(), CommandError> {
    let envelope = filesystem::read_sensitive_file(
        &paths.encrypted_backup_path(point.backup_id),
        backup::MAX_ENVELOPE_SIZE,
    )?;
    if point.envelope_hash.as_deref() != Some(sha256_bytes(envelope.bytes()).as_str())
        || point.file_size != Some(envelope.bytes().len() as u64)
    {
        return Err(CommandError::new(
            ErrorCode::BackupUnavailable,
            "项目恢复点密文与索引不一致",
        ));
    }
    let restored = backup::decrypt_with_keychain(store, &point.keychain_ref, envelope.bytes())?;
    if !restored.existed
        || (require_before && restored.source_hash != file.before_hash)
        || restored.normalized_path
            != filesystem::normalized_existing_file_path(Path::new(&file.file_path))?
    {
        return Err(CommandError::new(
            ErrorCode::BackupUnavailable,
            "项目恢复点与当前授权目标不一致",
        ));
    }
    Ok(())
}

fn checkpoint(cancel: &CancellationToken) -> Result<(), CommandError> {
    if cancel.is_cancelled() {
        return Err(CommandError::new(
            ErrorCode::Cancelled,
            "项目发布在原子提交前取消；已登记操作保留恢复依据",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        ProjectProjectedFile, ProjectProjectionResult, ensure_skill_parent, needs_file_publication,
        restore_skill_metadata,
    };
    use crate::{
        domain::ToolId,
        platform::{credential::SecretValue, filesystem::FilePublishPlan},
        repository::ProjectPublicationFile,
    };
    use std::fs;
    use uuid::Uuid;

    #[test]
    fn missing_or_removed_skill_parent_is_created_before_staging_and_resume() {
        let root =
            std::env::temp_dir().join(format!("agent-dock-project-skill-{}", Uuid::new_v4()));
        let skill_id = Uuid::new_v4();
        let file_path = root
            .join("skills")
            .join(format!("agent-dock-{skill_id}"))
            .join("nested")
            .join("file.txt");
        let file = ProjectPublicationFile {
            tool_id: ToolId::Codex,
            path_id: format!("codex.skill.{skill_id}.nested/file.txt"),
            file_path: file_path.to_string_lossy().into_owned(),
            before_exists: false,
            before_hash: "0".repeat(64),
            after_exists: true,
            after_hash: "1".repeat(64),
            contract_version: 1,
            observed_version: "test".into(),
            cli_revision: None,
        };
        ensure_skill_parent(&file).unwrap();
        assert!(file_path.parent().unwrap().is_dir());
        fs::remove_dir_all(root.join("skills")).unwrap();
        ensure_skill_parent(&file).unwrap();
        assert!(file_path.parent().unwrap().is_dir());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn new_empty_file_still_requires_publication() {
        let hash = crate::platform::filesystem::sha256_bytes(&[]);
        let file = ProjectPublicationFile {
            tool_id: ToolId::Codex,
            path_id: "codex.prompt_user".into(),
            file_path: std::env::temp_dir()
                .join(format!("agent-dock-empty-{}", Uuid::new_v4()))
                .to_string_lossy()
                .into_owned(),
            before_exists: false,
            before_hash: hash.clone(),
            after_exists: true,
            after_hash: hash,
            contract_version: 1,
            observed_version: "test".into(),
            cli_revision: None,
        };
        assert!(needs_file_publication(&file));
        let mut existing = file;
        existing.before_exists = true;
        assert!(!needs_file_publication(&existing));
    }

    #[test]
    fn deleted_file_requires_publication_even_when_hashes_match() {
        let file = ProjectPublicationFile {
            tool_id: ToolId::Codex,
            path_id: "codex.skill.00000000-0000-4000-8000-000000000001.run.sh".into(),
            file_path: std::env::temp_dir()
                .join(format!("agent-dock-delete-{}", Uuid::new_v4()))
                .to_string_lossy()
                .into_owned(),
            before_exists: true,
            before_hash: "a".repeat(64),
            after_exists: false,
            after_hash: "a".repeat(64),
            contract_version: 1,
            observed_version: "test".into(),
            cli_revision: None,
        };
        assert!(needs_file_publication(&file));
    }

    #[test]
    fn already_missing_deleted_file_does_not_attempt_filesystem_removal() {
        let operation_id = Uuid::new_v4();
        let file = ProjectPublicationFile {
            tool_id: ToolId::Codex,
            path_id: "codex.skill.00000000-0000-4000-8000-000000000001.SKILL.md".into(),
            file_path: std::env::temp_dir()
                .join(format!("agent-dock-missing-{}", Uuid::new_v4()))
                .to_string_lossy()
                .into_owned(),
            before_exists: false,
            before_hash: crate::platform::filesystem::sha256_bytes(&[]),
            after_exists: false,
            after_hash: crate::platform::filesystem::sha256_bytes(&[]),
            contract_version: 1,
            observed_version: "fixture".into(),
            cli_revision: Some(1),
        };
        assert!(!needs_file_publication(&file));
        let plan = FilePublishPlan::new(
            std::path::Path::new(&file.file_path),
            None,
            &file.after_hash,
            operation_id,
        )
        .unwrap();
        assert!(plan.inspect_target().unwrap().0.is_none());
    }

    #[test]
    fn after_file_resume_rechecks_skill_executable_plan() {
        let skill_id = Uuid::new_v4();
        let root = std::env::temp_dir().join(format!("agent-dock-skill-mode-{}", Uuid::new_v4()));
        let file_path = root
            .join("skills")
            .join(format!("agent-dock-{skill_id}"))
            .join("run.sh");
        fs::create_dir_all(file_path.parent().unwrap()).unwrap();
        fs::write(&file_path, b"#!/bin/sh\n").unwrap();
        let plan = ProjectPublicationFile {
            tool_id: ToolId::Codex,
            path_id: format!("codex.skill.{skill_id}.run.sh"),
            file_path: file_path.to_string_lossy().into_owned(),
            before_exists: true,
            before_hash: "0".repeat(64),
            after_exists: true,
            after_hash: "1".repeat(64),
            contract_version: 1,
            observed_version: "test".into(),
            cli_revision: None,
        };
        let projection = ProjectProjectionResult {
            skill_ownership_list: Vec::new(),
            file_list: vec![ProjectProjectedFile {
                plan: plan.clone(),
                original: SecretValue::new(Vec::new()),
                before_exists: true,
                before_is_executable: Some(true),
                content: SecretValue::new(b"#!/bin/sh\n".to_vec()),
                is_executable: true,
                ownership_list: Vec::new(),
            }],
        };
        restore_skill_metadata(&projection, &plan).unwrap();
        assert!(file_path.is_file());
        let _ = fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn skill_before_permission_drift_is_rejected() {
        use std::os::unix::fs::PermissionsExt;

        let root =
            std::env::temp_dir().join(format!("agent-dock-skill-permission-{}", Uuid::new_v4()));
        let skill_id = Uuid::new_v4();
        let file_path = root
            .join("skills")
            .join(format!("agent-dock-{skill_id}"))
            .join("run.sh");
        let lock_dir = root.join("locks");
        fs::create_dir_all(file_path.parent().unwrap()).unwrap();
        fs::create_dir_all(&lock_dir).unwrap();
        fs::write(&file_path, b"#!/bin/sh\n").unwrap();
        fs::set_permissions(&file_path, fs::Permissions::from_mode(0o600)).unwrap();
        let plan = ProjectPublicationFile {
            tool_id: ToolId::Codex,
            path_id: format!("codex.skill.{skill_id}.run.sh"),
            file_path: file_path.to_string_lossy().into_owned(),
            before_exists: true,
            before_hash: crate::platform::filesystem::sha256_file(&file_path).unwrap(),
            after_exists: true,
            after_hash: "1".repeat(64),
            contract_version: 1,
            observed_version: "test".into(),
            cli_revision: None,
        };
        let projection = ProjectProjectionResult {
            skill_ownership_list: Vec::new(),
            file_list: vec![ProjectProjectedFile {
                plan: plan.clone(),
                original: SecretValue::new(b"#!/bin/sh\n".to_vec()),
                before_exists: true,
                before_is_executable: Some(true),
                content: SecretValue::new(b"#!/bin/sh\necho next\n".to_vec()),
                is_executable: true,
                ownership_list: Vec::new(),
            }],
        };
        let target_lock =
            crate::platform::lock::TargetLock::acquire_for_path(&lock_dir, &file_path).unwrap();
        let error =
            super::verify_before_skill_modes(&projection, &[plan], &[target_lock]).unwrap_err();
        assert!(matches!(
            error.code,
            crate::domain::ErrorCode::ExternalModified
        ));
        let _ = fs::remove_dir_all(root);
    }
}
