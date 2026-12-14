use super::*;

fn payload() -> Value {
    json!({"model":"models/model-a","systemInstruction":{"parts":[{"text":"系统提示"}]},
        "contents":[{"role":"user","parts":[{"text":"问题"},{"inlineData":{"mimeType":"image/png","data":"aW1hZ2U="}}]},
        {"role":"model","parts":[{"functionCall":{"id":"call-1","name":"read","args":{"path":"文件"}},"thoughtSignature":"c2ln"}]},
        {"role":"user","parts":[{"functionResponse":{"id":"call-1","name":"read","response":{"output":"正文"}}}]}],
        "tools":[{"functionDeclarations":[{"name":"read","parameters":{"type":"OBJECT"}}]}],
        "generationConfig":{"maxOutputTokens":64,"temperature":0,"topP":1,"thinkingConfig":{"includeThoughts":true}}})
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

pub(super) fn json_body(behavior: &str) -> Vec<u8> {
    let mut value = json!({"responseId":"native-response","modelVersion":"model-a-actual",
        "nativeMetadata":{"kept":true},"candidates":[{"index":0,"content":{"role":"model","parts":[
            {"text":"思考","thought":true,"thoughtSignature":"c2ln"},
            {"functionCall":{"id":"call-next","name":"read","args":{"path":"中文"}},"thoughtSignature":"c2lnMg=="},
            {"text":"调用后文本"},{"inlineData":{"mimeType":"image/png","data":"aW1hZ2U="}}
        ]},"finishReason":"STOP","groundingMetadata":{"fixture":true}}],
        "usageMetadata":{"promptTokenCount":12,"cachedContentTokenCount":2,"candidatesTokenCount":4,"totalTokenCount":16}});
    match behavior {
        "missing_usage" => {
            value.as_object_mut().unwrap().remove("usageMetadata");
        }
        "missing_cache" => {
            value["usageMetadata"]
                .as_object_mut()
                .unwrap()
                .remove("cachedContentTokenCount");
        }
        "thinking" => {
            value["usageMetadata"]["thoughtsTokenCount"] = json!(3);
            value["usageMetadata"]["toolUsePromptTokenCount"] = json!(1);
            value["usageMetadata"]["totalTokenCount"] = json!(20);
        }
        "blocked" => {
            value.as_object_mut().unwrap().remove("candidates");
            value["promptFeedback"] = json!({"blockReason":"SAFETY","safetyRatings":[]});
        }
        "safety" => value["candidates"][0]["finishReason"] = json!("SAFETY"),
        "bad_finish" => {
            value["candidates"][0]
                .as_object_mut()
                .unwrap()
                .remove("finishReason");
        }
        "future_finish" => value["candidates"][0]["finishReason"] = json!("FUTURE"),
        "bad_cache" => value["usageMetadata"]["cachedContentTokenCount"] = json!(13),
        "bad_usage" => value["usageMetadata"]["totalTokenCount"] = json!(15),
        "bad_part" => value["candidates"][0]["content"]["parts"][0]["text"] = json!(123),
        "huge_json" => {
            value["candidates"][0]["content"]["parts"][0]["text"] =
                json!("x".repeat(11 * 1024 * 1024))
        }
        "truncated_json" => return b"{\"candidates\":[".to_vec(),
        "json_error" => {
            return serde_json::to_vec(&json!({"error":{"message":PRIVATE_ERROR}})).unwrap();
        }
        _ => {}
    }
    // 使用非紧凑格式验证 Runtime 发布的确实是上游原字节。
    serde_json::to_vec_pretty(&value).unwrap()
}

#[tokio::test]
async fn gemini_native_http_preserves_original_semantics_and_unknown_usage_with_correct_attribution()
 {
    let harness = new_harness(Protocol::GeminiNative).await;
    for behavior in [
        "success",
        "missing_usage",
        "missing_cache",
        "thinking",
        "blocked",
        "safety",
    ] {
        *harness.behavior.lock().unwrap() = behavior.into();
        let response = harness.post(&payload()).send().await.unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::OK, "{behavior}");
        assert_eq!(response.headers()["content-type"], "application/json");
        assert_eq!(
            response.bytes().await.unwrap().as_ref(),
            json_body(behavior),
            "{behavior}"
        );
        let (path, upstream) = harness.request_list.lock().unwrap().last().unwrap().clone();
        assert_eq!(path, "/v1beta/models/model-a:generateContent");
        let mut expected = payload();
        expected.as_object_mut().unwrap().remove("model");
        assert_eq!(upstream, expected);
    }
    harness.runtime.stop(harness.port).await.unwrap();
    {
        let connection = harness.database.connection.lock().unwrap();
        let total:u64=connection.query_row("SELECT COUNT(*) FROM request_logs WHERE requested_model='model-a' AND actual_model='model-a-actual' AND tool_id='codex' AND attempt_number=1 AND is_final_attempt=1 AND cache_write_tokens IS NULL AND cost_nano_usd IS NULL",[],|row|row.get(0)).unwrap();
        let known:u64=connection.query_row("SELECT COUNT(*) FROM request_logs WHERE input_tokens=10 AND cache_read_tokens=2 AND output_tokens=4",[],|row|row.get(0)).unwrap();
        let unknown: u64 = connection
            .query_row(
                "SELECT COUNT(*) FROM request_logs WHERE input_tokens IS NULL",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let rejected:u64=connection.query_row("SELECT COUNT(*) FROM request_logs WHERE is_success=0 AND error_code='upstream_rejected' AND status_code=200",[],|row|row.get(0)).unwrap();
        assert_eq!((total, known, unknown, rejected), (6, 4, 2, 2));
    }
    assert_eq!(harness.request_list.lock().unwrap().len(), 6);
    harness.close().await;
}

#[tokio::test]
async fn gemini_native_http_rejects_bad_upstream_before_publication_without_retry_or_secret_leaks()
{
    let harness = new_harness(Protocol::GeminiNative).await;
    let case_list = [
        ("bad_finish", "parse_failed"),
        ("future_finish", "unsupported_format"),
        ("bad_cache", "parse_failed"),
        ("bad_usage", "parse_failed"),
        ("bad_part", "parse_failed"),
        ("truncated_json", "parse_failed"),
        ("json_error", "upstream_rejected"),
        ("huge_json", "body_too_large"),
        ("wrong_mime", "unsupported_format"),
        ("transport_error", "upstream_result_unknown"),
    ];
    for (behavior, code) in case_list {
        *harness.behavior.lock().unwrap() = behavior.into();
        let response = harness.post(&payload()).send().await.unwrap();
        assert_eq!(
            response.status(),
            if behavior == "transport_error" {
                reqwest::StatusCode::GATEWAY_TIMEOUT
            } else {
                reqwest::StatusCode::BAD_GATEWAY
            },
            "{behavior}"
        );
        let body = response.text().await.unwrap();
        assert!(!body.contains(PRIVATE_ERROR));
        let value: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(value["error"]["code"], code, "{behavior}: {body}");
        assert!(value["error"]["request_id"].is_string());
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
        let leaked:u64=connection.query_row("SELECT COUNT(*) FROM request_logs WHERE error_summary LIKE '%fixture-private%' OR error_code LIKE '%fixture-private%' OR pricing_snapshot_json LIKE '%fixture-private%'",[],|row|row.get(0)).unwrap();
        let success: u64 = connection
            .query_row(
                "SELECT COUNT(*) FROM request_logs WHERE is_success=1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!((total, leaked, success), (case_list.len() as u64, 0, 0));
    }
    assert_eq!(harness.request_list.lock().unwrap().len(), case_list.len());
    harness.close().await;
}

#[tokio::test]
async fn gemini_native_http_blocks_undefined_input_query_cross_protocol_and_unqualified_contracts()
{
    let harness = new_harness(Protocol::GeminiNative).await;
    for (key, value) in [
        ("model", json!("models/other")),
        ("contents", json!([])),
        ("stream", json!(true)),
        ("cachedContent", json!(PRIVATE_ERROR)),
        ("future", json!(PRIVATE_ERROR)),
    ] {
        let mut request = payload();
        request[key] = value;
        let response = harness.post(&request).send().await.unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::BAD_REQUEST);
        assert!(!response.text().await.unwrap().contains(PRIVATE_ERROR));
    }
    let response = harness
        .post(&payload())
        .query(&[("key", PRIVATE_ERROR)])
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::BAD_REQUEST);
    for url in [
        harness
            .url
            .replace("generateContent", "unregisteredContent"),
        harness.url.replace("model-a", "bad%2Fmodel"),
    ] {
        let response = reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .post(url)
            .json(&payload())
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::NOT_FOUND);
    }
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
    let response = harness.post(&payload()).send().await.unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::UNAUTHORIZED);
    harness.runtime.stop(harness.port).await.unwrap();
    let production = RoutingRuntime::with_dependencies(
        harness.database.clone(),
        Arc::new(MemoryCredentialStore(Mutex::new(HashMap::new()))),
    );
    production.start(harness.port).await.unwrap();
    for tool in ["codex", "gemini_cli"] {
        let response = reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .post(harness.url.replace("/codex/", &format!("/{tool}/")))
            .json(&payload())
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::NOT_IMPLEMENTED);
        assert_eq!(
            response.json::<Value>().await.unwrap()["error"]["code"],
            "unsupported_version"
        );
    }
    production.stop(harness.port).await.unwrap();
    assert!(harness.request_list.lock().unwrap().is_empty());
    harness.close().await;
    let harness = new_harness(Protocol::OpenaiChat).await;
    let response = harness.post(&payload()).send().await.unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::BAD_GATEWAY);
    assert_eq!(
        response.json::<Value>().await.unwrap()["error"]["code"],
        "unsupported_format"
    );
    assert!(harness.request_list.lock().unwrap().is_empty());
    harness.close().await;
}

#[tokio::test]
async fn gemini_native_http_timeout_cancellation_and_stop_release_upstream_without_retry() {
    let harness = new_harness(Protocol::GeminiNative).await;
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
