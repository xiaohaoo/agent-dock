use super::Database;
use crate::{
    domain::{CommandError, Page, ToolId, prompt::*, unix_millis},
    platform::filesystem::sha256_bytes,
};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::Serialize;
use std::collections::HashSet;
use uuid::Uuid;

impl Database {
    pub fn list_prompts(
        &self,
        request: &PromptListRequest,
    ) -> Result<Page<PromptView>, CommandError> {
        if !(1..=200).contains(&request.limit)
            || request
                .query
                .as_ref()
                .is_some_and(|value| value.chars().count() > 200)
        {
            return Err(CommandError::invalid("Prompt 分页大小或搜索条件无效"));
        }
        let offset = request
            .cursor
            .as_deref()
            .unwrap_or("0")
            .parse::<u32>()
            .map_err(|_| CommandError::invalid("Prompt 分页游标无效"))?;
        let next_offset = offset
            .checked_add(request.limit)
            .ok_or_else(|| CommandError::invalid("Prompt 分页游标超出范围"))?;
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let mut statement = connection.prepare("SELECT id FROM prompts WHERE (?1 IS NULL OR instr(lower(name),lower(?1))>0 OR instr(lower(content),lower(?1))>0) ORDER BY name,id LIMIT ?2 OFFSET ?3")?;
        let id_list = statement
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
            .map(|id| read_prompt(&connection, *id))
            .collect::<Result<Vec<_>, _>>()?;
        let next_cursor = has_more.then(|| next_offset.to_string());
        Ok(Page {
            items: item_list,
            has_more,
            next_cursor,
        })
    }

    pub fn get_prompt(&self, prompt_id: Uuid) -> Result<PromptView, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        read_prompt(&connection, prompt_id)
    }

    pub(crate) fn set_prompt_enabled_in_transaction(
        transaction: &Transaction<'_>,
        request: &PromptSetEnabledRequest,
        guard: &crate::domain::export_safety::ExportContentGuard,
    ) -> Result<PromptView, CommandError> {
        let request_hash = request_hash(request)?;
        if let Some(result) = super::provider_repository::operation_result::<PromptView>(
            transaction,
            request.operation_id,
            &request_hash,
        )? {
            return Ok(result);
        }
        let expected_revision = sqlite_revision(request.expected_revision)?;
        if transaction.execute(
                "UPDATE prompt_bindings SET enabled=?1,revision=revision+1 WHERE prompt_id=?2 AND tool_id=?3 AND target_path=?4 AND revision=?5",
                params![
                    request.enabled,
                    request.prompt_id.to_string(),
                    tool_id_string(&request.tool_id),
                    request.target_path,
                    expected_revision
                ],
            )? != 1 {
                return Err(CommandError::conflict("Prompt 工具绑定不存在或已变化，请重新加载"));
            }
        let view = read_prompt(transaction, request.prompt_id)?;
        guard.inspect_json(
            &serde_json::to_value(&view)
                .map_err(|_| CommandError::internal("Prompt 内容检查编码失败"))?,
        )?;
        store_prompt_operation(
            transaction,
            request.operation_id,
            request.prompt_id,
            &request_hash,
            &view,
            unix_millis()?,
        )?;
        Ok(view)
    }

    pub(crate) fn set_prompt_bindings_enabled_in_transaction(
        transaction: &Transaction<'_>,
        request: &PromptSetBindingsEnabledRequest,
        guard: &crate::domain::export_safety::ExportContentGuard,
    ) -> Result<PromptView, CommandError> {
        let request_hash = request_hash(request)?;
        if let Some(result) = super::provider_repository::operation_result::<PromptView>(
            transaction,
            request.operation_id,
            &request_hash,
        )? {
            return Ok(result);
        }
        let prompt_id = request.prompt_id.to_string();
        for binding in &request.binding_list {
            let expected_revision = sqlite_revision(binding.expected_revision)?;
            if transaction.execute(
                    "UPDATE prompt_bindings SET enabled=?1,revision=revision+1 WHERE prompt_id=?2 AND tool_id=?3 AND target_path=?4 AND revision=?5",
                    params![
                        request.enabled,
                        prompt_id,
                        tool_id_string(&binding.tool_id),
                        binding.target_path,
                        expected_revision
                    ],
                )? != 1 {
                    return Err(CommandError::conflict(
                        "Prompt 工具绑定不存在或已变化，请重新加载",
                    ));
                }
        }
        let view = read_prompt(transaction, request.prompt_id)?;
        guard.inspect_json(
            &serde_json::to_value(&view)
                .map_err(|_| CommandError::internal("Prompt 内容检查编码失败"))?,
        )?;
        store_prompt_operation(
            transaction,
            request.operation_id,
            request.prompt_id,
            &request_hash,
            &view,
            unix_millis()?,
        )?;
        Ok(view)
    }

    pub(crate) fn import_prompts_in_transaction(
        transaction: &Transaction<'_>,
        request_list: &[PromptWriteRequest],
        guard: &crate::domain::export_safety::ExportContentGuard,
    ) -> Result<Vec<PromptView>, CommandError> {
        request_list
            .iter()
            .map(|request| Self::save_prompt_in_transaction(transaction, request, guard))
            .collect()
    }

    pub fn delete_prompt(
        &self,
        operation_id: Uuid,
        prompt_id: Uuid,
        expected_revision: u64,
        confirm: bool,
    ) -> Result<(), CommandError> {
        if !confirm {
            return Err(CommandError::invalid("删除 Prompt 需要明确确认"));
        }
        self.transaction(|transaction| {
            let hash = request_hash(&serde_json::json!({"promptId": prompt_id, "expectedRevision": expected_revision, "confirm": confirm}))?;
            if super::provider_repository::operation_result::<()>(transaction, operation_id, &hash)?.is_some() { return Ok(()); }
            let expected_revision = sqlite_revision(expected_revision)?;
            if transaction.execute("DELETE FROM prompts WHERE id=?1 AND revision=?2", params![prompt_id.to_string(), expected_revision])? != 1 { ensure_prompt_exists(transaction, prompt_id)?; return Err(CommandError::conflict("Prompt 已被修改，请重新加载")); }
            store_prompt_operation(transaction, operation_id, prompt_id, &hash, &(), unix_millis()?)
        })
    }

    pub(crate) fn save_prompt_in_transaction(
        transaction: &Transaction<'_>,
        request: &PromptWriteRequest,
        guard: &crate::domain::export_safety::ExportContentGuard,
    ) -> Result<PromptView, CommandError> {
        let request_hash = request_hash(request)?;
        if let Some(result) = super::provider_repository::operation_result::<PromptView>(
            transaction,
            request.operation_id,
            &request_hash,
        )? {
            return Ok(result);
        }
        let now = unix_millis()?;
        let prompt_id = request.prompt_id.unwrap_or_else(Uuid::new_v4);
        let id = prompt_id.to_string();
        if request.prompt_id.is_some() {
            let expected_revision = sqlite_revision(request.expected_revision)?;
            if transaction.execute("UPDATE prompts SET name=?2,prompt_type=?3,content=?4,enabled=?5,revision=revision+1,updated_at=?6 WHERE id=?1 AND revision=?7", params![id, request.name, request.prompt_type, request.content, request.enabled, now, expected_revision])? != 1 {
            ensure_prompt_exists(transaction, prompt_id)?;
            return Err(CommandError::conflict("Prompt 已被其他操作修改，请重新加载"));
        }
        } else {
            if request.expected_revision != 0 {
                return Err(CommandError::invalid("新增 Prompt 的 revision 必须为 0"));
            }
            transaction.execute("INSERT INTO prompts(id,name,prompt_type,content,enabled,revision,created_at,updated_at) VALUES(?1,?2,?3,?4,?5,0,?6,?6)", params![id, request.name, request.prompt_type, request.content, request.enabled, now])?;
        }
        let mut key_set = HashSet::new();
        for binding in &request.binding_patch_list {
            let tool_id = tool_id_string(&binding.tool_id);
            let key = format!("{tool_id}\u{1f}{0}", binding.target_path);
            if !key_set.insert(key) {
                return Err(CommandError::invalid("Prompt 绑定不能重复"));
            }
            let exists: Option<i64> = transaction.query_row("SELECT revision FROM prompt_bindings WHERE prompt_id=?1 AND tool_id=?2 AND target_path=?3", params![id, tool_id, binding.target_path], |row| row.get(0)).optional()?;
            match exists {
                Some(_) => {
                    let expected_revision = sqlite_revision(binding.expected_revision)?;
                    if transaction.execute("UPDATE prompt_bindings SET enabled=?1,sort_order=?2,revision=revision+1 WHERE prompt_id=?3 AND tool_id=?4 AND target_path=?5 AND revision=?6", params![binding.enabled, binding.sort_order, id, tool_id, binding.target_path, expected_revision])? != 1 {
                    return Err(CommandError::conflict("Prompt 绑定已变化，请重新加载"));
                }
                }
                None => {
                    if binding.expected_revision != 0 {
                        return Err(CommandError::conflict("Prompt 绑定不存在，请重新加载"));
                    }
                    transaction.execute("INSERT INTO prompt_bindings(prompt_id,tool_id,target_path,enabled,sort_order,revision) VALUES(?1,?2,?3,?4,?5,0)", params![id, tool_id, binding.target_path, binding.enabled, binding.sort_order])?;
                }
            }
        }
        let view = read_prompt(transaction, prompt_id)?;
        guard.inspect_json(
            &serde_json::to_value(&view)
                .map_err(|_| CommandError::internal("Prompt 内容检查编码失败"))?,
        )?;
        store_prompt_operation(
            transaction,
            request.operation_id,
            prompt_id,
            &request_hash,
            &view,
            now,
        )?;
        Ok(view)
    }
}

fn ensure_prompt_exists(connection: &Connection, id: Uuid) -> Result<(), CommandError> {
    if connection
        .query_row(
            "SELECT 1 FROM prompts WHERE id=?1",
            [id.to_string()],
            |_| Ok(()),
        )
        .optional()?
        .is_none()
    {
        return Err(CommandError::not_found("Prompt 不存在"));
    }
    Ok(())
}
pub(super) fn read_prompt(connection: &Connection, id: Uuid) -> Result<PromptView, CommandError> {
    let (name, prompt_type, content, enabled, revision, updated_at): (
        String,
        String,
        String,
        bool,
        i64,
        i64,
    ) = connection
        .query_row(
            "SELECT name,prompt_type,content,enabled,revision,updated_at FROM prompts WHERE id=?1",
            [id.to_string()],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                ))
            },
        )
        .optional()?
        .ok_or_else(|| CommandError::not_found("Prompt 不存在"))?;
    let mut statement = connection.prepare("SELECT tool_id,target_path,enabled,sort_order,revision FROM prompt_bindings WHERE prompt_id=?1 ORDER BY sort_order,target_path")?;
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
            Ok(PromptBindingView {
                tool_id,
                target_path: row.get(1)?,
                enabled: row.get(2)?,
                sort_order: row.get(3)?,
                revision: u64::try_from(row.get::<_, i64>(4)?).map_err(|error| {
                    rusqlite::Error::FromSqlConversionFailure(
                        4,
                        rusqlite::types::Type::Integer,
                        Box::new(error),
                    )
                })?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let content_hash = sha256_bytes(content.as_bytes());
    Ok(PromptView {
        prompt_id: id,
        name,
        prompt_type,
        content,
        enabled,
        binding_list,
        revision: u64::try_from(revision).map_err(|_| CommandError::internal("Prompt 版本无效"))?,
        content_hash,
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
    i64::try_from(value).map_err(|_| CommandError::invalid("Prompt 版本超出 SQLite 范围"))
}

fn request_hash<T: Serialize>(value: &T) -> Result<String, CommandError> {
    super::provider_repository::request_hash(value)
}
fn store_prompt_operation<T: Serialize>(
    transaction: &Transaction<'_>,
    operation_id: Uuid,
    prompt_id: Uuid,
    request_hash: &str,
    result: &T,
    now: i64,
) -> Result<(), CommandError> {
    let cursor = serde_json::json!({"requestHash": request_hash, "result": result}).to_string();
    transaction.execute("INSERT INTO operations(operation_id,operation_kind,owner_kind,owner_id,phase,status,cursor_json,created_at,updated_at,completed_at) VALUES(?1,'prompt_sync','prompt',?2,'completed','committed',?3,?4,?4,?4)", params![operation_id.to_string(), prompt_id.to_string(), cursor, now])?;
    Ok(())
}
