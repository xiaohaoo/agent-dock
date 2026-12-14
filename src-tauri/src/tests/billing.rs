use super::*;
use crate::{
    application::usage_service::UsageService,
    domain::{billing::*, pricing::PricingQuery},
    router::protocols::openai_chat::ChatUsageObserver,
};

fn quote() -> BillingPriceSnapshot {
    BillingPriceSnapshot {
        model_id: "actual".into(),
        provider_model_record_id: None,
        provider_model_revision: None,
        default_revision: None,
        default_price_source: None,
        input_price_nano_usd: Some(100_000),
        output_price_nano_usd: Some(100_000),
        cache_read_price_nano_usd: None,
        cache_write_price_nano_usd: None,
        provider_override_array: [false; 4],
    }
}

#[test]
fn billing_rounds_the_sum_once_and_distinguishes_free_missing_unknown_and_overflow() {
    let usage = UsageSnapshot {
        input_tokens: Some(4),
        output_tokens: Some(4),
        cache_read_tokens: Some(0),
        cache_write_tokens: Some(0),
    };
    assert_eq!(calculate_cost(&usage, &quote()), Ok(1));
    assert_eq!(
        calculate_cost(
            &UsageSnapshot {
                input_tokens: Some(1),
                output_tokens: Some(4),
                ..usage.clone()
            },
            &quote()
        ),
        Ok(1)
    );
    assert_eq!(
        calculate_cost(
            &UsageSnapshot {
                cache_read_tokens: Some(1),
                ..usage.clone()
            },
            &quote()
        ),
        Err("missing_price")
    );
    assert_eq!(
        calculate_cost(
            &UsageSnapshot {
                cache_read_tokens: None,
                ..usage.clone()
            },
            &quote()
        ),
        Err("unknown_usage")
    );
    assert_eq!(
        calculate_cost(
            &usage,
            &BillingPriceSnapshot {
                input_price_nano_usd: Some(0),
                output_price_nano_usd: Some(0),
                ..quote()
            }
        ),
        Ok(0)
    );
    assert_eq!(
        calculate_cost(
            &usage,
            &BillingPriceSnapshot {
                input_price_nano_usd: None,
                ..quote()
            }
        ),
        Err("missing_price")
    );
    let maximum_usage = UsageSnapshot {
        input_tokens: Some(i64::MAX as u64),
        output_tokens: Some(i64::MAX as u64),
        cache_read_tokens: Some(i64::MAX as u64),
        cache_write_tokens: Some(i64::MAX as u64),
    };
    let maximum_quote = BillingPriceSnapshot {
        input_price_nano_usd: Some(i64::MAX as u64),
        output_price_nano_usd: Some(i64::MAX as u64),
        cache_read_price_nano_usd: Some(i64::MAX as u64),
        cache_write_price_nano_usd: Some(i64::MAX as u64),
        ..quote()
    };
    assert_eq!(
        calculate_cost(&maximum_usage, &maximum_quote),
        Err("cost_overflow")
    );
    assert_eq!(
        calculate_cost(
            &UsageSnapshot {
                input_tokens: Some(i64::MAX as u64),
                ..usage
            },
            &maximum_quote
        ),
        Err("cost_overflow")
    );
}

fn chunk(index: u64, finish: Option<&str>, content: &str) -> String {
    format!(
        "data: {}\r\n\r\n",
        serde_json::json!({"id":"stream-1","object":"chat.completion.chunk","model":"actual","choices":[{"index":index,"delta":{"content":content},"finish_reason":finish}]})
    )
}
fn usage_event() -> String {
    format!(
        "data: {}\n\n",
        serde_json::json!({"id":"stream-1","object":"chat.completion.chunk","model":"actual","choices":[],"usage":{"prompt_tokens":10,"completion_tokens":5,"total_tokens":15,"prompt_tokens_details":{"cached_tokens":3,"cache_write_tokens":0},"completion_tokens_details":{"reasoning_tokens":2,"rejected_prediction_tokens":1}}})
    )
}

#[test]
fn chat_stream_options_validate_types_scope_and_protocol_capabilities() {
    use crate::router::protocols::{adapters, openai_chat::validate_stream_options};
    for (options, expected) in [
        (serde_json::Value::Null, false),
        (serde_json::json!({}), false),
        (serde_json::json!({"include_usage":false}), false),
        (serde_json::json!({"include_usage":true}), true),
    ] {
        let payload = serde_json::json!({"model":"m","messages":[{"role":"user","content":"hello"}],"stream":true,"stream_options":options,"max_tokens":32});
        assert_eq!(validate_stream_options(&payload), Ok(expected));
        for protocol in [
            Protocol::OpenaiChat,
            Protocol::OpenaiResponses,
            Protocol::AnthropicMessages,
            Protocol::GeminiNative,
        ] {
            let converted = adapters::encode_request(&protocol, &payload).unwrap();
            if protocol == Protocol::OpenaiChat {
                assert_eq!(converted, payload);
            } else {
                assert!(converted.get("stream_options").is_none());
            }
        }
    }
    for options in [
        serde_json::json!(true),
        serde_json::json!([]),
        serde_json::json!({"include_usage":null}),
        serde_json::json!({"include_usage":"true"}),
        serde_json::json!({"include_obfuscation":1}),
        serde_json::json!({"unknown":true}),
    ] {
        assert!(
            validate_stream_options(&serde_json::json!({"stream":true,"stream_options":options}))
                .is_err()
        );
    }
    assert_eq!(
        validate_stream_options(&serde_json::json!({"stream":false,"stream_options":{}})),
        Err("invalid_input")
    );
    let payload = serde_json::json!({"model":"m","messages":[{"role":"user","content":"hello"}],"stream":true,"stream_options":{"include_obfuscation":false}});
    assert!(adapters::encode_request(&Protocol::OpenaiChat, &payload).is_ok());
    assert_eq!(
        adapters::encode_request(&Protocol::OpenaiResponses, &payload),
        Err(adapters::AdapterError::UnsupportedFormat)
    );
}

#[test]
fn chat_stream_forwarding_filters_usage_without_losing_measurement_or_unknown_fields() {
    let mut first: serde_json::Value = serde_json::from_str(
        chunk(0, None, "中文")
            .trim()
            .strip_prefix("data: ")
            .unwrap(),
    )
    .unwrap();
    first["system_fingerprint"] = serde_json::json!("fp_fixture");
    first["choices"][0]["delta"]["tool_calls"] = serde_json::json!([{"index":0,"id":"call-a","type":"function","function":{"name":"read","arguments":"{}"}}]);
    let source = format!(
        "data: {first}\r\n\r\n{}{}{}data: [DONE]\n\n",
        chunk(0, Some("tool_calls"), ""),
        usage_event(),
        usage_event()
    );
    for include_usage in [false, true] {
        for chunk_size in [1, 7, source.len()] {
            let mut observer = ChatUsageObserver::new(true);
            let mut output_list = Vec::new();
            for chunk in source.as_bytes().chunks(chunk_size) {
                output_list.extend(observer.feed_for_client(chunk, include_usage).unwrap().1);
            }
            observer.finish().unwrap();
            let output = String::from_utf8(output_list.concat()).unwrap();
            assert!(!output.contains("[DONE]"), "成功标记由路由在EOF后发布");
            assert!(
                output.contains("fp_fixture")
                    && output.contains("tool_calls")
                    && output.contains("中文")
            );
            let value_list: Vec<serde_json::Value> = output
                .lines()
                .filter_map(|line| line.strip_prefix("data: "))
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
            assert_eq!(
                value_list
                    .iter()
                    .filter(|value| value["choices"].as_array().unwrap().is_empty())
                    .count(),
                usize::from(include_usage)
            );
            if include_usage {
                assert!(
                    value_list
                        .iter()
                        .filter(|value| !value["choices"].as_array().unwrap().is_empty())
                        .all(|value| value.get("usage") == Some(&serde_json::Value::Null))
                );
            }
            assert_eq!(
                observer.measurement().usage,
                UsageSnapshot {
                    input_tokens: Some(7),
                    output_tokens: Some(5),
                    cache_read_tokens: Some(3),
                    cache_write_tokens: Some(0)
                }
            );
            assert_eq!(
                observer.feed_for_client(chunk(0, None, "late").as_bytes(), include_usage),
                Err("parse_failed")
            );
        }
    }
}

#[test]
fn chat_stream_forwarding_preserves_multiline_data_and_ignores_heartbeat_for_idle_time() {
    let pretty = serde_json::to_string_pretty(&serde_json::json!({"id":"multiline","object":"chat.completion.chunk","model":"actual","choices":[{"index":0,"delta":{"content":"多行"},"finish_reason":"stop"}]})).unwrap();
    let source = format!(
        "{}\r\ndata: [DONE]\r\n\r\n",
        pretty
            .lines()
            .map(|line| format!("data: {line}\r\n"))
            .collect::<String>()
    );
    let mut observer = ChatUsageObserver::new(true);
    assert_eq!(
        observer
            .feed_for_client(b": heartbeat\r\n\r\n", false)
            .unwrap(),
        (false, Vec::new())
    );
    let output = observer
        .feed_for_client(source.as_bytes(), false)
        .unwrap()
        .1
        .concat();
    observer.finish().unwrap();
    let mut client = ChatUsageObserver::new(true);
    client.feed(&output).unwrap();
    client.feed(b"data: [DONE]\n\n").unwrap();
    client.finish().unwrap();
    assert_eq!(client.measurement().actual_model.as_deref(), Some("actual"));
    assert_eq!(client.measurement().usage.output_tokens, None);
}

#[test]
fn chat_stream_forwarding_withholds_partial_errors_and_rejects_truncation_and_large_frames() {
    let error =
        b"data: {\"error\":{\"message\":\"sensitive-upstream-token\",\"code\":\"private\"}}\n\n";
    let mut observer = ChatUsageObserver::new(true);
    for byte in &error[..error.len() - 1] {
        assert!(
            observer
                .feed_for_client(&[*byte], true)
                .unwrap()
                .1
                .is_empty()
        );
    }
    assert_eq!(
        observer.feed_for_client(&error[error.len() - 1..], true),
        Err("upstream_rejected")
    );
    assert_eq!(observer.finish(), Err("parse_failed"));
    let mut observer = ChatUsageObserver::new(true);
    observer
        .feed_for_client(chunk(0, Some("stop"), "partial").as_bytes(), true)
        .unwrap();
    assert_eq!(observer.finish(), Err("parse_failed"));
    let mut observer = ChatUsageObserver::new(true);
    assert_eq!(
        observer.feed_for_client(&vec![b'x'; 1024 * 1024 + 1], false),
        Err("body_too_large")
    );
    assert_eq!(
        ChatUsageObserver::new(false).feed_for_client(b"{}", true),
        Err("parse_failed")
    );
    let mut observer = ChatUsageObserver::new(true);
    let source = format!(
        "{}data: [DONE]\n\ndata: {{\"error\":{{\"message\":\"private\"}}}}\n\n",
        chunk(0, Some("stop"), "ok")
    );
    assert_eq!(
        observer.feed_for_client(source.as_bytes(), true),
        Err("parse_failed")
    );
}

#[test]
fn chat_usage_stream_handles_utf8_crlf_interleaved_choices_and_duplicate_cumulative_usage() {
    let raw = format!(
        ": 心跳\r\n\r\n{}{}{}{}{}{}data: [DONE]\r\n\r\n",
        chunk(0, None, "中文"),
        chunk(1, None, "并行"),
        chunk(1, Some("stop"), ""),
        chunk(0, Some("tool_calls"), ""),
        usage_event(),
        usage_event()
    );
    // 所有传输分割位置均应产生相同的终态和全请求用量，不把重复快照相加。
    for index in 0..=raw.len() {
        let mut observer = ChatUsageObserver::new(true);
        observer.feed(&raw.as_bytes()[..index]).unwrap();
        observer.feed(&raw.as_bytes()[index..]).unwrap();
        observer.finish().unwrap();
        let measured = observer.measurement();
        assert_eq!(measured.actual_model.as_deref(), Some("actual"));
        assert_eq!(
            measured.usage,
            UsageSnapshot {
                input_tokens: Some(7),
                output_tokens: Some(5),
                cache_read_tokens: Some(3),
                cache_write_tokens: Some(0)
            }
        );
        assert!(!measured.unsupported_pricing);
    }
    let mut observer = ChatUsageObserver::new(true);
    assert!(!observer.feed(b": heartbeat\n\n").unwrap());
    assert!(!observer.feed(b"data: {").unwrap());
    assert!(observer.finish().is_err());
}

#[test]
fn chat_usage_rejects_missing_terminal_inconsistent_model_invalid_counts_and_oversized_events() {
    let mut observer = ChatUsageObserver::new(true);
    observer
        .feed(chunk(0, Some("stop"), "").as_bytes())
        .unwrap();
    assert!(observer.finish().is_err());
    observer.feed(b"data: [DONE]\n\n").unwrap();
    observer.finish().unwrap();
    assert!(observer.feed(chunk(0, None, "late").as_bytes()).is_err());
    let mut observer = ChatUsageObserver::new(true);
    observer.feed(chunk(0, None, "").as_bytes()).unwrap();
    assert!(observer.feed(b"data: [DONE]\n\n").is_err());
    let mut observer = ChatUsageObserver::new(true);
    observer.feed(chunk(0, None, "").as_bytes()).unwrap();
    assert!(
        observer
            .feed(
                chunk(0, Some("stop"), "")
                    .replace("actual", "changed")
                    .as_bytes()
            )
            .is_err()
    );
    let mut observer = ChatUsageObserver::new(true);
    assert!(observer.feed(&vec![b'x'; 1024 * 1024 + 1]).is_err());
    for usage in [
        serde_json::json!({"prompt_tokens":1,"completion_tokens":2,"total_tokens":4}),
        serde_json::json!({"prompt_tokens":1,"prompt_tokens_details":{"cached_tokens":2}}),
        serde_json::json!({"prompt_tokens":-1}),
        serde_json::json!({"prompt_tokens":1.5}),
        serde_json::json!({"prompt_tokens":9223372036854775808u64}),
    ] {
        let mut observer = ChatUsageObserver::new(false);
        observer.feed(serde_json::json!({"id":"x","object":"chat.completion","model":"actual","choices":[{"index":0,"message":{},"finish_reason":"stop"}],"usage":usage}).to_string().as_bytes()).unwrap();
        assert!(observer.finish().is_err());
    }
}

#[test]
fn chat_usage_preserves_unknown_missing_breakdowns_and_refuses_complex_prices() {
    for (usage, unsupported) in [
        (
            serde_json::json!({"prompt_tokens":10,"completion_tokens":5}),
            false,
        ),
        (
            serde_json::json!({"prompt_tokens":10,"completion_tokens":5,"prompt_tokens_details":{"cached_tokens":0,"cache_write_tokens":0,"audio_tokens":1}}),
            true,
        ),
        (
            serde_json::json!({"prompt_tokens":10,"completion_tokens":5,"new_charge":12}),
            true,
        ),
    ] {
        let mut observer = ChatUsageObserver::new(false);
        observer.feed(serde_json::json!({"id":"x","object":"chat.completion","model":"actual","choices":[{"index":0,"message":{},"finish_reason":"stop"}],"usage":usage}).to_string().as_bytes()).unwrap();
        observer.finish().unwrap();
        let measured = observer.measurement();
        assert_eq!(measured.unsupported_pricing, unsupported);
        assert_eq!(measured.usage.output_tokens, Some(5));
        if !unsupported {
            assert_eq!(measured.usage.input_tokens, None);
            assert_eq!(measured.usage.cache_read_tokens, None);
            assert_eq!(measured.usage.cache_write_tokens, None);
        }
    }
}

#[test]
fn billing_uses_selected_model_field_fallback_and_persists_an_immutable_price_snapshot() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let provider = ProviderService::save(&database, &create_request("计费 Provider")).unwrap();
    database.transaction(|transaction| {
        transaction.execute("INSERT INTO model_pricing(model_id,display_name,input_price_per_million_nano_usd,output_price_per_million_nano_usd,cache_read_price_per_million_nano_usd,price_source,revision,updated_at) VALUES('model-a','请求模型',1000000,2000000,500000,'user',7,0),('actual','实际模型',3000000,4000000,500000,'imported',9,0)",[])?;
        transaction.execute("UPDATE provider_models SET output_price_per_million_nano_usd=0,revision=revision+1 WHERE provider_id=?1",[provider.provider_id.to_string()])?;
        Ok(())
    }).unwrap();
    let measurement = ResponseMeasurement {
        actual_model: Some("actual".into()),
        usage: UsageSnapshot {
            input_tokens: Some(7),
            output_tokens: Some(4),
            cache_read_tokens: Some(3),
            cache_write_tokens: Some(0),
        },
        unsupported_pricing: false,
    };
    let billing = UsageService::price_attempt(
        &database,
        provider.provider_id,
        "model-a",
        &PricingModelSource::Request,
        measurement.clone(),
    )
    .unwrap();
    assert_eq!(billing.cost_nano_usd, Some(9));
    let snapshot = billing.snapshot.as_ref().unwrap();
    assert_eq!(
        snapshot.provider_override_array,
        [false, true, false, false]
    );
    assert_eq!(snapshot.default_revision, Some(7));
    assert!(snapshot.provider_model_record_id.is_some());
    let response_billing = UsageService::price_attempt(
        &database,
        provider.provider_id,
        "model-a",
        &PricingModelSource::Response,
        measurement.clone(),
    )
    .unwrap();
    assert_eq!(response_billing.cost_nano_usd, Some(39));
    assert_eq!(response_billing.snapshot.unwrap().default_revision, Some(9));
    let unknown = UsageService::price_attempt(
        &database,
        provider.provider_id,
        "model-a",
        &PricingModelSource::Response,
        ResponseMeasurement {
            actual_model: None,
            ..measurement.clone()
        },
    )
    .unwrap();
    assert_eq!(unknown.cost_nano_usd, None);
    assert_eq!(unknown.reason, Some("missing_pricing_model"));
    let attempt_id = Uuid::new_v4();
    database
        .record_routing_attempt(
            attempt_id,
            Uuid::new_v4(),
            &ToolId::Codex,
            provider.provider_id,
            "model-a",
            Some(200),
            10,
            Some(3),
            Some(true),
            None,
            Some(&billing),
            None,
            None,
        )
        .unwrap();
    database.transaction(|transaction| {
        transaction.execute("UPDATE model_pricing SET input_price_per_million_nano_usd=999999999,revision=revision+1",[])?;
        Ok(())
    }).unwrap();
    let connection = database.connection.lock().unwrap();
    let saved:(i64,String,String)=connection.query_row("SELECT cost_nano_usd,pricing_status,pricing_snapshot_json FROM request_logs WHERE attempt_id=?1",[attempt_id.to_string()],|row|Ok((row.get(0)?,row.get(1)?,row.get(2)?))).unwrap();
    assert_eq!(saved.0, 9);
    assert_eq!(saved.1, "priced");
    let snapshot: serde_json::Value = serde_json::from_str(&saved.2).unwrap();
    assert_eq!(snapshot["quote"]["inputPriceNanoUsd"], 1000000);
    assert_eq!(snapshot["quote"]["defaultRevision"], 7);
    assert_eq!(snapshot["pricingModelSource"], "request");
    drop(connection);
    assert_eq!(
        database
            .get_pricing(&PricingQuery {
                provider_id: None,
                model_id: "model-a".into()
            })
            .unwrap()
            .input_price_nano_usd,
        Some(999999999)
    );
    database.connection.lock().unwrap().execute_batch("CREATE TRIGGER reject_billing_update BEFORE UPDATE ON request_logs BEGIN SELECT RAISE(ABORT,'injected'); END").unwrap();
    assert!(
        database
            .record_routing_attempt(
                Uuid::new_v4(),
                Uuid::new_v4(),
                &ToolId::Codex,
                provider.provider_id,
                "model-a",
                Some(200),
                10,
                Some(3),
                Some(true),
                None,
                Some(&billing),
                None,
                None,
            )
            .is_err()
    );
    let connection = database.connection.lock().unwrap();
    assert_eq!(
        connection
            .query_row("SELECT COUNT(*) FROM request_logs", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        1
    );
    assert_eq!(
        connection
            .query_row("SELECT total_requests FROM provider_health", [], |row| row
                .get::<_, i64>(
                0
            ))
            .unwrap(),
        1
    );
}

#[test]
fn billing_amounts_cross_ipc_as_exact_decimal_text_for_logs_summary_and_trend() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    database.transaction(|transaction| {
        transaction.execute("INSERT INTO request_logs(attempt_id,request_id,tool_id,data_source,is_final_attempt,is_success,input_tokens,output_tokens,cache_read_tokens,cache_write_tokens,cost_nano_usd,pricing_status,created_at) VALUES(?1,'exact-price','codex','routing',1,1,0,0,0,0,9007199254740993,'priced',0)",[Uuid::new_v4().to_string()])?;
        Ok(())
    }).unwrap();
    let query = UsageQuery {
        cursor: None,
        limit: 10,
        from_utc: None,
        to_utc: None,
        tool: None,
        provider_id: None,
        model_id: None,
        data_source: None,
    };
    assert_eq!(
        serde_json::to_value(database.usage_summary(&query).unwrap()).unwrap()["costNanoUsd"],
        "9007199254740993"
    );
    assert_eq!(
        serde_json::to_value(database.usage_trend(&query).unwrap()).unwrap()[0]["costNanoUsd"],
        "9007199254740993"
    );
    assert_eq!(
        serde_json::to_value(database.usage_details(&query).unwrap()).unwrap()["items"][0]["costNanoUsd"],
        "9007199254740993"
    );
}
