use super::*;
use crate::{domain::Protocol, router::protocols::gemini_native::GeminiObserver};
use serde_json::json;

fn frame(delta: Value, reason: Value) -> Vec<u8> {
    format!("data: {}\r\n\r\n", json!({"id":"chat-stream","object":"chat.completion.chunk","model":"actual","choices":[{"index":0,"delta":delta,"finish_reason":reason}]})).into_bytes()
}

fn usage(details: Value) -> Vec<u8> {
    format!("data: {}\n\n", json!({"id":"chat-stream","object":"chat.completion.chunk","model":"actual","choices":[],"usage":{"prompt_tokens":12,"completion_tokens":4,"total_tokens":16,"prompt_tokens_details":{"cached_tokens":2,"cache_write_tokens":0},"completion_tokens_details":details}})).into_bytes()
}

fn value(frame: &[u8]) -> Value {
    serde_json::from_slice(frame.strip_prefix(b"data: ").unwrap()).unwrap()
}

#[test]
fn chat_stream_obfuscation_does_not_enter_text_tools_or_usage() {
    for has_tools in [false, true] {
        let mut encoder = GeminiChatEncoder::default();
        let source_list = if has_tools {
            vec![
                frame(
                    json!({"tool_calls":[{"index":0,"id":"call-a","type":"function","function":{"name":"read","arguments":"{\"path\":\"中文\"}"}}]}),
                    json!("tool_calls"),
                ),
                usage(json!({"reasoning_tokens":0})),
            ]
        } else {
            vec![
                frame(json!({"content":"中文"}), json!("stop")),
                usage(json!({"reasoning_tokens":0})),
            ]
        };
        let mut output_list = Vec::new();
        for source in source_list {
            let mut source = value(&source);
            source["obfuscation"] = json!("opaque-padding");
            let source = format!("data: {source}\n\n");
            for byte in source.bytes() {
                output_list.extend(encoder.feed(&[byte]).unwrap().1);
            }
        }
        encoder.feed(b"data: [DONE]\n\n").unwrap();
        output_list.extend(encoder.finish().unwrap());
        let output = value(output_list.last().unwrap());
        assert_eq!(output["usageMetadata"]["candidatesTokenCount"], 4);
        if has_tools {
            assert_eq!(
                output["candidates"][0]["content"]["parts"][0]["functionCall"]["args"],
                json!({"path":"中文"})
            );
        } else {
            assert_eq!(
                value(&output_list[0])["candidates"][0]["content"]["parts"][0]["text"],
                "中文"
            );
        }
        let body = String::from_utf8(output_list.concat()).unwrap();
        assert!(!body.contains("obfuscation") && !body.contains("opaque-padding"));
        assert_eq!(encoder.measurement().usage.input_tokens, Some(10));
        assert_eq!(encoder.measurement().usage.output_tokens, Some(4));
    }
}

#[test]
fn chat_stream_obfuscation_does_not_relax_unknown_business_fields() {
    let mut source = value(&frame(json!({"content":"中文"}), json!("stop")));
    source["obfuscation"] = json!("padding");
    source["unmapped_business_field"] = json!("private");
    assert_eq!(
        GeminiChatEncoder::default().feed(format!("data: {source}\n\n").as_bytes()),
        Err("unsupported_format")
    );
}

#[test]
fn chat_stream_request_sets_stream_and_usage_without_opening_other_protocols() {
    let request = json!({"model":"m","contents":[{"role":"user","parts":[{"text":"问题"}]}]});
    let output = decode_request(&request, &Protocol::OpenaiChat, true).unwrap();
    assert_eq!(output["stream"], true);
    assert_eq!(output["stream_options"]["include_usage"], true);
    for protocol in [Protocol::AnthropicMessages] {
        assert_eq!(
            decode_request(&request, &protocol, true),
            Err("unsupported_format")
        );
    }
}

#[test]
fn chat_stream_emits_utf8_text_before_eof_preserves_native_usage_and_defers_terminal() {
    let mut encoder = GeminiChatEncoder::default();
    let first = frame(json!({"role":"assistant","content":"中文"}), Value::Null);
    let mut output_list = Vec::new();
    for byte in first {
        output_list.extend(encoder.feed(&[byte]).unwrap().1);
    }
    assert_eq!(output_list.len(), 1);
    assert_eq!(
        value(&output_list[0])["candidates"][0]["content"]["parts"][0]["text"],
        "中文"
    );
    assert!(
        encoder
            .feed(&frame(json!({}), json!("stop")))
            .unwrap()
            .1
            .is_empty()
    );
    assert!(
        encoder
            .feed(&usage(json!({"reasoning_tokens":0})))
            .unwrap()
            .1
            .is_empty()
    );
    assert!(encoder.feed(b"data: [DONE]\n\n").unwrap().1.is_empty());
    assert_eq!(encoder.measurement().usage.output_tokens, None);
    let final_list = encoder.finish().unwrap();
    let final_value = value(&final_list[0]);
    assert_eq!(final_value["candidates"][0]["finishReason"], "STOP");
    assert!(final_value["candidates"][0].get("content").is_none());
    assert_eq!(final_value["usageMetadata"]["candidatesTokenCount"], 4);
    assert_eq!(encoder.measurement().usage.input_tokens, Some(10));
    assert_eq!(encoder.measurement().usage.cache_read_tokens, Some(2));
    let mut observer = GeminiObserver::default();
    observer.feed(&output_list.concat()).unwrap();
    observer.feed(&final_list.concat()).unwrap();
    observer.finish().unwrap();
    assert!(encoder.finish().is_err());
    assert!(encoder.feed(b": heartbeat\n\n").is_err());
}

#[test]
fn chat_stream_parallel_arguments_stay_complete_and_ordered_at_eof() {
    let mut encoder = GeminiChatEncoder::default();
    encoder.feed(&frame(json!({"tool_calls":[
        {"index":0,"id":"call-a","type":"function","function":{"name":"read","arguments":"{\"path\":"}},
        {"index":1,"id":"call-b","type":"function","function":{"name":"read","arguments":"{\"path\":"}}
    ]}),Value::Null)).unwrap();
    assert!(
        encoder
            .feed(&frame(
                json!({"tool_calls":[
                    {"index":1,"function":{"arguments":"\"二\"}"}},
                    {"index":0,"function":{"arguments":"\"一\"}"}}
                ]}),
                json!("tool_calls")
            ))
            .unwrap()
            .1
            .is_empty()
    );
    encoder.feed(b"data: [DONE]\n\n").unwrap();
    let output = value(&encoder.finish().unwrap()[0]);
    let part_list = output["candidates"][0]["content"]["parts"]
        .as_array()
        .unwrap();
    assert_eq!(part_list.len(), 2);
    assert_eq!(
        part_list[0]["functionCall"],
        json!({"id":"call-a","name":"read","args":{"path":"一"}})
    );
    assert_eq!(part_list[1]["functionCall"]["args"]["path"], "二");
    assert!(output.get("usageMetadata").is_none());
}

#[test]
fn chat_stream_unknown_reasoning_count_is_omitted_and_length_is_explicit() {
    let mut encoder = GeminiChatEncoder::default();
    encoder
        .feed(&frame(json!({"content":"部分"}), json!("length")))
        .unwrap();
    encoder.feed(&usage(Value::Null)).unwrap();
    encoder.feed(b"data: [DONE]\n\n").unwrap();
    let output = value(&encoder.finish().unwrap()[0]);
    assert_eq!(output["candidates"][0]["finishReason"], "MAX_TOKENS");
    assert!(
        output["usageMetadata"]
            .get("candidatesTokenCount")
            .is_none()
    );
    assert_eq!(encoder.measurement().usage.output_tokens, Some(4));
}

#[test]
fn chat_stream_rejects_unknown_content_tool_identity_and_bad_terminal_without_success() {
    for delta in [
        json!({"reasoning_content":"private"}),
        json!({"refusal":"private"}),
        json!({"content":[{"text":"private"}]}),
        json!({"tool_calls":[{"index":1,"id":"call-a","type":"function","function":{"name":"read","arguments":"{}"}}]}),
        json!({"tool_calls":[{"index":0,"id":"call-a","type":"function","function":{"name":"read","arguments":"{}"}},{"index":1,"id":"call-a","type":"function","function":{"name":"read","arguments":"{}"}}]}),
    ] {
        let mut encoder = GeminiChatEncoder::default();
        assert!(encoder.feed(&frame(delta, Value::Null)).is_err());
        assert!(encoder.finish().is_err());
    }
    for reason in ["stop", "tool_calls", "length"] {
        let mut encoder = GeminiChatEncoder::default();
        encoder.feed(&frame(json!({"tool_calls":[{"index":0,"id":"call-a","type":"function","function":{"name":"read","arguments":"["}}]}),json!(reason))).unwrap();
        encoder.feed(b"data: [DONE]\n\n").unwrap();
        assert!(encoder.finish().is_err());
    }
    let mut encoder = GeminiChatEncoder::default();
    encoder
        .feed(&frame(json!({"content":"ok"}), json!("stop")))
        .unwrap();
    encoder.feed(b"data: [DONE]\n\n").unwrap();
    assert!(
        encoder
            .feed(&frame(json!({"content":"tail"}), Value::Null))
            .is_err()
    );
    // Runtime 读取出错后不会再调用 finish。
}

#[test]
fn chat_stream_rejects_changed_usage_details_and_nonzero_reasoning() {
    let mut encoder = GeminiChatEncoder::default();
    encoder
        .feed(&frame(json!({"content":"ok"}), json!("stop")))
        .unwrap();
    encoder.feed(&usage(json!({"reasoning_tokens":0}))).unwrap();
    assert!(
        encoder
            .feed(&usage(json!({"reasoning_tokens":0})))
            .unwrap()
            .1
            .is_empty()
    );
    assert!(encoder.feed(&usage(json!({"reasoning_tokens":1}))).is_err());
    let mut encoder = GeminiChatEncoder::default();
    encoder
        .feed(&frame(json!({"content":"ok"}), json!("stop")))
        .unwrap();
    encoder.feed(&usage(json!({"reasoning_tokens":1}))).unwrap();
    encoder.feed(b"data: [DONE]\n\n").unwrap();
    assert_eq!(encoder.finish(), Err("unsupported_format"));
}

#[test]
fn chat_stream_multiline_cr_events_preserve_text_and_reject_changed_response_identity() {
    let source: Value = serde_json::from_slice(
        frame(json!({"content":"行一\n行二"}), json!("stop"))
            .strip_prefix(b"data: ")
            .unwrap(),
    )
    .unwrap();
    let multiline = serde_json::to_string_pretty(&source)
        .unwrap()
        .lines()
        .map(|line| format!("data:{line}\r"))
        .collect::<String>()
        + "\rdata:[DONE]\r\r";
    let mut encoder = GeminiChatEncoder::default();
    let (_, output_list) = encoder.feed(multiline.as_bytes()).unwrap();
    assert_eq!(
        value(&output_list[0])["candidates"][0]["content"]["parts"][0]["text"],
        "行一\n行二"
    );
    encoder.finish().unwrap();
    for (field, replacement) in [("id", "different"), ("model", "different")] {
        let mut encoder = GeminiChatEncoder::default();
        encoder
            .feed(&frame(json!({"content":"ok"}), Value::Null))
            .unwrap();
        let mut changed = source.clone();
        changed[field] = json!(replacement);
        let changed_frame = format!("data: {changed}\n\n");
        assert_eq!(encoder.feed(changed_frame.as_bytes()), Err("parse_failed"));
        assert_eq!(encoder.measurement().usage.output_tokens, None);
    }
}

#[test]
fn chat_stream_rejects_changed_call_identity_and_text_after_arguments() {
    for delta in [
        json!({"content":"late"}),
        json!({"tool_calls":[{"index":0,"id":"changed","function":{"arguments":"}"}}]}),
        json!({"tool_calls":[{"index":0,"function":{"name":"changed","arguments":"}"}}]}),
        json!({"tool_calls":[{"index":0,"type":"changed","function":{"arguments":"}"}}]}),
    ] {
        let mut encoder = GeminiChatEncoder::default();
        encoder.feed(&frame(json!({"tool_calls":[{"index":0,"id":"call-a","type":"function","function":{"name":"read","arguments":"{"}}]}),Value::Null)).unwrap();
        assert!(encoder.feed(&frame(delta, json!("tool_calls"))).is_err());
        assert_eq!(encoder.measurement().usage.output_tokens, None);
    }
}

#[test]
fn chat_stream_enforces_event_content_and_block_budgets_and_heartbeat_is_not_progress() {
    let mut encoder = GeminiChatEncoder::default();
    assert_eq!(
        encoder.feed(b": heartbeat\r\n\r\n").unwrap(),
        (false, vec![])
    );
    assert_eq!(
        encoder.feed(&vec![b'x'; 1024 * 1024 + 1]),
        Err("body_too_large")
    );
    let mut encoder = GeminiChatEncoder::default();
    for _ in 0..1024 {
        encoder
            .feed(&frame(json!({"content":"x"}), Value::Null))
            .unwrap();
    }
    assert_eq!(
        encoder.feed(&frame(json!({"content":"x"}), Value::Null)),
        Err("body_too_large")
    );
    let mut encoder = GeminiChatEncoder::default();
    let content = "x".repeat(256 * 1024);
    for _ in 0..40 {
        encoder
            .feed(&frame(json!({"content":content}), Value::Null))
            .unwrap();
    }
    assert_eq!(
        encoder.feed(&frame(json!({"content":"x"}), Value::Null)),
        Err("body_too_large")
    );
}
