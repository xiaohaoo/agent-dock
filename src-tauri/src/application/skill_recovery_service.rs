use crate::{
    application::{
        skill_install_service::validate_relative_path,
        skill_search_service::github_repository_parts,
    },
    domain::{CommandError, ErrorCode, Page, skill::*},
    platform::{
        AppPaths, filesystem,
        skill_recovery::{self, DirectoryState},
        skills::scan_skill_directory,
    },
    repository::{Database, SkillRecoveryRecord},
};

pub struct SkillRecoveryService;

impl SkillRecoveryService {
    pub fn update_history(
        database: &Database,
        query: SkillUpdateListQuery,
    ) -> Result<Page<SkillUpdateHistoryView>, CommandError> {
        if !(1..=50).contains(&query.limit)
            || query.cursor.is_some_and(|id| id.get_version_num() != 4)
        {
            return Err(CommandError::invalid(
                "Skills 历史每页需要 1～50 条，游标需要 UUID v4",
            ));
        }
        database.skill_update_list(&query)
    }

    pub fn update_status(
        database: &Database,
        operation_id: uuid::Uuid,
    ) -> Result<SkillUpdateStatusView, CommandError> {
        if operation_id.get_version_num() != 4 {
            return Err(CommandError::invalid("Skills 批量任务需要 UUID v4"));
        }
        database.skill_update_status(operation_id)
    }

    pub fn list_updates(database: &Database) -> Result<Vec<SkillUpdateRecoveryView>, CommandError> {
        database.list_skill_update_recoveries()
    }

    pub fn list_cleanup_updates(
        database: &Database,
    ) -> Result<Vec<SkillCleanupRecoveryView>, CommandError> {
        database.list_skill_cleanup_recoveries()
    }

    pub fn cleanup_updates(
        database: &Database,
        paths: &AppPaths,
        request: SkillCleanupRequest,
    ) -> Result<SkillCleanupResult, CommandError> {
        request.validate()?;
        let _guard = database
            .skill_recovery_lock
            .try_lock()
            .map_err(|_| CommandError::new(ErrorCode::LockBusy, "Skill 恢复正在执行"))?;
        let request_hash = crate::repository::skill_request_hash(&request)?;
        if let Some(result) = database.begin_skill_cleanup(&request, &request_hash)? {
            return Ok(result);
        }
        let backup_list = database.read_skill_update_backups(request.cleanup_operation_id)?;
        let mut removed_count = 0_u32;
        let mut failed_count = 0_u32;
        for (skill_id, old_hash) in backup_list {
            match super::skill_install_service::cleanup_skill_update_backup(
                paths,
                request.cleanup_operation_id,
                skill_id,
                &old_hash,
            ) {
                Ok(()) => removed_count = removed_count.saturating_add(1),
                Err(_) => failed_count = failed_count.saturating_add(1),
            }
        }
        database.mark_skill_update_cleanup(request.cleanup_operation_id, failed_count > 0)?;
        let result = SkillCleanupResult {
            operation_id: request.operation_id,
            cleanup_operation_id: request.cleanup_operation_id,
            removed_count,
            failed_count,
        };
        database.finish_skill_cleanup(&request, &request_hash, &result)?;
        Ok(result)
    }

    pub fn list(
        database: &Database,
        paths: &AppPaths,
        query: &SkillRecoveryQuery,
    ) -> Result<Page<SkillRecoveryView>, CommandError> {
        let _guard = database
            .skill_recovery_lock
            .try_lock()
            .map_err(|_| CommandError::new(ErrorCode::LockBusy, "Skill 恢复正在执行"))?;
        let page = database.list_skill_recovery_ids(query)?;
        let item_list = page
            .items
            .into_iter()
            .map(|operation_id| {
                let record = database.read_skill_recovery(operation_id)?;
                Ok(inspect(paths, &record).0)
            })
            .collect::<Result<Vec<_>, CommandError>>()?;
        Ok(Page {
            items: item_list,
            has_more: page.has_more,
            next_cursor: page.next_cursor,
        })
    }

    pub fn recover(
        database: &Database,
        paths: &AppPaths,
        request: SkillRecoveryRequest,
    ) -> Result<SkillRecoveryResult, CommandError> {
        request.validate()?;
        let _guard = database
            .skill_recovery_lock
            .try_lock()
            .map_err(|_| CommandError::new(ErrorCode::LockBusy, "Skill 恢复正在执行"))?;
        if let Some(result) = database.begin_skill_install_recovery(&request)? {
            return Ok(result);
        }
        let result = Self::apply(database, paths, &request);
        if let Err(error) = &result {
            database.fail_skill_install(request.operation_id, error)?;
        }
        result
    }

    fn apply(
        database: &Database,
        paths: &AppPaths,
        request: &SkillRecoveryRequest,
    ) -> Result<SkillRecoveryResult, CommandError> {
        let record = database.read_skill_recovery(request.install_operation_id)?;
        let (view, plan) = inspect(paths, &record);
        match request.action {
            SkillRecoveryAction::Complete if view.can_complete => {
                let plan = plan
                    .as_ref()
                    .ok_or_else(|| CommandError::conflict("安装计划缺失"))?;
                if matches!(view.state, SkillRecoveryState::Staged) {
                    skill_recovery::publish_stage(
                        paths,
                        record.operation_id,
                        record.skill_id,
                        &plan.file_list,
                    )?;
                }
                if skill_recovery::inspect_target(paths, record.skill_id, &plan.file_list)?
                    != DirectoryState::Complete
                {
                    return Err(CommandError::conflict("发布实体已变化"));
                }
                let scanned = scan_skill_directory(
                    &paths.skills_dir,
                    &paths.skills_dir.join(record.skill_id.to_string()),
                    record.skill_id,
                )
                .map_err(|_| CommandError::conflict("发布实体结构无效"))?;
                if scanned.content_hash != plan.result.content_hash {
                    return Err(CommandError::new(
                        ErrorCode::ExternalModified,
                        "发布实体哈希已变化",
                    ));
                }
                filesystem::sync_directory(&paths.skills_dir)?;
                skill_recovery::discard_stage(
                    paths,
                    record.operation_id,
                    record.skill_id,
                    &plan.file_list,
                )?;
                if skill_recovery::inspect_target(paths, record.skill_id, &plan.file_list)?
                    != DirectoryState::Complete
                {
                    return Err(CommandError::conflict("提交前实体已变化"));
                }
                database.finish_skill_install_recovery(request, Some(plan), Some(&scanned))
            }
            SkillRecoveryAction::Discard if view.can_discard => {
                let file_list = plan
                    .as_ref()
                    .map(|plan| plan.file_list.as_slice())
                    .unwrap_or(&[]);
                if skill_recovery::path_exists(&paths.skills_dir.join(record.skill_id.to_string()))?
                {
                    return Err(CommandError::conflict("目标目录已出现，禁止放弃并清理"));
                }
                skill_recovery::discard_stage(
                    paths,
                    record.operation_id,
                    record.skill_id,
                    file_list,
                )?;
                if skill_recovery::path_exists(&paths.skills_dir.join(record.skill_id.to_string()))?
                {
                    return Err(CommandError::conflict("清理期间目标目录已出现，请重新核验"));
                }
                database.finish_skill_install_recovery(request, plan.as_ref(), None)
            }
            _ => Err(CommandError::conflict(
                "当前实体或计划不允许该恢复动作，请刷新核验",
            )),
        }
    }
}

pub(crate) fn validate_plan(plan: &SkillInstallPlan) -> Result<(), CommandError> {
    let result = &plan.result;
    let valid_hash = |value: &str| {
        value.len() == 64
            && value
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    };
    if plan.version != 1
        || result.operation_id.get_version_num() != 4
        || result.skill_id.is_nil()
        || result.status != "completed"
        || plan.file_list.is_empty()
        || plan.file_list.len() > 10_000
        || result.file_count as usize != plan.file_list.len()
        || !valid_hash(&result.content_hash)
    {
        return Err(CommandError::conflict("安装计划头无效"));
    }
    let mut total = 0_u64;
    let mut previous: Option<&str> = None;
    let mut manifest = String::new();
    for file in &plan.file_list {
        validate_relative_path(&file.relative_path)?;
        if file.relative_path.len() > 512
            || file.relative_path.split('/').count() > 32
            || previous.is_some_and(|path| path >= file.relative_path.as_str())
            || file.size > 8 * 1024 * 1024
            || !valid_hash(&file.content_hash)
        {
            return Err(CommandError::conflict("安装文件清单无效"));
        }
        previous = Some(&file.relative_path);
        total = total.saturating_add(file.size);
        manifest.push_str(&format!(
            "{}/{}\0{}\0{}\n",
            result.skill_id, file.relative_path, file.size, file.content_hash
        ));
    }
    if total > 64 * 1024 * 1024
        || !plan
            .file_list
            .iter()
            .any(|file| file.relative_path == "SKILL.md")
        || filesystem::sha256_bytes(manifest.as_bytes()) != result.content_hash
    {
        return Err(CommandError::conflict("安装清单哈希或大小无效"));
    }
    match result.source {
        SkillInstallSource::GithubRepository => {
            github_repository_parts(&result.source_url)?;
            let branch = result
                .branch
                .as_ref()
                .ok_or_else(|| CommandError::conflict("安装分支缺失"))?;
            let repository_id = result
                .repository_id
                .ok_or_else(|| CommandError::conflict("安装仓库缺失"))?;
            let path = result
                .repository_path
                .as_ref()
                .ok_or_else(|| CommandError::conflict("安装子目录缺失"))?;
            SkillInstallRequest {
                operation_id: result.operation_id,
                skill_id: result.skill_id,
                confirm: true,
                origin: SkillInstallOrigin::GithubRepository {
                    repository_id,
                    repository_url: result.source_url.clone(),
                    branch: branch.clone(),
                    repository_path: (!path.is_empty()).then(|| path.clone()),
                    expected_tree_sha: None,
                },
            }
            .validate()?;
            if ![40, 64].contains(&result.installed_version.len())
                || !result
                    .installed_version
                    .bytes()
                    .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
            {
                return Err(CommandError::conflict("GitHub 安装版本无效"));
            }
        }
        SkillInstallSource::ZipArchive => {
            if result.repository_id.is_some()
                || result.branch.is_some()
                || result.repository_path.is_some()
                || result.installed_version != result.content_hash
                || !result
                    .source_url
                    .strip_prefix("urn:sha256:")
                    .is_some_and(valid_hash)
            {
                return Err(CommandError::conflict("ZIP 来源计划无效"));
            }
        }
    }
    Ok(())
}

fn inspect(
    paths: &AppPaths,
    record: &SkillRecoveryRecord,
) -> (SkillRecoveryView, Option<SkillInstallPlan>) {
    let pending_request_value = record.cursor.get("activeRecoveryRequest");
    let pending_request = pending_request_value
        .cloned()
        .map(serde_json::from_value)
        .transpose()
        .ok()
        .flatten();
    let pending_request_invalid = pending_request_value.is_some() && pending_request.is_none();
    let mut view = SkillRecoveryView {
        install_operation_id: record.operation_id,
        skill_id: record.skill_id,
        state: SkillRecoveryState::Conflict,
        can_complete: false,
        can_discard: false,
        issue_code: None,
        updated_at: record.updated_at,
        pending_request,
    };
    if pending_request_invalid {
        view.issue_code = Some("recovery_request_invalid".into());
        return (view, None);
    }
    if record.has_metadata {
        view.issue_code = Some("metadata_exists".into());
        return (view, None);
    }
    let plan_value = record.cursor.get("installPlan");
    let plan: Option<SkillInstallPlan> = match plan_value {
        Some(value) => match serde_json::from_value(value.clone()) {
            Ok(plan) => Some(plan),
            Err(_) => {
                view.issue_code = Some("plan_invalid".into());
                return (view, None);
            }
        },
        None => None,
    };
    let Some(plan) = plan else {
        let target =
            skill_recovery::path_exists(&paths.skills_dir.join(record.skill_id.to_string()));
        let stage = skill_recovery::path_exists(
            &paths
                .skills_dir
                .join(format!(".agent-dock-install-{}", record.operation_id)),
        );
        view.state = SkillRecoveryState::PlanMissing;
        view.issue_code = Some("plan_missing".into());
        view.can_discard = record.cursor.get("installPlan").is_none()
            && matches!((target, stage), (Ok(false), Ok(false)));
        return (view, None);
    };
    if plan.result.operation_id != record.operation_id
        || plan.result.skill_id != record.skill_id
        || validate_plan(&plan).is_err()
    {
        view.issue_code = Some("plan_invalid".into());
        return (view, None);
    }
    match (
        skill_recovery::inspect_target(paths, record.skill_id, &plan.file_list),
        skill_recovery::inspect_stage(paths, record.operation_id, record.skill_id, &plan.file_list),
    ) {
        (Ok(DirectoryState::Complete), Ok(DirectoryState::Absent)) => {
            view.state = SkillRecoveryState::Published;
            view.can_complete = true;
        }
        (Ok(DirectoryState::Absent), Ok(DirectoryState::Complete)) => {
            view.state = SkillRecoveryState::Staged;
            view.can_complete = true;
            view.can_discard = true;
        }
        (Ok(DirectoryState::Absent), Ok(DirectoryState::Partial)) => {
            view.state = SkillRecoveryState::Partial;
            view.can_discard = true;
        }
        (Ok(DirectoryState::Absent), Ok(DirectoryState::Absent)) => {
            view.state = SkillRecoveryState::Absent;
            view.can_discard = true;
        }
        (Err(error), _) | (_, Err(error)) => {
            view.issue_code = Some(
                error
                    .details
                    .get("issueCode")
                    .and_then(|value| value.as_str())
                    .unwrap_or("filesystem_unreadable")
                    .into(),
            );
        }
        _ => {
            view.issue_code = Some("entity_conflict".into());
        }
    }
    (view, Some(plan))
}
