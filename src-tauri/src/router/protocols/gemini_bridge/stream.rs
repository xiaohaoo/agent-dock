use super::{MAX_BODY_BYTES, MAX_CONTENT_BLOCKS, fields, valid_id, valid_name};
use crate::{
    domain::{Protocol, billing::ResponseMeasurement},
    router::protocols::openai_chat::ChatUsageObserver,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

const MAX_EVENT_BYTES: usize = 1024 * 1024;

struct FunctionCall {
    id: String,
    name: String,
    arguments: String,
}

/// 文本实时发送；调用对象及成功终态只在完整上游流通过校验后发布。
pub(crate) struct GeminiChatEncoder {
    observer: ChatUsageObserver,
    response_id: Option<String>,
    model: Option<String>,
    text: String,
    call_map: BTreeMap<u64, FunctionCall>,
    call_id_set: BTreeSet<String>,
    finish_reason: Option<String>,
    usage: Option<Value>,
    content_bytes: usize,
    text_block_count: usize,
    has_finished: bool,
}

impl Default for GeminiChatEncoder {
    fn default() -> Self {
        Self {
            observer: ChatUsageObserver::new(true),
            response_id: None,
            model: None,
            text: String::new(),
            call_map: BTreeMap::new(),
            call_id_set: BTreeSet::new(),
            finish_reason: None,
            usage: None,
            content_bytes: 0,
            text_block_count: 0,
            has_finished: false,
        }
    }
}

pub(super) fn event(payload: &Value) -> Result<Vec<u8>, &'static str> {
    let mut frame = b"data: ".to_vec();
    frame.extend(serde_json::to_vec(payload).map_err(|_| "parse_failed")?);
    frame.extend_from_slice(b"\n\n");
    if frame.len() > MAX_EVENT_BYTES {
        return Err("body_too_large");
    }
    Ok(frame)
}

impl GeminiChatEncoder {
    pub(crate) fn measurement(&self) -> ResponseMeasurement {
        let mut measurement = self.observer.measurement();
        if !self.has_finished {
            measurement.usage = Default::default();
        }
        measurement
    }

    fn budget(&mut self, count: usize) -> Result<(), &'static str> {
        self.content_bytes = self
            .content_bytes
            .checked_add(count)
            .ok_or("body_too_large")?;
        if self.content_bytes > MAX_BODY_BYTES {
            return Err("body_too_large");
        }
        Ok(())
    }

    pub(crate) fn feed(&mut self, bytes: &[u8]) -> Result<(bool, Vec<Vec<u8>>), &'static str> {
        if self.has_finished {
            return Err("parse_failed");
        }
        let (has_event, frame_list) = self.observer.feed_for_conversion(bytes)?;
        let mut output_list = Vec::new();
        for frame in frame_list {
            let text = std::str::from_utf8(&frame).map_err(|_| "parse_failed")?;
            let body = text
                .lines()
                .filter_map(|line| line.strip_prefix("data: "))
                .collect::<Vec<_>>()
                .join("\n");
            let value: Value = serde_json::from_str(&body).map_err(|_| "parse_failed")?;
            fields(
                &value,
                &[
                    "id",
                    "object",
                    "model",
                    "created",
                    "choices",
                    "usage",
                    "system_fingerprint",
                    "service_tier",
                    "error",
                    "obfuscation",
                ],
            )?;
            let response_id = value["id"].as_str().ok_or("parse_failed")?;
            let model = value["model"].as_str().ok_or("parse_failed")?;
            if self
                .response_id
                .as_deref()
                .is_some_and(|known| known != response_id)
                || self.model.as_deref().is_some_and(|known| known != model)
            {
                return Err("parse_failed");
            }
            self.response_id = Some(response_id.to_owned());
            self.model = Some(model.to_owned());
            let choice_list = value["choices"].as_array().ok_or("parse_failed")?;
            if choice_list.is_empty() {
                let usage = &value["usage"];
                if self
                    .usage
                    .as_ref()
                    .is_some_and(|previous| previous != usage)
                {
                    return Err("parse_failed");
                }
                // 包括非零推理的细分在 EOF 前仍由最终 JSON 编码器检查。
                self.usage = Some(usage.clone());
                continue;
            }
            if choice_list.len() != 1 || choice_list[0]["index"].as_u64() != Some(0) {
                return Err("unsupported_format");
            }
            let choice = &choice_list[0];
            fields(choice, &["index", "delta", "finish_reason", "logprobs"])?;
            if choice.get("logprobs").is_some_and(|value| !value.is_null()) {
                return Err("unsupported_format");
            }
            let delta = &choice["delta"];
            fields(delta, &["role", "content", "tool_calls"])?;
            if delta
                .get("role")
                .is_some_and(|role| !role.is_null() && role != "assistant")
            {
                return Err("unsupported_format");
            }
            if let Some(content) = delta.get("content").filter(|value| !value.is_null()) {
                let content = content.as_str().ok_or("unsupported_format")?;
                if !content.is_empty() {
                    if !self.call_map.is_empty() {
                        return Err("unsupported_format");
                    }
                    self.budget(content.len())?;
                    self.text_block_count += 1;
                    if self.text_block_count > MAX_CONTENT_BLOCKS {
                        return Err("body_too_large");
                    }
                    self.text.push_str(content);
                    output_list.push(event(&json!({"responseId":self.response_id,"modelVersion":self.model,"candidates":[{"index":0,"content":{"role":"model","parts":[{"text":content}]}}]}))?);
                }
            }
            if let Some(call_list) = delta.get("tool_calls").filter(|value| !value.is_null()) {
                let mut index_set = BTreeSet::new();
                for call in call_list.as_array().ok_or("parse_failed")? {
                    fields(call, &["index", "id", "type", "function"])?;
                    let index = call["index"]
                        .as_u64()
                        .filter(|index| *index < MAX_CONTENT_BLOCKS as u64)
                        .ok_or("unsupported_format")?;
                    if !index_set.insert(index) {
                        return Err("parse_failed");
                    }
                    let function = &call["function"];
                    fields(function, &["name", "arguments"])?;
                    if !self.call_map.contains_key(&index) {
                        if index != self.call_map.len() as u64 {
                            return Err("parse_failed");
                        }
                        let id = call["id"]
                            .as_str()
                            .filter(|id| valid_id(id))
                            .ok_or("unsupported_format")?;
                        let name = function["name"]
                            .as_str()
                            .filter(|name| valid_name(name))
                            .ok_or("unsupported_format")?;
                        if call["type"] != "function" || !self.call_id_set.insert(id.to_owned()) {
                            return Err("parse_failed");
                        }
                        self.budget(id.len() + name.len())?;
                        self.call_map.insert(
                            index,
                            FunctionCall {
                                id: id.to_owned(),
                                name: name.to_owned(),
                                arguments: String::new(),
                            },
                        );
                    }
                    let stored = self.call_map.get(&index).ok_or("parse_failed")?;
                    if call
                        .get("id")
                        .is_some_and(|value| !value.is_null() && value.as_str() != Some(&stored.id))
                        || function.get("name").is_some_and(|value| {
                            !value.is_null() && value.as_str() != Some(&stored.name)
                        })
                        || call
                            .get("type")
                            .is_some_and(|value| !value.is_null() && value != "function")
                    {
                        return Err("parse_failed");
                    }
                    if let Some(arguments) =
                        function.get("arguments").filter(|value| !value.is_null())
                    {
                        let arguments = arguments.as_str().ok_or("parse_failed")?;
                        self.budget(arguments.len())?;
                        self.call_map
                            .get_mut(&index)
                            .ok_or("parse_failed")?
                            .arguments
                            .push_str(arguments);
                    }
                }
            }
            if self.text_block_count + self.call_map.len() > MAX_CONTENT_BLOCKS {
                return Err("body_too_large");
            }
            if let Some(reason) = choice["finish_reason"].as_str() {
                self.finish_reason = Some(reason.to_owned());
            }
        }
        Ok((has_event, output_list))
    }

    pub(crate) fn finish(&mut self) -> Result<Vec<Vec<u8>>, &'static str> {
        if self.has_finished {
            return Err("parse_failed");
        }
        self.observer.finish()?;
        let call_list: Vec<Value> = self.call_map.values().map(|call| json!({"id":call.id,"type":"function","function":{"name":call.name,"arguments":call.arguments}})).collect();
        let response = json!({"id":self.response_id,"object":"chat.completion","model":self.model,"choices":[{"index":0,"message":{"role":"assistant","content":self.text,"tool_calls":call_list},"finish_reason":self.finish_reason}],"usage":self.usage});
        let (mut converted, _) = super::encode_json(&Protocol::OpenaiChat, &response)?;
        // 文本已经实时发送，终帧只发布完整调用与终态，避免重复正文。
        let candidate = &mut converted["candidates"][0];
        candidate["content"]["parts"]
            .as_array_mut()
            .ok_or("parse_failed")?
            .retain(|part| part.get("functionCall").is_some());
        if candidate["content"]["parts"]
            .as_array()
            .is_some_and(Vec::is_empty)
        {
            candidate
                .as_object_mut()
                .ok_or("parse_failed")?
                .remove("content");
        }
        let frame = event(&converted)?;
        self.has_finished = true;
        Ok(vec![frame])
    }
}
