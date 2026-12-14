use super::object_fields;
use base64::Engine;
use serde_json::Value;

pub(crate) fn validate_request(payload: &Value, model: &str) -> Result<(), &'static str> {
    let field_map = object_fields(
        payload,
        &[
            "model",
            "contents",
            "systemInstruction",
            "tools",
            "toolConfig",
            "generationConfig",
            "safetySettings",
        ],
    )?;
    if field_map
        .get("model")
        .is_some_and(|value| value.as_str() != Some(format!("models/{model}").as_str()))
    {
        return Err("invalid_input");
    }
    let content_list = field_map
        .get("contents")
        .and_then(Value::as_array)
        .filter(|list| !list.is_empty())
        .ok_or("invalid_input")?;
    for content in content_list {
        validate_content(content, false)?;
    }
    if let Some(system) = field_map.get("systemInstruction") {
        validate_content(system, true)?;
    }
    if let Some(tools) = field_map.get("tools") {
        for tool in tools.as_array().ok_or("invalid_input")? {
            let tool_map = object_fields(tool, &["functionDeclarations"])?;
            let declaration_list = tool_map
                .get("functionDeclarations")
                .and_then(Value::as_array)
                .filter(|list| !list.is_empty())
                .ok_or("invalid_input")?;
            for declaration in declaration_list {
                let declaration_map = object_fields(
                    declaration,
                    &["name", "description", "parameters", "parametersJsonSchema"],
                )?;
                validate_name(declaration.get("name"))?;
                if declaration_map
                    .get("description")
                    .is_some_and(|value| !value.is_string())
                    || declaration_map
                        .get("parameters")
                        .is_some_and(|value| !value.is_object())
                    || declaration_map
                        .get("parametersJsonSchema")
                        .is_some_and(|value| !value.is_object())
                    || (declaration_map.contains_key("parameters")
                        && declaration_map.contains_key("parametersJsonSchema"))
                {
                    return Err("invalid_input");
                }
            }
        }
    }
    if let Some(config) = field_map.get("toolConfig") {
        let config_map = object_fields(config, &["functionCallingConfig"])?;
        let calling = config_map
            .get("functionCallingConfig")
            .ok_or("invalid_input")?;
        let calling_map = object_fields(calling, &["mode", "allowedFunctionNames"])?;
        if calling_map.get("mode").is_some_and(|value| {
            !matches!(value.as_str(), Some("AUTO" | "ANY" | "NONE" | "VALIDATED"))
        }) {
            return Err("invalid_input");
        }
        if let Some(names) = calling_map.get("allowedFunctionNames") {
            if !matches!(
                calling_map.get("mode").and_then(Value::as_str),
                Some("ANY" | "VALIDATED")
            ) {
                return Err("invalid_input");
            }
            for name in names.as_array().ok_or("invalid_input")? {
                validate_name(Some(name))?;
            }
        }
    }
    if let Some(config) = field_map.get("generationConfig") {
        validate_generation(config)?;
    }
    if let Some(settings) = field_map.get("safetySettings") {
        let mut category_set = std::collections::BTreeSet::new();
        for setting in settings.as_array().ok_or("invalid_input")? {
            let setting_map = object_fields(setting, &["category", "threshold"])?;
            let category = setting_map
                .get("category")
                .and_then(Value::as_str)
                .ok_or("invalid_input")?;
            if !matches!(
                category,
                "HARM_CATEGORY_HATE_SPEECH"
                    | "HARM_CATEGORY_SEXUALLY_EXPLICIT"
                    | "HARM_CATEGORY_DANGEROUS_CONTENT"
                    | "HARM_CATEGORY_HARASSMENT"
                    | "HARM_CATEGORY_CIVIC_INTEGRITY"
                    | "HARM_CATEGORY_JAILBREAK"
            ) || !category_set.insert(category)
                || !matches!(
                    setting_map.get("threshold").and_then(Value::as_str),
                    Some(
                        "BLOCK_LOW_AND_ABOVE"
                            | "BLOCK_MEDIUM_AND_ABOVE"
                            | "BLOCK_ONLY_HIGH"
                            | "BLOCK_NONE"
                            | "OFF"
                    )
                )
            {
                return Err("invalid_input");
            }
        }
    }
    Ok(())
}

fn validate_name(value: Option<&Value>) -> Result<(), &'static str> {
    let name = value.and_then(Value::as_str).ok_or("invalid_input")?;
    if name.is_empty()
        || name.len() > 128
        // 声明与调用的官方字符说明不同，仅开放二者共同的原生子范围。
        || !name.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    {
        return Err("invalid_input");
    }
    Ok(())
}

pub(super) fn validate_content(content: &Value, is_system: bool) -> Result<(), &'static str> {
    let content_map = object_fields(content, &["parts", "role"])?;
    if content_map
        .get("role")
        .is_some_and(|role| !matches!(role.as_str(), Some("" | "user" | "model")))
    {
        return Err("invalid_input");
    }
    let part_list = content_map
        .get("parts")
        .and_then(Value::as_array)
        .filter(|list| !list.is_empty())
        .ok_or("invalid_input")?;
    for part in part_list {
        let part_map = object_fields(
            part,
            &[
                "text",
                "inlineData",
                "functionCall",
                "functionResponse",
                "thought",
                "thoughtSignature",
            ],
        )?;
        let content_count = ["text", "inlineData", "functionCall", "functionResponse"]
            .iter()
            .filter(|key| part_map.contains_key(**key))
            .count();
        if content_count != 1
            || part_map
                .get("thought")
                .is_some_and(|value| !value.is_boolean())
        {
            return Err("invalid_input");
        }
        if is_system && (part_map.len() != 1 || !part_map.contains_key("text")) {
            return Err("unsupported_format");
        }
        if part_map.get("text").is_some_and(|value| !value.is_string()) {
            return Err("invalid_input");
        }
        if let Some(signature) = part_map.get("thoughtSignature") {
            validate_base64(signature)?;
        }
        if let Some(image) = part_map.get("inlineData") {
            let image_map = object_fields(image, &["mimeType", "data"])?;
            if !matches!(
                image_map.get("mimeType").and_then(Value::as_str),
                Some("image/png" | "image/jpeg" | "image/webp" | "image/gif")
            ) {
                return Err("unsupported_format");
            }
            validate_base64(image_map.get("data").ok_or("invalid_input")?)?;
        }
        for (key, argument_key) in [("functionCall", "args"), ("functionResponse", "response")] {
            if let Some(function) = part_map.get(key) {
                let function_map = object_fields(function, &["id", "name", argument_key])?;
                validate_name(function_map.get("name"))?;
                if function_map.get("id").is_some_and(|value| {
                    value.as_str().is_none_or(|id| {
                        id.is_empty() || id.len() > 200 || id.chars().any(char::is_control)
                    })
                }) || function_map
                    .get(argument_key)
                    .is_some_and(|value| !value.is_object())
                    || (key == "functionResponse" && !function_map.contains_key(argument_key))
                {
                    return Err("invalid_input");
                }
            }
        }
    }
    Ok(())
}

fn validate_base64(value: &Value) -> Result<(), &'static str> {
    let encoded = value
        .as_str()
        .filter(|value| !value.is_empty())
        .ok_or("invalid_input")?;
    base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .map_err(|_| "invalid_input")?;
    Ok(())
}

fn validate_generation(config: &Value) -> Result<(), &'static str> {
    let config_map = object_fields(
        config,
        &[
            "candidateCount",
            "maxOutputTokens",
            "temperature",
            "topP",
            "topK",
            "stopSequences",
            "responseMimeType",
            "responseSchema",
            "responseJsonSchema",
            "thinkingConfig",
        ],
    )?;
    if config_map
        .get("candidateCount")
        .is_some_and(|value| value.as_u64() != Some(1))
    {
        return Err("unsupported_format");
    }
    for key in ["maxOutputTokens", "topK"] {
        if config_map.get(key).is_some_and(|value| {
            value
                .as_u64()
                .is_none_or(|count| count == 0 || count > i32::MAX as u64)
        }) {
            return Err("invalid_input");
        }
    }
    for (key, maximum) in [("temperature", 2.0), ("topP", 1.0)] {
        if config_map.get(key).is_some_and(|value| {
            value
                .as_f64()
                .is_none_or(|number| !number.is_finite() || !(0.0..=maximum).contains(&number))
        }) {
            return Err("invalid_input");
        }
    }
    if let Some(stop) = config_map.get("stopSequences") {
        let stop_list = stop.as_array().ok_or("invalid_input")?;
        if stop_list.len() > 5
            || stop_list
                .iter()
                .any(|value| value.as_str().is_none_or(str::is_empty))
        {
            return Err("invalid_input");
        }
    }
    if config_map
        .get("responseMimeType")
        .is_some_and(|value| !matches!(value.as_str(), Some("text/plain" | "application/json")))
    {
        return Err("unsupported_format");
    }
    if config_map.contains_key("responseSchema") && config_map.contains_key("responseJsonSchema") {
        return Err("invalid_input");
    }
    for key in ["responseSchema", "responseJsonSchema"] {
        if config_map.get(key).is_some_and(|value| {
            !value.is_object()
                || config_map.get("responseMimeType").and_then(Value::as_str)
                    != Some("application/json")
        }) {
            return Err("invalid_input");
        }
    }
    if let Some(thinking) = config_map.get("thinkingConfig") {
        let thinking_map = object_fields(
            thinking,
            &["thinkingBudget", "includeThoughts", "thinkingLevel"],
        )?;
        if thinking_map.get("thinkingBudget").is_some_and(|value| {
            value
                .as_i64()
                .is_none_or(|count| !(-1..=i64::from(i32::MAX)).contains(&count))
        }) || thinking_map
            .get("includeThoughts")
            .is_some_and(|value| !value.is_boolean())
            || thinking_map.get("thinkingLevel").is_some_and(|value| {
                !matches!(value.as_str(), Some("MINIMAL" | "LOW" | "MEDIUM" | "HIGH"))
            })
            || (thinking_map.contains_key("thinkingBudget")
                && thinking_map.contains_key("thinkingLevel"))
        {
            return Err("invalid_input");
        }
    }
    Ok(())
}
