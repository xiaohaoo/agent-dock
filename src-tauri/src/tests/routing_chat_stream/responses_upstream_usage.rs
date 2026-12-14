use super::*;
use crate::router::protocols::openai_responses::{ResponsesUsageObserver, chat_usage};

pub(super) fn json_body(behavior: &str) -> Vec<u8> {
    let mut response = json!({
        "id":"resp-usage", "object":"response", "model":"model-a-actual", "status":"completed",
        "output":[{"id":"msg-usage","type":"message","role":"assistant","content":[{"type":"output_text","text":"中文回答","annotations":[]}]}],
        "usage":{"input_tokens":12,"output_tokens":4,"total_tokens":16,"input_tokens_details":{"cached_tokens":2},"output_tokens_details":{"reasoning_tokens":1}}
    });
    match behavior {
        "responses_usage_zero" => {
            response["usage"] = json!({"input_tokens":0,"output_tokens":0,"total_tokens":0,"input_tokens_details":{"cached_tokens":0},"output_tokens_details":{"reasoning_tokens":0}})
        }
        "responses_usage_missing_cache" => {
            response["usage"]
                .as_object_mut()
                .unwrap()
                .remove("input_tokens_details");
        }
        "responses_usage_missing_output" => {
            response["usage"]
                .as_object_mut()
                .unwrap()
                .remove("output_tokens");
        }
        "responses_usage_missing_total" => {
            response["usage"]
                .as_object_mut()
                .unwrap()
                .remove("total_tokens");
        }
        "responses_usage_none" => {
            response.as_object_mut().unwrap().remove("usage");
        }
        "responses_usage_extra" => {
            response["usage"]["input_tokens_details"]["audio_tokens"] = json!(1)
        }
        "responses_usage_tier" => response["service_tier"] = json!("priority"),
        "responses_usage_negative" => response["usage"]["input_tokens"] = json!(-1),
        "responses_usage_overflow" => response["usage"]["input_tokens"] = json!(u64::MAX),
        "responses_usage_bad_total" => response["usage"]["total_tokens"] = json!(15),
        "responses_usage_bad_cache" => {
            response["usage"]["input_tokens_details"]["cached_tokens"] = json!(13)
        }
        "responses_usage_bad_reasoning" => {
            response["usage"]["output_tokens_details"]["reasoning_tokens"] = json!(5)
        }
        "responses_usage_bad_identity" => response["object"] = json!("chat.completion"),
        "responses_usage_length"
        | "responses_usage_filtered"
        | "responses_usage_unknown_reason" => {
            response["status"] = json!("incomplete");
            response["incomplete_details"] = json!({"reason":if behavior.ends_with("length") {"max_output_tokens"} else if behavior.ends_with("filtered") {"content_filter"} else {"unknown_reason"}});
        }
        "responses_usage_failed" => {
            response["status"] = json!("failed");
            response["error"] = json!({"message":PRIVATE_ERROR});
        }
        _ => {}
    }
    serde_json::to_vec(&response).unwrap()
}

pub(super) fn event_list(behavior: &str) -> Vec<String> {
    let response: Value = serde_json::from_slice(&json_body(behavior)).unwrap();
    let kind = format!("response.{}", response["status"].as_str().unwrap());
    let mut frame_list = vec![
        event(
            &json!({"type":"response.created","sequence_number":0,"response":{"id":"resp-usage","object":"response","model":"model-a-actual","status":"in_progress"}}),
        ),
        event(
            &json!({"type":"response.output_text.delta","sequence_number":1,"response_id":"resp-usage","delta":"中文回答"}),
        ),
        event(
            &json!({"type":kind,"sequence_number":if behavior=="responses_usage_bad_sequence" {1} else {2},"response":response}),
        ),
    ];
    if matches!(
        behavior,
        "responses_usage_heartbeat" | "responses_usage_wait"
    ) {
        frame_list.truncate(2);
    }
    if behavior == "responses_usage_bad_tail" {
        frame_list.push(format!("data: {{\"private\":\"{PRIVATE_ERROR}\"}}\n\n"));
    }
    frame_list
}

fn payload(is_stream: bool) -> Value {
    json!({"model":"model-a","messages":[{"role":"user","content":"你好"}],"max_tokens":64,"stream":is_stream,"stream_options":if is_stream {json!({"include_usage":true})} else {Value::Null}})
}

fn client_usage(body: &str, is_stream: bool) -> Value {
    if !is_stream {
        return serde_json::from_str::<Value>(body).unwrap()["usage"].clone();
    }
    assert_eq!(body.matches("[DONE]").count(), 1, "{body}");
    client_event_list(body)
        .iter()
        .find_map(|frame| frame.get("usage").filter(|usage| !usage.is_null()))
        .cloned()
        .unwrap_or(Value::Null)
}

fn install_prices(harness: &StreamHarness) {
    harness.database.transaction(|transaction| {
        transaction.execute("INSERT INTO model_pricing(model_id,display_name,input_price_per_million_nano_usd,output_price_per_million_nano_usd,cache_read_price_per_million_nano_usd,cache_write_price_per_million_nano_usd,price_source,revision,updated_at) VALUES('model-a-actual','Responses原生计量',2000000,5000000,1000000,3000000,'user',1,0)",[])?;
        Ok(())
    }).unwrap();
}

#[test]
fn responses_upstream_usage_projection_preserves_missing_zero_details_and_native_length_policy() {
    assert_eq!(chat_usage(None), Ok(None));
    assert_eq!(chat_usage(Some(&Value::Null)), Ok(None));
    assert_eq!(chat_usage(Some(&json!({}))), Ok(None));
    for behavior in [
        "responses_usage_success",
        "responses_usage_zero",
        "responses_usage_missing_total",
    ] {
        let response: Value = serde_json::from_slice(&json_body(behavior)).unwrap();
        let projection = chat_usage(response.get("usage")).unwrap().unwrap();
        assert_eq!(
            projection["prompt_tokens"],
            response["usage"]["input_tokens"]
        );
        assert_eq!(
            projection["completion_tokens_details"]["reasoning_tokens"],
            response["usage"]["output_tokens_details"]["reasoning_tokens"]
        );
        assert_eq!(
            projection["total_tokens"],
            response["usage"]["total_tokens"]
        );
    }
    for behavior in [
        "responses_usage_negative",
        "responses_usage_overflow",
        "responses_usage_bad_total",
        "responses_usage_bad_cache",
        "responses_usage_bad_reasoning",
    ] {
        let response: Value = serde_json::from_slice(&json_body(behavior)).unwrap();
        assert_eq!(
            chat_usage(response.get("usage")),
            Err("parse_failed"),
            "{behavior}"
        );
    }
    for behavior in ["responses_usage_length", "responses_usage_filtered"] {
        let response: Value = serde_json::from_slice(&json_body(behavior)).unwrap();
        assert_eq!(
            ResponsesUsageObserver::default().observe_json(&response),
            Err("upstream_rejected")
        );
        assert_eq!(
            ResponsesUsageObserver::default().observe_json_for_conversion(&response),
            Ok(())
        );
        let stream = event_list(behavior).concat();
        assert_eq!(
            ResponsesUsageObserver::default().feed(stream.as_bytes()),
            Err("upstream_rejected")
        );
        let mut chat_observer = ResponsesUsageObserver::default();
        chat_observer
            .feed_for_chat_conversion(stream.as_bytes())
            .unwrap();
        chat_observer.finish().unwrap();
        let gemini = ResponsesUsageObserver::default().feed_for_conversion(stream.as_bytes());
        if behavior.ends_with("filtered") {
            assert_eq!(gemini, Err("upstream_rejected"));
        } else {
            assert!(gemini.is_ok());
        }
    }
}

#[tokio::test]
async fn responses_upstream_usage_http_json_sse_preserve_cache_reasoning_model_and_cost() {
    let harness = StreamHarness::new(Protocol::OpenaiResponses).await;
    install_prices(&harness);
    for behavior in [
        "responses_usage_success",
        "responses_usage_zero",
        "responses_usage_length",
        "responses_usage_filtered",
    ] {
        *harness.behavior.lock().unwrap() = behavior.into();
        for is_stream in [false, true] {
            let response = harness.post(&payload(is_stream)).send().await.unwrap();
            assert_eq!(response.status(), reqwest::StatusCode::OK);
            let body = response.text().await.unwrap();
            assert!(body.contains("中文回答") && body.contains("model-a-actual"));
            let usage = client_usage(&body, is_stream);
            let is_zero = behavior.ends_with("zero");
            assert_eq!(usage["prompt_tokens"], if is_zero { 0 } else { 12 });
            assert_eq!(usage["completion_tokens"], if is_zero { 0 } else { 4 });
            assert_eq!(usage["total_tokens"], if is_zero { 0 } else { 16 });
            assert_eq!(
                usage["prompt_tokens_details"]["cached_tokens"],
                if is_zero { 0 } else { 2 }
            );
            assert_eq!(
                usage["completion_tokens_details"]["reasoning_tokens"],
                if is_zero { 0 } else { 1 }
            );
            if behavior.ends_with("length") {
                assert!(body.contains("\"length\""));
            }
            if behavior.ends_with("filtered") {
                assert!(body.contains("\"content_filter\""));
            }
        }
    }
    harness.runtime.stop(harness.port).await.unwrap();
    {
        let connection = harness.database.connection.lock().unwrap();
        let known:u64=connection.query_row("SELECT COUNT(*) FROM request_logs WHERE is_success=1 AND requested_model='model-a' AND actual_model='model-a-actual' AND input_tokens=10 AND cache_read_tokens=2 AND cache_write_tokens=0 AND output_tokens=4 AND cost_nano_usd=42 AND attempt_number=1 AND is_final_attempt=1",[],|row|row.get(0)).unwrap();
        assert_eq!(known, 6);
        let zero:u64=connection.query_row("SELECT COUNT(*) FROM request_logs WHERE is_success=1 AND input_tokens=0 AND cache_read_tokens=0 AND cache_write_tokens=0 AND output_tokens=0 AND cost_nano_usd=0",[],|row|row.get(0)).unwrap();
        assert_eq!(zero, 2);
    }
    assert_eq!(harness.request_list.lock().unwrap().len(), 8);
    harness.close().await;
}

#[tokio::test]
async fn responses_upstream_usage_http_missing_categories_and_extra_pricing_stay_unknown() {
    let harness = StreamHarness::new(Protocol::OpenaiResponses).await;
    install_prices(&harness);
    for behavior in [
        "responses_usage_missing_cache",
        "responses_usage_missing_output",
        "responses_usage_missing_total",
        "responses_usage_none",
        "responses_usage_extra",
        "responses_usage_tier",
    ] {
        *harness.behavior.lock().unwrap() = behavior.into();
        for is_stream in [false, true] {
            let response = harness.post(&payload(is_stream)).send().await.unwrap();
            assert_eq!(
                response.status(),
                reqwest::StatusCode::OK,
                "{behavior}/{is_stream}"
            );
            let usage = client_usage(&response.text().await.unwrap(), is_stream);
            match behavior {
                "responses_usage_missing_cache" => {
                    assert!(usage["prompt_tokens_details"]["cached_tokens"].is_null())
                }
                "responses_usage_missing_output" => assert!(usage["completion_tokens"].is_null()),
                "responses_usage_missing_total" => assert!(usage["total_tokens"].is_null()),
                "responses_usage_none" => assert!(usage.is_null()),
                _ => assert_eq!(usage["prompt_tokens_details"]["cached_tokens"], 2),
            }
        }
    }
    harness.runtime.stop(harness.port).await.unwrap();
    {
        let connection = harness.database.connection.lock().unwrap();
        let unknown: u64 = connection
            .query_row(
                "SELECT COUNT(*) FROM request_logs WHERE is_success=1 AND cost_nano_usd IS NULL",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(unknown, 10);
        let known:u64=connection.query_row("SELECT COUNT(*) FROM request_logs WHERE is_success=1 AND input_tokens=10 AND output_tokens=4 AND cost_nano_usd=42",[],|row|row.get(0)).unwrap();
        assert_eq!(known, 2, "缺total不否定已知的独立分类");
        let missing:u64=connection.query_row("SELECT COUNT(*) FROM request_logs WHERE is_success=1 AND input_tokens IS NULL AND cache_read_tokens IS NULL",[],|row|row.get(0)).unwrap();
        assert_eq!(missing, 4);
    }
    assert_eq!(harness.request_list.lock().unwrap().len(), 12);
    harness.close().await;
}

#[tokio::test]
async fn responses_upstream_usage_http_invalid_frames_reject_without_retry_or_private_error() {
    let harness = StreamHarness::new(Protocol::OpenaiResponses).await;
    for behavior in [
        "responses_usage_negative",
        "responses_usage_overflow",
        "responses_usage_bad_total",
        "responses_usage_bad_cache",
        "responses_usage_bad_reasoning",
        "responses_usage_bad_identity",
        "responses_usage_bad_sequence",
        "responses_usage_bad_tail",
        "responses_usage_failed",
        "responses_usage_unknown_reason",
    ] {
        *harness.behavior.lock().unwrap() = behavior.into();
        for is_stream in [false, true] {
            if !is_stream
                && matches!(
                    behavior,
                    "responses_usage_bad_sequence" | "responses_usage_bad_tail"
                )
            {
                continue;
            }
            let response = harness.post(&payload(is_stream)).send().await.unwrap();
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
                !body.contains("[DONE]") && !body.contains(PRIVATE_ERROR),
                "{behavior}: {body}"
            );
            assert!(
                body.contains(
                    if matches!(
                        behavior,
                        "responses_usage_failed" | "responses_usage_unknown_reason"
                    ) {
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
        let failed:u64=connection.query_row("SELECT COUNT(*) FROM request_logs WHERE is_success=0 AND attempt_number=1 AND is_final_attempt=1",[],|row|row.get(0)).unwrap();
        assert_eq!(failed, 18);
        let cleared:u64=connection.query_row("SELECT COUNT(*) FROM request_logs WHERE error_code='parse_failed' AND input_tokens IS NULL AND output_tokens IS NULL AND cache_read_tokens IS NULL AND cost_nano_usd IS NULL",[],|row|row.get(0)).unwrap();
        assert_eq!(cleared, 14);
    }
    assert_eq!(harness.request_list.lock().unwrap().len(), 18);
    harness.close().await;
}

#[tokio::test]
async fn responses_upstream_usage_http_idle_disconnect_and_terminal_without_eof_keep_output_unknown()
 {
    let harness = StreamHarness::new(Protocol::OpenaiResponses).await;
    *harness.behavior.lock().unwrap() = "responses_usage_heartbeat".into();
    let mut response = harness.post(&payload(true)).send().await.unwrap();
    let first = response.chunk().await.unwrap().unwrap();
    let body = format!(
        "{}{}",
        std::str::from_utf8(&first).unwrap(),
        response.text().await.unwrap()
    );
    assert!(body.contains("upstream_result_unknown") && !body.contains("[DONE]"));
    *harness.behavior.lock().unwrap() = "responses_usage_wait".into();
    let mut response = harness.post(&payload(true)).send().await.unwrap();
    response.chunk().await.unwrap().unwrap();
    drop(response);
    for _ in 0..100 {
        if harness.active_stream_count.load(Ordering::SeqCst) == 0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(harness.active_stream_count.load(Ordering::SeqCst), 0);
    *harness.behavior.lock().unwrap() = "responses_usage_after_terminal_wait".into();
    let mut response = harness.post(&payload(true)).send().await.unwrap();
    let mut body = String::new();
    while !body.contains("中文回答") {
        let chunk = response.chunk().await.unwrap().unwrap();
        body.push_str(std::str::from_utf8(&chunk).unwrap());
    }
    // 一次发布完整终态帧组后仍保持HTTP正文开放，不能将终态等同于EOF。
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    harness.runtime.stop(harness.port).await.unwrap();
    body.push_str(&response.text().await.unwrap());
    assert!(body.contains("cancelled") && !body.contains("[DONE]"));
    {
        let connection = harness.database.connection.lock().unwrap();
        let unknown:u64=connection.query_row("SELECT COUNT(*) FROM request_logs WHERE is_success IS NULL AND output_tokens IS NULL AND cost_nano_usd IS NULL AND actual_model='model-a-actual' AND attempt_number=1 AND is_final_attempt=1",[],|row|row.get(0)).unwrap();
        assert_eq!(unknown, 3);
        let input:u64=connection.query_row("SELECT COUNT(*) FROM request_logs WHERE request_outcome='cancelled' AND input_tokens=10 AND cache_read_tokens=2 AND cache_write_tokens=0 AND output_tokens IS NULL",[],|row|row.get(0)).unwrap();
        assert_eq!(input, 1);
    }
    assert_eq!(harness.request_list.lock().unwrap().len(), 3);
    harness.close().await;
}
