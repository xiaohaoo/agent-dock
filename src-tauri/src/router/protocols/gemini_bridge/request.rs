use super::{MAX_CONTENT_BLOCKS, check_size, valid_id, valid_name};
use crate::{
    domain::Protocol,
    router::protocols::{adapters, anthropic_messages, gemini_native},
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

// Google Schema 与 JSON Schema 只转换已声明的公共关键字，不把未识别约束静默丢弃。
fn schema(value: &Value, depth: usize) -> Result<Value, &'static str> {
    if depth > 32 {
        return Err("unsupported_format");
    }
    let field_map = value.as_object().ok_or("invalid_input")?;
    if field_map.keys().any(|key| {
        ![
            "type",
            "description",
            "enum",
            "properties",
            "required",
            "items",
        ]
        .contains(&key.as_str())
    }) {
        return Err("unsupported_format");
    }
    let kind = match value["type"].as_str() {
        Some("OBJECT") => "object",
        Some("ARRAY") => "array",
        Some("STRING") => "string",
        Some("NUMBER") => "number",
        Some("INTEGER") => "integer",
        Some("BOOLEAN") => "boolean",
        _ => return Err("unsupported_format"),
    };
    let mut converted = json!({"type":kind});
    if let Some(description) = value.get("description") {
        if !description.is_string() {
            return Err("invalid_input");
        }
        converted["description"] = description.clone();
    }
    if let Some(enumeration) = value.get("enum") {
        if kind != "string"
            || enumeration
                .as_array()
                .is_none_or(|list| list.is_empty() || list.iter().any(|value| !value.is_string()))
        {
            return Err("unsupported_format");
        }
        converted["enum"] = enumeration.clone();
    }
    if let Some(property_map) = value.get("properties") {
        if kind != "object" {
            return Err("invalid_input");
        }
        let mut converted_map = serde_json::Map::new();
        for (name, property) in property_map.as_object().ok_or("invalid_input")? {
            converted_map.insert(name.clone(), schema(property, depth + 1)?);
        }
        converted["properties"] = Value::Object(converted_map);
    }
    if let Some(required) = value.get("required") {
        if kind != "object" {
            return Err("invalid_input");
        }
        let mut name_set = BTreeSet::new();
        for name in required.as_array().ok_or("invalid_input")? {
            let name = name.as_str().ok_or("invalid_input")?;
            if !name_set.insert(name) || value["properties"].get(name).is_none() {
                return Err("invalid_input");
            }
        }
        converted["required"] = required.clone();
    }
    match (kind, value.get("items")) {
        ("array", Some(items)) => converted["items"] = schema(items, depth + 1)?,
        ("array", None) => return Err("invalid_input"),
        (_, Some(_)) => return Err("invalid_input"),
        _ => {}
    }
    Ok(converted)
}

pub(crate) fn decode_request(
    payload: &Value,
    target: &Protocol,
    is_stream: bool,
) -> Result<Value, &'static str> {
    if *target == Protocol::GeminiNative {
        return Err("unsupported_format");
    }
    check_size(payload)?;
    // Runtime 的 model 已替换为 Provider 模型；原生校验不把该内部字段当作客户端覆盖。
    let mut native = payload.clone();
    native
        .as_object_mut()
        .ok_or("invalid_input")?
        .remove("model");
    gemini_native::validate_request(&native, "unused")?;
    if payload.get("safetySettings").is_some() {
        return Err("unsupported_format");
    }
    let mut converted = json!({"model":payload["model"]});
    if let Some(config) = payload.get("generationConfig") {
        let config_map = config.as_object().ok_or("invalid_input")?;
        if config_map.keys().any(|key| {
            !["candidateCount", "maxOutputTokens", "temperature", "topP"].contains(&key.as_str())
        }) {
            return Err("unsupported_format");
        }
        for (native_key, chat_key) in [
            ("maxOutputTokens", "max_completion_tokens"),
            ("temperature", "temperature"),
            ("topP", "top_p"),
        ] {
            if let Some(value) = config.get(native_key) {
                converted[chat_key] = value.clone();
            }
        }
    }
    if *target == Protocol::AnthropicMessages
        && (converted.get("max_completion_tokens").is_none()
            || converted["temperature"]
                .as_f64()
                .is_some_and(|value| value > 1.0))
    {
        return Err("unsupported_format");
    }
    let mut message_list = Vec::new();
    let mut block_count = 0;
    if let Some(system) = payload.get("systemInstruction") {
        block_count = system["parts"].as_array().ok_or("invalid_input")?.len();
        if block_count > MAX_CONTENT_BLOCKS {
            return Err("body_too_large");
        }
        let text = system["parts"]
            .as_array()
            .ok_or("invalid_input")?
            .iter()
            .map(|part| part["text"].as_str().ok_or("invalid_input"))
            .collect::<Result<Vec<_>, _>>()?
            .concat();
        if text.is_empty() {
            return Err("unsupported_format");
        }
        message_list.push(json!({"role":"system","content":text}));
    }
    let mut previous_role = None;
    let mut call_id_set = BTreeSet::new();
    let mut pending_map = BTreeMap::new();
    for content in payload["contents"].as_array().ok_or("invalid_input")? {
        let role = content["role"].as_str().ok_or("unsupported_format")?;
        if !matches!(role, "user" | "model")
            || previous_role == Some(role)
            || (previous_role.is_none() && role != "user")
            || (role == "model" && !pending_map.is_empty())
        {
            return Err("unsupported_format");
        }
        previous_role = Some(role);
        let mut content_list = Vec::new();
        let mut call_list = Vec::new();
        for part in content["parts"].as_array().ok_or("invalid_input")? {
            block_count += 1;
            if block_count > MAX_CONTENT_BLOCKS {
                return Err("body_too_large");
            }
            if part.get("thought").is_some() || part.get("thoughtSignature").is_some() {
                return Err("unsupported_format");
            }
            if let Some(call) = part.get("functionCall") {
                if role != "model" {
                    return Err("unsupported_format");
                }
                let id = call["id"]
                    .as_str()
                    .filter(|id| valid_id(id))
                    .ok_or("unsupported_format")?;
                let name = call["name"]
                    .as_str()
                    .filter(|name| valid_name(name))
                    .ok_or("unsupported_format")?;
                if !call_id_set.insert(id) {
                    return Err("invalid_input");
                }
                pending_map.insert(id, name);
                let arguments = call.get("args").cloned().unwrap_or_else(|| json!({}));
                call_list.push(json!({"id":id,"type":"function","function":{"name":name,"arguments":serde_json::to_string(&arguments).map_err(|_| "invalid_input")?}}));
            } else if let Some(response) = part.get("functionResponse") {
                if role != "user" || !content_list.is_empty() {
                    return Err("unsupported_format");
                }
                let id = response["id"].as_str().ok_or("unsupported_format")?;
                if pending_map.remove(id) != response["name"].as_str() {
                    return Err("invalid_input");
                }
                message_list.push(json!({"role":"tool","tool_call_id":id,"content":serde_json::to_string(&response["response"]).map_err(|_| "invalid_input")?}));
            } else {
                if !call_list.is_empty() || !pending_map.is_empty() {
                    return Err("unsupported_format");
                }
                if let Some(text) = part.get("text") {
                    if text.as_str().is_none_or(str::is_empty) {
                        return Err("unsupported_format");
                    }
                    content_list.push(json!({"type":"text","text":text}));
                } else if let Some(image) = part.get("inlineData") {
                    if role != "user" {
                        return Err("unsupported_format");
                    }
                    content_list.push(json!({"type":"image_url","image_url":{"url":format!("data:{};base64,{}",image["mimeType"].as_str().ok_or("invalid_input")?,image["data"].as_str().ok_or("invalid_input")?)}}));
                } else {
                    return Err("unsupported_format");
                }
            }
        }
        if role == "user" && !pending_map.is_empty() {
            return Err("invalid_input");
        }
        if !content_list.is_empty() || !call_list.is_empty() {
            let mut message = json!({"role":if role == "model" {"assistant"} else {"user"},"content":if content_list.is_empty() {Value::Null} else {json!(content_list)}});
            if !call_list.is_empty() {
                message["tool_calls"] = json!(call_list);
            }
            message_list.push(message);
        }
    }
    if previous_role != Some("user") || !pending_map.is_empty() {
        return Err("unsupported_format");
    }
    converted["messages"] = json!(message_list);
    let mut tool_list = Vec::new();
    let mut tool_name_set = BTreeSet::new();
    if let Some(native_tool_list) = payload.get("tools") {
        for tool in native_tool_list.as_array().ok_or("invalid_input")? {
            for declaration in tool["functionDeclarations"]
                .as_array()
                .ok_or("invalid_input")?
            {
                let name = declaration["name"]
                    .as_str()
                    .filter(|name| valid_name(name))
                    .ok_or("unsupported_format")?;
                if !tool_name_set.insert(name) {
                    return Err("invalid_input");
                }
                if tool_name_set.len() > 128 {
                    return Err("unsupported_format");
                }
                let parameters = match (
                    declaration.get("parameters"),
                    declaration.get("parametersJsonSchema"),
                ) {
                    (Some(parameters), None) => schema(parameters, 0)?,
                    (None, Some(parameters)) => parameters.clone(),
                    (None, None) => json!({"type":"object","properties":{}}),
                    _ => return Err("invalid_input"),
                };
                let mut function = json!({"name":name,"parameters":parameters,"strict":false});
                if let Some(description) = declaration.get("description") {
                    function["description"] = description.clone();
                }
                tool_list.push(json!({"type":"function","function":function}));
            }
        }
        converted["tools"] = json!(tool_list);
    }
    let mut is_none_choice = false;
    if let Some(config) = payload.get("toolConfig") {
        let calling = &config["functionCallingConfig"];
        let mode = calling["mode"].as_str().unwrap_or("AUTO");
        let allowed = calling
            .get("allowedFunctionNames")
            .and_then(Value::as_array);
        converted["tool_choice"] = match (mode, allowed) {
            ("AUTO", None) => json!("auto"),
            ("ANY", None) => json!("required"),
            ("NONE", None) => {
                is_none_choice = true;
                json!("none")
            }
            ("ANY", Some(name_list))
                if name_list.len() == 1
                    && name_list[0]
                        .as_str()
                        .is_some_and(|name| tool_name_set.contains(name)) =>
            {
                json!({"type":"function","function":{"name":name_list[0]}})
            }
            _ => return Err("unsupported_format"),
        };
        if tool_name_set.is_empty() && !is_none_choice {
            return Err("invalid_input");
        }
    }
    // 通用适配器尚不接收 Messages none；只在本合同内使用已核实的原生字段。
    if *target == Protocol::AnthropicMessages && is_none_choice {
        converted
            .as_object_mut()
            .ok_or("invalid_input")?
            .remove("tool_choice");
    }
    let mut output = adapters::encode_request(target, &converted).map_err(|error| match error {
        adapters::AdapterError::InvalidInput => "invalid_input",
        adapters::AdapterError::UnsupportedFormat => "unsupported_format",
    })?;
    if *target == Protocol::OpenaiResponses {
        output["store"] = json!(false);
    }
    if *target == Protocol::AnthropicMessages {
        if is_none_choice {
            output["tool_choice"] = json!({"type":"none"});
        }
        // 并行结果必须处于同一个用户轮次，否则原生校验会把首个结果后的调用视为未答复。
        let mut merged_list: Vec<Value> = Vec::new();
        for message in output["messages"].as_array().ok_or("invalid_input")? {
            if let Some(previous) = merged_list
                .last_mut()
                .filter(|previous| previous["role"] == message["role"])
            {
                previous["content"]
                    .as_array_mut()
                    .ok_or("invalid_input")?
                    .extend(
                        message["content"]
                            .as_array()
                            .ok_or("invalid_input")?
                            .iter()
                            .cloned(),
                    );
            } else {
                merged_list.push(message.clone());
            }
        }
        output["messages"] = json!(merged_list);
        anthropic_messages::validate_request(&output)?;
    }
    if is_stream {
        output["stream"] = json!(true);
        if *target == Protocol::OpenaiChat {
            output["stream_options"] = json!({"include_usage":true});
        }
    }
    check_size(&output)?;
    Ok(output)
}
