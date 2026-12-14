use super::*;
use crate::{
    domain::Protocol,
    router::protocols::{gemini_native::GeminiObserver, openai_responses::ResponsesUsageObserver},
};
use serde_json::{Value, json};

/// 协议和真实回环HTTP复用同一组完整生命周期，避免宽松旧夹具掩盖缺少完成事件。
pub(crate) fn source_event_list(has_tools: bool, is_length: bool, has_usage: bool) -> Vec<Value> {
    let initial = json!({"id":"resp-stream","object":"response","model":"model-a","status":"in_progress","output":[]});
    let mut event_list = vec![json!({"type":"response.created","response":initial})];
    let mut output_list = Vec::new();
    if has_tools {
        for index in 0..2 {
            event_list.push(json!({"type":"response.output_item.added","output_index":index,"item":{"id":format!("fc-{index}"),"type":"function_call","status":"in_progress","call_id":format!("call-{index}"),"name":"read","arguments":""}}));
        }
        for (index, delta) in [
            (0, "{\"path\":"),
            (1, "{\"path\":"),
            (1, "\"二\"}"),
            (0, "\"一\"}"),
        ] {
            event_list.push(json!({"type":"response.function_call_arguments.delta","output_index":index,"item_id":format!("fc-{index}"),"delta":delta}));
        }
        for index in 0..2 {
            let arguments = format!("{{\"path\":\"{}\"}}", if index == 0 { "一" } else { "二" });
            event_list.push(json!({"type":"response.function_call_arguments.done","output_index":index,"item_id":format!("fc-{index}"),"arguments":arguments}));
            let item = json!({"id":format!("fc-{index}"),"type":"function_call","status":"completed","call_id":format!("call-{index}"),"name":"read","arguments":arguments});
            event_list
                .push(json!({"type":"response.output_item.done","output_index":index,"item":item}));
            output_list.push(item);
        }
    } else {
        let part = json!({"type":"output_text","text":"中文回答","annotations":[],"logprobs":[]});
        let item = json!({"id":"msg-stream","type":"message","role":"assistant","status":if is_length {"incomplete"}else{"completed"},"content":[part]});
        event_list.extend([
            json!({"type":"response.output_item.added","output_index":0,"item":{"id":"msg-stream","type":"message","role":"assistant","status":"in_progress","content":[]}}),
            json!({"type":"response.content_part.added","item_id":"msg-stream","output_index":0,"content_index":0,"part":{"type":"output_text","text":"","annotations":[],"logprobs":[]}}),
            json!({"type":"response.output_text.delta","item_id":"msg-stream","output_index":0,"content_index":0,"delta":"中文回答","logprobs":[]}),
            json!({"type":"response.output_text.done","item_id":"msg-stream","output_index":0,"content_index":0,"text":"中文回答","logprobs":[]}),
            json!({"type":"response.content_part.done","item_id":"msg-stream","output_index":0,"content_index":0,"part":part}),
            json!({"type":"response.output_item.done","output_index":0,"item":item}),
        ]);
        output_list.push(item);
    }
    let mut terminal = initial;
    terminal["status"] = json!(if is_length { "incomplete" } else { "completed" });
    terminal["output"] = json!(output_list);
    if is_length {
        terminal["incomplete_details"] = json!({"reason":"max_output_tokens"});
    }
    if has_usage {
        terminal["usage"] = json!({"input_tokens":12,"output_tokens":4,"total_tokens":16,"input_tokens_details":{"cached_tokens":2},"output_tokens_details":{"reasoning_tokens":0}});
    }
    event_list.push(json!({"type":if is_length {"response.incomplete"}else{"response.completed"},"response":terminal}));
    for (index, value) in event_list.iter_mut().enumerate() {
        value["sequence_number"] = json!(index);
    }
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

fn convert(event_list: &[Value]) -> Result<Vec<Value>, &'static str> {
    let mut encoder = GeminiResponsesEncoder::default();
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
    Ok(output_list)
}

#[test]
fn responses_stream_request_sets_store_false_without_chat_options() {
    let request = json!({"model":"model-a","contents":[{"role":"user","parts":[{"text":"问题"}]}]});
    let output = decode_request(&request, &Protocol::OpenaiResponses, true).unwrap();
    assert_eq!(output["store"], false);
    assert_eq!(output["stream"], true);
    assert!(output.get("stream_options").is_none());
    assert_eq!(
        decode_request(&request, &Protocol::AnthropicMessages, true),
        Err("unsupported_format")
    );
}

#[test]
fn responses_stream_single_byte_utf8_text_is_immediate_and_terminal_waits_for_eof() {
    let mut encoder = GeminiResponsesEncoder::default();
    let mut output_list = Vec::new();
    for source in source_event_list(false, false, true) {
        for byte in frame(&source) {
            output_list.extend(encoder.feed(&[byte]).unwrap().1);
        }
        if source["type"] == "response.output_text.delta" {
            assert_eq!(output_list.len(), 1);
        }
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
    assert_eq!(last["usageMetadata"]["candidatesTokenCount"], 4);
    let measurement = encoder.measurement();
    assert_eq!(measurement.usage.input_tokens, Some(10));
    assert_eq!(measurement.usage.cache_read_tokens, Some(2));
    let mut observer = GeminiObserver::default();
    observer.feed(&output_list.concat()).unwrap();
    observer.feed(&final_list.concat()).unwrap();
    observer.finish().unwrap();
    assert!(encoder.finish().is_err());
    assert!(encoder.feed(b": ping\n\n").is_err());
}

#[test]
fn responses_stream_parallel_arguments_publish_complete_objects_in_output_order() {
    let mut encoder = GeminiResponsesEncoder::default();
    for source in source_event_list(true, false, false) {
        assert!(encoder.feed(&frame(&source)).unwrap().1.is_empty());
    }
    let output = encoder.finish().unwrap();
    let last = value(&output[0]);
    for (index, path) in ["一", "二"].iter().enumerate() {
        assert_eq!(
            last["candidates"][0]["content"]["parts"][index]["functionCall"],
            json!({"id":format!("call-{index}"),"name":"read","args":{"path":path}})
        );
    }
    assert_eq!(encoder.measurement().usage.output_tokens, None);
}

#[test]
fn responses_stream_length_conversion_does_not_relax_native_incomplete_rejection() {
    let event_list = source_event_list(false, true, true);
    let converted = convert(&event_list).unwrap();
    assert_eq!(
        converted.last().unwrap()["candidates"][0]["finishReason"],
        "MAX_TOKENS"
    );
    let mut observer = ResponsesUsageObserver::default();
    for source in &event_list[..event_list.len() - 1] {
        observer.feed(&frame(source)).unwrap();
    }
    assert_eq!(
        observer.feed(&frame(event_list.last().unwrap())),
        Err("upstream_rejected")
    );
    for reason in ["content_filter", "unknown"] {
        let mut event_list = event_list.clone();
        event_list.last_mut().unwrap()["response"]["incomplete_details"]["reason"] = json!(reason);
        assert_eq!(convert(&event_list), Err("upstream_rejected"));
    }
}

#[test]
fn responses_stream_delta_done_part_item_and_terminal_conflicts_fail_closed() {
    for index in [3, 4, 5, 6, 7] {
        let mut event_list = source_event_list(false, false, true);
        match index {
            3 => event_list[index]["item_id"] = json!("wrong"),
            4 => event_list[index]["text"] = json!("wrong"),
            5 => event_list[index]["part"]["text"] = json!("wrong"),
            6 => event_list[index]["item"]["content"][0]["text"] = json!("wrong"),
            _ => event_list[index]["response"]["output"][0]["content"][0]["text"] = json!("wrong"),
        }
        assert_eq!(convert(&event_list), Err("parse_failed"), "{index}");
    }
    for index in [2, 4, 5, 6] {
        let mut event_list = source_event_list(false, false, true);
        event_list.remove(index);
        assert_eq!(convert(&event_list), Err("parse_failed"), "missing {index}");
    }
    for index in [2, 4, 5, 6] {
        let mut event_list = source_event_list(false, false, true);
        let mut duplicate = event_list[index].clone();
        duplicate["sequence_number"] = json!(index + 1);
        event_list.insert(index + 1, duplicate);
        for (sequence, source) in event_list.iter_mut().enumerate() {
            source["sequence_number"] = json!(sequence);
        }
        assert_eq!(
            convert(&event_list),
            Err("parse_failed"),
            "duplicate {index}"
        );
    }
}

#[test]
fn responses_stream_unknown_semantics_identity_sequence_and_argument_errors_are_rejected() {
    for mode in [
        "sequence",
        "model",
        "unknown",
        "logprobs",
        "refusal",
        "reasoning",
    ] {
        let mut event_list = source_event_list(false, false, true);
        match mode {
            "sequence" => {
                event_list[3]
                    .as_object_mut()
                    .unwrap()
                    .remove("sequence_number");
            }
            "model" => event_list[7]["response"]["model"] = json!("other"),
            "unknown" => event_list[3]["unknown"] = json!(true),
            "logprobs" => event_list[3]["logprobs"] = json!([{"token":"secret"}]),
            "refusal" => event_list[2]["part"]["type"] = json!("refusal"),
            _ => event_list[1]["item"]["type"] = json!("reasoning"),
        }
        assert!(convert(&event_list).is_err(), "{mode}");
    }
    for mode in [
        "duplicate_call",
        "argument_done",
        "item_done",
        "non_object",
        "missing_done",
    ] {
        let mut event_list = source_event_list(true, false, false);
        match mode {
            "duplicate_call" => event_list[2]["item"]["call_id"] = json!("call-0"),
            "argument_done" => event_list[7]["arguments"] = json!("{}"),
            "item_done" => event_list[8]["item"]["name"] = json!("other"),
            "missing_done" => {
                event_list.remove(7);
            }
            _ => {
                event_list[3]["delta"] = json!("[");
                event_list[6]["delta"] = json!("]");
                event_list[7]["arguments"] = json!("[]");
            }
        }
        assert!(convert(&event_list).is_err(), "{mode}");
    }
}

#[test]
fn responses_stream_unknown_usage_is_not_zero_and_nonzero_reasoning_is_not_discarded() {
    let mut event_list = source_event_list(false, false, true);
    event_list.last_mut().unwrap()["response"]["usage"]
        .as_object_mut()
        .unwrap()
        .remove("output_tokens_details");
    let output = convert(&event_list).unwrap();
    assert!(
        output.last().unwrap()["usageMetadata"]
            .get("candidatesTokenCount")
            .is_none()
    );
    event_list.last_mut().unwrap()["response"]["usage"]["output_tokens_details"] =
        json!({"reasoning_tokens":1});
    assert_eq!(convert(&event_list), Err("unsupported_format"));
    let output = convert(&source_event_list(false, false, false)).unwrap();
    assert!(output.last().unwrap().get("usageMetadata").is_none());
}

#[test]
fn responses_stream_bad_tail_missing_eof_and_heartbeat_never_complete_early() {
    let mut encoder = GeminiResponsesEncoder::default();
    assert_eq!(
        encoder.feed(b": heartbeat\r\n\r\n").unwrap(),
        (false, vec![])
    );
    assert!(encoder.finish().is_err());
    for source in source_event_list(false, false, true) {
        encoder.feed(&frame(&source)).unwrap();
    }
    assert_eq!(encoder.measurement().usage.output_tokens, None);
    assert_eq!(
        encoder.feed(&frame(
            &json!({"type":"response.in_progress","sequence_number":8})
        )),
        Err("parse_failed")
    );
    let mut encoder = GeminiResponsesEncoder::default();
    for source in source_event_list(false, false, true) {
        encoder.feed(&frame(&source)).unwrap();
    }
    encoder.feed(b"data: {bad").unwrap();
    assert!(encoder.finish().is_err());
}

#[test]
fn responses_stream_event_content_and_delta_budgets_reject_instead_of_truncating() {
    let mut encoder = GeminiResponsesEncoder::default();
    assert_eq!(
        encoder.feed(&vec![b'x'; 1024 * 1024 + 1]),
        Err("body_too_large")
    );
    let event_list = source_event_list(false, false, false);
    let mut encoder = GeminiResponsesEncoder::default();
    for source in &event_list[..3] {
        encoder.feed(&frame(source)).unwrap();
    }
    for index in 0..MAX_CONTENT_BLOCKS {
        let mut delta = event_list[3].clone();
        delta["sequence_number"] = json!(index + 3);
        encoder.feed(&frame(&delta)).unwrap();
    }
    let mut delta = event_list[3].clone();
    delta["sequence_number"] = json!(MAX_CONTENT_BLOCKS + 3);
    assert_eq!(encoder.feed(&frame(&delta)), Err("body_too_large"));
    let mut encoder = GeminiResponsesEncoder::default();
    for source in &event_list[..3] {
        encoder.feed(&frame(source)).unwrap();
    }
    for index in 0..11 {
        let mut delta = event_list[3].clone();
        delta["sequence_number"] = json!(index + 3);
        delta["delta"] = json!("a".repeat(1000000));
        let outcome = encoder.feed(&frame(&delta));
        if index == 10 {
            assert_eq!(outcome, Err("body_too_large"));
        } else {
            outcome.unwrap();
        }
    }
}
