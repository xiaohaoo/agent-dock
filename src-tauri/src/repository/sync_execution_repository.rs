use super::{
    Database, portable_execution_repository as imports,
    remote_publication_repository as publications,
};
use crate::domain::{
    CommandError, ErrorCode,
    portable_execution::RemoteImportSource,
    portable_snapshot::PortableSnapshot,
    remote_index::{PublicationJournal, PublicationStage, RemoteHead},
    sync_execution::*,
    unix_millis,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SyncExecutionCursor {
    action: String,
    plan: SyncExecutionPlan,
    archive_frozen: bool,
    abandon_requested: bool,
    #[serde(default)]
    archive_removed: bool,
}

pub(super) fn read(connection: &Connection, id: Uuid) -> Result<SyncExecutionPlan, CommandError> {
    Ok(read_cursor(connection, id)?.plan)
}

fn read_cursor(connection: &Connection, id: Uuid) -> Result<SyncExecutionCursor, CommandError> {
    let row: Option<(String, String)> = connection.query_row(
        "SELECT cursor_json,owner_id FROM operations WHERE operation_id=?1 AND operation_kind='sync' AND owner_kind='app' AND json_extract(cursor_json,'$.action')='sync_bidirectional_execute'",
        [id.to_string()], |row| Ok((row.get(0)?, row.get(1)?)),
    ).optional()?;
    let (json, owner) = row.ok_or_else(|| CommandError::not_found("双向同步任务不存在"))?;
    if json.len() > 24 * 1024 * 1024 {
        return Err(CommandError::new(
            ErrorCode::BodyTooLarge,
            "双向同步记录超过 24 MiB",
        ));
    }
    let cursor: SyncExecutionCursor =
        serde_json::from_str(&json).map_err(|_| CommandError::conflict("双向同步记录无法读取"))?;
    cursor.plan.validate()?;
    if cursor.action != cursor.plan.action
        || cursor.plan.request.operation_id != id
        || owner != cursor.plan.publication_plan.target_id.to_string()
    {
        return Err(CommandError::conflict("双向同步任务身份不一致"));
    }
    Ok(cursor)
}

fn local_receipt(connection: &Connection, plan: &SyncExecutionPlan) -> Result<bool, CommandError> {
    let record = imports::read(connection, plan.import_execution.request.operation_id)?
        .ok_or_else(|| CommandError::conflict("双向同步导入子记录缺失"))?;
    if record.identity_sha256 != plan.import_execution.identity_sha256 {
        return Err(CommandError::conflict("双向同步导入子身份变化"));
    }
    let publication = imports::read_publication(connection, &record)?;
    let Some(receipt) = publication.and_then(|record| record.metadata_receipt) else {
        return Ok(false);
    };
    if receipt.target_metadata_sha256 != plan.expected_metadata_sha256 {
        return Err(CommandError::conflict("本机联合提交收据偏离冻结的合并结果"));
    }
    Ok(true)
}

/// 未登记远端子时只返回父计划的最终归档来源，不构造远端发布状态。
pub(super) fn unpublished_archive_entry(
    connection: &Connection,
    id: Uuid,
) -> Result<crate::domain::sync_archive::SyncArchiveEntry, CommandError> {
    let cursor = read_cursor(connection, id)?;
    let plan = &cursor.plan;
    if remote_journal(connection, plan)?.is_some() {
        return Err(CommandError::conflict(
            "归档已有远端发布记录，请重新加载原发布来源",
        ));
    }
    let (revision, created_at, status, recovery): (u64, i64, String, String) = connection.query_row(
        "SELECT revision,created_at,status,recovery_state FROM operations WHERE operation_id=?1",
        [id.to_string()],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    )?;
    let applied = local_receipt(connection, plan)?;
    let local =
        super::read_operation_status(connection, plan.import_execution.request.operation_id)?;
    let publication = imports::read_publication(connection, &plan.import_execution)?;
    let publication_terminal = if let Some(record) = publication {
        let state = super::read_operation_status(connection, plan.import_execution.publication_id)?;
        record.is_terminal
            && matches!(
                state.status,
                crate::domain::operation::OperationStatus::Committed
                    | crate::domain::operation::OperationStatus::Completed
                    | crate::domain::operation::OperationStatus::Cancelled
                    | crate::domain::operation::OperationStatus::RolledBack
            )
            && matches!(
                state.recovery_state,
                crate::domain::operation::RecoveryState::Completed
            )
    } else {
        !applied
    };
    let local_terminal = matches!(
        local.recovery_state,
        crate::domain::operation::RecoveryState::Completed
    ) && if applied {
        matches!(
            local.status,
            crate::domain::operation::OperationStatus::Committed
        )
    } else {
        matches!(
            local.status,
            crate::domain::operation::OperationStatus::Cancelled
                | crate::domain::operation::OperationStatus::RolledBack
        )
    };
    Ok(crate::domain::sync_archive::SyncArchiveEntry {
        publication_operation_id: plan.publication_plan.operation_id,
        sync_operation_id: Some(id),
        target_id: plan.publication_plan.target_id,
        revision,
        created_at,
        archive_sha256: plan.publication_plan.next.archive_sha256.clone(),
        archive_size: plan.publication_plan.next.archive_size,
        archive_etag: None,
        publication_stage: None,
        local_archive_state: if cursor.archive_removed {
            crate::domain::remote_index::LocalArchiveState::Removed
        } else if cursor.archive_frozen {
            crate::domain::remote_index::LocalArchiveState::Ready
        } else {
            crate::domain::remote_index::LocalArchiveState::Pending
        },
        can_cleanup: matches!(status.as_str(), "cancelled" | "rolled_back")
            && recovery == "completed"
            && local_terminal
            && publication_terminal
            && !cursor.archive_removed
            && require_parent_terminal_for_child(connection, plan.publication_plan.operation_id)
                .is_ok(),
        can_remote_cleanup: false,
    })
}

pub(super) fn require_parent_terminal_for_child(
    connection: &Connection,
    child: Uuid,
) -> Result<(), CommandError> {
    let mut statement = connection.prepare("SELECT operation_id,status,recovery_state FROM operations WHERE operation_kind='sync' AND owner_kind='app' AND json_extract(cursor_json,'$.action')='sync_bidirectional_execute' AND (json_extract(cursor_json,'$.plan.importExecution.request.operationId')=?1 OR json_extract(cursor_json,'$.plan.publicationPlan.operationId')=?1)")?;
    let row_list = statement
        .query_map([child.to_string()], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    for (id, status, recovery) in row_list {
        read(
            connection,
            Uuid::parse_str(&id).map_err(|_| CommandError::conflict("同步父 ID 无效"))?,
        )?;
        if !matches!(
            status.as_str(),
            "completed" | "failed" | "cancelled" | "rolled_back"
        ) || recovery != "completed"
        {
            return Err(CommandError::new(
                ErrorCode::RecoveryRequired,
                "双向同步父任务仍引用该恢复依据，请先结束原同步",
            ));
        }
    }
    Ok(())
}

fn remote_journal(
    connection: &Connection,
    plan: &SyncExecutionPlan,
) -> Result<Option<PublicationJournal>, CommandError> {
    let exists: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM operations WHERE operation_id=?1)",
        [plan.publication_plan.operation_id.to_string()],
        |row| row.get(0),
    )?;
    if !exists {
        return Ok(None);
    }
    let journal = publications::read_journal(connection, plan.publication_plan.operation_id)?;
    let parent: Option<String> = connection.query_row("SELECT json_extract(cursor_json,'$.syncExecutionId') FROM operations WHERE operation_id=?1", [plan.publication_plan.operation_id.to_string()], |row| row.get(0))?;
    if journal.plan != plan.publication_plan
        || parent.as_deref() != Some(plan.request.operation_id.to_string().as_str())
    {
        return Err(CommandError::conflict("双向同步远端子计划或父身份不一致"));
    }
    Ok(Some(journal))
}

/// 子身份只能从已校验的持久父记录解析，调用方不能传任意父 ID 绕过预约。
pub(super) fn parent_for_child(
    connection: &Connection,
    target: Uuid,
    child: Uuid,
) -> Result<Option<Uuid>, CommandError> {
    let id: Option<String> = connection.query_row(
        "SELECT operation_id FROM operations WHERE operation_kind='sync' AND owner_kind='app' AND json_extract(cursor_json,'$.action')='sync_bidirectional_execute' AND (json_extract(cursor_json,'$.plan.importExecution.request.operationId')=?1 OR json_extract(cursor_json,'$.plan.publicationPlan.operationId')=?1)",
        [child.to_string()], |row| row.get(0),
    ).optional()?;
    let Some(id) = id else {
        return Ok(None);
    };
    let id = Uuid::parse_str(&id).map_err(|_| CommandError::conflict("同步父 ID 无效"))?;
    let cursor = read_cursor(connection, id)?;
    let plan = &cursor.plan;
    let (status, cancelled): (String, bool) = connection.query_row(
        "SELECT status,cancel_requested FROM operations WHERE operation_id=?1",
        [id.to_string()],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    if target != plan.publication_plan.target_id
        || matches!(
            status.as_str(),
            "completed" | "failed" | "cancelled" | "rolled_back"
        )
    {
        return Err(CommandError::conflict("同步父已结束或与子目标不同"));
    }
    if child == plan.publication_plan.operation_id
        && (!cursor.archive_frozen || !local_receipt(connection, plan)?)
    {
        return Err(CommandError::new(
            ErrorCode::RecoveryRequired,
            "完整归档或本机联合提交尚未完成，禁止远端发布",
        ));
    }
    if child == plan.publication_plan.operation_id && (cancelled || cursor.abandon_requested) {
        let exists: bool = connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM operations WHERE operation_id=?1)",
            [child.to_string()],
            |row| row.get(0),
        )?;
        if !exists {
            return Err(CommandError::new(
                ErrorCode::Cancelled,
                "双向同步已请求停止，不再登记远端发布",
            ));
        }
    }
    Ok(Some(id))
}

pub(super) fn verify_publication_parent(
    connection: &Connection,
    id: Uuid,
) -> Result<(), CommandError> {
    let journal = publications::read_journal(connection, id)?;
    let associated = parent_for_child(connection, journal.plan.target_id, id)?;
    let stored_parent: Option<String> = connection.query_row(
        "SELECT json_extract(cursor_json,'$.syncExecutionId') FROM operations WHERE operation_id=?1", [id.to_string()], |row| row.get(0),
    )?;
    if let Some(parent) = stored_parent {
        let parent =
            Uuid::parse_str(&parent).map_err(|_| CommandError::conflict("发布父 ID 无效"))?;
        let plan = read(connection, parent)?;
        if plan.publication_plan.operation_id != id
            || parent_for_child(connection, plan.publication_plan.target_id, id)? != Some(parent)
        {
            return Err(CommandError::conflict("发布缺少有效同步父授权"));
        }
    } else if associated.is_some() {
        return Err(CommandError::conflict("发布子记录丢失同步父身份"));
    }
    Ok(())
}

impl Database {
    pub(crate) fn verified_remote_import_head(
        &self,
        source: &RemoteImportSource,
        archive_hash: &str,
    ) -> Result<RemoteHead, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let (target, revision) = super::sync_target_repository::read_record(
            &connection,
            source.download.source.target_id,
        )?
        .ok_or_else(|| CommandError::not_found("同步目标不存在"))?;
        if revision != source.download.source.expected_revision
            || !source.protocol.matches_config(&target.config)
        {
            return Err(CommandError::conflict("同步目标或协议已变化，请重新下载"));
        }
        super::snapshot_read_repository::verify_import_source(&connection, source, archive_hash)
    }

    pub(crate) fn sync_execution_plan(&self, id: Uuid) -> Result<SyncExecutionPlan, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        read(&connection, id)
    }

    pub(crate) fn begin_sync_execution(
        &self,
        plan: &SyncExecutionPlan,
        local: &PortableSnapshot,
    ) -> Result<(), CommandError> {
        plan.validate()?;
        let cursor = SyncExecutionCursor {
            action: plan.action.clone(),
            plan: plan.clone(),
            archive_frozen: false,
            abandon_requested: false,
            archive_removed: false,
        };
        let encoded = serde_json::to_string(&cursor)
            .map_err(|_| CommandError::internal("双向同步计划编码失败"))?;
        if encoded.len() > 24 * 1024 * 1024 {
            return Err(CommandError::new(
                ErrorCode::BodyTooLarge,
                "双向同步计划超过 24 MiB",
            ));
        }
        self.transaction(|transaction| {
            let exists: bool = transaction.query_row("SELECT EXISTS(SELECT 1 FROM operations WHERE operation_id=?1)", [plan.request.operation_id.to_string()], |row| row.get(0))?;
            if exists {
                let original = read(transaction, plan.request.operation_id)?;
                if original.identity_sha256 != plan.identity_sha256 { return Err(CommandError::new(ErrorCode::OperationIdConflict, "双向同步 ID 已绑定其他计划")); }
                return Ok(());
            }
            super::sync_target_repository::ensure_idle(transaction, plan.publication_plan.target_id)?;
            let head = super::snapshot_read_repository::verify_import_source(transaction, plan.source()?, &plan.request.import_request.plan.archive_sha256)?;
            if Some(head) != plan.publication_plan.base { return Err(CommandError::conflict("同步远端基线不一致")); }
            let now = unix_millis()?;
            transaction.execute("INSERT INTO operations(operation_id,operation_kind,owner_kind,owner_id,status,phase,cancellable,progress_current,progress_total,recovery_state,cursor_json,created_at,updated_at) VALUES(?1,'sync','app',?2,'running','preparing',1,0,2,'pending',?3,?4,?4)", params![plan.request.operation_id.to_string(), plan.publication_plan.target_id.to_string(), encoded, now])?;
            imports::begin_in_transaction(transaction, &plan.import_execution, local)?;
            Ok(())
        })
    }

    pub(crate) fn verify_sync_local_gate(&self, child: Uuid) -> Result<(), CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let parent: Option<String> = connection.query_row("SELECT operation_id FROM operations WHERE operation_kind='sync' AND owner_kind='app' AND json_extract(cursor_json,'$.action')='sync_bidirectional_execute' AND json_extract(cursor_json,'$.plan.importExecution.request.operationId')=?1", [child.to_string()], |row| row.get(0)).optional()?;
        if let Some(parent) = parent {
            let cursor = read_cursor(
                &connection,
                Uuid::parse_str(&parent).map_err(|_| CommandError::conflict("同步父 ID 无效"))?,
            )?;
            if !cursor.archive_frozen {
                return Err(CommandError::new(
                    ErrorCode::RecoveryRequired,
                    "合并归档尚未完成封存，禁止应用本机配置",
                ));
            }
        }
        Ok(())
    }

    pub(crate) fn mark_sync_archive_frozen(&self, id: Uuid) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            read(transaction, id)?;
            transaction.execute("UPDATE operations SET cursor_json=json_set(cursor_json,'$.archiveFrozen',json('true')),phase='publishing',updated_at=?2 WHERE operation_id=?1 AND status NOT IN ('completed','failed','cancelled','rolled_back')", params![id.to_string(),unix_millis()?])?;
            Ok(())
        })
    }

    pub(crate) fn sync_execution_view(&self, id: Uuid) -> Result<SyncExecutionView, CommandError> {
        let (cursor, remote) = {
            let connection = self
                .connection
                .lock()
                .map_err(|_| CommandError::internal("数据库锁不可用"))?;
            let cursor = read_cursor(&connection, id)?;
            local_receipt(&connection, &cursor.plan)?;
            let remote = remote_journal(&connection, &cursor.plan)?;
            (cursor, remote)
        };
        Ok(SyncExecutionView {
            operation_id: id,
            remote_source: cursor.plan.source()?.clone(),
            expected_content_sha256: cursor.plan.request.expected_content_sha256.clone(),
            publication_operation_id: cursor.plan.publication_plan.operation_id,
            archive_frozen: cursor.archive_frozen,
            archive_removed: cursor.archive_removed
                || remote.as_ref().is_some_and(|journal| {
                    journal.local_archive_state
                        == crate::domain::remote_index::LocalArchiveState::Removed
                }),
            abandon_requested: cursor.abandon_requested,
            status: self.operation_status(id)?,
            local: self.import_execution_view(cursor.plan.import_execution.request.operation_id)?,
            remote,
        })
    }

    /// 只用真实子收据和阶段决定父结果；不把函数正常返回解释为两端成功。
    pub(crate) fn finish_sync_execution(
        &self,
        id: Uuid,
        error: Option<&CommandError>,
        abandon: bool,
    ) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            let cursor = read_cursor(transaction, id)?;
            let plan = cursor.plan;
            let abandon = abandon || cursor.abandon_requested;
            let applied = local_receipt(transaction, &plan)?;
            let local_status: String = transaction.query_row("SELECT status FROM operations WHERE operation_id=?1", [plan.import_execution.request.operation_id.to_string()], |row| row.get(0))?;
            let remote = remote_journal(transaction, &plan)?;
            let remote_terminal = remote.as_ref().is_none_or(|journal| journal.stage.is_terminal());
            let completed = applied && remote.as_ref().is_some_and(|journal| journal.stage == PublicationStage::Completed);
            let local_terminal = applied || matches!(local_status.as_str(), "cancelled" | "rolled_back");
            if abandon && (!local_terminal || !remote_terminal) { return Err(CommandError::new(ErrorCode::RecoveryRequired, "子操作仍有未确认结果，不能放弃同步预约")); }
            let failed = applied && remote.as_ref().is_some_and(|journal| matches!(journal.stage, PublicationStage::Conflict | PublicationStage::Failed));
            let cancelled = local_terminal && remote_terminal && (abandon || remote.as_ref().is_some_and(|journal| journal.stage == PublicationStage::Cancelled) || !applied);
            let terminal = completed || failed || cancelled;
            let status = if completed {"completed"} else if failed {"failed"} else if cancelled {"cancelled"} else {"recovery_required"};
            let code = error.map(|error| serde_json::to_value(&error.code)).transpose().map_err(|_| CommandError::internal("同步错误编码失败"))?.and_then(|value| value.as_str().map(str::to_owned));
            transaction.execute("UPDATE operations SET status=?2,phase=?3,recovery_state=?4,cancellable=?5,progress_current=?6,error_code=?7,error_message=NULL,updated_at=?8,completed_at=CASE WHEN ?9 THEN ?8 ELSE NULL END WHERE operation_id=?1", params![id.to_string(), status, if terminal {"completed"} else {"recovery_required"}, if terminal {"completed"} else {"required"}, !terminal, if completed {2} else if applied {1} else {0}, code, unix_millis()?, terminal])?;
            Ok(())
        })
    }

    pub(crate) fn pending_sync_executions(&self) -> Result<Vec<SyncExecutionView>, CommandError> {
        let id_list = {
            let connection = self
                .connection
                .lock()
                .map_err(|_| CommandError::internal("数据库锁不可用"))?;
            let mut statement = connection.prepare("SELECT operation_id FROM operations WHERE operation_kind='sync' AND owner_kind='app' AND json_extract(cursor_json,'$.action')='sync_bidirectional_execute' AND (status NOT IN ('completed','failed','cancelled','rolled_back') OR recovery_state IN ('pending','required')) ORDER BY created_at LIMIT 65")?;
            statement
                .query_map([], |row| row.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?
        };
        if id_list.len() > 64 {
            return Err(CommandError::new(
                ErrorCode::BodyTooLarge,
                "双向同步恢复任务超过上限",
            ));
        }
        id_list
            .into_iter()
            .map(|id| {
                self.sync_execution_view(
                    Uuid::parse_str(&id).map_err(|_| CommandError::conflict("同步 ID 无效"))?,
                )
            })
            .collect()
    }

    pub(crate) fn recover_sync_executions(&self) -> Result<usize, CommandError> {
        self.transaction(|transaction| Ok(transaction.execute("UPDATE operations SET status='recovery_required',phase='recovery_required',recovery_state='required',error_code='recovery_required',updated_at=?1 WHERE operation_kind='sync' AND owner_kind='app' AND json_extract(cursor_json,'$.action')='sync_bidirectional_execute' AND status IN ('accepted','running','cancel_requested')", [unix_millis()?])?))
    }

    pub(crate) fn begin_sync_abandon(&self, id: Uuid) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            let plan = read(transaction, id)?;
            if remote_journal(transaction, &plan)?.is_some_and(|journal| !journal.stage.is_terminal()) {
                return Err(CommandError::new(ErrorCode::RecoveryRequired, "远端结果仍待确认，不能放弃"));
            }
            transaction.execute("UPDATE operations SET cursor_json=json_set(cursor_json,'$.abandonRequested',json('true')),status='recovery_required',phase='rolling_back',recovery_state='required',updated_at=?2 WHERE operation_id=?1 AND status NOT IN ('completed','failed','cancelled','rolled_back')", params![id.to_string(),unix_millis()?])?;
            Ok(())
        })
    }

    /// 取消先与子任务提交边界串行裁决，再通知运行令牌，避免中断不可取消的写入。
    pub(crate) fn cancel_sync_execution_if_known(
        &self,
        id: Uuid,
    ) -> Result<Option<crate::domain::operation::OperationStatusResponse>, CommandError> {
        self.transaction(|transaction| {
            let known: bool = transaction.query_row("SELECT EXISTS(SELECT 1 FROM operations WHERE operation_id=?1 AND json_extract(cursor_json,'$.action')='sync_bidirectional_execute')", [id.to_string()], |row| row.get(0))?;
            if !known { return Ok(None); }
            let plan = read(transaction, id)?;
            let status = super::read_operation_status(transaction, id)?;
            if !status.cancellable { return Err(CommandError::conflict("同步当前阶段不可取消")); }
            let child = if remote_journal(transaction, &plan)?.is_some() { plan.publication_plan.operation_id } else { plan.import_execution.request.operation_id };
            let child_status = super::read_operation_status(transaction, child)?;
            let active = matches!(child_status.status, crate::domain::operation::OperationStatus::Accepted | crate::domain::operation::OperationStatus::Running | crate::domain::operation::OperationStatus::RecoveryRequired | crate::domain::operation::OperationStatus::CancelRequested);
            if active && !child_status.cancellable { return Err(CommandError::conflict("子任务已进入不可取消的提交阶段")); }
            let now = unix_millis()?;
            transaction.execute("UPDATE operations SET cancel_requested=1,status='cancel_requested',phase='cancelling',updated_at=?2 WHERE operation_id=?1", params![id.to_string(),now])?;
            if active {
                transaction.execute("UPDATE operations SET cancel_requested=1,status='cancel_requested',phase='cancelling',updated_at=?2 WHERE operation_id=?1", params![child.to_string(),now])?;
            }
            Ok(Some(super::read_operation_status(transaction, id)?))
        })
    }
}
