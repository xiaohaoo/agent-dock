use super::*;
use serde_json::{Value, json};

#[path = "tool_stream.rs"]
mod tool_stream;
use tool_stream::stream_body;

fn call_response(protocol: &Protocol, challenge: Uuid) -> Value {
    match protocol {
        Protocol::OpenaiChat => {
            json!({"id":"c1","object":"chat.completion","model":"model-a","choices":[{"index":0,"message":{"role":"assistant","content":null,"tool_calls":[{"id":"call-probe","type":"function","function":{"name":"agent_dock_probe","arguments":json!({"challenge":challenge}).to_string()}}]},"finish_reason":"tool_calls"}]})
        }
        Protocol::OpenaiResponses => {
            json!({"id":"r1","object":"response","status":"completed","model":"model-a","output":[{"id":"fc1","type":"function_call","status":"completed","call_id":"call-probe","name":"agent_dock_probe","arguments":json!({"challenge":challenge}).to_string()}]})
        }
        Protocol::AnthropicMessages => {
            json!({"id":"a1","type":"message","role":"assistant","model":"model-a","content":[{"type":"tool_use","id":"call-probe","name":"agent_dock_probe","input":{"challenge":challenge}}],"stop_reason":"tool_use","usage":{"input_tokens":4,"output_tokens":2}})
        }
        Protocol::GeminiNative => {
            json!({"responseId":"g1","modelVersion":"model-a","candidates":[{"content":{"role":"model","parts":[{"functionCall":{"name":"agent_dock_probe","args":{"challenge":challenge}}}]},"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":4,"candidatesTokenCount":2,"totalTokenCount":6}})
        }
    }
}

fn result_marker(protocol: &Protocol, payload: &Value) -> String {
    let marker = match protocol {
        Protocol::OpenaiChat => {
            assert_eq!(payload["messages"][1]["tool_calls"][0]["id"], "call-probe");
            assert_eq!(payload["messages"][2]["role"], "tool");
            assert_eq!(payload["messages"][2]["tool_call_id"], "call-probe");
            &payload["messages"][2]["content"]
        }
        Protocol::OpenaiResponses => {
            assert_eq!(payload["input"][1]["call_id"], "call-probe");
            assert_eq!(payload["input"][2]["type"], "function_call_output");
            assert_eq!(payload["input"][2]["call_id"], "call-probe");
            &payload["input"][2]["output"]
        }
        Protocol::AnthropicMessages => {
            assert_eq!(payload["messages"][1]["content"][0]["id"], "call-probe");
            assert_eq!(payload["messages"][2]["content"][0]["type"], "tool_result");
            assert_eq!(
                payload["messages"][2]["content"][0]["tool_use_id"],
                "call-probe"
            );
            &payload["messages"][2]["content"][0]["content"]
        }
        Protocol::GeminiNative => {
            assert_eq!(
                payload["contents"][1]["parts"][0]["functionCall"]["name"],
                "agent_dock_probe"
            );
            assert_eq!(
                payload["contents"][2]["parts"][0]["functionResponse"]["name"],
                "agent_dock_probe"
            );
            &payload["contents"][2]["parts"][0]["functionResponse"]["response"]["content"]
        }
    };
    let marker = marker.as_str().expect("回传必须使用字符串结果");
    assert!(marker.starts_with("agent-dock-result-"));
    assert_eq!(Uuid::parse_str(&marker[18..]).unwrap().get_version_num(), 4);
    marker.to_owned()
}

#[test]
fn provider_tool_probe_four_protocols_json_and_stream_roundtrip_results_and_replay_without_granting_eligibility()
 {
    tauri::async_runtime::block_on(async {
        for (protocol, profile) in [
            Protocol::OpenaiChat,
            Protocol::OpenaiResponses,
            Protocol::AnthropicMessages,
            Protocol::GeminiNative,
        ]
        .into_iter()
        .flat_map(|protocol| {
            [
                ProviderProbeProfile::TextAndTools,
                ProviderProbeProfile::TextAndStreamingTools,
            ]
            .into_iter()
            .map(move |profile| (protocol.clone(), profile))
        }) {
            let mut fixture = ProbeFixture::new(protocol.clone());
            fixture.request.profile = profile;
            let step_count = profile.step_count();
            fixture.request.timeout_seconds = 15;
            let challenge = fixture.request.operation_id;
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            fixture.use_port(listener.local_addr().unwrap().port());
            let count = Arc::new(AtomicU64::new(0));
            let server_count = count.clone();
            let returned_marker = Arc::new(Mutex::new(String::new()));
            let server_marker = returned_marker.clone();
            let server = tokio::spawn(async move {
                axum::serve(
                    listener,
                    axum::Router::new().route(
                        "/{*path}",
                        axum::routing::post(
                            move |uri: axum::http::Uri, axum::Json(payload): axum::Json<Value>| {
                                let protocol = protocol.clone();
                                let count = server_count.clone();
                                let marker = server_marker.clone();
                                async move {
                                    let step = count.fetch_add(1, Ordering::SeqCst);
                                    let streaming = step == 1 || step >= 4;
                                    let body = match step {
                                        0 | 1 => response_body(&protocol, streaming),
                                        2 | 4 => {
                                            let encoded = payload.to_string();
                                            assert!(
                                                encoded.contains("agent_dock_probe")
                                                    && encoded.contains(&challenge.to_string())
                                            );
                                            assert!(!encoded.contains("agent-dock-result-"));
                                            if streaming {
                                                stream_body(&protocol, Some(challenge), "")
                                            } else {
                                                call_response(&protocol, challenge).to_string()
                                            }
                                        }
                                        3 | 5 => {
                                            let result = result_marker(&protocol, &payload);
                                            assert_ne!(*marker.lock().unwrap(), result);
                                            *marker.lock().unwrap() = result.clone();
                                            if streaming {
                                                stream_body(&protocol, None, &result)
                                            } else {
                                                response_body(&protocol, false)
                                                    .replace("diagnostic-answer", &result)
                                            }
                                        }
                                        _ => panic!("不能重复发送已完成检查"),
                                    };
                                    assert_eq!(
                                        uri.path().ends_with(":streamGenerateContent")
                                            || payload["stream"] == true,
                                        streaming
                                    );
                                    (
                                        [(
                                            "content-type",
                                            if streaming {
                                                "text/event-stream"
                                            } else {
                                                "application/json"
                                            },
                                        )],
                                        body,
                                    )
                                }
                            },
                        ),
                    ),
                )
                .await
                .unwrap();
            });
            let snapshot = fixture
                .database
                .prepare_provider_probe(&fixture.request)
                .unwrap()
                .unwrap();
            assert_eq!(
                fixture
                    .database
                    .operation_status(challenge)
                    .unwrap()
                    .progress_total,
                Some(step_count.into())
            );
            let outcome = ProviderProbeService::run(
                fixture.database.clone(),
                fixture.store.clone(),
                fixture.request.clone(),
                snapshot,
            )
            .await
            .unwrap();
            assert_eq!(outcome.status, ProviderProbeStatus::Passed, "{outcome:?}");
            assert_eq!(outcome.profile, profile);
            assert_eq!(outcome.completed_step_count, step_count);
            assert_eq!(count.load(Ordering::SeqCst), u64::from(step_count));
            let marker = returned_marker.lock().unwrap().clone();
            assert!(!marker.is_empty());
            let cursor: String = fixture
                .database
                .connection
                .lock()
                .unwrap()
                .query_row(
                    "SELECT cursor_json FROM operations WHERE operation_id=?1",
                    [challenge.to_string()],
                    |row| row.get(0),
                )
                .unwrap();
            assert!(
                !cursor.contains(&marker)
                    && !cursor.contains("tool_calls")
                    && !cursor.contains("isolated-probe-key")
            );
            ProviderProbeService::start(
                fixture.database.clone(),
                fixture.store.clone(),
                fixture.request.clone(),
            )
            .unwrap();
            assert_eq!(count.load(Ordering::SeqCst), u64::from(step_count));
            let provider = fixture
                .database
                .get_provider(fixture.request.provider_id)
                .unwrap();
            assert!(matches!(
                provider.route_eligibility,
                RouteEligibility::Unknown
            ));
            assert!(matches!(
                provider.verification_state,
                VerificationState::Unverified
            ));
            drop(fixture.database);
            let database = Database::open(&fixture.root.paths).unwrap();
            let saved = database.provider_probe_result(challenge).unwrap().unwrap();
            assert_eq!(saved.profile, profile);
            assert_eq!(saved.completed_step_count, step_count);
            server.abort();
            let _ = server.await;
        }
    });
}

#[test]
fn provider_tool_probe_profile_preserves_legacy_serialization_and_operation_identity() {
    let fixture = ProbeFixture::new(Protocol::OpenaiChat);
    let old_json = serde_json::to_value(&fixture.request).unwrap();
    assert!(old_json.get("profile").is_none());
    let old_request: ProviderProbeRequest = serde_json::from_value(old_json).unwrap();
    assert_eq!(old_request.profile, ProviderProbeProfile::Text);
    fixture
        .database
        .prepare_provider_probe(&old_request)
        .unwrap();
    let mut changed = old_request.clone();
    changed.profile = ProviderProbeProfile::TextAndTools;
    assert!(matches!(
        fixture
            .database
            .prepare_provider_probe(&changed)
            .err()
            .unwrap()
            .code,
        ErrorCode::OperationIdConflict
    ));
    fixture
        .database
        .provider_probe_progress(old_request.operation_id, 2, 200)
        .unwrap();
    let outcome = fixture
        .database
        .finish_provider_probe(&old_request, &Protocol::OpenaiChat, Ok(()), Some(1), false)
        .unwrap();
    assert!(
        serde_json::to_value(outcome)
            .unwrap()
            .get("profile")
            .is_none()
    );
    changed.operation_id = Uuid::new_v4();
    fixture.database.prepare_provider_probe(&changed).unwrap();
    fixture
        .database
        .provider_probe_progress(changed.operation_id, 2, 200)
        .unwrap();
    let incomplete = fixture
        .database
        .finish_provider_probe(&changed, &Protocol::OpenaiChat, Ok(()), Some(1), false)
        .unwrap();
    assert_eq!(incomplete.status, ProviderProbeStatus::Failed);
    changed.operation_id = Uuid::new_v4();
    fixture.database.prepare_provider_probe(&changed).unwrap();
    fixture
        .database
        .provider_probe_progress(changed.operation_id, 3, 200)
        .unwrap();
    assert_eq!(fixture.database.recover_provider_probes().unwrap(), 1);
    let interrupted = fixture
        .database
        .provider_probe_result(changed.operation_id)
        .unwrap()
        .unwrap();
    assert_eq!(interrupted.status, ProviderProbeStatus::Interrupted);
    assert_eq!(interrupted.profile, ProviderProbeProfile::TextAndTools);
    assert_eq!(interrupted.completed_step_count, 3);
    changed.operation_id = Uuid::new_v4();
    changed.profile = ProviderProbeProfile::TextAndStreamingTools;
    fixture.database.prepare_provider_probe(&changed).unwrap();
    assert_eq!(
        fixture
            .database
            .operation_status(changed.operation_id)
            .unwrap()
            .progress_total,
        Some(6)
    );
    let mut collision = changed.clone();
    collision.profile = ProviderProbeProfile::TextAndTools;
    assert!(matches!(
        fixture
            .database
            .prepare_provider_probe(&collision)
            .err()
            .unwrap()
            .code,
        ErrorCode::OperationIdConflict
    ));
    fixture
        .database
        .provider_probe_progress(changed.operation_id, 4, 200)
        .unwrap();
    let incomplete = fixture
        .database
        .finish_provider_probe(&changed, &Protocol::OpenaiChat, Ok(()), Some(1), false)
        .unwrap();
    assert_eq!(incomplete.status, ProviderProbeStatus::Failed);
    assert_eq!(incomplete.completed_step_count, 4);
}

#[test]
fn provider_tool_probe_failures_cancel_drift_and_sql_error_stop_without_network_replay() {
    tauri::async_runtime::block_on(async {
        for protocol in [
            Protocol::OpenaiChat,
            Protocol::OpenaiResponses,
            Protocol::AnthropicMessages,
            Protocol::GeminiNative,
        ] {
            for (scenario, profile) in ["bad_call", "bad_result", "cancel", "drift", "sql_failure"]
                .into_iter()
                .flat_map(|scenario| {
                    [
                        ProviderProbeProfile::TextAndTools,
                        ProviderProbeProfile::TextAndStreamingTools,
                    ]
                    .into_iter()
                    .map(move |profile| (scenario, profile))
                })
            {
                let mut fixture = ProbeFixture::new(protocol.clone());
                fixture.request.profile = profile;
                let step_count = profile.step_count();
                let failure_step = u64::from(step_count - 2);
                fixture.request.timeout_seconds = 15;
                let id = fixture.request.operation_id;
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                fixture.use_port(listener.local_addr().unwrap().port());
                let count = Arc::new(AtomicU64::new(0));
                let server_count = count.clone();
                let database = fixture.database.clone();
                let server_protocol = protocol.clone();
                let server = tokio::spawn(async move {
                    axum::serve(
                        listener,
                        axum::Router::new().route(
                            "/{*path}",
                            axum::routing::post(move |axum::Json(payload): axum::Json<Value>| {
                                let protocol = server_protocol.clone();
                                let count = server_count.clone();
                                let database = database.clone();
                                async move {
                                    let step = count.fetch_add(1, Ordering::SeqCst);
                                    let streaming = step == 1 || step >= 4;
                                    let is_failure_call = step == failure_step;
                                    let body = match step {
                                        0 | 1 => response_body(&protocol, step == 1),
                                        2 | 4 => {
                                            if scenario == "cancel" && is_failure_call {
                                                database.request_operation_cancel(id).unwrap();
                                            }
                                            if scenario == "drift" && is_failure_call {
                                                database
                                                    .connection
                                                    .lock()
                                                    .unwrap()
                                                    .execute(
                                                        "UPDATE providers SET revision=revision+1",
                                                        [],
                                                    )
                                                    .unwrap();
                                            }
                                            let challenge =
                                                if scenario == "bad_call" && is_failure_call {
                                                    Uuid::nil()
                                                } else {
                                                    id
                                                };
                                            if streaming {
                                                stream_body(&protocol, Some(challenge), "")
                                            } else {
                                                call_response(&protocol, challenge).to_string()
                                            }
                                        }
                                        3 | 5 => {
                                            let marker = result_marker(&protocol, &payload);
                                            if streaming {
                                                stream_body(
                                                    &protocol,
                                                    None,
                                                    if scenario == "bad_result" {
                                                        "unrelated-answer-12345"
                                                    } else {
                                                        &marker
                                                    },
                                                )
                                            } else {
                                                response_body(&protocol, false).replace(
                                                    "diagnostic-answer",
                                                    if scenario == "bad_result"
                                                        && step == failure_step + 1
                                                    {
                                                        "unrelated-answer"
                                                    } else {
                                                        &marker
                                                    },
                                                )
                                            }
                                        }
                                        _ => panic!("失败检查不得自动重试"),
                                    };
                                    (
                                        [(
                                            "content-type",
                                            if streaming {
                                                "text/event-stream"
                                            } else {
                                                "application/json"
                                            },
                                        )],
                                        body,
                                    )
                                }
                            }),
                        ),
                    )
                    .await
                    .unwrap();
                });
                let snapshot = fixture
                    .database
                    .prepare_provider_probe(&fixture.request)
                    .unwrap()
                    .unwrap();
                if scenario == "sql_failure" {
                    fixture.database.connection.lock().unwrap().execute_batch("CREATE TRIGGER reject_tool_probe_result BEFORE UPDATE ON operations WHEN NEW.status='completed' BEGIN SELECT RAISE(ABORT,'isolated tool result failure');END;").unwrap();
                }
                let outcome = ProviderProbeService::run(
                    fixture.database.clone(),
                    fixture.store.clone(),
                    fixture.request.clone(),
                    snapshot,
                )
                .await;
                if scenario == "sql_failure" {
                    assert!(outcome.is_err());
                    assert!(
                        fixture
                            .database
                            .provider_probe_result(id)
                            .unwrap()
                            .is_none()
                    );
                    fixture
                        .database
                        .connection
                        .lock()
                        .unwrap()
                        .execute_batch("DROP TRIGGER reject_tool_probe_result")
                        .unwrap();
                    assert_eq!(fixture.database.recover_provider_probes().unwrap(), 1);
                    let saved = fixture.database.provider_probe_result(id).unwrap().unwrap();
                    assert_eq!(saved.status, ProviderProbeStatus::Interrupted);
                    assert_eq!(saved.completed_step_count, step_count);
                } else {
                    let outcome = outcome.unwrap();
                    assert_eq!(
                        outcome.status,
                        if scenario == "cancel" {
                            ProviderProbeStatus::Cancelled
                        } else {
                            ProviderProbeStatus::Failed
                        },
                        "{scenario}"
                    );
                    assert_eq!(
                        outcome.completed_step_count,
                        if scenario == "bad_result" {
                            step_count - 1
                        } else {
                            step_count - 2
                        },
                        "{scenario}"
                    );
                    let expected = if scenario == "cancel" {
                        ErrorCode::Cancelled
                    } else if scenario == "drift" {
                        ErrorCode::Conflict
                    } else {
                        ErrorCode::ParseFailed
                    };
                    assert_eq!(
                        serde_json::to_value(outcome.error_code).unwrap(),
                        serde_json::to_value(Some(expected)).unwrap()
                    );
                }
                assert_eq!(
                    count.load(Ordering::SeqCst),
                    if matches!(scenario, "bad_result" | "sql_failure") {
                        u64::from(step_count)
                    } else {
                        u64::from(step_count - 1)
                    },
                    "{scenario}"
                );
                assert!(
                    fixture
                        .database
                        .prepare_provider_probe(&fixture.request)
                        .unwrap()
                        .is_none()
                );
                let provider = fixture
                    .database
                    .get_provider(fixture.request.provider_id)
                    .unwrap();
                assert!(matches!(
                    provider.route_eligibility,
                    RouteEligibility::Unknown
                ));
                server.abort();
                let _ = server.await;
            }
        }
    });
}
