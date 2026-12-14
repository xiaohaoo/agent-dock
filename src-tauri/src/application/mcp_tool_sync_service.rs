use super::{
    backup_service::BackupService,
    cli_service::{CliService, CliToolResolution},
    export_safety_service::ExportSafetyService,
    mcp_tool_projection as projection,
};
use crate::{
    config::{
        contract::{self, ToolContract},
        reader,
        writer::{
            composition::{ConfigProjectionStep, merge_config_projections},
            group::{self, ConfigProjectionTarget},
        },
    },
    domain::{
        CapabilityState, CommandError, ErrorCode, OperationAccepted, ToolId,
        backup::{ToolRestorePointKind, ToolRestorePointPlan},
        mcp::tool_sync::*,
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
        Database,
        config_operation_repository::{ConfigPendingFile, ConfigPendingPlan},
    },
};
use std::path::{Path, PathBuf};
use tokio_util::sync::CancellationToken;

pub(crate) struct McpToolSyncService;
impl McpToolSyncService {
    pub fn operation_status(
        database: &Database,
        operation_id: uuid::Uuid,
        tool_id: &ToolId,
        mcp_id: Option<uuid::Uuid>,
    ) -> Result<crate::domain::operation::OperationStatusResponse, CommandError> {
        database.mcp_tool_operation_status(operation_id, tool_id, mcp_id)
    }

    pub fn batch_preview(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        selection: McpToolBatchSelection,
    ) -> Result<McpToolBatchPreview, CommandError> {
        selection.validate()?;
        let (contract, target, cli) =
            Self::production_contract(database, paths, &selection.tool_id)?;
        let mut preview =
            Self::batch_preview_at(database, store, selection, &contract, &target, &cli.version)?;
        cli.verify_current(database)?;
        preview.cli_revision = cli.managed_revision;
        Ok(preview)
    }

    pub fn batch_execute(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        request: McpToolBatchRequest,
    ) -> Result<OperationAccepted, CommandError> {
        request.validate()?;
        let hash = request_hash(&request)?;
        if let Some(status) =
            database.completed_config_operation_result(request.operation_id, &hash)?
        {
            return Ok(OperationAccepted {
                operation_id: request.operation_id,
                status,
            });
        }
        let (contract, target, cli) =
            Self::production_contract(database, paths, &request.selection.tool_id)?;
        cli.verify_revision(request.expected_cli_revision)?;
        Self::batch_execute_at(
            database,
            paths,
            store,
            &request,
            &contract,
            &target,
            &cli.version,
            Some(&cli),
        )
    }

    pub(crate) fn batch_preview_at(
        database: &Database,
        store: &dyn CredentialStore,
        selection: McpToolBatchSelection,
        contract: &ToolContract,
        target: &Path,
        version: &str,
    ) -> Result<McpToolBatchPreview, CommandError> {
        selection.validate()?;
        Self::verify_contract(
            contract,
            &selection.selection(&selection.item_list[0]),
            version,
        )?;
        let target = PathBuf::from(lock::normalize_target_path(target)?);
        let guard = database
            .credential_write_lock
            .lock()
            .map_err(|_| CommandError::internal("凭据锁不可用"))?;
        let cancel = CancellationToken::new();
        let safety = ExportSafetyService::new(database, store, &cancel, &guard)?;
        let source_list = database.mcp_tool_batch_sources(&selection)?;
        let (original, hash) = reader::read_source(&target)?;
        let mut content = SecretValue::new(original);
        let mut item_list = Vec::with_capacity(source_list.len());
        for (source, item) in source_list.iter().zip(&selection.item_list) {
            safety.guard.inspect_json(
                &serde_json::to_value(&source.config)
                    .map_err(|_| CommandError::internal("MCP 配置无法编码"))?,
            )?;
            let mut desired_source = source.clone();
            desired_source.enabled = item.enabled;
            let (previous, desired) =
                Self::projections(database, store, &desired_source, &target, content.bytes())?;
            let name = projection::node_name(source);
            let field = projection::managed_field(&source.tool_id, &name);
            let mut action = "unchanged";
            let mut merge = |bytes: &[u8]| {
                let (content, projected_action) = projection::merge(
                    &source.tool_id,
                    bytes,
                    &name,
                    previous.as_ref(),
                    desired.as_ref(),
                )?;
                action = projected_action;
                Ok(content)
            };
            content = merge_config_projections(
                if source.tool_id == ToolId::Codex {
                    "toml"
                } else {
                    "json"
                },
                content.bytes(),
                &mut [ConfigProjectionStep {
                    managed_fields: std::slice::from_ref(&field),
                    merge: &mut merge,
                }],
            )?;
            item_list.push(McpToolSyncPreview {
                selection: selection.selection(item),
                path_id: mcp_config_path_id(&source.tool_id)?.into(),
                node_name: name,
                config_hash: hash.clone(),
                cli_revision: None,
                observed_version: version.into(),
                action: action.into(),
                credential_count: source.reference_list.len(),
            });
        }
        safety.verify(&cancel)?;
        Ok(McpToolBatchPreview {
            selection,
            item_list,
            config_hash: hash,
            cli_revision: None,
            observed_version: version.into(),
        })
    }

    pub(crate) fn batch_execute_at(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        request: &McpToolBatchRequest,
        contract: &ToolContract,
        target: &Path,
        version: &str,
        cli: Option<&CliToolResolution>,
    ) -> Result<OperationAccepted, CommandError> {
        request.validate()?;
        Self::execute_plan_at(
            database,
            paths,
            store,
            &request.single_request(),
            contract,
            target,
            version,
            cli,
            Some(request),
        )
    }

    fn production_contract(
        database: &Database,
        paths: &AppPaths,
        tool_id: &ToolId,
    ) -> Result<(ToolContract, PathBuf, CliToolResolution), CommandError> {
        let contract = contract::catalog()?
            .into_iter()
            .find(|item| &item.tool_id == tool_id)
            .ok_or_else(|| CommandError::not_found("工具契约不存在"))?;
        let profile = contract
            .mcp_user_projection
            .as_ref()
            .filter(|profile| profile.platform == tool_paths::current_platform())
            .filter(|_| contract.capabilities.mcp == CapabilityState::Verified)
            .ok_or_else(|| {
                CommandError::new(
                    ErrorCode::UnsupportedVersion,
                    "此工具/平台的 MCP 原生同步尚未核实",
                )
            })?;
        let target = tool_paths::resolve(tool_id, &profile.path_template)?;
        let cli = CliService::resolve_for_tool(database, paths, tool_id)?;
        contract.verify_observed_version(Some(&cli.version))?;
        Ok((contract, target, cli))
    }

    pub fn preview(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        selection: McpToolSyncSelection,
    ) -> Result<McpToolSyncPreview, CommandError> {
        selection.validate()?;
        let (contract, target, cli) =
            Self::production_contract(database, paths, &selection.tool_id)?;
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
        request: McpToolSyncRequest,
    ) -> Result<OperationAccepted, CommandError> {
        request.validate()?;
        let request_hash = request_hash(&request)?;
        if let Some(status) =
            database.completed_config_operation_result(request.operation_id, &request_hash)?
        {
            return Ok(OperationAccepted {
                operation_id: request.operation_id,
                status,
            });
        }
        let (contract, target, cli) =
            Self::production_contract(database, paths, &request.selection.tool_id)?;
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
        )
    }

    fn verify_contract(
        contract: &ToolContract,
        selection: &McpToolSyncSelection,
        version: &str,
    ) -> Result<(), CommandError> {
        selection.validate()?;
        contract.verify_observed_version(Some(version))?;
        if contract.tool_id != selection.tool_id
            || contract.capabilities.mcp != CapabilityState::Verified
            || contract.mcp_user_projection.is_none()
        {
            return Err(CommandError::new(
                ErrorCode::UnsupportedVersion,
                "MCP 工具契约尚未核实",
            ));
        }
        if contract
            .mcp_user_projection
            .as_ref()
            .map(|profile| profile.path_id.as_str())
            != Some(mcp_config_path_id(&selection.tool_id)?)
        {
            return Err(CommandError::invalid("MCP 目标与恢复点归属不符"));
        }
        Ok(())
    }

    fn projections(
        database: &Database,
        store: &dyn CredentialStore,
        source: &McpToolSyncSource,
        target: &Path,
        original: &[u8],
    ) -> Result<(Option<SecretValue>, Option<SecretValue>), CommandError> {
        let file_path = target
            .to_str()
            .ok_or_else(|| CommandError::invalid("MCP 配置路径无效"))?;
        let ownership = database.mcp_tool_ownership(source.mcp_id, &source.tool_id, file_path)?;
        let root = projection::read(&source.tool_id, original)?;
        let exists = root
            .get(projection::root_key(&source.tool_id))
            .and_then(serde_json::Value::as_object)
            .is_some_and(|map| map.contains_key(&projection::node_name(source)));
        let previous = ownership
            .filter(|previous| previous.source.enabled && exists)
            .map(|previous| projection::node(&previous.source, store))
            .transpose()?;
        let desired = source
            .enabled
            .then(|| projection::node(source, store))
            .transpose()?;
        Ok((previous, desired))
    }

    pub(crate) fn preview_at(
        database: &Database,
        store: &dyn CredentialStore,
        selection: McpToolSyncSelection,
        contract: &ToolContract,
        target: &Path,
        version: &str,
    ) -> Result<McpToolSyncPreview, CommandError> {
        Self::verify_contract(contract, &selection, version)?;
        let normalized_target = PathBuf::from(lock::normalize_target_path(target)?);
        let target = normalized_target.as_path();
        let credential_guard = database
            .credential_write_lock
            .lock()
            .map_err(|_| CommandError::internal("凭据锁不可用"))?;
        let cancel = CancellationToken::new();
        let safety = ExportSafetyService::new(database, store, &cancel, &credential_guard)?;
        let source = database.mcp_tool_sync_source(&selection)?;
        safety.guard.inspect_json(
            &serde_json::to_value(&source.config)
                .map_err(|_| CommandError::internal("MCP 配置无法编码"))?,
        )?;
        let (original, hash) = reader::read_source(target)?;
        let original = SecretValue::new(original);
        let (previous, desired) =
            Self::projections(database, store, &source, target, original.bytes())?;
        let name = projection::node_name(&source);
        let field = projection::managed_field(&source.tool_id, &name);
        let mut action = "unchanged";
        let mut merge = |bytes: &[u8]| {
            let (content, projected_action) = projection::merge(
                &source.tool_id,
                bytes,
                &name,
                previous.as_ref(),
                desired.as_ref(),
            )?;
            action = projected_action;
            Ok(content)
        };
        merge_config_projections(
            if source.tool_id == ToolId::Codex {
                "toml"
            } else {
                "json"
            },
            original.bytes(),
            &mut [ConfigProjectionStep {
                managed_fields: std::slice::from_ref(&field),
                merge: &mut merge,
            }],
        )?;
        safety.verify(&cancel)?;
        Ok(McpToolSyncPreview {
            selection,
            path_id: mcp_config_path_id(&source.tool_id)?.into(),
            node_name: name,
            config_hash: hash,
            cli_revision: None,
            observed_version: version.into(),
            action: action.into(),
            credential_count: source.reference_list.len(),
        })
    }

    pub(crate) fn execute_at(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        request: &McpToolSyncRequest,
        contract: &ToolContract,
        target: &Path,
        version: &str,
        cli: Option<&CliToolResolution>,
    ) -> Result<OperationAccepted, CommandError> {
        Self::execute_plan_at(
            database, paths, store, request, contract, target, version, cli, None,
        )
    }

    fn execute_plan_at(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        request: &McpToolSyncRequest,
        contract: &ToolContract,
        target: &Path,
        version: &str,
        cli: Option<&CliToolResolution>,
        batch: Option<&McpToolBatchRequest>,
    ) -> Result<OperationAccepted, CommandError> {
        request.validate()?;
        let hash = match batch {
            Some(batch) => request_hash(batch)?,
            None => request_hash(request)?,
        };
        if let Some(status) =
            database.completed_config_operation_result(request.operation_id, &hash)?
        {
            return Ok(OperationAccepted {
                operation_id: request.operation_id,
                status,
            });
        }
        Self::verify_contract(contract, &request.selection, version)?;
        let normalized_target = PathBuf::from(lock::normalize_target_path(target)?);
        let target = normalized_target.as_path();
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
        let target_identity = lock::normalize_target_path(target)?;
        for pending_path in database.config_pending_target_paths()? {
            if lock::normalize_target_path(Path::new(&pending_path))? == target_identity {
                return Err(CommandError::new(
                    ErrorCode::RecoveryRequired,
                    "原生 MCP 目标有待恢复操作",
                ));
            }
        }
        let source_list = match batch {
            Some(batch) => database.mcp_tool_batch_sources(&batch.selection)?,
            None => vec![database.mcp_tool_sync_source(&request.selection)?],
        };
        let source = &source_list[0];
        let mut desired_source_list = source_list.clone();
        if let Some(batch) = batch {
            for (desired, item) in desired_source_list
                .iter_mut()
                .zip(&batch.selection.item_list)
            {
                if desired.enabled != item.enabled {
                    desired.binding_revision += 1;
                }
                desired.enabled = item.enabled;
            }
        }
        for source in &source_list {
            safety.guard.inspect_json(
                &serde_json::to_value(&source.config)
                    .map_err(|_| CommandError::internal("MCP 配置无法编码"))?,
            )?;
        }
        let (original, before_hash) = reader::read_source(target)?;
        let original = SecretValue::new(original);
        if before_hash != request.expected_config_hash {
            return Err(CommandError::new(
                ErrorCode::ExternalModified,
                "MCP 配置已变化，请重新预览",
            ));
        }
        let mut projection_list = Vec::with_capacity(source_list.len());
        for desired_source in &desired_source_list {
            let (previous, desired) =
                Self::projections(database, store, desired_source, target, original.bytes())?;
            let name = projection::node_name(desired_source);
            projection_list.push((name, previous, desired));
        }
        let path_id = mcp_config_path_id(&source.tool_id)?.to_owned();
        let file_path = target
            .to_str()
            .ok_or_else(|| CommandError::invalid("MCP 路径无效"))?
            .to_owned();
        let first_restore = database.mcp_sync_first_restore_point(&source.tool_id)?;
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
                    "原始 MCP 恢复点密文已变化",
                ));
            }
            let restored = decrypt_with_keychain(store, &plan.keychain_ref, envelope.bytes())?;
            if !restored.existed
                || restored.normalized_path != filesystem::normalized_existing_file_path(target)?
            {
                return Err(CommandError::new(
                    ErrorCode::BackupUnavailable,
                    "MCP 原始恢复点属于其他路径，请人工核对",
                ));
            }
        }
        let verify_source = || -> Result<(), CommandError> {
            let current = match batch {
                Some(batch) => database.mcp_tool_batch_sources(&batch.selection)?,
                None => vec![database.mcp_tool_sync_source(&request.selection)?],
            };
            if serde_json::to_value(&current)
                .map_err(|_| CommandError::internal("MCP 来源无法编码"))?
                != serde_json::to_value(&source_list)
                    .map_err(|_| CommandError::internal("MCP 来源无法编码"))?
            {
                return Err(CommandError::conflict("MCP 同步来源已变化"));
            }
            safety.verify_values(&cancel)?;
            // 已归属旧凭据也必须复核；正常轮换在受管节点移除后才允许。
            for (source, (_, previous, _)) in source_list.iter().zip(&projection_list) {
                if let Some(previous) = previous {
                    let ownership = database
                        .mcp_tool_ownership(source.mcp_id, &source.tool_id, &file_path)?
                        .ok_or_else(|| CommandError::conflict("MCP 归属收据已变化"))?;
                    if projection::node(&ownership.source, store)?.bytes() != previous.bytes() {
                        return Err(CommandError::new(
                            ErrorCode::CredentialConflict,
                            "原 MCP 凭据已变化",
                        ));
                    }
                }
            }
            if let Some(cli) = cli {
                cli.verify_current(database)?;
            }
            Ok(())
        };
        let fields: Vec<_> = projection_list
            .iter()
            .map(|(name, _, _)| projection::managed_field(&source.tool_id, name))
            .collect();
        let mut merge_list: Vec<_> = projection_list
            .iter()
            .map(|(name, previous, desired)| {
                move |bytes: &[u8]| {
                    projection::merge(
                        &source.tool_id,
                        bytes,
                        name,
                        previous.as_ref(),
                        desired.as_ref(),
                    )
                    .map(|(content, _)| content)
                }
            })
            .collect();
        let mut step_list: Vec<_> = fields
            .iter()
            .zip(&mut merge_list)
            .map(|(field, merge)| ConfigProjectionStep {
                managed_fields: std::slice::from_ref(field),
                merge,
            })
            .collect();
        let mut merge = |bytes: &[u8]| {
            merge_config_projections(
                if source.tool_id == ToolId::Codex {
                    "toml"
                } else {
                    "json"
                },
                bytes,
                &mut step_list,
            )
        };
        let ownership_list: Vec<_> = desired_source_list
            .iter()
            .map(|source| McpToolOwnership {
                source: source.clone(),
                file_path: file_path.clone(),
            })
            .collect();
        let operation_type = if batch.is_some() {
            "mcp_tool_batch_sync"
        } else {
            "mcp_tool_sync"
        };
        let mut targets = [ConfigProjectionTarget {
            path: target,
            config_format: if source.tool_id == ToolId::Codex {
                "toml"
            } else {
                "json"
            },
            managed_fields: &fields,
            target_lock: &target_lock,
            expected_hash: Some(&request.expected_config_hash),
            merge: &mut merge,
        }];
        let mut created = false;
        let mut first_saved = first_restore.is_some();
        let publication = (|| -> Result<(), CommandError> {
            let receipt = group::publish_config_projection_group(request.operation_id, &mut targets, |attempt, generation_list| {
                verify_source()?;
                let generation = &generation_list[0];
                if attempt == 1 {
                    let mut target_state = serde_json::json!({"afterHash":generation.after_hash,"filePathList":[{"pathId":path_id,"filePath":file_path}]});
                    if batch.is_some() { target_state["ownershipList"] = serde_json::to_value(&ownership_list).map_err(|_| CommandError::internal("MCP 归属无法编码"))?; }
                    else { target_state["ownership"] = serde_json::to_value(&ownership_list[0]).map_err(|_| CommandError::internal("MCP 归属无法编码"))?; }
                    database.create_config_pending(&ConfigPendingPlan {
                        operation_id: request.operation_id, owner: crate::repository::config_operation_repository::ConfigPendingOwner::Tool(source.tool_id.clone()), operation_type: operation_type.into(), request_hash: hash.clone(), target_provider_id: None,
                        target_state_json: target_state.to_string(),
                        expected_revision: source.binding_revision,
                        source_versions_json: serde_json::json!({"contractVersion":contract.contract_version,"observedVersion":version,"cliRevision":request.expected_cli_revision}).to_string(),
                        file_list: vec![ConfigPendingFile { tool_id: source.tool_id.clone(), file_path: file_path.clone(), before_hash: Some(generation.before_hash.clone()), after_hash: generation.after_hash.clone(), temp_path: Some(FilePublishPlan::temporary_path_for(target, request.operation_id)?.to_str().ok_or_else(|| CommandError::invalid("MCP 暂存路径无效"))?.into()), rollback_temp_path: None }],
                    })?;
                    created = true;
                } else {
                    database.rebase_config_pending_file(request.operation_id, &file_path, attempt, &generation.before_hash, &generation.after_hash)?;
                }
                if generation.has_change() {
                    if !first_saved {
                        let plan = ToolRestorePointPlan::new(request.operation_id, source.tool_id.clone(), path_id.clone(), ToolRestorePointKind::ToolFirstWrite);
                        BackupService::capture_tool_file_under_lock(database, paths, store, &plan, target, &backup_guard)?;
                        first_saved = true;
                    }
                    let plan = ToolRestorePointPlan::new(request.operation_id, source.tool_id.clone(), path_id.clone(), ToolRestorePointKind::OperationRollback);
                    BackupService::capture_tool_file_under_lock(database, paths, store, &plan, target, &backup_guard)?;
                }
                verify_source()?;
                database.set_config_pending_phase(request.operation_id, "prepared")?;
                database.set_config_pending_phase(request.operation_id, "publishing")
            }, |_, after_hash| database.mark_config_file_published(request.operation_id, &file_path, after_hash)).map_err(|failure| failure.error)?;
            let after_hash = &receipt.file_list[0].after_hash;
            target_lock.verify_target(target)?;
            if filesystem::sha256_file(target)? != *after_hash {
                return Err(CommandError::new(
                    ErrorCode::ExternalModified,
                    "MCP 配置在提交前被外部修改",
                ));
            }
            verify_source()?;
            database.set_config_pending_phase(request.operation_id, "files_published")?;
            match batch {
                Some(batch) => database.commit_mcp_tool_batch(
                    batch,
                    &source_list,
                    &ownership_list,
                    &hash,
                    &file_path,
                    after_hash,
                ),
                None => {
                    database.commit_mcp_tool_sync(request, source, &hash, &file_path, after_hash)
                }
            }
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

fn request_hash(request: &impl serde::Serialize) -> Result<String, CommandError> {
    Ok(filesystem::sha256_bytes(
        &serde_json::to_vec(request).map_err(|_| CommandError::internal("MCP 请求无法编码"))?,
    ))
}
