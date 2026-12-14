use super::*;
use crate::domain::billing::UsageSnapshot;
use serde_json::{Value, json};

fn request() -> Value {
    serde_json::from_str(include_str!(
        "../../../../tests/fixtures/protocols/anthropic_messages/1/native-inbound/input.json"
    ))
    .unwrap()
}

fn response() -> Value {
    serde_json::from_str(include_str!(
        "../../../../tests/fixtures/protocols/anthropic_messages/1/native-inbound/output.json"
    ))
    .unwrap()
}

fn event_list() -> Vec<Value> {
    serde_json::from_str(include_str!(
        "../../../../tests/fixtures/protocols/anthropic_messages/1/native-inbound/stream.json"
    ))
    .unwrap()
}

fn frame(value: &Value) -> Vec<u8> {
    format!(
        "event: {}\r\ndata: {}\r\n\r\n",
        value["type"].as_str().unwrap(),
        value
    )
    .into_bytes()
}

#[test]
fn messages_request_preserves_native_images_tools_results_and_signed_thinking() {
    let mut payload = request();
    payload["max_tokens"] = json!(2048);
    payload["thinking"] = json!({"type":"enabled","budget_tokens":1024});
    payload["system"] = json!([{"type":"text","text":"保留原文"}]);
    payload["tools"] = json!([{"name":"read-file","input_schema":{"type":"object"}}]);
    payload["tool_choice"] = json!({"type":"auto","disable_parallel_tool_use":true});
    payload["messages"] = json!([
        {"role":"user","content":[{"type":"text","text":"看图"},{"type":"image","source":{"type":"base64","media_type":"image/png","data":"aW1hZ2U="}}]},
        {"role":"assistant","content":[{"type":"thinking","thinking":"思考","signature":"opaque signed value"},{"type":"redacted_thinking","data":"opaque"},{"type":"tool_use","id":"c1","name":"read-file","input":{}}]},
        {"role":"user","content":[{"type":"tool_result","tool_use_id":"c1","content":[{"type":"text","text":"结果"}],"is_error":false},{"type":"text","text":"继续"}]}
    ]);
    let before = payload.clone();
    validate_request(&payload).unwrap();
    assert_eq!(payload, before);
    validate_request(&payload).unwrap();
}

#[test]
fn messages_request_rejects_unmapped_semantics_types_and_invalid_call_history() {
    let mut case_list = Vec::new();
    for (key, value) in [
        ("cache_control", json!({"type":"ephemeral"})),
        ("metadata", json!({})),
        ("service_tier", json!("auto")),
    ] {
        let mut payload = request();
        payload[key] = value;
        case_list.push((payload, "unsupported_format"));
    }
    for (key, value) in [
        ("max_tokens", json!(0)),
        ("max_tokens", json!(-1)),
        ("max_tokens", json!(1.5)),
        ("stream", json!(1)),
        ("top_p", json!(2)),
        ("messages", json!([])),
        ("model", json!("bad\nmodel")),
    ] {
        let mut payload = request();
        payload[key] = value;
        case_list.push((payload, "invalid_input"));
    }
    for (content, code) in [
        (
            json!([{"type":"image","source":{"type":"url","url":"https://example.invalid/x.png"}}]),
            "unsupported_format",
        ),
        (
            json!([{"type":"text","text":"x","cache_control":{"type":"ephemeral"}}]),
            "unsupported_format",
        ),
        (
            json!([{"type":"tool_result","tool_use_id":"orphan","content":"x"}]),
            "invalid_input",
        ),
        (
            json!([{"type":"image","source":{"type":"base64","media_type":"image/png","data":"bad!"}}]),
            "invalid_input",
        ),
    ] {
        let mut payload = request();
        payload["messages"][0]["content"] = content;
        case_list.push((payload, code));
    }
    let call = json!({"role":"assistant","content":[{"type":"tool_use","id":"c1","name":"read","input":{}}]});
    for message_list in [
        json!([{"role":"user","content":"x"},call]),
        json!([{"role":"user","content":"x"},call,{"role":"user","content":[{"type":"text","text":"x"},{"type":"tool_result","tool_use_id":"c1","content":"x"}]}]),
        json!([{"role":"user","content":"x"},call,{"role":"user","content":[{"type":"tool_result","tool_use_id":"c1","content":"x"},{"type":"tool_result","tool_use_id":"c1","content":"x"}]}]),
        json!([{"role":"user","content":"x"},call,{"role":"user","content":[{"type":"tool_result","tool_use_id":"c1","content":"x"}]},call]),
    ] {
        let mut payload = request();
        payload["messages"] = message_list;
        case_list.push((payload, "invalid_input"));
    }
    for (payload, code) in case_list {
        assert_eq!(validate_request(&payload), Err(code), "{payload}");
    }
}

#[test]
fn messages_json_keeps_regular_input_separate_from_cache_and_unknown_counts_unknown() {
    let mut observer = MessagesObserver::default();
    observer.observe_json(&response()).unwrap();
    assert_eq!(
        observer.measurement().actual_model.as_deref(),
        Some("model-a-actual")
    );
    assert_eq!(
        observer.measurement().usage,
        UsageSnapshot {
            input_tokens: Some(10),
            output_tokens: Some(4),
            cache_read_tokens: Some(2),
            cache_write_tokens: Some(3)
        }
    );
    assert!(!observer.measurement().unsupported_pricing);
    assert_eq!(observer.observe_json(&response()), Err("parse_failed"));
    let mut missing = response();
    missing["usage"] = json!({"input_tokens":10,"output_tokens":4,"cache_read_input_tokens":null});
    let mut observer = MessagesObserver::default();
    observer.observe_json(&missing).unwrap();
    assert_eq!(observer.measurement().usage.cache_read_tokens, None);
    assert_eq!(observer.measurement().usage.cache_write_tokens, None);
    missing["usage"] = Value::Null;
    let mut observer = MessagesObserver::default();
    observer.observe_json(&missing).unwrap();
    assert_eq!(observer.measurement().usage, UsageSnapshot::default());
}

#[test]
fn messages_json_preserves_declared_stop_reasons_and_interrupted_output_remains_unknown() {
    for reason in [
        "end_turn",
        "max_tokens",
        "pause_turn",
        "refusal",
        "model_context_window_exceeded",
    ] {
        let mut value = response();
        value["stop_reason"] = json!(reason);
        MessagesObserver::default().observe_json(&value).unwrap();
    }
    let mut observer = MessagesObserver::default();
    observer.feed(&frame(&event_list()[0])).unwrap();
    let partial = observer.measurement();
    assert_eq!(partial.usage.input_tokens, Some(8));
    assert_eq!(partial.usage.output_tokens, None);
    assert_eq!(
        observer.feed(&frame(
            &json!({"type":"error","error":{"message":"private"}})
        )),
        Err("upstream_rejected")
    );
    assert_eq!(observer.measurement().usage.output_tokens, None);
    let mut observer = MessagesObserver::default();
    let mut value_list = event_list();
    value_list[4]["usage"]
        .as_object_mut()
        .unwrap()
        .remove("output_tokens");
    for value in value_list {
        observer.feed(&frame(&value)).unwrap();
    }
    observer.finish().unwrap();
    assert_eq!(observer.measurement().usage.input_tokens, Some(10));
    assert_eq!(observer.measurement().usage.output_tokens, None);
}

#[test]
fn messages_usage_rejects_invalid_counters_and_keeps_unpriced_extra_categories() {
    for usage in [
        json!({"input_tokens":-1}),
        json!({"output_tokens":"4"}),
        json!({"input_tokens":u64::MAX}),
        json!({"input_tokens":i64::MAX,"cache_read_input_tokens":1,"cache_creation_input_tokens":0}),
        json!({"cache_creation_input_tokens":3,"cache_creation":{"ephemeral_5m_input_tokens":2,"ephemeral_1h_input_tokens":2}}),
    ] {
        let mut value = response();
        value["usage"] = usage;
        assert_eq!(
            MessagesObserver::default().observe_json(&value),
            Err("parse_failed")
        );
    }
    for (key, extra) in [
        (
            "cache_creation",
            json!({"ephemeral_5m_input_tokens":1,"ephemeral_1h_input_tokens":2}),
        ),
        ("server_tool_use", json!({"web_search_requests":1})),
        ("service_tier", json!("priority")),
        ("output_tokens_details", json!({"reasoning_tokens":2})),
        ("future_meter", json!(1)),
    ] {
        let mut value = response();
        value["usage"][key] = extra;
        let mut observer = MessagesObserver::default();
        observer.observe_json(&value).unwrap();
        assert!(observer.measurement().unsupported_pricing, "{key}");
        assert_eq!(observer.measurement().usage.input_tokens, Some(10));
    }
}

#[test]
fn messages_stream_handles_utf8_crlf_multiline_and_defers_terminal_until_eof() {
    let source = event_list()
        .iter()
        .map(|value| String::from_utf8(frame(value)).unwrap())
        .collect::<String>();
    for chunk_size in [1, 7, 4096] {
        let mut observer = MessagesObserver::default();
        let mut output_list = Vec::new();
        for chunk in source.as_bytes().chunks(chunk_size) {
            output_list.extend(observer.feed(chunk).unwrap());
        }
        assert_eq!(output_list.len(), 5);
        assert!(
            !String::from_utf8(output_list.concat())
                .unwrap()
                .contains("event: message_stop")
        );
        assert_eq!(
            observer.measurement().usage,
            UsageSnapshot {
                input_tokens: Some(10),
                output_tokens: Some(4),
                cache_read_tokens: Some(2),
                cache_write_tokens: Some(3)
            }
        );
        assert_eq!(observer.finish().unwrap().len(), 1);
        assert!(observer.finish().unwrap().is_empty());
    }
    let mut observer = MessagesObserver::default();
    for value in event_list() {
        let data = serde_json::to_string_pretty(&value)
            .unwrap()
            .lines()
            .map(|line| format!("data: {line}\r"))
            .collect::<String>();
        observer
            .feed(format!("event: {}\r{data}\r", value["type"].as_str().unwrap()).as_bytes())
            .unwrap();
    }
    assert_eq!(observer.finish().unwrap().len(), 1);
}

#[test]
fn messages_stream_preserves_interleaved_tools_signatures_and_native_stop_sequence() {
    let mut observer = MessagesObserver::default();
    let mut value_list = vec![event_list()[0].clone()];
    value_list.extend([
        json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":"","signature":""}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"想法"}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"opaque signature"}}),
        json!({"type":"content_block_stop","index":0}),
        json!({"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"c1","name":"read","input":{}}}),
        json!({"type":"content_block_start","index":2,"content_block":{"type":"tool_use","id":"c2","name":"read","input":{}}}),
        json!({"type":"content_block_delta","index":2,"delta":{"type":"input_json_delta","partial_json":"{\"path\":"}}),
        json!({"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{}"}}),
        json!({"type":"content_block_stop","index":1}),
        json!({"type":"content_block_delta","index":2,"delta":{"type":"input_json_delta","partial_json":"\"文件\"}"}}),
        json!({"type":"content_block_stop","index":2}),
        json!({"type":"message_delta","delta":{"stop_reason":"stop_sequence","stop_sequence":"结束"},"usage":{"output_tokens":4}}),
        json!({"type":"message_stop"}),
    ]);
    let mut output = Vec::new();
    for value in &value_list {
        output.extend(observer.feed(&frame(value)).unwrap());
    }
    output.extend(observer.finish().unwrap());
    let decoded_list: Vec<Value> = output
        .iter()
        .map(|frame| {
            let text = std::str::from_utf8(frame).unwrap();
            serde_json::from_str(
                text.lines()
                    .find_map(|line| line.strip_prefix("data: "))
                    .unwrap(),
            )
            .unwrap()
        })
        .collect();
    assert_eq!(decoded_list, value_list);
}

#[test]
fn messages_stream_rejects_bad_order_missing_signature_tool_json_and_counter_regression() {
    let start = event_list()[0].clone();
    let stop = json!({"type":"message_stop"});
    for tail in [
        vec![stop.clone()],
        vec![start.clone()],
        vec![
            json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"orphan"}}),
        ],
        vec![
            json!({"type":"content_block_start","index":1,"content_block":{"type":"text","text":""}}),
        ],
        vec![
            json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":"x","signature":""}}),
            json!({"type":"content_block_stop","index":0}),
        ],
        vec![
            json!({"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"c1","name":"read","input":{}}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{"}}),
            json!({"type":"content_block_stop","index":0}),
        ],
        vec![
            json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"input_tokens":7}}),
        ],
        vec![
            json!({"type":"message_delta","delta":{"stop_reason":"stop_sequence","stop_sequence":null}}),
        ],
        vec![json!({"type":"message_delta","delta":{"stop_reason":"tool_use"}})],
    ] {
        let mut observer = MessagesObserver::default();
        observer.feed(&frame(&start)).unwrap();
        let error = tail
            .iter()
            .find_map(|value| observer.feed(&frame(value)).err());
        assert_eq!(error, Some("parse_failed"), "{tail:?}");
    }
    let mut observer = MessagesObserver::default();
    assert_eq!(observer.feed(&frame(&stop)), Err("parse_failed"));
    let mut observer = MessagesObserver::default();
    for value in event_list().iter().take(5) {
        observer.feed(&frame(value)).unwrap();
    }
    assert_eq!(observer.finish(), Err("parse_failed"));
}

#[test]
fn messages_stream_rejects_bad_tail_unknown_events_errors_and_all_budgets() {
    for tail in [
        frame(&json!({"type":"ping"})),
        frame(&json!({"type":"message_stop"})),
        frame(&json!({"type":"error","error":{"message":"secret"}})),
    ] {
        let mut observer = MessagesObserver::default();
        for value in event_list() {
            observer.feed(&frame(&value)).unwrap();
        }
        assert_eq!(observer.feed(&tail), Err("parse_failed"));
        assert!(observer.finish().is_err());
    }
    for (tail, code) in [
        (json!({"type":"future_event"}), "unsupported_format"),
        (
            json!({"type":"error","error":{"message":"secret"}}),
            "upstream_rejected",
        ),
    ] {
        let mut observer = MessagesObserver::default();
        observer.feed(&frame(&event_list()[0])).unwrap();
        assert_eq!(observer.feed(&frame(&tail)), Err(code));
    }
    let mut observer = MessagesObserver::default();
    assert_eq!(
        observer.feed(&vec![b'x'; 1024 * 1024 + 1]),
        Err("body_too_large")
    );
    let mut observer = MessagesObserver::default();
    observer.feed(&frame(&event_list()[0])).unwrap();
    observer.feed(&frame(&event_list()[1])).unwrap();
    let huge = frame(
        &json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"x".repeat(512*1024)}}),
    );
    let mut error = None;
    for _ in 0..21 {
        error = observer.feed(&huge).err();
        if error.is_some() {
            break;
        }
    }
    assert_eq!(error, Some("body_too_large"));
    let mut observer = MessagesObserver::default();
    observer.feed(&frame(&event_list()[0])).unwrap();
    for index in 0..1024 {
        observer.feed(&frame(&json!({"type":"content_block_start","index":index,"content_block":{"type":"text","text":""}}))).unwrap();
        observer
            .feed(&frame(&json!({"type":"content_block_stop","index":index})))
            .unwrap();
    }
    assert_eq!(observer.feed(&frame(&json!({"type":"content_block_start","index":1024,"content_block":{"type":"text","text":""}}))),Err("body_too_large"));
}
