use crate::{
    application::{
        cli_service::CliService, routing_runtime::RoutingRuntime,
        routing_takeover_service::RoutingTakeoverService,
    },
    config::contract,
    domain::{AppDirectory, CommandError},
    platform::{AppPaths, credential::CredentialStore, lock, tool_paths},
};
use std::sync::Arc;

pub struct AppService;
impl AppService {
    pub async fn resume_routing(
        database: Arc<crate::repository::Database>,
        paths: AppPaths,
        credential_store: Arc<dyn CredentialStore>,
        routing_runtime: &RoutingRuntime,
    ) -> Result<(), CommandError> {
        let control_guard = routing_runtime.control_gate.clone().lock_owned().await;
        let audit_database = database.clone();
        let runtime_for_resume = routing_runtime.clone();
        let outcome = tokio::task::spawn_blocking(move || {
            // 等待方取消后阻塞任务仍会继续；锁必须随发布任务持有到监听和状态落盘完成。
            let _control = control_guard;
            let outcome = (|| {
                let mut resumed_port = None;
                if audit_database.active_routing_takeover()?.is_none() {
                    audit_database.ensure_native_routing_restored()?;
                    if let Some(plan) = audit_database.routing_resume_plan()? {
                        let contract = contract::catalog()?
                            .into_iter()
                            .find(|item| item.tool_id == plan.request.tool_id)
                            .ok_or_else(|| CommandError::not_found("重接管工具契约不存在"))?;
                        if contract.capabilities.routing != crate::domain::CapabilityState::Verified
                        {
                            return Err(CommandError::new(
                                crate::domain::ErrorCode::UnsupportedVersion,
                                "原生路由重接管契约尚未核实，已保留直连与恢复计划",
                            ));
                        }
                        let cli = CliService::resolve_for_tool(
                            &audit_database,
                            &paths,
                            &plan.request.tool_id,
                        )?;
                        contract.verify_observed_version(Some(&cli.version))?;
                        cli.verify_current(&audit_database)?;
                        let path_contract = contract
                            .paths
                            .iter()
                            .filter(|path| path.platform == tool_paths::current_platform())
                            .min_by_key(|path| path.priority)
                            .ok_or_else(|| {
                                CommandError::new(
                                    crate::domain::ErrorCode::UnsupportedVersion,
                                    "当前平台没有已核实的重接管配置路径",
                                )
                            })?;
                        let target = tool_paths::resolve_routing(
                            &plan.request.tool_id,
                            &path_contract.path_template,
                        )?;
                        if lock::normalize_target_path(&target)?
                            != lock::normalize_target_path(std::path::Path::new(&plan.file_path))?
                        {
                            return Err(CommandError::conflict(
                                "原生重接管计划与当前正式契约路径不一致",
                            ));
                        }
                        // 独立阻塞任务持有 CLI 租约，原子文件发布不占用窗口线程。
                        tokio::runtime::Handle::current().block_on(
                            RoutingTakeoverService::resume_with_contract_under_control_gate(
                                &audit_database,
                                &paths,
                                credential_store.as_ref(),
                                &runtime_for_resume,
                                &contract,
                                &target,
                                &cli.version,
                            ),
                        )?;
                        cli.verify_current(&audit_database)?;
                        resumed_port = Some(plan.request.listen_port);
                    }
                }
                let active_port = match resumed_port {
                    Some(port) => Some(port),
                    None => Self::startup_route_port(
                        &audit_database,
                        &paths,
                        credential_store.as_ref(),
                    )?,
                };
                let has_intent = audit_database.has_routing_restore_intent()?;
                if active_port.is_none() && !has_intent {
                    return Ok(None);
                }
                let port = audit_database.settings()?.listen_port;
                if active_port.is_some_and(|active_port| active_port != port) {
                    return Err(CommandError::conflict("活动接管端口与恢复意图端口不一致"));
                }
                if has_intent {
                    audit_database.restore_routing_intent()?;
                }
                Ok(Some(port))
            })()
            .and_then(|port| match port {
                Some(port) => tokio::runtime::Handle::current()
                    .block_on(runtime_for_resume.start(port))
                    .map(|_| ()),
                None => Ok(()),
            });
            match outcome {
                Ok(()) => audit_database.set_routing_restore_error(None),
                Err(error) => {
                    audit_database.set_routing_restore_error(Some(&error.message))?;
                    Err(error)
                }
            }
        })
        .await;
        match outcome {
            Ok(outcome) => outcome,
            Err(_) => {
                let error = CommandError::internal("路由启动审查任务中断");
                database.set_routing_restore_error(Some(&error.message))?;
                Err(error)
            }
        }
    }

    fn startup_route_port(
        database: &crate::repository::Database,
        paths: &AppPaths,
        credential_store: &dyn CredentialStore,
    ) -> Result<Option<u16>, CommandError> {
        let Some(takeover) = database.active_routing_takeover()? else {
            database.ensure_native_routing_restored()?;
            return Ok(None);
        };
        let contract = contract::catalog()?
            .into_iter()
            .find(|item| item.tool_id == takeover.request.tool_id)
            .ok_or_else(|| CommandError::not_found("接管工具契约不存在"))?;
        let cli = CliService::resolve_for_tool(database, paths, &takeover.request.tool_id)?;
        contract.verify_observed_version(Some(&cli.version))?;
        cli.verify_current(database)?;
        let path_contract = contract
            .paths
            .iter()
            .filter(|path| path.platform == tool_paths::current_platform())
            .min_by_key(|path| path.priority)
            .ok_or_else(|| {
                CommandError::new(
                    crate::domain::ErrorCode::UnsupportedVersion,
                    "当前平台没有已核实的接管配置路径",
                )
            })?;
        let target =
            tool_paths::resolve_routing(&takeover.request.tool_id, &path_contract.path_template)?;
        if lock::normalize_target_path(&target)?
            != lock::normalize_target_path(std::path::Path::new(&takeover.file_path))?
        {
            return Err(CommandError::conflict("接管目标与当前已核实配置路径不一致"));
        }
        let port = RoutingTakeoverService::verify_active_for_startup(
            database,
            paths,
            credential_store,
            &contract,
            &target,
            &cli.version,
        )?;
        cli.verify_current(database)?;
        Ok(Some(port))
    }

    pub fn runtime(
        database: &crate::repository::Database,
        routing_runtime: &RoutingRuntime,
    ) -> Result<crate::domain::RuntimeStatusView, CommandError> {
        let settings = database.settings()?;
        Ok(routing_runtime.status(settings.listen_port))
    }
    pub fn open_directory(paths: &AppPaths, directory: AppDirectory) -> Result<(), CommandError> {
        paths.open_directory(&directory)
    }
    pub async fn prepare_close(
        database: Arc<crate::repository::Database>,
        paths: &AppPaths,
        credential_store: &dyn CredentialStore,
        routing_runtime: &RoutingRuntime,
    ) -> Result<crate::domain::RuntimeStatusView, CommandError> {
        let _control = routing_runtime.control_gate.lock().await;
        if let Some(takeover) = database.active_routing_takeover()? {
            database.prepare_routing_shutdown_intent()?;
            let contract = contract::catalog()?
                .into_iter()
                .find(|item| item.tool_id == takeover.request.tool_id)
                .ok_or_else(|| CommandError::not_found("接管工具契约不存在"))?;
            let cli = CliService::resolve_for_tool(&database, paths, &takeover.request.tool_id)?;
            contract.verify_observed_version(Some(&cli.version))?;
            cli.verify_current(&database)?;
            let path_contract = contract
                .paths
                .iter()
                .filter(|path| path.platform == tool_paths::current_platform())
                .min_by_key(|path| path.priority)
                .ok_or_else(|| {
                    CommandError::new(
                        crate::domain::ErrorCode::UnsupportedVersion,
                        "当前平台没有已核实的接管配置路径",
                    )
                })?;
            let target = tool_paths::resolve_routing(
                &takeover.request.tool_id,
                &path_contract.path_template,
            )?;
            if lock::normalize_target_path(&target)?
                != lock::normalize_target_path(std::path::Path::new(&takeover.file_path))?
            {
                return Err(CommandError::conflict("接管目标与当前已核实配置路径不一致"));
            }
            RoutingTakeoverService::restore_active_with_contract_under_control_gate(
                &database,
                paths,
                credential_store,
                routing_runtime,
                &contract,
                &target,
                &cli.version,
            )
            .await?
            .ok_or_else(|| CommandError::conflict("活动接管已在关闭期间变化"))?;
            cli.verify_current(&database)?;
        }
        let settings = database.settings()?;
        database.prepare_routing_shutdown()?;
        routing_runtime.stop(settings.listen_port).await
    }
}
