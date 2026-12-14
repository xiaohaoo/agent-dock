use crate::{
    domain::{
        CommandError, ErrorCode,
        cli_activation::{CliActivationAction, CliActivationRequest, CliSelectionView},
    },
    platform::{AppPaths, cli_artifact::CliArtifactWorkspace, lock::TargetLock},
    repository::{CliActivationPlan, CliActivationRecord, Database},
};
use std::{sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;

pub(crate) struct CliActivationService;
impl CliActivationService {
    pub async fn activate(
        database: Arc<Database>,
        paths: &AppPaths,
        request: &CliActivationRequest,
    ) -> Result<CliSelectionView, CommandError> {
        Self::run(database, paths, request, None).await
    }

    pub(crate) async fn activate_for_install(
        database: Arc<Database>,
        paths: &AppPaths,
        request: &CliActivationRequest,
        parent_id: uuid::Uuid,
    ) -> Result<CliSelectionView, CommandError> {
        Self::run(database, paths, request, Some(parent_id)).await
    }

    async fn run(
        database: Arc<Database>,
        paths: &AppPaths,
        request: &CliActivationRequest,
        parent_id: Option<uuid::Uuid>,
    ) -> Result<CliSelectionView, CommandError> {
        request.validate()?;
        if !cfg!(all(windows, target_arch = "x86_64")) {
            return Err(CommandError::new(
                ErrorCode::UnsupportedVersion,
                "受管CLI选用当前仅核实Windows x86_64",
            ));
        }
        let _selection_lock = TargetLock::acquire_for_path(
            &paths.lock_dir,
            &paths.config_dir.join("cli-codex-selection"),
        )?;
        let plan = match database.begin_cli_activation(request)? {
            CliActivationRecord::Completed(view) => {
                if parent_id.is_some() {
                    return Err(CommandError::conflict("CLI安装父收据与独立激活收据不一致"));
                }
                return Ok(view);
            }
            CliActivationRecord::Pending(plan) => plan,
        };
        let outcome = async {
            if let Some(id) = parent_id {
                database.cli_install_verify_activation(id, &plan)?;
            }
            Self::probe_and_commit(&database, paths, &plan, parent_id).await
        }
        .await;
        if let Err(error) = &outcome {
            // 若终态登记也失败，原计划仍处于running，启动恢复将其标为待核实。
            return Err(database.fail_cli_activation(request.operation_id, error)?);
        }
        outcome
    }

    async fn probe_and_commit(
        database: &Database,
        paths: &AppPaths,
        plan: &CliActivationPlan,
        parent_id: Option<uuid::Uuid>,
    ) -> Result<CliSelectionView, CommandError> {
        database.cli_activation_checkpoint(plan.request.operation_id)?;
        if let Some(id) = parent_id {
            database.cli_install_checkpoint(id)?;
        }
        let cancel = CancellationToken::new();
        let _cancel_guard = cancel.clone().drop_guard();
        let candidate_cancel = cancel.clone();
        let candidate_paths = paths.clone();
        let candidate_id = plan.artifact_operation_id;
        let release = plan.release.clone();
        let is_restore = matches!(plan.request.action, CliActivationAction::RestorePrevious);
        let mut worker = tokio::task::spawn_blocking(move || {
            let workspace = if is_restore {
                CliArtifactWorkspace::open_existing(&candidate_paths, candidate_id)?
            } else {
                CliArtifactWorkspace::open(&candidate_paths, candidate_id, &release.artifact_list)?
            };
            let lease = workspace.protect_release(&release, &candidate_cancel)?;
            workspace.verify_codex_version(&release, &candidate_cancel)?;
            Ok::<_, CommandError>(lease)
        });
        let mut timer = tokio::time::interval(Duration::from_millis(100));
        let deadline = tokio::time::Instant::now() + Duration::from_secs(120);
        let mut interruption = None;
        let candidate = loop {
            tokio::select! {biased;
                _=timer.tick(), if interruption.is_none() => {
                    let checkpoint = if tokio::time::Instant::now() >= deadline {
                        Err(CommandError::new(ErrorCode::UpstreamTimeout,"CLI候选核实超过总时间预算"))
                    } else { database.cli_activation_checkpoint(plan.request.operation_id).and_then(|()|parent_id.map(|id|database.cli_install_checkpoint(id)).unwrap_or(Ok(()))) };
                    if let Err(error) = checkpoint {
                        interruption = Some(error);
                        cancel.cancel();
                    }
                },
                candidate=&mut worker => break candidate.map_err(|_|CommandError::internal("CLI候选核实任务中断"))?,
            }
        };
        // 等待Job及所有读句柄回收后才报告取消，成功租约则一直持有到同事务CAS提交。
        if let Some(error) = interruption {
            return Err(error);
        }
        let _lease = candidate?;
        database.commit_cli_activation_with_parent(plan, parent_id)
    }
}
