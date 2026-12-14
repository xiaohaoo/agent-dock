use super::request::{valid_identifier, valid_tool_name};
use crate::domain::billing::ResponseMeasurement;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

const MAX_EVENT_BYTES: usize = 1024 * 1024;
const MAX_CONTENT_BYTES: usize = 10 * 1024 * 1024;
const MAX_BLOCK_COUNT: usize = 1024;

enum ContentBlock {
    Text,
    Thinking {
        has_signature: bool,
    },
    RedactedThinking,
    ToolUse {
        initial_input: Value,
        argument_text: String,
    },
}

/// 只在完整事件校验后发布正文，message_stop 留待 EOF 校验后单独取出。
#[derive(Default)]
pub(crate) struct MessagesObserver {
    line_byte_array: Vec<u8>,
    frame_byte_array: Vec<u8>,
    event_byte_array: Vec<u8>,
    event_name: Option<String>,
    after_cr: bool,
    has_started: bool,
    has_stopped: bool,
    has_ended: bool,
    has_final_output_count: bool,
    content_bytes: usize,
    block_count: usize,
    active_block_map: BTreeMap<u64, ContentBlock>,
    call_id_set: BTreeSet<String>,
    terminal_frame: Option<Vec<u8>>,
    measurement: ResponseMeasurement,
}

fn string<'a>(value: &'a Value, key: &str) -> Result<&'a str, &'static str> {
    value.get(key).and_then(Value::as_str).ok_or("parse_failed")
}

fn count(value: &Value) -> Result<u64, &'static str> {
    value
        .as_u64()
        .filter(|count| *count <= i64::MAX as u64)
        .ok_or("parse_failed")
}

fn update_count(usage: &Value, key: &str, current: &mut Option<u64>) -> Result<(), &'static str> {
    if let Some(value) = usage.get(key).filter(|value| !value.is_null()) {
        let value = count(value)?;
        if current.is_some_and(|previous| value < previous) {
            return Err("parse_failed");
        }
        *current = Some(value);
    }
    Ok(())
}

impl MessagesObserver {
    pub(crate) fn measurement(&self) -> ResponseMeasurement {
        let mut measurement = self.measurement.clone();
        // 起始帧的输出计数只是累计下界，流中断时不能据此生成完整费用。
        if !self.has_ended || !self.has_final_output_count {
            measurement.usage.output_tokens = None;
        }
        measurement
    }

    fn observe_usage(&mut self, usage: Option<&Value>) -> Result<(), &'static str> {
        let Some(usage) = usage.filter(|value| !value.is_null()) else {
            return Ok(());
        };
        let object = usage.as_object().ok_or("parse_failed")?;
        let snapshot = &mut self.measurement.usage;
        // Messages 的 input_tokens 不含缓存读写；message_delta 是累计更正，不是增量相加。
        update_count(usage, "input_tokens", &mut snapshot.input_tokens)?;
        update_count(usage, "output_tokens", &mut snapshot.output_tokens)?;
        update_count(
            usage,
            "cache_read_input_tokens",
            &mut snapshot.cache_read_tokens,
        )?;
        update_count(
            usage,
            "cache_creation_input_tokens",
            &mut snapshot.cache_write_tokens,
        )?;
        [
            snapshot.input_tokens,
            snapshot.cache_read_tokens,
            snapshot.cache_write_tokens,
        ]
        .into_iter()
        .flatten()
        .try_fold(0_u64, |total, count| {
            total
                .checked_add(count)
                .filter(|total| *total <= i64::MAX as u64)
        })
        .ok_or("parse_failed")?;
        if let Some(creation) = usage.get("cache_creation").filter(|value| !value.is_null()) {
            creation.as_object().ok_or("parse_failed")?;
            let short = count(&creation["ephemeral_5m_input_tokens"])?;
            let long = count(&creation["ephemeral_1h_input_tokens"])?;
            let total = short
                .checked_add(long)
                .filter(|total| *total <= i64::MAX as u64)
                .ok_or("parse_failed")?;
            if snapshot
                .cache_write_tokens
                .is_some_and(|write| total != write)
            {
                return Err("parse_failed");
            }
            // 当前价格快照只有单一写缓存价，不能猜测不同 TTL 的费用。
            self.measurement.unsupported_pricing = true;
        }
        self.measurement.unsupported_pricing |= object.iter().any(|(key, value)| {
            if value.is_null() {
                return false;
            }
            match key.as_str() {
                "input_tokens"
                | "output_tokens"
                | "cache_read_input_tokens"
                | "cache_creation_input_tokens" => false,
                "service_tier" | "speed" => value != "standard",
                _ => true,
            }
        });
        Ok(())
    }

    fn identity(&mut self, message: &Value) -> Result<(), &'static str> {
        if message.get("error").is_some_and(|value| !value.is_null()) {
            return Err("upstream_rejected");
        }
        if message["type"] != "message"
            || message["role"] != "assistant"
            || !valid_identifier(string(message, "id")?)
            || !valid_identifier(string(message, "model")?)
        {
            return Err("parse_failed");
        }
        self.measurement.actual_model = Some(string(message, "model")?.to_owned());
        Ok(())
    }

    fn budget(&mut self, byte_count: usize) -> Result<(), &'static str> {
        self.content_bytes = self
            .content_bytes
            .checked_add(byte_count)
            .ok_or("body_too_large")?;
        if self.content_bytes > MAX_CONTENT_BYTES {
            return Err("body_too_large");
        }
        Ok(())
    }

    fn start_block(&mut self, index: u64, block: &Value) -> Result<(), &'static str> {
        if index != self.block_count as u64 || self.block_count >= MAX_BLOCK_COUNT {
            return Err(if self.block_count >= MAX_BLOCK_COUNT {
                "body_too_large"
            } else {
                "parse_failed"
            });
        }
        self.budget(serde_json::to_vec(block).map_err(|_| "parse_failed")?.len())?;
        let state = match string(block, "type")? {
            "text" => {
                string(block, "text")?;
                ContentBlock::Text
            }
            "thinking" => {
                string(block, "thinking")?;
                ContentBlock::Thinking {
                    has_signature: !string(block, "signature")?.is_empty(),
                }
            }
            "redacted_thinking" => {
                if string(block, "data")?.is_empty() {
                    return Err("parse_failed");
                }
                ContentBlock::RedactedThinking
            }
            "tool_use" => {
                let id = string(block, "id")?;
                if !valid_identifier(id)
                    || !valid_tool_name(string(block, "name")?)
                    || !block["input"].is_object()
                    || !self.call_id_set.insert(id.to_owned())
                {
                    return Err("parse_failed");
                }
                ContentBlock::ToolUse {
                    initial_input: block["input"].clone(),
                    argument_text: String::new(),
                }
            }
            _ => return Err("unsupported_format"),
        };
        self.block_count += 1;
        self.active_block_map.insert(index, state);
        Ok(())
    }

    fn stop_block(&mut self, index: u64) -> Result<(), &'static str> {
        match self.active_block_map.remove(&index).ok_or("parse_failed")? {
            ContentBlock::Thinking {
                has_signature: false,
            } => return Err("parse_failed"),
            ContentBlock::ToolUse {
                initial_input,
                argument_text,
            } if !argument_text.is_empty() => {
                if initial_input
                    .as_object()
                    .is_none_or(|object| !object.is_empty())
                    || !serde_json::from_str::<Value>(&argument_text)
                        .map_err(|_| "parse_failed")?
                        .is_object()
                {
                    return Err("parse_failed");
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn stop_reason(&mut self, delta: &Value) -> Result<(), &'static str> {
        let reason = string(delta, "stop_reason")?;
        if ![
            "end_turn",
            "max_tokens",
            "stop_sequence",
            "tool_use",
            "pause_turn",
            "refusal",
            "model_context_window_exceeded",
        ]
        .contains(&reason)
        {
            return Err("unsupported_format");
        }
        let sequence = delta.get("stop_sequence").filter(|value| !value.is_null());
        if (reason == "stop_sequence" && sequence.and_then(Value::as_str).is_none_or(str::is_empty))
            || (reason != "stop_sequence" && sequence.is_some())
            || (reason == "tool_use" && self.call_id_set.is_empty())
        {
            return Err("parse_failed");
        }
        Ok(())
    }

    pub(crate) fn observe_json(&mut self, message: &Value) -> Result<(), &'static str> {
        if self.has_started || self.has_ended {
            return Err("parse_failed");
        }
        self.identity(message)?;
        let block_list = message["content"].as_array().ok_or("parse_failed")?;
        for (index, block) in block_list.iter().enumerate() {
            self.start_block(index as u64, block)?;
            self.stop_block(index as u64)?;
        }
        self.stop_reason(message)?;
        self.observe_usage(message.get("usage"))?;
        self.has_started = true;
        self.has_stopped = true;
        self.has_ended = true;
        self.has_final_output_count = true;
        Ok(())
    }

    fn observe_event(&mut self, value: &Value) -> Result<bool, &'static str> {
        let kind = string(value, "type")?;
        if self.event_name.as_deref().is_some_and(|name| name != kind) {
            return Err("parse_failed");
        }
        if self.has_ended {
            return Err("parse_failed");
        }
        if kind == "error" || value.get("error").is_some_and(|value| !value.is_null()) {
            return Err("upstream_rejected");
        }
        if kind == "ping" {
            return Ok(false);
        }
        if kind == "message_start" {
            if self.has_started {
                return Err("parse_failed");
            }
            let message = &value["message"];
            self.identity(message)?;
            if message["content"]
                .as_array()
                .is_none_or(|list| !list.is_empty())
                || message
                    .get("stop_reason")
                    .is_some_and(|value| !value.is_null())
                || message
                    .get("stop_sequence")
                    .is_some_and(|value| !value.is_null())
            {
                return Err("parse_failed");
            }
            self.observe_usage(message.get("usage"))?;
            self.has_started = true;
            return Ok(true);
        }
        if !self.has_started {
            return Err("parse_failed");
        }
        if self.has_stopped && kind != "message_stop" {
            return Err("parse_failed");
        }
        match kind {
            "content_block_start" => {
                self.start_block(count(&value["index"])?, &value["content_block"])?
            }
            "content_block_delta" => {
                let index = count(&value["index"])?;
                let delta = &value["delta"];
                self.budget(serde_json::to_vec(delta).map_err(|_| "parse_failed")?.len())?;
                let block = self
                    .active_block_map
                    .get_mut(&index)
                    .ok_or("parse_failed")?;
                match (block, string(delta, "type")?) {
                    (ContentBlock::Text, "text_delta") => {
                        string(delta, "text")?;
                    }
                    (ContentBlock::Thinking { has_signature }, "thinking_delta") => {
                        if *has_signature {
                            return Err("parse_failed");
                        }
                        string(delta, "thinking")?;
                    }
                    (ContentBlock::Thinking { has_signature }, "signature_delta") => {
                        *has_signature |= !string(delta, "signature")?.is_empty();
                    }
                    (ContentBlock::ToolUse { argument_text, .. }, "input_json_delta") => {
                        argument_text.push_str(string(delta, "partial_json")?);
                    }
                    _ => return Err("unsupported_format"),
                }
            }
            "content_block_stop" => self.stop_block(count(&value["index"])?)?,
            "message_delta" => {
                if !self.active_block_map.is_empty() {
                    return Err("parse_failed");
                }
                let delta = &value["delta"];
                delta.as_object().ok_or("parse_failed")?;
                if delta
                    .get("stop_reason")
                    .is_some_and(|value| !value.is_null())
                {
                    self.stop_reason(delta)?;
                    self.has_stopped = true;
                }
                self.observe_usage(value.get("usage"))?;
                if self.has_stopped {
                    self.has_final_output_count = value
                        .get("usage")
                        .and_then(|usage| usage.get("output_tokens"))
                        .is_some_and(|value| !value.is_null());
                }
            }
            "message_stop" => {
                if !self.has_stopped || !self.active_block_map.is_empty() {
                    return Err("parse_failed");
                }
                self.has_ended = true;
            }
            _ => return Err("unsupported_format"),
        }
        Ok(true)
    }

    pub(crate) fn feed(&mut self, byte_array: &[u8]) -> Result<Vec<Vec<u8>>, &'static str> {
        self.feed_inner(byte_array, false)
    }

    pub(crate) fn feed_for_conversion(
        &mut self,
        byte_array: &[u8],
    ) -> Result<Vec<Vec<u8>>, &'static str> {
        self.feed_inner(byte_array, true)
    }

    fn feed_inner(
        &mut self,
        byte_array: &[u8],
        include_terminal: bool,
    ) -> Result<Vec<Vec<u8>>, &'static str> {
        let mut output_list = Vec::new();
        for &byte in byte_array {
            if self.after_cr {
                self.after_cr = false;
                if byte == b'\n' {
                    continue;
                }
            }
            if matches!(byte, b'\r' | b'\n') {
                self.after_cr = byte == b'\r';
                let line = std::mem::take(&mut self.line_byte_array);
                if line.is_empty() {
                    if !self.event_byte_array.is_empty() {
                        let value: Value = serde_json::from_slice(&self.event_byte_array)
                            .map_err(|_| "parse_failed")?;
                        let is_meaningful = self.observe_event(&value)?;
                        self.frame_byte_array.push(b'\n');
                        let frame = std::mem::take(&mut self.frame_byte_array);
                        if self.has_ended && !include_terminal {
                            self.terminal_frame = Some(frame);
                        } else if is_meaningful {
                            output_list.push(frame);
                        }
                    } else if self.event_name.is_some() {
                        return Err("parse_failed");
                    }
                    self.frame_byte_array.clear();
                    self.event_byte_array.clear();
                    self.event_name = None;
                    continue;
                }
                // 先核验 UTF-8，拒绝用未知 SSE 字段夹带损坏字节。
                std::str::from_utf8(&line).map_err(|_| "parse_failed")?;
                self.frame_byte_array.extend_from_slice(&line);
                self.frame_byte_array.push(b'\n');
                let (field, value) = line
                    .iter()
                    .position(|byte| *byte == b':')
                    .map_or((line.as_slice(), &[][..]), |index| {
                        (&line[..index], &line[index + 1..])
                    });
                let value = value.strip_prefix(b" ").unwrap_or(value);
                match field {
                    b"data" => {
                        if !self.event_byte_array.is_empty() {
                            self.event_byte_array.push(b'\n');
                        }
                        self.event_byte_array.extend_from_slice(value);
                    }
                    b"event" => {
                        if self.event_name.is_some() {
                            return Err("parse_failed");
                        }
                        self.event_name = Some(
                            std::str::from_utf8(value)
                                .map_err(|_| "parse_failed")?
                                .into(),
                        );
                    }
                    _ => {}
                }
            } else {
                self.line_byte_array.push(byte);
            }
            if self
                .line_byte_array
                .len()
                .saturating_add(self.frame_byte_array.len())
                > MAX_EVENT_BYTES
            {
                return Err("body_too_large");
            }
        }
        Ok(output_list)
    }

    pub(crate) fn finish(&mut self) -> Result<Vec<Vec<u8>>, &'static str> {
        if !self.has_ended
            || !self.line_byte_array.is_empty()
            || !self.frame_byte_array.is_empty()
            || !self.event_byte_array.is_empty()
            || self.event_name.is_some()
            || !self.active_block_map.is_empty()
        {
            return Err("parse_failed");
        }
        Ok(self.terminal_frame.take().into_iter().collect())
    }
}
