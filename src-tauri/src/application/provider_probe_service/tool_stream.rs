use crate::{
    domain::{CommandError, ErrorCode, Protocol, strict_json::StrictJSON},
    router::protocols::{
        adapters::{self, ProtocolStreamAdapter},
        anthropic_messages::MessagesObserver,
        gemini_native::GeminiObserver,
        openai_chat::ChatUsageObserver,
        openai_responses::ResponsesUsageObserver,
    },
};
use serde_json::{Value, json};

fn invalid() -> CommandError {
    CommandError::new(
        ErrorCode::ParseFailed,
        "流式工具诊断的分片、关联或完整终态无效",
    )
}

// 仅处理已收齐且受 1MiB 上限约束的诊断响应，传输完整性仍由原生观察器负责。
fn frames(bytes: &[u8]) -> Result<Vec<Value>, CommandError> {
    let body = std::str::from_utf8(bytes)
        .map_err(|_| invalid())?
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    let mut value_list = Vec::new();
    for frame in body.split("\n\n") {
        let payload = frame
            .lines()
            .filter_map(|line| {
                line.strip_prefix("data:")
                    .map(|value| value.strip_prefix(' ').unwrap_or(value))
            })
            .collect::<Vec<_>>()
            .join("\n");
        if payload.is_empty() || payload == "[DONE]" {
            continue;
        }
        let StrictJSON(value) = serde_json::from_str(&payload).map_err(|_| invalid())?;
        value_list.push(value);
    }
    Ok(value_list)
}

fn reject_unpreserved(value: &Value) -> Result<(), CommandError> {
    match value {
        Value::Object(fields) => {
            if fields.iter().any(|(key, value)| {
                matches!(
                    key.as_str(),
                    "thoughtSignature" | "signature" | "encrypted_content"
                ) || (key == "thought" && value == true)
                    || (matches!(key.as_str(), "reasoning_content" | "refusal") && !value.is_null())
                    || (key == "type"
                        && value.as_str().is_some_and(|kind| {
                            kind.contains("thinking")
                                || kind.contains("reasoning")
                                || kind.contains("refusal")
                                || kind == "signature_delta"
                        }))
            }) {
                return Err(invalid());
            }
            for value in fields.values() {
                reject_unpreserved(value)?;
            }
        }
        Value::Array(items) => {
            for value in items {
                reject_unpreserved(value)?;
            }
        }
        _ => {}
    }
    Ok(())
}

pub(crate) fn message(
    protocol: &Protocol,
    model: &str,
    bytes: &[u8],
) -> Result<Vec<u8>, CommandError> {
    if bytes.len() > 1024 * 1024 {
        return Err(invalid());
    }
    let native_frames = frames(bytes)?;
    for value in &native_frames {
        reject_unpreserved(value)?;
    }
    match protocol {
        Protocol::OpenaiChat => {
            let mut observer = ChatUsageObserver::new(true);
            observer
                .feed(bytes)
                .and_then(|_| observer.finish())
                .map_err(|_| invalid())?;
        }
        Protocol::OpenaiResponses => {
            let mut observer = ResponsesUsageObserver::default();
            observer
                .feed(bytes)
                .and_then(|_| observer.finish())
                .map_err(|_| invalid())?;
        }
        Protocol::AnthropicMessages => {
            let mut observer = MessagesObserver::default();
            observer
                .feed(bytes)
                .and_then(|_| observer.finish())
                .map_err(|_| invalid())?;
            // 既有适配器输出参数增量；不允许初始 input 被忽略后改变调用含义。
            if native_frames.iter().any(|value| {
                value["type"] == "content_block_start"
                    && ((value["content_block"]["type"] == "tool_use"
                        && value["content_block"]["input"] != json!({}))
                        || (value["content_block"]["type"] == "text"
                            && value["content_block"]["text"] != ""))
            }) {
                return Err(invalid());
            }
        }
        Protocol::GeminiNative => {
            let mut observer = GeminiObserver::default();
            observer
                .feed(bytes)
                .and_then(|_| observer.finish())
                .map_err(|_| invalid())?;
            if observer.is_rejected() {
                return Err(invalid());
            }
        }
    }
    let chunk_list = if *protocol == Protocol::OpenaiChat {
        native_frames.clone()
    } else {
        let mut adapter = ProtocolStreamAdapter::new(protocol.clone(), model.to_owned());
        let mut output = adapter.feed(bytes).map_err(|_| invalid())?;
        output.extend(adapter.finish().map_err(|_| invalid())?);
        frames(&output.concat())?
    };
    let response = collect(&chunk_list)?;
    if *protocol == Protocol::OpenaiResponses {
        let terminal = native_frames
            .iter()
            .find(|value| value["type"] == "response.completed")
            .ok_or_else(invalid)?;
        let snapshot = adapters::decode_response(protocol, &terminal["response"], model)
            .map_err(|_| invalid())?;
        // 完成快照不能掩盖增量缺失、篡改、重复或调用身份变更。
        if response["choices"] != snapshot["choices"] {
            return Err(invalid());
        }
        if response["choices"][0]["message"]["tool_calls"].is_array() {
            let item = terminal["response"]["output"]
                .as_array()
                .and_then(|items| items.iter().find(|item| item["type"] == "function_call"))
                .ok_or_else(invalid)?;
            let id = item["id"]
                .as_str()
                .filter(|id| !id.is_empty())
                .ok_or_else(invalid)?;
            let mut added = false;
            let mut arguments_done = false;
            let mut item_done = false;
            for frame in &native_frames {
                match frame["type"].as_str() {
                    Some("response.output_item.added")
                        if frame["item"]["type"] == "function_call" =>
                    {
                        if added
                            || frame["output_index"] != 0
                            || frame["item"]["id"] != id
                            || frame["item"]["call_id"] != item["call_id"]
                            || frame["item"]["name"] != item["name"]
                            || frame["item"]["arguments"] != ""
                        {
                            return Err(invalid());
                        }
                        added = true;
                    }
                    Some(
                        "response.function_call_arguments.delta"
                        | "response.function_call_arguments.done",
                    ) => {
                        if !added
                            || arguments_done
                            || frame["item_id"] != id
                            || frame["output_index"] != 0
                        {
                            return Err(invalid());
                        }
                        if frame["type"] == "response.function_call_arguments.done" {
                            if frame["arguments"] != item["arguments"] {
                                return Err(invalid());
                            }
                            arguments_done = true;
                        }
                    }
                    Some("response.output_item.done")
                        if frame["item"]["type"] == "function_call" =>
                    {
                        if !arguments_done
                            || item_done
                            || frame["output_index"] != 0
                            || frame["item"] != *item
                        {
                            return Err(invalid());
                        }
                        item_done = true;
                    }
                    _ => {}
                }
            }
            if !item_done {
                return Err(invalid());
            }
        } else {
            let items = terminal["response"]["output"]
                .as_array()
                .filter(|items| items.len() == 1)
                .ok_or_else(invalid)?;
            let item = &items[0];
            let id = item["id"]
                .as_str()
                .filter(|id| !id.is_empty())
                .ok_or_else(invalid)?;
            let content = item["content"]
                .as_array()
                .filter(|items| items.len() == 1)
                .ok_or_else(invalid)?;
            if item["type"] != "message"
                || item["role"] != "assistant"
                || content[0]["type"] != "output_text"
            {
                return Err(invalid());
            }
            let mut added = false;
            let mut text_done = false;
            let mut item_done = false;
            for frame in &native_frames {
                match frame["type"].as_str() {
                    Some("response.output_item.added") => {
                        if added
                            || frame["output_index"] != 0
                            || frame["item"]["id"] != id
                            || frame["item"]["type"] != "message"
                            || frame["item"]["role"] != "assistant"
                        {
                            return Err(invalid());
                        }
                        added = true;
                    }
                    Some("response.output_text.delta" | "response.output_text.done") => {
                        if !added
                            || text_done
                            || frame["item_id"] != id
                            || frame["output_index"] != 0
                            || frame["content_index"] != 0
                        {
                            return Err(invalid());
                        }
                        if frame["type"] == "response.output_text.done" {
                            if frame["text"] != content[0]["text"] {
                                return Err(invalid());
                            }
                            text_done = true;
                        }
                    }
                    Some("response.output_item.done") => {
                        if !text_done
                            || item_done
                            || frame["output_index"] != 0
                            || frame["item"] != *item
                        {
                            return Err(invalid());
                        }
                        item_done = true;
                    }
                    _ => {}
                }
            }
            if !item_done {
                return Err(invalid());
            }
        }
    }
    serde_json::to_vec(&response).map_err(|_| invalid())
}

fn collect(chunk_list: &[Value]) -> Result<Value, CommandError> {
    let mut text = String::new();
    let mut tool_call: Option<(u64, Value)> = None;
    let mut finish = None;
    let mut identity: Option<(&str, &str)> = None;
    let mut has_role = false;
    for chunk in chunk_list {
        let current = (
            chunk["id"].as_str().ok_or_else(invalid)?,
            chunk["model"].as_str().ok_or_else(invalid)?,
        );
        if identity.is_some_and(|known| known != current) {
            return Err(invalid());
        }
        identity = Some(current);
        let choices = chunk["choices"].as_array().ok_or_else(invalid)?;
        if choices.is_empty() {
            continue;
        }
        if choices.len() != 1 || choices[0]["index"] != 0 || finish.is_some() {
            return Err(invalid());
        }
        let choice = &choices[0];
        let delta = choice["delta"].as_object().ok_or_else(invalid)?;
        if delta.keys().any(|key| {
            !matches!(
                key.as_str(),
                "role" | "content" | "tool_calls" | "refusal" | "reasoning_content"
            )
        }) {
            return Err(invalid());
        }
        reject_unpreserved(&choice["delta"])?;
        if let Some(role) = delta.get("role") {
            if role != "assistant" {
                return Err(invalid());
            }
            has_role = true;
        }
        if let Some(content) = delta.get("content").filter(|value| !value.is_null()) {
            text.push_str(content.as_str().ok_or_else(invalid)?);
        }
        if let Some(calls) = delta.get("tool_calls").filter(|value| !value.is_null()) {
            let calls = calls.as_array().ok_or_else(invalid)?;
            if calls.len() != 1 {
                return Err(invalid());
            }
            let call = &calls[0];
            if call.as_object().is_none_or(|fields| {
                fields
                    .keys()
                    .any(|key| !matches!(key.as_str(), "index" | "id" | "type" | "function"))
            }) {
                return Err(invalid());
            }
            let index = call["index"]
                .as_u64()
                .filter(|index| *index < 128)
                .ok_or_else(invalid)?;
            let function = call["function"].as_object().ok_or_else(invalid)?;
            if function
                .keys()
                .any(|key| !matches!(key.as_str(), "name" | "arguments"))
            {
                return Err(invalid());
            }
            if tool_call.is_none() {
                let id = call["id"]
                    .as_str()
                    .filter(|id| !id.is_empty())
                    .ok_or_else(invalid)?;
                let name = function
                    .get("name")
                    .and_then(Value::as_str)
                    .filter(|name| !name.is_empty())
                    .ok_or_else(invalid)?;
                if call["type"] != "function" {
                    return Err(invalid());
                }
                tool_call = Some((
                    index,
                    json!({"id":id,"type":"function","function":{"name":name,"arguments":""}}),
                ));
            } else if call.get("id").is_some()
                || call.get("type").is_some()
                || function.get("name").is_some()
            {
                return Err(invalid());
            }
            let (known, assembled) = tool_call.as_mut().ok_or_else(invalid)?;
            if *known != index {
                return Err(invalid());
            }
            if let Some(arguments) = function.get("arguments") {
                let Value::String(accumulated) = &mut assembled["function"]["arguments"] else {
                    return Err(invalid());
                };
                accumulated.push_str(arguments.as_str().ok_or_else(invalid)?);
            }
        }
        if let Some(reason) = choice.get("finish_reason").filter(|value| !value.is_null()) {
            finish = Some(
                reason
                    .as_str()
                    .filter(|reason| matches!(*reason, "stop" | "tool_calls"))
                    .ok_or_else(invalid)?,
            );
        }
    }
    if !has_role {
        return Err(invalid());
    }
    let (id, model) = identity.ok_or_else(invalid)?;
    let mut assistant = json!({"role":"assistant","content":(!text.is_empty()).then_some(text)});
    if let Some((_, call)) = tool_call {
        assistant["tool_calls"] = json!([call]);
    }
    Ok(
        json!({"id":id,"object":"chat.completion","model":model,"choices":[{"index":0,"message":assistant,"finish_reason":finish.ok_or_else(invalid)?}]}),
    )
}
