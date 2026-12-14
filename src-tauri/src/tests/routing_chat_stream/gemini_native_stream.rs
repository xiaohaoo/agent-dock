use super::*;

fn payload() -> Value {
    json!({"contents":[{"role":"user","parts":[{"text":"问题"}]}]})
}

async fn new_harness(protocol: Protocol) -> StreamHarness {
    let mut harness = StreamHarness::new_for_suffix(
        protocol,
        crate::router::protocols::gemini_native::STREAM_ROUTE_SUFFIX,
    )
    .await;
    harness.url = harness.url.replace("{model}", "model-a") + "?alt=sse";
    harness
}

pub(super) fn event_list(behavior: &str) -> Vec<String> {
    let mut first = json!({"responseId":"native-stream","modelVersion":"model-a-actual",
        "candidates":[{"index":0,"content":{"role":"model","parts":[
            {"text":"思考","thought":true,"thoughtSignature":"c2ln"},
            {"functionCall":{"id":"call-next","name":"read","args":{"path":"中文"}},"thoughtSignature":"c2lnMg=="},
            {"inlineData":{"mimeType":"image/png","data":"aW1hZ2U="}}
        ]}}],"nativeMetadata":{"kept":true},
        "usageMetadata":{"promptTokenCount":12,"cachedContentTokenCount":2,"candidatesTokenCount":1,"totalTokenCount":13}});
    let mut last = json!({"responseId":"native-stream","modelVersion":"model-a-actual",
        "candidates":[{"index":0,"finishReason":"STOP"}],
        "usageMetadata":{"promptTokenCount":12,"cachedContentTokenCount":2,"candidatesTokenCount":4,"totalTokenCount":16}});
    match behavior {
        "missing_usage" => {
            last.as_object_mut().unwrap().remove("usageMetadata");
        }
        "missing_cache" => {
            last["usageMetadata"]
                .as_object_mut()
                .unwrap()
                .remove("cachedContentTokenCount");
        }
        "bad_cache" => last["usageMetadata"]["cachedContentTokenCount"] = json!(13),
        "bad_identity" => last["responseId"] = json!("changed"),
        "bad_part" => first["candidates"][0]["content"]["parts"][0]["text"] = json!(123),
        "future_finish" => last["candidates"][0]["finishReason"] = json!("FUTURE"),
        "safety" => last["candidates"][0]["finishReason"] = json!("SAFETY"),
        "blocked" => {
            return vec![format!(
                "data: {}\n\n",
                json!({"promptFeedback":{"blockReason":"SAFETY"}})
            )];
        }
        _ => {}
    }
    let mut event_list = vec![format!("data: {first}\n\n")];
    if !matches!(
        behavior,
        "wait" | "heartbeat" | "missing_terminal" | "upstream_error"
    ) {
        event_list.push(format!("data: {last}\n\n"));
    }
    match behavior {
        "bad_tail" => event_list.push("data: {\"bad\":\n\n".into()),
        "truncated" => event_list.push("data: {".into()),
        "upstream_error" => event_list.push(format!(
            "data: {}\n\n",
            json!({"error":{"message":PRIVATE_ERROR}})
        )),
        "oversize" => event_list.push(format!(":{}\n\n", "x".repeat(1024 * 1024))),
        _ => {}
    }
    event_list
}

#[tokio::test]
async fn gemini_native_stream_http_preserves_original_frames_and_final_measurement() {
    let harness = new_harness(Protocol::GeminiNative).await;
    for behavior in [
        "success",
        "missing_usage",
        "missing_cache",
        "blocked",
        "safety",
    ] {
        *harness.behavior.lock().unwrap() = behavior.into();
        let response = harness.post(&payload()).send().await.unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::OK);
        assert_eq!(response.headers()["content-type"], "text/event-stream");
        assert_eq!(
            response.text().await.unwrap(),
            event_list(behavior).concat(),
            "{behavior}"
        );
        let (path, upstream) = harness.request_list.lock().unwrap().last().unwrap().clone();
        assert_eq!(path, "/v1beta/models/model-a:streamGenerateContent?alt=sse");
        assert_eq!(upstream, payload());
    }
    harness.runtime.stop(harness.port).await.unwrap();
    {
        let connection = harness.database.connection.lock().unwrap();
        let total:u64=connection.query_row("SELECT COUNT(*) FROM request_logs WHERE tool_id='codex' AND requested_model='model-a' AND attempt_number=1 AND is_final_attempt=1 AND cache_write_tokens IS NULL AND cost_nano_usd IS NULL",[],|row|row.get(0)).unwrap();
        let known:u64=connection.query_row("SELECT COUNT(*) FROM request_logs WHERE input_tokens=10 AND cache_read_tokens=2 AND output_tokens=4 AND actual_model='model-a-actual'",[],|row|row.get(0)).unwrap();
        let unknown: u64 = connection
            .query_row(
                "SELECT COUNT(*) FROM request_logs WHERE input_tokens IS NULL",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let rejected:u64=connection.query_row("SELECT COUNT(*) FROM request_logs WHERE is_success=0 AND error_code='upstream_rejected' AND status_code=200",[],|row|row.get(0)).unwrap();
        assert_eq!((total, known, unknown, rejected), (5, 2, 3, 2));
    }
    assert_eq!(harness.request_list.lock().unwrap().len(), 5);
    harness.close().await;
}

#[tokio::test]
async fn gemini_native_stream_http_bad_tail_never_publishes_success_and_never_retries() {
    let harness = new_harness(Protocol::GeminiNative).await;
    let case_list = [
        ("bad_cache", "parse_failed"),
        ("bad_identity", "parse_failed"),
        ("bad_part", "parse_failed"),
        ("future_finish", "unsupported_format"),
        ("bad_tail", "parse_failed"),
        ("truncated", "parse_failed"),
        ("missing_terminal", "parse_failed"),
        ("upstream_error", "upstream_rejected"),
        ("oversize", "body_too_large"),
    ];
    for (behavior, code) in case_list {
        *harness.behavior.lock().unwrap() = behavior.into();
        let response = harness.post(&payload()).send().await.unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::OK);
        let body = response.text().await.unwrap();
        assert!(body.contains(code), "{behavior}: {body}");
        assert!(
            !body.contains("finishReason")
                && !body.contains("[DONE]")
                && !body.contains(PRIVATE_ERROR),
            "{behavior}: {body}"
        );
    }
    harness.runtime.stop(harness.port).await.unwrap();
    {
        let connection = harness.database.connection.lock().unwrap();
        let total:u64=connection.query_row("SELECT COUNT(*) FROM request_logs WHERE attempt_number=1 AND is_final_attempt=1 AND is_success=0 AND input_tokens IS NULL AND output_tokens IS NULL",[],|row|row.get(0)).unwrap();
        let leaked:u64=connection.query_row("SELECT COUNT(*) FROM request_logs WHERE error_summary LIKE '%fixture-private%' OR error_code LIKE '%fixture-private%' OR pricing_snapshot_json LIKE '%fixture-private%'",[],|row|row.get(0)).unwrap();
        assert_eq!((total, leaked), (case_list.len() as u64, 0));
    }
    assert_eq!(harness.request_list.lock().unwrap().len(), case_list.len());
    harness.close().await;
}

#[tokio::test]
async fn gemini_native_stream_http_rejects_ambiguous_query_body_and_contract_before_upstream() {
    let harness = new_harness(Protocol::GeminiNative).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let base = harness.url.trim_end_matches("?alt=sse");
    for query in [
        "",
        "?alt=json",
        "?alt=sse&alt=sse",
        "?alt=sse&key=private",
        "?%61lt=sse",
    ] {
        let response = client
            .post(format!("{base}{query}"))
            .json(&payload())
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::BAD_REQUEST);
    }
    let mut request = payload();
    request["stream"] = json!(true);
    assert_eq!(
        harness.post(&request).send().await.unwrap().status(),
        reqwest::StatusCode::BAD_REQUEST
    );
    let response = client
        .post(base.replace("streamGenerateContent", "generateContent"))
        .json(&payload())
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::NOT_IMPLEMENTED);
    assert!(harness.request_list.lock().unwrap().is_empty());
    harness.close().await;
    let harness = new_harness(Protocol::AnthropicMessages).await;
    let response = harness.post(&payload()).send().await.unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::BAD_GATEWAY);
    assert!(harness.request_list.lock().unwrap().is_empty());
    harness.close().await;
}

#[tokio::test]
async fn gemini_native_stream_http_terminal_resets_idle_deadline_before_eof() {
    let harness = new_harness(Protocol::GeminiNative).await;
    *harness.behavior.lock().unwrap() = "slow_terminal_eof".into();
    let response = harness.post(&payload()).send().await.unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    assert_eq!(
        response.text().await.unwrap(),
        event_list("success").concat()
    );
    harness.runtime.stop(harness.port).await.unwrap();
    {
        let connection = harness.database.connection.lock().unwrap();
        let success:u64=connection.query_row("SELECT COUNT(*) FROM request_logs WHERE is_success=1 AND output_tokens=4 AND input_tokens=10 AND attempt_number=1 AND is_final_attempt=1",[],|row|row.get(0)).unwrap();
        assert_eq!(success, 1);
    }
    assert_eq!(harness.request_list.lock().unwrap().len(), 1);
    harness.close().await;
}

#[tokio::test]
async fn gemini_native_stream_http_heartbeat_cancel_stop_release_upstream_and_keep_unknown() {
    let harness = new_harness(Protocol::GeminiNative).await;
    *harness.behavior.lock().unwrap() = "heartbeat".into();
    let body = harness
        .post(&payload())
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(body.contains("upstream_result_unknown") && !body.contains("finishReason"));
    *harness.behavior.lock().unwrap() = "wait".into();
    let mut response = harness.post(&payload()).send().await.unwrap();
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
    let mut response = harness.post(&payload()).send().await.unwrap();
    let first = response.chunk().await.unwrap().unwrap();
    assert!(!String::from_utf8_lossy(&first).contains("finishReason"));
    harness.runtime.stop(harness.port).await.unwrap();
    let body = response.text().await.unwrap();
    assert!(body.contains("cancelled") && !body.contains("finishReason"));
    {
        let connection = harness.database.connection.lock().unwrap();
        let unknown:u64=connection.query_row("SELECT COUNT(*) FROM request_logs WHERE is_success IS NULL AND request_outcome IN ('unknown','cancelled') AND input_tokens IS NULL AND output_tokens IS NULL",[],|row|row.get(0)).unwrap();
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
