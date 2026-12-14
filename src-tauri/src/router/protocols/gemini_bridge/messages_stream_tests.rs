use super::*;
use crate::domain::Protocol;
use crate::router::protocols::gemini_native::GeminiObserver;
use serde_json::{Value, json};

/// 协议与TCP回环共用完整生命周期，计量采用普通输入10/缓存读2/写3/输出4。
pub(crate) fn source_event_list(has_tools: bool, is_length: bool, has_usage: bool) -> Vec<Value> {
    let mut event_list = vec![
        json!({"type":"message_start","message":{"id":"msg-stream","type":"message","role":"assistant","model":"model-a","content":[],"stop_reason":null,"stop_sequence":null,"usage":if has_usage {json!({"input_tokens":10,"cache_read_input_tokens":2,"cache_creation_input_tokens":3,"output_tokens":1})}else{Value::Null}}}),
    ];
    if has_tools {
        for index in 0..2 {
            event_list.push(json!({"type":"content_block_start","index":index,"content_block":{"type":"tool_use","id":format!("call-{index}"),"name":"read","input":{}}}));
        }
        for (index, text) in [
            (0, "{\"path\":"),
            (1, "{\"path\":"),
            (1, "\"二\"}"),
            (0, "\"一\"}"),
        ] {
            event_list.push(json!({"type":"content_block_delta","index":index,"delta":{"type":"input_json_delta","partial_json":text}}));
        }
        for index in [1, 0] {
            event_list.push(json!({"type":"content_block_stop","index":index}));
        }
    } else {
        event_list.extend([
            json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"中文回答"}}),
            json!({"type":"content_block_stop","index":0}),
        ]);
    }
    event_list.push(json!({"type":"message_delta","delta":{"stop_reason":if is_length {"max_tokens"}else if has_tools {"tool_use"}else{"end_turn"},"stop_sequence":null},"usage":if has_usage {json!({"output_tokens":4})}else{Value::Null}}));
    event_list.push(json!({"type":"message_stop"}));
    event_list
}

fn frame(value: &Value) -> Vec<u8> {
    let body = serde_json::to_string_pretty(value)
        .unwrap()
        .lines()
        .map(|line| format!("data: {line}\r\n"))
        .collect::<String>();
    format!("event: {}\r\n{body}\r\n", value["type"].as_str().unwrap()).into_bytes()
}
fn value(frame: &[u8]) -> Value {
    serde_json::from_slice(frame.strip_prefix(b"data: ").unwrap()).unwrap()
}
fn convert(
    event_list: &[Value],
) -> Result<(Vec<Value>, crate::domain::billing::ResponseMeasurement), &'static str> {
    let mut encoder = GeminiMessagesEncoder::default();
    let mut output_list = Vec::new();
    for source in event_list {
        output_list.extend(
            encoder
                .feed(&frame(source))?
                .1
                .iter()
                .map(|frame| value(frame)),
        );
    }
    output_list.extend(encoder.finish()?.iter().map(|frame| value(frame)));
    Ok((output_list, encoder.measurement()))
}

#[test]
fn messages_stream_request_preserves_native_limit_stream_and_rejects_missing_limit() {
    let mut request = json!({"model":"model-a","contents":[{"role":"user","parts":[{"text":"问题"}]}],"generationConfig":{"maxOutputTokens":64}});
    let output = decode_request(&request, &Protocol::AnthropicMessages, true).unwrap();
    assert_eq!(output["stream"], true);
    assert_eq!(output["max_tokens"], 64);
    assert!(output.get("stream_options").is_none() && output.get("store").is_none());
    request.as_object_mut().unwrap().remove("generationConfig");
    assert_eq!(
        decode_request(&request, &Protocol::AnthropicMessages, true),
        Err("unsupported_format")
    );
}

#[test]
fn messages_stream_single_byte_utf8_text_is_immediate_and_eof_keeps_native_cache_counts() {
    let mut encoder = GeminiMessagesEncoder::default();
    let mut output_list = Vec::new();
    for source in source_event_list(false, false, true) {
        for byte in frame(&source) {
            output_list.extend(encoder.feed(&[byte]).unwrap().1);
        }
        if source["type"] == "content_block_delta" {
            assert_eq!(output_list.len(), 1);
        }
        assert_eq!(encoder.measurement().usage.input_tokens, None);
        assert_eq!(encoder.measurement().usage.output_tokens, None);
    }
    assert_eq!(output_list.len(), 1);
    assert_eq!(
        value(&output_list[0])["candidates"][0]["content"]["parts"][0]["text"],
        "中文回答"
    );
    let final_list = encoder.finish().unwrap();
    let last = value(&final_list[0]);
    assert_eq!(last["candidates"][0]["finishReason"], "STOP");
    assert!(last["candidates"][0].get("content").is_none());
    assert_eq!(
        last["usageMetadata"],
        json!({"promptTokenCount":15,"candidatesTokenCount":4,"totalTokenCount":19,"cachedContentTokenCount":2})
    );
    let usage = encoder.measurement().usage;
    assert_eq!(
        (
            usage.input_tokens,
            usage.cache_read_tokens,
            usage.cache_write_tokens,
            usage.output_tokens
        ),
        (Some(10), Some(2), Some(3), Some(4))
    );
    let mut observer = GeminiObserver::default();
    observer.feed(&output_list.concat()).unwrap();
    observer.feed(&final_list.concat()).unwrap();
    observer.finish().unwrap();
    assert!(encoder.finish().is_err());
    assert!(encoder.feed(b": ping\n\n").is_err());
}

#[test]
fn messages_stream_parallel_calls_wait_for_eof_and_publish_in_start_order() {
    let mut encoder = GeminiMessagesEncoder::default();
    for source in source_event_list(true, false, true) {
        assert!(encoder.feed(&frame(&source)).unwrap().1.is_empty());
    }
    let final_list = encoder.finish().unwrap();
    let last = value(&final_list[0]);
    for (index, path) in ["一", "二"].iter().enumerate() {
        assert_eq!(
            last["candidates"][0]["content"]["parts"][index]["functionCall"],
            json!({"id":format!("call-{index}"),"name":"read","args":{"path":path}})
        );
    }
}

#[test]
fn messages_stream_length_and_missing_final_output_never_use_initial_lower_bound() {
    let (output, _) = convert(&source_event_list(false, true, true)).unwrap();
    assert_eq!(
        output.last().unwrap()["candidates"][0]["finishReason"],
        "MAX_TOKENS"
    );
    let mut event_list = source_event_list(false, false, true);
    event_list[4]["usage"] = Value::Null;
    let (output, measurement) = convert(&event_list).unwrap();
    assert_eq!(measurement.usage.output_tokens, None);
    assert_eq!(
        output.last().unwrap()["usageMetadata"]["promptTokenCount"],
        15
    );
    assert!(
        output.last().unwrap()["usageMetadata"]
            .get("candidatesTokenCount")
            .is_none()
    );
    let (output, measurement) = convert(&source_event_list(false, false, false)).unwrap();
    assert!(output.last().unwrap().get("usageMetadata").is_none());
    assert_eq!(measurement.usage.input_tokens, None);
    let mut event_list = source_event_list(false, false, true);
    event_list[0]["message"]["usage"]["cache_creation"] =
        json!({"ephemeral_5m_input_tokens":1,"ephemeral_1h_input_tokens":2});
    assert!(convert(&event_list).unwrap().1.unsupported_pricing);
}

#[test]
fn messages_stream_unknown_semantics_and_bad_lifecycle_fail_closed() {
    for mode in [
        "thinking",
        "citation",
        "unknown",
        "delta",
        "refusal",
        "sequence",
        "missing_stop",
        "duplicate_start",
        "bad_count",
        "unknown_usage",
    ] {
        let mut event_list = source_event_list(false, false, true);
        match mode {
            "thinking" => {
                event_list[1]["content_block"] =
                    json!({"type":"thinking","thinking":"","signature":""})
            }
            "citation" => {
                event_list[1]["content_block"]["citations"] = json!([{"type":"citation"}])
            }
            "unknown" => event_list[2]["unknown"] = json!(true),
            "delta" => event_list[2]["index"] = json!(2),
            "refusal" => event_list[4]["delta"]["stop_reason"] = json!("refusal"),
            "sequence" => {
                event_list[4]["delta"]["stop_reason"] = json!("stop_sequence");
                event_list[4]["delta"]["stop_sequence"] = json!("END");
            }
            "missing_stop" => {
                event_list.remove(3);
            }
            "duplicate_start" => {
                event_list.insert(1, event_list[0].clone());
            }
            "bad_count" => event_list[4]["usage"]["output_tokens"] = json!(0),
            _ => event_list[4]["usage"]["reasoning_tokens"] = json!(1),
        }
        assert!(convert(&event_list).is_err(), "{mode}");
    }
}

#[test]
fn messages_stream_bad_arguments_duplicate_ids_and_text_after_calls_are_rejected() {
    for mode in [
        "bad_json",
        "duplicate_id",
        "initial_and_delta",
        "text_after_tool",
        "primitive",
    ] {
        let mut event_list = source_event_list(true, false, true);
        match mode {
            "bad_json" => event_list[3]["delta"]["partial_json"] = json!("bad"),
            "duplicate_id" => event_list[2]["content_block"]["id"] = json!("call-0"),
            "initial_and_delta" => event_list[1]["content_block"]["input"] = json!({"x":1}),
            "text_after_tool" => event_list[2]["content_block"] = json!({"type":"text","text":""}),
            _ => {
                event_list[3]["delta"]["partial_json"] = json!("[");
                event_list[6]["delta"]["partial_json"] = json!("]");
            }
        }
        assert!(convert(&event_list).is_err(), "{mode}");
    }
}

#[test]
fn messages_stream_terminal_event_is_progress_but_ping_bad_tail_and_truncation_never_finish() {
    let mut encoder = GeminiMessagesEncoder::default();
    assert_eq!(
        encoder
            .feed(b": heartbeat\n\nevent: ping\ndata: {\"type\":\"ping\"}\n\n")
            .unwrap(),
        (false, vec![])
    );
    let event_list = source_event_list(false, false, true);
    for source in &event_list {
        assert!(encoder.feed(&frame(source)).unwrap().0);
    }
    assert_eq!(encoder.measurement().usage.output_tokens, None);
    encoder.feed(b"data: {bad").unwrap();
    assert!(encoder.finish().is_err());
    assert!(convert(&event_list[..event_list.len() - 1]).is_err());
    let mut event_list = event_list;
    event_list.push(json!({"type":"message_stop"}));
    assert_eq!(convert(&event_list).err(), Some("parse_failed"));
}

#[test]
fn messages_stream_event_delta_and_total_content_budgets_reject_without_truncation() {
    let mut encoder = GeminiMessagesEncoder::default();
    assert_eq!(
        encoder.feed(&vec![b'x'; 1024 * 1024 + 1]),
        Err("body_too_large")
    );
    let event_list = source_event_list(false, false, false);
    let mut encoder = GeminiMessagesEncoder::default();
    for source in &event_list[..2] {
        encoder.feed(&frame(source)).unwrap();
    }
    for _ in 0..MAX_CONTENT_BLOCKS {
        encoder.feed(&frame(&event_list[2])).unwrap();
    }
    assert_eq!(encoder.feed(&frame(&event_list[2])), Err("body_too_large"));
    let mut encoder = GeminiMessagesEncoder::default();
    for source in &event_list[..2] {
        encoder.feed(&frame(source)).unwrap();
    }
    for index in 0..11 {
        let mut delta = event_list[2].clone();
        delta["delta"]["text"] = json!("x".repeat(1000000));
        let outcome = encoder.feed(&frame(&delta));
        if index == 10 {
            assert_eq!(outcome, Err("body_too_large"));
        } else {
            outcome.unwrap();
        }
    }
}

#[test]
fn messages_stream_nonempty_initial_text_and_input_are_preserved_without_deltas() {
    let mut event_list = source_event_list(false, false, true);
    event_list[1]["content_block"]["text"] = json!("初始");
    let (output, _) = convert(&event_list).unwrap();
    assert_eq!(
        output[0]["candidates"][0]["content"]["parts"][0]["text"],
        "初始"
    );
    let mut event_list = source_event_list(true, false, true);
    event_list.drain(3..7);
    event_list[1]["content_block"]["input"] = json!({"path":"一"});
    event_list[2]["content_block"]["input"] = json!({"path":"二"});
    assert_eq!(
        convert(&event_list).unwrap().0.last().unwrap()["candidates"][0]["content"]["parts"][0]["functionCall"]
            ["args"],
        json!({"path":"一"})
    );
}

#[test]
fn messages_stream_final_call_event_and_content_block_count_respect_independent_budgets() {
    let mut event_list = source_event_list(true, false, true);
    event_list.drain(3..7);
    for source in &mut event_list[1..3] {
        source["content_block"]["input"] = json!({"path":"x".repeat(600_000)});
    }
    let mut encoder = GeminiMessagesEncoder::default();
    for source in event_list {
        encoder.feed(&frame(&source)).unwrap();
    }
    // 每个上游事件均未超限，但完整函数合并后的终帧超过1MiB。
    assert_eq!(encoder.finish(), Err("body_too_large"));
    assert_eq!(encoder.measurement().usage.output_tokens, None);

    let mut encoder = GeminiMessagesEncoder::default();
    encoder
        .feed(&frame(&source_event_list(false, false, false)[0]))
        .unwrap();
    for index in 0..MAX_CONTENT_BLOCKS {
        encoder.feed(&frame(&json!({"type":"content_block_start","index":index,"content_block":{"type":"text","text":""}}))).unwrap();
        encoder
            .feed(&frame(&json!({"type":"content_block_stop","index":index})))
            .unwrap();
    }
    assert_eq!(encoder.feed(&frame(&json!({"type":"content_block_start","index":MAX_CONTENT_BLOCKS,"content_block":{"type":"text","text":""}}))), Err("body_too_large"));
}
