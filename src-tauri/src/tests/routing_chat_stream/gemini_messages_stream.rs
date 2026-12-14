use super::*;
use crate::router::protocols::gemini_bridge::messages_stream_tests::source_event_list;

async fn harness() -> StreamHarness {
    let mut harness = StreamHarness::new_for_suffix(
        Protocol::AnthropicMessages,
        crate::router::protocols::gemini_native::STREAM_ROUTE_SUFFIX,
    )
    .await;
    harness.url = harness.url.replace("{model}", "model-a") + "?alt=sse";
    harness
}

fn payload() -> Value {
    json!({"contents":[{"role":"user","parts":[{"text":"问题"}]}],"generationConfig":{"maxOutputTokens":64}})
}

pub(super) fn event_list(behavior: &str) -> Vec<String> {
    let mut source_list = source_event_list(
        matches!(behavior, "tools" | "bad_tool" | "slow_tools_eof"),
        behavior == "length",
        behavior != "missing_usage",
    );
    match behavior {
        "error" => {
            source_list.truncate(3);
            source_list.push(json!({"type":"error","error":{"message":PRIVATE_ERROR}}));
        }
        "truncated" => {
            source_list.pop();
        }
        "unknown_usage" => source_list[4]["usage"]["reasoning_tokens"] = json!(1),
        "bad_tool" => source_list[3]["delta"]["partial_json"] = json!("bad-json"),
        "signed" => {
            source_list[1]["content_block"] =
                json!({"type":"thinking","thinking":"","signature":""})
        }
        "unknown" => source_list[2]["unknown"] = json!(true),
        "missing_final_output" => source_list[4]["usage"] = Value::Null,
        "heartbeat" | "wait" => source_list.truncate(3),
        "oversized_event" => return vec![format!("data: {}\n\n", "x".repeat(1024 * 1024 + 1))],
        _ => {}
    }
    let mut frame_list: Vec<String> = source_list.iter().map(event).collect();
    if behavior == "after_done" {
        frame_list.push("data: {bad-private-tail\n\n".into());
    }
    // 按700ms批次发送合法事件，EOF另延迟700ms，验证事件续期与终态延后。
    if behavior == "slow_terminal_eof" {
        return vec![
            frame_list[..3].concat(),
            frame_list[3..5].concat(),
            frame_list[5..].concat(),
        ];
    }
    if behavior == "slow_tools_eof" {
        return vec![
            frame_list[..3].concat(),
            frame_list[3..5].concat(),
            frame_list[5..7].concat(),
            frame_list[7..].concat(),
        ];
    }
    frame_list
}

#[tokio::test]
async fn gemini_messages_stream_http_text_tools_length_and_unknown_usage_keep_native_logs() {
    let harness = harness().await;
    for behavior in [
        "success",
        "tools",
        "length",
        "missing_usage",
        "missing_final_output",
    ] {
        *harness.behavior.lock().unwrap() = behavior.into();
        let response = harness.post(&payload()).send().await.unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::OK);
        let body = response.text().await.unwrap();
        assert!(
            !body.contains("[DONE]") && !body.contains("\"error\""),
            "{behavior}: {body}"
        );
        let event_list = client_event_list(&body);
        let last = event_list.last().unwrap();
        assert_eq!(
            last["candidates"][0]["finishReason"],
            if behavior == "length" {
                "MAX_TOKENS"
            } else {
                "STOP"
            }
        );
        if behavior == "tools" {
            let part_list = last["candidates"][0]["content"]["parts"]
                .as_array()
                .unwrap();
            assert_eq!(part_list.len(), 2);
            for (index, path) in ["一", "二"].iter().enumerate() {
                assert_eq!(
                    part_list[index]["functionCall"],
                    json!({"id":format!("call-{index}"),"name":"read","args":{"path":path}})
                );
            }
        } else {
            assert_eq!(
                event_list[0]["candidates"][0]["content"]["parts"][0]["text"],
                "中文回答"
            );
        }
        if !matches!(behavior, "missing_usage" | "missing_final_output") {
            assert_eq!(last["usageMetadata"]["promptTokenCount"], 15);
            assert_eq!(last["usageMetadata"]["candidatesTokenCount"], 4);
        } else {
            assert!(
                last.get("usageMetadata")
                    .is_none_or(|usage| usage.get("candidatesTokenCount").is_none())
            );
        }
        let mut observer = crate::router::protocols::gemini_native::GeminiObserver::default();
        observer.feed(body.as_bytes()).unwrap();
        observer.finish().unwrap();
        let (path, request) = harness.request_list.lock().unwrap().last().unwrap().clone();
        assert_eq!(path, "/v1/messages");
        assert_eq!(request["stream"], true);
        assert_eq!(request["max_tokens"], 64);
        assert!(request.get("store").is_none());
        assert!(request.get("stream_options").is_none() && request.get("contents").is_none());
    }
    harness.runtime.stop(harness.port).await.unwrap();
    {
        let connection = harness.database.connection.lock().unwrap();
        let known:u64=connection.query_row("SELECT COUNT(*) FROM request_logs WHERE is_success=1 AND requested_model='model-a' AND actual_model='model-a' AND input_tokens=10 AND output_tokens=4 AND cache_read_tokens=2 AND cache_write_tokens=3 AND attempt_number=1 AND is_final_attempt=1",[],|row|row.get(0)).unwrap();
        let unknown:u64=connection.query_row("SELECT COUNT(*) FROM request_logs WHERE is_success=1 AND output_tokens IS NULL AND cost_nano_usd IS NULL",[],|row|row.get(0)).unwrap();
        assert_eq!((known, unknown), (3, 2));
    }
    assert_eq!(harness.request_list.lock().unwrap().len(), 5);
    harness.close().await;
}

#[tokio::test]
async fn gemini_messages_stream_http_bad_lifecycle_tail_semantics_and_budget_never_finish_or_retry()
{
    let harness = harness().await;
    for (index, (behavior, code)) in [
        ("error", "upstream_rejected"),
        ("after_done", "parse_failed"),
        ("truncated", "parse_failed"),
        ("unknown_usage", "unsupported_format"),
        ("bad_tool", "parse_failed"),
        ("unknown", "unsupported_format"),
        ("signed", "unsupported_format"),
        ("oversized_event", "body_too_large"),
    ]
    .into_iter()
    .enumerate()
    {
        *harness.behavior.lock().unwrap() = behavior.into();
        let body = harness
            .post(&payload())
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert!(body.contains(code), "{behavior}: {body}");
        assert!(
            !body.contains("finishReason")
                && !body.contains("[DONE]")
                && !body.contains(PRIVATE_ERROR)
        );
        assert_eq!(harness.request_list.lock().unwrap().len(), index + 1);
    }
    harness.runtime.stop(harness.port).await.unwrap();
    {
        let connection = harness.database.connection.lock().unwrap();
        let count:u64=connection.query_row("SELECT COUNT(*) FROM request_logs WHERE is_success=0 AND attempt_number=1 AND is_final_attempt=1 AND input_tokens IS NULL AND output_tokens IS NULL AND cost_nano_usd IS NULL",[],|row|row.get(0)).unwrap();
        assert_eq!(count, 8);
    }
    harness.close().await;
}

#[tokio::test]
async fn gemini_messages_stream_http_unsupported_input_never_reaches_upstream() {
    let harness = harness().await;
    for (key, status) in [
        ("topK", reqwest::StatusCode::BAD_GATEWAY),
        ("responseLogprobs", reqwest::StatusCode::BAD_REQUEST),
    ] {
        let mut request = payload();
        request["generationConfig"][key] = json!(1);
        let response = harness.post(&request).send().await.unwrap();
        assert_eq!(response.status(), status);
        assert_eq!(
            response.json::<Value>().await.unwrap()["error"]["code"],
            "unsupported_format"
        );
        assert!(harness.request_list.lock().unwrap().is_empty());
    }
    harness.close().await;
}

#[tokio::test]
async fn gemini_messages_stream_http_incremental_text_idle_cancel_shutdown_keep_usage_unknown() {
    let harness = harness().await;
    *harness.behavior.lock().unwrap() = "heartbeat".into();
    let mut response = harness.post(&payload()).send().await.unwrap();
    let first = tokio::time::timeout(std::time::Duration::from_millis(700), response.chunk())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(String::from_utf8_lossy(&first).contains("中文回答"));
    let rest = response.text().await.unwrap();
    assert!(rest.contains("upstream_result_unknown") && !rest.contains("finishReason"));
    *harness.behavior.lock().unwrap() = "wait".into();
    let mut response = harness.post(&payload()).send().await.unwrap();
    response.chunk().await.unwrap().unwrap();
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
    response.chunk().await.unwrap().unwrap();
    harness.runtime.stop(harness.port).await.unwrap();
    let body = response.text().await.unwrap();
    assert!(body.contains("cancelled") && !body.contains("finishReason"));
    {
        let connection = harness.database.connection.lock().unwrap();
        let unknown:u64=connection.query_row("SELECT COUNT(*) FROM request_logs WHERE is_success IS NULL AND request_outcome IN ('unknown','cancelled') AND input_tokens IS NULL AND output_tokens IS NULL AND cost_nano_usd IS NULL",[],|row|row.get(0)).unwrap();
        assert_eq!(unknown, 3);
    }
    assert_eq!(harness.request_list.lock().unwrap().len(), 3);
    harness.close().await;
}

#[tokio::test]
async fn gemini_messages_stream_http_terminal_and_parallel_arguments_refresh_idle_but_wait_for_eof()
{
    let harness = harness().await;
    for behavior in ["slow_terminal_eof", "slow_tools_eof"] {
        *harness.behavior.lock().unwrap() = behavior.into();
        let started_at = std::time::Instant::now();
        let mut response = harness.post(&payload()).send().await.unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::OK);
        let first = response.chunk().await.unwrap().unwrap();
        let mut body = String::from_utf8(first.to_vec()).unwrap();
        if behavior == "slow_terminal_eof" {
            assert!(started_at.elapsed() < std::time::Duration::from_millis(700));
            assert!(!body.contains("finishReason"));
            assert!(
                tokio::time::timeout(std::time::Duration::from_millis(250), response.chunk())
                    .await
                    .is_err()
            );
        }
        body.push_str(&response.text().await.unwrap());
        assert!(started_at.elapsed() >= std::time::Duration::from_millis(2100));
        assert!(
            body.contains("\"finishReason\":\"STOP\"") && !body.contains("\"error\""),
            "{behavior}: {body}"
        );
        let frame_list = client_event_list(&body);
        if behavior == "slow_tools_eof" {
            assert_eq!(frame_list.len(), 1);
            assert_eq!(
                frame_list[0]["candidates"][0]["content"]["parts"]
                    .as_array()
                    .unwrap()
                    .len(),
                2
            );
        }
    }
    harness.runtime.stop(harness.port).await.unwrap();
    {
        let connection = harness.database.connection.lock().unwrap();
        let success:u64=connection.query_row("SELECT COUNT(*) FROM request_logs WHERE is_success=1 AND output_tokens=4 AND attempt_number=1 AND is_final_attempt=1",[],|row|row.get(0)).unwrap();
        assert_eq!(success, 2);
    }
    assert_eq!(harness.request_list.lock().unwrap().len(), 2);
    harness.close().await;
}
