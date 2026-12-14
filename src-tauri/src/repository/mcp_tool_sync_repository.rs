use super::{
    Database,
    mcp_repository::{read_mcp, read_mcp_credential_refs},
};
use crate::domain::{
    CommandError, ErrorCode, ToolId, backup::ToolRestorePointPlan, mcp::tool_sync::*,
};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use uuid::Uuid;

fn read_source(
    connection: &Connection,
    selection: &McpToolSyncSelection,
) -> Result<McpToolSyncSource, CommandError> {
    let mcp = read_mcp(connection, selection.mcp_id)?;
    let binding = mcp
        .binding_list
        .iter()
        .find(|item| item.tool_id == selection.tool_id)
        .ok_or_else(|| CommandError::not_found("MCP 尚未绑定此工具"))?;
    if mcp.revision != selection.expected_mcp_revision
        || binding.revision != selection.expected_binding_revision
    {
        return Err(CommandError::conflict("MCP 或工具绑定已变化，请重新加载"));
    }
    let pending: bool = connection.query_row("SELECT EXISTS(SELECT 1 FROM credential_pending_operations WHERE owner_kind='mcp' AND owner_id=?1)", [selection.mcp_id.to_string()], |row| row.get(0))?;
    if pending {
        return Err(CommandError::new(
            ErrorCode::RecoveryRequired,
            "MCP 凭据存在待恢复操作",
        ));
    }
    Ok(McpToolSyncSource {
        mcp_id: mcp.mcp_id,
        tool_id: selection.tool_id.clone(),
        config: mcp.config,
        reference_list: read_mcp_credential_refs(connection, mcp.mcp_id)?,
        enabled: binding.enabled,
        mcp_revision: mcp.revision,
        binding_revision: binding.revision,
    })
}

fn record_snapshot(
    transaction: &Transaction<'_>,
    operation_id: Uuid,
    tool_id: &ToolId,
    file_path: &str,
    after_hash: &str,
) -> Result<(), CommandError> {
    let has_change: bool = transaction.query_row(
        "SELECT before_hash<>after_hash FROM pending_operation_files WHERE operation_id=?1 AND file_path=?2 AND after_hash=?3 AND phase='published'",
        params![operation_id.to_string(), file_path, after_hash], |row| row.get(0),
    )?;
    let first = super::provider_switch_repository::read_first_restore_point(
        transaction,
        tool_id,
        mcp_config_path_id(tool_id)?,
    )?;
    if has_change && first.is_none() {
        return Err(CommandError::new(
            ErrorCode::BackupUnavailable,
            "MCP 首写恢复点索引缺失",
        ));
    }
    let now = crate::domain::unix_millis()?;
    transaction.execute(
        "INSERT INTO tool_snapshots(tool_id,file_path,file_hash,desired_hash,projection_version,last_written_at,last_verified_at,revision,restore_backup_id,sync_status) VALUES(?1,?2,?3,?3,'mcp-user-v1',?4,?5,1,?6,'synced') ON CONFLICT(tool_id,file_path) DO UPDATE SET file_hash=?3,desired_hash=?3,projection_version='mcp-user-v1',last_written_at=COALESCE(?4,last_written_at),last_verified_at=?5,revision=revision+1,restore_backup_id=?6,sync_status='synced'",
        params![tool_id.as_str(), file_path, after_hash, has_change.then_some(now), now, first.map(|plan| plan.backup_id.to_string())],
    )?;
    Ok(())
}

impl Database {
    pub(crate) fn mcp_tool_operation_status(
        &self,
        operation_id: Uuid,
        tool_id: &ToolId,
        mcp_id: Option<Uuid>,
    ) -> Result<crate::domain::operation::OperationStatusResponse, CommandError> {
        mcp_config_path_id(tool_id)?;
        if operation_id.get_version_num() != 4 || mcp_id.is_some_and(|id| id.get_version_num() != 4)
        {
            return Err(CommandError::invalid("MCP 操作身份无效"));
        }
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let record: Option<(String, Option<String>, String)> = connection.query_row(
            "SELECT owner_kind,owner_id,cursor_json FROM operations WHERE operation_id=?1 AND operation_kind='mcp_sync'",
            [operation_id.to_string()], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        ).optional()?;
        let (owner_kind, owner_id, cursor) =
            record.ok_or_else(|| CommandError::not_found("MCP 同步操作不存在"))?;
        let cursor: serde_json::Value = serde_json::from_str(&cursor)
            .map_err(|_| CommandError::internal("MCP 操作收据无法读取"))?;
        let ownership_list: Vec<McpToolOwnership> = if mcp_id.is_some() {
            if owner_kind != "mcp"
                || owner_id != mcp_id.map(|id| id.to_string())
                || cursor.pointer("/targetState/ownershipList").is_some()
            {
                return Err(CommandError::conflict("MCP 操作的资源或类型不符"));
            }
            vec![
                serde_json::from_value(
                    cursor
                        .pointer("/targetState/ownership")
                        .cloned()
                        .unwrap_or_default(),
                )
                .map_err(|_| CommandError::conflict("MCP 操作缺少单条归属证明"))?,
            ]
        } else {
            if owner_kind != "tool"
                || owner_id.is_some()
                || cursor.pointer("/targetState/ownership").is_some()
            {
                return Err(CommandError::conflict("MCP 操作不是工具批量同步"));
            }
            serde_json::from_value(
                cursor
                    .pointer("/targetState/ownershipList")
                    .cloned()
                    .unwrap_or_default(),
            )
            .map_err(|_| CommandError::conflict("MCP 操作缺少批量归属证明"))?
        };
        if ownership_list.is_empty()
            || ownership_list.len() > 32
            || ownership_list.iter().any(|entry| {
                &entry.source.tool_id != tool_id
                    || mcp_id.is_some_and(|id| entry.source.mcp_id != id)
            })
        {
            return Err(CommandError::conflict(
                "MCP 操作的工具或资源归属不符，请按原操作 ID 核实",
            ));
        }
        super::read_operation_status(&connection, operation_id)
    }

    pub(crate) fn mcp_tool_batch_sources(
        &self,
        selection: &McpToolBatchSelection,
    ) -> Result<Vec<McpToolSyncSource>, CommandError> {
        selection.validate()?;
        self.transaction(|transaction| {
            selection
                .item_list
                .iter()
                .map(|item| read_source(transaction, &selection.selection(item)))
                .collect()
        })
    }

    pub(crate) fn mcp_tool_sync_source(
        &self,
        selection: &McpToolSyncSelection,
    ) -> Result<McpToolSyncSource, CommandError> {
        self.transaction(|transaction| read_source(transaction, selection))
    }

    pub(crate) fn mcp_tool_ownership(
        &self,
        mcp_id: Uuid,
        tool_id: &ToolId,
        file_path: &str,
    ) -> Result<Option<McpToolOwnership>, CommandError> {
        self.transaction(|transaction| {
            let json: Option<String> = transaction.query_row(
                "SELECT entry.value FROM operations o,json_each(COALESCE(json_extract(o.cursor_json,'$.targetState.ownershipList'),json_extract(o.cursor_json,'$.projectNativeReceipts.mcpOwnershipList'),json_array(json_extract(o.cursor_json,'$.targetState.ownership')))) entry WHERE ((o.operation_kind='mcp_sync' AND o.owner_kind IN ('mcp','tool')) OR (o.operation_kind='config_publish' AND o.owner_kind='project' AND o.status='committed')) AND o.status='committed' AND json_extract(entry.value,'$.source.mcpId')=?1 AND json_extract(entry.value,'$.source.toolId')=?2 AND json_extract(entry.value,'$.filePath')=?3 ORDER BY o.rowid DESC LIMIT 1",
                params![mcp_id.to_string(), tool_id.as_str(), file_path], |row| row.get(0)).optional()?;
            json.map(|value| serde_json::from_str(&value).map_err(|_| CommandError::internal("MCP 归属收据无法读取"))).transpose()
        })
    }

    pub(crate) fn mcp_sync_first_restore_point(
        &self,
        tool_id: &ToolId,
    ) -> Result<Option<ToolRestorePointPlan>, CommandError> {
        self.transaction(|transaction| {
            super::provider_switch_repository::read_first_restore_point(
                transaction,
                tool_id,
                mcp_config_path_id(tool_id)?,
            )
        })
    }

    /// 文件读回后，重新核对源版本并与归属收据及操作终态同事务提交。
    pub(crate) fn commit_mcp_tool_sync(
        &self,
        request: &McpToolSyncRequest,
        source: &McpToolSyncSource,
        request_hash: &str,
        file_path: &str,
        after_hash: &str,
    ) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            let current = read_source(transaction, &request.selection)?;
            if serde_json::to_value(&current).map_err(|_| CommandError::internal("MCP 来源无法编码"))? != serde_json::to_value(source).map_err(|_| CommandError::internal("MCP 来源无法编码"))? {
                return Err(CommandError::conflict("MCP 同步来源已变化，保留待恢复记录"));
            }
            let ready: bool = transaction.query_row(
                "SELECT EXISTS(SELECT 1 FROM pending_operations p JOIN operations o USING(operation_id) JOIN pending_operation_files f USING(operation_id) WHERE p.operation_id=?1 AND p.operation_type='mcp_tool_sync' AND p.request_hash=?2 AND p.phase='files_published' AND o.operation_kind='mcp_sync' AND o.owner_kind='mcp' AND o.owner_id=?3 AND o.status='running' AND f.file_path=?4 AND f.after_hash=?5 AND json_extract(p.target_state_json,'$.ownership.source')=json(?6))",
                params![request.operation_id.to_string(), request_hash, source.mcp_id.to_string(), file_path, after_hash, serde_json::to_value(source).map_err(|_| CommandError::internal("MCP 来源无法编码"))?.to_string()], |row| row.get(0))?;
            if !ready { return Err(CommandError::conflict("MCP 同步计划或发布收据不一致")); }
            record_snapshot(transaction, request.operation_id, &source.tool_id, file_path, after_hash)?;
            Self::complete_config_pending_in_transaction(transaction, request.operation_id, request_hash, "committed", Some(source.binding_revision))
        })
    }

    /// 任一绑定 CAS 或终态提交失败时，整个 SQLite 事务回滚，文件由原操作恢复。
    pub(crate) fn commit_mcp_tool_batch(
        &self,
        request: &McpToolBatchRequest,
        source_list: &[McpToolSyncSource],
        ownership_list: &[McpToolOwnership],
        request_hash: &str,
        file_path: &str,
        after_hash: &str,
    ) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            for (item, source) in request.selection.item_list.iter().zip(source_list) {
                let current = read_source(transaction, &request.selection.selection(item))?;
                if serde_json::to_value(&current).map_err(|_| CommandError::internal("MCP 来源无法编码"))? != serde_json::to_value(source).map_err(|_| CommandError::internal("MCP 来源无法编码"))? {
                    return Err(CommandError::conflict("批量 MCP 来源已变化，保留恢复记录"));
                }
            }
            let ready: bool = transaction.query_row(
                "SELECT EXISTS(SELECT 1 FROM pending_operations p JOIN operations o USING(operation_id) JOIN pending_operation_files f USING(operation_id) WHERE p.operation_id=?1 AND p.operation_type='mcp_tool_batch_sync' AND p.request_hash=?2 AND p.phase='files_published' AND o.operation_kind='mcp_sync' AND o.owner_kind='tool' AND o.owner_id IS NULL AND p.tool_id=?3 AND o.status='running' AND f.file_path=?4 AND f.after_hash=?5 AND json_extract(p.target_state_json,'$.ownershipList')=json(?6))",
                params![request.operation_id.to_string(), request_hash, request.selection.tool_id.as_str(), file_path, after_hash, serde_json::to_value(ownership_list).map_err(|_| CommandError::internal("MCP 归属无法编码"))?.to_string()], |row| row.get(0))?;
            if !ready || source_list.len() != request.selection.item_list.len() || ownership_list.len() != source_list.len() {
                return Err(CommandError::conflict("批量 MCP 计划或发布收据不一致"));
            }
            for (item, source) in request.selection.item_list.iter().zip(source_list) {
                if source.enabled != item.enabled && transaction.execute(
                    "UPDATE mcp_bindings SET enabled=?1,revision=revision+1 WHERE mcp_id=?2 AND tool_id=?3 AND revision=?4",
                    params![item.enabled, item.mcp_id.to_string(), request.selection.tool_id.as_str(), item.expected_binding_revision as i64],
                )? != 1 {
                    return Err(CommandError::conflict("批量 MCP 绑定已变化"));
                }
            }
            record_snapshot(transaction, request.operation_id, &request.selection.tool_id, file_path, after_hash)?;
            Self::complete_config_pending_in_transaction(transaction, request.operation_id, request_hash, "committed", None)
        })
    }

    pub(crate) fn ensure_mcp_has_no_native_projection(
        connection: &Connection,
        mcp_id: Uuid,
    ) -> Result<(), CommandError> {
        // 项目意图只持久化来源摘要，不能从中枚举全部旧归属和快照外资源。
        // 在联合提交或明确回滚前，保守阻止删除/轮换 MCP，避免破坏恢复依据。
        let project_pending: bool = connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM pending_operations WHERE operation_type='project_native_apply')",
            [], |row| row.get(0),
        )?;
        if project_pending {
            return Err(CommandError::new(
                ErrorCode::RecoveryRequired,
                "项目原生配置尚未完成，请先完成或恢复项目操作再删除或修改 MCP 凭据",
            ));
        }
        // 每条目标只看最新成功收据；回滚/失败不改变原归属。
        let occupied: bool = connection.query_row(
            "WITH receipt AS (SELECT o.rowid AS receipt_id,o.status,entry.value AS ownership FROM operations o,json_each(COALESCE(json_extract(o.cursor_json,'$.targetState.ownershipList'),json_extract(o.cursor_json,'$.projectNativeReceipts.mcpOwnershipList'),json_array(json_extract(o.cursor_json,'$.targetState.ownership')))) entry WHERE ((o.operation_kind='mcp_sync' AND o.owner_kind IN ('mcp','tool')) OR (o.operation_kind='config_publish' AND o.owner_kind='project' AND o.status='committed')) AND json_extract(entry.value,'$.source.mcpId')=?1) SELECT EXISTS(SELECT 1 FROM receipt r WHERE r.status IN ('accepted','running','recovery_required') OR (r.status='committed' AND json_extract(r.ownership,'$.source.enabled')=1 AND NOT EXISTS(SELECT 1 FROM receipt newer WHERE newer.status='committed' AND newer.receipt_id>r.receipt_id AND json_extract(newer.ownership,'$.filePath')=json_extract(r.ownership,'$.filePath') AND json_extract(newer.ownership,'$.source.toolId')=json_extract(r.ownership,'$.source.toolId'))))",
            [mcp_id.to_string()], |row| row.get(0))?;
        if occupied {
            return Err(CommandError::conflict(
                "MCP 仍有原生同步或待恢复记录，请先禁用并同步移除全部受管节点",
            ));
        }
        Ok(())
    }
}
