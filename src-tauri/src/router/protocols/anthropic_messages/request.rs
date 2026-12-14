use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Map, Value};
use std::collections::BTreeSet;

fn fields<'a>(value: &'a Value, allowed: &[&str]) -> Result<&'a Map<String, Value>, &'static str> {
    let object = value.as_object().ok_or("invalid_input")?;
    if object.keys().any(|key| !allowed.contains(&key.as_str())) {
        return Err("unsupported_format");
    }
    Ok(object)
}

fn text<'a>(value: &'a Value, key: &str) -> Result<&'a str, &'static str> {
    value
        .get(key)
        .and_then(Value::as_str)
        .ok_or("invalid_input")
}

pub(super) fn valid_identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 256
        && value.trim() == value
        && !value.chars().any(char::is_control)
}

fn identifier<'a>(value: &'a Value, key: &str) -> Result<&'a str, &'static str> {
    text(value, key).and_then(|value| {
        valid_identifier(value)
            .then_some(value)
            .ok_or("invalid_input")
    })
}

pub(super) fn valid_tool_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

fn text_block(value: &Value) -> Result<(), &'static str> {
    fields(value, &["type", "text"])?;
    if text(value, "type")? != "text" {
        return Err("unsupported_format");
    }
    text(value, "text")?;
    Ok(())
}

fn image_block(value: &Value) -> Result<(), &'static str> {
    fields(value, &["type", "source"])?;
    let source = &value["source"];
    fields(source, &["type", "media_type", "data"])?;
    if source["type"] != "base64"
        || !["image/jpeg", "image/png", "image/gif", "image/webp"]
            .contains(&text(source, "media_type")?)
    {
        return Err("unsupported_format");
    }
    if STANDARD
        .decode(text(source, "data")?)
        .map_err(|_| "invalid_input")?
        .is_empty()
    {
        return Err("invalid_input");
    }
    Ok(())
}

fn tool_result(value: &Value) -> Result<(), &'static str> {
    fields(value, &["type", "tool_use_id", "content", "is_error"])?;
    if value
        .get("is_error")
        .is_some_and(|value| !value.is_boolean())
    {
        return Err("invalid_input");
    }
    match value.get("content") {
        None | Some(Value::String(_)) => Ok(()),
        Some(Value::Array(block_list)) => {
            for block in block_list {
                match block["type"].as_str() {
                    Some("text") => text_block(block)?,
                    Some("image") => image_block(block)?,
                    _ => return Err("unsupported_format"),
                }
            }
            Ok(())
        }
        _ => Err("invalid_input"),
    }
}

pub(crate) fn validate_request(payload: &Value) -> Result<(), &'static str> {
    fields(
        payload,
        &[
            "model",
            "messages",
            "max_tokens",
            "stream",
            "system",
            "temperature",
            "top_p",
            "top_k",
            "stop_sequences",
            "tools",
            "tool_choice",
            "thinking",
        ],
    )?;
    identifier(payload, "model")?;
    let max_tokens = payload["max_tokens"]
        .as_u64()
        .filter(|count| *count > 0 && *count <= i64::MAX as u64)
        .ok_or("invalid_input")?;
    if payload
        .get("stream")
        .is_some_and(|value| !value.is_boolean())
    {
        return Err("invalid_input");
    }
    for key in ["temperature", "top_p"] {
        if payload.get(key).is_some_and(|value| {
            value
                .as_f64()
                .is_none_or(|value| !(0.0..=1.0).contains(&value))
        }) {
            return Err("invalid_input");
        }
    }
    if payload
        .get("top_k")
        .is_some_and(|value| value.as_u64().is_none_or(|value| value > i64::MAX as u64))
    {
        return Err("invalid_input");
    }
    if let Some(sequence_list) = payload.get("stop_sequences") {
        let sequence_list = sequence_list.as_array().ok_or("invalid_input")?;
        if sequence_list
            .iter()
            .any(|value| value.as_str().is_none_or(str::is_empty))
        {
            return Err("invalid_input");
        }
    }
    if let Some(system) = payload.get("system") {
        match system {
            Value::String(_) => {}
            Value::Array(block_list) => {
                for block in block_list {
                    text_block(block)?;
                }
            }
            _ => return Err("invalid_input"),
        }
    }
    let mut tool_name_set = BTreeSet::new();
    if let Some(tool_list) = payload.get("tools") {
        for tool in tool_list.as_array().ok_or("invalid_input")? {
            fields(tool, &["type", "name", "description", "input_schema"])?;
            if tool
                .get("type")
                .is_some_and(|value| !value.is_null() && value != "custom")
            {
                return Err("unsupported_format");
            }
            let name = text(tool, "name")?;
            if !valid_tool_name(name)
                || !tool_name_set.insert(name)
                || !tool["input_schema"].is_object()
                || tool
                    .get("description")
                    .is_some_and(|value| !value.is_string())
            {
                return Err("invalid_input");
            }
        }
    }
    if let Some(choice) = payload.get("tool_choice") {
        fields(choice, &["type", "name", "disable_parallel_tool_use"])?;
        let kind = text(choice, "type")?;
        if !["auto", "any", "tool", "none"].contains(&kind) {
            return Err("unsupported_format");
        }
        if choice
            .get("disable_parallel_tool_use")
            .is_some_and(|value| !value.is_boolean())
            || (kind == "tool" && !tool_name_set.contains(text(choice, "name")?))
            || (kind != "tool" && choice.get("name").is_some())
            || (tool_name_set.is_empty() && kind != "none")
        {
            return Err("invalid_input");
        }
    }
    if let Some(thinking) = payload.get("thinking") {
        fields(thinking, &["type", "budget_tokens"])?;
        match text(thinking, "type")? {
            "disabled" if thinking.get("budget_tokens").is_none() => {}
            "enabled" => {
                let budget = thinking["budget_tokens"].as_u64().ok_or("invalid_input")?;
                if budget < 1024 || budget >= max_tokens {
                    return Err("invalid_input");
                }
                if matches!(
                    payload["tool_choice"]["type"].as_str(),
                    Some("any" | "tool")
                ) {
                    return Err("unsupported_format");
                }
            }
            _ => return Err("unsupported_format"),
        }
    }
    let message_list = payload["messages"]
        .as_array()
        .filter(|list| !list.is_empty())
        .ok_or("invalid_input")?;
    let mut call_id_set = BTreeSet::new();
    let mut pending_id_set = BTreeSet::new();
    for (index, message) in message_list.iter().enumerate() {
        fields(message, &["role", "content"])?;
        let role = text(message, "role")?;
        if !["user", "assistant"].contains(&role) {
            return Err("unsupported_format");
        }
        if index == 0 && role != "user" {
            return Err("invalid_input");
        }
        if role == "assistant" && !pending_id_set.is_empty() {
            return Err("invalid_input");
        }
        match &message["content"] {
            Value::String(_) if pending_id_set.is_empty() => {}
            Value::Array(block_list) if !block_list.is_empty() => {
                for block in block_list {
                    let kind = text(block, "type")?;
                    if role == "user" && !pending_id_set.is_empty() && kind != "tool_result" {
                        return Err("invalid_input");
                    }
                    match kind {
                        "text" => text_block(block)?,
                        "image" if role == "user" => image_block(block)?,
                        "thinking" if role == "assistant" => {
                            fields(block, &["type", "thinking", "signature"])?;
                            text(block, "thinking")?;
                            if text(block, "signature")?.is_empty() {
                                return Err("invalid_input");
                            }
                        }
                        "redacted_thinking" if role == "assistant" => {
                            fields(block, &["type", "data"])?;
                            if text(block, "data")?.is_empty() {
                                return Err("invalid_input");
                            }
                        }
                        "tool_use" if role == "assistant" => {
                            fields(block, &["type", "id", "name", "input"])?;
                            let id = identifier(block, "id")?;
                            if !valid_tool_name(text(block, "name")?)
                                || !block["input"].is_object()
                                || !call_id_set.insert(id)
                            {
                                return Err("invalid_input");
                            }
                            pending_id_set.insert(id);
                        }
                        "tool_result" if role == "user" => {
                            tool_result(block)?;
                            if !pending_id_set.remove(identifier(block, "tool_use_id")?) {
                                return Err("invalid_input");
                            }
                        }
                        _ => return Err("unsupported_format"),
                    }
                }
                if role == "user" && !pending_id_set.is_empty() {
                    return Err("invalid_input");
                }
            }
            _ => return Err("invalid_input"),
        }
    }
    if !pending_id_set.is_empty() {
        return Err("invalid_input");
    }
    Ok(())
}
