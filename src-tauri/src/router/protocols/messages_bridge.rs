//! Messages 与 Chat 的已声明 JSON 子范围；未定义的语义在发送前明确拒绝。

use super::{
    adapters,
    anthropic_messages::{self, MessagesObserver},
};
use crate::domain::{Protocol, billing::ResponseMeasurement};
use serde_json::{Value, json};
use std::collections::BTreeSet;

const MAX_BODY_BYTES: usize = 10 * 1024 * 1024;
const MAX_CONTENT_BLOCKS: usize = 1024;

fn joined_text(value: &Value) -> Result<String, &'static str> {
    match value {
        Value::String(text) => Ok(text.clone()),
        Value::Array(block_list) => {
            let mut text = String::new();
            for block in block_list {
                if block["type"] != "text" {
                    return Err("unsupported_format");
                }
                text.push_str(block["text"].as_str().ok_or("invalid_input")?);
            }
            Ok(text)
        }
        _ => Err("invalid_input"),
    }
}

pub(crate) fn decode_request(payload: &Value, target: &Protocol) -> Result<Value, &'static str> {
    anthropic_messages::validate_request(payload)?;
    if !matches!(
        target,
        Protocol::OpenaiChat | Protocol::OpenaiResponses | Protocol::GeminiNative
    ) || payload["stream"] == true
        || payload.get("thinking").is_some()
        || payload.get("top_k").is_some()
        || (*target == Protocol::GeminiNative && payload.get("top_p").is_some())
        || payload["stop_sequences"]
            .as_array()
            .is_some_and(|list| !list.is_empty())
    {
        return Err("unsupported_format");
    }
    let mut message_list = Vec::new();
    if let Some(system) = payload.get("system") {
        message_list.push(json!({"role":"system","content":joined_text(system)?}));
    }
    let mut previous_role = None;
    for message in payload["messages"].as_array().ok_or("invalid_input")? {
        let role = message["role"].as_str().ok_or("invalid_input")?;
        // Anthropic 会合并同角色轮次，Chat 不保证如此；也不把 prefill 改成完整消息。
        if previous_role == Some(role) {
            return Err("unsupported_format");
        }
        previous_role = Some(role);
        let Value::Array(block_list) = &message["content"] else {
            message_list.push(message.clone());
            continue;
        };
        let mut content_list = Vec::new();
        let mut call_list = Vec::new();
        for block in block_list {
            match block["type"].as_str() {
                Some("text") if call_list.is_empty() => {
                    content_list.push(json!({"type":"text","text":block["text"]}));
                }
                Some("image") if role == "user" => {
                    let source = &block["source"];
                    content_list.push(json!({"type":"image_url","image_url":{"url":format!("data:{};base64,{}",source["media_type"].as_str().ok_or("invalid_input")?,source["data"].as_str().ok_or("invalid_input")?)}}));
                }
                Some("tool_use") if role == "assistant" => {
                    call_list.push(json!({"id":block["id"],"type":"function","function":{"name":block["name"],"arguments":serde_json::to_string(&block["input"]).map_err(|_| "invalid_input")?}}));
                }
                Some("tool_result") if role == "user" && content_list.is_empty() => {
                    if block["is_error"] == true {
                        return Err("unsupported_format");
                    }
                    let content = match block.get("content") {
                        Some(content) => joined_text(content)?,
                        None => String::new(),
                    };
                    message_list.push(json!({"role":"tool","tool_call_id":block["tool_use_id"],"content":content}));
                }
                _ => return Err("unsupported_format"),
            }
        }
        if content_list.is_empty() && call_list.is_empty() {
            continue;
        }
        let content = if content_list.is_empty() {
            Value::Null
        } else if content_list.iter().all(|part| part["type"] == "text") {
            json!(joined_text(&Value::Array(content_list))?)
        } else {
            Value::Array(content_list)
        };
        let mut converted = json!({"role":role,"content":content});
        if !call_list.is_empty() {
            converted["tool_calls"] = json!(call_list);
        }
        message_list.push(converted);
    }
    if previous_role != Some("user") {
        return Err("unsupported_format");
    }
    let mut converted = json!({"model":payload["model"],"messages":message_list,"max_completion_tokens":payload["max_tokens"]});
    for key in ["stream", "temperature", "top_p"] {
        if let Some(value) = payload.get(key) {
            converted[key] = value.clone();
        }
    }
    if let Some(tool_list) = payload.get("tools").and_then(Value::as_array) {
        converted["tools"] = json!(tool_list.iter().map(|tool| {
            let mut function = json!({"name":tool["name"],"parameters":tool["input_schema"],"strict":false});
            if let Some(description) = tool.get("description") {
                function["description"] = description.clone();
            }
            json!({"type":"function","function":function})
        }).collect::<Vec<_>>());
    }
    if let Some(choice) = payload.get("tool_choice") {
        converted["tool_choice"] = match choice["type"].as_str() {
            Some("auto") => json!("auto"),
            Some("none") => json!("none"),
            Some("any") => json!("required"),
            Some("tool") => json!({"type":"function","function":{"name":choice["name"]}}),
            _ => return Err("unsupported_format"),
        };
        if let Some(disabled) = choice.get("disable_parallel_tool_use") {
            let disabled = disabled.as_bool().ok_or("invalid_input")?;
            if *target == Protocol::GeminiNative {
                // Gemini Native 没有关闭并行工具调用的等价字段；显式关闭时不能静默放宽语义。
                if disabled {
                    return Err("unsupported_format");
                }
            } else {
                converted["parallel_tool_calls"] = json!(!disabled);
            }
        }
    }
    if *target != Protocol::OpenaiChat {
        let mut responses =
            adapters::encode_request(target, &converted).map_err(|error| match error {
                adapters::AdapterError::InvalidInput => "invalid_input",
                adapters::AdapterError::UnsupportedFormat => "unsupported_format",
            })?;
        if *target == Protocol::OpenaiResponses {
            responses["store"] = Value::Bool(false);
        }
        if serde_json::to_vec(&responses)
            .map_err(|_| "invalid_input")?
            .len()
            > MAX_BODY_BYTES
        {
            return Err("body_too_large");
        }
        return Ok(responses);
    }
    if serde_json::to_vec(&converted)
        .map_err(|_| "invalid_input")?
        .len()
        > MAX_BODY_BYTES
    {
        return Err("body_too_large");
    }
    Ok(converted)
}

pub(crate) fn decode_response(
    protocol: &Protocol,
    response: &Value,
    requested_model: &str,
) -> Result<Value, &'static str> {
    if *protocol == Protocol::GeminiNative {
        if response.get("error").is_some_and(|value| !value.is_null()) {
            return Err("upstream_rejected");
        }
        known_fields(
            response,
            &["responseId", "modelVersion", "candidates", "usageMetadata"],
        )?;
        for key in ["responseId", "modelVersion"] {
            if response
                .get(key)
                .is_some_and(|value| !value.is_null() && !value.is_string())
            {
                return Err("parse_failed");
            }
        }
        for candidate in response["candidates"].as_array().ok_or("parse_failed")? {
            known_fields(candidate, &["content", "finishReason", "index"])?;
            if candidate
                .get("index")
                .is_some_and(|value| !value.is_null() && value.as_u64() != Some(0))
            {
                return Err("unsupported_format");
            }
            let content = &candidate["content"];
            known_fields(content, &["role", "parts"])?;
            if content["role"] != "model" {
                return Err("unsupported_format");
            }
            let mut has_function_call = false;
            for part in content["parts"].as_array().ok_or("parse_failed")? {
                known_fields(part, &["text", "functionCall", "thought"])?;
                if part
                    .get("thought")
                    .is_some_and(|value| !value.is_null() && value != false)
                    || (part.get("text").is_some_and(|value| !value.is_null())
                        && part
                            .get("functionCall")
                            .is_some_and(|value| !value.is_null()))
                {
                    return Err("unsupported_format");
                }
                // Chat 中间格式将文本放在调用之前，不能重排调用后的原始文本。
                if has_function_call && part.get("text").is_some_and(|value| !value.is_null()) {
                    return Err("unsupported_format");
                }
                if let Some(call) = part.get("functionCall") {
                    known_fields(call, &["name", "args"])?;
                    has_function_call = true;
                }
            }
        }
    }
    let mut chat = adapters::decode_response(protocol, response, requested_model).map_err(
        |error| match error {
            adapters::AdapterError::InvalidInput => "parse_failed",
            adapters::AdapterError::UnsupportedFormat => "unsupported_format",
        },
    )?;
    if *protocol == Protocol::OpenaiResponses {
        if let Some(usage) = response.get("usage").filter(|value| !value.is_null()) {
            if let Some(object) = chat.get_mut("usage").and_then(Value::as_object_mut) {
                let mut input_details = json!({"cache_write_tokens": 0});
                if let Some(cached) = usage
                    .get("input_tokens_details")
                    .and_then(|details| details.get("cached_tokens"))
                {
                    input_details["cached_tokens"] = cached.clone();
                }
                object.insert("prompt_tokens_details".into(), input_details);
                if let Some(reasoning) = usage
                    .get("output_tokens_details")
                    .and_then(|details| details.get("reasoning_tokens"))
                {
                    object.insert(
                        "completion_tokens_details".into(),
                        json!({"reasoning_tokens":reasoning}),
                    );
                }
            }
        }
    }
    Ok(chat)
}

pub(crate) fn gemini_measurement(
    response: &Value,
    mut measurement: ResponseMeasurement,
) -> Result<ResponseMeasurement, &'static str> {
    let usage = response
        .get("usageMetadata")
        .filter(|value| !value.is_null())
        .ok_or("unsupported_format")?;
    known_fields(
        usage,
        &[
            "promptTokenCount",
            "candidatesTokenCount",
            "totalTokenCount",
            "cachedContentTokenCount",
            "thoughtsTokenCount",
        ],
    )?;
    for key in [
        "promptTokenCount",
        "candidatesTokenCount",
        "totalTokenCount",
        "cachedContentTokenCount",
    ] {
        if usage
            .get(key)
            .filter(|value| !value.is_null())
            .is_some_and(|value| value.as_u64().is_none_or(|count| count > i64::MAX as u64))
        {
            return Err("parse_failed");
        }
    }
    if usage
        .get("thoughtsTokenCount")
        .is_some_and(|value| !value.is_null() && value.as_u64() != Some(0))
    {
        return Err("unsupported_format");
    }
    let prompt_tokens = usage
        .get("promptTokenCount")
        .and_then(Value::as_u64)
        .filter(|value| *value <= i64::MAX as u64)
        .ok_or("unsupported_format")?;
    let cache_read_tokens = usage
        .get("cachedContentTokenCount")
        .and_then(Value::as_u64)
        .filter(|value| *value <= prompt_tokens && *value <= i64::MAX as u64)
        .ok_or("unsupported_format")?;
    // Gemini prompt 总数包含缓存；缺失缓存时不能把总数冒充普通输入。
    measurement.usage.input_tokens = Some(prompt_tokens - cache_read_tokens);
    measurement.usage.cache_read_tokens = Some(cache_read_tokens);
    // 未确认独立缓存创建费用的映射，保持未知，不能补零生成完整费用。
    measurement.usage.cache_write_tokens = None;
    Ok(measurement)
}

fn known_fields(value: &Value, allowed: &[&str]) -> Result<(), &'static str> {
    if value
        .as_object()
        .ok_or("parse_failed")?
        .iter()
        .any(|(key, value)| {
            !allowed.contains(&key.as_str())
                && !value.is_null()
                && value.as_array().is_none_or(|list| !list.is_empty())
        })
    {
        return Err("unsupported_format");
    }
    Ok(())
}

pub(crate) fn encode_json(
    chat: &Value,
    measurement: &ResponseMeasurement,
    request_id: uuid::Uuid,
) -> Result<Value, &'static str> {
    known_fields(
        chat,
        &[
            "id",
            "object",
            "created",
            "model",
            "choices",
            "usage",
            "error",
            "service_tier",
            "system_fingerprint",
        ],
    )?;
    let choice_list = chat["choices"].as_array().ok_or("parse_failed")?;
    if choice_list.len() != 1 {
        return Err("unsupported_format");
    }
    let choice = &choice_list[0];
    known_fields(choice, &["index", "message", "finish_reason"])?;
    let message = &choice["message"];
    known_fields(message, &["role", "content", "tool_calls"])?;
    if message["role"] != "assistant" {
        return Err("unsupported_format");
    }
    let mut content_list = Vec::new();
    match &message["content"] {
        Value::Null => {}
        Value::String(text) => content_list.push(json!({"type":"text","text":text})),
        _ => return Err("unsupported_format"),
    }
    let mut call_id_set = BTreeSet::new();
    if let Some(call_list) = message.get("tool_calls").filter(|value| !value.is_null()) {
        let call_list = call_list.as_array().ok_or("parse_failed")?;
        if call_list.len() + content_list.len() > MAX_CONTENT_BLOCKS {
            return Err("body_too_large");
        }
        for call in call_list {
            known_fields(call, &["id", "type", "function"])?;
            known_fields(&call["function"], &["name", "arguments"])?;
            if call["type"] != "function" {
                return Err("unsupported_format");
            }
            let id = call["id"].as_str().ok_or("parse_failed")?;
            if !call_id_set.insert(id) {
                return Err("parse_failed");
            }
            let input: Value = serde_json::from_str(
                call["function"]["arguments"]
                    .as_str()
                    .ok_or("parse_failed")?,
            )
            .map_err(|_| "parse_failed")?;
            if !input.is_object() {
                return Err("parse_failed");
            }
            content_list.push(
                json!({"type":"tool_use","id":id,"name":call["function"]["name"],"input":input}),
            );
        }
    }
    let stop_reason = match choice["finish_reason"].as_str() {
        Some("stop") if call_id_set.is_empty() => "end_turn",
        Some("length") => "max_tokens",
        Some("tool_calls") if !call_id_set.is_empty() => "tool_use",
        _ => return Err("unsupported_format"),
    };
    let usage = &measurement.usage;
    // 必填普通输入不能由总输入冒充；缺少缓存细分时观察器会保留未知。
    let (Some(input), Some(output)) = (usage.input_tokens, usage.output_tokens) else {
        return Err("unsupported_format");
    };
    // Chat 的推理输出不能伪造成具有 Anthropic 签名的 thinking 内容。
    for key in [
        "reasoning_tokens",
        "audio_tokens",
        "accepted_prediction_tokens",
        "rejected_prediction_tokens",
    ] {
        if chat["usage"]["completion_tokens_details"]
            .get(key)
            .is_some_and(|value| !value.is_null() && value.as_u64() != Some(0))
        {
            return Err("unsupported_format");
        }
    }
    let mut usage_value = json!({"input_tokens":input,"output_tokens":output});
    for (key, count) in [
        ("cache_read_input_tokens", usage.cache_read_tokens),
        ("cache_creation_input_tokens", usage.cache_write_tokens),
    ] {
        if let Some(count) = count {
            usage_value[key] = json!(count);
        }
    }
    let converted = json!({"id":format!("msg_{request_id}"),"type":"message","role":"assistant","model":chat["model"],"content":content_list,"stop_reason":stop_reason,"stop_sequence":null,"usage":usage_value});
    if serde_json::to_vec(&converted)
        .map_err(|_| "parse_failed")?
        .len()
        > MAX_BODY_BYTES
    {
        return Err("body_too_large");
    }
    MessagesObserver::default().observe_json(&converted)?;
    Ok(converted)
}

#[cfg(test)]
mod tests;
