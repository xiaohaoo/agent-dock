use super::Database;
use crate::domain::{
    CommandError, ErrorCode,
    cli_activation::{CliActivationAction, CliActivationRequest, CliSelection, CliSelectionView},
    cli_artifact::CodexWindowsRelease,
    unix_millis,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

const SELECTION_KEY: &str = "cli.codex.windows.selection";
const ACTION: &str = "codex_windows_activation_v1";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct CliActivationPlan {
    action: String,
    pub request: CliActivationRequest,
    pub before: CliSelectionView,
    pub artifact_operation_id: Uuid,
    pub release: CodexWindowsRelease,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    receipt: Option<CliSelectionView>,
}

pub(crate) enum CliActivationRecord {
    Pending(CliActivationPlan),
    Completed(CliSelectionView),
}

impl Database {
    pub(crate) fn cli_selected_release(
        &self,
    ) -> Result<crate::domain::cli_managed::CliSelectedRelease, CommandError> {
        self.transaction(Self::cli_selected_release_in_transaction)
    }

    pub(crate) fn cli_selected_release_in_transaction(
        transaction: &rusqlite::Transaction<'_>,
    ) -> Result<crate::domain::cli_managed::CliSelectedRelease, CommandError> {
        let selection = read_selection(transaction)?;
        let ready = selection
            .selection
            .as_ref()
            .map(|selection| ready_release(transaction, selection.artifact_operation_id));
        let (release, error_code) = match ready {
            Some(Ok(release)) => (Some(release), None),
            Some(Err(error)) => (None, Some(error.code)),
            None => (None, None),
        };
        Ok(crate::domain::cli_managed::CliSelectedRelease {
            selection,
            release,
            error_code,
        })
    }

    pub(crate) fn cli_selection(&self) -> Result<CliSelectionView, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        read_selection(&connection)
    }

    pub(crate) fn begin_cli_activation(
        &self,
        request: &CliActivationRequest,
    ) -> Result<CliActivationRecord, CommandError> {
        request.validate()?;
        self.transaction(|transaction| {
            let existing: Option<(String, String)> = transaction.query_row(
                "SELECT status,cursor_json FROM operations WHERE operation_id=?1 AND operation_kind='cli' AND owner_kind='app' AND json_extract(cursor_json,'$.action')=?2",
                params![request.operation_id.to_string(), ACTION], |row| Ok((row.get(0)?,row.get(1)?))).optional()?;
            if let Some((status, cursor_json)) = existing {
                if cursor_json.len() > 16 * 1024 { return Err(CommandError::conflict("CLI选用计划超过上限")); }
                let plan: CliActivationPlan = serde_json::from_str(&cursor_json).map_err(|_| CommandError::conflict("CLI选用计划损坏"))?;
                if plan.request != *request { return Err(id_conflict()); }
                if status == "completed" {
                    let view = plan.receipt.ok_or_else(|| CommandError::conflict("CLI选用结果缺失"))?;
                    return Ok(CliActivationRecord::Completed(view));
                }
                if status != "recovery_required" { return Err(CommandError::conflict("CLI选用操作不处于待恢复状态")); }
                plan.release.validate()?;
                if read_selection(transaction)? != plan.before
                    || ready_release(transaction, plan.artifact_operation_id)? != plan.release
                { return Err(CommandError::conflict("CLI原选用或候选清单已变化，请重新审查")); }
                transaction.execute("UPDATE operations SET status='running',phase='preparing',cancellable=1,cancel_requested=0,error_code=NULL,completed_at=NULL,updated_at=?2 WHERE operation_id=?1", params![request.operation_id.to_string(),unix_millis()?])?;
                return Ok(CliActivationRecord::Pending(plan));
            }
            if transaction.query_row("SELECT EXISTS(SELECT 1 FROM operations WHERE operation_id=?1)", [request.operation_id.to_string()], |row| row.get::<_, bool>(0))? {
                return Err(id_conflict());
            }
            let before = read_selection(transaction)?;
            if before.revision != request.expected_revision { return Err(CommandError::conflict("CLI选用版本已变化，请重新加载")); }
            let artifact_operation_id = match request.action {
                CliActivationAction::Activate { artifact_operation_id } => artifact_operation_id,
                CliActivationAction::RestorePrevious => before.selection.as_ref()
                    .and_then(|selection| selection.previous_artifact_operation_id)
                    .ok_or_else(|| CommandError::conflict("CLI没有可恢复的前次受管版本"))?,
            };
            if before.selection.as_ref().is_some_and(|selection| selection.artifact_operation_id == artifact_operation_id) {
                return Err(CommandError::conflict("CLI已经选用该候选版本"));
            }
            let release = ready_release(transaction, artifact_operation_id)?;
            let plan = CliActivationPlan { action: ACTION.into(), request: request.clone(), before, artifact_operation_id, release, receipt: None };
            transaction.execute("INSERT INTO operations(operation_id,operation_kind,owner_kind,phase,status,cancellable,cursor_json,created_at,updated_at) VALUES(?1,'cli','app','preparing','running',1,?2,?3,?3)",
                params![request.operation_id.to_string(),serde_json::to_string(&plan).map_err(|_| CommandError::internal("CLI选用计划编码失败"))?,unix_millis()?])?;
            Ok(CliActivationRecord::Pending(plan))
        })
    }

    pub(crate) fn cli_activation_checkpoint(&self, id: Uuid) -> Result<(), CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        require_running(&connection, id)
    }

    pub(crate) fn commit_cli_activation(
        &self,
        plan: &CliActivationPlan,
    ) -> Result<CliSelectionView, CommandError> {
        self.commit_cli_activation_with_parent(plan, None)
    }

    pub(crate) fn commit_cli_activation_with_parent(
        &self,
        plan: &CliActivationPlan,
        parent_id: Option<Uuid>,
    ) -> Result<CliSelectionView, CommandError> {
        self.transaction(|transaction| {
            let parent = parent_id.map(|id| super::cli_install_repository::verify_activation_parent(transaction,id,plan).map(|parent|(id,parent))).transpose()?;
            require_running(transaction, plan.request.operation_id)?;
            let stored: String = transaction.query_row("SELECT cursor_json FROM operations WHERE operation_id=?1", [plan.request.operation_id.to_string()], |row| row.get(0))?;
            if stored != serde_json::to_string(plan).map_err(|_| CommandError::internal("CLI选用计划编码失败"))?
                || read_selection(transaction)? != plan.before
                || ready_release(transaction, plan.artifact_operation_id)? != plan.release
            { return Err(CommandError::conflict("CLI选用基线或候选清单已变化")); }
            let selection = CliSelection { artifact_operation_id: plan.artifact_operation_id, previous_artifact_operation_id: plan.before.selection.as_ref().map(|selection| selection.artifact_operation_id) };
            let view = CliSelectionView { selection: Some(selection.clone()), revision: plan.before.revision.checked_add(1).ok_or_else(|| CommandError::conflict("CLI选用版本号超过上限"))? };
            let now = unix_millis()?;
            transaction.execute("INSERT INTO settings(key,value_json,revision,updated_at) VALUES(?1,?2,?3,?4) ON CONFLICT(key) DO UPDATE SET value_json=excluded.value_json,revision=excluded.revision,updated_at=excluded.updated_at",
                params![SELECTION_KEY,serde_json::to_string(&selection).map_err(|_| CommandError::internal("CLI选用编码失败"))?,view.revision,now])?;
            transaction.execute("UPDATE operations SET status='completed',phase='completed',cancellable=0,recovery_state='none',error_code=NULL,cursor_json=json_set(cursor_json,'$.receipt',json(?2)),completed_at=?3,updated_at=?3 WHERE operation_id=?1",
                params![plan.request.operation_id.to_string(),serde_json::to_string(&view).map_err(|_| CommandError::internal("CLI选用结果编码失败"))?,now])?;
            if let Some((id,parent))=parent { super::cli_install_repository::complete_activation_parent(transaction,id,parent,&view)?; }
            Ok(view)
        })
    }

    pub(crate) fn fail_cli_activation(
        &self,
        id: Uuid,
        error: &CommandError,
    ) -> Result<CommandError, CommandError> {
        self.transaction(|transaction| {
            let requested: bool = transaction.query_row("SELECT cancel_requested FROM operations WHERE operation_id=?1 AND operation_kind='cli' AND owner_kind='app' AND json_extract(cursor_json,'$.action')=?2",params![id.to_string(),ACTION],|row|row.get(0))?;
            let cancelled = requested || matches!(error.code, ErrorCode::Cancelled);
            let terminal_error = if cancelled { CommandError::new(ErrorCode::Cancelled,"CLI选用已取消") } else { error.clone() };
            let code = serde_json::to_value(&terminal_error.code).map_err(|_| CommandError::internal("CLI错误编码失败"))?;
            let changed = transaction.execute("UPDATE operations SET status=?2,phase='recovery_required',cancellable=0,recovery_state='required',error_code=?3,completed_at=?4,updated_at=?4 WHERE operation_id=?1 AND operation_kind='cli' AND owner_kind='app' AND status IN ('running','cancel_requested') AND json_extract(cursor_json,'$.action')=?5",
                params![id.to_string(),if cancelled { "cancelled" } else { "recovery_required" },code.as_str(),unix_millis()?,ACTION])?;
            if changed != 1 { return Err(CommandError::conflict("CLI选用操作状态已变化")); }
            Ok(terminal_error)
        })
    }

    pub(crate) fn recover_cli_activations(&self) -> Result<usize, CommandError> {
        self.transaction(|transaction| Ok(transaction.execute("UPDATE operations SET status='recovery_required',phase='recovery_required',cancellable=0,recovery_state='required',error_code='upstream_unavailable',updated_at=?1 WHERE operation_kind='cli' AND owner_kind='app' AND status IN ('running','cancel_requested') AND json_extract(cursor_json,'$.action')=?2",params![unix_millis()?,ACTION])?))
    }
}

fn require_running(connection: &Connection, id: Uuid) -> Result<(), CommandError> {
    let state: Option<(String, bool)> = connection.query_row("SELECT status,cancel_requested FROM operations WHERE operation_id=?1 AND operation_kind='cli' AND owner_kind='app' AND json_extract(cursor_json,'$.action')=?2", params![id.to_string(),ACTION], |row| Ok((row.get(0)?,row.get(1)?))).optional()?;
    let Some((status, cancelled)) = state else {
        return Err(CommandError::not_found("CLI选用操作不存在"));
    };
    if cancelled {
        return Err(CommandError::new(ErrorCode::Cancelled, "CLI选用已取消"));
    }
    if status != "running" {
        return Err(CommandError::conflict("CLI选用操作不在运行中"));
    }
    Ok(())
}

pub(super) fn read_selection(connection: &Connection) -> Result<CliSelectionView, CommandError> {
    let row: Option<(String, u64)> = connection
        .query_row(
            "SELECT value_json,revision FROM settings WHERE key=?1",
            [SELECTION_KEY],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let Some((json, revision)) = row else {
        return Ok(CliSelectionView::default());
    };
    if json.len() > 1024 {
        return Err(CommandError::conflict("CLI选用记录超过上限"));
    }
    let selection: CliSelection =
        serde_json::from_str(&json).map_err(|_| CommandError::conflict("CLI选用记录损坏"))?;
    if revision == 0
        || selection.artifact_operation_id.get_version_num() != 4
        || selection
            .previous_artifact_operation_id
            .is_some_and(|id| id.get_version_num() != 4 || id == selection.artifact_operation_id)
    {
        return Err(CommandError::conflict("CLI选用记录无效"));
    }
    Ok(CliSelectionView {
        selection: Some(selection),
        revision,
    })
}

pub(super) fn ready_release(
    connection: &Connection,
    id: Uuid,
) -> Result<CodexWindowsRelease, CommandError> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Cursor {
        action: String,
        release: CodexWindowsRelease,
        artifacts_ready: bool,
    }
    let json: String = connection.query_row("SELECT cursor_json FROM operations WHERE operation_id=?1 AND operation_kind='cli' AND owner_kind='app' AND status='completed' AND json_extract(cursor_json,'$.action')='codex_windows_artifacts_v1'", [id.to_string()], |row| row.get(0)).optional()?.ok_or_else(|| CommandError::conflict("CLI候选载荷尚未完整准备"))?;
    if json.len() > 16 * 1024 {
        return Err(CommandError::conflict("CLI候选清单超过上限"));
    }
    let cursor: Cursor =
        serde_json::from_str(&json).map_err(|_| CommandError::conflict("CLI候选清单损坏"))?;
    if !cursor.artifacts_ready || cursor.action != "codex_windows_artifacts_v1" {
        return Err(CommandError::conflict("CLI候选载荷尚未完整准备"));
    }
    cursor.release.validate()?;
    Ok(cursor.release)
}

fn id_conflict() -> CommandError {
    CommandError::new(ErrorCode::OperationIdConflict, "CLI操作ID已用于其他请求")
}
