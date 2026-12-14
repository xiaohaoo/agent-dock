use crate::domain::Protocol;
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;

fn fields<'a>(value: &'a Value, allowed: &[&str]) -> Result<&'a Map<String, Value>, &'static str> {
    let object = value.as_object().ok_or("invalid_input")?;
    if object.keys().any(|key| !allowed.contains(&key.as_str())) {
        return Err("unsupported_format");
    }
    Ok(object)
}

fn identifier<'a>(value: &'a Value, key: &str) -> Result<&'a str, &'static str> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|text| {
            !text.is_empty()
                && text.len() <= 256
                && text.trim() == *text
                && !text.chars().any(char::is_control)
        })
        .ok_or("invalid_input")
}

fn completed_item(value: &Value) -> Result<(), &'static str> {
    if value
        .get("status")
        .is_some_and(|status| status != "completed")
    {
        return Err("unsupported_format");
    }
    if value.get("id").is_some() {
        identifier(value, "id")?;
    }
    Ok(())
}

pub(crate) fn decode_request(payload: &Value, target: &Protocol) -> Result<Value, &'static str> {
    super::super::openai_responses::validate_request(payload)?;
    let source = fields(
        payload,
        &[
            "model",
            "input",
            "instructions",
            "stream",
            "store",
            "background",
            "previous_response_id",
            "conversation",
            "temperature",
            "top_p",
            "max_output_tokens",
            "tools",
            "tool_choice",
            "parallel_tool_calls",
            "text",
            "reasoning",
        ],
    )?;
    // 跨协议没有 Responses 服务端对象存储，必须显式选择无状态调用。
    if source.get("store") != Some(&Value::Bool(false)) {
        return Err("unsupported_format");
    }
    let mut message_list = Vec::new();
    let mut call_id_set = BTreeSet::new();
    let mut pending_call_id_set = BTreeSet::new();
    if let Some(instructions) = source.get("instructions").filter(|value| !value.is_null()) {
        message_list
            .push(json!({"role":"system","content":instructions.as_str().ok_or("invalid_input")?}));
    }
    match &payload["input"] {
        Value::String(text) => message_list.push(json!({"role":"user","content":text})),
        Value::Array(item_list) => {
            for item in item_list {
                match item
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("message")
                {
                    "message" => {
                        fields(item, &["type", "role", "content", "id", "status"])?;
                        completed_item(item)?;
                        let role = identifier(item, "role")?;
                        if !["system", "developer", "user", "assistant"].contains(&role) {
                            return Err("unsupported_format");
                        }
                        let content = match &item["content"] {
                            Value::String(text) => json!(text),
                            Value::Array(part_list) => {
                                let mut converted_list = Vec::new();
                                for part in part_list {
                                    match part["type"].as_str() {
                                        Some("input_text" | "output_text") => {
                                            fields(
                                                part,
                                                &["type", "text", "annotations", "logprobs"],
                                            )?;
                                            for key in ["annotations", "logprobs"] {
                                                if part.get(key).is_some_and(|value| {
                                                    !value.is_null()
                                                        && value
                                                            .as_array()
                                                            .is_none_or(|list| !list.is_empty())
                                                }) {
                                                    return Err("unsupported_format");
                                                }
                                            }
                                            if part["type"] == "output_text" && role != "assistant"
                                            {
                                                return Err("unsupported_format");
                                            }
                                            converted_list.push(json!({"type":"text","text":part["text"].as_str().ok_or("invalid_input")?}));
                                        }
                                        Some("input_image") if role == "user" => {
                                            fields(part, &["type", "image_url", "detail"])?;
                                            let url = part["image_url"]
                                                .as_str()
                                                .filter(|url| !url.is_empty())
                                                .ok_or("invalid_input")?;
                                            let mut image = json!({"url":url});
                                            if let Some(detail) = part.get("detail") {
                                                if !["auto", "low", "high"].contains(
                                                    &detail.as_str().ok_or("invalid_input")?,
                                                ) {
                                                    return Err("unsupported_format");
                                                }
                                                if *target != Protocol::OpenaiChat
                                                    && detail != "auto"
                                                {
                                                    return Err("unsupported_format");
                                                }
                                                image["detail"] = detail.clone();
                                            }
                                            converted_list.push(
                                                json!({"type":"image_url","image_url":image}),
                                            );
                                        }
                                        _ => return Err("unsupported_format"),
                                    }
                                }
                                // 纯文本合并后仍保持原始顺序，供不接受 system 内容数组的适配器使用。
                                if converted_list.iter().all(|part| part["type"] == "text") {
                                    json!(
                                        converted_list
                                            .iter()
                                            .filter_map(|part| part["text"].as_str())
                                            .collect::<String>()
                                    )
                                } else {
                                    Value::Array(converted_list)
                                }
                            }
                            _ => return Err("invalid_input"),
                        };
                        message_list.push(json!({"role":role,"content":content}));
                    }
                    "function_call" => {
                        fields(
                            item,
                            &["type", "id", "status", "call_id", "name", "arguments"],
                        )?;
                        completed_item(item)?;
                        let call_id = identifier(item, "call_id")?;
                        if !call_id_set.insert(call_id.to_owned()) {
                            return Err("invalid_input");
                        }
                        pending_call_id_set.insert(call_id.to_owned());
                        let arguments = item["arguments"].as_str().ok_or("invalid_input")?;
                        if !serde_json::from_str::<Value>(arguments)
                            .is_ok_and(|value| value.is_object())
                        {
                            return Err("invalid_input");
                        }
                        let call = json!({"id":call_id,"type":"function","function":{"name":identifier(item,"name")?,"arguments":arguments}});
                        if let Some(previous) = message_list
                            .last_mut()
                            .filter(|message| message["role"] == "assistant")
                        {
                            if previous.get("tool_calls").is_none() {
                                previous["tool_calls"] = json!([]);
                            }
                            previous["tool_calls"]
                                .as_array_mut()
                                .ok_or("invalid_input")?
                                .push(call);
                        } else {
                            message_list.push(
                                json!({"role":"assistant","content":null,"tool_calls":[call]}),
                            );
                        }
                    }
                    "function_call_output" => {
                        fields(item, &["type", "id", "status", "call_id", "output"])?;
                        completed_item(item)?;
                        let call_id = identifier(item, "call_id")?;
                        if !pending_call_id_set.remove(call_id) {
                            return Err("invalid_input");
                        }
                        message_list.push(json!({"role":"tool","tool_call_id":call_id,"content":item["output"].as_str().ok_or("unsupported_format")?}));
                    }
                    _ => return Err("unsupported_format"),
                }
            }
        }
        _ => return Err("invalid_input"),
    }
    if message_list.is_empty() {
        return Err("invalid_input");
    }
    let mut converted = json!({"model":payload["model"],"messages":message_list});
    for key in ["stream", "temperature", "top_p", "parallel_tool_calls"] {
        if let Some(value) = source.get(key) {
            // 原生字段映射不能证明目标模型支持采样；本入站合同尚未核实该能力。
            if key == "top_p" && *target == Protocol::GeminiNative {
                return Err("unsupported_format");
            }
            if key == "parallel_tool_calls"
                && (!value.is_boolean() || *target != Protocol::OpenaiChat)
            {
                return Err("unsupported_format");
            }
            if ["temperature", "top_p"].contains(&key) && !value.is_number() {
                return Err("invalid_input");
            }
            converted[key] = value.clone();
        }
    }
    if let Some(tokens) = source.get("max_output_tokens") {
        if !tokens
            .as_u64()
            .is_some_and(|count| count > 0 && count <= i64::MAX as u64)
        {
            return Err("invalid_input");
        }
        converted["max_completion_tokens"] = tokens.clone();
    }
    if let Some(tools) = source.get("tools") {
        let mut tool_list = Vec::new();
        for tool in tools.as_array().ok_or("invalid_input")? {
            fields(
                tool,
                &["type", "name", "description", "parameters", "strict"],
            )?;
            if tool["type"] != "function" {
                return Err("unsupported_format");
            }
            // 两个 API 的 strict 默认值不同；不猜测规范化算法，也不静默降级。
            let strict = tool["strict"].as_bool().ok_or("unsupported_format")?;
            if strict && *target != Protocol::OpenaiChat {
                return Err("unsupported_format");
            }
            if !tool["parameters"].is_object() {
                return Err("invalid_input");
            }
            let mut function = json!({"name":identifier(tool,"name")?,"parameters":tool["parameters"],"strict":strict});
            if let Some(description) = tool.get("description") {
                if !description.is_string() {
                    return Err("invalid_input");
                }
                function["description"] = description.clone();
            }
            tool_list.push(json!({"type":"function","function":function}));
        }
        converted["tools"] = json!(tool_list);
    }
    if let Some(choice) = source.get("tool_choice") {
        converted["tool_choice"] = if let Some(choice) = choice.as_str() {
            if !["auto", "none", "required"].contains(&choice) {
                return Err("unsupported_format");
            }
            json!(choice)
        } else {
            fields(choice, &["type", "name"])?;
            if choice["type"] != "function" {
                return Err("unsupported_format");
            }
            json!({"type":"function","function":{"name":identifier(choice,"name")?}})
        };
    }
    if let Some(text) = source.get("text").filter(|value| !value.is_null()) {
        fields(text, &["format"])?;
        let format = &text["format"];
        let format_type = format["type"].as_str().ok_or("invalid_input")?;
        converted["response_format"] = match format_type {
            "text" | "json_object" => {
                fields(format, &["type"])?;
                format.clone()
            }
            "json_schema" => {
                fields(format, &["type", "name", "description", "schema", "strict"])?;
                identifier(format, "name")?;
                if !format["schema"].is_object()
                    || format
                        .get("strict")
                        .is_some_and(|value| !value.is_boolean())
                    || format
                        .get("description")
                        .is_some_and(|value| !value.is_string())
                {
                    return Err("invalid_input");
                }
                let mut schema = format.clone();
                schema
                    .as_object_mut()
                    .ok_or("invalid_input")?
                    .remove("type");
                json!({"type":"json_schema","json_schema":schema})
            }
            _ => return Err("unsupported_format"),
        };
    }
    if let Some(reasoning) = source.get("reasoning").filter(|value| !value.is_null()) {
        fields(reasoning, &["effort"])?;
        if *target != Protocol::OpenaiChat {
            return Err("unsupported_format");
        }
        let effort = reasoning["effort"].as_str().ok_or("invalid_input")?;
        if !["none", "minimal", "low", "medium", "high", "xhigh", "max"].contains(&effort) {
            return Err("unsupported_format");
        }
        converted["reasoning_effort"] = json!(effort);
    }
    if converted["stream"] == true && *target == Protocol::OpenaiChat {
        converted["stream_options"] = json!({"include_usage":true});
    }
    Ok(converted)
}
