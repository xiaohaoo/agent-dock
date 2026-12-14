use crate::domain::Protocol;
use crate::domain::billing::UsageSnapshot;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Map, Value, json};
use std::collections::HashSet;

const MAX_INLINE_IMAGE_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdapterError {
    InvalidInput,
    UnsupportedFormat,
}

fn object(value: Value) -> Result<Map<String, Value>, AdapterError> {
    value.as_object().cloned().ok_or(AdapterError::InvalidInput)
}

fn model(payload: &Value) -> Result<String, AdapterError> {
    let model = payload
        .get("model")
        .and_then(Value::as_str)
        .filter(|model| !model.is_empty())
        .ok_or(AdapterError::InvalidInput)?;
    if model.len() > 256
        || model
            .chars()
            .any(|character| character.is_control() || character == '/')
    {
        return Err(AdapterError::InvalidInput);
    }
    Ok(model.to_owned())
}

fn copy_if_present(source: &Map<String, Value>, target: &mut Map<String, Value>, key: &str) {
    if let Some(value) = source.get(key) {
        target.insert(key.to_owned(), value.clone());
    }
}

fn reject_unsupported_options(
    source: &Map<String, Value>,
    key_list: &[&str],
) -> Result<(), AdapterError> {
    if key_list.iter().any(|key| source.contains_key(*key)) {
        return Err(AdapterError::UnsupportedFormat);
    }
    Ok(())
}

fn max_output_tokens(source: &Map<String, Value>) -> Result<Option<Value>, AdapterError> {
    let max_tokens = source.get("max_tokens");
    let max_completion_tokens = source.get("max_completion_tokens");
    if let (Some(left), Some(right)) = (max_tokens, max_completion_tokens) {
        if left != right {
            return Err(AdapterError::InvalidInput);
        }
    }
    Ok(max_tokens.or(max_completion_tokens).cloned())
}

fn stop_sequences(source: &Map<String, Value>) -> Result<Option<Value>, AdapterError> {
    let Some(stop) = source.get("stop") else {
        let Some(existing) = source.get("stop_sequences") else {
            return Ok(None);
        };
        let Value::Array(value_list) = existing else {
            return Err(AdapterError::InvalidInput);
        };
        if value_list.is_empty()
            || value_list
                .iter()
                .any(|value| value.as_str().map_or(true, |sequence| sequence.is_empty()))
        {
            return Err(AdapterError::InvalidInput);
        }
        return Ok(Some(existing.clone()));
    };
    if let Some(existing) = source.get("stop_sequences") {
        let converted = match stop {
            Value::String(value) => Value::Array(vec![Value::String(value.clone())]),
            Value::Array(value_list) => Value::Array(value_list.clone()),
            _ => return Err(AdapterError::InvalidInput),
        };
        if &converted != existing {
            return Err(AdapterError::InvalidInput);
        }
    }
    let sequence_list = match stop {
        Value::String(value) => vec![value.clone()],
        Value::Array(value_list) => value_list
            .iter()
            .map(|value| {
                value
                    .as_str()
                    .map(str::to_owned)
                    .ok_or(AdapterError::InvalidInput)
            })
            .collect::<Result<Vec<_>, _>>()?,
        _ => return Err(AdapterError::InvalidInput),
    };
    if sequence_list.is_empty() || sequence_list.iter().any(|value| value.is_empty()) {
        return Err(AdapterError::InvalidInput);
    }
    Ok(Some(Value::Array(
        sequence_list.into_iter().map(Value::String).collect(),
    )))
}

fn messages(payload: &Value) -> Result<Vec<Value>, AdapterError> {
    payload
        .get("messages")
        .and_then(Value::as_array)
        .filter(|messages| !messages.is_empty())
        .cloned()
        .ok_or(AdapterError::InvalidInput)
}

fn anthropic_tool_definition(value: &Value) -> Result<Value, AdapterError> {
    let tool = object(value.clone())?;
    if tool.get("type").and_then(Value::as_str) != Some("function") {
        return Err(AdapterError::UnsupportedFormat);
    }
    let function = object(
        tool.get("function")
            .cloned()
            .ok_or(AdapterError::InvalidInput)?,
    )?;
    let name = function
        .get("name")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .ok_or(AdapterError::InvalidInput)?;
    let input_schema = function
        .get("parameters")
        .cloned()
        .ok_or(AdapterError::InvalidInput)?;
    if !input_schema.is_object() {
        return Err(AdapterError::InvalidInput);
    }
    let mut result = json!({"name": name, "input_schema": input_schema});
    if let Some(description) = function.get("description") {
        result["description"] = description.clone();
    }
    Ok(result)
}

fn anthropic_text_blocks(value: &Value) -> Result<Vec<Value>, AdapterError> {
    match value {
        Value::String(text) => Ok((!text.is_empty())
            .then(|| json!({"type": "text", "text": text}))
            .into_iter()
            .collect()),
        Value::Array(item_list) => item_list
            .iter()
            .map(|item| {
                let item = object(item.clone())?;
                if item.get("type").and_then(Value::as_str) != Some("text") {
                    return Err(AdapterError::UnsupportedFormat);
                }
                let text = item
                    .get("text")
                    .and_then(Value::as_str)
                    .ok_or(AdapterError::InvalidInput)?;
                Ok(json!({"type": "text", "text": text}))
            })
            .collect(),
        _ => Err(AdapterError::UnsupportedFormat),
    }
}

fn inline_image(value: &Value) -> Result<(String, String), AdapterError> {
    let item = object(value.clone())?;
    if item.get("type").and_then(Value::as_str) != Some("image_url") {
        return Err(AdapterError::UnsupportedFormat);
    }
    let image_url = object(
        item.get("image_url")
            .cloned()
            .ok_or(AdapterError::InvalidInput)?,
    )?;
    let url = image_url
        .get("url")
        .and_then(Value::as_str)
        .filter(|url| !url.is_empty())
        .ok_or(AdapterError::InvalidInput)?;
    let (header, encoded) = url
        .strip_prefix("data:")
        .and_then(|data| data.split_once(','))
        .ok_or(AdapterError::UnsupportedFormat)?;
    let (mime_type, encoding) = header
        .split_once(';')
        .ok_or(AdapterError::UnsupportedFormat)?;
    if !mime_type.starts_with("image/") || encoding != "base64" {
        return Err(AdapterError::UnsupportedFormat);
    }
    let byte_array = STANDARD
        .decode(encoded)
        .map_err(|_| AdapterError::InvalidInput)?;
    if byte_array.is_empty() || byte_array.len() > MAX_INLINE_IMAGE_BYTES {
        return Err(AdapterError::InvalidInput);
    }
    Ok((mime_type.to_owned(), encoded.to_owned()))
}

fn anthropic_content_blocks(value: &Value) -> Result<Vec<Value>, AdapterError> {
    match value {
        Value::String(text) => Ok((!text.is_empty())
            .then(|| json!({"type": "text", "text": text}))
            .into_iter()
            .collect()),
        Value::Array(item_list) => item_list
            .iter()
            .map(|item| {
                let item_object = object(item.clone())?;
                match item_object.get("type").and_then(Value::as_str) {
                    Some("text") => {
                        let text = item_object
                            .get("text")
                            .and_then(Value::as_str)
                            .ok_or(AdapterError::InvalidInput)?;
                        Ok(json!({"type": "text", "text": text}))
                    }
                    Some("image_url") => {
                        let (media_type, data) = inline_image(item)?;
                        Ok(json!({
                            "type": "image",
                            "source": {"type": "base64", "media_type": media_type, "data": data}
                        }))
                    }
                    _ => Err(AdapterError::UnsupportedFormat),
                }
            })
            .collect(),
        _ => Err(AdapterError::UnsupportedFormat),
    }
}

fn anthropic_message(message: Value) -> Result<Value, AdapterError> {
    let source = object(message)?;
    let role = source
        .get("role")
        .and_then(Value::as_str)
        .ok_or(AdapterError::InvalidInput)?;
    match role {
        "user" | "assistant" => {
            let mut target = Map::new();
            target.insert("role".into(), json!(role));
            let content = source.get("content").cloned().unwrap_or_else(|| json!(""));
            let mut block_list = if content.is_null() {
                Vec::new()
            } else {
                anthropic_content_blocks(&content)?
            };
            if role == "assistant" {
                if let Some(tool_call_list) = source.get("tool_calls") {
                    let tool_call_list = tool_call_list
                        .as_array()
                        .ok_or(AdapterError::InvalidInput)?;
                    for tool_call in tool_call_list {
                        let tool_call = object(tool_call.clone())?;
                        if tool_call.get("type").and_then(Value::as_str) != Some("function") {
                            return Err(AdapterError::UnsupportedFormat);
                        }
                        let function = object(
                            tool_call
                                .get("function")
                                .cloned()
                                .ok_or(AdapterError::InvalidInput)?,
                        )?;
                        let id = tool_call
                            .get("id")
                            .and_then(Value::as_str)
                            .filter(|id| !id.is_empty())
                            .ok_or(AdapterError::InvalidInput)?;
                        let name = function
                            .get("name")
                            .and_then(Value::as_str)
                            .filter(|name| !name.is_empty())
                            .ok_or(AdapterError::InvalidInput)?;
                        let arguments = function
                            .get("arguments")
                            .and_then(Value::as_str)
                            .ok_or(AdapterError::InvalidInput)?;
                        let input: Value = serde_json::from_str(arguments)
                            .map_err(|_| AdapterError::InvalidInput)?;
                        if !input.is_object() {
                            return Err(AdapterError::InvalidInput);
                        }
                        block_list.push(json!({
                            "type": "tool_use",
                            "id": id,
                            "name": name,
                            "input": input
                        }));
                    }
                }
            }
            target.insert("content".into(), Value::Array(block_list));
            Ok(Value::Object(target))
        }
        "tool" => {
            let tool_call_id = source
                .get("tool_call_id")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
                .ok_or(AdapterError::InvalidInput)?;
            let content = source.get("content").cloned().unwrap_or_else(|| json!(""));
            Ok(json!({
                "role": "user",
                "content": [{"type": "tool_result", "tool_use_id": tool_call_id, "content": content}]
            }))
        }
        _ => Err(AdapterError::UnsupportedFormat),
    }
}

fn anthropic_tool_choice(value: &Value) -> Result<Value, AdapterError> {
    match value {
        Value::String(choice) => match choice.as_str() {
            "auto" => Ok(json!({"type": "auto"})),
            "required" => Ok(json!({"type": "any"})),
            "none" => Err(AdapterError::UnsupportedFormat),
            _ => Err(AdapterError::InvalidInput),
        },
        Value::Object(object) => {
            if object.get("type").and_then(Value::as_str) != Some("function") {
                return Err(AdapterError::UnsupportedFormat);
            }
            let function = object
                .get("function")
                .and_then(Value::as_object)
                .ok_or(AdapterError::InvalidInput)?;
            let name = function
                .get("name")
                .and_then(Value::as_str)
                .filter(|name| !name.is_empty())
                .ok_or(AdapterError::InvalidInput)?;
            Ok(json!({"type": "tool", "name": name}))
        }
        _ => Err(AdapterError::InvalidInput),
    }
}

fn anthropic_request(payload: &Value) -> Result<Value, AdapterError> {
    let source = object(payload.clone())?;
    reject_unsupported_options(
        &source,
        &[
            "n",
            "presence_penalty",
            "frequency_penalty",
            "logprobs",
            "top_logprobs",
            "response_format",
            "reasoning_effort",
            "seed",
            "user",
        ],
    )?;
    let message_list = messages(payload)?;
    let mut target = Map::new();
    target.insert("model".into(), json!(model(payload)?));
    let mut system_text_list = Vec::new();
    let mut non_system_list = Vec::new();
    for message in message_list {
        let message_object = object(message.clone())?;
        let role = message_object
            .get("role")
            .and_then(Value::as_str)
            .ok_or(AdapterError::InvalidInput)?;
        if role == "system" {
            let content = message_object
                .get("content")
                .cloned()
                .ok_or(AdapterError::InvalidInput)?;
            system_text_list.extend(
                anthropic_text_blocks(&content)?
                    .into_iter()
                    .filter_map(|item| item.get("text").and_then(Value::as_str).map(str::to_owned)),
            );
        } else {
            non_system_list.push(anthropic_message(message)?);
        }
    }
    if non_system_list.is_empty() {
        return Err(AdapterError::InvalidInput);
    }
    target.insert("messages".into(), Value::Array(non_system_list));
    if !system_text_list.is_empty() {
        target.insert("system".into(), json!(system_text_list.join("\n")));
    }
    let max_tokens = max_output_tokens(&source)?.ok_or(AdapterError::InvalidInput)?;
    target.insert("max_tokens".into(), max_tokens);
    for key in ["stream", "temperature", "top_p"] {
        copy_if_present(&source, &mut target, key);
    }
    if let Some(stop_sequences) = stop_sequences(&source)? {
        target.insert("stop_sequences".into(), stop_sequences);
    }
    if let Some(tools) = source.get("tools") {
        let tools = tools.as_array().ok_or(AdapterError::InvalidInput)?;
        target.insert(
            "tools".into(),
            Value::Array(
                tools
                    .iter()
                    .map(anthropic_tool_definition)
                    .collect::<Result<Vec<_>, _>>()?,
            ),
        );
    }
    if let Some(tool_choice) = source.get("tool_choice") {
        target.insert("tool_choice".into(), anthropic_tool_choice(tool_choice)?);
    }
    Ok(Value::Object(target))
}

fn responses_tool_definition(value: &Value) -> Result<Value, AdapterError> {
    let tool = object(value.clone())?;
    if tool.get("type").and_then(Value::as_str) != Some("function") {
        return Err(AdapterError::UnsupportedFormat);
    }
    let function = object(
        tool.get("function")
            .cloned()
            .ok_or(AdapterError::InvalidInput)?,
    )?;
    let name = function
        .get("name")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .ok_or(AdapterError::InvalidInput)?;
    let parameters = function
        .get("parameters")
        .cloned()
        .ok_or(AdapterError::InvalidInput)?;
    if !parameters.is_object() {
        return Err(AdapterError::InvalidInput);
    }
    let mut result = json!({"type": "function", "name": name, "parameters": parameters});
    if let Some(description) = function.get("description") {
        result["description"] = description.clone();
    }
    if let Some(strict) = function.get("strict") {
        result["strict"] = strict.clone();
    }
    Ok(result)
}

fn responses_message_content(content: &Value, role: &str) -> Result<Value, AdapterError> {
    if content.is_string() {
        return Ok(content.clone());
    }
    let content_list = content.as_array().ok_or(AdapterError::InvalidInput)?;
    if content_list.is_empty() {
        return Err(AdapterError::InvalidInput);
    }
    let mut input_list = Vec::new();
    for part in content_list {
        let part = part.as_object().ok_or(AdapterError::InvalidInput)?;
        match part.get("type").and_then(Value::as_str) {
            Some("text") => {
                if part
                    .keys()
                    .any(|key| !matches!(key.as_str(), "type" | "text"))
                {
                    return Err(AdapterError::UnsupportedFormat);
                }
                let text = part
                    .get("text")
                    .and_then(Value::as_str)
                    .ok_or(AdapterError::InvalidInput)?;
                input_list.push(json!({"type":"input_text", "text":text}));
            }
            Some("image_url") if role == "user" => {
                if part
                    .keys()
                    .any(|key| !matches!(key.as_str(), "type" | "image_url"))
                {
                    return Err(AdapterError::UnsupportedFormat);
                }
                let image = part
                    .get("image_url")
                    .and_then(Value::as_object)
                    .ok_or(AdapterError::InvalidInput)?;
                if image
                    .keys()
                    .any(|key| !matches!(key.as_str(), "url" | "detail"))
                {
                    return Err(AdapterError::UnsupportedFormat);
                }
                let image_url = image
                    .get("url")
                    .and_then(Value::as_str)
                    .ok_or(AdapterError::InvalidInput)?;
                if image_url.starts_with("data:") {
                    inline_image(&Value::Object(part.clone()))?;
                } else {
                    let url =
                        reqwest::Url::parse(image_url).map_err(|_| AdapterError::InvalidInput)?;
                    if url.scheme() != "https"
                        || url.host_str().is_none()
                        || !url.username().is_empty()
                        || url.password().is_some()
                    {
                        return Err(AdapterError::UnsupportedFormat);
                    }
                }
                let detail = image
                    .get("detail")
                    .map(Value::as_str)
                    .unwrap_or(Some("auto"))
                    .ok_or(AdapterError::InvalidInput)?;
                if !matches!(detail, "auto" | "low" | "high") {
                    return Err(AdapterError::UnsupportedFormat);
                }
                // 只转换引用，不由 Agent Dock 下载远程图片。
                input_list
                    .push(json!({"type":"input_image", "image_url":image_url, "detail":detail}));
            }
            _ => return Err(AdapterError::UnsupportedFormat),
        }
    }
    Ok(Value::Array(input_list))
}

fn responses_input(message_list: &[Value]) -> Result<Vec<Value>, AdapterError> {
    let mut input_list = Vec::new();
    for message in message_list {
        let message_object = object(message.clone())?;
        let role = message_object
            .get("role")
            .and_then(Value::as_str)
            .ok_or(AdapterError::InvalidInput)?;
        if message_object.iter().any(|(key, value)| {
            !value.is_null()
                && !matches!(key.as_str(), "role" | "content")
                && !(role == "assistant" && key == "tool_calls")
                && !(role == "tool" && key == "tool_call_id")
        }) {
            return Err(AdapterError::UnsupportedFormat);
        }
        match role {
            "tool" => {
                let call_id = message_object
                    .get("tool_call_id")
                    .and_then(Value::as_str)
                    .filter(|id| !id.is_empty())
                    .ok_or(AdapterError::InvalidInput)?;
                let output = message_object
                    .get("content")
                    .cloned()
                    .ok_or(AdapterError::InvalidInput)?;
                let output = match output {
                    Value::String(_) => output,
                    Value::Array(_) => {
                        return Err(AdapterError::UnsupportedFormat);
                    }
                    _ => return Err(AdapterError::InvalidInput),
                };
                input_list.push(json!({
                    "type": "function_call_output",
                    "call_id": call_id,
                    "output": output
                }));
            }
            "assistant" => {
                let tool_call_list = message_object.get("tool_calls").filter(|value| !value.is_null());
                let content = message_object.get("content").filter(|value| !value.is_null());
                if let Some(content) = content {
                    input_list.push(json!({"role":role,"content":responses_message_content(content,role)?}));
                } else if tool_call_list.is_none_or(|value| value.as_array().is_some_and(Vec::is_empty)) {
                    return Err(AdapterError::InvalidInput);
                }
                if let Some(tool_call_list) = tool_call_list {
                    for tool_call in tool_call_list
                        .as_array()
                        .ok_or(AdapterError::InvalidInput)?
                    {
                        let tool_call = object(tool_call.clone())?;
                        if tool_call.get("type").and_then(Value::as_str) != Some("function") {
                            return Err(AdapterError::UnsupportedFormat);
                        }
                        let call_id = tool_call
                            .get("id")
                            .and_then(Value::as_str)
                            .filter(|id| !id.is_empty())
                            .ok_or(AdapterError::InvalidInput)?;
                        let function = object(
                            tool_call
                                .get("function")
                                .cloned()
                                .ok_or(AdapterError::InvalidInput)?,
                        )?;
                        let name = function
                            .get("name")
                            .and_then(Value::as_str)
                            .filter(|name| !name.is_empty())
                            .ok_or(AdapterError::InvalidInput)?;
                        let arguments = function
                            .get("arguments")
                            .and_then(Value::as_str)
                            .filter(|arguments| !arguments.is_empty())
                            .ok_or(AdapterError::InvalidInput)?;
                        let arguments_value: Value = serde_json::from_str(arguments)
                            .map_err(|_| AdapterError::InvalidInput)?;
                        if !arguments_value.is_object() {
                            return Err(AdapterError::InvalidInput);
                        }
                        input_list.push(json!({
                            "type": "function_call",
                            "call_id": call_id,
                            "name": name,
                            "arguments": arguments
                        }));
                    }
                }
            }
            "system" | "developer" | "user" => input_list.push(json!({
                "role":role,
                "content":responses_message_content(message_object.get("content").ok_or(AdapterError::InvalidInput)?,role)?
            })),
            _ => return Err(AdapterError::UnsupportedFormat),
        }
    }
    if input_list.is_empty() {
        return Err(AdapterError::InvalidInput);
    }
    Ok(input_list)
}

fn responses_tool_choice(value: &Value) -> Result<Value, AdapterError> {
    match value {
        Value::String(choice) if matches!(choice.as_str(), "auto" | "required" | "none") => {
            Ok(value.clone())
        }
        Value::Object(object) => {
            if object.get("type").and_then(Value::as_str) != Some("function") {
                return Err(AdapterError::UnsupportedFormat);
            }
            let name = object
                .get("function")
                .and_then(Value::as_object)
                .and_then(|function| function.get("name"))
                .and_then(Value::as_str)
                .filter(|name| !name.is_empty())
                .ok_or(AdapterError::InvalidInput)?;
            Ok(json!({"type": "function", "name": name}))
        }
        _ => Err(AdapterError::InvalidInput),
    }
}

fn responses_text_format(value: &Value) -> Result<Value, AdapterError> {
    let format = value.as_object().ok_or(AdapterError::InvalidInput)?;
    match format.get("type").and_then(Value::as_str) {
        Some("text" | "json_object") if format.len() == 1 => Ok(value.clone()),
        Some("json_schema") => {
            if format
                .keys()
                .any(|key| !matches!(key.as_str(), "type" | "json_schema"))
            {
                return Err(AdapterError::UnsupportedFormat);
            }
            let schema = format
                .get("json_schema")
                .and_then(Value::as_object)
                .ok_or(AdapterError::InvalidInput)?;
            if schema
                .keys()
                .any(|key| !matches!(key.as_str(), "name" | "description" | "schema" | "strict"))
            {
                return Err(AdapterError::UnsupportedFormat);
            }
            let name = schema
                .get("name")
                .and_then(Value::as_str)
                .ok_or(AdapterError::InvalidInput)?;
            if name.is_empty()
                || name.len() > 64
                || !name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
                || !schema.get("schema").is_some_and(Value::is_object)
                || schema
                    .get("description")
                    .is_some_and(|value| !value.is_string())
                || schema
                    .get("strict")
                    .is_some_and(|value| !value.is_boolean() && !value.is_null())
            {
                return Err(AdapterError::InvalidInput);
            }
            let mut target = schema.clone();
            target.insert("type".into(), json!("json_schema"));
            Ok(Value::Object(target))
        }
        _ => Err(AdapterError::UnsupportedFormat),
    }
}

fn responses_request(payload: &Value) -> Result<Value, AdapterError> {
    let source = object(payload.clone())?;
    reject_unsupported_options(
        &source,
        &[
            "n",
            "stop",
            "presence_penalty",
            "frequency_penalty",
            "logprobs",
            "top_logprobs",
            "reasoning_effort",
            "seed",
            "user",
        ],
    )?;
    let mut target = Map::new();
    target.insert("model".into(), json!(model(payload)?));
    target.insert(
        "input".into(),
        Value::Array(responses_input(&messages(payload)?)?),
    );
    if let Some(max_tokens) = max_output_tokens(&source)? {
        target.insert("max_output_tokens".into(), max_tokens);
    }
    for key in ["stream", "temperature", "top_p", "parallel_tool_calls"] {
        copy_if_present(&source, &mut target, key);
    }
    if let Some(tools) = source.get("tools") {
        let tools = tools.as_array().ok_or(AdapterError::InvalidInput)?;
        target.insert(
            "tools".into(),
            Value::Array(
                tools
                    .iter()
                    .map(responses_tool_definition)
                    .collect::<Result<Vec<_>, _>>()?,
            ),
        );
    }
    if let Some(tool_choice) = source.get("tool_choice") {
        target.insert("tool_choice".into(), responses_tool_choice(tool_choice)?);
    }
    if let Some(format) = source
        .get("response_format")
        .filter(|value| !value.is_null())
    {
        target.insert(
            "text".into(),
            json!({"format":responses_text_format(format)?}),
        );
    }
    Ok(Value::Object(target))
}

fn gemini_content(message: &Value) -> Result<Value, AdapterError> {
    let message_object = object(message.clone())?;
    let role = message_object
        .get("role")
        .and_then(Value::as_str)
        .ok_or(AdapterError::InvalidInput)?;
    let role = match role {
        "assistant" => "model",
        "user" => "user",
        _ => return Err(AdapterError::UnsupportedFormat),
    };
    let content = message_object
        .get("content")
        .cloned()
        .ok_or(AdapterError::InvalidInput)?;
    let mut parts = Vec::new();
    match content {
        Value::String(text) => parts.push(json!({"text": text})),
        Value::Array(content_list) => {
            for item in content_list {
                let item_object = object(item.clone())?;
                match item_object.get("type").and_then(Value::as_str) {
                    Some("text") => {
                        let text = item_object
                            .get("text")
                            .and_then(Value::as_str)
                            .ok_or(AdapterError::InvalidInput)?;
                        parts.push(json!({"text": text}));
                    }
                    Some("image_url") => {
                        let (mime_type, data) = inline_image(&item)?;
                        parts.push(json!({"inlineData": {"mimeType": mime_type, "data": data}}));
                    }
                    _ => return Err(AdapterError::UnsupportedFormat),
                }
            }
        }
        Value::Null if role == "model" => {}
        _ => return Err(AdapterError::UnsupportedFormat),
    }
    if role == "model" {
        if let Some(tool_call_list) = message_object.get("tool_calls") {
            for tool_call in tool_call_list
                .as_array()
                .ok_or(AdapterError::InvalidInput)?
            {
                let tool_call = object(tool_call.clone())?;
                if tool_call.get("type").and_then(Value::as_str) != Some("function") {
                    return Err(AdapterError::UnsupportedFormat);
                }
                let function = object(
                    tool_call
                        .get("function")
                        .cloned()
                        .ok_or(AdapterError::InvalidInput)?,
                )?;
                let name = function
                    .get("name")
                    .and_then(Value::as_str)
                    .filter(|name| !name.is_empty())
                    .ok_or(AdapterError::InvalidInput)?;
                let arguments = function
                    .get("arguments")
                    .and_then(Value::as_str)
                    .ok_or(AdapterError::InvalidInput)?;
                let args: Value =
                    serde_json::from_str(arguments).map_err(|_| AdapterError::InvalidInput)?;
                if !args.is_object() {
                    return Err(AdapterError::InvalidInput);
                }
                parts.push(json!({"functionCall": {"name": name, "args": args}}));
            }
        }
    }
    Ok(json!({"role": role, "parts": parts}))
}

fn gemini_tool_definition(value: &Value) -> Result<Value, AdapterError> {
    let tool = object(value.clone())?;
    if tool.get("type").and_then(Value::as_str) != Some("function") {
        return Err(AdapterError::UnsupportedFormat);
    }
    let function = object(
        tool.get("function")
            .cloned()
            .ok_or(AdapterError::InvalidInput)?,
    )?;
    let name = function
        .get("name")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .ok_or(AdapterError::InvalidInput)?;
    let parameters = function
        .get("parameters")
        .cloned()
        .ok_or(AdapterError::InvalidInput)?;
    if !parameters.is_object() {
        return Err(AdapterError::InvalidInput);
    }
    let mut declaration = json!({"name": name, "parameters": parameters});
    if let Some(description) = function.get("description") {
        declaration["description"] = description.clone();
    }
    Ok(json!({"functionDeclarations": [declaration]}))
}

fn gemini_tool_choice(value: &Value) -> Result<Value, AdapterError> {
    let mode = match value {
        Value::String(choice) => match choice.as_str() {
            "auto" => "AUTO",
            "required" => "ANY",
            "none" => "NONE",
            _ => return Err(AdapterError::InvalidInput),
        },
        Value::Object(object) => {
            if object.get("type").and_then(Value::as_str) != Some("function") {
                return Err(AdapterError::UnsupportedFormat);
            }
            "ANY"
        }
        _ => return Err(AdapterError::InvalidInput),
    };
    let mut config = json!({"mode": mode});
    if let Value::Object(object) = value {
        let name = object
            .get("function")
            .and_then(Value::as_object)
            .and_then(|function| function.get("name"))
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty())
            .ok_or(AdapterError::InvalidInput)?;
        config["allowedFunctionNames"] = json!([name]);
    }
    Ok(json!({"functionCallingConfig": config}))
}

fn gemini_tool_response_name(
    message_list: &[Value],
    message_index: usize,
    call_id: &str,
) -> Option<String> {
    message_list[..message_index]
        .iter()
        .rev()
        .find_map(|message| {
            let tool_calls = message.get("tool_calls")?.as_array()?;
            tool_calls.iter().find_map(|tool_call| {
                (tool_call.get("id").and_then(Value::as_str) == Some(call_id))
                    .then(|| {
                        tool_call
                            .get("function")
                            .and_then(Value::as_object)
                            .and_then(|function| function.get("name"))
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                    })
                    .flatten()
            })
        })
}

fn gemini_request(payload: &Value) -> Result<Value, AdapterError> {
    let source = object(payload.clone())?;
    // 只投影已声明的输入；黑名单会把新增参数静默丢弃。
    if source.keys().any(|key| {
        !matches!(
            key.as_str(),
            "model"
                | "messages"
                | "max_tokens"
                | "max_completion_tokens"
                | "stream"
                | "stream_options"
                | "temperature"
                | "top_p"
                | "stop"
                | "stop_sequences"
                | "tools"
                | "tool_choice"
        )
    }) {
        return Err(AdapterError::UnsupportedFormat);
    }
    for (key, upper_bound) in [("temperature", 2.0), ("top_p", 1.0)] {
        if source.get(key).is_some_and(|value| {
            value
                .as_f64()
                .is_none_or(|number| !number.is_finite() || !(0.0..=upper_bound).contains(&number))
        }) {
            return Err(AdapterError::InvalidInput);
        }
    }
    if source
        .get("stream")
        .is_some_and(|value| !value.is_boolean())
    {
        return Err(AdapterError::InvalidInput);
    }
    let message_list = messages(payload)?;
    let mut contents = Vec::new();
    let mut system_parts = Vec::new();
    for (message_index, message) in message_list.iter().enumerate() {
        let message_object = object(message.clone())?;
        if message_object.get("role").and_then(Value::as_str) == Some("system") {
            let content = message_object
                .get("content")
                .and_then(Value::as_str)
                .ok_or(AdapterError::UnsupportedFormat)?;
            system_parts.push(json!({"text": content}));
        } else if message_object.get("role").and_then(Value::as_str) == Some("tool") {
            let call_id = message_object
                .get("tool_call_id")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
                .ok_or(AdapterError::InvalidInput)?;
            let name = gemini_tool_response_name(&message_list, message_index, call_id)
                .ok_or(AdapterError::InvalidInput)?;
            let response = message_object
                .get("content")
                .cloned()
                .unwrap_or_else(|| json!(""));
            let response = match response {
                Value::Object(_) => response,
                Value::String(text) => serde_json::from_str::<Value>(&text)
                    .ok()
                    .filter(Value::is_object)
                    .unwrap_or_else(|| json!({"content": text})),
                other => json!({"content": other}),
            };
            contents.push(json!({"role": "user", "parts": [{"functionResponse": {"name": name, "response": response}}]}));
        } else {
            contents.push(gemini_content(message)?);
        }
    }
    if contents.is_empty() {
        return Err(AdapterError::InvalidInput);
    }
    let mut target = Map::new();
    target.insert("contents".into(), Value::Array(contents));
    if !system_parts.is_empty() {
        target.insert("systemInstruction".into(), json!({"parts": system_parts}));
    }
    let mut generation = Map::new();
    copy_if_present(&source, &mut generation, "temperature");
    if let Some(top_p) = source.get("top_p") {
        generation.insert("topP".into(), top_p.clone());
    }
    if let Some(value) = max_output_tokens(&source)? {
        generation.insert("maxOutputTokens".into(), value.clone());
    }
    if let Some(stop_sequences) = stop_sequences(&source)? {
        generation.insert("stopSequences".into(), stop_sequences);
    }
    if !generation.is_empty() {
        target.insert("generationConfig".into(), Value::Object(generation));
    }
    if let Some(tools) = source.get("tools") {
        let tools = tools.as_array().ok_or(AdapterError::InvalidInput)?;
        target.insert(
            "tools".into(),
            Value::Array(
                tools
                    .iter()
                    .map(gemini_tool_definition)
                    .collect::<Result<Vec<_>, _>>()?,
            ),
        );
    }
    if let Some(tool_choice) = source.get("tool_choice") {
        target.insert("toolConfig".into(), gemini_tool_choice(tool_choice)?);
    }
    Ok(Value::Object(target))
}

pub fn encode_request(protocol: &Protocol, payload: &Value) -> Result<Value, AdapterError> {
    super::openai_chat::validate_stream_options(payload).map_err(|code| {
        if code == "unsupported_format" {
            AdapterError::UnsupportedFormat
        } else {
            AdapterError::InvalidInput
        }
    })?;
    if *protocol != Protocol::OpenaiChat
        && payload
            .get("stream_options")
            .and_then(Value::as_object)
            .is_some_and(|options| options.contains_key("include_obfuscation"))
    {
        return Err(AdapterError::UnsupportedFormat);
    }
    match protocol {
        Protocol::OpenaiChat => {
            object(payload.clone())?;
            Ok(payload.clone())
        }
        Protocol::AnthropicMessages => anthropic_request(payload),
        Protocol::OpenaiResponses => responses_request(payload),
        Protocol::GeminiNative => gemini_request(payload),
    }
}

fn chat_response_with_message(
    id: String,
    model: String,
    message: Value,
    finish_reason: &str,
    usage: Option<Value>,
) -> Value {
    let mut result = json!({
        "id": id,
        "object": "chat.completion",
        "model": model,
        "choices": [{"index": 0, "message": message, "finish_reason": finish_reason}]
    });
    if let Some(usage) = usage {
        result["usage"] = usage;
    }
    result
}

fn anthropic_response(value: &Value, requested_model: &str) -> Result<Value, AdapterError> {
    let object_value = object(value.clone())?;
    let content = object_value
        .get("content")
        .and_then(Value::as_array)
        .ok_or(AdapterError::InvalidInput)?;
    let mut text = String::new();
    let mut reasoning = String::new();
    let mut tool_call_list = Vec::new();
    for item in content {
        match item.get("type").and_then(Value::as_str) {
            Some("text") => text.push_str(
                item.get("text")
                    .and_then(Value::as_str)
                    .ok_or(AdapterError::InvalidInput)?,
            ),
            Some("thinking") => reasoning.push_str(
                item.get("thinking")
                    .and_then(Value::as_str)
                    .ok_or(AdapterError::InvalidInput)?,
            ),
            Some("tool_use") => {
                let id = item
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|id| !id.is_empty())
                    .ok_or(AdapterError::InvalidInput)?;
                let name = item
                    .get("name")
                    .and_then(Value::as_str)
                    .filter(|name| !name.is_empty())
                    .ok_or(AdapterError::InvalidInput)?;
                let input = item.get("input").ok_or(AdapterError::InvalidInput)?;
                if !input.is_object() {
                    return Err(AdapterError::InvalidInput);
                }
                tool_call_list.push(json!({
                    "id": id,
                    "type": "function",
                    "function": {
                        "name": name,
                        "arguments": serde_json::to_string(input).map_err(|_| AdapterError::InvalidInput)?
                    }
                }));
            }
            _ => return Err(AdapterError::UnsupportedFormat),
        }
    }
    let stop = object_value
        .get("stop_reason")
        .and_then(Value::as_str)
        .ok_or(AdapterError::InvalidInput)?;
    let usage = object_value.get("usage").map(|usage| {
        json!({
            "prompt_tokens": usage.get("input_tokens").and_then(Value::as_u64),
            "completion_tokens": usage.get("output_tokens").and_then(Value::as_u64),
            "total_tokens": usage.get("input_tokens").and_then(Value::as_u64).zip(usage.get("output_tokens").and_then(Value::as_u64)).and_then(|(input, output)| input.checked_add(output)),
        })
    });
    let finish_reason = match stop {
        "max_tokens" => "length",
        "end_turn" | "stop_sequence" | "stop" if tool_call_list.is_empty() => "stop",
        "end_turn" | "stop_sequence" | "stop" | "tool_use" => "tool_calls",
        _ => stop,
    };
    let mut message = json!({"role": "assistant", "content": (!text.is_empty()).then_some(text)});
    if !tool_call_list.is_empty() {
        message["tool_calls"] = Value::Array(tool_call_list);
    }
    if !reasoning.is_empty() {
        message["reasoning_content"] = json!(reasoning);
    }
    Ok(chat_response_with_message(
        object_value
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("anthropic-response")
            .to_owned(),
        object_value
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or(requested_model)
            .to_owned(),
        message,
        finish_reason,
        usage,
    ))
}

fn responses_finish_reason(
    value: &Value,
    has_tool_call: bool,
) -> Result<&'static str, AdapterError> {
    if value
        .get("status")
        .is_some_and(|status| !status.is_string())
    {
        return Err(AdapterError::InvalidInput);
    }
    match value.get("status").and_then(Value::as_str) {
        None | Some("completed") if value.get("error").is_none_or(Value::is_null) => {
            Ok(if has_tool_call { "tool_calls" } else { "stop" })
        }
        Some("incomplete") if value.get("error").is_none_or(Value::is_null) => {
            match value
                .get("incomplete_details")
                .and_then(|details| details.get("reason"))
                .and_then(Value::as_str)
            {
                Some("max_output_tokens") => Ok("length"),
                Some("content_filter") => Ok("content_filter"),
                _ => Err(AdapterError::UnsupportedFormat),
            }
        }
        _ => Err(AdapterError::InvalidInput),
    }
}

fn responses_response(value: &Value, requested_model: &str) -> Result<Value, AdapterError> {
    let object_value = object(value.clone())?;
    let output = object_value
        .get("output")
        .and_then(Value::as_array)
        .ok_or(AdapterError::InvalidInput)?;
    let mut text = String::new();
    let mut refusal = String::new();
    for item in output.iter().filter(|item| {
        item.get("type")
            .and_then(Value::as_str)
            .is_none_or(|kind| kind == "message")
    }) {
        if item
            .get("role")
            .is_some_and(|role| role.as_str() != Some("assistant"))
        {
            return Err(AdapterError::UnsupportedFormat);
        }
        for part in item
            .get("content")
            .and_then(Value::as_array)
            .ok_or(AdapterError::InvalidInput)?
        {
            match part.get("type").and_then(Value::as_str) {
                Some("output_text") => text.push_str(
                    part.get("text")
                        .and_then(Value::as_str)
                        .ok_or(AdapterError::InvalidInput)?,
                ),
                Some("refusal") => refusal.push_str(
                    part.get("refusal")
                        .and_then(Value::as_str)
                        .ok_or(AdapterError::InvalidInput)?,
                ),
                _ => return Err(AdapterError::UnsupportedFormat),
            }
        }
    }
    let reasoning = output
        .iter()
        .filter(|item| item.get("type").and_then(Value::as_str) == Some("reasoning"))
        .filter_map(|item| item.get("summary").and_then(Value::as_array))
        .flat_map(|items| items.iter())
        .filter_map(|item| item.get("text").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("");
    let mut tool_call_list = Vec::new();
    for item in output {
        if item.get("type").and_then(Value::as_str) != Some("function_call") {
            if item.get("type").and_then(Value::as_str) == Some("reasoning") {
                continue;
            }
            if item
                .get("type")
                .and_then(Value::as_str)
                .is_some_and(|kind| kind != "message")
            {
                return Err(AdapterError::UnsupportedFormat);
            }
            continue;
        }
        let call_id = item
            .get("call_id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .ok_or(AdapterError::InvalidInput)?;
        let name = item
            .get("name")
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty())
            .ok_or(AdapterError::InvalidInput)?;
        let arguments = item
            .get("arguments")
            .and_then(Value::as_str)
            .ok_or(AdapterError::InvalidInput)?;
        let arguments_value: Value =
            serde_json::from_str(arguments).map_err(|_| AdapterError::InvalidInput)?;
        if !arguments_value.is_object() {
            return Err(AdapterError::InvalidInput);
        }
        tool_call_list.push(json!({
            "id": call_id,
            "type": "function",
            "function": {"name": name, "arguments": arguments}
        }));
    }
    let usage = super::openai_responses::chat_usage(object_value.get("usage"))
        .map_err(|_| AdapterError::InvalidInput)?;
    let finish_reason = responses_finish_reason(value, !tool_call_list.is_empty())?;
    let mut message = json!({
        "role": "assistant",
        "content": (!text.is_empty()).then_some(text)
    });
    if !tool_call_list.is_empty() {
        message["tool_calls"] = Value::Array(tool_call_list);
    }
    if !reasoning.is_empty() {
        message["reasoning_content"] = json!(reasoning);
    }
    if !refusal.is_empty() {
        message["refusal"] = json!(refusal);
    }
    Ok(chat_response_with_message(
        object_value
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("responses-response")
            .to_owned(),
        object_value
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or(requested_model)
            .to_owned(),
        message,
        finish_reason,
        usage,
    ))
}

fn gemini_response(value: &Value, requested_model: &str) -> Result<Value, AdapterError> {
    let object_value = object(value.clone())?;
    if object_value
        .get("candidates")
        .and_then(Value::as_array)
        .is_some_and(|candidate_list| candidate_list.len() > 1)
    {
        return Err(AdapterError::UnsupportedFormat);
    }
    let candidate = object_value
        .get("candidates")
        .and_then(Value::as_array)
        .and_then(|candidates| candidates.first())
        .ok_or(AdapterError::InvalidInput)?;
    let part_list = candidate
        .get("content")
        .and_then(|content| content.get("parts"))
        .and_then(Value::as_array)
        .ok_or(AdapterError::InvalidInput)?;
    let mut text = String::new();
    let mut reasoning = String::new();
    let mut tool_call_list = Vec::new();
    for (index, part) in part_list.iter().enumerate() {
        if let Some(part_text) = part.get("text").and_then(Value::as_str) {
            if part.get("thought").and_then(Value::as_bool) == Some(true) {
                reasoning.push_str(part_text);
            } else {
                text.push_str(part_text);
            }
            continue;
        }
        let function_call = part
            .get("functionCall")
            .and_then(Value::as_object)
            .ok_or(AdapterError::UnsupportedFormat)?;
        let name = function_call
            .get("name")
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty())
            .ok_or(AdapterError::InvalidInput)?;
        let args = function_call
            .get("args")
            .ok_or(AdapterError::InvalidInput)?;
        if !args.is_object() {
            return Err(AdapterError::InvalidInput);
        }
        tool_call_list.push(json!({
            "id": format!("gemini-call-{index}"),
            "type": "function",
            "function": {"name": name, "arguments": serde_json::to_string(args).map_err(|_| AdapterError::InvalidInput)?}
        }));
    }
    let usage = object_value.get("usageMetadata").map(|usage| {
        json!({
            "prompt_tokens":usage.get("promptTokenCount").and_then(Value::as_u64),
            "completion_tokens":usage.get("candidatesTokenCount").and_then(Value::as_u64),
            "total_tokens":usage.get("totalTokenCount").and_then(Value::as_u64)
        })
    });
    let finish = candidate
        .get("finishReason")
        .and_then(Value::as_str)
        .ok_or(AdapterError::InvalidInput)?;
    let finish = match finish {
        "STOP" if tool_call_list.is_empty() => "stop",
        "STOP" => "tool_calls",
        "MAX_TOKENS" => "length",
        _ => finish,
    };
    let mut message = json!({
        "role": "assistant",
        "content": (!text.is_empty()).then_some(text)
    });
    if !tool_call_list.is_empty() {
        message["tool_calls"] = Value::Array(tool_call_list);
    }
    if !reasoning.is_empty() {
        message["reasoning_content"] = json!(reasoning);
    }
    Ok(chat_response_with_message(
        object_value
            .get("responseId")
            .and_then(Value::as_str)
            .unwrap_or("gemini-response")
            .to_owned(),
        object_value
            .get("modelVersion")
            .and_then(Value::as_str)
            .unwrap_or(requested_model)
            .to_owned(),
        message,
        finish,
        usage,
    ))
}

pub fn decode_response(
    protocol: &Protocol,
    value: &Value,
    requested_model: &str,
) -> Result<Value, AdapterError> {
    match protocol {
        Protocol::OpenaiChat => Ok(value.clone()),
        Protocol::AnthropicMessages => anthropic_response(value, requested_model),
        Protocol::OpenaiResponses => responses_response(value, requested_model),
        Protocol::GeminiNative => gemini_response(value, requested_model),
    }
}

pub fn upstream_path_for_stream(protocol: &Protocol, model: &str, is_stream: bool) -> String {
    match protocol {
        Protocol::AnthropicMessages => "/v1/messages".to_owned(),
        Protocol::OpenaiChat => "/v1/chat/completions".to_owned(),
        Protocol::OpenaiResponses => "/v1/responses".to_owned(),
        Protocol::GeminiNative => format!(
            "/v1beta/models/{model}:{}{}",
            if is_stream {
                "streamGenerateContent"
            } else {
                "generateContent"
            },
            if is_stream { "?alt=sse" } else { "" }
        ),
    }
}

const MAX_STREAM_EVENT_BYTES: usize = 1024 * 1024;

/// Messages 的普通输入不含缓存；只有三个类别齐备时才能声明 Chat 总输入。
pub(crate) fn messages_chat_usage(usage: &UsageSnapshot) -> Result<Value, &'static str> {
    if *usage == UsageSnapshot::default() {
        return Ok(Value::Null);
    }
    let add = |left: u64, right: u64| {
        left.checked_add(right)
            .filter(|total| *total <= i64::MAX as u64)
            .ok_or("parse_failed")
    };
    let prompt = usage
        .input_tokens
        .zip(usage.cache_read_tokens)
        .zip(usage.cache_write_tokens)
        .map(|((input, read), write)| add(input, read).and_then(|total| add(total, write)))
        .transpose()?;
    let total = prompt
        .zip(usage.output_tokens)
        .map(|(input, output)| add(input, output))
        .transpose()?;
    Ok(json!({
        "prompt_tokens":prompt,
        "completion_tokens":usage.output_tokens,
        "total_tokens":total,
        "prompt_tokens_details":{"cached_tokens":usage.cache_read_tokens,"cache_write_tokens":usage.cache_write_tokens}
    }))
}

#[derive(Debug, Clone)]
pub struct ProtocolStreamAdapter {
    protocol: Protocol,
    line_buffer: Vec<u8>,
    event_data: Vec<u8>,
    event_name: Option<String>,
    after_cr: bool,
    response_id: String,
    response_model: String,
    role_emitted: bool,
    finish_emitted: bool,
    ended: bool,
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    total_tokens: Option<u64>,
    projected_usage: Option<Value>,
    active_tool_call_index: Option<usize>,
    anthropic_tool_call_index_set: HashSet<usize>,
    responses_tool_call_index_set: HashSet<usize>,
    has_tool_call: bool,
    next_gemini_tool_call_index: usize,
    gemini_tool_call_key_set: HashSet<String>,
}

impl ProtocolStreamAdapter {
    pub fn new(protocol: Protocol, requested_model: String) -> Self {
        let response_id = format!("agent-dock-{protocol:?}");
        Self {
            protocol,
            response_model: requested_model.clone(),
            line_buffer: Vec::new(),
            event_data: Vec::new(),
            event_name: None,
            after_cr: false,
            response_id,
            role_emitted: false,
            finish_emitted: false,
            ended: false,
            input_tokens: None,
            output_tokens: None,
            total_tokens: None,
            projected_usage: None,
            active_tool_call_index: None,
            anthropic_tool_call_index_set: HashSet::new(),
            responses_tool_call_index_set: HashSet::new(),
            has_tool_call: false,
            next_gemini_tool_call_index: 0,
            gemini_tool_call_key_set: HashSet::new(),
        }
    }

    pub(crate) fn set_messages_usage(&mut self, usage: &UsageSnapshot) -> Result<(), &'static str> {
        let projection = messages_chat_usage(usage)?;
        // 全部类别均缺失时沿用无用量帧的合同，不能新增全空占位事件。
        self.projected_usage = (!projection.is_null()).then_some(projection);
        Ok(())
    }

    pub fn feed(&mut self, bytes: &[u8]) -> Result<Vec<Vec<u8>>, &'static str> {
        let mut output_list = Vec::new();
        for &byte in bytes {
            if self.after_cr {
                self.after_cr = false;
                if byte == b'\n' {
                    continue;
                }
            }
            if byte == b'\r' || byte == b'\n' {
                self.after_cr = byte == b'\r';
                let line = std::mem::take(&mut self.line_buffer);
                self.consume_line(&line, &mut output_list)?;
            } else {
                if self.line_buffer.len() >= MAX_STREAM_EVENT_BYTES {
                    return Err("body_too_large");
                }
                self.line_buffer.push(byte);
            }
        }
        Ok(output_list)
    }

    fn consume_line(
        &mut self,
        line: &[u8],
        output_list: &mut Vec<Vec<u8>>,
    ) -> Result<(), &'static str> {
        if line.is_empty() {
            if self.event_data.is_empty() {
                self.event_name = None;
                return Ok(());
            }
            let mut data = std::mem::take(&mut self.event_data);
            if data.last() == Some(&b'\n') {
                data.pop();
            }
            let value: Value = serde_json::from_slice(&data).map_err(|_| "parse_failed")?;
            let event_name = self.event_name.take();
            self.translate_event(event_name.as_deref(), &value, output_list)?;
            return Ok(());
        }
        if line.starts_with(b":") {
            return Ok(());
        }
        let (field, value) = match line.iter().position(|byte| *byte == b':') {
            Some(index) => (&line[..index], &line[index + 1..]),
            None => (line, &[][..]),
        };
        let value = value.strip_prefix(b" ").unwrap_or(value);
        match field {
            b"event" => {
                let event_name = std::str::from_utf8(value).map_err(|_| "parse_failed")?;
                if event_name.len() > 200 || event_name.chars().any(char::is_control) {
                    return Err("parse_failed");
                }
                self.event_name = Some(event_name.to_owned());
            }
            b"data" => {
                if self.event_data.len().saturating_add(value.len() + 1) > MAX_STREAM_EVENT_BYTES {
                    return Err("body_too_large");
                }
                self.event_data.extend_from_slice(value);
                self.event_data.push(b'\n');
            }
            _ => {}
        }
        Ok(())
    }

    fn translate_event(
        &mut self,
        event_name: Option<&str>,
        value: &Value,
        output_list: &mut Vec<Vec<u8>>,
    ) -> Result<(), &'static str> {
        let event_type = event_name
            .or_else(|| value.get("type").and_then(Value::as_str))
            .unwrap_or_default();
        match self.protocol {
            Protocol::AnthropicMessages => self.translate_anthropic(event_type, value, output_list),
            Protocol::OpenaiResponses => self.translate_responses(event_type, value, output_list),
            Protocol::GeminiNative => self.translate_gemini(event_type, value, output_list),
            Protocol::OpenaiChat => Err("unsupported_format"),
        }
    }

    fn set_response_identity(&mut self, value: &Value) {
        if let Some(id) = value
            .get("message")
            .and_then(|message| message.get("id"))
            .and_then(Value::as_str)
            .or_else(|| value.get("id").and_then(Value::as_str))
            .or_else(|| value.get("responseId").and_then(Value::as_str))
            .or_else(|| {
                value
                    .get("response")
                    .and_then(|response| response.get("id"))
                    .and_then(Value::as_str)
            })
        {
            if !id.is_empty() && id.len() <= 200 && !id.chars().any(char::is_control) {
                self.response_id = id.to_owned();
            }
        }
        if let Some(model) = value
            .get("message")
            .and_then(|message| message.get("model"))
            .and_then(Value::as_str)
            .or_else(|| value.get("model").and_then(Value::as_str))
            .or_else(|| value.get("modelVersion").and_then(Value::as_str))
            .or_else(|| {
                value
                    .get("response")
                    .and_then(|response| response.get("model"))
                    .and_then(Value::as_str)
            })
        {
            if !model.is_empty() && model.len() <= 200 && !model.chars().any(char::is_control) {
                self.response_model = model.to_owned();
            }
        }
    }

    fn emit_chunk(
        &mut self,
        content: Option<&str>,
        finish_reason: Option<&str>,
        usage: Option<Value>,
        output_list: &mut Vec<Vec<u8>>,
    ) -> Result<(), &'static str> {
        if self.ended {
            return Err("parse_failed");
        }
        let mut delta = Map::new();
        if !self.role_emitted {
            delta.insert("role".into(), json!("assistant"));
            self.role_emitted = true;
        }
        if let Some(content) = content {
            if !content.is_empty() {
                delta.insert("content".into(), json!(content));
            }
        }
        let has_delta = !delta.is_empty();
        let has_finish = finish_reason.is_some();
        if has_finish {
            if self.finish_emitted {
                return Err("parse_failed");
            }
            self.finish_emitted = true;
        }
        if !has_delta && !has_finish && usage.is_none() {
            return Ok(());
        }
        let choices = if has_delta || has_finish {
            json!([{
                "index": 0,
                "delta": Value::Object(delta),
                "finish_reason": finish_reason
            }])
        } else {
            json!([])
        };
        let mut envelope = json!({
            "id": self.response_id,
            "object": "chat.completion.chunk",
            "model": self.response_model,
            "choices": choices
        });
        if let Some(usage) = usage {
            envelope["usage"] = usage;
        }
        let encoded = serde_json::to_vec(&envelope).map_err(|_| "parse_failed")?;
        let mut event = b"data: ".to_vec();
        event.extend_from_slice(&encoded);
        event.extend_from_slice(b"\n\n");
        output_list.push(event);
        Ok(())
    }

    fn emit_text_delta(
        &mut self,
        field: &str,
        reasoning: Option<&str>,
        output_list: &mut Vec<Vec<u8>>,
    ) -> Result<(), &'static str> {
        if self.ended {
            return Err("parse_failed");
        }
        let mut delta = Map::new();
        if !self.role_emitted {
            delta.insert("role".into(), json!("assistant"));
            self.role_emitted = true;
        }
        if let Some(reasoning) = reasoning {
            if !reasoning.is_empty() {
                delta.insert(field.into(), json!(reasoning));
            }
        }
        if delta.is_empty() {
            return Ok(());
        }
        let envelope = json!({
            "id": self.response_id,
            "object": "chat.completion.chunk",
            "model": self.response_model,
            "choices": [{"index": 0, "delta": Value::Object(delta), "finish_reason": null}]
        });
        let encoded = serde_json::to_vec(&envelope).map_err(|_| "parse_failed")?;
        let mut event = b"data: ".to_vec();
        event.extend_from_slice(&encoded);
        event.extend_from_slice(b"\n\n");
        output_list.push(event);
        Ok(())
    }

    fn emit_usage_and_done(&mut self, output_list: &mut Vec<Vec<u8>>) -> Result<(), &'static str> {
        if !self.finish_emitted {
            self.emit_chunk(Some(""), Some("stop"), None, output_list)?;
        }
        if let Some(usage) = self.projected_usage.clone() {
            self.emit_chunk(None, None, Some(usage), output_list)?;
        } else if self.input_tokens.is_some()
            || self.output_tokens.is_some()
            || self.total_tokens.is_some()
        {
            let total_tokens = self.total_tokens.or_else(|| {
                self.input_tokens
                    .zip(self.output_tokens)
                    .and_then(|(input, output)| input.checked_add(output))
            });
            let usage = json!({
                "prompt_tokens": self.input_tokens,
                "completion_tokens": self.output_tokens,
                "total_tokens": total_tokens
            });
            self.emit_chunk(None, None, Some(usage), output_list)?;
        }
        output_list.push(b"data: [DONE]\n\n".to_vec());
        self.ended = true;
        Ok(())
    }

    fn emit_tool_call_delta(
        &mut self,
        index: usize,
        id: Option<&str>,
        name: Option<&str>,
        arguments: Option<&str>,
        output_list: &mut Vec<Vec<u8>>,
    ) -> Result<(), &'static str> {
        if self.ended {
            return Err("parse_failed");
        }
        let mut delta = Map::new();
        if !self.role_emitted {
            delta.insert("role".into(), json!("assistant"));
            self.role_emitted = true;
        }
        let mut tool_call = Map::new();
        tool_call.insert("index".into(), json!(index));
        if let Some(id) = id {
            tool_call.insert("id".into(), json!(id));
            tool_call.insert("type".into(), json!("function"));
        }
        let mut function = Map::new();
        if let Some(name) = name {
            function.insert("name".into(), json!(name));
        }
        if let Some(arguments) = arguments {
            function.insert("arguments".into(), json!(arguments));
        }
        if !function.is_empty() {
            tool_call.insert("function".into(), Value::Object(function));
        }
        delta.insert(
            "tool_calls".into(),
            Value::Array(vec![Value::Object(tool_call)]),
        );
        let envelope = json!({
            "id": self.response_id,
            "object": "chat.completion.chunk",
            "model": self.response_model,
            "choices": [{"index": 0, "delta": Value::Object(delta), "finish_reason": null}]
        });
        let encoded = serde_json::to_vec(&envelope).map_err(|_| "parse_failed")?;
        let mut event = b"data: ".to_vec();
        event.extend_from_slice(&encoded);
        event.extend_from_slice(b"\n\n");
        output_list.push(event);
        Ok(())
    }

    fn translate_anthropic(
        &mut self,
        event_type: &str,
        value: &Value,
        output_list: &mut Vec<Vec<u8>>,
    ) -> Result<(), &'static str> {
        match event_type {
            "message_start" => {
                self.set_response_identity(value);
                self.input_tokens = value
                    .get("message")
                    .and_then(|message| message.get("usage"))
                    .and_then(|usage| usage.get("input_tokens"))
                    .and_then(Value::as_u64);
                self.emit_chunk(None, None, None, output_list)
            }
            "content_block_start" => {
                let block = value.get("content_block").ok_or("parse_failed")?;
                match block.get("type").and_then(Value::as_str) {
                    Some("text") => Ok(()),
                    Some("thinking") => Ok(()),
                    Some("tool_use") => {
                        let index = value
                            .get("index")
                            .and_then(Value::as_u64)
                            .ok_or("parse_failed")?;
                        let index = usize::try_from(index).map_err(|_| "parse_failed")?;
                        let id = block
                            .get("id")
                            .and_then(Value::as_str)
                            .ok_or("parse_failed")?;
                        let name = block
                            .get("name")
                            .and_then(Value::as_str)
                            .ok_or("parse_failed")?;
                        self.anthropic_tool_call_index_set.insert(index);
                        self.active_tool_call_index = Some(index);
                        self.emit_tool_call_delta(index, Some(id), Some(name), None, output_list)
                    }
                    _ => Err("unsupported_format"),
                }
            }
            "content_block_delta" => {
                let delta = value.get("delta").ok_or("parse_failed")?;
                match delta.get("type").and_then(Value::as_str) {
                    Some("text_delta") => self.emit_chunk(
                        delta.get("text").and_then(Value::as_str),
                        None,
                        None,
                        output_list,
                    ),
                    Some("thinking_delta") => self.emit_text_delta(
                        "reasoning_content",
                        delta.get("thinking").and_then(Value::as_str),
                        output_list,
                    ),
                    Some("signature_delta") => Ok(()),
                    Some("input_json_delta") => {
                        let index = value
                            .get("index")
                            .and_then(Value::as_u64)
                            .ok_or("parse_failed")?;
                        let index = usize::try_from(index).map_err(|_| "parse_failed")?;
                        if !self.anthropic_tool_call_index_set.contains(&index) {
                            return Err("parse_failed");
                        }
                        let partial_json = delta
                            .get("partial_json")
                            .and_then(Value::as_str)
                            .ok_or("parse_failed")?;
                        self.emit_tool_call_delta(
                            index,
                            None,
                            None,
                            Some(partial_json),
                            output_list,
                        )
                    }
                    _ => Err("unsupported_format"),
                }
            }
            "content_block_stop" => {
                let index = value
                    .get("index")
                    .and_then(Value::as_u64)
                    .map(usize::try_from)
                    .transpose()
                    .map_err(|_| "parse_failed")?;
                if let Some(index) = index {
                    self.anthropic_tool_call_index_set.remove(&index);
                    if self.active_tool_call_index == Some(index) {
                        self.active_tool_call_index = None;
                    }
                }
                Ok(())
            }
            "message_delta" => {
                let delta = value.get("delta").cloned().unwrap_or(Value::Null);
                let stop_reason = delta
                    .get("stop_reason")
                    .and_then(Value::as_str)
                    .map(|reason| match reason {
                        "end_turn" | "stop_sequence" => "stop",
                        "max_tokens" => "length",
                        "tool_use" => "tool_calls",
                        _ => reason,
                    })
                    .ok_or("parse_failed")?;
                self.output_tokens = value
                    .get("usage")
                    .and_then(|usage| usage.get("output_tokens"))
                    .and_then(Value::as_u64);
                self.emit_chunk(None, Some(stop_reason), None, output_list)
            }
            "message_stop" => self.emit_usage_and_done(output_list),
            "ping" => Ok(()),
            "error" => Err("upstream_rejected"),
            _ => Err("unsupported_format"),
        }
    }

    fn translate_responses(
        &mut self,
        event_type: &str,
        value: &Value,
        output_list: &mut Vec<Vec<u8>>,
    ) -> Result<(), &'static str> {
        if self.ended
            || value
                .get("type")
                .and_then(Value::as_str)
                .is_some_and(|kind| kind != event_type)
        {
            return Err("parse_failed");
        }
        match event_type {
            "response.created" | "response.in_progress" => {
                self.set_response_identity(value);
                self.emit_chunk(None, None, None, output_list)
            }
            "response.output_text.delta" => self.emit_chunk(
                Some(
                    value
                        .get("delta")
                        .and_then(Value::as_str)
                        .ok_or("parse_failed")?,
                ),
                None,
                None,
                output_list,
            ),
            "response.refusal.delta" => self.emit_text_delta(
                "refusal",
                Some(
                    value
                        .get("delta")
                        .and_then(Value::as_str)
                        .ok_or("parse_failed")?,
                ),
                output_list,
            ),
            "response.completed" | "response.incomplete" => {
                self.set_response_identity(value);
                let response = value.get("response").unwrap_or(value);
                if event_type == "response.incomplete"
                    && response.get("status").and_then(Value::as_str) != Some("incomplete")
                {
                    return Err("parse_failed");
                }
                if event_type == "response.completed"
                    && response
                        .get("status")
                        .is_some_and(|status| status.as_str() != Some("completed"))
                {
                    return Err("parse_failed");
                }
                if response.get("output").is_some() {
                    responses_response(response, &self.response_model)
                        .map_err(|_| "unsupported_format")?;
                }
                self.projected_usage = super::openai_responses::chat_usage(response.get("usage"))?;
                self.input_tokens = response
                    .get("usage")
                    .and_then(|usage| usage.get("input_tokens"))
                    .and_then(Value::as_u64);
                self.output_tokens = response
                    .get("usage")
                    .and_then(|usage| usage.get("output_tokens"))
                    .and_then(Value::as_u64);
                self.total_tokens = response
                    .get("usage")
                    .and_then(|usage| usage.get("total_tokens"))
                    .and_then(Value::as_u64);
                let finish_reason =
                    responses_finish_reason(response, self.has_tool_call).map_err(|error| {
                        match error {
                            AdapterError::UnsupportedFormat => "unsupported_format",
                            AdapterError::InvalidInput => "parse_failed",
                        }
                    })?;
                self.emit_chunk(None, Some(finish_reason), None, output_list)?;
                self.emit_usage_and_done(output_list)
            }
            "response.failed" | "error" => Err("upstream_rejected"),
            "response.output_item.added" => {
                let item = value.get("item").ok_or("parse_failed")?;
                if item.get("type").and_then(Value::as_str) == Some("reasoning") {
                    return Ok(());
                }
                if item.get("type").and_then(Value::as_str) == Some("message") {
                    if item.get("role").and_then(Value::as_str) != Some("assistant") {
                        return Err("unsupported_format");
                    }
                    return Ok(());
                }
                if item.get("type").and_then(Value::as_str) != Some("function_call") {
                    return Err("unsupported_format");
                }
                let index = value
                    .get("output_index")
                    .and_then(Value::as_u64)
                    .ok_or("parse_failed")?;
                let index = usize::try_from(index).map_err(|_| "parse_failed")?;
                let call_id = item
                    .get("call_id")
                    .and_then(Value::as_str)
                    .filter(|id| !id.is_empty())
                    .ok_or("parse_failed")?;
                let name = item
                    .get("name")
                    .and_then(Value::as_str)
                    .filter(|name| !name.is_empty())
                    .ok_or("parse_failed")?;
                self.responses_tool_call_index_set.insert(index);
                self.active_tool_call_index = Some(index);
                self.has_tool_call = true;
                self.emit_tool_call_delta(index, Some(call_id), Some(name), None, output_list)
            }
            "response.function_call_arguments.delta" => {
                let index = value
                    .get("output_index")
                    .and_then(Value::as_u64)
                    .ok_or("parse_failed")?;
                let index = usize::try_from(index).map_err(|_| "parse_failed")?;
                if !self.responses_tool_call_index_set.contains(&index) {
                    return Err("parse_failed");
                }
                let delta = value
                    .get("delta")
                    .and_then(Value::as_str)
                    .ok_or("parse_failed")?;
                self.has_tool_call = true;
                self.emit_tool_call_delta(index, None, None, Some(delta), output_list)
            }
            "response.function_call_arguments.done" => {
                let index = value
                    .get("output_index")
                    .and_then(Value::as_u64)
                    .map(usize::try_from)
                    .transpose()
                    .map_err(|_| "parse_failed")?;
                if let Some(index) = index {
                    self.responses_tool_call_index_set.remove(&index);
                    if self.active_tool_call_index == Some(index) {
                        self.active_tool_call_index = None;
                    }
                }
                Ok(())
            }
            "response.content_part.added" | "response.content_part.done" => {
                match value
                    .get("part")
                    .and_then(|part| part.get("type"))
                    .and_then(Value::as_str)
                {
                    Some("output_text" | "refusal") => Ok(()),
                    _ => Err("unsupported_format"),
                }
            }
            "response.output_item.done" => {
                let item = value.get("item").ok_or("parse_failed")?;
                // 完成事件是快照，校验但不再次输出已转发的 delta。
                responses_response(&json!({"output":[item]}), &self.response_model)
                    .map_err(|_| "unsupported_format")?;
                Ok(())
            }
            "response.refusal.done" => {
                value
                    .get("refusal")
                    .and_then(Value::as_str)
                    .ok_or("parse_failed")?;
                Ok(())
            }
            "response.output_text.done" | "response.output_text.annotation.added" => Ok(()),
            "response.reasoning_summary_text.delta" => self.emit_text_delta(
                "reasoning_content",
                value.get("delta").and_then(Value::as_str),
                output_list,
            ),
            "response.reasoning_summary_text.done" => Ok(()),
            _ => Err("unsupported_format"),
        }
    }

    fn translate_gemini(
        &mut self,
        _event_type: &str,
        value: &Value,
        output_list: &mut Vec<Vec<u8>>,
    ) -> Result<(), &'static str> {
        if value
            .get("candidates")
            .and_then(Value::as_array)
            .is_some_and(|candidate_list| candidate_list.len() > 1)
        {
            return Err("unsupported_format");
        }
        self.set_response_identity(value);
        if !self.role_emitted {
            self.emit_chunk(None, None, None, output_list)?;
        }
        let candidate = value
            .get("candidates")
            .and_then(Value::as_array)
            .and_then(|candidates| candidates.first());
        let Some(candidate) = candidate else {
            if let Some(usage) = value.get("usageMetadata") {
                self.input_tokens = usage.get("promptTokenCount").and_then(Value::as_u64);
                self.output_tokens = usage.get("candidatesTokenCount").and_then(Value::as_u64);
                self.total_tokens = usage.get("totalTokenCount").and_then(Value::as_u64);
                if self.finish_emitted {
                    self.emit_usage_and_done(output_list)?;
                    return Ok(());
                }
            }
            return Err("parse_failed");
        };
        let parts = candidate
            .get("content")
            .and_then(|content| content.get("parts"))
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice);
        for part in parts {
            if let Some(value) = part.get("text").and_then(Value::as_str) {
                if part.get("thought").and_then(Value::as_bool) == Some(true) {
                    self.emit_text_delta("reasoning_content", Some(value), output_list)?;
                } else {
                    self.emit_chunk(Some(value), None, None, output_list)?;
                }
            } else if let Some(function_call) = part.get("functionCall") {
                let function_call = function_call.as_object().ok_or("parse_failed")?;
                let name = function_call
                    .get("name")
                    .and_then(Value::as_str)
                    .filter(|name| !name.is_empty())
                    .ok_or("parse_failed")?;
                let args = function_call.get("args").ok_or("parse_failed")?;
                if !args.is_object() {
                    return Err("unsupported_format");
                }
                let argument_text = serde_json::to_string(args).map_err(|_| "parse_failed")?;
                let function_call_key =
                    serde_json::to_string(function_call).map_err(|_| "parse_failed")?;
                // Gemini Native 没有稳定的 function call ID；相同的完整调用再次出现时无法区分是重放还是新调用，安全起见拒绝而不是重复转发。
                if !self.gemini_tool_call_key_set.insert(function_call_key) {
                    return Err("parse_failed");
                }
                let call_index = self.next_gemini_tool_call_index;
                self.next_gemini_tool_call_index = self
                    .next_gemini_tool_call_index
                    .checked_add(1)
                    .ok_or("parse_failed")?;
                let call_id = format!("gemini-call-{call_index}");
                self.has_tool_call = true;
                self.emit_tool_call_delta(
                    call_index,
                    Some(call_id.as_str()),
                    Some(name),
                    Some(argument_text.as_str()),
                    output_list,
                )?;
            } else if part.get("inlineData").is_some() {
                return Err("unsupported_format");
            } else {
                return Err("unsupported_format");
            }
        }
        let finish =
            candidate
                .get("finishReason")
                .and_then(Value::as_str)
                .map(|reason| match reason {
                    "STOP" if self.has_tool_call => "tool_calls",
                    "STOP" => "stop",
                    "MAX_TOKENS" => "length",
                    _ => reason,
                });
        if let Some(usage) = value.get("usageMetadata") {
            self.input_tokens = usage.get("promptTokenCount").and_then(Value::as_u64);
            self.output_tokens = usage.get("candidatesTokenCount").and_then(Value::as_u64);
            self.total_tokens = usage.get("totalTokenCount").and_then(Value::as_u64);
        }
        if finish.is_some() {
            self.projected_usage = super::gemini_native::chat_usage(value.get("usageMetadata"))?;
            // 终帧缺用量不能继承中间快照，也不能绕过已验证投影回退为候选输出。
            self.input_tokens = None;
            self.output_tokens = None;
            self.total_tokens = None;
        }
        self.emit_chunk(None, finish, None, output_list)?;
        if finish.is_some() {
            self.emit_usage_and_done(output_list)?;
        }
        Ok(())
    }

    pub fn finish(&mut self) -> Result<Vec<Vec<u8>>, &'static str> {
        if !self.line_buffer.is_empty() || !self.event_data.is_empty() || !self.ended {
            return Err("parse_failed");
        }
        Ok(Vec::new())
    }
}

#[cfg(test)]
#[path = "adapters_responses_tests.rs"]
mod responses_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::router::protocols::openai_chat::ChatUsageObserver;

    fn payload() -> Value {
        json!({"model":"m","messages":[{"role":"system","content":"be concise"},{"role":"user","content":"hello"}],"max_tokens":32,"stream":false})
    }

    #[test]
    fn adapts_requests_without_dropping_required_messages() {
        let anthropic = encode_request(&Protocol::AnthropicMessages, &payload()).unwrap();
        assert_eq!(anthropic["system"], "be concise");
        assert_eq!(anthropic["messages"][0]["role"], "user");
        let responses = encode_request(&Protocol::OpenaiResponses, &payload()).unwrap();
        assert!(responses.get("input").is_some());
        let gemini = encode_request(&Protocol::GeminiNative, &payload()).unwrap();
        assert_eq!(gemini["contents"][0]["role"], "user");
    }

    #[test]
    fn gemini_sampling_maps_native_names_preserves_boundaries_and_omits_defaults() {
        let converted = encode_request(&Protocol::GeminiNative, &payload()).unwrap();
        assert_eq!(converted["generationConfig"], json!({"maxOutputTokens":32}));
        let mut request = payload();
        request.as_object_mut().unwrap().remove("max_tokens");
        assert!(
            encode_request(&Protocol::GeminiNative, &request)
                .unwrap()
                .get("generationConfig")
                .is_none()
        );
        for (top_p, temperature) in [(0.0, 0.0), (0.9, 0.5), (1.0, 2.0)] {
            request["top_p"] = json!(top_p);
            request["temperature"] = json!(temperature);
            for is_stream in [false, true] {
                request["stream"] = json!(is_stream);
                let converted = encode_request(&Protocol::GeminiNative, &request).unwrap();
                assert_eq!(
                    converted["generationConfig"],
                    json!({"topP":top_p,"temperature":temperature})
                );
                assert!(converted.get("top_p").is_none());
                assert!(converted.get("stream").is_none());
            }
        }
    }

    #[test]
    fn gemini_sampling_rejects_invalid_types_ranges_and_stream_flags() {
        for key in ["top_p", "temperature"] {
            for value in [
                Value::Null,
                json!(true),
                json!("0.5"),
                json!([]),
                json!({}),
                json!(-0.1),
            ] {
                let mut request = payload();
                request[key] = value;
                assert_eq!(
                    encode_request(&Protocol::GeminiNative, &request),
                    Err(AdapterError::InvalidInput),
                    "{key}: {request}"
                );
            }
        }
        for (key, value) in [
            ("top_p", json!(1.01)),
            ("temperature", json!(2.01)),
            ("stream", json!("true")),
            ("stream", Value::Null),
        ] {
            let mut request = payload();
            request[key] = value;
            assert_eq!(
                encode_request(&Protocol::GeminiNative, &request),
                Err(AdapterError::InvalidInput),
                "{request}"
            );
        }
    }

    #[test]
    fn gemini_request_rejects_unknown_and_native_options_instead_of_dropping_them() {
        for (key, value) in [
            ("future_option", Value::Null),
            ("metadata", json!({"value":"private"})),
            ("topP", json!(0.2)),
            ("generationConfig", json!({"topP":0.2})),
            ("top_k", json!(10)),
            ("parallel_tool_calls", json!(false)),
            ("seed", json!(1)),
        ] {
            let mut request = payload();
            request["top_p"] = json!(0.9);
            request[key] = value;
            assert_eq!(
                encode_request(&Protocol::GeminiNative, &request),
                Err(AdapterError::UnsupportedFormat),
                "{key}"
            );
        }
        let mut request = payload();
        request["future_option"] = json!({"private":"value"});
        // 同协议转发不套用 Gemini 的字段白名单。
        assert_eq!(
            encode_request(&Protocol::OpenaiChat, &request).unwrap(),
            request
        );
    }

    #[test]
    fn decodes_native_responses_to_chat_shape() {
        let response = json!({"id":"r1","model":"m","output":[{"content":[{"type":"output_text","text":"ok"}]}],"usage":{"input_tokens":2,"output_tokens":1,"total_tokens":3}});
        let chat = decode_response(&Protocol::OpenaiResponses, &response, "m").unwrap();
        assert_eq!(chat["choices"][0]["message"]["content"], "ok");
        assert_eq!(chat["usage"]["total_tokens"], 3);
    }

    #[test]
    fn preserves_native_thinking_in_reasoning_content() {
        let anthropic = json!({
            "id": "a1",
            "model": "m",
            "content": [
                {"type": "thinking", "thinking": "先分析"},
                {"type": "text", "text": "结果"}
            ],
            "stop_reason": "end_turn"
        });
        let anthropic_chat =
            decode_response(&Protocol::AnthropicMessages, &anthropic, "m").unwrap();
        assert_eq!(
            anthropic_chat["choices"][0]["message"]["reasoning_content"],
            "先分析"
        );
        let gemini = json!({
            "responseId": "g1",
            "candidates": [{"content": {"parts": [{"text": "先分析", "thought": true}, {"text": "结果"}]}, "finishReason": "STOP"}]
        });
        let gemini_chat = decode_response(&Protocol::GeminiNative, &gemini, "m").unwrap();
        assert_eq!(
            gemini_chat["choices"][0]["message"]["reasoning_content"],
            "先分析"
        );
        let responses = json!({
            "id": "r1",
            "output": [{"type": "reasoning", "summary": [{"type": "summary_text", "text": "先分析"}]}, {"type": "message", "content": [{"type": "output_text", "text": "结果"}]}]
        });
        let responses_chat = decode_response(&Protocol::OpenaiResponses, &responses, "m").unwrap();
        assert_eq!(
            responses_chat["choices"][0]["message"]["reasoning_content"],
            "先分析"
        );
    }

    #[test]
    fn decodes_anthropic_and_gemini_usage() {
        let anthropic = json!({
            "id": "a1",
            "model": "m",
            "content": [{"type": "text", "text": "ok"}],
            "stop_reason": "end_turn",
            "usage": {"input_tokens": 4, "output_tokens": 2}
        });
        let anthropic_chat =
            decode_response(&Protocol::AnthropicMessages, &anthropic, "m").unwrap();
        assert_eq!(anthropic_chat["choices"][0]["message"]["content"], "ok");
        assert_eq!(anthropic_chat["usage"]["total_tokens"], 6);
        assert_eq!(anthropic_chat["choices"][0]["finish_reason"], "stop");

        let gemini = json!({
            "responseId": "g1",
            "candidates": [{"content": {"parts": [{"text": "ok"}]}, "finishReason": "STOP"}],
            "usageMetadata": {"promptTokenCount": 3, "candidatesTokenCount": 1, "thoughtsTokenCount":0,"toolUsePromptTokenCount":0,"totalTokenCount": 4}
        });
        let gemini_chat = decode_response(&Protocol::GeminiNative, &gemini, "m").unwrap();
        assert_eq!(gemini_chat["choices"][0]["message"]["content"], "ok");
        assert_eq!(gemini_chat["usage"]["total_tokens"], 4);
        assert_eq!(gemini_chat["choices"][0]["finish_reason"], "stop");
    }

    #[test]
    fn rejects_non_text_system_and_gemini_content() {
        let mut payload = payload();
        payload["messages"][0]["content"] =
            json!([{"type": "image_url", "image_url": {"url": "x"}}]);
        assert_eq!(
            encode_request(&Protocol::AnthropicMessages, &payload),
            Err(AdapterError::UnsupportedFormat)
        );
        assert_eq!(
            encode_request(&Protocol::GeminiNative, &payload),
            Err(AdapterError::UnsupportedFormat)
        );
    }

    #[test]
    fn maps_inline_images_to_anthropic_and_gemini_parts() {
        let mut payload = payload();
        payload["messages"][0]["role"] = json!("user");
        payload["messages"][0]["content"] = json!([
            {"type": "text", "text": "识别图片"},
            {"type": "image_url", "image_url": {"url": "data:image/png;base64,aGVsbG8="}}
        ]);
        let anthropic = encode_request(&Protocol::AnthropicMessages, &payload).unwrap();
        assert_eq!(anthropic["messages"][0]["content"][1]["type"], "image");
        assert_eq!(
            anthropic["messages"][0]["content"][1]["source"]["media_type"],
            "image/png"
        );
        let gemini = encode_request(&Protocol::GeminiNative, &payload).unwrap();
        assert_eq!(
            gemini["contents"][0]["parts"][1]["inlineData"]["mimeType"],
            "image/png"
        );

        payload["messages"][0]["content"][1]["image_url"]["url"] =
            json!("https://example.com/image.png");
        assert_eq!(
            encode_request(&Protocol::GeminiNative, &payload),
            Err(AdapterError::UnsupportedFormat)
        );
    }

    #[test]
    fn rejects_dropped_options_and_conflicting_token_limits() {
        let mut unsupported = payload();
        unsupported["response_format"] = json!({"type": "json_object"});
        assert_eq!(
            encode_request(&Protocol::AnthropicMessages, &unsupported),
            Err(AdapterError::UnsupportedFormat)
        );
        unsupported["response_format"] = json!({"type": "xml"});
        assert_eq!(
            encode_request(&Protocol::OpenaiResponses, &unsupported),
            Err(AdapterError::UnsupportedFormat)
        );

        let mut conflicting = payload();
        conflicting["max_completion_tokens"] = json!(64);
        assert_eq!(
            encode_request(&Protocol::GeminiNative, &conflicting),
            Err(AdapterError::InvalidInput)
        );
    }

    #[test]
    fn maps_chat_stop_to_native_stop_sequences_without_silent_loss() {
        let mut payload = payload();
        payload["stop"] = json!("END");
        let anthropic = encode_request(&Protocol::AnthropicMessages, &payload).unwrap();
        assert_eq!(anthropic["stop_sequences"], json!(["END"]));
        let gemini = encode_request(&Protocol::GeminiNative, &payload).unwrap();
        assert_eq!(gemini["generationConfig"]["stopSequences"], json!(["END"]));

        payload["stop_sequences"] = json!(["OTHER"]);
        assert_eq!(
            encode_request(&Protocol::AnthropicMessages, &payload),
            Err(AdapterError::InvalidInput)
        );
    }

    #[test]
    fn translates_anthropic_tool_calls_without_dropping_arguments() {
        let payload = json!({
            "model": "m",
            "messages": [
                {"role": "user", "content": "查天气"},
                {"role": "assistant", "content": null, "tool_calls": [{"id": "call-1", "type": "function", "function": {"name": "weather", "arguments": "{\"city\":\"上海\"}"}}]},
                {"role": "tool", "tool_call_id": "call-1", "content": "晴"}
            ],
            "tools": [{"type": "function", "function": {"name": "weather", "description": "天气", "parameters": {"type": "object", "properties": {"city": {"type": "string"}}}}}],
            "tool_choice": {"type": "function", "function": {"name": "weather"}},
            "max_tokens": 32
        });
        let anthropic = encode_request(&Protocol::AnthropicMessages, &payload).unwrap();
        assert_eq!(anthropic["tools"][0]["name"], "weather");
        assert_eq!(anthropic["messages"][1]["content"][0]["type"], "tool_use");
        assert_eq!(
            anthropic["messages"][1]["content"][0]["input"]["city"],
            "上海"
        );
        assert_eq!(
            anthropic["messages"][2]["content"][0]["type"],
            "tool_result"
        );
        assert_eq!(anthropic["tool_choice"]["type"], "tool");
    }

    #[test]
    fn translates_anthropic_tool_response_to_chat_tool_calls() {
        let response = json!({
            "id": "a1",
            "model": "m",
            "content": [{"type": "tool_use", "id": "call-1", "name": "weather", "input": {"city": "上海"}}],
            "stop_reason": "tool_use",
            "usage": {"input_tokens": 4, "output_tokens": 2}
        });
        let chat = decode_response(&Protocol::AnthropicMessages, &response, "m").unwrap();
        assert_eq!(chat["choices"][0]["finish_reason"], "tool_calls");
        assert_eq!(
            chat["choices"][0]["message"]["tool_calls"][0]["id"],
            "call-1"
        );
        assert_eq!(
            chat["choices"][0]["message"]["tool_calls"][0]["function"]["arguments"],
            "{\"city\":\"上海\"}"
        );
    }

    #[test]
    fn translates_responses_tools_in_request_and_response() {
        let payload = json!({
            "model": "m",
            "messages": [
                {"role": "user", "content": "查天气"},
                {"role": "assistant", "content": null, "tool_calls": [{"id": "call-1", "type": "function", "function": {"name": "weather", "arguments": "{\"city\":\"上海\"}"}}]},
                {"role": "tool", "tool_call_id": "call-1", "content": "晴"}
            ],
            "tools": [{"type": "function", "function": {"name": "weather", "description": "天气", "parameters": {"type": "object", "properties": {"city": {"type": "string"}}}}}],
            "tool_choice": {"type": "function", "function": {"name": "weather"}},
            "max_tokens": 32
        });
        let responses = encode_request(&Protocol::OpenaiResponses, &payload).unwrap();
        assert_eq!(responses["tools"][0]["type"], "function");
        assert_eq!(responses["input"][1]["type"], "function_call");
        assert_eq!(responses["input"][2]["type"], "function_call_output");
        assert_eq!(responses["tool_choice"]["name"], "weather");

        let response = json!({
            "id": "r1",
            "model": "m",
            "output": [{"type": "function_call", "call_id": "call-1", "name": "weather", "arguments": "{\"city\":\"上海\"}"}],
            "usage": {"input_tokens": 4, "output_tokens": 2, "total_tokens": 6}
        });
        let chat = decode_response(&Protocol::OpenaiResponses, &response, "m").unwrap();
        assert_eq!(chat["choices"][0]["finish_reason"], "tool_calls");
        assert_eq!(
            chat["choices"][0]["message"]["tool_calls"][0]["id"],
            "call-1"
        );
    }

    #[test]
    fn translates_gemini_tools_in_request_and_response() {
        let payload = json!({
            "model": "m",
            "messages": [
                {"role": "user", "content": "查天气"},
                {"role": "assistant", "content": null, "tool_calls": [{"id": "gemini-call-0", "type": "function", "function": {"name": "weather", "arguments": "{\"city\":\"上海\"}"}}]},
                {"role": "tool", "tool_call_id": "gemini-call-0", "content": "{\"temperature\": 22} "}
            ],
            "tools": [{"type": "function", "function": {"name": "weather", "description": "天气", "parameters": {"type": "object", "properties": {"city": {"type": "string"}}}}}],
            "tool_choice": "auto",
            "max_tokens": 32
        });
        let gemini = encode_request(&Protocol::GeminiNative, &payload).unwrap();
        assert_eq!(
            gemini["tools"][0]["functionDeclarations"][0]["name"],
            "weather"
        );
        assert_eq!(
            gemini["contents"][1]["parts"][0]["functionCall"]["name"],
            "weather"
        );
        assert_eq!(
            gemini["contents"][2]["parts"][0]["functionResponse"]["response"]["temperature"],
            22
        );
        assert_eq!(
            gemini["toolConfig"]["functionCallingConfig"]["mode"],
            "AUTO"
        );

        let response = json!({
            "responseId": "g1",
            "candidates": [{"content": {"parts": [{"functionCall": {"name": "weather", "args": {"city": "上海"}}}]}, "finishReason": "STOP"}],
            "usageMetadata": {"promptTokenCount": 3, "candidatesTokenCount": 1, "totalTokenCount": 4}
        });
        let chat = decode_response(&Protocol::GeminiNative, &response, "m").unwrap();
        assert_eq!(chat["choices"][0]["finish_reason"], "tool_calls");
        assert_eq!(
            chat["choices"][0]["message"]["tool_calls"][0]["id"],
            "gemini-call-0"
        );
        assert_eq!(
            chat["choices"][0]["message"]["tool_calls"][0]["function"]["arguments"],
            "{\"city\":\"上海\"}"
        );
    }

    fn assert_stream(protocol: Protocol, source: &str) {
        let mut adapter = ProtocolStreamAdapter::new(protocol, "m".into());
        let output_list = adapter.feed(source.as_bytes()).unwrap();
        adapter.finish().unwrap();
        assert!(
            output_list
                .iter()
                .any(|chunk| chunk.windows(12).any(|window| window == b"data: [DONE]"))
        );
        let mut observer = ChatUsageObserver::new(true);
        for output in output_list {
            observer.feed(&output).unwrap();
        }
        observer.finish().unwrap();
        assert_eq!(observer.measurement().usage.output_tokens, Some(2));
    }

    #[test]
    fn translates_anthropic_stream_to_valid_chat_sse() {
        assert_stream(
            Protocol::AnthropicMessages,
            "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"a1\",\"model\":\"m\",\"usage\":{\"input_tokens\":4}}}\n\nevent: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"ok\"}}\n\nevent: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":2}}\n\nevent: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
        );
    }

    #[test]
    fn translates_anthropic_tool_stream_to_chat_tool_sse() {
        let source = r#"event: message_start
data: {"type":"message_start","message":{"id":"a1","model":"m","usage":{"input_tokens":4}}}

event: content_block_start
data: {"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"call-1","name":"weather"}}

event: content_block_delta
data: {"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"city\":\"上海\"}"}}

event: content_block_stop
data: {"type":"content_block_stop","index":0}

event: message_delta
data: {"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":2}}

event: message_stop
data: {"type":"message_stop"}

"#;
        let mut adapter = ProtocolStreamAdapter::new(Protocol::AnthropicMessages, "m".into());
        let output_list = adapter.feed(source.as_bytes()).unwrap();
        adapter.finish().unwrap();
        assert!(
            output_list
                .iter()
                .any(|chunk| chunk.windows(10).any(|window| window == b"tool_calls"))
        );
        assert!(
            output_list
                .iter()
                .any(|chunk| chunk.windows(12).any(|window| window == b"data: [DONE]"))
        );
    }

    #[test]
    fn keeps_anthropic_interleaved_tool_deltas_on_their_declared_indexes() {
        let source = r#"event: message_start
data: {"type":"message_start","message":{"id":"a1","model":"m","usage":{"input_tokens":4}}}

event: content_block_start
data: {"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"call-1","name":"weather"}}

event: content_block_start
data: {"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"call-2","name":"calendar"}}

event: content_block_delta
data: {"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"city\":\"上海\"}"}}

event: content_block_delta
data: {"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"day\":\"today\"}"}}

event: content_block_stop
data: {"type":"content_block_stop","index":0}

event: content_block_stop
data: {"type":"content_block_stop","index":1}

event: message_delta
data: {"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":2}}

event: message_stop
data: {"type":"message_stop"}

"#;
        let mut adapter = ProtocolStreamAdapter::new(Protocol::AnthropicMessages, "m".into());
        let output_list = adapter.feed(source.as_bytes()).unwrap();
        adapter.finish().unwrap();
        let serialized = output_list
            .iter()
            .map(|chunk| String::from_utf8_lossy(chunk).into_owned())
            .collect::<String>();
        assert!(serialized.contains("\"index\":0"));
        assert!(serialized.contains("\"index\":1"));
        assert!(serialized.contains("\\\"city\\\":\\\"上海\\\""));
        assert!(serialized.contains("\\\"day\\\":\\\"today\\\""));
    }

    #[test]
    fn translates_responses_and_gemini_stream_to_valid_chat_sse() {
        assert_stream(
            Protocol::OpenaiResponses,
            "event: response.created\ndata: {\"type\":\"response.created\",\"response\":{\"id\":\"r1\",\"model\":\"m\"}}\n\nevent: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"ok\"}\n\nevent: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"r1\",\"model\":\"m\",\"usage\":{\"input_tokens\":4,\"output_tokens\":2,\"total_tokens\":6}}}\n\n",
        );
        assert_stream(
            Protocol::GeminiNative,
            "data: {\"responseId\":\"g1\",\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"ok\"}]}}]}\n\ndata: {\"responseId\":\"g1\",\"candidates\":[{\"content\":{\"parts\":[]},\"finishReason\":\"STOP\"}],\"usageMetadata\":{\"promptTokenCount\":4,\"candidatesTokenCount\":2,\"thoughtsTokenCount\":0,\"toolUsePromptTokenCount\":0,\"totalTokenCount\":6}}\n\n",
        );
    }

    #[test]
    fn translates_responses_tool_stream_to_chat_tool_sse() {
        let source = r#"event: response.created
data: {"type":"response.created","response":{"id":"r1","model":"m"}}

event: response.output_item.added
data: {"type":"response.output_item.added","output_index":0,"item":{"type":"function_call","call_id":"call-1","name":"weather"}}

event: response.function_call_arguments.delta
data: {"type":"response.function_call_arguments.delta","output_index":0,"delta":"{\"city\":\"上海\"}"}

event: response.function_call_arguments.done
data: {"type":"response.function_call_arguments.done","output_index":0,"arguments":"{\"city\":\"上海\"}"}

event: response.completed
data: {"type":"response.completed","response":{"id":"r1","model":"m","usage":{"input_tokens":4,"output_tokens":2,"total_tokens":6}}}

"#;
        let mut adapter = ProtocolStreamAdapter::new(Protocol::OpenaiResponses, "m".into());
        let output_list = adapter.feed(source.as_bytes()).unwrap();
        adapter.finish().unwrap();
        assert!(
            output_list
                .iter()
                .any(|chunk| chunk.windows(10).any(|window| window == b"tool_calls"))
        );
        assert!(
            output_list
                .iter()
                .any(|chunk| chunk.windows(12).any(|window| window == b"data: [DONE]"))
        );
    }

    #[test]
    fn translates_responses_reasoning_stream_to_chat_reasoning_content() {
        let mut reasoning = ProtocolStreamAdapter::new(Protocol::OpenaiResponses, "m".into());
        let output_list = reasoning
            .feed(
                b"event: response.reasoning_summary_text.delta\ndata: {\"type\":\"response.reasoning_summary_text.delta\",\"delta\":\"reasoning\"}\n\n",
            )
            .unwrap();
        assert!(output_list.iter().any(|chunk| {
            chunk
                .windows(17)
                .any(|window| window == b"reasoning_content")
        }));

        let mut output = ProtocolStreamAdapter::new(Protocol::OpenaiResponses, "m".into());
        output
            .feed(
                b"event: response.output_item.added\ndata: {\"type\":\"response.output_item.added\",\"item\":{\"type\":\"reasoning\"}}\n\n",
            )
            .unwrap();
    }

    #[test]
    fn translates_gemini_function_call_stream_to_chat_tool_sse() {
        let source = r#"data: {"responseId":"g1","candidates":[{"content":{"parts":[{"functionCall":{"name":"weather","args":{"city":"上海"}}}]}}]}

data: {"responseId":"g1","candidates":[{"content":{"parts":[]},"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":4,"candidatesTokenCount":2,"totalTokenCount":6}}

"#;
        let mut adapter = ProtocolStreamAdapter::new(Protocol::GeminiNative, "m".into());
        let output_list = adapter.feed(source.as_bytes()).unwrap();
        adapter.finish().unwrap();
        assert!(
            output_list
                .iter()
                .any(|chunk| chunk.windows(10).any(|window| window == b"tool_calls"))
        );
        assert!(
            output_list
                .iter()
                .any(|chunk| chunk.windows(12).any(|window| window == b"data: [DONE]"))
        );
    }

    #[test]
    fn translates_multiple_gemini_function_calls_with_distinct_indexes() {
        let source = r#"data: {"responseId":"g1","candidates":[{"content":{"parts":[{"functionCall":{"name":"weather","args":{"city":"上海"}}},{"functionCall":{"name":"calendar","args":{"day":"today"}}}]}}]}

data: {"responseId":"g1","candidates":[{"content":{"parts":[]},"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":4,"candidatesTokenCount":2,"totalTokenCount":6}}

"#;
        let mut adapter = ProtocolStreamAdapter::new(Protocol::GeminiNative, "m".into());
        let output_list = adapter.feed(source.as_bytes()).unwrap();
        adapter.finish().unwrap();
        let tool_chunk_list = output_list
            .iter()
            .filter_map(|chunk| {
                let body = chunk.strip_prefix(b"data: ")?.strip_suffix(b"\n\n")?;
                let value: Value = serde_json::from_slice(body).ok()?;
                Some(value)
            })
            .flat_map(|value| {
                value["choices"][0]["delta"]["tool_calls"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default()
            })
            .collect::<Vec<_>>();
        assert_eq!(tool_chunk_list.len(), 2);
        assert_eq!(tool_chunk_list[0]["index"], 0);
        assert_eq!(tool_chunk_list[1]["index"], 1);
        assert_eq!(tool_chunk_list[0]["id"], "gemini-call-0");
        assert_eq!(tool_chunk_list[1]["id"], "gemini-call-1");
    }

    #[test]
    fn rejects_replayed_gemini_function_call_without_stable_id() {
        let source = r#"data: {"responseId":"g1","candidates":[{"content":{"parts":[{"functionCall":{"name":"weather","args":{"city":"上海"}}}]}}]}

data: {"responseId":"g1","candidates":[{"content":{"parts":[{"functionCall":{"name":"weather","args":{"city":"上海"}}}]}}]}

"#;
        let mut adapter = ProtocolStreamAdapter::new(Protocol::GeminiNative, "m".into());
        assert_eq!(adapter.feed(source.as_bytes()), Err("parse_failed"));
    }
}
