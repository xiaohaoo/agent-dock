use super::{backup_service::BackupService, routing_runtime::RoutingRuntime};
use crate::{
    config::{
        contract::ToolContract,
        routing_projection::CodexRoutingProjection,
        writer::group::{self, ConfigProjectionTarget},
    },
    domain::{
        CommandError, ErrorCode, OperationAccepted, ToolId,
        backup::{ToolRestorePointKind, ToolRestorePointPlan},
        credential::CredentialRef,
        routing_takeover::{RoutingRestoreRequest, RoutingResumePlan, RoutingTakeoverRequest},
    },
    platform::{
        AppPaths,
        backup::{self, decrypt_with_keychain},
        credential::{CredentialStore, SecretValue},
        filesystem::{self, FilePublishPlan},
        lock::{self, TargetLock},
    },
    repository::{Database, config_operation_repository::ConfigPendingFile},
};
use std::path::Path;

pub(crate) struct RoutingTakeoverService;

fn load_secret(
    store: &dyn CredentialStore,
    reference: &CredentialRef,
) -> Result<SecretValue, CommandError> {
    let secret = store
        .get(reference)
        .map_err(|_| {
            CommandError::new(ErrorCode::KeychainUnavailable, "系统密钥链无法读取接管凭据")
        })?
        .ok_or_else(|| CommandError::new(ErrorCode::CredentialConflict, "接管凭据引用不可读"))?;
    if secret.bytes().is_empty() {
        return Err(CommandError::new(
            ErrorCode::CredentialConflict,
            "接管凭据为空",
        ));
    }
    Ok(secret)
}

fn verify_secret(
    store: &dyn CredentialStore,
    reference: &CredentialRef,
    expected: &SecretValue,
) -> Result<(), CommandError> {
    if load_secret(store, reference)?.bytes() != expected.bytes() {
        return Err(CommandError::conflict("接管凭据在发布期间变化"));
    }
    Ok(())
}

pub(super) fn read_restore_point(
    paths: &AppPaths,
    store: &dyn CredentialStore,
    plan: &ToolRestorePointPlan,
    target: &Path,
    expected_hash: Option<&str>,
) -> Result<SecretValue, CommandError> {
    plan.validate()?;
    let envelope = filesystem::read_sensitive_file(
        &paths.encrypted_backup_path(plan.backup_id),
        backup::MAX_ENVELOPE_SIZE,
    )?;
    if plan.envelope_hash.as_deref() != Some(filesystem::sha256_bytes(envelope.bytes()).as_str())
        || plan.file_size != Some(envelope.bytes().len() as u64)
    {
        return Err(CommandError::new(
            ErrorCode::BackupUnavailable,
            "恢复点密文哈希或大小已变化",
        ));
    }
    let restored = decrypt_with_keychain(store, &plan.keychain_ref, envelope.bytes())?;
    if !restored.existed
        || restored.normalized_path != filesystem::normalized_existing_file_path(target)?
        || expected_hash.is_some_and(|expected| expected != restored.source_hash)
    {
        return Err(CommandError::new(
            ErrorCode::BackupUnavailable,
            "恢复点路径或源基线不一致",
        ));
    }
    Ok(restored.content)
}

pub(super) fn check_pending_paths(database: &Database, target: &Path) -> Result<(), CommandError> {
    let identity = lock::normalize_target_path(target)?;
    for pending in database.config_pending_target_paths()? {
        if lock::normalize_target_path(Path::new(&pending))? == identity {
            return Err(CommandError::new(
                ErrorCode::RecoveryRequired,
                "目标文件有待完成操作，请先恢复",
            ));
        }
    }
    Ok(())
}

impl RoutingTakeoverService {
    /// 启动只审查已提交的接管，不重写文件，也不自动续做未完成发布。
    pub(crate) fn verify_active_for_startup(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        contract: &ToolContract,
        target: &Path,
        observed_version: &str,
    ) -> Result<u16, CommandError> {
        let _credential = database
            .credential_write_lock
            .lock()
            .map_err(|_| CommandError::internal("凭据锁不可用"))?;
        let _backup = database
            .backup_write_lock
            .lock()
            .map_err(|_| CommandError::internal("备份锁不可用"))?;
        let target_lock = TargetLock::acquire_for_path(&paths.lock_dir, target)?;
        check_pending_paths(database, target)?;
        let record = database
            .active_routing_takeover()?
            .ok_or_else(|| CommandError::conflict("活动接管不存在"))?;
        if lock::normalize_target_path(target)?
            != lock::normalize_target_path(Path::new(&record.file_path))?
        {
            return Err(CommandError::conflict("接管目标与启动审查路径不一致"));
        }
        if database.settings()?.listen_port != record.request.listen_port {
            return Err(CommandError::conflict("接管端口与当前路由设置不一致"));
        }
        let token = load_secret(store, &record.token.reference)?;
        let projection = CodexRoutingProjection::new(
            contract,
            observed_version,
            record.request.listen_port,
            &record.request.model_id,
            &token,
        )?;
        let source = filesystem::read_sensitive_file(target, backup::MAX_SOURCE_SIZE)?;
        if filesystem::sha256_bytes(source.bytes()) != record.after_hash {
            return Err(CommandError::new(
                ErrorCode::ExternalModified,
                "接管配置文件已变化，启动监听前需要恢复或重新审查",
            ));
        }
        if projection
            .preview(source.bytes())?
            .iter()
            .any(|field| field.changed)
        {
            return Err(CommandError::new(
                ErrorCode::CredentialConflict,
                "接管原生字段与当前路由令牌或模型不一致",
            ));
        }
        read_restore_point(
            paths,
            store,
            &record.restore_point,
            target,
            Some(&record.before_hash),
        )?;
        database.routing_restore_source(&record)?;
        target_lock.verify_target(target)?;
        if filesystem::sha256_file(target)? != record.after_hash
            || database.active_routing_takeover()?.as_ref() != Some(&record)
        {
            return Err(CommandError::conflict("启动审查期间活动接管或配置已变化"));
        }
        verify_secret(store, &record.token.reference, &token)?;
        Ok(record.request.listen_port)
    }

    pub(crate) async fn restore_active_with_contract(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        runtime: &RoutingRuntime,
        contract: &ToolContract,
        target: &Path,
        observed_version: &str,
    ) -> Result<Option<OperationAccepted>, CommandError> {
        let _control = runtime.control_gate.lock().await;
        Self::restore_active_with_contract_under_control_gate(
            database,
            paths,
            store,
            runtime,
            contract,
            target,
            observed_version,
        )
        .await
    }

    pub(crate) async fn restore_active_with_contract_under_control_gate(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        runtime: &RoutingRuntime,
        contract: &ToolContract,
        target: &Path,
        observed_version: &str,
    ) -> Result<Option<OperationAccepted>, CommandError> {
        let Some(takeover) = database.active_routing_takeover()? else {
            return Ok(None);
        };
        if lock::normalize_target_path(target)?
            != lock::normalize_target_path(Path::new(&takeover.file_path))?
        {
            return Err(CommandError::conflict("接管目标与恢复路径不一致"));
        }
        runtime.verify_takeover_listener(takeover.request.listen_port, contract)?;
        let request = RoutingRestoreRequest {
            operation_id: uuid::Uuid::new_v4(),
            takeover_operation_id: takeover.request.operation_id,
            expected_binding_revision: takeover.binding_revision,
            expected_config_hash: filesystem::sha256_file(target)?,
            confirm: true,
        };
        Self::restore_with_contract_under_control_gate(
            database,
            paths,
            store,
            runtime,
            &request,
            contract,
            target,
            observed_version,
        )
        .await
        .map(Some)
    }

    /// 内部适配入口；正式调用方仍需取得CLI版本租约与契约规定路径，禁止接受IPC任意路径。
    pub(crate) async fn take_over_with_contract(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        runtime: &RoutingRuntime,
        request: &RoutingTakeoverRequest,
        contract: &ToolContract,
        target: &Path,
        observed_version: &str,
    ) -> Result<OperationAccepted, CommandError> {
        let _control = runtime.control_gate.lock().await;
        Self::take_over_with_contract_under_control_gate(
            database,
            paths,
            store,
            runtime,
            request,
            contract,
            target,
            observed_version,
            None,
            None,
        )
        .await
    }

    /// 已持有控制锁的启动恢复复用同一发布实现，避免再次取得非重入锁。
    pub(super) async fn take_over_with_contract_under_control_gate(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        runtime: &RoutingRuntime,
        request: &RoutingTakeoverRequest,
        contract: &ToolContract,
        target: &Path,
        observed_version: &str,
        expected_resume_plan: Option<&RoutingResumePlan>,
        expected_source_sha256: Option<&str>,
    ) -> Result<OperationAccepted, CommandError> {
        request.validate()?;
        let request_hash = Database::credential_request_hash(request)?;
        if let Some(status) =
            database.completed_config_operation_result(request.operation_id, &request_hash)?
        {
            return Ok(OperationAccepted {
                operation_id: request.operation_id,
                status,
            });
        }
        let _server = runtime.server_gate.lock().await;
        runtime.verify_takeover_listener(request.listen_port, contract)?;
        let _credential = database
            .credential_write_lock
            .lock()
            .map_err(|_| CommandError::internal("凭据锁不可用"))?;
        let backup_guard = database
            .backup_write_lock
            .lock()
            .map_err(|_| CommandError::internal("备份锁不可用"))?;
        let target_lock = TargetLock::acquire_for_path(&paths.lock_dir, target)?;
        check_pending_paths(database, target)?;
        let source = database.routing_takeover_source(request)?;
        if expected_source_sha256.is_some_and(|expected| expected != source.sha256) {
            return Err(CommandError::conflict("接管来源已变化，请重新预览"));
        }
        if expected_resume_plan
            .is_some_and(|expected| source.resume_plan.as_ref() != Some(expected))
        {
            return Err(CommandError::conflict(
                "原生重接管授权计划在启动监听期间变化",
            ));
        }
        if let Some(plan) = &source.resume_plan {
            if lock::normalize_target_path(Path::new(&plan.file_path))?
                != lock::normalize_target_path(target)?
            {
                return Err(CommandError::conflict("重接管目标与冻结计划路径不一致"));
            }
        }
        let token = load_secret(store, &source.token.reference)?;
        let projection = CodexRoutingProjection::new(
            contract,
            observed_version,
            request.listen_port,
            &request.model_id,
            &token,
        )?;
        let mut upstream_secret_list = Vec::new();
        for binding in &source.credential_list {
            upstream_secret_list
                .push((&binding.reference, load_secret(store, &binding.reference)?));
        }
        if let Some(plan) = &source.first_restore_point {
            read_restore_point(paths, store, plan, target, None)?;
        }
        let file_path = target
            .to_str()
            .ok_or_else(|| CommandError::invalid("原生路径不是有效Unicode"))?;
        let verify_source = || -> Result<(), CommandError> {
            let current = database.routing_takeover_publishing_source(request)?;
            if current.sha256 != source.sha256 {
                return Err(CommandError::conflict("接管来源在发布期间变化"));
            }
            verify_secret(store, &source.token.reference, &token)?;
            for (reference, secret) in &upstream_secret_list {
                verify_secret(store, reference, secret)?;
            }
            Ok(())
        };
        let mut pending_created = false;
        let outcome = (|| -> Result<(), CommandError> {
            let mut merge = |bytes: &[u8]| projection.merge(bytes);
            let receipt = group::publish_config_projection_group(
                request.operation_id,
                &mut [ConfigProjectionTarget {
                    path: target,
                    config_format: &contract.config_format,
                    managed_fields: &contract.managed_fields,
                    target_lock: &target_lock,
                    expected_hash: Some(&request.expected_config_hash),
                    merge: &mut merge,
                }],
                |attempt, generation_list| {
                    verify_source()?;
                    let generation = &generation_list[0];
                    if attempt == 1 {
                        database.begin_routing_takeover(
                            request,
                            &source.sha256,
                            ConfigPendingFile {
                                tool_id: request.tool_id.clone(),
                                file_path: file_path.into(),
                                before_hash: Some(generation.before_hash.clone()),
                                after_hash: generation.after_hash.clone(),
                                temp_path: Some(
                                    FilePublishPlan::temporary_path_for(
                                        target,
                                        request.operation_id,
                                    )?
                                    .to_str()
                                    .ok_or_else(|| {
                                        CommandError::invalid("暂存路径不是有效Unicode")
                                    })?
                                    .into(),
                                ),
                                rollback_temp_path: None,
                            },
                        )?;
                        pending_created = true;
                    } else {
                        database.rebase_config_pending_file(
                            request.operation_id,
                            file_path,
                            attempt,
                            &generation.before_hash,
                            &generation.after_hash,
                        )?;
                    }
                    let mut kind_list = vec![
                        ToolRestorePointKind::ToolTakeover,
                        ToolRestorePointKind::OperationRollback,
                    ];
                    if source.first_restore_point.is_none()
                        && !database
                            .has_tool_first_write_restore_point(&ToolId::Codex, "codex.config")?
                    {
                        kind_list.insert(0, ToolRestorePointKind::ToolFirstWrite);
                    }
                    for kind in kind_list {
                        BackupService::capture_tool_file_under_lock(
                            database,
                            paths,
                            store,
                            &ToolRestorePointPlan::new(
                                request.operation_id,
                                ToolId::Codex,
                                "codex.config".into(),
                                kind,
                            ),
                            target,
                            &backup_guard,
                        )?;
                    }
                    verify_source()?;
                    database.set_config_pending_phase(request.operation_id, "prepared")?;
                    database.set_config_pending_phase(request.operation_id, "publishing")
                },
                |_, hash| {
                    database.mark_config_file_published(request.operation_id, file_path, hash)
                },
            )
            .map_err(|failure| failure.error)?;
            let generation = &receipt.file_list[0];
            target_lock.verify_target(target)?;
            if filesystem::sha256_file(target)? != generation.after_hash {
                return Err(CommandError::conflict("接管配置读回哈希不一致"));
            }
            verify_source()?;
            database.set_config_pending_phase(request.operation_id, "files_published")?;
            database.commit_routing_takeover(
                request,
                &source.sha256,
                file_path,
                &generation.after_hash,
            )?;
            Ok(())
        })();
        if let Err(mut error) = outcome {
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

    #[cfg(test)]
    pub(crate) async fn resume_with_contract(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        runtime: &RoutingRuntime,
        contract: &ToolContract,
        target: &Path,
        observed_version: &str,
    ) -> Result<OperationAccepted, CommandError> {
        let _control = runtime.control_gate.lock().await;
        Self::resume_with_contract_under_control_gate(
            database,
            paths,
            store,
            runtime,
            contract,
            target,
            observed_version,
        )
        .await
    }

    pub(crate) async fn resume_with_contract_under_control_gate(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        runtime: &RoutingRuntime,
        contract: &ToolContract,
        target: &Path,
        observed_version: &str,
    ) -> Result<OperationAccepted, CommandError> {
        if let Some(active) = database.active_routing_takeover()? {
            let port = Self::verify_active_for_startup(
                database,
                paths,
                store,
                contract,
                target,
                observed_version,
            )?;
            runtime.start(port).await?;
            return Ok(OperationAccepted {
                operation_id: active.request.operation_id,
                status: "committed".into(),
            });
        }
        let plan = database.routing_resume_plan()?.ok_or_else(|| {
            CommandError::new(ErrorCode::RecoveryRequired, "没有可执行的原生重接管计划")
        })?;
        if lock::normalize_target_path(Path::new(&plan.file_path))?
            != lock::normalize_target_path(target)?
        {
            return Err(CommandError::conflict("重接管目标与冻结计划路径不一致"));
        }
        check_pending_paths(database, target)?;
        let source = database.routing_takeover_source(&plan.request)?;
        let token = load_secret(store, &source.token.reference)?;
        let projection = CodexRoutingProjection::new(
            contract,
            observed_version,
            plan.request.listen_port,
            &plan.request.model_id,
            &token,
        )?;
        let bytes = filesystem::read_sensitive_file(target, backup::MAX_SOURCE_SIZE)?;
        if filesystem::sha256_bytes(bytes.bytes()) != plan.request.expected_config_hash {
            return Err(CommandError::new(
                ErrorCode::ExternalModified,
                "退出后原生配置已变化，请重新审查接管",
            ));
        }
        projection.preview(bytes.bytes())?;
        let was_listening = runtime.status(plan.request.listen_port).listening;
        runtime.start(plan.request.listen_port).await?;
        let outcome = Self::take_over_with_contract_under_control_gate(
            database,
            paths,
            store,
            runtime,
            &plan.request,
            contract,
            target,
            observed_version,
            Some(&plan),
            None,
        )
        .await;
        if outcome.is_err()
            && !was_listening
            && matches!(database.active_routing_takeover(), Ok(None))
            && database
                .config_pending_target_paths()
                .is_ok_and(|path_list| path_list.is_empty())
        {
            runtime.stop(plan.request.listen_port).await?;
        }
        outcome
    }

    pub(crate) async fn restore_with_contract(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        runtime: &RoutingRuntime,
        request: &RoutingRestoreRequest,
        contract: &ToolContract,
        target: &Path,
        observed_version: &str,
    ) -> Result<OperationAccepted, CommandError> {
        let _control = runtime.control_gate.lock().await;
        Self::restore_with_contract_under_control_gate(
            database,
            paths,
            store,
            runtime,
            request,
            contract,
            target,
            observed_version,
        )
        .await
    }

    pub(crate) async fn restore_with_contract_under_control_gate(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        runtime: &RoutingRuntime,
        request: &RoutingRestoreRequest,
        contract: &ToolContract,
        target: &Path,
        observed_version: &str,
    ) -> Result<OperationAccepted, CommandError> {
        request.validate()?;
        let request_hash = Database::credential_request_hash(request)?;
        if let Some(status) =
            database.completed_config_operation_result(request.operation_id, &request_hash)?
        {
            return Ok(OperationAccepted {
                operation_id: request.operation_id,
                status,
            });
        }
        let _server = runtime.server_gate.lock().await;
        let _credential = database
            .credential_write_lock
            .lock()
            .map_err(|_| CommandError::internal("凭据锁不可用"))?;
        let backup_guard = database
            .backup_write_lock
            .lock()
            .map_err(|_| CommandError::internal("备份锁不可用"))?;
        let target_lock = TargetLock::acquire_for_path(&paths.lock_dir, target)?;
        check_pending_paths(database, target)?;
        let record = database
            .active_routing_takeover()?
            .ok_or_else(|| CommandError::conflict("没有活动路由接管"))?;
        if record.request.operation_id != request.takeover_operation_id
            || record.binding_revision != request.expected_binding_revision
            || lock::normalize_target_path(Path::new(&record.file_path))?
                != lock::normalize_target_path(target)?
        {
            return Err(CommandError::conflict("恢复目标不属于当前活动接管"));
        }
        let token = load_secret(store, &record.token.reference)?;
        let projection = CodexRoutingProjection::new(
            contract,
            observed_version,
            record.request.listen_port,
            &record.request.model_id,
            &token,
        )?;
        let baseline = read_restore_point(
            paths,
            store,
            &record.restore_point,
            target,
            Some(&record.before_hash),
        )?;
        let source_sha256 = database.routing_restore_source(&record)?;
        let verify_source = || -> Result<(), CommandError> {
            if database.routing_restore_source(&record)? != source_sha256 {
                return Err(CommandError::conflict("直连恢复来源已变化"));
            }
            verify_secret(store, &record.token.reference, &token)?;
            // 恢复密钥/密文再次核对，防止备份索引仍在但实体已变化。
            if read_restore_point(
                paths,
                store,
                &record.restore_point,
                target,
                Some(&record.before_hash),
            )?
            .bytes()
                != baseline.bytes()
            {
                return Err(CommandError::new(
                    ErrorCode::BackupUnavailable,
                    "接管恢复基线已变化",
                ));
            }
            Ok(())
        };
        let file_path = target
            .to_str()
            .ok_or_else(|| CommandError::invalid("原生路径不是有效Unicode"))?;
        let mut pending_created = false;
        let outcome = (|| -> Result<(), CommandError> {
            let mut merge = |bytes: &[u8]| projection.restore(baseline.bytes(), bytes);
            let receipt = group::publish_config_projection_group(
                request.operation_id,
                &mut [ConfigProjectionTarget {
                    path: target,
                    config_format: &contract.config_format,
                    managed_fields: &contract.managed_fields,
                    target_lock: &target_lock,
                    expected_hash: Some(&request.expected_config_hash),
                    merge: &mut merge,
                }],
                |attempt, generation_list| {
                    verify_source()?;
                    let generation = &generation_list[0];
                    if attempt == 1 {
                        database.begin_routing_restore(
                            request,
                            &record,
                            &source_sha256,
                            ConfigPendingFile {
                                tool_id: record.request.tool_id.clone(),
                                file_path: file_path.into(),
                                before_hash: Some(generation.before_hash.clone()),
                                after_hash: generation.after_hash.clone(),
                                temp_path: Some(
                                    FilePublishPlan::temporary_path_for(
                                        target,
                                        request.operation_id,
                                    )?
                                    .to_str()
                                    .ok_or_else(|| {
                                        CommandError::invalid("暂存路径不是有效Unicode")
                                    })?
                                    .into(),
                                ),
                                rollback_temp_path: None,
                            },
                        )?;
                        pending_created = true;
                    } else {
                        database.rebase_config_pending_file(
                            request.operation_id,
                            file_path,
                            attempt,
                            &generation.before_hash,
                            &generation.after_hash,
                        )?;
                    }
                    BackupService::capture_tool_file_under_lock(
                        database,
                        paths,
                        store,
                        &ToolRestorePointPlan::new(
                            request.operation_id,
                            ToolId::Codex,
                            "codex.config".into(),
                            ToolRestorePointKind::OperationRollback,
                        ),
                        target,
                        &backup_guard,
                    )?;
                    verify_source()?;
                    database.set_config_pending_phase(request.operation_id, "prepared")?;
                    database.set_config_pending_phase(request.operation_id, "publishing")
                },
                |_, hash| {
                    database.mark_config_file_published(request.operation_id, file_path, hash)
                },
            )
            .map_err(|failure| failure.error)?;
            let generation = &receipt.file_list[0];
            target_lock.verify_target(target)?;
            if filesystem::sha256_file(target)? != generation.after_hash {
                return Err(CommandError::conflict("直连恢复配置读回哈希不一致"));
            }
            verify_source()?;
            database.set_config_pending_phase(request.operation_id, "files_published")?;
            database.commit_routing_restore(
                request,
                &record,
                &source_sha256,
                &generation.after_hash,
            )
        })();
        if let Err(mut error) = outcome {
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
