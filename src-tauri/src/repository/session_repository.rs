use super::Database;
use crate::{
    domain::{
        CommandError, Page, ToolId,
        billing::{BillingPriceSnapshot, UsageSnapshot, calculate_cost},
        session::*,
        unix_millis,
    },
    platform::filesystem::sha256_bytes,
};
use rusqlite::{Connection, OptionalExtension, params};
use uuid::Uuid;

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SessionIndexCursor {
    file_path: String,
    tool_id: ToolId,
    result: Option<SessionIndexResult>,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SessionDeleteCursor {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    version: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    request: Option<SessionDeleteRequest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    preview: Option<SessionDeletePreview>,
    result: SessionDeleteResult,
}

fn normalized_delete_request(
    request: &SessionDeleteRequest,
) -> Result<SessionDeleteRequest, CommandError> {
    request.validate()?;
    let mut normalized = request.clone();
    normalized.session_id_list.sort_unstable();
    normalized.expected_scope_sha256.make_ascii_lowercase();
    Ok(normalized)
}

fn read_session_delete_task(
    connection: &Connection,
    operation_id: Uuid,
) -> Result<SessionDeleteTaskView, CommandError> {
    use crate::domain::operation::{OperationPhase, OperationStatus};
    let cursor_json: String = connection.query_row("SELECT cursor_json FROM operations WHERE operation_id=?1 AND operation_kind='session_delete' AND owner_kind='session' AND owner_id IS NULL", [operation_id.to_string()], |row| row.get(0)).optional()?.ok_or_else(|| CommandError::not_found("会话删除收据不存在"))?;
    let cursor: SessionDeleteCursor = serde_json::from_str(&cursor_json)
        .map_err(|_| CommandError::internal("会话删除收据损坏"))?;
    let operation = super::operation_repository::read_operation_metadata(connection, operation_id)?;
    if operation_id.get_version_num() != 4
        || !matches!(operation.status, OperationStatus::Completed)
        || !matches!(operation.phase, Some(OperationPhase::Completed))
        || operation.cancellable
        || operation.cancel_requested
        || operation.error_code.is_some()
        || !operation.files.is_empty()
        || operation.progress_current != cursor.result.deleted_count
    {
        return Err(CommandError::internal("会话删除操作与收据不一致"));
    }
    match (&cursor.version, &cursor.request, &cursor.preview) {
        (Some(1), Some(request), Some(preview)) => {
            let normalized = normalized_delete_request(request)?;
            let mut source_set = std::collections::HashSet::new();
            if normalized != *request
                || request.operation_id != operation_id
                || preview.index_scope != request.index_scope
                || cursor.result.index_scope != request.index_scope
                || preview.scope_sha256 != request.expected_scope_sha256
                || cursor.result.deleted_count != preview.session_count
                || preview.session_count == 0
                || preview.source_file_count != preview.source_path_list.len() as u64
                || preview.source_file_count == 0
                || preview.source_file_count > request.session_id_list.len() as u64
                || preview.source_file_count > preview.session_count
                || operation.progress_total != Some(preview.session_count)
                || preview.source_path_list.iter().any(|path| {
                    path.is_empty()
                        || path.len() > 4096
                        || path.chars().any(char::is_control)
                        || !source_set.insert(path)
                })
                || matches!(request.index_scope, SessionDeleteScope::IndexedSessions)
                    && preview.session_count > request.session_id_list.len() as u64
            {
                return Err(CommandError::internal("会话删除原请求或实际范围收据不一致"));
            }
        }
        (None, None, None) => {} // 旧结果缺少原请求，只能查询历史，不能用于重试授权。
        _ => return Err(CommandError::internal("会话删除收据版本或原请求缺失")),
    }
    Ok(SessionDeleteTaskView {
        operation,
        request: cursor.request,
        preview: cursor.preview,
        result: cursor.result,
    })
}

fn validate_index_source(relative_path: &str) -> Result<(), CommandError> {
    if relative_path.is_empty()
        || relative_path.len() > 4096
        || relative_path.contains(['\0', '\r', '\n'])
        || relative_path.starts_with(['/', '\\'])
        || relative_path.as_bytes().get(1) == Some(&b':')
        || relative_path.split(['/', '\\']).any(|part| part == "..")
    {
        return Err(CommandError::invalid("会话索引来源标识无效"));
    }
    Ok(())
}

fn read_session_index_task(
    connection: &Connection,
    operation_id: Uuid,
) -> Result<SessionIndexTaskView, CommandError> {
    use crate::domain::operation::{OperationKind, OperationStatus, OwnerKind};
    let cursor_json: String = connection.query_row("SELECT cursor_json FROM operations WHERE operation_id=?1 AND operation_kind='session_index' AND owner_kind='session' AND owner_id IS NULL",[operation_id.to_string()],|row|row.get(0)).optional()?.ok_or_else(|| CommandError::not_found("会话索引任务不存在"))?;
    let cursor: SessionIndexCursor = serde_json::from_str(&cursor_json)
        .map_err(|_| CommandError::internal("会话索引任务记录损坏"))?;
    validate_index_source(&cursor.file_path)?;
    if operation_id.get_version_num() != 4 {
        return Err(CommandError::internal("会话索引任务身份损坏"));
    }
    let status = super::operation_repository::read_operation_status(connection, operation_id)?;
    if !matches!(status.operation_kind, OperationKind::SessionIndex)
        || !matches!(status.owner_kind, OwnerKind::Session)
        || status.owner_id.is_some()
        || !matches!(
            status.status,
            OperationStatus::Accepted
                | OperationStatus::Running
                | OperationStatus::CancelRequested
                | OperationStatus::Completed
                | OperationStatus::Failed
                | OperationStatus::Cancelled
        )
    {
        return Err(CommandError::internal("会话索引任务状态不一致"));
    }
    if let Some(result) = &cursor.result {
        if result.operation_id != operation_id
            || result.file_path != cursor.file_path
            || !matches!(
                result.status.as_str(),
                "indexed" | "pending" | "error" | "missing"
            )
            || result.has_more != (result.status == "pending")
            || result.indexed_message_count != status.progress_current
            || result
                .error_offset
                .is_some_and(|offset| offset < result.byte_offset)
            || (result.status == "error") != result.error_offset.is_some()
            || !matches!(
                (&status.status, result.status.as_str()),
                (
                    OperationStatus::Completed,
                    "indexed" | "pending" | "missing"
                ) | (OperationStatus::Failed, "error")
            )
        {
            return Err(CommandError::internal("会话索引任务结果不一致"));
        }
    } else if matches!(status.status, OperationStatus::Completed) {
        return Err(CommandError::internal("会话索引完成收据缺失"));
    }
    Ok(SessionIndexTaskView {
        request: SessionIndexRequest {
            operation_id,
            tool_id: cursor.tool_id,
            relative_path: cursor.file_path,
            confirm: true,
        },
        status,
        result: cursor.result,
    })
}

fn session_price_snapshot(
    transaction: &rusqlite::Transaction<'_>,
    model_id: &str,
) -> Result<BillingPriceSnapshot, CommandError> {
    let row = transaction
        .query_row(
            "SELECT revision,price_source,input_price_per_million_nano_usd,output_price_per_million_nano_usd,cache_read_price_per_million_nano_usd,cache_write_price_per_million_nano_usd FROM model_pricing WHERE model_id=?1",
            [model_id],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<i64>>(2)?,
                    row.get::<_, Option<i64>>(3)?,
                    row.get::<_, Option<i64>>(4)?,
                    row.get::<_, Option<i64>>(5)?,
                ))
            },
        )
        .optional()?;
    let Some((revision, source, input, output, cache_read, cache_write)) = row else {
        return Ok(BillingPriceSnapshot {
            model_id: model_id.to_owned(),
            provider_model_record_id: None,
            provider_model_revision: None,
            default_revision: None,
            default_price_source: None,
            input_price_nano_usd: None,
            output_price_nano_usd: None,
            cache_read_price_nano_usd: None,
            cache_write_price_nano_usd: None,
            provider_override_array: [false; 4],
        });
    };
    let to_price = |price: Option<i64>| {
        price
            .map(|value| {
                u64::try_from(value).map_err(|_| CommandError::internal("模型价格超出存储范围"))
            })
            .transpose()
    };
    Ok(BillingPriceSnapshot {
        model_id: model_id.to_owned(),
        provider_model_record_id: None,
        provider_model_revision: None,
        default_revision: Some(
            u64::try_from(revision).map_err(|_| CommandError::internal("模型价格版本无效"))?,
        ),
        default_price_source: Some(source),
        input_price_nano_usd: to_price(input)?,
        output_price_nano_usd: to_price(output)?,
        cache_read_price_nano_usd: to_price(cache_read)?,
        cache_write_price_nano_usd: to_price(cache_write)?,
        provider_override_array: [false; 4],
    })
}

fn session_billing_fields(
    snapshot: &BillingPriceSnapshot,
    usage: &UsageSnapshot,
) -> Result<(Option<u64>, String, String), CommandError> {
    let cost = calculate_cost(usage, snapshot);
    let mut snapshot_value = serde_json::to_value(snapshot)
        .map_err(|_| CommandError::internal("会话价格快照序列化失败"))?;
    let pricing_status = if cost.is_ok() { "priced" } else { "unpriced" };
    if let Err(reason) = cost {
        if let Some(snapshot_object) = snapshot_value.as_object_mut() {
            snapshot_object.insert("reason".into(), reason.into());
        }
    }
    let snapshot_json = serde_json::to_string(&snapshot_value)
        .map_err(|_| CommandError::internal("会话价格快照序列化失败"))?;
    Ok((cost.ok(), pricing_status.into(), snapshot_json))
}

fn session_delete_scope_sha256(
    connection: &Connection,
    request: &SessionDeletePreviewRequest,
    id_list: &[String],
    source_path_list: &[String],
) -> Result<String, CommandError> {
    let session_list = match &request.index_scope {
        SessionDeleteScope::IndexedSessions => {
            let placeholders = std::iter::repeat_n("?", id_list.len())
                .collect::<Vec<_>>()
                .join(",");
            let mut statement = connection.prepare(&format!(
                "SELECT s.id,s.source_path,(SELECT COUNT(*) FROM session_messages m WHERE m.session_id=s.id) FROM sessions s WHERE s.id IN ({placeholders}) ORDER BY s.id"
            ))?;
            statement
                .query_map(rusqlite::params_from_iter(id_list.iter()), |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, i64>(2)?,
                    ))
                })?
                .collect::<Result<Vec<_>, _>>()?
        }
        SessionDeleteScope::SourceFiles if source_path_list.is_empty() => Vec::new(),
        SessionDeleteScope::SourceFiles => {
            let placeholders = std::iter::repeat_n("?", source_path_list.len())
                .collect::<Vec<_>>()
                .join(",");
            let mut statement = connection.prepare(&format!(
                "SELECT s.id,s.source_path,(SELECT COUNT(*) FROM session_messages m WHERE m.session_id=s.id) FROM sessions s WHERE s.source_path IN ({placeholders}) ORDER BY s.id"
            ))?;
            statement
                .query_map(rusqlite::params_from_iter(source_path_list.iter()), |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, i64>(2)?,
                    ))
                })?
                .collect::<Result<Vec<_>, _>>()?
        }
    };
    let canonical = serde_json::to_vec(&(&request.index_scope, session_list))
        .map_err(|_| CommandError::internal("会话删除范围摘要生成失败"))?;
    Ok(sha256_bytes(&canonical))
}

fn read_session_delete_count(value: i64, field: &str) -> Result<u64, CommandError> {
    u64::try_from(value)
        .map_err(|_| CommandError::internal(format!("会话删除{field}损坏，请重新索引")))
}

fn read_session_delete_preview(
    connection: &Connection,
    request: &SessionDeletePreviewRequest,
) -> Result<SessionDeletePreview, CommandError> {
    request.validate()?;
    let id_list = request
        .session_id_list
        .iter()
        .map(Uuid::to_string)
        .collect::<Vec<_>>();
    let id_placeholders = std::iter::repeat_n("?", id_list.len())
        .collect::<Vec<_>>()
        .join(",");
    let source_path_list = {
        let mut statement = connection.prepare(&format!(
                "SELECT DISTINCT source_path FROM sessions WHERE id IN ({id_placeholders}) ORDER BY source_path"
            ))?;
        statement
            .query_map(rusqlite::params_from_iter(id_list.iter()), |row| {
                row.get::<_, String>(0)
            })?
            .collect::<Result<Vec<_>, _>>()?
    };
    let (session_count, message_count): (i64, i64) = match &request.index_scope {
            SessionDeleteScope::IndexedSessions => connection.query_row(
                &format!(
                    "SELECT COUNT(*), COALESCE(SUM((SELECT COUNT(*) FROM session_messages WHERE session_id=sessions.id)),0) FROM sessions WHERE id IN ({id_placeholders})"
                ),
                rusqlite::params_from_iter(id_list.iter()),
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?,
            SessionDeleteScope::SourceFiles if source_path_list.is_empty() => (0, 0),
            SessionDeleteScope::SourceFiles => {
                let path_placeholders = std::iter::repeat_n("?", source_path_list.len())
                    .collect::<Vec<_>>()
                    .join(",");
                connection.query_row(
                    &format!(
                        "SELECT COUNT(*), COALESCE(SUM((SELECT COUNT(*) FROM session_messages WHERE session_id=sessions.id)),0) FROM sessions WHERE source_path IN ({path_placeholders})"
                    ),
                    rusqlite::params_from_iter(source_path_list.iter()),
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )?
            }
        };
    let scope_sha256 =
        session_delete_scope_sha256(&connection, request, &id_list, &source_path_list)?;
    let session_count = read_session_delete_count(session_count, "会话数量")?;
    let message_count = read_session_delete_count(message_count, "消息数量")?;
    let source_path_list = source_path_list
        .into_iter()
        .map(|path| {
            if std::path::Path::new(&path).is_absolute() {
                format!("path-{}", sha256_bytes(path.as_bytes()))
            } else {
                path
            }
        })
        .collect::<Vec<_>>();
    // 预览即拒绝损坏的来源，避免索引已删后才发现无法读取完成收据。
    let mut source_set = std::collections::HashSet::new();
    if source_path_list.iter().any(|path| {
        path.is_empty()
            || path.len() > 4096
            || path.chars().any(char::is_control)
            || !source_set.insert(path)
    }) {
        return Err(CommandError::internal("会话删除来源标识损坏，请重新索引"));
    }
    Ok(SessionDeletePreview {
        index_scope: request.index_scope.clone(),
        session_count,
        message_count,
        source_file_count: source_path_list.len() as u64,
        source_path_list,
        scope_sha256,
    })
}

#[cfg(test)]
mod tests {
    use super::read_session_delete_count;
    use crate::domain::ErrorCode;

    #[test]
    fn session_delete_count_rejects_negative_values_instead_of_using_zero() {
        assert!(matches!(
            read_session_delete_count(-1, "会话数量").unwrap_err().code,
            ErrorCode::Internal
        ));
        assert_eq!(read_session_delete_count(0, "消息数量").unwrap(), 0);
        assert_eq!(read_session_delete_count(2, "消息数量").unwrap(), 2);
    }
}

impl Database {
    pub fn session_index_status(
        &self,
        operation_id: Uuid,
    ) -> Result<SessionIndexTaskView, CommandError> {
        if operation_id.get_version_num() != 4 {
            return Err(CommandError::invalid("索引任务需要 UUID v4"));
        }
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let transaction = connection.unchecked_transaction()?;
        read_session_index_task(&transaction, operation_id)
    }

    pub fn session_index_latest(
        &self,
        tool_id: &ToolId,
        relative_path: &str,
    ) -> Result<Option<SessionIndexTaskView>, CommandError> {
        validate_index_source(relative_path)?;
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let transaction = connection.unchecked_transaction()?;
        let operation_id: Option<String> = transaction.query_row("SELECT operation_id FROM operations WHERE operation_kind='session_index' AND json_extract(cursor_json,'$.filePath')=?1 AND json_extract(cursor_json,'$.toolId')=?2 ORDER BY CASE WHEN status IN ('accepted','running','cancel_requested') THEN 0 ELSE 1 END,rowid DESC LIMIT 1",params![relative_path,tool_id.as_str()],|row|row.get(0)).optional()?;
        operation_id
            .map(|value| {
                let id = Uuid::parse_str(&value)
                    .map_err(|_| CommandError::internal("索引任务身份损坏"))?;
                read_session_index_task(&transaction, id)
            })
            .transpose()
    }

    pub(crate) fn session_source_directory(
        &self,
        source_id: &str,
    ) -> Result<Option<String>, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        Ok(connection
            .query_row(
                "SELECT directory FROM sessions WHERE source_path=?1 LIMIT 1",
                [source_id],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten())
    }

    pub(crate) fn session_matches_native_source(
        &self,
        session_id: Uuid,
        source_id_list: &[(&str, &str)],
    ) -> Result<bool, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let (source_path, source_session_id): (String, String) = connection.query_row(
            "SELECT source_path,source_session_id FROM sessions WHERE id=?1",
            [session_id.to_string()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        Ok(source_id_list
            .iter()
            .any(|(path, id)| *path == source_path && *id == source_session_id))
    }

    pub(crate) fn fail_session_index(
        &self,
        operation_id: Uuid,
        file_path: &str,
        error: &CommandError,
    ) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            transaction.execute("UPDATE operations SET status=CASE WHEN cancel_requested=1 THEN 'cancelled' ELSE 'failed' END,phase='completed',cancellable=0,error_code=?3,error_message='会话索引未完成，请重新发现并重试',completed_at=?4,updated_at=?4 WHERE operation_id=?1 AND operation_kind='session_index' AND json_extract(cursor_json,'$.filePath')=?2 AND status IN ('running','cancel_requested')", params![operation_id.to_string(), file_path, serde_json::to_value(&error.code).ok().and_then(|value| value.as_str().map(str::to_owned)), unix_millis()?])?;
            Ok(())
        })
    }
    pub fn list_session_file_records(&self) -> Result<Vec<SessionFileView>, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let mut statement = connection.prepare(
            "SELECT file_path,tool_id,file_size,modified_at,byte_offset,index_status,last_error FROM session_files ORDER BY file_path",
        )?;
        statement
            .query_map([], |row| {
                let tool_name: String = row.get(1)?;
                let tool_id = serde_json::from_value(serde_json::Value::String(tool_name))
                    .map_err(|error| {
                        rusqlite::Error::FromSqlConversionFailure(
                            1,
                            rusqlite::types::Type::Text,
                            Box::new(error),
                        )
                    })?;
                Ok(SessionFileView {
                    file_path: row.get(0)?,
                    tool_id: Some(tool_id),
                    file_size: u64::try_from(row.get::<_, i64>(2)?).map_err(|error| {
                        rusqlite::Error::FromSqlConversionFailure(
                            2,
                            rusqlite::types::Type::Integer,
                            Box::new(error),
                        )
                    })?,
                    modified_at: row.get(3)?,
                    byte_offset: u64::try_from(row.get::<_, i64>(4)?).map_err(|error| {
                        rusqlite::Error::FromSqlConversionFailure(
                            4,
                            rusqlite::types::Type::Integer,
                            Box::new(error),
                        )
                    })?,
                    index_status: row.get(5)?,
                    last_error: row.get(6)?,
                    exists: false,
                })
            })?
            .collect::<Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    pub fn begin_session_index(
        &self,
        operation_id: Uuid,
        file_path: &str,
        tool_id: &ToolId,
    ) -> Result<Option<SessionIndexResult>, CommandError> {
        validate_index_source(file_path)?;
        self.transaction(|transaction| {
            let operation_id_string = operation_id.to_string();
            // 同一来源的活动批次由数据库事务串行登记，前端读取与提交之间也可能出现竞争。
            let has_other_active: bool = transaction.query_row(
                "SELECT EXISTS(SELECT 1 FROM operations WHERE operation_kind='session_index' AND json_extract(cursor_json,'$.filePath')=?1 AND operation_id<>?2 AND status IN ('accepted','running','cancel_requested'))",
                params![file_path, operation_id_string], |row| row.get(0),
            )?;
            if let Some((kind, status, cursor_json)) = transaction
                .query_row(
                    "SELECT operation_kind,status,cursor_json FROM operations WHERE operation_id=?1",
                    [&operation_id_string],
                    |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, String>(2)?,
                        ))
                    },
                )
                .optional()?
            {
                if kind != "session_index" {
                    return Err(CommandError::new(
                        crate::domain::ErrorCode::OperationIdConflict,
                        "操作 ID 已用于其他操作",
                    ));
                }
                let cursor: serde_json::Value = serde_json::from_str(&cursor_json)
                    .map_err(|_| CommandError::internal("会话索引操作记录损坏"))?;
                if cursor.get("filePath").and_then(serde_json::Value::as_str) != Some(file_path)
                    || cursor.get("toolId").and_then(serde_json::Value::as_str)
                        != Some(tool_id.as_str())
                {
                    return Err(CommandError::new(
                        crate::domain::ErrorCode::OperationIdConflict,
                        "操作 ID 已用于其他会话日志",
                    ));
                }
                if status == "cancelled" {
                    return Err(CommandError {
                        code: crate::domain::ErrorCode::Cancelled,
                        message: "会话索引操作已取消".into(),
                        retryable: false,
                        operation_id: Some(operation_id),
                        details: serde_json::json!({"filePath": file_path}),
                    });
                }
                if status == "cancel_requested" {
                    return Err(CommandError {
                        code: crate::domain::ErrorCode::Cancelled,
                        message: "会话索引已请求取消".into(),
                        retryable: false,
                        operation_id: Some(operation_id),
                        details: serde_json::json!({"filePath": file_path}),
                    });
                }
                if matches!(status.as_str(), "completed" | "failed") {
                    let result_json: Option<String> = transaction.query_row(
                        "SELECT json_extract(cursor_json,'$.result') FROM operations WHERE operation_id=?1",
                        [&operation_id_string],
                        |row| row.get(0),
                    )?;
                    if let Some(result_json) = result_json {
                        let result = serde_json::from_str(&result_json)
                            .map_err(|_| CommandError::internal("会话索引操作结果损坏"))?;
                        return Ok(Some(result));
                    }
                    if status == "completed" {
                        return Err(CommandError::internal("会话索引完成收据缺失"));
                    }
                } else {
                    return Err(CommandError::new(crate::domain::ErrorCode::LockBusy, "原索引批次尚未结束，请先核对状态"));
                }
                if has_other_active {
                    return Err(CommandError::new(crate::domain::ErrorCode::LockBusy, "此日志已有活动索引批次，请先核对原任务"));
                }
                let now = unix_millis()?;
                transaction.execute(
                    "UPDATE operations SET phase='indexing',status='running',cancellable=1,cancel_requested=0,error_code=NULL,error_message=NULL,completed_at=NULL,updated_at=?2 WHERE operation_id=?1",
                    params![operation_id_string, now],
                )?;
                return Ok(None);
            }
            if has_other_active {
                return Err(CommandError::new(crate::domain::ErrorCode::LockBusy, "此日志已有活动索引批次，请先核对原任务"));
            }
            let now = unix_millis()?;
            transaction.execute(
                "INSERT INTO operations(operation_id,operation_kind,owner_kind,phase,status,progress_current,progress_total,cancellable,cursor_json,created_at,updated_at) VALUES(?1,'session_index','session','indexing','running',0,NULL,1,?2,?3,?3)",
                params![
                    operation_id_string,
                    serde_json::json!({"filePath": file_path, "toolId": tool_id.as_str()}).to_string(),
                    now
                ],
            )?;
            Ok(None)
        })
    }

    pub fn preview_session_delete(
        &self,
        request: &SessionDeletePreviewRequest,
    ) -> Result<SessionDeletePreview, CommandError> {
        request.validate()?;
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let transaction = connection.unchecked_transaction()?;
        read_session_delete_preview(&transaction, request)
    }

    pub fn delete_sessions(
        &self,
        request: &SessionDeleteRequest,
    ) -> Result<crate::domain::OperationAccepted, CommandError> {
        let request = normalized_delete_request(request)?;
        self.transaction(|transaction| {
            let operation_id = request.operation_id.to_string();
            if let Some(kind) = transaction
                .query_row(
                    "SELECT operation_kind FROM operations WHERE operation_id=?1",
                    [&operation_id],
                    |row| row.get::<_, String>(0),
                )
                .optional()?
            {
                if kind != "session_delete" {
                    return Err(CommandError::new(
                        crate::domain::ErrorCode::OperationIdConflict,
                        "操作 ID 已用于其他操作",
                    ));
                }
                let task = read_session_delete_task(transaction, request.operation_id)?;
                if task.request.as_ref() != Some(&request) {
                    return Err(CommandError::new(crate::domain::ErrorCode::OperationIdConflict, "操作 ID 的原删除请求不一致或旧记录无法核对"));
                }
                return Ok(crate::domain::OperationAccepted {
                    operation_id: request.operation_id,
                    status: "completed".into(),
                });
            }
            let preview = read_session_delete_preview(transaction, &SessionDeletePreviewRequest { session_id_list: request.session_id_list.clone(), index_scope: request.index_scope.clone() })?;
            if preview.scope_sha256 != request.expected_scope_sha256 {
                return Err(CommandError::conflict("会话删除范围在确认后已变化，请重新预览"));
            }
            if preview.session_count == 0 {
                return Err(CommandError::not_found("所选会话索引已不存在，请重新读取列表"));
            }
            let now = unix_millis()?;
            transaction.execute(
                "INSERT INTO operations(operation_id,operation_kind,owner_kind,phase,status,progress_current,progress_total,cancellable,cursor_json,created_at,updated_at) VALUES(?1,'session_delete','session','indexing','accepted',0,?2,0,'{}',?3,?3)",
                params![operation_id, preview.session_count, now],
            )?;
            let mut id_list = Vec::with_capacity(request.session_id_list.len());
            for session_id in &request.session_id_list {
                id_list.push(session_id.to_string());
            }
            let placeholders = std::iter::repeat_n("?", id_list.len())
                .collect::<Vec<_>>()
                .join(",");
            let select_sql = format!(
                "SELECT DISTINCT source_path FROM sessions WHERE id IN ({placeholders}) ORDER BY source_path"
            );
            let mut statement = transaction.prepare(&select_sql)?;
            let source_path_list = statement
                .query_map(rusqlite::params_from_iter(id_list.iter()), |row| {
                    row.get::<_, String>(0)
                })?
                .collect::<Result<Vec<_>, _>>()?;
            let delete_sql = format!("DELETE FROM sessions WHERE id IN ({placeholders})");
            let mut deleted_count = transaction.execute(
                &delete_sql,
                rusqlite::params_from_iter(id_list.iter()),
            )?;
            if matches!(request.index_scope, SessionDeleteScope::SourceFiles) {
                for source_path in source_path_list {
                    transaction.execute(
                        "UPDATE session_files SET file_size=0,modified_at=NULL,byte_offset=0,tail_fingerprint=NULL,last_scanned_at=NULL,index_status='pending',last_error=NULL WHERE file_path=?1",
                        [&source_path],
                    )?;
                    deleted_count += transaction.execute(
                        "DELETE FROM sessions WHERE source_path=?1",
                        [&source_path],
                    )?;
                }
            }
            if deleted_count as u64 != preview.session_count { return Err(CommandError::conflict("会话实际删除数量与预览不一致，已回滚")); }
            transaction.execute(
                "UPDATE operations SET phase='completed',status='completed',progress_current=?2,cursor_json=?3,completed_at=?4,updated_at=?4 WHERE operation_id=?1",
                params![operation_id, deleted_count, serde_json::to_string(&SessionDeleteCursor { version: Some(1), request: Some(request.clone()), preview: Some(preview), result: SessionDeleteResult { deleted_count: deleted_count as u64, index_scope: request.index_scope.clone() } }).map_err(|_| CommandError::internal("会话删除收据序列化失败"))?, now],
            )?;
            Ok(crate::domain::OperationAccepted {
                operation_id: request.operation_id,
                status: "completed".into(),
            })
        })
    }

    pub fn session_delete_status(
        &self,
        operation_id: Uuid,
    ) -> Result<SessionDeleteTaskView, CommandError> {
        if operation_id.get_version_num() != 4 {
            return Err(CommandError::invalid("删除任务需要 UUID v4"));
        }
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let transaction = connection.unchecked_transaction()?;
        read_session_delete_task(&transaction, operation_id)
    }

    pub fn mark_session_file_missing(
        &self,
        file_path: &str,
        tool_id: &ToolId,
    ) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            transaction.execute(
                "INSERT INTO session_files(file_path,tool_id,file_size,byte_offset,index_status,last_scanned_at,last_error) VALUES(?1,?2,0,0,'missing',?3,'文件不存在') ON CONFLICT(file_path) DO UPDATE SET tool_id=excluded.tool_id,index_status='missing',last_scanned_at=excluded.last_scanned_at,last_error=excluded.last_error",
                params![file_path, tool_id_string(tool_id), unix_millis()?],
            )?;
            Ok(())
        })
    }

    pub fn session_file_cursor(
        &self,
        file_path: &str,
    ) -> Result<Option<(String, u64, u64, Option<String>, String)>, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        connection
            .query_row(
                "SELECT tool_id,file_size,byte_offset,tail_fingerprint,index_status FROM session_files WHERE file_path=?1",
                [file_path],
                |row| {
                    let file_size: i64 = row.get(1)?;
                    let byte_offset: i64 = row.get(2)?;
                    Ok((
                        row.get(0)?,
                        u64::try_from(file_size).map_err(|error| {
                            rusqlite::Error::FromSqlConversionFailure(
                                1,
                                rusqlite::types::Type::Integer,
                                Box::new(error),
                            )
                        })?,
                        u64::try_from(byte_offset).map_err(|error| {
                            rusqlite::Error::FromSqlConversionFailure(
                                2,
                                rusqlite::types::Type::Integer,
                                Box::new(error),
                            )
                        })?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                },
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn commit_session_index_batch(
        &self,
        operation_id: Uuid,
        file_path: &str,
        tool_id: &ToolId,
        expected_offset: u64,
        file_size: u64,
        modified_at: Option<i64>,
        tail_fingerprint: &str,
        event_list: &[SessionIndexEvent],
        new_offset: u64,
        index_status: &str,
        last_error: Option<&str>,
        error_offset: Option<u64>,
        reset_source: bool,
    ) -> Result<bool, CommandError> {
        if file_size > i64::MAX as u64
            || expected_offset > i64::MAX as u64
            || new_offset > file_size
            || !matches!(index_status, "indexed" | "pending" | "error" | "missing")
        {
            return Err(CommandError::invalid("会话文件索引状态无效"));
        }
        let tool_name = tool_id_string(tool_id);
        self.transaction(|transaction| {
            let operation_id_string = operation_id.to_string();
            let operation_state: (String, bool) = transaction
                .query_row(
                    "SELECT status,cancel_requested FROM operations WHERE operation_id=?1 AND operation_kind='session_index'",
                    [&operation_id_string],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?
                .ok_or_else(|| CommandError::not_found("会话索引操作不存在"))?;
            if operation_state.1
                || operation_state.0 == "cancel_requested"
            {
                let now = unix_millis()?;
                transaction.execute(
                    "UPDATE operations SET phase='completed',status='cancelled',cancellable=0,completed_at=?2,updated_at=?2 WHERE operation_id=?1",
                    params![operation_id_string, now],
                )?;
                return Ok(false);
            }
            let current: Option<(String, i64)> = transaction
                .query_row(
                    "SELECT tool_id,byte_offset FROM session_files WHERE file_path=?1",
                    [file_path],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;
            if let Some((current_tool, current_offset)) = current {
                if current_tool != tool_name || current_offset != expected_offset as i64 {
                    return Err(CommandError::conflict("会话文件已被其他索引任务更新，请重新扫描"));
                }
            } else if expected_offset != 0 {
                return Err(CommandError::conflict("会话文件索引游标不存在，请重新扫描"));
            }
            if reset_source {
                transaction.execute(
                    "DELETE FROM sessions WHERE tool_id=?1 AND source_path=?2",
                    params![tool_name, file_path],
                )?;
            }
            let mut session_id_set = std::collections::HashSet::new();
            for event in event_list {
                let input_tokens = event
                    .input_tokens
                    .map(i64::try_from)
                    .transpose()
                    .map_err(|_| CommandError::invalid("会话输入 Token 超出存储范围"))?;
                let output_tokens = event
                    .output_tokens
                    .map(i64::try_from)
                    .transpose()
                    .map_err(|_| CommandError::invalid("会话输出 Token 超出存储范围"))?;
                let cache_read_tokens = event
                    .cache_read_tokens
                    .map(i64::try_from)
                    .transpose()
                    .map_err(|_| CommandError::invalid("会话缓存读取 Token 超出存储范围"))?;
                let cache_write_tokens = event
                    .cache_write_tokens
                    .map(i64::try_from)
                    .transpose()
                    .map_err(|_| CommandError::invalid("会话缓存写入 Token 超出存储范围"))?;
                let session_id: String = transaction
                    .query_row(
                        "SELECT id FROM sessions WHERE tool_id=?1 AND source_session_id=?2",
                        params![tool_name, event.source_session_id],
                        |row| row.get(0),
                    )
                    .optional()?
                    .unwrap_or_else(|| Uuid::new_v4().to_string());
                session_id_set.insert(session_id.clone());
                if file_path.starts_with("native:") {
                    let old_source_path: Option<String> = transaction.query_row("SELECT source_path FROM sessions WHERE id=?1", [&session_id], |row| row.get(0)).optional()?;
                    if old_source_path.as_deref().is_some_and(|path| path != file_path) {
                        return Err(CommandError::conflict("原生会话 ID 已属于另一个来源，请先处理重复日志"));
                    }
                }
                let directory_id = event.working_directory.as_ref().map(|directory| {
                    let normalized = directory.replace('\\', "/");
                    let normalized = if cfg!(windows) { normalized.to_lowercase() } else { normalized };
                    format!("dir-{}", sha256_bytes(normalized.as_bytes()))
                });
                let project_id: Option<String> = if let Some(directory) = &event.working_directory {
                    transaction.query_row("SELECT id FROM projects WHERE directory=?1 OR directory=?2 ORDER BY id LIMIT 1", params![directory, directory_id], |row| row.get(0)).optional()?
                } else { None };
                transaction.execute(
                    "INSERT INTO sessions(id,tool_id,source_session_id,source_path,title,input_tokens,output_tokens,updated_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8) ON CONFLICT(tool_id,source_session_id) DO UPDATE SET source_path=excluded.source_path,title=COALESCE(sessions.title,excluded.title),input_tokens=CASE WHEN excluded.input_tokens IS NULL THEN sessions.input_tokens ELSE COALESCE(sessions.input_tokens,0)+excluded.input_tokens END,output_tokens=CASE WHEN excluded.output_tokens IS NULL THEN sessions.output_tokens ELSE COALESCE(sessions.output_tokens,0)+excluded.output_tokens END,updated_at=excluded.updated_at",
                    params![session_id, tool_name, event.source_session_id, file_path, event.title, input_tokens, output_tokens, unix_millis()?],
                )?;
                transaction.execute(
                    "UPDATE sessions SET directory=COALESCE(directory,?2),directory_id=COALESCE(directory_id,?3),project_id=COALESCE(project_id,?4),started_at=CASE WHEN started_at IS NULL THEN ?5 WHEN ?5 IS NULL THEN started_at ELSE MIN(started_at,?5) END,ended_at=CASE WHEN ended_at IS NULL THEN ?5 WHEN ?5 IS NULL THEN ended_at ELSE MAX(ended_at,?5) END WHERE id=?1",
                    params![session_id, event.working_directory, directory_id, project_id, event.created_at],
                )?;
                if *tool_id == ToolId::GeminiCli && file_path.starts_with("native:gemini_cli:") {
                    transaction.execute("UPDATE sessions SET title=?2 WHERE id=?1",params![session_id,event.title])?;
                }
                if event.usage_present {
                    if let (Some(data_source), Some(source_event_id)) = (
                        session_usage_data_source(&tool_name),
                        event.source_event_id.as_deref(),
                    ) {
                        let source_exists: bool = transaction.query_row(
                            "SELECT EXISTS(SELECT 1 FROM usage_dedup WHERE tool_id=?1 AND data_source=?2 AND source_event_id=?3)",
                            params![tool_name, data_source, source_event_id],
                            |row| row.get(0),
                        )?;
                        if source_exists {
                            transaction.execute(
                                "UPDATE request_logs SET session_id=?1 WHERE attempt_id=(SELECT attempt_id FROM usage_dedup WHERE tool_id=?2 AND data_source=?3 AND source_event_id=?4)",
                                params![session_id, tool_name, data_source, source_event_id],
                            )?;
                        } else {
                            let previous_usage: Option<(String, String)> = event.semantic_id.as_deref().map(|semantic_id| {
                                transaction
                                    .query_row(
                                        "SELECT attempt_id,request_id FROM usage_dedup WHERE tool_id=?1 AND data_source=?2 AND semantic_id=?3 ORDER BY created_at DESC LIMIT 1",
                                        params![tool_name, data_source, semantic_id],
                                        |row| Ok((row.get(0)?, row.get(1)?)),
                                    )
                                    .optional()
                            }).transpose()?.flatten();
                            let has_previous_usage = previous_usage.is_some();
                            let (attempt_id, request_id) = if let Some((attempt_id, request_id)) = previous_usage {
                                (
                                    Uuid::parse_str(&attempt_id).map_err(|_| CommandError::internal("会话用量去重记录的尝试 ID 无效"))?,
                                    request_id,
                                )
                            } else {
                                (
                                    Uuid::new_v4(),
                                    event.request_id.clone().unwrap_or_else(|| format!("session:{tool_name}:{}:{source_event_id}", event.source_session_id)),
                                )
                            };
                            transaction.execute(
                                "INSERT INTO usage_dedup(tool_id,data_source,source_event_id,semantic_id,request_id,attempt_id,created_at) VALUES(?1,?2,?3,?4,?5,?6,?7)",
                                params![tool_name, data_source, source_event_id, event.semantic_id, request_id, attempt_id.to_string(), event.created_at.unwrap_or(unix_millis()?)],
                            )?;
                            let usage_snapshot = UsageSnapshot {
                                input_tokens: event.input_tokens,
                                output_tokens: event.output_tokens,
                                cache_read_tokens: event.cache_read_tokens,
                                cache_write_tokens: event.cache_write_tokens,
                            };
                            if has_previous_usage {
                                let previous_billing: Option<(String, Option<i64>, Option<i64>, Option<i64>, Option<i64>)> =
                                    transaction
                                        .query_row(
                                            "SELECT pricing_snapshot_json,input_tokens,output_tokens,cache_read_tokens,cache_write_tokens FROM request_logs WHERE attempt_id=?1",
                                            [attempt_id.to_string()],
                                            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
                                        )
                                        .optional()?;
                                if let Some((snapshot_json, old_input, old_output, old_cache_read, old_cache_write)) = previous_billing {
                                    if let Ok(snapshot) =
                                        serde_json::from_str::<BillingPriceSnapshot>(&snapshot_json)
                                    {
                                        let stored_usage = UsageSnapshot {
                                            input_tokens: match event.input_tokens {
                                                Some(value) => Some(value),
                                                None => old_input
                                                    .map(|value| {
                                                        u64::try_from(value).map_err(|_| {
                                                            CommandError::internal(
                                                                "会话历史输入 Token 无效",
                                                            )
                                                        })
                                                    })
                                                    .transpose()?,
                                            },
                                            output_tokens: match event.output_tokens {
                                                Some(value) => Some(value),
                                                None => old_output
                                                    .map(|value| {
                                                        u64::try_from(value).map_err(|_| {
                                                            CommandError::internal(
                                                                "会话历史输出 Token 无效",
                                                            )
                                                        })
                                                    })
                                                    .transpose()?,
                                            },
                                            cache_read_tokens: match event.cache_read_tokens {
                                                Some(value) => Some(value),
                                                None => old_cache_read
                                                    .map(|value| {
                                                        u64::try_from(value).map_err(|_| {
                                                            CommandError::internal(
                                                                "会话历史缓存读取 Token 无效",
                                                            )
                                                        })
                                                    })
                                                    .transpose()?,
                                            },
                                            cache_write_tokens: match event.cache_write_tokens {
                                                Some(value) => Some(value),
                                                None => old_cache_write
                                                    .map(|value| {
                                                        u64::try_from(value).map_err(|_| {
                                                            CommandError::internal(
                                                                "会话历史缓存写入 Token 无效",
                                                            )
                                                        })
                                                    })
                                                    .transpose()?,
                                            },
                                        };
                                        let (cost, pricing_status, pricing_snapshot_json) =
                                            session_billing_fields(&snapshot, &stored_usage)?;
                                        transaction.execute(
                                            "UPDATE request_logs SET session_id=?2,requested_model=COALESCE(?3,requested_model),actual_model=COALESCE(?4,actual_model),is_success=COALESCE(?5,is_success),input_tokens=COALESCE(?6,input_tokens),output_tokens=COALESCE(?7,output_tokens),cache_read_tokens=COALESCE(?8,cache_read_tokens),cache_write_tokens=COALESCE(?9,cache_write_tokens),cost_nano_usd=?10,pricing_status=?11,pricing_snapshot_json=?12 WHERE attempt_id=?1",
                                            params![attempt_id.to_string(), session_id, event.requested_model, event.actual_model, event.is_success.map(i64::from), input_tokens, output_tokens, cache_read_tokens, cache_write_tokens, cost, pricing_status, pricing_snapshot_json],
                                        )?;
                                    } else {
                                        transaction.execute(
                                            "UPDATE request_logs SET session_id=?2,requested_model=COALESCE(?3,requested_model),actual_model=COALESCE(?4,actual_model),is_success=COALESCE(?5,is_success),input_tokens=COALESCE(?6,input_tokens),output_tokens=COALESCE(?7,output_tokens),cache_read_tokens=COALESCE(?8,cache_read_tokens),cache_write_tokens=COALESCE(?9,cache_write_tokens) WHERE attempt_id=?1",
                                            params![attempt_id.to_string(), session_id, event.requested_model, event.actual_model, event.is_success.map(i64::from), input_tokens, output_tokens, cache_read_tokens, cache_write_tokens],
                                        )?;
                                    }
                                } else {
                                    return Err(CommandError::internal("会话用量去重记录缺少请求明细"));
                                }
                            } else {
                                let pricing_model = event.requested_model.as_deref();
                                let (cost, pricing_status, pricing_snapshot_json) =
                                    if let Some(model_id) = pricing_model {
                                        let snapshot = session_price_snapshot(transaction, model_id)?;
                                        session_billing_fields(&snapshot, &usage_snapshot)?
                                    } else {
                                        (
                                            None,
                                            "unpriced".to_owned(),
                                            serde_json::json!({"reason":"missing_pricing_model"})
                                                .to_string(),
                                        )
                                    };
                                transaction.execute(
                                    "INSERT INTO request_logs(attempt_id,request_id,tool_id,data_source,session_id,requested_model,actual_model,pricing_model,is_final_attempt,is_success,input_tokens,output_tokens,cache_read_tokens,cache_write_tokens,cost_nano_usd,pricing_status,pricing_snapshot_json,created_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,1,?9,?10,?11,?12,?13,?14,?15,?16,?17)",
                                    params![attempt_id.to_string(), request_id, tool_name, data_source, session_id, event.requested_model, event.actual_model, pricing_model, event.is_success.map(i64::from), input_tokens, output_tokens, cache_read_tokens, cache_write_tokens, cost.map(i64::try_from).transpose().map_err(|_| CommandError::invalid("会话费用超出存储范围"))?, pricing_status, pricing_snapshot_json, event.created_at.unwrap_or(unix_millis()?)],
                                )?;
                            }
                        }
                    }
                }
                let sequence: i64 = transaction.query_row(
                    "SELECT COALESCE(MAX(sequence),-1)+1 FROM session_messages WHERE session_id=?1",
                    [&session_id],
                    |row| row.get(0),
                )?;
                if let Some(mutation) = &event.message_mutation {
                    if *tool_id != ToolId::GeminiCli || !file_path.starts_with("native:gemini_cli:") {
                        return Err(CommandError::invalid("会话消息变更只允许已核实的原生来源"));
                    }
                    for source_message_id in &mutation.remove_source_message_id_list {
                        transaction.execute("DELETE FROM session_messages WHERE session_id=?1 AND source_message_id=?2", params![session_id, source_message_id])?;
                    }
                }
                transaction.execute(
                    "INSERT INTO session_messages(id,session_id,sequence,message_type,content,metadata_json,created_at,source_message_id) VALUES(?1,?2,?3,?4,?5,?6,?7,?8) ON CONFLICT(session_id,source_message_id) DO UPDATE SET message_type=excluded.message_type,content=excluded.content,metadata_json=excluded.metadata_json,created_at=excluded.created_at",
                    params![Uuid::new_v4().to_string(), session_id, sequence, event.message_type, event.content, event.metadata_json, event.created_at, event.source_message_id],
                )?;
                if let Some(mutation) = &event.message_mutation {
                    if !mutation.ordered_source_message_id_list.is_empty() {
                        let mut statement = transaction.prepare("SELECT id,source_message_id,sequence FROM session_messages WHERE session_id=?1 ORDER BY sequence")?;
                        let row_list = statement.query_map([&session_id], |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?, row.get::<_, i64>(2)?)))?.collect::<Result<Vec<_>, _>>()?;
                        let requested_set = mutation.ordered_source_message_id_list.iter().map(String::as_str).collect::<std::collections::HashSet<_>>();
                        if requested_set.len() != mutation.ordered_source_message_id_list.len() {
                            return Err(CommandError::invalid("原生会话顺序包含重复消息"));
                        }
                        let row_map = row_list.iter().filter_map(|(id, source, _)| source.as_deref().map(|source| (source, id))).collect::<std::collections::HashMap<_, _>>();
                        let mut ordered_id_list = row_list.iter().filter(|(_, source, _)| !source.as_deref().is_some_and(|id| requested_set.contains(id))).map(|(id, _, _)| id).collect::<Vec<_>>();
                        for source_id in &mutation.ordered_source_message_id_list {
                            ordered_id_list.push(row_map.get(source_id.as_str()).copied().ok_or_else(|| CommandError::conflict("原生会话重排目标不存在"))?);
                        }
                        // 先移到当前最大值之后，避免交换顺序触发(session_id,sequence)唯一约束。
                        let staging_start = row_list.last().map_or(0, |row| row.2 + 1);
                        for (index, id) in ordered_id_list.iter().enumerate() {
                            transaction.execute("UPDATE session_messages SET sequence=?2 WHERE id=?1", params![id, staging_start + index as i64])?;
                        }
                        for (index, id) in ordered_id_list.iter().enumerate() {
                            transaction.execute("UPDATE session_messages SET sequence=?2 WHERE id=?1", params![id, index as i64])?;
                        }
                    }
                }
            }
            for session_id in session_id_set {
                transaction.execute(
                    "UPDATE sessions SET input_tokens=(SELECT SUM(input_tokens) FROM request_logs WHERE session_id=?1),output_tokens=(SELECT SUM(output_tokens) FROM request_logs WHERE session_id=?1) WHERE id=?1",
                    [&session_id],
                )?;
            }
            transaction.execute(
                "INSERT INTO session_files(file_path,tool_id,file_size,modified_at,byte_offset,tail_fingerprint,last_scanned_at,index_status,last_error) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9) ON CONFLICT(file_path) DO UPDATE SET tool_id=excluded.tool_id,file_size=excluded.file_size,modified_at=excluded.modified_at,byte_offset=excluded.byte_offset,tail_fingerprint=excluded.tail_fingerprint,last_scanned_at=excluded.last_scanned_at,index_status=excluded.index_status,last_error=excluded.last_error",
                params![file_path, tool_name, file_size as i64, modified_at, new_offset as i64, tail_fingerprint, unix_millis()?, index_status, last_error],
            )?;
            let now = unix_millis()?;
            let (status, phase, error_code) = if index_status == "error" {
                ("failed", "failed", Some("parse_failed"))
            } else {
                ("completed", "completed", None)
            };
            let result_json = serde_json::json!({
                "operationId": operation_id,
                "filePath": file_path,
                "status": index_status,
                "indexedMessageCount": event_list.len() as u64,
                "byteOffset": new_offset,
                "hasMore": index_status == "pending",
                "errorOffset": error_offset,
            });
            transaction.execute(
                "UPDATE operations SET phase=?2,status=?3,cancellable=0,error_code=?4,error_message=?5,progress_current=?6,cursor_json=json_set(cursor_json,'$.result',json(?7)),completed_at=?8,updated_at=?8 WHERE operation_id=?1",
                params![operation_id_string, phase, status, error_code, last_error, event_list.len() as i64, result_json.to_string(), now],
            )?;
            Ok(true)
        })
    }

    pub fn list_session_directories(
        &self,
        query: &SessionDirectoryQuery,
    ) -> Result<Page<SessionDirectoryView>, CommandError> {
        query.validate()?;
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        // 候选独立查询整个索引；键集游标避免前页记录删除后 OFFSET 跳过目录。
        let mut statement = connection.prepare(
            "SELECT directory_id,MIN(directory),COUNT(*) FROM sessions
             WHERE directory_id IS NOT NULL AND directory_id<>'' AND directory IS NOT NULL AND directory<>''
               AND (?1 IS NULL OR directory_id COLLATE BINARY>?1)
             GROUP BY directory_id
             HAVING (?2 IS NULL OR instr(lower(MIN(directory)),lower(?2))>0)
             ORDER BY directory_id COLLATE BINARY LIMIT ?3",
        )?;
        let mut item_list = statement
            .query_map(
                params![query.cursor, query.directory_query, query.limit + 1],
                |row| {
                    Ok(SessionDirectoryView {
                        directory_id: row.get(0)?,
                        directory: row.get(1)?,
                        session_count: row.get(2)?,
                    })
                },
            )?
            .collect::<Result<Vec<_>, _>>()?;
        let has_more = item_list.len() > query.limit as usize;
        item_list.truncate(query.limit as usize);
        let next_cursor = if has_more {
            item_list.last().map(|item| item.directory_id.clone())
        } else {
            None
        };
        Ok(Page {
            items: item_list,
            has_more,
            next_cursor,
        })
    }

    pub fn list_sessions(&self, query: &SessionQuery) -> Result<Page<SessionView>, CommandError> {
        query.validate()?;
        let offset = query
            .cursor
            .as_deref()
            .unwrap_or("0")
            .parse::<u32>()
            .map_err(|_| CommandError::invalid("会话分页游标无效"))?;
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let tool = query.tool.as_ref().map(tool_id_string);
        let message_query = query
            .message_query
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty());
        let use_fts = message_query.is_some_and(|value| value.chars().count() >= 3);
        let fts_query = if use_fts {
            message_query.map(fts_phrase).transpose()?
        } else {
            None
        };
        if use_fts {
            let fts_available: bool = connection.query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='session_message_fts')",
                [],
                |row| row.get(0),
            )?;
            if !fts_available {
                return Err(CommandError::new(
                    crate::domain::ErrorCode::UnsupportedVersion,
                    "当前 SQLite 未启用会话全文搜索",
                ));
            }
        }
        // 三个字符以下的查询无法形成 trigram，使用有界结果查询保持中文短词可检索。
        let message_condition = if use_fts {
            // 先取得命中会话集合，避免对每个会话重复执行FTS；IN同时去除多条命中的重复归属。
            "?7 IS NULL OR id IN (SELECT m.session_id FROM session_message_fts f JOIN session_messages m ON m.rowid=f.rowid WHERE f.session_message_fts MATCH ?7)"
        } else {
            "?7 IS NULL OR EXISTS(SELECT 1 FROM session_messages m WHERE m.session_id=sessions.id AND instr(lower(COALESCE(m.content,'')),lower(?7))>0)"
        };
        let query_sql = format!(
            "SELECT id FROM sessions WHERE (?1 IS NULL OR tool_id=?1) AND (?2 IS NULL OR project_id=?2) AND (?3 IS NULL OR started_at>=?3) AND (?4 IS NULL OR started_at<=?4) AND (?5 IS NULL OR instr(lower(COALESCE(title,'')),lower(?5))>0) AND (?6 IS NULL OR directory_id=?6 OR (directory_id IS NULL AND directory=?6)) AND ({message_condition}) AND (?8 IS NULL OR id=?8) AND (?9 IS NULL OR instr(lower(source_session_id),lower(?9))>0) ORDER BY COALESCE(started_at,updated_at) DESC,id DESC LIMIT ?10 OFFSET ?11"
        );
        let mut statement = connection.prepare(&query_sql)?;
        let id_list = statement
            .query_map(
                params![
                    tool,
                    query.project_id.map(|id| id.to_string()),
                    query.from_utc,
                    query.to_utc,
                    query.title_query,
                    query.directory_id,
                    fts_query.or_else(|| message_query.map(str::to_owned)),
                    query.session_id.map(|id| id.to_string()),
                    query.source_session_id_query,
                    query.limit + 1,
                    offset
                ],
                |row| row.get::<_, String>(0),
            )?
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
        let has_more = id_list.len() > query.limit as usize;
        let id_list = id_list
            .into_iter()
            .take(query.limit as usize)
            .collect::<Vec<_>>();
        let item_list = id_list
            .iter()
            .map(|id| read_session(&connection, *id, Some(3)))
            .collect::<Result<Vec<_>, _>>()?;
        let next_cursor = if has_more {
            Some(
                offset
                    .checked_add(query.limit)
                    .ok_or_else(|| CommandError::invalid("会话分页游标超出范围"))?
                    .to_string(),
            )
        } else {
            None
        };
        Ok(Page {
            items: item_list,
            has_more,
            next_cursor,
        })
    }

    pub fn get_session(&self, session_id: Uuid) -> Result<SessionView, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        read_session(&connection, session_id, Some(200))
    }

    pub fn get_session_complete(&self, session_id: Uuid) -> Result<SessionView, CommandError> {
        self.get_session_complete_with_checkpoint(session_id, |_| Ok(()))
    }

    pub(crate) fn get_session_complete_with_checkpoint(
        &self,
        session_id: Uuid,
        checkpoint: impl FnMut(u64) -> Result<(), CommandError>,
    ) -> Result<SessionView, CommandError> {
        self.stream_session_complete(session_id, checkpoint, |mut session, messages| {
            session.message_list = messages.collect::<Result<Vec<_>, _>>()?;
            session.has_more_messages = false;
            session.message_next_cursor = None;
            Ok(session)
        })
    }

    pub(crate) fn stream_session_complete<T>(
        &self,
        session_id: Uuid,
        mut checkpoint: impl FnMut(u64) -> Result<(), CommandError>,
        render: impl FnOnce(
            SessionView,
            &mut dyn Iterator<Item = Result<SessionMessageView, CommandError>>,
        ) -> Result<T, CommandError>,
    ) -> Result<T, CommandError> {
        checkpoint(0)?;
        let database_path = {
            let connection = self
                .connection
                .lock()
                .map_err(|_| CommandError::internal("数据库锁不可用"))?;
            connection
                .path()
                .filter(|path| !path.is_empty())
                .map(std::path::PathBuf::from)
                .ok_or_else(|| CommandError::internal("主数据库路径不可用"))?
        };
        // WAL只读快照允许主连接登记取消；不能在逐行回调期间持有主连接互斥锁。
        let mut connection = rusqlite::Connection::open_with_flags(
            database_path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?;
        connection.busy_timeout(std::time::Duration::from_secs(2))?;
        let transaction = connection.transaction()?;
        // 复用头/计数校验，零条正文查询不构造完整消息数组。
        let session =
            read_session_with_checkpoint(&transaction, session_id, Some(0), &mut checkpoint)?;
        let message_count = session.message_count;
        let mut statement = transaction.prepare("SELECT id,sequence,message_type,content,metadata_json,created_at FROM session_messages WHERE session_id=?1 ORDER BY sequence,id")?;
        let rows = statement.query_map([session_id.to_string()], session_message_from_row)?;
        let mut loaded = 0u64;
        let mut has_failed = false;
        let rendered = {
            let mut messages = rows.map(|message| {
                let decoded: Result<SessionMessageView, CommandError> = (|| {
                    let message = message?;
                    loaded += 1;
                    if loaded % 32 == 0 {
                        checkpoint(loaded)?;
                    }
                    Ok(message)
                })();
                has_failed |= decoded.is_err();
                decoded
            });
            render(session, &mut messages)?
        };
        drop(statement);
        if has_failed || loaded != message_count {
            return Err(CommandError::internal("完整会话读取失败或未消费全部消息"));
        }
        checkpoint(loaded)?;
        transaction.commit()?;
        checkpoint(loaded)?;
        Ok(rendered)
    }

    pub fn get_session_message(
        &self,
        session_id: Uuid,
        message_id: Uuid,
    ) -> Result<SessionMessageView, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        connection.query_row(
            "SELECT m.id,m.sequence,m.message_type,m.content,m.metadata_json,m.created_at FROM session_messages m JOIN sessions s ON s.id=m.session_id WHERE m.session_id=?1 AND m.id=?2",
            params![session_id.to_string(), message_id.to_string()],
            session_message_from_row,
        )
        .optional()?
        .ok_or_else(|| CommandError::not_found("事件不存在或不属于此会话，请重新加载"))
    }

    pub fn list_session_messages(
        &self,
        query: &SessionMessageQuery,
    ) -> Result<Page<SessionMessageView>, CommandError> {
        query.validate()?;
        let cursor = query
            .cursor
            .as_deref()
            .unwrap_or("0")
            .parse::<u64>()
            .map_err(|_| CommandError::invalid("会话消息分页游标无效"))?;
        let cursor =
            i64::try_from(cursor).map_err(|_| CommandError::invalid("会话消息分页游标超出范围"))?;
        let message_query = query
            .message_query
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned);
        let message_type = query
            .message_type
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned);
        let use_fts = message_query
            .as_deref()
            .is_some_and(|value| value.chars().count() >= 3);
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let exists: bool = connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM sessions WHERE id=?1)",
            [query.session_id.to_string()],
            |row| row.get(0),
        )?;
        if !exists {
            return Err(CommandError::not_found("会话不存在"));
        }
        let (query_sql, search_value) = if use_fts {
            let fts_available: bool = connection.query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='session_message_fts')",
                [],
                |row| row.get(0),
            )?;
            if !fts_available {
                return Err(CommandError::new(
                    crate::domain::ErrorCode::UnsupportedVersion,
                    "当前 SQLite 未启用会话全文搜索",
                ));
            }
            (
                // 正文继续使用全文索引；元数据仅扫描当前会话，OR 保证双处命中不重复。
                "SELECT m.id,m.sequence,m.message_type,m.content,m.metadata_json,m.created_at FROM session_messages m WHERE m.session_id=?1 AND m.sequence>=?2 AND (m.rowid IN (SELECT rowid FROM session_message_fts WHERE session_message_fts MATCH ?3) OR instr(lower(m.metadata_json),lower(?6))>0) AND (?4 IS NULL OR m.message_type=?4) ORDER BY m.sequence,m.id LIMIT ?5",
                message_query.as_deref().map(fts_phrase).transpose()?,
            )
        } else {
            (
                "SELECT id,sequence,message_type,content,metadata_json,created_at FROM session_messages WHERE session_id=?1 AND sequence>=?2 AND (?3 IS NULL OR instr(lower(COALESCE(content,'') || ' ' || COALESCE(metadata_json,'')),lower(?6))>0) AND (?4 IS NULL OR message_type=?4) ORDER BY sequence,id LIMIT ?5",
                message_query.as_deref().map(str::to_owned),
            )
        };
        let mut statement = connection.prepare(query_sql)?;
        let mut message_list = statement
            .query_map(
                params![
                    query.session_id.to_string(),
                    cursor,
                    search_value,
                    message_type,
                    i64::from(query.limit) + 1,
                    message_query,
                ],
                session_message_from_row,
            )?
            .collect::<Result<Vec<_>, _>>()?;
        let has_more = message_list.len() > query.limit as usize;
        if has_more {
            message_list.truncate(query.limit as usize);
        }
        let next_cursor = if has_more {
            message_list
                .last()
                .and_then(|message| message.sequence.checked_add(1))
                .map(|value| value.to_string())
        } else {
            None
        };
        Ok(Page {
            items: message_list,
            next_cursor,
            has_more,
        })
    }
}

fn fts_phrase(value: &str) -> Result<String, CommandError> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(CommandError::invalid("会话消息搜索条件不能为空"));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(CommandError::invalid("会话消息搜索条件不能包含控制字符"));
    }
    Ok(format!("\"{}\"", trimmed.replace('"', "\"\"")))
}

fn read_session(
    connection: &Connection,
    id: Uuid,
    message_limit: Option<i64>,
) -> Result<SessionView, CommandError> {
    read_session_with_checkpoint(connection, id, message_limit, &mut |_| Ok(()))
}

fn read_session_with_checkpoint(
    connection: &Connection,
    id: Uuid,
    message_limit: Option<i64>,
    checkpoint: &mut impl FnMut(u64) -> Result<(), CommandError>,
) -> Result<SessionView, CommandError> {
    checkpoint(0)?;
    let row: (String, String, Option<String>, Option<String>, Option<String>, Option<i64>, Option<i64>, Option<i64>, Option<i64>, i64, Option<String>, Option<String>) = connection.query_row("SELECT s.tool_id,s.source_session_id,s.project_id,s.directory,s.title,s.started_at,s.ended_at,s.input_tokens,s.output_tokens,s.updated_at,s.directory_id,p.name FROM sessions s LEFT JOIN projects p ON p.id=s.project_id WHERE s.id=?1", [id.to_string()], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?, row.get(6)?, row.get(7)?, row.get(8)?, row.get(9)?, row.get(10)?, row.get(11)?))).optional()?.ok_or_else(|| CommandError::not_found("会话不存在"))?;
    let tool_id = serde_json::from_value(serde_json::Value::String(row.0))
        .map_err(|_| CommandError::internal("会话工具类型无效"))?;
    let project_id = row
        .2
        .map(|value| {
            Uuid::parse_str(&value).map_err(|_| CommandError::internal("会话项目 ID 无效"))
        })
        .transpose()?;
    let input_tokens = row
        .7
        .map(|value| {
            u64::try_from(value).map_err(|_| CommandError::internal("会话输入 Token 无效"))
        })
        .transpose()?;
    let output_tokens = row
        .8
        .map(|value| {
            u64::try_from(value).map_err(|_| CommandError::internal("会话输出 Token 无效"))
        })
        .transpose()?;
    checkpoint(0)?;
    let message_count: u64 = connection.query_row(
        "SELECT COUNT(*) FROM session_messages WHERE session_id=?1",
        [id.to_string()],
        |row| row.get(0),
    )?;
    checkpoint(0)?;
    let mut statement = connection.prepare("SELECT id,sequence,message_type,content,metadata_json,created_at FROM session_messages WHERE session_id=?1 ORDER BY sequence,id LIMIT ?2")?;
    let mut message_list = Vec::new();
    let mut rows = statement.query(params![id.to_string(), message_limit.unwrap_or(-1)])?;
    while let Some(message) = rows.next()? {
        message_list.push(session_message_from_row(message)?);
        if message_list.len() % 32 == 0 {
            checkpoint(message_list.len() as u64)?;
        }
    }
    checkpoint(message_list.len() as u64)?;
    let message_next_cursor = if message_list.len() as u64 >= message_count {
        None
    } else {
        message_list
            .last()
            .and_then(|message| message.sequence.checked_add(1))
            .map(|value| value.to_string())
    };
    Ok(SessionView {
        session_id: id,
        tool_id,
        source_session_id: row.1,
        project_id,
        project_name: row.11,
        directory: row.3,
        directory_id: row.10,
        title: row.4,
        started_at: row.5,
        ended_at: row.6,
        input_tokens,
        output_tokens,
        updated_at: row.9,
        message_count,
        has_more_messages: (message_list.len() as u64) < message_count,
        message_next_cursor,
        message_list,
    })
}

pub(super) fn session_message_from_row(
    message: &rusqlite::Row<'_>,
) -> rusqlite::Result<SessionMessageView> {
    let message_id = Uuid::parse_str(&message.get::<_, String>(0)?).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(error))
    })?;
    let metadata_json = serde_json::from_str::<serde_json::Value>(&message.get::<_, String>(4)?)
        .map(redact_metadata)
        .unwrap_or_else(|_| serde_json::json!({}));
    let sequence = u64::try_from(message.get::<_, i64>(1)?).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(
            1,
            rusqlite::types::Type::Integer,
            Box::new(error),
        )
    })?;
    Ok(SessionMessageView {
        message_id,
        sequence,
        message_type: message.get(2)?,
        content: message.get(3)?,
        metadata_json,
        created_at: message.get(5)?,
    })
}

fn redact_metadata(value: serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::Object(object) => serde_json::Value::Object(
            object
                .into_iter()
                .map(|(key, value)| {
                    let normalized = key.to_ascii_lowercase();
                    let is_sensitive = normalized.contains("token")
                        || normalized.contains("api_key")
                        || normalized.contains("apikey")
                        || normalized.contains("authorization")
                        || normalized.contains("password")
                        || normalized.contains("secret");
                    (
                        key,
                        if is_sensitive {
                            serde_json::Value::String("<redacted>".into())
                        } else {
                            redact_metadata(value)
                        },
                    )
                })
                .collect(),
        ),
        serde_json::Value::Array(list) => {
            serde_json::Value::Array(list.into_iter().map(redact_metadata).collect())
        }
        other => other,
    }
}

fn session_usage_data_source(tool_id: &str) -> Option<&'static str> {
    match tool_id {
        "claude_code" => Some("claude_session"),
        "codex" => Some("codex_session"),
        "gemini_cli" => Some("gemini_session"),
        _ => None,
    }
}

fn tool_id_string(value: &ToolId) -> String {
    serde_json::to_value(value)
        .expect("ToolId 序列化")
        .as_str()
        .unwrap_or_default()
        .to_owned()
}
