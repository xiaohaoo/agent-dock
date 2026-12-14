use super::SessionIndexEvent;
use crate::domain::{
    CommandError, ErrorCode, session_time::parse_rfc3339_millis, strict_json::StrictJSON,
};
use serde_json::Value;

/// 每次扫描重新构造，并回放已提交前缀；不把进程内状态当作持久游标。
#[derive(Default)]
pub(crate) struct CodexSessionParser {
    verified: bool,
    last_ordinal: Option<u64>,
    directory: Option<String>,
    turn_id: Option<String>,
    requested_model: Option<String>,
}

impl CodexSessionParser {
    pub(crate) fn parse_line(
        &mut self,
        bytes: &[u8],
        session_id: &str,
    ) -> Result<Vec<SessionIndexEvent>, CommandError> {
        let StrictJSON(value) = serde_json::from_slice(bytes).map_err(|_| invalid())?;
        let ordinal = value
            .get("ordinal")
            .and_then(Value::as_u64)
            .filter(|ordinal| *ordinal <= i64::MAX as u64)
            .ok_or_else(invalid)?;
        if self
            .last_ordinal
            .is_some_and(|previous| ordinal <= previous)
        {
            return Err(invalid());
        }
        let created_at = value
            .get("timestamp")
            .and_then(Value::as_str)
            .and_then(parse_rfc3339_millis)
            .ok_or_else(invalid)?;
        let event_type = value
            .get("type")
            .and_then(Value::as_str)
            .ok_or_else(invalid)?;
        let payload = value
            .get("payload")
            .filter(|payload| payload.is_object())
            .ok_or_else(invalid)?;
        for key in ["session_id", "thread_id"] {
            if payload
                .get(key)
                .is_some_and(|id| id.as_str() != Some(session_id))
            {
                return Err(invalid());
            }
        }
        if !self.verified && (event_type != "session_meta" || ordinal != 0) {
            return Err(invalid());
        }
        if event_type == "session_meta" {
            if self.verified
                || payload.get("id").and_then(Value::as_str) != Some(session_id)
                || payload.get("session_id").and_then(Value::as_str) != Some(session_id)
                || payload.get("cli_version").and_then(Value::as_str) != Some("0.162.1")
                || payload.get("thread_source").and_then(Value::as_str) != Some("user")
            {
                return Err(invalid());
            }
            self.directory = Some(directory(payload.get("cwd"))?);
            self.verified = true;
        }
        let payload_type = payload.get("type").and_then(Value::as_str);
        if event_type == "event_msg" && payload_type == Some("task_started") {
            self.turn_id = Some(identifier(payload.get("turn_id"))?);
            self.requested_model = None;
        }
        if event_type == "turn_context" {
            let turn_id = identifier(payload.get("turn_id"))?;
            if self
                .turn_id
                .as_ref()
                .is_some_and(|current| current != &turn_id)
            {
                return Err(invalid());
            }
            self.turn_id = Some(turn_id);
            self.requested_model = payload
                .get("model")
                .map(|model| identifier(Some(model)))
                .transpose()?;
            self.directory = Some(directory(payload.get("cwd"))?);
        }
        if let Some(turn_id) = payload.get("turn_id") {
            if Some(turn_id.as_str().ok_or_else(invalid)?) != self.turn_id.as_deref() {
                return Err(invalid());
            }
        }
        if let Some(turn_id) =
            payload.pointer("/internal_chat_message_metadata_passthrough/turn_id")
        {
            if Some(turn_id.as_str().ok_or_else(invalid)?) != self.turn_id.as_deref() {
                return Err(invalid());
            }
        }
        let mut block_list = Vec::new();
        if event_type == "response_item" {
            match payload_type {
                Some("message") => {
                    let role = payload
                        .get("role")
                        .and_then(Value::as_str)
                        .ok_or_else(invalid)?;
                    if !matches!(role, "user" | "assistant" | "developer" | "system") {
                        return Err(invalid());
                    }
                    let content_list = payload
                        .get("content")
                        .and_then(Value::as_array)
                        .ok_or_else(invalid)?;
                    if content_list.len() > 1000 {
                        return Err(invalid());
                    }
                    let kind_list = payload
                        .pointer("/internal_chat_message_metadata_passthrough/content_item_kinds")
                        .and_then(Value::as_array);
                    for (index, block) in content_list.iter().enumerate() {
                        let is_user_input = role == "user"
                            && kind_list
                                .and_then(|list| list.get(index))
                                .and_then(Value::as_str)
                                == Some("user.text");
                        let message_type = match block.get("type").and_then(Value::as_str) {
                            Some("input_text" | "output_text")
                                if role == "assistant" || is_user_input =>
                            {
                                "text"
                            }
                            Some("input_image" | "image") => "image",
                            _ => "system",
                        };
                        let content = if message_type == "text" {
                            Some(
                                block
                                    .get("text")
                                    .and_then(Value::as_str)
                                    .ok_or_else(invalid)?
                                    .to_owned(),
                            )
                        } else {
                            None
                        };
                        block_list.push((message_type, content, block.clone(), is_user_input));
                    }
                }
                Some("reasoning") => {
                    if let Some(summary) = payload.get("summary").and_then(Value::as_array) {
                        if summary.len() > 1000 {
                            return Err(invalid());
                        }
                        for block in summary {
                            let content =
                                block.get("text").and_then(Value::as_str).map(str::to_owned);
                            let kind = if block.get("type").and_then(Value::as_str)
                                == Some("summary_text")
                                && content.is_some()
                            {
                                "thinking"
                            } else {
                                "system"
                            };
                            block_list.push((kind, content, block.clone(), false));
                        }
                    }
                }
                Some("function_call" | "custom_tool_call") => {
                    let content = payload
                        .get("arguments")
                        .or_else(|| payload.get("input"))
                        .map(|value| {
                            value
                                .as_str()
                                .map(str::to_owned)
                                .unwrap_or_else(|| value.to_string())
                        });
                    block_list.push(("tool_call", content, payload.clone(), false));
                }
                Some("function_call_output" | "custom_tool_call_output") => {
                    let content = payload.get("output").map(|value| {
                        value
                            .as_str()
                            .map(str::to_owned)
                            .unwrap_or_else(|| value.to_string())
                    });
                    block_list.push(("tool_result", content, payload.clone(), false));
                }
                _ => {}
            }
        } else if event_type == "event_msg" && payload_type == Some("error") {
            block_list.push((
                "error",
                payload
                    .get("message")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                payload.clone(),
                false,
            ));
        }
        if block_list.is_empty() {
            block_list.push(("system", None, payload.clone(), false));
        }
        if block_list.len() > 1000 {
            return Err(invalid());
        }
        let usage = if event_type == "token_usage_record" {
            let response_id = identifier(payload.get("response_id"))?;
            let usage = payload
                .get("usage")
                .filter(|usage| usage.is_object())
                .ok_or_else(invalid)?;
            let input = tokens(usage, "input_tokens")?;
            let cached = tokens(usage, "cached_input_tokens")?;
            let written = tokens(usage, "cache_write_input_tokens")?;
            let output = tokens(usage, "output_tokens")?;
            let reasoning = tokens(usage, "reasoning_output_tokens")?;
            let total = tokens(usage, "total_tokens")?;
            if written.is_some_and(|count| count != 0)
                || input
                    .zip(cached)
                    .is_some_and(|(input, cached)| cached > input)
                || output
                    .zip(reasoning)
                    .is_some_and(|(output, reasoning)| reasoning > output)
                || input
                    .zip(output)
                    .zip(total)
                    .is_some_and(|((input, output), total)| {
                        input.checked_add(output) != Some(total)
                    })
            {
                return Err(invalid());
            }
            // Responses 缓存数包含在总输入中；推理数包含在输出中，不能再累计一次。
            Some((
                format!("codex:{session_id}:{response_id}"),
                input.zip(cached).map(|(input, cached)| input - cached),
                output,
                cached,
                written,
            ))
        } else {
            None
        };
        let mut event_list = Vec::with_capacity(block_list.len());
        let mut expanded_bytes = 0_usize;
        for (index, (message_type, content, block, is_user_input)) in
            block_list.into_iter().enumerate()
        {
            let mut metadata = block.as_object().cloned().ok_or_else(invalid)?;
            metadata.insert("event".into(), value.clone());
            if let Some(turn_id) = payload
                .get("turn_id")
                .or_else(|| payload.pointer("/internal_chat_message_metadata_passthrough/turn_id"))
                .and_then(Value::as_str)
            {
                metadata.insert("turnId".into(), turn_id.into());
            }
            let metadata_json = Value::Object(metadata).to_string();
            expanded_bytes += metadata_json.len() + content.as_ref().map_or(0, String::len);
            if metadata_json.len() > 1024 * 1024
                || content
                    .as_ref()
                    .is_some_and(|value| value.len() > 1024 * 1024)
                || expanded_bytes > 10 * 1024 * 1024
            {
                return Err(invalid());
            }
            event_list.push(SessionIndexEvent {
                message_mutation: None,
                source_session_id: session_id.into(),
                source_event_id: None,
                source_message_id: Some(format!("{ordinal}:{index}")),
                semantic_id: usage.as_ref().map(|usage| usage.0.clone()),
                request_id: None,
                title: if is_user_input {
                    content
                        .as_ref()
                        .map(|text| text.chars().take(200).collect())
                } else {
                    None
                },
                working_directory: self.directory.clone(),
                message_type: message_type.into(),
                content,
                metadata_json,
                created_at: Some(created_at),
                usage_present: index == 0 && usage.is_some(),
                requested_model: if usage.is_some() {
                    self.requested_model.clone()
                } else {
                    None
                },
                actual_model: None,
                input_tokens: usage.as_ref().and_then(|usage| usage.1),
                output_tokens: usage.as_ref().and_then(|usage| usage.2),
                cache_read_tokens: usage.as_ref().and_then(|usage| usage.3),
                cache_write_tokens: usage.as_ref().and_then(|usage| usage.4),
                is_success: None,
            });
        }
        self.last_ordinal = Some(ordinal);
        Ok(event_list)
    }
}

fn tokens(usage: &Value, name: &str) -> Result<Option<u64>, CommandError> {
    usage
        .get(name)
        .filter(|value| !value.is_null())
        .map(|value| {
            value
                .as_u64()
                .filter(|number| *number <= i64::MAX as u64)
                .ok_or_else(invalid)
        })
        .transpose()
}
fn identifier(value: Option<&Value>) -> Result<String, CommandError> {
    value
        .and_then(Value::as_str)
        .filter(|value| {
            !value.is_empty() && value.len() <= 512 && !value.chars().any(char::is_control)
        })
        .map(str::to_owned)
        .ok_or_else(invalid)
}
fn directory(value: Option<&Value>) -> Result<String, CommandError> {
    let directory = value
        .and_then(Value::as_str)
        .filter(|value| {
            value.len() <= 32_768
                && !value.chars().any(char::is_control)
                && std::path::Path::new(value).is_absolute()
        })
        .ok_or_else(invalid)?;
    Ok(directory.to_owned())
}
fn invalid() -> CommandError {
    CommandError::new(
        ErrorCode::ParseFailed,
        "Codex 原生会话结构、身份或用量口径不符合已核实契约",
    )
}
