use super::*;
use crate::router::protocols::openai_chat::ChatUsageObserver;

fn input() -> Value {
    serde_json::from_str(include_str!(
        "../../../../tests/fixtures/protocols/anthropic_messages/1/chat-json/input.json"
    ))
    .unwrap()
}

fn chat() -> Value {
    json!({"id":"chat-test","object":"chat.completion","model":"actual-model","choices":[{"index":0,"message":{"role":"assistant","content":"中文回答"},"finish_reason":"stop"}],"usage":{"prompt_tokens":12,"completion_tokens":4,"total_tokens":16,"prompt_tokens_details":{"cached_tokens":2,"cache_write_tokens":0}}})
}

fn encode(value: &Value) -> Result<Value, &'static str> {
    let mut observer = ChatUsageObserver::new(false);
    observer.feed(&serde_json::to_vec(value).unwrap())?;
    observer.finish()?;
    encode_json(value, &observer.measurement(), uuid::Uuid::nil())
}

#[test]
fn messages_bridge_request_preserves_text_images_tools_history_and_parameters() {
    let expected: Value = serde_json::from_str(include_str!(
        "../../../../tests/fixtures/protocols/anthropic_messages/1/chat-json/request.json"
    ))
    .unwrap();
    assert_eq!(
        decode_request(&input(), &Protocol::OpenaiChat).unwrap(),
        expected
    );
    for (source, expected) in [("auto", "auto"), ("any", "required"), ("none", "none")] {
        let mut value = input();
        value["tool_choice"] = json!({"type":source,"disable_parallel_tool_use":false});
        let converted = decode_request(&value, &Protocol::OpenaiChat).unwrap();
        assert_eq!(converted["tool_choice"], expected);
        assert_eq!(converted["parallel_tool_calls"], true);
    }
}

#[test]
fn messages_bridge_request_rejects_unmapped_semantics_before_dispatch() {
    let mut input_list = Vec::new();
    for (key, field) in [
        ("stream", json!(true)),
        ("thinking", json!({"type":"disabled"})),
        ("top_k", json!(10)),
        ("stop_sequences", json!(["END"])),
        ("metadata", json!({})),
    ] {
        let mut value = input();
        value[key] = field;
        input_list.push((key, value));
    }
    let mut value = input();
    value["messages"][2]["content"][0]["is_error"] = json!(true);
    input_list.push(("error_result", value));
    let mut value = input();
    value["messages"][2]["content"][0]["content"] = json!([{"type":"image","source":{"type":"base64","media_type":"image/png","data":"aW1hZ2U="}}]);
    input_list.push(("image_result", value));
    let mut value = input();
    value["messages"]
        .as_array_mut()
        .unwrap()
        .push(json!({"role":"assistant","content":"prefill"}));
    input_list.push(("prefill", value));
    let mut value = input();
    value["messages"][1]["content"]
        .as_array_mut()
        .unwrap()
        .push(json!({"type":"text","text":"after tool"}));
    input_list.push(("interleaved", value));
    let mut value = input();
    value["messages"]
        .as_array_mut()
        .unwrap()
        .push(json!({"role":"user","content":"same role"}));
    input_list.push(("same_role", value));
    let mut value = input();
    value["messages"][1]["content"]
        .as_array_mut()
        .unwrap()
        .insert(
            0,
            json!({"type":"thinking","thinking":"private","signature":"opaque"}),
        );
    input_list.push(("signed", value));
    for (name, value) in input_list {
        assert_eq!(
            decode_request(&value, &Protocol::OpenaiChat),
            Err("unsupported_format"),
            "{name}"
        );
    }
    for target in [Protocol::AnthropicMessages] {
        assert_eq!(decode_request(&input(), &target), Err("unsupported_format"));
    }
    let mut invalid = input();
    invalid["max_tokens"] = json!(0);
    assert_eq!(
        decode_request(&invalid, &Protocol::OpenaiChat),
        Err("invalid_input")
    );
}

#[test]
fn messages_bridge_json_preserves_model_usage_and_stop_reason_without_recounting_cache() {
    let mut value = chat();
    let converted = encode(&value).unwrap();
    assert_eq!(converted["model"], "actual-model");
    assert_eq!(
        converted["usage"],
        json!({"input_tokens":10,"output_tokens":4,"cache_read_input_tokens":2,"cache_creation_input_tokens":0})
    );
    assert_eq!(converted["stop_reason"], "end_turn");
    assert!(converted["stop_sequence"].is_null());
    value["choices"][0]["message"]["tool_calls"] = json!([{"id":"call-a","type":"function","function":{"name":"read","arguments":"{\"path\":\"文件\"}"}},{"id":"call-b","type":"function","function":{"name":"read","arguments":"{}"}}]);
    value["choices"][0]["finish_reason"] = json!("tool_calls");
    let converted = encode(&value).unwrap();
    assert_eq!(converted["content"][1]["input"], json!({"path":"文件"}));
    assert_eq!(converted["content"][2]["id"], "call-b");
    assert_eq!(converted["stop_reason"], "tool_use");
    value["choices"][0]["finish_reason"] = json!("length");
    assert_eq!(encode(&value).unwrap()["stop_reason"], "max_tokens");
}

#[test]
fn messages_bridge_json_rejects_unknown_usage_unmapped_content_and_invalid_terminals() {
    for key in [
        "reasoning_content",
        "refusal",
        "audio",
        "annotations",
        "unknown_extension",
    ] {
        let mut value = chat();
        value["choices"][0]["message"][key] = json!("private");
        assert_eq!(encode(&value), Err("unsupported_format"), "{key}");
    }
    for key in ["cached_tokens", "cache_write_tokens"] {
        for field in [Value::Null, json!(-1)] {
            let mut value = chat();
            value["usage"]["prompt_tokens_details"][key] = field;
            assert!(encode(&value).is_err());
        }
        let mut value = chat();
        value["usage"]["prompt_tokens_details"]
            .as_object_mut()
            .unwrap()
            .remove(key);
        assert_eq!(encode(&value), Err("unsupported_format"));
    }
    let mut value = chat();
    value.as_object_mut().unwrap().remove("usage");
    assert_eq!(encode(&value), Err("unsupported_format"));
    for reason in ["tool_calls", "content_filter", "future"] {
        let mut value = chat();
        value["choices"][0]["finish_reason"] = json!(reason);
        assert_eq!(encode(&value), Err("unsupported_format"));
    }
    let mut value = chat();
    value["usage"]["completion_tokens_details"] = json!({"reasoning_tokens":1});
    assert_eq!(encode(&value), Err("unsupported_format"));
}

#[test]
fn messages_bridge_json_rejects_invalid_tool_arguments_identity_duplicates_and_limits() {
    for arguments in ["{", "[]", "null"] {
        let mut value = chat();
        value["choices"][0]["finish_reason"] = json!("tool_calls");
        value["choices"][0]["message"]["tool_calls"] = json!([{"id":"call-a","type":"function","function":{"name":"read","arguments":arguments}}]);
        assert_eq!(encode(&value), Err("parse_failed"));
    }
    let mut value = chat();
    value["choices"][0]["finish_reason"] = json!("tool_calls");
    let call = json!({"id":"same","type":"function","function":{"name":"read","arguments":"{}"}});
    value["choices"][0]["message"]["tool_calls"] = json!([call.clone(), call.clone()]);
    assert_eq!(encode(&value), Err("parse_failed"));
    value["choices"][0]["message"]["tool_calls"] =
        json!([{"id":"bad\nID","type":"function","function":{"name":"read","arguments":"{}"}}]);
    assert_eq!(encode(&value), Err("parse_failed"));
    value["choices"][0]["message"]["tool_calls"] = json!(vec![call; 1024]);
    assert_eq!(encode(&value), Err("body_too_large"));
    let mut value = chat();
    value["choices"][0]["message"]["content"] = json!("x".repeat(MAX_BODY_BYTES));
    assert_eq!(encode(&value), Err("body_too_large"));
}

#[test]
fn messages_bridge_request_rejects_json_string_expansion_over_body_budget() {
    let mut value = input();
    value["messages"][1]["content"][1]["input"]["path"] = json!("\"".repeat(3 * 1024 * 1024));
    assert!(serde_json::to_vec(&value).unwrap().len() < MAX_BODY_BYTES);
    assert_eq!(
        decode_request(&value, &Protocol::OpenaiChat),
        Err("body_too_large")
    );
}

#[test]
fn messages_bridge_responses_target_uses_verified_responses_adapter_and_preserves_usage_details() {
    let converted = decode_request(&input(), &Protocol::OpenaiResponses).unwrap();
    assert_eq!(converted["model"], "model-a");
    assert_eq!(converted["max_output_tokens"], 64);
    assert_eq!(converted["input"][0]["role"], "system");
    assert_eq!(converted["input"][1]["content"][1]["type"], "input_image");
    assert_eq!(converted["tools"][0]["type"], "function");
    assert_eq!(converted["tools"][0]["strict"], false);

    let response = json!({
        "id":"resp-test", "object":"response", "model":"actual-model", "status":"completed",
        "error":null, "output":[{"id":"msg-test","type":"message","status":"completed","role":"assistant","content":[{"type":"output_text","text":"回答","annotations":[]}]}],
        "usage":{"input_tokens":12,"output_tokens":4,"total_tokens":16,"input_tokens_details":{"cached_tokens":2},"output_tokens_details":{"reasoning_tokens":0}}
    });
    let chat = decode_response(&Protocol::OpenaiResponses, &response, "model-a").unwrap();
    assert_eq!(chat["usage"]["prompt_tokens_details"]["cached_tokens"], 2);
    assert_eq!(
        chat["usage"]["prompt_tokens_details"]["cache_write_tokens"],
        0
    );
    assert_eq!(
        chat["usage"]["completion_tokens_details"]["reasoning_tokens"],
        0
    );
    let mut observer = ChatUsageObserver::new(false);
    observer.feed(&serde_json::to_vec(&chat).unwrap()).unwrap();
    observer.finish().unwrap();
    assert_eq!(observer.measurement().usage.input_tokens, Some(10));
    assert_eq!(observer.measurement().usage.cache_read_tokens, Some(2));
}

#[test]
fn messages_bridge_gemini_target_uses_native_projection_and_response_decoder() {
    let mut source = input();
    source["tool_choice"]["disable_parallel_tool_use"] = json!(false);
    source.as_object_mut().unwrap().remove("top_p");
    let converted = decode_request(&source, &Protocol::GeminiNative).unwrap();
    assert_eq!(
        converted["systemInstruction"]["parts"][0]["text"],
        "保持顺序"
    );
    assert_eq!(converted["contents"][0]["role"], "user");
    assert_eq!(
        converted["contents"][0]["parts"][1]["inlineData"]["mimeType"],
        "image/png"
    );
    assert_eq!(converted["generationConfig"]["maxOutputTokens"], 64);
    assert_eq!(converted["generationConfig"]["temperature"], 0.5);
    assert!(converted["generationConfig"].get("top_p").is_none());
    assert_eq!(
        converted["contents"][1]["parts"][1]["functionCall"]["args"],
        json!({"path":"文件"})
    );
    assert_eq!(
        converted["contents"][2]["parts"][0]["functionResponse"]["response"],
        json!({"content":"内容"})
    );
    assert_eq!(
        converted["toolConfig"]["functionCallingConfig"],
        json!({"mode":"ANY","allowedFunctionNames":["read"]})
    );
    assert_eq!(
        converted["tools"][0]["functionDeclarations"][0]["name"],
        "read"
    );

    let response = json!({
        "responseId":"gemini-test", "modelVersion":"actual-model",
        "candidates":[{"content":{"role":"model","parts":[{"text":"回答"}]},"finishReason":"STOP"}],
        "usageMetadata":{"promptTokenCount":12,"candidatesTokenCount":4,"totalTokenCount":16,"cachedContentTokenCount":2}
    });
    let chat = decode_response(&Protocol::GeminiNative, &response, "model-a").unwrap();
    assert_eq!(chat["model"], "actual-model");
    assert_eq!(chat["choices"][0]["message"]["content"], "回答");
    assert_eq!(chat["usage"]["prompt_tokens"], 12);
    let mut observer = ChatUsageObserver::new(false);
    observer.feed(&serde_json::to_vec(&chat).unwrap()).unwrap();
    observer.finish().unwrap();
    let measurement = gemini_measurement(&response, observer.measurement()).unwrap();
    assert_eq!(measurement.usage.input_tokens, Some(10));
    assert_eq!(measurement.usage.cache_read_tokens, Some(2));
    assert_eq!(measurement.usage.cache_write_tokens, None);
    let messages = encode_json(&chat, &measurement, uuid::Uuid::nil()).unwrap();
    assert_eq!(messages["content"][0]["text"], "回答");
    assert_eq!(messages["usage"]["input_tokens"], 10);
    assert_eq!(messages["usage"]["cache_read_input_tokens"], 2);
    assert!(
        messages["usage"]
            .get("cache_creation_input_tokens")
            .is_none()
    );
}

#[test]
fn messages_bridge_gemini_rejects_unknown_cache_thoughts_signatures_and_extra_usage() {
    let baseline = json!({
        "responseId":"gemini-test", "modelVersion":"actual-model",
        "candidates":[{"content":{"role":"model","parts":[{"text":"回答"}]},"finishReason":"STOP"}],
        "usageMetadata":{"promptTokenCount":12,"candidatesTokenCount":4,"totalTokenCount":16,"cachedContentTokenCount":2}
    });
    for cache in [Value::Null, json!(-1), json!(13), json!("2")] {
        let mut response = baseline.clone();
        response["usageMetadata"]["cachedContentTokenCount"] = cache;
        assert!(gemini_measurement(&response, ResponseMeasurement::default()).is_err());
    }
    let mut response = baseline.clone();
    response["usageMetadata"]
        .as_object_mut()
        .unwrap()
        .remove("cachedContentTokenCount");
    assert!(gemini_measurement(&response, ResponseMeasurement::default()).is_err());
    for (key, value) in [
        ("thoughtsTokenCount", json!(1)),
        ("toolUsePromptTokenCount", json!(1)),
        ("future", json!(0)),
    ] {
        let mut response = baseline.clone();
        response["usageMetadata"][key] = value;
        assert!(
            gemini_measurement(&response, ResponseMeasurement::default()).is_err(),
            "{key}"
        );
    }
    for key in ["thoughtSignature", "inlineData", "future"] {
        let mut response = baseline.clone();
        response["candidates"][0]["content"]["parts"][0][key] = json!("opaque");
        assert!(
            decode_response(&Protocol::GeminiNative, &response, "model-a").is_err(),
            "{key}"
        );
    }
    for part_list in [
        json!([{"functionCall":{"name":"read","args":{}}},{"text":"调用后文本"}]),
        json!([{"text":"双义内容","functionCall":{"name":"read","args":{}}}]),
        json!([{"text":"思考","thought":true}]),
    ] {
        let mut response = baseline.clone();
        response["candidates"][0]["content"]["parts"] = part_list;
        assert_eq!(
            decode_response(&Protocol::GeminiNative, &response, "model-a"),
            Err("unsupported_format")
        );
    }
    for index in [json!(-1), json!(1), json!("0")] {
        let mut response = baseline.clone();
        response["candidates"][0]["index"] = index;
        assert!(decode_response(&Protocol::GeminiNative, &response, "model-a").is_err());
    }
    for key in ["modelVersion", "responseId"] {
        let mut response = baseline.clone();
        response[key] = json!(1);
        assert_eq!(
            decode_response(&Protocol::GeminiNative, &response, "model-a"),
            Err("parse_failed")
        );
    }
    let mut response = baseline;
    response["usageMetadata"]["cachedContentTokenCount"] = json!(0);
    let measurement = gemini_measurement(&response, ResponseMeasurement::default()).unwrap();
    assert_eq!(measurement.usage.input_tokens, Some(12));
    assert_eq!(measurement.usage.cache_read_tokens, Some(0));
    assert_eq!(measurement.usage.cache_write_tokens, None);
    assert_eq!(
        decode_request(&input(), &Protocol::GeminiNative),
        Err("unsupported_format")
    );
    let mut source = input();
    source["tool_choice"]["disable_parallel_tool_use"] = json!(false);
    assert_eq!(
        decode_request(&source, &Protocol::GeminiNative),
        Err("unsupported_format")
    );
}
