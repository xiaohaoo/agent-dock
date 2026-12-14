use super::{
    cli_service::{CliService, CliToolResolution},
    export_safety_service::ExportSafetyService,
};
use crate::{
    domain::{
        CommandError, ErrorCode, OperationAccepted, ToolId,
        backup::{ToolRestorePointKind, ToolRestorePointPlan},
        portable_snapshot::{MAX_RESOURCE_BYTES, PortableSkillFile},
        skill_sync::*,
    },
    platform::{
        AppPaths, backup,
        credential::{CredentialStore, SecretValue},
        filesystem::{self, FilePublishPlan},
        lock::{self, TargetLock},
        native_skills as native, snapshot_resources, tool_paths,
    },
    repository::Database,
};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};
use tokio_util::sync::CancellationToken;

pub(crate) struct SkillSyncService;
struct Prepared {
    name: String,
    preview: SkillSyncPreview,
    observed_file_list: Vec<PortableSkillFile>,
    previous_file_list: Vec<PortableSkillFile>,
    desired_file_list: Vec<PortableSkillFile>,
    before: SecretValue,
    after: SecretValue,
}
impl SkillSyncService {
    fn production(
        database: &Database,
        paths: &AppPaths,
        selection: &SkillSyncSelection,
    ) -> Result<(PathBuf, CliToolResolution), CommandError> {
        selection.validate()?;
        if !cfg!(windows)
            || !matches!(
                selection.tool_id,
                ToolId::ClaudeCode | ToolId::GeminiCli | ToolId::Codex
            )
        {
            return Err(unsupported());
        }
        let contract = crate::config::contract::catalog()?
            .into_iter()
            .find(|contract| contract.tool_id == selection.tool_id)
            .ok_or_else(unsupported)?;
        let profile = contract
            .skills_user_projection
            .as_ref()
            .filter(|profile| profile.platform == tool_paths::current_platform())
            .filter(|_| contract.capabilities.skills == crate::domain::CapabilityState::Verified)
            .ok_or_else(unsupported)?;
        let cli = CliService::resolve_for_tool(database, paths, &selection.tool_id)?;
        contract.verify_observed_version(Some(&cli.version))?;
        let expected_version = match selection.tool_id {
            ToolId::ClaudeCode => "2.1.220",
            ToolId::GeminiCli => "0.64.0",
            ToolId::Codex => "0.162.1",
            _ => return Err(unsupported()),
        };
        if cli.version != expected_version {
            return Err(unsupported());
        }
        let skills_root = tool_paths::resolve(&selection.tool_id, &profile.path_template)?;
        let parent = skills_root.parent().ok_or_else(unsupported)?;
        native::directory(parent, false)?;
        if selection.tool_id == ToolId::Codex {
            let skill = database.skill(selection.skill_id)?;
            if skill.enabled
                && skill.binding_list.iter().any(|binding| {
                    binding.tool_id == selection.tool_id
                        && binding.target_path == selection.target_path
                        && binding.enabled
                })
            {
                let document = paths
                    .skills_dir
                    .join(selection.skill_id.to_string())
                    .join("SKILL.md");
                let body = filesystem::read_sensitive_file(
                    &document,
                    crate::domain::portable_snapshot::MAX_RESOURCE_FILE_BYTES as usize,
                )?;
                native::codex::verify_shared_name(
                    &parent.join(&selection.target_path),
                    &native::skill_name(body.bytes())?,
                )?;
            }
        }
        Ok((parent.join(&selection.target_path), cli))
    }

    pub fn preview(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        selection: SkillSyncSelection,
    ) -> Result<SkillSyncPreview, CommandError> {
        let (root, cli) = Self::production(database, paths, &selection)?;
        let preview = Self::preview_at(
            database,
            paths,
            store,
            selection,
            &root,
            &cli.version,
            cli.managed_revision,
        )?;
        cli.verify_current(database)?;
        Ok(preview)
    }

    pub(crate) fn preview_at(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        selection: SkillSyncSelection,
        root: &Path,
        version: &str,
        cli_revision: Option<u64>,
    ) -> Result<SkillSyncPreview, CommandError> {
        selection.validate()?;
        let _credential_guard = database
            .credential_write_lock
            .lock()
            .map_err(|_| CommandError::internal("凭据锁不可用"))?;
        let cancel = CancellationToken::new();
        let safety = ExportSafetyService::new(database, store, &cancel, &_credential_guard)?;
        let prepared = prepare(
            database,
            paths,
            selection,
            root,
            version,
            cli_revision,
            &safety,
        )?;
        safety.verify(&cancel)?;
        Ok(prepared.preview)
    }

    pub fn execute(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        request: SkillSyncExecuteRequest,
    ) -> Result<OperationAccepted, CommandError> {
        validate_request(&request)?;
        if let Some((plan, status)) = database.skill_sync_plan(request.operation_id)? {
            if fingerprint(&plan.request)? != fingerprint(&request)? {
                return Err(CommandError::new(
                    ErrorCode::OperationIdConflict,
                    "操作 ID 已用于其他 Skill 同步",
                ));
            }
            return Ok(OperationAccepted {
                operation_id: request.operation_id,
                status,
            });
        }
        let (root, cli) = Self::production(database, paths, &request.preview.selection)?;
        cli.verify_revision(request.preview.cli_revision)?;
        Self::execute_at(
            database,
            paths,
            store,
            request,
            &root,
            &cli.version,
            Some(&cli),
        )
    }

    pub(crate) fn execute_at(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        request: SkillSyncExecuteRequest,
        root: &Path,
        version: &str,
        cli: Option<&CliToolResolution>,
    ) -> Result<OperationAccepted, CommandError> {
        validate_request(&request)?;
        let _credential_guard = database
            .credential_write_lock
            .lock()
            .map_err(|_| CommandError::internal("凭据锁不可用"))?;
        let _backup_guard = database
            .backup_write_lock
            .lock()
            .map_err(|_| CommandError::internal("备份锁不可用"))?;
        let _root_lock = root_lock(paths, root)?;
        let cancel = CancellationToken::new();
        let safety = ExportSafetyService::new(database, store, &cancel, &_credential_guard)?;
        let prepared = prepare(
            database,
            paths,
            request.preview.selection.clone(),
            root,
            version,
            request.preview.cli_revision,
            &safety,
        )?;
        if fingerprint(&prepared.preview)? != fingerprint(&request.preview)? {
            return Err(CommandError::new(
                ErrorCode::ExternalModified,
                "Skill 源、目标或绑定已变化，请重新审查",
            ));
        }
        if let Some(cli) = cli {
            cli.verify_current(database)?;
            if request.preview.selection.tool_id == ToolId::Codex && request.preview.enabled {
                native::codex::verify_shared_name(root, &prepared.name)?;
            }
        }
        let first = database
            .previous_skill_sync(&request.preview.selection)?
            .is_none();
        let mut plan = SkillSyncPlan {
            version: 1,
            root_path: normalized_root(root)?,
            observed_file_list: prepared.observed_file_list,
            previous_file_list: prepared.previous_file_list,
            desired_file_list: prepared.desired_file_list,
            backup_list: Vec::new(),
            publication_started: false,
            rollback_started: false,
            request,
        };
        for (index, body) in [&prepared.before, &prepared.after].into_iter().enumerate() {
            plan.backup_list.push(SkillSyncBundle {
                restore_point: ToolRestorePointPlan::new(
                    plan.request.operation_id,
                    plan.request.preview.selection.tool_id.clone(),
                    format!(
                        "{}.skill.{}.{}",
                        plan.request.preview.selection.tool_id.as_str(),
                        plan.request.preview.selection.skill_id,
                        index
                    ),
                    if first && index == 0 {
                        ToolRestorePointKind::ToolFirstWrite
                    } else {
                        ToolRestorePointKind::OperationRollback
                    },
                ),
                source_hash: filesystem::sha256_bytes(body.bytes()),
                is_ready: false,
            });
        }
        database.begin_skill_sync(&plan)?;
        let attempted = (|| {
            for (index, body) in [&prepared.before, &prepared.after].into_iter().enumerate() {
                if database
                    .operation_status(plan.request.operation_id)?
                    .cancel_requested
                {
                    return Err(CommandError::new(
                        ErrorCode::Cancelled,
                        "同步准备已取消，请清理恢复记录",
                    ));
                }
                create_bundle(database, paths, store, &mut plan, index, body)?;
            }
            safety.verify_values(&cancel)?;
            if let Some(cli) = cli {
                cli.verify_current(database)?;
                if plan.request.preview.selection.tool_id == ToolId::Codex
                    && plan.request.preview.enabled
                {
                    native::codex::verify_shared_name(root, &prepared.name)?;
                }
            }
            let (observed, _) = native::capture(root)?;
            if fingerprint(&observed)? != fingerprint(&plan.observed_file_list)? {
                return Err(changed());
            }
            plan.publication_started = true;
            database.save_skill_sync_plan(&plan, "publishing", 0)?;
            run(database, paths, store, &mut plan, false, &safety)
        })();
        if let Err(error) = attempted {
            database.fail_skill_sync(plan.request.operation_id, &error)?;
            return Err(error);
        }
        Ok(OperationAccepted {
            operation_id: plan.request.operation_id,
            status: "committed".into(),
        })
    }

    pub fn recover(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        request: SkillSyncRecoveryRequest,
    ) -> Result<OperationAccepted, CommandError> {
        request.selection.validate()?;
        if request.operation_id.get_version_num() != 4 || !request.confirm {
            return Err(CommandError::invalid("恢复需要原操作 ID 和明确确认"));
        }
        let (plan, status) = database
            .skill_sync_plan(request.operation_id)?
            .ok_or_else(|| CommandError::not_found("同步操作不存在"))?;
        if plan.request.preview.selection != request.selection {
            return Err(CommandError::conflict("恢复请求归属不符"));
        }
        // 恢复不依赖 CLI 仍可运行，但必须从同一工具的显式配置根重建路径。
        let template = match request.selection.tool_id {
            ToolId::ClaudeCode => "{claude_config_dir}/skills",
            ToolId::GeminiCli => "{gemini_home}/.gemini/skills",
            ToolId::Codex => "{codex_home}/skills",
            _ => return Err(unsupported()),
        };
        let anchor = tool_paths::resolve(&request.selection.tool_id, template)?;
        let root = anchor
            .parent()
            .ok_or_else(unsupported)?
            .join(&request.selection.target_path);
        if request.selection.tool_id == ToolId::Codex
            && !request.rollback
            && !plan.desired_file_list.is_empty()
            && !["committed", "rolled_back"].contains(&status.as_str())
        {
            let body = read_bundle(paths, store, &plan, 1)?;
            let content_map = native::unpack(&plan.desired_file_list, &body)?;
            native::codex::verify_shared_name(
                &root,
                &native::skill_name(content_map.get("SKILL.md").ok_or_else(unsupported)?.bytes())?,
            )?;
        }
        Self::recover_at(database, paths, store, request, &root)
    }

    pub(crate) fn recover_at(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        request: SkillSyncRecoveryRequest,
        root: &Path,
    ) -> Result<OperationAccepted, CommandError> {
        request.selection.validate()?;
        if !request.confirm || request.operation_id.get_version_num() != 4 {
            return Err(CommandError::invalid("恢复须确认原操作"));
        }
        let _credential_guard = database
            .credential_write_lock
            .lock()
            .map_err(|_| CommandError::internal("凭据锁不可用"))?;
        let _backup_guard = database
            .backup_write_lock
            .lock()
            .map_err(|_| CommandError::internal("备份锁不可用"))?;
        let _root_lock = root_lock(paths, root)?;
        let (mut plan, status) = database
            .skill_sync_plan(request.operation_id)?
            .ok_or_else(|| CommandError::not_found("同步计划不存在"))?;
        if plan.root_path != normalized_root(root)?
            || plan.request.preview.selection != request.selection
        {
            return Err(CommandError::conflict("恢复路径、工具或 Skill 身份变化"));
        }
        if ["committed", "rolled_back"].contains(&status.as_str()) {
            return Ok(OperationAccepted {
                operation_id: request.operation_id,
                status,
            });
        }
        if plan.rollback_started && !request.rollback {
            return Err(CommandError::conflict("回滚已开始，不能转回正向发布"));
        }
        let cancel = CancellationToken::new();
        let safety = ExportSafetyService::new(database, store, &cancel, &_credential_guard)?;
        let attempted = (|| {
            if request.rollback {
                plan.rollback_started = true;
                database.save_skill_sync_plan(&plan, "rolling_back", 0)?;
            }
            if request.rollback && !plan.publication_started {
                return database.finish_skill_sync(&plan, true);
            }
            if !plan.publication_started {
                for index in 0..plan.backup_list.len() {
                    read_bundle(paths, store, &plan, index)?;
                    database.register_skill_sync_bundle(&plan, index)?;
                }
                let (observed, _) = native::capture(root)?;
                if fingerprint(&observed)? != fingerprint(&plan.observed_file_list)? {
                    return Err(changed());
                }
                plan.publication_started = true;
                database.save_skill_sync_plan(&plan, "publishing", 0)?;
            }
            run(database, paths, store, &mut plan, request.rollback, &safety)
        })();
        if let Err(error) = attempted {
            database.fail_skill_sync(request.operation_id, &error)?;
            return Err(error);
        }
        Ok(OperationAccepted {
            operation_id: request.operation_id,
            status: if request.rollback {
                "rolled_back"
            } else {
                "committed"
            }
            .into(),
        })
    }
}

fn prepare(
    database: &Database,
    paths: &AppPaths,
    selection: SkillSyncSelection,
    root: &Path,
    version: &str,
    cli_revision: Option<u64>,
    safety: &ExportSafetyService<'_>,
) -> Result<Prepared, CommandError> {
    let skill = database.skill(selection.skill_id)?;
    let binding = skill
        .binding_list
        .iter()
        .find(|binding| {
            binding.tool_id == selection.tool_id && binding.target_path == selection.target_path
        })
        .ok_or_else(|| CommandError::not_found("Skill 绑定不存在"))?;
    if skill.revision != selection.expected_skill_revision
        || binding.revision != selection.expected_binding_revision
    {
        return Err(CommandError::conflict("Skill 或绑定修订变化"));
    }
    let hash = skill
        .content_hash
        .as_deref()
        .ok_or_else(|| CommandError::conflict("请先扫描或安装 Skill"))?;
    let captured = snapshot_resources::capture_skill(
        paths,
        selection.skill_id,
        hash,
        10_000,
        MAX_RESOURCE_BYTES,
        || Ok(()),
    )?;
    let (mut desired, source_map) = native::source_contents(selection.skill_id, captured);
    let name = native::skill_name(source_map.get("SKILL.md").ok_or_else(unsupported)?.bytes())?;
    if binding.enabled && skill.enabled {
        if selection.tool_id != ToolId::Codex {
            native::verify_unique_name(root.parent().ok_or_else(unsupported)?, root, &name)?;
        }
        native::verify_user_discovery(&selection.tool_id, root, &name)?;
    }
    let mut folded = BTreeSet::new();
    for file in &desired {
        if !file.relative_path.is_ascii() {
            return Err(CommandError::new(
                ErrorCode::UnsupportedVersion,
                "原生 Skills 同步尚未核实非 ASCII 文件名的跨副本锁身份",
            ));
        }
        if !folded.insert(file.relative_path.to_lowercase()) {
            return Err(CommandError::conflict("源文件路径存在大小写冲突"));
        }
        safety.guard.inspect_bytes(file.relative_path.as_bytes())?;
        safety
            .guard
            .inspect_bytes(source_map[&file.relative_path].bytes())?;
    }
    let (observed, target_map) = native::capture(root)?;
    let path_set = observed
        .iter()
        .chain(&desired)
        .map(|file| file.relative_path.to_lowercase())
        .collect::<BTreeSet<_>>();
    for file in &path_set {
        let mut prefix = file.as_str();
        while let Some(index) = prefix.rfind('/') {
            prefix = &prefix[..index];
            if path_set.contains(prefix) {
                return Err(CommandError::conflict(
                    "原生目录存在文件/目录形状冲突，请先处理后重新审查",
                ));
            }
        }
    }
    let previous = database
        .previous_skill_sync(&selection)?
        .map(|plan| plan.desired_file_list)
        .unwrap_or_default();
    for file in &previous {
        if !observed.iter().any(|current| {
            current.relative_path == file.relative_path
                && current.sha256 == file.sha256
                && current.size == file.size
        }) {
            return Err(changed());
        }
    }
    let enabled = binding.enabled && skill.enabled;
    if !enabled {
        desired.clear();
    }
    for file in &desired {
        if observed.iter().any(|current| {
            current
                .relative_path
                .eq_ignore_ascii_case(&file.relative_path)
        }) && !previous
            .iter()
            .any(|current| current.relative_path == file.relative_path)
        {
            return Err(CommandError::conflict(
                "目标含未受管同名文件，不能接管或覆盖",
            ));
        }
    }
    let file_list = changes(&previous, &desired);
    let preview = SkillSyncPreview {
        selection,
        source_hash: hash.into(),
        target_hash: fingerprint(&observed)?,
        observed_version: version.into(),
        cli_revision,
        enabled,
        file_list,
    };
    Ok(Prepared {
        name,
        preview,
        observed_file_list: observed,
        before: native::pack(&previous, &target_map)?,
        after: native::pack(&desired, &source_map)?,
        previous_file_list: previous,
        desired_file_list: desired,
    })
}

fn changes(before: &[PortableSkillFile], after: &[PortableSkillFile]) -> Vec<SkillSyncChange> {
    let path_set = before
        .iter()
        .chain(after)
        .map(|file| file.relative_path.clone())
        .collect::<BTreeSet<_>>();
    path_set
        .into_iter()
        .map(|relative_path| {
            let previous = before
                .iter()
                .find(|file| file.relative_path == relative_path);
            let desired = after
                .iter()
                .find(|file| file.relative_path == relative_path);
            let action = match (previous, desired) {
                (None, Some(_)) => "add",
                (Some(_), None) => "remove",
                (Some(left), Some(right))
                    if left.sha256 == right.sha256 && left.is_executable == right.is_executable =>
                {
                    "unchanged"
                }
                _ => "update",
            };
            SkillSyncChange {
                relative_path,
                action: action.into(),
            }
        })
        .collect()
}

fn run(
    database: &Database,
    paths: &AppPaths,
    store: &dyn CredentialStore,
    plan: &mut SkillSyncPlan,
    rollback: bool,
    safety: &ExportSafetyService<'_>,
) -> Result<(), CommandError> {
    let root = PathBuf::from(&plan.root_path);
    let previous = &plan.previous_file_list;
    let desired = &plan.desired_file_list;
    let file_list = if rollback { previous } else { desired };
    let body = read_bundle(paths, store, plan, if rollback { 0 } else { 1 })?;
    let content_map = native::unpack(file_list, &body)?;
    if !rollback {
        for (path, content) in &content_map {
            safety.guard.inspect_bytes(path.as_bytes())?;
            safety.guard.inspect_bytes(content.bytes())?;
        }
        if let Some(content) = content_map.get("SKILL.md") {
            let name = native::skill_name(content.bytes())?;
            if plan.request.preview.selection.tool_id != ToolId::Codex {
                native::verify_unique_name(root.parent().ok_or_else(unsupported)?, &root, &name)?;
            }
            native::verify_user_discovery(&plan.request.preview.selection.tool_id, &root, &name)?;
        }
    }
    native::directory(&root, true)?;
    let change_list = changes(previous, desired);
    // 正向先更新正文、最后发布发现入口；禁用先移除入口。目录内仍不承诺整体原子性。
    let mut ordered = change_list.iter().collect::<Vec<_>>();
    ordered.sort_by_key(|entry| {
        (
            if entry.relative_path == "SKILL.md" {
                if file_list.is_empty() { 0 } else { 2 }
            } else {
                1
            },
            entry.relative_path.clone(),
        )
    });
    for (index, entry) in ordered.into_iter().enumerate() {
        let path = root.join(&entry.relative_path);
        native::directory(path.parent().ok_or_else(unsupported)?, true)?;
        let _target_lock = TargetLock::acquire_for_path(&paths.lock_dir, &path)?;
        let before = previous
            .iter()
            .find(|file| file.relative_path == entry.relative_path);
        let after = desired
            .iter()
            .find(|file| file.relative_path == entry.relative_path);
        let current = if filesystem::regular_file_exists(&path)? {
            Some(filesystem::sha256_file(&path)?)
        } else {
            None
        };
        let current_executable = if current.is_some() {
            filesystem::is_executable(&path)?
        } else {
            false
        };
        let expected = file_list
            .iter()
            .find(|file| file.relative_path == entry.relative_path);
        let expected_hash = expected.map(|file| file.sha256.as_str());
        let mode_changed = expected
            .is_some_and(|file| current.is_some() && file.is_executable != current_executable);
        if current.as_deref() != expected_hash || mode_changed {
            if current.as_deref() != before.map(|file| file.sha256.as_str())
                && current.as_deref() != after.map(|file| file.sha256.as_str())
            {
                return Err(changed());
            }
            if let Some(file) = expected {
                let publish = FilePublishPlan::new(
                    &path,
                    current.as_deref(),
                    &file.sha256,
                    plan.request.operation_id,
                )?;
                if filesystem::regular_file_exists(publish.temporary_path())? {
                    publish.verify_staged()?;
                } else {
                    publish
                        .prepare(content_map[&entry.relative_path].bytes())
                        .map_err(|failure| failure.error)?;
                }
                if current.as_deref() != expected_hash {
                    publish.publish().map_err(|failure| failure.error)?;
                }
                filesystem::set_executable(&path, file.is_executable)?;
            } else if let Some(hash) = current {
                filesystem::remove_file_if_hash(&path, &hash)?;
            }
        }
        // 同一操作回滚时，清理正向遗留临时文件只允许匹配原 after 哈希。
        if let Some(after) = after {
            let staged = FilePublishPlan::new(
                &path,
                before.map(|file| file.sha256.as_str()),
                &after.sha256,
                plan.request.operation_id,
            )?;
            if filesystem::regular_file_exists(staged.temporary_path())? {
                staged.verify_staged()?;
                staged.cleanup_staged()?;
            }
        }
        database.save_skill_sync_plan(
            plan,
            if rollback {
                "rolling_back"
            } else {
                "publishing"
            },
            index + 1,
        )?;
    }
    let (observed, _) = native::capture(&root)?;
    // 恢复期间其他用户文件允许继续新增或编辑；终态只核实本次有归属的路径，
    // 否则无法回滚与受管内容无关的外部变化，也不应尝试覆盖这些用户文件。
    for entry in &change_list {
        let current = observed
            .iter()
            .find(|file| file.relative_path == entry.relative_path);
        let expected = file_list
            .iter()
            .find(|file| file.relative_path == entry.relative_path);
        match (current, expected) {
            (None, None) => {}
            (Some(current), Some(expected))
                if current.sha256 == expected.sha256 && current.size == expected.size => {}
            _ => return Err(changed()),
        }
    }
    safety.verify_values(&CancellationToken::new())?;
    database.finish_skill_sync(plan, rollback)
}

fn create_bundle(
    database: &Database,
    paths: &AppPaths,
    store: &dyn CredentialStore,
    plan: &mut SkillSyncPlan,
    index: usize,
    body: &SecretValue,
) -> Result<(), CommandError> {
    let bundle = &plan.backup_list[index];
    let point = &bundle.restore_point;
    let usage = backup::storage_usage(paths);
    if usage.issue_count != 0
        || usage.total_bytes + body.bytes().len() as u64 + 65536 > 2 * 1024 * 1024 * 1024
    {
        return Err(backup_error());
    }
    if store.get(&point.keychain_ref)?.is_some() {
        return Err(backup_error());
    }
    let key = backup::generate_data_key()?;
    let existed = if index == 0 {
        !plan.previous_file_list.is_empty()
    } else {
        !plan.desired_file_list.is_empty()
    };
    let envelope = backup::encrypt_with_keychain(
        &key,
        &point.keychain_ref,
        body.bytes(),
        &plan.root_path,
        &bundle.source_hash,
        existed,
    )?;
    plan.backup_list[index].restore_point.envelope_hash = Some(filesystem::sha256_bytes(&envelope));
    plan.backup_list[index].restore_point.file_size = Some(envelope.len() as u64);
    database.save_skill_sync_plan(plan, "preparing", 0)?;
    let point = &plan.backup_list[index].restore_point;
    // set 出错也回读：只接受与本次生成值一致的结果，否则保留计划供显式恢复。
    let written = store.set(&point.keychain_ref, &key);
    let readback = store.get(&point.keychain_ref)?;
    if !readback
        .as_ref()
        .is_some_and(|value| value.bytes() == key.bytes())
    {
        written?;
        return Err(backup_error());
    }
    let path = paths.encrypted_backup_path(point.backup_id);
    let publish = FilePublishPlan::new_with_lock(
        &path,
        None,
        point.envelope_hash.as_deref().ok_or_else(backup_error)?,
        plan.request.operation_id,
        &paths.lock_dir,
    )?;
    publish
        .prepare(&envelope)
        .map_err(|failure| failure.error)?;
    publish.publish().map_err(|failure| failure.error)?;
    read_bundle(paths, store, plan, index)?;
    database.register_skill_sync_bundle(plan, index)?;
    plan.backup_list[index].is_ready = true;
    database.save_skill_sync_plan(plan, "preparing", 0)
}
fn read_bundle(
    paths: &AppPaths,
    store: &dyn CredentialStore,
    plan: &SkillSyncPlan,
    index: usize,
) -> Result<SecretValue, CommandError> {
    let bundle = plan.backup_list.get(index).ok_or_else(backup_error)?;
    let point = &bundle.restore_point;
    point.validate()?;
    let path = paths.encrypted_backup_path(point.backup_id);
    let envelope = filesystem::read_sensitive_file(&path, backup::MAX_ENVELOPE_SIZE)?;
    if point.envelope_hash.as_deref() != Some(filesystem::sha256_bytes(envelope.bytes()).as_str())
        || point.file_size != Some(envelope.bytes().len() as u64)
    {
        return Err(backup_error());
    }
    let restored = backup::decrypt_with_keychain(store, &point.keychain_ref, envelope.bytes())?;
    let existed = if index == 0 {
        !plan.previous_file_list.is_empty()
    } else {
        !plan.desired_file_list.is_empty()
    };
    if restored.normalized_path != plan.root_path
        || restored.source_hash != bundle.source_hash
        || filesystem::sha256_bytes(restored.content.bytes()) != bundle.source_hash
        || restored.existed != existed
    {
        return Err(backup_error());
    }
    Ok(restored.content)
}
fn root_lock(paths: &AppPaths, root: &Path) -> Result<TargetLock, CommandError> {
    let parent = root
        .parent()
        .and_then(Path::parent)
        .ok_or_else(unsupported)?;
    native::directory(parent, false)?;
    TargetLock::acquire_for_path(
        &paths.lock_dir,
        &parent.join("agent-dock-skills-publication"),
    )
}
fn normalized_root(root: &Path) -> Result<String, CommandError> {
    let parent = root
        .parent()
        .and_then(Path::parent)
        .ok_or_else(unsupported)?;
    let anchor = lock::normalize_target_path(&parent.join("agent-dock-skills-publication"))?;
    let parent = Path::new(&anchor).parent().ok_or_else(unsupported)?;
    let name = root.file_name().ok_or_else(unsupported)?;
    let path = parent.join("skills").join(name);
    let text = path.to_str().ok_or_else(unsupported)?;
    Ok(if cfg!(windows) {
        text.to_lowercase()
    } else {
        text.into()
    })
}
fn fingerprint(value: &impl serde::Serialize) -> Result<String, CommandError> {
    Ok(filesystem::sha256_bytes(
        &serde_json::to_vec(value).map_err(|_| CommandError::internal("同步摘要无法编码"))?,
    ))
}
fn validate_request(request: &SkillSyncExecuteRequest) -> Result<(), CommandError> {
    request.preview.selection.validate()?;
    if !request.confirm
        || request.operation_id.get_version_num() != 4
        || request.preview.file_list.len() > 20_000
        || ![&request.preview.source_hash, &request.preview.target_hash]
            .iter()
            .all(|hash| {
                hash.len() == 64
                    && hash
                        .bytes()
                        .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
            })
    {
        return Err(CommandError::invalid("请确认有效的 Skill 同步审查"));
    }
    Ok(())
}
fn changed() -> CommandError {
    CommandError::new(
        ErrorCode::ExternalModified,
        "原生 Skill 文件已被外部修改，已停止发布；请检查恢复记录",
    )
}
fn unsupported() -> CommandError {
    CommandError::new(
        ErrorCode::UnsupportedVersion,
        "Skills 原生同步仅支持 Windows Claude Code 2.1.220 / Gemini CLI 0.64.0 / Codex 0.162.1 及各自显式配置目录",
    )
}
fn backup_error() -> CommandError {
    CommandError::new(
        ErrorCode::BackupUnavailable,
        "Skill 加密恢复点未完整就绪，已停止原生发布",
    )
}
