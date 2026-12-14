use super::*;
use crate::router::protocols::anthropic_messages::MessagesObserver;

fn payload(is_stream: bool) -> Value {
    json!({"model":"model-a","messages":[{"role":"user","content":"你好"}],"max_tokens":64,"stream":is_stream})
}

pub(super) fn json_body(behavior: &str) -> Vec<u8> {
    let mut value: Value = serde_json::from_str(include_str!(
        "../../../tests/fixtures/protocols/anthropic_messages/1/native-inbound/output.json"
    ))
    .unwrap();
    match behavior {
        "missing_usage" => value["usage"] = Value::Null,
        "missing_final_output" => {
            value["usage"]
                .as_object_mut()
                .unwrap()
                .remove("output_tokens");
        }
        "signed" => {
            value["content"] = json!([{"type":"thinking","thinking":"原生思考","signature":"opaque-signed-value"},{"type":"redacted_thinking","data":"opaque-redacted"},{"type":"text","text":"中文回答"}])
        }
        "stop_sequence" => {
            value["stop_reason"] = json!("stop_sequence");
            value["stop_sequence"] = json!("结束");
        }
        "ttl" => {
            value["usage"]["cache_creation"] =
                json!({"ephemeral_5m_input_tokens":1,"ephemeral_1h_input_tokens":2})
        }
        "invalid_usage" => value["usage"]["input_tokens"] = json!(-1),
        "missing_finish" => value["stop_reason"] = Value::Null,
        "unsupported_block" => {
            value["content"] =
                json!([{"type":"server_tool_use","id":"s1","name":"web_search","input":{}}])
        }
        "huge_json" => value["content"][0]["text"] = json!("x".repeat(10 * 1024 * 1024)),
        "json_error" => value = json!({"type":"error","error":{"message":PRIVATE_ERROR}}),
        _ => {}
    }
    serde_json::to_vec_pretty(&value).unwrap()
}

pub(super) fn event_list(behavior: &str) -> Vec<String> {
    let mut value_list: Vec<Value> = serde_json::from_str(include_str!(
        "../../../tests/fixtures/protocols/anthropic_messages/1/native-inbound/stream.json"
    ))
    .unwrap();
    match behavior {
        "missing_usage" => {
            value_list[0]["message"]["usage"] = Value::Null;
            value_list[4]["usage"] = Value::Null;
        }
        "missing_final_output" => {
            value_list[4]["usage"]
                .as_object_mut()
                .unwrap()
                .remove("output_tokens");
        }
        "signed" => {
            value_list[1]["content_block"] =
                json!({"type":"thinking","thinking":"","signature":""});
            value_list[2]["delta"] = json!({"type":"thinking_delta","thinking":"原生思考"});
            value_list.insert(3,json!({"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"opaque-signed-value"}}));
        }
        "tools" => {
            value_list[1]["content_block"] =
                json!({"type":"tool_use","id":"call-http","name":"read","input":{}});
            value_list[2]["delta"] =
                json!({"type":"input_json_delta","partial_json":"{\"path\":\"文件\"}"});
            value_list[4]["delta"]["stop_reason"] = json!("tool_use");
        }
        "stop_sequence" => {
            value_list[4]["delta"]["stop_reason"] = json!("stop_sequence");
            value_list[4]["delta"]["stop_sequence"] = json!("结束");
        }
        "ttl" => {
            value_list[0]["message"]["usage"]["cache_creation"] =
                json!({"ephemeral_5m_input_tokens":1,"ephemeral_1h_input_tokens":2})
        }
        "invalid_usage" => value_list[4]["usage"]["input_tokens"] = json!(7),
        "unknown_event" => value_list.insert(3, json!({"type":"future_event"})),
        "unclosed_block" => {
            value_list.remove(3);
        }
        "invalid_tool_json" => {
            value_list[1]["content_block"] =
                json!({"type":"tool_use","id":"call-http","name":"read","input":{}});
            value_list[2]["delta"] = json!({"type":"input_json_delta","partial_json":"{"});
        }
        "huge_event" => value_list[2]["delta"]["text"] = json!("x".repeat(1024 * 1024)),
        "truncated" => {
            value_list.pop();
        }
        "wait" | "heartbeat" => value_list.truncate(1),
        "error" => {
            value_list.truncate(2);
            value_list.push(json!({"type":"error","error":{"message":PRIVATE_ERROR}}));
        }
        "after_done" => value_list.push(json!({"type":"error","error":{"message":PRIVATE_ERROR}})),
        _ => {}
    }
    value_list.iter().map(event).collect()
}

#[tokio::test]
async fn messages_native_http_json_sse_preserve_native_fields_and_count_without_chat_roundtrip() {
    let harness = StreamHarness::new_for_suffix(Protocol::AnthropicMessages, "/v1/messages").await;
    for behavior in [
        "success",
        "signed",
        "tools",
        "stop_sequence",
        "missing_usage",
        "ttl",
        "missing_final_output",
    ] {
        *harness.behavior.lock().unwrap() = behavior.into();
        for is_stream in [false, true] {
            let mut request = payload(is_stream);
            request["system"] = json!([{"type":"text","text":"保持原生字段"}]);
            request["messages"] = json!([
                {"role":"user","content":[{"type":"image","source":{"type":"base64","media_type":"image/png","data":"aW1hZ2U="}}]},
                {"role":"assistant","content":[{"type":"thinking","thinking":"历史思考","signature":"history-signature"},{"type":"tool_use","id":"history","name":"read","input":{"path":"文件"}}]},
                {"role":"user","content":[{"type":"tool_result","tool_use_id":"history","content":"历史结果"}]}
            ]);
            let response = harness
                .post(&request)
                .header("anthropic-version", "2023-06-01")
                .send()
                .await
                .unwrap();
            assert_eq!(
                response.status(),
                reqwest::StatusCode::OK,
                "{behavior}/{is_stream}"
            );
            let body = response.text().await.unwrap();
            let mut observer = MessagesObserver::default();
            if is_stream {
                assert!(!body.contains("[DONE]"));
                assert_eq!(
                    client_event_list(&body),
                    client_event_list(&event_list(behavior).concat().replace("\r\n", "\n"))
                );
                observer.feed(body.as_bytes()).unwrap();
                observer.finish().unwrap();
                assert!(body.contains("event: message_stop"));
            } else {
                let value: Value = serde_json::from_str(&body).unwrap();
                observer.observe_json(&value).unwrap();
                if behavior != "tools" {
                    assert_eq!(body.as_bytes(), json_body(behavior));
                }
                assert_eq!(value["fixture_extension"], "native-preserved");
            }
            if behavior == "missing_usage" {
                assert_eq!(observer.measurement().usage, Default::default());
            } else {
                assert_eq!(observer.measurement().usage.input_tokens, Some(10));
                assert_eq!(observer.measurement().usage.cache_read_tokens, Some(2));
                assert_eq!(observer.measurement().usage.cache_write_tokens, Some(3));
                assert_eq!(
                    observer.measurement().usage.output_tokens,
                    if behavior == "missing_final_output" {
                        None
                    } else {
                        Some(4)
                    }
                );
            }
            assert_eq!(
                observer.measurement().unsupported_pricing,
                behavior == "ttl"
            );
            let (path, upstream) = harness.request_list.lock().unwrap().last().unwrap().clone();
            assert_eq!(path, "/v1/messages");
            assert_eq!(upstream, request);
        }
    }
    harness.runtime.stop(harness.port).await.unwrap();
    {
        let connection = harness.database.connection.lock().unwrap();
        let known:u64=connection.query_row("SELECT COUNT(*) FROM request_logs WHERE is_success=1 AND tool_id='codex' AND requested_model='model-a' AND actual_model='model-a-actual' AND input_tokens=10 AND cache_read_tokens=2 AND cache_write_tokens=3 AND output_tokens=4 AND attempt_number=1 AND is_final_attempt=1",[],|row|row.get(0)).unwrap();
        let missing:u64=connection.query_row("SELECT COUNT(*) FROM request_logs WHERE is_success=1 AND input_tokens IS NULL AND output_tokens IS NULL AND cost_nano_usd IS NULL",[],|row|row.get(0)).unwrap();
        let missing_output:u64=connection.query_row("SELECT COUNT(*) FROM request_logs WHERE is_success=1 AND input_tokens=10 AND cache_read_tokens=2 AND cache_write_tokens=3 AND output_tokens IS NULL AND cost_nano_usd IS NULL",[],|row|row.get(0)).unwrap();
        assert_eq!((known, missing), (10, 2));
        assert_eq!(missing_output, 2);
    }
    assert_eq!(harness.request_list.lock().unwrap().len(), 14);
    harness.close().await;
}

#[tokio::test]
async fn messages_native_http_rejects_unsupported_requests_headers_and_cross_protocol_before_dispatch()
 {
    let harness = StreamHarness::new_for_suffix(Protocol::AnthropicMessages, "/v1/messages").await;
    for key in ["metadata", "cache_control", "service_tier", "betas"] {
        let mut request = payload(true);
        request[key] = json!({});
        let response = harness.post(&request).send().await.unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::BAD_REQUEST);
        let error: Value = response.json().await.unwrap();
        assert_eq!(error["type"], "error");
        assert_eq!(error["error"]["code"], "unsupported_format");
    }
    let mut invalid = payload(true);
    invalid["max_tokens"] = json!(-1);
    let response = harness.post(&invalid).send().await.unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::BAD_REQUEST);
    for request in [
        harness
            .post(&payload(true))
            .header("anthropic-beta", "unknown"),
        harness
            .post(&payload(true))
            .header("anthropic-version", "2024-01-01"),
        harness
            .post(&payload(true))
            .header("anthropic-version", "2023-06-01")
            .header("anthropic-version", "2023-06-01"),
        harness.post(&payload(true)).query(&[("beta", "true")]),
    ] {
        let response = request.send().await.unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::BAD_REQUEST);
    }
    let origin = harness
        .post(&payload(true))
        .header("origin", "https://example.invalid")
        .send()
        .await
        .unwrap();
    assert_eq!(origin.status(), reqwest::StatusCode::UNAUTHORIZED);
    assert_eq!(origin.json::<Value>().await.unwrap()["type"], "error");
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let method = client.get(&harness.url).send().await.unwrap();
    assert_eq!(method.status(), reqwest::StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(
        method.json::<Value>().await.unwrap()["error"]["code"],
        "invalid_input"
    );
    let wrong_tool = client
        .post(harness.url.replace("/codex/", "/claude_code/"))
        .json(&payload(true))
        .send()
        .await
        .unwrap();
    assert_eq!(wrong_tool.status(), reqwest::StatusCode::NOT_FOUND);
    assert_eq!(wrong_tool.json::<Value>().await.unwrap()["type"], "error");
    harness
        .database
        .transaction(|transaction| {
            transaction.execute(
                "UPDATE route_credentials SET auth_mode='header_token',keychain_service='agent-dock-fixture',keychain_account='missing-route-token' WHERE tool_id='codex'",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    let auth = harness.post(&payload(true)).send().await.unwrap();
    assert_eq!(auth.status(), reqwest::StatusCode::UNAUTHORIZED);
    assert_eq!(
        auth.json::<Value>().await.unwrap()["error"]["code"],
        "route_unauthorized"
    );
    assert!(harness.request_list.lock().unwrap().is_empty());
    harness.close().await;
    let harness = StreamHarness::new_for_suffix(Protocol::GeminiNative, "/v1/messages").await;
    let response = harness.post(&payload(true)).send().await.unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::BAD_GATEWAY);
    assert_eq!(
        response.json::<Value>().await.unwrap()["error"]["code"],
        "unsupported_format"
    );
    assert!(harness.request_list.lock().unwrap().is_empty());
    harness.close().await;
}

#[tokio::test]
async fn messages_native_http_production_tool_contracts_do_not_gain_routing_qualification() {
    let harness = StreamHarness::new_for_suffix(Protocol::AnthropicMessages, "/v1/messages").await;
    harness.runtime.stop(harness.port).await.unwrap();
    let production = RoutingRuntime::with_dependencies(
        harness.database.clone(),
        Arc::new(MemoryCredentialStore(Mutex::new(HashMap::new()))),
    );
    production.start(harness.port).await.unwrap();
    for tool in ["codex", "claude_code"] {
        let response = reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .post(harness.url.replace("/codex/", &format!("/{tool}/")))
            .json(&payload(true))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::NOT_IMPLEMENTED);
        let error: Value = response.json().await.unwrap();
        assert_eq!(error["type"], "error");
        assert_eq!(error["error"]["code"], "unsupported_version");
    }
    production.stop(harness.port).await.unwrap();
    assert!(harness.request_list.lock().unwrap().is_empty());
    harness.close().await;
}

#[tokio::test]
async fn messages_native_http_bad_json_and_streams_never_publish_success_terminal_or_private_errors()
 {
    let harness = StreamHarness::new_for_suffix(Protocol::AnthropicMessages, "/v1/messages").await;
    let case_list = [
        ("invalid_usage", false),
        ("missing_finish", false),
        ("unsupported_block", false),
        ("huge_json", false),
        ("json_error", false),
        ("wrong_mime", false),
        ("transport_error", false),
        ("invalid_usage", true),
        ("unknown_event", true),
        ("unclosed_block", true),
        ("invalid_tool_json", true),
        ("huge_event", true),
        ("truncated", true),
        ("error", true),
        ("after_done", true),
    ];
    for (behavior, is_stream) in case_list {
        *harness.behavior.lock().unwrap() = behavior.into();
        let response = harness.post(&payload(is_stream)).send().await.unwrap();
        assert_eq!(
            response.status(),
            if is_stream {
                reqwest::StatusCode::OK
            } else if behavior == "transport_error" {
                reqwest::StatusCode::GATEWAY_TIMEOUT
            } else {
                reqwest::StatusCode::BAD_GATEWAY
            },
            "{behavior}"
        );
        let body = response.text().await.unwrap();
        assert!(!body.contains(PRIVATE_ERROR), "{behavior}");
        assert!(
            !body.contains("[DONE]") && !body.contains("event: message_stop"),
            "{behavior}: {body}"
        );
        if is_stream {
            assert!(body.contains("event: error"), "{behavior}: {body}");
        } else {
            assert_eq!(
                serde_json::from_str::<Value>(&body).unwrap()["type"],
                "error"
            );
        }
    }
    harness.runtime.stop(harness.port).await.unwrap();
    {
        let connection = harness.database.connection.lock().unwrap();
        let total: u64 = connection
            .query_row(
                "SELECT COUNT(*) FROM request_logs WHERE attempt_number=1 AND is_final_attempt=1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let success: u64 = connection
            .query_row(
                "SELECT COUNT(*) FROM request_logs WHERE is_success=1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let private: u64 = connection
            .query_row(
                "SELECT COUNT(*) FROM request_logs WHERE error_summary LIKE '%fixture-private%' OR error_code LIKE '%fixture-private%' OR pricing_snapshot_json LIKE '%fixture-private%'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(total, case_list.len() as u64);
        assert_eq!((success, private), (0, 0));
    }
    assert_eq!(harness.request_list.lock().unwrap().len(), case_list.len());
    harness.close().await;
}

#[tokio::test]
async fn messages_native_http_timeouts_cancellation_and_stop_release_upstream_and_keep_unknown_outcomes()
 {
    let harness = StreamHarness::new_for_suffix(Protocol::AnthropicMessages, "/v1/messages").await;
    *harness.behavior.lock().unwrap() = "heartbeat".into();
    let body = harness
        .post(&payload(true))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(body.contains("upstream_result_unknown") && !body.contains("event: message_stop"));
    *harness.behavior.lock().unwrap() = "wait".into();
    let mut response = harness.post(&payload(true)).send().await.unwrap();
    assert!(response.chunk().await.unwrap().is_some());
    drop(response);
    for _ in 0..100 {
        if harness.active_stream_count.load(Ordering::SeqCst) == 0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(harness.active_stream_count.load(Ordering::SeqCst), 0);
    *harness.behavior.lock().unwrap() = "after_terminal_wait".into();
    let mut stopped = harness.post(&payload(true)).send().await.unwrap();
    let first = stopped.chunk().await.unwrap().unwrap();
    assert!(!String::from_utf8_lossy(&first).contains("event: message_stop"));
    harness.runtime.stop(harness.port).await.unwrap();
    let body = stopped.text().await.unwrap();
    assert!(body.contains("cancelled") && !body.contains("event: message_stop"));
    {
        let connection = harness.database.connection.lock().unwrap();
        let unknown:u64=connection.query_row("SELECT COUNT(*) FROM request_logs WHERE is_success IS NULL AND request_outcome IN ('unknown','cancelled')",[],|row|row.get(0)).unwrap();
        let cancelled: u64 = connection
            .query_row(
                "SELECT COUNT(*) FROM request_logs WHERE error_code='cancelled'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!((unknown, cancelled), (3, 2));
    }
    assert_eq!(harness.request_list.lock().unwrap().len(), 3);
    harness.close().await;
}
