use super::*;
use crate::{
    application::provider_probe_service::{ProviderProbeService, validate_body},
    domain::provider_probe::*,
};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

mod tool_roundtrip;

fn response_body(protocol: &Protocol, is_stream: bool) -> String {
    if !is_stream {
        return match protocol {
        Protocol::OpenaiChat=>serde_json::json!({"id":"c1","object":"chat.completion","model":"model-a","choices":[{"index":0,"message":{"role":"assistant","content":"diagnostic-answer"},"finish_reason":"stop"}]}).to_string(),
        Protocol::OpenaiResponses=>serde_json::json!({"id":"r1","object":"response","model":"model-a","status":"completed","output":[{"type":"message","id":"msg1","status":"completed","role":"assistant","content":[{"type":"output_text","text":"diagnostic-answer","annotations":[]}]}]}).to_string(),
        Protocol::AnthropicMessages=>serde_json::json!({"id":"a1","type":"message","role":"assistant","model":"model-a","content":[{"type":"text","text":"diagnostic-answer"}],"stop_reason":"end_turn","usage":{"input_tokens":4,"output_tokens":2}}).to_string(),
        Protocol::GeminiNative=>serde_json::json!({"responseId":"g1","modelVersion":"model-a","candidates":[{"content":{"role":"model","parts":[{"text":"diagnostic-answer"}]},"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":4,"candidatesTokenCount":2,"totalTokenCount":6}}).to_string(),
    };
    }
    match protocol {
        Protocol::OpenaiChat=>"data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"model\":\"model-a\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"diagnostic-answer\"},\"finish_reason\":null}]}\n\ndata: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"model\":\"model-a\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n".into(),
        Protocol::OpenaiResponses=>format!("event: response.created\ndata: {{\"type\":\"response.created\",\"response\":{{\"id\":\"r1\",\"object\":\"response\",\"model\":\"model-a\",\"status\":\"in_progress\"}}}}\n\nevent: response.output_text.delta\ndata: {{\"type\":\"response.output_text.delta\",\"delta\":\"diagnostic-answer\"}}\n\nevent: response.completed\ndata: {{\"type\":\"response.completed\",\"response\":{}}}\n\n",response_body(protocol,false)),
        Protocol::AnthropicMessages=>"event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"a1\",\"model\":\"model-a\",\"usage\":{\"input_tokens\":4}}}\n\nevent: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"diagnostic-answer\"}}\n\nevent: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":2}}\n\nevent: message_stop\ndata: {\"type\":\"message_stop\"}\n\n".into(),
        Protocol::GeminiNative=>format!("data: {}\n\n",response_body(protocol,false)),
    }
}

#[test]
fn provider_probe_parses_four_protocols_and_rejects_errors_empty_truncated_and_duplicate_json() {
    for protocol in [
        Protocol::OpenaiChat,
        Protocol::OpenaiResponses,
        Protocol::AnthropicMessages,
        Protocol::GeminiNative,
    ] {
        for is_stream in [false, true] {
            let body = response_body(&protocol, is_stream);
            assert!(
                validate_body(&protocol, "model-a", is_stream, body.as_bytes()).is_ok(),
                "{protocol:?} {is_stream}"
            );
            assert!(validate_body(&protocol, "model-a", is_stream, b"<html>login</html>").is_err());
            assert!(validate_body(&protocol, "model-a", is_stream, b"{}").is_err());
            assert!(
                validate_body(
                    &protocol,
                    "model-a",
                    is_stream,
                    &body.as_bytes()[..body.len() / 2]
                )
                .is_err()
            );
            assert!(
                validate_body(
                    &protocol,
                    "model-a",
                    is_stream,
                    body.replace("diagnostic-answer", "").as_bytes()
                )
                .is_err()
            );
        }
    }
    assert!(
        validate_body(
            &Protocol::OpenaiChat,
            "model-a",
            false,
            b"{\"id\":\"a\",\"id\":\"b\"}"
        )
        .is_err()
    );
    let failed = response_body(&Protocol::OpenaiResponses, false)
        .replace("\"status\":\"completed\"", "\"status\":\"failed\"");
    assert!(
        validate_body(
            &Protocol::OpenaiResponses,
            "model-a",
            false,
            failed.as_bytes()
        )
        .is_err()
    );
    for is_stream in [false, true] {
        let thought_only = response_body(&Protocol::GeminiNative, is_stream)
            .replace("\"text\":", "\"thought\":true,\"text\":");
        assert!(
            validate_body(
                &Protocol::GeminiNative,
                "model-a",
                is_stream,
                thought_only.as_bytes()
            )
            .is_err()
        );
    }
}

struct ProbeFixture {
    root: TestRoot,
    database: Arc<Database>,
    store: Arc<MemoryCredentialStore>,
    request: ProviderProbeRequest,
}
impl ProbeFixture {
    fn new(protocol: Protocol) -> Self {
        let root = TestRoot::new();
        let database = Arc::new(Database::open(&root.paths).unwrap());
        let mut create = create_request("真实协议检查");
        create.patch.protocol = protocol;
        create.patch.auth_type = AuthType::ApiKey;
        let provider = ProviderService::save(&database, &create).unwrap();
        let account = format!(
            "provider/{}/api_key/{}",
            provider.provider_id,
            Uuid::new_v4()
        );
        let store = Arc::new(MemoryCredentialStore(Mutex::new(HashMap::from([(
            account.clone(),
            b"isolated-probe-key".to_vec(),
        )]))));
        database.connection.lock().unwrap().execute("INSERT INTO provider_credentials(provider_id,credential_kind,keychain_service,keychain_account,updated_at) VALUES(?1,'api_key','agent-dock',?2,0)",rusqlite::params![provider.provider_id.to_string(),account]).unwrap();
        Self {
            root,
            database,
            store,
            request: ProviderProbeRequest {
                operation_id: Uuid::new_v4(),
                provider_id: provider.provider_id,
                expected_revision: 0,
                model_id: "model-a".into(),
                timeout_seconds: 5,
                profile: ProviderProbeProfile::Text,
                confirm: true,
            },
        }
    }
    fn use_port(&self, port: u16) {
        self.database
            .connection
            .lock()
            .unwrap()
            .execute(
                "UPDATE providers SET base_url=?1 WHERE id=?2",
                rusqlite::params![
                    format!("http://127.0.0.1:{port}"),
                    self.request.provider_id.to_string()
                ],
            )
            .unwrap();
        super::provider_network::permit_fixture_loopback(&self.database);
    }
}

#[test]
fn provider_probe_real_http_all_protocols_complete_two_steps_without_saving_bodies_or_granting_eligibility()
 {
    tauri::async_runtime::block_on(async {
        for protocol in [
            Protocol::OpenaiChat,
            Protocol::OpenaiResponses,
            Protocol::AnthropicMessages,
            Protocol::GeminiNative,
        ] {
            let fixture = ProbeFixture::new(protocol.clone());
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            fixture.use_port(listener.local_addr().unwrap().port());
            let count = Arc::new(AtomicU64::new(0));
            let counter = count.clone();
            let server = tokio::spawn(async move {
                axum::serve(listener,axum::Router::new().route("/{*path}",axum::routing::post(move |uri:axum::http::Uri,headers:axum::http::HeaderMap,axum::Json(payload):axum::Json<serde_json::Value>| {
                    let protocol=protocol.clone();let counter=counter.clone();
                    async move {
                        counter.fetch_add(1,Ordering::SeqCst);
                        let is_stream=payload["stream"]==true||uri.path().ends_with(":streamGenerateContent");
                        match protocol {
                            Protocol::OpenaiChat=>{assert_eq!(headers["authorization"],"Bearer isolated-probe-key");assert_eq!(payload["max_completion_tokens"],128);assert_eq!(payload["store"],false);},
                            Protocol::OpenaiResponses=>{assert_eq!(headers["authorization"],"Bearer isolated-probe-key");assert_eq!(payload["max_output_tokens"],128);assert_eq!(payload["store"],false);},
                            Protocol::AnthropicMessages=>{assert_eq!(headers["x-api-key"],"isolated-probe-key");assert_eq!(headers["anthropic-version"],"2023-06-01");assert_eq!(payload["max_tokens"],128);},
                            Protocol::GeminiNative=>{assert_eq!(headers["x-goog-api-key"],"isolated-probe-key");assert_eq!(payload["generationConfig"]["maxOutputTokens"],128);if is_stream {assert_eq!(uri.query(),Some("alt=sse"));}},
                        }
                        ([("content-type",if is_stream{"text/event-stream"}else{"application/json"})],response_body(&protocol,is_stream))
                    }
                }))).await.unwrap();
            });
            for _ in 0..2 {
                let accepted = ProviderProbeService::start(
                    fixture.database.clone(),
                    fixture.store.clone(),
                    fixture.request.clone(),
                )
                .unwrap();
                assert_eq!(accepted.operation_id, fixture.request.operation_id);
            }
            let outcome = tokio::time::timeout(std::time::Duration::from_secs(5), async {
                loop {
                    if let Some(outcome) = fixture
                        .database
                        .provider_probe_result(fixture.request.operation_id)
                        .unwrap()
                    {
                        break outcome;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
            assert_eq!(outcome.status, ProviderProbeStatus::Passed);
            assert_eq!(outcome.completed_step_count, 2);
            assert_eq!(count.load(Ordering::SeqCst), 2);
            assert!(
                fixture
                    .database
                    .prepare_provider_probe(&fixture.request)
                    .unwrap()
                    .is_none()
            );
            ProviderProbeService::start(
                fixture.database.clone(),
                fixture.store.clone(),
                fixture.request.clone(),
            )
            .unwrap();
            assert_eq!(count.load(Ordering::SeqCst), 2);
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
            let cursor: String = fixture
                .database
                .connection
                .lock()
                .unwrap()
                .query_row(
                    "SELECT cursor_json FROM operations WHERE operation_id=?1",
                    [fixture.request.operation_id.to_string()],
                    |row| row.get(0),
                )
                .unwrap();
            assert!(
                !cursor.contains("diagnostic-answer") && !cursor.contains("isolated-probe-key")
            );
            server.abort();
            let _ = server.await;
            let ProbeFixture {
                database,
                root,
                request,
                ..
            } = fixture;
            drop(database);
            let reopened = Database::open(&root.paths).unwrap();
            assert_eq!(
                reopened
                    .provider_probe_result(request.operation_id)
                    .unwrap()
                    .unwrap()
                    .status,
                ProviderProbeStatus::Passed
            );
        }
    });
}

#[test]
fn provider_probe_cancel_and_provider_drift_stop_before_a_second_request() {
    tauri::async_runtime::block_on(async {
        for scenario in [
            "cancel",
            "drift",
            "permission_revoked",
            "credential_changed",
            "http_error",
            "html",
            "oversized",
            "truncated",
        ] {
            let fixture = ProbeFixture::new(Protocol::OpenaiChat);
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            fixture.use_port(listener.local_addr().unwrap().port());
            let database = fixture.database.clone();
            let id = fixture.request.operation_id;
            let count = Arc::new(AtomicU64::new(0));
            let counter = count.clone();
            let server = tokio::spawn(async move {
                axum::serve(
                    listener,
                    axum::Router::new().route(
                        "/{*path}",
                        axum::routing::post(move || {
                            let database = database.clone();
                            let counter = counter.clone();
                            async move {
                                counter.fetch_add(1, Ordering::SeqCst);
                                if scenario == "cancel" {
                                    database.request_operation_cancel(id).unwrap();
                                }
                                if scenario == "drift" {
                                    database
                                        .connection
                                        .lock()
                                        .unwrap()
                                        .execute("UPDATE providers SET revision=revision+1", [])
                                        .unwrap();
                                }
                                if scenario == "permission_revoked" {
                                    database.connection.lock().unwrap().execute("UPDATE settings SET value_json=json_set(value_json,'$.allowLocalProvider',json('false')) WHERE key='app.preferences'", []).unwrap();
                                }
                                if scenario == "credential_changed" {
                                    database.connection.lock().unwrap().execute("DELETE FROM provider_credentials", []).unwrap();
                                }
                                let body = match scenario {
                                    "html" => "<html>login</html>".into(),
                                    "oversized" => "x".repeat(1024 * 1024 + 1),
                                    "truncated" => "{\"id\":".into(),
                                    _ => response_body(&Protocol::OpenaiChat, false),
                                };
                                (
                                    if scenario == "http_error" {
                                        axum::http::StatusCode::UNAUTHORIZED
                                    } else {
                                        axum::http::StatusCode::OK
                                    },
                                    [(
                                        "content-type",
                                        if scenario == "html" {
                                            "text/html"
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
            let outcome = ProviderProbeService::run(
                fixture.database.clone(),
                fixture.store.clone(),
                fixture.request.clone(),
                snapshot,
            )
            .await
            .unwrap();
            assert_ne!(outcome.status, ProviderProbeStatus::Passed, "{scenario}");
            assert_eq!(count.load(Ordering::SeqCst), 1, "{scenario}");
            assert_eq!(outcome.completed_step_count, 0);
            if scenario == "cancel" {
                assert_eq!(outcome.status, ProviderProbeStatus::Cancelled);
            }
            if matches!(
                scenario,
                "drift" | "permission_revoked" | "credential_changed"
            ) {
                assert!(matches!(outcome.error_code, Some(ErrorCode::Conflict)));
            }
            if scenario == "http_error" {
                assert_eq!(outcome.response_status, Some(401));
            }
            server.abort();
            let _ = server.await;
        }
    });
}

#[test]
fn provider_probe_restart_cancellation_and_result_commit_failure_do_not_repeat_requests_or_change_verification()
 {
    let fixture = ProbeFixture::new(Protocol::OpenaiChat);
    fixture
        .database
        .prepare_provider_probe(&fixture.request)
        .unwrap()
        .unwrap();
    fixture
        .database
        .provider_probe_progress(fixture.request.operation_id, 1, 200)
        .unwrap();
    fixture.database.connection.lock().unwrap().execute_batch("CREATE TEMP TRIGGER fail_probe_result BEFORE UPDATE OF status ON operations WHEN NEW.status='completed' BEGIN SELECT RAISE(ABORT,'fixture commit failure'); END;").unwrap();
    assert!(
        fixture
            .database
            .finish_provider_probe(
                &fixture.request,
                &Protocol::OpenaiChat,
                Ok(()),
                Some(1),
                false
            )
            .unwrap()
            .status
            != ProviderProbeStatus::Passed
    );
    let second = ProviderProbeRequest {
        operation_id: Uuid::new_v4(),
        ..fixture.request.clone()
    };
    fixture
        .database
        .prepare_provider_probe(&second)
        .unwrap()
        .unwrap();
    fixture
        .database
        .provider_probe_progress(second.operation_id, 2, 200)
        .unwrap();
    assert!(
        fixture
            .database
            .finish_provider_probe(&second, &Protocol::OpenaiChat, Ok(()), Some(1), false)
            .is_err()
    );
    assert!(
        fixture
            .database
            .provider_probe_result(second.operation_id)
            .unwrap()
            .is_none()
    );
    fixture
        .database
        .request_operation_cancel(second.operation_id)
        .unwrap();
    let ProbeFixture {
        root,
        database,
        request,
        ..
    } = fixture;
    drop(database);
    let reopened = Database::open(&root.paths).unwrap();
    assert_eq!(reopened.recover_provider_probes().unwrap(), 1);
    assert_eq!(reopened.recover_provider_probes().unwrap(), 0);
    assert_eq!(
        reopened
            .provider_probe_result(second.operation_id)
            .unwrap()
            .unwrap()
            .status,
        ProviderProbeStatus::Cancelled
    );
    assert!(matches!(
        reopened
            .get_provider(request.provider_id)
            .unwrap()
            .verification_state,
        VerificationState::Unverified
    ));
    assert!(reopened.prepare_provider_probe(&second).unwrap().is_none());
}

#[test]
fn provider_probe_request_confirmation_replay_cas_model_and_per_provider_limits_are_enforced() {
    let fixture = ProbeFixture::new(Protocol::OpenaiChat);
    for request in [
        ProviderProbeRequest {
            confirm: false,
            ..fixture.request.clone()
        },
        ProviderProbeRequest {
            expected_revision: 1,
            ..fixture.request.clone()
        },
        ProviderProbeRequest {
            model_id: "missing".into(),
            ..fixture.request.clone()
        },
        ProviderProbeRequest {
            timeout_seconds: 0,
            ..fixture.request.clone()
        },
    ] {
        assert!(fixture.database.prepare_provider_probe(&request).is_err());
    }
    fixture
        .database
        .prepare_provider_probe(&fixture.request)
        .unwrap()
        .unwrap();
    assert!(
        fixture
            .database
            .prepare_provider_probe(&fixture.request)
            .unwrap()
            .is_none()
    );
    let changed = ProviderProbeRequest {
        timeout_seconds: 6,
        ..fixture.request.clone()
    };
    assert!(matches!(
        fixture
            .database
            .prepare_provider_probe(&changed)
            .err()
            .unwrap()
            .code,
        ErrorCode::OperationIdConflict
    ));
    let duplicate = ProviderProbeRequest {
        operation_id: Uuid::new_v4(),
        ..fixture.request.clone()
    };
    assert!(matches!(
        fixture
            .database
            .prepare_provider_probe(&duplicate)
            .err()
            .unwrap()
            .code,
        ErrorCode::OperationInProgress
    ));
    assert_eq!(fixture.database.recover_provider_probes().unwrap(), 1);
    assert_eq!(
        fixture
            .database
            .provider_probe_result(fixture.request.operation_id)
            .unwrap()
            .unwrap()
            .status,
        ProviderProbeStatus::Interrupted
    );
    assert!(
        fixture
            .database
            .prepare_provider_probe(&fixture.request)
            .unwrap()
            .is_none()
    );
}

#[test]
fn provider_probe_inflight_cancel_timeout_and_second_step_failure_keep_real_progress() {
    tauri::async_runtime::block_on(async {
        for scenario in ["cancel", "timeout", "stream_error"] {
            let fixture = ProbeFixture::new(Protocol::OpenaiChat);
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            fixture.use_port(listener.local_addr().unwrap().port());
            let started = Arc::new(tokio::sync::Notify::new());
            let signal = started.clone();
            let count = Arc::new(AtomicU64::new(0));
            let counter = count.clone();
            let server = tokio::spawn(async move {
                axum::serve(
                    listener,
                    axum::Router::new().route(
                        "/{*path}",
                        axum::routing::post(
                            move |axum::Json(payload): axum::Json<serde_json::Value>| {
                                let signal = signal.clone();
                                let counter = counter.clone();
                                async move {
                                    counter.fetch_add(1, Ordering::SeqCst);
                                    signal.notify_one();
                                    if scenario != "stream_error" {
                                        std::future::pending::<()>().await;
                                    }
                                    if payload["stream"] == true {
                                        (
                                            axum::http::StatusCode::BAD_GATEWAY,
                                            [("content-type", "text/event-stream")],
                                            "upstream-private-error".into(),
                                        )
                                    } else {
                                        (
                                            axum::http::StatusCode::OK,
                                            [("content-type", "application/json")],
                                            response_body(&Protocol::OpenaiChat, false),
                                        )
                                    }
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
            let database = fixture.database.clone();
            let store = fixture.store.clone();
            let request = fixture.request.clone();
            let task = tokio::spawn(async move {
                ProviderProbeService::run(database, store, request, snapshot).await
            });
            tokio::time::timeout(std::time::Duration::from_secs(3), started.notified())
                .await
                .unwrap();
            if scenario == "cancel" {
                fixture
                    .database
                    .request_operation_cancel(fixture.request.operation_id)
                    .unwrap();
            }
            let outcome = tokio::time::timeout(std::time::Duration::from_secs(8), task)
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            assert_eq!(
                outcome.completed_step_count,
                u8::from(scenario == "stream_error")
            );
            assert_eq!(
                count.load(Ordering::SeqCst),
                if scenario == "stream_error" { 2 } else { 1 }
            );
            match scenario {
                "cancel" => assert_eq!(outcome.status, ProviderProbeStatus::Cancelled),
                "timeout" => assert!(matches!(
                    outcome.error_code,
                    Some(ErrorCode::UpstreamTimeout)
                )),
                _ => {
                    assert_eq!(outcome.status, ProviderProbeStatus::Failed);
                    assert_eq!(outcome.response_status, Some(502));
                }
            }
            assert!(
                !serde_json::to_string(&outcome)
                    .unwrap()
                    .contains("upstream-private-error")
            );
            server.abort();
            let _ = server.await;
        }
    });
}

#[test]
fn provider_probe_global_limit_and_existing_verification_survive_checks() {
    let fixture = ProbeFixture::new(Protocol::OpenaiChat);
    fixture.database.connection.lock().unwrap().execute("UPDATE providers SET route_eligibility='allowed',verification_state='verified',verified_at=42,verification_source='fixture-evidence'", []).unwrap();
    let mut request_list = vec![fixture.request.clone()];
    for index in 0..4 {
        let provider = ProviderService::save(
            &fixture.database,
            &create_request(&format!("并行检查{index}")),
        )
        .unwrap();
        request_list.push(ProviderProbeRequest {
            operation_id: Uuid::new_v4(),
            provider_id: provider.provider_id,
            ..fixture.request.clone()
        });
    }
    for request in &request_list[..4] {
        assert!(
            fixture
                .database
                .prepare_provider_probe(request)
                .unwrap()
                .is_some()
        );
    }
    assert!(matches!(
        fixture
            .database
            .prepare_provider_probe(&request_list[4])
            .err()
            .unwrap()
            .code,
        ErrorCode::OperationInProgress
    ));
    fixture
        .database
        .provider_probe_progress(fixture.request.operation_id, 2, 200)
        .unwrap();
    assert_eq!(
        fixture
            .database
            .finish_provider_probe(
                &fixture.request,
                &Protocol::OpenaiChat,
                Ok(()),
                Some(1),
                false
            )
            .unwrap()
            .status,
        ProviderProbeStatus::Passed
    );
    assert!(
        fixture
            .database
            .prepare_provider_probe(&request_list[4])
            .unwrap()
            .is_some()
    );
    let provider = fixture
        .database
        .get_provider(fixture.request.provider_id)
        .unwrap();
    assert!(matches!(
        provider.route_eligibility,
        RouteEligibility::Allowed
    ));
    assert!(matches!(
        provider.verification_state,
        VerificationState::Verified
    ));
    let evidence: (Option<i64>, Option<String>) = fixture
        .database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT verified_at,verification_source FROM providers WHERE id=?1",
            [fixture.request.provider_id.to_string()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(evidence, (Some(42), Some("fixture-evidence".into())));
}
