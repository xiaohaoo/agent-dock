use super::{
    cli_service::CliService,
    routing_runtime::RoutingRuntime,
    routing_takeover_service::{RoutingTakeoverService, check_pending_paths, read_restore_point},
};
use crate::{
    config::{contract, routing_projection::CodexRoutingProjection},
    domain::{
        CapabilityState, CommandError, ErrorCode, OperationAccepted, ToolId, routing_takeover::*,
    },
    platform::{
        AppPaths, backup, credential::CredentialStore, filesystem, lock::TargetLock, tool_paths,
    },
    repository::Database,
};

pub(crate) struct RoutingNativeService;

impl RoutingNativeService {
    // 调用方在有界阻塞任务执行；控制锁覆盖 CLI 租约、预览和发布。
    pub(crate) async fn preview(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        runtime: &RoutingRuntime,
        request: &RoutingNativePreviewRequest,
    ) -> Result<RoutingNativePreviewView, CommandError> {
        request.validate()?;
        let _control = runtime.control_gate.lock().await;
        let (contract, target) = Self::resolve_contract()?;
        let cli = CliService::resolve_for_tool(database, paths, &ToolId::Codex)?;
        contract.verify_observed_version(Some(&cli.version))?;
        let _credential = database
            .credential_write_lock
            .lock()
            .map_err(|_| CommandError::internal("凭据锁不可用"))?;
        let _backup = database
            .backup_write_lock
            .lock()
            .map_err(|_| CommandError::internal("备份锁不可用"))?;
        let target_lock = TargetLock::acquire_for_path(&paths.lock_dir, &target)?;
        check_pending_paths(database, &target)?;
        let bytes = filesystem::read_sensitive_file(&target, backup::MAX_SOURCE_SIZE)?;
        let config_hash = filesystem::sha256_bytes(bytes.bytes());
        let (selection, diff_list) = match request {
            RoutingNativePreviewRequest::Takeover {
                provider_id,
                model_id,
            } => {
                let token_record = database
                    .route_token_current(&ToolId::Codex)?
                    .ok_or_else(|| CommandError::conflict("接管前必须准备入口令牌"))?;
                let request = RoutingTakeoverRequest {
                    operation_id: uuid::Uuid::new_v4(),
                    tool_id: ToolId::Codex,
                    provider_id: *provider_id,
                    model_id: model_id.clone(),
                    expected_binding_revision: database.tool_binding(&ToolId::Codex)?.revision,
                    expected_token_revision: token_record.revision,
                    expected_config_hash: config_hash.clone(),
                    listen_port: database.settings()?.listen_port,
                    confirm: true,
                };
                let source = database.routing_takeover_source(&request)?;
                runtime.verify_takeover_listener(request.listen_port, &contract)?;
                let token = Self::read_token(store, &source.token.reference)?;
                // 预览也核对全部上游引用；不发送请求、不改变独立的 Provider 资格。
                for credential in &source.credential_list {
                    Self::read_token(store, &credential.reference)?;
                }
                if let Some(point) = &source.first_restore_point {
                    read_restore_point(paths, store, point, &target, None)?;
                }
                let projection = CodexRoutingProjection::new(
                    &contract,
                    &cli.version,
                    request.listen_port,
                    &request.model_id,
                    &token,
                )?;
                let diff = projection.preview(bytes.bytes())?;
                if database.routing_takeover_source(&request)?.sha256 != source.sha256 {
                    return Err(CommandError::conflict("预览期间接管来源已变化"));
                }
                (
                    RoutingNativeSelection::Takeover {
                        request,
                        source_sha256: source.sha256,
                    },
                    diff,
                )
            }
            RoutingNativePreviewRequest::Restore => {
                let record = database
                    .active_routing_takeover()?
                    .ok_or_else(|| CommandError::conflict("没有活动原生接管"))?;
                if crate::platform::lock::normalize_target_path(&target)?
                    != crate::platform::lock::normalize_target_path(std::path::Path::new(
                        &record.file_path,
                    ))?
                {
                    return Err(CommandError::conflict("当前配置目录与活动接管不一致"));
                }
                let source_hash = database.routing_restore_source(&record)?;
                let token = Self::read_token(store, &record.token.reference)?;
                let projection = CodexRoutingProjection::new(
                    &contract,
                    &cli.version,
                    record.request.listen_port,
                    &record.request.model_id,
                    &token,
                )?;
                let baseline = read_restore_point(
                    paths,
                    store,
                    &record.restore_point,
                    &target,
                    Some(&record.before_hash),
                )?;
                let diff = projection.preview_restore(baseline.bytes(), bytes.bytes())?;
                if database.active_routing_takeover()?.as_ref() != Some(&record)
                    || database.routing_restore_source(&record)? != source_hash
                {
                    return Err(CommandError::conflict("预览期间恢复来源已变化"));
                }
                (
                    RoutingNativeSelection::Restore {
                        request: RoutingRestoreRequest {
                            operation_id: uuid::Uuid::new_v4(),
                            takeover_operation_id: record.request.operation_id,
                            expected_binding_revision: record.binding_revision,
                            expected_config_hash: config_hash.clone(),
                            confirm: true,
                        },
                    },
                    diff,
                )
            }
        };
        target_lock.verify_target(&target)?;
        if filesystem::sha256_file(&target)? != config_hash {
            return Err(CommandError::new(
                ErrorCode::ExternalModified,
                "预览期间配置已变化，请重新加载",
            ));
        }
        cli.verify_current(database)?;
        Ok(RoutingNativePreviewView {
            selection,
            cli_revision: cli.managed_revision,
            contract_version: contract.contract_version,
            observed_version: cli.version.clone(),
            diff_list,
        })
    }

    pub(crate) async fn publish(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        runtime: &RoutingRuntime,
        review: &RoutingNativePublishRequest,
    ) -> Result<OperationAccepted, CommandError> {
        if !review.confirm {
            return Err(CommandError::invalid("原生配置发布需要明确确认"));
        }
        crate::domain::cli_managed::validate_cli_revision(review.cli_revision)?;
        let (operation_id, request_hash) = match &review.selection {
            RoutingNativeSelection::Takeover {
                request,
                source_sha256,
            } => {
                request.validate()?;
                if !is_sha256(source_sha256) {
                    return Err(CommandError::invalid("接管审查摘要无效"));
                }
                (
                    request.operation_id,
                    Database::credential_request_hash(request)?,
                )
            }
            RoutingNativeSelection::Restore { request } => {
                request.validate()?;
                (
                    request.operation_id,
                    Database::credential_request_hash(request)?,
                )
            }
        };
        let _control = runtime.control_gate.lock().await;
        // 已提交结果按原生语义请求重放；审查摘要/CLI 修订不改变旧 pending 的操作摘要。
        if let Some(status) =
            database.completed_config_operation_result(operation_id, &request_hash)?
        {
            return Ok(OperationAccepted {
                operation_id,
                status,
            });
        }
        let (contract, target) = Self::resolve_contract()?;
        let cli = CliService::resolve_for_tool(database, paths, &ToolId::Codex)?;
        contract.verify_observed_version(Some(&cli.version))?;
        cli.verify_revision(review.cli_revision)?;
        cli.verify_current(database)?;
        let receipt = match &review.selection {
            RoutingNativeSelection::Takeover {
                request,
                source_sha256,
            } => {
                RoutingTakeoverService::take_over_with_contract_under_control_gate(
                    database,
                    paths,
                    store,
                    runtime,
                    request,
                    &contract,
                    &target,
                    &cli.version,
                    None,
                    Some(source_sha256),
                )
                .await?
            }
            RoutingNativeSelection::Restore { request } => {
                RoutingTakeoverService::restore_with_contract_under_control_gate(
                    database,
                    paths,
                    store,
                    runtime,
                    request,
                    &contract,
                    &target,
                    &cli.version,
                )
                .await?
            }
        };
        cli.verify_current(database)?;
        Ok(receipt)
    }

    fn resolve_contract() -> Result<(contract::ToolContract, std::path::PathBuf), CommandError> {
        let contract = contract::catalog()?
            .into_iter()
            .find(|contract| {
                contract.tool_id == ToolId::Codex
                    && contract.capabilities.routing == CapabilityState::Verified
            })
            .ok_or_else(|| {
                CommandError::new(ErrorCode::UnsupportedVersion, "Codex 路由契约未核实")
            })?;
        let path = contract
            .paths
            .iter()
            .filter(|path| path.platform == tool_paths::current_platform())
            .min_by_key(|path| path.priority)
            .ok_or_else(|| {
                CommandError::new(
                    ErrorCode::UnsupportedVersion,
                    "当前平台没有已核实的接管路径",
                )
            })?;
        let target = tool_paths::resolve_routing(&ToolId::Codex, &path.path_template)?;
        Ok((contract, target))
    }

    fn read_token(
        store: &dyn CredentialStore,
        reference: &crate::domain::credential::CredentialRef,
    ) -> Result<crate::platform::credential::SecretValue, CommandError> {
        store
            .get(reference)
            .map_err(|_| CommandError::new(ErrorCode::KeychainUnavailable, "无法读取接管凭据"))?
            .filter(|secret| !secret.bytes().is_empty())
            .ok_or_else(|| CommandError::new(ErrorCode::CredentialConflict, "接管凭据缺失或为空"))
    }
}
