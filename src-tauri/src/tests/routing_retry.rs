use super::*;
use crate::domain::routing::{DispatchState, RequestOutcome, RoutingAttemptMetadata};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

struct SlowCredentialStore(MemoryCredentialStore);
impl CredentialStore for SlowCredentialStore {
    fn get(
        &self,
        reference: &crate::domain::credential::CredentialRef,
    ) -> Result<Option<SecretValue>, CommandError> {
        if reference.account == "slow-fixture" {
            // 为日志批次的 250ms 提交等待留出时间，仍在第二次退避中耗尽总预算。
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        self.0.get(reference)
    }
    fn set(
        &self,
        reference: &crate::domain::credential::CredentialRef,
        value: &SecretValue,
    ) -> Result<(), CommandError> {
        self.0.set(reference, value)
    }
    fn delete(
        &self,
        reference: &crate::domain::credential::CredentialRef,
    ) -> Result<(), CommandError> {
        self.0.delete(reference)
    }
}

struct RetryHarness {
    database: Arc<Database>,
    runtime: RoutingRuntime,
    port: u16,
    url: String,
    provider_id_list: Vec<Uuid>,
    upstream_count: Arc<AtomicU64>,
    upstream_request_list: Arc<Mutex<Vec<(String, serde_json::Value)>>>,
    shutdown: tokio::sync::oneshot::Sender<()>,
    server: tokio::task::JoinHandle<()>,
    _root: TestRoot,
}

impl RetryHarness {
    async fn new(
        target_list: &[&str],
        policy: &str,
        mode: &str,
        max_attempts: u32,
        enabled: bool,
    ) -> Self {
        let root = TestRoot::new();
        let database = Arc::new(Database::open(&root.paths).unwrap());
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let upstream_port = listener.local_addr().unwrap().port();
        let upstream_count = Arc::new(AtomicU64::new(0));
        let counter = upstream_count.clone();
        let upstream_request_list = Arc::new(Mutex::new(Vec::new()));
        let server_request_list = upstream_request_list.clone();
        let (shutdown, receiver) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            let app=axum::Router::new().route("/{behavior}/v1/chat/completions",axum::routing::post(
                move |axum::extract::Path(behavior):axum::extract::Path<String>,axum::Json(payload):axum::Json<serde_json::Value>| {
                    counter.fetch_add(1,Ordering::Relaxed);
                    server_request_list.lock().unwrap().push((behavior.clone(),payload.clone()));
                    async move {
                        use axum::response::IntoResponse;
                        match behavior.as_str() {
                            "status429"=>(axum::http::StatusCode::TOO_MANY_REQUESTS,[("retry-after","30")],"secret-provider-body").into_response(),
                            "status503"=>(axum::http::StatusCode::SERVICE_UNAVAILABLE,"secret-provider-body").into_response(),
                            "wait_headers"=>{
                                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                                axum::Json(serde_json::json!({})).into_response()
                            },
                            "truncated"=>([("content-type","application/json")],"{\"partial\":").into_response(),
                            _=>axum::Json(serde_json::json!({
                                "id":"retry-fixture","object":"chat.completion","model":payload["model"],
                                "choices":[{"index":0,"message":{"role":"assistant","content":"actual-upstream"},"finish_reason":"stop"}],
                                "usage":{"prompt_tokens":4,"completion_tokens":2,"total_tokens":6,"prompt_tokens_details":{"cached_tokens":0,"cache_write_tokens":0}}
                            })).into_response(),
                        }
                    }
                }
            ));
            axum::serve(listener, app)
                .with_graceful_shutdown(async {
                    let _ = receiver.await;
                })
                .await
                .unwrap();
        });
        let mut provider_id_list = Vec::new();
        let mut dead_listener_list = Vec::new();
        for (index, target) in target_list.iter().enumerate() {
            let mut request = create_request(&format!("retry-{index}"));
            request.patch.protocol = Protocol::OpenaiChat;
            if *target == "tcp_dead" {
                let dead = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
                let dead_port = dead.local_addr().unwrap().port();
                request.patch.base_url = format!("http://127.0.0.1:{dead_port}");
                dead_listener_list.push(dead);
            } else if target.ends_with("dead") {
                // 向实际本机 HTTP 监听器建立 TLS，握手失败发生在 HTTP 请求发送前。
                request.patch.base_url = format!("https://127.0.0.1:{upstream_port}");
            } else {
                request.patch.base_url = format!("http://127.0.0.1:{upstream_port}/{target}");
            }
            if *target == "slow_dead" || *target == "credential_fail" {
                request.patch.auth_type = AuthType::ApiKey;
            }
            let provider = ProviderService::save(&database, &request).unwrap();
            provider_id_list.push(provider.provider_id);
            database.transaction(|transaction| {
                transaction.execute("UPDATE providers SET route_eligibility='allowed',verification_state='verified' WHERE id=?1",[provider.provider_id.to_string()])?;
                transaction.execute("INSERT INTO routing_members(tool_id,provider_id,member_type,sort_order,is_default) VALUES('codex',?1,?2,?3,?4)",rusqlite::params![provider.provider_id.to_string(),if mode=="aggregation"{"aggregation"}else{"failover"},index as i64,mode=="aggregation" && index==0])?;
                if *target=="slow_dead" {
                    transaction.execute("INSERT INTO provider_credentials(provider_id,credential_kind,keychain_service,keychain_account,updated_at) VALUES(?1,'api_key','fixture','slow-fixture',0)",[provider.provider_id.to_string()])?;
                }
                Ok(())
            }).unwrap();
        }
        database.transaction(|transaction| {
            transaction.execute("INSERT INTO tool_bindings(tool_id,mode,updated_at) VALUES('codex',?1,0)",[mode])?;
            transaction.execute("INSERT INTO route_credentials(tool_id,auth_mode,updated_at) VALUES('codex','loopback_untrusted',0)",[])?;
            transaction.execute("INSERT INTO routing_configs(tool_id,max_attempts,failover_enabled,first_byte_timeout_seconds,idle_timeout_seconds,request_timeout_seconds,updated_at) VALUES('codex',?1,?2,1,1,3,0)",rusqlite::params![max_attempts,enabled])?;
            Ok(())
        }).unwrap();
        let text = include_str!("../../contracts/fixtures/routing_loopback_test.toml").replace(
            "replay_policy = \"never\"",
            &format!("replay_policy = \"{policy}\""),
        );
        super::provider_network::permit_fixture_loopback(&database);
        let runtime = RoutingRuntime::with_dependencies(
            database.clone(),
            Arc::new(SlowCredentialStore(MemoryCredentialStore(Mutex::new(
                HashMap::from([("slow-fixture".into(), b"fixture-api-key".to_vec())]),
            )))),
        )
        .with_test_contracts(vec![contract::ToolContract::parse(&text).unwrap()]);
        let port_probe = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = port_probe.local_addr().unwrap().port();
        drop(port_probe);
        runtime.start(port).await.unwrap();
        // 所有服务端口已固定，再释放保留的端口，确保连接失败不等同于发送后超时。
        drop(dead_listener_list);
        Self {
            _root: root,
            database,
            runtime,
            port,
            url: format!("http://127.0.0.1:{port}/agent-dock/codex/v1/chat/completions"),
            provider_id_list,
            upstream_count,
            upstream_request_list,
            shutdown,
            server,
        }
    }

    async fn request(&self) -> reqwest::Response {
        reqwest::Client::new()
            .post(&self.url)
            .json(&serde_json::json!({"model":"model-a","messages":[]}))
            .send()
            .await
            .unwrap()
    }

    async fn logs(&self, count: usize) -> Vec<crate::domain::usage::RequestLogView> {
        for _ in 0..200 {
            let page = self.database.routing_logs(&query()).unwrap();
            if page.items.len() == count && page.items.iter().any(|row| row.is_final_attempt) {
                return page.items;
            }
            tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        }
        panic!("路由日志未达到预期数量 {count}");
    }

    async fn close(self) {
        self.runtime.stop(self.port).await.unwrap();
        let _ = self.shutdown.send(());
        self.server.await.unwrap();
    }
}

fn query() -> UsageQuery {
    UsageQuery {
        cursor: None,
        limit: 200,
        tool: Some(ToolId::Codex),
        provider_id: None,
        model_id: None,
        data_source: None,
        from_utc: None,
        to_utc: None,
    }
}

#[test]
fn aggregation_http_default_alias_and_ambiguous_names_preserve_provider_model_and_attempt_logs() {
    tauri::async_runtime::block_on(async {
        let harness = RetryHarness::new(
            &["success", "alternate", "backup"],
            "idempotent_only",
            "aggregation",
            3,
            true,
        )
        .await;
        let default_id = harness.provider_id_list[0];
        let alternate_id = harness.provider_id_list[1];
        harness.database.transaction(|transaction| {
            transaction.execute("INSERT INTO provider_models(id,provider_id,model_id) VALUES(?1,?2,'model-b')",rusqlite::params![Uuid::new_v4().to_string(),alternate_id.to_string()])?;
            transaction.execute("INSERT INTO routing_members(tool_id,provider_id,member_type) VALUES('codex',?1,'failover')",[harness.provider_id_list[2].to_string()])?;
            Ok(())
        }).unwrap();
        let alias = "ad-alternate-model-b";
        RoutingService::save_model_alias(
            &harness.database,
            &crate::domain::routing::RoutingModelAliasWriteRequest {
                operation_id: Uuid::new_v4(),
                tool_id: ToolId::Codex,
                alias: alias.into(),
                provider_id: alternate_id,
                model_id: "model-b".into(),
                expected_revision: 0,
                confirm: true,
            },
        )
        .unwrap();
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(std::time::Duration::from_secs(5))
            .build()
            .unwrap();
        for (model, actual) in [("model-a", "model-a"), (alias, "model-b")] {
            let response = client
                .post(&harness.url)
                .json(&serde_json::json!({"model":model,"messages":[]}))
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), reqwest::StatusCode::OK);
            let response: serde_json::Value = response.json().await.unwrap();
            assert_eq!(response["model"], actual);
        }
        let response = client
            .post(&harness.url)
            .json(&serde_json::json!({"model":"model-b","messages":[]}))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::BAD_GATEWAY);
        assert!(response.text().await.unwrap().contains("route_not_found"));
        harness
            .database
            .connection
            .lock()
            .unwrap()
            .execute(
                "UPDATE provider_health SET state='open',opened_at=?2 WHERE provider_id=?1",
                rusqlite::params![
                    default_id.to_string(),
                    crate::domain::unix_millis().unwrap()
                ],
            )
            .unwrap();
        let response = harness.request().await;
        assert_eq!(response.status(), reqwest::StatusCode::BAD_GATEWAY);
        assert!(response.text().await.unwrap().contains("route_not_found"));
        let response = client
            .post(&harness.url)
            .json(&serde_json::json!({"model":alias,"messages":[]}))
            .send()
            .await
            .unwrap();
        assert_eq!(
            response.status(),
            reqwest::StatusCode::OK,
            "默认项熔断不能把显式别名改投其他Provider"
        );
        response.bytes().await.unwrap();
        harness.database.connection.lock().unwrap().execute("UPDATE routing_members SET enabled=0 WHERE member_type='aggregation' AND provider_id=?1",[alternate_id.to_string()]).unwrap();
        let response = client
            .post(&harness.url)
            .json(&serde_json::json!({"model":alias,"messages":[]}))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::BAD_GATEWAY);
        assert!(response.text().await.unwrap().contains("route_not_found"));
        harness.database.connection.lock().unwrap().execute("INSERT INTO routing_model_aliases(tool_id,alias,provider_id,model_id,updated_at) VALUES('codex','model-a',?1,'model-b',0)",[alternate_id.to_string()]).unwrap();
        let response = harness.request().await;
        assert_eq!(response.status(), reqwest::StatusCode::BAD_GATEWAY);
        assert!(response.text().await.unwrap().contains("path_conflict"));
        assert_eq!(
            harness.upstream_count.load(Ordering::Relaxed),
            3,
            "缺模型、熔断、禁用和歧义不得向其他成员发送"
        );
        let request_list = harness.upstream_request_list.lock().unwrap().clone();
        assert_eq!(
            request_list
                .iter()
                .map(|(behavior, body)| (behavior.as_str(), body["model"].as_str().unwrap()))
                .collect::<Vec<_>>(),
            vec![
                ("success", "model-a"),
                ("alternate", "model-b"),
                ("alternate", "model-b")
            ]
        );
        let log_list = harness.logs(3).await;
        assert_eq!(
            log_list
                .iter()
                .filter(|log| log.provider_id == Some(default_id)
                    && log.requested_model.as_deref() == Some("model-a")
                    && log.actual_model.as_deref() == Some("model-a"))
                .count(),
            1
        );
        assert_eq!(
            log_list
                .iter()
                .filter(|log| log.provider_id == Some(alternate_id)
                    && log.requested_model.as_deref() == Some(alias)
                    && log.actual_model.as_deref() == Some("model-b")
                    && log.attempt_number == 1)
                .count(),
            2
        );
        harness.close().await;
    });
}

#[test]
fn aggregation_http_selected_default_and_alias_failures_never_replay_to_other_members() {
    tauri::async_runtime::block_on(async {
        for (target_list, alias_target) in [
            (vec!["status503", "success"], false),
            (vec!["success", "status503"], true),
            (vec!["success", "dead"], true),
        ] {
            let harness =
                RetryHarness::new(&target_list, "idempotent_only", "aggregation", 3, true).await;
            let index = usize::from(alias_target);
            let model = if alias_target {
                "ad-selected-model-a"
            } else {
                "model-a"
            };
            if alias_target {
                RoutingService::save_model_alias(
                    &harness.database,
                    &crate::domain::routing::RoutingModelAliasWriteRequest {
                        operation_id: Uuid::new_v4(),
                        tool_id: ToolId::Codex,
                        alias: model.into(),
                        provider_id: harness.provider_id_list[index],
                        model_id: "model-a".into(),
                        expected_revision: 0,
                        confirm: true,
                    },
                )
                .unwrap();
            }
            let response = reqwest::Client::builder()
                .no_proxy()
                .timeout(std::time::Duration::from_secs(5))
                .build()
                .unwrap()
                .post(&harness.url)
                .json(&serde_json::json!({"model":model,"messages":[]}))
                .send()
                .await
                .unwrap();
            assert_eq!(
                response.status(),
                if target_list[index] == "dead" {
                    reqwest::StatusCode::SERVICE_UNAVAILABLE
                } else {
                    reqwest::StatusCode::BAD_GATEWAY
                }
            );
            let text = response.text().await.unwrap();
            assert!(!text.contains("secret-provider-body"));
            assert!(text.contains(if target_list[index] == "dead" {
                "upstream_unavailable"
            } else {
                "upstream_rejected"
            }));
            let log_list = harness.logs(1).await;
            assert_eq!(
                log_list[0].provider_id,
                Some(harness.provider_id_list[index])
            );
            assert_eq!(log_list[0].requested_model.as_deref(), Some(model));
            assert_eq!(log_list[0].attempt_number, 1);
            assert!(log_list[0].is_final_attempt);
            assert_eq!(
                harness.upstream_count.load(Ordering::Relaxed),
                u64::from(target_list[index] != "dead"),
                "聚合不能向健康的其他成员或故障转移队列重放"
            );
            harness.close().await;
        }
    });
}

#[test]
fn routing_retry_connect_failure_switches_provider_preserves_attempts_and_logical_timing() {
    tauri::async_runtime::block_on(async {
        let harness =
            RetryHarness::new(&["dead", "success"], "idempotent_only", "routing", 3, true).await;
        let response = harness.request().await;
        assert_eq!(response.status(), reqwest::StatusCode::OK);
        assert!(response.text().await.unwrap().contains("actual-upstream"));
        let log_list = harness.logs(2).await;
        let first = log_list.iter().find(|row| row.attempt_number == 1).unwrap();
        let last = log_list.iter().find(|row| row.attempt_number == 2).unwrap();
        assert_eq!(first.request_id, last.request_id);
        assert_ne!(first.attempt_id, last.attempt_id);
        assert_eq!(first.provider_id, Some(harness.provider_id_list[0]));
        assert_eq!(last.provider_id, Some(harness.provider_id_list[1]));
        assert!(!first.is_final_attempt);
        assert!(last.is_final_attempt);
        assert_eq!(first.is_success, Some(false));
        assert_eq!(first.dispatch_state, "not_dispatched");
        assert_eq!(first.cost_nano_usd, Some(0));
        assert_eq!(first.pricing_status, "not_billable");
        assert_eq!(first.input_tokens, Some(0));
        assert_eq!(first.output_tokens, Some(0));
        assert_eq!(last.request_outcome, Some(RequestOutcome::Success));
        assert!(last.request_latency_ms.unwrap() >= last.latency_ms.unwrap() + 70);
        assert!(last.request_first_byte_ms.unwrap() >= last.first_byte_ms.unwrap() + 70);
        let detail = crate::application::usage_service::UsageService::request_detail(
            &harness.database,
            first.attempt_id,
        )
        .unwrap();
        assert_eq!(detail.request_id, first.request_id);
        assert!(detail.has_final_attempt);
        assert_eq!(detail.attempt_list.len(), 2);
        assert_eq!(detail.attempt_list[0].attempt_id, first.attempt_id);
        assert_eq!(detail.attempt_list[1].attempt_id, last.attempt_id);
        let receipt = serde_json::to_string(&detail).unwrap();
        assert!(!receipt.contains("secret-provider-body"));
        assert!(!receipt.contains("fixture-api-key"));
        assert!(!receipt.contains("authorization"));
        let summary = harness.database.usage_summary(&query()).unwrap();
        assert_eq!(
            (
                summary.request_count,
                summary.attempt_count,
                summary.success_count
            ),
            (1, 2, 1)
        );
        assert_eq!(harness.upstream_count.load(Ordering::Relaxed), 1);
        harness.close().await;
    });
}

#[test]
fn routing_retry_tcp_refusal_can_switch_when_connect_error_arrives_before_deadline() {
    tauri::async_runtime::block_on(async {
        let harness = RetryHarness::new(
            &["tcp_dead", "success"],
            "idempotent_only",
            "routing",
            3,
            true,
        )
        .await;
        harness.database.transaction(|transaction| {
            transaction.execute("UPDATE routing_configs SET first_byte_timeout_seconds=5,idle_timeout_seconds=5,request_timeout_seconds=10 WHERE tool_id='codex'",[])?;
            Ok(())
        }).unwrap();
        let response = harness.request().await;
        assert_eq!(response.status(), reqwest::StatusCode::OK);
        assert!(response.text().await.unwrap().contains("actual-upstream"));
        let log_list = harness.logs(2).await;
        assert_eq!(
            log_list
                .iter()
                .find(|row| row.attempt_number == 1)
                .unwrap()
                .dispatch_state,
            "not_dispatched"
        );
        assert_eq!(harness.upstream_count.load(Ordering::Relaxed), 1);
        harness.close().await;
    });
}

#[test]
fn routing_retry_never_disabled_aggregation_attempt_limit_and_exhaustion_are_enforced() {
    tauri::async_runtime::block_on(async {
        for (policy, mode, max_attempts, enabled, target_list, expected_attempts) in [
            ("never", "routing", 3, true, vec!["dead", "success"], 1),
            (
                "idempotent_only",
                "routing",
                3,
                false,
                vec!["dead", "success"],
                1,
            ),
            (
                "idempotent_only",
                "aggregation",
                3,
                true,
                vec!["dead", "success"],
                1,
            ),
            (
                "idempotent_only",
                "routing",
                1,
                true,
                vec!["dead", "success"],
                1,
            ),
            (
                "idempotent_only",
                "routing",
                2,
                true,
                vec!["dead", "dead", "success"],
                2,
            ),
            (
                "idempotent_only",
                "routing",
                3,
                true,
                vec!["dead", "dead", "dead", "success"],
                3,
            ),
            ("idempotent_only", "routing", 3, true, vec!["dead"], 1),
        ] {
            let harness =
                RetryHarness::new(&target_list, policy, mode, max_attempts, enabled).await;
            let response = harness.request().await;
            assert_eq!(response.status(), reqwest::StatusCode::SERVICE_UNAVAILABLE);
            assert!(
                response
                    .text()
                    .await
                    .unwrap()
                    .contains("upstream_unavailable")
            );
            let log_list = harness.logs(expected_attempts).await;
            assert_eq!(
                log_list.iter().filter(|row| row.is_final_attempt).count(),
                1
            );
            assert_eq!(
                log_list
                    .iter()
                    .map(|row| row.provider_id)
                    .collect::<std::collections::HashSet<_>>()
                    .len(),
                expected_attempts
            );
            assert_eq!(harness.upstream_count.load(Ordering::Relaxed), 0);
            harness.close().await;
        }
    });
}

#[test]
fn routing_retry_http_rejection_unknown_result_and_started_response_never_replay() {
    tauri::async_runtime::block_on(async {
        for target in ["status429", "status503", "wait_headers", "truncated"] {
            let harness =
                RetryHarness::new(&[target, "success"], "never", "routing", 3, true).await;
            let response = harness.request().await;
            if target == "truncated" {
                assert_eq!(response.status(), reqwest::StatusCode::BAD_GATEWAY);
            }
            let text = response.text().await;
            if target == "truncated" {
                let text = text.unwrap();
                assert!(text.contains("parse_failed"));
                assert!(!text.contains("partial"));
            } else {
                let text = text.unwrap();
                assert!(!text.contains("secret-provider-body"));
                assert!(text.contains(if target == "wait_headers" {
                    "upstream_result_unknown"
                } else {
                    "upstream_rejected"
                }));
            }
            let log_list = harness.logs(1).await;
            assert_eq!(harness.upstream_count.load(Ordering::Relaxed), 1);
            assert_ne!(log_list[0].dispatch_state, "not_dispatched");
            assert_eq!(log_list[0].cost_nano_usd, None);
            if target == "wait_headers" {
                assert_eq!(log_list[0].is_success, None);
                assert_eq!(log_list[0].request_outcome, Some(RequestOutcome::Unknown));
            }
            harness.close().await;
        }
    });
}

#[test]
fn routing_retry_http_rejection_replays_only_when_contract_allows_it() {
    tauri::async_runtime::block_on(async {
        let harness = RetryHarness::new(
            &["status503", "success"],
            "idempotent_only",
            "routing",
            3,
            true,
        )
        .await;
        let response = harness.request().await;
        assert_eq!(response.status(), reqwest::StatusCode::OK);
        assert!(response.text().await.unwrap().contains("actual-upstream"));
        assert_eq!(harness.upstream_count.load(Ordering::Relaxed), 2);
        let log_list = harness.logs(2).await;
        assert_eq!(
            log_list.iter().filter(|row| row.is_final_attempt).count(),
            1
        );
        assert!(
            log_list
                .iter()
                .any(|row| row.error_code.as_deref() == Some("upstream_rejected"))
        );
        harness.close().await;
    });
}

#[test]
fn routing_retry_log_failure_stops_additional_attempts_and_next_credential_error_finalizes_previous()
 {
    tauri::async_runtime::block_on(async {
        let harness =
            RetryHarness::new(&["dead", "success"], "idempotent_only", "routing", 3, true).await;
        harness.database.transaction(|transaction| {
            transaction.execute_batch("CREATE TRIGGER reject_retry_log BEFORE INSERT ON request_logs BEGIN SELECT RAISE(ABORT,'injected'); END;")?;
            Ok(())
        }).unwrap();
        assert!(
            harness
                .request()
                .await
                .text()
                .await
                .unwrap()
                .contains("upstream_unavailable")
        );
        assert_eq!(harness.upstream_count.load(Ordering::Relaxed), 0);
        assert_eq!(harness.runtime.status(harness.port).log_write_failures, 1);
        harness.close().await;
        let harness = RetryHarness::new(
            &["dead", "credential_fail"],
            "idempotent_only",
            "routing",
            3,
            true,
        )
        .await;
        assert!(
            harness
                .request()
                .await
                .text()
                .await
                .unwrap()
                .contains("keychain_unavailable")
        );
        let log_list = harness.logs(1).await;
        assert_eq!(log_list[0].is_success, Some(false));
        assert_eq!(
            log_list[0].error_code.as_deref(),
            Some("upstream_unavailable")
        );
        assert_eq!(
            log_list[0].request_error_code.as_deref(),
            Some("keychain_unavailable")
        );
        assert_eq!(log_list[0].request_outcome, Some(RequestOutcome::Failure));
        assert_eq!(log_list[0].cost_nano_usd, Some(0));
        assert_eq!(harness.upstream_count.load(Ordering::Relaxed), 0);
        harness.close().await;
    });
}

#[test]
fn routing_retry_shutdown_in_backoff_and_total_deadline_preserve_physical_attempt_results() {
    tauri::async_runtime::block_on(async {
        let harness =
            RetryHarness::new(&["dead", "success"], "idempotent_only", "routing", 3, true).await;
        let url = harness.url.clone();
        let request = tokio::spawn(async move {
            reqwest::Client::new()
                .post(url)
                .json(&serde_json::json!({"model":"model-a","messages":[]}))
                .send()
                .await
                .unwrap()
                .text()
                .await
                .unwrap()
        });
        for _ in 0..200 {
            if !harness
                .database
                .routing_logs(&query())
                .unwrap()
                .items
                .is_empty()
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
        harness.runtime.stop(harness.port).await.unwrap();
        assert!(request.await.unwrap().contains("cancelled"));
        let log_list = harness.logs(1).await;
        assert_eq!(log_list[0].is_success, Some(false));
        assert_eq!(log_list[0].request_outcome, Some(RequestOutcome::Cancelled));
        assert_eq!(
            log_list[0].error_code.as_deref(),
            Some("upstream_unavailable")
        );
        let summary = harness.database.usage_summary(&query()).unwrap();
        assert_eq!(summary.request_count, 1);
        assert_eq!(summary.outcome_sample_count, 0);
        assert_eq!(summary.failed_count, 0);
        assert_eq!(harness.upstream_count.load(Ordering::Relaxed), 0);
        harness.close().await;
        let harness = RetryHarness::new(
            &["slow_dead", "dead", "success"],
            "idempotent_only",
            "routing",
            3,
            true,
        )
        .await;
        harness
            .database
            .transaction(|transaction| {
                transaction.execute(
                    "UPDATE routing_configs SET request_timeout_seconds=1 WHERE tool_id='codex'",
                    [],
                )?;
                Ok(())
            })
            .unwrap();
        assert!(
            harness
                .request()
                .await
                .text()
                .await
                .unwrap()
                .contains("upstream_timeout")
        );
        let log_list = harness.logs(2).await;
        let last = log_list.iter().find(|row| row.is_final_attempt).unwrap();
        assert_eq!(last.attempt_number, 2);
        assert_eq!(last.is_success, Some(false));
        assert_eq!(last.request_outcome, Some(RequestOutcome::Failure));
        assert_eq!(last.request_error_code.as_deref(), Some("upstream_timeout"));
        assert!(last.request_latency_ms.unwrap() >= 950);
        assert_eq!(harness.upstream_count.load(Ordering::Relaxed), 0);
        harness.close().await;
    });
}

#[test]
fn routing_retry_interrupted_persisted_attempts_finalize_once_without_changing_usage_or_health() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let provider = ProviderService::save(&database, &create_request("interrupted")).unwrap();
    let request_id = Uuid::new_v4();
    for attempt_number in 1..=2 {
        let metadata = RoutingAttemptMetadata {
            attempt_number,
            dispatch_state: DispatchState::NotDispatched,
            is_final_attempt: false,
            request_latency_ms: None,
            request_first_byte_ms: None,
            request_outcome: None,
            request_error_code: None,
        };
        database
            .record_routing_attempt(
                Uuid::new_v4(),
                request_id,
                &ToolId::Codex,
                provider.provider_id,
                "model-a",
                None,
                5,
                None,
                Some(false),
                Some("upstream_unavailable"),
                None,
                None,
                Some(&metadata),
            )
            .unwrap();
    }
    assert_eq!(database.usage_summary(&query()).unwrap().request_count, 0);
    drop(database);
    let database = Database::open(&root.paths).unwrap();
    let log_list = database.routing_logs(&query()).unwrap().items;
    let last = log_list.iter().find(|row| row.is_final_attempt).unwrap();
    assert_eq!(last.attempt_number, 2);
    assert_eq!(last.request_outcome, Some(RequestOutcome::Unknown));
    assert_eq!(last.request_error_code.as_deref(), Some("interrupted"));
    assert_eq!(last.is_success, Some(false));
    assert_eq!(last.cost_nano_usd, Some(0));
    let summary = database.usage_summary(&query()).unwrap();
    assert_eq!(
        (
            summary.request_count,
            summary.attempt_count,
            summary.outcome_sample_count
        ),
        (1, 2, 0)
    );
    assert_eq!(
        database.list_provider_health(&ToolId::Codex).unwrap()[0].total_requests,
        2
    );
    drop(database);
    let database = Database::open(&root.paths).unwrap();
    assert_eq!(
        database
            .routing_logs(&query())
            .unwrap()
            .items
            .iter()
            .filter(|row| row.is_final_attempt)
            .count(),
        1
    );
}

#[test]
fn routing_retry_v2_migration_keeps_legacy_outcomes_and_verified_backup() {
    let root = TestRoot::new();
    let connection = rusqlite::Connection::open(&root.paths.database_path).unwrap();
    connection
        .execute_batch(include_str!("../../migrations/0001_initial.sql"))
        .unwrap();
    connection
        .execute_batch(include_str!(
            "../../migrations/0002_add_circuit_probe_generation.sql"
        ))
        .unwrap();
    connection.execute("INSERT INTO request_logs(attempt_id,request_id,tool_id,data_source,is_final_attempt,is_success,created_at) VALUES(?1,?2,'codex','routing',1,1,0)",rusqlite::params![Uuid::new_v4().to_string(),Uuid::new_v4().to_string()]).unwrap();
    connection.pragma_update(None, "user_version", 2).unwrap();
    drop(connection);
    let database = Database::open(&root.paths).unwrap();
    let summary = database.usage_summary(&query()).unwrap();
    assert_eq!(
        (
            summary.request_count,
            summary.success_count,
            summary.outcome_sample_count
        ),
        (1, 1, 1)
    );
    assert_eq!(
        database.routing_logs(&query()).unwrap().items[0].request_outcome,
        None
    );
    let connection = database.connection.lock().unwrap();
    let backup_path: String = connection
        .query_row("SELECT backup_path FROM backup_records", [], |row| {
            row.get(0)
        })
        .unwrap();
    let backup = rusqlite::Connection::open_with_flags(
        root.paths.config_dir.join(backup_path),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    assert_eq!(
        backup
            .query_row("PRAGMA user_version", [], |row| row.get::<_, u32>(0))
            .unwrap(),
        2
    );
    assert_eq!(backup.query_row("SELECT COUNT(*) FROM pragma_table_info('request_logs') WHERE name='request_outcome'",[],|row|row.get::<_,u32>(0)).unwrap(),0);
}

#[test]
fn routing_retry_v3_backup_index_failure_rolls_back_all_columns_and_version() {
    let root = TestRoot::new();
    let connection = rusqlite::Connection::open(&root.paths.database_path).unwrap();
    connection
        .execute_batch(include_str!("../../migrations/0001_initial.sql"))
        .unwrap();
    connection
        .execute_batch(include_str!(
            "../../migrations/0002_add_circuit_probe_generation.sql"
        ))
        .unwrap();
    connection.execute_batch("CREATE TRIGGER reject_backup_index BEFORE INSERT ON backup_records BEGIN SELECT RAISE(ABORT,'injected'); END; PRAGMA user_version=2;").unwrap();
    drop(connection);
    assert!(Database::open(&root.paths).is_err());
    let connection = rusqlite::Connection::open(&root.paths.database_path).unwrap();
    assert_eq!(
        connection
            .query_row("PRAGMA user_version", [], |row| row.get::<_, u32>(0))
            .unwrap(),
        2
    );
    assert_eq!(connection.query_row("SELECT COUNT(*) FROM pragma_table_info('request_logs') WHERE name IN ('request_outcome','request_error_code','attempt_number','dispatch_state')",[],|row|row.get::<_,u32>(0)).unwrap(),0);
}
