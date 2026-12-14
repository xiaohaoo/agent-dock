use super::*;
use axum::response::IntoResponse;
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

const PRIVATE_ERROR: &str = "fixture-private-upstream-token";

mod gemini_bridge;
mod gemini_chat_stream;
mod gemini_messages_stream;
mod gemini_native;
mod gemini_native_stream;
mod gemini_request;
mod gemini_responses_stream;
mod gemini_upstream_usage;
mod messages_bridge;
mod messages_native;
mod messages_upstream_usage;
mod obfuscation;
mod responses_bridge;
mod responses_upstream_usage;

fn native_json_body(behavior: &str) -> Vec<u8> {
    let source =
        include_bytes!("../../tests/fixtures/protocols/openai_chat/1/json-policy/response.json");
    let mut value: Value = serde_json::from_slice(source).unwrap();
    match behavior {
        "success" | "slow_json" | "wrong_mime" => return source.to_vec(),
        "exact_limit" => {
            let mut body = source.to_vec();
            body.resize(10 * 1024 * 1024, b' ');
            return body;
        }
        "oversized_json" => return vec![b' '; 10 * 1024 * 1024 + 1],
        "truncated_json" | "wait_json" | "drizzle_json" | "transport_error" => {
            return format!("{{\"private\":\"{PRIVATE_ERROR}").into_bytes();
        }
        "error_json" => value = json!({"error":{"message":PRIVATE_ERROR,"code":"private"}}),
        "embedded_error" => value["error"] = json!({"message":PRIVATE_ERROR}),
        "missing_usage" => {
            value.as_object_mut().unwrap().remove("usage");
        }
        "invalid_identity" => value["id"] = json!("invalid\nidentity"),
        "missing_finish" => value["choices"][0]["finish_reason"] = Value::Null,
        "duplicate_choice" => {
            let choice = value["choices"][0].clone();
            value["choices"].as_array_mut().unwrap().push(choice);
        }
        "invalid_usage" => value["usage"]["total_tokens"] = json!(17),
        "length" => value["choices"][0]["finish_reason"] = json!("length"),
        "tools" => {
            value["choices"][0]["message"]["tool_calls"] = json!([{"id":"call-http","type":"function","function":{"name":"read","arguments":"{\"path\":\"文件\"}"}}]);
            value["choices"][0]["finish_reason"] = json!("tool_calls");
        }
        "primitive_json" => value = json!(["private", PRIVATE_ERROR]),
        _ => panic!("未知JSON夹具：{behavior}"),
    }
    serde_json::to_vec(&value).unwrap()
}

fn event(value: &Value) -> String {
    let header = value
        .get("type")
        .and_then(Value::as_str)
        .map(|kind| format!("event: {kind}\r\n"))
        .unwrap_or_default();
    let body = serde_json::to_string_pretty(value)
        .unwrap()
        .lines()
        .map(|line| format!("data: {line}\r\n"))
        .collect::<String>();
    format!("{header}{body}\r\n")
}

fn upstream_event_list(protocol: &Protocol, behavior: &str) -> Vec<String> {
    if let Some(padding_behavior) = behavior.strip_prefix("obfuscation_") {
        assert_eq!(*protocol, Protocol::OpenaiChat);
        let mut frame_list = upstream_event_list(
            protocol,
            if padding_behavior == "tools" {
                "tools"
            } else {
                "success"
            },
        );
        for (index, frame) in frame_list.iter_mut().enumerate() {
            if frame.contains("[DONE]") {
                continue;
            }
            let body = frame
                .lines()
                .filter_map(|line| line.strip_prefix("data: "))
                .collect::<Vec<_>>()
                .join("\n");
            let mut value: Value = serde_json::from_str(&body).unwrap();
            value["obfuscation"] = match padding_behavior {
                "invalid" => json!({"private": PRIVATE_ERROR}),
                "invalid_late" if index == 2 => json!(false),
                "oversized" => json!("x".repeat(1024 * 1024)),
                _ => json!("opaque-padding"),
            };
            *frame = event(&value);
        }
        return frame_list;
    }
    if behavior == "tools" {
        return responses_bridge::tool_event_list(protocol);
    }
    let has_usage = behavior != "missing_usage";
    let mut event_list = match protocol {
        Protocol::OpenaiChat => {
            let mut event_list = vec![
                event(
                    &json!({"id":"stream-policy","object":"chat.completion.chunk","model":"model-a","choices":[{"index":0,"delta":{"role":"assistant","content":"中文回答"},"finish_reason":null}],"system_fingerprint":"fp_keep"}),
                ),
                event(
                    &json!({"id":"stream-policy","object":"chat.completion.chunk","model":"model-a","choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}),
                ),
            ];
            if has_usage {
                event_list.push(event(&json!({"id":"stream-policy","object":"chat.completion.chunk","model":"model-a","choices":[],"usage":{"prompt_tokens":12,"completion_tokens":4,"total_tokens":16,"prompt_tokens_details":{"cached_tokens":2,"cache_write_tokens":0}}})));
            }
            event_list.push("data: [DONE]\r\n\r\n".into());
            event_list
        }
        Protocol::AnthropicMessages => vec![
            event(
                &json!({"type":"message_start","message":{"id":"stream-policy","type":"message","role":"assistant","model":"model-a","content":[],"usage":if has_usage {json!({"input_tokens":12,"cache_read_input_tokens":0,"cache_creation_input_tokens":0})}else{Value::Null}}}),
            ),
            event(
                &json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
            ),
            event(
                &json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"中文回答"}}),
            ),
            event(&json!({"type":"content_block_stop","index":0})),
            event(
                &json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":if has_usage {json!({"output_tokens":4})}else{Value::Null}}),
            ),
            event(&json!({"type":"message_stop"})),
        ],
        Protocol::OpenaiResponses => {
            let message = json!({"id":"msg-policy","type":"message","role":"assistant","content":[{"type":"output_text","text":"中文回答","annotations":[]}]});
            vec![
                event(
                    &json!({"type":"response.created","response":{"id":"stream-policy","object":"response","model":"model-a","status":"in_progress"}}),
                ),
                event(
                    &json!({"type":"response.output_item.added","output_index":0,"item":{"id":"msg-policy","type":"message","role":"assistant","content":[]}}),
                ),
                event(
                    &json!({"type":"response.output_text.delta","item_id":"msg-policy","output_index":0,"content_index":0,"delta":"中文回答"}),
                ),
                event(&json!({"type":"response.output_item.done","output_index":0,"item":message})),
                event(
                    &json!({"type":"response.completed","response":{"id":"stream-policy","object":"response","model":"model-a","status":"completed","output":[message],"usage":if has_usage {json!({"input_tokens":12,"output_tokens":4,"total_tokens":16})}else{Value::Null}}}),
                ),
            ]
        }
        Protocol::GeminiNative => vec![
            event(
                &json!({"responseId":"stream-policy","modelVersion":"model-a","candidates":[{"content":{"parts":[{"text":"中文回答"}]}}]}),
            ),
            event(
                &json!({"responseId":"stream-policy","modelVersion":"model-a","candidates":[{"content":{"parts":[]},"finishReason":"STOP"}],"usageMetadata":if has_usage {json!({"promptTokenCount":12,"candidatesTokenCount":4,"thoughtsTokenCount":0,"toolUsePromptTokenCount":0,"totalTokenCount":16})}else{Value::Null}}),
            ),
        ],
    };
    if *protocol == Protocol::GeminiNative && !has_usage {
        for frame in &mut event_list {
            let body = frame
                .lines()
                .filter_map(|line| line.strip_prefix("data: "))
                .collect::<Vec<_>>()
                .join("\n");
            let mut value: Value = serde_json::from_str(&body).unwrap();
            value.as_object_mut().unwrap().remove("usageMetadata");
            *frame = event(&value);
        }
    }
    let error = match protocol {
        Protocol::OpenaiChat | Protocol::GeminiNative => {
            event(&json!({"error":{"message":PRIVATE_ERROR,"code":"private"}}))
        }
        _ => event(
            &json!({"type":"error","error":{"message":PRIVATE_ERROR},"message":PRIVATE_ERROR}),
        ),
    };
    match behavior {
        "length" => {
            for frame in &mut event_list {
                *frame = match protocol {
                    Protocol::OpenaiChat => frame.replace("\"stop\"", "\"length\""),
                    Protocol::AnthropicMessages => frame.replace("\"end_turn\"", "\"max_tokens\""),
                    Protocol::GeminiNative => frame.replace("\"STOP\"", "\"MAX_TOKENS\""),
                    _ => unreachable!(),
                };
            }
        }
        "error" => {
            event_list.truncate(1);
            event_list.push(error);
        }
        "truncated" | "heartbeat" | "wait" => event_list.truncate(1),
        "after_done" => event_list.push(error),
        "choice_usage" => {
            let mut value: Value = serde_json::from_str(
                &event_list[1]
                    .lines()
                    .filter_map(|line| line.strip_prefix("data: "))
                    .collect::<Vec<_>>()
                    .join("\n"),
            )
            .unwrap();
            value["usage"] = json!({"prompt_tokens":12,"completion_tokens":4,"total_tokens":16});
            event_list[1] = event(&value);
            event_list.remove(2);
        }
        _ => {}
    }
    event_list
}

struct ActiveStream(Arc<AtomicUsize>);
impl Drop for ActiveStream {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

struct StreamHarness {
    database: Arc<Database>,
    runtime: RoutingRuntime,
    port: u16,
    url: String,
    behavior: Arc<Mutex<String>>,
    request_list: Arc<Mutex<Vec<(String, Value)>>>,
    active_stream_count: Arc<AtomicUsize>,
    shutdown: tokio::sync::oneshot::Sender<()>,
    server: tokio::task::JoinHandle<()>,
    _root: TestRoot,
}

impl StreamHarness {
    async fn new(protocol: Protocol) -> Self {
        Self::new_for_suffix(protocol, "/v1/chat/completions").await
    }

    async fn new_for_suffix(protocol: Protocol, suffix: &str) -> Self {
        let is_responses_bridge = suffix == "/v1/responses";
        let is_messages_native = suffix == "/v1/messages";
        let is_gemini_native = matches!(
            suffix,
            crate::router::protocols::gemini_native::ROUTE_SUFFIX
                | crate::router::protocols::gemini_native::STREAM_ROUTE_SUFFIX
        );
        let root = TestRoot::new();
        let database = Arc::new(Database::open(&root.paths).unwrap());
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let upstream_port = listener.local_addr().unwrap().port();
        let behavior = Arc::new(Mutex::new("success".to_owned()));
        let request_list = Arc::new(Mutex::new(Vec::new()));
        let active_stream_count = Arc::new(AtomicUsize::new(0));
        let server_behavior = behavior.clone();
        let server_request_list = request_list.clone();
        let server_active_count = active_stream_count.clone();
        let server_protocol = protocol.clone();
        let (shutdown, shutdown_receiver) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            let app = axum::Router::new().fallback(
                move |request: axum::http::Request<axum::body::Body>| {
                    let behavior = server_behavior.lock().unwrap().clone();
                    let request_list = server_request_list.clone();
                    let active_count = server_active_count.clone();
                    let protocol = server_protocol.clone();
                    async move {
                        if protocol == Protocol::AnthropicMessages {
                            assert_eq!(request.headers()["anthropic-version"], "2023-06-01");
                        }
                        assert!(!request.headers().contains_key("x-client-private"));
                        assert!(!request.headers().contains_key("x-agent-dock-token"));
                        assert!(
                            request
                                .headers()
                                .get("idempotency-key")
                                .and_then(|value| value.to_str().ok())
                                .is_some_and(|value| Uuid::parse_str(value).is_ok())
                        );
                        let path = request.uri().to_string();
                        let bytes = axum::body::to_bytes(request.into_body(), 1024 * 1024)
                            .await
                            .unwrap();
                        let payload: Value = serde_json::from_slice(&bytes).unwrap();
                        // Gemini在URL的alt=sse中声明流式，不依赖Chat的stream字段。
                        let is_json = match protocol {
                            Protocol::GeminiNative => !path.contains(":streamGenerateContent"),
                            _ => payload["stream"] != true,
                        };
                        request_list.lock().unwrap().push((path, payload));
                        if is_json {
                            let mut source = match protocol {
                                Protocol::OpenaiChat | Protocol::OpenaiResponses | Protocol::AnthropicMessages if is_gemini_native => gemini_bridge::json_body(&protocol, &behavior),
                                Protocol::OpenaiChat if is_messages_native => messages_bridge::json_body(&behavior),
                                Protocol::OpenaiChat => native_json_body(&behavior),
                                Protocol::AnthropicMessages if is_messages_native => messages_native::json_body(&behavior),
                                Protocol::AnthropicMessages if behavior.starts_with("messages_usage_") => messages_upstream_usage::json_body(&behavior),
                                Protocol::AnthropicMessages => serde_json::to_vec(&json!({"id":"json-policy","type":"message","role":"assistant","model":"model-a","content":[{"type":"text","text":"中文回答"}],"stop_reason":"end_turn","usage":if behavior=="missing_usage" {Value::Null} else {json!({"input_tokens":12,"output_tokens":4,"cache_read_input_tokens":0,"cache_creation_input_tokens":0})}})).unwrap(),
                                Protocol::OpenaiResponses if is_messages_native => messages_bridge::responses_json_body(&behavior),
                                Protocol::OpenaiResponses if behavior.starts_with("responses_usage_") => responses_upstream_usage::json_body(&behavior),
                                Protocol::GeminiNative if is_messages_native => messages_bridge::gemini_json_body(&behavior),
                                Protocol::GeminiNative if is_gemini_native => gemini_native::json_body(&behavior),
                                Protocol::GeminiNative if behavior.starts_with("gemini_usage_") => gemini_upstream_usage::json_body(&behavior),
                                Protocol::GeminiNative => serde_json::to_vec(&json!({"responseId":"json-policy","modelVersion":"model-a","candidates":[{"content":{"role":"model","parts":[{"text":"中文回答"}]},"finishReason":"STOP"}],"usageMetadata":if behavior=="missing_usage" {Value::Null} else {json!({"promptTokenCount":12,"candidatesTokenCount":4,"thoughtsTokenCount":0,"toolUsePromptTokenCount":0,"totalTokenCount":16})}})).unwrap(),
                                _ => panic!("未定义的JSON上游"),
                            };
                            if protocol == Protocol::GeminiNative && !is_gemini_native && !is_messages_native && behavior == "missing_usage" {
                                let mut value:Value=serde_json::from_slice(&source).unwrap();
                                value.as_object_mut().unwrap().remove("usageMetadata");
                                source=serde_json::to_vec(&value).unwrap();
                            }
                            if is_responses_bridge && protocol == Protocol::OpenaiChat {
                                let mut value: Value = serde_json::from_slice(&source).unwrap();
                                value["choices"][0]["message"].as_object_mut().unwrap().remove("fixture_extension");
                                source = serde_json::to_vec(&value).unwrap();
                            }
                            if behavior == "length" && protocol != Protocol::OpenaiChat {
                                let mut value: Value = serde_json::from_slice(&source).unwrap();
                                match protocol {
                                    Protocol::OpenaiChat => {}
                                    Protocol::AnthropicMessages => value["stop_reason"] = json!("max_tokens"),
                                    Protocol::GeminiNative => value["candidates"][0]["finishReason"] = json!("MAX_TOKENS"),
                                    Protocol::OpenaiResponses => {}
                                }
                                source = serde_json::to_vec(&value).unwrap();
                            }
                            if behavior == "tools" && protocol != Protocol::OpenaiChat {
                                let mut value: Value = serde_json::from_slice(&source).unwrap();
                                match protocol {
                                    Protocol::OpenaiChat => {}
                                    Protocol::AnthropicMessages => {
                                        value["content"] = json!([{"type":"tool_use","id":"call-http","name":"read","input":{"path":"文件"}}]);
                                        value["stop_reason"] = json!("tool_use");
                                    }
                                    Protocol::GeminiNative => value["candidates"][0]["content"]["parts"] = json!([{"functionCall":{"name":"read","args":{"path":"文件"}}}]),
                                    Protocol::OpenaiResponses => {}
                                }
                                source = serde_json::to_vec(&value).unwrap();
                            }
                            if behavior == "wrong_mime" {
                                return ([("content-type", "text/plain")], source).into_response();
                            }
                            if matches!(
                                behavior.as_str(),
                                "wait_json" | "drizzle_json" | "slow_json"
                            ) {
                                active_count.fetch_add(1, Ordering::SeqCst);
                                let guard = ActiveStream(active_count);
                                let chunk_size = source.len().div_ceil(4);
                                let stream = futures_util::stream::unfold(
                                    (source, 0, guard),
                                    move |(source, offset, guard)| {
                                        let behavior = behavior.clone();
                                        async move {
                                            if behavior == "wait_json" && offset > 0 {
                                                return std::future::pending().await;
                                            }
                                            if behavior != "wait_json" {
                                                tokio::time::sleep(
                                                    std::time::Duration::from_millis(400),
                                                )
                                                .await;
                                            }
                                            if offset >= source.len() {
                                                if behavior == "drizzle_json" {
                                                    return Some((
                                                        Ok::<_, std::io::Error>(vec![b' ']),
                                                        (source, offset, guard),
                                                    ));
                                                }
                                                return None;
                                            }
                                            let end = if behavior == "wait_json" {
                                                source.len()
                                            } else {
                                                (offset + chunk_size).min(source.len())
                                            };
                                            let chunk = source[offset..end].to_vec();
                                            Some((Ok(chunk), (source, end, guard)))
                                        }
                                    },
                                );
                                return (
                                    [("content-type", "application/json; charset=utf-8")],
                                    axum::body::Body::from_stream(stream),
                                )
                                    .into_response();
                            }
                            if behavior == "transport_error" {
                                // 确保上游响应头和部分正文先发送，再模拟传输中断。
                                let stream = futures_util::stream::unfold(0, move |index| {
                                    let source = source.clone();
                                    async move {
                                        match index {
                                            0 => Some((Ok(source), 1)),
                                            1 => {
                                                tokio::time::sleep(
                                                    std::time::Duration::from_millis(50),
                                                )
                                                .await;
                                                Some((Err(std::io::Error::other(PRIVATE_ERROR)), 2))
                                            }
                                            _ => None,
                                        }
                                    }
                                });
                                return (
                                    [("content-type", "application/json")],
                                    axum::body::Body::from_stream(stream),
                                )
                                    .into_response();
                            }
                            // 大正文分块避免在测试夹具中创建数百万个Vec。
                            let chunk_size = if source.len() > 1024 * 1024 {
                                64 * 1024
                            } else {
                                7
                            };
                            let chunk_list: Vec<Result<Vec<u8>, std::io::Error>> = source
                                .chunks(chunk_size)
                                .map(|chunk| Ok(chunk.to_vec()))
                                .collect();
                            return (
                                [("content-type", "application/json")],
                                axum::body::Body::from_stream(futures_util::stream::iter(
                                    chunk_list,
                                )),
                            )
                                .into_response();
                        }
                        if is_gemini_native && matches!(behavior.as_str(), "slow_terminal_eof" | "slow_tools_eof") {
                            let event_list = match protocol {
                                Protocol::OpenaiChat => gemini_chat_stream::event_list(&behavior),
                                Protocol::OpenaiResponses => gemini_responses_stream::event_list(&behavior),
                                Protocol::AnthropicMessages => gemini_messages_stream::event_list(&behavior),
                                _ => gemini_native_stream::event_list(&behavior),
                            };
                            let stream = futures_util::stream::unfold((event_list.into_iter(),0),|(mut event_iterator,index)| async move {
                                if index > 0 {
                                    tokio::time::sleep(std::time::Duration::from_millis(700)).await;
                                }
                                event_iterator.next().map(|frame| (Ok::<_,std::io::Error>(frame),(event_iterator,index+1)))
                            });
                            return ([("content-type","text/event-stream")],axum::body::Body::from_stream(stream)).into_response();
                        }
                        let source = if is_gemini_native && protocol == Protocol::OpenaiChat { gemini_chat_stream::event_list(&behavior) } else if is_gemini_native && protocol == Protocol::OpenaiResponses { gemini_responses_stream::event_list(&behavior) } else if is_gemini_native && protocol == Protocol::AnthropicMessages { gemini_messages_stream::event_list(&behavior) } else if is_messages_native { messages_native::event_list(&behavior) } else if is_gemini_native { gemini_native_stream::event_list(&behavior) } else if behavior.starts_with("gemini_usage_") { gemini_upstream_usage::event_list(&behavior) } else if behavior.starts_with("responses_usage_") { responses_upstream_usage::event_list(&behavior) } else if behavior.starts_with("messages_usage_") { messages_upstream_usage::event_list(&behavior) } else { upstream_event_list(&protocol, &behavior) }.concat();
                        if matches!(behavior.as_str(), "heartbeat" | "wait" | "after_terminal_wait" | "messages_usage_heartbeat" | "messages_usage_wait" | "messages_usage_after_terminal_wait" | "responses_usage_heartbeat" | "responses_usage_wait" | "responses_usage_after_terminal_wait" | "gemini_usage_heartbeat" | "gemini_usage_wait" | "gemini_usage_after_terminal_wait") {
                            active_count.fetch_add(1, Ordering::SeqCst);
                            let guard = ActiveStream(active_count);
                            let stream = futures_util::stream::unfold(
                                (Some(source), guard),
                                move |(first, guard)| {
                            let is_heartbeat = matches!(behavior.as_str(), "heartbeat" | "messages_usage_heartbeat" | "responses_usage_heartbeat" | "gemini_usage_heartbeat");
                                    async move {
                                        if let Some(first) = first {
                                            return Some((
                                                Ok::<_, std::io::Error>(first),
                                                (None, guard),
                                            ));
                                        }
                                        if is_heartbeat {
                                            tokio::time::sleep(std::time::Duration::from_millis(
                                                100,
                                            ))
                                            .await;
                                            Some((Ok(": heartbeat\r\n\r\n".into()), (None, guard)))
                                        } else {
                                            std::future::pending().await
                                        }
                                    }
                                },
                            );
                            return (
                                [("content-type", "text/event-stream")],
                                axum::body::Body::from_stream(stream),
                            )
                                .into_response();
                        }
                        let chunk_list: Vec<Result<Vec<u8>, std::io::Error>> = source
                            .as_bytes()
                            .chunks(if source.len() > 1024*1024 {64*1024} else {7})
                            .map(|chunk| Ok(chunk.to_vec()))
                            .collect();
                        (
                            [("content-type", "text/event-stream")],
                            axum::body::Body::from_stream(futures_util::stream::iter(chunk_list)),
                        )
                            .into_response()
                    }
                },
            );
            axum::serve(listener, app)
                .with_graceful_shutdown(async {
                    let _ = shutdown_receiver.await;
                })
                .await
                .unwrap();
        });
        let mut request = create_request("Chat流式隔离上游");
        request.patch.protocol = protocol;
        request.patch.auth_type = AuthType::None;
        request.patch.base_url = format!("http://127.0.0.1:{upstream_port}");
        let provider = ProviderService::save(&database, &request).unwrap();
        let mut fallback_request = create_request("Chat流式隔离后备上游");
        fallback_request.patch.protocol = request.patch.protocol.clone();
        fallback_request.patch.auth_type = AuthType::None;
        fallback_request.patch.base_url = request.patch.base_url.clone();
        let fallback_provider = ProviderService::save(&database, &fallback_request).unwrap();
        database.transaction(|transaction|{
            // 只向隔离夹具授予路由资格，不改变生产门禁。
            transaction.execute("UPDATE providers SET route_eligibility='allowed',verification_state='verified' WHERE id IN (?1,?2)",rusqlite::params![provider.provider_id.to_string(),fallback_provider.provider_id.to_string()])?;
            transaction.execute("INSERT INTO tool_bindings(tool_id,mode,updated_at) VALUES('codex','routing',0)",[])?;
            transaction.execute("INSERT INTO routing_members(tool_id,provider_id,member_type) VALUES('codex',?1,'failover'),('codex',?2,'failover')",rusqlite::params![provider.provider_id.to_string(),fallback_provider.provider_id.to_string()])?;
            transaction.execute("INSERT INTO routing_configs(tool_id,max_attempts,failover_enabled,first_byte_timeout_seconds,idle_timeout_seconds,request_timeout_seconds,updated_at) VALUES('codex',3,1,2,1,10,0)",[])?;
            transaction.execute("INSERT INTO route_credentials(tool_id,auth_mode,updated_at) VALUES('codex','loopback_untrusted',0)",[])?;
            Ok(())
        }).unwrap();
        provider_network::permit_fixture_loopback(&database);
        let contract_text = include_str!("../../contracts/fixtures/routing_loopback_test.toml")
            .replace("/v1/chat/completions", suffix)
            .replace(
                "replay_policy = \"never\"",
                "replay_policy = \"idempotency_key\"",
            )
            .replace(
                "idempotency_header = \"\"",
                "idempotency_header = \"Idempotency-Key\"",
            );
        let runtime = RoutingRuntime::with_dependencies(
            database.clone(),
            Arc::new(MemoryCredentialStore(Mutex::new(HashMap::new()))),
        )
        .with_test_contracts(vec![contract::ToolContract::parse(&contract_text).unwrap()]);
        let probe = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = probe.local_addr().unwrap().port();
        drop(probe);
        runtime.start(port).await.unwrap();
        Self {
            database,
            runtime,
            port,
            url: format!("http://127.0.0.1:{port}/agent-dock/codex{suffix}"),
            behavior,
            request_list,
            active_stream_count,
            shutdown,
            server,
            _root: root,
        }
    }
    fn payload() -> Value {
        serde_json::from_str(include_str!(
            "../../tests/fixtures/protocols/openai_chat/1/stream-policy/input.json"
        ))
        .unwrap()
    }
    fn post(&self, payload: &Value) -> reqwest::RequestBuilder {
        reqwest::Client::builder()
            .no_proxy()
            .timeout(std::time::Duration::from_secs(8))
            .build()
            .unwrap()
            .post(&self.url)
            .header("x-client-private", "do-not-forward")
            .json(payload)
    }
    async fn close(self) {
        self.runtime.stop(self.port).await.unwrap();
        for _ in 0..100 {
            if self.active_stream_count.load(Ordering::SeqCst) == 0 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(
            self.active_stream_count.load(Ordering::SeqCst),
            0,
            "取消或停服必须释放实际上游流"
        );
        let _ = self.shutdown.send(());
        tokio::time::timeout(std::time::Duration::from_secs(3), self.server)
            .await
            .unwrap()
            .unwrap();
    }
}

fn client_event_list(body: &str) -> Vec<Value> {
    body.split("\n\n")
        .map(|event| {
            event
                .lines()
                .filter_map(|line| line.strip_prefix("data: "))
                .collect::<Vec<_>>()
                .join("\n")
        })
        .filter(|data| !data.is_empty() && data != "[DONE]")
        .map(|data| serde_json::from_str(&data).unwrap())
        .collect()
}

#[tokio::test]
async fn chat_json_waits_for_validation_preserves_raw_bytes_and_missing_usage_with_inclusive_limit()
{
    let harness = StreamHarness::new(Protocol::OpenaiChat).await;
    let payload =
        json!({"model":"model-a","messages":[{"role":"user","content":"hello"}],"stream":false});
    for behavior in ["success", "missing_usage", "exact_limit", "slow_json"] {
        *harness.behavior.lock().unwrap() = behavior.into();
        let response = harness.post(&payload).send().await.unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::OK, "{behavior}");
        assert_eq!(response.headers()["content-type"], "application/json");
        let body = response.bytes().await.unwrap();
        assert_eq!(
            body.as_ref(),
            native_json_body(behavior),
            "{behavior}必须保留原始字节"
        );
    }
    harness.runtime.stop(harness.port).await.unwrap();
    {
        let connection = harness.database.connection.lock().unwrap();
        let known: u64 = connection.query_row("SELECT COUNT(*) FROM request_logs WHERE is_success=1 AND request_outcome='success' AND requested_model='model-a' AND actual_model='model-a-actual' AND input_tokens=10 AND output_tokens=4 AND cache_read_tokens=2",[],|row| row.get(0)).unwrap();
        assert_eq!(known, 3);
        let unknown: u64 = connection.query_row("SELECT COUNT(*) FROM request_logs WHERE is_success=1 AND actual_model='model-a-actual' AND input_tokens IS NULL AND output_tokens IS NULL AND cost_nano_usd IS NULL",[],|row|row.get(0)).unwrap();
        assert_eq!(unknown, 1);
    }
    assert_eq!(harness.request_list.lock().unwrap().len(), 4);
    harness.close().await;
}

#[tokio::test]
async fn chat_json_rejects_invalid_bodies_before_success_and_never_retries_responded_upstream() {
    let harness = StreamHarness::new(Protocol::OpenaiChat).await;
    // 未指定stream仍采用相同的非流式边界。
    let payload = json!({"model":"model-a","messages":[]});
    let behavior_list = [
        ("truncated_json", "parse_failed"),
        ("primitive_json", "parse_failed"),
        ("error_json", "upstream_rejected"),
        ("embedded_error", "upstream_rejected"),
        ("invalid_identity", "parse_failed"),
        ("missing_finish", "parse_failed"),
        ("duplicate_choice", "parse_failed"),
        ("invalid_usage", "parse_failed"),
        ("oversized_json", "body_too_large"),
        ("wrong_mime", "unsupported_format"),
    ];
    for (index, (behavior, code)) in behavior_list.iter().enumerate() {
        *harness.behavior.lock().unwrap() = (*behavior).into();
        let response = harness.post(&payload).send().await.unwrap();
        assert_eq!(
            response.status(),
            reqwest::StatusCode::BAD_GATEWAY,
            "{behavior}"
        );
        let body = response.text().await.unwrap();
        assert!(!body.contains(PRIVATE_ERROR) && !body.contains("中文回答"));
        let error: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(error["error"]["code"], *code, "{behavior}");
        assert!(Uuid::parse_str(error["error"]["request_id"].as_str().unwrap()).is_ok());
        assert_eq!(
            harness.request_list.lock().unwrap().len(),
            index + 1,
            "尚未向客户端发头也不得重试已响应上游"
        );
    }
    harness.runtime.stop(harness.port).await.unwrap();
    {
        let connection = harness.database.connection.lock().unwrap();
        let failed: u64 = connection.query_row("SELECT COUNT(*) FROM request_logs WHERE is_success=0 AND request_outcome='failure' AND attempt_number=1 AND is_final_attempt=1 AND output_tokens IS NULL AND cost_nano_usd IS NULL",[],|row|row.get(0)).unwrap();
        assert_eq!(failed, behavior_list.len() as u64);
        let leaked: u64 = connection.query_row("SELECT COUNT(*) FROM request_logs WHERE error_code LIKE '%fixture-private%' OR error_summary LIKE '%fixture-private%' OR pricing_snapshot_json LIKE '%fixture-private%'",[],|row|row.get(0)).unwrap();
        assert_eq!(leaked, 0);
    }
    harness.close().await;
}

#[tokio::test]
async fn chat_json_idle_total_timeout_transport_cancel_and_shutdown_keep_unknown_outcome_and_release_body()
 {
    let harness = StreamHarness::new(Protocol::OpenaiChat).await;
    let payload = json!({"model":"model-a","messages":[]});
    harness
        .database
        .transaction(|transaction| {
            transaction.execute(
                "UPDATE routing_configs SET request_timeout_seconds=3 WHERE tool_id='codex'",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    for behavior in ["wait_json", "drizzle_json", "transport_error"] {
        *harness.behavior.lock().unwrap() = behavior.into();
        let started_at = std::time::Instant::now();
        let response = harness.post(&payload).send().await.unwrap();
        assert_eq!(
            response.status(),
            reqwest::StatusCode::GATEWAY_TIMEOUT,
            "{behavior}"
        );
        let body = response.text().await.unwrap();
        assert!(body.contains("upstream_result_unknown") && !body.contains(PRIVATE_ERROR));
        if behavior == "drizzle_json" {
            assert!(
                started_at.elapsed() >= std::time::Duration::from_millis(2500),
                "有进度不能在空闲1秒时误报，但总预算仍须截止"
            );
        }
    }
    *harness.behavior.lock().unwrap() = "wait_json".into();
    let request = harness.post(&payload);
    let cancelled = tokio::spawn(async move { request.send().await });
    for _ in 0..100 {
        if harness.active_stream_count.load(Ordering::SeqCst) == 1 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(harness.active_stream_count.load(Ordering::SeqCst), 1);
    assert!(
        !cancelled.is_finished(),
        "未完成JSON不能提前发布响应头或正文"
    );
    cancelled.abort();
    assert!(cancelled.await.unwrap_err().is_cancelled());
    for _ in 0..100 {
        if harness.active_stream_count.load(Ordering::SeqCst) == 0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(
        harness.active_stream_count.load(Ordering::SeqCst),
        0,
        "客户端取消应释放上游"
    );
    let request = harness.post(&payload);
    let stopped = tokio::spawn(async move { request.send().await });
    for _ in 0..100 {
        if harness.active_stream_count.load(Ordering::SeqCst) == 1 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(harness.active_stream_count.load(Ordering::SeqCst), 1);
    harness.runtime.stop(harness.port).await.unwrap();
    let response = stopped.await.unwrap().unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::SERVICE_UNAVAILABLE);
    assert!(response.text().await.unwrap().contains("cancelled"));
    {
        let connection = harness.database.connection.lock().unwrap();
        let unknown: u64 = connection.query_row("SELECT COUNT(*) FROM request_logs WHERE is_success IS NULL AND request_outcome='unknown' AND error_code='upstream_result_unknown' AND attempt_number=1",[],|row|row.get(0)).unwrap();
        assert_eq!(unknown, 3);
        let cancelled: u64 = connection.query_row("SELECT COUNT(*) FROM request_logs WHERE is_success IS NULL AND request_outcome='cancelled' AND error_code='cancelled' AND attempt_number=1",[],|row|row.get(0)).unwrap();
        assert_eq!(cancelled, 2);
    }
    assert_eq!(harness.request_list.lock().unwrap().len(), 5);
    harness.close().await;
}

#[tokio::test]
async fn chat_stream_four_upstreams_honor_usage_options_and_keep_internal_measurement() {
    let expected: Value = serde_json::from_str(include_str!(
        "../../tests/fixtures/protocols/openai_chat/1/stream-policy/expected_projection.json"
    ))
    .unwrap();
    for protocol in [
        Protocol::OpenaiChat,
        Protocol::AnthropicMessages,
        Protocol::OpenaiResponses,
        Protocol::GeminiNative,
    ] {
        let harness = StreamHarness::new(protocol.clone()).await;
        for option in [
            None,
            Some(Value::Null),
            Some(json!({})),
            Some(json!({"include_usage":false})),
            Some(json!({"include_usage":true})),
        ] {
            let mut payload = StreamHarness::payload();
            let include_usage = option
                .as_ref()
                .and_then(|option| option.get("include_usage"))
                .and_then(Value::as_bool)
                == Some(true);
            if let Some(option) = option {
                payload["stream_options"] = option;
            } else {
                payload.as_object_mut().unwrap().remove("stream_options");
            }
            let response = harness.post(&payload).send().await.unwrap();
            assert_eq!(response.status(), reqwest::StatusCode::OK);
            let body = response.text().await.unwrap();
            assert_eq!(
                body.matches("[DONE]").count(),
                expected["successDoneCount"].as_u64().unwrap() as usize
            );
            assert_eq!(
                body.matches(expected["content"].as_str().unwrap()).count(),
                1
            );
            let value_list = client_event_list(&body);
            let usage_list: Vec<_> = value_list
                .iter()
                .filter(|value| value.get("usage").is_some_and(|usage| !usage.is_null()))
                .collect();
            assert_eq!(usage_list.len(), usize::from(include_usage));
            if include_usage {
                assert_eq!(usage_list[0]["choices"], expected["usageChoiceList"]);
                assert_eq!(
                    usage_list[0]["usage"]["prompt_tokens"],
                    expected["promptTokens"]
                );
                assert_eq!(
                    usage_list[0]["usage"]["completion_tokens"],
                    expected["completionTokens"]
                );
                assert!(
                    value_list
                        .iter()
                        .filter(|value| value
                            .get("choices")
                            .and_then(Value::as_array)
                            .is_some_and(|list| !list.is_empty()))
                        .all(|value| value.get("usage") == Some(&Value::Null))
                );
            }
            let (path, upstream) = harness.request_list.lock().unwrap().last().unwrap().clone();
            assert_eq!(
                path,
                crate::router::protocols::adapters::upstream_path_for_stream(
                    &protocol, "model-a", true
                )
            );
            if protocol == Protocol::OpenaiChat {
                assert_eq!(upstream, payload);
                assert!(body.contains("fp_keep"));
            } else {
                assert!(upstream.get("stream_options").is_none());
            }
        }
        for patch in [
            json!({"stream_options":{"include_usage":"true"}}),
            json!({"stream_options":{"unknown":true}}),
            json!({"stream":false}),
            json!({"stream_options":[]}),
        ] {
            let mut payload = StreamHarness::payload();
            payload
                .as_object_mut()
                .unwrap()
                .extend(patch.as_object().unwrap().clone());
            assert_eq!(
                harness.post(&payload).send().await.unwrap().status(),
                reqwest::StatusCode::BAD_REQUEST
            );
        }
        assert_eq!(
            harness.request_list.lock().unwrap().len(),
            5,
            "非法选项不得发送到上游"
        );
        if protocol != Protocol::OpenaiChat {
            let mut payload = StreamHarness::payload();
            payload["stream_options"]["include_obfuscation"] = json!(false);
            assert!(
                !harness
                    .post(&payload)
                    .send()
                    .await
                    .unwrap()
                    .status()
                    .is_success()
            );
            assert_eq!(harness.request_list.lock().unwrap().len(), 5);
        }
        *harness.behavior.lock().unwrap() = "missing_usage".into();
        let body = harness
            .post(&StreamHarness::payload())
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert!(body.contains("[DONE]"));
        assert!(
            client_event_list(&body)
                .iter()
                .all(|value| value.get("usage").is_none_or(Value::is_null))
        );
        harness.runtime.stop(harness.port).await.unwrap();
        {
            let connection = harness.database.connection.lock().unwrap();
            let count:u64=connection.query_row("SELECT COUNT(*) FROM request_logs WHERE is_success=1 AND actual_model='model-a' AND output_tokens=4",[],|row|row.get(0)).unwrap();
            assert_eq!(count, 5, "客户端用量开关不得改变内部用量");
            let missing:u64=connection.query_row("SELECT COUNT(*) FROM request_logs WHERE is_success=1 AND output_tokens IS NULL",[],|row|row.get(0)).unwrap();
            assert_eq!(missing, 1);
            let expected_cache = match protocol {
                Protocol::OpenaiChat => Some(2),
                Protocol::AnthropicMessages => Some(0),
                _ => None,
            };
            let cache: Option<u64> = connection
                .query_row(
                    "SELECT cache_read_tokens FROM request_logs WHERE output_tokens=4 LIMIT 1",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(cache, expected_cache);
        }
        harness.close().await;
    }
}

#[tokio::test]
async fn chat_stream_failures_emit_redacted_errors_without_done_or_retries_across_four_upstreams() {
    for protocol in [
        Protocol::OpenaiChat,
        Protocol::AnthropicMessages,
        Protocol::OpenaiResponses,
        Protocol::GeminiNative,
    ] {
        let harness = StreamHarness::new(protocol).await;
        for (index, behavior) in ["error", "truncated", "after_done"].into_iter().enumerate() {
            *harness.behavior.lock().unwrap() = behavior.into();
            let response = harness
                .post(&StreamHarness::payload())
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), reqwest::StatusCode::OK);
            let body = response.text().await.unwrap();
            assert!(!body.contains("[DONE]") && !body.contains(PRIVATE_ERROR));
            let value_list = client_event_list(&body);
            let error_list: Vec<_> = value_list
                .iter()
                .filter(|value| value.get("error").is_some())
                .collect();
            assert_eq!(error_list.len(), 1);
            assert_eq!(error_list[0]["error"]["type"], "agent_dock_error");
            assert_eq!(error_list[0]["error"]["message"], "路由响应未完整完成");
            assert!(error_list[0]["error"]["code"].as_str().is_some());
            assert!(Uuid::parse_str(error_list[0]["request_id"].as_str().unwrap()).is_ok());
            assert_eq!(
                harness.request_list.lock().unwrap().len(),
                index + 1,
                "发出响应后不重试"
            );
        }
        harness.runtime.stop(harness.port).await.unwrap();
        {
            let connection = harness.database.connection.lock().unwrap();
            let failed:u64=connection.query_row("SELECT COUNT(*) FROM request_logs WHERE is_success=0 AND error_code IS NOT NULL AND request_outcome='failure'",[],|row|row.get(0)).unwrap();
            assert_eq!(failed, 3);
            let leaked:u64=connection.query_row("SELECT COUNT(*) FROM request_logs WHERE error_code LIKE '%fixture-private%' OR error_summary LIKE '%fixture-private%' OR pricing_snapshot_json LIKE '%fixture-private%'",[],|row|row.get(0)).unwrap();
            assert_eq!(leaked, 0);
        }
        harness.close().await;
    }
}

#[tokio::test]
async fn chat_stream_heartbeat_timeout_client_cancel_and_shutdown_release_upstream_and_log_unknown()
{
    for protocol in [
        Protocol::OpenaiChat,
        Protocol::AnthropicMessages,
        Protocol::OpenaiResponses,
        Protocol::GeminiNative,
    ] {
        let harness = StreamHarness::new(protocol).await;
        *harness.behavior.lock().unwrap() = "heartbeat".into();
        let body = harness
            .post(&StreamHarness::payload())
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert!(body.contains("upstream_result_unknown") && !body.contains("[DONE]"));
        *harness.behavior.lock().unwrap() = "wait".into();
        let mut cancelled = harness
            .post(&StreamHarness::payload())
            .send()
            .await
            .unwrap();
        assert!(cancelled.chunk().await.unwrap().is_some());
        drop(cancelled);
        for _ in 0..100 {
            let cancelled_count: u64 = harness
                .database
                .connection
                .lock()
                .unwrap()
                .query_row(
                    "SELECT COUNT(*) FROM request_logs WHERE error_code='cancelled'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            if cancelled_count == 1 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let mut stopped = harness
            .post(&StreamHarness::payload())
            .send()
            .await
            .unwrap();
        assert!(stopped.chunk().await.unwrap().is_some());
        harness.runtime.stop(harness.port).await.unwrap();
        let body = stopped.text().await.unwrap();
        assert!(body.contains("cancelled") && !body.contains("[DONE]"));
        {
            let connection = harness.database.connection.lock().unwrap();
            let unknown:u64=connection.query_row("SELECT COUNT(*) FROM request_logs WHERE is_success IS NULL AND request_outcome IN ('unknown','cancelled')",[],|row|row.get(0)).unwrap();
            assert_eq!(unknown, 3);
            let cancelled: u64 = connection
                .query_row(
                    "SELECT COUNT(*) FROM request_logs WHERE error_code='cancelled'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(cancelled, 2);
        }
        assert_eq!(harness.request_list.lock().unwrap().len(), 3);
        harness.close().await;
    }
}
