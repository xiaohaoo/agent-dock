use super::{
    Database,
    sync_target_repository::{ensure_idle_for_operation, read_record},
};
use crate::domain::{
    CommandError, ErrorCode, remote_index::*, snapshot_read::SnapshotReadKind, unix_millis,
};
use rusqlite::{Connection, OptionalExtension, params};
use uuid::Uuid;

/// 执行租约只在本进程的一次调用中有效；启动恢复后必须重新领取。
#[derive(Clone)]
pub(crate) struct PublicationLease {
    pub journal: PublicationJournal,
    execution_id: Uuid,
}

pub(super) type PublicationRow = (String, String, String, u64, String, String, String);

pub(super) fn read_journal(
    connection: &Connection,
    operation_id: Uuid,
) -> Result<PublicationJournal, CommandError> {
    let row: Option<PublicationRow> = connection.query_row(
        "SELECT json_extract(cursor_json,'$.publication'),owner_id,json_extract(cursor_json,'$.targetId'),json_extract(cursor_json,'$.targetRevision'),remote_manifest_hash,json_extract(cursor_json,'$.requestHash'),json_extract(cursor_json,'$.action') FROM operations WHERE operation_id=?1 AND operation_kind='sync' AND owner_kind='sync' AND json_extract(cursor_json,'$.action') IN ('webdav_publish','s3_publish')",
        [operation_id.to_string()], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?,row.get(4)?,row.get(5)?,row.get(6)?))).optional()?;
    decode_journal(
        row.ok_or_else(|| CommandError::not_found("远端发布记录不存在"))?,
        operation_id,
    )
}

pub(super) fn decode_journal(
    row: PublicationRow,
    operation_id: Uuid,
) -> Result<PublicationJournal, CommandError> {
    let (json, owner_id, target_id, target_revision, manifest_hash, request_hash, action) = row;
    if !matches!(action.as_str(), "webdav_publish" | "s3_publish") {
        return Err(CommandError::conflict("发布协议无效"));
    }
    if json.len() > 32 * 1024 {
        return Err(CommandError::conflict("远端发布记录超过大小上限"));
    }
    let journal: PublicationJournal =
        serde_json::from_str(&json).map_err(|_| CommandError::internal("远端发布记录格式无效"))?;
    journal.validate()?;
    let hash = Database::credential_request_hash(
        &serde_json::json!({"action":action,"plan":journal.plan}),
    )?;
    if journal.plan.operation_id != operation_id
        || owner_id != journal.plan.target_id.to_string()
        || target_id != owner_id
        || target_revision != journal.plan.target_revision
        || manifest_hash != journal.plan.next.manifest_sha256
        || request_hash != hash
    {
        return Err(CommandError::internal("远端发布记录身份不一致"));
    }
    Ok(journal)
}

impl Database {
    pub(crate) fn prepare_remote_publication(
        &self,
        plan: &RemotePublicationPlan,
    ) -> Result<PublicationJournal, CommandError> {
        plan.validate()?;
        self.transaction(|transaction| {
            let exists: bool = transaction.query_row("SELECT EXISTS(SELECT 1 FROM operations WHERE operation_id=?1)", [plan.operation_id.to_string()], |row| row.get(0))?;
            if exists {
                let journal = read_journal(transaction, plan.operation_id).map_err(|_|CommandError::new(ErrorCode::OperationIdConflict,"远端发布操作 ID 已被其他请求使用"))?;
                if journal.plan != *plan { return Err(CommandError::new(ErrorCode::OperationIdConflict,"远端发布操作参数与原计划不同")); }
                return Ok(journal);
            }
            ensure_idle_for_operation(transaction,plan.target_id,plan.operation_id)?;
            let (record,revision) = read_record(transaction,plan.target_id)?.ok_or_else(||CommandError::not_found("同步目标不存在"))?;
            if revision != plan.target_revision { return Err(CommandError::conflict("同步目标已变化，请重新预览")); }
            let (journal,mut cursor) = new_publication_cursor(plan, SnapshotReadKind::from_config(&record.config))?;
            if let Some(parent) = super::sync_execution_repository::parent_for_child(transaction, plan.target_id, plan.operation_id)? {
                cursor["syncExecutionId"] = serde_json::json!(parent);
            }
            let now = unix_millis()?;
            transaction.execute("INSERT INTO operations(operation_id,operation_kind,owner_kind,owner_id,phase,status,progress_current,progress_total,cancellable,remote_manifest_hash,cursor_json,created_at,updated_at) VALUES(?1,'sync','sync',?2,'preparing','accepted',0,3,1,?3,?4,?5,?5)",params![plan.operation_id.to_string(),plan.target_id.to_string(),plan.next.manifest_sha256,cursor.to_string(),now])?;
            Ok(journal)
        })
    }

    pub(crate) fn remote_publication_journal(
        &self,
        operation_id: Uuid,
    ) -> Result<PublicationJournal, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        read_journal(&connection, operation_id)
    }

    pub(crate) fn claim_remote_publication(
        &self,
        operation_id: Uuid,
    ) -> Result<PublicationLease, CommandError> {
        self.transaction(|transaction| {
            let journal = read_journal(transaction,operation_id)?;
            super::sync_execution_repository::verify_publication_parent(transaction, operation_id)?;
            if journal.stage.is_terminal() { return Err(CommandError::conflict("远端发布已结束")); }
            let cancelled:bool=transaction.query_row("SELECT cancel_requested FROM operations WHERE operation_id=?1",[operation_id.to_string()],|row|row.get(0))?;
            if journal.local_archive_state != LocalArchiveState::Ready && !(cancelled && !journal.index_write_started && journal.stage!=PublicationStage::UploadingArchive) {
                return Err(CommandError::new(ErrorCode::RecoveryRequired,"同步归档尚未完成持久化核验"));
            }
            let (_,revision) = read_record(transaction,journal.plan.target_id)?.ok_or_else(||CommandError::not_found("同步目标不存在"))?;
            if revision != journal.plan.target_revision { return Err(CommandError::conflict("同步目标与待恢复计划不一致")); }
            let execution_id = Uuid::new_v4();
            let changed = transaction.execute("UPDATE operations SET status='running',phase=?2,recovery_state='pending',cancellable=?3,revision=revision+1,updated_at=?4,cursor_json=json_set(cursor_json,'$.executionId',?5) WHERE operation_id=?1 AND (status IN ('accepted','recovery_required') OR (status='cancel_requested' AND json_type(cursor_json,'$.executionId') IS NULL))",params![operation_id.to_string(),journal.stage.phase(),!journal.index_write_started && !journal.archive_write_started,unix_millis()?,execution_id.to_string()])?;
            if changed != 1 { return Err(CommandError::new(ErrorCode::OperationInProgress,"远端发布已有执行任务，请查询实际状态")); }
            Ok(PublicationLease { journal,execution_id })
        })
    }

    /// 写前阶段与取消判断在同一事务中串行，取消不能穿过已经登记的索引提交边界。
    pub(crate) fn checkpoint_remote_publication(
        &self,
        lease: &PublicationLease,
        next: &PublicationJournal,
        recovery_required: bool,
    ) -> Result<PublicationLease, CommandError> {
        next.validate()?;
        if next.plan != lease.journal.plan
            || next.local_archive_state != lease.journal.local_archive_state
            || lease.journal.archive_write_started && !next.archive_write_started
            || lease.journal.index_write_started && !next.index_write_started
        {
            return Err(CommandError::internal(
                "远端发布不能改变已登记计划或写入依据",
            ));
        }
        self.transaction(|transaction| {
            let stored = read_journal(transaction,next.plan.operation_id)?;
            let stored_json=serde_json::to_value(&stored).map_err(|_|CommandError::internal("发布阶段编码失败"))?;
            let expected_json=serde_json::to_value(&lease.journal).map_err(|_|CommandError::internal("发布阶段编码失败"))?;
            if stored_json != expected_json { return Err(CommandError::conflict("远端发布阶段已变化")); }
            let cancelled: Option<bool> = transaction.query_row("SELECT cancel_requested FROM operations WHERE operation_id=?1 AND status IN ('running','cancel_requested') AND json_extract(cursor_json,'$.executionId')=?2",params![next.plan.operation_id.to_string(),lease.execution_id.to_string()],|row|row.get(0)).optional()?;
            let cancelled = cancelled.ok_or_else(||CommandError::conflict("远端发布执行租约已失效"))?;
            let mut next = next.clone();
            if cancelled && !lease.journal.index_write_started && !recovery_required {
                next.stage = PublicationStage::Cancelled;
                next.error_code = Some(ErrorCode::Cancelled);
                // 写前检查触发取消时不能把尚未发送的写入误记为已尝试。
                next.archive_write_started = lease.journal.archive_write_started;
                next.index_write_started = false;
            }
            let terminal = next.stage.is_terminal();
            let status = if recovery_required { "recovery_required" } else { match next.stage { PublicationStage::Completed=>"completed",PublicationStage::Cancelled=>"cancelled",PublicationStage::Conflict|PublicationStage::Failed=>"failed",_=>"running" } };
            let error_code = next.error_code.as_ref().map(serde_json::to_value).transpose().map_err(|_|CommandError::internal("发布错误编码失败"))?.and_then(|value|value.as_str().map(str::to_owned));
            let stage = serde_json::to_value(next.stage).map_err(|_|CommandError::internal("发布阶段编码失败"))?;
            let cleanup = if terminal && next.stage != PublicationStage::Completed && (next.archive_write_started || next.archive_etag.is_some()) {"pending"} else {"none"};
            let progress = if next.stage==PublicationStage::Completed {3} else if next.index_etag.is_some() {2} else if next.archive_etag.is_some() {1} else {0};
            transaction.execute("UPDATE operations SET status=?2,phase=?3,cancellable=?4,recovery_state=?5,error_code=?6,cleanup_status=?7,progress_current=?8,remote_etag=?9,revision=revision+1,updated_at=?10,completed_at=?11,cursor_json=json_set(cursor_json,'$.phase',json(?12),'$.publication',json(?13)) WHERE operation_id=?1",params![next.plan.operation_id.to_string(),status,if recovery_required {"recovery_required"} else {next.stage.phase()},!terminal && !recovery_required && !next.index_write_started && next.stage!=PublicationStage::UploadingArchive,if recovery_required {"required"} else if terminal {"completed"} else {"pending"},error_code,cleanup,progress,next.index_etag.as_ref().map(WebdavEtag::as_str),unix_millis()?,if terminal {Some(unix_millis()?)} else {None},stage.to_string(),serde_json::to_string(&next).map_err(|_|CommandError::internal("发布记录编码失败"))?])?;
            Ok(PublicationLease {journal:next,execution_id:lease.execution_id})
        })
    }

    pub(crate) fn recover_remote_publications(&self) -> Result<usize, CommandError> {
        self.transaction(|transaction| {
            Ok(transaction.execute("UPDATE operations SET status='recovery_required',phase='recovery_required',recovery_state='required',cancellable=CASE WHEN json_extract(cursor_json,'$.publication.indexWriteStarted')=0 AND json_extract(cursor_json,'$.publication.stage')!='uploading_archive' THEN 1 ELSE 0 END,revision=revision+1,updated_at=?1 WHERE operation_kind='sync' AND json_extract(cursor_json,'$.action') IN ('webdav_publish','s3_publish') AND status IN ('accepted','running','cancel_requested')",[unix_millis()?])?)
        })
    }

    pub(crate) fn mark_remote_archive_ready(
        &self,
        operation_id: Uuid,
    ) -> Result<PublicationJournal, CommandError> {
        self.transaction(|transaction| {
            let mut journal=read_journal(transaction,operation_id)?;
            if journal.stage.is_terminal() || journal.local_archive_state==LocalArchiveState::Ready {return Ok(journal);}
            journal.local_archive_state=LocalArchiveState::Ready;
            let changed=transaction.execute("UPDATE operations SET revision=revision+1,updated_at=?2,cursor_json=json_set(cursor_json,'$.publication',json(?3)) WHERE operation_id=?1 AND (status IN ('accepted','recovery_required') OR (status='cancel_requested' AND json_type(cursor_json,'$.executionId') IS NULL))",params![operation_id.to_string(),unix_millis()?,serde_json::to_string(&journal).map_err(|_|CommandError::internal("同步归档状态编码失败"))?])?;
            if changed!=1 {return Err(CommandError::new(ErrorCode::OperationInProgress,"同步归档记录正在由执行任务使用"));}
            Ok(journal)
        })
    }

    pub(crate) fn defer_remote_archive(
        &self,
        operation_id: Uuid,
        code: &ErrorCode,
    ) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            read_journal(transaction,operation_id)?;
            let code=serde_json::to_value(code).map_err(|_|CommandError::internal("同步归档错误编码失败"))?;
            transaction.execute("UPDATE operations SET status='recovery_required',phase='recovery_required',recovery_state='required',cancellable=1,error_code=?2,revision=revision+1,updated_at=?3 WHERE operation_id=?1 AND (status IN ('accepted','recovery_required') OR (status='cancel_requested' AND json_type(cursor_json,'$.executionId') IS NULL)) AND json_extract(cursor_json,'$.publication.indexWriteStarted')=0 AND json_extract(cursor_json,'$.publication.archiveWriteStarted')=0",params![operation_id.to_string(),code.as_str().unwrap_or("internal"),unix_millis()?])?;
            Ok(())
        })
    }
}

pub(super) fn new_publication_cursor(
    plan: &RemotePublicationPlan,
    kind: SnapshotReadKind,
) -> Result<(PublicationJournal, serde_json::Value), CommandError> {
    let journal = PublicationJournal {
        plan: plan.clone(),
        stage: PublicationStage::Prepared,
        archive_etag: None,
        index_etag: None,
        archive_write_started: false,
        index_write_started: false,
        error_code: None,
        local_archive_state: LocalArchiveState::Pending,
    };
    let hash = Database::credential_request_hash(
        &serde_json::json!({"action":kind.publish_action(),"plan":plan}),
    )?;
    let cursor = serde_json::json!({"action":kind.publish_action(),"direction":"push","targetId":plan.target_id,"targetRevision":plan.target_revision,"requestHash":hash,"phase":"prepared","publication":journal});
    Ok((journal, cursor))
}
