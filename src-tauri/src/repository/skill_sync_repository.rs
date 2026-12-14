use super::{Database, skill_repository::read_skill};
use crate::domain::{
    CommandError, ErrorCode, operation::OperationStatusResponse, skill::SkillView, skill_sync::*,
    unix_millis,
};
use rusqlite::{Connection, OptionalExtension, params};
use uuid::Uuid;

impl Database {
    pub fn skill(&self, id: Uuid) -> Result<SkillView, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        read_skill(&connection, id)
    }

    pub(crate) fn skill_sync_plan(
        &self,
        id: Uuid,
    ) -> Result<Option<(SkillSyncPlan, String)>, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        read(&connection, id)
    }

    pub(crate) fn previous_skill_sync(
        &self,
        selection: &SkillSyncSelection,
    ) -> Result<Option<SkillSyncPlan>, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let id: Option<String> = connection.query_row(
            "SELECT operation_id FROM operations WHERE operation_kind='skill_sync' AND owner_id=?1 AND status='committed' AND json_extract(cursor_json,'$.action')='skill_native_sync' AND json_extract(cursor_json,'$.plan.request.preview.selection.toolId')=?2 AND json_extract(cursor_json,'$.plan.request.preview.selection.targetPath')=?3 ORDER BY completed_at DESC,operation_id DESC LIMIT 1",
            params![selection.skill_id.to_string(),selection.tool_id.as_str(),selection.target_path], |row| row.get(0)).optional()?;
        id.map(|id| {
            let id = Uuid::parse_str(&id).map_err(|_| CommandError::internal("同步身份无效"))?;
            read(&connection, id)?
                .map(|(plan, _)| plan)
                .ok_or_else(|| CommandError::internal("同步清单缺失"))
        })
        .transpose()
    }

    pub(crate) fn begin_skill_sync(&self, plan: &SkillSyncPlan) -> Result<(), CommandError> {
        plan.validate()?;
        self.transaction(|transaction| {
            super::portable_resource_publish_repository::require_no_resource_publication(transaction)?;
            require_baseline(transaction, &plan.request.preview.selection)?;
            let now=unix_millis()?;
            transaction.execute("INSERT INTO operations(operation_id,operation_kind,owner_kind,owner_id,phase,status,progress_total,cancellable,recovery_state,cursor_json,created_at,updated_at) VALUES(?1,'skill_sync','skill',?2,'preparing','running',?3,1,'pending',?4,?5,?5)",
                params![plan.request.operation_id.to_string(),plan.request.preview.selection.skill_id.to_string(),plan.request.preview.file_list.len(),encode(plan)?,now])?;
            Ok(())
        })
    }

    pub(crate) fn save_skill_sync_plan(
        &self,
        plan: &SkillSyncPlan,
        phase: &str,
        progress: usize,
    ) -> Result<(), CommandError> {
        plan.validate()?;
        self.transaction(|transaction| {
            let (previous,status) = read(transaction,plan.request.operation_id)?.ok_or_else(||CommandError::not_found("同步操作不存在"))?;
            if !["running","cancel_requested","recovery_required"].contains(&status.as_str())
                || super::skill_request_hash(&previous.request)? != super::skill_request_hash(&plan.request)?
                || previous.root_path != plan.root_path
                || (previous.rollback_started && !plan.rollback_started) {
                return Err(CommandError::conflict("同步计划已结束或身份变化"));
            }
            if plan.publication_started && !previous.publication_started {
                let cancelled:bool=transaction.query_row("SELECT cancel_requested FROM operations WHERE operation_id=?1",[plan.request.operation_id.to_string()],|row|row.get(0))?;
                if cancelled { return Err(CommandError::new(ErrorCode::Cancelled,"同步准备已取消，可回滚清理")); }
                require_baseline(transaction,&plan.request.preview.selection)?;
            }
            transaction.execute("UPDATE operations SET cursor_json=?2,status='running',phase=?3,cancellable=?4,progress_current=?5,recovery_state='pending',error_code=NULL,updated_at=?6 WHERE operation_id=?1",
                params![plan.request.operation_id.to_string(),encode(plan)?,phase,!plan.publication_started && !plan.rollback_started,progress,unix_millis()?])?;
            Ok(())
        })
    }

    pub(crate) fn register_skill_sync_bundle(
        &self,
        plan: &SkillSyncPlan,
        index: usize,
    ) -> Result<(), CommandError> {
        let bundle = &plan.backup_list[index];
        let backup = &bundle.restore_point;
        backup.validate()?;
        self.transaction(|transaction| {
            transaction.execute("INSERT INTO backup_records(id,backup_type,operation_id,tool_id,source_path_id,backup_path,content_hash,file_size,storage_format,envelope_version,key_wrap_mode,keychain_ref_json,verified_at,created_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,'encrypted',1,'keychain',?9,?10,?10) ON CONFLICT(id) DO NOTHING",params![backup.backup_id.to_string(),backup.backup_type.as_str(),backup.operation_id.to_string(),backup.tool_id.as_str(),backup.path_id,backup.relative_path(),backup.envelope_hash,backup.file_size,serde_json::to_string(&backup.keychain_ref).map_err(|_|CommandError::internal("引用编码失败"))?,unix_millis()?])?;
            Ok(())
        })
    }

    pub(crate) fn finish_skill_sync(
        &self,
        plan: &SkillSyncPlan,
        rollback: bool,
    ) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            let (_,status)=read(transaction,plan.request.operation_id)?.ok_or_else(||CommandError::not_found("同步操作不存在"))?;
            if !["running","cancel_requested","recovery_required"].contains(&status.as_str()) { return Err(CommandError::conflict("同步已经结束")); }
            if !rollback {
                require_baseline(transaction,&plan.request.preview.selection)?;
                let selection=&plan.request.preview.selection;
                transaction.execute("UPDATE skill_bindings SET sync_status='synced',last_synced_hash=?4,last_synced_at=?5,revision=revision+1 WHERE skill_id=?1 AND tool_id=?2 AND target_path=?3",params![selection.skill_id.to_string(),selection.tool_id.as_str(),selection.target_path,if plan.request.preview.enabled {Some(&plan.request.preview.source_hash)} else {None},unix_millis()?])?;
            }
            transaction.execute("UPDATE operations SET cursor_json=?2,status=?3,phase='completed',recovery_state='completed',cancellable=0,progress_current=progress_total,error_code=NULL,updated_at=?4,completed_at=?4 WHERE operation_id=?1",params![plan.request.operation_id.to_string(),encode(plan)?,if rollback {"rolled_back"} else {"committed"},unix_millis()?])?;
            Ok(())
        })
    }

    pub(crate) fn fail_skill_sync(
        &self,
        id: Uuid,
        error: &CommandError,
    ) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            transaction.execute("UPDATE operations SET status='recovery_required',phase='recovery_required',recovery_state='required',cancellable=0,error_code=?2,error_message=NULL,updated_at=?3 WHERE operation_id=?1 AND status IN ('running','cancel_requested','recovery_required')",params![id.to_string(),serde_json::to_value(&error.code).map_err(|_|CommandError::internal("错误编码失败"))?.as_str(),unix_millis()?])?;
            Ok(())
        })
    }

    pub(crate) fn recover_skill_syncs(&self) -> Result<usize, CommandError> {
        self.transaction(|transaction| Ok(transaction.execute("UPDATE operations SET status='recovery_required',phase='recovery_required',recovery_state='required',cancellable=0,updated_at=?1 WHERE operation_kind='skill_sync' AND json_extract(cursor_json,'$.action')='skill_native_sync' AND status IN ('running','cancel_requested')",[unix_millis()?])?))
    }

    pub fn skill_sync_pending(&self) -> Result<Vec<SkillSyncRecoveryRequest>, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let mut statement=connection.prepare("SELECT operation_id FROM operations WHERE operation_kind='skill_sync' AND json_extract(cursor_json,'$.action')='skill_native_sync' AND status IN ('running','cancel_requested','recovery_required') ORDER BY created_at LIMIT 100")?;
        let id_list = statement
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        id_list
            .into_iter()
            .map(|id| {
                let id =
                    Uuid::parse_str(&id).map_err(|_| CommandError::internal("操作身份无效"))?;
                let (plan, _) =
                    read(&connection, id)?.ok_or_else(|| CommandError::not_found("计划缺失"))?;
                Ok(SkillSyncRecoveryRequest {
                    operation_id: id,
                    selection: plan.request.preview.selection,
                    rollback: plan.rollback_started,
                    confirm: true,
                })
            })
            .collect()
    }

    pub fn skill_native_sync_status(
        &self,
        id: Uuid,
        selection: &SkillSyncSelection,
    ) -> Result<OperationStatusResponse, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let (plan, _) =
            read(&connection, id)?.ok_or_else(|| CommandError::not_found("同步操作不存在"))?;
        if plan.request.preview.selection != *selection {
            return Err(CommandError::conflict(
                "操作的 Skill、工具、路径或修订归属不符",
            ));
        }
        super::read_operation_status(&connection, id)
    }

    pub fn skill_native_sync_record(
        &self,
        id: Uuid,
        skill_id: Uuid,
        tool_id: crate::domain::ToolId,
        target_path: &str,
    ) -> Result<SkillSyncRecoveryRequest, CommandError> {
        let (plan, _) = self
            .skill_sync_plan(id)?
            .ok_or_else(|| CommandError::not_found("同步操作尚未登记或不存在"))?;
        let selection = plan.request.preview.selection;
        if selection.skill_id != skill_id
            || selection.tool_id != tool_id
            || selection.target_path != target_path
        {
            return Err(CommandError::conflict(
                "同步记录的工具、路径或 Skill 归属不符",
            ));
        }
        Ok(SkillSyncRecoveryRequest {
            operation_id: id,
            selection,
            rollback: plan.rollback_started,
            confirm: true,
        })
    }
}

fn require_baseline(
    connection: &Connection,
    selection: &SkillSyncSelection,
) -> Result<(), CommandError> {
    let skill = read_skill(connection, selection.skill_id)?;
    if skill.revision != selection.expected_skill_revision
        || !skill.binding_list.iter().any(|binding| {
            binding.tool_id == selection.tool_id
                && binding.target_path == selection.target_path
                && binding.revision == selection.expected_binding_revision
        })
    {
        return Err(CommandError::conflict("Skill 或工具绑定已变化，请重新加载"));
    }
    Ok(())
}
fn encode(plan: &SkillSyncPlan) -> Result<String, CommandError> {
    serde_json::to_string(&serde_json::json!({"action":"skill_native_sync","plan":plan,"requestHash":super::skill_request_hash(&plan.request)?})).map_err(|_|CommandError::internal("同步计划编码失败"))
}
fn read(
    connection: &Connection,
    id: Uuid,
) -> Result<Option<(SkillSyncPlan, String)>, CommandError> {
    let row: Option<(String, String, String)> = connection
        .query_row(
            "SELECT cursor_json,status,operation_kind FROM operations WHERE operation_id=?1",
            [id.to_string()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    let Some((encoded, status, kind)) = row else {
        return Ok(None);
    };
    // 三份文件清单与差异列表可超过 16 MiB；覆盖 10000 文件、512 字节相对路径
    // 的合法上界，避免已经登记的操作因读取预算过小而失去恢复入口。
    if encoded.len() > 64 * 1024 * 1024 {
        return Err(CommandError::invalid("同步计划过大"));
    }
    let value: serde_json::Value =
        serde_json::from_str(&encoded).map_err(|_| CommandError::internal("同步计划无法读取"))?;
    if kind != "skill_sync" || value["action"] != "skill_native_sync" {
        return Err(CommandError::new(
            ErrorCode::OperationIdConflict,
            "操作 ID 已被其他任务占用",
        ));
    }
    let plan: SkillSyncPlan = serde_json::from_value(value["plan"].clone())
        .map_err(|_| CommandError::internal("同步计划类型无效"))?;
    if plan.version != 1
        || plan.request.operation_id != id
        || value["requestHash"] != super::skill_request_hash(&plan.request)?
    {
        return Err(CommandError::conflict("同步计划身份或版本变化"));
    }
    plan.validate()?;
    Ok(Some((plan, status)))
}
