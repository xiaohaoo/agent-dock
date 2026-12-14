use super::Database;
use crate::domain::{CommandError, ErrorCode, ToolId, backup::ToolRestorePointPlan, unix_millis};
use rusqlite::{OptionalExtension, params};
use serde_json::Value;
use uuid::Uuid;

pub(crate) const MAX_PROJECT_FILES: usize = 10_004;

/// 配置发布前登记的单文件计划。实际路径只在仓储内部保存，跨 IPC 的状态读取会转换为 path_id。
#[derive(Debug, Clone)]
pub(crate) struct ConfigPendingFile {
    pub tool_id: ToolId,
    pub file_path: String,
    pub before_hash: Option<String>,
    pub after_hash: String,
    pub temp_path: Option<String>,
    pub rollback_temp_path: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) enum ConfigPendingOwner {
    Tool(ToolId),
    Project(Uuid),
}

#[derive(Debug, Clone)]
pub(crate) struct ConfigPendingPlan {
    pub operation_id: Uuid,
    pub owner: ConfigPendingOwner,
    pub operation_type: String,
    pub request_hash: String,
    pub target_provider_id: Option<Uuid>,
    pub target_state_json: String,
    pub expected_revision: u64,
    pub source_versions_json: String,
    pub file_list: Vec<ConfigPendingFile>,
}

pub(crate) struct ConfigFileRebase<'a> {
    pub file_path: &'a str,
    pub before_hash: &'a str,
    pub after_hash: &'a str,
}

#[derive(Debug, Clone)]
pub(crate) struct ConfigRollbackFile {
    pub tool_id: ToolId,
    pub file_path: String,
    pub before_hash: Option<String>,
    pub after_hash: String,
    pub after_exists: bool,
    pub path_id: Option<String>,
    pub rollback_plan: Option<ToolRestorePointPlan>,
}

#[derive(Debug, Clone)]
pub(crate) struct ConfigRollbackPlan {
    pub operation_id: Uuid,
    pub request_hash: String,
    pub file_list: Vec<ConfigRollbackFile>,
}

impl Database {
    pub(crate) fn hermes_memory_status(
        &self,
        operation_id: Uuid,
    ) -> Result<crate::domain::hermes::HermesMemoryWriteStatus, CommandError> {
        self.transaction(|connection| {
            let cursor: Option<String> = connection.query_row("SELECT cursor_json FROM operations WHERE operation_id=?1 AND operation_kind='config_publish' AND owner_kind='tool' AND owner_id IS NULL",[operation_id.to_string()],|row|row.get(0)).optional()?;
            let cursor: Value = serde_json::from_str(&cursor.ok_or_else(||CommandError::not_found("Hermes 写入操作不存在"))?)
                .map_err(|_|CommandError::conflict("Hermes 写入操作游标损坏"))?;
            let target = &cursor["targetState"];
            let source = &cursor["sourceVersions"];
            let kind: crate::domain::hermes::HermesMemoryKind = serde_json::from_value(target["kind"].clone())
                .map_err(|_|CommandError::conflict("不是 Hermes 记忆写入操作"))?;
            let path_id = format!("hermes/{}",kind.file_name());
            let content_hash = target["afterHash"].as_str().ok_or_else(||CommandError::conflict("Hermes 目标摘要缺失"))?;
            let hash_valid = |hash: &str| hash.len()==64 && hash.bytes().all(|byte|byte.is_ascii_hexdigit());
            let expected_hash: Option<String> = serde_json::from_value(target.get("beforeHash").cloned().ok_or_else(||CommandError::conflict("旧版 Hermes 操作未保留原文件身份，请从工具配置恢复"))?)
                .map_err(|_|CommandError::conflict("Hermes 原文件摘要无效"))?;
            if target["pathId"].as_str()!=Some(path_id.as_str()) || source["pathId"].as_str()!=Some(path_id.as_str()) || source["verifiedVersion"].as_str()!=Some("0.22.2") || !hash_valid(content_hash) || expected_hash.as_deref().is_some_and(|hash|!hash_valid(hash)) || cursor["requestHash"].as_str().is_none_or(|hash|!hash_valid(hash)) {
                return Err(CommandError::conflict("Hermes 原任务身份或摘要不一致"));
            }
            let operation = super::read_operation_metadata(connection,operation_id)?;
            let metadata: Option<(String,String,Option<String>)> = connection.query_row("SELECT tool_id,request_hash,NULL FROM pending_operations WHERE operation_id=?1 AND operation_type='tool_config_publish' AND target_provider_id IS NULL UNION ALL SELECT tool_id,request_hash,result FROM config_operation_results WHERE operation_id=?1",[operation_id.to_string()],|row|Ok((row.get(0)?,row.get(1)?,row.get(2)?))).optional()?;
            let Some((tool,request_hash,result))=metadata else { return Err(CommandError::conflict("Hermes 原任务收据或pending缺失")); };
            if tool!="hermes" || cursor["requestHash"].as_str()!=Some(request_hash.as_str()) { return Err(CommandError::conflict("Hermes 原任务归属或请求摘要不一致")); }
            use crate::domain::operation::OperationStatus;
            let terminal=matches!(operation.status,OperationStatus::Committed|OperationStatus::RolledBack|OperationStatus::NotPublished);
            let expected_result=match operation.status {OperationStatus::Committed=>Some("committed"),OperationStatus::RolledBack=>Some("rolled_back"),OperationStatus::NotPublished=>Some("not_published"),_=>None};
            if terminal != result.is_some() || result.as_deref()!=expected_result || !matches!(operation.status,OperationStatus::Accepted|OperationStatus::Running|OperationStatus::RecoveryRequired|OperationStatus::Committed|OperationStatus::RolledBack|OperationStatus::NotPublished) { return Err(CommandError::conflict("Hermes 原操作状态与收据不一致")); }
            if !terminal && (operation.files.len()!=1 || operation.files[0].before_hash!=expected_hash || operation.files[0].after_hash!=content_hash) { return Err(CommandError::conflict("Hermes 原操作文件计划不一致")); }
            Ok(crate::domain::hermes::HermesMemoryWriteStatus { operation,kind,path_id,expected_hash,content_hash:content_hash.to_owned() })
        })
    }

    pub(crate) fn completed_config_rollback_result(
        &self,
        operation_id: Uuid,
    ) -> Result<Option<String>, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let result: Option<String> = connection
            .query_row(
                "SELECT result FROM config_operation_results WHERE operation_id=?1",
                [operation_id.to_string()],
                |row| row.get(0),
            )
            .optional()?;
        match result.as_deref() {
            None | Some("rolled_back" | "not_published") => Ok(result),
            _ => Err(CommandError::conflict(
                "配置操作已提交，不能按待完成操作回滚",
            )),
        }
    }

    pub(crate) fn config_pending_target_paths(&self) -> Result<Vec<String>, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let mut statement = connection.prepare(
            "SELECT f.file_path FROM pending_operation_files f JOIN pending_operations p ON p.operation_id=f.operation_id ORDER BY f.file_path",
        )?;
        Ok(statement
            .query_map([], |row| row.get(0))?
            .collect::<Result<Vec<_>, _>>()?)
    }

    /// 前次明确未发布后切换到新的恢复基线；旧密文保留在备份索引中。
    pub(crate) fn rebase_config_pending_file(
        &self,
        operation_id: Uuid,
        file_path: &str,
        attempt_count: u8,
        before_hash: &str,
        after_hash: &str,
    ) -> Result<(), CommandError> {
        self.rebase_config_pending_files(
            operation_id,
            attempt_count,
            &[ConfigFileRebase {
                file_path,
                before_hash,
                after_hash,
            }],
        )
    }

    /// 全组恢复基线在同一事务内晋升，拒绝遗漏目标、跳代或部分文件已经发布。
    pub(crate) fn rebase_config_pending_files(
        &self,
        operation_id: Uuid,
        attempt_count: u8,
        file_list: &[ConfigFileRebase<'_>],
    ) -> Result<(), CommandError> {
        let mut path_set = std::collections::HashSet::new();
        if !(2..=3).contains(&attempt_count)
            || !(1..=8).contains(&file_list.len())
            || file_list.iter().any(|file| {
                !is_sha256(file.before_hash)
                    || !is_sha256(file.after_hash)
                    || !path_set.insert(file.file_path)
            })
        {
            return Err(CommandError::invalid("配置重算检查点无效"));
        }
        self.transaction(|transaction| {
            let previous: Option<(String, String, usize, usize)> = transaction.query_row(
                "SELECT o.cursor_json,p.target_state_json,(SELECT COUNT(*) FROM pending_operation_files WHERE operation_id=p.operation_id),(SELECT COUNT(*) FROM pending_operation_files WHERE operation_id=p.operation_id AND phase NOT IN ('planned','staged')) FROM pending_operations p JOIN operations o ON o.operation_id=p.operation_id WHERE p.operation_id=?1 AND p.operation_type IN ('tool_config_publish','provider_direct_switch','routing_takeover','routing_restore','mcp_tool_sync','mcp_tool_batch_sync','prompt_tool_sync','prompt_native_import','project_native_apply') AND p.phase='publishing' AND o.status='running'",
                [operation_id.to_string()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            ).optional()?;
            let (cursor_json, target_state_json, file_count, published_count) = previous
                .ok_or_else(|| CommandError::conflict("配置当前状态不允许重算"))?;
            if file_count != file_list.len() || published_count != 0 {
                return Err(CommandError::conflict("配置重算必须覆盖全部未发布文件"));
            }
            let mut cursor: Value = serde_json::from_str(&cursor_json)
                .map_err(|_| CommandError::internal("配置操作游标无法读取"))?;
            if cursor.get("publicationAttempt").map_or(Some(1), Value::as_u64)
                != Some(u64::from(attempt_count - 1))
            {
                return Err(CommandError::conflict("配置重算顺序与原记录不一致"));
            }
            let frozen_project: bool = transaction.query_row(
                "SELECT EXISTS(SELECT 1 FROM pending_operations p JOIN operations o USING(operation_id) WHERE p.operation_id=?1 AND p.operation_type='project_native_apply' AND (json_type(p.target_state_json,'$.projectPublicationIntent') IS NOT NULL OR json_type(o.cursor_json,'$.targetState.projectPublicationIntent') IS NOT NULL))",
                [operation_id.to_string()], |row| row.get(0),
            )?;
            if frozen_project {
                return Err(CommandError::new(
                    ErrorCode::UnsupportedVersion,
                    "项目冻结发布意图不能通过通用配置重算修改，请先恢复原操作",
                ));
            }
            for file in file_list {
                let stored: Option<(String, Option<String>, String, String, String)> = transaction.query_row(
                    "SELECT backup_plan_json,rollback_backup_id,before_hash,after_hash,tool_id FROM pending_operation_files WHERE operation_id=?1 AND file_path=?2 AND before_hash IS NOT NULL AND phase IN ('planned','staged')",
                    params![operation_id.to_string(), file.file_path],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
                ).optional()?;
                let (plan_json, rollback_backup_id, previous_before, previous_after, tool_id) = stored
                    .ok_or_else(|| CommandError::conflict("配置重算目标与原文件集合不一致"))?;
                validate_config_file_owner(transaction,operation_id,file.file_path,&tool_id)?;
                let plan_list: Vec<ToolRestorePointPlan> = serde_json::from_str(&plan_json)
                    .map_err(|_| CommandError::new(ErrorCode::BackupUnavailable, "恢复点计划无法读取"))?;
                if previous_before != previous_after && !plan_list.iter().any(|plan| {
                    plan.backup_type == crate::domain::backup::ToolRestorePointKind::OperationRollback
                        && rollback_backup_id.as_deref() == Some(plan.backup_id.to_string().as_str())
                }) {
                    return Err(CommandError::new(ErrorCode::BackupUnavailable, "重算前缺少原回滚恢复点"));
                }
                for plan in &plan_list {
                    plan.validate()?;
                    if plan.operation_id != operation_id || plan.tool_id.as_str() != tool_id {
                        return Err(CommandError::new(ErrorCode::BackupUnavailable, "原恢复点不属于此配置操作"));
                    }
                    let reference_json = serde_json::to_string(&plan.keychain_ref)
                        .map_err(|_| CommandError::internal("备份引用编码失败"))?;
                    let indexed: bool = transaction.query_row(
                        "SELECT EXISTS(SELECT 1 FROM backup_records WHERE id=?1 AND operation_id=?2 AND content_hash=?3 AND file_size=?4 AND storage_format='encrypted' AND envelope_version=1 AND key_wrap_mode='keychain' AND backup_type=?5 AND tool_id=?6 AND source_path_id=?7 AND backup_path=?8 AND keychain_ref_json=?9 AND verified_at IS NOT NULL)",
                        params![plan.backup_id.to_string(), operation_id.to_string(), plan.envelope_hash, plan.file_size,
                            plan.backup_type.as_str(), tool_id, plan.path_id, plan.relative_path(), reference_json],
                        |row| row.get(0),
                    )?;
                    if !indexed {
                        return Err(CommandError::new(ErrorCode::BackupUnavailable, "原恢复点尚未完整登记"));
                    }
                }
                transaction.execute(
                    "UPDATE pending_operation_files SET before_hash=?3,after_hash=?4,rollback_backup_id=NULL,backup_plan_json='[]',phase='planned' WHERE operation_id=?1 AND file_path=?2",
                    params![operation_id.to_string(), file.file_path, file.before_hash, file.after_hash],
                )?;
            }
            let now = unix_millis()?;
            let mut target_state: Value = serde_json::from_str(&target_state_json)
                .map_err(|_| CommandError::internal("配置目标状态无法读取"))?;
            let target_map = target_state.as_object_mut()
                .ok_or_else(|| CommandError::internal("配置目标状态必须为对象"))?;
            if file_list.len() == 1 {
                target_map.insert("afterHash".into(), Value::String(file_list[0].after_hash.into()));
            } else {
                target_map.insert("fileHashList".into(), Value::Array(file_list.iter().map(|file| {
                    serde_json::json!({"filePath": file.file_path, "afterHash": file.after_hash})
                }).collect()));
            }
            let cursor_map = cursor.as_object_mut()
                .ok_or_else(|| CommandError::internal("配置游标必须为对象"))?;
            cursor_map.insert("publicationAttempt".into(), Value::from(attempt_count));
            cursor_map.insert("targetState".into(), target_state.clone());
            transaction.execute(
                "UPDATE pending_operations SET phase='preparing',target_state_json=?2,updated_at=?3 WHERE operation_id=?1",
                params![operation_id.to_string(), target_state.to_string(), now],
            )?;
            transaction.execute(
                "UPDATE operations SET phase='preparing',cursor_json=?2,updated_at=?3 WHERE operation_id=?1",
                params![operation_id.to_string(), cursor.to_string(), now],
            )?;
            Ok(())
        })
    }

    pub(crate) fn completed_config_operation_result(
        &self,
        operation_id: Uuid,
        request_hash: &str,
    ) -> Result<Option<String>, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let stored: Option<(String, String)> = connection
            .query_row(
                "SELECT request_hash,result FROM config_operation_results WHERE operation_id=?1",
                [operation_id.to_string()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((stored_hash, result)) = stored else {
            return Ok(None);
        };
        if stored_hash != request_hash {
            return Err(CommandError::new(
                ErrorCode::OperationIdConflict,
                "同一 operation ID 已用于不同配置发布参数",
            ));
        }
        Ok(Some(result))
    }

    pub(crate) fn config_rollback_plan(
        &self,
        operation_id: Uuid,
    ) -> Result<ConfigRollbackPlan, CommandError> {
        self.transaction(|connection| {
        let request_hash: String = connection
            .query_row(
                "SELECT p.request_hash FROM pending_operations p JOIN operations o ON o.operation_id=p.operation_id WHERE p.operation_id=?1 AND ((o.operation_kind='config_publish' AND (o.owner_kind='tool' OR (o.owner_kind='project' AND p.operation_type='project_native_apply' AND p.tool_id IS NULL))) OR (o.operation_kind='mcp_sync' AND ((o.owner_kind='mcp' AND p.operation_type='mcp_tool_sync') OR (o.owner_kind='tool' AND p.operation_type='mcp_tool_batch_sync'))) OR (o.operation_kind='prompt_sync' AND o.owner_kind='tool' AND p.operation_type IN ('prompt_tool_sync','prompt_native_import'))) AND o.status='recovery_required'",
                [operation_id.to_string()],
                |row| row.get(0),
            )
            .optional()?
            .ok_or_else(|| CommandError::not_found("待恢复配置操作不存在或已完成"))?;
        let mut statement = connection.prepare(
            "SELECT file_path,before_hash,after_hash,rollback_backup_id,backup_plan_json,tool_id FROM pending_operation_files WHERE operation_id=?1 ORDER BY file_path",
        )?;
        let row_list = statement
            .query_map([operation_id.to_string()], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, Option<String>>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let has_native_intent: bool = connection.query_row(
            "SELECT json_type(p.target_state_json,'$.projectPublicationIntent') IS NOT NULL OR json_type(o.cursor_json,'$.targetState.projectPublicationIntent') IS NOT NULL FROM pending_operations p JOIN operations o USING(operation_id) WHERE p.operation_id=?1",
            [operation_id.to_string()], |row| row.get(0),
        )?;
        let project_file_list = if has_native_intent {
            super::project_repository::read_publication_rollback_files(connection, operation_id)?
        } else {
            Vec::new()
        };
        let project_file_map: std::collections::HashMap<_, _> = project_file_list
            .iter()
            .map(|file| (file.file_path.as_str(), file))
            .collect();
        if row_list.is_empty() {
            return Err(CommandError::not_found("配置操作没有待恢复文件"));
        }
        let mut file_list = Vec::with_capacity(row_list.len());
        for (file_path, before_hash, after_hash, rollback_backup_id, backup_plan_json, tool) in
            row_list
        {
            validate_config_file_owner(&connection, operation_id, &file_path, &tool)?;
            let tool_id: ToolId = serde_json::from_value(Value::String(tool))
                .map_err(|_| CommandError::conflict("配置文件工具归属无效"))?;
            let rollback_plan = if let Some(backup_id) = rollback_backup_id {
                let plan_list: Vec<ToolRestorePointPlan> = serde_json::from_str(&backup_plan_json)
                    .map_err(|_| {
                        CommandError::new(
                            ErrorCode::BackupUnavailable,
                            "配置回滚恢复点计划无法读取",
                        )
                    })?;
                let backup_id = Uuid::parse_str(&backup_id).map_err(|_| {
                    CommandError::new(ErrorCode::BackupUnavailable, "配置回滚恢复点 ID 无效")
                })?;
                let plan = plan_list
                    .into_iter()
                    .find(|plan| {
                        plan.backup_id == backup_id
                            && matches!(
                                plan.backup_type,
                                crate::domain::backup::ToolRestorePointKind::OperationRollback
                            )
                    })
                    .ok_or_else(|| {
                        CommandError::new(ErrorCode::BackupUnavailable, "配置回滚恢复点计划缺失")
                    })?;
                plan.validate()?;
                if plan.operation_id != operation_id || plan.tool_id != tool_id {
                    return Err(CommandError::new(
                        ErrorCode::BackupUnavailable,
                        "配置文件恢复点归属不匹配",
                    ));
                }
                Some(plan)
            } else {
                None
            };
            let project_file = project_file_map.get(file_path.as_str());
            if has_native_intent && project_file.is_none() {
                return Err(CommandError::conflict("项目回滚文件缺少冻结的存在状态"));
            }
            if let (Some(file), Some(point)) = (project_file, &rollback_plan)
                && point.path_id != file.path_id
            {
                return Err(CommandError::new(ErrorCode::BackupUnavailable, "项目回滚恢复点逻辑身份不匹配"));
            }
            file_list.push(ConfigRollbackFile {
                tool_id,
                file_path,
                before_hash,
                after_hash,
                after_exists: project_file.is_none_or(|file| file.after_exists),
                path_id: project_file.map(|file| file.path_id.clone()),
                rollback_plan,
            });
        }
        Ok(ConfigRollbackPlan {
            operation_id,
            request_hash,
            file_list,
        })
        })
    }

    pub(crate) fn list_pending_config_operations(
        &self,
    ) -> Result<Vec<crate::domain::ToolPendingOperationView>, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let mut statement = connection.prepare(
            "SELECT p.operation_id,p.tool_id,p.operation_type FROM pending_operations p JOIN operations o ON o.operation_id=p.operation_id WHERE ((o.operation_kind='config_publish' AND o.owner_kind='tool') OR (o.operation_kind='mcp_sync' AND ((o.owner_kind='mcp' AND p.operation_type='mcp_tool_sync') OR (o.owner_kind='tool' AND p.operation_type='mcp_tool_batch_sync'))) OR (o.operation_kind='prompt_sync' AND o.owner_kind='tool' AND p.operation_type IN ('prompt_tool_sync','prompt_native_import'))) AND o.status IN ('accepted','running','recovery_required') ORDER BY p.updated_at,p.operation_id",
        )?;
        let row_list = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let mut pending_list = Vec::with_capacity(row_list.len());
        for (operation_id, tool_id, operation_type) in row_list {
            let operation_id = Uuid::parse_str(&operation_id)
                .map_err(|_| CommandError::internal("配置操作 ID 无效"))?;
            let tool_id = serde_json::from_value(serde_json::Value::String(tool_id))
                .map_err(|_| CommandError::internal("配置操作工具标识无效"))?;
            pending_list.push(crate::domain::ToolPendingOperationView {
                operation: super::read_operation_status(&connection, operation_id)?,
                tool_id,
                operation_type,
            });
        }
        Ok(pending_list)
    }

    /// 进程在配置发布阶段退出后，只分类为待恢复，不在启动阶段重放未核实的原生写入。
    pub(crate) fn recover_interrupted_config_operations(&self) -> Result<u64, CommandError> {
        self.transaction(|transaction| {
            let now = unix_millis()?;
            transaction.execute(
                "UPDATE pending_operations SET phase='recovery_required',recovery_action='rollback',updated_at=?1 WHERE operation_id IN (SELECT operation_id FROM operations WHERE ((operation_kind='config_publish' AND (owner_kind='tool' OR (owner_kind='project' AND operation_id IN (SELECT operation_id FROM pending_operations WHERE operation_type='project_native_apply')))) OR (operation_kind='mcp_sync' AND ((owner_kind='mcp' AND operation_id IN (SELECT operation_id FROM pending_operations WHERE operation_type='mcp_tool_sync')) OR (owner_kind='tool' AND operation_id IN (SELECT operation_id FROM pending_operations WHERE operation_type='mcp_tool_batch_sync')))) OR (operation_kind='prompt_sync' AND owner_kind='tool' AND operation_id IN (SELECT operation_id FROM pending_operations WHERE operation_type IN ('prompt_tool_sync','prompt_native_import')))) AND status IN ('accepted','running','cancel_requested')) AND phase <> 'recovery_required'",
                [now],
            )?;
            transaction.execute(
                "UPDATE pending_operation_files SET phase='recovery_required' WHERE operation_id IN (SELECT operation_id FROM operations WHERE ((operation_kind='config_publish' AND (owner_kind='tool' OR (owner_kind='project' AND operation_id IN (SELECT operation_id FROM pending_operations WHERE operation_type='project_native_apply')))) OR (operation_kind='mcp_sync' AND ((owner_kind='mcp' AND operation_id IN (SELECT operation_id FROM pending_operations WHERE operation_type='mcp_tool_sync')) OR (owner_kind='tool' AND operation_id IN (SELECT operation_id FROM pending_operations WHERE operation_type='mcp_tool_batch_sync')))) OR (operation_kind='prompt_sync' AND owner_kind='tool' AND operation_id IN (SELECT operation_id FROM pending_operations WHERE operation_type IN ('prompt_tool_sync','prompt_native_import')))) AND status IN ('accepted','running','cancel_requested')) AND phase IN ('planned','staged','published')",
                [],
            )?;
            let changed = transaction.execute(
                "UPDATE operations SET phase='recovery_required',status='recovery_required',recovery_state='required',cancellable=0,error_code='recovery_required',error_message='进程中断了配置发布，需要确认恢复',updated_at=?1 WHERE ((operation_kind='config_publish' AND (owner_kind='tool' OR (owner_kind='project' AND operation_id IN (SELECT operation_id FROM pending_operations WHERE operation_type='project_native_apply')))) OR (operation_kind='mcp_sync' AND ((owner_kind='mcp' AND operation_id IN (SELECT operation_id FROM pending_operations WHERE operation_type='mcp_tool_sync')) OR (owner_kind='tool' AND operation_id IN (SELECT operation_id FROM pending_operations WHERE operation_type='mcp_tool_batch_sync')))) OR (operation_kind='prompt_sync' AND owner_kind='tool' AND operation_id IN (SELECT operation_id FROM pending_operations WHERE operation_type IN ('prompt_tool_sync','prompt_native_import')))) AND status IN ('accepted','running','cancel_requested')",
                [now],
            )?;
            // 续交核验保持待恢复阶段；崩溃后只关闭临时开放的取消权限，不重新授权发布。
            let interrupted_reviews = transaction.execute(
                "UPDATE operations SET cancellable=0,updated_at=?1 WHERE operation_kind='config_publish' AND owner_kind='project' AND status='recovery_required' AND cancellable=1 AND operation_id IN (SELECT operation_id FROM pending_operations WHERE operation_type='project_native_apply')",
                [now],
            )?;
            Ok((changed + interrupted_reviews) as u64)
        })
    }

    /// 在任何原生文件写入前登记操作和文件恢复依据。
    pub(crate) fn create_config_pending(
        &self,
        plan: &ConfigPendingPlan,
    ) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            Self::create_config_pending_in_transaction(transaction, plan)
        })
    }

    pub(super) fn create_config_pending_in_transaction(
        transaction: &rusqlite::Transaction<'_>,
        plan: &ConfigPendingPlan,
    ) -> Result<(), CommandError> {
        validate_plan(plan)?;
        let tool_id = match &plan.owner {
            ConfigPendingOwner::Tool(tool) => Some(tool.as_str()),
            ConfigPendingOwner::Project(_) => None,
        };
        let (operation_kind, owner_kind, owner_id) =
            if let ConfigPendingOwner::Project(id) = &plan.owner {
                ("config_publish", "project", Some(id.to_string()))
            } else if plan.operation_type == "mcp_tool_sync" {
                let state: Value = serde_json::from_str(&plan.target_state_json)
                    .map_err(|_| CommandError::invalid("MCP 同步状态无效"))?;
                let owner_id = state
                    .pointer("/ownership/source/mcpId")
                    .and_then(Value::as_str)
                    .and_then(|value| Uuid::parse_str(value).ok())
                    .filter(|id| id.get_version_num() == 4)
                    .ok_or_else(|| CommandError::invalid("MCP 同步缺少有效归属"))?;
                ("mcp_sync", "mcp", Some(owner_id.to_string()))
            } else if plan.operation_type == "mcp_tool_batch_sync" {
                ("mcp_sync", "tool", None)
            } else if matches!(
                plan.operation_type.as_str(),
                "prompt_tool_sync" | "prompt_native_import"
            ) {
                ("prompt_sync", "tool", None)
            } else {
                ("config_publish", "tool", None)
            };
        let operation_id = plan.operation_id.to_string();
        let mut file_owner_list: Vec<_> = plan
            .file_list
            .iter()
            .map(|file| serde_json::json!({"filePath":file.file_path,"toolId":file.tool_id}))
            .collect();
        file_owner_list
            .sort_by(|left, right| left["filePath"].as_str().cmp(&right["filePath"].as_str()));
        if let Some(existing) = transaction
                .query_row(
                    "SELECT operation_kind,owner_kind,cursor_json,owner_id,COALESCE((SELECT tool_id FROM pending_operations p WHERE p.operation_id=o.operation_id),(SELECT tool_id FROM config_operation_results r WHERE r.operation_id=o.operation_id)) FROM operations o WHERE operation_id=?1",
                    [&operation_id],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?, row.get::<_, Option<String>>(3)?,row.get::<_,Option<String>>(4)?)),
                )
                .optional()?
            {
                if existing.0 != operation_kind || existing.1 != owner_kind || existing.3 != owner_id || existing.4.as_deref()!=tool_id {
                    return Err(CommandError::new(
                        ErrorCode::OperationIdConflict,
                        "同一 operation ID 已用于不同操作",
                    ));
                }
                let cursor: Value = serde_json::from_str(&existing.2)
                    .map_err(|_| CommandError::internal("配置操作游标无法读取"))?;
                if cursor.get("requestHash").and_then(Value::as_str) != Some(&plan.request_hash) {
                    return Err(CommandError::new(
                        ErrorCode::OperationIdConflict,
                        "同一 operation ID 已用于不同操作参数",
                    ));
                }
                if cursor.get("fileOwnerList").is_some_and(|stored| stored.as_array() != Some(&file_owner_list))
                    || (cursor.get("fileOwnerList").is_none() && (matches!(plan.owner, ConfigPendingOwner::Project(_)) || cursor["publicationFormatVersion"].as_u64().is_some_and(|version|version>=2))) {
                    return Err(CommandError::new(ErrorCode::OperationIdConflict, "同一配置操作的文件归属已变化"));
                }
                return Ok(());
            }

        let completed: bool = transaction.query_row(
            "SELECT EXISTS(SELECT 1 FROM config_operation_results WHERE operation_id=?1)",
            [&operation_id],
            |row| row.get(0),
        )?;
        if completed {
            return Err(CommandError::new(
                ErrorCode::OperationIdConflict,
                "配置结果缺少原操作归属，不能复用该 ID",
            ));
        }

        if !matches!(
            plan.operation_type.as_str(),
            "routing_takeover" | "routing_restore"
        ) {
            for tool in plan
                .file_list
                .iter()
                .map(|file| &file.tool_id)
                .collect::<std::collections::HashSet<_>>()
            {
                super::routing_takeover_repository::ensure_no_native_takeover(
                    transaction,
                    Some(tool),
                )?;
            }
        }
        let occupied: bool = transaction.query_row(
            "SELECT EXISTS(SELECT 1 FROM pending_operations p JOIN operations o ON o.operation_id=p.operation_id WHERE ?1='project' AND o.owner_kind='project' AND o.owner_id=?2)",
            params![owner_kind,owner_id],
            |row| row.get(0),
        )?;
        if occupied {
            return Err(CommandError::new(
                ErrorCode::RecoveryRequired,
                "工具存在未完成配置操作，请先恢复",
            ));
        }
        for file in &plan.file_list {
            let occupied: bool = transaction.query_row(
                    "SELECT EXISTS(SELECT 1 FROM pending_operations p WHERE p.tool_id=?2 OR EXISTS(SELECT 1 FROM pending_operation_files f WHERE f.operation_id=p.operation_id AND (f.file_path=?1 OR f.tool_id=?2)))",
                    params![&file.file_path,file.tool_id.as_str()],
                    |row| row.get(0),
                )?;
            if occupied {
                return Err(CommandError::new(
                    ErrorCode::RecoveryRequired,
                    "目标存在未完成配置操作，请先恢复",
                ));
            }
        }
        let now = unix_millis()?;
        let target_state: Value = serde_json::from_str(&plan.target_state_json)
            .map_err(|_| CommandError::invalid("配置操作目标状态必须是 JSON"))?;
        let source_versions: Value = serde_json::from_str(&plan.source_versions_json)
            .map_err(|_| CommandError::invalid("配置源版本必须是 JSON"))?;
        let cursor = serde_json::json!({
            "requestHash": plan.request_hash,
            "publicationAttempt": 1,
            "targetState": target_state,
            "sourceVersions": source_versions,
            "fileOwnerList":file_owner_list,
            "publicationFormatVersion":2,
        })
        .to_string();
        transaction.execute(
                "INSERT INTO operations(operation_id,operation_kind,owner_kind,owner_id,phase,status,recovery_state,cursor_json,created_at,updated_at) VALUES(?1,?4,?5,?6,'preparing','accepted','pending',?2,?3,?3)",
                params![operation_id, cursor, now, operation_kind, owner_kind, owner_id],
            )?;
        transaction.execute(
                "INSERT INTO pending_operations(operation_id,tool_id,operation_type,request_hash,target_provider_id,target_state_json,expected_revision,source_versions_json,phase,format_version,created_at,updated_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,'preparing',2,?9,?9)",
                params![
                    plan.operation_id.to_string(),
                    tool_id,
                    &plan.operation_type,
                    &plan.request_hash,
                    plan.target_provider_id.map(|id| id.to_string()),
                    &plan.target_state_json,
                    plan.expected_revision as i64,
                    &plan.source_versions_json,
                    now,
                ],
            )?;
        for file in &plan.file_list {
            transaction.execute(
                    "INSERT INTO pending_operation_files(operation_id,file_path,before_hash,after_hash,temp_path,rollback_temp_path,tool_id,phase) VALUES(?1,?2,?3,?4,?5,?6,?7,'planned')",
                    params![
                        plan.operation_id.to_string(),
                        &file.file_path,
                        &file.before_hash,
                        &file.after_hash,
                        &file.temp_path,
                        &file.rollback_temp_path,
                        file.tool_id.as_str(),
                    ],
                )?;
        }
        Ok(())
    }

    pub(crate) fn set_config_pending_phase(
        &self,
        operation_id: Uuid,
        phase: &str,
    ) -> Result<(), CommandError> {
        if !matches!(
            phase,
            "prepared" | "publishing" | "files_published" | "rolling_back"
        ) {
            return Err(CommandError::invalid("配置操作阶段无效"));
        }
        self.transaction(|transaction| {
            let now = unix_millis()?;
            let changed = transaction.execute(
                "UPDATE pending_operations SET phase=?2,updated_at=?3 WHERE operation_id=?1 AND (phase NOT IN ('recovery_required') OR (phase='recovery_required' AND ?2='rolling_back'))",
                params![operation_id.to_string(), phase, now],
            )?;
            if changed != 1 {
                return Err(CommandError::conflict("配置 pending 不存在或已进入恢复状态"));
            }
            let operation_phase = match phase {
                "prepared" => "preparing",
                "files_published" => "files_published",
                value => value,
            };
            if phase == "rolling_back" {
                // 启动和失败分类会覆盖阶段，恢复方向必须在首次回滚写入前永久保存。
                transaction.execute(
                    "UPDATE operations SET cursor_json=json_set(cursor_json,'$.configRecoveryDirection','rollback') WHERE operation_id=?1",
                    [operation_id.to_string()],
                )?;
            }
            transaction.execute(
                "UPDATE operations SET phase=?2,status='running',recovery_state='pending',cancellable=0,error_code=NULL,error_message=NULL,completed_at=NULL,updated_at=?3 WHERE operation_id=?1 AND status IN ('accepted','running','recovery_required')",
                params![operation_id.to_string(), operation_phase, now],
            )?;
            Ok(())
        })
    }

    pub(crate) fn set_config_file_phase(
        &self,
        operation_id: Uuid,
        file_path: &str,
        phase: &str,
    ) -> Result<(), CommandError> {
        if !matches!(phase, "staged" | "published" | "recovery_required") {
            return Err(CommandError::invalid("配置文件阶段无效"));
        }
        self.transaction(|transaction| {
            let changed = transaction.execute(
                "UPDATE pending_operation_files SET phase=?3 WHERE operation_id=?1 AND file_path=?2",
                params![operation_id.to_string(), file_path, phase],
            )?;
            if changed != 1 {
                return Err(CommandError::not_found("配置 pending 文件不存在"));
            }
            Ok(())
        })
    }

    pub(crate) fn mark_config_file_published(
        &self,
        operation_id: Uuid,
        file_path: &str,
        after_hash: &str,
    ) -> Result<(), CommandError> {
        if !is_sha256(after_hash) {
            return Err(CommandError::invalid("配置发布后的哈希无效"));
        }
        self.transaction(|transaction| {
            let changed = transaction.execute(
                "UPDATE pending_operation_files SET phase='published' WHERE operation_id=?1 AND file_path=?2 AND after_hash=?3 AND phase IN ('planned','staged') AND EXISTS(SELECT 1 FROM pending_operations p JOIN operations o ON o.operation_id=p.operation_id WHERE p.operation_id=?1 AND p.phase='publishing' AND o.status='running')",
                params![operation_id.to_string(), file_path, after_hash],
            )?;
            if changed != 1 {
                return Err(CommandError::conflict("发布结果与发布前检查点不一致"));
            }
            Ok(())
        })
    }

    pub(crate) fn mark_config_pending_recovery(
        &self,
        operation_id: Uuid,
        error: &CommandError,
    ) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            let now = unix_millis()?;
            let error_code = serde_json::to_value(&error.code)
                .map_err(|_| CommandError::internal("配置恢复错误编码失败"))?;
            let changed = transaction.execute(
                "UPDATE pending_operations SET phase='recovery_required',recovery_action='rollback',updated_at=?2 WHERE operation_id=?1",
                params![operation_id.to_string(), now],
            )?;
            if changed != 1 {
                return Err(CommandError::not_found("配置 pending 不存在"));
            }
            transaction.execute(
                "UPDATE pending_operation_files SET phase='recovery_required' WHERE operation_id=?1 AND phase IN ('planned','staged','published')",
                [operation_id.to_string()],
            )?;
            transaction.execute(
                "UPDATE operations SET phase='recovery_required',status='recovery_required',recovery_state='required',cancellable=0,error_code=?2,error_message='配置发布已停止，需要恢复',updated_at=?3 WHERE operation_id=?1",
                params![operation_id.to_string(), error_code.as_str(), now],
            )?;
            Ok(())
        })
    }

    pub(crate) fn complete_config_pending(
        &self,
        operation_id: Uuid,
        request_hash: &str,
        result: &str,
        revision: Option<u64>,
    ) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            Self::complete_config_pending_in_transaction(
                transaction,
                operation_id,
                request_hash,
                result,
                revision,
            )
        })
    }

    pub(crate) fn complete_config_pending_in_transaction(
        transaction: &rusqlite::Transaction<'_>,
        operation_id: Uuid,
        request_hash: &str,
        result: &str,
        revision: Option<u64>,
    ) -> Result<(), CommandError> {
        if revision.is_some_and(|value| value > i64::MAX as u64) {
            return Err(CommandError::invalid("配置操作结果版本超出 SQLite 范围"));
        }
        if !matches!(result, "committed" | "not_published" | "rolled_back") {
            return Err(CommandError::invalid("配置操作结果无效"));
        }
        let completed_hash: Option<String> = transaction
            .query_row(
                "SELECT request_hash FROM config_operation_results WHERE operation_id=?1",
                [operation_id.to_string()],
                |row| row.get(0),
            )
            .optional()?;
        let stored_hash = if let Some(hash) = completed_hash {
            hash
        } else {
            transaction
                .query_row(
                    "SELECT request_hash FROM pending_operations WHERE operation_id=?1",
                    [operation_id.to_string()],
                    |row| row.get(0),
                )
                .optional()?
                .ok_or_else(|| CommandError::not_found("配置 pending 不存在"))?
        };
        if stored_hash != request_hash {
            return Err(CommandError::new(
                ErrorCode::OperationIdConflict,
                "配置操作参数与原 pending 不一致",
            ));
        }
        if let Some((stored_result, stored_revision)) = transaction
            .query_row(
                "SELECT result,revision FROM config_operation_results WHERE operation_id=?1",
                [operation_id.to_string()],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<i64>>(1)?)),
            )
            .optional()?
        {
            if stored_result == result && stored_revision == revision.map(|value| value as i64) {
                return Ok(());
            }
            return Err(CommandError::new(
                ErrorCode::OperationIdConflict,
                "配置操作已完成，结果参数不一致",
            ));
        }
        let now = unix_millis()?;
        if result == "committed" {
            let project: bool = transaction.query_row("SELECT EXISTS(SELECT 1 FROM pending_operations WHERE operation_id=?1 AND operation_type='project_native_apply')", [operation_id.to_string()], |row|row.get(0))?;
            if project {
                return Err(CommandError::new(
                    ErrorCode::UnsupportedVersion,
                    "项目原生成功必须由绑定和文件归属联合事务提交",
                ));
            }
        }
        transaction.execute(
                "INSERT INTO config_operation_results(operation_id,tool_id,request_hash,result,revision,completed_at) SELECT operation_id,tool_id,request_hash,?2,?3,?4 FROM pending_operations WHERE operation_id=?1 ON CONFLICT(operation_id) DO UPDATE SET result=excluded.result,revision=excluded.revision,completed_at=excluded.completed_at",
                params![operation_id.to_string(), result, revision.map(|value| value as i64), now],
            )?;
        let status = if result == "committed" {
            "committed"
        } else {
            result
        };
        transaction.execute(
                "UPDATE operations SET phase='completed',status=?2,recovery_state='completed',cancellable=0,completed_at=?3,updated_at=?3,cursor_json=json_set(cursor_json,'$.result',json(?4)) WHERE operation_id=?1",
                params![operation_id.to_string(), status, now, serde_json::json!({"status": result, "revision": revision}).to_string()],
            )?;
        transaction.execute(
            "DELETE FROM pending_operations WHERE operation_id=?1",
            [operation_id.to_string()],
        )?;
        Ok(())
    }
}

fn validate_plan(plan: &ConfigPendingPlan) -> Result<(), CommandError> {
    if plan.operation_id.get_version_num() != 4 {
        return Err(CommandError::invalid("配置发布需要 UUID v4"));
    }
    let mut path_set = std::collections::HashSet::new();
    if plan.expected_revision > i64::MAX as u64
        || !is_sha256(&plan.request_hash)
        || plan.operation_type.is_empty()
        || plan.operation_type.chars().any(char::is_control)
        || plan.file_list.iter().any(|file| {
            file.file_path.is_empty()
                || file.file_path.chars().any(char::is_control)
                || !is_sha256(&file.after_hash)
                || file
                    .before_hash
                    .as_deref()
                    .is_some_and(|hash| !is_sha256(hash))
                || !path_set.insert(file.file_path.as_str())
        })
    {
        return Err(CommandError::invalid("配置发布计划字段不完整"));
    }
    match &plan.owner {
        ConfigPendingOwner::Tool(tool) => {
            if plan.file_list.is_empty()
                || plan.file_list.len() > 8
                || plan.operation_type == "project_native_apply"
                || plan.file_list.iter().any(|file| file.tool_id != *tool)
            {
                return Err(CommandError::invalid("单工具配置计划与文件归属不一致"));
            }
        }
        ConfigPendingOwner::Project(id) => {
            if id.get_version_num() != 4
                || plan.operation_type != "project_native_apply"
                || plan.target_provider_id.is_some()
                || !(1..=MAX_PROJECT_FILES).contains(&plan.file_list.len())
            {
                return Err(CommandError::invalid("项目配置发布归属无效"));
            }
            let mut normalized_set = std::collections::HashSet::new();
            for file in &plan.file_list {
                let key = crate::platform::lock::normalize_target_path(std::path::Path::new(
                    &file.file_path,
                ))?;
                if !normalized_set.insert(key) {
                    return Err(CommandError::new(
                        ErrorCode::PathConflict,
                        "项目文件的规范化目标身份重复",
                    ));
                }
            }
        }
    }
    for json in [&plan.target_state_json, &plan.source_versions_json] {
        serde_json::from_str::<Value>(json)
            .map_err(|_| CommandError::invalid("配置发布计划中的 JSON 无效"))?;
    }
    Ok(())
}

fn is_sha256(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// 旧单工具记录可用父归属，项目记录必须有原始逐文件收据；不能从当前目标猜归属。
pub(super) fn validate_config_file_owner(
    connection: &rusqlite::Connection,
    operation_id: Uuid,
    file_path: &str,
    tool_id: &str,
) -> Result<(), CommandError> {
    let (parent_tool,operation_type,owner_kind,owner_id,cursor,format_version): (Option<String>,String,String,Option<String>,String,u64) = connection.query_row(
        "SELECT p.tool_id,p.operation_type,o.owner_kind,o.owner_id,o.cursor_json,p.format_version FROM pending_operations p JOIN operations o ON o.operation_id=p.operation_id WHERE p.operation_id=?1",
        [operation_id.to_string()], |row|Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?,row.get(4)?,row.get(5)?)),
    )?;
    let cursor: Value = serde_json::from_str(&cursor)
        .map_err(|_| CommandError::conflict("配置文件归属收据无法读取"))?;
    let parent_matches = match parent_tool.as_deref() {
        Some(parent) => {
            parent == tool_id && owner_kind != "project" && operation_type != "project_native_apply"
        }
        None => {
            owner_kind == "project"
                && operation_type == "project_native_apply"
                && owner_id
                    .as_deref()
                    .and_then(|id| Uuid::parse_str(id).ok())
                    .is_some_and(|id| id.get_version_num() == 4)
        }
    };
    let file_matches = match cursor.get("fileOwnerList") {
        Some(value) => value.as_array().is_some_and(|list| {
            (1..=if owner_kind == "project" {
                MAX_PROJECT_FILES
            } else {
                8
            })
                .contains(&list.len())
                && list
                    .iter()
                    .filter(|entry| entry["filePath"].as_str() == Some(file_path))
                    .count()
                    == 1
                && list.iter().any(|entry| {
                    entry["filePath"].as_str() == Some(file_path)
                        && entry["toolId"].as_str() == Some(tool_id)
                })
        }),
        None => parent_tool.is_some() && format_version == 1,
    };
    if !parent_matches || !file_matches {
        return Err(CommandError::new(
            ErrorCode::BackupUnavailable,
            "配置文件的工具归属与原操作不一致",
        ));
    }
    Ok(())
}
