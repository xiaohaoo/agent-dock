use super::*;
use serde_json::json;

fn stream_event(payload: &Value) -> Vec<u8> {
    format!("data: {payload}\n\n").into_bytes()
}

#[test]
fn gemini_stream_preserves_parts_signatures_and_multiline_utf8_across_every_split() {
    let mut first = response();
    first["candidates"][0]
        .as_object_mut()
        .unwrap()
        .remove("finishReason");
    first["candidates"][0]["content"]["parts"] = json!([
        {"text":"思考","thought":true,"thoughtSignature":"c2ln"},
        {"functionCall":{"name":"read","args":{"path":"中文"}},"thoughtSignature":"c2ln"},
        {"inlineData":{"mimeType":"image/png","data":"aW1hZ2U="}}
    ]);
    let first = format!(
        "event: message\ndata: {{\ndata: \"modelVersion\":\"gemini-actual\",\ndata: \"responseId\":\"native-id\",\ndata: \"candidates\":{}\ndata: }}\n\n",
        first["candidates"]
    );
    let last = stream_event(&response());
    let source = [first.as_bytes(), last.as_slice()].concat();
    for split in 0..=source.len() {
        let mut observer = GeminiObserver::default();
        let mut output_list = observer.feed(&source[..split]).unwrap();
        output_list.extend(observer.feed(&source[split..]).unwrap());
        assert_eq!(output_list, vec![first.as_bytes().to_vec()]);
        assert_eq!(observer.finish().unwrap(), vec![last.clone()]);
        assert_eq!(observer.measurement().usage.input_tokens, Some(10));
        assert_eq!(observer.measurement().usage.output_tokens, Some(4));
        assert!(observer.measurement().unsupported_pricing);
    }
}

#[test]
fn gemini_stream_accepts_cr_lf_crlf_and_holds_terminal_until_clean_eof() {
    for newline in ["\n", "\r", "\r\n"] {
        let mut observer = GeminiObserver::default();
        let terminal = String::from_utf8(stream_event(&response())).unwrap();
        let source = format!(
            ": heartbeat{newline}{newline}{}",
            terminal.replace('\n', newline)
        );
        for byte in source.as_bytes() {
            assert!(observer.feed(&[*byte]).unwrap().is_empty());
        }
        assert_eq!(observer.finish().unwrap(), vec![terminal.into_bytes()]);
        assert_eq!(observer.finish().unwrap_err(), "parse_failed");
    }
}

#[test]
fn gemini_stream_counts_only_final_snapshot_and_keeps_missing_categories_unknown() {
    for keep_usage in [true, false] {
        let mut observer = GeminiObserver::default();
        let mut first = response();
        first["candidates"][0]
            .as_object_mut()
            .unwrap()
            .remove("finishReason");
        observer.feed(&stream_event(&first)).unwrap();
        assert_eq!(observer.measurement().usage, Default::default());
        let mut last = response();
        last["candidates"][0]
            .as_object_mut()
            .unwrap()
            .remove("content");
        if !keep_usage {
            last.as_object_mut().unwrap().remove("usageMetadata");
        }
        observer.feed(&stream_event(&last)).unwrap();
        observer.finish().unwrap();
        assert_eq!(
            observer.measurement().usage.input_tokens,
            keep_usage.then_some(10)
        );
        assert_eq!(
            observer.measurement().usage.output_tokens,
            keep_usage.then_some(4)
        );
        assert_eq!(observer.measurement().usage.cache_write_tokens, None);
    }
}

#[test]
fn gemini_stream_rejects_changed_identity_invalid_content_and_usage() {
    for key in [
        "responseId",
        "modelVersion",
        "parts",
        "usageMetadata",
        "candidates",
    ] {
        let mut observer = GeminiObserver::default();
        let mut first = response();
        first["candidates"][0]
            .as_object_mut()
            .unwrap()
            .remove("finishReason");
        observer.feed(&stream_event(&first)).unwrap();
        let mut last = response();
        match key {
            "parts" => last["candidates"][0]["content"]["parts"] = json!([{"text":123}]),
            "usageMetadata" => last["usageMetadata"]["cachedContentTokenCount"] = json!(13),
            "candidates" => {
                last["candidates"] = json!([last["candidates"][0], last["candidates"][0]])
            }
            _ => last[key] = json!("changed"),
        }
        assert!(observer.feed(&stream_event(&last)).is_err(), "{key}");
    }
}

#[test]
fn gemini_stream_rejects_missing_terminal_truncation_bad_utf8_and_trailing_data() {
    let mut first = response();
    first["candidates"][0]
        .as_object_mut()
        .unwrap()
        .remove("finishReason");
    for source in [
        stream_event(&first),
        b"data: {}\n".to_vec(),
        b"data: {".to_vec(),
    ] {
        let mut observer = GeminiObserver::default();
        observer.feed(&source).unwrap();
        assert_eq!(observer.finish().unwrap_err(), "parse_failed");
    }
    for tail in [
        b"data: {}\n\n".as_slice(),
        b"data: [DONE]\n\n",
        b"x:\xff\n\n",
        b"partial",
    ] {
        let mut observer = GeminiObserver::default();
        assert!(
            observer
                .feed(&stream_event(&response()))
                .unwrap()
                .is_empty()
        );
        assert!(observer.feed(tail).is_err() || observer.finish().is_err());
    }
}

#[test]
fn gemini_stream_rejects_named_errors_empty_data_unknown_finish_and_oversize_frames() {
    for (source, code) in [
        (b"event: error\ndata: {}\n\n".to_vec(), "unsupported_format"),
        (b"data:\n\n".to_vec(), "parse_failed"),
        (b"data: [DONE]\n\n".to_vec(), "parse_failed"),
        (
            stream_event(&json!({"error":{"message":"private"}})),
            "upstream_rejected",
        ),
        (
            format!(":{}\n\n", "x".repeat(1024 * 1024)).into_bytes(),
            "body_too_large",
        ),
    ] {
        assert_eq!(GeminiObserver::default().feed(&source).unwrap_err(), code);
    }
    let mut unknown = response();
    unknown["candidates"][0]["finishReason"] = json!("FUTURE");
    assert_eq!(
        GeminiObserver::default()
            .feed(&stream_event(&unknown))
            .unwrap_err(),
        "unsupported_format"
    );
}

#[test]
fn gemini_stream_preserves_native_block_terminal_and_marks_rejected() {
    let source = stream_event(&json!({"promptFeedback":{"blockReason":"SAFETY"}}));
    let mut observer = GeminiObserver::default();
    assert!(observer.feed(&source).unwrap().is_empty());
    assert_eq!(observer.finish().unwrap(), vec![source]);
    assert!(observer.is_rejected());
    assert_eq!(observer.measurement().usage, Default::default());
}

#[test]
fn gemini_stream_empty_finish_reason_remains_intermediate_and_pending_usage_stays_unknown() {
    let mut first = response();
    first["candidates"][0]["finishReason"] = json!("");
    let mut observer = GeminiObserver::default();
    assert_eq!(observer.feed(&stream_event(&first)).unwrap().len(), 1);
    assert!(!observer.has_pending_terminal());
    assert_eq!(observer.measurement().usage, Default::default());
    assert!(
        observer
            .feed(&stream_event(&response()))
            .unwrap()
            .is_empty()
    );
    assert!(observer.has_pending_terminal());
    assert_eq!(observer.measurement().usage, Default::default());
    observer.finish().unwrap();
    assert_eq!(observer.measurement().usage.output_tokens, Some(4));
}

fn request() -> Value {
    json!({"contents":[{"role":"user","parts":[{"text":"你好"}]}]})
}

fn response() -> Value {
    json!({"modelVersion":"gemini-actual","responseId":"native-id","candidates":[{
        "index":0,"content":{"role":"model","parts":[{"text":"答案","thought":false,"thoughtSignature":"c2ln"}]},"finishReason":"STOP"
    }],"usageMetadata":{"promptTokenCount":12,"cachedContentTokenCount":2,"candidatesTokenCount":4,"totalTokenCount":16}})
}

#[test]
fn gemini_native_paths_require_one_unescaped_model_segment_and_exact_endpoint() {
    assert_eq!(
        path_model(
            "/agent-dock/codex/v1beta/models/gemini-2.5_flash:generateContent",
            "codex"
        ),
        Some("gemini-2.5_flash")
    );
    for model in [
        "", ".", "..", "a/b", "a%2Fb", "a?key=x", "a#b", "a:b", "中文", " a", "a\\b",
    ] {
        assert!(!is_model_segment(model), "{model}");
        assert!(
            path_model(
                &format!("/agent-dock/codex/v1beta/models/{model}:generateContent"),
                "codex"
            )
            .is_none()
        );
    }
    assert!(!is_model_segment(&"a".repeat(201)));
    assert_eq!(
        path_model(
            "/agent-dock/codex/v1beta/models/a:streamGenerateContent",
            "codex"
        ),
        Some("a")
    );
    assert!(path_model("/agent-dock/other/v1beta/models/a:generateContent", "codex").is_none());
}

#[test]
fn gemini_native_requests_accept_original_tools_images_signatures_and_explicit_generation() {
    let payload = json!({"model":"models/client","systemInstruction":{"parts":[{"text":"系统"}]},
        "contents":[{"role":"user","parts":[{"inlineData":{"mimeType":"image/png","data":"aW1hZ2U="}}]},
          {"role":"model","parts":[{"functionCall":{"id":"call-1","name":"read","args":{"path":"文件"}},"thoughtSignature":"c2ln"}]},
          {"role":"user","parts":[{"functionResponse":{"id":"call-1","name":"read","response":{"output":"内容"}}}]}],
        "tools":[{"functionDeclarations":[{"name":"read","description":"读取","parameters":{"type":"OBJECT","properties":{"path":{"type":"STRING"}}}}]}],
        "toolConfig":{"functionCallingConfig":{"mode":"ANY","allowedFunctionNames":["read"]}},
        "generationConfig":{"candidateCount":1,"maxOutputTokens":64,"temperature":0,"topP":1,"topK":1,"stopSequences":["结束"],"thinkingConfig":{"includeThoughts":true,"thinkingBudget":-1},"responseMimeType":"application/json","responseJsonSchema":{"type":"object"}},
        "safetySettings":[{"category":"HARM_CATEGORY_HARASSMENT","threshold":"BLOCK_ONLY_HIGH"}]});
    assert_eq!(validate_request(&payload, "client"), Ok(()));
    assert_eq!(validate_request(&request(), "client"), Ok(()));
    assert_eq!(validate_request(&payload, "other"), Err("invalid_input"));
}

#[test]
fn gemini_native_requests_reject_unknown_stateful_and_ambiguous_semantics() {
    for (key, value, expected) in [
        ("stream", json!(true), "unsupported_format"),
        (
            "cachedContent",
            json!("cachedContents/one"),
            "unsupported_format",
        ),
        ("continuationToken", json!("private"), "unsupported_format"),
        ("store", json!(false), "unsupported_format"),
        ("future", Value::Null, "unsupported_format"),
        ("contents", json!([]), "invalid_input"),
        (
            "contents",
            json!([{"role":"assistant","parts":[{"text":"x"}]}]),
            "invalid_input",
        ),
        (
            "contents",
            json!([{"parts":[{"text":"x","functionCall":{"name":"f"}}]}]),
            "invalid_input",
        ),
        (
            "contents",
            json!([{"parts":[{"inlineData":{"mimeType":"audio/wav","data":"YQ=="}}]}]),
            "unsupported_format",
        ),
        (
            "contents",
            json!([{"parts":[{"text":"x","thoughtSignature":"bad-base64"}]}]),
            "invalid_input",
        ),
        ("tools", json!([{"googleSearch":{}}]), "unsupported_format"),
        (
            "generationConfig",
            json!({"candidateCount":2}),
            "unsupported_format",
        ),
        (
            "generationConfig",
            json!({"temperature":2.1}),
            "invalid_input",
        ),
        ("generationConfig", json!({"topP":null}), "invalid_input"),
        ("generationConfig", json!({"topK":0}), "invalid_input"),
        (
            "generationConfig",
            json!({"maxOutputTokens":true}),
            "invalid_input",
        ),
        (
            "generationConfig",
            json!({"thinkingConfig":{"thinkingBudget":-2}}),
            "invalid_input",
        ),
        (
            "generationConfig",
            json!({"thinkingConfig":{"thinkingBudget":2,"thinkingLevel":"LOW"}}),
            "invalid_input",
        ),
        (
            "generationConfig",
            json!({"responseSchema":{}}),
            "invalid_input",
        ),
    ] {
        let mut payload = request();
        payload[key] = value;
        assert_eq!(
            validate_request(&payload, "client"),
            Err(expected),
            "{payload}"
        );
    }
}

#[test]
fn gemini_native_content_roles_function_names_and_allowed_modes_follow_declared_subset() {
    for role in [None, Some(""), Some("user"), Some("model")] {
        let mut payload = request();
        payload["systemInstruction"] = json!({"parts":[{"text":"系统"}]});
        if let Some(role) = role {
            payload["systemInstruction"]["role"] = json!(role);
        }
        assert_eq!(validate_request(&payload, "client"), Ok(()));
    }
    let mut payload = request();
    payload["systemInstruction"] = json!({"role":"system","parts":[{"text":"系统"}]});
    assert_eq!(validate_request(&payload, "client"), Err("invalid_input"));
    payload.as_object_mut().unwrap().remove("systemInstruction");
    for (name, is_valid) in [
        ("7_read-".to_owned(), true),
        ("x".repeat(128), true),
        ("x".repeat(129), false),
        (String::new(), false),
        ("ns.read".to_owned(), false),
        ("ns:read".to_owned(), false),
        ("读取".to_owned(), false),
    ] {
        payload["tools"] = json!([{"functionDeclarations":[{"name":name}]}]);
        payload["contents"][0]["parts"] = json!([{"functionCall":{"name":name,"args":{}}}]);
        assert_eq!(
            validate_request(&payload, "client").is_ok(),
            is_valid,
            "{name}"
        );
    }
    payload = request();
    for mode in [
        None,
        Some("AUTO"),
        Some("NONE"),
        Some("ANY"),
        Some("VALIDATED"),
    ] {
        payload["toolConfig"] = json!({"functionCallingConfig":{"allowedFunctionNames":["read"]}});
        if let Some(mode) = mode {
            payload["toolConfig"]["functionCallingConfig"]["mode"] = json!(mode);
        }
        assert_eq!(
            validate_request(&payload, "client").is_ok(),
            matches!(mode, Some("ANY" | "VALIDATED"))
        );
    }
}

#[test]
fn gemini_native_responses_reject_malformed_or_unverified_parts_without_losing_native_terminals() {
    for (part, expected) in [
        (json!({"text":1}), "parse_failed"),
        (json!({"text":"x","thought":"true"}), "parse_failed"),
        (
            json!({"text":"x","thoughtSignature":"not-base64"}),
            "parse_failed",
        ),
        (
            json!({"text":"x","functionCall":{"name":"read"}}),
            "parse_failed",
        ),
        (
            json!({"functionCall":{"name":"read","args":[]}}),
            "parse_failed",
        ),
        (
            json!({"fileData":{"fileUri":"private"}}),
            "unsupported_format",
        ),
        (json!({}), "parse_failed"),
    ] {
        let mut payload = response();
        payload["candidates"][0]["content"]["parts"] = json!([part]);
        assert_eq!(observe_json(&payload).err(), Some(expected), "{payload}");
    }
    for reason in ["MAX_TOKENS", "SAFETY"] {
        let mut payload = response();
        payload["candidates"][0]["finishReason"] = json!(reason);
        payload["candidates"][0]["content"]["parts"] = json!([]);
        assert_eq!(
            observe_json(&payload).unwrap().is_rejected,
            reason == "SAFETY"
        );
        payload["candidates"][0]
            .as_object_mut()
            .unwrap()
            .remove("content");
        assert_eq!(
            observe_json(&payload).unwrap().is_rejected,
            reason == "SAFETY"
        );
    }
}

#[test]
fn gemini_native_measurement_keeps_missing_categories_unknown_and_never_prices_thoughts() {
    let mut payload = response();
    let observed = observe_json(&payload).unwrap();
    assert!(!observed.is_rejected);
    assert_eq!(
        observed.measurement.actual_model.as_deref(),
        Some("gemini-actual")
    );
    assert_eq!(observed.measurement.usage.input_tokens, Some(10));
    assert_eq!(observed.measurement.usage.cache_read_tokens, Some(2));
    assert_eq!(observed.measurement.usage.cache_write_tokens, None);
    assert_eq!(observed.measurement.usage.output_tokens, Some(4));
    assert!(observed.measurement.unsupported_pricing);
    payload["usageMetadata"]
        .as_object_mut()
        .unwrap()
        .remove("cachedContentTokenCount");
    assert_eq!(
        observe_json(&payload)
            .unwrap()
            .measurement
            .usage
            .input_tokens,
        None
    );
    payload["usageMetadata"]["thoughtsTokenCount"] = json!(3);
    payload["usageMetadata"]["toolUsePromptTokenCount"] = json!(1);
    payload["usageMetadata"]["totalTokenCount"] = json!(20);
    assert!(
        observe_json(&payload)
            .unwrap()
            .measurement
            .unsupported_pricing
    );
    payload.as_object_mut().unwrap().remove("usageMetadata");
    let observed = observe_json(&payload).unwrap();
    assert_eq!(observed.measurement.usage.output_tokens, None);
    assert_eq!(observed.measurement.usage.input_tokens, None);
}

#[test]
fn gemini_native_responses_require_terminal_candidate_or_explicit_native_block() {
    let blocked =
        observe_json(&json!({"promptFeedback":{"blockReason":"SAFETY","safetyRatings":[]}}))
            .unwrap();
    assert!(blocked.is_rejected);
    let mut payload = response();
    for reason in ["MAX_TOKENS", "SAFETY", "MALFORMED_FUNCTION_CALL"] {
        payload["candidates"][0]["finishReason"] = json!(reason);
        assert_eq!(
            observe_json(&payload).unwrap().is_rejected,
            reason != "MAX_TOKENS"
        );
    }
    for (key, value, expected) in [
        ("candidates", json!([]), "parse_failed"),
        (
            "candidates",
            json!([{"finishReason":"FINISH_REASON_UNSPECIFIED"}]),
            "parse_failed",
        ),
        (
            "candidates",
            json!([{"finishReason":"CONTINUATION"}]),
            "unsupported_format",
        ),
        (
            "candidates",
            json!([{"finishReason":"STOP","content":{"parts":[]}}]),
            "parse_failed",
        ),
        (
            "candidates",
            json!([{"finishReason":"STOP"},{"finishReason":"STOP"}]),
            "unsupported_format",
        ),
        ("modelVersion", json!(123), "parse_failed"),
        ("usageMetadata", Value::Null, "parse_failed"),
    ] {
        let mut payload = response();
        payload[key] = value;
        assert_eq!(observe_json(&payload).err(), Some(expected), "{payload}");
    }
}

#[test]
fn gemini_native_usage_rejects_invalid_counters_overflow_and_inconsistent_totals() {
    for (key, value) in [
        ("promptTokenCount", json!(-1)),
        ("candidatesTokenCount", json!("4")),
        ("cachedContentTokenCount", json!(13)),
        ("totalTokenCount", json!(15)),
        ("thoughtsTokenCount", json!(u64::MAX)),
        ("toolUsePromptTokenCount", json!(1.5)),
    ] {
        let mut payload = response();
        payload["usageMetadata"][key] = value;
        assert_eq!(
            observe_json(&payload).err(),
            Some("parse_failed"),
            "{payload}"
        );
    }
    let mut payload = response();
    payload["usageMetadata"]["thoughtsTokenCount"] = json!(0);
    payload["usageMetadata"]["toolUsePromptTokenCount"] = json!(0);
    payload["usageMetadata"]["totalTokenCount"] = json!(17);
    assert_eq!(observe_json(&payload).err(), Some("parse_failed"));
}
