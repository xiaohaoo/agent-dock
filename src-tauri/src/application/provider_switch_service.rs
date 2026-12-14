use crate::{
    application::backup_service::BackupService,
    config::{
        contract::{self, ToolContract},
        gemini_auth,
        provider_projection::ProviderProjection,
        reader,
        writer::group::{self, ConfigProjectionTarget},
    },
    domain::{
        CapabilityState, CommandError, ErrorCode, OperationAccepted, ToolId,
        backup::{ToolRestorePointKind, ToolRestorePointPlan},
        credential::{CredentialBinding, CredentialKind},
        provider_switch::{
            DirectCompanionDiff, DirectCompanionHash, DirectProviderPreview,
            DirectProviderSelection, DirectProviderSwitchRequest,
        },
    },
    platform::{
        AppPaths,
        backup::decrypt_with_keychain,
        credential::{CredentialStore, SecretValue},
        filesystem::{self, FilePublishPlan},
        lock::{self, TargetLock},
        tool_paths,
    },
    repository::{
        Database, DirectProviderFileReceipt, DirectProviderSource,
        config_operation_repository::{ConfigFileRebase, ConfigPendingFile, ConfigPendingPlan},
    },
};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

pub struct ProviderSwitchService;

impl ProviderSwitchService {
    pub(super) fn production_contract(
        database: &Database,
        paths: &AppPaths,
        tool_id: &ToolId,
    ) -> Result<(ToolContract, PathBuf, super::cli_service::CliToolResolution), CommandError> {
        let contract = contract::catalog()?
            .into_iter()
            .find(|item| &item.tool_id == tool_id)
            .ok_or_else(|| CommandError::not_found("工具契约不存在"))?;
        if !cfg!(windows)
            || contract.capabilities.direct != CapabilityState::Verified
            || contract.direct_provider_profiles.is_empty()
        {
            return Err(CommandError::new(
                ErrorCode::UnsupportedVersion,
                "此工具/平台的原生直连投影尚未核实",
            ));
        }
        let cli = super::cli_service::CliService::resolve_for_tool(database, paths, tool_id)?;
        contract.verify_observed_version(Some(&cli.version))?;
        let path_contract = contract
            .paths
            .iter()
            .filter(|path| path.platform == tool_paths::current_platform())
            .min_by_key(|path| path.priority)
            .ok_or_else(|| {
                CommandError::new(ErrorCode::UnsupportedVersion, "当前平台没有已核实原生路径")
            })?;
        let path = tool_paths::resolve(tool_id, &path_contract.path_template)?;
        Ok((contract, path, cli))
    }

    pub fn preview(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        mut selection: DirectProviderSelection,
    ) -> Result<DirectProviderPreview, CommandError> {
        selection.validate()?;
        let (contract, path, cli) = Self::production_contract(database, paths, &selection.tool_id)?;
        if selection.expected_cli_revision.is_some() {
            cli.verify_revision(selection.expected_cli_revision)?;
        }
        selection.expected_cli_revision = cli.managed_revision;
        let preview = Self::preview_with_contract(
            database,
            store,
            selection,
            &contract,
            &path,
            &cli.version,
        )?;
        cli.verify_current(database)?;
        Ok(preview)
    }

    pub fn execute(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        request: DirectProviderSwitchRequest,
    ) -> Result<OperationAccepted, CommandError> {
        request.validate()?;
        let request_hash = filesystem::sha256_bytes(
            &serde_json::to_vec(&request)
                .map_err(|_| CommandError::internal("直连请求无法编码"))?,
        );
        if let Some(status) =
            database.completed_config_operation_result(request.operation_id, &request_hash)?
        {
            return Ok(OperationAccepted {
                operation_id: request.operation_id,
                status,
            });
        }
        let (contract, path, cli) =
            Self::production_contract(database, paths, &request.selection.tool_id)?;
        cli.verify_revision(request.selection.expected_cli_revision)?;
        cli.verify_current(database)?;
        Self::execute_with_contract(
            database,
            paths,
            store,
            request,
            &contract,
            &path,
            &cli.version,
        )
    }

    fn verify_contract(
        contract: &ToolContract,
        tool_id: &ToolId,
        version: &str,
    ) -> Result<(), CommandError> {
        contract.verify_observed_version(Some(version))?;
        if &contract.tool_id != tool_id
            || contract.capabilities.direct != CapabilityState::Verified
            || contract.direct_provider_profiles.is_empty()
        {
            return Err(CommandError::new(
                ErrorCode::UnsupportedVersion,
                "工具版本不在已核实的直连投影范围内",
            ));
        }
        Ok(())
    }

    fn load_source(
        database: &Database,
        store: &dyn CredentialStore,
        selection: &DirectProviderSelection,
        contract: &ToolContract,
    ) -> Result<(DirectProviderSource, CredentialBinding, SecretValue), CommandError> {
        let source = database.direct_provider_source(selection)?;
        ProviderProjection::profile(contract, &source.provider, &selection.model_id)?;
        let mut binding_list = source
            .credential_list
            .iter()
            .filter(|binding| binding.kind == CredentialKind::ApiKey && binding.slot.is_empty());
        let binding = binding_list
            .next()
            .ok_or_else(|| {
                CommandError::new(ErrorCode::CredentialConflict, "Provider 尚未关联 API Key")
            })?
            .clone();
        if binding_list.next().is_some() {
            return Err(CommandError::new(
                ErrorCode::CredentialConflict,
                "Provider 主凭据来源不唯一",
            ));
        }
        let key = store
            .get(&binding.reference)
            .map_err(|_| CommandError::new(ErrorCode::KeychainUnavailable, "系统密钥链无法读取"))?
            .ok_or_else(|| {
                CommandError::new(
                    ErrorCode::CredentialConflict,
                    "Provider API Key 不存在，请重新关联",
                )
            })?;
        Ok((source, binding, key))
    }

    fn companion_target(
        contract: &ToolContract,
        target: &Path,
        selection: &DirectProviderSelection,
        require_hash: bool,
    ) -> Result<Option<PathBuf>, CommandError> {
        let Some(companion) = &contract.direct_companion else {
            if !selection.companion_hash_list.is_empty() {
                return Err(CommandError::invalid("此工具没有伴随配置文件"));
            }
            return Ok(None);
        };
        if contract.tool_id != ToolId::GeminiCli
            || companion.kind != "gemini_api_key"
            || companion.path_id != "gemini_cli.auth_settings"
            || companion.path_template != "{gemini_home}/.gemini/settings.json"
            || selection
                .companion_hash_list
                .iter()
                .any(|file| file.path_id != companion.path_id)
            || (require_hash && selection.companion_hash_list.len() != 1)
        {
            return Err(CommandError::invalid(
                "缺少已审查的认证设置哈希或伴随契约无效",
            ));
        }
        // 生产主路径已由编译契约解析；伴随路径固定同目录，避免再次读取环境产生混合来源。
        Ok(Some(target.with_file_name("settings.json")))
    }

    pub(crate) fn preview_with_contract(
        database: &Database,
        store: &dyn CredentialStore,
        mut selection: DirectProviderSelection,
        contract: &ToolContract,
        target: &Path,
        observed_version: &str,
    ) -> Result<DirectProviderPreview, CommandError> {
        selection.validate()?;
        Self::verify_contract(contract, &selection.tool_id, observed_version)?;
        let companion_target = Self::companion_target(contract, target, &selection, false)?;
        let _credential_guard = database
            .credential_write_lock
            .lock()
            .map_err(|_| CommandError::internal("凭据锁不可用"))?;
        let (source, _, key) = Self::load_source(database, store, &selection, contract)?;
        let (original, hash) = reader::read_source(target)?;
        let original = SecretValue::new(original);
        if hash != selection.expected_config_hash {
            return Err(CommandError::new(
                ErrorCode::ExternalModified,
                "原生配置已变化，请重新读取",
            ));
        }
        let projection =
            ProviderProjection::new(contract, &source.provider, &selection.model_id, &key)?;
        let diff_list = projection.preview(original.bytes())?;
        let mut companion_diff_list = Vec::new();
        if let Some(path) = &companion_target {
            let (original, hash) = reader::read_source(path)?;
            let original = SecretValue::new(original);
            if selection
                .companion_hash_list
                .first()
                .is_some_and(|file| file.sha256 != hash)
            {
                return Err(CommandError::new(
                    ErrorCode::ExternalModified,
                    "认证设置已变化，请重新读取",
                ));
            }
            companion_diff_list.push(DirectCompanionDiff {
                path_id: "gemini_cli.auth_settings".into(),
                diff_list: gemini_auth::preview(original.bytes())?,
            });
            selection.companion_hash_list = vec![DirectCompanionHash {
                path_id: "gemini_cli.auth_settings".into(),
                sha256: hash,
            }];
        }
        if filesystem::sha256_file(target)? != hash
            || companion_target.as_ref().is_some_and(|path| {
                filesystem::sha256_file(path).ok().as_deref()
                    != selection
                        .companion_hash_list
                        .first()
                        .map(|file| file.sha256.as_str())
            })
        {
            return Err(CommandError::new(
                ErrorCode::ExternalModified,
                "原生配置在预览时发生变化",
            ));
        }
        let has_change = diff_list
            .iter()
            .chain(companion_diff_list.iter().flat_map(|file| &file.diff_list))
            .any(|diff| diff.changed);
        Ok(DirectProviderPreview {
            selection,
            contract_version: contract.contract_version,
            observed_version: observed_version.to_owned(),
            diff_list,
            companion_diff_list,
            restart_required: if has_change {
                restart_state(contract)
            } else {
                Some(false)
            },
        })
    }

    /// 外部命令只能使用生产契约解析的路径和实际 CLI 版本；合成输入仅用于隔离测试。
    pub(crate) fn execute_with_contract(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        request: DirectProviderSwitchRequest,
        contract: &ToolContract,
        target: &Path,
        observed_version: &str,
    ) -> Result<OperationAccepted, CommandError> {
        request.validate()?;
        let request_hash = filesystem::sha256_bytes(
            &serde_json::to_vec(&request)
                .map_err(|_| CommandError::internal("直连请求无法编码"))?,
        );
        if let Some(status) =
            database.completed_config_operation_result(request.operation_id, &request_hash)?
        {
            return Ok(OperationAccepted {
                operation_id: request.operation_id,
                status,
            });
        }
        Self::verify_contract(contract, &request.selection.tool_id, observed_version)?;
        let _credential_guard = database
            .credential_write_lock
            .lock()
            .map_err(|_| CommandError::internal("凭据锁不可用"))?;
        let backup_guard = database
            .backup_write_lock
            .lock()
            .map_err(|_| CommandError::internal("备份锁不可用"))?;
        let companion_target = Self::companion_target(contract, target, &request.selection, true)?;
        let mut target_path_list = vec![target.to_path_buf()];
        if let Some(path) = companion_target {
            target_path_list.push(path);
        }
        let mut ordered_list = target_path_list
            .iter()
            .enumerate()
            .map(|(index, path)| Ok((lock::normalize_target_path(path)?, index)))
            .collect::<Result<Vec<_>, CommandError>>()?;
        ordered_list.sort_by(|left, right| left.0.cmp(&right.0));
        let mut lock_map = BTreeMap::new();
        for (_, index) in &ordered_list {
            lock_map.insert(
                *index,
                TargetLock::acquire_for_path(&paths.lock_dir, &target_path_list[*index])?,
            );
        }
        for pending_path in database.config_pending_target_paths()? {
            let identity = lock::normalize_target_path(Path::new(&pending_path))?;
            if ordered_list
                .iter()
                .any(|(target_identity, _)| *target_identity == identity)
            {
                return Err(CommandError::new(
                    ErrorCode::RecoveryRequired,
                    "原生配置存在待恢复操作，请先处理",
                ));
            }
        }
        let (source, binding, key) =
            Self::load_source(database, store, &request.selection, contract)?;
        let verify_source = || -> Result<(), CommandError> {
            let current = database.direct_provider_source(&request.selection)?;
            if current.source_sha256 != source.source_sha256 {
                return Err(CommandError::conflict(
                    "Provider 或工具来源已变化，请重新审查",
                ));
            }
            let current_key = store
                .get(&binding.reference)
                .map_err(|_| {
                    CommandError::new(ErrorCode::KeychainUnavailable, "系统密钥链无法读取")
                })?
                .ok_or_else(|| {
                    CommandError::new(ErrorCode::CredentialConflict, "原凭据引用已不可读")
                })?;
            if current_key.bytes() != key.bytes() {
                return Err(CommandError::new(
                    ErrorCode::CredentialConflict,
                    "原凭据内容已变化，停止投影",
                ));
            }
            Ok(())
        };
        let projection = ProviderProjection::new(
            contract,
            &source.provider,
            &request.selection.model_id,
            &key,
        )?;
        let mut path_id_list = vec![format!("{}.config", request.selection.tool_id.as_str())];
        path_id_list.extend(
            request
                .selection
                .companion_hash_list
                .iter()
                .map(|file| file.path_id.clone()),
        );
        let mut expected_hash_list = vec![request.selection.expected_config_hash.as_str()];
        expected_hash_list.extend(
            request
                .selection
                .companion_hash_list
                .iter()
                .map(|file| file.sha256.as_str()),
        );
        let file_path_list = target_path_list
            .iter()
            .map(|path| {
                path.to_str()
                    .map(str::to_owned)
                    .ok_or_else(|| CommandError::invalid("原生路径不是有效 Unicode"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mut first_plan_list = vec![source.first_restore_point.as_ref()];
        if target_path_list.len() > 1 {
            first_plan_list.push(source.companion_restore_point.as_ref());
        }
        let mut first_backup_id_list = first_plan_list
            .iter()
            .map(|plan| plan.map(|plan| plan.backup_id))
            .collect::<Vec<_>>();
        for (index, plan) in first_plan_list.iter().enumerate() {
            if let Some(plan) = plan {
                let envelope = filesystem::read_sensitive_file(
                    &paths.encrypted_backup_path(plan.backup_id),
                    crate::platform::backup::MAX_ENVELOPE_SIZE,
                )?;
                if plan.envelope_hash.as_deref()
                    != Some(filesystem::sha256_bytes(envelope.bytes()).as_str())
                    || plan.file_size != Some(envelope.bytes().len() as u64)
                {
                    return Err(CommandError::new(
                        ErrorCode::BackupUnavailable,
                        "原始恢复点密文已变化",
                    ));
                }
                let restored = decrypt_with_keychain(store, &plan.keychain_ref, envelope.bytes())?;
                if !restored.existed
                    || restored.normalized_path
                        != filesystem::normalized_existing_file_path(&target_path_list[index])?
                {
                    return Err(CommandError::new(
                        ErrorCode::BackupUnavailable,
                        "原始恢复点属于其他配置路径，请重新关联",
                    ));
                }
            }
        }
        let companion_fields = gemini_auth::managed_fields();
        let mut merge_main = |bytes: &[u8]| projection.merge(bytes);
        let mut merge_auth = gemini_auth::merge;
        let mut target_list = vec![ConfigProjectionTarget {
            path: &target_path_list[0],
            config_format: &contract.config_format,
            managed_fields: &contract.managed_fields,
            target_lock: &lock_map[&0],
            expected_hash: Some(expected_hash_list[0]),
            merge: &mut merge_main,
        }];
        if target_path_list.len() > 1 {
            target_list.push(ConfigProjectionTarget {
                path: &target_path_list[1],
                config_format: "json",
                managed_fields: &companion_fields,
                target_lock: &lock_map[&1],
                expected_hash: Some(expected_hash_list[1]),
                merge: &mut merge_auth,
            });
        }
        let mut pending_created = false;
        let result = (|| -> Result<(), CommandError> {
            let receipt = group::publish_config_projection_group(
                request.operation_id, &mut target_list,
                |attempt, generation_list| {
                    verify_source()?;
                    let file_list = generation_list.iter().enumerate().map(|(index, generation)| {
                        Ok(ConfigPendingFile {
                            tool_id: request.selection.tool_id.clone(),
                            file_path: file_path_list[index].clone(),
                            before_hash: Some(generation.before_hash.clone()),
                            after_hash: generation.after_hash.clone(),
                            temp_path: Some(FilePublishPlan::temporary_path_for(&target_path_list[index], request.operation_id)?
                                .to_str().ok_or_else(|| CommandError::invalid("暂存路径无效"))?.to_owned()),
                            rollback_temp_path: None,
                        })
                    }).collect::<Result<Vec<_>, CommandError>>()?;
                    if attempt == 1 {
                        let file_mapping_list = path_id_list.iter().zip(&file_path_list).map(|(path_id, file_path)| {
                            serde_json::json!({"pathId":path_id,"filePath":file_path})
                        }).collect::<Vec<_>>();
                        let mut state = serde_json::json!({"selection":request.selection,"filePathList":file_mapping_list});
                        if generation_list.len() == 1 {
                            state["afterHash"] = serde_json::json!(generation_list[0].after_hash);
                        } else {
                            state["fileHashList"] = serde_json::json!(file_list.iter().map(|file| {
                                serde_json::json!({"filePath":file.file_path,"afterHash":file.after_hash})
                            }).collect::<Vec<_>>());
                        }
                        database.create_config_pending(&ConfigPendingPlan {
                            operation_id: request.operation_id, owner: crate::repository::config_operation_repository::ConfigPendingOwner::Tool(request.selection.tool_id.clone()),
                            operation_type: "provider_direct_switch".into(), request_hash: request_hash.clone(),
                            target_provider_id: Some(request.selection.provider_id), target_state_json: state.to_string(),
                            expected_revision: request.selection.expected_binding_revision.unwrap_or(0),
                            source_versions_json: serde_json::json!({"sourceSha256":source.source_sha256,"contractVersion":contract.contract_version,"observedVersion":observed_version,"cliRevision":request.selection.expected_cli_revision}).to_string(),
                            file_list,
                        })?;
                        pending_created = true;
                    } else {
                        database.rebase_config_pending_files(request.operation_id, attempt, &file_list.iter().map(|file| ConfigFileRebase {
                            file_path: &file.file_path, before_hash: file.before_hash.as_deref().unwrap_or_default(), after_hash: &file.after_hash,
                        }).collect::<Vec<_>>())?;
                    }
                    for (index, generation) in generation_list.iter().enumerate() {
                        if !generation.has_change() { continue; }
                        if first_backup_id_list[index].is_none() {
                            let plan = ToolRestorePointPlan::new(request.operation_id, request.selection.tool_id.clone(), path_id_list[index].clone(), ToolRestorePointKind::ToolFirstWrite);
                            let saved = BackupService::capture_tool_file_under_lock(database, paths, store, &plan, &target_path_list[index], &backup_guard)?;
                            first_backup_id_list[index] = Some(saved.backup_id);
                        }
                        let rollback = ToolRestorePointPlan::new(request.operation_id, request.selection.tool_id.clone(), path_id_list[index].clone(), ToolRestorePointKind::OperationRollback);
                        BackupService::capture_tool_file_under_lock(database, paths, store, &rollback, &target_path_list[index], &backup_guard)?;
                    }
                    database.set_config_pending_phase(request.operation_id, "prepared")?;
                    database.set_config_pending_phase(request.operation_id, "publishing")
                },
                |index, hash| database.mark_config_file_published(request.operation_id, &file_path_list[index], hash),
            ).map_err(|failure| {
                // 已发布/不确定事实属于原操作，不能把单文件未发布当成整组可重放。
                if !failure.published_index_list.is_empty() || failure.uncertain_index.is_some() {
                    let _ = database.mark_config_pending_recovery(request.operation_id, &failure.error);
                }
                failure.error
            })?;
            for (index, generation) in receipt.file_list.iter().enumerate() {
                lock_map[&index].verify_target(&target_path_list[index])?;
                if filesystem::sha256_file(&target_path_list[index])? != generation.after_hash {
                    return Err(CommandError::new(
                        ErrorCode::ExternalModified,
                        "原生配置在提交前发生变化",
                    ));
                }
            }
            verify_source()?;
            if receipt.published_index_list.len()
                != receipt
                    .file_list
                    .iter()
                    .filter(|file| file.has_change())
                    .count()
            {
                return Err(CommandError::internal("实际发布文件集合与收据不一致"));
            }
            database.set_config_pending_phase(request.operation_id, "files_published")?;
            let file_receipt_list = receipt
                .file_list
                .iter()
                .enumerate()
                .map(|(index, generation)| DirectProviderFileReceipt {
                    path_id: &path_id_list[index],
                    file_path: &file_path_list[index],
                    after_hash: &generation.after_hash,
                    first_backup_id: first_backup_id_list[index],
                    has_change: generation.has_change(),
                })
                .collect::<Vec<_>>();
            database.commit_direct_provider_switch(
                &request,
                &source.source_sha256,
                &file_receipt_list,
                if file_receipt_list.iter().any(|file| file.has_change) {
                    restart_state(contract)
                } else {
                    Some(false)
                },
            )?;
            Ok(())
        })();
        if let Err(mut error) = result {
            if pending_created {
                let _ = database.mark_config_pending_recovery(request.operation_id, &error);
                error.operation_id = Some(request.operation_id);
            }
            return Err(error);
        }
        Ok(OperationAccepted {
            operation_id: request.operation_id,
            status: "committed".into(),
        })
    }
}

fn restart_state(contract: &ToolContract) -> Option<bool> {
    match contract.requires_restart.as_str() {
        "yes" => Some(true),
        "no" => Some(false),
        _ => None,
    }
}
