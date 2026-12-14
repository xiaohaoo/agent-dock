use super::{ProviderProbeRequest, validate_body};
use crate::{
    domain::{CommandError, ErrorCode, Protocol, strict_json::StrictJSON},
    router::protocols::{
        adapters, anthropic_messages::MessagesObserver, gemini_native,
        openai_chat::ChatUsageObserver, openai_responses::ResponsesUsageObserver,
    },
};
use serde_json::{Value, json};

const TOOL_NAME: &str = "agent_dock_probe";

fn parse_error() -> CommandError {
    CommandError::new(
        ErrorCode::ParseFailed,
        "工具诊断响应的调用、参数、终态或回传结果不符合预期",
    )
}

pub(super) fn request(
    request: &ProviderProbeRequest,
    assistant: Option<&Value>,
    result_marker: &str,
) -> Result<Value, CommandError> {
    let instruction = format!(
        "Call agent_dock_probe exactly once with challenge '{}'. After receiving its tool result, reply with only that result string.",
        request.operation_id
    );
    let mut messages = vec![json!({"role":"user","content":instruction})];
    if let Some(assistant) = assistant {
        let id = assistant["tool_calls"][0]["id"]
            .as_str()
            .ok_or_else(parse_error)?;
        messages.push(assistant.clone());
        messages.push(json!({"role":"tool","tool_call_id":id,"content":result_marker}));
    }
    Ok(json!({
        "model":request.model_id,"messages":messages,"max_tokens":128,"stream":false,
        "tools":[{"type":"function","function":{
            "name":TOOL_NAME,"description":"Return a diagnostic string without external effects.",
            "parameters":{"type":"object","properties":{"challenge":{"type":"string"}},"required":["challenge"],"additionalProperties":false}
        }}],
        "tool_choice":if assistant.is_some() {json!("auto")} else {json!({"type":"function","function":{"name":TOOL_NAME}})}
    }))
}

// 先走原生完整性校验，再使用既有适配器规范化；不能凭一个 tool_calls 字段判成功。
fn message(protocol: &Protocol, model: &str, bytes: &[u8]) -> Result<Value, CommandError> {
    let StrictJSON(value) = serde_json::from_slice(bytes).map_err(|_| parse_error())?;
    match protocol {
        Protocol::OpenaiChat => {
            let mut observer = ChatUsageObserver::new(false);
            observer
                .feed(bytes)
                .and_then(|_| observer.finish())
                .map_err(|_| parse_error())?;
        }
        Protocol::OpenaiResponses => {
            ResponsesUsageObserver::default()
                .observe_json(&value)
                .map_err(|_| parse_error())?;
            if value["output"]
                .as_array()
                .is_some_and(|items| items.iter().any(|item| item["type"] == "reasoning"))
            {
                return Err(parse_error());
            }
        }
        Protocol::AnthropicMessages => {
            MessagesObserver::default()
                .observe_json(&value)
                .map_err(|_| parse_error())?;
            // 空思考正文也可能带签名，不能依靠规范化后的非空文本判断。
            if value["content"].as_array().is_some_and(|items| {
                items.iter().any(|item| {
                    matches!(
                        item["type"].as_str(),
                        Some("thinking" | "redacted_thinking")
                    )
                })
            }) {
                return Err(parse_error());
            }
        }
        Protocol::GeminiNative => {
            gemini_native::observe_json(&value).map_err(|_| parse_error())?;
            // 此检查不保存签名回传状态，未知签名语义不能被规范化时静默丢弃。
            if value["candidates"][0]["content"]["parts"]
                .as_array()
                .is_some_and(|parts| {
                    parts.iter().any(|part| {
                        part.get("thoughtSignature").is_some() || part["thought"] == true
                    })
                })
            {
                return Err(CommandError::new(
                    ErrorCode::UnsupportedFormat,
                    "工具诊断暂不支持思考签名回传",
                ));
            }
        }
    }
    let normalized =
        adapters::decode_response(protocol, &value, model).map_err(|_| parse_error())?;
    let choices = normalized["choices"]
        .as_array()
        .filter(|choices| choices.len() == 1)
        .ok_or_else(parse_error)?;
    let choice = &choices[0];
    if !matches!(
        choice["finish_reason"].as_str(),
        Some("stop" | "tool_calls")
    ) || choice["message"]["role"] != "assistant"
        || choice["message"]
            .get("reasoning_content")
            .is_some_and(|reasoning| !reasoning.is_null())
        || choice["message"]
            .get("refusal")
            .is_some_and(|refusal| !refusal.is_null())
    {
        return Err(parse_error());
    }
    Ok(choice.clone())
}

pub(super) fn validate_call(
    protocol: &Protocol,
    request: &ProviderProbeRequest,
    bytes: &[u8],
) -> Result<Value, CommandError> {
    if *protocol == Protocol::AnthropicMessages {
        let StrictJSON(value) = serde_json::from_slice(bytes).map_err(|_| parse_error())?;
        if value["stop_reason"] != "tool_use" {
            return Err(parse_error());
        }
    }
    let choice = message(protocol, &request.model_id, bytes)?;
    let assistant = &choice["message"];
    let calls = assistant["tool_calls"]
        .as_array()
        .filter(|calls| calls.len() == 1)
        .ok_or_else(parse_error)?;
    let call = &calls[0];
    let id = call["id"].as_str().ok_or_else(parse_error)?;
    if choice["finish_reason"] != "tool_calls"
        || call["type"] != "function"
        || call["function"]["name"] != TOOL_NAME
        || id.is_empty()
        || id.len() > 200
        || id.chars().any(char::is_control)
    {
        return Err(parse_error());
    }
    let StrictJSON(arguments) = serde_json::from_str(
        call["function"]["arguments"]
            .as_str()
            .ok_or_else(parse_error)?,
    )
    .map_err(|_| parse_error())?;
    if arguments != json!({"challenge":request.operation_id.to_string()}) {
        return Err(parse_error());
    }
    // 只回传已核实调用；不转发模型附带的未知字段、文本或思考内容。
    Ok(json!({"role":"assistant","content":null,"tool_calls":[{
        "id":id,"type":"function","function":{"name":TOOL_NAME,"arguments":arguments.to_string()}
    }]}))
}

pub(super) fn validate_result(
    protocol: &Protocol,
    model: &str,
    bytes: &[u8],
    expected: &str,
) -> Result<(), CommandError> {
    validate_body(protocol, model, false, bytes).map_err(|_| parse_error())?;
    let choice = message(protocol, model, bytes)?;
    if choice["finish_reason"] != "stop"
        || choice["message"].get("tool_calls").is_some_and(|calls| {
            !calls.is_null() && calls.as_array().is_none_or(|calls| !calls.is_empty())
        })
        || choice["message"]["content"].as_str().map(str::trim) != Some(expected)
    {
        return Err(parse_error());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::provider_probe::ProviderProbeProfile;
    use uuid::Uuid;

    #[test]
    fn tool_probe_rejects_ambiguous_calls_bad_arguments_and_incomplete_results() {
        let request = ProviderProbeRequest {
            operation_id: Uuid::from_u128(0x11111111111141118111111111111111),
            provider_id: Uuid::from_u128(0x22222222222242228222222222222222),
            expected_revision: 0,
            model_id: "model-a".into(),
            timeout_seconds: 5,
            profile: ProviderProbeProfile::TextAndTools,
            confirm: true,
        };
        let response = json!({"id":"c1","object":"chat.completion","model":"model-a","choices":[{"index":0,"message":{"role":"assistant","content":null,"tool_calls":[{"id":"call1","type":"function","function":{"name":TOOL_NAME,"arguments":json!({"challenge":request.operation_id}).to_string()}}]},"finish_reason":"tool_calls"}]});
        let check = |response: &Value| {
            validate_call(
                &Protocol::OpenaiChat,
                &request,
                &serde_json::to_vec(response).unwrap(),
            )
        };
        let assistant = check(&response).unwrap();
        assert_eq!(assistant["tool_calls"][0]["id"], "call1");
        for (pointer, replacement) in [
            ("/choices/0/message/tool_calls/0/id", json!("")),
            (
                "/choices/0/message/tool_calls/0/function/name",
                json!("external_tool"),
            ),
            (
                "/choices/0/message/tool_calls/0/function/arguments",
                json!("{\"challenge\":\"wrong\"}"),
            ),
            (
                "/choices/0/message/tool_calls/0/function/arguments",
                json!(format!(
                    "{{\"challenge\":\"{}\",\"challenge\":\"{}\"}}",
                    request.operation_id, request.operation_id
                )),
            ),
            (
                "/choices/0/message/tool_calls/0/function/arguments",
                json!(json!({"challenge":request.operation_id,"extra":true}).to_string()),
            ),
            ("/choices/0/finish_reason", json!("length")),
        ] {
            let mut invalid = response.clone();
            *invalid.pointer_mut(pointer).unwrap() = replacement;
            assert!(check(&invalid).is_err(), "{pointer}");
        }
        let mut repeated = response.clone();
        let duplicate = repeated["choices"][0]["message"]["tool_calls"][0].clone();
        repeated["choices"][0]["message"]["tool_calls"]
            .as_array_mut()
            .unwrap()
            .push(duplicate);
        assert!(check(&repeated).is_err());
        let result = json!({"id":"c2","object":"chat.completion","model":"model-a","choices":[{"index":0,"message":{"role":"assistant","content":"expected-result"},"finish_reason":"stop"}]});
        assert!(
            validate_result(
                &Protocol::OpenaiChat,
                "model-a",
                &serde_json::to_vec(&result).unwrap(),
                "expected-result"
            )
            .is_ok()
        );
        assert!(
            validate_result(
                &Protocol::OpenaiChat,
                "model-a",
                &serde_json::to_vec(&result).unwrap(),
                "different-result"
            )
            .is_err()
        );
        let mut incomplete = result.clone();
        incomplete["choices"][0]["finish_reason"] = json!("length");
        assert!(
            validate_result(
                &Protocol::OpenaiChat,
                "model-a",
                &serde_json::to_vec(&incomplete).unwrap(),
                "expected-result"
            )
            .is_err()
        );
        let body = serde_json::to_vec(&result).unwrap();
        assert!(
            validate_result(
                &Protocol::OpenaiChat,
                "model-a",
                &body[..body.len() / 2],
                "expected-result"
            )
            .is_err()
        );
        let mut empty_calls = result.clone();
        empty_calls["choices"][0]["message"]["tool_calls"] = json!([]);
        assert!(
            validate_result(
                &Protocol::OpenaiChat,
                "model-a",
                &serde_json::to_vec(&empty_calls).unwrap(),
                "expected-result"
            )
            .is_ok()
        );
        let mut refusal = result;
        refusal["choices"][0]["message"]["refusal"] = json!("refused");
        assert!(
            validate_result(
                &Protocol::OpenaiChat,
                "model-a",
                &serde_json::to_vec(&refusal).unwrap(),
                "expected-result"
            )
            .is_err()
        );
    }

    #[test]
    fn tool_probe_rejects_native_empty_reasoning_signatures_and_wrong_call_terminal() {
        let request = ProviderProbeRequest {
            operation_id: Uuid::from_u128(0x11111111111141118111111111111111),
            provider_id: Uuid::from_u128(0x22222222222242228222222222222222),
            expected_revision: 0,
            model_id: "model-a".into(),
            timeout_seconds: 5,
            profile: ProviderProbeProfile::TextAndTools,
            confirm: true,
        };
        let mut responses = json!({"id":"r1","object":"response","status":"completed","model":"model-a","output":[{"id":"fc1","type":"function_call","status":"completed","call_id":"call1","name":TOOL_NAME,"arguments":json!({"challenge":request.operation_id}).to_string()}]});
        let mut messages = json!({"id":"a1","type":"message","role":"assistant","model":"model-a","content":[{"type":"tool_use","id":"call1","name":TOOL_NAME,"input":{"challenge":request.operation_id}}],"stop_reason":"tool_use","usage":{"input_tokens":4,"output_tokens":2}});
        let mut gemini = json!({"responseId":"g1","modelVersion":"model-a","candidates":[{"content":{"role":"model","parts":[{"functionCall":{"name":TOOL_NAME,"args":{"challenge":request.operation_id}}}]},"finishReason":"STOP"}]});
        let check = |protocol: &Protocol, value: &Value| {
            validate_call(protocol, &request, &serde_json::to_vec(value).unwrap())
        };
        assert!(check(&Protocol::OpenaiResponses, &responses).is_ok());
        responses["output"].as_array_mut().unwrap().push(json!({"id":"reason1","type":"reasoning","summary":[],"encrypted_content":"opaque-signature"}));
        assert!(check(&Protocol::OpenaiResponses, &responses).is_err());
        assert!(check(&Protocol::AnthropicMessages, &messages).is_ok());
        messages["stop_reason"] = json!("end_turn");
        assert!(check(&Protocol::AnthropicMessages, &messages).is_err());
        messages["stop_reason"] = json!("tool_use");
        messages["content"].as_array_mut().unwrap().insert(
            0,
            json!({"type":"thinking","thinking":"","signature":"opaque-signature"}),
        );
        assert!(check(&Protocol::AnthropicMessages, &messages).is_err());
        assert!(check(&Protocol::GeminiNative, &gemini).is_ok());
        gemini["candidates"][0]["content"]["parts"][0]["thoughtSignature"] =
            json!("opaque-signature");
        assert!(check(&Protocol::GeminiNative, &gemini).is_err());
        gemini["candidates"][0]["content"]["parts"][0]
            .as_object_mut()
            .unwrap()
            .remove("thoughtSignature");
        gemini["candidates"][0]["content"]["parts"][0]["thought"] = json!(true);
        assert!(check(&Protocol::GeminiNative, &gemini).is_err());
    }
}
