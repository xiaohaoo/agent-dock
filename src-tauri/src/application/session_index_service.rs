mod discovery;
#[cfg(test)]
use crate::domain::session_time::parse_rfc3339_millis;
use crate::{
    config::contract,
    domain::{
        CommandError, ErrorCode, ToolId,
        session::{SessionFileView, SessionIndexEvent, SessionIndexRequest, SessionIndexResult},
    },
    platform::filesystem::sha256_bytes,
    platform::{
        credential::CredentialStore,
        sessions::{self, NativeSessionFile},
    },
    repository::Database,
};
use serde_json::Value;
use std::{collections::BTreeMap, fs, path::Path};

const MAX_FILE_SIZE: u64 = sessions::MAX_FILE_SIZE;
const MAX_LINE_SIZE: usize = 10 * 1024 * 1024;
const MAX_BATCH_SIZE: usize = 1000;
const TAIL_SIZE: usize = 64 * 1024;
#[cfg(test)]
const MAX_FTS_MESSAGE_BYTES: usize = 1024 * 1024;
const MAX_DISCOVERY_FILES: usize = 2_000;
const MAX_DISCOVERY_DEPTH: usize = 8;

pub struct SessionIndexService;

impl SessionIndexService {
    pub fn status(
        database: &Database,
        operation_id: uuid::Uuid,
    ) -> Result<crate::domain::session::SessionIndexTaskView, CommandError> {
        database.session_index_status(operation_id)
    }

    pub fn latest(
        database: &Database,
        tool_id: &ToolId,
        relative_path: &str,
    ) -> Result<Option<crate::domain::session::SessionIndexTaskView>, CommandError> {
        database.session_index_latest(tool_id, relative_path)
    }

    pub fn index(
        database: &Database,
        store: &dyn CredentialStore,
        paths: &crate::platform::AppPaths,
        request: &SessionIndexRequest,
    ) -> Result<SessionIndexResult, CommandError> {
        if request.operation_id.get_version_num() != 4 || !request.confirm {
            return Err(CommandError::invalid("会话索引需要 UUID v4 和明确确认"));
        }
        let tool_contract = contract::catalog()?
            .into_iter()
            .find(|item| item.tool_id == request.tool_id)
            .ok_or_else(|| CommandError::not_found("工具契约不存在"))?;
        let supported = tool_contract.capabilities.sessions
            == crate::domain::CapabilityState::Verified
            && matches!(
                request.tool_id,
                ToolId::ClaudeCode | ToolId::Codex | ToolId::GeminiCli
            )
            && tool_contract.session_source.as_ref().is_some_and(|source| {
                source.platform == crate::platform::tool_paths::current_platform()
            });
        if !supported {
            return Err(CommandError::new(
                ErrorCode::UnsupportedVersion,
                "工具会话格式、平台或版本尚未核实，暂不扫描原始日志",
            ));
        }
        let cli =
            super::cli_service::CliService::resolve_for_tool(database, paths, &request.tool_id)?;
        tool_contract.verify_observed_version(Some(&cli.version))?;
        let source = sessions::discover_report(&request.tool_id)?
            .file_list
            .into_iter()
            .find(|source| source.source_id == request.relative_path)
            .ok_or_else(|| CommandError::not_found("原生会话来源已变化或不存在，请重新发现"))?;
        cli.verify_current(database)?;
        Self::index_native(database, store, &source, request.operation_id)
    }

    pub(crate) fn index_native(
        database: &Database,
        store: &dyn CredentialStore,
        source: &NativeSessionFile,
        operation_id: uuid::Uuid,
    ) -> Result<SessionIndexResult, CommandError> {
        let credential_guard = database
            .credential_write_lock
            .try_lock()
            .map_err(|_| CommandError::new(ErrorCode::LockBusy, "凭据正在变更，请稍后索引"))?;
        let cancel = tokio_util::sync::CancellationToken::new();
        let safety = super::export_safety_service::ExportSafetyService::new(
            database,
            store,
            &cancel,
            &credential_guard,
        )?;
        let mut codex_parser = crate::domain::session::codex::CodexSessionParser::default();
        let gemini_marker = if source.tool_id == ToolId::GeminiCli {
            Some(sessions::gemini_project_marker(source)?)
        } else {
            None
        };
        if let Some((directory, _)) = &gemini_marker {
            safety.guard.inspect_bytes(directory.as_bytes())?;
        }
        let mut gemini_parser = crate::domain::session::gemini::GeminiSessionParser::new(
            &source.source_session_id,
            gemini_marker
                .as_ref()
                .map_or("", |marker| marker.0.as_str()),
        );
        let reset_directory = if let Some(marker) = &gemini_marker {
            database
                .session_source_directory(&source.source_id)?
                .is_some_and(|directory| directory != marker.0)
        } else {
            false
        };
        let result = Self::index_file(
            database,
            &source.tool_id,
            &source.source_id,
            &source.path,
            operation_id,
            reset_directory,
            &mut |payload| {
                let event_list = match source.tool_id {
                    ToolId::ClaudeCode => crate::domain::session::claude::parse_line(
                        payload,
                        &source.source_session_id,
                    )?,
                    ToolId::Codex => codex_parser.parse_line(payload, &source.source_session_id)?,
                    ToolId::GeminiCli => gemini_parser.parse_line(payload)?,
                    _ => {
                        return Err(CommandError::new(
                            ErrorCode::UnsupportedVersion,
                            "会话来源尚未核实",
                        ));
                    }
                };
                safety.guard.inspect_bytes(payload)?;
                for event in &event_list {
                    let metadata: Value = serde_json::from_str(&event.metadata_json)
                        .map_err(|_| CommandError::internal("会话元数据编码失败"))?;
                    safety.guard.inspect_json(&metadata)?;
                }
                Ok(event_list)
            },
            &|| {
                safety.verify(&cancel)?;
                if let Some(marker) = &gemini_marker {
                    if sessions::gemini_project_marker(source)? != *marker {
                        return Err(CommandError::conflict(
                            "Gemini 项目归属标记已变化，请重新发现",
                        ));
                    }
                }
                Ok(())
            },
        );
        if let Err(error) = &result
            && !matches!(
                error.code,
                ErrorCode::LockBusy | ErrorCode::OperationIdConflict
            )
        {
            database.fail_session_index(operation_id, &source.source_id, error)?;
        }
        result
    }

    #[cfg(test)]
    pub(crate) fn index_jsonl(
        database: &Database,
        tool_id: &ToolId,
        relative_path: &str,
        path: &Path,
        operation_id: uuid::Uuid,
    ) -> Result<SessionIndexResult, CommandError> {
        Self::index_file(
            database,
            tool_id,
            relative_path,
            path,
            operation_id,
            false,
            &mut |payload| parse_event(payload, relative_path).map(|event| vec![event]),
            &|| Ok(()),
        )
    }

    fn index_file(
        database: &Database,
        tool_id: &ToolId,
        relative_path: &str,
        path: &Path,
        operation_id: uuid::Uuid,
        force_reset: bool,
        parse_line: &mut dyn FnMut(&[u8]) -> Result<Vec<SessionIndexEvent>, CommandError>,
        before_commit: &dyn Fn() -> Result<(), CommandError>,
    ) -> Result<SessionIndexResult, CommandError> {
        let (bytes, modified_at) = match sessions::read_log(path) {
            Ok(snapshot) => snapshot,
            Err(error) => {
                if matches!(error.code, ErrorCode::NotFound) {
                    database.mark_session_file_missing(relative_path, tool_id)?;
                }
                return Err(error);
            }
        };
        if let Some(result) = database.begin_session_index(operation_id, relative_path, tool_id)? {
            if result.status == "error" {
                return Err(CommandError {
                    code: ErrorCode::ParseFailed,
                    message: "会话日志解析失败，已保留错误偏移".into(),
                    retryable: false,
                    operation_id: Some(operation_id),
                    details: serde_json::json!({
                        "filePath": relative_path,
                        "errorOffset": result.error_offset,
                    }),
                });
            }
            return Ok(result);
        }
        let file_size = bytes.len() as u64;
        // 新游标核对整个已观察前缀；仍兼容旧版仅保存末尾 64KiB 的摘要。
        let tail_fingerprint = format!("sha256:{}", sha256_bytes(&bytes));
        let cursor = database.session_file_cursor(relative_path)?;
        let expected_offset = cursor.as_ref().map(|cursor| cursor.2).unwrap_or(0);
        let (mut start_offset, mut reset_source) = match cursor {
            None => (0_u64, false),
            Some((existing_tool, existing_size, existing_offset, existing_tail, status)) => {
                if existing_tool != tool_id.as_str() {
                    return Err(CommandError::conflict("会话日志已绑定其他工具"));
                }
                let append = existing_size <= file_size
                    && existing_offset <= existing_size
                    && prefix_tail_matches(&bytes, existing_size, existing_tail.as_deref());
                if append {
                    let _ = status;
                    (existing_offset, false)
                } else {
                    (0, true)
                }
            }
        };
        if force_reset {
            start_offset = 0;
            reset_source = true;
        }
        if matches!(tool_id, ToolId::Codex | ToolId::GeminiCli) {
            // 只回放原始完整行以恢复版本/轮次/模型上下文；不再次入库或计费用量。
            for line in bytes[..start_offset as usize].split_inclusive(|byte| *byte == b'\n') {
                let payload = line.strip_suffix(b"\n").unwrap_or(line);
                let payload = payload.strip_suffix(b"\r").unwrap_or(payload);
                if !payload.is_empty() {
                    let _ = parse_line(payload)?;
                }
            }
        }
        let mut event_list = Vec::new();
        let mut consumed = start_offset as usize;
        let mut has_more = false;
        let mut parse_error = None;
        for (relative_start, line) in bytes[start_offset as usize..]
            .split_inclusive(|byte| *byte == b'\n')
            .enumerate()
        {
            let _ = relative_start;
            if !line.ends_with(b"\n") {
                if line.len() > TAIL_SIZE {
                    parse_error = Some(consumed as u64);
                } else {
                    has_more = true;
                }
                break;
            }
            let line_start = consumed;
            consumed += line.len();
            let payload = line.strip_suffix(b"\n").unwrap_or(line);
            let payload = payload.strip_suffix(b"\r").unwrap_or(payload);
            if payload.is_empty() {
                continue;
            }
            if payload.len() > MAX_LINE_SIZE {
                parse_error = Some(line_start as u64);
                consumed = line_start;
                break;
            }
            match parse_line(payload) {
                Ok(mut line_event_list) if line_event_list.len() <= MAX_BATCH_SIZE => {
                    if event_list.len() + line_event_list.len() > MAX_BATCH_SIZE {
                        consumed = line_start;
                        has_more = true;
                        break;
                    }
                    for (block_index, event) in line_event_list.iter_mut().enumerate() {
                        event.source_event_id = Some(format!(
                            "{relative_path}:{line_start}:{}{}",
                            sha256_bytes(payload),
                            if block_index == 0 {
                                String::new()
                            } else {
                                format!(":{block_index}")
                            }
                        ));
                    }
                    event_list.extend(line_event_list);
                }
                _ => {
                    parse_error = Some(line_start as u64);
                    consumed = line_start;
                    break;
                }
            }
            if event_list.len() >= MAX_BATCH_SIZE {
                has_more = consumed < file_size as usize;
                break;
            }
        }
        if consumed < bytes.len() && !has_more && parse_error.is_none() {
            has_more = true;
        }
        let status = if parse_error.is_some() {
            "error"
        } else if has_more {
            "pending"
        } else {
            "indexed"
        };
        let error_text =
            parse_error.map(|offset| format!("会话日志格式或凭据检查失败，错误偏移 {offset}"));
        before_commit()?;
        let committed = database.commit_session_index_batch(
            operation_id,
            relative_path,
            tool_id,
            expected_offset,
            file_size,
            modified_at,
            &tail_fingerprint,
            &event_list,
            consumed as u64,
            status,
            error_text.as_deref(),
            parse_error,
            reset_source,
        )?;
        if !committed {
            return Err(CommandError {
                code: ErrorCode::Cancelled,
                message: "会话索引已取消，提交阶段未开始".into(),
                retryable: false,
                operation_id: Some(operation_id),
                details: serde_json::json!({"filePath": relative_path}),
            });
        }
        if let Some(offset) = parse_error {
            return Err(CommandError {
                code: ErrorCode::ParseFailed,
                message: "会话日志解析失败，已保留错误偏移".into(),
                retryable: false,
                operation_id: Some(operation_id),
                details: serde_json::json!({"filePath": relative_path, "errorOffset": offset}),
            });
        }
        Ok(SessionIndexResult {
            operation_id,
            file_path: relative_path.to_owned(),
            status: status.to_owned(),
            indexed_message_count: event_list.len() as u64,
            byte_offset: consumed as u64,
            has_more,
            error_offset: None,
        })
    }
}

fn validate_sessions_root(sessions_dir: &Path, allow_missing: bool) -> Result<bool, CommandError> {
    match fs::symlink_metadata(sessions_dir) {
        Ok(metadata) if metadata.file_type().is_symlink() => Err(CommandError::new(
            ErrorCode::PathConflict,
            "固定会话目录不能是符号链接",
        )),
        Ok(metadata) if !metadata.is_dir() => Err(CommandError::new(
            ErrorCode::PathConflict,
            "固定会话目录必须是普通目录",
        )),
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound && allow_missing => Ok(false),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Err(CommandError::not_found("固定会话目录不存在"))
        }
        Err(_) => Err(CommandError::new(
            ErrorCode::PermissionDenied,
            "无法核实固定会话目录",
        )),
    }
}

fn collect_session_files(
    root: &Path,
    current: &Path,
    depth: usize,
    discovered_map: &mut BTreeMap<String, (u64, Option<i64>)>,
) -> Result<(), CommandError> {
    if depth > MAX_DISCOVERY_DEPTH {
        return Err(CommandError::invalid("会话目录层级超过发现上限"));
    }
    let entry_list = fs::read_dir(current)
        .map_err(|_| CommandError::new(ErrorCode::PermissionDenied, "无法读取会话目录"))?;
    for entry in entry_list {
        let entry = entry
            .map_err(|_| CommandError::new(ErrorCode::PermissionDenied, "无法读取会话目录项"))?;
        let metadata = fs::symlink_metadata(entry.path())
            .map_err(|_| CommandError::new(ErrorCode::PermissionDenied, "无法核实会话目录项"))?;
        if metadata.file_type().is_symlink() {
            continue;
        }
        let path = entry.path();
        if metadata.is_dir() {
            collect_session_files(root, &path, depth + 1, discovered_map)?;
            continue;
        }
        if !metadata.is_file() || metadata.len() > MAX_FILE_SIZE {
            continue;
        }
        let relative_path = path
            .strip_prefix(root)
            .map_err(|_| CommandError::internal("会话文件路径无法规范化"))?
            .to_str()
            .ok_or_else(|| CommandError::invalid("会话文件路径必须是有效 Unicode"))?
            .replace('\\', "/");
        if relative_path.is_empty() || discovered_map.len() >= MAX_DISCOVERY_FILES {
            if discovered_map.len() >= MAX_DISCOVERY_FILES {
                return Err(CommandError::invalid("会话文件数量超过发现上限"));
            }
            continue;
        }
        let modified_at = metadata
            .modified()
            .ok()
            .and_then(|value| value.duration_since(std::time::UNIX_EPOCH).ok())
            .and_then(|value| i64::try_from(value.as_millis()).ok());
        discovered_map.insert(relative_path, (metadata.len(), modified_at));
    }
    Ok(())
}

fn prefix_tail_matches(bytes: &[u8], old_size: u64, old_tail: Option<&str>) -> bool {
    let old_size = match usize::try_from(old_size) {
        Ok(value) if value <= bytes.len() => value,
        _ => return false,
    };
    match old_tail {
        Some(expected) if expected.starts_with("sha256:") => {
            sha256_bytes(&bytes[..old_size]) == expected[7..]
        }
        Some(expected) => {
            sha256_bytes(&bytes[old_size.saturating_sub(TAIL_SIZE)..old_size]) == expected
        }
        None => old_size == 0,
    }
}

#[cfg(test)]
fn parse_event(payload: &[u8], relative_path: &str) -> Result<SessionIndexEvent, CommandError> {
    let value: Value = serde_json::from_slice(payload)
        .map_err(|_| CommandError::new(ErrorCode::ParseFailed, "会话日志事件不是有效 JSON"))?;
    let object = value
        .as_object()
        .ok_or_else(|| CommandError::new(ErrorCode::ParseFailed, "会话日志事件必须是 JSON 对象"))?;
    // Codex rollout JSONL 使用外层 timestamp/ordinal/type/payload 信封；
    // 事件字段在 payload 内，保留完整原始对象用于脱敏元数据。
    let event_object = if object.contains_key("ordinal") {
        object
            .get("payload")
            .and_then(Value::as_object)
            .unwrap_or(object)
    } else {
        object
    };
    let source_session_id = first_string(
        object,
        &[
            "session_id",
            "sessionId",
            "conversation_id",
            "conversationId",
        ],
    )
    .or_else(|| {
        first_string(
            event_object,
            &[
                "session_id",
                "sessionId",
                "conversation_id",
                "conversationId",
                "thread_id",
                "threadId",
            ],
        )
    })
    .unwrap_or_else(|| format!("file:{relative_path}"));
    let nested_message = event_object.get("message").and_then(Value::as_object);
    let nested_item = event_object.get("item").and_then(Value::as_object);
    let nested_response = event_object.get("response").and_then(Value::as_object);
    let message_type = classify_message_type(event_object, nested_message, nested_item);
    let content = first_string(
        event_object,
        &[
            "content",
            "text",
            "summary",
            "message",
            "error",
            "output",
            "arguments",
        ],
    )
    .or_else(|| {
        nested_message.and_then(|item| {
            first_string(item, &["content", "text", "summary", "message", "error"])
        })
    })
    .or_else(|| {
        nested_item.and_then(|item| {
            first_string(item, &["content", "text", "summary", "message", "error"])
        })
    })
    .or_else(|| {
        nested_response.and_then(|item| {
            first_string(item, &["content", "text", "summary", "message", "error"])
        })
    })
    .or_else(|| nested_message.and_then(|item| content_array(item.get("content"))))
    .or_else(|| nested_item.and_then(|item| content_array(item.get("content"))))
    .or_else(|| content_array(event_object.get("content")))
    .or_else(|| content_array(event_object.get("summary")));
    if content
        .as_ref()
        .is_some_and(|value| value.len() > MAX_FTS_MESSAGE_BYTES)
    {
        return Err(CommandError::invalid("单条会话消息不能超过 1 MiB"));
    }
    let title = first_string(event_object, &["title", "name"]);
    let created_at = first_i64(object, &["timestamp", "created_at", "createdAt"])
        .or_else(|| first_i64(event_object, &["timestamp", "created_at", "createdAt"]));
    let usage = event_object
        .get("usage")
        .or_else(|| event_object.get("usageMetadata"))
        .or_else(|| object.get("usage"))
        .or_else(|| object.get("usageMetadata"))
        .or_else(|| nested_response.and_then(|item| item.get("usage")))
        .or_else(|| nested_response.and_then(|item| item.get("usageMetadata")))
        .and_then(Value::as_object);
    let usage_present = usage.is_some();
    let input_tokens = usage
        .and_then(|item| first_u64(item, &["input_tokens", "inputTokens", "promptTokenCount"]));
    let output_tokens = usage.and_then(|item| {
        first_u64(
            item,
            &["output_tokens", "outputTokens", "candidatesTokenCount"],
        )
    });
    let cache_read_tokens = usage.and_then(|item| {
        first_u64(
            item,
            &[
                "cache_read_input_tokens",
                "cacheReadInputTokens",
                "cachedContentTokenCount",
                "cached_tokens",
                "cachedTokens",
            ],
        )
        .or_else(|| {
            item.get("input_tokens_details")
                .and_then(Value::as_object)
                .and_then(|details| first_u64(details, &["cached_tokens", "cachedTokens"]))
        })
    });
    let cache_write_tokens = usage.and_then(|item| {
        first_u64(
            item,
            &["cache_creation_input_tokens", "cacheWriteInputTokens"],
        )
    });
    let semantic_id = first_string(
        event_object,
        &[
            "request_id",
            "requestId",
            "response_id",
            "responseId",
            "message_id",
            "messageId",
        ],
    )
    .or_else(|| {
        nested_response.and_then(|item| first_string(item, &["id", "response_id", "responseId"]))
    });
    let request_id = semantic_id.clone();
    let requested_model =
        first_string(event_object, &["model", "model_id", "modelId"]).or_else(|| {
            nested_response.and_then(|item| first_string(item, &["model", "model_id", "modelId"]))
        });
    let actual_model = first_string(event_object, &["actual_model", "actualModel"])
        .or_else(|| {
            nested_response.and_then(|item| first_string(item, &["model", "model_id", "modelId"]))
        })
        .or_else(|| requested_model.clone());
    let is_success = first_bool(event_object, &["is_success", "isSuccess", "success"])
        .or_else(|| (usage_present && message_type != "error").then_some(true));
    Ok(SessionIndexEvent {
        message_mutation: None,
        source_session_id,
        source_event_id: None,
        source_message_id: None,
        semantic_id,
        request_id,
        title,
        working_directory: None,
        message_type,
        content,
        metadata_json: serde_json::to_string(&redact_metadata(value))
            .map_err(|_| CommandError::internal("会话事件编码失败"))?,
        created_at,
        usage_present,
        requested_model,
        actual_model,
        input_tokens,
        output_tokens,
        cache_read_tokens,
        cache_write_tokens,
        is_success,
    })
}

#[cfg(test)]
fn redact_metadata(value: Value) -> Value {
    match value {
        Value::Object(object) => Value::Object(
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
                            Value::String("<redacted>".into())
                        } else {
                            redact_metadata(value)
                        },
                    )
                })
                .collect(),
        ),
        Value::Array(list) => Value::Array(list.into_iter().map(redact_metadata).collect()),
        other => other,
    }
}

#[cfg(test)]
fn first_string(object: &serde_json::Map<String, Value>, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|key| {
        object
            .get(*key)
            .and_then(Value::as_str)
            .map(ToOwned::to_owned)
    })
}

#[cfg(test)]
fn first_u64(object: &serde_json::Map<String, Value>, keys: &[&str]) -> Option<u64> {
    keys.iter()
        .find_map(|key| object.get(*key).and_then(Value::as_u64))
}

#[cfg(test)]
fn first_bool(object: &serde_json::Map<String, Value>, keys: &[&str]) -> Option<bool> {
    keys.iter()
        .find_map(|key| object.get(*key).and_then(Value::as_bool))
}

#[cfg(test)]
fn first_i64(object: &serde_json::Map<String, Value>, keys: &[&str]) -> Option<i64> {
    keys.iter().find_map(|key| {
        object.get(*key).and_then(|value| match value {
            Value::Number(number) => number
                .as_i64()
                .or_else(|| number.as_u64().and_then(|value| i64::try_from(value).ok())),
            Value::String(text) => parse_rfc3339_millis(text),
            _ => None,
        })
    })
}

#[cfg(test)]
fn classify_message_type(
    object: &serde_json::Map<String, Value>,
    nested_message: Option<&serde_json::Map<String, Value>>,
    nested_item: Option<&serde_json::Map<String, Value>>,
) -> String {
    let explicit_type =
        first_string(object, &["type", "message_type", "messageType"]).or_else(|| {
            nested_message
                .and_then(|item| first_string(item, &["type", "message_type", "messageType"]))
        });
    let role = first_string(object, &["role"])
        .or_else(|| nested_message.and_then(|item| first_string(item, &["role"])));
    let content = nested_message
        .and_then(|item| item.get("content"))
        .or_else(|| nested_item.and_then(|item| item.get("content")))
        .or_else(|| object.get("content"));
    if role.as_deref() == Some("tool") {
        return "tool_result".into();
    }
    if let Some(kind) = explicit_type
        .as_deref()
        .and_then(normalize_message_type)
        .filter(|kind| *kind != "text")
    {
        return kind.into();
    }
    if let Some(kind) = content.and_then(content_message_type) {
        return kind.into();
    }
    if explicit_type.as_deref() == Some("item_completed") {
        return match nested_item
            .and_then(|item| first_string(item, &["type"]))
            .as_deref()
        {
            Some("AgentMessage" | "UserMessage") => "text".into(),
            Some(value) if !value.is_empty() => value.to_owned(),
            _ => "event".into(),
        };
    }
    match explicit_type.as_deref() {
        Some("assistant") | Some("user") => "text".into(),
        Some(value) if !value.is_empty() => value.to_owned(),
        _ => "event".into(),
    }
}

#[cfg(test)]
fn normalize_message_type(value: &str) -> Option<&'static str> {
    match value.to_ascii_lowercase().as_str() {
        "text" | "message" | "user" | "assistant" => Some("text"),
        "thinking" | "reasoning" => Some("thinking"),
        "tool_call" | "tool_use" | "function_call" | "functioncall" => Some("tool_call"),
        "tool_result"
        | "tool_output"
        | "function_result"
        | "function_output"
        | "function_call_output" => Some("tool_result"),
        "image" | "image_url" | "image_reference" => Some("image"),
        "error" | "failure" | "failed" => Some("error"),
        _ => None,
    }
}

#[cfg(test)]
fn content_message_type(value: &Value) -> Option<&'static str> {
    let list = value.as_array()?;
    let mut text_kind = None;
    for item in list {
        let Some(kind) = item.get("type").and_then(Value::as_str) else {
            continue;
        };
        let Some(normalized) = normalize_message_type(kind) else {
            continue;
        };
        if normalized == "text" {
            text_kind = Some(normalized);
        } else {
            return Some(normalized);
        }
    }
    text_kind
}

#[cfg(test)]
fn content_array(value: Option<&Value>) -> Option<String> {
    let list = value?.as_array()?;
    let text = list
        .iter()
        .filter_map(|item| {
            ["text", "thinking", "summary", "output_text", "input_text"]
                .iter()
                .find_map(|key| item.get(*key).and_then(Value::as_str))
        })
        .collect::<Vec<_>>()
        .join("");
    (!text.is_empty()).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parser_keeps_event_metadata_and_normalizes_common_fields() {
        let event = parse_event(
            r#"{"sessionId":"s-1","type":"assistant","message":{"content":[{"type":"text","text":"你好"}]},"usage":{"input_tokens":3,"output_tokens":5},"authorization":"Bearer secret-token","timestamp":1234}"#.as_bytes(),
            "codex/s-1.jsonl",
        )
        .unwrap();
        assert_eq!(event.source_session_id, "s-1");
        assert_eq!(event.message_type, "text");
        assert_eq!(event.content.as_deref(), Some("你好"));
        assert_eq!(event.input_tokens, Some(3));
        assert!(event.metadata_json.contains("sessionId"));
        assert!(!event.metadata_json.contains("Bearer secret-token"));
        assert!(event.metadata_json.contains("<redacted>"));
    }

    #[test]
    fn parser_unwraps_codex_rollout_payload_and_keeps_thread_identity() {
        let event = parse_event(
            r#"{"timestamp":"2026-10-17T00:00:00Z","ordinal":1,"type":"item_completed","payload":{"type":"item_completed","thread_id":"thread-1","item":{"type":"AgentMessage","content":[{"type":"output_text","text":"完成"}]}}}"#
                .as_bytes(),
            "codex/rollout.jsonl",
        )
        .expect("解析 Codex rollout 信封");
        assert_eq!(event.source_session_id, "thread-1");
        assert_eq!(event.message_type, "text");
        assert_eq!(event.content.as_deref(), Some("完成"));
        assert!(event.metadata_json.contains("thread-1"));
    }

    #[test]
    fn parser_converts_rfc3339_timestamp_with_offset_to_utc_millis() {
        let event = parse_event(
            r#"{"timestamp":"2026-10-17T01:02:03.456+01:30","content":"完成"}"#.as_bytes(),
            "codex/rollout.jsonl",
        )
        .expect("解析 RFC3339 时间");
        assert_eq!(event.created_at, Some(1_792_193_523_456));
        assert!(parse_rfc3339_millis("2026-10-17T01:02:03+24:00").is_none());
        assert!(parse_rfc3339_millis("2026-02-29T00:00:00Z").is_none());
        assert!(parse_rfc3339_millis("2024-02-29T00:00:00Z").is_some());
        assert!(parse_rfc3339_millis("2026-04-31T00:00:00Z").is_none());
    }

    #[test]
    fn malformed_event_is_rejected_without_guessing_content() {
        assert!(parse_event(br#"[1,2,3]"#, "fixture.jsonl").is_err());
        assert!(parse_event(br#"not-json"#, "fixture.jsonl").is_err());
    }

    #[test]
    fn parser_rejects_message_larger_than_fts_limit() {
        let oversized = serde_json::json!({"content": "x".repeat(MAX_FTS_MESSAGE_BYTES + 1)});
        let payload = serde_json::to_vec(&oversized).expect("编码超大消息");
        let error = parse_event(&payload, "fixture.jsonl").expect_err("超大消息应拒绝");
        assert!(matches!(error.code, ErrorCode::InvalidInput));
    }

    #[test]
    fn parser_classifies_structured_tool_thinking_image_and_failure_events() {
        let tool_call = parse_event(
            br#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"shell","input":{"command":"pwd"}}]}}"#,
            "fixture.jsonl",
        )
        .expect("解析工具调用");
        assert_eq!(tool_call.message_type, "tool_call");
        let mixed = parse_event(
            r#"{"content":[{"type":"text","text":"准备执行"},{"type":"tool_use","name":"shell"}]}"#
                .as_bytes(),
            "fixture.jsonl",
        )
        .expect("解析混合内容");
        assert_eq!(mixed.message_type, "tool_call");

        let thinking = parse_event(
            r#"{"type":"thinking","content":"先检查目录"}"#.as_bytes(),
            "fixture.jsonl",
        )
        .expect("解析思考事件");
        assert_eq!(thinking.message_type, "thinking");
        assert_eq!(thinking.content.as_deref(), Some("先检查目录"));

        let structured_thinking = parse_event(
            r#"{"sessionId":"s-2","message":{"role":"assistant","content":[{"type":"thinking","thinking":"先检查约束"},{"type":"text","text":"完成"}]}}"#
                .as_bytes(),
            "fixture.jsonl",
        )
        .expect("解析结构化思考内容");
        assert_eq!(structured_thinking.message_type, "thinking");
        assert_eq!(
            structured_thinking.content.as_deref(),
            Some("先检查约束完成")
        );

        let image = parse_event(
            br#"{"message":{"content":[{"type":"image","media_type":"image/png"}]}}"#,
            "fixture.jsonl",
        )
        .expect("解析图片事件");
        assert_eq!(image.message_type, "image");

        let failure = parse_event(
            r#"{"type":"error","error":"上游失败"}"#.as_bytes(),
            "fixture.jsonl",
        )
        .expect("解析失败事件");
        assert_eq!(failure.message_type, "error");
        assert_eq!(failure.content.as_deref(), Some("上游失败"));
    }

    #[test]
    fn parser_keeps_codex_function_call_output_and_reasoning_summary_content() {
        let tool_call = parse_event(
            br#"{"type":"function_call","name":"exec_command","arguments":"{\"cmd\":\"pwd\"}","call_id":"call-1"}"#,
            "codex/rollout.jsonl",
        )
        .expect("解析 Codex 工具调用");
        assert_eq!(tool_call.message_type, "tool_call");
        assert_eq!(tool_call.content.as_deref(), Some("{\"cmd\":\"pwd\"}"));

        let tool_result = parse_event(
            br#"{"type":"function_call_output","call_id":"call-1","output":"C:\\work"}"#,
            "codex/rollout.jsonl",
        )
        .expect("解析 Codex 工具结果");
        assert_eq!(tool_result.message_type, "tool_result");
        assert_eq!(tool_result.content.as_deref(), Some("C:\\work"));

        let reasoning = parse_event(
            r#"{"type":"reasoning","summary":[{"type":"summary_text","text":"检查约束"}]}"#
                .as_bytes(),
            "codex/rollout.jsonl",
        )
        .expect("解析 Codex reasoning 摘要");
        assert_eq!(reasoning.message_type, "thinking");
        assert_eq!(reasoning.content.as_deref(), Some("检查约束"));
    }
}
