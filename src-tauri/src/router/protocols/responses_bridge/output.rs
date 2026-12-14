use serde_json::{Value, json};
use std::collections::BTreeMap;
use uuid::Uuid;

const MAX_OUTPUT_BYTES: usize = 10 * 1024 * 1024;
const MAX_EVENT_BYTES: usize = 1024 * 1024;
const MAX_OUTPUT_ITEMS: usize = 1024;

/// 仅消费原观察器已校验的完整 Chat 帧；终态由调用方在 EOF 后明确发布。
pub(crate) struct ResponsesEncoder {
    response_id: String,
    created_at: u64,
    sequence: u64,
    model: Option<String>,
    output_list: Vec<Value>,
    tool_index_map: BTreeMap<u64, usize>,
    message_index: Option<usize>,
    finish_reason: Option<String>,
    usage: Value,
    buffered_bytes: usize,
    ended: bool,
    emit_events: bool,
}

impl ResponsesEncoder {
    pub(crate) fn new(request_id: Uuid, created_at: u64) -> Self {
        Self {
            response_id: format!("resp_{request_id}"),
            created_at,
            sequence: 0,
            model: None,
            output_list: Vec::new(),
            tool_index_map: BTreeMap::new(),
            message_index: None,
            finish_reason: None,
            usage: Value::Null,
            buffered_bytes: 0,
            ended: false,
            emit_events: true,
        }
    }

    pub(crate) fn next_sequence(&self) -> u64 {
        self.sequence
    }

    fn response(&self, status: &str) -> Value {
        json!({"id":self.response_id,"object":"response","created_at":self.created_at,"status":status,"error":null,"incomplete_details":match self.finish_reason.as_deref() {Some("length")=>json!({"reason":"max_output_tokens"}),Some("content_filter")=>json!({"reason":"content_filter"}),_=>Value::Null},"model":self.model,"output":self.output_list,"usage":self.usage,"store":false})
    }

    fn event(
        &mut self,
        mut value: Value,
        output_list: &mut Vec<Vec<u8>>,
    ) -> Result<(), &'static str> {
        if !self.emit_events {
            return Ok(());
        }
        value["sequence_number"] = json!(self.sequence);
        let name = value["type"].as_str().ok_or("parse_failed")?;
        let frame = format!("event: {name}\ndata: {value}\n\n");
        if frame.len() > MAX_EVENT_BYTES {
            return Err("body_too_large");
        }
        self.sequence += 1;
        output_list.push(frame.into_bytes());
        Ok(())
    }

    fn append_text(
        &mut self,
        kind: &str,
        text: &str,
        event_list: &mut Vec<Vec<u8>>,
    ) -> Result<(), &'static str> {
        let output_index = if let Some(index) = self.message_index {
            index
        } else {
            let index = self.output_list.len();
            let item = json!({"id":format!("msg_{}",Uuid::new_v4()),"type":"message","status":"in_progress","role":"assistant","content":[]});
            self.output_list.push(item.clone());
            self.message_index = Some(index);
            self.event(
                json!({"type":"response.output_item.added","output_index":index,"item":item}),
                event_list,
            )?;
            index
        };
        let content_list = self.output_list[output_index]["content"]
            .as_array_mut()
            .ok_or("parse_failed")?;
        let is_new = content_list.last().is_none_or(|part| part["type"] != kind);
        let key = if kind == "output_text" {
            "text"
        } else {
            "refusal"
        };
        if is_new {
            content_list.push(if kind == "output_text" {
                json!({"type":"output_text","text":"","annotations":[],"logprobs":[]})
            } else {
                json!({"type":"refusal","refusal":""})
            });
        }
        let content_index = content_list.len() - 1;
        let part = is_new.then(|| content_list[content_index].clone());
        let item_id = self.output_list[output_index]["id"].clone();
        if let Some(part) = part {
            self.event(json!({"type":"response.content_part.added","output_index":output_index,"content_index":content_index,"item_id":item_id,"part":part}),event_list)?;
        }
        let Value::String(current) =
            &mut self.output_list[output_index]["content"][content_index][key]
        else {
            return Err("parse_failed");
        };
        current.push_str(text);
        let mut delta = json!({"type":if kind == "output_text" {"response.output_text.delta"} else {"response.refusal.delta"},"output_index":output_index,"content_index":content_index,"item_id":item_id,"delta":text});
        if kind == "output_text" {
            delta["logprobs"] = json!([]);
        }
        self.event(delta, event_list)
    }

    fn append_call(
        &mut self,
        call: &Value,
        event_list: &mut Vec<Vec<u8>>,
    ) -> Result<(), &'static str> {
        known_fields(call, &["index", "id", "type", "function"])?;
        let index = call["index"]
            .as_u64()
            .filter(|index| *index < MAX_OUTPUT_ITEMS as u64)
            .ok_or("parse_failed")?;
        if call.get("type").is_some_and(|kind| kind != "function") {
            return Err("unsupported_format");
        }
        let function = &call["function"];
        known_fields(function, &["name", "arguments"])?;
        let output_index = if let Some(&output_index) = self.tool_index_map.get(&index) {
            // 已发布的函数身份不能在后续片段改变；名称分片没有可撤销的等价事件。
            if call
                .get("id")
                .is_some_and(|id| id != &self.output_list[output_index]["call_id"])
                || function
                    .get("name")
                    .is_some_and(|name| name != &self.output_list[output_index]["name"])
            {
                return Err("unsupported_format");
            }
            output_index
        } else {
            let call_id = required_id(call, "id")?;
            let name = required_id(function, "name")?;
            if self
                .output_list
                .iter()
                .any(|item| item.get("call_id").and_then(Value::as_str) == Some(call_id))
            {
                return Err("parse_failed");
            }
            let output_index = self.output_list.len();
            let item = json!({"type":"function_call","id":format!("fc_{}",Uuid::new_v4()),"call_id":call_id,"name":name,"arguments":"","status":"in_progress"});
            self.output_list.push(item.clone());
            self.tool_index_map.insert(index, output_index);
            self.event(json!({"type":"response.output_item.added","output_index":output_index,"item":item}),event_list)?;
            output_index
        };
        if let Some(arguments) = function.get("arguments") {
            let delta = arguments.as_str().ok_or("parse_failed")?;
            let Value::String(current) = &mut self.output_list[output_index]["arguments"] else {
                return Err("parse_failed");
            };
            current.push_str(delta);
            self.event(json!({"type":"response.function_call_arguments.delta","output_index":output_index,"item_id":self.output_list[output_index]["id"],"delta":delta}),event_list)?;
        }
        Ok(())
    }

    fn push_value(&mut self, value: &Value) -> Result<Vec<Vec<u8>>, &'static str> {
        if self.ended {
            return Err("parse_failed");
        }
        self.buffered_bytes = self
            .buffered_bytes
            .checked_add(serde_json::to_vec(value).map_err(|_| "parse_failed")?.len())
            .filter(|length| *length <= MAX_OUTPUT_BYTES)
            .ok_or("body_too_large")?;
        let mut event_list = Vec::new();
        let model = required_id(value, "model")?;
        if self
            .model
            .as_deref()
            .is_some_and(|current| current != model)
        {
            return Err("parse_failed");
        }
        if self.model.is_none() {
            self.model = Some(model.into());
            self.event(
                json!({"type":"response.created","response":self.response("in_progress")}),
                &mut event_list,
            )?;
            self.event(
                json!({"type":"response.in_progress","response":self.response("in_progress")}),
                &mut event_list,
            )?;
        }
        let choice_list = value["choices"].as_array().ok_or("parse_failed")?;
        if choice_list.len() > 1 {
            return Err("unsupported_format");
        }
        if let Some(choice) = choice_list.first() {
            if choice["index"] != 0 || self.finish_reason.is_some() {
                return Err("parse_failed");
            }
            if choice.get("logprobs").is_some_and(|value| !value.is_null()) {
                return Err("unsupported_format");
            }
            let delta = &choice["delta"];
            known_fields(delta, &["role", "content", "refusal", "tool_calls"])?;
            if delta.get("role").is_some_and(|role| role != "assistant") {
                return Err("unsupported_format");
            }
            for (key, kind) in [("content", "output_text"), ("refusal", "refusal")] {
                if let Some(text) = delta.get(key).filter(|value| !value.is_null()) {
                    self.append_text(
                        kind,
                        text.as_str().ok_or("unsupported_format")?,
                        &mut event_list,
                    )?;
                }
            }
            if let Some(call_list) = delta.get("tool_calls").filter(|value| !value.is_null()) {
                for call in call_list.as_array().ok_or("parse_failed")? {
                    self.append_call(call, &mut event_list)?;
                }
            }
            if let Some(reason) = choice.get("finish_reason").filter(|value| !value.is_null()) {
                let reason = reason.as_str().ok_or("parse_failed")?;
                if !["stop", "tool_calls", "length", "content_filter"].contains(&reason) {
                    return Err("unsupported_format");
                }
                self.finish_reason = Some(reason.into());
            }
        }
        if self.output_list.len() > MAX_OUTPUT_ITEMS {
            return Err("body_too_large");
        }
        if let Some(usage) = value.get("usage").filter(|value| !value.is_null()) {
            self.usage = json!({"input_tokens":usage["prompt_tokens"],"output_tokens":usage["completion_tokens"],"total_tokens":usage["total_tokens"]});
            if let Some(cached) = usage
                .get("prompt_tokens_details")
                .and_then(|details| details.get("cached_tokens"))
            {
                self.usage["input_tokens_details"] = json!({"cached_tokens":cached});
            }
            if let Some(reasoning) = usage
                .get("completion_tokens_details")
                .and_then(|details| details.get("reasoning_tokens"))
            {
                self.usage["output_tokens_details"] = json!({"reasoning_tokens":reasoning});
            }
        }
        Ok(event_list)
    }

    pub(crate) fn feed_frame(&mut self, frame: &[u8]) -> Result<Vec<Vec<u8>>, &'static str> {
        let text = std::str::from_utf8(frame).map_err(|_| "parse_failed")?;
        let data = text
            .lines()
            .filter_map(|line| line.strip_prefix("data:"))
            .map(|line| line.strip_prefix(' ').unwrap_or(line))
            .collect::<Vec<_>>()
            .join("\n");
        let value: Value = serde_json::from_str(&data).map_err(|_| "parse_failed")?;
        self.push_value(&value)
    }

    fn complete(&mut self) -> Result<(Value, Vec<Vec<u8>>), &'static str> {
        if self.ended || self.model.is_none() || self.finish_reason.is_none() {
            return Err("parse_failed");
        }
        let incomplete = matches!(
            self.finish_reason.as_deref(),
            Some("length" | "content_filter")
        );
        let mut event_list = Vec::new();
        for output_index in 0..self.output_list.len() {
            self.output_list[output_index]["status"] = json!(if incomplete {
                "incomplete"
            } else {
                "completed"
            });
            let item = self.output_list[output_index].clone();
            if item["type"] == "message" {
                for (content_index, part) in item["content"]
                    .as_array()
                    .ok_or("parse_failed")?
                    .iter()
                    .enumerate()
                {
                    let (event_type, key) = if part["type"] == "output_text" {
                        ("response.output_text.done", "text")
                    } else {
                        ("response.refusal.done", "refusal")
                    };
                    let mut done = json!({"type":event_type,"output_index":output_index,"item_id":item["id"],"content_index":content_index});
                    done[key] = part[key].clone();
                    if key == "text" {
                        done["logprobs"] = json!([]);
                    }
                    self.event(done, &mut event_list)?;
                    self.event(json!({"type":"response.content_part.done","output_index":output_index,"item_id":item["id"],"content_index":content_index,"part":part}),&mut event_list)?;
                }
            } else {
                if !incomplete
                    && !serde_json::from_str::<Value>(
                        item["arguments"].as_str().ok_or("parse_failed")?,
                    )
                    .is_ok_and(|value| value.is_object())
                {
                    return Err("parse_failed");
                }
                self.event(json!({"type":"response.function_call_arguments.done","output_index":output_index,"item_id":item["id"],"arguments":item["arguments"]}),&mut event_list)?;
            }
            self.event(
                json!({"type":"response.output_item.done","output_index":output_index,"item":item}),
                &mut event_list,
            )?;
        }
        if self.finish_reason.as_deref() == Some("tool_calls") && self.tool_index_map.is_empty() {
            return Err("parse_failed");
        }
        let response = self.response(if incomplete {
            "incomplete"
        } else {
            "completed"
        });
        self.event(json!({"type":if incomplete {"response.incomplete"} else {"response.completed"},"response":response}),&mut event_list)?;
        self.ended = true;
        Ok((response, event_list))
    }

    pub(crate) fn finish(&mut self) -> Result<Vec<Vec<u8>>, &'static str> {
        self.complete().map(|(_, events)| events)
    }

    pub(crate) fn encode_json(&mut self, chat: &Value) -> Result<Value, &'static str> {
        // JSON 使用总正文预算，不套用 SSE 单事件预算。
        self.emit_events = false;
        let mut chunk = chat.clone();
        let choice_list = chunk["choices"].as_array_mut().ok_or("parse_failed")?;
        if choice_list.len() != 1 {
            return Err("unsupported_format");
        }
        let message = choice_list[0]
            .as_object_mut()
            .and_then(|choice| choice.remove("message"))
            .ok_or("parse_failed")?;
        choice_list[0]["delta"] = message;
        if let Some(call_list) = choice_list[0]["delta"]
            .get_mut("tool_calls")
            .and_then(Value::as_array_mut)
        {
            for (index, call) in call_list.iter_mut().enumerate() {
                call["index"] = json!(index);
            }
        }
        self.push_value(&chunk)?;
        self.complete().map(|(response, _)| response)
    }
}

fn required_id<'a>(value: &'a Value, key: &str) -> Result<&'a str, &'static str> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|value| {
            !value.is_empty()
                && value.len() <= 256
                && value.trim() == *value
                && !value.chars().any(char::is_control)
        })
        .ok_or("parse_failed")
}

fn known_fields(value: &Value, allowed: &[&str]) -> Result<(), &'static str> {
    if value
        .as_object()
        .ok_or("parse_failed")?
        .iter()
        .any(|(key, value)| {
            !allowed.contains(&key.as_str())
                && !value.is_null()
                && value.as_array().is_none_or(|list| !list.is_empty())
        })
    {
        return Err("unsupported_format");
    }
    Ok(())
}
