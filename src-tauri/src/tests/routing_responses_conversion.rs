use super::*;
use axum::response::IntoResponse;
use serde_json::{Value, json};
use std::sync::Arc;

fn event(value: &Value) -> String {
    format!(
        "event: {}\ndata: {value}\n\n",
        value["type"].as_str().unwrap()
    )
}

#[tokio::test]
async fn chat_responses_conversion_http_preserves_schema_messages_refusal_and_logs_without_retry() {
    let root = TestRoot::new();
    let database = Arc::new(Database::open(&root.paths).unwrap());
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let upstream_port = listener.local_addr().unwrap().port();
    let behavior = Arc::new(Mutex::new("text".to_owned()));
    let payload_list = Arc::new(Mutex::new(Vec::<Value>::new()));
    let server_behavior = behavior.clone();
    let server_payload_list = payload_list.clone();
    let (shutdown, shutdown_receiver) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let app = axum::Router::new().route("/v1/responses", axum::routing::post(move |header_map: axum::http::HeaderMap, axum::Json(payload): axum::Json<Value>| {
            let behavior = server_behavior.lock().unwrap().clone();
            server_payload_list.lock().unwrap().push(payload.clone());
            async move {
                assert!(!header_map.contains_key("x-client-private"));
                assert!(!header_map.contains_key("x-agent-dock-token"));
                let part = if behavior == "refusal" { json!({"type":"refusal","refusal":"无法帮助"}) }
                    else { json!({"type":"output_text","text":"中文回答","annotations":[]}) };
                let mut response = json!({"id":"resp-http","object":"response","model":"actual-model","status":"completed","error":null,"output":[{"id":"msg-http","type":"message","role":"assistant","content":[part]}],"usage":{"input_tokens":10,"output_tokens":3,"total_tokens":13}});
                if matches!(behavior.as_str(), "length" | "filter") {
                    response["status"] = json!("incomplete");
                    response["incomplete_details"] = json!({"reason":if behavior == "length" {"max_output_tokens"} else {"content_filter"}});
                }
                if behavior == "failed" {
                    response["status"] = json!("failed");
                    response["error"] = json!({"message":"fixture-sensitive-response-error"});
                }
                if payload["stream"] != true { return axum::Json(response).into_response(); }
                let content_type = part["type"].as_str().unwrap();
                let field = if content_type == "refusal" {"refusal"} else {"text"};
                let mut empty_part = part.clone(); empty_part[field] = json!("");
                let terminal = format!("response.{}", response["status"].as_str().unwrap());
                let sequence = vec![
                    json!({"type":"response.created","response":{"id":"resp-http","object":"response","model":"actual-model","status":"in_progress"}}),
                    json!({"type":"response.output_item.added","output_index":0,"item":{"id":"msg-http","type":"message","role":"assistant","status":"in_progress","content":[]}}),
                    json!({"type":"response.content_part.added","item_id":"msg-http","output_index":0,"content_index":0,"part":empty_part}),
                    json!({"type":format!("response.{content_type}.delta"),"item_id":"msg-http","output_index":0,"content_index":0,"delta":part[field]}),
                    json!({"type":"response.content_part.done","item_id":"msg-http","output_index":0,"content_index":0,"part":part}),
                    json!({"type":"response.output_item.done","output_index":0,"item":response["output"][0]}),
                    json!({"type":terminal,"response":response}),
                ];
                let source: String = sequence.iter().map(event).collect();
                // 小块切分故意穿过中文 UTF-8 与 SSE 边界。
                let chunk_list: Vec<Result<Vec<u8>,std::io::Error>> = source.as_bytes().chunks(7).map(|chunk| Ok(chunk.to_vec())).collect();
                ([("content-type","text/event-stream")], axum::body::Body::from_stream(futures_util::stream::iter(chunk_list))).into_response()
            }
        }));
        axum::serve(listener, app)
            .with_graceful_shutdown(async {
                let _ = shutdown_receiver.await;
            })
            .await
            .unwrap();
    });
    let mut request = create_request("Chat转Responses隔离上游");
    request.patch.protocol = Protocol::OpenaiResponses;
    request.patch.auth_type = AuthType::None;
    request.patch.base_url = format!("http://127.0.0.1:{upstream_port}/v1");
    let provider = ProviderService::save(&database, &request).unwrap();
    database.transaction(|transaction| {
        // 仅隔离数据库授予夹具资格，不改变生产 Provider 或工具契约。
        transaction.execute("UPDATE providers SET route_eligibility='allowed',verification_state='verified' WHERE id=?1",[provider.provider_id.to_string()])?;
        transaction.execute("INSERT INTO tool_bindings(tool_id,mode,updated_at) VALUES('codex','routing',0)",[])?;
        transaction.execute("INSERT INTO routing_members(tool_id,provider_id,member_type) VALUES('codex',?1,'failover')",[provider.provider_id.to_string()])?;
        transaction.execute("INSERT INTO routing_configs(tool_id,first_byte_timeout_seconds,idle_timeout_seconds,request_timeout_seconds,updated_at) VALUES('codex',3,3,10,0)",[])?;
        transaction.execute("INSERT INTO route_credentials(tool_id,auth_mode,updated_at) VALUES('codex','loopback_untrusted',0)",[])?;
        Ok(())
    }).unwrap();
    provider_network::permit_fixture_loopback(&database);
    let runtime = RoutingRuntime::with_dependencies(
        database.clone(),
        Arc::new(MemoryCredentialStore(Mutex::new(HashMap::new()))),
    )
    .with_test_contracts(vec![
        contract::ToolContract::parse(include_str!(
            "../../contracts/fixtures/routing_loopback_test.toml"
        ))
        .unwrap(),
    ]);
    let probe = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = probe.local_addr().unwrap().port();
    drop(probe);
    runtime.start(port).await.unwrap();
    let url = format!("http://127.0.0.1:{port}/agent-dock/codex/v1/chat/completions");
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(std::time::Duration::from_secs(15))
        .build()
        .unwrap();
    let original: Value = serde_json::from_str(include_str!(
        "../../tests/fixtures/protocols/openai_responses/1/chat-conversion/input.json"
    ))
    .unwrap();
    let expected: Value = serde_json::from_str(include_str!(
        "../../tests/fixtures/protocols/openai_responses/1/chat-conversion/expected_projection.json"
    ))
    .unwrap();
    let mut invalid = original.clone();
    invalid["messages"][0]["name"] = json!("unsupported-name");
    let rejected = client.post(&url).json(&invalid).send().await.unwrap();
    assert!(!rejected.status().is_success());
    assert!(
        rejected
            .text()
            .await
            .unwrap()
            .contains("unsupported_version")
    );
    assert!(payload_list.lock().unwrap().is_empty());
    for (mode, finish) in [
        ("text", "stop"),
        ("refusal", "stop"),
        ("length", "length"),
        ("filter", "content_filter"),
    ] {
        *behavior.lock().unwrap() = mode.into();
        for stream in [false, true] {
            let mut payload = original.clone();
            payload["stream"] = json!(stream);
            let response = client
                .post(&url)
                .header("x-client-private", "must-not-forward")
                .json(&payload)
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), reqwest::StatusCode::OK);
            if stream {
                let output = response.text().await.unwrap();
                assert_eq!(output.matches("[DONE]").count(), 1);
                assert!(output.contains(&format!("\"finish_reason\":\"{finish}\"")));
                let text = if mode == "refusal" {
                    "无法帮助"
                } else {
                    "中文回答"
                };
                assert_eq!(output.matches(text).count(), 1);
                if mode == "refusal" {
                    assert!(output.contains("\"refusal\":\"无法帮助\""));
                }
            } else {
                let output: Value = response.json().await.unwrap();
                assert_eq!(output["model"], "actual-model");
                assert_eq!(output["choices"][0]["finish_reason"], finish);
                assert_eq!(
                    output["choices"][0]["message"][if mode == "refusal" {
                        "refusal"
                    } else {
                        "content"
                    }],
                    if mode == "refusal" {
                        "无法帮助"
                    } else {
                        "中文回答"
                    }
                );
            }
            let mut expected = expected.clone();
            expected["stream"] = json!(stream);
            assert_eq!(payload_list.lock().unwrap().last().unwrap(), &expected);
        }
    }
    *behavior.lock().unwrap() = "failed".into();
    let failed = client.post(&url).json(&original).send().await.unwrap();
    assert_eq!(failed.status(), reqwest::StatusCode::BAD_GATEWAY);
    let failed_body = failed.text().await.unwrap();
    assert!(failed_body.contains("upstream_rejected"));
    assert!(!failed_body.contains("fixture-sensitive-response-error"));
    assert_eq!(
        payload_list.lock().unwrap().len(),
        9,
        "失败响应不得自动重试"
    );
    runtime.stop(port).await.unwrap();
    {
        let connection = database.connection.lock().unwrap();
        let count: u64 = connection.query_row("SELECT COUNT(*) FROM request_logs WHERE provider_id=?1 AND is_success=1 AND requested_model='model-a' AND actual_model='actual-model' AND output_tokens=3 AND cache_read_tokens IS NULL AND status_code=200",[provider.provider_id.to_string()],|row| row.get(0)).unwrap();
        assert_eq!(count, 8, "普通与流式均记录实际模型和输出，缺失缓存保持未知");
        let failure_count: u64 = connection.query_row("SELECT COUNT(*) FROM request_logs WHERE provider_id=?1 AND error_code='upstream_rejected' AND is_success=0",[provider.provider_id.to_string()],|row| row.get(0)).unwrap();
        assert_eq!(failure_count, 1);
        let leaked_count: u64 = connection.query_row("SELECT COUNT(*) FROM request_logs WHERE error_code LIKE '%fixture-sensitive%' OR requested_model LIKE '%中文%' OR actual_model LIKE '%中文%'",[],|row| row.get(0)).unwrap();
        assert_eq!(leaked_count, 0);
    }
    let _ = shutdown.send(());
    tokio::time::timeout(std::time::Duration::from_secs(3), server)
        .await
        .unwrap()
        .unwrap();
}
