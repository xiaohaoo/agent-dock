use super::*;
use crate::{
    domain::Protocol,
    router::protocols::{adapters, openai_responses::ResponsesUsageObserver},
};
use serde_json::{Value, json};
use uuid::Uuid;

fn payload() -> Value {
    json!({"model":"m","input":"你好","store":false,"max_output_tokens":64})
}
fn chunk(delta: Value, finish: Value) -> Value {
    json!({"id":"chat-fixture","object":"chat.completion.chunk","model":"actual","choices":[{"index":0,"delta":delta,"finish_reason":finish}]})
}
fn frame(value: &Value) -> Vec<u8> {
    format!("data: {value}\n\n").into_bytes()
}

#[test]
fn responses_bridge_request_preserves_text_images_functions_schema_and_explicit_strict() {
    let mut value = payload();
    value["instructions"] = json!("必须准确");
    value["input"] = json!([
        {"role":"user","content":[{"type":"input_text","text":"看图"},{"type":"input_image","image_url":"data:image/png;base64,aW1hZ2U=","detail":"low"}]},
        {"type":"function_call","call_id":"a","name":"read","arguments":"{}"},
        {"type":"function_call","call_id":"b","name":"read","arguments":"{}"},
        {"type":"function_call_output","call_id":"a","output":"甲"},
        {"type":"function_call_output","call_id":"b","output":"乙"}
    ]);
    value["tools"] =
        json!([{"type":"function","name":"read","parameters":{"type":"object"},"strict":false}]);
    value["text"] = json!({"format":{"type":"json_schema","name":"answer","schema":{"type":"object"},"strict":true}});
    let chat = decode_request(&value, &Protocol::OpenaiChat).unwrap();
    assert_eq!(
        chat["messages"][0],
        json!({"role":"system","content":"必须准确"})
    );
    assert_eq!(
        chat["messages"][1]["content"][1]["image_url"]["detail"],
        "low"
    );
    assert_eq!(
        chat["messages"][2]["tool_calls"].as_array().unwrap().len(),
        2
    );
    assert_eq!(chat["messages"][3]["tool_call_id"], "a");
    assert_eq!(chat["messages"][4]["tool_call_id"], "b");
    assert_eq!(chat["tools"][0]["function"]["strict"], false);
    assert_eq!(chat["response_format"]["json_schema"]["name"], "answer");
    value.as_object_mut().unwrap().remove("text");
    value["input"][0]["content"][1]["detail"] = json!("auto");
    for protocol in [Protocol::AnthropicMessages, Protocol::GeminiNative] {
        let chat = decode_request(&value, &protocol).unwrap();
        assert!(adapters::encode_request(&protocol, &chat).is_ok());
    }
}

#[test]
fn responses_bridge_request_rejects_state_unknown_fields_and_untranslatable_defaults() {
    for patch in [
        json!({"store":true}),
        json!({"previous_response_id":"prior"}),
        json!({"include":["reasoning.encrypted_content"]}),
        json!({"input":[{"type":"reasoning","encrypted_content":"opaque"}]}),
        json!({"input":[{"role":"user","content":[{"type":"input_image","file_id":"file"}]}]}),
        json!({"tools":[{"type":"function","name":"f","parameters":{}}]}),
        json!({"tools":[{"type":"web_search"}]}),
        json!({"input":[{"type":"function_call","call_id":"a","name":"read","arguments":"[]"}]}),
        json!({"input":[{"type":"function_call_output","call_id":"orphan","output":"result"}]}),
        json!({"input":[{"role":"user","content":[{"type":"input_text","text":"x","prompt_cache_breakpoint":{"mode":"explicit"}}]}]}),
    ] {
        let mut value = payload();
        value
            .as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        assert!(
            decode_request(&value, &Protocol::OpenaiChat).is_err(),
            "{patch}"
        );
    }
    for patch in [
        json!({"parallel_tool_calls":false}),
        json!({"reasoning":{"effort":"high"}}),
        json!({"tools":[{"type":"function","name":"f","parameters":{},"strict":true}]}),
    ] {
        let mut value = payload();
        value
            .as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        assert!(decode_request(&value, &Protocol::OpenaiChat).is_ok());
        assert_eq!(
            decode_request(&value, &Protocol::AnthropicMessages),
            Err("unsupported_format")
        );
        assert_eq!(
            decode_request(&value, &Protocol::GeminiNative),
            Err("unsupported_format")
        );
    }
    for target in [Protocol::AnthropicMessages, Protocol::GeminiNative] {
        let mut value = payload();
        value["input"] = json!([{"role":"user","content":[{"type":"input_image","image_url":"data:image/png;base64,aW1hZ2U=","detail":"high"}]}]);
        assert_eq!(decode_request(&value, &target), Err("unsupported_format"));
    }
    let mut value = payload();
    value["top_p"] = json!(0.5);
    assert_eq!(
        decode_request(&value, &Protocol::GeminiNative),
        Err("unsupported_format")
    );
}

#[test]
fn responses_bridge_json_encodes_refusal_calls_and_incomplete_without_inventing_usage() {
    for (finish, status, reason) in [
        ("stop", "completed", None),
        ("tool_calls", "completed", None),
        ("length", "incomplete", Some("max_output_tokens")),
        ("content_filter", "incomplete", Some("content_filter")),
    ] {
        let chat = json!({"id":"c","object":"chat.completion","model":"actual","choices":[{"index":0,"message":{"role":"assistant","content":"文本","refusal":"拒绝","tool_calls":[{"id":"a","type":"function","function":{"name":"read","arguments":"{}"}}]},"finish_reason":finish}]});
        let mut encoder = ResponsesEncoder::new(Uuid::new_v4(), 123);
        let response = encoder.encode_json(&chat).unwrap();
        assert_eq!(response["status"], status);
        assert_eq!(response["incomplete_details"]["reason"].as_str(), reason);
        assert_eq!(response["output"][0]["content"][0]["text"], "文本");
        assert_eq!(response["output"][0]["content"][1]["refusal"], "拒绝");
        assert_eq!(response["output"][1]["call_id"], "a");
        assert!(response["usage"].is_null());
        assert!(encoder.encode_json(&chat).is_err());
    }
}

#[test]
fn responses_bridge_stream_preserves_interleaved_call_arguments_indices_sequence_and_terminal() {
    let mut encoder = ResponsesEncoder::new(Uuid::new_v4(), 123);
    let mut event_list = Vec::new();
    for value in [
        chunk(json!({"role":"assistant","content":"开始"}), Value::Null),
        chunk(
            json!({"tool_calls":[{"index":0,"id":"a","type":"function","function":{"name":"read","arguments":"{\"a\":"}},{"index":1,"id":"b","type":"function","function":{"name":"read","arguments":"{\"b\":"}}]}),
            Value::Null,
        ),
        chunk(
            json!({"tool_calls":[{"index":1,"function":{"arguments":"2}"}},{"index":0,"function":{"arguments":"1}"}}]}),
            Value::Null,
        ),
        chunk(json!({}), json!("tool_calls")),
        json!({"id":"chat-fixture","model":"actual","choices":[],"usage":{"prompt_tokens":12,"completion_tokens":4,"total_tokens":16,"prompt_tokens_details":{"cached_tokens":2}}}),
    ] {
        event_list.extend(encoder.feed_frame(&frame(&value)).unwrap());
    }
    assert!(
        !String::from_utf8(event_list.concat())
            .unwrap()
            .contains("response.completed")
    );
    event_list.extend(encoder.finish().unwrap());
    let mut observer = ResponsesUsageObserver::default();
    for (index, event) in event_list.iter().enumerate() {
        let value: Value = serde_json::from_str(
            std::str::from_utf8(event)
                .unwrap()
                .lines()
                .find_map(|line| line.strip_prefix("data: "))
                .unwrap(),
        )
        .unwrap();
        assert_eq!(value["sequence_number"], index);
        observer.feed(event).unwrap();
    }
    observer.finish().unwrap();
    let final_value: Value = serde_json::from_str(
        std::str::from_utf8(event_list.last().unwrap())
            .unwrap()
            .lines()
            .find_map(|line| line.strip_prefix("data: "))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        final_value["response"]["output"][1]["arguments"],
        "{\"a\":1}"
    );
    assert_eq!(
        final_value["response"]["output"][2]["arguments"],
        "{\"b\":2}"
    );
    assert_eq!(observer.measurement().usage.input_tokens, Some(10));
    assert_eq!(observer.measurement().usage.output_tokens, Some(4));
}

#[test]
fn responses_bridge_output_rejects_unknown_semantics_duplicate_ids_and_unfinished_calls() {
    for delta in [
        json!({"reasoning_content":"不能冒充摘要"}),
        json!({"audio":{"id":"a"}}),
        json!({"annotations":[{"type":"url_citation"}]}),
        json!({"content":[{"type":"image"}]}),
    ] {
        let mut encoder = ResponsesEncoder::new(Uuid::new_v4(), 123);
        assert_eq!(
            encoder.feed_frame(&frame(&chunk(delta, Value::Null))),
            Err("unsupported_format")
        );
    }
    let mut encoder = ResponsesEncoder::new(Uuid::new_v4(), 123);
    encoder
        .feed_frame(&frame(&chunk(
            json!({"tool_calls":[{"index":0,"id":"a","function":{"name":"read","arguments":"{"}}]}),
            json!("tool_calls"),
        )))
        .unwrap();
    assert_eq!(encoder.finish(), Err("parse_failed"));
    let mut encoder = ResponsesEncoder::new(Uuid::new_v4(), 123);
    encoder
        .feed_frame(&frame(&chunk(json!({"content":"x"}), Value::Null)))
        .unwrap();
    assert_eq!(encoder.finish(), Err("parse_failed"));
    let mut encoder = ResponsesEncoder::new(Uuid::new_v4(), 123);
    assert_eq!(encoder.feed_frame(&frame(&chunk(json!({"tool_calls":[{"index":0,"id":"a","function":{"name":"f","arguments":"{}"}},{"index":1,"id":"a","function":{"name":"f","arguments":"{}"}}]}),Value::Null))),Err("parse_failed"));
}

#[test]
fn responses_bridge_json_uses_total_budget_while_stream_terminal_respects_event_budget() {
    let content = "x".repeat(1024 * 1024 + 1);
    let chat = json!({"model":"actual","choices":[{"index":0,"message":{"role":"assistant","content":content},"finish_reason":"stop"}]});
    let mut encoder = ResponsesEncoder::new(Uuid::new_v4(), 123);
    assert_eq!(
        encoder.encode_json(&chat).unwrap()["output"][0]["content"][0]["text"],
        content
    );
    let mut encoder = ResponsesEncoder::new(Uuid::new_v4(), 123);
    for _ in 0..3 {
        encoder
            .feed_frame(&frame(&chunk(
                json!({"content":"x".repeat(400_000)}),
                Value::Null,
            )))
            .unwrap();
    }
    encoder
        .feed_frame(&frame(&chunk(json!({}), json!("stop"))))
        .unwrap();
    assert_eq!(encoder.finish(), Err("body_too_large"));
    let mut encoder = ResponsesEncoder::new(Uuid::new_v4(), 123);
    let mut oversized = chat;
    oversized["choices"][0]["message"]["content"] = json!("x".repeat(10 * 1024 * 1024));
    assert_eq!(encoder.encode_json(&oversized), Err("body_too_large"));
}

#[test]
fn responses_bridge_native_json_preserves_limits_model_identity_and_rejects_missing_terminal_or_multiple_candidates()
 {
    let mut anthropic = json!({"id":"a","model":"actual","content":[{"type":"text","text":"x"}],"stop_reason":"max_tokens"});
    let chat =
        adapters::decode_response(&Protocol::AnthropicMessages, &anthropic, "requested").unwrap();
    assert_eq!(chat["choices"][0]["finish_reason"], "length");
    anthropic.as_object_mut().unwrap().remove("stop_reason");
    assert!(
        adapters::decode_response(&Protocol::AnthropicMessages, &anthropic, "requested").is_err()
    );
    let mut gemini = json!({"responseId":"g","modelVersion":"actual","candidates":[{"content":{"parts":[{"text":"x"}]},"finishReason":"MAX_TOKENS"}]});
    let chat = adapters::decode_response(&Protocol::GeminiNative, &gemini, "requested").unwrap();
    assert_eq!(chat["model"], "actual");
    assert_eq!(chat["choices"][0]["finish_reason"], "length");
    let candidate = gemini["candidates"][0].clone();
    gemini["candidates"].as_array_mut().unwrap().push(candidate);
    assert!(adapters::decode_response(&Protocol::GeminiNative, &gemini, "requested").is_err());
    gemini["candidates"].as_array_mut().unwrap().pop();
    gemini["candidates"][0]
        .as_object_mut()
        .unwrap()
        .remove("finishReason");
    assert!(adapters::decode_response(&Protocol::GeminiNative, &gemini, "requested").is_err());
}
