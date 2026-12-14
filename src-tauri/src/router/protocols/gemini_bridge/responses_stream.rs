use super::{MAX_BODY_BYTES, MAX_CONTENT_BLOCKS, fields, valid_id, valid_name};
use crate::{
    domain::{Protocol, billing::ResponseMeasurement},
    router::protocols::openai_responses::ResponsesUsageObserver,
};
use serde_json::{Value, json};
use std::collections::BTreeSet;

#[derive(Default)]
struct TextState {
    text: String,
    is_text_done: bool,
    part: Option<Value>,
}

struct OutputItem {
    initial: Value,
    text_state_list: Vec<TextState>,
    arguments: String,
    is_arguments_done: bool,
    completed: Option<Value>,
}

/// 原生帧负责组帧与计量，本层核对增量、完成事件和最终快照。
#[derive(Default)]
pub(crate) struct GeminiResponsesEncoder {
    observer: ResponsesUsageObserver,
    response_id: Option<String>,
    model: Option<String>,
    item_list: Vec<OutputItem>,
    item_id_set: BTreeSet<String>,
    call_id_set: BTreeSet<String>,
    terminal: Option<Value>,
    content_bytes: usize,
    content_block_count: usize,
    delta_count: usize,
    has_finished: bool,
}

fn text_part(part: &Value) -> Result<&str, &'static str> {
    fields(part, &["type", "text"])?;
    if part["type"] != "output_text" {
        return Err("unsupported_format");
    }
    part["text"].as_str().ok_or("parse_failed")
}

impl GeminiResponsesEncoder {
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

    fn item(&mut self, value: &Value) -> Result<&mut OutputItem, &'static str> {
        let index = value["output_index"].as_u64().ok_or("parse_failed")?;
        let index = usize::try_from(index).map_err(|_| "parse_failed")?;
        let item = self.item_list.get_mut(index).ok_or("parse_failed")?;
        if item.completed.is_some()
            || value
                .get("item_id")
                .is_some_and(|id| id != &item.initial["id"])
        {
            return Err("parse_failed");
        }
        Ok(item)
    }

    fn observe(&mut self, value: &Value) -> Result<Option<Vec<u8>>, &'static str> {
        // 原生路径允许缺 sequence；跨协议状态机关联使用显式序号，不能猜测。
        value["sequence_number"].as_u64().ok_or("parse_failed")?;
        let kind = value["type"].as_str().ok_or("parse_failed")?;
        if matches!(
            kind,
            "response.created"
                | "response.in_progress"
                | "response.completed"
                | "response.incomplete"
        ) {
            fields(value, &["type", "sequence_number", "response"])?;
            let response = &value["response"];
            super::response::response_fields(response)?;
            self.response_id = Some(response["id"].as_str().ok_or("parse_failed")?.to_owned());
            self.model = Some(response["model"].as_str().ok_or("parse_failed")?.to_owned());
            if matches!(kind, "response.created" | "response.in_progress") {
                if !matches!(response["status"].as_str(), Some("queued" | "in_progress"))
                    || !response["output"].as_array().is_some_and(Vec::is_empty)
                    || response.get("usage").is_some_and(|usage| !usage.is_null())
                {
                    return Err("unsupported_format");
                }
            } else {
                let output_list = response["output"].as_array().ok_or("parse_failed")?;
                if output_list.len() != self.item_list.len()
                    || output_list
                        .iter()
                        .zip(&self.item_list)
                        .any(|(value, item)| item.completed.as_ref() != Some(value))
                {
                    return Err("parse_failed");
                }
                self.terminal = Some(response.clone());
            }
            return Ok(None);
        }
        if kind == "response.output_item.added" {
            fields(value, &["type", "sequence_number", "output_index", "item"])?;
            if value["output_index"].as_u64() != Some(self.item_list.len() as u64) {
                return Err("parse_failed");
            }
            if self.item_list.len() >= MAX_CONTENT_BLOCKS {
                return Err("body_too_large");
            }
            let item = &value["item"];
            let id = item["id"]
                .as_str()
                .filter(|id| valid_id(id))
                .ok_or("unsupported_format")?;
            if !self.item_id_set.insert(id.to_owned()) || item["status"] != "in_progress" {
                return Err("parse_failed");
            }
            self.budget(id.len())?;
            match item["type"].as_str() {
                Some("message") => {
                    fields(item, &["id", "type", "status", "role", "content"])?;
                    if item["role"] != "assistant"
                        || !item["content"].as_array().is_some_and(Vec::is_empty)
                        || !self.call_id_set.is_empty()
                        || self
                            .item_list
                            .last()
                            .is_some_and(|item| item.completed.is_none())
                    {
                        return Err("unsupported_format");
                    }
                }
                Some("function_call") => {
                    fields(
                        item,
                        &["id", "type", "status", "call_id", "name", "arguments"],
                    )?;
                    let call_id = item["call_id"]
                        .as_str()
                        .filter(|id| valid_id(id))
                        .ok_or("unsupported_format")?;
                    let name = item["name"]
                        .as_str()
                        .filter(|name| valid_name(name))
                        .ok_or("unsupported_format")?;
                    if item["arguments"] != ""
                        || !self.call_id_set.insert(call_id.to_owned())
                        || self.item_list.iter().any(|item| {
                            item.initial["type"] == "message" && item.completed.is_none()
                        })
                    {
                        return Err("parse_failed");
                    }
                    self.budget(call_id.len() + name.len())?;
                }
                _ => return Err("unsupported_format"),
            }
            self.item_list.push(OutputItem {
                initial: item.clone(),
                text_state_list: Vec::new(),
                arguments: String::new(),
                is_arguments_done: false,
                completed: None,
            });
            return Ok(None);
        }
        match kind {
            "response.content_part.added" | "response.content_part.done" => {
                fields(
                    value,
                    &[
                        "type",
                        "sequence_number",
                        "item_id",
                        "output_index",
                        "content_index",
                        "part",
                    ],
                )?;
                let text = text_part(&value["part"])?;
                let index = value["content_index"].as_u64().ok_or("parse_failed")?;
                let index = usize::try_from(index).map_err(|_| "parse_failed")?;
                if kind == "response.content_part.added" {
                    self.content_block_count += 1;
                    if self.content_block_count > MAX_CONTENT_BLOCKS {
                        return Err("body_too_large");
                    }
                }
                let item = self.item(value)?;
                if item.initial["type"] != "message" || value["item_id"] != item.initial["id"] {
                    return Err("parse_failed");
                }
                if kind == "response.content_part.added" {
                    if index != item.text_state_list.len()
                        || !text.is_empty()
                        || item
                            .text_state_list
                            .last()
                            .is_some_and(|state| state.part.is_none())
                    {
                        return Err("parse_failed");
                    }
                    item.text_state_list.push(TextState::default());
                } else {
                    let state = item.text_state_list.get_mut(index).ok_or("parse_failed")?;
                    if !state.is_text_done || state.part.is_some() || state.text != text {
                        return Err("parse_failed");
                    }
                    state.part = Some(value["part"].clone());
                }
            }
            "response.output_text.delta" | "response.output_text.done" => {
                fields(
                    value,
                    &[
                        "type",
                        "sequence_number",
                        "item_id",
                        "output_index",
                        "content_index",
                        if kind.ends_with("delta") {
                            "delta"
                        } else {
                            "text"
                        },
                    ],
                )?;
                let is_delta = kind.ends_with("delta");
                let text = value[if is_delta { "delta" } else { "text" }]
                    .as_str()
                    .ok_or("parse_failed")?;
                if is_delta && !text.is_empty() {
                    self.budget(text.len())?;
                    self.delta_count += 1;
                    if self.delta_count > MAX_CONTENT_BLOCKS {
                        return Err("body_too_large");
                    }
                }
                let index = value["content_index"].as_u64().ok_or("parse_failed")?;
                let index = usize::try_from(index).map_err(|_| "parse_failed")?;
                let item = self.item(value)?;
                if value["item_id"] != item.initial["id"] {
                    return Err("parse_failed");
                }
                let state = item.text_state_list.get_mut(index).ok_or("parse_failed")?;
                if state.is_text_done {
                    return Err("parse_failed");
                }
                if is_delta {
                    state.text.push_str(text);
                    if !text.is_empty() {
                        return Ok(Some(super::stream::event(
                            &json!({"responseId":self.response_id,"modelVersion":self.model,"candidates":[{"index":0,"content":{"role":"model","parts":[{"text":text}]}}]}),
                        )?));
                    }
                } else {
                    if state.text != text {
                        return Err("parse_failed");
                    }
                    state.is_text_done = true;
                }
            }
            "response.function_call_arguments.delta" | "response.function_call_arguments.done" => {
                let is_delta = kind.ends_with("delta");
                fields(
                    value,
                    &[
                        "type",
                        "sequence_number",
                        "item_id",
                        "output_index",
                        if is_delta { "delta" } else { "arguments" },
                    ],
                )?;
                let arguments = value[if is_delta { "delta" } else { "arguments" }]
                    .as_str()
                    .ok_or("parse_failed")?;
                if is_delta {
                    self.budget(arguments.len())?;
                    if !arguments.is_empty() {
                        self.delta_count += 1;
                        if self.delta_count > MAX_CONTENT_BLOCKS {
                            return Err("body_too_large");
                        }
                    }
                }
                let item = self.item(value)?;
                if item.initial["type"] != "function_call"
                    || item.is_arguments_done
                    || value["item_id"] != item.initial["id"]
                {
                    return Err("parse_failed");
                }
                if is_delta {
                    item.arguments.push_str(arguments);
                } else {
                    if item.arguments != arguments {
                        return Err("parse_failed");
                    }
                    let parsed: Value =
                        serde_json::from_str(arguments).map_err(|_| "parse_failed")?;
                    if !parsed.is_object() {
                        return Err("parse_failed");
                    }
                    item.is_arguments_done = true;
                }
            }
            "response.output_item.done" => {
                fields(value, &["type", "sequence_number", "output_index", "item"])?;
                let item = self.item(value)?;
                let completed = &value["item"];
                let mut expected = item.initial.clone();
                if !matches!(
                    completed["status"].as_str(),
                    Some("completed" | "incomplete")
                ) {
                    return Err("parse_failed");
                }
                expected["status"] = completed["status"].clone();
                if expected["type"] == "message" {
                    let part_list = item
                        .text_state_list
                        .iter()
                        .map(|state| state.part.clone().ok_or("parse_failed"))
                        .collect::<Result<Vec<_>, _>>()?;
                    expected["content"] = json!(part_list);
                } else {
                    if !item.is_arguments_done || completed["status"] != "completed" {
                        return Err("parse_failed");
                    }
                    expected["arguments"] = json!(item.arguments);
                }
                if expected != *completed {
                    return Err("parse_failed");
                }
                item.completed = Some(completed.clone());
            }
            _ => return Err("unsupported_format"),
        }
        Ok(None)
    }

    pub(crate) fn feed(&mut self, bytes: &[u8]) -> Result<(bool, Vec<Vec<u8>>), &'static str> {
        if self.has_finished {
            return Err("parse_failed");
        }
        let frame_list = self.observer.feed_for_conversion(bytes)?;
        let has_event = !frame_list.is_empty();
        let mut output_list = Vec::new();
        for frame in frame_list {
            let text = std::str::from_utf8(&frame).map_err(|_| "parse_failed")?;
            let body = text
                .lines()
                .filter_map(|line| {
                    line.strip_prefix("data:")
                        .map(|body| body.strip_prefix(' ').unwrap_or(body))
                })
                .collect::<Vec<_>>()
                .join("\n");
            let value: Value = serde_json::from_str(&body).map_err(|_| "parse_failed")?;
            if let Some(output) = self.observe(&value)? {
                output_list.push(output);
            }
        }
        Ok((has_event, output_list))
    }

    pub(crate) fn finish(&mut self) -> Result<Vec<Vec<u8>>, &'static str> {
        if self.has_finished {
            return Err("parse_failed");
        }
        self.observer.finish()?;
        let terminal = self.terminal.as_ref().ok_or("parse_failed")?;
        let (mut converted, _) = super::encode_json(&Protocol::OpenaiResponses, terminal)?;
        // 正文已实时发送；最终帧只携带完整函数、终态和已验证用量。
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
        let frame = super::stream::event(&converted)?;
        self.has_finished = true;
        Ok(vec![frame])
    }
}
