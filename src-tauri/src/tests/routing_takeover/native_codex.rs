use super::*;
use crate::{
    application::{
        app_service::AppService, credential_input::CredentialInputStore,
        credential_service::CredentialService, routing_native_service::RoutingNativeService,
        routing_runtime::RoutingRuntime,
    },
    domain::{credential::*, routing_takeover::*, usage::UsageQuery},
    platform::{AppPaths, backup, credential::SystemCredentialStore},
};
use std::path::Path;

// 隔离测试只记录自己创建的随机引用，正常结束和失败清理均不枚举其他账号。
struct ScopedStore {
    root: PathBuf,
    reference_list: Mutex<Vec<CredentialRef>>,
}
impl CredentialStore for ScopedStore {
    fn get(&self, reference: &CredentialRef) -> Result<Option<SecretValue>, CommandError> {
        SystemCredentialStore.get(reference)
    }
    fn set(&self, reference: &CredentialRef, secret: &SecretValue) -> Result<(), CommandError> {
        let mut references = self.reference_list.lock().unwrap();
        references.push(reference.clone());
        fs::write(
            self.root.join("references.json"),
            serde_json::to_vec_pretty(&*references).unwrap(),
        )
        .unwrap();
        SystemCredentialStore.set(reference, secret)
    }
    fn delete(&self, reference: &CredentialRef) -> Result<(), CommandError> {
        SystemCredentialStore.delete(reference)
    }
}
impl Drop for ScopedStore {
    fn drop(&mut self) {
        for reference in self.reference_list.get_mut().unwrap().iter() {
            let _ = SystemCredentialStore.delete(reference);
        }
    }
}

async fn observe_cli(root: &Path, phase: &str) {
    fs::write(root.join("phase.txt"), phase).unwrap();
    let mut command = tokio::process::Command::new(root.join("bin/codex.exe"));
    command
        .args([
            "exec",
            "--ephemeral",
            "--skip-git-repo-check",
            "--sandbox",
            "read-only",
            "--color",
            "never",
            "Use the configured routing_probe MCP tool exactly once, then finish.",
        ])
        .current_dir(root.join("project"))
        .creation_flags(0x08000000)
        .kill_on_drop(true);
    let output = tokio::time::timeout(std::time::Duration::from_secs(60), command.output())
        .await
        .expect("原生Codex路由阶段超时")
        .unwrap();
    // 原生诊断可能含请求上下文，不持久保存stdout/stderr。
    assert!(output.status.success(), "原生Codex退出失败，阶段{phase}");
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("agent-dock-routing-fixture-ok"),
        "原生Codex未完成阶段{phase}"
    );
}

fn assert_direct(target: &Path, original: &[u8]) {
    let baseline: serde_json::Value =
        toml_edit::de::from_str(std::str::from_utf8(original).unwrap()).unwrap();
    let current: serde_json::Value =
        toml_edit::de::from_str(&fs::read_to_string(target).unwrap()).unwrap();
    for field in ["model", "model_provider", "model_providers"] {
        assert_eq!(current[field], baseline[field]);
    }
    assert_eq!(current["unknown"]["keep"], "original-user-setting");
}

#[test]
#[ignore = "需要固定官方Codex0.162.1三件套、随机CODEX_HOME/PATH、真实密钥链及回环合成上游"]
fn routing_native_codex_takeover_auth_stream_tools_restore_and_reopen() {
    tauri::async_runtime::block_on(async {
        let root =
            PathBuf::from(std::env::var_os("AGENT_DOCK_ROUTING_NATIVE_ROOT").expect("需要隔离根"));
        let marker = root
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .strip_prefix("routing-codex-I403-")
            .unwrap();
        assert_eq!(Uuid::parse_str(marker).unwrap().get_version_num(), 4);
        assert_eq!(
            fs::read_to_string(root.join(".agent-dock-fixture")).unwrap(),
            marker
        );
        assert_eq!(
            PathBuf::from(std::env::var_os("CODEX_HOME").unwrap()),
            root.join("native")
        );
        assert!(
            !crate::platform::native_skills::codex::shared_root()
                .unwrap()
                .exists()
        );
        let version = tokio::process::Command::new(root.join("bin/codex.exe"))
            .arg("--version")
            .creation_flags(0x08000000)
            .output()
            .await
            .unwrap();
        assert!(version.status.success());
        assert_eq!(
            String::from_utf8(version.stdout).unwrap().trim(),
            "codex-cli 0.162.1"
        );
        let target = root.join("native/config.toml");
        let original = fs::read(&target).unwrap();
        let original_auth = fs::read(root.join("native/auth.json")).unwrap();
        let upstream_url = std::env::var("AGENT_DOCK_ROUTING_NATIVE_URL").unwrap();
        let url = reqwest::Url::parse(&upstream_url).unwrap();
        assert_eq!(url.scheme(), "http");
        assert_eq!(url.host_str(), Some("127.0.0.1"));
        assert!(url.port().is_some());
        let paths = AppPaths::from_root(root.join("app")).unwrap();
        let database = Arc::new(Database::open(&paths).unwrap());
        let store = Arc::new(ScopedStore {
            root: root.clone(),
            reference_list: Mutex::new(Vec::new()),
        });
        let mut create = create_request("原生路由隔离Provider");
        create.patch.protocol = Protocol::OpenaiResponses;
        create.patch.auth_type = AuthType::ApiKey;
        create.patch.base_url = upstream_url;
        create.patch.models = vec!["route-model".into(), "original-model".into()];
        let provider = ProviderService::save(&database, &create).unwrap();
        let input = CredentialInputStore::default();
        let handle = input
            .prepare(CredentialInputRequest {
                provider_id: provider.provider_id,
                expected_revision: provider.revision,
                kind: CredentialKind::ApiKey,
                slot: String::new(),
            })
            .unwrap();
        input
            .upload(
                handle,
                std::env::var("AGENT_DOCK_ROUTING_NATIVE_KEY")
                    .unwrap()
                    .as_bytes(),
            )
            .unwrap();
        CredentialService::update(
            &database,
            store.as_ref(),
            &input,
            CredentialUpdateRequest {
                operation_id: Uuid::new_v4(),
                provider_id: provider.provider_id,
                expected_revision: provider.revision,
                confirm: true,
                change_list: vec![CredentialEdit::Set {
                    kind: CredentialKind::ApiKey,
                    slot: String::new(),
                    input_handle: handle,
                }],
            },
        )
        .unwrap();
        let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        // 明确登记隔离起点；本测试不证明Provider资格授予编排已经实现。
        database.transaction(|transaction| {
            transaction.execute("UPDATE providers SET route_eligibility='allowed',verification_state='verified' WHERE id=?1",[provider.provider_id.to_string()])?;
            transaction.execute("INSERT INTO routing_members(tool_id,provider_id,member_type,enabled) VALUES('codex',?1,'failover',1)",[provider.provider_id.to_string()])?;
            transaction.execute("INSERT INTO routing_configs(tool_id,updated_at) VALUES('codex',0)",[])?;
            transaction.execute("INSERT INTO tool_bindings(tool_id,mode,current_provider_id,direct_provider_id,revision,updated_at) VALUES('codex','direct',?1,?1,2,0)",[provider.provider_id.to_string()])?;
            transaction.execute("INSERT INTO settings(key,value_json,revision,updated_at) VALUES('routing.listen_port',?1,1,0)",[port.to_string()])?;
            Ok(())
        }).unwrap();
        crate::tests::provider_network::permit_fixture_loopback(&database);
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
        // 模拟旧版本已准备的 header_token；升级不轮换秘密，提交接管时更正模式。
        database
            .transaction(|transaction| {
                transaction.execute(
                    "UPDATE route_credentials SET auth_mode='header_token' WHERE tool_id='codex'",
                    [],
                )?;
                Ok(())
            })
            .unwrap();
        let previous_token = database
            .route_token_current(&ToolId::Codex)
            .unwrap()
            .unwrap();
        let runtime = RoutingRuntime::with_dependencies(database.clone(), store.clone());
        runtime.start(port).await.unwrap();
        let preview_request = RoutingNativePreviewRequest::Takeover {
            provider_id: provider.provider_id,
            model_id: "route-model".into(),
        };
        database
            .transaction(|transaction| {
                transaction.execute(
                    "UPDATE providers SET verification_state='unverified' WHERE id=?1",
                    [provider.provider_id.to_string()],
                )?;
                Ok(())
            })
            .unwrap();
        assert!(matches!(
            RoutingNativeService::preview(
                &database,
                &paths,
                store.as_ref(),
                &runtime,
                &preview_request
            )
            .await
            .unwrap_err()
            .code,
            ErrorCode::UnsupportedVersion
        ));
        database
            .transaction(|transaction| {
                transaction.execute(
                    "UPDATE providers SET verification_state='verified' WHERE id=?1",
                    [provider.provider_id.to_string()],
                )?;
                Ok(())
            })
            .unwrap();
        let review = RoutingNativeService::preview(
            &database,
            &paths,
            store.as_ref(),
            &runtime,
            &preview_request,
        )
        .await
        .unwrap();
        assert_eq!(review.contract_version, 7);
        assert_eq!(review.observed_version, "0.162.1");
        assert!(fs::read(&target).unwrap() == original);
        assert!(database.active_routing_takeover().unwrap().is_none());
        assert!(database.config_pending_target_paths().unwrap().is_empty());
        let request = match &review.selection {
            RoutingNativeSelection::Takeover { request, .. } => request.clone(),
            _ => panic!("接管预览类型不符"),
        };
        let publish = RoutingNativePublishRequest {
            selection: review.selection.clone(),
            cli_revision: review.cli_revision,
            confirm: true,
        };
        let unconfirmed = RoutingNativePublishRequest {
            confirm: false,
            ..publish.clone()
        };
        assert!(matches!(
            RoutingNativeService::publish(
                &database,
                &paths,
                store.as_ref(),
                &runtime,
                &unconfirmed
            )
            .await
            .unwrap_err()
            .code,
            ErrorCode::InvalidInput
        ));
        let stale_cli = RoutingNativePublishRequest {
            cli_revision: Some(1),
            ..publish.clone()
        };
        assert!(matches!(
            RoutingNativeService::publish(&database, &paths, store.as_ref(), &runtime, &stale_cli)
                .await
                .unwrap_err()
                .code,
            ErrorCode::Conflict
        ));
        let mut stale_source = publish.clone();
        if let RoutingNativeSelection::Takeover { source_sha256, .. } = &mut stale_source.selection
        {
            *source_sha256 = "0".repeat(64);
        }
        assert!(matches!(
            RoutingNativeService::publish(
                &database,
                &paths,
                store.as_ref(),
                &runtime,
                &stale_source
            )
            .await
            .unwrap_err()
            .code,
            ErrorCode::Conflict
        ));
        fs::write(
            &target,
            format!(
                "{}\n# external review change\n",
                std::str::from_utf8(&original).unwrap()
            ),
        )
        .unwrap();
        assert!(matches!(
            RoutingNativeService::publish(&database, &paths, store.as_ref(), &runtime, &publish)
                .await
                .unwrap_err()
                .code,
            ErrorCode::ExternalModified
        ));
        fs::write(&target, &original).unwrap();
        assert!(database.config_pending_target_paths().unwrap().is_empty());
        let first =
            RoutingNativeService::publish(&database, &paths, store.as_ref(), &runtime, &publish)
                .await
                .unwrap();
        let replay =
            RoutingNativeService::publish(&database, &paths, store.as_ref(), &runtime, &publish)
                .await
                .unwrap();
        assert_eq!(first.operation_id, replay.operation_id);
        assert_eq!(first.status, replay.status);
        let route_record = database
            .route_token_current(&ToolId::Codex)
            .unwrap()
            .unwrap();
        let route_token = store.get(&route_record.reference).unwrap().unwrap();
        assert_eq!(route_record.auth_mode, "api_key_token");
        assert_eq!(route_record.reference, previous_token.reference);
        assert_eq!(route_record.revision, previous_token.revision + 1);
        let route_bytes = fs::read(&target).unwrap();
        assert!(
            route_bytes
                .windows(route_token.bytes().len())
                .any(|part| part == route_token.bytes())
        );
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        for token in [None, Some("wrong-fixture-token")] {
            let outgoing = client
                .post(format!(
                    "http://127.0.0.1:{port}/agent-dock/codex/v1/responses"
                ))
                .json(&serde_json::json!({"model":"route-model","input":"auth rejection fixture"}));
            let outgoing = if let Some(token) = token {
                outgoing.bearer_auth(token)
            } else {
                outgoing
            };
            assert_eq!(outgoing.send().await.unwrap().status(), 401);
        }
        assert_eq!(
            client
                .post(format!("http://127.0.0.1:{port}/agent-dock/codex/unknown"))
                .bearer_auth(std::str::from_utf8(route_token.bytes()).unwrap())
                .json(&serde_json::json!({"model":"route-model"}))
                .send()
                .await
                .unwrap()
                .status(),
            404
        );
        observe_cli(&root, "routed").await;
        fs::write(
            &target,
            format!(
                "{}\n[projects.external]\ntrust_level='trusted'\n",
                fs::read_to_string(&target).unwrap()
            ),
        )
        .unwrap();
        database.prepare_routing_shutdown_intent().unwrap();
        let restore_review = RoutingNativeService::preview(
            &database,
            &paths,
            store.as_ref(),
            &runtime,
            &RoutingNativePreviewRequest::Restore,
        )
        .await
        .unwrap();
        let restore_publish = RoutingNativePublishRequest {
            selection: restore_review.selection,
            cli_revision: restore_review.cli_revision,
            confirm: true,
        };
        RoutingNativeService::publish(
            &database,
            &paths,
            store.as_ref(),
            &runtime,
            &restore_publish,
        )
        .await
        .unwrap();
        RoutingNativeService::publish(
            &database,
            &paths,
            store.as_ref(),
            &runtime,
            &restore_publish,
        )
        .await
        .unwrap();
        assert!(runtime.status(port).listening);
        assert_direct(&target, &original);
        observe_cli(&root, "restored_before_stop").await;
        runtime.stop(port).await.unwrap();
        drop(runtime);
        let plan = database.routing_resume_plan().unwrap().unwrap();
        let log_page = database
            .routing_logs(&UsageQuery {
                cursor: None,
                limit: 100,
                from_utc: None,
                to_utc: None,
                tool: Some(ToolId::Codex),
                provider_id: Some(provider.provider_id),
                model_id: None,
                data_source: None,
            })
            .unwrap();
        assert_eq!(log_page.items.len(), 2);
        assert!(
            log_page
                .items
                .iter()
                .all(|entry| entry.provider_id == Some(provider.provider_id)
                    && entry.requested_model.as_deref() == Some("route-model")
                    && entry.actual_model.as_deref() == Some("route-model")
                    && entry.status_code == Some(200))
        );
        drop(database);
        let database = Arc::new(Database::open(&paths).unwrap());
        assert_eq!(database.routing_resume_plan().unwrap(), Some(plan));
        let runtime = RoutingRuntime::with_dependencies(database.clone(), store.clone());
        AppService::resume_routing(database.clone(), paths.clone(), store.clone(), &runtime)
            .await
            .unwrap();
        observe_cli(&root, "resumed").await;
        AppService::prepare_close(database.clone(), &paths, store.as_ref(), &runtime)
            .await
            .unwrap();
        assert!(!runtime.status(port).listening);
        assert_direct(&target, &original);
        observe_cli(&root, "restored_after_reopen").await;
        runtime.stop(port).await.unwrap();
        drop(runtime);
        assert!(
            fs::read_to_string(&target)
                .unwrap()
                .contains("trust_level='trusted'")
        );
        assert!(fs::read(root.join("native/auth.json")).unwrap() == original_auth);
        assert!(
            !fs::read(&target)
                .unwrap()
                .windows(route_token.bytes().len())
                .any(|part| part == route_token.bytes())
        );
        let pending = database.config_pending_target_paths().unwrap();
        assert!(pending.is_empty());
        let (backup_path,reference_json):(String,String)=database.connection.lock().unwrap().query_row("SELECT backup_path,keychain_ref_json FROM backup_records WHERE tool_id='codex' AND backup_type='tool_first_write'",[],|row|Ok((row.get(0)?,row.get(1)?))).unwrap();
        let reference: CredentialRef = serde_json::from_str(&reference_json).unwrap();
        let restored = backup::decrypt_with_keychain(
            store.as_ref(),
            &reference,
            &fs::read(paths.config_dir.join(backup_path)).unwrap(),
        )
        .unwrap();
        assert!(restored.content.bytes() == original);
        let (takeover_path,takeover_reference):(String,String)=database.connection.lock().unwrap().query_row("SELECT backup_path,keychain_ref_json FROM backup_records WHERE tool_id='codex' AND backup_type='tool_takeover' AND operation_id=?1",[request.operation_id.to_string()],|row|Ok((row.get(0)?,row.get(1)?))).unwrap();
        let takeover_reference: CredentialRef = serde_json::from_str(&takeover_reference).unwrap();
        let takeover_baseline = backup::decrypt_with_keychain(
            store.as_ref(),
            &takeover_reference,
            &fs::read(paths.config_dir.join(takeover_path)).unwrap(),
        )
        .unwrap();
        assert!(takeover_baseline.content.bytes() == original);
        // 实例锁文件在Windows按排他共享模式持有，关库后再扫描完整应用目录。
        drop(database);
        let mut directory_list = vec![paths.config_dir.clone()];
        while let Some(directory) = directory_list.pop() {
            for entry in fs::read_dir(directory).unwrap() {
                let entry = entry.unwrap();
                let kind = entry.file_type().unwrap();
                assert!(!kind.is_symlink());
                if kind.is_dir() {
                    directory_list.push(entry.path());
                } else {
                    let bytes = fs::read(entry.path()).unwrap();
                    assert!(
                        !bytes
                            .windows(route_token.bytes().len())
                            .any(|part| part == route_token.bytes()),
                        "应用配置不得保存路由令牌正文"
                    );
                }
            }
        }
        let references = store.reference_list.lock().unwrap().clone();
        for reference in &references {
            SystemCredentialStore.delete(reference).unwrap();
            assert!(SystemCredentialStore.get(reference).unwrap().is_none());
        }
        fs::write(root.join("backend-report.json"),serde_json::to_vec_pretty(&serde_json::json!({"providerId":provider.provider_id,"port":port,"phaseList":["routed","restored_before_stop","resumed","restored_after_reopen"],"tokenProjected":true,"wrongTokenRejected":true,"wrongPathRejected":true,"originalConfigDecrypted":true,"takeoverConfigDecrypted":true,"routeTokenAbsentFromApp":true,"authUnchanged":true,"unmanagedConfigPreserved":true,"restoreBeforeStop":true,"reopenResume":true,"pendingCount":0,"cleanedReferenceCount":references.len(),"providerEligibilityIsFixture":true,"routingContractIsTestOverride":false,"productionPreviewAndPublish":true,"productionStartupAndExit":true,"legacyTokenPreserved":true,"staleReviewRejected":true,"realTauri":false})).unwrap()).unwrap();
    });
}
