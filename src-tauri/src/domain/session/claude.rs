use super::SessionIndexEvent;
use crate::domain::{
    CommandError, ErrorCode, session_time::parse_rfc3339_millis, strict_json::StrictJSON,
};
use serde_json::{Value, json};

/// 2.1.220 的主会话格式；未知事件只保留结构，不猜字段或 Token 口径。
pub(crate) fn parse_line(
    payload: &[u8],
    expected_session_id: &str,
) -> Result<Vec<SessionIndexEvent>, CommandError> {
    let StrictJSON(value) = serde_json::from_slice(payload).map_err(|_| invalid())?;
    let object = value.as_object().ok_or_else(invalid)?;
    let event_type = object
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(invalid)?;
    if let Some(session_id) = object.get("sessionId") {
        if session_id.as_str() != Some(expected_session_id) {
            return Err(invalid());
        }
    }
    let created_at = object
        .get("timestamp")
        .map(|value| {
            value
                .as_str()
                .and_then(parse_rfc3339_millis)
                .ok_or_else(invalid)
        })
        .transpose()?;
    let is_message = matches!(event_type, "user" | "assistant");
    let message = if is_message {
        if object.get("sessionId").and_then(Value::as_str) != Some(expected_session_id)
            || object.get("version").and_then(Value::as_str) != Some("2.1.220")
            || object.get("isSidechain").and_then(Value::as_bool) != Some(false)
            || object
                .get("uuid")
                .and_then(Value::as_str)
                .and_then(|value| uuid::Uuid::parse_str(value).ok())
                .is_none()
        {
            return Err(invalid());
        }
        let message = object
            .get("message")
            .and_then(Value::as_object)
            .ok_or_else(invalid)?;
        if message.get("role").and_then(Value::as_str) != Some(event_type) {
            return Err(invalid());
        }
        Some(message)
    } else {
        None
    };
    let working_directory = if is_message {
        let cwd = object
            .get("cwd")
            .and_then(Value::as_str)
            .ok_or_else(invalid)?;
        if cwd.len() > 32_768
            || cwd.chars().any(char::is_control)
            || !std::path::Path::new(cwd).is_absolute()
        {
            return Err(invalid());
        }
        Some(cwd.to_owned())
    } else {
        None
    };
    let content_list = match message.and_then(|message| message.get("content")) {
        Some(Value::String(text)) => vec![json!({"type":"text", "text":text})],
        Some(Value::Array(list)) if !list.is_empty() && list.len() <= 1000 => list.clone(),
        Some(Value::Array(list)) if list.is_empty() => vec![json!({"type":"empty"})],
        Some(_) => return Err(invalid()),
        None if is_message => return Err(invalid()),
        None => vec![json!({"type":"system"})],
    };
    let semantic_id = if event_type == "assistant" {
        let id = message
            .and_then(|message| message.get("id"))
            .and_then(Value::as_str)
            .ok_or_else(invalid)?;
        if id.is_empty() || id.len() > 512 || id.chars().any(char::is_control) {
            return Err(invalid());
        }
        // 原生分片共享 message.id；加工具会话身份，避免两会话碰巧使用相同 ID。
        Some(format!("claude:{expected_session_id}:{id}"))
    } else {
        None
    };
    let usage = if event_type == "assistant" {
        message.and_then(|message| message.get("usage"))
    } else {
        None
    };
    if usage.is_some_and(|value| !value.is_object()) {
        return Err(invalid());
    }
    let tokens = |key: &str| -> Result<Option<u64>, CommandError> {
        usage
            .and_then(|usage| usage.get(key))
            .map(|value| {
                value
                    .as_u64()
                    .filter(|value| *value <= i64::MAX as u64)
                    .ok_or_else(invalid)
            })
            .transpose()
    };
    let input_tokens = tokens("input_tokens")?;
    let output_tokens = tokens("output_tokens")?;
    let cache_read_tokens = tokens("cache_read_input_tokens")?;
    let cache_write_tokens = tokens("cache_creation_input_tokens")?;
    let actual_model = message
        .and_then(|message| message.get("model"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let mut envelope = object.clone();
    if let Some(Value::Object(message)) = envelope.get_mut("message") {
        message.remove("content");
    }
    if serde_json::to_vec(&envelope).map_err(|_| invalid())?.len() > 1024 * 1024 {
        return Err(invalid());
    }
    let mut event_list = Vec::with_capacity(content_list.len());
    let mut expanded_bytes = 0_usize;
    for (index, block) in content_list.into_iter().enumerate() {
        let block_object = block.as_object().ok_or_else(invalid)?;
        let block_type = block_object
            .get("type")
            .and_then(Value::as_str)
            .ok_or_else(invalid)?;
        let message_type = match block_type {
            "text" => "text",
            "thinking" => "thinking",
            "tool_use" => "tool_call",
            "tool_result"
                if block_object.get("is_error").and_then(Value::as_bool) == Some(true) =>
            {
                "error"
            }
            "tool_result" => "tool_result",
            "image" => "image",
            _ => "system",
        };
        let content = match block_type {
            "text" => Some(
                block_object
                    .get("text")
                    .and_then(Value::as_str)
                    .ok_or_else(invalid)?
                    .to_owned(),
            ),
            "thinking" => Some(
                block_object
                    .get("thinking")
                    .and_then(Value::as_str)
                    .ok_or_else(invalid)?
                    .to_owned(),
            ),
            "tool_use" => Some(
                serde_json::to_string(block_object.get("input").ok_or_else(invalid)?)
                    .map_err(|_| invalid())?,
            ),
            "tool_result" => match block_object.get("content") {
                Some(Value::String(text)) => Some(text.clone()),
                Some(content) => Some(serde_json::to_string(content).map_err(|_| invalid())?),
                None => None,
            },
            _ => None,
        };
        if content
            .as_ref()
            .is_some_and(|content| content.len() > 1024 * 1024)
        {
            return Err(invalid());
        }
        let title = if event_type == "user" && block_type == "text" {
            content
                .as_deref()
                .map(|value| value.chars().take(200).collect())
        } else {
            None
        };
        let mut metadata = block_object.clone();
        metadata.insert("event".into(), Value::Object(envelope.clone()));
        metadata.insert("blockIndex".into(), index.into());
        if block_type == "tool_result" {
            if let Some(is_error) = block_object.get("is_error").and_then(Value::as_bool) {
                metadata.insert(
                    "status".into(),
                    if is_error { "error" } else { "success" }.into(),
                );
            }
        }
        // 原始结构在内容检查后才允许持久化；不把未知事件推测为成功或请求。
        let metadata_json = Value::Object(metadata).to_string();
        expanded_bytes += metadata_json.len() + content.as_ref().map_or(0, String::len);
        if metadata_json.len() > 1024 * 1024 || expanded_bytes > 10 * 1024 * 1024 {
            return Err(invalid());
        }
        event_list.push(SessionIndexEvent {
            message_mutation: None,
            source_session_id: expected_session_id.into(),
            source_event_id: None,
            source_message_id: object
                .get("uuid")
                .and_then(Value::as_str)
                .map(|id| format!("{id}:{index}")),
            semantic_id: semantic_id.clone(),
            request_id: None,
            title,
            working_directory: working_directory.clone(),
            message_type: message_type.into(),
            content,
            metadata_json,
            created_at,
            usage_present: index == 0 && usage.is_some(),
            requested_model: None,
            actual_model: actual_model.clone(),
            input_tokens: if index == 0 { input_tokens } else { None },
            output_tokens: if index == 0 { output_tokens } else { None },
            cache_read_tokens: if index == 0 { cache_read_tokens } else { None },
            cache_write_tokens: if index == 0 { cache_write_tokens } else { None },
            is_success: if event_type == "assistant" {
                if object.get("isApiErrorMessage").and_then(Value::as_bool) == Some(true) {
                    Some(false)
                } else {
                    message
                        .and_then(|message| message.get("stop_reason"))
                        .and_then(Value::as_str)
                        .filter(|reason| *reason == "end_turn")
                        .map(|_| true)
                }
            } else {
                None
            },
        });
    }
    Ok(event_list)
}

fn invalid() -> CommandError {
    CommandError::new(
        ErrorCode::ParseFailed,
        "Claude Code 会话事件不符合已核实的 2.1.220 格式",
    )
}
