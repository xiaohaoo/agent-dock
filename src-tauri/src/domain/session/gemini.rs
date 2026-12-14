use super::{SessionIndexEvent, SessionMessageMutation};
use crate::domain::{
    CommandError, ErrorCode, session_time::parse_rfc3339_millis, strict_json::StrictJSON,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};

/// 0.64.0 的 JSONL 累积器；每批回放前缀，补丁不能仅作为新消息追加。
pub(crate) struct GeminiSessionParser {
    short_id: String,
    directory: String,
    session_id: Option<String>,
    project_hash: Option<String>,
    message_map: BTreeMap<String, Value>,
    message_order_list: Vec<String>,
    message_bytes: usize,
    record_index: u64,
    last_updated: Option<i64>,
}

impl GeminiSessionParser {
    pub(crate) fn new(short_id: &str, directory: &str) -> Self {
        Self {
            short_id: short_id.into(),
            directory: directory.into(),
            session_id: None,
            project_hash: None,
            message_map: BTreeMap::new(),
            message_order_list: Vec::new(),
            message_bytes: 0,
            record_index: 0,
            last_updated: None,
        }
    }

    pub(crate) fn session_id(&self) -> Option<&str> {
        self.session_id.as_deref()
    }

    pub(crate) fn parse_line(
        &mut self,
        bytes: &[u8],
    ) -> Result<Vec<SessionIndexEvent>, CommandError> {
        let StrictJSON(record) = serde_json::from_slice(bytes).map_err(|_| invalid())?;
        let object = record.as_object().ok_or_else(invalid)?;
        let control_count = ["$set", "$patch", "$rewindTo"]
            .iter()
            .filter(|key| object.contains_key(**key))
            .count();
        if control_count > 1 || (control_count == 1 && object.len() != 1) {
            return Err(invalid());
        }
        let mut changed_id_list = Vec::new();
        let mut removed_source_id_list = Vec::new();
        let mut removed_source_bytes = 0_usize;
        let mut should_reorder = false;
        if self.session_id.is_none() {
            let id = text(record.get("sessionId"))?;
            let uuid = uuid::Uuid::parse_str(&id).map_err(|_| invalid())?;
            let project_hash = text(record.get("projectHash"))?;
            if uuid.is_nil()
                || !id.starts_with(&self.short_id)
                || self.short_id.len() != 8
                || record.get("kind").and_then(Value::as_str) != Some("main")
                || project_hash.len() != 64
                || !project_hash.bytes().all(|byte| byte.is_ascii_hexdigit())
                || !std::path::Path::new(&self.directory).is_absolute()
            {
                return Err(invalid());
            }
            timestamp(record.get("startTime"))?;
            self.last_updated = Some(timestamp(record.get("lastUpdated"))?);
            self.session_id = Some(id);
            self.project_hash = Some(project_hash);
        } else if let Some(update) = object.get("$set") {
            let update = update.as_object().ok_or_else(invalid)?;
            if update
                .get("sessionId")
                .is_some_and(|value| value.as_str() != self.session_id.as_deref())
                || update
                    .get("projectHash")
                    .is_some_and(|value| value.as_str() != self.project_hash.as_deref())
                || update
                    .get("kind")
                    .is_some_and(|value| value.as_str() != Some("main"))
            {
                return Err(invalid());
            }
            if let Some(value) = update.get("lastUpdated") {
                self.last_updated = Some(timestamp(Some(value))?);
            }
            if let Some(value) = update.get("startTime") {
                timestamp(Some(value))?;
            }
            if let Some(value) = update.get("directories") {
                for directory in value.as_array().ok_or_else(invalid)? {
                    let directory = text(Some(directory))?;
                    if !std::path::Path::new(&directory).is_absolute() {
                        return Err(invalid());
                    }
                }
            }
        } else if let Some(target) = object.get("$rewindTo") {
            let target = text(Some(target))?;
            let index = self
                .message_order_list
                .iter()
                .position(|id| id == &target)
                .unwrap_or(0);
            let removed_id_list = self.message_order_list.split_off(index);
            for id in removed_id_list {
                self.remove_message(&id, &mut removed_source_id_list, &mut removed_source_bytes)?;
            }
        } else if let Some(patch) = object.get("$patch") {
            let patch = patch.as_object().ok_or_else(invalid)?;
            if patch.keys().any(|key| {
                !matches!(
                    key.as_str(),
                    "id" | "content" | "toolCalls" | "updates" | "removeIds" | "orderIds"
                )
            }) {
                return Err(invalid());
            }
            let mut update_list = Vec::new();
            if patch.contains_key("id") {
                update_list.push(Value::Object(
                    patch
                        .iter()
                        .filter(|(key, _)| matches!(key.as_str(), "id" | "content" | "toolCalls"))
                        .map(|(key, value)| (key.clone(), value.clone()))
                        .collect(),
                ));
            }
            if let Some(updates) = patch.get("updates") {
                update_list.extend(updates.as_array().ok_or_else(invalid)?.iter().cloned());
            }
            if update_list.len() > 1000 {
                return Err(invalid());
            }
            for update in update_list {
                let update_object = update.as_object().ok_or_else(invalid)?;
                if update_object
                    .keys()
                    .any(|key| !matches!(key.as_str(), "id" | "content" | "toolCalls"))
                {
                    return Err(invalid());
                }
                let id = text(update.get("id"))?;
                let Some(mut message) = self.message_map.get(&id).cloned() else {
                    continue;
                };
                if let Some(content) = update.get("content") {
                    message["content"] = content.clone();
                }
                if let Some(tool_list) = update.get("toolCalls") {
                    for tool_patch in tool_list.as_array().ok_or_else(invalid)? {
                        let patch_object = tool_patch.as_object().ok_or_else(invalid)?;
                        if patch_object
                            .keys()
                            .any(|key| !matches!(key.as_str(), "id" | "result"))
                        {
                            return Err(invalid());
                        }
                        let tool_id = text(tool_patch.get("id"))?;
                        if let Some(call_list) =
                            message.get_mut("toolCalls").and_then(Value::as_array_mut)
                        {
                            if let Some(call) = call_list.iter_mut().find(|call| {
                                call.get("id").and_then(Value::as_str) == Some(&tool_id)
                            }) {
                                if let Some(result) = tool_patch.get("result") {
                                    call["result"] = result.clone();
                                }
                            }
                        }
                    }
                }
                self.remove_message(&id, &mut removed_source_id_list, &mut removed_source_bytes)?;
                self.message_bytes += message.to_string().len();
                self.message_map.insert(id.clone(), message);
                changed_id_list.push(id);
                should_reorder = true;
            }
            if let Some(remove_list) = patch.get("removeIds") {
                for id in remove_list.as_array().ok_or_else(invalid)? {
                    let id = text(Some(id))?;
                    self.remove_message(
                        &id,
                        &mut removed_source_id_list,
                        &mut removed_source_bytes,
                    )?;
                    self.message_order_list.retain(|item| item != &id);
                    changed_id_list.retain(|item| item != &id);
                }
            }
            if let Some(order_list) = patch.get("orderIds") {
                let mut requested_list = Vec::new();
                let mut requested_set = HashSet::new();
                for id in order_list.as_array().ok_or_else(invalid)? {
                    let id = text(Some(id))?;
                    if self.message_map.contains_key(&id) && requested_set.insert(id.clone()) {
                        requested_list.push(id);
                    }
                }
                self.message_order_list
                    .retain(|id| !requested_set.contains(id));
                self.message_order_list.extend(requested_list);
                should_reorder = true;
            }
        } else if object.contains_key("id") {
            let id = text(record.get("id"))?;
            text(record.get("type"))?;
            timestamp(record.get("timestamp"))?;
            if self.message_map.contains_key(&id) {
                self.remove_message(&id, &mut removed_source_id_list, &mut removed_source_bytes)?;
                should_reorder = true;
            } else {
                self.message_order_list.push(id.clone());
            }
            self.message_bytes += record.to_string().len();
            self.message_map.insert(id.clone(), record.clone());
            changed_id_list.push(id);
        } else if object.contains_key("sessionId") || object.keys().any(|key| key.starts_with('$'))
        {
            return Err(invalid());
        }
        if self.message_map.len() > 20_000 || self.message_bytes > 64 * 1024 * 1024 {
            return Err(invalid());
        }
        let title = self
            .message_order_list
            .iter()
            .filter_map(|id| self.message_map.get(id))
            .find_map(user_title);
        let mut audit = self.event(
            "system",
            None,
            json!({"record":record,"recordIndex":self.record_index}),
            None,
        )?;
        audit.source_message_id = Some(format!("record:{}", self.record_index));
        audit.title = title.clone();
        audit.message_mutation = Some(SessionMessageMutation {
            remove_source_message_id_list: removed_source_id_list,
            ordered_source_message_id_list: Vec::new(),
        });
        let mut event_list = vec![audit];
        let changed_set = changed_id_list.into_iter().collect::<HashSet<_>>();
        for id in &self.message_order_list {
            if changed_set.contains(id) {
                let message = self.message_map.get(id).ok_or_else(invalid)?;
                let mut projected_list = self.project_message(message)?;
                for event in &mut projected_list {
                    event.title = title.clone();
                }
                event_list.extend(projected_list);
            }
        }
        if should_reorder {
            let mut ordered_list = Vec::new();
            let mut ordered_bytes = 0_usize;
            for id in &self.message_order_list {
                for source_id in self
                    .project_message(self.message_map.get(id).ok_or_else(invalid)?)?
                    .into_iter()
                    .filter_map(|event| event.source_message_id)
                {
                    ordered_bytes += source_id.len();
                    if ordered_bytes > 4 * 1024 * 1024 || ordered_list.len() >= 100_000 {
                        return Err(invalid());
                    }
                    ordered_list.push(source_id);
                }
            }
            if let Some(last) = event_list.last_mut() {
                last.message_mutation
                    .get_or_insert_with(|| SessionMessageMutation {
                        remove_source_message_id_list: Vec::new(),
                        ordered_source_message_id_list: Vec::new(),
                    })
                    .ordered_source_message_id_list = ordered_list;
            }
        }
        if event_list.len() > 1000
            || event_list
                .iter()
                .map(|event| {
                    event.metadata_json.len() + event.content.as_ref().map_or(0, String::len)
                })
                .sum::<usize>()
                > 10 * 1024 * 1024
        {
            return Err(invalid());
        }
        self.record_index += 1;
        Ok(event_list)
    }

    fn remove_message(
        &mut self,
        id: &str,
        removed_list: &mut Vec<String>,
        removed_bytes: &mut usize,
    ) -> Result<(), CommandError> {
        if let Some(message) = self.message_map.remove(id) {
            self.message_bytes -= message.to_string().len();
            for source_id in self
                .project_message(&message)?
                .into_iter()
                .filter_map(|event| event.source_message_id)
            {
                *removed_bytes += source_id.len();
                if *removed_bytes > 4 * 1024 * 1024 || removed_list.len() >= 100_000 {
                    return Err(invalid());
                }
                removed_list.push(source_id);
            }
        }
        Ok(())
    }

    fn event(
        &self,
        kind: &str,
        content: Option<String>,
        metadata: Value,
        timestamp: Option<i64>,
    ) -> Result<SessionIndexEvent, CommandError> {
        let metadata_json = metadata.to_string();
        if metadata_json.len() > 1024 * 1024
            || content
                .as_ref()
                .is_some_and(|text| text.len() > 1024 * 1024)
        {
            return Err(invalid());
        }
        Ok(SessionIndexEvent {
            message_mutation: None,
            source_session_id: self.session_id.clone().ok_or_else(invalid)?,
            source_event_id: None,
            source_message_id: None,
            semantic_id: None,
            request_id: None,
            title: None,
            working_directory: Some(self.directory.clone()),
            message_type: kind.into(),
            content,
            metadata_json,
            created_at: timestamp.or(self.last_updated),
            usage_present: false,
            requested_model: None,
            actual_model: None,
            input_tokens: None,
            output_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            is_success: None,
        })
    }

    fn project_message(&self, message: &Value) -> Result<Vec<SessionIndexEvent>, CommandError> {
        let id = text(message.get("id"))?;
        if id.len() > 512 {
            return Err(invalid());
        }
        let kind = text(message.get("type"))?;
        let created_at = timestamp(message.get("timestamp"))?;
        let mut block_list = Vec::new();
        let mut thought_set = HashSet::new();
        if let Some(thought_list) = message.get("thoughts").filter(|value| !value.is_null()) {
            for thought in thought_list.as_array().ok_or_else(invalid)? {
                let description = thought
                    .get("description")
                    .and_then(Value::as_str)
                    .ok_or_else(invalid)?;
                let subject = thought.get("subject").and_then(Value::as_str).unwrap_or("");
                thought_set.insert(description.to_owned());
                let content = if subject.is_empty() {
                    description.to_owned()
                } else {
                    format!("{subject}\n{description}")
                };
                block_list.push(("thinking", Some(content), thought.clone()));
            }
        }
        let content = message.get("content").ok_or_else(invalid)?;
        let part_list = match content {
            Value::String(value) => vec![json!({"text":value})],
            Value::Array(list) => list.clone(),
            Value::Object(_) => vec![content.clone()],
            _ => return Err(invalid()),
        };
        let is_context = kind == "user" && user_title(message).is_none();
        for part in part_list {
            let part_object = part.as_object().ok_or_else(invalid)?;
            let (block_kind, content) = if let Some(value) = part_object.get("text") {
                let value = value.as_str().ok_or_else(invalid)?;
                if part.get("thought").and_then(Value::as_bool) == Some(true) {
                    if thought_set.contains(value) {
                        continue;
                    }
                    ("thinking", Some(value.to_owned()))
                } else if is_context {
                    ("system", None)
                } else if kind == "error" {
                    ("error", Some(value.to_owned()))
                } else if matches!(kind.as_str(), "user" | "gemini") {
                    ("text", Some(value.to_owned()))
                } else {
                    ("system", None)
                }
            } else if let Some(call) = part_object.get("functionCall") {
                ("tool_call", Some(call.to_string()))
            } else if let Some(response) = part_object.get("functionResponse") {
                (
                    if response
                        .pointer("/response/error")
                        .is_some_and(|value| !value.is_null())
                    {
                        "error"
                    } else {
                        "tool_result"
                    },
                    Some(response.to_string()),
                )
            } else if part_object.contains_key("inlineData") || part_object.contains_key("fileData")
            {
                ("image", None)
            } else {
                ("system", None)
            };
            block_list.push((block_kind, content, part));
        }
        if let Some(tool_list) = message.get("toolCalls") {
            for call in tool_list.as_array().ok_or_else(invalid)? {
                text(call.get("id"))?;
                text(call.get("name"))?;
                block_list.push((
                    "tool_call",
                    Some(call.get("args").unwrap_or(&Value::Null).to_string()),
                    call.clone(),
                ));
                if let Some(response) = call.get("result").filter(|value| !value.is_null()) {
                    let has_error = response.as_array().is_some_and(|part_list| {
                        part_list.iter().any(|part| {
                            part.pointer("/functionResponse/response/error")
                                .is_some_and(|value| !value.is_null())
                        })
                    }) || response
                        .pointer("/functionResponse/response/error")
                        .is_some_and(|value| !value.is_null());
                    block_list.push((
                        if has_error { "error" } else { "tool_result" },
                        Some(response.to_string()),
                        json!({"toolCallId":call["id"],"result":response}),
                    ));
                }
            }
        }
        if block_list.is_empty() {
            block_list.push(("system", None, json!({})));
        }
        if block_list.len() > 998 {
            return Err(invalid());
        }
        let mut envelope = message.clone();
        if let Some(object) = envelope.as_object_mut() {
            for key in ["content", "thoughts", "toolCalls"] {
                object.remove(key);
            }
        }
        let mut event_list = Vec::new();
        let mut expanded_bytes = 0_usize;
        for (index, (block_kind, content, block)) in block_list.into_iter().enumerate() {
            let mut metadata = json!({"message":envelope,"block":block,"blockIndex":index});
            if block_kind == "image" {
                if let Some(image) = block.get("inlineData") {
                    metadata["source"] = json!({"type":"base64","media_type":image.get("mimeType"),"data":image.get("data")});
                }
            }
            if matches!(block_kind, "tool_call" | "tool_result" | "error") {
                if let Some(name) = block.get("name") {
                    metadata["name"] = name.clone();
                }
                if let Some(id) = block.get("id").or_else(|| block.get("toolCallId")) {
                    metadata["toolCallId"] = id.clone();
                }
            }
            let mut event = self.event(block_kind, content, metadata, Some(created_at))?;
            event.source_message_id = Some(format!("gemini:{id}:{index}"));
            expanded_bytes +=
                event.metadata_json.len() + event.content.as_ref().map_or(0, String::len);
            if expanded_bytes > 10 * 1024 * 1024 {
                return Err(invalid());
            }
            if index == 0
                && kind == "gemini"
                && message.get("tokens").is_some_and(|value| value.is_object())
            {
                let usage = &message["tokens"];
                let input = token(usage, "input")?;
                let output = token(usage, "output")?;
                let cached = token(usage, "cached")?;
                let thoughts = token(usage, "thoughts")?;
                let tool = token(usage, "tool")?;
                let total = token(usage, "total")?;
                if tool.is_some_and(|value| value != 0)
                    || cached
                        .zip(input)
                        .is_some_and(|(cached, input)| cached > input)
                {
                    return Err(invalid());
                }
                let output = output
                    .zip(thoughts)
                    .map(|(output, thoughts)| {
                        output
                            .checked_add(thoughts)
                            .filter(|value| *value <= i64::MAX as u64)
                            .ok_or_else(invalid)
                    })
                    .transpose()?;
                if total
                    .zip(input.zip(output))
                    .is_some_and(|(total, (input, output))| {
                        input.checked_add(output) != Some(total)
                    })
                {
                    return Err(invalid());
                }
                event.usage_present = true;
                event.semantic_id = Some(format!("gemini:{}:{id}", event.source_session_id));
                event.input_tokens = input
                    .zip(cached)
                    .and_then(|(input, cached)| input.checked_sub(cached));
                event.output_tokens = output;
                event.cache_read_tokens = cached;
                event.requested_model = message
                    .get("model")
                    .filter(|value| !value.is_null())
                    .map(|value| text(Some(value)))
                    .transpose()?;
            } else if message
                .get("tokens")
                .is_some_and(|value| !value.is_null() && !value.is_object())
            {
                return Err(invalid());
            }
            event_list.push(event);
        }
        Ok(event_list)
    }
}

fn user_title(message: &Value) -> Option<String> {
    if message.get("type").and_then(Value::as_str) != Some("user") {
        return None;
    }
    let content = message.get("content")?;
    let value = if let Some(text) = content.as_str() {
        text.to_owned()
    } else if let Some(text) = content.get("text").and_then(Value::as_str) {
        text.to_owned()
    } else {
        content
            .as_array()?
            .iter()
            .filter_map(|part| part.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let value = value.trim();
    if value.is_empty()
        || value.starts_with('/')
        || value.starts_with('?')
        || value.starts_with("<session_context>")
        || value.starts_with("<hook_context>")
    {
        None
    } else {
        Some(value.chars().take(200).collect())
    }
}
fn token(usage: &Value, key: &str) -> Result<Option<u64>, CommandError> {
    usage
        .get(key)
        .filter(|value| !value.is_null())
        .map(|value| {
            value
                .as_u64()
                .filter(|value| *value <= i64::MAX as u64)
                .ok_or_else(invalid)
        })
        .transpose()
}
fn text(value: Option<&Value>) -> Result<String, CommandError> {
    value
        .and_then(Value::as_str)
        .filter(|value| {
            !value.is_empty() && value.len() <= 32_768 && !value.chars().any(char::is_control)
        })
        .map(str::to_owned)
        .ok_or_else(invalid)
}
fn timestamp(value: Option<&Value>) -> Result<i64, CommandError> {
    value
        .and_then(Value::as_str)
        .and_then(parse_rfc3339_millis)
        .ok_or_else(invalid)
}
fn invalid() -> CommandError {
    CommandError::new(
        ErrorCode::ParseFailed,
        "Gemini CLI 会话身份、格式或计量字段不符合已核实契约",
    )
}
