use super::Database;
use crate::domain::{
    CommandError, ErrorCode, Page, ToolId,
    credential::{CredentialBinding, CredentialRef},
    export_safety::ExportContentGuard,
    mcp::*,
    unix_millis,
};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::Serialize;
use std::collections::HashSet;
use uuid::Uuid;

impl Database {
    pub fn list_mcps(&self, request: &McpListRequest) -> Result<Page<McpView>, CommandError> {
        if !(1..=200).contains(&request.limit)
            || request
                .query
                .as_ref()
                .is_some_and(|value| value.chars().count() > 200)
        {
            return Err(CommandError::invalid(
                "MCP 分页大小必须为 1～200，搜索最多 200 个字符",
            ));
        }
        let offset = request
            .cursor
            .as_deref()
            .unwrap_or("0")
            .parse::<u32>()
            .map_err(|_| CommandError::invalid("MCP 分页游标无效"))?;
        let next_offset = offset
            .checked_add(request.limit)
            .ok_or_else(|| CommandError::invalid("MCP 分页游标超出范围"))?;
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let mut statement = connection.prepare("SELECT id FROM mcp_servers WHERE (?1 IS NULL OR instr(lower(name),lower(?1))>0 OR instr(lower(COALESCE(description,'')),lower(?1))>0 OR instr(lower(config_json),lower(?1))>0) ORDER BY name,id LIMIT ?2 OFFSET ?3")?;
        let id_list: Vec<Uuid> = statement
            .query_map(params![request.query, request.limit + 1, offset], |row| {
                row.get::<_, String>(0)
            })?
            .map(|row| {
                row.and_then(|value| {
                    Uuid::parse_str(&value).map_err(|error| {
                        rusqlite::Error::FromSqlConversionFailure(
                            0,
                            rusqlite::types::Type::Text,
                            Box::new(error),
                        )
                    })
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let has_more = id_list.len() > request.limit as usize;
        let id_list = id_list
            .into_iter()
            .take(request.limit as usize)
            .collect::<Vec<_>>();
        let item_list = id_list
            .iter()
            .map(|id| read_mcp(&connection, *id))
            .collect::<Result<Vec<_>, _>>()?;
        let next_cursor = has_more.then(|| next_offset.to_string());
        Ok(Page {
            items: item_list,
            has_more,
            next_cursor,
        })
    }

    pub fn get_mcp(&self, mcp_id: Uuid) -> Result<McpView, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        read_mcp(&connection, mcp_id)
    }

    pub fn export_mcps(&self) -> Result<McpExport, CommandError> {
        let mut cursor = None;
        let mut mcp_list = Vec::new();
        loop {
            let request = McpListRequest {
                query: None,
                cursor,
                limit: 200,
            };
            let page = self.list_mcps(&request)?;
            mcp_list.extend(page.items.into_iter().map(|item| {
                McpExportItem {
                    name: item.name,
                    description: item.description,
                    config: item.config,
                    binding_list: item
                        .binding_list
                        .into_iter()
                        .map(|binding| McpExportBinding {
                            tool_id: binding.tool_id,
                            enabled: binding.enabled,
                        })
                        .collect(),
                }
            }));
            if mcp_list.len() > 10_000 {
                return Err(CommandError::invalid("MCP 数量超过导出上限"));
            }
            cursor = page.next_cursor;
            if cursor.is_none() {
                break;
            }
        }
        Ok(McpExport {
            format: "agent-dock-mcp-snapshot".into(),
            version: 1,
            mcp_list,
        })
    }

    pub(crate) fn import_mcps_in_transaction(
        transaction: &Transaction<'_>,
        request: &McpImportRequest,
        guard: &ExportContentGuard,
    ) -> Result<McpImportResult, CommandError> {
        guard.inspect_json(
            &serde_json::to_value(request)
                .map_err(|_| CommandError::internal("MCP 配置编码失败"))?,
        )?;
        let request_hash = request_hash(request)?;
        if let Some(result) = super::provider_repository::operation_result::<McpImportResult>(
            transaction,
            request.operation_id,
            &request_hash,
        )? {
            guard.inspect_json(
                &serde_json::to_value(&result)
                    .map_err(|_| CommandError::internal("MCP 收据编码失败"))?,
            )?;
            return Ok(result);
        }
        let now = unix_millis()?;
        let mut imported_list = Vec::new();
        let mut skipped_count = 0_u32;
        for item in &request.snapshot.mcp_list {
            let config_json = serde_json::to_string(&item.config)
                .map_err(|_| CommandError::internal("MCP 配置编码失败"))?;
            let candidate_id_list = {
                let mut statement = transaction.prepare(
                    "SELECT id FROM mcp_servers WHERE name=?1 AND description IS ?2 AND config_json=?3",
                )?;
                statement
                    .query_map(params![item.name, item.description, config_json], |row| {
                        row.get::<_, String>(0)
                    })?
                    .collect::<Result<Vec<_>, _>>()?
            };
            let mut expected_binding_list = item.binding_list.clone();
            expected_binding_list.sort_by_key(|binding| binding.tool_id.as_str());
            let mut is_duplicate = false;
            for id in candidate_id_list {
                let existing_id =
                    Uuid::parse_str(&id).map_err(|_| CommandError::internal("MCP ID 无效"))?;
                let existing = read_mcp(transaction, existing_id)?;
                let mut existing_binding_list = existing
                    .binding_list
                    .into_iter()
                    .map(|binding| McpExportBinding {
                        tool_id: binding.tool_id,
                        enabled: binding.enabled,
                    })
                    .collect::<Vec<_>>();
                existing_binding_list.sort_by_key(|binding| binding.tool_id.as_str());
                if existing_binding_list == expected_binding_list {
                    is_duplicate = true;
                    break;
                }
            }
            if is_duplicate {
                skipped_count = skipped_count.saturating_add(1);
                continue;
            }
            let mcp_id = Uuid::new_v4();
            let id = mcp_id.to_string();
            transaction.execute(
                "INSERT INTO mcp_servers(id,name,config_json,description,revision,created_at,updated_at) VALUES(?1,?2,?3,?4,0,?5,?5)",
                params![id, item.name, config_json, item.description, now],
            )?;
            for binding in &item.binding_list {
                transaction.execute(
                    "INSERT INTO mcp_bindings(mcp_id,tool_id,enabled,revision) VALUES(?1,?2,?3,0)",
                    params![id, tool_id_string(&binding.tool_id), binding.enabled],
                )?;
            }
            imported_list.push(read_mcp(transaction, mcp_id)?);
        }
        let result = McpImportResult {
            operation_id: request.operation_id,
            imported_list,
            skipped_count,
        };
        guard.inspect_json(
            &serde_json::to_value(&result)
                .map_err(|_| CommandError::internal("MCP 收据编码失败"))?,
        )?;
        store_mcp_batch_operation(
            transaction,
            request.operation_id,
            &request_hash,
            &result,
            now,
        )?;
        Ok(result)
    }

    pub(crate) fn save_mcp_in_transaction(
        transaction: &Transaction<'_>,
        request: &McpWriteRequest,
        guard: &ExportContentGuard,
    ) -> Result<McpView, CommandError> {
        guard.inspect_json(
            &serde_json::to_value(request)
                .map_err(|_| CommandError::internal("MCP 配置编码失败"))?,
        )?;
        let request_hash = request_hash(request)?;
        if let Some(result) = super::provider_repository::operation_result::<McpView>(
            transaction,
            request.operation_id,
            &request_hash,
        )? {
            guard.inspect_json(
                &serde_json::to_value(&result)
                    .map_err(|_| CommandError::internal("MCP 收据编码失败"))?,
            )?;
            return Ok(result);
        }
        if let Some(mcp_id) = request.mcp_id {
            // 与配置、绑定及收据共用凭据锁和写事务，避免检查后槽位引用变化。
            let pending: bool = transaction.query_row("SELECT EXISTS(SELECT 1 FROM credential_pending_operations WHERE owner_kind='mcp' AND owner_id=?1)", [mcp_id.to_string()], |row| row.get(0))?;
            if pending {
                return Err(CommandError::new(
                    ErrorCode::RecoveryRequired,
                    "MCP 有未完成的凭据操作，请先恢复",
                ));
            }
            for reference in read_mcp_credential_refs(transaction, mcp_id)? {
                if !request
                    .config
                    .credential_slot_list
                    .iter()
                    .any(|slot| slot.slot == reference.slot && slot.kind == reference.kind.as_str())
                {
                    return Err(CommandError::conflict(
                        "MCP 槽位仍有密钥链凭据，请先清除凭据后再移除或改类型",
                    ));
                }
            }
        }
        let now = unix_millis()?;
        let mcp_id = request.mcp_id.unwrap_or_else(Uuid::new_v4);
        let id = mcp_id.to_string();
        if request.mcp_id.is_some() {
            let expected_revision = sqlite_revision(request.expected_revision)?;
            let changed = transaction.execute("UPDATE mcp_servers SET name=?2,description=?3,config_json=?4,revision=revision+1,updated_at=?5 WHERE id=?1 AND revision=?6", params![id, request.name, request.description, serde_json::to_string(&request.config).map_err(|_| CommandError::internal("MCP 配置编码失败"))?, now, expected_revision])?;
            if changed != 1 {
                ensure_mcp_exists(transaction, mcp_id)?;
                return Err(CommandError::conflict("MCP 已被其他操作修改，请重新加载"));
            }
        } else {
            if request.expected_revision != 0 {
                return Err(CommandError::invalid("新增 MCP 的 revision 必须为 0"));
            }
            transaction.execute("INSERT INTO mcp_servers(id,name,config_json,description,revision,created_at,updated_at) VALUES(?1,?2,?3,?4,0,?5,?5)", params![id, request.name, serde_json::to_string(&request.config).map_err(|_| CommandError::internal("MCP 配置编码失败"))?, request.description, now])?;
        }
        let mut tool_set = HashSet::new();
        for patch in &request.binding_patch_list {
            let tool_id = tool_id_string(&patch.tool_id);
            if !tool_set.insert(tool_id.clone()) {
                return Err(CommandError::invalid("MCP 工具绑定不能重复"));
            }
            let exists: Option<i64> = transaction
                .query_row(
                    "SELECT revision FROM mcp_bindings WHERE mcp_id=?1 AND tool_id=?2",
                    params![id, tool_id],
                    |row| row.get(0),
                )
                .optional()?;
            match exists {
                Some(_) => {
                    let expected_revision = sqlite_revision(patch.expected_revision)?;
                    if transaction.execute("UPDATE mcp_bindings SET enabled=?1,revision=revision+1 WHERE mcp_id=?2 AND tool_id=?3 AND revision=?4", params![patch.enabled, id, tool_id, expected_revision])? != 1 { return Err(CommandError::conflict("MCP 工具绑定已变化，请重新加载")); }
                }
                None => {
                    if patch.expected_revision != 0 {
                        return Err(CommandError::conflict("MCP 工具绑定不存在，请重新加载"));
                    }
                    transaction.execute("INSERT INTO mcp_bindings(mcp_id,tool_id,enabled,revision) VALUES(?1,?2,?3,0)", params![id, tool_id, patch.enabled])?;
                }
            }
        }
        let view = read_mcp(transaction, mcp_id)?;
        guard.inspect_json(
            &serde_json::to_value(&view).map_err(|_| CommandError::internal("MCP 收据编码失败"))?,
        )?;
        store_mcp_operation(
            transaction,
            request.operation_id,
            mcp_id,
            &request_hash,
            &view,
            now,
        )?;
        Ok(view)
    }

    pub fn set_mcp_enabled(&self, request: &McpSetEnabledRequest) -> Result<McpView, CommandError> {
        self.transaction(|transaction| {
            let request_hash = request_hash(request)?;
            if let Some(result) = super::provider_repository::operation_result::<McpView>(transaction, request.operation_id, &request_hash)? { return Ok(result); }
            let id = request.mcp_id.to_string(); let tool_id = tool_id_string(&request.tool_id); let now = unix_millis()?;
            let expected_revision = sqlite_revision(request.expected_revision)?;
            if transaction.execute("UPDATE mcp_bindings SET enabled=?1,revision=revision+1 WHERE mcp_id=?2 AND tool_id=?3 AND revision=?4", params![request.enabled, id, tool_id, expected_revision])? != 1 {
                return Err(CommandError::conflict("MCP 工具绑定不存在或已变化，请重新加载"));
            }
            let view = read_mcp(transaction, request.mcp_id)?;
            store_mcp_operation(transaction, request.operation_id, request.mcp_id, &request_hash, &view, now)?;
            Ok(view)
        })
    }

    pub fn set_mcp_bindings_enabled(
        &self,
        request: &McpSetBindingsEnabledRequest,
    ) -> Result<McpView, CommandError> {
        self.transaction(|transaction| {
            let request_hash = request_hash(request)?;
            if let Some(result) =
                super::provider_repository::operation_result::<McpView>(
                    transaction,
                    request.operation_id,
                    &request_hash,
                )?
            {
                return Ok(result);
            }
            let mcp_id = request.mcp_id.to_string();
            for binding in &request.binding_list {
                let tool_id = tool_id_string(&binding.tool_id);
                let expected_revision = sqlite_revision(binding.expected_revision)?;
                if transaction.execute(
                    "UPDATE mcp_bindings SET enabled=?1,revision=revision+1 WHERE mcp_id=?2 AND tool_id=?3 AND revision=?4",
                    params![request.enabled, mcp_id, tool_id, expected_revision],
                )? != 1 {
                    return Err(CommandError::conflict(
                        "MCP 工具绑定不存在或已变化，请重新加载",
                    ));
                }
            }
            let view = read_mcp(transaction, request.mcp_id)?;
            store_mcp_operation(
                transaction,
                request.operation_id,
                request.mcp_id,
                &request_hash,
                &view,
                unix_millis()?,
            )?;
            Ok(view)
        })
    }

    pub fn delete_mcp(
        &self,
        operation_id: Uuid,
        mcp_id: Uuid,
        expected_revision: u64,
        confirm: bool,
    ) -> Result<(), CommandError> {
        if !confirm {
            return Err(CommandError::invalid("删除 MCP 需要明确确认"));
        }
        self.transaction(|transaction| {
            let request_hash = request_hash(&serde_json::json!({"mcpId": mcp_id, "expectedRevision": expected_revision, "confirm": confirm}))?;
            if super::provider_repository::operation_result::<()>(transaction, operation_id, &request_hash)?.is_some() { return Ok(()); }
            Self::ensure_mcp_has_no_native_projection(transaction, mcp_id)?;
            let expected_revision = sqlite_revision(expected_revision)?;
            if transaction.execute("DELETE FROM mcp_servers WHERE id=?1 AND revision=?2", params![mcp_id.to_string(), expected_revision])? != 1 { ensure_mcp_exists(transaction, mcp_id)?; return Err(CommandError::conflict("MCP 已被修改，请重新加载")); }
            let now = unix_millis()?;
            store_mcp_operation(transaction, operation_id, mcp_id, &request_hash, &(), now)
        })
    }
}

fn ensure_mcp_exists(connection: &Connection, id: Uuid) -> Result<(), CommandError> {
    if connection
        .query_row(
            "SELECT 1 FROM mcp_servers WHERE id=?1",
            [id.to_string()],
            |_| Ok(()),
        )
        .optional()?
        .is_none()
    {
        return Err(CommandError::not_found("MCP 不存在"));
    }
    Ok(())
}

pub(super) fn read_mcp(connection: &Connection, id: Uuid) -> Result<McpView, CommandError> {
    let (name, description, config, revision, created_at, updated_at): (String, Option<String>, String, i64, i64, i64) = connection.query_row("SELECT name,description,config_json,revision,created_at,updated_at FROM mcp_servers WHERE id=?1", [id.to_string()], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?))).optional()?.ok_or_else(|| CommandError::not_found("MCP 不存在"))?;
    let config: McpConfig =
        serde_json::from_str(&config).map_err(|_| CommandError::internal("MCP 配置无法读取"))?;
    let mut statement = connection.prepare(
        "SELECT tool_id,enabled,revision FROM mcp_bindings WHERE mcp_id=?1 ORDER BY tool_id",
    )?;
    let binding_list = statement
        .query_map([id.to_string()], |row| {
            let tool_id: String = row.get(0)?;
            let tool_id =
                serde_json::from_value(serde_json::Value::String(tool_id)).map_err(|error| {
                    rusqlite::Error::FromSqlConversionFailure(
                        0,
                        rusqlite::types::Type::Text,
                        Box::new(error),
                    )
                })?;
            Ok(McpBindingView {
                tool_id,
                enabled: row.get(1)?,
                revision: u64::try_from(row.get::<_, i64>(2)?).map_err(|error| {
                    rusqlite::Error::FromSqlConversionFailure(
                        2,
                        rusqlite::types::Type::Integer,
                        Box::new(error),
                    )
                })?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(McpView {
        mcp_id: id,
        name,
        description,
        config,
        binding_list,
        revision: u64::try_from(revision).map_err(|_| CommandError::internal("MCP 版本无效"))?,
        created_at,
        updated_at,
    })
}

fn tool_id_string(value: &ToolId) -> String {
    serde_json::to_value(value)
        .expect("ToolId 序列化")
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

fn sqlite_revision(value: u64) -> Result<i64, CommandError> {
    i64::try_from(value).map_err(|_| CommandError::invalid("MCP 版本超出 SQLite 范围"))
}
fn request_hash<T: Serialize>(value: &T) -> Result<String, CommandError> {
    super::provider_repository::request_hash(value)
}
fn store_mcp_operation<T: Serialize>(
    transaction: &Transaction<'_>,
    operation_id: Uuid,
    mcp_id: Uuid,
    request_hash: &str,
    result: &T,
    now: i64,
) -> Result<(), CommandError> {
    let cursor = serde_json::json!({"requestHash": request_hash, "result": result}).to_string();
    transaction.execute("INSERT INTO operations(operation_id,operation_kind,owner_kind,owner_id,phase,status,cursor_json,created_at,updated_at,completed_at) VALUES(?1,'mcp_sync','mcp',?2,'completed','committed',?3,?4,?4,?4)", params![operation_id.to_string(), mcp_id.to_string(), cursor, now])?;
    Ok(())
}

fn store_mcp_batch_operation<T: Serialize>(
    transaction: &Transaction<'_>,
    operation_id: Uuid,
    request_hash: &str,
    result: &T,
    now: i64,
) -> Result<(), CommandError> {
    let cursor = serde_json::json!({"requestHash": request_hash, "result": result}).to_string();
    transaction.execute("INSERT INTO operations(operation_id,operation_kind,owner_kind,phase,status,cursor_json,created_at,updated_at,completed_at) VALUES(?1,'mcp_sync','app','completed','committed',?2,?3,?3,?3)", params![operation_id.to_string(), cursor, now])?;
    Ok(())
}

pub(super) fn read_mcp_credential_refs(
    connection: &Connection,
    mcp_id: Uuid,
) -> Result<Vec<CredentialBinding>, CommandError> {
    let mut statement = connection.prepare(
        "SELECT slot,credential_kind,keychain_service,keychain_account FROM mcp_credentials WHERE mcp_id=?1 ORDER BY slot",
    )?;
    let row_list = statement
        .query_map([mcp_id.to_string()], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    row_list
        .into_iter()
        .map(|(slot, kind, service, account)| {
            Ok(CredentialBinding {
                slot,
                kind: serde_json::from_value(serde_json::Value::String(kind))
                    .map_err(|_| CommandError::internal("MCP 凭据类型无效"))?,
                reference: CredentialRef { service, account },
            })
        })
        .collect()
}

impl Database {
    pub fn mcp_credential_refs(
        &self,
        mcp_id: Uuid,
    ) -> Result<Vec<CredentialBinding>, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        read_mcp_credential_refs(&connection, mcp_id)
    }

    pub fn mcp_credential_revision(&self, mcp_id: Uuid) -> Result<u64, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        connection
            .query_row(
                "SELECT revision FROM mcp_servers WHERE id=?1",
                [mcp_id.to_string()],
                |row| row.get(0),
            )
            .optional()?
            .ok_or_else(|| CommandError::not_found("MCP 不存在"))
    }

    pub fn mcp_credential_pending(&self, mcp_id: Uuid) -> Result<bool, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        Ok(connection.query_row("SELECT EXISTS(SELECT 1 FROM credential_pending_operations WHERE owner_kind='mcp' AND owner_id=?1)", [mcp_id.to_string()], |row| row.get(0))?)
    }

    pub fn mcp_credential_prepare(&self, plan: &McpCredentialPlan) -> Result<(), CommandError> {
        for binding in plan.previous_ref_list.iter().chain(&plan.target_ref_list) {
            binding.validate_mcp(plan.mcp_id)?;
        }
        if plan.mcp_id.is_nil()
            || plan.expected_revision >= i64::MAX as u64
            || (plan.delete_owner && !plan.target_ref_list.is_empty())
        {
            return Err(CommandError::invalid("MCP 凭据计划版本或删除目标无效"));
        }
        self.transaction(|transaction| {
            Self::ensure_mcp_has_no_native_projection(transaction, plan.mcp_id)?;
            let now = unix_millis()?;
            let exists: bool = transaction.query_row(
                "SELECT EXISTS(SELECT 1 FROM operations WHERE operation_id=?1)",
                [plan.operation_id.to_string()],
                |row| row.get(0),
            )?;
            if exists {
                return Err(CommandError::new(
                    ErrorCode::OperationIdConflict,
                    "凭据操作 ID 已存在",
                ));
            }
            let pending: bool = transaction.query_row("SELECT EXISTS(SELECT 1 FROM credential_pending_operations WHERE owner_kind='mcp' AND owner_id=?1)", [plan.mcp_id.to_string()], |row| row.get(0))?;
            if pending {
                return Err(CommandError::new(
                    ErrorCode::RecoveryRequired,
                    "MCP 有未完成的凭据操作，请先恢复",
                ));
            }
            let revision: Option<u64> = transaction
                .query_row(
                    "SELECT revision FROM mcp_servers WHERE id=?1",
                    [plan.mcp_id.to_string()],
                    |row| row.get(0),
                )
                .optional()?;
            if revision != Some(plan.expected_revision) {
                return Err(CommandError::conflict("MCP 已变化，请重新加载"));
            }
            if read_mcp_credential_refs(transaction, plan.mcp_id)? != plan.previous_ref_list {
                return Err(CommandError::conflict("MCP 凭据引用已变化"));
            }
            let cursor = serde_json::json!({"requestHash":plan.request_hash,"mcpCredentialPlan":plan}).to_string();
            transaction.execute("INSERT INTO operations(operation_id,operation_kind,owner_kind,owner_id,phase,status,recovery_state,cursor_json,created_at,updated_at) VALUES(?1,'credential','mcp',?2,'preparing','accepted','pending',?3,?4,?4)", params![plan.operation_id.to_string(),plan.mcp_id.to_string(),cursor,now])?;
            transaction.execute("INSERT INTO credential_pending_operations(operation_id,owner_kind,owner_id,operation_type,previous_refs_json,target_refs_json,phase,created_at,updated_at) VALUES(?1,'mcp',?2,?3,?4,?5,'prepared',?6,?6)", params![plan.operation_id.to_string(),plan.mcp_id.to_string(),if plan.delete_owner {"delete"} else {"update"},serde_json::to_string(&plan.previous_ref_list).map_err(|_| CommandError::internal("引用编码失败"))?,serde_json::to_string(&plan.target_ref_list).map_err(|_| CommandError::internal("引用编码失败"))?,now])?;
            Ok(())
        })
    }

    pub fn mcp_credential_commit_refs(
        &self,
        plan: &McpCredentialPlan,
    ) -> Result<u64, CommandError> {
        self.transaction(|transaction| {
            let valid: bool = transaction.query_row("SELECT EXISTS(SELECT 1 FROM credential_pending_operations p JOIN operations o USING(operation_id) WHERE p.operation_id=?1 AND p.owner_kind='mcp' AND p.owner_id=?2 AND p.operation_type=?3 AND p.phase='secrets_staged' AND json_extract(o.cursor_json,'$.abortRequired') IS NOT 1 AND json_extract(o.cursor_json,'$.mcpCredentialPlan')=json(?4) AND p.previous_refs_json=?5 AND p.target_refs_json=?6)", params![plan.operation_id.to_string(),plan.mcp_id.to_string(),if plan.delete_owner {"delete"} else {"update"},serde_json::json!(plan).to_string(),serde_json::to_string(&plan.previous_ref_list).map_err(|_| CommandError::internal("旧引用编码失败"))?,serde_json::to_string(&plan.target_ref_list).map_err(|_| CommandError::internal("新引用编码失败"))?], |row| row.get(0))?;
            if !valid {
                return Err(CommandError::conflict("MCP 凭据提交计划或阶段不匹配"));
            }
            let revision: Option<u64> = transaction.query_row("SELECT revision FROM mcp_servers WHERE id=?1", [plan.mcp_id.to_string()], |row| row.get(0)).optional()?;
            if revision != Some(plan.expected_revision) || read_mcp_credential_refs(transaction, plan.mcp_id)? != plan.previous_ref_list {
                return Err(CommandError::conflict("MCP 版本或凭据已变化"));
            }
            let next = plan.expected_revision.checked_add(1).filter(|value| *value <= i64::MAX as u64).ok_or_else(|| CommandError::invalid("MCP 版本溢出"))?;
            let now = unix_millis()?;
            transaction.execute("DELETE FROM mcp_credentials WHERE mcp_id=?1", [plan.mcp_id.to_string()])?;
            if plan.delete_owner {
                transaction.execute("DELETE FROM mcp_servers WHERE id=?1", [plan.mcp_id.to_string()])?;
            } else {
                for binding in &plan.target_ref_list {
                    transaction.execute("INSERT INTO mcp_credentials(mcp_id,slot,credential_kind,keychain_service,keychain_account,revision,updated_at) VALUES(?1,?2,?3,?4,?5,0,?6)", params![plan.mcp_id.to_string(),binding.slot,binding.kind.as_str(),binding.reference.service,binding.reference.account,now])?;
                }
                transaction.execute("UPDATE mcp_servers SET revision=?2,updated_at=?3 WHERE id=?1", params![plan.mcp_id.to_string(),next,now])?;
            }
            transaction.execute("UPDATE credential_pending_operations SET phase='database_committed',updated_at=?2 WHERE operation_id=?1", params![plan.operation_id.to_string(),now])?;
            transaction.execute("UPDATE operations SET phase='committing',status='committed',revision=?2,recovery_state='pending',updated_at=?3 WHERE operation_id=?1", params![plan.operation_id.to_string(),next,now])?;
            Ok(next)
        })
    }

    pub fn mcp_credential_finish(
        &self,
        plan: &McpCredentialPlan,
        cleanup_failed: bool,
    ) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            let now = unix_millis()?;
            let result = if plan.delete_owner {
                serde_json::Value::Null
            } else {
                serde_json::to_value(McpCredentialUpdateView {
                    operation_id: plan.operation_id,
                    mcp_id: plan.mcp_id,
                    revision: plan.expected_revision + 1,
                    cleanup_required: cleanup_failed,
                })
                .map_err(|_| CommandError::internal("MCP 凭据结果编码失败"))?
            };
            transaction.execute("UPDATE operations SET cursor_json=json_insert(cursor_json,'$.result',json(?2)),phase=?3,status=?4,cleanup_status=?5,recovery_state=?6,completed_at=?7,updated_at=?7 WHERE operation_id=?1", params![plan.operation_id.to_string(),result.to_string(),if cleanup_failed {"cleaning"} else {"completed"},if cleanup_failed {"committed"} else {"completed"},if cleanup_failed {"failed"} else {"completed"},if cleanup_failed {"pending"} else {"completed"},now])?;
            if cleanup_failed {
                transaction.execute("UPDATE credential_pending_operations SET phase='cleanup_required',updated_at=?2 WHERE operation_id=?1", params![plan.operation_id.to_string(),now])?;
            } else {
                transaction.execute("DELETE FROM credential_pending_operations WHERE operation_id=?1", [plan.operation_id.to_string()])?;
            }
            Ok(())
        })
    }

    pub fn mcp_credential_rollback(&self, plan: &McpCredentialPlan) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            if read_mcp_credential_refs(transaction, plan.mcp_id)? != plan.previous_ref_list {
                return Err(CommandError::conflict("无法证明旧 MCP 凭据仍生效"));
            }
            let error = CommandError::new(ErrorCode::CredentialConflict, "MCP 凭据上传未完整保存，已保留旧凭据，请重新输入");
            transaction.execute("UPDATE operations SET phase='completed',status='rolled_back',cleanup_status='completed',recovery_state='completed',cursor_json=json_set(cursor_json,'$.error',json(?2)),updated_at=?3,completed_at=?3 WHERE operation_id=?1", params![plan.operation_id.to_string(),serde_json::to_string(&error).map_err(|_| CommandError::internal("错误编码失败"))?,unix_millis()?])?;
            transaction.execute("DELETE FROM credential_pending_operations WHERE operation_id=?1", [plan.operation_id.to_string()])?;
            Ok(())
        })
    }

    pub fn mcp_credential_pending_ids(&self) -> Result<Vec<Uuid>, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let mut statement = connection.prepare("SELECT p.operation_id FROM credential_pending_operations p LEFT JOIN operations o USING(operation_id) WHERE p.owner_kind='mcp' AND json_extract(o.cursor_json,'$.action') IS NOT 'native_mcp_import' ORDER BY p.created_at,p.operation_id")?;
        statement
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .map(|id| {
                Uuid::parse_str(&id).map_err(|_| CommandError::internal("MCP 凭据操作 ID 无效"))
            })
            .collect()
    }

    pub fn mcp_credential_pending_plan(
        &self,
        operation_id: Uuid,
    ) -> Result<Option<(McpCredentialPlan, String, bool)>, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let row: Option<(String,String,String,String,String,String)> = connection.query_row("SELECT p.owner_id,p.operation_type,p.previous_refs_json,p.target_refs_json,p.phase,o.cursor_json FROM credential_pending_operations p JOIN operations o USING(operation_id) WHERE p.operation_id=?1 AND p.owner_kind='mcp'", [operation_id.to_string()], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?,row.get(4)?,row.get(5)?))).optional()?;
        let Some((owner, kind, previous, target, phase, cursor)) = row else {
            return Ok(None);
        };
        let cursor: serde_json::Value = serde_json::from_str(&cursor)
            .map_err(|_| CommandError::internal("MCP 凭据计划无法读取"))?;
        let plan: McpCredentialPlan =
            serde_json::from_value(cursor.get("mcpCredentialPlan").cloned().unwrap_or_default())
                .map_err(|_| {
                    CommandError::new(
                        ErrorCode::RecoveryRequired,
                        "MCP 凭据计划缺少恢复元数据，请重新认证",
                    )
                })?;
        let previous: Vec<CredentialBinding> = serde_json::from_str(&previous)
            .map_err(|_| CommandError::internal("旧 MCP 引用无法读取"))?;
        let target: Vec<CredentialBinding> = serde_json::from_str(&target)
            .map_err(|_| CommandError::internal("新 MCP 引用无法读取"))?;
        if plan.operation_id != operation_id
            || plan.mcp_id.to_string() != owner
            || plan.delete_owner != (kind == "delete")
            || plan.previous_ref_list != previous
            || plan.target_ref_list != target
            || plan.expected_revision >= i64::MAX as u64
            || cursor
                .get("requestHash")
                .and_then(serde_json::Value::as_str)
                != Some(plan.request_hash.as_str())
        {
            return Err(CommandError::new(
                ErrorCode::RecoveryRequired,
                "MCP 凭据恢复元数据不一致",
            ));
        }
        for binding in previous.iter().chain(&target) {
            binding.validate_mcp(plan.mcp_id)?;
        }
        Ok(Some((
            plan,
            phase,
            cursor
                .get("abortRequired")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false),
        )))
    }
}
