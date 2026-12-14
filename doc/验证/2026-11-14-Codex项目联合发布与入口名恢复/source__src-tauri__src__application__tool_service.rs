use crate::{
    application::backup_service::BackupService,
    config::contract,
    domain::{
        CapabilityState, CommandError, ConfigRecoveryRequest, ConfigWriteRequest, ErrorCode,
        OperationAccepted, ToolConfigPreviewRequest, ToolConfigPreviewView,
        ToolConfigPublishRequest, ToolDetection, ToolId, ToolMode,
    },
    platform::{
        AppPaths,
        backup::decrypt_with_keychain,
        credential::CredentialStore,
        filesystem::{self, FilePublishPlan, sha256_file},
        tool_paths,
    },
};
use std::path::Path;

pub struct ToolService;
impl ToolService {
    pub fn rollback_pending(
        database: &crate::repository::Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        request: &ConfigRecoveryRequest,
    ) -> Result<OperationAccepted, CommandError> {
        if request.operation_id.get_version_num() != 4 || !request.confirm {
            return Err(CommandError::invalid("配置回滚需要 UUID v4 和明确确认"));
        }
        let _credential_guard = database
            .credential_write_lock
            .lock()
            .map_err(|_| CommandError::internal("凭据操作锁不可用"))?;
        let _backup_guard = database
            .backup_write_lock
            .lock()
            .map_err(|_| CommandError::internal("恢复点操作锁不可用"))?;
        if let Some(status) = database.completed_config_rollback_result(request.operation_id)? {
            return Ok(OperationAccepted {
                operation_id: request.operation_id,
                status,
            });
        }
        let rollback_plan = database.config_rollback_plan(request.operation_id)?;
        let mut target_path_list = rollback_plan
            .file_list
            .iter()
            .map(|file| {
                crate::platform::lock::normalize_target_path(Path::new(&file.file_path))
                    .map(|key| (key, file.file_path.clone()))
            })
            .collect::<Result<Vec<_>, _>>()?;
        target_path_list.sort_by(|left, right| left.0.cmp(&right.0));
        if target_path_list
            .windows(2)
            .any(|pair| pair[0].0 == pair[1].0)
        {
            return Err(CommandError::new(
                ErrorCode::PathConflict,
                "恢复计划包含重复目标身份",
            ));
        }
        let mut target_lock_map = std::collections::BTreeMap::new();
        for (_, file_path) in target_path_list {
            let guard = crate::platform::lock::TargetLock::acquire_for_path(
                &paths.lock_dir,
                Path::new(&file_path),
            )?;
            target_lock_map.insert(file_path, guard);
        }
        database.set_config_pending_phase(request.operation_id, "rolling_back")?;
        let result = Self::rollback_files(database, paths, store, &rollback_plan, &target_lock_map);
        match result {
            Ok(_restored_file_count) => {
                let completion = database.complete_config_pending(
                    request.operation_id,
                    &rollback_plan.request_hash,
                    "rolled_back",
                    None,
                );
                if let Err(error) = completion {
                    let _ = database.mark_config_pending_recovery(request.operation_id, &error);
                    return Err(error);
                }
                Ok(OperationAccepted {
                    operation_id: request.operation_id,
                    status: "rolled_back".into(),
                })
            }
            Err(error) => {
                let _ = database.mark_config_pending_recovery(request.operation_id, &error);
                Err(error)
            }
        }
    }

    fn rollback_files(
        database: &crate::repository::Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        rollback_plan: &crate::repository::config_operation_repository::ConfigRollbackPlan,
        target_lock_map: &std::collections::BTreeMap<String, crate::platform::lock::TargetLock>,
    ) -> Result<usize, CommandError> {
        let mut publish_list = Vec::new();
        let mut remove_list = Vec::new();
        let mut restored_file_count = 0;
        for file in &rollback_plan.file_list {
            let target = Path::new(&file.file_path);
            target_lock_map
                .get(&file.file_path)
                .ok_or_else(|| CommandError::new(ErrorCode::PathConflict, "恢复目标缺少目标锁"))?
                .verify_target(target)?;
            let actual_hash = if filesystem::regular_file_exists(target)? {
                Some(sha256_file(target)?)
            } else {
                None
            };
            if actual_hash == file.before_hash {
                if let (Some(path_id), Some(before_hash)) = (&file.path_id, &file.before_hash) {
                    super::project_projection_service::ProjectProjectionService::restore_skill_file_name(
                        &file.tool_id, path_id, &file.file_path, before_hash,
                    )?;
                }
                // 多文件发布可能尚未替换本文件，但已经准备了含凭据的临时内容。
                // 只清理同操作、同哈希且权限可核实的暂存项；未知残留保留为待恢复。
                let temporary_path =
                    FilePublishPlan::temporary_path_for(target, rollback_plan.operation_id)?;
                let staged_hash = if filesystem::regular_file_exists(&temporary_path)? {
                    Some(sha256_file(&temporary_path)?)
                } else {
                    None
                };
                let cleanup_hash = if staged_hash.as_ref() == file.before_hash.as_ref() {
                    file.before_hash.as_deref().unwrap_or(&file.after_hash)
                } else {
                    &file.after_hash
                };
                FilePublishPlan::new(
                    target,
                    file.before_hash.as_deref(),
                    cleanup_hash,
                    rollback_plan.operation_id,
                )?
                .cleanup_staged()?;
                continue;
            }
            let expected_after_hash = file.after_exists.then_some(file.after_hash.as_str());
            if actual_hash.as_deref() != expected_after_hash {
                return Err(CommandError::new(
                    ErrorCode::ExternalModified,
                    "配置目标已被外部修改，停止回滚",
                ));
            }
            if let Some(before_hash) = file.before_hash.as_deref() {
                let restore_plan = file.rollback_plan.as_ref().ok_or_else(|| {
                    CommandError::new(ErrorCode::BackupUnavailable, "缺少配置操作回滚恢复点")
                })?;
                if restore_plan.tool_id != file.tool_id {
                    return Err(CommandError::new(
                        ErrorCode::BackupUnavailable,
                        "配置操作回滚恢复点工具不匹配",
                    ));
                }
                let envelope_path = paths.encrypted_backup_path(restore_plan.backup_id);
                let envelope = filesystem::read_sensitive_file(
                    &envelope_path,
                    crate::platform::backup::MAX_ENVELOPE_SIZE,
                )?;
                if restore_plan.envelope_hash.as_deref()
                    != Some(&filesystem::sha256_bytes(envelope.bytes()))
                    || restore_plan.file_size != Some(envelope.bytes().len() as u64)
                {
                    return Err(CommandError::new(
                        ErrorCode::BackupUnavailable,
                        "配置操作回滚恢复点校验失败",
                    ));
                }
                let restored =
                    decrypt_with_keychain(store, &restore_plan.keychain_ref, envelope.bytes())?;
                if !restored.existed
                    || restored.source_hash != before_hash
                    || restored.content.bytes().len() > crate::platform::backup::MAX_SOURCE_SIZE
                    || filesystem::normalized_existing_file_path(target)?
                        != restored.normalized_path
                {
                    return Err(CommandError::new(
                        ErrorCode::BackupUnavailable,
                        "配置操作回滚内容与目标不匹配",
                    ));
                }
                let publish = FilePublishPlan::new(
                    target,
                    expected_after_hash,
                    before_hash,
                    rollback_plan.operation_id,
                )?;
                if file.path_id.as_deref().is_some_and(|path_id| {
                    path_id.starts_with(&format!("{}.skill.", file.tool_id.as_str()))
                }) {
                    // 只有冻结项目意图已核验的 Skill 文件允许重建父目录。
                    // 原文仍只能来自本次操作的加密恢复点，不能用当前资源正文替代。
                    crate::platform::native_skills::directory(
                        target.parent().ok_or_else(|| {
                            CommandError::new(ErrorCode::PathConflict, "Skill 回滚目标缺少父目录")
                        })?,
                        true,
                    )?;
                    target_lock_map[&file.file_path].verify_target(target)?;
                }
                if filesystem::regular_file_exists(publish.temporary_path())? {
                    // 上一次回滚可能在准备后中断；只能复用同一恢复内容的私有暂存。
                    publish.verify_staged()?;
                } else {
                    publish
                        .prepare(restored.content.bytes())
                        .map_err(|failure| failure.error)?;
                }
                database.set_config_file_phase(
                    rollback_plan.operation_id,
                    &file.file_path,
                    "staged",
                )?;
                publish_list.push((file.file_path.clone(), publish));
            } else {
                // 先核验并准备整组恢复原文，避免后续文件冲突时已删除其他新增文件。
                remove_list.push(file);
            }
        }
        for file in remove_list {
            let target = Path::new(&file.file_path);
            target_lock_map[&file.file_path].verify_target(target)?;
            filesystem::remove_file_if_hash(target, &file.after_hash)?;
            database.set_config_file_phase(
                rollback_plan.operation_id,
                &file.file_path,
                "published",
            )?;
            restored_file_count += 1;
        }
        for (file_path, publish) in publish_list {
            target_lock_map[&file_path].verify_target(Path::new(&file_path))?;
            publish.publish().map_err(|failure| failure.error)?;
            database.set_config_file_phase(rollback_plan.operation_id, &file_path, "published")?;
            restored_file_count += 1;
        }
        for file in &rollback_plan.file_list {
            if let (Some(path_id), Some(before_hash)) = (&file.path_id, &file.before_hash) {
                super::project_projection_service::ProjectProjectionService::restore_skill_file_name(
                    &file.tool_id, path_id, &file.file_path, before_hash,
                )?;
            }
        }
        Ok(restored_file_count)
    }

    pub fn pending_operations(
        database: &crate::repository::Database,
    ) -> Result<Vec<crate::domain::ToolPendingOperationView>, CommandError> {
        database.list_pending_config_operations()
    }

    pub fn binding(
        database: &crate::repository::Database,
        tool: &ToolId,
    ) -> Result<crate::domain::ToolBindingView, CommandError> {
        database.tool_binding(tool)
    }
    pub fn switch_routing_provider(
        database: &crate::repository::Database,
        request: &ConfigWriteRequest,
    ) -> Result<OperationAccepted, CommandError> {
        database.switch_routing_provider(request)
    }

    /// 先提交 Agent Dock 内部模式，原生工具投影由后续已核实契约负责。
    pub fn set_mode(
        database: &crate::repository::Database,
        request: &ConfigWriteRequest,
    ) -> Result<OperationAccepted, CommandError> {
        database.set_tool_mode(request)
    }
    pub fn detect(
        database: &crate::repository::Database,
        paths: &AppPaths,
    ) -> Result<Vec<ToolDetection>, CommandError> {
        let mut detection_list = Vec::new();
        for contract in contract::catalog()? {
            let cli = super::cli_service::CliService::resolve_for_tool(
                database,
                paths,
                &contract.tool_id,
            );
            let version = cli.as_ref().ok().map(|cli| cli.version.clone());
            let mut detection = ToolDetection {
                tool_id: contract.tool_id.clone(),
                path_id: None,
                version,
                version_source: None,
                contract_version: contract.contract_version,
                capability_state: CapabilityState::Unverified,
                config_hash: None,
                detected: false,
                read_only_reason: Some("版本和可写字段尚未核实，禁止改写原生文件".into()),
                restart_required: None,
            };
            if detection.version.is_some() {
                detection.version_source = Some(
                    if cli
                        .as_ref()
                        .ok()
                        .is_some_and(|cli| cli.managed_revision.is_some())
                    {
                        "agent_dock"
                    } else {
                        "path_unique_candidate"
                    }
                    .into(),
                );
            }
            if let Some(path_contract) = contract
                .paths
                .iter()
                .filter(|path| path.platform == tool_paths::current_platform())
                .min_by_key(|path| path.priority)
            {
                match tool_paths::resolve(&detection.tool_id, &path_contract.path_template) {
                    Ok(path) => {
                        detection.path_id = Some(format!("{}.config", detection.tool_id.as_str()));
                        match path.symlink_metadata() {
                            Ok(metadata) if metadata.file_type().is_symlink() => {
                                detection.capability_state = CapabilityState::Invalid;
                                detection.read_only_reason =
                                    Some("配置路径是链接，当前不读取".into());
                            }
                            Ok(metadata)
                                if metadata.is_file() && metadata.len() <= 64 * 1024 * 1024 =>
                            {
                                detection.detected = true;
                                match sha256_file(&path) {
                                    Ok(hash) => detection.config_hash = Some(hash),
                                    Err(_) => {
                                        detection.capability_state = CapabilityState::Invalid;
                                        detection.read_only_reason =
                                            Some("配置文件无法读取，未返回原始内容".into());
                                    }
                                }
                            }
                            Ok(_) => {
                                detection.capability_state = CapabilityState::Invalid;
                                detection.read_only_reason =
                                    Some("配置文件类型无效或超过 64 MiB 发现上限".into());
                            }
                            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                                detection.read_only_reason =
                                    Some("已声明路径当前不存在；不会创建空配置".into());
                            }
                            Err(_) => {
                                detection.capability_state = CapabilityState::Invalid;
                                detection.read_only_reason = Some("配置路径不可访问".into());
                            }
                        }
                    }
                    Err(error) => {
                        detection.capability_state = CapabilityState::Invalid;
                        detection.read_only_reason = Some(error.message);
                    }
                }
            } else {
                detection.read_only_reason =
                    Some("此平台的配置路径尚未取得证据，未执行路径探测".into());
            }
            if detection.detected
                && detection.config_hash.is_some()
                && detection.capability_state != CapabilityState::Invalid
                && contract.capabilities.direct == CapabilityState::Verified
                && contract
                    .verify_observed_version(detection.version.as_deref())
                    .is_ok()
            {
                detection.capability_state = CapabilityState::Verified;
                detection.read_only_reason = None;
                detection.restart_required = match contract.requires_restart.as_str() {
                    "yes" => Some(true),
                    "no" => Some(false),
                    _ => None,
                };
            }
            if let Err(error) = cli
                .as_ref()
                .map_err(Clone::clone)
                .and_then(|cli| cli.verify_current(database))
            {
                if detection.tool_id == ToolId::Codex {
                    detection.version = None;
                    detection.version_source = None;
                    if detection.capability_state != CapabilityState::Invalid {
                        detection.capability_state = CapabilityState::Unverified;
                        detection.read_only_reason = Some(error.message);
                    }
                    detection.restart_required = None;
                }
            }
            detection_list.push(detection);
        }
        Ok(detection_list)
    }
    pub fn read_config(
        database: &crate::repository::Database,
        paths: &AppPaths,
        tool: ToolId,
    ) -> Result<crate::domain::ToolConfigReadView, CommandError> {
        let contract = contract::catalog()?
            .into_iter()
            .find(|item| item.tool_id == tool)
            .ok_or_else(|| CommandError::not_found("工具契约不存在"))?;
        let cli = super::cli_service::CliService::resolve_for_tool(database, paths, &tool);
        let version_error = crate::config::reader::has_writable_fields(&contract)
            .then(|| {
                cli.as_ref()
                    .map_err(Clone::clone)
                    .and_then(|cli| contract.verify_observed_version(Some(&cli.version)))
                    .err()
            })
            .flatten();
        let mut snapshot = crate::config::reader::read(tool, &contract)?;
        if let Ok(cli) = &cli {
            cli.verify_current(database)?;
            snapshot.cli_revision = cli.managed_revision;
        }
        if let Some(error) = version_error {
            snapshot.read_only = true;
            snapshot.read_only_reason = Some(error.message);
        }
        Ok(snapshot)
    }

    pub fn preview_config(
        database: &crate::repository::Database,
        paths: &AppPaths,
        request: ToolConfigPreviewRequest,
    ) -> Result<ToolConfigPreviewView, CommandError> {
        crate::domain::cli_managed::validate_cli_revision(request.expected_cli_revision)?;
        let contract = contract::catalog()?
            .into_iter()
            .find(|item| item.tool_id == request.tool_id)
            .ok_or_else(|| CommandError::not_found("工具契约不存在"))?;
        let path_contract = contract
            .paths
            .iter()
            .filter(|path| path.platform == tool_paths::current_platform())
            .min_by_key(|path| path.priority)
            .ok_or_else(|| {
                CommandError::new(ErrorCode::UnsupportedVersion, "此平台没有已核实的配置路径")
            })?;
        let path = tool_paths::resolve(&request.tool_id, &path_contract.path_template)?;
        let cli =
            super::cli_service::CliService::resolve_for_tool(database, paths, &request.tool_id);
        if let Ok(cli) = &cli {
            cli.verify_revision(request.expected_cli_revision)?;
        }
        let (bytes, config_hash) = crate::config::reader::read_source(&path)?;
        if config_hash != request.expected_config_hash {
            return Err(CommandError::new(
                ErrorCode::ExternalModified,
                "配置文件哈希已变化，请重新读取后再预览",
            ));
        }
        let patch_list = request
            .patch_list
            .into_iter()
            .map(|patch| crate::config::writer::ConfigFieldPatch {
                key_path: patch.key_path,
                value: patch.value,
            })
            .collect::<Vec<_>>();
        let diff_list =
            crate::config::writer::preview_managed_fields(&contract, &bytes, &patch_list)?
                .into_iter()
                .map(|diff| crate::domain::ToolConfigFieldDiff {
                    key_path: diff.key_path,
                    before: diff.before,
                    after: diff.after,
                    changed: diff.changed,
                    redacted: diff.redacted,
                })
                .collect();
        let can_publish = crate::config::reader::has_writable_fields(&contract)
            && cli
                .as_ref()
                .is_ok_and(|cli| contract.verify_observed_version(Some(&cli.version)).is_ok());
        if let Ok(cli) = &cli {
            cli.verify_current(database)?;
        }
        Ok(ToolConfigPreviewView {
            tool_id: request.tool_id,
            path_id: format!("{}.config", contract.tool_id.as_str()),
            config_hash,
            cli_revision: cli.as_ref().ok().and_then(|cli| cli.managed_revision),
            format: contract.config_format,
            diff_list,
            read_only: !can_publish,
            read_only_reason: (!can_publish)
                .then(|| "预览不会写入工具原生文件；写入仍受版本契约门禁保护".into()),
        })
    }

    pub fn publish_config(
        database: &crate::repository::Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        request: ToolConfigPublishRequest,
    ) -> Result<OperationAccepted, CommandError> {
        crate::domain::cli_managed::validate_cli_revision(request.expected_cli_revision)?;
        if request.operation_id.get_version_num() != 4 || !request.confirm {
            return Err(CommandError::invalid("配置发布需要 UUID v4 和明确确认"));
        }
        let request_hash = crate::platform::filesystem::sha256_bytes(
            &serde_json::to_vec(&request)
                .map_err(|_| CommandError::internal("配置发布请求编码失败"))?,
        );
        if let Some(result) =
            database.completed_config_operation_result(request.operation_id, &request_hash)?
        {
            return Ok(OperationAccepted {
                operation_id: request.operation_id,
                status: result,
            });
        }
        let contract = contract::catalog()?
            .into_iter()
            .find(|item| item.tool_id == request.tool_id)
            .ok_or_else(|| CommandError::not_found("工具契约不存在"))?;
        let cli =
            super::cli_service::CliService::resolve_for_tool(database, paths, &request.tool_id)?;
        cli.verify_revision(request.expected_cli_revision)?;
        contract.verify_observed_version(Some(&cli.version))?;
        cli.verify_current(database)?;
        let path_contract = contract
            .paths
            .iter()
            .filter(|path| path.platform == tool_paths::current_platform())
            .min_by_key(|path| path.priority)
            .ok_or_else(|| {
                CommandError::new(ErrorCode::UnsupportedVersion, "此平台没有已核实的配置路径")
            })?;
        let target_path = tool_paths::resolve(&request.tool_id, &path_contract.path_template)?;
        Self::publish_config_file(
            database,
            paths,
            store,
            &request,
            &contract,
            &target_path,
            &request_hash,
        )
    }

    // 仅内部复用已通过契约门禁的发布管线；外部请求不能指定契约或物理路径。
    pub(crate) fn publish_config_file(
        database: &crate::repository::Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        request: &ToolConfigPublishRequest,
        contract: &contract::ToolContract,
        target_path: &Path,
        request_hash: &str,
    ) -> Result<OperationAccepted, CommandError> {
        if request.operation_id.get_version_num() != 4 || !request.confirm {
            return Err(CommandError::invalid("配置发布需要 UUID v4 和明确确认"));
        }
        let (mode, capability) = match request.mode {
            ToolMode::Direct => ("direct", &contract.capabilities.direct),
            ToolMode::Routing => ("routing", &contract.capabilities.routing),
            ToolMode::Aggregation => ("aggregation", &contract.capabilities.aggregation),
        };
        if contract.tool_id != request.tool_id
            || *capability != CapabilityState::Verified
            || contract.managed_fields.is_empty()
            || contract.direct_companion.is_some()
        {
            return Err(CommandError::new(
                ErrorCode::UnsupportedVersion,
                "工具版本或字段未核实，或需要双文件认证协调；请使用专用直连切换入口",
            ));
        }
        if request.patch_list.iter().any(|patch| {
            !contract
                .managed_fields
                .iter()
                .any(|field| field.mode == mode && field.key_path == patch.key_path)
        }) {
            return Err(CommandError::invalid("配置字段不属于当前模式的受管范围"));
        }
        // 与回滚共用备份锁→目标锁的顺序，持有至终态，避免清理回滚依据或锁顺序反转。
        let backup_guard = database
            .backup_write_lock
            .lock()
            .map_err(|_| CommandError::internal("备份操作锁不可用"))?;
        let target_lock =
            crate::platform::lock::TargetLock::acquire_for_path(&paths.lock_dir, target_path)?;
        let target_identity = crate::platform::lock::normalize_target_path(target_path)?;
        for pending_path in database.config_pending_target_paths()? {
            if crate::platform::lock::normalize_target_path(Path::new(&pending_path))?
                == target_identity
            {
                return Err(CommandError::new(
                    ErrorCode::RecoveryRequired,
                    "目标存在未完成配置操作，请先恢复",
                ));
            }
        }
        let (original_bytes, before_hash) = crate::config::reader::read_source(target_path)?;
        let original_bytes = zeroize::Zeroizing::new(original_bytes);
        if before_hash != request.expected_config_hash {
            return Err(CommandError::new(
                ErrorCode::ExternalModified,
                "配置文件哈希已变化，请重新加载后再发布",
            ));
        }
        let patch_list = request
            .patch_list
            .iter()
            .cloned()
            .map(|patch| crate::config::writer::ConfigFieldPatch {
                key_path: patch.key_path,
                value: patch.value,
            })
            .collect::<Vec<_>>();
        let patched_bytes = zeroize::Zeroizing::new(crate::config::writer::merge_managed_fields(
            contract,
            &original_bytes,
            &patch_list,
        )?);
        let planned_after_hash = crate::platform::filesystem::sha256_bytes(&patched_bytes);
        if planned_after_hash == before_hash {
            return Ok(OperationAccepted {
                operation_id: request.operation_id,
                status: "unchanged".into(),
            });
        }
        let file_path = target_path
            .to_str()
            .ok_or_else(|| CommandError::invalid("配置路径必须为有效 Unicode"))?
            .to_owned();
        let path_id = format!("{}.config", request.tool_id.as_str());
        let first_write_plan =
            if database.has_tool_first_write_restore_point(&request.tool_id, &path_id)? {
                None
            } else {
                Some(crate::domain::backup::ToolRestorePointPlan::new(
                    request.operation_id,
                    request.tool_id.clone(),
                    path_id.clone(),
                    crate::domain::backup::ToolRestorePointKind::ToolFirstWrite,
                ))
            };
        let pending = crate::repository::config_operation_repository::ConfigPendingPlan {
            operation_id: request.operation_id,
            owner: crate::repository::config_operation_repository::ConfigPendingOwner::Tool(
                request.tool_id.clone(),
            ),
            operation_type: "tool_config_publish".into(),
            request_hash: request_hash.to_owned(),
            target_provider_id: None,
            target_state_json: serde_json::json!({
                "mode": request.mode.clone(),
                "afterHash": planned_after_hash,
            })
            .to_string(),
            expected_revision: 0,
            source_versions_json: serde_json::json!({
                "contractVersion": contract.contract_version,
                "verifiedVersions": contract.verified_versions,
            })
            .to_string(),
            file_list: vec![
                crate::repository::config_operation_repository::ConfigPendingFile {
                    tool_id: request.tool_id.clone(),
                    file_path: file_path.clone(),
                    before_hash: Some(before_hash),
                    after_hash: planned_after_hash,
                    temp_path: Some(
                        FilePublishPlan::temporary_path_for(target_path, request.operation_id)?
                            .to_str()
                            .ok_or_else(|| CommandError::invalid("暂存路径必须为有效 Unicode"))?
                            .to_owned(),
                    ),
                    rollback_temp_path: None,
                },
            ],
        };
        database.create_config_pending(&pending)?;
        let result = crate::config::writer::publish_managed_fields(
            contract,
            target_path,
            &target_lock,
            request.operation_id,
            Some(&request.expected_config_hash),
            &patch_list,
            |attempt_count, before_hash, after_hash| {
                if attempt_count > 1 {
                    database.rebase_config_pending_file(
                        request.operation_id,
                        &file_path,
                        attempt_count,
                        before_hash,
                        after_hash,
                    )?;
                } else if let Some(first_write_plan) = &first_write_plan {
                    BackupService::capture_tool_file_under_lock(
                        database,
                        paths,
                        store,
                        first_write_plan,
                        target_path,
                        &backup_guard,
                    )?;
                }
                let rollback_plan = crate::domain::backup::ToolRestorePointPlan::new(
                    request.operation_id,
                    request.tool_id.clone(),
                    path_id.clone(),
                    crate::domain::backup::ToolRestorePointKind::OperationRollback,
                );
                BackupService::capture_tool_file_under_lock(
                    database,
                    paths,
                    store,
                    &rollback_plan,
                    target_path,
                    &backup_guard,
                )?;
                database.set_config_pending_phase(request.operation_id, "prepared")?;
                database.set_config_pending_phase(request.operation_id, "publishing")
            },
        );
        let result = match result {
            Ok(result) => result,
            Err(error) => {
                let _ = database.mark_config_pending_recovery(request.operation_id, &error);
                return Err(error);
            }
        };
        if let Err(error) = database
            .mark_config_file_published(request.operation_id, &file_path, &result.after_hash)
            .and_then(|_| {
                database.set_config_pending_phase(request.operation_id, "files_published")
            })
            .and_then(|_| {
                database.complete_config_pending(
                    request.operation_id,
                    request_hash,
                    "committed",
                    None,
                )
            })
        {
            let _ = database.mark_config_pending_recovery(request.operation_id, &error);
            return Err(error);
        }
        Ok(OperationAccepted {
            operation_id: request.operation_id,
            status: "committed".into(),
        })
    }
}
