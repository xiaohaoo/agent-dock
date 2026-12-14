use super::{
    Database,
    remote_publication_repository::{PublicationRow, decode_journal, read_journal},
};
use crate::domain::{
    CommandError, ErrorCode, portable_preview::fingerprint, remote_index::LocalArchiveState,
    sync_archive::*, unix_millis,
};
use rusqlite::{Connection, OptionalExtension, params};
use uuid::Uuid;

impl Database {
    pub(crate) fn sync_archive_page(
        &self,
        cursor: Option<&ArchivePageCursor>,
        limit: u32,
    ) -> Result<SyncArchivePage, CommandError> {
        if !(1..=200).contains(&limit) {
            return Err(CommandError::invalid("归档每页数量必须在 1～200"));
        }
        if cursor.is_some_and(|cursor| {
            cursor.created_at < 0 || cursor.operation_id.get_version_num() != 4
        }) {
            return Err(CommandError::invalid("归档分页游标无效"));
        }
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let mut statement = connection.prepare("SELECT json_extract(cursor_json,'$.action') AS publication_action,operation_id,json_extract(cursor_json,'$.publication'),owner_id,json_extract(cursor_json,'$.targetId'),json_extract(cursor_json,'$.targetRevision'),remote_manifest_hash,json_extract(cursor_json,'$.requestHash'),created_at,revision,status,recovery_state,json_extract(cursor_json,'$.publication.archiveEtag'),json_extract(cursor_json,'$.remoteArchiveRemoved'),EXISTS(SELECT 1 FROM operations cleanup WHERE cleanup.operation_kind='sync' AND cleanup.owner_kind='app' AND json_extract(cleanup.cursor_json,'$.action')='sync_archive_cleanup' AND json_extract(cleanup.cursor_json,'$.request.publicationOperationId')=operations.operation_id AND cleanup.status NOT IN ('completed','failed','cancelled')),EXISTS(SELECT 1 FROM operations cleanup WHERE cleanup.operation_kind='sync' AND cleanup.owner_kind='app' AND json_extract(cleanup.cursor_json,'$.action')='sync_remote_archive_cleanup' AND json_extract(cleanup.cursor_json,'$.request.publicationOperationId')=operations.operation_id AND cleanup.status NOT IN ('completed','failed','cancelled')) FROM operations WHERE operation_kind='sync' AND owner_kind='sync' AND json_extract(cursor_json,'$.action') IN ('webdav_publish','s3_publish') AND (?1 IS NULL OR created_at<?1 OR (created_at=?1 AND operation_id<?2)) ORDER BY created_at DESC,operation_id DESC LIMIT ?3")?;
        let row_list = statement
            .query_map(
                params![
                    cursor.map(|cursor| cursor.created_at),
                    cursor.map(|cursor| cursor.operation_id.to_string()),
                    limit + 1
                ],
                |row| {
                    let publication: PublicationRow = (
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                        row.get(6)?,
                        row.get(7)?,
                        row.get(0)?,
                    );
                    Ok((
                        row.get::<_, String>(1)?,
                        publication,
                        row.get::<_, i64>(8)?,
                        row.get::<_, u64>(9)?,
                        row.get::<_, String>(10)?,
                        row.get::<_, String>(11)?,
                        row.get::<_, Option<String>>(12)?,
                        row.get::<_, Option<bool>>(13)?.unwrap_or(false),
                        row.get::<_, bool>(14)?,
                        row.get::<_, bool>(15)?,
                    ))
                },
            )?
            .collect::<Result<Vec<_>, _>>()?;
        let mut item_list = Vec::new();
        for (
            id,
            publication,
            created_at,
            revision,
            status,
            recovery,
            archive_etag,
            remote_archive_removed,
            pending_cleanup,
            pending_remote_cleanup,
        ) in row_list
        {
            let id =
                Uuid::parse_str(&id).map_err(|_| CommandError::conflict("归档操作 ID 无效"))?;
            let journal = decode_journal(publication, id)?;
            item_list.push(SyncArchiveEntry {
                publication_operation_id: id,
                sync_operation_id: None,
                target_id: journal.plan.target_id,
                revision,
                created_at,
                archive_sha256: journal.plan.next.archive_sha256,
                archive_size: journal.plan.next.archive_size,
                archive_etag: archive_etag.or_else(|| {
                    journal
                        .archive_etag
                        .as_ref()
                        .map(|etag| etag.as_str().to_owned())
                }),
                publication_stage: Some(journal.stage),
                local_archive_state: journal.local_archive_state,
                can_cleanup: journal.stage.is_terminal()
                    && matches!(status.as_str(), "completed" | "failed" | "cancelled")
                    && !matches!(recovery.as_str(), "pending" | "required")
                    && journal.local_archive_state != LocalArchiveState::Removed
                    && super::sync_execution_repository::require_parent_terminal_for_child(
                        &connection,
                        id,
                    )
                    .is_ok()
                    && !pending_cleanup
                    && !pending_remote_cleanup,
                can_remote_cleanup: journal.archive_etag.is_some()
                    && journal.stage.is_terminal()
                    && journal.stage != crate::domain::remote_index::PublicationStage::Completed
                    && matches!(status.as_str(), "completed" | "failed" | "cancelled")
                    && !matches!(recovery.as_str(), "pending" | "required")
                    && !journal.index_write_started
                    && !remote_archive_removed
                    && !pending_remote_cleanup
                    && !pending_cleanup
                    && super::sync_execution_repository::require_parent_terminal_for_child(
                        &connection,
                        id,
                    )
                    .is_ok(),
            });
        }
        // 两类来源分别按同一游标取有界候选，再统一排序，不能为未发布归档补造 journal。
        let mut statement = connection.prepare(
            "SELECT parent.operation_id,EXISTS(SELECT 1 FROM operations cleanup WHERE cleanup.operation_kind='sync' AND cleanup.owner_kind='app' AND json_extract(cleanup.cursor_json,'$.action')='sync_archive_cleanup' AND json_extract(cleanup.cursor_json,'$.request.publicationOperationId')=json_extract(parent.cursor_json,'$.plan.publicationPlan.operationId') AND cleanup.status NOT IN ('completed','failed','cancelled')) FROM operations parent WHERE parent.operation_kind='sync' AND parent.owner_kind='app' AND json_extract(parent.cursor_json,'$.action')='sync_bidirectional_execute' AND NOT EXISTS(SELECT 1 FROM operations publication WHERE publication.operation_id=json_extract(parent.cursor_json,'$.plan.publicationPlan.operationId')) AND (?1 IS NULL OR parent.created_at<?1 OR (parent.created_at=?1 AND json_extract(parent.cursor_json,'$.plan.publicationPlan.operationId')<?2)) ORDER BY parent.created_at DESC,json_extract(parent.cursor_json,'$.plan.publicationPlan.operationId') DESC LIMIT ?3",
        )?;
        let parent_list = statement
            .query_map(
                params![
                    cursor.map(|cursor| cursor.created_at),
                    cursor.map(|cursor| cursor.operation_id.to_string()),
                    limit + 1
                ],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, bool>(1)?)),
            )?
            .collect::<Result<Vec<_>, _>>()?;
        for (id, pending_cleanup) in parent_list {
            let id = Uuid::parse_str(&id).map_err(|_| CommandError::conflict("归档父身份无效"))?;
            let mut entry =
                super::sync_execution_repository::unpublished_archive_entry(&connection, id)?;
            entry.can_cleanup &= !pending_cleanup;
            item_list.push(entry);
        }
        item_list.sort_by(|left, right| {
            right.created_at.cmp(&left.created_at).then_with(|| {
                right
                    .publication_operation_id
                    .cmp(&left.publication_operation_id)
            })
        });
        let has_more = item_list.len() > limit as usize;
        item_list.truncate(limit as usize);
        let next_cursor = if has_more {
            item_list
                .last()
                .map(|entry| {
                    serde_json::to_string(&ArchivePageCursor {
                        created_at: entry.created_at,
                        operation_id: entry.publication_operation_id,
                    })
                    .map_err(|_| CommandError::internal("归档游标编码失败"))
                })
                .transpose()?
        } else {
            None
        };
        Ok(SyncArchivePage {
            item_list,
            next_cursor,
        })
    }

    /// 首次登记返回 true；同一授权重放只查询历史，不能再次执行删除。
    pub(crate) fn archive_cleanup_begin(
        &self,
        request: &ArchiveCleanupRequest,
    ) -> Result<bool, CommandError> {
        request.validate()?;
        self.transaction(|transaction| {
            let exists:bool=transaction.query_row("SELECT EXISTS(SELECT 1 FROM operations WHERE operation_id=?1)",[request.operation_id.to_string()],|row|row.get(0))?;
            if exists {
                let original=read_cleanup(transaction,request.operation_id).map_err(|_|CommandError::new(ErrorCode::OperationIdConflict,"清理操作 ID 已被占用"))?;
                if original.request_sha256!=fingerprint(request)? {return Err(CommandError::new(ErrorCode::OperationIdConflict,"原清理授权不同"));}
                return Ok(false);
            }
            verify_source(transaction,request)?;
            let pending:bool=transaction.query_row("SELECT EXISTS(SELECT 1 FROM operations WHERE operation_kind='sync' AND owner_kind='app' AND json_extract(cursor_json,'$.action') IN ('sync_archive_cleanup','sync_remote_archive_cleanup') AND json_extract(cursor_json,'$.request.publicationOperationId')=?1 AND status NOT IN ('completed','failed','cancelled'))",[request.publication_operation_id.to_string()],|row|row.get(0))?;
            if pending {return Err(CommandError::new(ErrorCode::OperationInProgress,"该归档已有待完成清理，请恢复原操作"));}
            let cursor=ArchiveCleanupCursor {action:"sync_archive_cleanup".into(),request:request.clone(),request_sha256:fingerprint(request)?,deletion_started:false,outcome:None,error_code:None};
            let now=unix_millis()?;
            transaction.execute("INSERT INTO operations(operation_id,operation_kind,owner_kind,phase,status,progress_current,progress_total,cancellable,cursor_json,created_at,updated_at) VALUES(?1,'sync','app','preparing','running',0,1,1,?2,?3,?3)",params![request.operation_id.to_string(),serde_json::to_string(&cursor).map_err(|_|CommandError::internal("清理授权编码失败"))?,now])?;
            Ok(true)
        })
    }

    pub(crate) fn archive_cleanup_cursor(
        &self,
        id: Uuid,
    ) -> Result<ArchiveCleanupCursor, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        read_cleanup(&connection, id)
    }

    pub(crate) fn archive_cleanup_view(
        &self,
        id: Uuid,
    ) -> Result<ArchiveCleanupView, CommandError> {
        let cursor = self.archive_cleanup_cursor(id)?;
        Ok(ArchiveCleanupView {
            request: cursor.request,
            status: self.operation_status(id)?,
            outcome: cursor.outcome,
        })
    }

    pub(crate) fn archive_cleanup_pending(&self) -> Result<Vec<ArchiveCleanupView>, CommandError> {
        let id_list = {
            let connection = self
                .connection
                .lock()
                .map_err(|_| CommandError::internal("数据库锁不可用"))?;
            let mut statement=connection.prepare("SELECT operation_id FROM operations WHERE operation_kind='sync' AND owner_kind='app' AND json_extract(cursor_json,'$.action')='sync_archive_cleanup' AND status NOT IN ('completed','failed','cancelled') ORDER BY created_at LIMIT 65")?;
            statement
                .query_map([], |row| row.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?
        };
        if id_list.len() > 64 {
            return Err(CommandError::new(
                ErrorCode::BodyTooLarge,
                "清理待完成记录超过单页上限，请按 ID 查询",
            ));
        }
        id_list
            .iter()
            .map(|id| {
                self.archive_cleanup_view(
                    Uuid::parse_str(id).map_err(|_| CommandError::conflict("清理操作 ID 无效"))?,
                )
            })
            .collect()
    }

    pub(crate) fn archive_cleanup_resume(
        &self,
        id: Uuid,
    ) -> Result<ArchiveCleanupRequest, CommandError> {
        self.transaction(|transaction|{
            let cursor=read_cleanup(transaction,id)?;
            verify_source(transaction,&cursor.request)?;
            let changed=transaction.execute("UPDATE operations SET status='running',phase='cleaning',cancellable=0,error_code=NULL,updated_at=?2 WHERE operation_id=?1 AND status='recovery_required' AND json_extract(cursor_json,'$.deletionStarted')=1",params![id.to_string(),unix_millis()?])?;
            if changed!=1 {return Err(CommandError::new(ErrorCode::OperationInProgress,"清理不是待恢复状态，请查询原状态"));}
            Ok(cursor.request)
        })
    }

    pub(crate) fn archive_cleanup_start_deletion(&self, id: Uuid) -> Result<(), CommandError> {
        self.transaction(|transaction|{
            let cursor=read_cleanup(transaction,id)?;
            verify_source(transaction,&cursor.request)?;
            let cancelled:bool=transaction.query_row("SELECT cancel_requested FROM operations WHERE operation_id=?1",[id.to_string()],|row|row.get(0))?;
            if cancelled {return Err(CommandError::new(ErrorCode::Cancelled,"归档清理已在删除前取消"));}
            let changed=transaction.execute("UPDATE operations SET phase='cleaning',cancellable=0,recovery_state='pending',cursor_json=json_set(cursor_json,'$.deletionStarted',json('true')),updated_at=?2 WHERE operation_id=?1 AND status='running'",params![id.to_string(),unix_millis()?])?;
            if changed!=1 {return Err(CommandError::conflict("清理执行状态已变化"));} Ok(())
        })
    }

    pub(crate) fn archive_cleanup_finish(
        &self,
        id: Uuid,
        outcome: ArchiveCleanupOutcome,
    ) -> Result<ArchiveCleanupView, CommandError> {
        self.transaction(|transaction|{
            let cursor=read_cleanup(transaction,id)?;
            verify_source(transaction,&cursor.request)?;
            let now=unix_millis()?;
            let changed=transaction.execute("UPDATE operations SET status='completed',phase='completed',cancellable=0,recovery_state='completed',progress_current=1,error_code=NULL,cursor_json=json_set(cursor_json,'$.outcome',?2,'$.errorCode',NULL),updated_at=?3,completed_at=?3 WHERE operation_id=?1 AND status='running' AND json_extract(cursor_json,'$.deletionStarted')=1",params![id.to_string(),serde_json::to_value(&outcome).map_err(|_|CommandError::internal("清理结果编码失败"))?.as_str(),now])?;
            if changed!=1 {return Err(CommandError::conflict("清理结果不能提交"));}
            if let Some(parent) = cursor.request.sync_operation_id {
                transaction.execute("UPDATE operations SET revision=revision+1,updated_at=?2,cursor_json=json_set(cursor_json,'$.archiveRemoved',json('true')) WHERE operation_id=?1",params![parent.to_string(),now])?;
            } else {
                transaction.execute("UPDATE operations SET revision=revision+1,updated_at=?2,cursor_json=json_set(cursor_json,'$.publication.localArchiveState','removed') WHERE operation_id=?1",params![cursor.request.publication_operation_id.to_string(),now])?;
            }
            Ok(())
        })?;
        self.archive_cleanup_view(id)
    }

    pub(crate) fn archive_cleanup_failed(
        &self,
        id: Uuid,
        error: &CommandError,
    ) -> Result<(), CommandError> {
        self.transaction(|transaction|{
            let cursor=read_cleanup(transaction,id)?;
            let code=serde_json::to_value(&error.code).map_err(|_|CommandError::internal("清理错误编码失败"))?;
            transaction.execute("UPDATE operations SET status=CASE WHEN json_extract(cursor_json,'$.deletionStarted')=1 THEN 'recovery_required' WHEN cancel_requested=1 THEN 'cancelled' ELSE 'failed' END,phase=CASE WHEN json_extract(cursor_json,'$.deletionStarted')=1 THEN 'recovery_required' ELSE 'failed' END,cancellable=0,recovery_state=CASE WHEN json_extract(cursor_json,'$.deletionStarted')=1 THEN 'required' ELSE 'none' END,error_code=CASE WHEN cancel_requested=1 AND json_extract(cursor_json,'$.deletionStarted')=0 THEN 'cancelled' ELSE ?2 END,cursor_json=json_set(cursor_json,'$.errorCode',?2),updated_at=?3,completed_at=CASE WHEN json_extract(cursor_json,'$.deletionStarted')=0 THEN ?3 ELSE NULL END WHERE operation_id=?1 AND status IN ('running','cancel_requested')",params![cursor.request.operation_id.to_string(),code.as_str(),unix_millis()?])?; Ok(())
        })
    }

    pub(crate) fn recover_archive_cleanups(&self) -> Result<usize, CommandError> {
        self.transaction(|transaction|Ok(transaction.execute("UPDATE operations SET status=CASE WHEN json_extract(cursor_json,'$.deletionStarted')=1 THEN 'recovery_required' WHEN cancel_requested=1 THEN 'cancelled' ELSE 'failed' END,phase=CASE WHEN json_extract(cursor_json,'$.deletionStarted')=1 THEN 'recovery_required' ELSE 'failed' END,cancellable=0,recovery_state=CASE WHEN json_extract(cursor_json,'$.deletionStarted')=1 THEN 'required' ELSE 'none' END,error_code='runtime_unconfirmed',updated_at=?1 WHERE operation_kind='sync' AND owner_kind='app' AND json_extract(cursor_json,'$.action')='sync_archive_cleanup' AND status IN ('accepted','running','cancel_requested')",[unix_millis()?])?))
    }
}

fn read_cleanup(connection: &Connection, id: Uuid) -> Result<ArchiveCleanupCursor, CommandError> {
    let json:Option<String>=connection.query_row("SELECT cursor_json FROM operations WHERE operation_id=?1 AND operation_kind='sync' AND owner_kind='app' AND owner_id IS NULL AND json_extract(cursor_json,'$.action')='sync_archive_cleanup'",[id.to_string()],|row|row.get(0)).optional()?;
    let json = json.ok_or_else(|| CommandError::not_found("归档清理操作不存在"))?;
    if json.len() > 16 * 1024 {
        return Err(CommandError::conflict("清理记录超过大小上限"));
    }
    let cursor: ArchiveCleanupCursor =
        serde_json::from_str(&json).map_err(|_| CommandError::conflict("清理记录无法读取"))?;
    cursor.request.validate()?;
    if cursor.action != "sync_archive_cleanup"
        || cursor.request.operation_id != id
        || cursor.request_sha256 != fingerprint(&cursor.request)?
    {
        return Err(CommandError::conflict("清理记录身份或摘要不匹配"));
    }
    Ok(cursor)
}

fn verify_source(
    connection: &Connection,
    request: &ArchiveCleanupRequest,
) -> Result<(), CommandError> {
    if let Some(parent) = request.sync_operation_id {
        let entry =
            super::sync_execution_repository::unpublished_archive_entry(connection, parent)?;
        if !entry.can_cleanup
            || entry.publication_operation_id != request.publication_operation_id
            || entry.revision != request.expected_revision
            || entry.archive_sha256 != request.archive_sha256
            || entry.archive_size != request.archive_size
        {
            return Err(CommandError::conflict(
                "双向归档来源有恢复依赖、身份或版本变化，请重新加载",
            ));
        }
        return Ok(());
    }
    super::sync_execution_repository::require_parent_terminal_for_child(
        connection,
        request.publication_operation_id,
    )?;
    let journal = read_journal(connection, request.publication_operation_id)?;
    let (revision, status, recovery): (u64, String, String) = connection.query_row(
        "SELECT revision,status,recovery_state FROM operations WHERE operation_id=?1",
        [request.publication_operation_id.to_string()],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    if revision != request.expected_revision
        || !journal.stage.is_terminal()
        || !matches!(status.as_str(), "completed" | "failed" | "cancelled")
        || matches!(recovery.as_str(), "required" | "pending")
        || journal.local_archive_state == LocalArchiveState::Removed
        || journal.plan.next.archive_sha256 != request.archive_sha256
        || journal.plan.next.archive_size != request.archive_size
    {
        return Err(CommandError::conflict(
            "原归档有恢复依赖、版本变化或已清理，请重新加载",
        ));
    }
    Ok(())
}
