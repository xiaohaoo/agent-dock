use super::Database;
use crate::domain::{
    CommandError, ErrorCode,
    portable_preview::{fingerprint, metadata_fingerprint},
    portable_resource_stage::{PortableResourceStagePlan, PortableStagedFile},
    unix_millis,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Cursor {
    action: String,
    request_sha256: String,
    plan: PortableResourceStagePlan,
}

impl Database {
    pub(crate) fn begin_portable_resource_stage(
        &self,
        candidate: &PortableResourceStagePlan,
    ) -> Result<PortableResourceStagePlan, CommandError> {
        candidate.validate()?;
        self.transaction(|transaction| {
            let exists: bool = transaction.query_row(
                "SELECT EXISTS(SELECT 1 FROM operations WHERE operation_id=?1)",
                [candidate.operation_id.to_string()], |row| row.get(0))?;
            if exists {
                let plan = read(transaction, candidate.operation_id)?;
                if plan.request_sha256()? != candidate.request_sha256()? {
                    return Err(CommandError::new(ErrorCode::OperationIdConflict, "资源暂存操作 ID 已绑定其他输入"));
                }
                return Ok(plan);
            }
            require_baseline(transaction, candidate)?;
            let now = unix_millis()?;
            transaction.execute(
                "INSERT INTO operations(operation_id,operation_kind,owner_kind,phase,status,cancellable,progress_current,progress_total,recovery_state,cursor_json,created_at,updated_at) VALUES(?1,'sync','app','preparing','running',1,0,?2,'pending',?3,?4,?4)",
                params![candidate.operation_id.to_string(),candidate.file_count(),encode(candidate)?,now])?;
            Ok(candidate.clone())
        })
    }

    pub(crate) fn portable_resource_stage_plan(
        &self,
        operation_id: Uuid,
    ) -> Result<PortableResourceStagePlan, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        read(&connection, operation_id)
    }

    pub(crate) fn portable_resource_stage_checkpoint(
        &self,
        operation_id: Uuid,
    ) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            let plan = read(transaction, operation_id)?;
            require_not_cancelled(transaction, operation_id)?;
            require_baseline(transaction, &plan)
        })
    }

    pub(crate) fn mark_portable_resource_staged(
        &self,
        operation_id: Uuid,
        skill_id: Uuid,
        file: &PortableStagedFile,
    ) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            let mut plan = read(transaction, operation_id)?;
            require_baseline(transaction, &plan)?;
            let previous = plan.skill_list.iter_mut()
                .find(|skill| skill.skill_id == skill_id)
                .and_then(|skill| skill.file_list.iter_mut().find(|entry| entry.source.relative_path == file.source.relative_path))
                .ok_or_else(|| CommandError::conflict("暂存文件不属于操作"))?;
            if previous != file { return Err(CommandError::conflict("暂存文件登记基线变化")); }
            // 已发布的单份文件即使恰逢取消也登记，随后检查取消，避免丢失恢复进度。
            previous.is_ready = true;
            transaction.execute(
                "UPDATE operations SET cursor_json=?2,progress_current=?3,updated_at=?4 WHERE operation_id=?1",
                params![operation_id.to_string(),encode(&plan)?,plan.ready_count(),unix_millis()?])?;
            Ok(())
        })
    }

    pub(crate) fn finish_portable_resource_stage(
        &self,
        operation_id: Uuid,
        error: Option<&CommandError>,
    ) -> Result<(), CommandError> {
        let cancelled = self.transaction(|transaction| {
            let plan = read(transaction, operation_id)?;
            let requested: bool = transaction.query_row(
                "SELECT cancel_requested OR status='cancelled' FROM operations WHERE operation_id=?1",
                [operation_id.to_string()], |row| row.get(0))?;
            let cancelled = requested || error.is_some_and(|error| matches!(error.code, ErrorCode::Cancelled));
            if error.is_none() && !cancelled {
                require_baseline(transaction, &plan)?;
                if plan.ready_count() != plan.file_count() {
                    return Err(CommandError::conflict("资源尚未全部暂存核验"));
                }
            }
            let (status,phase,recovery) = if cancelled {
                ("cancelled","completed","completed")
            } else if error.is_some() {
                ("recovery_required","recovery_required","required")
            } else {
                ("running","waiting_user","pending")
            };
            let code = if cancelled { Some("cancelled".to_owned()) } else {
                error.map(|error| serde_json::to_value(&error.code)).transpose()
                    .map_err(|_| CommandError::internal("资源暂存错误编码失败"))?
                    .and_then(|value| value.as_str().map(str::to_owned))
            };
            transaction.execute(
                "UPDATE operations SET status=?2,phase=?3,recovery_state=?4,cancellable=CASE WHEN ?2='cancelled' THEN 0 ELSE 1 END,error_code=?5,error_message=NULL,updated_at=?6,completed_at=CASE WHEN ?2='cancelled' THEN ?6 ELSE NULL END WHERE operation_id=?1",
                params![operation_id.to_string(),status,phase,recovery,code,unix_millis()?])?;
            Ok(cancelled)
        })?;
        if cancelled {
            Err(cancelled_error())
        } else {
            Ok(())
        }
    }

    pub(crate) fn recover_portable_resource_stages(&self) -> Result<usize, CommandError> {
        self.transaction(|transaction| Ok(transaction.execute(
            "UPDATE operations SET status='recovery_required',phase='recovery_required',recovery_state='required',error_code='recovery_required',error_message=NULL,updated_at=?1 WHERE operation_kind='sync' AND owner_kind='app' AND json_extract(cursor_json,'$.action')='portable_resource_stage' AND status IN ('accepted','running','cancel_requested')",
            [unix_millis()?])?))
    }
}

pub(super) fn read(
    connection: &Connection,
    operation_id: Uuid,
) -> Result<PortableResourceStagePlan, CommandError> {
    let plan = read_plan(connection, operation_id)?;
    let cleanup: String = connection.query_row(
        "SELECT cleanup_status FROM operations WHERE operation_id=?1",
        [operation_id.to_string()],
        |row| row.get(0),
    )?;
    if matches!(cleanup.as_str(), "pending" | "completed") {
        return Err(CommandError::new(
            ErrorCode::RecoveryRequired,
            "暂存已预约清理或已清理，不能恢复暂存或用于新发布",
        ));
    }
    Ok(plan)
}

pub(super) fn read_plan(
    connection: &Connection,
    operation_id: Uuid,
) -> Result<PortableResourceStagePlan, CommandError> {
    let encoded: String = connection.query_row(
        "SELECT cursor_json FROM operations WHERE operation_id=?1 AND operation_kind='sync' AND owner_kind='app' AND json_extract(cursor_json,'$.action')='portable_resource_stage'",
        [operation_id.to_string()], |row| row.get(0)).optional()?
        .ok_or_else(|| CommandError::new(ErrorCode::OperationIdConflict,"资源暂存操作不存在或 ID 已被占用"))?;
    if encoded.len() > 16 * 1024 * 1024 {
        return Err(CommandError::invalid("资源暂存计划超出预算"));
    }
    let cursor: Cursor = serde_json::from_str(&encoded)
        .map_err(|_| CommandError::invalid("资源暂存持久化计划无效"))?;
    cursor.plan.validate()?;
    if cursor.action != "portable_resource_stage"
        || cursor.plan.operation_id != operation_id
        || cursor.plan.request_sha256()? != cursor.request_sha256
    {
        return Err(CommandError::conflict("资源暂存计划身份或摘要已变化"));
    }
    Ok(cursor.plan)
}

fn encode(plan: &PortableResourceStagePlan) -> Result<String, CommandError> {
    let encoded = serde_json::to_string(&Cursor {
        action: "portable_resource_stage".into(),
        request_sha256: plan.request_sha256()?,
        plan: plan.clone(),
    })
    .map_err(|_| CommandError::internal("资源暂存计划编码失败"))?;
    if encoded.len() > 16 * 1024 * 1024 {
        return Err(CommandError::invalid("资源暂存计划超出预算"));
    }
    Ok(encoded)
}

fn require_baseline(
    connection: &Connection,
    plan: &PortableResourceStagePlan,
) -> Result<(), CommandError> {
    if metadata_fingerprint(&Database::collect_portable_metadata_in_transaction(
        connection,
    )?)? != plan.source_metadata_sha256
        || fingerprint(&Database::export_credential_inventory_in_transaction(
            connection,
        )?)? != plan.credential_inventory_sha256
    {
        return Err(CommandError::new(
            ErrorCode::ExternalModified,
            "资源暂存的本机元数据或凭据关联已变化",
        ));
    }
    Ok(())
}

fn require_not_cancelled(connection: &Connection, operation_id: Uuid) -> Result<(), CommandError> {
    let cancelled: bool = connection.query_row(
        "SELECT cancel_requested OR status='cancelled' FROM operations WHERE operation_id=?1",
        [operation_id.to_string()],
        |row| row.get(0),
    )?;
    if cancelled {
        Err(cancelled_error())
    } else {
        Ok(())
    }
}

fn cancelled_error() -> CommandError {
    CommandError::new(ErrorCode::Cancelled, "资源暂存已取消，已保存文件继续保留")
}
