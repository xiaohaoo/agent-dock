use super::*;

async fn harness(client: &Protocol) -> (StreamHarness, Value) {
    match client {
        Protocol::OpenaiChat => (
            StreamHarness::new(Protocol::OpenaiChat).await,
            StreamHarness::payload(),
        ),
        Protocol::OpenaiResponses => (
            StreamHarness::new_for_suffix(Protocol::OpenaiChat, "/v1/responses").await,
            json!({"model":"model-a","input":"你好","store":false,"max_output_tokens":64,"stream":true}),
        ),
        Protocol::GeminiNative => {
            let mut harness = StreamHarness::new_for_suffix(
                Protocol::OpenaiChat,
                crate::router::protocols::gemini_native::STREAM_ROUTE_SUFFIX,
            )
            .await;
            harness.url = harness.url.replace("{model}", "model-a") + "?alt=sse";
            (
                harness,
                json!({"contents":[{"role":"user","parts":[{"text":"你好"}]}],"generationConfig":{"maxOutputTokens":64}}),
            )
        }
        _ => unreachable!(),
    }
}

#[tokio::test]
async fn chat_obfuscation_http_native_and_converted_text_tools_preserve_usage_and_attribution() {
    for client in [
        Protocol::OpenaiChat,
        Protocol::OpenaiResponses,
        Protocol::GeminiNative,
    ] {
        let (harness, mut payload) = harness(&client).await;
        if client == Protocol::OpenaiChat {
            payload["stream_options"] = json!({"include_usage":true,"include_obfuscation":true});
        }
        for behavior in ["obfuscation_text", "obfuscation_tools"] {
            *harness.behavior.lock().unwrap() = behavior.into();
            let response = harness.post(&payload).send().await.unwrap();
            assert_eq!(response.status(), reqwest::StatusCode::OK);
            let body = response.text().await.unwrap();
            assert!(
                client_event_list(&body)
                    .iter()
                    .all(|value| value["type"] != "error"
                        && value["error"].is_null()
                        && value["response"]["error"].is_null()),
                "{client:?}/{behavior}: {body}"
            );
            assert_eq!(
                body.contains("opaque-padding"),
                client == Protocol::OpenaiChat
            );
            assert_eq!(body.contains("obfuscation"), client == Protocol::OpenaiChat);
            assert!(body.contains(if behavior == "obfuscation_tools" {
                "文件"
            } else {
                "中文回答"
            }));
            match client {
                Protocol::OpenaiChat => {
                    let mut observer =
                        crate::router::protocols::openai_chat::ChatUsageObserver::new(true);
                    observer.feed(body.as_bytes()).unwrap();
                    observer.finish().unwrap();
                    assert_eq!(body.matches("[DONE]").count(), 1);
                }
                Protocol::OpenaiResponses => {
                    let mut observer =
                        crate::router::protocols::openai_responses::ResponsesUsageObserver::default(
                        );
                    observer.feed(body.as_bytes()).unwrap();
                    observer.finish().unwrap();
                    assert_eq!(
                        client_event_list(&body).last().unwrap()["type"],
                        "response.completed"
                    );
                }
                Protocol::GeminiNative => {
                    let mut observer =
                        crate::router::protocols::gemini_native::GeminiObserver::default();
                    observer.feed(body.as_bytes()).unwrap();
                    observer.finish().unwrap();
                    assert_eq!(
                        client_event_list(&body).last().unwrap()["candidates"][0]["finishReason"],
                        "STOP"
                    );
                }
                _ => unreachable!(),
            }
        }
        assert_eq!(harness.request_list.lock().unwrap().len(), 2);
        if client == Protocol::OpenaiChat {
            assert_eq!(
                harness.request_list.lock().unwrap()[0].1["stream_options"]["include_obfuscation"],
                true
            );
        }
        harness.runtime.stop(harness.port).await.unwrap();
        {
            let connection = harness.database.connection.lock().unwrap();
            let known: u64 = connection.query_row("SELECT COUNT(*) FROM request_logs WHERE is_success=1 AND tool_id='codex' AND actual_model='model-a' AND attempt_number=1 AND is_final_attempt=1 AND input_tokens=10 AND output_tokens=4 AND cache_read_tokens=2 AND cache_write_tokens=0", [], |row|row.get(0)).unwrap();
            let unknown: u64 = connection.query_row("SELECT COUNT(*) FROM request_logs WHERE is_success=1 AND input_tokens IS NULL AND output_tokens IS NULL AND cost_nano_usd IS NULL", [], |row|row.get(0)).unwrap();
            assert_eq!((known, unknown), (1, 1));
        }
        harness.close().await;
    }
}

#[tokio::test]
async fn chat_obfuscation_http_bad_type_late_error_and_budget_fail_without_retry_or_success() {
    for client in [
        Protocol::OpenaiChat,
        Protocol::OpenaiResponses,
        Protocol::GeminiNative,
    ] {
        let (harness, payload) = harness(&client).await;
        for (index, (behavior, code)) in [
            ("obfuscation_invalid", "parse_failed"),
            ("obfuscation_invalid_late", "parse_failed"),
            ("obfuscation_oversized", "body_too_large"),
        ]
        .into_iter()
        .enumerate()
        {
            *harness.behavior.lock().unwrap() = behavior.into();
            let body = harness
                .post(&payload)
                .send()
                .await
                .unwrap()
                .text()
                .await
                .unwrap();
            assert!(body.contains(code), "{client:?}/{behavior}: {body}");
            assert!(
                !body.contains("[DONE]")
                    && !body.contains("response.completed")
                    && !body.contains("finishReason")
                    && !body.contains(PRIVATE_ERROR)
            );
            assert_eq!(harness.request_list.lock().unwrap().len(), index + 1);
        }
        harness.runtime.stop(harness.port).await.unwrap();
        {
            let connection = harness.database.connection.lock().unwrap();
            let failed: u64 = connection.query_row("SELECT COUNT(*) FROM request_logs WHERE is_success=0 AND attempt_number=1 AND is_final_attempt=1 AND output_tokens IS NULL AND cost_nano_usd IS NULL", [], |row|row.get(0)).unwrap();
            assert_eq!(failed, 3);
        }
        harness.close().await;
    }
}
