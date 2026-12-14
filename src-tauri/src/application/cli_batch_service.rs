use super::{
    cli_artifact_service::CliArtifactService,
    cli_install_service::{CliInstallRuntime, CliInstallService},
};
use crate::{
    domain::{
        CommandError, ErrorCode,
        cli::CliExecutable,
        cli_batch::*,
        cli_install::{CliInstallIntent, CliManagedInstallRequest},
        operation::OperationStatus,
    },
    platform::{AppPaths, lock::TargetLock},
    repository::Database,
};
use std::{sync::Arc, time::Duration};
use uuid::Uuid;

pub(crate) struct CliBatchService;
impl CliBatchService {
    pub(crate) fn review(
        runtime: &CliInstallRuntime,
        database: Arc<Database>,
        paths: AppPaths,
        request: CliBatchReviewRequest,
    ) -> Result<CliBatchView, CommandError> {
        request.validate()?;
        match database.cli_batch_status(request.operation_id) {
            Ok(_) => return database.create_cli_batch(&request),
            Err(error) if matches!(error.code, ErrorCode::NotFound) => {}
            Err(error) => return Err(error),
        }
        let lease = runtime
            .claim(&CliManagedInstallRequest {
                operation_id: request.operation_id,
                expected_revision: 0,
                confirm: true,
            })?
            .ok_or_else(|| CommandError::new(ErrorCode::LockBusy, "原批次正在登记，请稍后核对"))?;
        let lock = TargetLock::acquire_for_path(
            &paths.lock_dir,
            &paths.config_dir.join("cli-codex-install"),
        )?;
        let view = database.create_cli_batch(&request)?;
        tokio::spawn(async move {
            let _lease = lease;
            let _lock = lock;
            let id = request.operation_id;
            let worker_database = database.clone();
            let worker = tokio::spawn(async move { Self::run(worker_database, &paths, id).await });
            if !matches!(worker.await, Ok(Ok(()))) {
                let _ = database.fail_cli_batch(id);
            }
        });
        Ok(view)
    }
    pub(crate) fn start(
        runtime: &CliInstallRuntime,
        database: Arc<Database>,
        paths: AppPaths,
        request: CliManagedInstallRequest,
        resume: bool,
    ) -> Result<CliBatchView, CommandError> {
        request.validate()?;
        let previous = database.cli_batch_status(request.operation_id)?;
        if request.expected_revision != previous.revision {
            return Err(CommandError::new(
                ErrorCode::OperationIdConflict,
                "CLI 批次原修订不同",
            ));
        }
        if matches!(
            previous.operation.status,
            OperationStatus::Completed | OperationStatus::Cancelled
        ) {
            return Ok(previous);
        }
        let Some(lease) = runtime.claim(&request)? else {
            return Ok(previous);
        };
        let lock = TargetLock::acquire_for_path(
            &paths.lock_dir,
            &paths.config_dir.join("cli-codex-install"),
        )?;
        let view = database.begin_cli_batch(&request, resume)?;
        tokio::spawn(async move {
            let _lease = lease;
            let _lock = lock;
            let id = request.operation_id;
            let worker_database = database.clone();
            let worker = tokio::spawn(async move { Self::run(worker_database, &paths, id).await });
            if !matches!(worker.await, Ok(Ok(()))) {
                let _ = database.fail_cli_batch(id);
            }
        });
        Ok(view)
    }
    pub(crate) fn cancel(
        runtime: &CliInstallRuntime,
        database: &Database,
        paths: &AppPaths,
        id: Uuid,
    ) -> Result<CliBatchView, CommandError> {
        let view = database.cancel_cli_batch(id)?;
        if matches!(view.operation.status, OperationStatus::Cancelled) {
            return Ok(view);
        }
        if !runtime.is_operation_active(id) {
            // 其他进程可能持有执行锁；只登记取消意图，由持锁执行器完成安全收尾。
            let _lock = match TargetLock::acquire_for_path(
                &paths.lock_dir,
                &paths.config_dir.join("cli-codex-install"),
            ) {
                Ok(lock) => lock,
                Err(error) if matches!(error.code, ErrorCode::LockBusy) => return Ok(view),
                Err(error) => return Err(error),
            };
            let view = database.cli_batch_status(id)?;
            if matches!(
                view.operation.status,
                OperationStatus::Cancelled | OperationStatus::Completed
            ) {
                return Ok(view);
            }
            for item in &view.item_list {
                if matches!(
                    item.item.status,
                    CliBatchItemStatus::Completed
                        | CliBatchItemStatus::UpToDate
                        | CliBatchItemStatus::Unsupported
                ) {
                    continue;
                }
                if item
                    .task
                    .as_ref()
                    .is_some_and(|task| matches!(task.operation.status, OperationStatus::Completed))
                {
                    database.set_cli_batch_item(
                        id,
                        item.item.operation_id,
                        CliBatchItemStatus::Completed,
                        None,
                    )?;
                    continue;
                }
                if let Some(task) = &item.task {
                    if matches!(
                        task.operation.status,
                        OperationStatus::Accepted | OperationStatus::RecoveryRequired
                    ) {
                        database.cancel_cli_install(item.item.operation_id)?;
                    }
                }
                if item.item.status != CliBatchItemStatus::Completed {
                    database.set_cli_batch_item(
                        id,
                        item.item.operation_id,
                        CliBatchItemStatus::Cancelled,
                        Some(ErrorCode::Cancelled),
                    )?;
                }
            }
            return database.finish_cli_batch(id);
        }
        Ok(view)
    }
    async fn run(database: Arc<Database>, paths: &AppPaths, id: Uuid) -> Result<(), CommandError> {
        let initial = database.cli_batch_status(id)?;
        for item in initial.item_list {
            let current = database.cli_batch_status(id)?;
            let child = item.item.operation_id;
            if matches!(
                item.item.status,
                CliBatchItemStatus::Completed
                    | CliBatchItemStatus::UpToDate
                    | CliBatchItemStatus::Unsupported
            ) {
                continue;
            }
            if item
                .task
                .as_ref()
                .is_some_and(|task| matches!(task.operation.status, OperationStatus::Completed))
            {
                database.set_cli_batch_item(id, child, CliBatchItemStatus::Completed, None)?;
                continue;
            }
            if current.operation.cancel_requested {
                if let Some(task) = &item.task {
                    if matches!(
                        task.operation.status,
                        OperationStatus::Accepted | OperationStatus::RecoveryRequired
                    ) {
                        database.cancel_cli_install(child)?;
                    }
                }
                database.set_cli_batch_item(
                    id,
                    child,
                    CliBatchItemStatus::Cancelled,
                    Some(ErrorCode::Cancelled),
                )?;
                continue;
            }
            if initial.stage == CliBatchStage::Review {
                if item.item.status != CliBatchItemStatus::PendingReview {
                    continue;
                }
                if item.item.executable != CliExecutable::Codex
                    || !cfg!(all(windows, target_arch = "x86_64"))
                {
                    database.set_cli_batch_item(
                        id,
                        child,
                        CliBatchItemStatus::Unsupported,
                        Some(ErrorCode::UnsupportedVersion),
                    )?;
                    continue;
                }
                // 首次HTTP前已持久化子身份；重启只读取已登记计划，不更换子ID或清单。
                let reviewed = async {
                    if item.task.is_some() {
                        return database.cli_install_view(child).map(Some);
                    }
                    let snapshot = database.cli_selected_release()?;
                    if snapshot.selection.selection.is_none() {
                        Err(CommandError::conflict(
                            "未选用受管 Codex，批量升级不会接管 PATH 安装",
                        ))
                    } else {
                        match CliArtifactService::latest_release().await {
                            Ok(release) => {
                                let current = snapshot.release.as_ref().ok_or_else(|| {
                                    CommandError::conflict("当前受管发行清单无法核对")
                                })?;
                                let current_version = semver::Version::parse(&current.version)
                                    .map_err(|_| CommandError::conflict("当前受管版本无效"))?;
                                let target_version = semver::Version::parse(&release.version)
                                    .map_err(|_| CommandError::conflict("官方目标版本无效"))?;
                                if target_version <= current_version {
                                    database.record_cli_batch_no_update(
                                        id, child, &snapshot, &release,
                                    )?;
                                    return Ok(None);
                                }
                                database
                                    .review_cli_change_for_batch(
                                        child,
                                        CliInstallIntent::Upgrade,
                                        Some(&release),
                                        Some(id),
                                    )
                                    .map(Some)
                            }
                            Err(error) => Err(error),
                        }
                    }
                }
                .await;
                match reviewed {
                    Ok(Some(task))
                        if matches!(task.operation.status, OperationStatus::Accepted) =>
                    {
                        database.set_cli_batch_item(id, child, CliBatchItemStatus::Ready, None)?
                    }
                    Ok(None) => {}
                    Ok(Some(_)) => database.set_cli_batch_item(
                        id,
                        child,
                        CliBatchItemStatus::Failed,
                        Some(ErrorCode::Conflict),
                    )?,
                    Err(error) => database.set_cli_batch_item(
                        id,
                        child,
                        CliBatchItemStatus::Failed,
                        Some(error.code),
                    )?,
                }
                continue;
            }
            if !matches!(
                item.item.status,
                CliBatchItemStatus::Ready
                    | CliBatchItemStatus::Running
                    | CliBatchItemStatus::Failed
            ) {
                continue;
            }
            let Some(task) = item.task else { continue };
            database.require_cli_install_owner(child, Some(id))?;
            if matches!(task.operation.status, OperationStatus::Completed) {
                database.set_cli_batch_item(id, child, CliBatchItemStatus::Completed, None)?;
                continue;
            }
            if !matches!(
                task.operation.status,
                OperationStatus::Accepted | OperationStatus::RecoveryRequired
            ) {
                database.set_cli_batch_item(
                    id,
                    child,
                    CliBatchItemStatus::Failed,
                    Some(ErrorCode::Conflict),
                )?;
                continue;
            }
            database.set_cli_batch_item(id, child, CliBatchItemStatus::Running, None)?;
            let request = CliManagedInstallRequest {
                operation_id: child,
                expected_revision: task.expected_revision,
                confirm: true,
            };
            let execution = CliInstallService::execute_under_lock(
                database.clone(),
                paths,
                &request,
                matches!(task.operation.status, OperationStatus::RecoveryRequired),
            );
            tokio::pin!(execution);
            let mut timer = tokio::time::interval(Duration::from_millis(100));
            let result = loop {
                tokio::select! {biased;
                    _=timer.tick()=>{
                        if database.cli_batch_status(id).is_ok_and(|view|view.operation.cancel_requested){
                            if database.cli_install_view(child).is_ok_and(|view|view.operation.cancellable){let _=database.cancel_cli_install(child);}
                        }
                    },
                    result=&mut execution=>break result,
                }
            };
            match result {
                Ok(view) if matches!(view.operation.status, OperationStatus::Completed) => {
                    database.set_cli_batch_item(id, child, CliBatchItemStatus::Completed, None)?
                }
                Ok(_) => database.set_cli_batch_item(
                    id,
                    child,
                    CliBatchItemStatus::Failed,
                    Some(ErrorCode::Conflict),
                )?,
                Err(error) => {
                    // 过期或选用冲突发生在 begin 前，不留下仍可执行的孤立审查。
                    database.fail_cli_batch_child_before_start(child, id, &error.code)?;
                    database.set_cli_batch_item(
                        id,
                        child,
                        if matches!(error.code, ErrorCode::Cancelled) {
                            CliBatchItemStatus::Cancelled
                        } else {
                            CliBatchItemStatus::Failed
                        },
                        Some(error.code),
                    )?;
                }
            }
        }
        let final_view = database.cli_batch_status(id)?;
        if final_view.operation.cancel_requested {
            for item in &final_view.item_list {
                if matches!(
                    item.item.status,
                    CliBatchItemStatus::Completed
                        | CliBatchItemStatus::UpToDate
                        | CliBatchItemStatus::Unsupported
                ) {
                    continue;
                }
                if item
                    .task
                    .as_ref()
                    .is_some_and(|task| matches!(task.operation.status, OperationStatus::Completed))
                {
                    database.set_cli_batch_item(
                        id,
                        item.item.operation_id,
                        CliBatchItemStatus::Completed,
                        None,
                    )?;
                    continue;
                }
                if let Some(task) = &item.task {
                    if matches!(
                        task.operation.status,
                        OperationStatus::Accepted | OperationStatus::RecoveryRequired
                    ) {
                        database.cancel_cli_install(item.item.operation_id)?;
                    }
                }
                database.set_cli_batch_item(
                    id,
                    item.item.operation_id,
                    CliBatchItemStatus::Cancelled,
                    Some(ErrorCode::Cancelled),
                )?;
            }
        }
        database.finish_cli_batch(id)?;
        Ok(())
    }
}
