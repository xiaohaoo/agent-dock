use super::*;

fn request() -> Value {
    serde_json::from_str(include_str!(
        "../../../tests/fixtures/protocols/openai_responses/1/chat-conversion/input.json"
    ))
    .unwrap()
}

fn completed(part: Value) -> Value {
    json!({"id":"resp-conversion","model":"actual-model","status":"completed","output":[{"id":"msg-1","type":"message","role":"assistant","content":[part]}],"usage":{"input_tokens":10,"output_tokens":3,"total_tokens":13}})
}

fn event(value: &Value) -> String {
    format!(
        "event: {}\ndata: {value}\n\n",
        value["type"].as_str().unwrap()
    )
}

#[test]
fn responses_request_preserves_multimodal_schema_and_separates_assistant_tool_call() {
    let expected: Value = serde_json::from_str(include_str!("../../../tests/fixtures/protocols/openai_responses/1/chat-conversion/expected_projection.json")).unwrap();
    let source = request();
    assert_eq!(
        encode_request(&Protocol::OpenaiResponses, &source).unwrap(),
        expected
    );
    assert_eq!(source, request());
    let mut empty_call_request = request();
    empty_call_request["messages"] = json!([{"role":"assistant","content":"正文","tool_calls":[]}]);
    assert_eq!(
        encode_request(&Protocol::OpenaiResponses, &empty_call_request).unwrap()["input"],
        json!([{"role":"assistant","content":"正文"}])
    );
}

#[test]
fn responses_format_supports_plain_json_and_nullable_strict_without_changing_schema() {
    for format in [
        json!({"type":"text"}),
        json!({"type":"json_object"}),
        json!({"type":"json_schema","json_schema":{"name":"result","schema":{},"strict":null}}),
    ] {
        let mut source = request();
        source["response_format"] = format.clone();
        let converted = encode_request(&Protocol::OpenaiResponses, &source).unwrap();
        assert_eq!(converted["text"]["format"]["type"], format["type"]);
        if format["type"] == "json_schema" {
            assert_eq!(converted["text"]["format"]["schema"], json!({}));
            assert!(converted["text"]["format"]["strict"].is_null());
        } else {
            assert_eq!(converted["text"]["format"], format);
        }
    }
}

#[test]
fn responses_request_rejects_unknown_or_invalid_semantics_instead_of_dropping_them() {
    for message in [
        json!({"role":"user","name":"named","content":"hello"}),
        json!({"role":"assistant","content":null,"refusal":"不能回答"}),
        json!({"role":"user","content":[{"type":"input_audio","input_audio":{"data":"opaque","format":"wav"}}]}),
        json!({"role":"assistant","content":[{"type":"image_url","image_url":{"url":"https://example.com/a.png"}}]}),
        json!({"role":"user","content":[{"type":"text","text":"x","unknown":true}]}),
        json!({"role":"tool","tool_call_id":"c","content":[{"type":"text","text":"x"}]}),
        json!({"role":"tool","tool_call_id":"c"}),
        json!({"role":"assistant","content":null,"tool_calls":[]}),
        json!({"role":"assistant","content":null}),
        json!({"role":"user","content":[]}),
        json!({"role":"user","content":[{"type":"image_url","image_url":{"url":"https://example.com/a.png","detail":"unknown"}}]}),
        json!({"role":"user","content":[{"type":"image_url","image_url":{"url":"file:///private.png"}}]}),
        json!({"role":"user","content":[{"type":"image_url","image_url":{"url":"data:image/png;base64,!invalid"}}]}),
    ] {
        let mut source = request();
        source["messages"] = json!([message]);
        assert!(encode_request(&Protocol::OpenaiResponses, &source).is_err());
    }
    for format in [
        json!({"type":"xml"}),
        json!({"type":"json_object","schema":{}}),
        json!({"type":"json_schema","json_schema":{"name":"a","schema":{},"unknown":true}}),
        json!({"type":"json_schema","json_schema":{"name":"bad name","schema":{}}}),
        json!({"type":"json_schema","json_schema":{"name":"a","schema":[],"strict":true}}),
        json!({"type":"json_schema","json_schema":{"name":"a","schema":{},"strict":"true"}}),
    ] {
        let mut source = request();
        source["response_format"] = format;
        assert!(encode_request(&Protocol::OpenaiResponses, &source).is_err());
    }
}

#[test]
fn responses_json_preserves_refusal_and_incomplete_finish_reasons() {
    let source = completed(json!({"type":"refusal","refusal":"无法帮助"}));
    let converted =
        decode_response(&Protocol::OpenaiResponses, &source, "requested-model").unwrap();
    assert_eq!(converted["choices"][0]["message"]["refusal"], "无法帮助");
    assert!(converted["choices"][0]["message"]["content"].is_null());
    assert_eq!(converted["model"], "actual-model");
    for (reason, finish) in [
        ("max_output_tokens", "length"),
        ("content_filter", "content_filter"),
    ] {
        let mut source = source.clone();
        source["status"] = json!("incomplete");
        source["incomplete_details"] = json!({"reason":reason});
        assert_eq!(
            decode_response(&Protocol::OpenaiResponses, &source, "m").unwrap()["choices"][0]["finish_reason"],
            finish
        );
    }
    for status in [
        json!("failed"),
        json!("in_progress"),
        json!("cancelled"),
        json!(false),
        Value::Null,
    ] {
        let mut source = source.clone();
        source["status"] = status;
        assert!(decode_response(&Protocol::OpenaiResponses, &source, "m").is_err());
    }
    let mut unknown = source.clone();
    unknown["output"][0]["content"][0] = json!({"type":"audio","data":"opaque"});
    assert_eq!(
        decode_response(&Protocol::OpenaiResponses, &unknown, "m"),
        Err(AdapterError::UnsupportedFormat)
    );
}

#[test]
fn responses_full_message_and_refusal_streams_survive_utf8_fragmentation_without_duplicates() {
    for (kind, field, text) in [
        ("output_text", "text", "中文回答"),
        ("refusal", "refusal", "无法帮助"),
    ] {
        let mut part = json!({"type":kind});
        part[field] = json!(text);
        let completed = completed(part.clone());
        let mut empty = part.clone();
        empty[field] = json!("");
        let sequence = vec![
            json!({"type":"response.created","response":{"id":"resp-conversion","model":"actual-model","status":"in_progress"}}),
            json!({"type":"response.output_item.added","output_index":0,"item":{"id":"msg-1","type":"message","role":"assistant","content":[]}}),
            json!({"type":"response.content_part.added","item_id":"msg-1","output_index":0,"content_index":0,"part":empty}),
            json!({"type":format!("response.{kind}.delta"),"item_id":"msg-1","output_index":0,"content_index":0,"delta":text}),
            {
                let mut done = json!({"type":format!("response.{kind}.done"),"item_id":"msg-1","output_index":0,"content_index":0});
                done[field] = json!(text);
                done
            },
            json!({"type":"response.content_part.done","item_id":"msg-1","output_index":0,"content_index":0,"part":part}),
            json!({"type":"response.output_item.done","output_index":0,"item":completed["output"][0]}),
            json!({"type":"response.completed","response":completed}),
        ];
        let source: String = sequence.iter().map(event).collect();
        for chunk_size in [1, 7, source.len()] {
            let mut adapter =
                ProtocolStreamAdapter::new(Protocol::OpenaiResponses, "requested-model".into());
            let mut output_list = Vec::new();
            for chunk in source.as_bytes().chunks(chunk_size) {
                output_list.extend(adapter.feed(chunk).unwrap());
            }
            adapter.finish().unwrap();
            let output = String::from_utf8(output_list.concat()).unwrap();
            assert_eq!(output.matches(text).count(), 1);
            assert_eq!(output.matches("[DONE]").count(), 1);
            assert!(output.contains("\"finish_reason\":\"stop\""));
            assert!(output.contains("\"total_tokens\":13"));
            if kind == "refusal" {
                assert!(output.contains("\"refusal\":\"无法帮助\""));
            }
            assert_eq!(
                adapter.feed(event(&sequence[1]).as_bytes()),
                Err("parse_failed")
            );
        }
    }
}

#[test]
fn responses_stream_maps_incomplete_and_rejects_unsupported_events_and_failed_terminals() {
    for (reason, finish) in [
        ("max_output_tokens", "length"),
        ("content_filter", "content_filter"),
    ] {
        let mut source = completed(json!({"type":"output_text","text":"partial"}));
        source["status"] = json!("incomplete");
        source["incomplete_details"] = json!({"reason":reason});
        let mut adapter = ProtocolStreamAdapter::new(Protocol::OpenaiResponses, "m".into());
        let output = adapter
            .feed(event(&json!({"type":"response.incomplete","response":source})).as_bytes())
            .unwrap();
        adapter.finish().unwrap();
        assert!(
            String::from_utf8(output.concat())
                .unwrap()
                .contains(&format!("\"finish_reason\":\"{finish}\""))
        );
    }
    for value in [
        json!({"type":"response.failed","response":{"status":"failed","error":{"message":"sensitive-error"}}}),
        json!({"type":"response.incomplete","response":{"status":"incomplete","incomplete_details":{"reason":"unknown"}}}),
        json!({"type":"response.completed","response":{"status":"incomplete"}}),
        json!({"type":"response.content_part.added","part":{"type":"audio"}}),
        json!({"type":"response.output_item.added","item":{"type":"web_search_call"}}),
        json!({"type":"response.output_text.delta","delta":123}),
    ] {
        let mut adapter = ProtocolStreamAdapter::new(Protocol::OpenaiResponses, "m".into());
        let error = adapter.feed(event(&value).as_bytes()).unwrap_err();
        assert!(!error.contains("sensitive-error"));
        assert_eq!(adapter.finish(), Err("parse_failed"));
    }
}
