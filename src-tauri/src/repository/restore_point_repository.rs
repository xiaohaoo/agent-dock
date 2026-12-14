use super::{Database, backup_repository::read_backup};
use crate::domain::{CommandError, ErrorCode, ToolId, backup::*, unix_millis};
use rusqlite::{Connection, OptionalExtension, params};
use uuid::Uuid;

struct RestorePointTarget {
    tool_id: String,
    phase: String,
    source_hash: String,
    plan_list: Vec<ToolRestorePointPlan>,
}

fn read_target(
    connection: &Connection,
    operation_id: Uuid,
    file_path: &str,
) -> Result<RestorePointTarget, CommandError> {
    let row = connection.query_row(
        "SELECT f.tool_id,p.phase,f.before_hash,f.backup_plan_json FROM pending_operations p JOIN pending_operation_files f ON f.operation_id=p.operation_id WHERE p.operation_id=?1 AND f.file_path=?2",
        params![operation_id.to_string(), file_path],
        |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, Option<String>>(2)?, row.get::<_, String>(3)?)),
    ).optional()?.ok_or_else(|| CommandError::not_found("必须先登记配置 pending 和目标文件，才能创建恢复点"))?;
    super::config_operation_repository::validate_config_file_owner(
        connection,
        operation_id,
        file_path,
        &row.0,
    )?;
    let source_hash = row
        .2
        .ok_or_else(|| CommandError::invalid("原文件不存在时应记录不存在状态，不创建恢复点"))?;
    let plan_list: Vec<ToolRestorePointPlan> = serde_json::from_str(&row.3).map_err(|_| {
        CommandError::new(ErrorCode::BackupUnavailable, "pending 恢复点计划无法读取")
    })?;
    let mut backup_id_set = std::collections::HashSet::new();
    let mut backup_type_set = std::collections::HashSet::new();
    for plan in &plan_list {
        plan.validate()?;
        if plan.operation_id != operation_id
            || plan.tool_id.as_str() != row.0
            || !backup_id_set.insert(plan.backup_id)
            || !backup_type_set.insert(plan.backup_type.as_str())
        {
            return Err(CommandError::new(
                ErrorCode::BackupUnavailable,
                "恢复点计划与配置操作不符",
            ));
        }
    }
    Ok(RestorePointTarget {
        tool_id: row.0,
        phase: row.1,
        source_hash,
        plan_list,
    })
}

fn save_plan_list(
    connection: &Connection,
    operation_id: Uuid,
    file_path: &str,
    plan_list: &[ToolRestorePointPlan],
) -> Result<(), CommandError> {
    let json = serde_json::to_string(plan_list)
        .map_err(|_| CommandError::internal("恢复点计划编码失败"))?;
    let changed = connection.execute("UPDATE pending_operation_files SET backup_plan_json=?3 WHERE operation_id=?1 AND file_path=?2", params![operation_id.to_string(), file_path, json])?;
    if changed != 1 {
        return Err(CommandError::conflict("配置 pending 目标已变化"));
    }
    Ok(())
}

impl Database {
    pub fn has_tool_first_write_restore_point(
        &self,
        tool_id: &ToolId,
        path_id: &str,
    ) -> Result<bool, CommandError> {
        if path_id.is_empty() {
            return Err(CommandError::invalid("工具配置路径标识不能为空"));
        }
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        Ok(connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM backup_records WHERE backup_type='tool_first_write' AND tool_id=?1 AND source_path_id=?2 AND storage_format='encrypted' AND key_wrap_mode='keychain' AND verified_at IS NOT NULL)",
            rusqlite::params![tool_id.as_str(), path_id],
            |row| row.get(0),
        )?)
    }

    pub fn plan_tool_restore_point(
        &self,
        candidate: &ToolRestorePointPlan,
        file_path: &str,
    ) -> Result<(ToolRestorePointPlan, String), CommandError> {
        candidate.validate()?;
        self.transaction(|transaction| {
            let mut target = read_target(transaction, candidate.operation_id, file_path)?;
            if target.tool_id != candidate.tool_id.as_str() {
                return Err(CommandError::conflict("恢复点工具不属于配置操作"));
            }
            if let Some(existing) = target
                .plan_list
                .iter()
                .find(|plan| plan.backup_type == candidate.backup_type)
            {
                if existing.path_id != candidate.path_id {
                    return Err(CommandError::conflict("恢复点路径身份已变化"));
                }
                return Ok((existing.clone(), target.source_hash));
            }
            if target.phase != "preparing" {
                return Err(CommandError::conflict(
                    "只能在 preparing 阶段登记新的恢复点计划",
                ));
            }
            target.plan_list.push(candidate.clone());
            save_plan_list(
                transaction,
                candidate.operation_id,
                file_path,
                &target.plan_list,
            )?;
            Ok((candidate.clone(), target.source_hash))
        })
    }

    pub fn seal_tool_restore_point_plan(
        &self,
        plan: &ToolRestorePointPlan,
        file_path: &str,
        envelope_hash: &str,
        file_size: u64,
    ) -> Result<ToolRestorePointPlan, CommandError> {
        let mut sealed = plan.clone();
        sealed.envelope_hash = Some(envelope_hash.to_owned());
        sealed.file_size = Some(file_size);
        sealed.validate()?;
        self.transaction(|transaction| {
            let mut target = read_target(transaction, plan.operation_id, file_path)?;
            let existing = target
                .plan_list
                .iter_mut()
                .find(|candidate| candidate.backup_id == plan.backup_id)
                .ok_or_else(|| CommandError::conflict("恢复点计划不存在"))?;
            if existing != plan || (existing.envelope_hash.is_some() && existing != &sealed) {
                return Err(CommandError::conflict(
                    "恢复点计划已变化，不能重建另一份密文",
                ));
            }
            *existing = sealed.clone();
            save_plan_list(transaction, plan.operation_id, file_path, &target.plan_list)?;
            Ok(sealed.clone())
        })
    }

    pub fn tool_restore_point_is_indexed(
        &self,
        plan: &ToolRestorePointPlan,
    ) -> Result<bool, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        Ok(connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM backup_records WHERE id=?1)",
            [plan.backup_id.to_string()],
            |row| row.get(0),
        )?)
    }

    pub fn commit_tool_restore_point(
        &self,
        plan: &ToolRestorePointPlan,
        file_path: &str,
    ) -> Result<BackupView, CommandError> {
        plan.validate()?;
        let hash = plan
            .envelope_hash
            .as_ref()
            .ok_or_else(|| CommandError::new(ErrorCode::BackupUnavailable, "密文指纹未登记"))?;
        let size = plan
            .file_size
            .ok_or_else(|| CommandError::new(ErrorCode::BackupUnavailable, "密文大小未登记"))?;
        self.transaction(|transaction| {
            let target = read_target(transaction, plan.operation_id, file_path)?;
            if !target.plan_list.contains(plan) { return Err(CommandError::conflict("配置 pending 的恢复点计划已变化")); }
            let reference_json = serde_json::to_string(&plan.keychain_ref).map_err(|_| CommandError::internal("备份引用编码失败"))?;
            let now = unix_millis()?;
            transaction.execute("INSERT INTO backup_records(id,backup_type,operation_id,tool_id,source_path_id,backup_path,content_hash,file_size,storage_format,envelope_version,key_wrap_mode,keychain_ref_json,verified_at,created_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,'encrypted',1,'keychain',?9,?10,?10) ON CONFLICT(id) DO NOTHING", params![plan.backup_id.to_string(), plan.backup_type.as_str(), plan.operation_id.to_string(), plan.tool_id.as_str(), plan.path_id, plan.relative_path(), hash, size as i64, reference_json, now])?;
            let matches: bool = transaction.query_row("SELECT backup_type=?2 AND operation_id=?3 AND tool_id=?4 AND source_path_id=?5 AND backup_path=?6 AND content_hash=?7 AND file_size=?8 AND storage_format='encrypted' AND envelope_version=1 AND key_wrap_mode='keychain' AND keychain_ref_json=?9 AND verified_at IS NOT NULL FROM backup_records WHERE id=?1", params![plan.backup_id.to_string(), plan.backup_type.as_str(), plan.operation_id.to_string(), plan.tool_id.as_str(), plan.path_id, plan.relative_path(), hash, size as i64, reference_json], |row| row.get(0))?;
            if !matches { return Err(CommandError::new(ErrorCode::BackupUnavailable, "恢复点索引与已验证文件不一致")); }
            if plan.backup_type == ToolRestorePointKind::OperationRollback {
                let changed = transaction.execute("UPDATE pending_operation_files SET rollback_backup_id=?3 WHERE operation_id=?1 AND file_path=?2 AND (rollback_backup_id IS NULL OR rollback_backup_id=?3)", params![plan.operation_id.to_string(), file_path, plan.backup_id.to_string()])?;
                if changed != 1 { return Err(CommandError::conflict("配置回滚点已变化")); }
            }
            Ok(transaction.query_row("SELECT id,backup_type,operation_id,source_path_id,content_hash,file_size,storage_format,key_wrap_mode,verified_at,created_at FROM backup_records WHERE id=?1", [plan.backup_id.to_string()], read_backup)?)
        })
    }

    pub fn pending_tool_restore_points(
        &self,
    ) -> Result<Vec<(String, ToolRestorePointPlan, String)>, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let mut statement = connection.prepare("SELECT f.operation_id,f.file_path FROM pending_operation_files f JOIN pending_operations p ON p.operation_id=f.operation_id WHERE f.backup_plan_json<>'[]' ORDER BY f.operation_id,f.file_path")?;
        let row_list = statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let mut pending_list = Vec::new();
        for (operation_id, file_path) in row_list {
            let operation_id = Uuid::parse_str(&operation_id)
                .map_err(|_| CommandError::internal("配置 pending ID 无效"))?;
            let target = read_target(&connection, operation_id, &file_path)?;
            for plan in target.plan_list {
                pending_list.push((file_path.clone(), plan, target.source_hash.clone()));
            }
        }
        Ok(pending_list)
    }

    pub fn mark_tool_restore_point_failure(
        &self,
        operation_id: Uuid,
        error: &CommandError,
    ) -> Result<(), CommandError> {
        let error_code = serde_json::to_value(&error.code)
            .map_err(|_| CommandError::internal("备份错误编码失败"))?;
        self.transaction(|transaction| {
            let now = unix_millis()?;
            transaction.execute("UPDATE pending_operations SET phase='recovery_required',updated_at=?2 WHERE operation_id=?1", params![operation_id.to_string(), now])?;
            transaction.execute("UPDATE operations SET phase='recovery_required',status='recovery_required',recovery_state='required',error_code=?2,error_message='恢复点未确认可用，已停止配置发布',updated_at=?3 WHERE operation_id=?1", params![operation_id.to_string(), error_code.as_str(), now])?;
            Ok(())
        })
    }
}
