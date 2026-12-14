use super::{
    Database, portable_execution_repository, portable_resource_publish_repository,
    portable_resource_stage_repository,
};
use crate::domain::{
    CommandError, ErrorCode, incoming_cleanup::*, portable_preview::fingerprint,
    portable_resource_stage::PortableResourceStagePlan, unix_millis,
};
use rusqlite::{Connection, OptionalExtension, params};
use uuid::Uuid;

impl Database {
    pub(crate) fn incoming_page(
        &self,
        cursor: Option<&IncomingPageCursor>,
        limit: u32,
    ) -> Result<IncomingPage, CommandError> {
        if !(1..=100).contains(&limit) {
            return Err(CommandError::invalid("暂存分页大小须在 1 到 100 之间"));
        }
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let mut statement = connection.prepare(
            "SELECT p.operation_id,s.operation_id,s.created_at,s.cleanup_status FROM operations p JOIN operations s ON s.operation_id=json_extract(p.cursor_json,'$.stageId') WHERE p.operation_kind='sync' AND p.owner_kind='app' AND json_extract(p.cursor_json,'$.action')='portable_import_execute' AND s.operation_kind='sync' AND s.owner_kind='app' AND json_extract(s.cursor_json,'$.action')='portable_resource_stage' AND (?1 IS NULL OR s.created_at<?1 OR (s.created_at=?1 AND p.operation_id<?2)) ORDER BY s.created_at DESC,p.operation_id DESC LIMIT ?3")?;
        let row_list = statement
            .query_map(
                params![
                    cursor.map(|value| value.created_at),
                    cursor.map(|value| value.operation_id.to_string()),
                    limit + 1
                ],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, String>(3)?,
                    ))
                },
            )?
            .collect::<Result<Vec<_>, _>>()?;
        let has_more = row_list.len() > limit as usize;
        let mut item_list = Vec::new();
        for (parent_id, stage_id, created_at, cleanup_status) in
            row_list.into_iter().take(limit as usize)
        {
            let import_operation_id = parse_id(&parent_id)?;
            let stage_id = parse_id(&stage_id)?;
            let plan = portable_resource_stage_repository::read_plan(&connection, stage_id)?;
            let stage_sha256 = fingerprint(&plan)?;
            let request = IncomingCleanupRequest {
                operation_id: Uuid::new_v4(),
                import_operation_id,
                stage_id,
                expected_stage_sha256: stage_sha256.clone(),
                confirm: true,
            };
            let can_cleanup = !matches!(cleanup_status.as_str(), "pending" | "completed")
                && verify_source(&connection, &request).is_ok();
            item_list.push(IncomingEntry {
                import_operation_id,
                stage_id,
                stage_sha256,
                created_at,
                file_count: plan.file_count(),
                planned_bytes: plan
                    .skill_list
                    .iter()
                    .flat_map(|skill| &skill.file_list)
                    .map(|file| file.source.size)
                    .sum(),
                cleanup_status,
                can_cleanup,
            });
        }
        let next_cursor = if has_more {
            item_list
                .last()
                .map(|entry| {
                    serde_json::to_string(&IncomingPageCursor {
                        created_at: entry.created_at,
                        operation_id: entry.import_operation_id,
                    })
                    .map_err(|_| CommandError::internal("暂存分页游标编码失败"))
                })
                .transpose()?
        } else {
            None
        };
        Ok(IncomingPage {
            item_list,
            next_cursor,
        })
    }

    pub(crate) fn incoming_cleanup_cursor(
        &self,
        id: Uuid,
    ) -> Result<IncomingCleanupCursor, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        read(&connection, id)
    }

    pub(crate) fn incoming_cleanup_plan(
        &self,
        id: Uuid,
    ) -> Result<PortableResourceStagePlan, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let cursor = read(&connection, id)?;
        verify_source(&connection, &cursor.request)
    }

    pub(crate) fn incoming_cleanup_view(
        &self,
        id: Uuid,
    ) -> Result<IncomingCleanupView, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let cursor = read(&connection, id)?;
        // 历史查询不重新解释父状态，但仍核对绑定的原暂存清单及进度。
        let plan =
            portable_resource_stage_repository::read_plan(&connection, cursor.request.stage_id)?;
        if fingerprint(&plan)? != cursor.request.expected_stage_sha256 {
            return Err(CommandError::conflict("原暂存清单摘要变化"));
        }
        let file_list = cleanup_file_list(&plan)?;
        if cursor.outcome_list.len() > file_list.len() {
            return Err(CommandError::conflict("暂存清理进度越界"));
        }
        let mut confirmed_removed_count = 0;
        let mut confirmed_removed_bytes = 0;
        let mut already_absent_count = 0;
        for (outcome, file) in cursor.outcome_list.iter().zip(&file_list) {
            match outcome {
                IncomingFileOutcome::Removed => {
                    confirmed_removed_count += 1;
                    confirmed_removed_bytes += file.source.source.size;
                }
                IncomingFileOutcome::AlreadyAbsent => already_absent_count += 1,
            }
        }
        Ok(IncomingCleanupView {
            request: cursor.request,
            status: super::read_operation_status(&connection, id)?,
            confirmed_removed_count,
            confirmed_removed_bytes,
            already_absent_count,
        })
    }

    /// 同 ID 只查历史；预约与新发布/暂存读取处于同一个 SQLite 写事务序列。
    pub(crate) fn incoming_cleanup_begin(
        &self,
        request: &IncomingCleanupRequest,
    ) -> Result<bool, CommandError> {
        request.validate()?;
        self.transaction(|transaction| {
            let exists:bool=transaction.query_row("SELECT EXISTS(SELECT 1 FROM operations WHERE operation_id=?1)",[request.operation_id.to_string()],|row|row.get(0))?;
            if exists {
                let original=read(transaction,request.operation_id).map_err(|_|CommandError::new(ErrorCode::OperationIdConflict,"清理操作 ID 已被占用"))?;
                if original.request_sha256!=fingerprint(request)? {return Err(CommandError::new(ErrorCode::OperationIdConflict,"清理操作 ID 的原授权不同"));}
                return Ok(false);
            }
            let plan=verify_source(transaction,request)?;
            let changed=transaction.execute("UPDATE operations SET cleanup_status='pending',updated_at=?2 WHERE operation_id=?1 AND cleanup_status IN ('none','failed')",params![request.stage_id.to_string(),unix_millis()?])?;
            if changed!=1 {return Err(CommandError::new(ErrorCode::OperationInProgress,"该暂存已预约清理或已清理，请查询原操作"));}
            let cursor=IncomingCleanupCursor {action:"incoming_cleanup".into(),request:request.clone(),request_sha256:fingerprint(request)?,deletion_started:false,outcome_list:Vec::new()};
            let now=unix_millis()?;
            transaction.execute("INSERT INTO operations(operation_id,operation_kind,owner_kind,phase,status,progress_current,progress_total,cancellable,cursor_json,created_at,updated_at) VALUES(?1,'sync','app','preparing','running',0,?2,1,?3,?4,?4)",params![request.operation_id.to_string(),cleanup_file_list(&plan)?.len(),encode(&cursor)?,now])?;
            Ok(true)
        })
    }

    pub(crate) fn incoming_cleanup_checkpoint(&self, id: Uuid) -> Result<(), CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        // 文件扫描每次只读取控制字段，避免每个文件都反序列化并重新哈希整份资源计划。
        let (status,cancelled,deletion_started,reserved):(String,bool,bool,bool)=connection.query_row("SELECT o.status,o.cancel_requested,json_extract(o.cursor_json,'$.deletionStarted'),s.cleanup_status='pending' FROM operations o JOIN operations s ON s.operation_id=json_extract(o.cursor_json,'$.request.stageId') WHERE o.operation_id=?1 AND json_extract(o.cursor_json,'$.action')='incoming_cleanup'",[id.to_string()],|row|Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?)))?;
        if cancelled && !deletion_started {
            return Err(CommandError::new(
                ErrorCode::Cancelled,
                "暂存清理已在删除前取消",
            ));
        }
        if status != "running" {
            return Err(CommandError::new(
                ErrorCode::OperationInProgress,
                "清理当前状态不能执行",
            ));
        }
        if !reserved {
            return Err(CommandError::conflict("暂存清理预约已变化"));
        }
        Ok(())
    }

    pub(crate) fn incoming_cleanup_start_deletion(&self, id: Uuid) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            let cursor=read(transaction,id)?;
            verify_source(transaction,&cursor.request)?;
            let cancelled:bool=transaction.query_row("SELECT cancel_requested FROM operations WHERE operation_id=?1",[id.to_string()],|row|row.get(0))?;
            if cancelled {return Err(CommandError::new(ErrorCode::Cancelled,"暂存清理已在删除前取消"));}
            let changed=transaction.execute("UPDATE operations SET phase='cleaning',cancellable=0,recovery_state='pending',cursor_json=json_set(cursor_json,'$.deletionStarted',json('true')),updated_at=?2 WHERE operation_id=?1 AND status='running' AND json_extract(cursor_json,'$.deletionStarted')=0",params![id.to_string(),unix_millis()?])?;
            if changed!=1 {return Err(CommandError::conflict("清理执行状态已变化"));}
            Ok(())
        })
    }

    pub(crate) fn incoming_cleanup_record_file(
        &self,
        id: Uuid,
        index: usize,
        outcome: IncomingFileOutcome,
    ) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            let mut cursor=read(transaction,id)?;
            let total:usize=transaction.query_row("SELECT progress_total FROM operations WHERE operation_id=?1",[id.to_string()],|row|row.get(0))?;
            if !cursor.deletion_started || index!=cursor.outcome_list.len() || index>=total {return Err(CommandError::conflict("清理文件检查点与原计划不一致"));}
            cursor.outcome_list.push(outcome);
            let changed=transaction.execute("UPDATE operations SET cursor_json=?2,progress_current=?3,updated_at=?4 WHERE operation_id=?1 AND status='running' AND cancellable=0 AND EXISTS(SELECT 1 FROM operations s WHERE s.operation_id=?5 AND s.cleanup_status='pending')",params![id.to_string(),encode(&cursor)?,cursor.outcome_list.len(),unix_millis()?,cursor.request.stage_id.to_string()])?;
            if changed!=1 {return Err(CommandError::conflict("清理文件结果不能提交"));}
            Ok(())
        })
    }

    pub(crate) fn incoming_cleanup_finish(
        &self,
        id: Uuid,
    ) -> Result<IncomingCleanupView, CommandError> {
        self.transaction(|transaction| {
            let cursor=read(transaction,id)?;
            let plan=verify_source(transaction,&cursor.request)?;
            if !cursor.deletion_started || cursor.outcome_list.len()!=cleanup_file_list(&plan)?.len() {return Err(CommandError::conflict("暂存清理尚未完成"));}
            let now=unix_millis()?;
            let changed=transaction.execute("UPDATE operations SET status='completed',phase='completed',recovery_state='completed',cancellable=0,error_code=NULL,updated_at=?2,completed_at=?2 WHERE operation_id=?1 AND status='running'",params![id.to_string(),now])?;
            if changed!=1 {return Err(CommandError::conflict("暂存清理结果不能提交"));}
            let changed=transaction.execute("UPDATE operations SET cleanup_status='completed',updated_at=?2 WHERE operation_id=?1 AND cleanup_status='pending'",params![cursor.request.stage_id.to_string(),now])?;
            if changed!=1 {return Err(CommandError::conflict("暂存清理预约已变化"));}
            Ok(())
        })?;
        self.incoming_cleanup_view(id)
    }

    pub(crate) fn incoming_cleanup_failed(
        &self,
        id: Uuid,
        error: &CommandError,
    ) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            let cursor=read(transaction,id)?;
            let code=serde_json::to_value(&error.code).map_err(|_|CommandError::internal("清理错误编码失败"))?;
            let changed=transaction.execute("UPDATE operations SET status=CASE WHEN ?2 THEN 'recovery_required' WHEN cancel_requested=1 THEN 'cancelled' ELSE 'failed' END,phase=CASE WHEN ?2 THEN 'recovery_required' ELSE 'failed' END,cancellable=0,recovery_state=CASE WHEN ?2 THEN 'required' ELSE 'none' END,error_code=CASE WHEN cancel_requested=1 AND ?2=0 THEN 'cancelled' ELSE ?3 END,error_message=NULL,updated_at=?4,completed_at=CASE WHEN ?2 THEN NULL ELSE ?4 END WHERE operation_id=?1 AND status IN ('accepted','running','cancel_requested')",params![id.to_string(),cursor.deletion_started,code.as_str(),unix_millis()?])?;
            if changed==1 && !cursor.deletion_started {
                transaction.execute("UPDATE operations SET cleanup_status='none',updated_at=?2 WHERE operation_id=?1 AND cleanup_status='pending'",params![cursor.request.stage_id.to_string(),unix_millis()?])?;
            }
            Ok(())
        })
    }

    pub(crate) fn incoming_cleanup_resume(&self, id: Uuid) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            let cursor=read(transaction,id)?;
            verify_source(transaction,&cursor.request)?;
            if !cursor.deletion_started {return Err(CommandError::conflict("清理没有可恢复的删除意图"));}
            let changed=transaction.execute("UPDATE operations SET status='running',phase='cleaning',cancellable=0,error_code=NULL,updated_at=?2 WHERE operation_id=?1 AND status='recovery_required'",params![id.to_string(),unix_millis()?])?;
            if changed!=1 {return Err(CommandError::new(ErrorCode::OperationInProgress,"清理不是待恢复状态"));}
            Ok(())
        })
    }

    pub(crate) fn incoming_cleanup_pending(
        &self,
    ) -> Result<Vec<IncomingCleanupView>, CommandError> {
        let id_list =
            self.incoming_cleanup_id_list("status NOT IN ('completed','failed','cancelled')", 65)?;
        if id_list.len() > 64 {
            return Err(CommandError::new(
                ErrorCode::BodyTooLarge,
                "待完成暂存清理超过 64 项，请按操作 ID 查询",
            ));
        }
        id_list
            .into_iter()
            .map(|id| self.incoming_cleanup_view(id))
            .collect()
    }

    pub(crate) fn recover_incoming_cleanups(&self) -> Result<usize, CommandError> {
        let id_list = self.incoming_cleanup_id_list(
            "status IN ('accepted','running','cancel_requested')",
            i64::MAX,
        )?;
        for id in &id_list {
            self.incoming_cleanup_failed(
                *id,
                &CommandError::new(ErrorCode::RuntimeUnconfirmed, "暂存清理在运行时中断"),
            )?;
        }
        Ok(id_list.len())
    }

    fn incoming_cleanup_id_list(
        &self,
        condition: &str,
        limit: i64,
    ) -> Result<Vec<Uuid>, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        // condition 仅为本模块静态 SQL，不接收外部输入。
        let mut statement=connection.prepare(&format!("SELECT operation_id FROM operations WHERE operation_kind='sync' AND owner_kind='app' AND json_extract(cursor_json,'$.action')='incoming_cleanup' AND {condition} ORDER BY created_at,operation_id LIMIT ?1"))?;
        statement
            .query_map([limit], |row| row.get::<_, String>(0))?
            .map(|row| parse_id(&row?))
            .collect()
    }
}

fn read(connection: &Connection, id: Uuid) -> Result<IncomingCleanupCursor, CommandError> {
    let encoded:Option<String>=connection.query_row("SELECT cursor_json FROM operations WHERE operation_id=?1 AND operation_kind='sync' AND owner_kind='app' AND owner_id IS NULL AND json_extract(cursor_json,'$.action')='incoming_cleanup'",[id.to_string()],|row|row.get(0)).optional()?;
    let encoded = encoded.ok_or_else(|| CommandError::not_found("暂存清理操作不存在"))?;
    if encoded.len() > 1024 * 1024 {
        return Err(CommandError::invalid("暂存清理记录超过大小上限"));
    }
    let cursor: IncomingCleanupCursor =
        serde_json::from_str(&encoded).map_err(|_| CommandError::conflict("暂存清理记录无效"))?;
    cursor.validate(id)?;
    Ok(cursor)
}
fn encode(cursor: &IncomingCleanupCursor) -> Result<String, CommandError> {
    cursor.validate(cursor.request.operation_id)?;
    serde_json::to_string(cursor).map_err(|_| CommandError::internal("暂存清理记录编码失败"))
}
fn parse_id(id: &str) -> Result<Uuid, CommandError> {
    Uuid::parse_str(id).map_err(|_| CommandError::conflict("暂存清理操作身份无效"))
}

fn require_terminal(
    connection: &Connection,
    id: Uuid,
    is_parent: bool,
) -> Result<String, CommandError> {
    let (status, recovery): (String, String) = connection.query_row(
        "SELECT status,recovery_state FROM operations WHERE operation_id=?1",
        [id.to_string()],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    if !(if is_parent {
        matches!(status.as_str(), "committed" | "cancelled" | "rolled_back")
    } else {
        matches!(
            status.as_str(),
            "committed" | "cancelled" | "rolled_back" | "completed"
        )
    }) || recovery != "completed"
    {
        return Err(CommandError::new(
            ErrorCode::RecoveryRequired,
            "暂存仍有未完成的导入或资源发布引用",
        ));
    }
    Ok(status)
}
fn verify_source(
    connection: &Connection,
    request: &IncomingCleanupRequest,
) -> Result<PortableResourceStagePlan, CommandError> {
    request.validate()?;
    let parent = portable_execution_repository::read(connection, request.import_operation_id)?
        .ok_or_else(|| CommandError::not_found("原完整导入不存在"))?;
    super::sync_execution_repository::require_parent_terminal_for_child(
        connection,
        request.import_operation_id,
    )?;
    let parent_status = require_terminal(connection, request.import_operation_id, true)?;
    let plan = portable_resource_stage_repository::read_plan(connection, request.stage_id)?;
    if parent.stage_id != request.stage_id
        || fingerprint(&plan)? != request.expected_stage_sha256
        || plan.source_snapshot_sha256 != parent.request.plan.expected_local_snapshot_sha256
        || plan.credential_inventory_sha256 != parent.credential_inventory_sha256
    {
        return Err(CommandError::conflict("原导入、暂存身份或清单摘要已变化"));
    }
    let publication = portable_execution_repository::read_publication(connection, &parent)?;
    if parent_status == "committed"
        && publication
            .as_ref()
            .and_then(|record| record.metadata_receipt.as_ref())
            .is_none()
    {
        return Err(CommandError::conflict("已提交导入缺少真实发布收据"));
    }
    if let Some(record) = publication {
        require_terminal(connection, parent.publication_id, false)?;
        if !record.is_terminal
            || fingerprint(&record.plan.stage)? != fingerprint(&plan)?
            || (parent_status != "committed" && record.metadata_receipt.is_some())
        {
            return Err(CommandError::conflict("父子发布终态或暂存清单不一致"));
        }
    }
    let mut statement=connection.prepare("SELECT operation_id,json_extract(cursor_json,'$.action') FROM operations WHERE operation_kind='sync' AND owner_kind='app' AND ((json_extract(cursor_json,'$.action')='portable_import_execute' AND json_extract(cursor_json,'$.stageId')=?1) OR (json_extract(cursor_json,'$.action')='portable_resource_publish' AND json_extract(cursor_json,'$.plan.stage.operationId')=?1))")?;
    let reference_list = statement
        .query_map([request.stage_id.to_string()], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    for (id, action) in reference_list {
        let id = parse_id(&id)?;
        require_terminal(connection, id, action == "portable_import_execute")?;
        if action == "portable_resource_publish" {
            let record = portable_resource_publish_repository::read(connection, id)?;
            if !record.is_terminal
                || fingerprint(&record.plan.stage)? != request.expected_stage_sha256
            {
                return Err(CommandError::new(
                    ErrorCode::RecoveryRequired,
                    "暂存存在其他恢复引用",
                ));
            }
        } else {
            portable_execution_repository::read(connection, id)?
                .ok_or_else(|| CommandError::conflict("暂存引用丢失"))?;
        }
    }
    Ok(plan)
}
