use super::Database;
use crate::domain::{CommandError, ErrorCode, cli_artifact::CodexWindowsRelease, unix_millis};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CliArtifactCursor {
    action: String,
    release: CodexWindowsRelease,
    artifacts_ready: bool,
}

impl Database {
    pub(crate) fn begin_cli_artifacts(
        &self,
        id: Uuid,
        release: &CodexWindowsRelease,
    ) -> Result<(), CommandError> {
        release.validate()?;
        if id.get_version_num() != 4 {
            return Err(CommandError::invalid("CLI载荷需要UUID v4"));
        }
        let cursor = CliArtifactCursor {
            action: "codex_windows_artifacts_v1".into(),
            release: release.clone(),
            artifacts_ready: false,
        };
        self.transaction(|transaction| {
            if transaction.query_row("SELECT EXISTS(SELECT 1 FROM operations WHERE operation_id=?1)",[id.to_string()],|row|row.get::<_,bool>(0))? { return Err(CommandError::new(ErrorCode::OperationIdConflict,"CLI载荷操作ID已存在，请沿原操作恢复")); }
            let now = unix_millis()?;
            transaction.execute("INSERT INTO operations(operation_id,operation_kind,owner_kind,phase,status,progress_current,progress_total,cancellable,cursor_json,created_at,updated_at) VALUES(?1,'cli','app','transferring','running',0,?2,1,?3,?4,?4)",params![id.to_string(),release.artifact_list.iter().map(|artifact|artifact.size).sum::<u64>(),serde_json::to_string(&cursor).map_err(|_|CommandError::internal("CLI清单编码失败"))?,now])?;
            Ok(())
        })
    }
    pub(crate) fn cli_artifact_checkpoint(
        &self,
        id: Uuid,
        received: u64,
        publishing: bool,
    ) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            let state: Option<(bool,String,u64)> = transaction.query_row("SELECT cancel_requested,status,progress_total FROM operations WHERE operation_id=?1 AND operation_kind='cli' AND owner_kind='app' AND json_extract(cursor_json,'$.action')='codex_windows_artifacts_v1'",[id.to_string()],|row|Ok((row.get(0)?,row.get(1)?,row.get(2)?))).optional()?;
            let Some((cancelled,status,total)) = state else { return Err(CommandError::not_found("CLI载荷操作不存在")); };
            if cancelled { return Err(CommandError::new(ErrorCode::Cancelled,"CLI载荷准备已取消")); }
            if status != "running" || received > total { return Err(CommandError::conflict("CLI载荷操作状态或进度无效")); }
            transaction.execute("UPDATE operations SET progress_current=MAX(progress_current,?2),phase=?3,cancellable=?4,updated_at=?5 WHERE operation_id=?1",params![id.to_string(),received,if publishing {"publishing"} else {"transferring"},!publishing,unix_millis()?])?;
            Ok(())
        })
    }
    pub(crate) fn finish_cli_artifacts(
        &self,
        id: Uuid,
        outcome: &Result<(), CommandError>,
    ) -> Result<(), CommandError> {
        let cancelled = self.transaction(|transaction| {
            let cancelled: bool = transaction.query_row("SELECT cancel_requested FROM operations WHERE operation_id=?1 AND operation_kind='cli' AND owner_kind='app' AND status IN ('running','cancel_requested') AND json_extract(cursor_json,'$.action')='codex_windows_artifacts_v1'",[id.to_string()],|row|row.get(0))?;
            let cancelled = cancelled || outcome.as_ref().err().is_some_and(|error| matches!(error.code,ErrorCode::Cancelled));
            let ready = outcome.is_ok() && !cancelled;
            let error_code = if cancelled {Some("cancelled".into())} else { outcome.as_ref().err().map(|error|serde_json::to_value(&error.code).ok().and_then(|value|value.as_str().map(str::to_owned)).unwrap_or_else(||"internal".into())) };
            transaction.execute("UPDATE operations SET status=?2,phase=?3,cancellable=0,recovery_state=?4,error_code=?5,cursor_json=json_set(cursor_json,'$.artifactsReady',json(?6)),progress_current=CASE WHEN ?6='true' THEN progress_total ELSE progress_current END,completed_at=?7,updated_at=?7 WHERE operation_id=?1",params![id.to_string(),if ready {"completed"} else if cancelled {"cancelled"} else {"recovery_required"},if ready {"completed"} else {"recovery_required"},if ready {"none"} else {"required"},error_code,if ready {"true"} else {"false"},unix_millis()?])?;
            Ok(cancelled)
        })?;
        if cancelled && outcome.is_ok() {
            return Err(CommandError::new(ErrorCode::Cancelled, "CLI载荷准备已取消"));
        }
        Ok(())
    }
    pub(crate) fn recover_cli_artifacts(&self) -> Result<usize, CommandError> {
        self.transaction(|transaction| Ok(transaction.execute("UPDATE operations SET status='recovery_required',phase='recovery_required',cancellable=0,recovery_state='required',error_code='upstream_unavailable',updated_at=?1 WHERE operation_kind='cli' AND owner_kind='app' AND status IN ('running','cancel_requested') AND json_extract(cursor_json,'$.action')='codex_windows_artifacts_v1'",[unix_millis()?])?))
    }
    pub(crate) fn resume_cli_artifacts(
        &self,
        id: Uuid,
    ) -> Result<CodexWindowsRelease, CommandError> {
        self.transaction(|transaction| {
            let cursor_json: String=transaction.query_row("SELECT cursor_json FROM operations WHERE operation_id=?1 AND operation_kind='cli' AND owner_kind='app' AND status='recovery_required' AND json_extract(cursor_json,'$.action')='codex_windows_artifacts_v1'",[id.to_string()],|row|row.get(0)).optional()?.ok_or_else(||CommandError::conflict("CLI载荷不处于待恢复状态"))?;
            if cursor_json.len()>16*1024 {return Err(CommandError::conflict("CLI载荷清单超过上限"));}
            let cursor:CliArtifactCursor=serde_json::from_str(&cursor_json).map_err(|_|CommandError::conflict("CLI载荷清单损坏"))?;
            cursor.release.validate()?;
            // 旧进度可能先于正文落盘，偏移必须由恢复时实际读取的文件重建。
            transaction.execute("UPDATE operations SET status='running',phase='transferring',progress_current=0,cancellable=1,cancel_requested=0,error_code=NULL,completed_at=NULL,updated_at=?2 WHERE operation_id=?1",params![id.to_string(),unix_millis()?])?;
            Ok(cursor.release)
        })
    }
}
