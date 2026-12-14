use super::*;

#[tokio::test]
async fn gemini_request_http_maps_sampling_for_json_and_sse_and_rejects_silent_loss() {
    let harness = StreamHarness::new(Protocol::GeminiNative).await;
    for is_stream in [false, true] {
        for sampling in [None, Some((0.0, 0.0)), Some((1.0, 2.0))] {
            let mut request = StreamHarness::payload();
            request["stream"] = json!(is_stream);
            if !is_stream {
                request.as_object_mut().unwrap().remove("stream_options");
            }
            if let Some((top_p, temperature)) = sampling {
                request["top_p"] = json!(top_p);
                request["temperature"] = json!(temperature);
            }
            let response = harness.post(&request).send().await.unwrap();
            assert_eq!(response.status(), reqwest::StatusCode::OK);
            let body = response.text().await.unwrap();
            if is_stream {
                assert_eq!(body.matches("[DONE]").count(), 1);
                assert!(body.contains("中文回答"));
            } else {
                let value: Value = serde_json::from_str(&body).unwrap();
                assert_eq!(value["choices"][0]["message"]["content"], "中文回答");
            }
            let (path, upstream) = harness.request_list.lock().unwrap().last().unwrap().clone();
            assert_eq!(
                path,
                crate::router::protocols::adapters::upstream_path_for_stream(
                    &Protocol::GeminiNative,
                    "model-a",
                    is_stream
                )
            );
            let expected = match sampling {
                Some((top_p, temperature)) => {
                    json!({"maxOutputTokens":32,"topP":top_p,"temperature":temperature})
                }
                None => json!({"maxOutputTokens":32}),
            };
            assert_eq!(upstream["generationConfig"], expected);
            assert!(upstream.get("stream_options").is_none());
            assert!(upstream.get("top_p").is_none());
        }
    }
    for (key, value) in [
        ("top_p", Value::Null),
        ("top_p", json!("0.5")),
        ("top_p", json!(-0.1)),
        ("top_p", json!(1.1)),
        ("temperature", json!(true)),
        ("temperature", json!(2.1)),
        ("stream", json!("true")),
        ("future_option", json!({"private":PRIVATE_ERROR})),
        ("topP", json!(0.2)),
        ("generationConfig", json!({"topP":0.2})),
        ("parallel_tool_calls", json!(false)),
    ] {
        let mut request = StreamHarness::payload();
        request["stream"] = json!(false);
        request.as_object_mut().unwrap().remove("stream_options");
        request[key] = value;
        let response = harness.post(&request).send().await.unwrap();
        let expected_status = if key == "stream" {
            reqwest::StatusCode::BAD_REQUEST
        } else {
            reqwest::StatusCode::BAD_GATEWAY
        };
        assert_eq!(response.status(), expected_status, "{key}");
        let body = response.text().await.unwrap();
        assert!(!body.contains(PRIVATE_ERROR));
        let value: Value = serde_json::from_str(&body).unwrap();
        let expected_code = if key == "stream" {
            "invalid_input"
        } else {
            "unsupported_version"
        };
        assert_eq!(value["error"]["code"], expected_code, "{body}");
        assert!(value["error"]["request_id"].is_string());
        assert_eq!(harness.request_list.lock().unwrap().len(), 6);
    }
    harness.runtime.stop(harness.port).await.unwrap();
    {
        let connection = harness.database.connection.lock().unwrap();
        let success_count: u64 = connection.query_row(
            "SELECT COUNT(*) FROM request_logs WHERE is_success=1 AND requested_model='model-a' AND actual_model='model-a' AND output_tokens=4 AND attempt_number=1 AND is_final_attempt=1",
            [], |row| row.get(0),
        ).unwrap();
        let leaked_count: u64 = connection.query_row(
            "SELECT COUNT(*) FROM request_logs WHERE error_summary LIKE '%fixture-private%' OR error_code LIKE '%fixture-private%'",
            [], |row| row.get(0),
        ).unwrap();
        assert_eq!((success_count, leaked_count), (6, 0));
    }
    harness.close().await;
}
