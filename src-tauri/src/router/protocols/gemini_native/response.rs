use crate::domain::billing::{ResponseMeasurement, UsageSnapshot};
use serde_json::Value;

pub(crate) struct NativeResponse {
    pub measurement: ResponseMeasurement,
    pub is_rejected: bool,
    pub(super) is_terminal: bool,
}

pub(crate) fn observe_json(payload: &Value) -> Result<NativeResponse, &'static str> {
    observe_chunk(payload, false)
}

pub(super) fn observe_chunk(
    payload: &Value,
    is_stream: bool,
) -> Result<NativeResponse, &'static str> {
    let field_map = payload.as_object().ok_or("parse_failed")?;
    if field_map.contains_key("error") {
        return Err("upstream_rejected");
    }
    let actual_model = optional_id(payload.get("modelVersion"))?;
    optional_id(payload.get("responseId"))?;
    let block_reason = match payload.get("promptFeedback") {
        Some(feedback) => {
            let feedback_map = feedback.as_object().ok_or("parse_failed")?;
            match feedback_map.get("blockReason") {
                None => false,
                Some(reason) => match reason.as_str() {
                    Some("BLOCK_REASON_UNSPECIFIED") => false,
                    Some(
                        "SAFETY" | "OTHER" | "BLOCKLIST" | "PROHIBITED_CONTENT" | "IMAGE_SAFETY",
                    ) => true,
                    Some(_) => return Err("unsupported_format"),
                    None => return Err("parse_failed"),
                },
            }
        }
        None => false,
    };
    let candidate_list = match payload.get("candidates") {
        Some(value) => value.as_array().ok_or("parse_failed")?.as_slice(),
        None => &[],
    };
    let mut is_terminal = true;
    let is_rejected = if candidate_list.is_empty() {
        if !block_reason {
            return Err("parse_failed");
        }
        true
    } else {
        if candidate_list.len() != 1 {
            return Err("unsupported_format");
        }
        if block_reason {
            return Err("parse_failed");
        }
        let candidate = candidate_list[0].as_object().ok_or("parse_failed")?;
        if candidate
            .get("index")
            .is_some_and(|value| value.as_u64() != Some(0))
        {
            return Err("parse_failed");
        }
        let finish_reason = match candidate.get("finishReason") {
            None if is_stream => {
                is_terminal = false;
                ""
            }
            Some(value) => {
                let reason = value.as_str().ok_or("parse_failed")?;
                if is_stream && reason.is_empty() {
                    is_terminal = false;
                }
                reason
            }
            None => return Err("parse_failed"),
        };
        let rejected = match finish_reason {
            "" if !is_terminal => false,
            "STOP" | "MAX_TOKENS" => false,
            "SAFETY"
            | "RECITATION"
            | "LANGUAGE"
            | "OTHER"
            | "BLOCKLIST"
            | "PROHIBITED_CONTENT"
            | "SPII"
            | "MALFORMED_FUNCTION_CALL"
            | "IMAGE_SAFETY"
            | "IMAGE_PROHIBITED_CONTENT"
            | "IMAGE_OTHER"
            | "NO_IMAGE"
            | "IMAGE_RECITATION"
            | "UNEXPECTED_TOOL_CALL"
            | "TOO_MANY_TOOL_CALLS"
            | "MISSING_THOUGHT_SIGNATURE"
            | "MALFORMED_RESPONSE"
            | "ESCALATION"
            | "PUP_LIMITED_DISABLED" => true,
            "FINISH_REASON_UNSPECIFIED" => return Err("parse_failed"),
            _ => return Err("unsupported_format"),
        };
        if let Some(content) = candidate.get("content") {
            let content_map = content.as_object().ok_or("parse_failed")?;
            if content_map
                .get("role")
                .is_some_and(|role| role.as_str() != Some("model"))
            {
                return Err("parse_failed");
            }
            let part_list = content_map
                .get("parts")
                .and_then(Value::as_array)
                .ok_or("parse_failed")?;
            if !is_stream && finish_reason == "STOP" && part_list.is_empty() {
                return Err("parse_failed");
            }
            if !part_list.is_empty() {
                super::request::validate_content(content, false).map_err(|code| {
                    if code == "invalid_input" {
                        "parse_failed"
                    } else {
                        code
                    }
                })?;
            }
        } else if !is_terminal || (!is_stream && finish_reason == "STOP") {
            return Err("parse_failed");
        }
        if !is_terminal
            && candidate["content"]["parts"]
                .as_array()
                .is_none_or(Vec::is_empty)
        {
            return Err("parse_failed");
        }
        rejected
    };
    let (usage, _) = normalize_usage(payload.get("usageMetadata"))?;
    Ok(NativeResponse {
        measurement: ResponseMeasurement {
            actual_model,
            usage,
            // 缓存创建、thoughts、模态和工具提示计费没有完整价格合同，禁止推断费用。
            unsupported_pricing: true,
        },
        is_rejected,
        is_terminal,
    })
}

pub(crate) fn chat_usage(metadata: Option<&Value>) -> Result<Option<Value>, &'static str> {
    let (_, projection) = normalize_usage(metadata)?;
    if let (Some(metadata), Some(projection)) = (metadata, projection.as_ref()) {
        if metadata.get("candidatesTokenCount").is_some()
            && metadata.get("thoughtsTokenCount").is_some()
            && projection["completion_tokens"].is_null()
        {
            return Err("parse_failed");
        }
    }
    Ok(projection)
}

fn normalize_usage(
    metadata: Option<&Value>,
) -> Result<(UsageSnapshot, Option<Value>), &'static str> {
    if let Some(metadata) = metadata {
        let usage_map = metadata.as_object().ok_or("parse_failed")?;
        let prompt = count(usage_map.get("promptTokenCount"))?;
        let output = count(usage_map.get("candidatesTokenCount"))?;
        let cached = count(usage_map.get("cachedContentTokenCount"))?;
        let thoughts = count(usage_map.get("thoughtsTokenCount"))?;
        let tool_prompt = count(usage_map.get("toolUsePromptTokenCount"))?;
        let total = count(usage_map.get("totalTokenCount"))?;
        // 缺失类别不是零；只在所有组成项显式提供时比较完整总数。
        if let Some(total) = total {
            let mut known_sum = 0_u64;
            for count in [prompt, output, thoughts, tool_prompt]
                .into_iter()
                .flatten()
            {
                known_sum = known_sum.checked_add(count).ok_or("parse_failed")?;
            }
            if known_sum > total
                || ([prompt, output, thoughts, tool_prompt]
                    .iter()
                    .all(Option::is_some)
                    && known_sum != total)
            {
                return Err("parse_failed");
            }
        }
        let usage = UsageSnapshot {
            input_tokens: match (prompt, cached) {
                (Some(prompt), Some(cached)) => {
                    Some(prompt.checked_sub(cached).ok_or("parse_failed")?)
                }
                _ => None,
            },
            output_tokens: output,
            cache_read_tokens: cached,
            cache_write_tokens: None,
        };
        // 候选计数不含思考；不能把缺失思考类别视为零，工具提示尚无等价映射。
        let completion = output.zip(thoughts).and_then(|(output, thoughts)| {
            output
                .checked_add(thoughts)
                .filter(|sum| *sum <= i64::MAX as u64)
        });
        let has_usage = [prompt, output, cached, thoughts, tool_prompt, total]
            .into_iter()
            .any(|count| count.is_some());
        let projection = has_usage.then(|| {
            serde_json::json!({
                "prompt_tokens":prompt,
                "completion_tokens":completion,
                "total_tokens":if tool_prompt == Some(0) {total} else {None},
                "prompt_tokens_details":{"cached_tokens":cached,"cache_write_tokens":null},
                "completion_tokens_details":{"reasoning_tokens":thoughts}
            })
        });
        return Ok((usage, projection));
    }
    Ok((UsageSnapshot::default(), None))
}

fn count(value: Option<&Value>) -> Result<Option<u64>, &'static str> {
    value
        .map(|value| {
            value
                .as_u64()
                .filter(|count| *count <= i64::MAX as u64)
                .ok_or("parse_failed")
        })
        .transpose()
}

fn optional_id(value: Option<&Value>) -> Result<Option<String>, &'static str> {
    value
        .map(|value| {
            value
                .as_str()
                .filter(|value| {
                    !value.is_empty()
                        && value.trim() == *value
                        && value.len() <= 200
                        && !value.chars().any(char::is_control)
                })
                .map(str::to_owned)
                .ok_or("parse_failed")
        })
        .transpose()
}
