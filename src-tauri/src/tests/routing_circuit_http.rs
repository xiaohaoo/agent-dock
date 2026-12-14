use super::*;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

#[test]
fn routing_circuit_http_probe_is_exclusive_cancel_releases_and_success_restores() {
    let root = TestRoot::new();
    let database = Arc::new(Database::open(&root.paths).unwrap());
    let provider = ProviderService::save(&database, &create_request("http-probe")).unwrap();
    let request_count = Arc::new(AtomicU64::new(0));
    tauri::async_runtime::block_on(async {
        let upstream_listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let upstream_port = upstream_listener.local_addr().unwrap().port();
        let counter = request_count.clone();
        let (shutdown_sender, shutdown_receiver) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            let app=axum::Router::new().route("/v1/chat/completions",axum::routing::post(move |axum::Json(payload):axum::Json<serde_json::Value>| {
                counter.fetch_add(1,Ordering::Relaxed);
                async move {
                    use axum::response::IntoResponse;
                    if payload["fixture"]=="wait" {
                        let first=futures_util::stream::once(async {Ok::<_,std::io::Error>("{\"partial\":")});
                        let stream=futures_util::StreamExt::chain(first,futures_util::stream::pending());
                        return ([(axum::http::header::CONTENT_TYPE,"application/json")],axum::body::Body::from_stream(stream)).into_response();
                    }
                    axum::Json(serde_json::json!({"id":"probe-fixture","object":"chat.completion","model":"model-a","choices":[{"index":0,"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}]})).into_response()
                }
            }));
            axum::serve(upstream_listener, app)
                .with_graceful_shutdown(async {
                    let _ = shutdown_receiver.await;
                })
                .await
                .unwrap();
        });
        database.transaction(|transaction| {
            transaction.execute("UPDATE providers SET base_url=?1,protocol='openai_chat',route_eligibility='allowed',verification_state='verified' WHERE id=?2",rusqlite::params![format!("http://127.0.0.1:{upstream_port}"),provider.provider_id.to_string()])?;
            transaction.execute("INSERT INTO tool_bindings(tool_id,mode,updated_at) VALUES('codex','routing',0)",[])?;
            transaction.execute("INSERT INTO route_credentials(tool_id,auth_mode,updated_at) VALUES('codex','loopback_untrusted',0)",[])?;
            transaction.execute("INSERT INTO routing_members(tool_id,provider_id,member_type) VALUES('codex',?1,'failover')",[provider.provider_id.to_string()])?;
            transaction.execute("INSERT INTO provider_health(tool_id,provider_id,state,opened_at,updated_at) VALUES('codex',?1,'open',0,0)",[provider.provider_id.to_string()])?;
            Ok(())
        }).unwrap();
        super::provider_network::permit_fixture_loopback(&database);
        let runtime = RoutingRuntime::with_dependencies(
            database.clone(),
            Arc::new(MemoryCredentialStore(Mutex::new(HashMap::new()))),
        )
        .with_test_contracts(vec![
            contract::ToolContract::parse(include_str!(
                "../../contracts/fixtures/routing_loopback_test.toml"
            ))
            .unwrap(),
        ]);
        let port_probe = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = port_probe.local_addr().unwrap().port();
        drop(port_probe);
        runtime.start(port).await.unwrap();
        let url = format!("http://127.0.0.1:{port}/agent-dock/codex/v1/chat/completions");
        let client = reqwest::Client::new();
        let request = client
            .post(&url)
            .json(&serde_json::json!({"model":"model-a","messages":[],"fixture":"wait"}));
        let active = tokio::spawn(async move { request.send().await });
        for _ in 0..100 {
            if request_count.load(Ordering::Relaxed) == 1
                && database.list_provider_health(&ToolId::Codex).unwrap()[0].probe_in_flight
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(!active.is_finished(), "未完成的JSON必须继续缓冲");
        assert!(database.list_provider_health(&ToolId::Codex).unwrap()[0].probe_in_flight);
        let blocked = client
            .post(&url)
            .json(&serde_json::json!({"model":"model-a","messages":[]}))
            .send()
            .await
            .unwrap();
        assert_eq!(blocked.status(), reqwest::StatusCode::BAD_GATEWAY);
        assert!(blocked.text().await.unwrap().contains("route_not_found"));
        assert_eq!(request_count.load(Ordering::Relaxed), 1);
        active.abort();
        assert!(active.await.unwrap_err().is_cancelled());
        for _ in 0..100 {
            if !database.list_provider_health(&ToolId::Codex).unwrap()[0].probe_in_flight {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(!database.list_provider_health(&ToolId::Codex).unwrap()[0].probe_in_flight);
        for index in 1..=2 {
            let response = client
                .post(&url)
                .json(&serde_json::json!({"model":"model-a","messages":[]}))
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), reqwest::StatusCode::OK);
            assert!(
                response
                    .text()
                    .await
                    .unwrap()
                    .contains("\"content\":\"ok\"")
            );
            for _ in 0..100 {
                if database.list_provider_health(&ToolId::Codex).unwrap()[0].consecutive_successes
                    == index
                {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            let health = database
                .list_provider_health(&ToolId::Codex)
                .unwrap()
                .remove(0);
            assert_eq!(health.consecutive_successes, index);
            assert_eq!(
                health.state,
                if index == 1 { "half_open" } else { "closed" }
            );
        }
        // 预发送凭据失败也必须释放探测租约，不能永久占满半开状态。
        database.transaction(|transaction| {
            transaction.execute("UPDATE providers SET auth_type='api_key' WHERE id=?1",[provider.provider_id.to_string()])?;
            transaction.execute("UPDATE provider_health SET state='open',opened_at=0,circuit_epoch=circuit_epoch+1 WHERE tool_id='codex'",[])?;
            Ok(())
        }).unwrap();
        let response = client
            .post(&url)
            .json(&serde_json::json!({"model":"model-a","messages":[]}))
            .send()
            .await
            .unwrap();
        assert!(
            response
                .text()
                .await
                .unwrap()
                .contains("keychain_unavailable")
        );
        for _ in 0..100 {
            if !database.list_provider_health(&ToolId::Codex).unwrap()[0].probe_in_flight {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(!database.list_provider_health(&ToolId::Codex).unwrap()[0].probe_in_flight);
        assert_eq!(request_count.load(Ordering::Relaxed), 3);
        assert_eq!(runtime.status(port).log_write_failures, 0);
        runtime.stop(port).await.unwrap();
        let _ = shutdown_sender.send(());
        server.await.unwrap();
    });
}
