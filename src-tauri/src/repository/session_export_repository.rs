use super::Database;
use crate::domain::{CommandError, ErrorCode, session::SessionExportTaskRequest, unix_millis};
use rusqlite::{OptionalExtension, params};
use uuid::Uuid;

impl Database {
    pub(crate) fn check_session_export_cancel(
        &self,
        request: &SessionExportTaskRequest,
    ) -> Result<(), CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let (status, cancel_requested): (String, bool) = connection.query_row(
            "SELECT status,cancel_requested FROM operations WHERE operation_id=?1 AND owner_id=?2 AND operation_kind='sync' AND owner_kind='session' AND json_extract(cursor_json,'$.action')='session_markdown_export'",
            params![request.operation_id.to_string(), request.session_id.to_string()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        ).optional()?.ok_or_else(|| CommandError::conflict("导出操作不存在或会话归属不符"))?;
        if cancel_requested || matches!(status.as_str(), "cancel_requested" | "cancelled") {
            return Err(CommandError::new(ErrorCode::Cancelled, "导出已请求取消"));
        }
        if status != "running" {
            return Err(CommandError::conflict("导出操作已结束或状态已变化"));
        }
        Ok(())
    }

    pub(crate) fn begin_session_export(
        &self,
        request: &SessionExportTaskRequest,
    ) -> Result<(), CommandError> {
        if request.operation_id.get_version_num() != 4 || request.session_id.is_nil() {
            return Err(CommandError::invalid(
                "导出操作须使用UUID v4，会话ID不能为空",
            ));
        }
        self.transaction(|transaction| {
            let exists: bool = transaction.query_row("SELECT EXISTS(SELECT 1 FROM operations WHERE operation_id=?1)", [request.operation_id.to_string()], |row| row.get(0))?;
            if exists { return Err(CommandError::new(ErrorCode::OperationIdConflict,"导出操作ID已存在，请核对原状态并使用新ID重试")); }
            let now = unix_millis()?;
            transaction.execute("INSERT INTO operations(operation_id,operation_kind,owner_kind,owner_id,phase,status,cancellable,cursor_json,created_at,updated_at) VALUES(?1,'sync','session',?2,'preparing','running',1,'{\"action\":\"session_markdown_export\"}',?3,?3)", params![request.operation_id.to_string(),request.session_id.to_string(),now])?;
            Ok(())
        })
    }

    pub(crate) fn session_export_progress(
        &self,
        operation_id: Uuid,
        current: u64,
        total: Option<u64>,
    ) -> Result<(), CommandError> {
        let current = i64::try_from(current).map_err(|_| CommandError::invalid("导出进度超限"))?;
        let total = total
            .map(i64::try_from)
            .transpose()
            .map_err(|_| CommandError::invalid("导出进度超限"))?;
        self.transaction(|transaction| {
            let changed = transaction.execute("UPDATE operations SET progress_current=?2,progress_total=?3,phase='running',revision=revision+1,updated_at=?4 WHERE operation_id=?1 AND operation_kind='sync' AND owner_kind='session' AND json_extract(cursor_json,'$.action')='session_markdown_export' AND status='running' AND cancel_requested=0 AND ?2>=progress_current AND (?3 IS NULL OR ?2<?3) AND (progress_total IS NULL OR progress_total=?3)",params![operation_id.to_string(),current,total,unix_millis()?])?;
            if changed != 1 { return Err(CommandError::new(ErrorCode::Cancelled,"导出已请求取消或状态已变化")); }
            Ok(())
        })
    }

    pub(crate) fn finish_session_export(
        &self,
        operation_id: Uuid,
        error: Option<&CommandError>,
    ) -> Result<(), CommandError> {
        let cancelled = self.transaction(|transaction| {
            let cancel_requested: bool = transaction.query_row("SELECT cancel_requested FROM operations WHERE operation_id=?1 AND operation_kind='sync' AND owner_kind='session' AND json_extract(cursor_json,'$.action')='session_markdown_export' AND status IN ('running','cancel_requested')", [operation_id.to_string()], |row| row.get(0)).optional()?.ok_or_else(|| CommandError::conflict("导出操作不存在或已结束"))?;
            let error_code = if cancel_requested {Some(ErrorCode::Cancelled)} else {error.map(|error|error.code.clone())};
            let status = match error_code {None=>"completed",Some(ErrorCode::Cancelled)=>"cancelled",_=>"failed"};
            let code = error_code.map(serde_json::to_value).transpose().map_err(|_|CommandError::internal("导出错误编码失败"))?;
            let now = unix_millis()?;
            transaction.execute("UPDATE operations SET status=?2,phase=CASE WHEN ?2='failed' THEN 'failed' ELSE 'completed' END,cancellable=0,error_code=?3,progress_current=CASE WHEN ?2='completed' THEN COALESCE(progress_total,progress_current) ELSE progress_current END,revision=revision+1,updated_at=?4,completed_at=?4 WHERE operation_id=?1", params![operation_id.to_string(),status,code.as_ref().and_then(serde_json::Value::as_str),now])?;
            Ok(cancel_requested)
        })?;
        if cancelled {
            return Err(CommandError::new(
                ErrorCode::Cancelled,
                "导出已取消，未生成下载",
            ));
        }
        Ok(())
    }

    pub(crate) fn recover_session_exports(&self) -> Result<usize, CommandError> {
        self.transaction(|transaction| Ok(transaction.execute("UPDATE operations SET status=CASE WHEN cancel_requested=1 THEN 'cancelled' ELSE 'failed' END,phase='failed',cancellable=0,error_code=CASE WHEN cancel_requested=1 THEN 'cancelled' ELSE 'runtime_unconfirmed' END,revision=revision+1,updated_at=?1,completed_at=?1 WHERE operation_kind='sync' AND owner_kind='session' AND json_extract(cursor_json,'$.action')='session_markdown_export' AND status IN ('running','cancel_requested')",[unix_millis()?])?))
    }
}
