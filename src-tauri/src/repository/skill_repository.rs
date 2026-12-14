use super::Database;
use crate::{
    domain::{CommandError, skill::*, unix_millis},
    platform::skills::SkillScanReport,
    repository::provider_repository::{operation_result, request_hash},
};
use rusqlite::params;
use rusqlite::{Connection, OptionalExtension, Transaction};
use serde::Serialize;
use uuid::Uuid;

fn read_skill_update_status(
    transaction: &Connection,
    operation_id: Uuid,
) -> Result<SkillUpdateStatusView, CommandError> {
    let cursor: Option<String> = transaction.query_row(
                "SELECT cursor_json FROM operations WHERE operation_id=?1 AND operation_kind='skill_install' AND owner_kind='app' AND owner_id IS NULL",
                [operation_id.to_string()], |row| row.get(0),
            ).optional()?;
    let cursor = cursor.ok_or_else(|| CommandError::not_found("Skills 批量任务不存在"))?;
    let cursor: serde_json::Value = serde_json::from_str(&cursor)
        .map_err(|_| CommandError::internal("Skills 批量任务游标无效"))?;
    if cursor
        .get("requestHash")
        .and_then(serde_json::Value::as_str)
        .is_none_or(|hash| hash.len() != 64 || !hash.bytes().all(|byte| byte.is_ascii_hexdigit()))
    {
        return Err(CommandError::conflict("Skills 批量请求摘要缺失或无效"));
    }
    let operation = super::read_operation_status(transaction, operation_id)?;
    let is_terminal = matches!(
        operation.status,
        crate::domain::operation::OperationStatus::Completed
            | crate::domain::operation::OperationStatus::Cancelled
    );
    let stored_result: Option<SkillUpdateResult> = cursor
        .get("result")
        .cloned()
        .map(serde_json::from_value)
        .transpose()
        .map_err(|_| CommandError::internal("Skills 批量结果无效"))?;
    if is_terminal != stored_result.is_some()
        || stored_result
            .as_ref()
            .is_some_and(|result| result.operation_id != operation_id)
    {
        return Err(CommandError::conflict("Skills 批量结果与任务状态不一致"));
    }
    let action: SkillUpdateAction = serde_json::from_value(
        cursor
            .get("action")
            .or_else(|| cursor.get("result").and_then(|result| result.get("action")))
            .cloned()
            .ok_or_else(|| CommandError::conflict("不是 Skills 批量任务"))?,
    )
    .map_err(|_| CommandError::conflict("Skills 批量动作无效"))?;
    if stored_result.as_ref().is_some_and(|result| {
        std::mem::discriminant(&result.action) != std::mem::discriminant(&action)
    }) {
        return Err(CommandError::conflict("Skills 批量动作不一致"));
    }
    let target_list: Option<Vec<SkillUpdateTarget>> = cursor
        .get("targetList")
        .cloned()
        .map(serde_json::from_value)
        .transpose()
        .map_err(|_| CommandError::conflict("Skills 批量目标无效"))?;
    if let Some(target_list) = &target_list {
        let request = SkillUpdateRequest {
            operation_id,
            action,
            target_list: target_list.clone(),
            confirm: true,
        };
        request.validate()?;
        if cursor
            .get("requestHash")
            .and_then(serde_json::Value::as_str)
            != Some(skill_request_hash(&request)?.as_str())
        {
            return Err(CommandError::conflict("Skills 批量原请求摘要不一致"));
        }
    } else if !is_terminal {
        return Err(CommandError::conflict("Skills 批量原目标缺失，不能恢复"));
    }
    let item_list: Vec<SkillUpdateItem> = if let Some(result) = stored_result {
        result.item_list
    } else {
        serde_json::from_value(
            cursor
                .get("itemList")
                .cloned()
                .ok_or_else(|| CommandError::conflict("Skills 批量检查点缺失"))?,
        )
        .map_err(|_| CommandError::conflict("Skills 批量检查点无效"))?
    };
    let mut item_id_set = std::collections::HashSet::new();
    if item_list.len() > 100
        || item_list.iter().any(|item| {
            item.skill_id.is_nil()
                || !item_id_set.insert(item.skill_id)
                || !matches!(
                    item.status.as_str(),
                    "updated" | "update_available" | "up_to_date" | "failed" | "cancelled"
                )
                || matches!(action, SkillUpdateAction::Check) && item.status == "updated"
                || matches!(action, SkillUpdateAction::Apply) && item.status == "update_available"
                || target_list.as_ref().is_some_and(|target_list| {
                    !target_list
                        .iter()
                        .any(|target| target.skill_id == item.skill_id)
                })
        })
    {
        return Err(CommandError::conflict("Skills 批量逐项结果不一致"));
    }
    let target_count = target_list.as_ref().map_or(item_list.len(), Vec::len);
    if target_count == 0
        || operation.progress_total != Some(target_count as u64)
        || operation.progress_current > target_count as u64
        || is_terminal && item_list.len() != target_count
    {
        return Err(CommandError::conflict("Skills 批量进度与结果不一致"));
    }
    let can_resume = matches!(
        operation.status,
        crate::domain::operation::OperationStatus::RecoveryRequired
    ) && matches!(action, SkillUpdateAction::Apply)
        && target_list.is_some();
    Ok(SkillUpdateStatusView {
        operation,
        action,
        target_list,
        item_list,
        can_resume,
    })
}

pub(crate) fn skill_request_hash<T: serde::Serialize>(request: &T) -> Result<String, CommandError> {
    request_hash(request)
}

#[derive(Debug, Clone)]
pub(crate) struct SkillUpdateSource {
    pub skill_id: Uuid,
    pub repository_id: Uuid,
    pub repository_url: String,
    pub branch: String,
    pub repository_path: Option<String>,
    pub installed_version: Option<String>,
    pub content_hash: Option<String>,
}

impl Database {
    pub(crate) fn skill_update_status(
        &self,
        operation_id: Uuid,
    ) -> Result<SkillUpdateStatusView, CommandError> {
        self.transaction(|transaction| read_skill_update_status(transaction, operation_id))
    }

    pub(crate) fn skill_update_list(
        &self,
        query: &SkillUpdateListQuery,
    ) -> Result<crate::domain::Page<SkillUpdateHistoryView>, CommandError> {
        self.transaction(|connection| {
            let before = if let Some(id) = query.cursor {
                // 游标转为终态仍可续页，但必须属于原 app 批次。
                read_skill_update_status(connection, id)?;
                connection.query_row("SELECT created_at FROM operations WHERE operation_id=?1", [id.to_string()], |row|row.get::<_,i64>(0))?
            } else { i64::MAX };
let mut statement = connection.prepare("SELECT operation_id,created_at,updated_at FROM operations WHERE operation_kind='skill_install' AND owner_kind='app' AND owner_id IS NULL AND (CASE WHEN json_valid(cursor_json) THEN json_type(cursor_json,'$.action') IS NOT NULL OR json_type(cursor_json,'$.result.action') IS NOT NULL OR json_type(cursor_json,'$.targetList') IS NOT NULL OR json_type(cursor_json,'$.itemList') IS NOT NULL OR json_type(cursor_json,'$.result.itemList') IS NOT NULL ELSE 1 END) AND (?1 IS NULL OR created_at<?2 OR (created_at=?2 AND operation_id<?1)) AND (?3=0 OR status IN ('accepted','running','cancel_requested','recovery_required')) ORDER BY created_at DESC,operation_id DESC LIMIT ?4")?;
            let mut record_list = statement.query_map(params![query.cursor.map(|id|id.to_string()),before,query.pending_only,query.limit+1], |row|Ok((row.get::<_,String>(0)?,row.get::<_,i64>(1)?,row.get::<_,i64>(2)?)))?.collect::<Result<Vec<_>,_>>()?;
            let has_more = record_list.len()>query.limit;
            record_list.truncate(query.limit);
            let item_list = record_list.into_iter().map(|(id,created_at,updated_at)| {
                let operation_id = Uuid::parse_str(&id).map_err(|_|CommandError::conflict("Skills 历史任务 ID 损坏"))?;
                if operation_id.get_version_num()!=4 || id!=operation_id.to_string() { return Err(CommandError::conflict("Skills 历史任务 ID 无效")); }
                Ok(SkillUpdateHistoryView { task:read_skill_update_status(connection,operation_id)?,created_at,updated_at })
            }).collect::<Result<Vec<_>,CommandError>>()?;
            Ok(crate::domain::Page { next_cursor:if has_more {item_list.last().map(|item|item.task.operation.operation_id.to_string())} else {None},items:item_list,has_more })
        })
    }

    pub fn begin_skill_update(
        &self,
        request: &SkillUpdateRequest,
        request_hash: &str,
    ) -> Result<Option<SkillUpdateResult>, CommandError> {
        self.transaction(|transaction| {
            super::portable_resource_publish_repository::require_no_resource_publication(transaction)?;
            if let Some((cursor, status)) = transaction
                .query_row(
                    "SELECT cursor_json,status FROM operations WHERE operation_id=?1",
                    [request.operation_id.to_string()],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
                )
                .optional()?
            {
                let value: serde_json::Value = serde_json::from_str(&cursor)
                    .map_err(|_| CommandError::internal("Skill 更新操作状态无法读取"))?;
                if value.get("requestHash").and_then(serde_json::Value::as_str)
                    != Some(request_hash)
                {
                    return Err(CommandError::new(
                        crate::domain::ErrorCode::OperationIdConflict,
                        "同一 operation ID 已用于不同 Skill 更新参数",
                    ));
                }
                if let Some(result) = value.get("result") {
                    return serde_json::from_value(result.clone())
                        .map(Some)
                        .map_err(|_| CommandError::internal("Skill 更新结果类型不匹配"));
                }
                if status == "recovery_required"
                    && value.get("action").and_then(serde_json::Value::as_str) == Some("apply")
                {
                    transaction.execute("UPDATE operations SET status='running',phase='transferring',recovery_state='none',cancellable=CASE WHEN json_type(cursor_json,'$.updatePlan')='object' THEN 0 ELSE 1 END,error_code=NULL,error_message=NULL,completed_at=NULL,updated_at=?2 WHERE operation_id=?1 AND status='recovery_required'", params![request.operation_id.to_string(), unix_millis()?])?;
                    return Ok(None);
                }
                return Err(CommandError::new(
                    if status == "recovery_required" {
                        crate::domain::ErrorCode::RecoveryRequired
                    } else {
                        crate::domain::ErrorCode::OperationInProgress
                    },
                    "Skill 更新操作尚未形成可重放结果",
                ));
            }
            let now = unix_millis()?;
            let cursor = serde_json::json!({"requestHash": request_hash, "action": request.action, "targetList": request.target_list, "itemList": []}).to_string();
            transaction.execute(
                "INSERT INTO operations(operation_id,operation_kind,owner_kind,phase,status,progress_current,progress_total,cancellable,cursor_json,created_at,updated_at) VALUES(?1,'skill_install','app','transferring','running',0,?2,1,?3,?4,?4)",
                params![request.operation_id.to_string(), request.target_list.len() as i64, cursor, now],
            )?;
            Ok(None)
        })
    }

    pub(crate) fn read_skill_update_sources(
        &self,
        target_list: &[SkillUpdateTarget],
    ) -> Result<Vec<SkillUpdateSource>, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        target_list
            .iter()
            .map(|target| {
                connection
                    .query_row(
                        "SELECT s.id,r.id,r.repository_url,r.branch,s.repository_path,s.installed_version,s.content_hash FROM skills s JOIN skill_repos r ON r.id=s.repository_id WHERE s.id=?1 AND s.revision=?2",
                        params![target.skill_id.to_string(), target.expected_revision as i64],
                        |row| {
                            let skill_id: String = row.get(0)?;
                            let repository_id: String = row.get(1)?;
                            Ok(SkillUpdateSource {
                                skill_id: Uuid::parse_str(&skill_id).map_err(|_| rusqlite::Error::InvalidQuery)?,
                                repository_id: Uuid::parse_str(&repository_id).map_err(|_| rusqlite::Error::InvalidQuery)?,
                                repository_url: row.get(2)?,
                                branch: row.get(3)?,
                                repository_path: row.get(4)?,
                                installed_version: row.get(5)?,
                                content_hash: row.get(6)?,
                            })
                        },
                    )
                    .optional()?
                    .ok_or_else(|| CommandError::conflict("Skill 不存在、未关联 GitHub 仓库或版本已变化"))
            })
            .collect()
    }

    pub(crate) fn read_skill_update_progress(
        &self,
        operation_id: Uuid,
    ) -> Result<SkillUpdateResult, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let cursor: String = connection.query_row("SELECT cursor_json FROM operations WHERE operation_id=?1 AND operation_kind='skill_install' AND owner_kind='app'", [operation_id.to_string()], |row| row.get(0))?;
        let cursor: serde_json::Value = serde_json::from_str(&cursor)
            .map_err(|_| CommandError::internal("Skill 更新游标无效"))?;
        let action = serde_json::from_value(
            cursor
                .get("action")
                .cloned()
                .ok_or_else(|| CommandError::internal("Skill 更新动作缺失"))?,
        )
        .map_err(|_| CommandError::internal("Skill 更新动作无效"))?;
        let item_list = cursor
            .get("itemList")
            .cloned()
            .map(serde_json::from_value)
            .transpose()
            .map_err(|_| CommandError::internal("Skill 更新逐项结果无效"))?
            .unwrap_or_default();
        Ok(SkillUpdateResult {
            operation_id,
            action,
            item_list,
        })
    }

    pub(crate) fn read_skill_update_plan(
        &self,
        operation_id: Uuid,
    ) -> Result<Option<serde_json::Value>, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let cursor: String = connection.query_row("SELECT cursor_json FROM operations WHERE operation_id=?1 AND operation_kind='skill_install' AND owner_kind='app'", [operation_id.to_string()], |row| row.get(0))?;
        let cursor: serde_json::Value = serde_json::from_str(&cursor)
            .map_err(|_| CommandError::internal("Skill 更新游标无效"))?;
        Ok(cursor.get("updatePlan").cloned())
    }

    pub(crate) fn list_skill_update_recoveries(
        &self,
    ) -> Result<Vec<SkillUpdateRecoveryView>, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let mut statement = connection.prepare("SELECT operation_id,cursor_json,updated_at FROM operations WHERE operation_kind='skill_install' AND owner_kind='app' AND status='recovery_required' AND json_extract(cursor_json,'$.action')='apply' ORDER BY created_at,operation_id LIMIT 100")?;
        let row_list = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        row_list
            .into_iter()
            .map(|(id, cursor, updated_at)| {
                let operation_id = Uuid::parse_str(&id)
                    .map_err(|_| CommandError::internal("批量更新操作 ID 无效"))?;
                let cursor: serde_json::Value = serde_json::from_str(&cursor)
                    .map_err(|_| CommandError::internal("批量更新游标无效"))?;
                let action = serde_json::from_value(
                    cursor
                        .get("action")
                        .cloned()
                        .ok_or_else(|| CommandError::internal("批量更新动作缺失"))?,
                )
                .map_err(|_| CommandError::internal("批量更新动作无效"))?;
                let target_list = serde_json::from_value(
                    cursor
                        .get("targetList")
                        .cloned()
                        .ok_or_else(|| CommandError::internal("批量更新目标缺失"))?,
                )
                .map_err(|_| CommandError::internal("批量更新目标无效"))?;
                let item_list = serde_json::from_value(
                    cursor
                        .get("itemList")
                        .cloned()
                        .unwrap_or_else(|| serde_json::json!([])),
                )
                .map_err(|_| CommandError::internal("批量更新逐项结果无效"))?;
                Ok(SkillUpdateRecoveryView {
                    operation_id,
                    request: SkillUpdateRequest {
                        operation_id,
                        action,
                        target_list,
                        confirm: true,
                    },
                    item_list,
                    updated_at,
                })
            })
            .collect()
    }

    pub(crate) fn list_skill_cleanup_recoveries(
        &self,
    ) -> Result<Vec<SkillCleanupRecoveryView>, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let mut statement = connection.prepare("SELECT operation_id,updated_at FROM operations WHERE operation_kind='skill_install' AND owner_kind='app' AND status IN ('completed','cancelled') AND cleanup_status='failed' AND json_extract(cursor_json,'$.backupList') IS NOT NULL ORDER BY updated_at,operation_id LIMIT 100")?;
        statement
            .query_map([], |row| {
                let operation_id: String = row.get(0)?;
                Ok(SkillCleanupRecoveryView {
                    operation_id: Uuid::parse_str(&operation_id)
                        .map_err(|_| rusqlite::Error::InvalidQuery)?,
                    updated_at: row.get(1)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()
            .map_err(CommandError::from)
    }

    pub(crate) fn begin_skill_cleanup(
        &self,
        request: &SkillCleanupRequest,
        request_hash: &str,
    ) -> Result<Option<SkillCleanupResult>, CommandError> {
        self.transaction(|transaction| {
            super::portable_resource_publish_repository::require_no_resource_publication(transaction)?;
            if let Some(cursor) = transaction
                .query_row(
                    "SELECT cursor_json FROM operations WHERE operation_id=?1",
                    [request.operation_id.to_string()],
                    |row| row.get::<_, String>(0),
                )
                .optional()?
            {
                let cursor: serde_json::Value = serde_json::from_str(&cursor)
                    .map_err(|_| CommandError::internal("Skill 清理操作状态无法读取"))?;
                if cursor.get("requestHash").and_then(serde_json::Value::as_str)
                    != Some(request_hash)
                {
                    return Err(CommandError::new(
                        crate::domain::ErrorCode::OperationIdConflict,
                        "同一清理操作 ID 已用于不同参数",
                    ));
                }
                if let Some(result) = cursor.get("result") {
                    return serde_json::from_value(result.clone())
                        .map(Some)
                        .map_err(|_| CommandError::internal("Skill 清理结果类型不匹配"));
                }
                return Err(CommandError::new(
                    crate::domain::ErrorCode::OperationInProgress,
                    "Skill 清理操作尚未形成可重放结果",
                ));
            }
            let target_status: Option<(String, String)> = transaction
                .query_row(
                    "SELECT status,cleanup_status FROM operations WHERE operation_id=?1 AND operation_kind='skill_install' AND owner_kind='app'",
                    [request.cleanup_operation_id.to_string()],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;
            let Some((status, cleanup_status)) = target_status else {
                return Err(CommandError::not_found("Skill 更新清理操作不存在"));
            };
            if !matches!(status.as_str(), "completed" | "cancelled") || cleanup_status == "pending" {
                return Err(CommandError::conflict("Skill 更新尚未进入可清理状态"));
            }
            let now = unix_millis()?;
            let cursor = serde_json::json!({
                "requestHash": request_hash,
                "cleanupOperationId": request.cleanup_operation_id,
            });
            transaction.execute(
                "INSERT INTO operations(operation_id,operation_kind,owner_kind,phase,status,cancellable,cursor_json,created_at,updated_at) VALUES(?1,'skill_sync','app','preparing','running',0,?2,?3,?3)",
                params![request.operation_id.to_string(), cursor.to_string(), now],
            )?;
            Ok(None)
        })
    }

    pub(crate) fn finish_skill_cleanup(
        &self,
        request: &SkillCleanupRequest,
        request_hash: &str,
        result: &SkillCleanupResult,
    ) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            let now = unix_millis()?;
            let cursor = serde_json::json!({
                "requestHash": request_hash,
                "cleanupOperationId": request.cleanup_operation_id,
                "result": result,
            });
            if transaction.execute(
                "UPDATE operations SET phase='completed',status='completed',recovery_state='completed',cursor_json=?2,completed_at=?3,updated_at=?3 WHERE operation_id=?1 AND operation_kind='skill_sync' AND status='running'",
                params![request.operation_id.to_string(), cursor.to_string(), now],
            )? != 1 {
                return Err(CommandError::new(
                    crate::domain::ErrorCode::OperationInProgress,
                    "Skill 清理操作状态已变化，请读取操作状态",
                ));
            }
            Ok(())
        })
    }

    pub(crate) fn checkpoint_skill_update_plan(
        &self,
        operation_id: Uuid,
        plan: &serde_json::Value,
    ) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            let changed = transaction.execute("UPDATE operations SET phase='publishing',cancellable=0,cursor_json=json_set(cursor_json,'$.updatePlan',json(?2)),updated_at=?3 WHERE operation_id=?1 AND status='running' AND cancel_requested=0", params![operation_id.to_string(), plan.to_string(), unix_millis()?])?;
            if changed != 1 { return Err(CommandError::new(crate::domain::ErrorCode::Cancelled, "Skill 更新已取消或状态已变化，未发布当前目录")); }
            Ok(())
        })
    }

    pub(crate) fn skill_update_cancel_requested(
        &self,
        operation_id: Uuid,
    ) -> Result<bool, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        connection.query_row(
            "SELECT cancel_requested FROM operations WHERE operation_id=?1 AND operation_kind='skill_install' AND owner_kind='app'",
            [operation_id.to_string()],
            |row| row.get(0),
        ).map_err(Into::into)
    }

    pub(crate) fn record_skill_update_item(
        &self,
        operation_id: Uuid,
        item: &SkillUpdateItem,
    ) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            let changed = transaction.execute("UPDATE operations SET progress_current=progress_current+1,cancellable=1,phase=CASE WHEN cancel_requested=1 THEN 'cancelling' ELSE 'transferring' END,cursor_json=json_set(cursor_json,'$.itemList',json_insert(COALESCE(json_extract(cursor_json,'$.itemList'),'[]'),'$[#]',json(?2))),updated_at=?3 WHERE operation_id=?1 AND status IN ('running','cancel_requested') AND json_extract(cursor_json,'$.updatePlan') IS NULL", params![operation_id.to_string(), serde_json::to_string(item).map_err(|_| CommandError::internal("Skill 更新结果编码失败"))?, unix_millis()?])?;
            if changed != 1 { return Err(CommandError::conflict("Skill 更新检查点状态已变化")); }
            Ok(())
        })
    }

    pub(crate) fn commit_skill_update_item(
        &self,
        operation_id: Uuid,
        source: &SkillUpdateSource,
        expected_revision: u64,
        repository_path: &str,
        installed_version: &str,
        scanned: &crate::platform::skills::ScannedSkill,
        item: &SkillUpdateItem,
    ) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            let next_revision = expected_revision.checked_add(1).filter(|value| *value <= i64::MAX as u64).ok_or_else(|| CommandError::invalid("Skill 版本溢出"))?;
            let changed = transaction.execute("UPDATE skills SET name=?2,repository_path=?3,installed_version=?4,install_path=?5,content_hash=?6,revision=?7,updated_at=?8 WHERE id=?1 AND revision=?9", params![source.skill_id.to_string(), scanned.name, repository_path, installed_version, scanned.install_path, scanned.content_hash, next_revision as i64, unix_millis()?, expected_revision as i64])?;
            if changed != 1 { return Err(CommandError::conflict("Skill 在更新期间已变化，请重新检查")); }
            let old_content_hash = source
                .content_hash
                .as_deref()
                .ok_or_else(|| CommandError::conflict("Skill 缺少更新前内容哈希"))?;
            let backup_entry = serde_json::json!({
                "skillId": source.skill_id,
                "contentHash": old_content_hash,
            });
            let checkpointed = transaction.execute("UPDATE operations SET progress_current=progress_current+1,cancellable=1,phase='transferring',cursor_json=json_set(cursor_json,'$.itemList',json_insert(COALESCE(json_extract(cursor_json,'$.itemList'),'[]'),'$[#]',json(?2)),'$.backupList',json_insert(COALESCE(json_extract(cursor_json,'$.backupList'),'[]'),'$[#]',json(?3)),'$.updatePlan',NULL),updated_at=?4 WHERE operation_id=?1 AND status='running'", params![operation_id.to_string(), serde_json::to_string(item).map_err(|_| CommandError::internal("Skill 更新结果编码失败"))?, serde_json::to_string(&backup_entry).map_err(|_| CommandError::internal("Skill 备份记录编码失败"))?, unix_millis()?])?;
            if checkpointed != 1 { return Err(CommandError::conflict("Skill 更新检查点状态已变化")); }
            Ok(())
        })
    }

    pub fn finish_skill_update(
        &self,
        request: &SkillUpdateRequest,
        request_hash: &str,
        result: &SkillUpdateResult,
    ) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            let now = unix_millis()?;
            let previous_cursor: String = transaction.query_row(
                "SELECT cursor_json FROM operations WHERE operation_id=?1 AND status IN ('running','cancel_requested') AND json_extract(cursor_json,'$.updatePlan') IS NULL",
                [request.operation_id.to_string()],
                |row| row.get(0),
            )?;
            let previous_cursor: serde_json::Value = serde_json::from_str(&previous_cursor)
                .map_err(|_| CommandError::internal("Skill 更新操作状态无法读取"))?;
            let mut cursor = serde_json::json!({"requestHash": request_hash, "action": request.action, "targetList": request.target_list, "result": result});
            if let Some(backup_list) = previous_cursor.get("backupList") {
                cursor["backupList"] = backup_list.clone();
            }
            let cursor = cursor.to_string();
            let status = if result.item_list.iter().any(|item| item.status == "cancelled") { "cancelled" } else { "completed" };
            let changed = transaction.execute(
                "UPDATE operations SET phase='completed',status=?4,cancellable=0,cursor_json=?2,recovery_state='completed',completed_at=?3,updated_at=?3 WHERE operation_id=?1 AND status IN ('running','cancel_requested')",
                params![request.operation_id.to_string(), cursor, now, status],
            )?;
            if changed != 1 {
                return Err(CommandError::new(crate::domain::ErrorCode::OperationInProgress, "Skill 更新操作状态已变化，请读取操作状态"));
            }
            Ok(())
        })
    }

    pub(crate) fn read_skill_update_backups(
        &self,
        operation_id: Uuid,
    ) -> Result<Vec<(Uuid, String)>, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let cursor: String = connection.query_row(
            "SELECT cursor_json FROM operations WHERE operation_id=?1 AND operation_kind='skill_install' AND owner_kind='app'",
            [operation_id.to_string()],
            |row| row.get(0),
        )?;
        let cursor: serde_json::Value = serde_json::from_str(&cursor)
            .map_err(|_| CommandError::internal("Skill 更新游标无效"))?;
        cursor
            .get("backupList")
            .cloned()
            .unwrap_or_else(|| serde_json::json!([]))
            .as_array()
            .ok_or_else(|| CommandError::internal("Skill 备份清单无效"))?
            .iter()
            .map(|entry| {
                let skill_id = entry
                    .get("skillId")
                    .and_then(serde_json::Value::as_str)
                    .ok_or_else(|| CommandError::internal("Skill 备份归属无效"))
                    .and_then(|value| {
                        Uuid::parse_str(value)
                            .map_err(|_| CommandError::internal("Skill 备份归属无效"))
                    })?;
                let content_hash = entry
                    .get("contentHash")
                    .and_then(serde_json::Value::as_str)
                    .filter(|value| value.len() == 64)
                    .ok_or_else(|| CommandError::internal("Skill 备份哈希无效"))?
                    .to_owned();
                Ok((skill_id, content_hash))
            })
            .collect()
    }

    pub(crate) fn mark_skill_update_cleanup(
        &self,
        operation_id: Uuid,
        failed: bool,
    ) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            let now = unix_millis()?;
            transaction.execute(
                "UPDATE operations SET cleanup_status=?2,recovery_state=?3,updated_at=?4 WHERE operation_id=?1 AND operation_kind='skill_install' AND owner_kind='app' AND status IN ('completed','cancelled')",
                params![
                    operation_id.to_string(),
                    if failed { "failed" } else { "completed" },
                    if failed { "pending" } else { "completed" },
                    now,
                ],
            )?;
            Ok(())
        })
    }

    pub fn begin_skill_install(
        &self,
        request: &SkillInstallRequest,
        request_hash: &str,
    ) -> Result<Option<SkillInstallResult>, CommandError> {
        self.transaction(|transaction| {
            super::portable_resource_publish_repository::require_no_resource_publication(transaction)?;
            if let Some((cursor, status)) = transaction
                .query_row(
                    "SELECT cursor_json,status FROM operations WHERE operation_id=?1",
                    [request.operation_id.to_string()],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
                )
                .optional()?
            {
                let value: serde_json::Value = serde_json::from_str(&cursor)
                    .map_err(|_| CommandError::internal("Skill 操作状态无法读取"))?;
                if value.get("requestHash").and_then(serde_json::Value::as_str)
                    != Some(request_hash)
                {
                    return Err(CommandError::new(
                        crate::domain::ErrorCode::OperationIdConflict,
                        "同一 operation ID 已用于不同 Skill 安装参数",
                    ));
                }
                if let Some(result) = value.get("result") {
                    return serde_json::from_value(result.clone())
                        .map(Some)
                        .map_err(|_| CommandError::internal("Skill 安装结果类型不匹配"));
                }
                return Err(CommandError::new(
                    if status == "recovery_required" {
                        crate::domain::ErrorCode::RecoveryRequired
                    } else {
                        crate::domain::ErrorCode::OperationInProgress
                    },
                    "Skill 安装操作尚未形成可重放结果",
                ));
            }
            let skill_exists: bool = transaction.query_row(
                "SELECT EXISTS(SELECT 1 FROM skills WHERE id=?1)",
                [request.skill_id.to_string()],
                |row| row.get(0),
            )?;
            if skill_exists {
                return Err(CommandError::conflict("Skill ID 已存在，请重新生成安装操作"));
            }
            let install_pending: bool = transaction.query_row(
                "SELECT EXISTS(SELECT 1 FROM operations WHERE operation_kind='skill_install' AND owner_kind='skill' AND owner_id=?1 AND status IN ('running','cancel_requested','recovery_required'))",
                [request.skill_id.to_string()], |row| row.get(0),
            )?;
            if install_pending {
                return Err(CommandError::conflict("该 Skill 已有安装或恢复操作，请先查看操作状态"));
            }
            let now = unix_millis()?;
            let cursor = serde_json::json!({
                "requestHash": request_hash,
                "skillId": request.skill_id,
                "origin": request.origin,
                "targetPath": format!("skills/{}", request.skill_id),
                "stagePath": format!("skills/.agent-dock-install-{}", request.operation_id),
            })
            .to_string();
            transaction.execute(
                "INSERT INTO operations(operation_id,operation_kind,owner_kind,owner_id,phase,status,progress_current,cancellable,cursor_json,created_at,updated_at) VALUES(?1,'skill_install','skill',?2,'transferring','running',0,1,?3,?4,?4)",
                params![request.operation_id.to_string(), request.skill_id.to_string(), cursor, now],
            )?;
            Ok(None)
        })
    }

    pub fn commit_skill_install(
        &self,
        request: &SkillInstallRequest,
        request_hash: &str,
        result: &SkillInstallResult,
        scanned: &crate::platform::skills::ScannedSkill,
    ) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            let now = unix_millis()?;
            insert_install_metadata(transaction, result, scanned, now)?;
            let cursor = serde_json::json!({"requestHash": request_hash, "result": result}).to_string();
            let changed = transaction.execute(
                "UPDATE operations SET phase='completed',status='completed',cancellable=0,progress_current=?2,progress_total=?2,cursor_json=?3,recovery_state='completed',completed_at=?4,updated_at=?4 WHERE operation_id=?1 AND status='running'",
                params![request.operation_id.to_string(), result.file_count, cursor, now],
            )?;
            if changed != 1 {
                return Err(CommandError::new(
                    crate::domain::ErrorCode::OperationInProgress,
                    "Skill 安装操作状态已变化，请读取操作状态",
                ));
            }
            Ok(())
        })
    }

    pub fn fail_skill_install(
        &self,
        operation_id: Uuid,
        error: &CommandError,
    ) -> Result<(), CommandError> {
        self.fail_skill_install_with_issue(operation_id, error, "")
    }

    pub fn skill_install_checkpoint(
        &self,
        operation_id: Uuid,
        current: u64,
        total: u64,
    ) -> Result<(), CommandError> {
        let cancelled = self.transaction(|transaction| {
            let cancel_requested: bool = transaction.query_row(
                "SELECT cancel_requested FROM operations WHERE operation_id=?1", [operation_id.to_string()], |row| row.get(0),
            )?;
            transaction.execute(
                "UPDATE operations SET progress_current=?2,progress_total=?3,updated_at=?4 WHERE operation_id=?1",
                params![operation_id.to_string(), current, total, unix_millis()?],
            )?;
            Ok(cancel_requested)
        })?;
        if cancelled {
            return Err(CommandError::new(
                crate::domain::ErrorCode::Cancelled,
                "Skill 安装已取消，未发布目标目录",
            ));
        }
        Ok(())
    }

    pub fn prepare_skill_install_publish(
        &self,
        operation_id: Uuid,
        content_hash: &str,
    ) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            let changed = transaction.execute(
                "UPDATE operations SET phase='publishing',cancellable=0,cursor_json=json_set(cursor_json,'$.contentHash',?2),updated_at=?3 WHERE operation_id=?1 AND status='running' AND cancel_requested=0",
                params![operation_id.to_string(), content_hash, unix_millis()?],
            )?;
            if changed != 1 {
                return Err(CommandError::new(crate::domain::ErrorCode::Cancelled, "Skill 安装已取消或状态已变化，未发布目标目录"));
            }
            Ok(())
        })
    }

    pub(crate) fn prepare_skill_install_stage(
        &self,
        operation_id: Uuid,
        plan: &SkillInstallPlan,
    ) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            if transaction.execute(
                "UPDATE operations SET phase='preparing',cursor_json=json_set(cursor_json,'$.installPlan',json(?2),'$.contentHash',?3),updated_at=?4 WHERE operation_id=?1 AND status='running' AND cancel_requested=0",
                params![operation_id.to_string(), serde_json::to_string(plan).map_err(|_| CommandError::internal("安装计划编码失败"))?, plan.result.content_hash, unix_millis()?],
            )? != 1 { return Err(CommandError::new(crate::domain::ErrorCode::Cancelled, "安装已取消或状态已变化")); }
            Ok(())
        })
    }

    pub fn fail_skill_install_with_issue(
        &self,
        operation_id: Uuid,
        error: &CommandError,
        issue_code: &str,
    ) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            let now = unix_millis()?;
            transaction.execute(
                "UPDATE operations SET phase='failed',status=?6,cancellable=0,error_code=?2,error_message=?3,cursor_json=json_set(cursor_json,'$.errorCode',?2,'$.issueCode',?4),completed_at=?5,updated_at=?5 WHERE operation_id=?1 AND status IN ('running','accepted','cancel_requested')",
                params![operation_id.to_string(), error_code_name(error), error.message, issue_code, now, if matches!(error.code, crate::domain::ErrorCode::Cancelled) { "cancelled" } else { "failed" }],
            )?;
            Ok(())
        })
    }

    pub fn mark_skill_install_recovery(
        &self,
        operation_id: Uuid,
        error: &CommandError,
    ) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            transaction.execute(
                "UPDATE operations SET phase='recovery_required',status='recovery_required',recovery_state='required',cancellable=0,completed_at=NULL,error_code=?2,error_message=?3,updated_at=?4 WHERE operation_id=?1",
                params![operation_id.to_string(), error_code_name(error), error.message, unix_millis()?],
            )?;
            Ok(())
        })
    }

    pub fn scan_skills(
        &self,
        request: &SkillScanRequest,
        report: &SkillScanReport,
    ) -> Result<SkillScanResult, CommandError> {
        self.transaction(|transaction| {
            super::portable_resource_publish_repository::require_no_resource_publication(transaction)?;
            let request_hash = request_hash(request)?;
            if let Some(result) = operation_result::<SkillScanResult>(
                transaction,
                request.operation_id,
                &request_hash,
            )? {
                return Ok(result);
            }
            let now = unix_millis()?;
            let mut updated_count = 0_u32;
            let mut unchanged_count = 0_u32;
            let mut pending_issue_list = Vec::new();
            for skill in &report.skill_list {
                let id = skill.skill_id.to_string();
                let pending: bool = transaction.query_row("SELECT EXISTS(SELECT 1 FROM operations WHERE operation_kind='skill_install' AND owner_kind='skill' AND owner_id=?1 AND status IN ('accepted','running','cancel_requested','recovery_required'))", [&id], |row| row.get(0))?;
                if pending { pending_issue_list.push(SkillScanIssue { relative_path: id, code: "install_pending".into() }); continue; }
                let existing: Option<(String, Option<String>, String, i64)> = transaction
                    .query_row(
                        "SELECT name,content_hash,install_path,revision FROM skills WHERE id=?1",
                        [&id],
                        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
                    )
                    .optional()?;
                match existing {
                    None => {
                        transaction.execute(
                            "INSERT INTO skills(id,name,install_path,content_hash,enabled,revision,created_at,updated_at) VALUES(?1,?2,?3,?4,1,0,?5,?5)",
                            params![id, skill.name, skill.install_path, skill.content_hash, now],
                        )?;
                        updated_count = updated_count.saturating_add(1);
                    }
                    Some((name, content_hash, install_path, _revision))
                        if name == skill.name
                            && content_hash.as_deref() == Some(skill.content_hash.as_str())
                            && install_path == skill.install_path =>
                    {
                        unchanged_count = unchanged_count.saturating_add(1);
                    }
                    Some((_name, _content_hash, _install_path, revision)) => {
                        let next_revision = u64::try_from(revision)
                            .ok()
                            .and_then(|value| value.checked_add(1))
                            .filter(|value| *value <= i64::MAX as u64)
                            .ok_or_else(|| CommandError::invalid("Skill 版本溢出"))?;
                        transaction.execute(
                            "UPDATE skills SET name=?2,install_path=?3,content_hash=?4,revision=?5,updated_at=?6 WHERE id=?1 AND revision=?7",
                            params![id, skill.name, skill.install_path, skill.content_hash, next_revision as i64, now, revision],
                        )?;
                        updated_count = updated_count.saturating_add(1);
                    }
                }
            }
            let result = SkillScanResult {
                operation_id: request.operation_id,
                discovered_count: u32::try_from(report.skill_list.len()).unwrap_or(u32::MAX),
                updated_count,
                unchanged_count,
                issue_list: report
                    .issue_list
                    .iter()
                    .map(|issue| SkillScanIssue {
                        relative_path: issue.relative_path.clone(),
                        code: issue.code.clone(),
                    })
                    .chain(pending_issue_list)
                    .collect(),
            };
            store_skill_scan_operation(
                transaction,
                request.operation_id,
                &request_hash,
                &result,
                now,
            )?;
            Ok(result)
        })
    }

    pub fn search_skills(&self, request: &SkillSearchRequest) -> Result<SkillPage, CommandError> {
        let offset = request.validate()?;
        let next_offset = offset
            .checked_add(request.limit)
            .ok_or_else(|| CommandError::invalid("Skill 分页游标超出范围"))?;
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let mut statement = connection.prepare("SELECT id,name,repository_id,repository_path,source_url,installed_version,content_hash,enabled,revision,created_at,updated_at FROM skills WHERE (?1 IS NULL OR instr(lower(name),lower(?1))>0 OR instr(lower(COALESCE(repository_path,'')),lower(?1))>0 OR instr(lower(COALESCE(installed_version,'')),lower(?1))>0) ORDER BY name,id LIMIT ?2 OFFSET ?3")?;
        let row_list = statement
            .query_map(params![request.query, request.limit + 1, offset], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, Option<String>>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, Option<String>>(5)?,
                    row.get::<_, Option<String>>(6)?,
                    row.get::<_, bool>(7)?,
                    row.get::<_, u64>(8)?,
                    row.get::<_, i64>(9)?,
                    row.get::<_, i64>(10)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let has_more = row_list.len() > request.limit as usize;
        let item_list = row_list
            .into_iter()
            .take(request.limit as usize)
            .map(
                |(
                    id,
                    name,
                    repository_id,
                    repository_path,
                    source_url,
                    installed_version,
                    content_hash,
                    enabled,
                    revision,
                    created_at,
                    updated_at,
                )| {
                    let skill_id = Uuid::parse_str(&id)
                        .map_err(|_| CommandError::internal("Skill ID 无效"))?;
                    Ok(SkillView {
                        skill_id,
                        name,
                        repository_id: repository_id
                            .map(|value| Uuid::parse_str(&value))
                            .transpose()
                            .map_err(|_| CommandError::internal("Skill 仓库引用无效"))?,
                        repository_path,
                        source_url: safe_source_url(source_url),
                        installed_version,
                        content_hash,
                        enabled,
                        revision,
                        created_at,
                        updated_at,
                        binding_list: read_skill_bindings(&connection, skill_id)?,
                    })
                },
            )
            .collect::<Result<Vec<_>, CommandError>>()?;
        let next_cursor = has_more.then(|| next_offset.to_string());
        Ok(crate::domain::Page {
            items: item_list,
            has_more,
            next_cursor,
        })
    }

    pub fn set_skill_binding(
        &self,
        request: &SkillBindingWriteRequest,
    ) -> Result<SkillView, CommandError> {
        self.transaction(|transaction| {
            super::portable_resource_publish_repository::require_no_resource_publication(transaction)?;
            let request_hash = request_hash(request)?;
            if let Some(result) = operation_result::<SkillView>(
                transaction,
                request.operation_id,
                &request_hash,
            )? {
                return Ok(result);
            }
            let skill_id = request.skill_id.to_string();
            if transaction
                .query_row("SELECT 1 FROM skills WHERE id=?1", [&skill_id], |_| Ok(()))
                .optional()?
                .is_none()
            {
                return Err(CommandError::not_found("Skill 不存在"));
            }
            let tool_id = request.tool_id.as_str();
            let target_path = &request.target_path;
            let existing_revision: Option<i64> = transaction
                .query_row(
                    "SELECT revision FROM skill_bindings WHERE skill_id=?1 AND tool_id=?2 AND target_path=?3",
                    params![skill_id, tool_id, target_path],
                    |row| row.get(0),
                )
                .optional()?;
            // 显式新增/编辑意图与 revision CAS 同事务核对，避免 revision=0 混淆。
            if request
                .expected_binding_exists
                .is_some_and(|expected| expected != existing_revision.is_some())
            {
                return Err(CommandError::conflict(
                    "Skill 工具绑定存在状态已变化，请重新加载",
                ));
            }
            match existing_revision {
                Some(_) => {
                    if transaction.execute(
                        "UPDATE skill_bindings SET enabled=?1,revision=revision+1,sync_status='pending' WHERE skill_id=?2 AND tool_id=?3 AND target_path=?4 AND revision=?5",
                        params![request.enabled, skill_id, tool_id, target_path, request.expected_revision as i64],
                    )? != 1 {
                        return Err(CommandError::conflict("Skill 工具绑定已变化，请重新加载"));
                    }
                }
                None => {
                    if request.expected_revision != 0 {
                        return Err(CommandError::conflict("Skill 工具绑定不存在，请重新加载"));
                    }
                    let occupied: bool = transaction.query_row(
                        "SELECT EXISTS(SELECT 1 FROM skill_bindings WHERE tool_id=?1 AND target_path=?2)",
                        params![tool_id, target_path],
                        |row| row.get(0),
                    )?;
                    if occupied {
                        return Err(CommandError::conflict("该工具目标路径已被其他 Skill 绑定"));
                    }
                    transaction.execute(
                        "INSERT INTO skill_bindings(skill_id,tool_id,target_path,enabled,sync_status,revision) VALUES(?1,?2,?3,?4,'pending',0)",
                        params![skill_id, tool_id, target_path, request.enabled],
                    )?;
                }
            }
            let view = read_skill(transaction, request.skill_id)?;
            store_skill_operation(
                transaction,
                request.operation_id,
                request.skill_id,
                &request_hash,
                &view,
                unix_millis()?,
            )?;
            Ok(view)
        })
    }

    pub fn set_skill_bindings_enabled(
        &self,
        request: &SkillSetBindingsEnabledRequest,
    ) -> Result<SkillView, CommandError> {
        self.transaction(|transaction| {
            super::portable_resource_publish_repository::require_no_resource_publication(transaction)?;
            let request_hash = request_hash(request)?;
            if let Some(result) = operation_result::<SkillView>(
                transaction,
                request.operation_id,
                &request_hash,
            )? {
                return Ok(result);
            }
            let skill_id = request.skill_id.to_string();
            if transaction
                .query_row("SELECT 1 FROM skills WHERE id=?1", [&skill_id], |_| Ok(()))
                .optional()?
                .is_none()
            {
                return Err(CommandError::not_found("Skill 不存在"));
            }
            for binding in &request.binding_list {
                if transaction.execute(
                    "UPDATE skill_bindings SET enabled=?1,revision=revision+1,sync_status='pending' WHERE skill_id=?2 AND tool_id=?3 AND target_path=?4 AND revision=?5",
                    params![
                        request.enabled,
                        skill_id,
                        binding.tool_id.as_str(),
                        binding.target_path,
                        binding.expected_revision as i64
                    ],
                )? != 1 {
                    return Err(CommandError::conflict(
                        "Skill 工具绑定不存在或已变化，请重新加载",
                    ));
                }
            }
            let view = read_skill(transaction, request.skill_id)?;
            store_skill_operation(
                transaction,
                request.operation_id,
                request.skill_id,
                &request_hash,
                &view,
                unix_millis()?,
            )?;
            Ok(view)
        })
    }
}

fn store_skill_scan_operation(
    transaction: &Transaction<'_>,
    operation_id: Uuid,
    request_hash: &str,
    result: &SkillScanResult,
    now: i64,
) -> Result<(), CommandError> {
    let cursor = serde_json::json!({"requestHash": request_hash, "result": result}).to_string();
    transaction.execute(
        "INSERT INTO operations(operation_id,operation_kind,owner_kind,phase,status,cursor_json,created_at,updated_at,completed_at) VALUES(?1,'skill_sync','app','completed','committed',?2,?3,?3,?3)",
        params![operation_id.to_string(), cursor, now],
    )?;
    Ok(())
}

pub(super) fn read_skill(
    connection: &Connection,
    skill_id: Uuid,
) -> Result<SkillView, CommandError> {
    let row = connection
        .query_row(
            "SELECT id,name,repository_id,repository_path,source_url,installed_version,content_hash,enabled,revision,created_at,updated_at FROM skills WHERE id=?1",
            [skill_id.to_string()],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, Option<String>>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, Option<String>>(5)?,
                    row.get::<_, Option<String>>(6)?,
                    row.get::<_, bool>(7)?,
                    row.get::<_, u64>(8)?,
                    row.get::<_, i64>(9)?,
                    row.get::<_, i64>(10)?,
                ))
            },
        )
        .optional()?
        .ok_or_else(|| CommandError::not_found("Skill 不存在"))?;
    let (
        _,
        name,
        repository_id,
        repository_path,
        source_url,
        installed_version,
        content_hash,
        enabled,
        revision,
        created_at,
        updated_at,
    ) = row;
    Ok(SkillView {
        skill_id,
        name,
        repository_id: repository_id
            .map(|value| Uuid::parse_str(&value))
            .transpose()
            .map_err(|_| CommandError::internal("Skill 仓库引用无效"))?,
        repository_path,
        source_url: safe_source_url(source_url),
        installed_version,
        content_hash,
        enabled,
        revision,
        created_at,
        updated_at,
        binding_list: read_skill_bindings(connection, skill_id)?,
    })
}

fn read_skill_bindings(
    connection: &Connection,
    skill_id: Uuid,
) -> Result<Vec<SkillBindingView>, CommandError> {
    let mut statement = connection.prepare(
        "SELECT tool_id,target_path,enabled,sync_status,last_synced_hash,last_synced_at,revision FROM skill_bindings WHERE skill_id=?1 ORDER BY tool_id,target_path",
    )?;
    statement
        .query_map([skill_id.to_string()], |row| {
            let tool_id: String = row.get(0)?;
            let tool_id =
                serde_json::from_value(serde_json::Value::String(tool_id)).map_err(|error| {
                    rusqlite::Error::FromSqlConversionFailure(
                        0,
                        rusqlite::types::Type::Text,
                        Box::new(error),
                    )
                })?;
            Ok(SkillBindingView {
                tool_id,
                target_path: row.get(1)?,
                enabled: row.get(2)?,
                sync_status: row.get(3)?,
                last_synced_hash: row.get(4)?,
                last_synced_at: row.get(5)?,
                revision: u64::try_from(row.get::<_, i64>(6)?).map_err(|error| {
                    rusqlite::Error::FromSqlConversionFailure(
                        6,
                        rusqlite::types::Type::Integer,
                        Box::new(error),
                    )
                })?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()
        .map_err(CommandError::from)
}

fn store_skill_operation<T: Serialize>(
    transaction: &Transaction<'_>,
    operation_id: Uuid,
    skill_id: Uuid,
    request_hash: &str,
    result: &T,
    now: i64,
) -> Result<(), CommandError> {
    let cursor = serde_json::json!({"requestHash": request_hash, "result": result}).to_string();
    transaction.execute(
        "INSERT INTO operations(operation_id,operation_kind,owner_kind,owner_id,phase,status,cursor_json,created_at,updated_at,completed_at) VALUES(?1,'skill_sync','skill',?2,'completed','committed',?3,?4,?4,?4)",
        params![operation_id.to_string(), skill_id.to_string(), cursor, now],
    )?;
    Ok(())
}

pub(super) fn insert_install_metadata(
    transaction: &Transaction<'_>,
    result: &SkillInstallResult,
    scanned: &crate::platform::skills::ScannedSkill,
    now: i64,
) -> Result<(), CommandError> {
    if result.skill_id != scanned.skill_id
        || result.content_hash != scanned.content_hash
        || scanned.install_path != format!("skills/{}", result.skill_id)
    {
        return Err(CommandError::conflict("安装元数据与实体不一致"));
    }
    if let Some(repository_id) = result.repository_id {
        transaction.execute("INSERT INTO skill_repos(id,repository_url,branch,enabled,revision,created_at,updated_at) VALUES(?1,?2,?3,1,0,?4,?4)", params![repository_id.to_string(), result.source_url, result.branch, now])?;
    }
    transaction.execute("INSERT INTO skills(id,name,repository_id,repository_path,source_url,installed_version,install_path,content_hash,enabled,revision,created_at,updated_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,1,0,?9,?9)", params![result.skill_id.to_string(), scanned.name, result.repository_id.map(|id| id.to_string()), result.repository_path, result.source_url, result.installed_version, scanned.install_path, scanned.content_hash, now])?;
    Ok(())
}

fn safe_source_url(value: Option<String>) -> Option<String> {
    let value = value?;
    if value.strip_prefix("urn:sha256:").is_some_and(|hash| {
        hash.len() == 64
            && hash
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    }) {
        return Some(value);
    }
    let parsed = reqwest::Url::parse(&value).ok()?;
    if !["http", "https"].contains(&parsed.scheme())
        || parsed.host_str().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return None;
    }
    Some(value)
}

fn error_code_name(error: &CommandError) -> String {
    serde_json::to_value(&error.code)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_else(|| "internal".into())
}
