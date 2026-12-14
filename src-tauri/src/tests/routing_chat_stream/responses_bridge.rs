use super::*;
use crate::router::protocols::openai_responses::ResponsesUsageObserver;

fn payload(is_stream: bool) -> Value {
    json!({"model":"model-a","input":"你好","store":false,"max_output_tokens":64,"stream":is_stream})
}

pub(super) fn tool_event_list(protocol: &Protocol) -> Vec<String> {
    match protocol {
        Protocol::OpenaiChat => vec![
            event(
                &json!({"id":"tools","object":"chat.completion.chunk","model":"model-a","choices":[{"index":0,"delta":{"role":"assistant","tool_calls":[{"index":0,"id":"call-http","type":"function","function":{"name":"read","arguments":"{\"path\":"}}]},"finish_reason":null}]}),
            ),
            event(
                &json!({"id":"tools","object":"chat.completion.chunk","model":"model-a","choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"文件\"}"}}]},"finish_reason":"tool_calls"}]}),
            ),
            "data: [DONE]\r\n\r\n".into(),
        ],
        Protocol::AnthropicMessages => vec![
            event(
                &json!({"type":"message_start","message":{"id":"tools","type":"message","role":"assistant","content":[],"model":"model-a"}}),
            ),
            event(
                &json!({"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"call-http","name":"read","input":{}}}),
            ),
            event(
                &json!({"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"path\":"}}),
            ),
            event(
                &json!({"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"\"文件\"}"}}),
            ),
            event(&json!({"type":"content_block_stop","index":0})),
            event(&json!({"type":"message_delta","delta":{"stop_reason":"tool_use"}})),
            event(&json!({"type":"message_stop"})),
        ],
        Protocol::GeminiNative => vec![event(
            &json!({"responseId":"tools","modelVersion":"model-a","candidates":[{"content":{"parts":[{"functionCall":{"name":"read","args":{"path":"文件"}}}]},"finishReason":"STOP"}]}),
        )],
        _ => unreachable!(),
    }
}

fn final_response(body: &str) -> Value {
    assert!(!body.contains("[DONE]"));
    let event_list = client_event_list(body);
    for (index, value) in event_list.iter().enumerate() {
        assert_eq!(value["sequence_number"], index);
    }
    assert_eq!(
        event_list.last().unwrap()["type"],
        "response.completed",
        "{body}"
    );
    let mut observer = ResponsesUsageObserver::default();
    observer.feed(body.as_bytes()).unwrap();
    observer.finish().unwrap();
    event_list.last().unwrap()["response"].clone()
}

#[tokio::test]
async fn responses_bridge_http_three_upstreams_json_sse_and_missing_usage_keep_models_and_logs() {
    for protocol in [
        Protocol::OpenaiChat,
        Protocol::AnthropicMessages,
        Protocol::GeminiNative,
    ] {
        let harness = StreamHarness::new_for_suffix(protocol.clone(), "/v1/responses").await;
        for behavior in ["success", "missing_usage"] {
            *harness.behavior.lock().unwrap() = behavior.into();
            for is_stream in [false, true] {
                let response = harness.post(&payload(is_stream)).send().await.unwrap();
                assert_eq!(
                    response.status(),
                    reqwest::StatusCode::OK,
                    "{protocol:?}/{behavior}/{is_stream}"
                );
                let body = response.text().await.unwrap();
                let value: Value = if is_stream {
                    final_response(&body)
                } else {
                    serde_json::from_str(&body).unwrap()
                };
                assert_eq!(value["object"], "response");
                assert_eq!(value["status"], "completed");
                assert_eq!(value["output"][0]["content"][0]["text"], "中文回答");
                assert_eq!(value["store"], false);
                assert!(value["id"].as_str().unwrap().starts_with("resp_"));
                let actual_model = if protocol == Protocol::OpenaiChat && !is_stream {
                    "model-a-actual"
                } else {
                    "model-a"
                };
                assert_eq!(value["model"], actual_model);
                if behavior == "missing_usage" {
                    assert!(value["usage"].is_null() || value["usage"]["output_tokens"].is_null());
                } else {
                    assert_eq!(value["usage"]["output_tokens"], 4);
                    assert_eq!(value["usage"]["input_tokens"], 12);
                }
                let (path, upstream) = harness.request_list.lock().unwrap().last().unwrap().clone();
                assert_eq!(
                    path,
                    crate::router::protocols::adapters::upstream_path_for_stream(
                        &protocol, "model-a", is_stream
                    )
                );
                assert!(upstream.get("input").is_none() && upstream.get("store").is_none());
                if protocol == Protocol::OpenaiChat && is_stream {
                    assert_eq!(upstream["stream_options"]["include_usage"], true);
                }
            }
        }
        harness.runtime.stop(harness.port).await.unwrap();
        {
            let connection = harness.database.connection.lock().unwrap();
            let known: u64 = connection.query_row("SELECT COUNT(*) FROM request_logs WHERE is_success=1 AND requested_model='model-a' AND actual_model IN ('model-a','model-a-actual') AND output_tokens=4 AND attempt_number=1 AND is_final_attempt=1",[],|row|row.get(0)).unwrap();
            let missing: u64 = connection.query_row("SELECT COUNT(*) FROM request_logs WHERE is_success=1 AND output_tokens IS NULL AND cost_nano_usd IS NULL",[],|row|row.get(0)).unwrap();
            assert_eq!((known, missing), (2, 2));
        }
        assert_eq!(harness.request_list.lock().unwrap().len(), 4);
        harness.close().await;
    }
}

#[tokio::test]
async fn responses_bridge_http_three_upstreams_preserve_images_function_history_and_results() {
    for protocol in [
        Protocol::OpenaiChat,
        Protocol::AnthropicMessages,
        Protocol::GeminiNative,
    ] {
        let harness = StreamHarness::new_for_suffix(protocol.clone(), "/v1/responses").await;
        *harness.behavior.lock().unwrap() = "tools".into();
        for is_stream in [false, true] {
            let mut request = payload(is_stream);
            request["instructions"] = json!("准确读取");
            request["input"] = json!([
                {"role":"user","content":[{"type":"input_text","text":"看图"},{"type":"input_image","image_url":"data:image/png;base64,aW1hZ2U=","detail":"auto"}]},
                {"type":"function_call","call_id":"previous","name":"read","arguments":"{}"},
                {"type":"function_call_output","call_id":"previous","output":"已读取"}
            ]);
            request["tools"] = json!([{"type":"function","name":"read","parameters":{"type":"object","properties":{"path":{"type":"string"}}},"strict":false}]);
            let response = harness.post(&request).send().await.unwrap();
            assert_eq!(response.status(), reqwest::StatusCode::OK, "{protocol:?}");
            let body = response.text().await.unwrap();
            let value: Value = if is_stream {
                final_response(&body)
            } else {
                serde_json::from_str(&body).unwrap()
            };
            let call = value["output"]
                .as_array()
                .unwrap()
                .iter()
                .find(|item| item["type"] == "function_call")
                .unwrap();
            assert_eq!(call["name"], "read");
            assert_eq!(
                serde_json::from_str::<Value>(call["arguments"].as_str().unwrap()).unwrap(),
                json!({"path":"文件"})
            );
            assert!(call["call_id"].as_str().is_some_and(|id| !id.is_empty()));
            let (_, upstream) = harness.request_list.lock().unwrap().last().unwrap().clone();
            match protocol {
                Protocol::OpenaiChat => {
                    assert_eq!(upstream["messages"][0]["content"], "准确读取");
                    assert_eq!(
                        upstream["messages"][1]["content"][1]["image_url"]["url"],
                        "data:image/png;base64,aW1hZ2U="
                    );
                    assert_eq!(upstream["messages"][3]["tool_call_id"], "previous");
                }
                Protocol::AnthropicMessages => {
                    assert_eq!(upstream["system"], "准确读取");
                    assert_eq!(
                        upstream["messages"][0]["content"][1]["source"]["data"],
                        "aW1hZ2U="
                    );
                    assert_eq!(
                        upstream["messages"][2]["content"][0]["tool_use_id"],
                        "previous"
                    );
                }
                Protocol::GeminiNative => {
                    assert_eq!(
                        upstream["systemInstruction"]["parts"][0]["text"],
                        "准确读取"
                    );
                    assert_eq!(
                        upstream["contents"][0]["parts"][1]["inlineData"]["data"],
                        "aW1hZ2U="
                    );
                    assert_eq!(
                        upstream["contents"][2]["parts"][0]["functionResponse"]["name"],
                        "read"
                    );
                }
                _ => unreachable!(),
            }
        }
        assert_eq!(harness.request_list.lock().unwrap().len(), 2);
        harness.close().await;
    }
}

#[tokio::test]
async fn responses_bridge_http_unverified_inputs_never_dispatch_and_stream_errors_never_complete_or_retry()
 {
    for protocol in [
        Protocol::OpenaiChat,
        Protocol::AnthropicMessages,
        Protocol::GeminiNative,
    ] {
        let harness = StreamHarness::new_for_suffix(protocol, "/v1/responses").await;
        for patch in [
            json!({"store":true}),
            json!({"previous_response_id":"prior"}),
            json!({"unknown":null}),
            json!({"tools":[{"type":"function","name":"read","parameters":{}}]}),
            json!({"input":[{"type":"reasoning","encrypted_content":"private"}]}),
        ] {
            let mut request = payload(true);
            request
                .as_object_mut()
                .unwrap()
                .extend(patch.as_object().unwrap().clone());
            assert!(
                !harness
                    .post(&request)
                    .send()
                    .await
                    .unwrap()
                    .status()
                    .is_success()
            );
        }
        assert!(harness.request_list.lock().unwrap().is_empty());
        for (index, behavior) in ["error", "truncated", "after_done"].into_iter().enumerate() {
            *harness.behavior.lock().unwrap() = behavior.into();
            let body = harness
                .post(&payload(true))
                .send()
                .await
                .unwrap()
                .text()
                .await
                .unwrap();
            assert!(
                !body.contains("response.completed")
                    && !body.contains("[DONE]")
                    && !body.contains(PRIVATE_ERROR)
            );
            let event_list = client_event_list(&body);
            assert_eq!(
                event_list
                    .iter()
                    .filter(|value| value["type"] == "error")
                    .count(),
                1
            );
            assert!(event_list.last().unwrap()["code"].is_string());
            assert_eq!(
                harness.request_list.lock().unwrap().len(),
                index + 1,
                "已响应上游不能重试"
            );
        }
        harness.runtime.stop(harness.port).await.unwrap();
        {
            let connection = harness.database.connection.lock().unwrap();
            let failed:u64=connection.query_row("SELECT COUNT(*) FROM request_logs WHERE is_success=0 AND attempt_number=1 AND is_final_attempt=1",[],|row|row.get(0)).unwrap();
            let leaked:u64=connection.query_row("SELECT COUNT(*) FROM request_logs WHERE error_summary LIKE '%fixture-private%' OR error_code LIKE '%fixture-private%'",[],|row|row.get(0)).unwrap();
            assert_eq!((failed, leaked), (3, 0));
        }
        harness.close().await;
    }
}

#[tokio::test]
async fn responses_bridge_http_timeout_cancel_and_stop_release_three_upstreams_and_log_unknown() {
    for protocol in [
        Protocol::OpenaiChat,
        Protocol::AnthropicMessages,
        Protocol::GeminiNative,
    ] {
        let harness = StreamHarness::new_for_suffix(protocol, "/v1/responses").await;
        *harness.behavior.lock().unwrap() = "heartbeat".into();
        let body = harness
            .post(&payload(true))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert!(body.contains("upstream_result_unknown") && !body.contains("response.completed"));
        *harness.behavior.lock().unwrap() = "wait".into();
        let mut cancelled = harness.post(&payload(true)).send().await.unwrap();
        assert!(cancelled.chunk().await.unwrap().is_some());
        drop(cancelled);
        for _ in 0..100 {
            let count: u64 = harness
                .database
                .connection
                .lock()
                .unwrap()
                .query_row(
                    "SELECT COUNT(*) FROM request_logs WHERE error_code='cancelled'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            if count == 1 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let mut stopped = harness.post(&payload(true)).send().await.unwrap();
        assert!(stopped.chunk().await.unwrap().is_some());
        harness.runtime.stop(harness.port).await.unwrap();
        let body = stopped.text().await.unwrap();
        assert!(body.contains("cancelled") && !body.contains("response.completed"));
        {
            let connection = harness.database.connection.lock().unwrap();
            let unknown:u64=connection.query_row("SELECT COUNT(*) FROM request_logs WHERE is_success IS NULL AND request_outcome IN ('unknown','cancelled') AND attempt_number=1",[],|row|row.get(0)).unwrap();
            assert_eq!(unknown, 3);
        }
        assert_eq!(harness.request_list.lock().unwrap().len(), 3);
        harness.close().await;
    }
}

#[tokio::test]
async fn responses_bridge_http_rejects_unverified_usage_attached_to_a_choice_frame() {
    let harness = StreamHarness::new_for_suffix(Protocol::OpenaiChat, "/v1/responses").await;
    *harness.behavior.lock().unwrap() = "choice_usage".into();
    let body = harness
        .post(&payload(true))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(!body.contains("response.completed"));
    assert_eq!(
        client_event_list(&body).last().unwrap()["code"],
        "parse_failed"
    );
    harness.close().await;
}

#[tokio::test]
async fn responses_bridge_http_length_limits_remain_incomplete_for_three_upstreams() {
    for protocol in [
        Protocol::OpenaiChat,
        Protocol::AnthropicMessages,
        Protocol::GeminiNative,
    ] {
        let harness = StreamHarness::new_for_suffix(protocol, "/v1/responses").await;
        *harness.behavior.lock().unwrap() = "length".into();
        for is_stream in [false, true] {
            let response = harness.post(&payload(is_stream)).send().await.unwrap();
            assert_eq!(response.status(), reqwest::StatusCode::OK);
            let body = response.text().await.unwrap();
            let value: Value = if is_stream {
                assert!(!body.contains("response.completed") && !body.contains("[DONE]"));
                let mut observer = ResponsesUsageObserver::default();
                // 原生观察器将有效 incomplete 归为上游未完成，保持 I80 的计量口径。
                assert_eq!(observer.feed(body.as_bytes()), Err("upstream_rejected"));
                let event_list = client_event_list(&body);
                assert_eq!(event_list.last().unwrap()["type"], "response.incomplete");
                event_list.last().unwrap()["response"].clone()
            } else {
                serde_json::from_str(&body).unwrap()
            };
            assert_eq!(value["status"], "incomplete");
            assert_eq!(value["incomplete_details"]["reason"], "max_output_tokens");
        }
        harness.close().await;
    }
}
