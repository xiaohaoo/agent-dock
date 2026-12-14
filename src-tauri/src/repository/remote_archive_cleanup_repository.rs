use super::{Database, remote_publication_repository::read_journal};
use crate::domain::{
    CommandError, ErrorCode, portable_preview::fingerprint, remote_archive_cleanup::*,
    remote_index::PublicationStage, unix_millis,
};
use rusqlite::{Connection, OptionalExtension, params};
use uuid::Uuid;

impl Database {
    pub(crate) fn remote_archive_cleanup_begin(
        &self,
        request: &RemoteArchiveCleanupRequest,
    ) -> Result<bool, CommandError> {
        request.validate()?;
        self.transaction(|transaction| {
            let exists: bool = transaction.query_row(
                "SELECT EXISTS(SELECT 1 FROM operations WHERE operation_id=?1)",
                [request.operation_id.to_string()],
                |row| row.get(0),
            )?;
            if exists {
                let original = read_remote_cleanup(transaction, request.operation_id)
                    .map_err(|_| {
                        CommandError::new(
                            ErrorCode::OperationIdConflict,
                            "远端清理操作 ID 已被占用",
                        )
                    })?;
                if original.request_sha256 != fingerprint(request)? {
                    return Err(CommandError::new(
                        ErrorCode::OperationIdConflict,
                        "原远端清理授权不同",
                    ));
                }
                return Ok(false);
            }
            verify_source(transaction, request)?;
            super::sync_target_repository::ensure_idle(
                transaction,
                read_journal(transaction, request.publication_operation_id)?
                    .plan
                    .target_id,
            )?;
            let pending: bool = transaction.query_row(
                "SELECT EXISTS(SELECT 1 FROM operations WHERE operation_kind='sync' AND owner_kind='app' AND json_extract(cursor_json,'$.action') IN ('sync_archive_cleanup','sync_remote_archive_cleanup') AND json_extract(cursor_json,'$.request.publicationOperationId')=?1 AND status NOT IN ('completed','failed','cancelled'))",
                [request.publication_operation_id.to_string()],
                |row| row.get(0),
            )?;
            if pending {
                return Err(CommandError::new(
                    ErrorCode::OperationInProgress,
                    "该远端归档已有待完成清理，请恢复原操作",
                ));
            }
            let cursor = RemoteArchiveCleanupCursor {
                action: "sync_remote_archive_cleanup".into(),
                request: request.clone(),
                request_sha256: fingerprint(request)?,
                deletion_started: false,
                outcome: None,
                error_code: None,
            };
            let now = unix_millis()?;
            transaction.execute(
                "INSERT INTO operations(operation_id,operation_kind,owner_kind,phase,status,progress_current,progress_total,cancellable,cursor_json,cleanup_status,created_at,updated_at) VALUES(?1,'sync','app','preparing','running',0,2,1,?2,'pending',?3,?3)",
                params![
                    request.operation_id.to_string(),
                    serde_json::to_string(&cursor)
                        .map_err(|_| CommandError::internal("远端清理授权编码失败"))?,
                    now
                ],
            )?;
            Ok(true)
        })
    }

    pub(crate) fn remote_archive_cleanup_cursor(
        &self,
        id: Uuid,
    ) -> Result<RemoteArchiveCleanupCursor, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        read_remote_cleanup(&connection, id)
    }

    pub(crate) fn remote_archive_cleanup_view(
        &self,
        id: Uuid,
    ) -> Result<RemoteArchiveCleanupView, CommandError> {
        let cursor = self.remote_archive_cleanup_cursor(id)?;
        Ok(RemoteArchiveCleanupView {
            request: cursor.request,
            status: self.operation_status(id)?,
            outcome: cursor.outcome,
        })
    }

    pub(crate) fn remote_archive_cleanup_pending(
        &self,
    ) -> Result<Vec<RemoteArchiveCleanupView>, CommandError> {
        let id_list = {
            let connection = self
                .connection
                .lock()
                .map_err(|_| CommandError::internal("数据库锁不可用"))?;
            let mut statement = connection.prepare(
                "SELECT operation_id FROM operations WHERE operation_kind='sync' AND owner_kind='app' AND json_extract(cursor_json,'$.action')='sync_remote_archive_cleanup' AND status NOT IN ('completed','failed','cancelled') ORDER BY created_at LIMIT 65",
            )?;
            statement
                .query_map([], |row| row.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?
        };
        if id_list.len() > 64 {
            return Err(CommandError::new(
                ErrorCode::BodyTooLarge,
                "远端清理待完成记录超过单页上限，请按 ID 查询",
            ));
        }
        id_list
            .iter()
            .map(|id| {
                self.remote_archive_cleanup_view(
                    Uuid::parse_str(id)
                        .map_err(|_| CommandError::conflict("远端清理操作 ID 无效"))?,
                )
            })
            .collect()
    }

    pub(crate) fn remote_archive_cleanup_resume(
        &self,
        id: Uuid,
    ) -> Result<RemoteArchiveCleanupRequest, CommandError> {
        self.transaction(|transaction| {
            let cursor = read_remote_cleanup(transaction, id)?;
            verify_source(transaction, &cursor.request)?;
            let changed = transaction.execute(
                "UPDATE operations SET status='running',phase='cleaning',cancellable=0,error_code=NULL,updated_at=?2 WHERE operation_id=?1 AND status='recovery_required' AND json_extract(cursor_json,'$.deletionStarted')=1",
                params![id.to_string(), unix_millis()?],
            )?;
            if changed != 1 {
                return Err(CommandError::new(
                    ErrorCode::OperationInProgress,
                    "远端清理不是待恢复状态，请查询原状态",
                ));
            }
            Ok(cursor.request)
        })
    }

    pub(crate) fn remote_archive_cleanup_start_deletion(
        &self,
        id: Uuid,
    ) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            let cursor = read_remote_cleanup(transaction, id)?;
            verify_source(transaction, &cursor.request)?;
            let cancelled: bool = transaction.query_row(
                "SELECT cancel_requested FROM operations WHERE operation_id=?1",
                [id.to_string()],
                |row| row.get(0),
            )?;
            if cancelled {
                return Err(CommandError::new(
                    ErrorCode::Cancelled,
                    "远端归档清理已在删除前取消",
                ));
            }
            let changed = transaction.execute(
                "UPDATE operations SET phase='cleaning',cancellable=0,recovery_state='pending',progress_current=1,cursor_json=json_set(cursor_json,'$.deletionStarted',json('true')),updated_at=?2 WHERE operation_id=?1 AND status='running'",
                params![id.to_string(), unix_millis()?],
            )?;
            if changed != 1 {
                return Err(CommandError::conflict("远端清理执行状态已变化"));
            }
            Ok(())
        })
    }

    pub(crate) fn remote_archive_cleanup_finish(
        &self,
        id: Uuid,
        outcome: RemoteArchiveCleanupOutcome,
    ) -> Result<RemoteArchiveCleanupView, CommandError> {
        self.transaction(|transaction| {
            let cursor = read_remote_cleanup(transaction, id)?;
            verify_source(transaction, &cursor.request)?;
            let now = unix_millis()?;
            let changed = transaction.execute(
                "UPDATE operations SET status='completed',phase='completed',cancellable=0,recovery_state='completed',progress_current=2,error_code=NULL,cursor_json=json_set(cursor_json,'$.outcome',?2,'$.errorCode',NULL),updated_at=?3,completed_at=?3 WHERE operation_id=?1 AND status='running' AND json_extract(cursor_json,'$.deletionStarted')=1",
                params![
                    id.to_string(),
                    serde_json::to_value(&outcome)
                        .map_err(|_| CommandError::internal("远端清理结果编码失败"))?
                        .as_str(),
                    now
                ],
            )?;
            if changed != 1 {
                return Err(CommandError::conflict("远端清理结果不能提交"));
            }
            transaction.execute(
                "UPDATE operations SET cleanup_status='completed',revision=revision+1,updated_at=?2,cursor_json=json_set(cursor_json,'$.remoteArchiveRemoved',json('true')) WHERE operation_id=?1",
                params![cursor.request.publication_operation_id.to_string(), now],
            )?;
            Ok(())
        })?;
        self.remote_archive_cleanup_view(id)
    }

    pub(crate) fn remote_archive_cleanup_failed(
        &self,
        id: Uuid,
        error: &CommandError,
    ) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            let cursor = read_remote_cleanup(transaction, id)?;
            let code = serde_json::to_value(&error.code)
                .map_err(|_| CommandError::internal("远端清理错误编码失败"))?;
            transaction.execute(
                "UPDATE operations SET status=CASE WHEN json_extract(cursor_json,'$.deletionStarted')=1 THEN 'recovery_required' WHEN cancel_requested=1 THEN 'cancelled' ELSE 'failed' END,phase=CASE WHEN json_extract(cursor_json,'$.deletionStarted')=1 THEN 'recovery_required' ELSE 'failed' END,cancellable=0,recovery_state=CASE WHEN json_extract(cursor_json,'$.deletionStarted')=1 THEN 'required' ELSE 'none' END,error_code=CASE WHEN cancel_requested=1 AND json_extract(cursor_json,'$.deletionStarted')=0 THEN 'cancelled' ELSE ?2 END,cursor_json=json_set(cursor_json,'$.errorCode',?2),updated_at=?3,completed_at=CASE WHEN json_extract(cursor_json,'$.deletionStarted')=0 THEN ?3 ELSE NULL END WHERE operation_id=?1 AND status IN ('running','cancel_requested')",
                params![cursor.request.operation_id.to_string(), code.as_str(), unix_millis()?],
            )?;
            Ok(())
        })
    }

    pub(crate) fn recover_remote_archive_cleanups(&self) -> Result<usize, CommandError> {
        self.transaction(|transaction| {
            Ok(transaction.execute(
                "UPDATE operations SET status=CASE WHEN json_extract(cursor_json,'$.deletionStarted')=1 THEN 'recovery_required' WHEN cancel_requested=1 THEN 'cancelled' ELSE 'failed' END,phase=CASE WHEN json_extract(cursor_json,'$.deletionStarted')=1 THEN 'recovery_required' ELSE 'failed' END,cancellable=0,recovery_state=CASE WHEN json_extract(cursor_json,'$.deletionStarted')=1 THEN 'required' ELSE 'none' END,error_code='runtime_unconfirmed',updated_at=?1 WHERE operation_kind='sync' AND owner_kind='app' AND json_extract(cursor_json,'$.action')='sync_remote_archive_cleanup' AND status IN ('accepted','running','cancel_requested')",
                [unix_millis()?],
            )?)
        })
    }
}

fn read_remote_cleanup(
    connection: &Connection,
    id: Uuid,
) -> Result<RemoteArchiveCleanupCursor, CommandError> {
    let json: Option<String> = connection
        .query_row(
            "SELECT cursor_json FROM operations WHERE operation_id=?1 AND operation_kind='sync' AND owner_kind='app' AND owner_id IS NULL AND json_extract(cursor_json,'$.action')='sync_remote_archive_cleanup'",
            [id.to_string()],
            |row| row.get(0),
        )
        .optional()?;
    let json = json.ok_or_else(|| CommandError::not_found("远端归档清理操作不存在"))?;
    if json.len() > 16 * 1024 {
        return Err(CommandError::conflict("远端清理记录超过大小上限"));
    }
    let cursor: RemoteArchiveCleanupCursor =
        serde_json::from_str(&json).map_err(|_| CommandError::conflict("远端清理记录无法读取"))?;
    cursor.request.validate()?;
    if cursor.action != "sync_remote_archive_cleanup"
        || cursor.request.operation_id != id
        || cursor.request_sha256 != fingerprint(&cursor.request)?
    {
        return Err(CommandError::conflict("远端清理记录身份或摘要不匹配"));
    }
    Ok(cursor)
}

fn verify_source(
    connection: &Connection,
    request: &RemoteArchiveCleanupRequest,
) -> Result<(), CommandError> {
    super::sync_execution_repository::require_parent_terminal_for_child(
        connection,
        request.publication_operation_id,
    )?;
    let journal = read_journal(connection, request.publication_operation_id)?;
    let (revision, status, recovery, removed): (u64, String, String, bool) = connection.query_row(
        "SELECT revision,status,recovery_state,COALESCE(json_extract(cursor_json,'$.remoteArchiveRemoved'),0) FROM operations WHERE operation_id=?1",
        [request.publication_operation_id.to_string()],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    )?;
    let (_, target_revision) =
        super::sync_target_repository::read_record(connection, journal.plan.target_id)?
            .ok_or_else(|| CommandError::not_found("远端清理同步目标不存在"))?;
    if target_revision != journal.plan.target_revision
        || removed
        || revision != request.expected_revision
        || !journal.stage.is_terminal()
        || journal.stage == PublicationStage::Completed
        || !matches!(status.as_str(), "completed" | "failed" | "cancelled")
        || matches!(recovery.as_str(), "required" | "pending")
        || journal.index_write_started
        || journal.archive_etag.as_ref() != Some(&request.expected_archive_etag)
        || journal.plan.next.archive_sha256 != request.archive_sha256
        || journal.plan.next.archive_size != request.archive_size
    {
        return Err(CommandError::conflict(
            "远端归档仍被索引引用、结果待恢复或版本/哈希/ETag 已变化，请重新核验",
        ));
    }
    Ok(())
}
