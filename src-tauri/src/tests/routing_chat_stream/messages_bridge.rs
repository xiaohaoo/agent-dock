use super::*;
use crate::router::protocols::anthropic_messages::MessagesObserver;

fn payload() -> Value {
    serde_json::from_str(include_str!(
        "../../../tests/fixtures/protocols/anthropic_messages/1/chat-json/input.json"
    ))
    .unwrap()
}

pub(super) fn json_body(behavior: &str) -> Vec<u8> {
    let source = native_json_body(match behavior {
        "text_success" | "unknown_cache" | "reasoning_json" | "unmapped_json"
        | "invalid_tool_json" | "zero_usage" | "cache_write" | "missing_output" => "success",
        _ => behavior,
    });
    let Ok(mut value) = serde_json::from_slice::<Value>(&source) else {
        return source;
    };
    if let Some(object) = value.as_object_mut() {
        object.remove("fixture_extension");
    }
    if let Some(object) = value
        .get_mut("choices")
        .and_then(Value::as_array_mut)
        .and_then(|choice_list| choice_list.first_mut())
        .and_then(|choice| choice.get_mut("message"))
        .and_then(Value::as_object_mut)
    {
        object.remove("fixture_extension");
    }
    match behavior {
        "text_success" => {
            value["choices"][0]["message"]
                .as_object_mut()
                .unwrap()
                .remove("tool_calls");
            value["choices"][0]["finish_reason"] = json!("stop");
        }
        "unknown_cache" => {
            value["usage"]["prompt_tokens_details"]
                .as_object_mut()
                .unwrap()
                .remove("cache_write_tokens");
        }
        "reasoning_json" => {
            value["choices"][0]["message"]["reasoning_content"] = json!(PRIVATE_ERROR)
        }
        "unmapped_json" => {
            value["choices"][0]["message"]["fixture_extension"] = json!(PRIVATE_ERROR)
        }
        "invalid_tool_json" => {
            value["choices"][0]["message"]["tool_calls"][0]["function"]["arguments"] = json!("[]")
        }
        "zero_usage" => {
            value["usage"] = json!({"prompt_tokens":0,"completion_tokens":0,"total_tokens":0,"prompt_tokens_details":{"cached_tokens":0,"cache_write_tokens":0}})
        }
        "cache_write" => value["usage"]["prompt_tokens_details"]["cache_write_tokens"] = json!(3),
        "missing_output" => {
            value["usage"]
                .as_object_mut()
                .unwrap()
                .remove("completion_tokens");
        }
        _ => {}
    }
    serde_json::to_vec(&value).unwrap()
}

pub(super) fn responses_json_body(behavior: &str) -> Vec<u8> {
    let mut value = json!({
        "id":"resp-json", "object":"response", "created_at":1, "status":"completed",
        "error":null, "incomplete_details":null, "model":"model-a-actual",
        "output":[{"id":"msg-json","type":"message","status":"completed","role":"assistant","content":[{"type":"output_text","text":"中文回答","annotations":[]}]}],
        "usage":{"input_tokens":12,"output_tokens":4,"total_tokens":16,"input_tokens_details":{"cached_tokens":2},"output_tokens_details":{"reasoning_tokens":0}},
        "store":false
    });
    match behavior {
        "tools" => {
            value["output"] = json!([
                {"id":"fc-json","type":"function_call","status":"completed","call_id":"call-http","name":"read","arguments":"{\"path\":\"文件\"}"}
            ])
        }
        "length" => {
            value["status"] = json!("incomplete");
            value["incomplete_details"] = json!({"reason":"max_output_tokens"});
        }
        "missing_usage" => value["usage"] = Value::Null,
        "unknown_cache" => value["usage"]["input_tokens_details"] = json!({}),
        "reasoning_json" => value["usage"]["output_tokens_details"]["reasoning_tokens"] = json!(1),
        "unmapped_json" => {
            value["output"][0]["content"] = json!([{"type":"refusal","refusal":"private"}])
        }
        "invalid_tool_json" => {
            value["output"] = json!([{"id":"fc-json","type":"function_call","status":"completed","call_id":"call-http","name":"read","arguments":"[]"}]);
        }
        "missing_finish" => value["status"] = json!("unknown"),
        "embedded_error" => value["error"] = json!({"message":PRIVATE_ERROR}),
        "error_json" => value = json!({"error":{"message":PRIVATE_ERROR}}),
        "truncated_json" | "transport_error" => {
            return format!("{{\"private\":\"{PRIVATE_ERROR}").into_bytes();
        }
        "oversized_json" => return vec![b' '; 10 * 1024 * 1024 + 1],
        _ => {}
    }
    serde_json::to_vec(&value).unwrap()
}

pub(super) fn gemini_json_body(behavior: &str) -> Vec<u8> {
    let mut value = json!({
        "responseId":"gemini-json", "modelVersion":"model-a",
        "candidates":[{"content":{"role":"model","parts":[{"text":"中文回答"}]},"finishReason":"STOP"}],
        "usageMetadata":{"promptTokenCount":12,"candidatesTokenCount":4,"totalTokenCount":16,"cachedContentTokenCount":2}
    });
    match behavior {
        "missing_usage" => value["usageMetadata"] = Value::Null,
        "unknown_cache" => {
            value["usageMetadata"]
                .as_object_mut()
                .unwrap()
                .remove("cachedContentTokenCount");
        }
        "invalid_cache" => value["usageMetadata"]["cachedContentTokenCount"] = json!(13),
        "reasoning_json" => value["usageMetadata"]["thoughtsTokenCount"] = json!(1),
        "signed_json" => {
            value["candidates"][0]["content"]["parts"][0]["thoughtSignature"] = json!(PRIVATE_ERROR)
        }
        "reordered_json" => {
            value["candidates"][0]["content"]["parts"] = json!([
                {"functionCall":{"name":"read","args":{}}},
                {"text":PRIVATE_ERROR}
            ])
        }
        "unmapped_json" => value["usageMetadata"]["toolUsePromptTokenCount"] = json!(1),
        "embedded_error" => value["error"] = json!({"message":PRIVATE_ERROR}),
        "truncated_json" => return b"{\"candidates\":".to_vec(),
        _ => {}
    }
    serde_json::to_vec(&value).unwrap()
}

#[tokio::test]
async fn messages_bridge_http_json_preserves_request_projection_response_and_original_measurement()
{
    let harness = StreamHarness::new_for_suffix(Protocol::OpenaiChat, "/v1/messages").await;
    let expected: Value = serde_json::from_str(include_str!(
        "../../../tests/fixtures/protocols/anthropic_messages/1/chat-json/request.json"
    ))
    .unwrap();
    for behavior in [
        "success",
        "text_success",
        "tools",
        "length",
        "zero_usage",
        "cache_write",
    ] {
        *harness.behavior.lock().unwrap() = behavior.into();
        let response = harness.post(&payload()).send().await.unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::OK, "{behavior}");
        let value: Value = response.json().await.unwrap();
        let mut observer = MessagesObserver::default();
        observer.observe_json(&value).unwrap();
        assert_eq!(value["model"], "model-a-actual");
        assert!(value["id"].as_str().unwrap().starts_with("msg_"));
        assert_eq!(
            value["usage"]["input_tokens"],
            match behavior {
                "zero_usage" => 0,
                "cache_write" => 7,
                _ => 10,
            }
        );
        assert_eq!(
            value["usage"]["output_tokens"],
            if behavior == "zero_usage" { 0 } else { 4 }
        );
        assert_eq!(
            value["stop_reason"],
            match behavior {
                "length" => "max_tokens",
                "text_success" => "end_turn",
                _ => "tool_use",
            }
        );
        assert!(value["stop_sequence"].is_null());
        let (path, upstream) = harness.request_list.lock().unwrap().last().unwrap().clone();
        assert_eq!(path, "/v1/chat/completions");
        assert_eq!(upstream, expected);
    }
    harness.runtime.stop(harness.port).await.unwrap();
    {
        let connection = harness.database.connection.lock().unwrap();
        let known:u64=connection.query_row("SELECT COUNT(*) FROM request_logs WHERE is_success=1 AND tool_id='codex' AND requested_model='model-a' AND actual_model='model-a-actual' AND input_tokens=10 AND output_tokens=4 AND cache_read_tokens=2 AND cache_write_tokens=0 AND attempt_number=1 AND is_final_attempt=1",[],|row|row.get(0)).unwrap();
        let writes:u64=connection.query_row("SELECT COUNT(*) FROM request_logs WHERE is_success=1 AND input_tokens=7 AND cache_write_tokens=3 AND cost_nano_usd IS NULL",[],|row|row.get(0)).unwrap();
        let zeros:u64=connection.query_row("SELECT COUNT(*) FROM request_logs WHERE is_success=1 AND input_tokens=0 AND output_tokens=0 AND cache_read_tokens=0 AND cache_write_tokens=0",[],|row|row.get(0)).unwrap();
        assert_eq!((known, writes, zeros), (4, 1, 1));
    }
    assert_eq!(harness.request_list.lock().unwrap().len(), 6);
    harness.close().await;
}

#[tokio::test]
async fn messages_bridge_http_responses_upstream_preserves_json_tools_usage_and_model() {
    let harness = StreamHarness::new_for_suffix(Protocol::OpenaiResponses, "/v1/messages").await;
    for behavior in ["success", "tools", "length"] {
        *harness.behavior.lock().unwrap() = behavior.into();
        let response = harness.post(&payload()).send().await.unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::OK, "{behavior}");
        let value: Value = response.json().await.unwrap();
        let mut observer = MessagesObserver::default();
        observer.observe_json(&value).unwrap();
        assert_eq!(value["model"], "model-a-actual");
        assert_eq!(value["usage"]["input_tokens"], 10);
        assert_eq!(value["usage"]["cache_read_input_tokens"], 2);
        assert_eq!(value["usage"]["output_tokens"], 4);
        assert_eq!(
            value["stop_reason"],
            if behavior == "length" {
                "max_tokens"
            } else if behavior == "tools" {
                "tool_use"
            } else {
                "end_turn"
            }
        );
        let (path, upstream) = harness.request_list.lock().unwrap().last().unwrap().clone();
        assert_eq!(path, "/v1/responses");
        assert_eq!(upstream["model"], "model-a");
        assert_eq!(upstream["max_output_tokens"], 64);
        assert_eq!(upstream["store"], false);
    }
    harness.close().await;
}

#[tokio::test]
async fn messages_bridge_http_gemini_upstream_preserves_json_usage_and_model() {
    let harness = StreamHarness::new_for_suffix(Protocol::GeminiNative, "/v1/messages").await;
    let mut supported_request = payload();
    supported_request["tool_choice"]["disable_parallel_tool_use"] = json!(false);
    supported_request.as_object_mut().unwrap().remove("top_p");
    for behavior in ["success", "tools", "length"] {
        *harness.behavior.lock().unwrap() = behavior.into();
        let response = harness.post(&supported_request).send().await.unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::OK, "{behavior}");
        let value: Value = response.json().await.unwrap();
        let mut observer = MessagesObserver::default();
        observer.observe_json(&value).unwrap();
        assert_eq!(value["model"], "model-a", "{behavior}");
        assert_eq!(value["usage"]["input_tokens"], 10, "{behavior}");
        assert_eq!(value["usage"]["cache_read_input_tokens"], 2, "{behavior}");
        assert!(value["usage"].get("cache_creation_input_tokens").is_none());
        assert_eq!(value["usage"]["output_tokens"], 4, "{behavior}");
        assert_eq!(
            value["stop_reason"],
            match behavior {
                "tools" => "tool_use",
                "length" => "max_tokens",
                _ => "end_turn",
            },
            "{behavior}"
        );
        if behavior == "tools" {
            assert_eq!(value["content"][0]["type"], "tool_use");
            assert_eq!(value["content"][0]["name"], "read");
        }
        let (path, upstream) = harness.request_list.lock().unwrap().last().unwrap().clone();
        assert_eq!(path, "/v1beta/models/model-a:generateContent", "{behavior}");
        assert_eq!(
            upstream["generationConfig"]["maxOutputTokens"], 64,
            "{behavior}"
        );
        assert_eq!(
            upstream["systemInstruction"]["parts"][0]["text"],
            "保持顺序"
        );
        assert_eq!(upstream["contents"][0]["role"], "user");
    }
    for behavior in [
        "missing_usage",
        "unknown_cache",
        "invalid_cache",
        "reasoning_json",
        "signed_json",
        "reordered_json",
        "unmapped_json",
        "embedded_error",
        "truncated_json",
    ] {
        *harness.behavior.lock().unwrap() = behavior.into();
        let response = harness.post(&supported_request).send().await.unwrap();
        assert_eq!(
            response.status(),
            reqwest::StatusCode::BAD_GATEWAY,
            "{behavior}"
        );
        assert!(!response.text().await.unwrap().contains(PRIVATE_ERROR));
    }
    let before_count = harness.request_list.lock().unwrap().len();
    for key in ["parallel", "top_p", "stream"] {
        let mut request = supported_request.clone();
        match key {
            "parallel" => request["tool_choice"]["disable_parallel_tool_use"] = json!(true),
            "top_p" => request["top_p"] = json!(0.9),
            _ => request["stream"] = json!(true),
        }
        let response = harness.post(&request).send().await.unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::BAD_GATEWAY, "{key}");
    }
    assert_eq!(harness.request_list.lock().unwrap().len(), before_count);
    harness.runtime.stop(harness.port).await.unwrap();
    {
        let connection = harness.database.connection.lock().unwrap();
        let known_count:u64=connection.query_row("SELECT COUNT(*) FROM request_logs WHERE is_success=1 AND requested_model='model-a' AND actual_model='model-a' AND input_tokens=10 AND output_tokens=4 AND cache_read_tokens=2 AND cache_write_tokens IS NULL AND cost_nano_usd IS NULL AND attempt_number=1 AND is_final_attempt=1",[],|row|row.get(0)).unwrap();
        assert_eq!(known_count, 3);
    }
    harness.close().await;
}

#[tokio::test]
async fn messages_bridge_http_rejects_unmapped_requests_before_network_and_keeps_production_gates()
{
    let harness = StreamHarness::new_for_suffix(Protocol::OpenaiChat, "/v1/messages").await;
    for (key, field) in [
        ("stream", json!(true)),
        ("thinking", json!({"type":"disabled"})),
        ("top_k", json!(10)),
        ("stop_sequences", json!(["END"])),
    ] {
        let mut request = payload();
        request[key] = field;
        let response = harness.post(&request).send().await.unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::BAD_GATEWAY, "{key}");
        assert_eq!(
            response.json::<Value>().await.unwrap()["error"]["code"],
            "unsupported_format"
        );
    }
    for kind in ["prefill", "error_result", "signed", "image_result"] {
        let mut request = payload();
        match kind {
            "prefill" => request["messages"]
                .as_array_mut()
                .unwrap()
                .push(json!({"role":"assistant","content":"prefill"})),
            "error_result" => request["messages"][2]["content"][0]["is_error"] = json!(true),
            "signed" => request["messages"][1]["content"]
                .as_array_mut()
                .unwrap()
                .insert(
                    0,
                    json!({"type":"thinking","thinking":"private","signature":"opaque"}),
                ),
            "image_result" => {
                request["messages"][2]["content"][0]["content"] = json!([{"type":"image","source":{"type":"base64","media_type":"image/png","data":"aW1hZ2U="}}])
            }
            _ => unreachable!(),
        }
        let response = harness.post(&request).send().await.unwrap();
        assert_eq!(
            response.status(),
            reqwest::StatusCode::BAD_GATEWAY,
            "{kind}"
        );
        assert_eq!(
            response.json::<Value>().await.unwrap()["error"]["code"],
            "unsupported_format"
        );
    }
    assert!(harness.request_list.lock().unwrap().is_empty());
    harness
        .database
        .transaction(|transaction| {
            transaction.execute(
                "UPDATE providers SET route_eligibility='denied',verification_state='unverified'",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    let response = harness.post(&payload()).send().await.unwrap();
    assert!(!response.status().is_success());
    assert!(harness.request_list.lock().unwrap().is_empty());
    harness.close().await;
}

#[tokio::test]
async fn messages_bridge_http_bad_responses_fail_before_publication_without_retry_or_secret_leak() {
    let harness = StreamHarness::new_for_suffix(Protocol::OpenaiChat, "/v1/messages").await;
    let behavior_list = [
        "missing_usage",
        "unknown_cache",
        "missing_output",
        "reasoning_json",
        "unmapped_json",
        "invalid_tool_json",
        "missing_finish",
        "invalid_usage",
        "duplicate_choice",
        "embedded_error",
        "error_json",
        "truncated_json",
        "wrong_mime",
        "oversized_json",
        "transport_error",
    ];
    for (index, behavior) in behavior_list.into_iter().enumerate() {
        *harness.behavior.lock().unwrap() = behavior.into();
        let response = harness.post(&payload()).send().await.unwrap();
        let status = response.status();
        assert!(
            status == reqwest::StatusCode::BAD_GATEWAY
                || status == reqwest::StatusCode::GATEWAY_TIMEOUT,
            "{behavior}: {status}"
        );
        let body = response.text().await.unwrap();
        assert!(!body.contains(PRIVATE_ERROR));
        let value: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(value["type"], "error", "{behavior}");
        assert!(value["request_id"].is_string());
        assert_eq!(
            harness.request_list.lock().unwrap().len(),
            index + 1,
            "已响应请求不能重试"
        );
    }
    harness.runtime.stop(harness.port).await.unwrap();
    {
        let connection = harness.database.connection.lock().unwrap();
        let success: u64 = connection
            .query_row(
                "SELECT COUNT(*) FROM request_logs WHERE is_success=1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let total: u64 = connection
            .query_row(
                "SELECT COUNT(*) FROM request_logs WHERE attempt_number=1 AND is_final_attempt=1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let leaked:u64=connection.query_row("SELECT COUNT(*) FROM request_logs WHERE error_summary LIKE '%fixture-private%' OR error_code LIKE '%fixture-private%'",[],|row|row.get(0)).unwrap();
        assert_eq!((success, total, leaked), (0, behavior_list.len() as u64, 0));
    }
    harness.close().await;
}

#[tokio::test]
async fn messages_bridge_http_json_timeout_cancel_stop_release_upstream_and_log_unknown() {
    let harness = StreamHarness::new_for_suffix(Protocol::OpenaiChat, "/v1/messages").await;
    *harness.behavior.lock().unwrap() = "wait_json".into();
    let response = harness.post(&payload()).send().await.unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::GATEWAY_TIMEOUT);
    assert_eq!(
        response.json::<Value>().await.unwrap()["error"]["code"],
        "upstream_result_unknown"
    );
    for should_stop in [false, true] {
        let request = harness.post(&payload());
        let pending = tokio::spawn(async move { request.send().await });
        for _ in 0..100 {
            if harness.active_stream_count.load(Ordering::SeqCst) == 1 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(harness.active_stream_count.load(Ordering::SeqCst), 1);
        if should_stop {
            harness.runtime.stop(harness.port).await.unwrap();
            let response = pending.await.unwrap().unwrap();
            assert_eq!(response.status(), reqwest::StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(
                response.json::<Value>().await.unwrap()["error"]["code"],
                "cancelled"
            );
        } else {
            pending.abort();
            let _ = pending.await;
            for _ in 0..100 {
                if harness.active_stream_count.load(Ordering::SeqCst) == 0 {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            assert_eq!(harness.active_stream_count.load(Ordering::SeqCst), 0);
        }
    }
    {
        let connection = harness.database.connection.lock().unwrap();
        let unknown:u64=connection.query_row("SELECT COUNT(*) FROM request_logs WHERE is_success IS NULL AND request_outcome IN ('unknown','cancelled') AND attempt_number=1 AND is_final_attempt=1",[],|row|row.get(0)).unwrap();
        assert_eq!(unknown, 3);
    }
    assert_eq!(harness.request_list.lock().unwrap().len(), 3);
    harness.close().await;
}
