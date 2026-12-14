use super::*;
use crate::{
    application::route_token_service::RouteTokenService,
    domain::{credential::CredentialRef, route_token::RouteTokenWriteRequest},
    platform::credential::generate_route_token,
    router::protocols::openai_responses::{ResponsesUsageObserver, validate_request},
};
use serde_json::{Value, json};
use std::sync::Arc;

const FIXTURE_SECRET: &str = "fixture-sensitive-upstream-error";
fn completed() -> Value {
    json!({"id":"resp_fixture","object":"response","model":"actual-model","status":"completed","output":[{"id":"msg_fixture","type":"message","role":"assistant","content":[{"type":"output_text","text":"原生路由回答","annotations":[]}]}],"usage":{"input_tokens":10,"input_tokens_details":{"cached_tokens":4},"output_tokens":3,"output_tokens_details":{"reasoning_tokens":2},"total_tokens":13}})
}
fn created() -> Value {
    let mut value = completed();
    value["status"] = json!("in_progress");
    value["output"] = json!([]);
    value["usage"] = Value::Null;
    json!({"type":"response.created","response":value})
}
fn event(value: &Value) -> String {
    format!(
        "event: {}\ndata: {value}\n\n",
        value["type"].as_str().unwrap()
    )
}

#[test]
fn responses_request_requires_stateless_input_and_preserves_native_semantics() {
    for input in [
        json!("hello"),
        json!([]),
        json!([{"type":"reasoning","encrypted_content":"opaque"},{"type":"function_call","call_id":"a","name":"read","arguments":"{}"},{"type":"function_call_output","call_id":"a","output":"ok"}]),
    ] {
        assert!(validate_request(&json!({"model":"m","input":input,"stream":true,"store":false,"include":["reasoning.encrypted_content"]})).is_ok());
    }
    for invalid in [
        json!({}),
        json!({"model":"m","input":null}),
        json!({"model":"m","input":[],"stream":1}),
        json!({"model":"\nm","input":[]}),
    ] {
        assert_eq!(validate_request(&invalid), Err("invalid_input"));
    }
    for patch in [
        json!({"background":true}),
        json!({"previous_response_id":"resp_old"}),
        json!({"conversation":"conv_old"}),
        json!({"input":[{"type":"item_reference","id":"item_old"}]}),
    ] {
        let mut value = json!({"model":"m","input":[]});
        value
            .as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        assert_eq!(validate_request(&value), Err("unsupported_format"));
    }
}

#[test]
fn responses_usage_deducts_cache_once_and_includes_reasoning_in_output() {
    let mut observer = ResponsesUsageObserver::default();
    observer.observe_json(&completed()).unwrap();
    let measurement = observer.measurement();
    assert_eq!(measurement.actual_model.as_deref(), Some("actual-model"));
    assert_eq!(measurement.usage.input_tokens, Some(6));
    assert_eq!(measurement.usage.cache_read_tokens, Some(4));
    assert_eq!(measurement.usage.output_tokens, Some(3));
    assert_eq!(measurement.usage.cache_write_tokens, Some(0));
    assert!(!measurement.unsupported_pricing);
}

#[test]
fn responses_missing_usage_or_cache_remains_unknown_and_extra_pricing_is_not_inferred() {
    for usage in [
        Value::Null,
        json!({"input_tokens":10,"output_tokens":3,"total_tokens":13}),
    ] {
        let mut value = completed();
        value["usage"] = usage;
        let mut observer = ResponsesUsageObserver::default();
        observer.observe_json(&value).unwrap();
        assert_eq!(observer.measurement().usage.input_tokens, None);
        assert_eq!(observer.measurement().usage.cache_read_tokens, None);
    }
    for patch in [
        json!({"service_tier":"priority"}),
        json!({"usage":{"input_tokens":10,"input_tokens_details":{"cached_tokens":0,"image_tokens":2},"output_tokens":3,"total_tokens":13}}),
        json!({"output":[{"type":"web_search_call"}]}),
    ] {
        let mut value = completed();
        value
            .as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        let mut observer = ResponsesUsageObserver::default();
        observer.observe_json(&value).unwrap();
        assert!(observer.measurement().unsupported_pricing);
    }
}

#[test]
fn responses_invalid_usage_numbers_totals_and_subcategories_fail_closed() {
    for usage in [
        json!({"input_tokens":-1}),
        json!({"input_tokens":1.5}),
        json!({"input_tokens":u64::MAX}),
        json!({"input_tokens":10,"output_tokens":3,"total_tokens":14}),
        json!({"input_tokens":10,"input_tokens_details":{"cached_tokens":11}}),
        json!({"output_tokens":3,"output_tokens_details":{"reasoning_tokens":4}}),
    ] {
        let mut value = completed();
        value["usage"] = usage;
        assert_eq!(
            ResponsesUsageObserver::default().observe_json(&value),
            Err("parse_failed")
        );
    }
}

#[test]
fn responses_stream_handles_fragmented_utf8_crlf_and_interleaved_items_without_rebuilding() {
    let item_list = vec![
        created(),
        json!({"type":"response.output_item.added","output_index":0,"item":{"id":"a","type":"function_call","call_id":"call-a","name":"read","arguments":""}}),
        json!({"type":"response.output_item.added","output_index":1,"item":{"id":"b","type":"reasoning","encrypted_content":"opaque"}}),
        json!({"type":"response.function_call_arguments.delta","item_id":"a","output_index":0,"delta":"{\"path\":\"中文\"}"}),
        json!({"type":"response.reasoning_summary_text.delta","item_id":"b","output_index":1,"summary_index":0,"delta":"推理"}),
        json!({"type":"response.completed","response":completed()}),
    ];
    let raw = item_list
        .iter()
        .map(event)
        .collect::<String>()
        .replace('\n', "\r\n");
    let mut observer = ResponsesUsageObserver::default();
    let mut output_list = Vec::new();
    assert!(observer.feed(b": heartbeat\r\n\r\n").unwrap().is_empty());
    for byte in raw.as_bytes() {
        output_list.extend(observer.feed(&[*byte]).unwrap());
    }
    observer.finish().unwrap();
    let decoded_list: Vec<Value> = output_list
        .iter()
        .map(|bytes| {
            let frame = std::str::from_utf8(bytes).unwrap();
            serde_json::from_str(
                frame
                    .lines()
                    .find_map(|line| line.strip_prefix("data: "))
                    .unwrap(),
            )
            .unwrap()
        })
        .collect();
    assert_eq!(decoded_list, item_list);
    assert_eq!(observer.measurement().usage.output_tokens, Some(3));
}

#[test]
fn responses_stream_requires_matching_identity_event_type_sequence_and_terminal() {
    for mutation in [
        "id",
        "model",
        "status",
        "sequence",
        "event_name",
        "after_terminal",
        "missing_terminal",
    ] {
        let mut observer = ResponsesUsageObserver::default();
        let mut first = created();
        first["sequence_number"] = json!(1);
        observer.feed(event(&first).as_bytes()).unwrap();
        let mut terminal =
            json!({"type":"response.completed","sequence_number":2,"response":completed()});
        match mutation {
            "id" => terminal["response"]["id"] = json!("different"),
            "model" => terminal["response"]["model"] = json!("different"),
            "status" => terminal["response"]["status"] = json!("in_progress"),
            "sequence" => terminal["sequence_number"] = json!(1),
            "event_name" => {
                assert_eq!(
                    observer
                        .feed(format!("event: response.failed\ndata: {terminal}\n\n").as_bytes()),
                    Err("parse_failed")
                );
                continue;
            }
            "after_terminal" => {
                observer.feed(event(&terminal).as_bytes()).unwrap();
                assert_eq!(observer.feed(event(&first).as_bytes()), Err("parse_failed"));
                continue;
            }
            _ => {
                assert_eq!(observer.finish(), Err("parse_failed"));
                continue;
            }
        }
        assert_eq!(
            observer.feed(event(&terminal).as_bytes()),
            Err("parse_failed")
        );
    }
    assert!(
        ResponsesUsageObserver::default()
            .feed(event(&json!({"type":"response.output_text.delta","delta":"orphan"})).as_bytes())
            .is_err()
    );
}

#[test]
fn responses_stream_withholds_partial_error_and_preserves_known_failure_usage() {
    let mut observer = ResponsesUsageObserver::default();
    observer.feed(event(&created()).as_bytes()).unwrap();
    let raw =
        event(&json!({"type":"error","message":FIXTURE_SECRET,"code":"upstream-private-code"}));
    for byte in &raw.as_bytes()[..raw.len() - 1] {
        assert!(observer.feed(&[*byte]).unwrap().is_empty());
    }
    assert_eq!(
        observer.feed(&raw.as_bytes()[raw.len() - 1..]),
        Err("upstream_rejected")
    );
    let mut observer = ResponsesUsageObserver::default();
    observer.feed(event(&created()).as_bytes()).unwrap();
    assert_eq!(
        observer.feed(
            event(&json!({"type":"response.unknown_error","message":FIXTURE_SECRET})).as_bytes()
        ),
        Err("unsupported_format")
    );
    for kind in ["response.created", "response.in_progress"] {
        let mut observer = ResponsesUsageObserver::default();
        if kind != "response.created" {
            observer.feed(event(&created()).as_bytes()).unwrap();
        }
        let mut value = created();
        value["type"] = json!(kind);
        value["response"]["error"] = json!({"message":FIXTURE_SECRET});
        assert_eq!(
            observer.feed(event(&value).as_bytes()),
            Err("upstream_rejected")
        );
    }
    for status in ["failed", "incomplete"] {
        let mut value = completed();
        value["status"] = json!(status);
        value["error"] = json!({"message":FIXTURE_SECRET});
        let mut observer = ResponsesUsageObserver::default();
        assert_eq!(observer.observe_json(&value), Err("upstream_rejected"));
        assert_eq!(observer.measurement().usage.input_tokens, Some(6));
    }
}

#[test]
fn responses_stream_has_bounded_frames_and_truncated_frames_never_become_success() {
    let mut observer = ResponsesUsageObserver::default();
    assert_eq!(
        observer.feed(&vec![b'x'; 1024 * 1024 + 1]),
        Err("body_too_large")
    );
    let mut observer = ResponsesUsageObserver::default();
    let raw = event(&created());
    observer.feed(&raw.as_bytes()[..raw.len() - 1]).unwrap();
    assert_eq!(observer.finish(), Err("parse_failed"));
}

struct ResponsesHarness {
    database: Arc<Database>,
    store: Arc<dyn CredentialStore>,
    runtime: RoutingRuntime,
    root: TestRoot,
    port: u16,
    url: String,
    behavior: Arc<Mutex<String>>,
    payload_list: Arc<Mutex<Vec<Value>>>,
    upstream_auth_list: Arc<Mutex<Vec<bool>>>,
    route_reference: CredentialRef,
    provider_reference: CredentialRef,
    shutdown: tokio::sync::oneshot::Sender<()>,
    server: tokio::task::JoinHandle<()>,
}

impl ResponsesHarness {
    async fn new(bearer: bool, production: bool, store: Arc<dyn CredentialStore>) -> Self {
        let root = TestRoot::new();
        let database = Arc::new(Database::open(&root.paths).unwrap());
        RouteTokenService::prepare(
            &database,
            store.as_ref(),
            &RouteTokenWriteRequest {
                operation_id: Uuid::new_v4(),
                tool_id: ToolId::Codex,
                expected_revision: None,
                confirm: true,
            },
        )
        .unwrap();
        let route_reference = database
            .route_token_current(&ToolId::Codex)
            .unwrap()
            .unwrap()
            .reference;
        let behavior = Arc::new(Mutex::new(String::from("normal")));
        let payload_list = Arc::new(Mutex::new(Vec::new()));
        let upstream_auth_list = Arc::new(Mutex::new(Vec::new()));
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let upstream_port = listener.local_addr().unwrap().port();
        let (shutdown, shutdown_receiver) = tokio::sync::oneshot::channel();
        let provider_secret = Arc::new(generate_route_token().unwrap());
        let route_behavior = behavior.clone();
        let route_payload_list = payload_list.clone();
        let route_auth_list = upstream_auth_list.clone();
        let upstream_secret = provider_secret.clone();
        let server = tokio::spawn(async move {
            use axum::{
                http::{HeaderMap, StatusCode},
                response::IntoResponse,
            };
            let app=axum::Router::new().route("/v1/responses",axum::routing::post(move |headers:HeaderMap,axum::Json(payload):axum::Json<Value>| {
                let behavior=route_behavior.lock().unwrap().clone(); route_payload_list.lock().unwrap().push(payload.clone());
                let expected=format!("Bearer {}",std::str::from_utf8(upstream_secret.bytes()).unwrap());
                route_auth_list.lock().unwrap().push(headers.get("authorization").is_some_and(|value|value.as_bytes()==expected.as_bytes()) && !headers.contains_key("x-agent-dock-token") && !headers.contains_key("x-client-private"));
                async move {
                    if behavior=="http_error" { return (StatusCode::UNAUTHORIZED,FIXTURE_SECRET).into_response(); }
                    if behavior=="wrong_mime" { return (StatusCode::OK,FIXTURE_SECRET).into_response(); }
                    if behavior=="wait_json" {
                        let stream=futures_util::stream::unfold(0,|index|async move {
                            if index==0 { Some((Ok::<_,std::io::Error>("{"),1)) }
                            else { std::future::pending::<Option<(Result<&'static str,std::io::Error>,i32)>>().await }
                        });
                        return ([("content-type","application/json")],axum::body::Body::from_stream(stream)).into_response();
                    }
                    let mut value=completed();
                    if behavior=="failed" || behavior=="incomplete" { value["status"]=json!(behavior); value["error"]=json!({"message":FIXTURE_SECRET}); }
                    if behavior=="oversized_json" { value["output"][0]["content"][0]["text"]=json!("x".repeat(11*1024*1024)); }
                    if payload["stream"]!=true { return axum::Json(value).into_response(); }
                    let start=event(&created());
                    if behavior=="wait" || behavior=="heartbeat" {
                        let is_heartbeat=behavior=="heartbeat";
                        let stream=futures_util::stream::unfold(0,move |index| { let start=start.clone(); async move {
                            if index==0 { return Some((Ok::<_,std::io::Error>(start),1)); }
                            if is_heartbeat { tokio::time::sleep(std::time::Duration::from_millis(100)).await; Some((Ok(": heartbeat\n\n".into()),index+1)) }
                            else { std::future::pending::<Option<(Result<String,std::io::Error>,i32)>>().await }
                        }});
                        return ([("content-type","text/event-stream")],axum::body::Body::from_stream(stream)).into_response();
                    }
                    let tail=if behavior=="error" { event(&json!({"type":"error","code":"private","message":FIXTURE_SECRET})) }
                        else if behavior=="oversized_event" { event(&json!({"type":"response.output_text.delta","delta":"x".repeat(1024*1024)})) }
                        else if behavior=="truncated" { event(&json!({"type":"response.output_text.delta","delta":"partial"})) }
                        else { format!("{}{}{}{}{}",event(&json!({"type":"response.output_item.added","output_index":0,"item":{"id":"msg_fixture","type":"message","role":"assistant","content":[]}})),event(&json!({"type":"response.content_part.added","item_id":"msg_fixture","output_index":0,"content_index":0,"part":{"type":"output_text","text":"","annotations":[]}})),event(&json!({"type":"response.output_text.delta","item_id":"msg_fixture","output_index":0,"content_index":0,"delta":"原生路由回答"})),event(&json!({"type":"response.output_item.done","output_index":0,"item":completed()["output"][0]})),event(&json!({"type":format!("response.{}",value["status"].as_str().unwrap()),"response":value}))) };
                    let chunk_list:Vec<Result<Vec<u8>,std::io::Error>>=format!("{start}{tail}").as_bytes().chunks(17).map(|chunk|Ok(chunk.to_vec())).collect();
                    ([("content-type","text/event-stream")],axum::body::Body::from_stream(futures_util::stream::iter(chunk_list))).into_response()
                }
            }));
            axum::serve(listener, app)
                .with_graceful_shutdown(async {
                    let _ = shutdown_receiver.await;
                })
                .await
                .unwrap();
        });
        let mut request = create_request("Responses隔离上游");
        request.patch.base_url = format!("http://127.0.0.1:{upstream_port}/v1");
        let provider = ProviderService::save(&database, &request).unwrap();
        let provider_reference = CredentialRef {
            service: "agent-dock".into(),
            account: format!(
                "provider/{}/api_key/{}",
                provider.provider_id,
                Uuid::new_v4()
            ),
        };
        store.set(&provider_reference, &provider_secret).unwrap();
        database.transaction(|transaction|{
            // Provider资格属于隔离夹具；入口模式须显式匹配本轮选择的契约。
            transaction.execute("UPDATE providers SET auth_type='api_key',route_eligibility='allowed',verification_state='verified' WHERE id=?1",[provider.provider_id.to_string()])?;
            transaction.execute("INSERT INTO provider_credentials(provider_id,credential_kind,keychain_service,keychain_account,updated_at) VALUES(?1,'api_key','agent-dock',?2,0)",rusqlite::params![provider.provider_id.to_string(),provider_reference.account])?;
            transaction.execute("INSERT INTO tool_bindings(tool_id,mode,updated_at) VALUES('codex','routing',0)",[])?;
            transaction.execute("INSERT INTO routing_members(tool_id,provider_id,member_type) VALUES('codex',?1,'failover')",[provider.provider_id.to_string()])?;
            transaction.execute("UPDATE route_credentials SET auth_mode=?1 WHERE tool_id='codex'",[if bearer || production { "api_key_token" } else { "header_token" }])?;
            transaction.execute("INSERT INTO routing_configs(tool_id,idle_timeout_seconds,request_timeout_seconds,updated_at) VALUES('codex',1,5,0)",[])?;
            Ok(())
        }).unwrap();
        super::provider_network::permit_fixture_loopback(&database);
        let runtime = RoutingRuntime::with_dependencies(database.clone(), store.clone());
        let runtime = if production {
            runtime
        } else {
            let mut contract = contract::ToolContract::parse(include_str!(
                "../../contracts/fixtures/routing_responses_loopback_test.toml"
            ))
            .unwrap();
            if bearer {
                contract.route_auth = "api_key_token".into();
                contract.route_auth_header = "authorization".into();
                contract.route_api_key_path = vec![
                    "model_providers".into(),
                    "agent_dock".into(),
                    "experimental_bearer_token".into(),
                ];
            }
            runtime.with_test_contracts(vec![contract])
        };
        let probe = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = probe.local_addr().unwrap().port();
        drop(probe);
        runtime.start(port).await.unwrap();
        Self {
            database,
            store,
            runtime,
            root,
            port,
            url: format!("http://127.0.0.1:{port}/agent-dock/codex/v1/responses"),
            behavior,
            payload_list,
            upstream_auth_list,
            route_reference,
            provider_reference,
            shutdown,
            server,
        }
    }
    fn memory_store() -> Arc<dyn CredentialStore> {
        Arc::new(MemoryCredentialStore(Mutex::new(HashMap::new())))
    }
    fn post(&self, stream: bool) -> reqwest::RequestBuilder {
        reqwest::Client::new()
            .post(&self.url)
            .header(
                "X-Agent-Dock-Token",
                std::str::from_utf8(
                    self.store
                        .get(&self.route_reference)
                        .unwrap()
                        .unwrap()
                        .bytes(),
                )
                .unwrap(),
            )
            .json(&json!({"model":"model-a","input":"hello","stream":stream}))
    }
    async fn close(self) {
        self.runtime.stop(self.port).await.unwrap();
        for reference in [&self.route_reference, &self.provider_reference] {
            self.store.delete(reference).unwrap();
            assert!(self.store.get(reference).unwrap().is_none());
        }
        let _ = self.shutdown.send(());
        let mut server = self.server;
        if tokio::time::timeout(std::time::Duration::from_secs(2), &mut server)
            .await
            .is_err()
        {
            server.abort();
            let _ = server.await;
        }
    }
}

#[tokio::test]
async fn responses_http_and_stream_forward_native_payload_with_independent_auth_and_usage_logs() {
    let harness = ResponsesHarness::new(false, false, ResponsesHarness::memory_store()).await;
    let payload = json!({"model":"model-a","input":[{"role":"user","content":[{"type":"input_image","image_url":"data:image/png;base64,aW1hZ2U="},{"type":"input_text","text":"查看图片"}]},{"type":"reasoning","encrypted_content":"opaque"}],"tools":[{"type":"function","name":"read","parameters":{"type":"object"}}],"reasoning":{"effort":"high"},"include":["reasoning.encrypted_content"],"store":false,"stream":false});
    let response = harness
        .post(false)
        .header("x-client-private", "must-not-forward")
        .json(&payload)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    assert_eq!(response.json::<Value>().await.unwrap(), completed());
    assert_eq!(harness.payload_list.lock().unwrap()[0], payload);
    assert!(harness.upstream_auth_list.lock().unwrap()[0]);
    let text = harness
        .post(true)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(text.contains("response.completed") && text.contains("原生路由回答"));
    harness.runtime.stop(harness.port).await.unwrap();
    let connection = harness.database.connection.lock().unwrap();
    let mut statement=connection.prepare("SELECT requested_model,actual_model,input_tokens,output_tokens,cache_read_tokens,is_success,status_code,dispatch_state,request_outcome FROM request_logs ORDER BY created_at").unwrap();
    let row_list = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, u64>(2)?,
                row.get::<_, u64>(3)?,
                row.get::<_, u64>(4)?,
                row.get::<_, bool>(5)?,
                row.get::<_, u16>(6)?,
                row.get::<_, String>(7)?,
                row.get::<_, String>(8)?,
            ))
        })
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(row_list.len(), 2);
    for row in row_list {
        assert_eq!(
            row,
            (
                "model-a".into(),
                "actual-model".into(),
                6,
                3,
                4,
                true,
                200,
                "responded".into(),
                "success".into()
            )
        );
    }
    drop(statement);
    drop(connection);
    harness.close().await;
}

#[tokio::test]
async fn responses_http_validates_identity_content_type_origin_and_stateful_requests_before_upstream()
 {
    let harness = ResponsesHarness::new(false, false, ResponsesHarness::memory_store()).await;
    for response in [
        harness
            .post(false)
            .header("origin", "http://localhost")
            .send()
            .await
            .unwrap(),
        harness
            .post(false)
            .header("X-Agent-Dock-Token", "wrong")
            .send()
            .await
            .unwrap(),
    ] {
        assert_eq!(response.status(), reqwest::StatusCode::UNAUTHORIZED);
    }
    let duplicate = harness.post(false).build().unwrap();
    let mut duplicate = duplicate;
    duplicate.headers_mut().append(
        "X-Agent-Dock-Token",
        reqwest::header::HeaderValue::from_static("duplicate"),
    );
    assert_eq!(
        reqwest::Client::new()
            .execute(duplicate)
            .await
            .unwrap()
            .status(),
        reqwest::StatusCode::UNAUTHORIZED
    );
    for patch in [
        json!({"background":true}),
        json!({"previous_response_id":"resp_other"}),
        json!({"conversation":"conv_other"}),
    ] {
        let mut payload = json!({"model":"model-a","input":[],"stream":false});
        payload
            .as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        assert_eq!(
            harness
                .post(false)
                .json(&payload)
                .send()
                .await
                .unwrap()
                .status(),
            reqwest::StatusCode::BAD_REQUEST
        );
    }
    let mut wrong_content_type = harness.post(false).build().unwrap();
    wrong_content_type.headers_mut().insert(
        "content-type",
        reqwest::header::HeaderValue::from_static("text/plain"),
    );
    assert_eq!(
        reqwest::Client::new()
            .execute(wrong_content_type)
            .await
            .unwrap()
            .status(),
        reqwest::StatusCode::UNSUPPORTED_MEDIA_TYPE
    );
    let secret = harness
        .store
        .get(&harness.route_reference)
        .unwrap()
        .unwrap();
    assert_eq!(
        reqwest::Client::new()
            .post(format!("{}?unknown=1", harness.url))
            .header(
                "X-Agent-Dock-Token",
                std::str::from_utf8(secret.bytes()).unwrap()
            )
            .json(&json!({"model":"model-a","input":[]}))
            .send()
            .await
            .unwrap()
            .status(),
        reqwest::StatusCode::BAD_REQUEST
    );
    assert!(harness.payload_list.lock().unwrap().is_empty());
    harness.close().await;
}

#[tokio::test]
async fn responses_native_bearer_slot_uses_fresh_route_token_and_never_forwards_it_as_provider_key()
{
    let harness = ResponsesHarness::new(true, false, ResponsesHarness::memory_store()).await;
    let secret = harness
        .store
        .get(&harness.route_reference)
        .unwrap()
        .unwrap();
    for authorization in ["", "Basic wrong", "Bearer wrong"] {
        assert_eq!(
            harness
                .post(false)
                .header("authorization", authorization)
                .send()
                .await
                .unwrap()
                .status(),
            reqwest::StatusCode::UNAUTHORIZED
        );
    }
    let response = harness
        .post(false)
        .header(
            "authorization",
            format!("Bearer {}", std::str::from_utf8(secret.bytes()).unwrap()),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    assert!(harness.upstream_auth_list.lock().unwrap()[0]);
    harness.close().await;
}

#[tokio::test]
async fn responses_production_contract_requires_bearer_and_rejects_unknown_provider_qualification()
{
    let harness = ResponsesHarness::new(false, true, ResponsesHarness::memory_store()).await;
    let response = harness.post(false).send().await.unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::UNAUTHORIZED);
    assert_eq!(
        response.json::<Value>().await.unwrap()["error"]["code"],
        "route_unauthorized"
    );
    harness
        .database
        .transaction(|transaction| {
            transaction.execute(
                "UPDATE providers SET route_eligibility='unknown',verification_state='unverified'",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    let secret = harness
        .store
        .get(&harness.route_reference)
        .unwrap()
        .unwrap();
    let response = harness
        .post(false)
        .bearer_auth(std::str::from_utf8(secret.bytes()).unwrap())
        .send()
        .await
        .unwrap();
    assert!(!response.status().is_success());
    assert_eq!(
        response.json::<Value>().await.unwrap()["error"]["code"],
        "route_not_found"
    );
    assert!(harness.payload_list.lock().unwrap().is_empty());
    harness.close().await;
}

#[tokio::test]
async fn responses_failures_are_redacted_and_never_log_success_or_replay_after_headers() {
    for (behavior, is_stream, expected_code) in [
        ("failed", false, "upstream_rejected"),
        ("incomplete", false, "upstream_rejected"),
        ("failed", true, "upstream_rejected"),
        ("incomplete", true, "upstream_rejected"),
        ("error", true, "upstream_rejected"),
        ("truncated", true, "parse_failed"),
        ("wrong_mime", true, "unsupported_format"),
        ("http_error", false, "upstream_rejected"),
    ] {
        let harness = ResponsesHarness::new(false, false, ResponsesHarness::memory_store()).await;
        *harness.behavior.lock().unwrap() = behavior.into();
        let response = harness.post(is_stream).send().await.unwrap();
        let status = response.status();
        let text = response.text().await.unwrap();
        assert!(!text.contains(FIXTURE_SECRET));
        assert!(text.contains(expected_code));
        if is_stream && matches!(behavior, "failed" | "incomplete" | "error" | "truncated") {
            assert_eq!(status, reqwest::StatusCode::OK);
            assert!(text.contains("event: error"));
        }
        harness.runtime.stop(harness.port).await.unwrap();
        assert_eq!(harness.payload_list.lock().unwrap().len(), 1);
        let (success, code, input): (Option<bool>, String, Option<u64>) = harness
            .database
            .connection
            .lock()
            .unwrap()
            .query_row(
                "SELECT is_success,error_code,input_tokens FROM request_logs",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(success, Some(false));
        assert_eq!(code, expected_code);
        if behavior == "failed" || behavior == "incomplete" {
            assert_eq!(input, Some(6));
        }
        harness.close().await;
    }
}

#[tokio::test]
async fn responses_limits_request_nonstream_body_and_complete_sse_frames() {
    let harness = ResponsesHarness::new(false, false, ResponsesHarness::memory_store()).await;
    // 大小边界与空闲超时分别验收，避免调试构建的逐字节组帧先触发短超时。
    harness.database.connection.lock().unwrap().execute(
        "UPDATE routing_configs SET idle_timeout_seconds=20,request_timeout_seconds=30 WHERE tool_id='codex'",
        [],
    ).unwrap();
    let response = harness
        .post(false)
        .body(vec![b'x'; 10 * 1024 * 1024 + 1])
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::PAYLOAD_TOO_LARGE);
    for (behavior, is_stream) in [("oversized_json", false), ("oversized_event", true)] {
        *harness.behavior.lock().unwrap() = behavior.into();
        let response = harness.post(is_stream).send().await.unwrap();
        let text = response.text().await.unwrap();
        assert!(text.contains("body_too_large"), "{behavior}: {text}");
        assert!(text.len() < 10_000);
    }
    harness.runtime.stop(harness.port).await.unwrap();
    let size_failure_count: u64 = harness.database.connection.lock().unwrap().query_row(
        "SELECT COUNT(*) FROM request_logs WHERE error_code='body_too_large' AND is_success=0 AND request_outcome='failure'",
        [], |row|row.get(0),
    ).unwrap();
    assert_eq!(size_failure_count, 2);
    harness.close().await;
}

#[tokio::test]
async fn responses_heartbeat_does_not_reset_idle_timeout_and_stop_cancels_upstream() {
    let harness = ResponsesHarness::new(false, false, ResponsesHarness::memory_store()).await;
    *harness.behavior.lock().unwrap() = "wait_json".into();
    let response = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        harness.post(false).send(),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::GATEWAY_TIMEOUT);
    assert_eq!(
        response.json::<Value>().await.unwrap()["error"]["code"],
        "upstream_result_unknown"
    );
    harness.runtime.stop(harness.port).await.unwrap();
    let outcome: String = harness
        .database
        .connection
        .lock()
        .unwrap()
        .query_row("SELECT request_outcome FROM request_logs", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(outcome, "unknown");
    harness.close().await;
    for behavior in ["heartbeat", "wait"] {
        let harness = ResponsesHarness::new(false, false, ResponsesHarness::memory_store()).await;
        *harness.behavior.lock().unwrap() = behavior.into();
        let mut response = harness.post(true).send().await.unwrap();
        assert!(response.chunk().await.unwrap().is_some());
        if behavior == "wait" {
            harness.runtime.stop(harness.port).await.unwrap();
        }
        let text = tokio::time::timeout(std::time::Duration::from_secs(3), response.text())
            .await
            .unwrap()
            .unwrap();
        let code = if behavior == "wait" {
            "cancelled"
        } else {
            "upstream_result_unknown"
        };
        assert!(text.contains(code));
        harness.runtime.stop(harness.port).await.unwrap();
        let outcome: String = harness
            .database
            .connection
            .lock()
            .unwrap()
            .query_row("SELECT request_outcome FROM request_logs", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(
            outcome,
            if behavior == "wait" {
                "cancelled"
            } else {
                "unknown"
            }
        );
        harness.close().await;
    }
}

#[tokio::test]
async fn responses_cross_protocol_requires_explicit_stateless_mode_and_pending_credentials_never_reach_upstream()
 {
    let harness = ResponsesHarness::new(false, false, ResponsesHarness::memory_store()).await;
    harness
        .database
        .connection
        .lock()
        .unwrap()
        .execute("UPDATE providers SET protocol='openai_chat'", [])
        .unwrap();
    let response = harness.post(false).send().await.unwrap();
    assert_eq!(
        response.json::<Value>().await.unwrap()["error"]["code"],
        "unsupported_format"
    );
    assert!(harness.payload_list.lock().unwrap().is_empty());
    let id = Uuid::new_v4().to_string();
    {
        let connection = harness.database.connection.lock().unwrap();
        connection.execute("INSERT INTO operations(operation_id,operation_kind,owner_kind,phase,status,created_at,updated_at) VALUES(?1,'credential','tool','preparing','accepted',0,0)",[&id]).unwrap();
        connection.execute("INSERT INTO credential_pending_operations VALUES(?1,'tool','codex','update','null','{}','prepared',0,0)",[&id]).unwrap();
    }
    assert_eq!(
        harness.post(false).send().await.unwrap().status(),
        reqwest::StatusCode::UNAUTHORIZED
    );
    harness.close().await;
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[tokio::test]
#[ignore = "显式指定已核实Codex 0.162.1绝对路径；真实CLI、系统密钥链及本机合成上游联合观察"]
async fn responses_native_codex_uses_axum_and_real_keychain_without_exposing_credentials() {
    use crate::platform::{credential::SystemCredentialStore, filesystem::sha256_file};
    let executable = PathBuf::from(
        std::env::var_os("AGENT_DOCK_ROUTING_CODEX_EXE").expect("显式提供原生Codex路径"),
    );
    assert!(executable.is_absolute() && executable.is_file());
    let before_hash = sha256_file(&executable).unwrap();
    assert_eq!(
        before_hash,
        "dd13bdb162a184fa04039488b234a8258ef9b76f84e926c505d5742b19249a6a"
    );
    struct TrackedStore(Mutex<Vec<CredentialRef>>);
    impl CredentialStore for TrackedStore {
        fn get(&self, reference: &CredentialRef) -> Result<Option<SecretValue>, CommandError> {
            SystemCredentialStore.get(reference)
        }
        fn set(&self, reference: &CredentialRef, secret: &SecretValue) -> Result<(), CommandError> {
            self.0.lock().unwrap().push(reference.clone());
            SystemCredentialStore.set(reference, secret)
        }
        fn delete(&self, reference: &CredentialRef) -> Result<(), CommandError> {
            SystemCredentialStore.delete(reference)
        }
    }
    impl Drop for TrackedStore {
        fn drop(&mut self) {
            for reference in self.0.lock().unwrap().iter() {
                let _ = SystemCredentialStore.delete(reference);
            }
        }
    }
    let harness =
        ResponsesHarness::new(true, false, Arc::new(TrackedStore(Mutex::new(Vec::new())))).await;
    let native_root = harness.root.root.join("native-codex");
    fs::create_dir(&native_root).unwrap();
    let secret = harness
        .store
        .get(&harness.route_reference)
        .unwrap()
        .unwrap();
    let provider_secret = harness
        .store
        .get(&harness.provider_reference)
        .unwrap()
        .unwrap();
    let native_config = native_root.join("config.toml");
    // 通过实际投影层生成原生文件；路由契约能力只由隔离夹具授予。
    let projection_contract = super::routing_projection::contract();
    let projection = crate::config::routing_projection::CodexRoutingProjection::new(
        &projection_contract,
        "0.162.1",
        harness.port,
        "model-a",
        &secret,
    )
    .unwrap();
    let native_baseline = include_bytes!("../../tests/fixtures/codex/0.162.1/config-before.toml");
    let routed = projection.merge(native_baseline).unwrap();
    fs::write(&native_config, routed.bytes()).unwrap();
    let original_auth = b"{\"OPENAI_API_KEY\":\"native-existing-test-credential\"}";
    fs::write(native_root.join("auth.json"), original_auth).unwrap();
    let config_before = fs::read(&native_config).unwrap();
    let mut command = tokio::process::Command::new(&executable);
    command
        .args([
            "exec",
            "--ephemeral",
            "--skip-git-repo-check",
            "--sandbox",
            "read-only",
            "--ignore-rules",
            "--color",
            "never",
            "Return the isolated routing fixture answer.",
        ])
        .current_dir(&native_root)
        .env_clear()
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .creation_flags(0x08000000);
    for name in [
        "PATH",
        "PATHEXT",
        "SystemRoot",
        "WINDIR",
        "TEMP",
        "TMP",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "COMSPEC",
    ] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    command
        .env("CODEX_HOME", &native_root)
        .env("DO_NOT_TRACK", "1");
    let output = tokio::time::timeout(std::time::Duration::from_secs(45), command.output())
        .await
        .expect("原生观察不能无限等待")
        .unwrap();
    assert!(output.status.success(), "原生Codex必须经Axum完成请求");
    assert!(
        std::str::from_utf8(&output.stdout).unwrap().trim() == "原生路由回答",
        "原生回答必须与合成上游一致"
    );
    assert!(
        fs::read(&native_config).unwrap() == config_before,
        "原生配置必须保持不变"
    );
    assert!(
        fs::read(native_root.join("auth.json")).unwrap() == original_auth,
        "原生认证文件必须保持不变"
    );
    assert_eq!(sha256_file(&executable).unwrap(), before_hash);
    harness.runtime.stop(harness.port).await.unwrap();
    let external = format!(
        "{}\n# 接管期间新增\n[projects.fixture]\ntrust_level = 'trusted'\n",
        std::str::from_utf8(routed.bytes()).unwrap()
    );
    let restored = projection
        .restore(native_baseline, external.as_bytes())
        .unwrap();
    let restored_value: Value =
        toml_edit::de::from_str(std::str::from_utf8(restored.bytes()).unwrap()).unwrap();
    let baseline_value: Value =
        toml_edit::de::from_str(std::str::from_utf8(native_baseline).unwrap()).unwrap();
    assert!(restored_value["model_providers"] == baseline_value["model_providers"]);
    assert!(restored_value["model_provider"] == baseline_value["model_provider"]);
    assert_eq!(
        restored_value["projects"]["fixture"]["trust_level"],
        "trusted"
    );
    assert!(
        !restored
            .bytes()
            .windows(secret.bytes().len())
            .any(|window| window == secret.bytes())
    );
    fs::write(&native_config, restored.bytes()).unwrap();
    let mut read_restored = tokio::process::Command::new(&executable);
    read_restored
        .args(["features", "list"])
        .current_dir(&native_root)
        .env_clear()
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .creation_flags(0x08000000);
    for (name, value) in command.as_std().get_envs() {
        if let Some(value) = value {
            read_restored.env(name, value);
        }
    }
    let restored_status =
        tokio::time::timeout(std::time::Duration::from_secs(15), read_restored.status())
            .await
            .unwrap()
            .unwrap();
    assert!(
        restored_status.success(),
        "原生客户端必须能读取恢复后的配置"
    );
    assert!(fs::read(&native_config).unwrap() == restored.bytes());
    let (is_success, input, output, cache): (bool, u64, u64, u64) = harness
        .database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT is_success,input_tokens,output_tokens,cache_read_tokens FROM request_logs",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap();
    assert!(is_success);
    assert_eq!((input, output, cache), (6, 3, 4));
    assert_eq!(harness.payload_list.lock().unwrap().len(), 1);
    assert!(harness.upstream_auth_list.lock().unwrap()[0]);
    for path in [
        harness.root.paths.database_path.clone(),
        harness.root.paths.database_path.with_extension("db-wal"),
    ] {
        if let Ok(bytes) = fs::read(path) {
            for secret in [&secret, &provider_secret] {
                assert!(
                    !bytes
                        .windows(secret.bytes().len())
                        .any(|window| window == secret.bytes())
                );
            }
        }
    }
    let native_request = harness.payload_list.lock().unwrap()[0].clone();
    let report = json!({"status":"verified_isolated","nativeVersion":"0.162.1","executableSha256":before_hash,"requestCount":1,"nativeInputArray":native_request["input"].is_array(),"nativeToolsArray":native_request["tools"].is_array(),"requestedModel":native_request["model"],"stream":native_request["stream"],"opaqueReasoningRequested":native_request["include"].as_array().is_some_and(|list|list.iter().any(|item|item=="reasoning.encrypted_content")),"inputTokens":input,"outputTokens":output,"cacheReadTokens":cache,"providerAuthorizationIsolated":true,"databaseContainsCredentials":false,"nativeConfigUnchanged":true,"nativeAuthUnchanged":true,"sourceExecutableUnchanged":true,"productionGateUnchanged":true,"configurationGeneratedByRoutingProjection":true,"managedDirectFieldsRestored":true,"externalUserEditPreserved":true,"routeTokenRemovedFromRestoredConfig":true});
    harness.close().await;
    if let Some(path) = std::env::var_os("AGENT_DOCK_ROUTING_REPORT") {
        fs::write(path, serde_json::to_vec_pretty(&report).unwrap()).unwrap();
    }
}
