use super::*;
use crate::domain::credential::CredentialRef;
use crate::domain::provider_network::{parse_url, validate_addresses};
use std::{
    net::SocketAddr,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

pub(super) fn permit_fixture_loopback(database: &Database) {
    // 显式标注隔离合成上游的本机分类和许可，不改变生产默认值或资格门禁。
    database.transaction(|transaction| {
        transaction.execute("UPDATE providers SET category='local' WHERE base_url LIKE 'http://127.0.0.1:%' OR base_url LIKE 'http://localhost:%' OR base_url LIKE 'https://127.0.0.1:%' OR base_url LIKE 'https://localhost:%'", [])?;
        transaction.execute("INSERT INTO settings(key,value_json,updated_at) VALUES('app.preferences','{\"theme\":\"system\",\"language\":\"zh-CN\",\"backupPolicy\":\"on_change\",\"allowLocalProvider\":true}',0) ON CONFLICT(key) DO UPDATE SET value_json=json_set(settings.value_json,'$.allowLocalProvider',json('true'))", [])?;
        Ok(())
    }).unwrap();
}

#[test]
fn provider_network_address_matrix_rejects_reserved_metadata_mixed_and_unconsented_private() {
    for address in [
        "127.0.0.1:80",
        "10.0.0.1:80",
        "172.16.0.1:80",
        "192.168.1.1:80",
        "[::1]:80",
        "[fd01::1]:80",
        "[::ffff:127.0.0.1]:80",
    ] {
        let address: SocketAddr = address.parse().unwrap();
        assert!(validate_addresses(&[address], false).is_err(), "{address}");
        validate_addresses(&[address], true).unwrap();
    }
    for address in [
        "0.0.0.0:80",
        "169.254.169.254:80",
        "100.100.100.200:80",
        "224.0.0.1:80",
        "255.255.255.255:80",
        "192.0.2.1:80",
        "198.18.0.1:80",
        "[::]:80",
        "[fe80::1]:80",
        "[ff02::1]:80",
        "[2001:db8::1]:80",
        "[2002:7f00:1::]:80",
        "[::ffff:169.254.169.254]:80",
        "[fd00:ec2::254]:80",
    ] {
        let address: SocketAddr = address.parse().unwrap();
        for allowance in [false, true] {
            assert!(
                validate_addresses(&[address], allowance).is_err(),
                "{address}"
            );
        }
    }
    let public: SocketAddr = "8.8.8.8:443".parse().unwrap();
    validate_addresses(
        &[public, "[2606:4700:4700::1111]:443".parse().unwrap()],
        false,
    )
    .unwrap();
    assert!(validate_addresses(&[public, "127.0.0.1:443".parse().unwrap()], false).is_err());
    assert!(validate_addresses(&[], true).is_err());
    assert!(validate_addresses(&vec![public; 17], true).is_err());
}

#[test]
fn provider_network_url_boundary_rejects_credentials_queries_control_and_zero_port() {
    for url in [
        "file:///secret",
        "https://user:key@example.com",
        "https://example.com?a=b",
        "https://example.com/#token",
        "https://example.com:0",
        " https://example.com",
        "https://example.com\n",
    ] {
        assert!(parse_url(url).is_err(), "{url:?}");
    }
    for url in [
        "https://example.com/v1",
        "http://127.0.0.1:8000",
        "http://[::1]:8080/v1",
    ] {
        parse_url(url).unwrap();
    }
}

struct ObservedCredentialStore {
    database: Arc<Database>,
    read_count: AtomicU64,
    change_during_read: bool,
    revoke_during_read: std::sync::atomic::AtomicBool,
}
impl CredentialStore for ObservedCredentialStore {
    fn get(&self, _: &CredentialRef) -> Result<Option<SecretValue>, CommandError> {
        self.read_count.fetch_add(1, Ordering::SeqCst);
        if self.revoke_during_read.load(Ordering::SeqCst) {
            self.database.transaction(|transaction| {
                transaction.execute("UPDATE settings SET value_json=json_set(value_json,'$.allowLocalProvider',json('false')) WHERE key='app.preferences'", [])?;
                Ok(())
            })?;
        }
        if self.change_during_read {
            self.database.transaction(|transaction| {
                transaction.execute("UPDATE providers SET revision=revision+1", [])?;
                Ok(())
            })?;
        }
        Ok(Some(SecretValue::new(b"isolated-network-key".to_vec())))
    }
    fn set(&self, _: &CredentialRef, _: &SecretValue) -> Result<(), CommandError> {
        unreachable!("测试只读凭据")
    }
    fn delete(&self, _: &CredentialRef) -> Result<(), CommandError> {
        unreachable!("测试只读凭据")
    }
}

#[test]
fn provider_network_connection_requires_both_local_category_and_saved_permission_before_reading_key()
 {
    let root = TestRoot::new();
    let database = Arc::new(Database::open(&root.paths).unwrap());
    let provider = ProviderService::save(&database, &create_request("出站边界")).unwrap();
    let store = ObservedCredentialStore {
        database: database.clone(),
        read_count: AtomicU64::new(0),
        change_during_read: false,
        revoke_during_read: std::sync::atomic::AtomicBool::new(false),
    };
    tauri::async_runtime::block_on(async {
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        database.transaction(|transaction| {
            transaction.execute("UPDATE providers SET base_url=?1,auth_type='api_key' WHERE id=?2",rusqlite::params![format!("http://127.0.0.1:{port}/health"),provider.provider_id.to_string()])?;
            transaction.execute("INSERT INTO provider_credentials(provider_id,credential_kind,keychain_service,keychain_account,updated_at) VALUES(?1,'api_key','agent-dock',?2,0)",rusqlite::params![provider.provider_id.to_string(),format!("provider/{}/api_key/{}",provider.provider_id,Uuid::new_v4())])?;
            Ok(())
        }).unwrap();
        let request = ConnectionTestRequest {
            provider_id: provider.provider_id,
            expected_revision: 0,
            timeout_seconds: 2,
            credential_slot: None,
            credential_operation_id: None,
        };
        assert!(matches!(
            ProviderService::test_connection(&database, &store, &request)
                .await
                .unwrap_err()
                .code,
            ErrorCode::PermissionDenied
        ));
        permit_fixture_loopback(&database);
        database
            .transaction(|transaction| {
                transaction.execute("UPDATE providers SET category='custom'", [])?;
                Ok(())
            })
            .unwrap();
        assert!(matches!(
            ProviderService::test_connection(&database, &store, &request)
                .await
                .unwrap_err()
                .code,
            ErrorCode::PermissionDenied
        ));
        assert_eq!(store.read_count.load(Ordering::SeqCst), 0);
        let request_count = Arc::new(AtomicU64::new(0));
        let counter = request_count.clone();
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                axum::Router::new().route(
                    "/health",
                    axum::routing::get(move |headers: axum::http::HeaderMap| {
                        counter.fetch_add(1, Ordering::SeqCst);
                        async move {
                            assert_eq!(
                                headers.get("authorization").unwrap(),
                                "Bearer isolated-network-key"
                            );
                            axum::http::StatusCode::NO_CONTENT
                        }
                    }),
                ),
            )
            .await
            .unwrap();
        });
        permit_fixture_loopback(&database);
        let reply = ProviderService::test_connection(&database, &store, &request)
            .await
            .unwrap();
        assert_eq!(reply.status_code, Some(204));
        assert_eq!(request_count.load(Ordering::SeqCst), 1);
        let changing_store = ObservedCredentialStore {
            database: database.clone(),
            read_count: AtomicU64::new(0),
            change_during_read: true,
            revoke_during_read: std::sync::atomic::AtomicBool::new(false),
        };
        assert!(matches!(
            ProviderService::test_connection(&database, &changing_store, &request)
                .await
                .unwrap_err()
                .code,
            ErrorCode::Conflict
        ));
        assert_eq!(request_count.load(Ordering::SeqCst), 1);
        server.abort();
        let _ = server.await;
    });
}

#[test]
fn provider_network_route_permission_revocation_blocks_the_next_attempt() {
    let root = TestRoot::new();
    let database = Arc::new(Database::open(&root.paths).unwrap());
    let provider = ProviderService::save(&database, &create_request("路由网络许可")).unwrap();
    let store = Arc::new(ObservedCredentialStore {
        database: database.clone(),
        read_count: AtomicU64::new(0),
        change_during_read: false,
        revoke_during_read: std::sync::atomic::AtomicBool::new(false),
    });
    tauri::async_runtime::block_on(async {
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let upstream_port = listener.local_addr().unwrap().port();
        let packet_count = Arc::new(AtomicU64::new(0));
        let counter = packet_count.clone();
        let stream_counter = packet_count.clone();
        let server = tokio::spawn(async move {
            let app = axum::Router::new().route("/v1/chat/completions",axum::routing::post(move || {
                counter.fetch_add(1,Ordering::SeqCst);
                async {axum::Json(serde_json::json!({"id":"network-fixture","object":"chat.completion","model":"model-a","choices":[{"index":0,"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}]}))}
            })).route("/v1beta/models/{model}", axum::routing::post(move |uri: axum::http::Uri, headers: axum::http::HeaderMap, axum::Json(payload): axum::Json<serde_json::Value>| {
                let counter = stream_counter.clone();
                async move {
                    assert_eq!(uri.path(), "/v1beta/models/model-a:streamGenerateContent");
                    assert_eq!(uri.query(), Some("alt=sse"));
                    assert_eq!(headers.get("x-goog-api-key").unwrap(), "isolated-network-key");
                    assert!(payload["contents"].is_array());
                    counter.fetch_add(1, Ordering::SeqCst);
                    ([("content-type", "text/event-stream")], "data: {\"responseId\":\"g1\",\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"network-gemini\"}]}}]}\n\ndata: {\"responseId\":\"g1\",\"candidates\":[{\"content\":{\"parts\":[]},\"finishReason\":\"STOP\"}],\"usageMetadata\":{\"promptTokenCount\":4,\"candidatesTokenCount\":2,\"totalTokenCount\":6}}\n\n")
                }
            }));
            axum::serve(listener, app).await.unwrap();
        });
        database.transaction(|transaction| {
            transaction.execute("UPDATE providers SET base_url=?1,category='local',protocol='openai_chat',auth_type='api_key',route_eligibility='allowed',verification_state='verified' WHERE id=?2",rusqlite::params![format!("http://127.0.0.1:{upstream_port}"),provider.provider_id.to_string()])?;
            transaction.execute("INSERT INTO provider_credentials(provider_id,credential_kind,keychain_service,keychain_account,updated_at) VALUES(?1,'api_key','agent-dock',?2,0)",rusqlite::params![provider.provider_id.to_string(),format!("provider/{}/api_key/{}",provider.provider_id,Uuid::new_v4())])?;
            transaction.execute("INSERT INTO tool_bindings(tool_id,mode,updated_at) VALUES('codex','routing',0)",[])?;
            transaction.execute("INSERT INTO routing_members(tool_id,provider_id,member_type) VALUES('codex',?1,'failover')",[provider.provider_id.to_string()])?;
            transaction.execute("INSERT INTO route_credentials(tool_id,auth_mode,updated_at) VALUES('codex','loopback_untrusted',0)",[])?;
            Ok(())
        }).unwrap();
        let runtime = RoutingRuntime::with_dependencies(database.clone(), store.clone())
            .with_test_contracts(vec![
                contract::ToolContract::parse(include_str!(
                    "../../contracts/fixtures/routing_loopback_test.toml"
                ))
                .unwrap(),
            ]);
        let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = probe.local_addr().unwrap().port();
        drop(probe);
        runtime.start(port).await.unwrap();
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(std::time::Duration::from_secs(5))
            .build()
            .unwrap();
        for allow in [false, true, false] {
            let current = database.settings().unwrap();
            SettingsService::save(
                &database,
                &SettingsWriteRequest {
                    operation_id: Uuid::new_v4(),
                    expected_revision: current.revision,
                    confirm: true,
                    patch: SettingsPatch {
                        theme: current.theme,
                        language: current.language,
                        listen_port: current.listen_port,
                        backup_policy: current.backup_policy,
                        allow_local_provider: allow,
                    },
                },
            )
            .unwrap();
            let response = client
                .post(format!(
                    "http://127.0.0.1:{port}/agent-dock/codex/v1/chat/completions"
                ))
                .json(&serde_json::json!({"model":"model-a","messages":[]}))
                .send()
                .await
                .unwrap();
            if allow {
                assert_eq!(response.status(), reqwest::StatusCode::OK);
                response.bytes().await.unwrap();
            } else {
                assert_eq!(response.status(), reqwest::StatusCode::BAD_GATEWAY);
                assert!(response.text().await.unwrap().contains("permission_denied"));
            }
        }
        assert_eq!(packet_count.load(Ordering::SeqCst), 1);
        assert_eq!(store.read_count.load(Ordering::SeqCst), 1);
        permit_fixture_loopback(&database);
        store.revoke_during_read.store(true, Ordering::SeqCst);
        let response = client
            .post(format!(
                "http://127.0.0.1:{port}/agent-dock/codex/v1/chat/completions"
            ))
            .json(&serde_json::json!({"model":"model-a","messages":[]}))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::BAD_GATEWAY);
        assert!(response.text().await.unwrap().contains("conflict"));
        assert!(!database.settings().unwrap().allow_local_provider);
        assert_eq!(packet_count.load(Ordering::SeqCst), 1);
        assert_eq!(store.read_count.load(Ordering::SeqCst), 2);
        // 合成 Gemini 上游验证受信任的协议查询参数不会被基址校验误拒绝。
        permit_fixture_loopback(&database);
        store.revoke_during_read.store(false, Ordering::SeqCst);
        database
            .transaction(|transaction| {
                transaction.execute(
                    "UPDATE providers SET protocol='gemini_native' WHERE id=?1",
                    [provider.provider_id.to_string()],
                )?;
                Ok(())
            })
            .unwrap();
        let response = client
            .post(format!("http://127.0.0.1:{port}/agent-dock/codex/v1/chat/completions"))
            .json(&serde_json::json!({"model":"model-a","messages":[{"role":"user","content":"hello"}],"stream":true}))
            .send().await.unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::OK);
        let body = response.text().await.unwrap();
        assert!(
            body.contains("network-gemini") && body.contains("[DONE]"),
            "{body}"
        );
        assert_eq!(packet_count.load(Ordering::SeqCst), 2);
        assert_eq!(store.read_count.load(Ordering::SeqCst), 3);
        database
            .transaction(|transaction| {
                transaction.execute(
                    "UPDATE providers SET base_url=base_url || '?alt=sse' WHERE id=?1",
                    [provider.provider_id.to_string()],
                )?;
                Ok(())
            })
            .unwrap();
        let response = client
            .post(format!(
                "http://127.0.0.1:{port}/agent-dock/codex/v1/chat/completions"
            ))
            .json(&serde_json::json!({"model":"model-a","messages":[],"stream":true}))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::BAD_GATEWAY);
        assert!(response.text().await.unwrap().contains("invalid_input"));
        assert_eq!(packet_count.load(Ordering::SeqCst), 2);
        assert_eq!(store.read_count.load(Ordering::SeqCst), 3);
        runtime.stop(port).await.unwrap();
        server.abort();
        let _ = server.await;
    });
}

#[test]
fn provider_network_settings_default_false_legacy_hash_cas_and_reopen_preserve_explicit_permission()
{
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    assert!(!database.settings().unwrap().allow_local_provider);
    let legacy = serde_json::json!({"theme":"system","language":"zh-CN","listenPort":15721,"backupPolicy":"on_change"});
    let patch: SettingsPatch = serde_json::from_value(legacy.clone()).unwrap();
    assert!(!patch.allow_local_provider);
    assert_eq!(serde_json::to_value(&patch).unwrap(), legacy);
    let request = SettingsWriteRequest {
        operation_id: Uuid::new_v4(),
        expected_revision: 0,
        patch: SettingsPatch {
            allow_local_provider: true,
            ..patch
        },
        confirm: true,
    };
    let view = SettingsService::save(&database, &request).unwrap();
    assert!(view.allow_local_provider);
    assert!(
        SettingsService::save(&database, &request)
            .unwrap()
            .allow_local_provider
    );
    let stale = SettingsWriteRequest {
        operation_id: Uuid::new_v4(),
        ..request
    };
    assert!(matches!(
        SettingsService::save(&database, &stale).unwrap_err().code,
        ErrorCode::Conflict
    ));
    drop(database);
    let database = Database::open(&root.paths).unwrap();
    assert!(database.settings().unwrap().allow_local_provider);
}
