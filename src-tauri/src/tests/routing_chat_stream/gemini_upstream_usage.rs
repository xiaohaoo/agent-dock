use super::*;
use crate::router::protocols::gemini_native::{GeminiObserver, chat_usage};

pub(super) fn json_body(behavior: &str) -> Vec<u8> {
    let mut response = json!({"responseId":"gemini-usage","modelVersion":"model-a-actual",
        "candidates":[{"index":0,"content":{"role":"model","parts":[{"text":"中文回答"}]},"finishReason":"STOP"}],
        "usageMetadata":{"promptTokenCount":12,"cachedContentTokenCount":2,"candidatesTokenCount":4,"thoughtsTokenCount":3,"toolUsePromptTokenCount":0,"totalTokenCount":19}});
    match behavior {
        "gemini_usage_zero" => {
            response["usageMetadata"] = json!({"promptTokenCount":0,"cachedContentTokenCount":0,"candidatesTokenCount":0,"thoughtsTokenCount":0,"toolUsePromptTokenCount":0,"totalTokenCount":0})
        }
        "gemini_usage_missing_cache" => {
            response["usageMetadata"]
                .as_object_mut()
                .unwrap()
                .remove("cachedContentTokenCount");
        }
        "gemini_usage_missing_thoughts" => {
            response["usageMetadata"]
                .as_object_mut()
                .unwrap()
                .remove("thoughtsTokenCount");
        }
        "gemini_usage_missing_output" => {
            response["usageMetadata"]
                .as_object_mut()
                .unwrap()
                .remove("candidatesTokenCount");
        }
        "gemini_usage_missing_tool" => {
            response["usageMetadata"]
                .as_object_mut()
                .unwrap()
                .remove("toolUsePromptTokenCount");
        }
        "gemini_usage_missing_total" => {
            response["usageMetadata"]
                .as_object_mut()
                .unwrap()
                .remove("totalTokenCount");
        }
        "gemini_usage_tool" => {
            response["usageMetadata"]["toolUsePromptTokenCount"] = json!(1);
            response["usageMetadata"]["totalTokenCount"] = json!(20);
        }
        "gemini_usage_none" => {
            response.as_object_mut().unwrap().remove("usageMetadata");
        }
        "gemini_usage_negative" => response["usageMetadata"]["promptTokenCount"] = json!(-1),
        "gemini_usage_overflow" => {
            response["usageMetadata"]["candidatesTokenCount"] = json!(u64::MAX)
        }
        "gemini_usage_bad_cache" => {
            response["usageMetadata"]["cachedContentTokenCount"] = json!(13)
        }
        "gemini_usage_bad_total" => response["usageMetadata"]["totalTokenCount"] = json!(18),
        "gemini_usage_bad_identity" => response["modelVersion"] = json!("invalid\nmodel"),
        "gemini_usage_length" => response["candidates"][0]["finishReason"] = json!("MAX_TOKENS"),
        "gemini_usage_safety" => response["candidates"][0]["finishReason"] = json!("SAFETY"),
        "gemini_usage_blocked" => {
            response.as_object_mut().unwrap().remove("candidates");
            response["promptFeedback"] = json!({"blockReason":"SAFETY"});
        }
        _ => {}
    }
    serde_json::to_vec(&response).unwrap()
}

pub(super) fn event_list(behavior: &str) -> Vec<String> {
    let mut first: Value = serde_json::from_slice(&json_body("gemini_usage_success")).unwrap();
    first["candidates"][0]
        .as_object_mut()
        .unwrap()
        .remove("finishReason");
    first["usageMetadata"] = json!({"promptTokenCount":8,"cachedContentTokenCount":1,"candidatesTokenCount":1,"thoughtsTokenCount":0,"toolUsePromptTokenCount":0,"totalTokenCount":9});
    let mut last: Value = serde_json::from_slice(&json_body(behavior)).unwrap();
    if let Some(candidate) = last
        .get_mut("candidates")
        .and_then(Value::as_array_mut)
        .and_then(|list| list.first_mut())
    {
        candidate["content"]["parts"] = json!([]);
    }
    if behavior == "gemini_usage_changed_identity" {
        last["responseId"] = json!("changed");
    }
    let mut frames = vec![event(&first), event(&last)];
    if matches!(behavior, "gemini_usage_heartbeat" | "gemini_usage_wait") {
        frames.truncate(1);
    }
    if behavior == "gemini_usage_bad_tail" {
        frames.push(format!("data: {{\"error\":\"{PRIVATE_ERROR}\"}}\n\n"));
    }
    frames
}

fn payload(suffix: &str, is_stream: bool) -> Value {
    if suffix == "/v1/responses" {
        json!({"model":"model-a","input":"你好","store":false,"max_output_tokens":64,"stream":is_stream})
    } else {
        json!({"model":"model-a","messages":[{"role":"user","content":"你好"}],"max_tokens":64,"stream":is_stream,"stream_options":if is_stream {json!({"include_usage":true})}else{Value::Null}})
    }
}

fn client_usage(suffix: &str, is_stream: bool, body: &str, is_length: bool) -> Value {
    if !is_stream {
        return serde_json::from_str::<Value>(body).unwrap()["usage"].clone();
    }
    let frames = client_event_list(body);
    if suffix == "/v1/responses" {
        assert_eq!(
            frames.last().unwrap()["type"],
            if is_length {
                "response.incomplete"
            } else {
                "response.completed"
            },
            "{body}"
        );
        frames.last().unwrap()["response"]["usage"].clone()
    } else {
        assert_eq!(body.matches("[DONE]").count(), 1, "{body}");
        frames
            .iter()
            .find_map(|frame| frame.get("usage").filter(|usage| !usage.is_null()))
            .cloned()
            .unwrap_or(Value::Null)
    }
}

fn usage_key(suffix: &str, chat: &'static str, responses: &'static str) -> &'static str {
    if suffix == "/v1/responses" {
        responses
    } else {
        chat
    }
}

#[test]
fn gemini_upstream_usage_projection_keeps_unknown_categories_and_native_terminal_until_eof() {
    assert_eq!(chat_usage(None), Ok(None));
    assert_eq!(chat_usage(Some(&json!({}))), Ok(None));
    assert_eq!(chat_usage(Some(&Value::Null)), Err("parse_failed"));
    let response: Value = serde_json::from_slice(&json_body("gemini_usage_success")).unwrap();
    let usage = chat_usage(response.get("usageMetadata")).unwrap().unwrap();
    assert_eq!(usage["completion_tokens"], 7);
    assert_eq!(usage["completion_tokens_details"]["reasoning_tokens"], 3);
    assert_eq!(usage["total_tokens"], 19);
    assert_eq!(
        chat_usage(Some(
            &json!({"candidatesTokenCount":i64::MAX,"thoughtsTokenCount":1})
        )),
        Err("parse_failed")
    );
    let frames = event_list("gemini_usage_success");
    let mut observer = GeminiObserver::default();
    for byte in frames.concat().as_bytes() {
        observer.feed_for_conversion(&[*byte]).unwrap();
    }
    assert_eq!(observer.measurement().usage, Default::default());
    assert!(observer.has_pending_terminal());
    observer.finish().unwrap();
    assert_eq!(observer.measurement().usage.input_tokens, Some(10));
    assert_eq!(observer.measurement().usage.output_tokens, Some(4));
    assert!(observer.measurement().unsupported_pricing);
    let mut native = GeminiObserver::default();
    let output = native.feed(frames.concat().as_bytes()).unwrap();
    assert_eq!(output.len(), 1);
    assert_eq!(native.finish().unwrap().len(), 1);
}

#[tokio::test]
async fn gemini_upstream_usage_http_json_sse_preserve_cache_thoughts_actual_model_and_unknown_cost()
{
    for suffix in ["/v1/chat/completions", "/v1/responses"] {
        let harness = StreamHarness::new_for_suffix(Protocol::GeminiNative, suffix).await;
        for behavior in [
            "gemini_usage_success",
            "gemini_usage_zero",
            "gemini_usage_length",
        ] {
            *harness.behavior.lock().unwrap() = behavior.into();
            for is_stream in [false, true] {
                let response = harness
                    .post(&payload(suffix, is_stream))
                    .send()
                    .await
                    .unwrap();
                assert_eq!(
                    response.status(),
                    reqwest::StatusCode::OK,
                    "{behavior}/{suffix}/{is_stream}"
                );
                let body = response.text().await.unwrap();
                if suffix == "/v1/chat/completions" {
                    assert_eq!(body.matches("中文回答").count(), 1);
                } else if is_stream {
                    let text_delta_list: Vec<_> = client_event_list(&body)
                        .into_iter()
                        .filter(|frame| frame["type"] == "response.output_text.delta")
                        .collect();
                    assert_eq!(text_delta_list.len(), 1);
                    assert_eq!(text_delta_list[0]["delta"], "中文回答");
                } else {
                    assert!(body.contains("中文回答"));
                }
                assert!(body.contains("model-a-actual"));
                let usage = client_usage(suffix, is_stream, &body, behavior.ends_with("length"));
                let zero = behavior.ends_with("zero");
                assert_eq!(
                    usage[usage_key(suffix, "prompt_tokens", "input_tokens")],
                    if zero { 0 } else { 12 }
                );
                assert_eq!(
                    usage[usage_key(suffix, "completion_tokens", "output_tokens")],
                    if zero { 0 } else { 7 }
                );
                assert_eq!(usage["total_tokens"], if zero { 0 } else { 19 });
                assert_eq!(
                    usage[usage_key(suffix, "prompt_tokens_details", "input_tokens_details")]["cached_tokens"],
                    if zero { 0 } else { 2 }
                );
                assert_eq!(
                    usage[usage_key(suffix, "completion_tokens_details", "output_tokens_details")]
                        ["reasoning_tokens"],
                    if zero { 0 } else { 3 }
                );
                if behavior.ends_with("length") {
                    assert!(body.contains(if suffix == "/v1/responses" {
                        "max_output_tokens"
                    } else {
                        "\"length\""
                    }));
                }
            }
        }
        harness.runtime.stop(harness.port).await.unwrap();
        {
            let connection = harness.database.connection.lock().unwrap();
            let known:u64=connection.query_row("SELECT COUNT(*) FROM request_logs WHERE is_success=1 AND requested_model='model-a' AND actual_model='model-a-actual' AND input_tokens=10 AND cache_read_tokens=2 AND cache_write_tokens IS NULL AND output_tokens=4 AND cost_nano_usd IS NULL AND attempt_number=1 AND is_final_attempt=1",[],|row|row.get(0)).unwrap();
            assert_eq!(known, 4, "内部沿原生候选数，不从客户端7反算");
            let zero:u64=connection.query_row("SELECT COUNT(*) FROM request_logs WHERE is_success=1 AND input_tokens=0 AND cache_read_tokens=0 AND output_tokens=0 AND cache_write_tokens IS NULL AND cost_nano_usd IS NULL",[],|row|row.get(0)).unwrap();
            assert_eq!(zero, 2, "缓存创建未知，显式零也不能伪造完整计价资格");
        }
        assert_eq!(harness.request_list.lock().unwrap().len(), 6);
        harness.close().await;
    }
}

#[tokio::test]
async fn gemini_upstream_usage_http_missing_final_categories_never_inherit_intermediate_snapshots()
{
    for suffix in ["/v1/chat/completions", "/v1/responses"] {
        let harness = StreamHarness::new_for_suffix(Protocol::GeminiNative, suffix).await;
        for behavior in [
            "gemini_usage_missing_cache",
            "gemini_usage_missing_thoughts",
            "gemini_usage_missing_output",
            "gemini_usage_missing_tool",
            "gemini_usage_missing_total",
            "gemini_usage_none",
            "gemini_usage_tool",
        ] {
            *harness.behavior.lock().unwrap() = behavior.into();
            for is_stream in [false, true] {
                let response = harness
                    .post(&payload(suffix, is_stream))
                    .send()
                    .await
                    .unwrap();
                assert_eq!(
                    response.status(),
                    reqwest::StatusCode::OK,
                    "{behavior}/{suffix}/{is_stream}"
                );
                let usage = client_usage(suffix, is_stream, &response.text().await.unwrap(), false);
                if matches!(
                    behavior,
                    "gemini_usage_missing_thoughts" | "gemini_usage_missing_output"
                ) {
                    assert!(
                        usage[usage_key(suffix, "completion_tokens", "output_tokens")].is_null()
                    );
                }
                if matches!(
                    behavior,
                    "gemini_usage_missing_tool"
                        | "gemini_usage_missing_total"
                        | "gemini_usage_tool"
                ) {
                    assert!(usage["total_tokens"].is_null());
                }
                if behavior == "gemini_usage_missing_cache" {
                    assert!(usage[usage_key(suffix,"prompt_tokens_details","input_tokens_details")]["cached_tokens"].is_null());
                }
                if behavior == "gemini_usage_none" {
                    assert!(usage.is_null());
                }
            }
        }
        harness.runtime.stop(harness.port).await.unwrap();
        {
            let connection = harness.database.connection.lock().unwrap();
            let unknown:u64=connection.query_row("SELECT COUNT(*) FROM request_logs WHERE is_success=1 AND cost_nano_usd IS NULL AND attempt_number=1 AND is_final_attempt=1",[],|row|row.get(0)).unwrap();
            assert_eq!(unknown, 14);
            let missing:u64=connection.query_row("SELECT COUNT(*) FROM request_logs WHERE is_success=1 AND input_tokens IS NULL AND cache_read_tokens IS NULL",[],|row|row.get(0)).unwrap();
            assert_eq!(missing, 4);
            let missing_output:u64=connection.query_row("SELECT COUNT(*) FROM request_logs WHERE is_success=1 AND output_tokens IS NULL",[],|row|row.get(0)).unwrap();
            assert_eq!(missing_output, 4);
            let inherited:u64=connection.query_row("SELECT COUNT(*) FROM request_logs WHERE input_tokens=7 OR output_tokens=1 OR cache_read_tokens=1",[],|row|row.get(0)).unwrap();
            assert_eq!(inherited, 0);
        }
        assert_eq!(harness.request_list.lock().unwrap().len(), 14);
        harness.close().await;
    }
}

#[tokio::test]
async fn gemini_upstream_usage_http_invalid_counts_identity_bad_tail_and_safety_never_retry_or_complete()
 {
    for suffix in ["/v1/chat/completions", "/v1/responses"] {
        let harness = StreamHarness::new_for_suffix(Protocol::GeminiNative, suffix).await;
        for behavior in [
            "gemini_usage_negative",
            "gemini_usage_overflow",
            "gemini_usage_bad_cache",
            "gemini_usage_bad_total",
            "gemini_usage_bad_identity",
            "gemini_usage_changed_identity",
            "gemini_usage_bad_tail",
            "gemini_usage_safety",
            "gemini_usage_blocked",
        ] {
            *harness.behavior.lock().unwrap() = behavior.into();
            for is_stream in [false, true] {
                if !is_stream
                    && matches!(
                        behavior,
                        "gemini_usage_changed_identity" | "gemini_usage_bad_tail"
                    )
                {
                    continue;
                }
                let response = harness
                    .post(&payload(suffix, is_stream))
                    .send()
                    .await
                    .unwrap();
                assert_eq!(
                    response.status(),
                    if is_stream {
                        reqwest::StatusCode::OK
                    } else {
                        reqwest::StatusCode::BAD_GATEWAY
                    }
                );
                let body = response.text().await.unwrap();
                assert!(
                    !body.contains("[DONE]")
                        && !body.contains("response.completed")
                        && !body.contains(PRIVATE_ERROR),
                    "{behavior}: {body}"
                );
                assert!(
                    body.contains(
                        if matches!(behavior, "gemini_usage_safety" | "gemini_usage_blocked") {
                            "upstream_rejected"
                        } else {
                            "parse_failed"
                        }
                    ),
                    "{behavior}: {body}"
                );
            }
        }
        harness.runtime.stop(harness.port).await.unwrap();
        {
            let connection = harness.database.connection.lock().unwrap();
            let failed:u64=connection.query_row("SELECT COUNT(*) FROM request_logs WHERE is_success=0 AND cost_nano_usd IS NULL AND attempt_number=1 AND is_final_attempt=1",[],|row|row.get(0)).unwrap();
            assert_eq!(failed, 16);
        }
        assert_eq!(harness.request_list.lock().unwrap().len(), 16);
        harness.close().await;
    }
}

#[tokio::test]
async fn gemini_upstream_usage_http_idle_cancel_and_terminal_without_eof_keep_all_usage_unknown() {
    for suffix in ["/v1/chat/completions", "/v1/responses"] {
        let harness = StreamHarness::new_for_suffix(Protocol::GeminiNative, suffix).await;
        *harness.behavior.lock().unwrap() = "gemini_usage_heartbeat".into();
        let response = harness.post(&payload(suffix, true)).send().await.unwrap();
        let body = response.text().await.unwrap();
        assert!(
            body.contains("upstream_result_unknown")
                && !body.contains("[DONE]")
                && !body.contains("response.completed")
        );
        *harness.behavior.lock().unwrap() = "gemini_usage_wait".into();
        let mut response = harness.post(&payload(suffix, true)).send().await.unwrap();
        response.chunk().await.unwrap().unwrap();
        drop(response);
        for _ in 0..100 {
            if harness.active_stream_count.load(Ordering::SeqCst) == 0 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(harness.active_stream_count.load(Ordering::SeqCst), 0);
        *harness.behavior.lock().unwrap() = "gemini_usage_after_terminal_wait".into();
        let mut response = harness.post(&payload(suffix, true)).send().await.unwrap();
        let mut body = String::new();
        while !body.contains("中文回答") {
            let chunk = response.chunk().await.unwrap().unwrap();
            body.push_str(std::str::from_utf8(&chunk).unwrap());
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        harness.runtime.stop(harness.port).await.unwrap();
        body.push_str(&response.text().await.unwrap());
        assert!(
            body.contains("cancelled")
                && !body.contains("[DONE]")
                && !body.contains("response.completed")
        );
        {
            let connection = harness.database.connection.lock().unwrap();
            let unknown:u64=connection.query_row("SELECT COUNT(*) FROM request_logs WHERE is_success IS NULL AND input_tokens IS NULL AND output_tokens IS NULL AND cache_read_tokens IS NULL AND cache_write_tokens IS NULL AND cost_nano_usd IS NULL AND actual_model='model-a-actual' AND attempt_number=1 AND is_final_attempt=1",[],|row|row.get(0)).unwrap();
            assert_eq!(unknown, 3);
        }
        assert_eq!(harness.request_list.lock().unwrap().len(), 3);
        harness.close().await;
    }
}
