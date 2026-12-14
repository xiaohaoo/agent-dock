use super::*;

fn payload() -> Value {
    json!({"model":"models/model-a","systemInstruction":{"parts":[{"text":"系统提示"}]},
        "contents":[{"role":"user","parts":[{"text":"问题"},{"inlineData":{"mimeType":"image/png","data":"aW1hZ2U="}}]},
            {"role":"model","parts":[{"functionCall":{"id":"call-1","name":"read","args":{"path":"文件"}}}]},
            {"role":"user","parts":[{"functionResponse":{"id":"call-1","name":"read","response":{"output":"正文"}}}]}],
        "tools":[{"functionDeclarations":[{"name":"read","parameters":{"type":"OBJECT"}}]}],
        "generationConfig":{"maxOutputTokens":64,"temperature":0,"topP":1}})
}

async fn new_harness(protocol: Protocol) -> StreamHarness {
    let mut harness = StreamHarness::new_for_suffix(
        protocol,
        crate::router::protocols::gemini_native::ROUTE_SUFFIX,
    )
    .await;
    harness.url = harness.url.replace("{model}", "model-a");
    harness
}

pub(super) fn json_body(protocol: &Protocol, behavior: &str) -> Vec<u8> {
    let mut value = match protocol {
        Protocol::OpenaiChat => {
            json!({"id":"chat-json","object":"chat.completion","model":"model-a-actual","choices":[{"index":0,"message":{"role":"assistant","content":"中文回答"},"finish_reason":"stop"}],"usage":{"prompt_tokens":12,"completion_tokens":4,"total_tokens":16,"prompt_tokens_details":{"cached_tokens":2,"cache_write_tokens":0},"completion_tokens_details":{"reasoning_tokens":0}}})
        }
        Protocol::OpenaiResponses => {
            serde_json::from_slice(&messages_bridge::responses_json_body(behavior))
                .unwrap_or(Value::Null)
        }
        Protocol::AnthropicMessages => {
            json!({"id":"messages-json","type":"message","role":"assistant","model":"model-a-actual","content":[{"type":"text","text":"中文回答"}],"stop_reason":"end_turn","stop_sequence":null,"usage":{"input_tokens":10,"output_tokens":4,"cache_read_input_tokens":2,"cache_creation_input_tokens":0}})
        }
        _ => unreachable!(),
    };
    match behavior {
        "tools" if *protocol == Protocol::OpenaiChat => {
            value["choices"][0]["message"]["tool_calls"] = json!([{"id":"call-http","type":"function","function":{"name":"read","arguments":"{\"path\":\"文件\"}"}}]);
            value["choices"][0]["finish_reason"] = json!("tool_calls");
        }
        "length" if *protocol == Protocol::OpenaiChat => {
            value["choices"][0]["finish_reason"] = json!("length")
        }
        "missing_usage" => {
            value.as_object_mut().unwrap().remove("usage");
        }
        "unknown_cache" => {
            let key = match protocol {
                Protocol::OpenaiChat => "prompt_tokens_details",
                Protocol::OpenaiResponses => "input_tokens_details",
                _ => "cache_creation_input_tokens",
            };
            value["usage"].as_object_mut().unwrap().remove(key);
        }
        "reasoning_json" => match protocol {
            Protocol::OpenaiChat => {
                value["usage"]["completion_tokens_details"]["reasoning_tokens"] = json!(1)
            }
            Protocol::OpenaiResponses => {}
            Protocol::AnthropicMessages => {
                value["content"][0] =
                    json!({"type":"thinking","thinking":PRIVATE_ERROR,"signature":"sig"})
            }
            _ => unreachable!(),
        },
        "invalid_tool_json" => match protocol {
            Protocol::OpenaiChat => {
                value["choices"][0]["message"]["tool_calls"] = json!([{"id":"call-http","type":"function","function":{"name":"read","arguments":"[]"}}]);
                value["choices"][0]["finish_reason"] = json!("tool_calls");
            }
            Protocol::OpenaiResponses => {}
            Protocol::AnthropicMessages => {
                value["content"] =
                    json!([{"type":"tool_use","id":"call-http","name":"read","input":[]}]);
                value["stop_reason"] = json!("tool_use");
            }
            _ => unreachable!(),
        },
        "unmapped_json" => match protocol {
            Protocol::OpenaiChat => {
                value["choices"][0]["message"]["reasoning_content"] = json!(PRIVATE_ERROR)
            }
            Protocol::OpenaiResponses => {}
            Protocol::AnthropicMessages => {
                value["content"][0]["citations"] = json!([{"title":PRIVATE_ERROR}])
            }
            _ => unreachable!(),
        },
        "error_json" => value = json!({"error":{"message":PRIVATE_ERROR}}),
        "invalid_usage" => value["usage"] = json!({"input_tokens":-1,"prompt_tokens":-1}),
        "invalid_identity" => value["id"] = json!("bad\nidentity"),
        "truncated_json" | "wait_json" | "transport_error" => {
            return format!("{{\"private\":\"{PRIVATE_ERROR}").into_bytes();
        }
        "oversized_json" => return vec![b' '; 10 * 1024 * 1024 + 1],
        _ => {}
    }
    serde_json::to_vec(&value).unwrap()
}

#[tokio::test]
async fn gemini_bridge_http_three_protocols_preserve_attribution_native_usage_and_unknowns() {
    for protocol in [
        Protocol::OpenaiChat,
        Protocol::OpenaiResponses,
        Protocol::AnthropicMessages,
    ] {
        let harness = new_harness(protocol.clone()).await;
        for behavior in [
            "success",
            "tools",
            "length",
            "missing_usage",
            "unknown_cache",
        ] {
            *harness.behavior.lock().unwrap() = behavior.into();
            let response = harness.post(&payload()).send().await.unwrap();
            assert_eq!(
                response.status(),
                reqwest::StatusCode::OK,
                "{protocol:?} {behavior}"
            );
            assert_eq!(response.headers()["content-type"], "application/json");
            let body = response.json::<Value>().await.unwrap();
            assert_eq!(body["modelVersion"], "model-a-actual");
            assert_eq!(
                body["candidates"][0]["finishReason"],
                if behavior == "length" {
                    "MAX_TOKENS"
                } else {
                    "STOP"
                }
            );
            if behavior == "tools" {
                let part_list = body["candidates"][0]["content"]["parts"]
                    .as_array()
                    .unwrap();
                assert!(part_list.iter().any(|part| part["functionCall"]
                    == json!({"id":"call-http","name":"read","args":{"path":"文件"}})));
            }
            if behavior == "missing_usage" {
                assert!(body.get("usageMetadata").is_none());
            } else if behavior == "unknown_cache" && protocol == Protocol::AnthropicMessages {
                assert!(body["usageMetadata"].get("promptTokenCount").is_none());
            } else {
                assert_eq!(body["usageMetadata"]["promptTokenCount"], 12);
            }
            let (path, upstream) = harness.request_list.lock().unwrap().last().unwrap().clone();
            assert_eq!(upstream["model"], "model-a");
            assert!(upstream.get("contents").is_none());
            match protocol {
                Protocol::OpenaiChat => {
                    assert_eq!(path, "/v1/chat/completions");
                    assert_eq!(upstream["messages"][3]["tool_call_id"], "call-1");
                }
                Protocol::OpenaiResponses => {
                    assert_eq!(path, "/v1/responses");
                    assert_eq!(upstream["store"], false);
                    assert!(
                        upstream["input"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .any(|item| item["type"] == "function_call_output"
                                && item["call_id"] == "call-1")
                    );
                }
                Protocol::AnthropicMessages => {
                    assert_eq!(path, "/v1/messages");
                    assert_eq!(upstream["max_tokens"], 64);
                    assert_eq!(
                        upstream["messages"][2]["content"][0]["tool_use_id"],
                        "call-1"
                    );
                }
                _ => unreachable!(),
            }
        }
        harness.runtime.stop(harness.port).await.unwrap();
        {
            let connection = harness.database.connection.lock().unwrap();
            let total:u64=connection.query_row("SELECT COUNT(*) FROM request_logs WHERE tool_id='codex' AND provider_id IS NOT NULL AND requested_model='model-a' AND actual_model='model-a-actual' AND is_success=1 AND request_outcome='success' AND attempt_number=1 AND is_final_attempt=1",[],|row|row.get(0)).unwrap();
            let known:u64=connection.query_row("SELECT COUNT(*) FROM request_logs WHERE input_tokens=10 AND cache_read_tokens=2 AND cache_write_tokens=0 AND output_tokens=4",[],|row|row.get(0)).unwrap();
            let unknown:u64=connection.query_row("SELECT COUNT(*) FROM request_logs WHERE input_tokens IS NULL AND output_tokens IS NULL AND cost_nano_usd IS NULL",[],|row|row.get(0)).unwrap();
            assert_eq!((total, known, unknown), (5, 3, 1), "{protocol:?}");
        }
        assert_eq!(harness.request_list.lock().unwrap().len(), 5);
        harness.close().await;
    }
}

#[tokio::test]
async fn gemini_bridge_http_invalid_response_is_redacted_and_never_retried() {
    for protocol in [
        Protocol::OpenaiChat,
        Protocol::OpenaiResponses,
        Protocol::AnthropicMessages,
    ] {
        let harness = new_harness(protocol.clone()).await;
        for (index, (behavior, code)) in [
            ("reasoning_json", "unsupported_format"),
            ("invalid_tool_json", "parse_failed"),
            ("unmapped_json", "unsupported_format"),
            ("invalid_usage", "parse_failed"),
            ("invalid_identity", "parse_failed"),
            ("truncated_json", "parse_failed"),
            ("error_json", "upstream_rejected"),
            ("wrong_mime", "unsupported_format"),
            ("oversized_json", "body_too_large"),
        ]
        .iter()
        .enumerate()
        {
            *harness.behavior.lock().unwrap() = (*behavior).into();
            let response = harness.post(&payload()).send().await.unwrap();
            assert_eq!(
                response.status(),
                reqwest::StatusCode::BAD_GATEWAY,
                "{protocol:?} {behavior}"
            );
            let body = response.text().await.unwrap();
            assert!(!body.contains(PRIVATE_ERROR) && !body.contains("中文回答"));
            let error: Value = serde_json::from_str(&body).unwrap();
            assert_eq!(error["error"]["code"], *code, "{protocol:?} {behavior}");
            assert_eq!(harness.request_list.lock().unwrap().len(), index + 1);
        }
        harness.runtime.stop(harness.port).await.unwrap();
        {
            let connection = harness.database.connection.lock().unwrap();
            let failed:u64=connection.query_row("SELECT COUNT(*) FROM request_logs WHERE is_success=0 AND request_outcome='failure' AND attempt_number=1 AND is_final_attempt=1 AND output_tokens IS NULL AND cost_nano_usd IS NULL",[],|row|row.get(0)).unwrap();
            let leaked:u64=connection.query_row("SELECT COUNT(*) FROM request_logs WHERE error_summary LIKE '%fixture-private%' OR error_code LIKE '%fixture-private%'",[],|row|row.get(0)).unwrap();
            assert_eq!((failed, leaked), (9, 0));
        }
        harness.close().await;
    }
}

#[tokio::test]
async fn gemini_bridge_http_rejects_unmapped_input_before_upstream() {
    for protocol in [
        Protocol::OpenaiChat,
        Protocol::OpenaiResponses,
        Protocol::AnthropicMessages,
    ] {
        let harness = new_harness(protocol).await;
        let mut signature = payload();
        signature["contents"][1]["parts"][0]["thoughtSignature"] = json!("c2ln");
        let mut missing_id = payload();
        missing_id["contents"][1]["parts"][0]["functionCall"]
            .as_object_mut()
            .unwrap()
            .remove("id");
        let mut top_k = payload();
        top_k["generationConfig"]["topK"] = json!(1);
        for value in [signature, missing_id, top_k] {
            let response = harness.post(&value).send().await.unwrap();
            assert_eq!(response.status(), reqwest::StatusCode::BAD_GATEWAY);
            assert_eq!(
                response.json::<Value>().await.unwrap()["error"]["code"],
                "unsupported_format"
            );
        }
        assert!(harness.request_list.lock().unwrap().is_empty());
        harness.close().await;
    }
}

#[tokio::test]
async fn gemini_bridge_http_timeout_cancel_and_stop_keep_outcome_unknown_and_release_resources() {
    let harness = new_harness(Protocol::OpenaiResponses).await;
    *harness.behavior.lock().unwrap() = "wait_json".into();
    let response = harness.post(&payload()).send().await.unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::GATEWAY_TIMEOUT);
    assert_eq!(
        response.json::<Value>().await.unwrap()["error"]["code"],
        "upstream_result_unknown"
    );
    let request = harness.post(&payload());
    let cancelled = tokio::spawn(async move { request.send().await });
    for _ in 0..100 {
        if harness.request_list.lock().unwrap().len() >= 2 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(harness.request_list.lock().unwrap().len(), 2);
    cancelled.abort();
    let _ = cancelled.await;
    for _ in 0..100 {
        if harness.active_stream_count.load(Ordering::SeqCst) == 0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(harness.active_stream_count.load(Ordering::SeqCst), 0);
    let request = harness.post(&payload());
    let stopped = tokio::spawn(async move { request.send().await.unwrap() });
    for _ in 0..100 {
        if harness.active_stream_count.load(Ordering::SeqCst) > 0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(harness.active_stream_count.load(Ordering::SeqCst), 1);
    harness.runtime.stop(harness.port).await.unwrap();
    let response = stopped.await.unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        response.json::<Value>().await.unwrap()["error"]["code"],
        "cancelled"
    );
    {
        let connection = harness.database.connection.lock().unwrap();
        let unknown:u64=connection.query_row("SELECT COUNT(*) FROM request_logs WHERE is_success IS NULL AND request_outcome IN ('unknown','cancelled') AND output_tokens IS NULL AND cost_nano_usd IS NULL",[],|row|row.get(0)).unwrap();
        assert_eq!(unknown, 3);
    }
    assert_eq!(harness.request_list.lock().unwrap().len(), 3);
    harness.close().await;
}
