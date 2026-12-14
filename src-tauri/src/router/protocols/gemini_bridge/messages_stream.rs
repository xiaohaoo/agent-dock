use super::{MAX_BODY_BYTES, MAX_CONTENT_BLOCKS, fields, valid_id, valid_name};
use crate::{
    domain::{Protocol, billing::ResponseMeasurement},
    router::protocols::anthropic_messages::MessagesObserver,
};
use serde_json::{Value, json};

struct Block {
    content: Value,
    text: String,
    arguments: String,
    is_closed: bool,
}

/// 原生观察器核对生命周期和用量；本层仅转换已登记的文本与对象参数。
#[derive(Default)]
pub(crate) struct GeminiMessagesEncoder {
    observer: MessagesObserver,
    response_id: Option<String>,
    model: Option<String>,
    block_list: Vec<Block>,
    stop_reason: Option<String>,
    content_bytes: usize,
    delta_count: usize,
    has_tools: bool,
    has_finished: bool,
}

impl GeminiMessagesEncoder {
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

    fn text_event(&self, text: &str) -> Result<Option<Vec<u8>>, &'static str> {
        if text.is_empty() {
            return Ok(None);
        }
        super::stream::event(&json!({"responseId":self.response_id,"modelVersion":self.model,"candidates":[{"index":0,"content":{"role":"model","parts":[{"text":text}]}}]})).map(Some)
    }

    fn usage(usage: Option<&Value>) -> Result<(), &'static str> {
        let Some(usage) = usage.filter(|value| !value.is_null()) else {
            return Ok(());
        };
        fields(
            usage,
            &[
                "input_tokens",
                "output_tokens",
                "cache_read_input_tokens",
                "cache_creation_input_tokens",
                "cache_creation",
                "service_tier",
                "speed",
            ],
        )?;
        if let Some(creation) = usage.get("cache_creation").filter(|value| !value.is_null()) {
            fields(
                creation,
                &["ephemeral_5m_input_tokens", "ephemeral_1h_input_tokens"],
            )?;
        }
        Ok(())
    }

    fn observe(&mut self, value: &Value) -> Result<Option<Vec<u8>>, &'static str> {
        match value["type"].as_str().ok_or("parse_failed")? {
            "message_start" => {
                fields(value, &["type", "message"])?;
                let message = &value["message"];
                fields(
                    message,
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
                Self::usage(message.get("usage"))?;
                let id = message["id"].as_str().ok_or("parse_failed")?;
                let model = message["model"].as_str().ok_or("parse_failed")?;
                self.budget(id.len() + model.len())?;
                self.response_id = Some(id.to_owned());
                self.model = Some(model.to_owned());
            }
            "content_block_start" => {
                fields(value, &["type", "index", "content_block"])?;
                if value["index"].as_u64() != Some(self.block_list.len() as u64) {
                    return Err("parse_failed");
                }
                if self.block_list.len() >= MAX_CONTENT_BLOCKS {
                    return Err("body_too_large");
                }
                let block = &value["content_block"];
                self.budget(serde_json::to_vec(block).map_err(|_| "parse_failed")?.len())?;
                let text = match block["type"].as_str() {
                    Some("text") => {
                        fields(block, &["type", "text"])?;
                        if self.has_tools || self.block_list.iter().any(|block| !block.is_closed) {
                            return Err("unsupported_format");
                        }
                        Some(block["text"].as_str().ok_or("parse_failed")?)
                    }
                    Some("tool_use") => {
                        fields(block, &["type", "id", "name", "input"])?;
                        if !block["id"].as_str().is_some_and(valid_id)
                            || !block["name"].as_str().is_some_and(valid_name)
                            || self
                                .block_list
                                .iter()
                                .any(|block| block.content["type"] == "text" && !block.is_closed)
                        {
                            return Err("unsupported_format");
                        }
                        self.has_tools = true;
                        None
                    }
                    _ => return Err("unsupported_format"),
                };
                self.block_list.push(Block {
                    content: block.clone(),
                    text: text.unwrap_or_default().to_owned(),
                    arguments: String::new(),
                    is_closed: false,
                });
                if let Some(text) = text {
                    return self.text_event(text);
                }
            }
            "content_block_delta" => {
                fields(value, &["type", "index", "delta"])?;
                let delta = &value["delta"];
                let kind = delta["type"].as_str().ok_or("parse_failed")?;
                let key = match kind {
                    "text_delta" => "text",
                    "input_json_delta" => "partial_json",
                    _ => return Err("unsupported_format"),
                };
                fields(delta, &["type", key])?;
                let text = delta[key].as_str().ok_or("parse_failed")?;
                if !text.is_empty() {
                    self.delta_count += 1;
                    if self.delta_count > MAX_CONTENT_BLOCKS {
                        return Err("body_too_large");
                    }
                }
                self.budget(text.len())?;
                let index = usize::try_from(value["index"].as_u64().ok_or("parse_failed")?)
                    .map_err(|_| "parse_failed")?;
                let block = self.block_list.get_mut(index).ok_or("parse_failed")?;
                if block.is_closed {
                    return Err("parse_failed");
                }
                if kind == "text_delta" {
                    if block.content["type"] != "text" || self.has_tools {
                        return Err("unsupported_format");
                    }
                    block.text.push_str(text);
                    return self.text_event(text);
                }
                if block.content["type"] != "tool_use" {
                    return Err("parse_failed");
                }
                block.arguments.push_str(text);
            }
            "content_block_stop" => {
                fields(value, &["type", "index"])?;
                let index = usize::try_from(value["index"].as_u64().ok_or("parse_failed")?)
                    .map_err(|_| "parse_failed")?;
                let block = self.block_list.get_mut(index).ok_or("parse_failed")?;
                if block.is_closed {
                    return Err("parse_failed");
                }
                if !block.arguments.is_empty() {
                    let input: Value =
                        serde_json::from_str(&block.arguments).map_err(|_| "parse_failed")?;
                    if !input.is_object() {
                        return Err("parse_failed");
                    }
                    block.content["input"] = input;
                }
                block.is_closed = true;
            }
            "message_delta" => {
                fields(value, &["type", "delta", "usage"])?;
                fields(&value["delta"], &["stop_reason", "stop_sequence"])?;
                Self::usage(value.get("usage"))?;
                if value["delta"]
                    .get("stop_sequence")
                    .is_some_and(|value| !value.is_null())
                {
                    return Err("unsupported_format");
                }
                if let Some(reason) = value["delta"]["stop_reason"].as_str() {
                    match reason {
                        "end_turn" if !self.has_tools => {}
                        "tool_use" if self.has_tools => {}
                        "max_tokens" => {}
                        "refusal" => return Err("upstream_rejected"),
                        _ => return Err("unsupported_format"),
                    }
                    self.stop_reason = Some(reason.to_owned());
                }
            }
            "message_stop" => {
                fields(value, &["type"])?;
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
            if let Some(frame) = self.observe(&value)? {
                output_list.push(frame);
            }
        }
        Ok((has_event, output_list))
    }

    pub(crate) fn finish(&mut self) -> Result<Vec<Vec<u8>>, &'static str> {
        if self.has_finished
            || self.stop_reason.is_none()
            || self.block_list.iter().any(|block| !block.is_closed)
        {
            return Err("parse_failed");
        }
        self.observer.finish()?;
        for block in &mut self.block_list {
            if block.content["type"] == "text" {
                block.content["text"] = json!(block.text);
            }
        }
        // 用原生观察器的最终快照重建，不能把起始输出下界当作最终用量。
        let usage = self.observer.measurement().usage;
        let content_list: Vec<&Value> =
            self.block_list.iter().map(|block| &block.content).collect();
        let response = json!({"id":self.response_id,"type":"message","role":"assistant","model":self.model,"content":content_list,"stop_reason":self.stop_reason,"stop_sequence":null,"usage":{"input_tokens":usage.input_tokens,"output_tokens":usage.output_tokens,"cache_read_input_tokens":usage.cache_read_tokens,"cache_creation_input_tokens":usage.cache_write_tokens}});
        let (mut converted, _) = super::encode_json(&Protocol::AnthropicMessages, &response)?;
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
