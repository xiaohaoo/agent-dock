use super::{
    cli_activation_service::CliActivationService, cli_artifact_service::CliArtifactService,
};
use crate::{
    domain::{
        CommandError, ErrorCode,
        cli_activation::{CliActivationAction, CliActivationRequest},
        cli_install::*,
        operation::OperationStatus,
    },
    platform::{AppPaths, lock::TargetLock},
    repository::Database,
};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use uuid::Uuid;

#[derive(Clone, Default)]
pub(crate) struct CliInstallRuntime(Arc<Mutex<CliInstallRuntimeState>>);

#[derive(Default)]
struct CliInstallRuntimeState {
    active: Option<(Uuid, u64)>,
    closing: bool,
}

pub(crate) struct CliInstallLease(CliInstallRuntime);
impl Drop for CliInstallLease {
    fn drop(&mut self) {
        if let Ok(mut state) = self.0.0.lock() {
            state.active = None;
        }
    }
}

impl CliInstallRuntime {
    pub(crate) fn is_active(&self) -> bool {
        self.0.lock().map_or(true, |state| state.active.is_some())
    }

    pub(crate) fn is_operation_active(&self, id: Uuid) -> bool {
        self.0.lock().map_or(true, |state| {
            state.active.is_some_and(|(active, _)| active == id)
        })
    }
    pub(crate) fn claim(
        &self,
        request: &CliManagedInstallRequest,
    ) -> Result<Option<CliInstallLease>, CommandError> {
        let mut state = self
            .0
            .lock()
            .map_err(|_| CommandError::internal("CLI安装运行锁不可用"))?;
        if state.closing {
            return Err(CommandError::conflict("应用正在退出，不能开始CLI安装"));
        }
        if let Some((id, revision)) = state.active {
            if id == request.operation_id && revision == request.expected_revision {
                return Ok(None);
            }
            return Err(CommandError::new(
                ErrorCode::LockBusy,
                "已有CLI安装在运行，请先查询或取消原任务",
            ));
        }
        state.active = Some((request.operation_id, request.expected_revision));
        Ok(Some(CliInstallLease(self.clone())))
    }

    pub(crate) fn prepare_close(&self) -> Result<(), CommandError> {
        let mut state = self
            .0
            .lock()
            .map_err(|_| CommandError::internal("CLI安装运行锁不可用"))?;
        if state.active.is_some() {
            return Err(CommandError::new(
                ErrorCode::LockBusy,
                "CLI安装仍在运行，请在CLI页面取消或等待完成后退出",
            ));
        }
        state.closing = true;
        Ok(())
    }

    pub(crate) fn reopen(&self) {
        if let Ok(mut state) = self.0.lock() {
            state.closing = false;
        }
    }
}

pub(crate) struct CliInstallService;
impl CliInstallService {
    pub(crate) fn start(
        runtime: &CliInstallRuntime,
        database: Arc<Database>,
        paths: AppPaths,
        request: CliManagedInstallRequest,
        resume: bool,
    ) -> Result<CliManagedInstallView, CommandError> {
        Self::require_platform()?;
        request.validate()?;
        database.require_cli_install_owner(request.operation_id, None)?;
        let previous = database.cli_install_view(request.operation_id)?;
        if previous.expected_revision != request.expected_revision {
            return Err(CommandError::new(
                ErrorCode::OperationIdConflict,
                "CLI安装确认的原修订号不同",
            ));
        }
        if matches!(previous.operation.status, OperationStatus::Completed) {
            return Ok(previous);
        }
        let Some(lease) = runtime.claim(&request)? else {
            return Ok(previous);
        };
        let install_lock = TargetLock::acquire_for_path(
            &paths.lock_dir,
            &paths.config_dir.join("cli-codex-install"),
        )?;
        let Some(plan) = database.begin_cli_install(&request, resume)? else {
            return database.cli_install_view(request.operation_id);
        };
        let initial = match database.cli_install_view(request.operation_id) {
            Ok(view) => view,
            Err(error) => return Err(database.fail_cli_install(request.operation_id, &error)?),
        };
        // worker独立于命令/页面生命周期；监督任务持有运行槽和跨进程锁直到终态登记。
        tokio::spawn(async move {
            let _lease = lease;
            let _install_lock = install_lock;
            let worker_database = database.clone();
            let id = request.operation_id;
            let worker = tokio::spawn(async move {
                Self::prepare_and_activate(worker_database, &paths, id, &plan).await
            });
            let outcome = worker.await.unwrap_or_else(|_| {
                Err(CommandError::internal("CLI安装后台意外中断，保留恢复依据"))
            });
            if let Err(error) = outcome {
                let _ = database.fail_cli_install(id, &error);
            }
        });
        Ok(initial)
    }

    pub async fn review(
        database: &Database,
        id: Uuid,
        intent: CliInstallIntent,
    ) -> Result<CliManagedInstallView, CommandError> {
        Self::require_platform()?;
        if id.get_version_num() != 4 {
            return Err(CommandError::invalid("CLI安装审查需要UUID v4"));
        }
        match database.cli_install_view(id) {
            Ok(view) => {
                return if view.intent == intent {
                    Ok(view)
                } else {
                    Err(CommandError::new(
                        ErrorCode::OperationIdConflict,
                        "CLI原审查意图不同",
                    ))
                };
            }
            Err(error) if matches!(error.code, ErrorCode::NotFound) => {}
            Err(error) => return Err(error),
        }
        if intent == CliInstallIntent::RestorePrevious {
            return database.review_cli_change(id, intent, None);
        }
        let release = CliArtifactService::latest_release().await?;
        database.review_cli_change(id, intent, Some(&release))
    }

    pub async fn execute(
        database: Arc<Database>,
        paths: &AppPaths,
        request: &CliManagedInstallRequest,
        resume: bool,
    ) -> Result<CliManagedInstallView, CommandError> {
        Self::require_platform()?;
        request.validate()?;
        let _install_lock = TargetLock::acquire_for_path(
            &paths.lock_dir,
            &paths.config_dir.join("cli-codex-install"),
        )?;
        database.require_cli_install_owner(request.operation_id, None)?;
        Self::execute_under_lock(database, paths, request, resume).await
    }

    pub(crate) async fn execute_under_lock(
        database: Arc<Database>,
        paths: &AppPaths,
        request: &CliManagedInstallRequest,
        resume: bool,
    ) -> Result<CliManagedInstallView, CommandError> {
        Self::require_platform()?;
        request.validate()?;
        let Some(plan) = database.begin_cli_install(request, resume)? else {
            return database.cli_install_view(request.operation_id);
        };
        let outcome =
            Self::prepare_and_activate(database.clone(), paths, request.operation_id, &plan).await;
        if let Err(error) = outcome {
            return Err(database.fail_cli_install(request.operation_id, &error)?);
        }
        database.cli_install_view(request.operation_id)
    }

    async fn prepare_and_activate(
        database: Arc<Database>,
        paths: &AppPaths,
        id: Uuid,
        plan: &CliInstallPlan,
    ) -> Result<(), CommandError> {
        database.cli_install_checkpoint(id)?;
        let child_state = match database.operation_status(plan.artifact_operation_id) {
            Ok(status) => Some(status.status),
            Err(error) if matches!(error.code, ErrorCode::NotFound) => None,
            Err(error) => return Err(error),
        };
        if !matches!(child_state, Some(OperationStatus::Completed)) {
            if plan.intent == CliInstallIntent::RestorePrevious {
                return Err(CommandError::conflict(
                    "前次CLI载荷记录不完整，恢复不会重新下载",
                ));
            }
            let transfer = async {
                match child_state {
                    None => {
                        CliArtifactService::prepare(
                            &database,
                            paths,
                            plan.artifact_operation_id,
                            &plan.release,
                        )
                        .await
                    }
                    Some(OperationStatus::RecoveryRequired) => {
                        CliArtifactService::resume(&database, paths, plan.artifact_operation_id)
                            .await
                    }
                    _ => Err(CommandError::conflict("CLI准备子操作状态不允许恢复")),
                }
            };
            tokio::pin!(transfer);
            let mut timer = tokio::time::interval(Duration::from_millis(100));
            let mut interruption = None;
            let outcome = loop {
                tokio::select! {biased;
                    _=timer.tick()=>{
                        if let Err(error)=database.cli_install_checkpoint(id) { interruption=Some(error); }
                        if let Ok(child)=database.operation_status(plan.artifact_operation_id) {
                            if interruption.is_some() && child.cancellable { let _=database.request_operation_cancel(plan.artifact_operation_id); }
                            if let Err(error)=database.cli_install_progress(id,child.progress_current,false) { interruption=Some(error); }
                        }
                    },
                    outcome=&mut transfer=>break outcome,
                }
            };
            // 发布阶段不丢弃子future，先等待它完成或安全结束，再报告父取消。
            if let Some(error) = interruption {
                return Err(error);
            }
            outcome?;
        }
        database.cli_install_checkpoint(id)?;
        database.cli_install_progress(
            id,
            plan.release
                .artifact_list
                .iter()
                .map(|artifact| artifact.size)
                .sum(),
            true,
        )?;
        CliActivationService::activate_for_install(
            database,
            paths,
            &CliActivationRequest {
                operation_id: plan.activation_operation_id,
                expected_revision: plan.before.revision,
                confirm: true,
                action: if plan.intent == CliInstallIntent::RestorePrevious {
                    CliActivationAction::RestorePrevious
                } else {
                    CliActivationAction::Activate {
                        artifact_operation_id: plan.artifact_operation_id,
                    }
                },
            },
            id,
        )
        .await?;
        Ok(())
    }

    fn require_platform() -> Result<(), CommandError> {
        if !cfg!(all(windows, target_arch = "x86_64")) {
            return Err(CommandError::new(
                ErrorCode::UnsupportedVersion,
                "受管CLI安装当前仅核实Windows x86_64",
            ));
        }
        Ok(())
    }
}
