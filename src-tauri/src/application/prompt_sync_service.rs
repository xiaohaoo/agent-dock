use super::{
    backup_service::BackupService,
    cli_service::{CliService, CliToolResolution},
    export_safety_service::ExportSafetyService,
};
use crate::{
    config::{
        contract::{self, ManagedField, ToolContract},
        prompt_markdown, reader,
        writer::group::{self, ConfigProjectionTarget},
    },
    domain::{
        CapabilityState, CommandError, ErrorCode, OperationAccepted,
        backup::{ToolRestorePointKind, ToolRestorePointPlan},
        prompt_sync::*,
    },
    platform::{
        AppPaths,
        credential::{CredentialStore, SecretValue},
        filesystem::{self, FilePublishPlan},
        lock::{self, TargetLock},
        tool_paths,
    },
    repository::{
        Database,
        config_operation_repository::{ConfigPendingFile, ConfigPendingPlan},
        prompt_sync_repository::source_hash,
    },
};
use std::path::{Path, PathBuf};
use tokio_util::sync::CancellationToken;

pub(crate) struct PromptSyncService;
impl PromptSyncService {
    pub(crate) fn production_contract(
        database: &Database,
        paths: &AppPaths,
        selection: &PromptSyncSelection,
    ) -> Result<(ToolContract, PathBuf, CliToolResolution), CommandError> {
        selection.validate()?;
        let contract = contract::catalog()?
            .into_iter()
            .find(|item| item.tool_id == selection.tool_id)
            .ok_or_else(|| CommandError::not_found("工具契约不存在"))?;
        let profile = contract
            .prompt_user_projection
            .as_ref()
            .filter(|profile| {
                profile.platform == tool_paths::current_platform()
                    && profile.target_path == selection.target_path
                    && contract.capabilities.prompt == CapabilityState::Verified
            })
            .ok_or_else(|| {
                CommandError::new(
                    ErrorCode::UnsupportedVersion,
                    "此平台的 Prompt 原生同步尚未核实",
                )
            })?;
        let target = tool_paths::resolve(&selection.tool_id, &profile.path_template)?;
        let cli = CliService::resolve_for_tool(database, paths, &selection.tool_id)?;
        Self::verify_contract(&contract, selection, &cli.version)?;
        Ok((contract, target, cli))
    }
    pub(crate) fn verify_contract(
        contract: &ToolContract,
        selection: &PromptSyncSelection,
        version: &str,
    ) -> Result<(), CommandError> {
        selection.validate()?;
        contract.verify_observed_version(Some(version))?;
        if contract.tool_id != selection.tool_id
            || contract.capabilities.prompt != CapabilityState::Verified
            || contract
                .prompt_user_projection
                .as_ref()
                .is_none_or(|profile| profile.target_path != selection.target_path)
        {
            return Err(CommandError::new(
                ErrorCode::UnsupportedVersion,
                "Prompt 文件契约尚未核实",
            ));
        }
        Ok(())
    }
    pub fn preview(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        selection: PromptSyncSelection,
    ) -> Result<PromptSyncPreview, CommandError> {
        let (contract, target, cli) = Self::production_contract(database, paths, &selection)?;
        let mut preview =
            Self::preview_at(database, store, selection, &contract, &target, &cli.version)?;
        cli.verify_current(database)?;
        preview.cli_revision = cli.managed_revision;
        Ok(preview)
    }
    pub fn execute(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        request: PromptSyncRequest,
    ) -> Result<OperationAccepted, CommandError> {
        request.validate()?;
        if let Some(status) = database.completed_config_operation_result(
            request.operation_id,
            &request_hash(&request, false)?,
        )? {
            return Ok(OperationAccepted {
                operation_id: request.operation_id,
                status,
            });
        }
        let (contract, target, cli) =
            Self::production_contract(database, paths, &request.selection)?;
        cli.verify_revision(request.expected_cli_revision)?;
        Self::execute_at(
            database,
            paths,
            store,
            &request,
            &contract,
            &target,
            &cli.version,
            Some(&cli),
            false,
        )
    }
    pub(crate) fn preview_at(
        database: &Database,
        store: &dyn CredentialStore,
        selection: PromptSyncSelection,
        contract: &ToolContract,
        target: &Path,
        version: &str,
    ) -> Result<PromptSyncPreview, CommandError> {
        Self::verify_contract(contract, &selection, version)?;
        tool_paths::verify_prompt_target(&selection.tool_id, target)?;
        let file_path = lock::normalize_target_path(target)?;
        let guard = database
            .credential_write_lock
            .lock()
            .map_err(|_| CommandError::internal("凭据锁不可用"))?;
        let cancel = CancellationToken::new();
        let safety = ExportSafetyService::new(database, store, &cancel, &guard)?;
        let source_list = database.prompt_sync_source(&selection)?;
        safety.guard.inspect_json(
            &serde_json::to_value(&source_list)
                .map_err(|_| CommandError::internal("Prompt 来源无法编码"))?,
        )?;
        let (bytes, config_hash) = reader::read_source(Path::new(&file_path))?;
        let original = SecretValue::new(bytes);
        let previous = database.prompt_sync_manifest(&selection, &file_path)?;
        let projection = prompt_markdown::merge(
            original.bytes(),
            &selection,
            &file_path,
            &source_list,
            previous.as_ref(),
        )?;
        safety.verify(&cancel)?;
        Ok(PromptSyncPreview {
            selection,
            source_hash: source_hash(&source_list)?,
            config_hash,
            cli_revision: None,
            observed_version: version.into(),
            change_list: projection.change_list,
            has_change: projection.has_change,
            order_changed: projection.order_changed,
        })
    }
    pub(crate) fn execute_at(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        request: &PromptSyncRequest,
        contract: &ToolContract,
        target: &Path,
        version: &str,
        cli: Option<&CliToolResolution>,
        native_import: bool,
    ) -> Result<OperationAccepted, CommandError> {
        request.validate()?;
        let hash = request_hash(request, native_import)?;
        if let Some(status) =
            database.completed_config_operation_result(request.operation_id, &hash)?
        {
            return Ok(OperationAccepted {
                operation_id: request.operation_id,
                status,
            });
        }
        Self::verify_contract(contract, &request.selection, version)?;
        tool_paths::verify_prompt_target(&request.selection.tool_id, target)?;
        let path_id = request.selection.path_id();
        let file_path = lock::normalize_target_path(target)?;
        let target = Path::new(&file_path);
        let credential_guard = database
            .credential_write_lock
            .lock()
            .map_err(|_| CommandError::internal("凭据锁不可用"))?;
        let cancel = CancellationToken::new();
        let safety = ExportSafetyService::new(database, store, &cancel, &credential_guard)?;
        let backup_guard = database
            .backup_write_lock
            .lock()
            .map_err(|_| CommandError::internal("备份锁不可用"))?;
        let target_lock = TargetLock::acquire_for_path(&paths.lock_dir, target)?;
        for path in database.config_pending_target_paths()? {
            if lock::normalize_target_path(Path::new(&path))? == file_path {
                return Err(CommandError::new(
                    ErrorCode::RecoveryRequired,
                    "Prompt 目标存在待恢复操作",
                ));
            }
        }
        let (mut source_list, previous, current_hash) = if native_import {
            database.prompt_native_state(&request.selection, &file_path)?
        } else {
            let source_list = database.prompt_sync_source(&request.selection)?;
            let hash = source_hash(&source_list)?;
            (
                source_list,
                database.prompt_sync_manifest(&request.selection, &file_path)?,
                hash,
            )
        };
        if current_hash != request.expected_source_hash {
            return Err(CommandError::conflict("Prompt 来源已变化，请重新预览"));
        }
        if native_import {
            match database.get_prompt(request.operation_id) {
                Ok(_) => {
                    return Err(CommandError::conflict(
                        "操作 ID 已被现有 Prompt 占用，请使用新的操作 ID",
                    ));
                }
                Err(error) if matches!(error.code, ErrorCode::NotFound) => {}
                Err(error) => return Err(error),
            }
        }
        safety.guard.inspect_json(
            &serde_json::to_value(&source_list)
                .map_err(|_| CommandError::internal("Prompt 来源无法编码"))?,
        )?;
        let (bytes, before_hash) = reader::read_source(target)?;
        let original = SecretValue::new(bytes);
        if before_hash != request.expected_config_hash {
            return Err(CommandError::new(
                ErrorCode::ExternalModified,
                "Prompt 文件已变化，请重新预览",
            ));
        }
        let native = if native_import {
            let content = prompt_markdown::read_native_source(original.bytes())?;
            let sort_order = source_list
                .last()
                .map_or(Some(0), |item| item.sort_order.checked_add(1))
                .ok_or_else(|| CommandError::invalid("Prompt 排序已达上限"))?;
            let item = PromptSyncItem {
                prompt_id: request.operation_id,
                name: format!(
                    "{} 用户指令",
                    match request.selection.tool_id {
                        crate::domain::ToolId::Codex => "Codex",
                        crate::domain::ToolId::GeminiCli => "Gemini CLI",
                        _ => "Claude Code",
                    }
                ),
                content,
                revision: 0,
                binding_revision: 0,
                enabled: true,
                sort_order,
            };
            safety.guard.inspect_json(
                &serde_json::to_value(&item)
                    .map_err(|_| CommandError::internal("初始 Prompt 无法编码"))?,
            )?;
            if source_list
                .iter()
                .map(|item| item.content.len())
                .sum::<usize>()
                + item.content.len()
                > 8 * 1024 * 1024
            {
                return Err(CommandError::invalid("目标 Prompt 正文总计超过 8 MiB"));
            }
            source_list.push(item.clone());
            Some(item)
        } else {
            None
        };
        let project = |bytes: &[u8]| {
            tool_paths::verify_prompt_target(&request.selection.tool_id, target)?;
            if native_import {
                if filesystem::sha256_bytes(bytes) != request.expected_config_hash {
                    return Err(CommandError::new(
                        ErrorCode::ExternalModified,
                        "初次接管的完整原文已变化，请重新发现",
                    ));
                }
                prompt_markdown::merge_native(bytes, &request.selection, &file_path, &source_list)
            } else {
                prompt_markdown::merge(
                    bytes,
                    &request.selection,
                    &file_path,
                    &source_list,
                    previous.as_ref(),
                )
            }
        };
        let projection = project(original.bytes())?;
        let first_restore = database.prompt_sync_first_restore_point(&request.selection.tool_id)?;
        if let Some(plan) = &first_restore {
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
                    "Prompt 原始恢复点密文已变化",
                ));
            }
            let restored = crate::platform::backup::decrypt_with_keychain(
                store,
                &plan.keychain_ref,
                envelope.bytes(),
            )?;
            if !restored.existed
                || restored.normalized_path != filesystem::normalized_existing_file_path(target)?
            {
                return Err(CommandError::new(
                    ErrorCode::BackupUnavailable,
                    "Prompt 原始恢复点属于其他路径，请人工核对",
                ));
            }
        }
        let verify_source = || -> Result<(), CommandError> {
            tool_paths::verify_prompt_target(&request.selection.tool_id, target)?;
            let hash = if native_import {
                database
                    .prompt_native_state(&request.selection, &file_path)?
                    .2
            } else {
                source_hash(&database.prompt_sync_source(&request.selection)?)?
            };
            if hash != request.expected_source_hash {
                return Err(CommandError::conflict("Prompt 来源在发布期间变化"));
            }
            safety.verify_values(&cancel)?;
            if let Some(cli) = cli {
                cli.verify_current(database)?;
            }
            Ok(())
        };
        let fields = [ManagedField {
            mode: "prompt".into(),
            key_path: vec!["agent-dock-prompts".into()],
            value_type: "string".into(),
            secret_slot: String::new(),
        }];
        let mut merge = |bytes: &[u8]| project(bytes).map(|projection| projection.content);
        let mut targets = [ConfigProjectionTarget {
            path: target,
            config_format: "prompt_markdown",
            managed_fields: &fields,
            target_lock: &target_lock,
            expected_hash: Some(&request.expected_config_hash),
            merge: &mut merge,
        }];
        let mut created = false;
        let mut first_saved = first_restore.is_some();
        let publication = (|| -> Result<(), CommandError> {
            let receipt = group::publish_config_projection_group(
                request.operation_id,
                &mut targets,
                |attempt, generation_list| {
                    verify_source()?;
                    let generation = &generation_list[0];
                    if attempt == 1 {
                        database.create_config_pending(&ConfigPendingPlan {
                            operation_id: request.operation_id,
                            owner: crate::repository::config_operation_repository::ConfigPendingOwner::Tool(request.selection.tool_id.clone()),
                            operation_type: if native_import { "prompt_native_import" } else { "prompt_tool_sync" }.into(),
                            request_hash: hash.clone(),
                            target_provider_id: None,
                            target_state_json: serde_json::json!({
                                "manifest": projection.manifest,
                                "nativeImport": native.as_ref().map(|item| serde_json::json!({
                                    "promptId": item.prompt_id,
                                    "contentHash": filesystem::sha256_bytes(item.content.as_bytes()),
                                    "sourceFileHash": request.expected_config_hash
                                })),
                                "afterHash": generation.after_hash,
                                "filePathList": [{ "pathId": path_id, "filePath": file_path }]
                            })
                            .to_string(),
                            expected_revision: 0,
                            source_versions_json: serde_json::json!({
                                "sourceHash": request.expected_source_hash,
                                "contractVersion": contract.contract_version,
                                "observedVersion": version,
                                "cliRevision": request.expected_cli_revision
                            })
                            .to_string(),
                            file_list: vec![ConfigPendingFile {
                                tool_id: request.selection.tool_id.clone(),
                                file_path: file_path.clone(),
                                before_hash: Some(generation.before_hash.clone()),
                                after_hash: generation.after_hash.clone(),
                                temp_path: Some(
                                    FilePublishPlan::temporary_path_for(
                                        target,
                                        request.operation_id,
                                    )?
                                    .to_str()
                                    .ok_or_else(|| CommandError::invalid("Prompt 暂存路径无效"))?
                                    .into(),
                                ),
                                rollback_temp_path: None,
                            }],
                        })?;
                        created = true;
                    } else {
                        database.rebase_config_pending_file(
                            request.operation_id,
                            &file_path,
                            attempt,
                            &generation.before_hash,
                            &generation.after_hash,
                        )?;
                    }
                    if generation.has_change() {
                        if !first_saved {
                            let plan = ToolRestorePointPlan::new(
                                request.operation_id,
                                request.selection.tool_id.clone(),
                                path_id.clone(),
                                ToolRestorePointKind::ToolFirstWrite,
                            );
                            BackupService::capture_tool_file_under_lock(
                                database,
                                paths,
                                store,
                                &plan,
                                target,
                                &backup_guard,
                            )?;
                            first_saved = true;
                        }
                        let plan = ToolRestorePointPlan::new(
                            request.operation_id,
                            request.selection.tool_id.clone(),
                            path_id.clone(),
                            ToolRestorePointKind::OperationRollback,
                        );
                        BackupService::capture_tool_file_under_lock(
                            database,
                            paths,
                            store,
                            &plan,
                            target,
                            &backup_guard,
                        )?;
                    }
                    verify_source()?;
                    database.set_config_pending_phase(request.operation_id, "prepared")?;
                    database.set_config_pending_phase(request.operation_id, "publishing")
                },
                |_, after_hash| {
                    database.mark_config_file_published(
                        request.operation_id,
                        &file_path,
                        after_hash,
                    )
                },
            )
            .map_err(|failure| failure.error)?;
            target_lock.verify_target(target)?;
            let after_hash = &receipt.file_list[0].after_hash;
            if filesystem::sha256_file(target)? != *after_hash {
                return Err(CommandError::new(
                    ErrorCode::ExternalModified,
                    "Prompt 文件在提交前被外部修改",
                ));
            }
            verify_source()?;
            database.set_config_pending_phase(request.operation_id, "files_published")?;
            database.commit_prompt_sync(
                request,
                &hash,
                &projection.manifest,
                after_hash,
                native.as_ref(),
                |transaction| {
                    target_lock.verify_target(target)?;
                    tool_paths::verify_prompt_target(&request.selection.tool_id, target)?;
                    if filesystem::sha256_file(target)? != *after_hash {
                        return Err(CommandError::new(
                            ErrorCode::ExternalModified,
                            "Prompt 文件在终态提交期间变化",
                        ));
                    }
                    safety.verify_in_transaction(transaction, &cancel)
                },
            )
        })();
        if let Err(mut error) = publication {
            if created {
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
pub(crate) fn request_hash(
    request: &PromptSyncRequest,
    native_import: bool,
) -> Result<String, CommandError> {
    Ok(filesystem::sha256_bytes(
        &if native_import {
            serde_json::to_vec(
                &serde_json::json!({"command":"prompt_native_import", "request":request}),
            )
        } else {
            serde_json::to_vec(request)
        }
        .map_err(|_| CommandError::internal("Prompt 请求无法编码"))?,
    ))
}
