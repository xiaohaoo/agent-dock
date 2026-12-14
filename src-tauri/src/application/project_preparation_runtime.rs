use crate::{
    domain::{CommandError, ErrorCode, project::*},
    repository::Database,
};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[derive(Clone, Copy)]
pub(crate) enum ProjectNativeAction {
    Preview,
    Publish,
}

struct ActivePreparation {
    operation_id: Uuid,
    project_id: Uuid,
    action: ProjectNativeAction,
    cancel: CancellationToken,
}

#[derive(Clone, Default)]
pub(crate) struct ProjectPreparationRuntime {
    active: Arc<Mutex<HashMap<Uuid, ActivePreparation>>>,
}

pub(crate) struct ProjectPreparationLease {
    runtime: ProjectPreparationRuntime,
    preparation_id: Uuid,
    cancel: CancellationToken,
}

impl ProjectPreparationRuntime {
    pub(crate) fn reserve(
        &self,
        preparation_id: Uuid,
        operation_id: Uuid,
        project_id: Uuid,
        action: ProjectNativeAction,
    ) -> Result<ProjectPreparationLease, CommandError> {
        if preparation_id.get_version_num() != 4
            || operation_id.get_version_num() != 4
            || project_id.is_nil()
        {
            return Err(CommandError::invalid("项目准备身份无效"));
        }
        let mut active = self.active.lock().map_err(|_| unavailable())?;
        if active.contains_key(&preparation_id) {
            return Err(CommandError::new(
                ErrorCode::OperationIdConflict,
                "准备ID已被活动调用占用",
            ));
        }
        if active.len() >= 8
            || active
                .values()
                .any(|item| item.operation_id == operation_id)
        {
            return Err(CommandError::new(
                ErrorCode::LockBusy,
                "项目准备正在运行，请等待原调用结果",
            ));
        }
        let cancel = CancellationToken::new();
        active.insert(
            preparation_id,
            ActivePreparation {
                operation_id,
                project_id,
                action,
                cancel: cancel.clone(),
            },
        );
        Ok(ProjectPreparationLease {
            runtime: self.clone(),
            preparation_id,
            cancel,
        })
    }

    pub(crate) fn cancel(
        &self,
        database: &Database,
        preparation_id: Uuid,
    ) -> Result<ProjectNativePreparationCancelResult, CommandError> {
        if preparation_id.get_version_num() != 4 {
            return Err(CommandError::invalid("准备ID必须为UUID v4"));
        }
        let active = self.active.lock().map_err(|_| unavailable())?;
        let preparation = active.get(&preparation_id).ok_or_else(|| {
            CommandError::not_found("准备任务尚未登记或已经结束，请等待原调用结果")
        })?;
        // 发布的持久边界优先；不能在cancellable关闭后再发令牌绕过它。
        let is_durable = matches!(preparation.action, ProjectNativeAction::Publish)
            && database.cancel_project_preparation_if_registered(
                preparation.operation_id,
                preparation.project_id,
            )?;
        let source = if is_durable {
            ProjectNativeCancellationSource::Operation
        } else {
            preparation.cancel.cancel();
            ProjectNativeCancellationSource::Preparation
        };
        Ok(ProjectNativePreparationCancelResult {
            preparation_id,
            operation_id: preparation.operation_id,
            project_id: preparation.project_id,
            source,
        })
    }
}

impl ProjectPreparationLease {
    pub(crate) fn cancellation(&self) -> &CancellationToken {
        &self.cancel
    }
}

impl Drop for ProjectPreparationLease {
    fn drop(&mut self) {
        if let Ok(mut active) = self.runtime.active.lock() {
            active.remove(&self.preparation_id);
        }
    }
}

fn unavailable() -> CommandError {
    CommandError::internal("项目准备注册表不可用")
}
