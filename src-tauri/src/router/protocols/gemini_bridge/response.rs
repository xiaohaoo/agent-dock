use super::{MAX_CONTENT_BLOCKS, check_size, fields, valid_id, valid_name};
use crate::{
    domain::{Protocol, billing::ResponseMeasurement},
    router::protocols::{
        anthropic_messages::MessagesObserver, gemini_native, openai_chat::ChatUsageObserver,
        openai_responses::ResponsesUsageObserver,
    },
};
use serde_json::{Value, json};
use std::collections::BTreeSet;

fn push_text(part_list: &mut Vec<Value>, text: &Value) -> Result<(), &'static str> {
    if part_list
        .iter()
        .any(|part| part.get("functionCall").is_some())
    {
        return Err("unsupported_format");
    }
    part_list.push(json!({"text":text.as_str().ok_or("parse_failed")?}));
    Ok(())
}

fn push_call(
    part_list: &mut Vec<Value>,
    id: &Value,
    name: &Value,
    args: Value,
    call_id_set: &mut BTreeSet<String>,
) -> Result<(), &'static str> {
    let id = id
        .as_str()
        .filter(|id| valid_id(id))
        .ok_or("unsupported_format")?;
    let name = name
        .as_str()
        .filter(|name| valid_name(name))
        .ok_or("unsupported_format")?;
    if !args.is_object() || !call_id_set.insert(id.to_owned()) {
        return Err("parse_failed");
    }
    part_list.push(json!({"functionCall":{"id":id,"name":name,"args":args}}));
    Ok(())
}

fn arguments(value: &Value) -> Result<Value, &'static str> {
    serde_json::from_str(value.as_str().ok_or("parse_failed")?).map_err(|_| "parse_failed")
}

// 输出总数可能包含隐藏推理；缺少显式零细分时不冒充可见候选计数。
fn has_plain_output(details: Option<&Value>) -> Result<bool, &'static str> {
    let Some(details) = details.filter(|value| !value.is_null()) else {
        return Ok(false);
    };
    for value in details
        .as_object()
        .ok_or("parse_failed")?
        .values()
        .filter(|value| !value.is_null())
    {
        if value.as_u64() != Some(0) {
            return Err("unsupported_format");
        }
    }
    Ok(details["reasoning_tokens"].as_u64() == Some(0))
}

pub(super) fn response_fields(response: &Value) -> Result<(), &'static str> {
    fields(
        response,
        &[
            "id",
            "object",
            "created_at",
            "completed_at",
            "status",
            "error",
            "incomplete_details",
            "model",
            "output",
            "usage",
            "service_tier",
            "store",
            "instructions",
            "tools",
            "tool_choice",
            "parallel_tool_calls",
            "metadata",
            "temperature",
            "top_p",
            "max_output_tokens",
            "previous_response_id",
            "reasoning",
            "text",
            "truncation",
            "user",
            "background",
            "conversation",
            "max_tool_calls",
            "prompt_cache_key",
            "safety_identifier",
            "top_logprobs",
            "prompt_cache_retention",
        ],
    )
}

pub(crate) fn encode_json(
    protocol: &Protocol,
    response: &Value,
) -> Result<(Value, ResponseMeasurement), &'static str> {
    check_size(response)?;
    if response.get("error").is_some_and(|error| !error.is_null()) {
        return Err("upstream_rejected");
    }
    let mut part_list = Vec::new();
    let mut call_id_set = BTreeSet::new();
    let mut metadata = json!({});
    let (measurement, finish) = match protocol {
        Protocol::OpenaiChat => {
            fields(
                response,
                &[
                    "id",
                    "object",
                    "created",
                    "model",
                    "choices",
                    "usage",
                    "service_tier",
                    "system_fingerprint",
                    "error",
                ],
            )?;
            let mut observer = ChatUsageObserver::new(false);
            observer.feed(&serde_json::to_vec(response).map_err(|_| "parse_failed")?)?;
            observer.finish()?;
            let choice_list = response["choices"].as_array().ok_or("parse_failed")?;
            if choice_list.len() != 1 {
                return Err("unsupported_format");
            }
            let choice = &choice_list[0];
            fields(choice, &["index", "message", "finish_reason"])?;
            if choice["index"].as_u64() != Some(0) {
                return Err("parse_failed");
            }
            let message = &choice["message"];
            fields(message, &["role", "content", "tool_calls"])?;
            if message["role"] != "assistant" {
                return Err("unsupported_format");
            }
            if let Some(content) = message.get("content").filter(|value| !value.is_null()) {
                push_text(&mut part_list, content)?;
            }
            if let Some(call_list) = message.get("tool_calls").filter(|value| !value.is_null()) {
                for call in call_list.as_array().ok_or("parse_failed")? {
                    fields(call, &["id", "type", "function"])?;
                    fields(&call["function"], &["name", "arguments"])?;
                    if call["type"] != "function" {
                        return Err("unsupported_format");
                    }
                    push_call(
                        &mut part_list,
                        &call["id"],
                        &call["function"]["name"],
                        arguments(&call["function"]["arguments"])?,
                        &mut call_id_set,
                    )?;
                }
            }
            let finish = match choice["finish_reason"].as_str() {
                Some("stop") if call_id_set.is_empty() => "STOP",
                Some("tool_calls") if !call_id_set.is_empty() => "STOP",
                Some("length") => "MAX_TOKENS",
                Some("content_filter") => return Err("upstream_rejected"),
                _ => return Err("unsupported_format"),
            };
            let source_usage = &response["usage"];
            for (source_key, target_key) in [
                ("prompt_tokens", "promptTokenCount"),
                ("total_tokens", "totalTokenCount"),
            ] {
                if let Some(value) = source_usage
                    .get(source_key)
                    .filter(|value| !value.is_null())
                {
                    metadata[target_key] = value.clone();
                }
            }
            if has_plain_output(source_usage.get("completion_tokens_details"))? {
                if let Some(value) = source_usage
                    .get("completion_tokens")
                    .filter(|value| !value.is_null())
                {
                    metadata["candidatesTokenCount"] = value.clone();
                }
            }
            (observer.measurement(), finish)
        }
        Protocol::OpenaiResponses => {
            // 顶层允许原生请求回显元数据；内容、工具和计数仍逐项校验。
            response_fields(response)?;
            let mut observer = ResponsesUsageObserver::default();
            let is_length = response["status"] == "incomplete"
                && response["incomplete_details"]["reason"] == "max_output_tokens"
                && response.get("error").is_none_or(Value::is_null);
            match observer.observe_json(response) {
                Ok(()) => {}
                Err("upstream_rejected") if is_length => {}
                Err(code) => return Err(code),
            }
            for item in response["output"].as_array().ok_or("parse_failed")? {
                match item["type"].as_str() {
                    Some("message") => {
                        fields(item, &["id", "type", "role", "status", "content"])?;
                        if item["role"] != "assistant"
                            || item["status"] != "completed"
                                && !(is_length && item["status"] == "incomplete")
                        {
                            return Err("unsupported_format");
                        }
                        for part in item["content"].as_array().ok_or("parse_failed")? {
                            fields(part, &["type", "text"])?;
                            if part["type"] != "output_text" {
                                return Err("unsupported_format");
                            }
                            push_text(&mut part_list, &part["text"])?;
                        }
                    }
                    Some("function_call") => {
                        fields(
                            item,
                            &["id", "type", "status", "call_id", "name", "arguments"],
                        )?;
                        if item
                            .get("status")
                            .is_some_and(|value| !value.is_null() && value != "completed")
                        {
                            return Err("unsupported_format");
                        }
                        push_call(
                            &mut part_list,
                            &item["call_id"],
                            &item["name"],
                            arguments(&item["arguments"])?,
                            &mut call_id_set,
                        )?;
                    }
                    _ => return Err("unsupported_format"),
                }
            }
            let source_usage = &response["usage"];
            for (source_key, target_key) in [
                ("input_tokens", "promptTokenCount"),
                ("total_tokens", "totalTokenCount"),
            ] {
                if let Some(value) = source_usage
                    .get(source_key)
                    .filter(|value| !value.is_null())
                {
                    metadata[target_key] = value.clone();
                }
            }
            if has_plain_output(source_usage.get("output_tokens_details"))? {
                if let Some(value) = source_usage
                    .get("output_tokens")
                    .filter(|value| !value.is_null())
                {
                    metadata["candidatesTokenCount"] = value.clone();
                }
            }
            (
                observer.measurement(),
                if is_length { "MAX_TOKENS" } else { "STOP" },
            )
        }
        Protocol::AnthropicMessages => {
            fields(
                response,
                &[
                    "id",
                    "type",
                    "role",
                    "model",
                    "content",
                    "stop_reason",
                    "stop_sequence",
                    "usage",
                ],
            )?;
            if response
                .get("stop_sequence")
                .is_some_and(|value| !value.is_null())
            {
                return Err("unsupported_format");
            }
            let mut observer = MessagesObserver::default();
            observer.observe_json(response)?;
            for block in response["content"].as_array().ok_or("parse_failed")? {
                match block["type"].as_str() {
                    Some("text") => {
                        fields(block, &["type", "text"])?;
                        push_text(&mut part_list, &block["text"])?;
                    }
                    Some("tool_use") => {
                        fields(block, &["type", "id", "name", "input"])?;
                        push_call(
                            &mut part_list,
                            &block["id"],
                            &block["name"],
                            block["input"].clone(),
                            &mut call_id_set,
                        )?;
                    }
                    _ => return Err("unsupported_format"),
                }
            }
            let finish = match response["stop_reason"].as_str() {
                Some("end_turn") if call_id_set.is_empty() => "STOP",
                Some("tool_use") if !call_id_set.is_empty() => "STOP",
                Some("max_tokens") => "MAX_TOKENS",
                Some("refusal") => return Err("upstream_rejected"),
                _ => return Err("unsupported_format"),
            };
            let measurement = observer.measurement();
            let usage = &measurement.usage;
            if let (Some(input), Some(read), Some(write)) = (
                usage.input_tokens,
                usage.cache_read_tokens,
                usage.cache_write_tokens,
            ) {
                let prompt = input
                    .checked_add(read)
                    .and_then(|count| count.checked_add(write))
                    .filter(|count| *count <= i64::MAX as u64)
                    .ok_or("parse_failed")?;
                metadata["promptTokenCount"] = json!(prompt);
                if let Some(output) = usage.output_tokens {
                    metadata["totalTokenCount"] = json!(
                        prompt
                            .checked_add(output)
                            .filter(|count| *count <= i64::MAX as u64)
                            .ok_or("parse_failed")?
                    );
                }
            }
            if let Some(output) = usage.output_tokens {
                metadata["candidatesTokenCount"] = json!(output);
            }
            (measurement, finish)
        }
        Protocol::GeminiNative => return Err("unsupported_format"),
    };
    if part_list.len() > MAX_CONTENT_BLOCKS {
        return Err("body_too_large");
    }
    if let Some(read) = measurement.usage.cache_read_tokens {
        metadata["cachedContentTokenCount"] = json!(read);
    }
    let mut output = json!({"responseId":response["id"],"modelVersion":response["model"],"candidates":[{"index":0,"content":{"role":"model","parts":part_list},"finishReason":finish}]});
    if metadata
        .as_object()
        .is_some_and(|field_map| !field_map.is_empty())
    {
        output["usageMetadata"] = metadata;
    }
    check_size(&output)?;
    // 只验证构造结果，不以 Gemini 重算值覆盖上游原生用量。
    gemini_native::observe_json(&output)?;
    Ok((output, measurement))
}
