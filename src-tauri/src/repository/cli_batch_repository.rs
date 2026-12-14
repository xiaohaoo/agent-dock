use super::{Database, read_operation_metadata};
use crate::domain::{
    CommandError, ErrorCode, cli::CliExecutable, cli_batch::*,
    cli_install::CliManagedInstallRequest, operation::OperationStatus, unix_millis,
};
use rusqlite::{Connection, OptionalExtension, params};
use uuid::Uuid;

fn read_plan(connection: &Connection, id: Uuid) -> Result<CliBatchPlan, CommandError> {
    let json:Option<String>=connection.query_row("SELECT cursor_json FROM operations WHERE operation_id=?1 AND operation_kind='cli' AND owner_kind='app' AND owner_id IS NULL",[id.to_string()],|row|row.get(0)).optional()?;
    let json = json.ok_or_else(|| CommandError::not_found("CLI 批次不存在"))?;
    if json.len() > 8192 {
        return Err(CommandError::conflict("CLI 批次记录超限"));
    }
    let plan: CliBatchPlan =
        serde_json::from_str(&json).map_err(|_| CommandError::conflict("CLI 批次记录损坏"))?;
    if plan.action != CLI_BATCH_ACTION
        || plan.item_list.is_empty()
        || plan.item_list.len() > 3
        || plan.item_list.iter().enumerate().any(|(index, item)| {
            item.operation_id.get_version_num() != 4
                || item.operation_id == id
                || plan.item_list[..index].iter().any(|other| {
                    other.executable == item.executable || other.operation_id == item.operation_id
                })
        })
    {
        return Err(CommandError::conflict("CLI 批次归属或逐项身份无效"));
    }
    Ok(plan)
}
pub(super) fn require_child(
    connection: &Connection,
    parent: Uuid,
    child: Uuid,
) -> Result<(), CommandError> {
    let plan = read_plan(connection, parent)?;
    if !plan
        .item_list
        .iter()
        .any(|item| item.operation_id == child && item.executable == CliExecutable::Codex)
    {
        return Err(CommandError::conflict("CLI 子任务不属于原批次"));
    }
    Ok(())
}
pub(super) fn require_review_child(
    connection: &Connection,
    parent: Uuid,
    child: Uuid,
) -> Result<(), CommandError> {
    let plan = read_plan(connection, parent)?;
    let operation = read_operation_metadata(connection, parent)?;
    if plan.stage != CliBatchStage::Review
        || !matches!(operation.status, OperationStatus::Running)
        || operation.cancel_requested
        || !plan.item_list.iter().any(|item| {
            item.operation_id == child
                && item.executable == CliExecutable::Codex
                && item.status == CliBatchItemStatus::PendingReview
        })
    {
        return Err(CommandError::conflict("CLI 批次不允许登记新的审查子任务"));
    }
    Ok(())
}
fn save_plan(connection: &Connection, id: Uuid, plan: &CliBatchPlan) -> Result<(), CommandError> {
    connection.execute(
        "UPDATE operations SET cursor_json=?2,updated_at=?3 WHERE operation_id=?1",
        params![
            id.to_string(),
            serde_json::to_string(plan).map_err(|_| CommandError::internal("CLI 批次编码失败"))?,
            unix_millis()?
        ],
    )?;
    Ok(())
}
fn view(
    connection: &Connection,
    id: Uuid,
    plan: CliBatchPlan,
) -> Result<CliBatchView, CommandError> {
    let mut item_list = Vec::new();
    for item in plan.item_list {
        let has_error = matches!(
            item.status,
            CliBatchItemStatus::Unsupported
                | CliBatchItemStatus::Failed
                | CliBatchItemStatus::Cancelled
        );
        if has_error != item.error_code.is_some()
            || item.status == CliBatchItemStatus::Unsupported
                && !matches!(item.error_code, Some(ErrorCode::UnsupportedVersion))
            || item.status == CliBatchItemStatus::Cancelled
                && !matches!(item.error_code, Some(ErrorCode::Cancelled))
            || (item.status == CliBatchItemStatus::UpToDate) != item.no_update.is_some()
            || item.executable != CliExecutable::Codex
                && !matches!(
                    item.status,
                    CliBatchItemStatus::PendingReview
                        | CliBatchItemStatus::Unsupported
                        | CliBatchItemStatus::Cancelled
                )
        {
            return Err(CommandError::conflict("CLI 批次逐项结果无效"));
        }
        if let Some(evidence) = &item.no_update {
            let current = semver::Version::parse(&evidence.current_version)
                .map_err(|_| CommandError::conflict("CLI 无更新证据版本无效"))?;
            let latest = semver::Version::parse(&evidence.latest_version)
                .map_err(|_| CommandError::conflict("CLI 无更新证据版本无效"))?;
            if evidence
                .selection
                .selection
                .as_ref()
                .is_none_or(|selection| {
                    selection.artifact_operation_id.get_version_num() != 4
                        || selection
                            .previous_artifact_operation_id
                            .is_some_and(|previous| {
                                previous.get_version_num() != 4
                                    || previous == selection.artifact_operation_id
                            })
                })
                || evidence.selection.revision == 0
                || evidence.current_version.len() > 32
                || evidence.latest_version.len() > 32
                || current < latest
                || !current.pre.is_empty()
                || !latest.pre.is_empty()
                || !current.build.is_empty()
                || !latest.build.is_empty()
                || evidence.checked_at <= 0
            {
                return Err(CommandError::conflict("CLI 无更新证据无效"));
            }
        }
        let exists: bool = connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM operations WHERE operation_id=?1)",
            [item.operation_id.to_string()],
            |row| row.get(0),
        )?;
        let task = if exists {
            require_child(connection, id, item.operation_id)?;
            super::cli_install_repository::read_batch_child(connection, item.operation_id, id)
                .map(Some)?
        } else {
            None
        };
        if matches!(
            item.status,
            CliBatchItemStatus::Ready | CliBatchItemStatus::Running | CliBatchItemStatus::Completed
        ) && task.is_none()
        {
            return Err(CommandError::conflict("CLI 批次子任务收据缺失"));
        }
        if item.status == CliBatchItemStatus::Completed
            && !task.as_ref().is_some_and(|task| {
                matches!(task.operation.status, OperationStatus::Completed)
                    && task.selection.is_some()
            })
        {
            return Err(CommandError::conflict("CLI 批次完成收据无效"));
        }
        item_list.push(CliBatchItemView { item, task });
    }
    let operation = read_operation_metadata(connection, id)?;
    if !matches!(
        operation.status,
        OperationStatus::Running
            | OperationStatus::Accepted
            | OperationStatus::CancelRequested
            | OperationStatus::Cancelled
            | OperationStatus::Failed
            | OperationStatus::RecoveryRequired
            | OperationStatus::Completed
    ) {
        return Err(CommandError::conflict("CLI 批次状态无效"));
    }
    if operation.progress_total != Some(item_list.len() as u64)
        || operation.progress_current > item_list.len() as u64
        || matches!(operation.status, OperationStatus::Accepted)
            && (plan.stage != CliBatchStage::Review
                || !operation.cancellable
                || operation.cancel_requested
                || !matches!(
                    operation.phase,
                    Some(crate::domain::operation::OperationPhase::WaitingUser)
                )
                || !item_list
                    .iter()
                    .any(|item| item.item.status == CliBatchItemStatus::Ready))
        || matches!(operation.status, OperationStatus::CancelRequested)
            && (!operation.cancel_requested || operation.cancellable)
        || matches!(
            operation.status,
            OperationStatus::Completed
                | OperationStatus::Cancelled
                | OperationStatus::Failed
                | OperationStatus::RecoveryRequired
        ) && operation.cancellable
        || plan.stage == CliBatchStage::Review
            && item_list.iter().any(|item| {
                matches!(
                    item.item.status,
                    CliBatchItemStatus::Running | CliBatchItemStatus::Completed
                )
            })
    {
        return Err(CommandError::conflict("CLI 批次阶段与进度不一致"));
    }
    if matches!(operation.status, OperationStatus::Completed)
        && item_list.iter().any(|item| {
            !matches!(
                item.item.status,
                CliBatchItemStatus::Completed | CliBatchItemStatus::UpToDate
            )
        })
    {
        return Err(CommandError::conflict("CLI 批次不可伪报全部成功"));
    }
    Ok(CliBatchView {
        operation,
        revision: 0,
        stage: plan.stage,
        item_list,
    })
}

impl Database {
    pub(crate) fn create_cli_batch(
        &self,
        request: &CliBatchReviewRequest,
    ) -> Result<CliBatchView, CommandError> {
        request.validate()?;
        self.transaction(|connection|{
            let exists:bool=connection.query_row("SELECT EXISTS(SELECT 1 FROM operations WHERE operation_id=?1)",[request.operation_id.to_string()],|row|row.get(0))?;
            if exists {
                let plan=read_plan(connection,request.operation_id)?;
                if plan.item_list.iter().map(|item|item.executable).collect::<Vec<_>>()!=request.executable_list {return Err(CommandError::new(ErrorCode::OperationIdConflict,"CLI 批次原工具顺序不同"));}
                return view(connection,request.operation_id,plan);
            }
            let count:i64=connection.query_row("SELECT COUNT(*) FROM operations WHERE operation_kind='cli' AND json_extract(cursor_json,'$.action')=?1 AND status IN ('accepted','running','cancel_requested','recovery_required')",[CLI_BATCH_ACTION],|row|row.get(0))?;
            if count>=10{return Err(CommandError::new(ErrorCode::LockBusy,"待处理 CLI 批次达到上限"));}
            let plan=CliBatchPlan{action:CLI_BATCH_ACTION.into(),stage:CliBatchStage::Review,item_list:request.executable_list.iter().map(|tool|CliBatchItem{executable:*tool,operation_id:Uuid::new_v4(),status:CliBatchItemStatus::PendingReview,error_code:None,no_update:None}).collect()};
            let now=unix_millis()?;
            connection.execute("INSERT INTO operations(operation_id,operation_kind,owner_kind,status,phase,cancellable,progress_total,cursor_json,created_at,updated_at) VALUES(?1,'cli','app','running','preparing',1,?2,?3,?4,?4)",params![request.operation_id.to_string(),plan.item_list.len(),serde_json::to_string(&plan).map_err(|_|CommandError::internal("CLI 批次编码失败"))?,now])?;
            view(connection,request.operation_id,plan)
        })
    }
    pub(crate) fn cli_batch_status(&self, id: Uuid) -> Result<CliBatchView, CommandError> {
        if id.get_version_num() != 4 {
            return Err(CommandError::invalid("CLI 批次需要 UUID v4"));
        }
        self.transaction(|connection| view(connection, id, read_plan(connection, id)?))
    }
    pub(crate) fn cli_batch_list(
        &self,
        cursor: Option<Uuid>,
        limit: usize,
        pending_only: bool,
    ) -> Result<crate::domain::Page<CliBatchView>, CommandError> {
        if !(1..=50).contains(&limit) || cursor.is_some_and(|id| id.get_version_num() != 4) {
            return Err(CommandError::invalid("CLI 批次列表参数无效"));
        }
        self.transaction(|connection|{
            let before=if let Some(id)=cursor{read_plan(connection,id)?;connection.query_row("SELECT created_at FROM operations WHERE operation_id=?1",[id.to_string()],|row|row.get::<_,i64>(0))?}else{i64::MAX};
            let mut statement=connection.prepare("SELECT operation_id FROM operations WHERE operation_kind='cli' AND owner_kind='app' AND owner_id IS NULL AND json_extract(cursor_json,'$.action')=?1 AND (?5=0 OR status IN ('accepted','running','cancel_requested','recovery_required')) AND (?2 IS NULL OR created_at<?3 OR (created_at=?3 AND operation_id<?2)) ORDER BY created_at DESC,operation_id DESC LIMIT ?4")?;
            let mut id_list=statement.query_map(params![CLI_BATCH_ACTION,cursor.map(|id|id.to_string()),before,limit+1,pending_only],|row|row.get::<_,String>(0))?.collect::<Result<Vec<_>,_>>()?;
            let has_more=id_list.len()>limit;id_list.truncate(limit);
            let item_list=id_list.into_iter().map(|value|{let id=Uuid::parse_str(&value).map_err(|_|CommandError::conflict("CLI 批次ID损坏"))?;view(connection,id,read_plan(connection,id)?)}).collect::<Result<Vec<_>,CommandError>>()?;
            Ok(crate::domain::Page{next_cursor:if has_more{item_list.last().map(|item|item.operation.operation_id.to_string())}else{None},items:item_list,has_more})
        })
    }
    pub(crate) fn begin_cli_batch(
        &self,
        request: &CliManagedInstallRequest,
        resume: bool,
    ) -> Result<CliBatchView, CommandError> {
        request.validate()?;
        if request.expected_revision != 0 {
            return Err(CommandError::new(
                ErrorCode::OperationIdConflict,
                "CLI 批次原修订不同",
            ));
        }
        self.transaction(|connection|{
            let mut plan=read_plan(connection,request.operation_id)?;
            let operation=read_operation_metadata(connection,request.operation_id)?;
            if matches!(operation.status,OperationStatus::Completed|OperationStatus::Cancelled){return view(connection,request.operation_id,plan);}
            if resume {if !matches!(operation.status,OperationStatus::RecoveryRequired){return Err(CommandError::conflict("CLI 批次当前不可恢复"));}}
            else {
                if !matches!(operation.status,OperationStatus::Accepted) || plan.stage!=CliBatchStage::Review {return Err(CommandError::conflict("CLI 批次尚未完成审查"));}
                plan.stage=CliBatchStage::Apply;
            }
            if operation.cancel_requested {return Err(CommandError::conflict("已取消批次不能继续执行"));}
            save_plan(connection,request.operation_id,&plan)?;
            let count=plan.item_list.iter().filter(|item|if plan.stage==CliBatchStage::Review{item.status!=CliBatchItemStatus::PendingReview}else{!matches!(item.status,CliBatchItemStatus::PendingReview|CliBatchItemStatus::Ready|CliBatchItemStatus::Running)}).count();
            connection.execute("UPDATE operations SET status='running',phase='preparing',cancellable=1,progress_current=?3,recovery_state='none',error_code=NULL,completed_at=NULL,updated_at=?2 WHERE operation_id=?1",params![request.operation_id.to_string(),unix_millis()?,count])?;
            view(connection,request.operation_id,plan)
        })
    }
    pub(crate) fn set_cli_batch_item(
        &self,
        id: Uuid,
        child: Uuid,
        status: CliBatchItemStatus,
        error: Option<ErrorCode>,
    ) -> Result<(), CommandError> {
        self.transaction(|connection| {
            let mut plan = read_plan(connection, id)?;
            if !matches!(
                read_operation_metadata(connection, id)?.status,
                OperationStatus::Running
                    | OperationStatus::CancelRequested
                    | OperationStatus::RecoveryRequired
            ) {
                return Err(CommandError::conflict("CLI 批次已停止，不能改写逐项结果"));
            }
            let item = plan
                .item_list
                .iter_mut()
                .find(|item| item.operation_id == child)
                .ok_or_else(|| CommandError::conflict("CLI 批次子任务不同"))?;
            if matches!(
                item.status,
                CliBatchItemStatus::Completed
                    | CliBatchItemStatus::UpToDate
                    | CliBatchItemStatus::Unsupported
            ) && status != item.status
            {
                return Err(CommandError::conflict("不能覆盖已冻结逐项结果"));
            }
            if status == CliBatchItemStatus::UpToDate {
                return Err(CommandError::conflict("无需升级必须先核对原选用与证据"));
            }
            item.status = status;
            item.error_code = error;
            item.no_update = None;
            let count = plan
                .item_list
                .iter()
                .filter(|item| {
                    !matches!(
                        item.status,
                        CliBatchItemStatus::PendingReview | CliBatchItemStatus::Running
                    ) && (plan.stage == CliBatchStage::Review
                        || item.status != CliBatchItemStatus::Ready)
                })
                .count();
            save_plan(connection, id, &plan)?;
            connection.execute(
                "UPDATE operations SET progress_current=?2 WHERE operation_id=?1",
                params![id.to_string(), count],
            )?;
            view(connection, id, plan)?;
            Ok(())
        })
    }
    pub(crate) fn record_cli_batch_no_update(
        &self,
        id: Uuid,
        child: Uuid,
        snapshot: &crate::domain::cli_managed::CliSelectedRelease,
        latest: &crate::domain::cli_artifact::CodexWindowsRelease,
    ) -> Result<(), CommandError> {
        latest.validate()?;
        self.transaction(|connection| {
            let mut plan = read_plan(connection, id)?;
            let operation = read_operation_metadata(connection, id)?;
            if plan.stage != CliBatchStage::Review
                || !matches!(operation.status, OperationStatus::Running)
                || operation.cancel_requested
                || super::cli_activation_repository::read_selection(connection)?
                    != snapshot.selection
            {
                return Err(CommandError::conflict(
                    "CLI 原选用或批次状态已变化，请重新审查",
                ));
            }
            let current = snapshot
                .release
                .as_ref()
                .ok_or_else(|| CommandError::conflict("CLI 原发行清单缺失"))?;
            let selected = snapshot
                .selection
                .selection
                .as_ref()
                .ok_or_else(|| CommandError::conflict("CLI 原选用缺失"))?;
            if super::cli_activation_repository::ready_release(
                connection,
                selected.artifact_operation_id,
            )? != *current
                || semver::Version::parse(&latest.version)
                    .map_err(|_| CommandError::conflict("官方版本无效"))?
                    > semver::Version::parse(&current.version)
                        .map_err(|_| CommandError::conflict("当前版本无效"))?
            {
                return Err(CommandError::conflict("CLI 无更新审查不成立"));
            }
            let item = plan
                .item_list
                .iter_mut()
                .find(|item| {
                    item.operation_id == child
                        && item.executable == CliExecutable::Codex
                        && item.status == CliBatchItemStatus::PendingReview
                })
                .ok_or_else(|| CommandError::conflict("CLI 无更新子身份不同"))?;
            item.status = CliBatchItemStatus::UpToDate;
            item.no_update = Some(CliBatchNoUpdate {
                selection: snapshot.selection.clone(),
                current_version: current.version.clone(),
                latest_version: latest.version.clone(),
                checked_at: unix_millis()?,
            });
            save_plan(connection, id, &plan)?;
            view(connection, id, plan)?;
            Ok(())
        })
    }
    pub(crate) fn finish_cli_batch(&self, id: Uuid) -> Result<CliBatchView, CommandError> {
        self.transaction(|connection|{
            let mut plan=read_plan(connection,id)?;let operation=read_operation_metadata(connection,id)?;
            if matches!(operation.status,OperationStatus::Completed|OperationStatus::Cancelled|OperationStatus::Failed){return view(connection,id,plan);}
            // 与取消意图在同一事务收尾，防止最后一次检查之后到达的取消留下可执行子审查。
            if operation.cancel_requested {
                for item in &mut plan.item_list {
                    if matches!(item.status,CliBatchItemStatus::Completed|CliBatchItemStatus::UpToDate|CliBatchItemStatus::Unsupported){continue;}
                    let state:Option<String>=connection.query_row("SELECT status FROM operations WHERE operation_id=?1",[item.operation_id.to_string()],|row|row.get(0)).optional()?;
                    if state.as_deref()==Some("completed"){item.status=CliBatchItemStatus::Completed;item.error_code=None;}
                    else if !matches!(state.as_deref(),Some("running"|"cancel_requested")) {
                        if matches!(state.as_deref(),Some("accepted"|"recovery_required")){connection.execute("UPDATE operations SET status='cancelled',phase='completed',cancellable=0,cancel_requested=1,error_code='cancelled',completed_at=?2,updated_at=?2 WHERE operation_id=?1",params![item.operation_id.to_string(),unix_millis()?])?;}
                        item.status=CliBatchItemStatus::Cancelled;item.error_code=Some(ErrorCode::Cancelled);item.no_update=None;
                    }
                }
                save_plan(connection,id,&plan)?;
            }
            let mut needs_recovery=false;
            for item in &plan.item_list {
                if matches!(item.status,CliBatchItemStatus::Running|CliBatchItemStatus::PendingReview){needs_recovery=true;}
                if connection.query_row("SELECT EXISTS(SELECT 1 FROM operations WHERE operation_id=?1 AND status IN ('running','cancel_requested'))",[item.operation_id.to_string()],|row|row.get::<_,bool>(0))?{needs_recovery=true;}
                if item.status==CliBatchItemStatus::Failed && connection.query_row("SELECT EXISTS(SELECT 1 FROM operations WHERE operation_id=?1 AND status='recovery_required')",[item.operation_id.to_string()],|row|row.get::<_,bool>(0))?{needs_recovery=true;}
            }
            let all_completed=plan.item_list.iter().all(|item|matches!(item.status,CliBatchItemStatus::Completed|CliBatchItemStatus::UpToDate));
            let awaiting=plan.stage==CliBatchStage::Review && plan.item_list.iter().any(|item|item.status==CliBatchItemStatus::Ready);
            let status=if needs_recovery{"recovery_required"}else if operation.cancel_requested{"cancelled"}else if awaiting{"accepted"}else if all_completed{"completed"}else{"failed"};
            let phase=match status{"accepted"=>"waiting_user","recovery_required"=>"recovery_required","failed"=>"failed",_=>"completed"};
            let count=plan.item_list.iter().filter(|item|!matches!(item.status,CliBatchItemStatus::PendingReview|CliBatchItemStatus::Running)).count();
            connection.execute("UPDATE operations SET status=?2,phase=?3,cancellable=?4,progress_current=?5,recovery_state=?6,error_code=?7,completed_at=?8,updated_at=?9 WHERE operation_id=?1",params![id.to_string(),status,phase,status=="accepted",count,if needs_recovery{"required"}else{"none"},if status=="failed"{Some("conflict")}else{None},if ["failed","completed","cancelled"].contains(&status){Some(unix_millis()?)}else{None},unix_millis()?])?;
            view(connection,id,plan)
        })
    }
    pub(crate) fn cancel_cli_batch(&self, id: Uuid) -> Result<CliBatchView, CommandError> {
        self.transaction(|connection|{
            let plan=read_plan(connection,id)?;let operation=read_operation_metadata(connection,id)?;
            if matches!(operation.status,OperationStatus::Cancelled){return view(connection,id,plan);}
            if !matches!(operation.status,OperationStatus::Accepted|OperationStatus::Running|OperationStatus::CancelRequested|OperationStatus::RecoveryRequired){return Err(CommandError::conflict("CLI 批次当前不可取消"));}
            connection.execute("UPDATE operations SET cancel_requested=1,status='cancel_requested',phase='cancelling',cancellable=0,updated_at=?2 WHERE operation_id=?1",params![id.to_string(),unix_millis()?])?;
            view(connection,id,plan)
        })
    }
    pub(crate) fn fail_cli_batch(&self, id: Uuid) -> Result<(), CommandError> {
        self.transaction(|connection|{read_plan(connection,id)?;connection.execute("UPDATE operations SET status='recovery_required',phase='recovery_required',cancellable=0,recovery_state='required',error_code='internal',updated_at=?2 WHERE operation_id=?1 AND status IN ('running','cancel_requested')",params![id.to_string(),unix_millis()?])?;Ok(())})
    }
    pub(crate) fn recover_cli_batches(&self) -> Result<usize, CommandError> {
        self.transaction(|connection|Ok(connection.execute("UPDATE operations SET status='recovery_required',phase='recovery_required',cancellable=0,recovery_state='required',error_code='upstream_unavailable',updated_at=?1 WHERE operation_kind='cli' AND owner_kind='app' AND status IN ('running','cancel_requested') AND json_extract(cursor_json,'$.action')=?2",params![unix_millis()?,CLI_BATCH_ACTION])?))
    }
}
