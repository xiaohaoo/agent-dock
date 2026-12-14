use crate::domain::billing::{ResponseMeasurement, UsageSnapshot};
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;

const MAX_EVENT_BYTES: usize = 1024 * 1024;

pub fn validate_request(payload: &Value) -> Result<(), &'static str> {
    let object = payload.as_object().ok_or("invalid_input")?;
    if !object
        .get("model")
        .and_then(Value::as_str)
        .is_some_and(valid_id)
        || object
            .get("stream")
            .is_some_and(|value| !value.is_boolean())
        || !object
            .get("input")
            .is_some_and(|value| value.is_string() || value.is_array())
    {
        return Err("invalid_input");
    }
    if ["previous_response_id", "conversation"]
        .iter()
        .any(|key| object.get(*key).is_some_and(|value| !value.is_null()))
        || object
            .get("background")
            .is_some_and(|value| !value.is_null() && value != &Value::Bool(false))
        || object
            .get("input")
            .and_then(Value::as_array)
            .is_some_and(|item_list| {
                item_list
                    .iter()
                    .any(|item| item.get("type").and_then(Value::as_str) == Some("item_reference"))
            })
    {
        return Err("unsupported_format");
    }
    Ok(())
}

fn valid_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 256
        && value.trim() == value
        && !value.chars().any(char::is_control)
}

#[derive(Deserialize)]
struct Usage {
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    total_tokens: Option<u64>,
    input_tokens_details: Option<InputDetails>,
    output_tokens_details: Option<OutputDetails>,
    #[serde(flatten)]
    extra_map: BTreeMap<String, Value>,
}
#[derive(Default, Deserialize)]
struct InputDetails {
    cached_tokens: Option<u64>,
    #[serde(flatten)]
    extra_map: BTreeMap<String, Value>,
}
#[derive(Default, Deserialize)]
struct OutputDetails {
    reasoning_tokens: Option<u64>,
    #[serde(flatten)]
    extra_map: BTreeMap<String, Value>,
}

impl Usage {
    fn normalize(self) -> Result<(UsageSnapshot, bool), &'static str> {
        let input = self.input_tokens_details.unwrap_or_default();
        let output = self.output_tokens_details.unwrap_or_default();
        if [
            self.input_tokens,
            self.output_tokens,
            self.total_tokens,
            input.cached_tokens,
            output.reasoning_tokens,
        ]
        .into_iter()
        .flatten()
        .any(|value| value > i64::MAX as u64)
            || matches!((self.input_tokens, self.output_tokens, self.total_tokens), (Some(left), Some(right), Some(total)) if left.checked_add(right) != Some(total))
            || matches!((self.input_tokens, input.cached_tokens), (Some(total), Some(cache)) if cache > total)
            || matches!((self.output_tokens, output.reasoning_tokens), (Some(total), Some(reasoning)) if reasoning > total)
        {
            return Err("parse_failed");
        }
        let unsupported = self
            .extra_map
            .values()
            .chain(input.extra_map.values())
            .chain(output.extra_map.values())
            .any(|value| !value.is_null());
        Ok((
            UsageSnapshot {
                input_tokens: self
                    .input_tokens
                    .zip(input.cached_tokens)
                    .map(|(total, cache)| total - cache),
                output_tokens: self.output_tokens,
                cache_read_tokens: input.cached_tokens,
                // 已核实的 Responses 计量没有独立 cache-write 费用类别。
                cache_write_tokens: Some(0),
            },
            unsupported,
        ))
    }
}

/// 客户端沿原生总量展示，内部普通输入与定价资格仍由原生观察器独立记录。
pub(crate) fn chat_usage(usage: Option<&Value>) -> Result<Option<Value>, &'static str> {
    let Some(usage) = usage.filter(|usage| !usage.is_null()) else {
        return Ok(None);
    };
    let usage: Usage = serde_json::from_value(usage.clone()).map_err(|_| "parse_failed")?;
    let cache = usage
        .input_tokens_details
        .as_ref()
        .and_then(|details| details.cached_tokens);
    let reasoning = usage
        .output_tokens_details
        .as_ref()
        .and_then(|details| details.reasoning_tokens);
    let has_usage = [
        usage.input_tokens,
        usage.output_tokens,
        usage.total_tokens,
        cache,
        reasoning,
    ]
    .into_iter()
    .any(|count| count.is_some());
    let projection = serde_json::json!({
        "prompt_tokens": usage.input_tokens,
        "completion_tokens": usage.output_tokens,
        "total_tokens": usage.total_tokens,
        "prompt_tokens_details": {"cached_tokens": cache, "cache_write_tokens": 0},
        "completion_tokens_details": {"reasoning_tokens": reasoning}
    });
    usage.normalize()?;
    Ok(has_usage.then_some(projection))
}

/// 同协议正文不重建内容块；完整组帧后再发布，避免泄露分块错误正文。
#[derive(Default)]
pub struct ResponsesUsageObserver {
    line_byte_array: Vec<u8>,
    frame_byte_array: Vec<u8>,
    event_byte_array: Vec<u8>,
    event_name: Option<String>,
    after_cr: bool,
    ended: bool,
    response_id: Option<String>,
    last_sequence: Option<u64>,
    measurement: ResponseMeasurement,
}

impl ResponsesUsageObserver {
    pub fn next_sequence(&self) -> u64 {
        self.last_sequence.map_or(0, |sequence| sequence + 1)
    }
    pub fn measurement(&self) -> ResponseMeasurement {
        self.measurement.clone()
    }

    fn identity(&mut self, response: &Value) -> Result<(), &'static str> {
        let id = response
            .get("id")
            .and_then(Value::as_str)
            .filter(|value| valid_id(value))
            .ok_or("parse_failed")?;
        let model = response
            .get("model")
            .and_then(Value::as_str)
            .filter(|value| valid_id(value))
            .ok_or("parse_failed")?;
        if response.get("object").and_then(Value::as_str) != Some("response")
            || self
                .response_id
                .as_deref()
                .is_some_and(|existing| existing != id)
            || self
                .measurement
                .actual_model
                .as_deref()
                .is_some_and(|existing| existing != model)
        {
            return Err("parse_failed");
        }
        self.response_id = Some(id.into());
        self.measurement.actual_model = Some(model.into());
        self.measurement.unsupported_pricing |= response
            .get("service_tier")
            .is_some_and(|tier| !tier.is_null() && tier.as_str() != Some("default"));
        Ok(())
    }

    pub fn observe_json(&mut self, response: &Value) -> Result<(), &'static str> {
        if self.ended {
            return Err("parse_failed");
        }
        self.identity(response)?;
        let status = response
            .get("status")
            .and_then(Value::as_str)
            .ok_or("parse_failed")?;
        if !matches!(status, "completed" | "failed" | "incomplete")
            || !response.get("output").is_some_and(Value::is_array)
        {
            return Err("parse_failed");
        }
        if let Some(usage) = response.get("usage").filter(|usage| !usage.is_null()) {
            let usage: Usage = serde_json::from_value(usage.clone()).map_err(|_| "parse_failed")?;
            let (usage, unsupported) = usage.normalize()?;
            self.measurement.usage = usage;
            self.measurement.unsupported_pricing |= unsupported;
        }
        self.measurement.unsupported_pricing |=
            response["output"].as_array().is_some_and(|item_list| {
                item_list.iter().any(|item| {
                    !matches!(
                        item["type"].as_str(),
                        Some("message" | "function_call" | "reasoning")
                    ) || item
                        .get("content")
                        .and_then(Value::as_array)
                        .is_some_and(|part_list| {
                            part_list.iter().any(|part| {
                                !matches!(part["type"].as_str(), Some("output_text" | "refusal"))
                            })
                        })
                })
            });
        self.ended = true;
        if status != "completed" || response.get("error").is_some_and(|error| !error.is_null()) {
            return Err("upstream_rejected");
        }
        Ok(())
    }

    pub(crate) fn observe_json_for_conversion(
        &mut self,
        response: &Value,
    ) -> Result<(), &'static str> {
        match self.observe_json(response) {
            Err("upstream_rejected")
                if self.ended
                    && response["status"] == "incomplete"
                    && matches!(
                        response["incomplete_details"]["reason"].as_str(),
                        Some("max_output_tokens" | "content_filter")
                    )
                    && response.get("error").is_none_or(Value::is_null) =>
            {
                Ok(())
            }
            outcome => outcome,
        }
    }

    fn observe_event(&mut self, value: &Value) -> Result<(), &'static str> {
        if self.ended {
            return Err("parse_failed");
        }
        let kind = value
            .get("type")
            .and_then(Value::as_str)
            .ok_or("parse_failed")?;
        if self.event_name.as_deref().is_some_and(|name| name != kind) {
            return Err("parse_failed");
        }
        if let Some(sequence) = value.get("sequence_number") {
            let sequence = sequence.as_u64().ok_or("parse_failed")?;
            if sequence > i64::MAX as u64
                || self
                    .last_sequence
                    .is_some_and(|previous| sequence <= previous)
            {
                return Err("parse_failed");
            }
            self.last_sequence = Some(sequence);
        }
        if kind == "error" {
            return Err("upstream_rejected");
        }
        if !matches!(
            kind,
            "response.created"
                | "response.in_progress"
                | "response.completed"
                | "response.failed"
                | "response.incomplete"
                | "response.output_item.added"
                | "response.output_item.done"
                | "response.content_part.added"
                | "response.content_part.done"
                | "response.output_text.delta"
                | "response.output_text.done"
                | "response.refusal.delta"
                | "response.refusal.done"
                | "response.function_call_arguments.delta"
                | "response.function_call_arguments.done"
                | "response.reasoning_text.delta"
                | "response.reasoning_text.done"
                | "response.reasoning_summary_text.delta"
                | "response.reasoning_summary_text.done"
                | "response.reasoning_summary_part.added"
                | "response.reasoning_summary_part.done"
        ) {
            return Err("unsupported_format");
        }
        if value.get("error").is_some_and(|error| !error.is_null())
            || (!matches!(
                kind,
                "response.completed" | "response.failed" | "response.incomplete"
            ) && value
                .get("response")
                .and_then(|response| response.get("error"))
                .is_some_and(|error| !error.is_null()))
        {
            return Err("upstream_rejected");
        }
        if kind == "response.created" {
            if self.response_id.is_some()
                || !matches!(
                    value["response"]["status"].as_str(),
                    Some("in_progress" | "queued")
                )
            {
                return Err("parse_failed");
            }
            return self.identity(&value["response"]);
        }
        if self.response_id.is_none() {
            return Err("parse_failed");
        }
        if value
            .get("response_id")
            .is_some_and(|id| id.as_str() != self.response_id.as_deref())
        {
            return Err("parse_failed");
        }
        match kind {
            "response.completed" | "response.failed" | "response.incomplete" => {
                if value["response"]["status"].as_str() != kind.strip_prefix("response.") {
                    return Err("parse_failed");
                }
                self.observe_json(&value["response"])
            }
            _ => {
                if let Some(response) = value.get("response") {
                    self.identity(response)?;
                }
                Ok(())
            }
        }
    }

    pub fn feed(&mut self, byte_array: &[u8]) -> Result<Vec<Vec<u8>>, &'static str> {
        self.feed_inner(byte_array, false, false)
    }

    pub(crate) fn feed_for_conversion(
        &mut self,
        byte_array: &[u8],
    ) -> Result<Vec<Vec<u8>>, &'static str> {
        self.feed_inner(byte_array, true, false)
    }

    pub(crate) fn feed_for_chat_conversion(
        &mut self,
        byte_array: &[u8],
    ) -> Result<Vec<Vec<u8>>, &'static str> {
        self.feed_inner(byte_array, true, true)
    }

    fn feed_inner(
        &mut self,
        byte_array: &[u8],
        allow_length: bool,
        allow_filter: bool,
    ) -> Result<Vec<Vec<u8>>, &'static str> {
        let mut output_list = Vec::new();
        for &byte in byte_array {
            if self.after_cr {
                self.after_cr = false;
                if byte == b'\n' {
                    continue;
                }
            }
            if byte == b'\r' || byte == b'\n' {
                self.after_cr = byte == b'\r';
                let line = std::mem::take(&mut self.line_byte_array);
                if line.is_empty() {
                    if !self.event_byte_array.is_empty() {
                        let value: Value = serde_json::from_slice(&self.event_byte_array)
                            .map_err(|_| "parse_failed")?;
                        match self.observe_event(&value) {
                            // 原生入口拒绝incomplete，Gemini只允许长度，Chat保留已支持的过滤终态。
                            Err("upstream_rejected")
                                if allow_length
                                    && self.ended
                                    && value["type"] == "response.incomplete"
                                    && value["response"]["status"] == "incomplete"
                                    && (value["response"]["incomplete_details"]["reason"]
                                        == "max_output_tokens"
                                        || (allow_filter
                                            && value["response"]["incomplete_details"]["reason"]
                                                == "content_filter"))
                                    && value.get("error").is_none_or(Value::is_null)
                                    && value["response"]
                                        .get("error")
                                        .is_none_or(Value::is_null) => {}
                            outcome => outcome?,
                        }
                        self.frame_byte_array.push(b'\n');
                        output_list.push(std::mem::take(&mut self.frame_byte_array));
                    } else if self.event_name.is_some() {
                        return Err("parse_failed");
                    }
                    self.frame_byte_array.clear();
                    self.event_byte_array.clear();
                    self.event_name = None;
                    continue;
                }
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

    pub fn finish(&self) -> Result<(), &'static str> {
        if !self.ended
            || !self.line_byte_array.is_empty()
            || !self.frame_byte_array.is_empty()
            || !self.event_byte_array.is_empty()
            || self.event_name.is_some()
        {
            return Err("parse_failed");
        }
        Ok(())
    }
}
