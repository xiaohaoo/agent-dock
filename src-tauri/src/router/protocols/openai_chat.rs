use crate::domain::billing::{ResponseMeasurement, UsageSnapshot};
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;

const MAX_EVENT_BYTES: usize = 1024 * 1024;
const MAX_JSON_BYTES: usize = 10 * 1024 * 1024;

#[cfg(test)]
mod tests;

#[derive(Deserialize)]
struct Envelope {
    id: String,
    object: String,
    model: String,
    choices: Vec<Choice>,
    usage: Option<ChatUsage>,
    service_tier: Option<String>,
    error: Option<Value>,
    obfuscation: Option<String>,
}
#[derive(Deserialize)]
struct Choice {
    index: u64,
    delta: Option<Value>,
    message: Option<Value>,
    finish_reason: Option<String>,
}
#[derive(Deserialize)]
struct ChatUsage {
    prompt_tokens: Option<u64>,
    completion_tokens: Option<u64>,
    total_tokens: Option<u64>,
    prompt_tokens_details: Option<TokenDetails>,
    completion_tokens_details: Option<TokenDetails>,
    #[serde(flatten)]
    extra_map: BTreeMap<String, Value>,
}
#[derive(Deserialize, Default)]
struct TokenDetails {
    cached_tokens: Option<u64>,
    cache_write_tokens: Option<u64>,
    audio_tokens: Option<u64>,
    reasoning_tokens: Option<u64>,
    accepted_prediction_tokens: Option<u64>,
    rejected_prediction_tokens: Option<u64>,
    image_tokens: Option<u64>,
    text_tokens: Option<u64>,
    #[serde(flatten)]
    extra_map: BTreeMap<String, Value>,
}

fn valid_id(value: &str) -> bool {
    !value.is_empty()
        && value.trim() == value
        && value.chars().count() <= 200
        && !value.chars().any(char::is_control)
}

impl ChatUsage {
    fn normalize(self) -> Result<(UsageSnapshot, bool), &'static str> {
        let prompt = self.prompt_tokens_details.unwrap_or_default();
        let completion = self.completion_tokens_details.unwrap_or_default();
        for value in [
            self.prompt_tokens,
            self.completion_tokens,
            self.total_tokens,
            prompt.cached_tokens,
            prompt.cache_write_tokens,
            prompt.audio_tokens,
            prompt.reasoning_tokens,
            prompt.accepted_prediction_tokens,
            prompt.rejected_prediction_tokens,
            prompt.image_tokens,
            prompt.text_tokens,
            completion.cached_tokens,
            completion.cache_write_tokens,
            completion.audio_tokens,
            completion.reasoning_tokens,
            completion.accepted_prediction_tokens,
            completion.rejected_prediction_tokens,
            completion.image_tokens,
            completion.text_tokens,
        ]
        .into_iter()
        .flatten()
        {
            if value > i64::MAX as u64 {
                return Err("parse_failed");
            }
        }
        if let (Some(input), Some(output), Some(total)) = (
            self.prompt_tokens,
            self.completion_tokens,
            self.total_tokens,
        ) {
            if input.checked_add(output) != Some(total) {
                return Err("parse_failed");
            }
        }
        if self.prompt_tokens.is_some_and(|total| {
            prompt.cached_tokens.is_some_and(|value| value > total)
                || prompt.cache_write_tokens.is_some_and(|value| value > total)
        }) {
            return Err("parse_failed");
        }
        let input_tokens = match (
            self.prompt_tokens,
            prompt.cached_tokens,
            prompt.cache_write_tokens,
        ) {
            (Some(total), Some(read), Some(write)) => Some(
                total
                    .checked_sub(read)
                    .and_then(|value| value.checked_sub(write))
                    .ok_or("parse_failed")?,
            ),
            _ => None,
        };
        let unsupported = self
            .extra_map
            .values()
            .chain(prompt.extra_map.values())
            .chain(completion.extra_map.values())
            .any(|value| !value.is_null())
            || prompt.audio_tokens.is_some_and(|value| value > 0)
            || completion.audio_tokens.is_some_and(|value| value > 0)
            || prompt.cache_write_tokens.is_some_and(|value| value > 0)
            || prompt.reasoning_tokens.is_some_and(|value| value > 0)
            || completion.cached_tokens.is_some_and(|value| value > 0)
            || completion.cache_write_tokens.is_some_and(|value| value > 0);
        Ok((
            UsageSnapshot {
                input_tokens,
                output_tokens: self.completion_tokens,
                cache_read_tokens: prompt.cached_tokens,
                cache_write_tokens: prompt.cache_write_tokens,
            },
            unsupported,
        ))
    }
}

pub fn validate_stream_options(payload: &Value) -> Result<bool, &'static str> {
    let Some(options) = payload
        .get("stream_options")
        .filter(|value| !value.is_null())
    else {
        return Ok(false);
    };
    if payload.get("stream").and_then(Value::as_bool) != Some(true) {
        return Err("invalid_input");
    }
    let option_map = options.as_object().ok_or("invalid_input")?;
    if option_map
        .keys()
        .any(|key| !matches!(key.as_str(), "include_usage" | "include_obfuscation"))
    {
        return Err("unsupported_format");
    }
    if option_map.values().any(|value| !value.is_boolean()) {
        return Err("invalid_input");
    }
    Ok(option_map
        .get("include_usage")
        .and_then(Value::as_bool)
        .unwrap_or(false))
}

// 事件边界与网络分块独立；转发入口复用相同校验，不保存历史正文。
pub struct ChatUsageObserver {
    is_stream: bool,
    byte_array: Vec<u8>,
    event_byte_array: Vec<u8>,
    after_cr: bool,
    ended: bool,
    response_id: Option<String>,
    choice_map: BTreeMap<u64, bool>,
    has_usage: bool,
    measurement: ResponseMeasurement,
}

impl ChatUsageObserver {
    pub fn new(is_stream: bool) -> Self {
        Self {
            is_stream,
            byte_array: Vec::new(),
            event_byte_array: Vec::new(),
            after_cr: false,
            ended: false,
            response_id: None,
            choice_map: BTreeMap::new(),
            has_usage: false,
            measurement: ResponseMeasurement::default(),
        }
    }
    pub fn measurement(&self) -> ResponseMeasurement {
        self.measurement.clone()
    }

    pub fn feed(&mut self, byte_array: &[u8]) -> Result<bool, &'static str> {
        if !self.is_stream {
            if self.byte_array.len().saturating_add(byte_array.len()) > MAX_JSON_BYTES {
                return Err("body_too_large");
            }
            self.byte_array.extend_from_slice(byte_array);
            return Ok(false);
        }
        self.feed_stream(byte_array, None, false, &mut Vec::new())
    }

    pub fn feed_for_client(
        &mut self,
        byte_array: &[u8],
        include_usage: bool,
    ) -> Result<(bool, Vec<Vec<u8>>), &'static str> {
        if !self.is_stream {
            return Err("parse_failed");
        }
        let mut output_list = Vec::new();
        let has_event =
            self.feed_stream(byte_array, Some(include_usage), false, &mut output_list)?;
        Ok((has_event, output_list))
    }

    // 转换器必须看到每一份原始用量细分，不能由客户端转发去重隐藏语义变化。
    pub(crate) fn feed_for_conversion(
        &mut self,
        byte_array: &[u8],
    ) -> Result<(bool, Vec<Vec<u8>>), &'static str> {
        if !self.is_stream {
            return Err("parse_failed");
        }
        let mut output_list = Vec::new();
        let has_event = self.feed_stream(byte_array, Some(true), true, &mut output_list)?;
        Ok((has_event, output_list))
    }

    fn feed_stream(
        &mut self,
        byte_array: &[u8],
        include_usage: Option<bool>,
        preserve_usage: bool,
        output_list: &mut Vec<Vec<u8>>,
    ) -> Result<bool, &'static str> {
        let mut has_event = false;
        for &byte in byte_array {
            if self.after_cr {
                self.after_cr = false;
                if byte == b'\n' {
                    continue;
                }
            }
            if byte == b'\r' || byte == b'\n' {
                self.after_cr = byte == b'\r';
                let line = std::mem::take(&mut self.byte_array);
                has_event |= self.line(&line, include_usage, preserve_usage, output_list)?;
            } else {
                if self.byte_array.len() + self.event_byte_array.len() >= MAX_EVENT_BYTES {
                    return Err("body_too_large");
                }
                self.byte_array.push(byte);
            }
        }
        Ok(has_event)
    }

    fn line(
        &mut self,
        line: &[u8],
        include_usage: Option<bool>,
        preserve_usage: bool,
        output_list: &mut Vec<Vec<u8>>,
    ) -> Result<bool, &'static str> {
        if line.is_empty() {
            if self.event_byte_array.is_empty() {
                return Ok(false);
            }
            let mut data = std::mem::take(&mut self.event_byte_array);
            data.pop();
            if self.ended {
                return Err("parse_failed");
            }
            if data == b"[DONE]" {
                if self.choice_map.is_empty() || self.choice_map.values().any(|ended| !*ended) {
                    return Err("parse_failed");
                }
                self.ended = true;
            } else {
                let envelope: Envelope = serde_json::from_slice(&data).map_err(|_| {
                    if serde_json::from_slice::<Value>(&data)
                        .ok()
                        .is_some_and(|value| {
                            value.get("error").is_some_and(|error| !error.is_null())
                        })
                    {
                        "upstream_rejected"
                    } else {
                        "parse_failed"
                    }
                })?;
                let is_usage_only = envelope.choices.is_empty() && envelope.usage.is_some();
                let had_usage = self.has_usage;
                self.observe(envelope)?;
                if let Some(include_usage) = include_usage {
                    if (include_usage || !is_usage_only)
                        && (preserve_usage || !(is_usage_only && had_usage))
                    {
                        if include_usage && !is_usage_only {
                            let mut value: Value =
                                serde_json::from_slice(&data).map_err(|_| "parse_failed")?;
                            value["usage"] = Value::Null;
                            data = serde_json::to_vec(&value).map_err(|_| "parse_failed")?;
                        }
                        let mut output = Vec::new();
                        for line in data.split(|byte| *byte == b'\n') {
                            output.extend_from_slice(b"data: ");
                            output.extend_from_slice(line);
                            output.push(b'\n');
                        }
                        output.push(b'\n');
                        output_list.push(output);
                    }
                }
            }
            return Ok(true);
        }
        if line.starts_with(b":") {
            return Ok(false);
        }
        let (field, value) = match line.iter().position(|byte| *byte == b':') {
            Some(index) => (&line[..index], &line[index + 1..]),
            None => (line, &[][..]),
        };
        let value = value.strip_prefix(b" ").unwrap_or(value);
        match field {
            b"data" => {
                if self.event_byte_array.len().saturating_add(value.len() + 1) > MAX_EVENT_BYTES {
                    return Err("body_too_large");
                }
                self.event_byte_array.extend_from_slice(value);
                self.event_byte_array.push(b'\n');
            }
            b"event" if !value.is_empty() && value != b"message" => {
                return Err("unsupported_format");
            }
            _ => {}
        }
        Ok(false)
    }

    fn observe(&mut self, envelope: Envelope) -> Result<(), &'static str> {
        if envelope.error.is_some_and(|error| !error.is_null()) {
            return Err("upstream_rejected");
        }
        // 填充只属于 SSE 传输元数据；其字节仍受原始事件预算约束。
        if !self.is_stream && envelope.obfuscation.is_some() {
            return Err("unsupported_format");
        }
        if self.is_stream && envelope.usage.is_some() && !envelope.choices.is_empty() {
            return Err("parse_failed");
        }
        if !valid_id(&envelope.model)
            || !valid_id(&envelope.id)
            || envelope.object
                != if self.is_stream {
                    "chat.completion.chunk"
                } else {
                    "chat.completion"
                }
            || self
                .measurement
                .actual_model
                .as_ref()
                .is_some_and(|model| model != &envelope.model)
            || self
                .response_id
                .as_ref()
                .is_some_and(|id| id != &envelope.id)
        {
            return Err("parse_failed");
        }
        self.measurement.actual_model = Some(envelope.model);
        self.response_id = Some(envelope.id);
        self.measurement.unsupported_pricing |= envelope
            .service_tier
            .as_deref()
            .is_some_and(|tier| tier != "default");
        if envelope.choices.is_empty() {
            if !self.is_stream
                || envelope.usage.is_none()
                || self.choice_map.is_empty()
                || self.choice_map.values().any(|ended| !*ended)
            {
                return Err("parse_failed");
            }
        } else if self.has_usage {
            return Err("parse_failed");
        }
        let mut event_choice_map = BTreeMap::new();
        for choice in envelope.choices {
            if choice.index >= 128
                || event_choice_map.insert(choice.index, ()).is_some()
                || self.choice_map.get(&choice.index) == Some(&true)
                || choice
                    .finish_reason
                    .as_deref()
                    .is_some_and(|reason| reason.is_empty())
                || !(if self.is_stream {
                    choice.delta
                } else {
                    choice.message
                })
                .is_some_and(|value| value.is_object())
                || !self.is_stream && choice.finish_reason.is_none()
            {
                return Err("parse_failed");
            }
            self.choice_map
                .insert(choice.index, choice.finish_reason.is_some());
        }
        if let Some(usage) = envelope.usage {
            if self.is_stream && self.choice_map.values().any(|ended| !*ended) {
                return Err("parse_failed");
            }
            let (usage, unsupported) = usage.normalize()?;
            if self.has_usage && self.measurement.usage != usage {
                return Err("parse_failed");
            }
            self.measurement.usage = usage;
            self.measurement.unsupported_pricing |= unsupported;
            self.has_usage = true;
        }
        Ok(())
    }

    pub fn finish(&mut self) -> Result<(), &'static str> {
        if self.is_stream {
            if !self.ended || !self.event_byte_array.is_empty() || !self.byte_array.is_empty() {
                return Err("parse_failed");
            }
        } else {
            let value: Value =
                serde_json::from_slice(&self.byte_array).map_err(|_| "parse_failed")?;
            if value.get("error").is_some_and(|error| !error.is_null()) {
                return Err("upstream_rejected");
            }
            let envelope: Envelope = serde_json::from_value(value).map_err(|_| "parse_failed")?;
            self.observe(envelope)?;
            self.ended = true;
            self.byte_array.clear();
        }
        Ok(())
    }
}
