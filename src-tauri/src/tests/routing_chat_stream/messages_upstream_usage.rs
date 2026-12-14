use super::*;

#[test]
fn messages_upstream_usage_projection_distinguishes_zero_missing_and_total_overflow() {
    use crate::{domain::billing::UsageSnapshot, router::protocols::adapters::messages_chat_usage};
    let empty = messages_chat_usage(&UsageSnapshot::default()).unwrap();
    assert!(empty["prompt_tokens"].is_null() && empty["completion_tokens"].is_null());
    let mut usage = UsageSnapshot {
        input_tokens: Some(0),
        output_tokens: Some(0),
        cache_read_tokens: Some(0),
        cache_write_tokens: Some(0),
    };
    assert_eq!(messages_chat_usage(&usage).unwrap()["total_tokens"], 0);
    usage.input_tokens = Some(i64::MAX as u64);
    usage.output_tokens = Some(1);
    assert_eq!(messages_chat_usage(&usage), Err("parse_failed"));
    usage.output_tokens = Some(0);
    usage.cache_read_tokens = Some(1);
    assert_eq!(messages_chat_usage(&usage), Err("parse_failed"));
    usage.cache_write_tokens = None;
    let partial = messages_chat_usage(&usage).unwrap();
    assert!(partial["prompt_tokens"].is_null() && partial["total_tokens"].is_null());
    assert_eq!(partial["completion_tokens"], 0);
}

#[tokio::test]
async fn messages_upstream_usage_http_idle_disconnect_and_shutdown_keep_final_output_unknown() {
    for suffix in ["/v1/chat/completions", "/v1/responses"] {
        let harness = StreamHarness::new_for_suffix(Protocol::AnthropicMessages, suffix).await;
        *harness.behavior.lock().unwrap() = "messages_usage_heartbeat".into();
        let mut response = harness.post(&request(suffix, true)).send().await.unwrap();
        let mut body = String::new();
        while !body.contains("中文回答") {
            let chunk =
                tokio::time::timeout(std::time::Duration::from_millis(700), response.chunk())
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap();
            body.push_str(std::str::from_utf8(&chunk).unwrap());
        }
        body.push_str(&response.text().await.unwrap());
        assert!(body.contains("upstream_result_unknown"));
        assert!(!body.contains("[DONE]") && !body.contains("response.completed"));
        *harness.behavior.lock().unwrap() = "messages_usage_wait".into();
        let mut response = harness.post(&request(suffix, true)).send().await.unwrap();
        response.chunk().await.unwrap().unwrap();
        drop(response);
        for _ in 0..100 {
            if harness.active_stream_count.load(Ordering::SeqCst) == 0 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(harness.active_stream_count.load(Ordering::SeqCst), 0);
        *harness.behavior.lock().unwrap() = "messages_usage_after_terminal_wait".into();
        let mut response = harness.post(&request(suffix, true)).send().await.unwrap();
        let mut body = String::new();
        while !body.contains("中文回答") {
            let chunk = response.chunk().await.unwrap().unwrap();
            body.push_str(std::str::from_utf8(&chunk).unwrap());
        }
        // 服务端已一次发出含 message_stop 的完整帧组，但尚未结束 HTTP 正文。
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        harness.runtime.stop(harness.port).await.unwrap();
        body.push_str(&response.text().await.unwrap());
        assert!(body.contains("cancelled"));
        assert!(!body.contains("[DONE]") && !body.contains("response.completed"));
        {
            let connection = harness.database.connection.lock().unwrap();
            let unknown:u64 = connection.query_row("SELECT COUNT(*) FROM request_logs WHERE is_success IS NULL AND request_outcome IN ('unknown','cancelled') AND input_tokens IN (8,12) AND cache_read_tokens=2 AND cache_write_tokens=3 AND output_tokens IS NULL AND cost_nano_usd IS NULL AND attempt_number=1 AND is_final_attempt=1",[],|row|row.get(0)).unwrap();
            assert_eq!(unknown, 3);
            let final_input:u64 = connection.query_row("SELECT COUNT(*) FROM request_logs WHERE request_outcome='cancelled' AND input_tokens=12 AND output_tokens IS NULL",[],|row|row.get(0)).unwrap();
            assert_eq!(final_input, 1, "message_stop后的取消也不能声明完整输出用量");
        }
        assert_eq!(harness.request_list.lock().unwrap().len(), 3);
        harness.close().await;
    }
}

fn modify_usage(usage: &mut Value, behavior: &str) {
    match behavior {
        "messages_usage_missing_cache" => {
            usage
                .as_object_mut()
                .unwrap()
                .remove("cache_creation_input_tokens");
        }
        "messages_usage_ttl" => {
            usage["cache_creation"] =
                json!({"ephemeral_5m_input_tokens":1,"ephemeral_1h_input_tokens":2});
        }
        "messages_usage_extra" => usage["server_tool_use"] = json!({"web_search_requests":1}),
        "messages_usage_negative" => usage["input_tokens"] = json!(-1),
        "messages_usage_overflow" => usage["input_tokens"] = json!(i64::MAX),
        _ => {}
    }
}

pub(super) fn json_body(behavior: &str) -> Vec<u8> {
    let mut value: Value = serde_json::from_slice(&messages_native::json_body("success")).unwrap();
    value["usage"]["input_tokens"] = json!(12);
    modify_usage(&mut value["usage"], behavior);
    if behavior == "messages_usage_missing_final_output" {
        value["usage"]
            .as_object_mut()
            .unwrap()
            .remove("output_tokens");
    }
    serde_json::to_vec(&value).unwrap()
}

pub(super) fn event_list(behavior: &str) -> Vec<String> {
    let mut value_list: Vec<Value> = serde_json::from_str(include_str!(
        "../../../tests/fixtures/protocols/anthropic_messages/1/native-inbound/stream.json"
    ))
    .unwrap();
    value_list[4]["usage"]["input_tokens"] = json!(12);
    modify_usage(&mut value_list[0]["message"]["usage"], behavior);
    match behavior {
        "messages_usage_missing_final_output" => {
            value_list[4]["usage"]
                .as_object_mut()
                .unwrap()
                .remove("output_tokens");
        }
        "messages_usage_decreasing" => value_list[4]["usage"]["input_tokens"] = json!(7),
        "messages_usage_after_done" => {
            value_list.push(json!({"type":"error","error":{"message":PRIVATE_ERROR}}))
        }
        "messages_usage_bad_identity" => value_list[0]["message"]["role"] = json!("user"),
        "messages_usage_wait" | "messages_usage_heartbeat" => value_list.truncate(3),
        _ => {}
    }
    value_list.iter().map(event).collect()
}

fn request(suffix: &str, is_stream: bool) -> Value {
    if suffix == "/v1/responses" {
        json!({"model":"model-a","input":"你好","store":false,"max_output_tokens":64,"stream":is_stream})
    } else {
        json!({"model":"model-a","messages":[{"role":"user","content":"你好"}],"max_tokens":64,"stream":is_stream,"stream_options":if is_stream {json!({"include_usage":true})} else {Value::Null}})
    }
}

fn response_usage(suffix: &str, is_stream: bool, body: &str) -> Value {
    if !is_stream {
        return serde_json::from_str::<Value>(body).unwrap()["usage"].clone();
    }
    let event_list = client_event_list(body);
    if suffix == "/v1/responses" {
        assert_eq!(
            event_list.last().unwrap()["type"],
            "response.completed",
            "{body}"
        );
        event_list.last().unwrap()["response"]["usage"].clone()
    } else {
        assert_eq!(body.matches("[DONE]").count(), 1, "{body}");
        event_list
            .iter()
            .find_map(|frame| frame.get("usage").filter(|usage| !usage.is_null()))
            .unwrap()
            .clone()
    }
}

fn install_prices(harness: &StreamHarness) {
    harness.database.transaction(|transaction| {
        transaction.execute("INSERT INTO model_pricing(model_id,display_name,input_price_per_million_nano_usd,output_price_per_million_nano_usd,cache_read_price_per_million_nano_usd,cache_write_price_per_million_nano_usd,price_source,revision,updated_at) VALUES('model-a-actual','Messages原生计量',2000000,5000000,1000000,3000000,'user',1,0)",[])?;
        Ok(())
    }).unwrap();
}

#[tokio::test]
async fn messages_upstream_usage_http_chat_and_responses_json_sse_preserve_native_categories_and_cost()
 {
    for suffix in ["/v1/chat/completions", "/v1/responses"] {
        let harness = StreamHarness::new_for_suffix(Protocol::AnthropicMessages, suffix).await;
        install_prices(&harness);
        *harness.behavior.lock().unwrap() = "messages_usage_success".into();
        for is_stream in [false, true] {
            let response = harness
                .post(&request(suffix, is_stream))
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), reqwest::StatusCode::OK);
            let body = response.text().await.unwrap();
            assert!(body.contains("中文回答"));
            let usage = response_usage(suffix, is_stream, &body);
            assert_eq!(
                usage[if suffix == "/v1/responses" {
                    "input_tokens"
                } else {
                    "prompt_tokens"
                }],
                17
            );
            assert_eq!(
                usage[if suffix == "/v1/responses" {
                    "output_tokens"
                } else {
                    "completion_tokens"
                }],
                4
            );
            assert_eq!(usage["total_tokens"], 21);
        }
        harness.runtime.stop(harness.port).await.unwrap();
        {
            let connection = harness.database.connection.lock().unwrap();
            let known:u64=connection.query_row("SELECT COUNT(*) FROM request_logs WHERE is_success=1 AND tool_id='codex' AND requested_model='model-a' AND actual_model='model-a-actual' AND input_tokens=12 AND cache_read_tokens=2 AND cache_write_tokens=3 AND output_tokens=4 AND cost_nano_usd=55 AND attempt_number=1 AND is_final_attempt=1",[],|row|row.get(0)).unwrap();
            assert_eq!(
                known, 2,
                "内部计量必须取原生分类，不能继承Chat对写缓存的定价拒绝"
            );
        }
        assert_eq!(harness.request_list.lock().unwrap().len(), 2);
        harness.close().await;
    }
}

#[tokio::test]
async fn messages_upstream_usage_http_missing_categories_and_extra_pricing_remain_unknown() {
    for suffix in ["/v1/chat/completions", "/v1/responses"] {
        let harness = StreamHarness::new_for_suffix(Protocol::AnthropicMessages, suffix).await;
        install_prices(&harness);
        for behavior in [
            "messages_usage_missing_cache",
            "messages_usage_missing_final_output",
            "messages_usage_ttl",
            "messages_usage_extra",
        ] {
            *harness.behavior.lock().unwrap() = behavior.into();
            for is_stream in [false, true] {
                let response = harness
                    .post(&request(suffix, is_stream))
                    .send()
                    .await
                    .unwrap();
                assert_eq!(
                    response.status(),
                    reqwest::StatusCode::OK,
                    "{behavior}/{is_stream}"
                );
                let usage = response_usage(suffix, is_stream, &response.text().await.unwrap());
                if behavior == "messages_usage_missing_cache" {
                    assert!(
                        usage[if suffix == "/v1/responses" {
                            "input_tokens"
                        } else {
                            "prompt_tokens"
                        }]
                        .is_null()
                    );
                    assert!(usage["total_tokens"].is_null());
                }
                if behavior == "messages_usage_missing_final_output" {
                    assert!(
                        usage[if suffix == "/v1/responses" {
                            "output_tokens"
                        } else {
                            "completion_tokens"
                        }]
                        .is_null()
                    );
                }
            }
        }
        harness.runtime.stop(harness.port).await.unwrap();
        {
            let connection = harness.database.connection.lock().unwrap();
            let count:u64=connection.query_row("SELECT COUNT(*) FROM request_logs WHERE is_success=1 AND cost_nano_usd IS NULL AND attempt_number=1",[],|row|row.get(0)).unwrap();
            assert_eq!(count, 8);
            let missing_cache:u64=connection.query_row("SELECT COUNT(*) FROM request_logs WHERE input_tokens=12 AND cache_read_tokens=2 AND cache_write_tokens IS NULL AND output_tokens=4",[],|row|row.get(0)).unwrap();
            let missing_output:u64=connection.query_row("SELECT COUNT(*) FROM request_logs WHERE input_tokens=12 AND cache_read_tokens=2 AND cache_write_tokens=3 AND output_tokens IS NULL",[],|row|row.get(0)).unwrap();
            assert_eq!((missing_cache, missing_output), (2, 2));
        }
        assert_eq!(harness.request_list.lock().unwrap().len(), 8);
        harness.close().await;
    }
}

#[tokio::test]
async fn messages_upstream_usage_http_invalid_counts_identity_and_bad_tail_never_complete_or_retry()
{
    for suffix in ["/v1/chat/completions", "/v1/responses"] {
        let harness = StreamHarness::new_for_suffix(Protocol::AnthropicMessages, suffix).await;
        for (behavior, is_stream) in [
            ("messages_usage_negative", false),
            ("messages_usage_negative", true),
            ("messages_usage_overflow", false),
            ("messages_usage_overflow", true),
            ("messages_usage_decreasing", true),
            ("messages_usage_after_done", true),
            ("messages_usage_bad_identity", true),
        ] {
            *harness.behavior.lock().unwrap() = behavior.into();
            let response = harness
                .post(&request(suffix, is_stream))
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
        }
        harness.runtime.stop(harness.port).await.unwrap();
        {
            let connection = harness.database.connection.lock().unwrap();
            let failed:u64=connection.query_row("SELECT COUNT(*) FROM request_logs WHERE is_success=0 AND input_tokens IS NULL AND output_tokens IS NULL AND cost_nano_usd IS NULL AND attempt_number=1 AND is_final_attempt=1",[],|row|row.get(0)).unwrap();
            assert_eq!(failed, 7);
        }
        assert_eq!(harness.request_list.lock().unwrap().len(), 7);
        harness.close().await;
    }
}
