use super::{CliActivationPlan, Database, read_operation_status};
use crate::domain::{
    CommandError, ErrorCode, cli_activation::CliSelectionView, cli_artifact::CodexWindowsRelease,
    cli_install::*, unix_millis,
};
use rusqlite::{Connection, OptionalExtension, params};
use uuid::Uuid;

const ACTION: &str = "codex_windows_install_v1";

impl Database {
    pub(crate) fn review_cli_install(
        &self,
        id: Uuid,
        release: &CodexWindowsRelease,
    ) -> Result<CliManagedInstallView, CommandError> {
        self.review_cli_change(id, CliInstallIntent::Install, Some(release))
    }

    pub(crate) fn review_cli_change(
        &self,
        id: Uuid,
        intent: CliInstallIntent,
        release: Option<&CodexWindowsRelease>,
    ) -> Result<CliManagedInstallView, CommandError> {
        self.review_cli_change_for_batch(id, intent, release, None)
    }

    pub(crate) fn review_cli_change_for_batch(
        &self,
        id: Uuid,
        intent: CliInstallIntent,
        release: Option<&CodexWindowsRelease>,
        batch_operation_id: Option<Uuid>,
    ) -> Result<CliManagedInstallView, CommandError> {
        if let Some(release) = release {
            release.validate()?;
        }
        if (intent == CliInstallIntent::RestorePrevious) == release.is_some() {
            return Err(CommandError::invalid("CLI审查意图与发行来源不匹配"));
        }
        if id.get_version_num() != 4 {
            return Err(CommandError::invalid("CLI安装审查需要UUID v4"));
        }
        self.transaction(|connection| {
            let exists: bool = connection.query_row("SELECT EXISTS(SELECT 1 FROM operations WHERE operation_id=?1)", [id.to_string()], |row| row.get(0))?;
            if exists {
                let plan = read_plan(connection, id)?;
                if plan.batch_operation_id != batch_operation_id || plan.intent != intent || release.is_some_and(|release| plan.release != *release) { return Err(CommandError::new(ErrorCode::OperationIdConflict, "CLI原审查意图、归属或清单不同")); }
                return view(connection, id, plan);
            }
            let now = unix_millis()?;
            let pending: u64 = connection.query_row("SELECT COUNT(*) FROM operations WHERE operation_kind='cli' AND owner_kind='app' AND status='accepted' AND json_extract(cursor_json,'$.action')=?1 AND json_extract(cursor_json,'$.reviewExpiresAt')>?2", params![ACTION,now], |row| row.get(0))?;
            if pending >= 20 { return Err(CommandError::new(ErrorCode::LockBusy, "有效CLI安装审查已达到上限")); }
            let before = super::cli_activation_repository::read_selection(connection)?;
            let before_release = if let Some(selection) = &before.selection {
                match super::cli_activation_repository::ready_release(connection,selection.artifact_operation_id) {
                    Ok(release) => Some(release),
                    Err(error) if matches!(error.code,ErrorCode::Conflict | ErrorCode::UnsupportedFormat) => None,
                    Err(error) => return Err(error),
                }
            } else { None };
            let (release, artifact_operation_id) = if intent == CliInstallIntent::RestorePrevious {
                let previous_id = before.selection.as_ref().and_then(|selection|selection.previous_artifact_operation_id).ok_or_else(||CommandError::conflict("没有可恢复的前次受管版本"))?;
                (super::cli_activation_repository::ready_release(connection,previous_id)?, previous_id)
            } else { (release.cloned().ok_or_else(||CommandError::invalid("缺少官方发行清单"))?, Uuid::new_v4()) };
            if let Some(batch_id) = batch_operation_id {
                super::cli_batch_repository::require_review_child(connection, batch_id, id)?;
                if intent != CliInstallIntent::Upgrade { return Err(CommandError::invalid("批次子任务只能升级")); }
            }
            let plan = CliInstallPlan { action: ACTION.into(), batch_operation_id, intent, before_release, release, before, artifact_operation_id, activation_operation_id: Uuid::new_v4(), review_expires_at: now + 600_000, receipt: None };
            plan.validate_intent()?;
            connection.execute("INSERT INTO operations(operation_id,operation_kind,owner_kind,status,phase,progress_current,progress_total,cancellable,cursor_json,created_at,updated_at) VALUES(?1,'cli','app','accepted','waiting_user',0,?2,1,?3,?4,?4)",params![id.to_string(),plan.release.artifact_list.iter().map(|artifact|artifact.size).sum::<u64>(),encode(&plan)?,now])?;
            view(connection, id, plan)
        })
    }

    pub(crate) fn cli_install_view(&self, id: Uuid) -> Result<CliManagedInstallView, CommandError> {
        self.transaction(|connection| {
            expire_reviews(connection)?;
            view(connection, id, read_plan(connection, id)?)
        })
    }

    pub(crate) fn require_cli_install_owner(
        &self,
        id: Uuid,
        batch_id: Option<Uuid>,
    ) -> Result<(), CommandError> {
        self.transaction(|connection| {
            if read_plan(connection, id)?.batch_operation_id != batch_id {
                return Err(CommandError::conflict("CLI 子任务只能从所属批次执行或取消"));
            }
            if let Some(batch_id) = batch_id {
                super::cli_batch_repository::require_child(connection, batch_id, id)?;
            }
            Ok(())
        })
    }

    pub(crate) fn fail_cli_batch_child_before_start(
        &self,
        id: Uuid,
        parent: Uuid,
        error: &ErrorCode,
    ) -> Result<(), CommandError> {
        self.transaction(|connection|{
            let plan=read_plan(connection,id)?;
            if plan.batch_operation_id!=Some(parent){return Err(CommandError::conflict("CLI 批次子任务归属不同"));}
            super::cli_batch_repository::require_child(connection,parent,id)?;
            let code=serde_json::to_value(error).map_err(|_|CommandError::internal("CLI 子任务失败编码失败"))?;
            connection.execute("UPDATE operations SET status='failed',phase='failed',cancellable=0,error_code=?2,completed_at=?3,updated_at=?3 WHERE operation_id=?1 AND status='accepted'",params![id.to_string(),code.as_str(),unix_millis()?])?;
            Ok(())
        })
    }

    pub(crate) fn cli_install_list(
        &self,
        cursor: Option<Uuid>,
        limit: usize,
        pending_only: bool,
    ) -> Result<CliInstallPage, CommandError> {
        if !(1..=50).contains(&limit) {
            return Err(CommandError::invalid("CLI安装列表每页需要1～50条"));
        }
        self.transaction(|connection| {
            expire_reviews(connection)?;
            let before = if let Some(id) = cursor {
                if read_plan(connection, id)?.batch_operation_id.is_some() {return Err(CommandError::invalid("批次子任务不能用作普通列表游标"));}
                connection.query_row("SELECT created_at FROM operations WHERE operation_id=?1", [id.to_string()], |row| row.get::<_, i64>(0))?
            } else { i64::MAX };
            let mut statement = connection.prepare("SELECT operation_id FROM operations WHERE operation_kind='cli' AND owner_kind='app' AND json_extract(cursor_json,'$.action')=?1 AND json_extract(cursor_json,'$.batchOperationId') IS NULL AND (?2 IS NULL OR created_at<?3 OR (created_at=?3 AND operation_id<?2)) AND (?5=0 OR status IN ('accepted','running','cancel_requested','recovery_required')) ORDER BY created_at DESC,operation_id DESC LIMIT ?4")?;
            let mut id_list = statement.query_map(params![ACTION,cursor.map(|id|id.to_string()),before,limit+1,pending_only], |row|row.get::<_, String>(0))?.collect::<Result<Vec<_>,_>>()?;
            let has_more = id_list.len() > limit;
            id_list.truncate(limit);
            let item_list = id_list.into_iter().map(|value| {
                let id = Uuid::parse_str(&value).map_err(|_|CommandError::conflict("CLI安装记录ID损坏"))?;
                view(connection,id,read_plan(connection,id)?)
            }).collect::<Result<Vec<_>,CommandError>>()?;
            Ok(CliInstallPage { next_cursor: if has_more {item_list.last().map(|item|item.operation.operation_id)} else {None}, items:item_list, has_more })
        })
    }

    pub(crate) fn cancel_cli_install(
        &self,
        id: Uuid,
    ) -> Result<CliManagedInstallView, CommandError> {
        self.transaction(|connection| {
            expire_reviews(connection)?;
            let plan = read_plan(connection, id)?;
            let status = read_operation_status(connection,id)?;
            use crate::domain::operation::OperationStatus;
            match status.status {
                OperationStatus::Accepted | OperationStatus::RecoveryRequired => {
                    connection.execute("UPDATE operations SET status='cancelled',phase='completed',cancellable=0,cancel_requested=1,error_code='cancelled',completed_at=?2,updated_at=?2 WHERE operation_id=?1",params![id.to_string(),unix_millis()?])?;
                }
                OperationStatus::Running if status.cancellable => {
                    connection.execute("UPDATE operations SET status='cancel_requested',phase='cancelling',cancel_requested=1,revision=revision+1,updated_at=?2 WHERE operation_id=?1",params![id.to_string(),unix_millis()?])?;
                }
                OperationStatus::CancelRequested | OperationStatus::Cancelled => {}
                _ => return Err(CommandError::conflict("CLI安装当前不可取消")),
            }
            view(connection,id,plan)
        })
    }

    pub(crate) fn begin_cli_install(
        &self,
        request: &CliManagedInstallRequest,
        resume: bool,
    ) -> Result<Option<CliInstallPlan>, CommandError> {
        request.validate()?;
        self.transaction(|connection| {
            let plan = read_plan(connection, request.operation_id)?;
            if request.expected_revision != plan.before.revision { return Err(CommandError::new(ErrorCode::OperationIdConflict, "CLI安装确认的原修订号不同")); }
            let status = read_operation_status(connection, request.operation_id)?;
            if matches!(status.status, crate::domain::operation::OperationStatus::Completed) {
                if plan.receipt.is_none() { return Err(CommandError::conflict("CLI安装完成收据缺失")); }
                return Ok(None);
            }
            let allowed = if resume { matches!(status.status, crate::domain::operation::OperationStatus::RecoveryRequired) } else { matches!(status.status, crate::domain::operation::OperationStatus::Accepted) };
            if !allowed || status.cancel_requested { return Err(CommandError::conflict("CLI安装状态不允许本次执行，取消后需新建审查")); }
            if !resume && unix_millis()? >= plan.review_expires_at { return Err(CommandError::conflict("CLI安装审查已到期，请重新审查")); }
            if super::cli_activation_repository::read_selection(connection)? != plan.before { return Err(CommandError::conflict("CLI选用已变化，请重新审查")); }
            verify_before_release(connection, &plan)?;
            if plan.intent == CliInstallIntent::RestorePrevious && super::cli_activation_repository::ready_release(connection,plan.artifact_operation_id)? != plan.release { return Err(CommandError::conflict("前次CLI清单已变化，请重新审查")); }
            connection.execute("UPDATE operations SET status='running',phase='preparing',cancellable=1,error_code=NULL,completed_at=NULL,updated_at=?2 WHERE operation_id=?1",params![request.operation_id.to_string(),unix_millis()?])?;
            Ok(Some(plan))
        })
    }

    pub(crate) fn cli_install_checkpoint(&self, id: Uuid) -> Result<(), CommandError> {
        self.transaction(|connection| {
            read_plan(connection, id)?;
            require_running(connection, id)
        })
    }

    pub(crate) fn cli_install_verify_activation(
        &self,
        id: Uuid,
        activation: &CliActivationPlan,
    ) -> Result<(), CommandError> {
        self.transaction(|connection| {
            verify_activation_parent(connection, id, activation).map(|_| ())
        })
    }

    pub(crate) fn cli_install_progress(
        &self,
        id: Uuid,
        bytes: u64,
        activating: bool,
    ) -> Result<(), CommandError> {
        self.transaction(|connection| {
            read_plan(connection,id)?;
            let changed = connection.execute("UPDATE operations SET progress_current=MIN(progress_total,MAX(progress_current,?2)),phase=CASE WHEN cancel_requested=1 THEN 'cancelling' WHEN ?3 THEN 'preparing' ELSE 'transferring' END,updated_at=?4 WHERE operation_id=?1 AND status IN ('running','cancel_requested')",params![id.to_string(),bytes,activating,unix_millis()?])?;
            if changed != 1 {return Err(CommandError::conflict("CLI安装进度状态已变化"));} Ok(())
        })
    }

    pub(crate) fn fail_cli_install(
        &self,
        id: Uuid,
        error: &CommandError,
    ) -> Result<CommandError, CommandError> {
        self.transaction(|connection| {
            read_plan(connection,id)?;
            let status = read_operation_status(connection,id)?;
            let cancelled = status.cancel_requested || matches!(error.code,ErrorCode::Cancelled);
            let mut error = if cancelled { CommandError::new(ErrorCode::Cancelled,"CLI安装已取消，保留原选用和恢复依据") } else { error.clone() };
            error.operation_id = Some(id);
            let code = serde_json::to_value(&error.code).map_err(|_|CommandError::internal("CLI安装错误编码失败"))?;
            let changed=connection.execute("UPDATE operations SET status=?2,phase='recovery_required',cancellable=0,recovery_state='required',error_code=?3,updated_at=?4,completed_at=?4 WHERE operation_id=?1 AND status IN ('running','cancel_requested')",params![id.to_string(),if cancelled {"cancelled"} else {"recovery_required"},code.as_str(),unix_millis()?])?;
            if changed != 1 {return Err(CommandError::conflict("CLI安装终态已变化"));} Ok(error)
        })
    }

    pub(crate) fn recover_cli_installs(&self) -> Result<usize, CommandError> {
        self.transaction(|connection| Ok(connection.execute("UPDATE operations SET status='recovery_required',phase='recovery_required',cancellable=0,recovery_state='required',error_code='upstream_unavailable',updated_at=?1 WHERE operation_kind='cli' AND owner_kind='app' AND status IN ('running','cancel_requested') AND json_extract(cursor_json,'$.action')=?2",params![unix_millis()?,ACTION])?))
    }
}

fn expire_reviews(connection: &Connection) -> Result<(), CommandError> {
    let now = unix_millis()?;
    connection.execute("UPDATE operations SET status='failed',phase='failed',cancellable=0,error_code='conflict',completed_at=?1,updated_at=?1 WHERE operation_kind='cli' AND owner_kind='app' AND status='accepted' AND json_extract(cursor_json,'$.action')=?2 AND json_extract(cursor_json,'$.reviewExpiresAt')<=?1",params![now,ACTION])?;
    Ok(())
}

fn encode(plan: &CliInstallPlan) -> Result<String, CommandError> {
    serde_json::to_string(plan).map_err(|_| CommandError::internal("CLI安装计划编码失败"))
}

fn read_plan(connection: &Connection, id: Uuid) -> Result<CliInstallPlan, CommandError> {
    let json: Option<String>=connection.query_row("SELECT cursor_json FROM operations WHERE operation_id=?1 AND operation_kind='cli' AND owner_kind='app' AND json_extract(cursor_json,'$.action')=?2",params![id.to_string(),ACTION],|row|row.get(0)).optional()?;
    let Some(json) = json else {
        let exists: bool = connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM operations WHERE operation_id=?1)",
            [id.to_string()],
            |row| row.get(0),
        )?;
        return Err(if exists {
            CommandError::new(
                ErrorCode::OperationIdConflict,
                "CLI安装操作ID已被其他操作使用",
            )
        } else {
            CommandError::not_found("CLI安装计划不存在")
        });
    };
    if json.len() > 16 * 1024 {
        return Err(CommandError::conflict("CLI安装计划超过上限"));
    }
    let plan: CliInstallPlan =
        serde_json::from_str(&json).map_err(|_| CommandError::conflict("CLI安装计划损坏"))?;
    plan.validate_intent()?;
    if plan.action != ACTION
        || plan.batch_operation_id.is_some_and(|parent| {
            parent.get_version_num() != 4
                || [id, plan.artifact_operation_id, plan.activation_operation_id].contains(&parent)
                || plan.intent != CliInstallIntent::Upgrade
        })
        || plan.artifact_operation_id.get_version_num() != 4
        || plan.activation_operation_id.get_version_num() != 4
        || plan.artifact_operation_id == plan.activation_operation_id
        || [plan.artifact_operation_id, plan.activation_operation_id].contains(&id)
    {
        return Err(CommandError::conflict("CLI安装子操作标识无效"));
    }
    Ok(plan)
}

fn view(
    connection: &Connection,
    id: Uuid,
    plan: CliInstallPlan,
) -> Result<CliManagedInstallView, CommandError> {
    Ok(CliManagedInstallView {
        intent: plan.intent,
        current_declared_version: plan
            .before_release
            .as_ref()
            .map(|release| release.version.clone()),
        operation: super::read_operation_metadata(connection, id)?,
        release: plan.release,
        expected_revision: plan.before.revision,
        review_expires_at: plan.review_expires_at,
        selection: plan.receipt,
    })
}

pub(super) fn read_batch_child(
    connection: &Connection,
    id: Uuid,
    parent: Uuid,
) -> Result<CliManagedInstallView, CommandError> {
    let plan = read_plan(connection, id)?;
    if plan.batch_operation_id != Some(parent) || plan.intent != CliInstallIntent::Upgrade {
        return Err(CommandError::conflict("CLI 批次子计划归属不同"));
    }
    view(connection, id, plan)
}

fn require_running(connection: &Connection, id: Uuid) -> Result<(), CommandError> {
    let status = read_operation_status(connection, id)?;
    if status.cancel_requested {
        return Err(CommandError::new(ErrorCode::Cancelled, "CLI安装已取消"));
    }
    if !matches!(
        status.status,
        crate::domain::operation::OperationStatus::Running
    ) {
        return Err(CommandError::conflict("CLI安装不在运行中"));
    }
    Ok(())
}

pub(super) fn verify_activation_parent(
    connection: &Connection,
    id: Uuid,
    activation: &CliActivationPlan,
) -> Result<CliInstallPlan, CommandError> {
    let plan = read_plan(connection, id)?;
    require_running(connection, id)?;
    verify_before_release(connection, &plan)?;
    let action = if plan.intent == CliInstallIntent::RestorePrevious {
        crate::domain::cli_activation::CliActivationAction::RestorePrevious
    } else {
        crate::domain::cli_activation::CliActivationAction::Activate {
            artifact_operation_id: plan.artifact_operation_id,
        }
    };
    if activation.request.operation_id != plan.activation_operation_id
        || activation.request.action != action
        || activation.artifact_operation_id != plan.artifact_operation_id
        || activation.before != plan.before
        || activation.release != plan.release
    {
        return Err(CommandError::conflict("CLI安装与激活原计划不同"));
    }
    Ok(plan)
}

fn verify_before_release(
    connection: &Connection,
    plan: &CliInstallPlan,
) -> Result<(), CommandError> {
    if let Some(release) = &plan.before_release {
        let current_id = plan
            .before
            .selection
            .as_ref()
            .ok_or_else(|| CommandError::conflict("原受管选择缺失"))?
            .artifact_operation_id;
        if super::cli_activation_repository::ready_release(connection, current_id)? != *release {
            return Err(CommandError::conflict("原受管发行清单已变化，请重新审查"));
        }
    }
    Ok(())
}

pub(super) fn complete_activation_parent(
    connection: &Connection,
    id: Uuid,
    mut plan: CliInstallPlan,
    selection: &CliSelectionView,
) -> Result<(), CommandError> {
    plan.receipt = Some(selection.clone());
    let changed=connection.execute("UPDATE operations SET status='completed',phase='completed',cancellable=0,recovery_state='none',error_code=NULL,progress_current=progress_total,cursor_json=?2,completed_at=?3,updated_at=?3 WHERE operation_id=?1 AND status='running' AND cancel_requested=0",params![id.to_string(),encode(&plan)?,unix_millis()?])?;
    if changed != 1 {
        return Err(CommandError::conflict("CLI安装完成收据提交失败"));
    }
    Ok(())
}
