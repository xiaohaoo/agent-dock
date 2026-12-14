use super::{MemoryCredentialStore, TestRoot, create_request};
use crate::{
    application::{
        backup_service::BackupService, provider_service::ProviderService,
        route_token_service::RouteTokenService, tool_service::ToolService,
    },
    config::{routing_projection::CodexRoutingProjection, writer},
    domain::{
        AuthType, CommandError, ConfigRecoveryRequest, ErrorCode, Protocol, ToolId,
        backup::{ToolRestorePointKind, ToolRestorePointPlan},
        credential::CredentialRef,
        route_token::RouteTokenWriteRequest,
        routing_takeover::{RoutingTakeoverRecord, RoutingTakeoverRequest},
    },
    platform::{
        credential::{CredentialStore, SecretValue},
        filesystem::{self, FilePublishPlan},
        lock::TargetLock,
    },
    repository::{Database, config_operation_repository::ConfigPendingFile},
};
use rusqlite::params;
use std::{
    collections::HashMap,
    fs,
    path::PathBuf,
    sync::{Arc, Mutex},
};
use uuid::Uuid;

const BEFORE: &str = include_str!("../../tests/fixtures/codex/0.162.1/config-before.toml");

#[cfg(windows)]
mod native_codex;
mod production_entry;
mod resume;

struct Fixture {
    database: Arc<Database>,
    store: Arc<MemoryCredentialStore>,
    request: RoutingTakeoverRequest,
    target: PathBuf,
    source_sha256: String,
    root: TestRoot,
}

impl Fixture {
    fn new() -> Self {
        let root = TestRoot::new();
        let database = Arc::new(Database::open(&root.paths).unwrap());
        let store = Arc::new(MemoryCredentialStore(Mutex::new(HashMap::new())));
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
        let mut provider_request = create_request("接管事务隔离样例");
        provider_request.patch.protocol = Protocol::OpenaiResponses;
        provider_request.patch.auth_type = AuthType::ApiKey;
        provider_request.patch.models = vec!["route-model".into()];
        let provider = ProviderService::save(&database, &provider_request).unwrap();
        let reference = CredentialRef {
            service: "agent-dock".into(),
            account: format!(
                "provider/{}/api_key/{}",
                provider.provider_id,
                Uuid::new_v4()
            ),
        };
        store
            .set(
                &reference,
                &SecretValue::new(b"isolated-responses-provider-key".to_vec()),
            )
            .unwrap();
        // 资格只在此隔离数据库授予，不作为真实Provider证据。
        database.transaction(|transaction| {
            transaction.execute("UPDATE route_credentials SET auth_mode='header_token' WHERE tool_id='codex'",[])?;
            transaction.execute("UPDATE providers SET route_eligibility='allowed',verification_state='verified' WHERE id=?1",[provider.provider_id.to_string()])?;
            transaction.execute("INSERT INTO provider_credentials(provider_id,credential_kind,slot,keychain_service,keychain_account,updated_at) VALUES(?1,'api_key','',?2,?3,0)",params![provider.provider_id.to_string(),reference.service,reference.account])?;
            transaction.execute("INSERT INTO routing_members(tool_id,provider_id,member_type,enabled) VALUES('codex',?1,'failover',1)",[provider.provider_id.to_string()])?;
            transaction.execute("INSERT INTO routing_configs(tool_id,updated_at) VALUES('codex',0)",[])?;
            transaction.execute("INSERT INTO tool_bindings(tool_id,mode,current_provider_id,direct_provider_id,revision,updated_at) VALUES('codex','direct',?1,?1,2,0)",[provider.provider_id.to_string()])?;
            Ok(())
        }).unwrap();
        let target = root.root.join("config-native.toml");
        fs::write(&target, BEFORE).unwrap();
        let request = RoutingTakeoverRequest {
            operation_id: Uuid::new_v4(),
            tool_id: ToolId::Codex,
            provider_id: provider.provider_id,
            model_id: "route-model".into(),
            expected_binding_revision: 2,
            expected_token_revision: database
                .route_token_current(&ToolId::Codex)
                .unwrap()
                .unwrap()
                .revision,
            expected_config_hash: filesystem::sha256_bytes(BEFORE.as_bytes()),
            listen_port: 15721,
            confirm: true,
        };
        let source_sha256 = database.routing_takeover_source(&request).unwrap().sha256;
        Self {
            database,
            store,
            request,
            target,
            source_sha256,
            root,
        }
    }

    fn planned_file(&self, after_hash: &str) -> ConfigPendingFile {
        ConfigPendingFile {
            tool_id: crate::domain::ToolId::Codex,
            file_path: self.target.to_str().unwrap().into(),
            before_hash: Some(self.request.expected_config_hash.clone()),
            after_hash: after_hash.into(),
            temp_path: Some(
                FilePublishPlan::temporary_path_for(&self.target, self.request.operation_id)
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .into(),
            ),
            rollback_temp_path: None,
        }
    }

    fn publish(&self, kind_list: &[ToolRestorePointKind]) -> String {
        let contract = super::routing_projection::contract();
        let source = self
            .database
            .routing_takeover_source(&self.request)
            .unwrap();
        let token = self.store.get(&source.token.reference).unwrap().unwrap();
        let projection = CodexRoutingProjection::new(
            &contract,
            "0.162.1",
            self.request.listen_port,
            &self.request.model_id,
            &token,
        )
        .unwrap();
        let backup_guard = self.database.backup_write_lock.lock().unwrap();
        let lock = TargetLock::acquire_for_path(&self.root.paths.lock_dir, &self.target).unwrap();
        let output = writer::publish_config_projection(
            &contract,
            &self.target,
            &lock,
            self.request.operation_id,
            Some(&self.request.expected_config_hash),
            |source| projection.merge(source),
            |_, _, after_hash| {
                self.database.begin_routing_takeover(
                    &self.request,
                    &self.source_sha256,
                    self.planned_file(after_hash),
                )?;
                for kind in kind_list {
                    BackupService::capture_tool_file_under_lock(
                        &self.database,
                        &self.root.paths,
                        self.store.as_ref(),
                        &ToolRestorePointPlan::new(
                            self.request.operation_id,
                            ToolId::Codex,
                            "codex.config".into(),
                            kind.clone(),
                        ),
                        &self.target,
                        &backup_guard,
                    )?;
                }
                self.database
                    .set_config_pending_phase(self.request.operation_id, "prepared")?;
                self.database
                    .set_config_pending_phase(self.request.operation_id, "publishing")
            },
        )
        .unwrap();
        assert_eq!(
            filesystem::sha256_file(&self.target).unwrap(),
            output.after_hash
        );
        self.database
            .mark_config_file_published(
                self.request.operation_id,
                self.target.to_str().unwrap(),
                &output.after_hash,
            )
            .unwrap();
        self.database
            .set_config_pending_phase(self.request.operation_id, "files_published")
            .unwrap();
        output.after_hash
    }

    fn publish_complete(&self) -> String {
        self.publish(&[
            ToolRestorePointKind::ToolFirstWrite,
            ToolRestorePointKind::ToolTakeover,
            ToolRestorePointKind::OperationRollback,
        ])
    }

    fn commit(&self, after_hash: &str) -> Result<RoutingTakeoverRecord, CommandError> {
        self.database.commit_routing_takeover(
            &self.request,
            &self.source_sha256,
            self.target.to_str().unwrap(),
            after_hash,
        )
    }

    fn rollback(&self) {
        self.database
            .mark_config_pending_recovery(
                self.request.operation_id,
                &CommandError::new(ErrorCode::RecoveryRequired, "测试确认进入恢复"),
            )
            .unwrap();
        ToolService::rollback_pending(
            &self.database,
            &self.root.paths,
            self.store.as_ref(),
            &ConfigRecoveryRequest {
                operation_id: self.request.operation_id,
                confirm: true,
            },
        )
        .unwrap();
        assert_eq!(fs::read(&self.target).unwrap(), BEFORE.as_bytes());
        assert!(
            self.database
                .config_pending_target_paths()
                .unwrap()
                .is_empty()
        );
        assert!(self.database.active_routing_takeover().unwrap().is_none());
    }
}

#[tokio::test]
async fn routing_takeover_application_publishes_then_restores_native_fields() {
    use crate::application::{
        routing_runtime::RoutingRuntime, routing_takeover_service::RoutingTakeoverService,
    };
    let fixture = Fixture::new();
    let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    fixture.database.connection.lock().unwrap().execute("INSERT INTO settings(key,value_json,revision,updated_at) VALUES('routing.listen_port',?1,1,0)",[port.to_string()]).unwrap();
    let mut request = fixture.request.clone();
    request.listen_port = port;
    let contract = super::routing_projection::contract();
    let runtime =
        RoutingRuntime::with_dependencies(fixture.database.clone(), fixture.store.clone())
            .with_test_contracts(vec![super::routing_projection::contract()]);
    runtime.start(port).await.unwrap();
    let result = RoutingTakeoverService::take_over_with_contract(
        &fixture.database,
        &fixture.root.paths,
        fixture.store.as_ref(),
        &runtime,
        &request,
        &contract,
        &fixture.target,
        "0.162.1",
    )
    .await
    .unwrap();
    assert_eq!(result.status, "committed");
    assert_eq!(
        fixture
            .database
            .active_routing_takeover()
            .unwrap()
            .unwrap()
            .request
            .listen_port,
        port
    );
    assert_eq!(
        fixture
            .database
            .route_token_current(&ToolId::Codex)
            .unwrap()
            .unwrap()
            .auth_mode,
        "api_key_token"
    );
    let routed = fs::read(&fixture.target).unwrap();
    assert!(
        std::str::from_utf8(&routed)
            .unwrap()
            .contains("experimental_bearer_token")
    );
    fs::write(
        &fixture.target,
        format!(
            "{}\n[projects.external]\ntrust_level='trusted'\n",
            std::str::from_utf8(&routed).unwrap()
        ),
    )
    .unwrap();
    fixture.database.transaction(|transaction| {
        transaction.execute("INSERT INTO tool_bindings(tool_id,mode,revision,updated_at) VALUES('claude_code','routing',0,0)", [])?;
        Ok(())
    }).unwrap();
    fixture.database.prepare_routing_shutdown_intent().unwrap();
    assert!(fixture.database.has_routing_restore_intent().unwrap());
    let restored_operation = RoutingTakeoverService::restore_active_with_contract(
        &fixture.database,
        &fixture.root.paths,
        fixture.store.as_ref(),
        &runtime,
        &contract,
        &fixture.target,
        "0.162.1",
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(restored_operation.status, "committed");
    assert!(fixture.database.has_routing_restore_intent().unwrap());
    assert!(
        fixture
            .database
            .active_routing_takeover()
            .unwrap()
            .is_none()
    );
    assert_eq!(
        fixture
            .database
            .route_token_current(&ToolId::Codex)
            .unwrap()
            .unwrap()
            .auth_mode,
        "api_key_token"
    );
    assert!(matches!(
        fixture.database.tool_binding(&ToolId::Codex).unwrap().mode,
        crate::domain::ToolMode::Direct
    ));
    let restored = fs::read(&fixture.target).unwrap();
    let restored_text = std::str::from_utf8(&restored).unwrap();
    let restored_value: serde_json::Value = toml_edit::de::from_str(restored_text).unwrap();
    let baseline_value: serde_json::Value = toml_edit::de::from_str(BEFORE).unwrap();
    assert_eq!(restored_value["model"], baseline_value["model"]);
    assert_eq!(
        restored_value["model_provider"],
        baseline_value["model_provider"]
    );
    assert!(restored_text.contains("trust_level='trusted'"));
    assert!(restored_text.contains("# 用户默认模型"));
    let original_token = fixture
        .database
        .route_token_current(&ToolId::Codex)
        .unwrap()
        .unwrap();
    let route_token = fixture
        .store
        .get(&original_token.reference)
        .unwrap()
        .unwrap();
    assert!(
        !restored
            .windows(route_token.bytes().len())
            .any(|window| window == route_token.bytes())
    );
    runtime.stop(port).await.unwrap();
    // 另一工具退出和重试都必须保留原生恢复意图，不能仅恢复数据库模式。
    assert_eq!(fixture.database.prepare_routing_shutdown().unwrap(), 1);
    assert_eq!(fixture.database.prepare_routing_shutdown().unwrap(), 0);
    let saved_intent: String = fixture
        .database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT value_json FROM settings WHERE key='routing.restore_modes'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let saved_list: Vec<serde_json::Value> = serde_json::from_str(&saved_intent).unwrap();
    assert_eq!(saved_list.len(), 2);
    assert!(
        saved_list
            .iter()
            .any(|intent| intent["nativeTakeoverOperationId"] == request.operation_id.to_string())
    );
    drop(runtime);
    let Fixture {
        database,
        store,
        target,
        root,
        ..
    } = fixture;
    drop(database);
    let database = Arc::new(Database::open(&root.paths).unwrap());
    let runtime = RoutingRuntime::with_dependencies(database.clone(), store.clone());
    let resume_plan = database.routing_resume_plan().unwrap().unwrap();
    for _ in 0..2 {
        assert!(matches!(
            database.restore_routing_intent().unwrap_err().code,
            ErrorCode::RecoveryRequired
        ));
        let error = crate::application::app_service::AppService::resume_routing(
            database.clone(),
            root.paths.clone(),
            store.clone(),
            &runtime,
        )
        .await
        .unwrap_err();
        assert!(matches!(error.code, ErrorCode::UnsupportedVersion));
        assert!(!runtime.status(port).listening);
        assert!(database.routing_restore_error().unwrap().is_some());
        assert!(database.has_routing_restore_intent().unwrap());
        assert!(matches!(
            database.tool_binding(&ToolId::Codex).unwrap().mode,
            crate::domain::ToolMode::Direct
        ));
        assert!(matches!(
            database.tool_binding(&ToolId::ClaudeCode).unwrap().mode,
            crate::domain::ToolMode::Direct
        ));
        assert_eq!(fs::read(&target).unwrap(), restored);
        assert_eq!(
            database.routing_resume_plan().unwrap(),
            Some(resume_plan.clone())
        );
    }
    let failed_start = crate::domain::routing::RoutingControlRequest {
        operation_id: Uuid::new_v4(),
        tool_id: ToolId::Codex,
        expected_revision: 0,
        action: crate::domain::routing::RoutingAction::Start,
        confirm: true,
    };
    database.begin_routing_control(&failed_start).unwrap();
    database
        .finish_routing_control(
            failed_start.operation_id,
            Err(&CommandError::new(
                ErrorCode::PortUnavailable,
                "隔离端口占用",
            )),
        )
        .unwrap();
    let retained_intent: String = database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT value_json FROM settings WHERE key='routing.restore_modes'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let retained_list: Vec<serde_json::Value> = serde_json::from_str(&retained_intent).unwrap();
    assert_eq!(retained_list.len(), 1);
    assert!(saved_list.contains(&retained_list[0]));
    database.prepare_routing_shutdown_intent().unwrap();
    assert_eq!(
        database
            .connection
            .lock()
            .unwrap()
            .query_row(
                "SELECT value_json FROM settings WHERE key='routing.restore_modes'",
                [],
                |row| row.get::<_, String>(0)
            )
            .unwrap(),
        retained_intent
    );
}

#[tokio::test]
async fn routing_restore_commit_failure_keeps_listener_and_recovers_original_routed_file() {
    use crate::{
        application::{
            routing_runtime::RoutingRuntime, routing_takeover_service::RoutingTakeoverService,
        },
        domain::{ConfigRecoveryRequest, routing_takeover::RoutingRestoreRequest},
    };
    let fixture = Fixture::new();
    let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    fixture.database.connection.lock().unwrap().execute("INSERT INTO settings(key,value_json,revision,updated_at) VALUES('routing.listen_port',?1,1,0)",[port.to_string()]).unwrap();
    let mut takeover = fixture.request.clone();
    takeover.listen_port = port;
    let contract = super::routing_projection::contract();
    let runtime =
        RoutingRuntime::with_dependencies(fixture.database.clone(), fixture.store.clone())
            .with_test_contracts(vec![super::routing_projection::contract()]);
    runtime.start(port).await.unwrap();
    RoutingTakeoverService::take_over_with_contract(
        &fixture.database,
        &fixture.root.paths,
        fixture.store.as_ref(),
        &runtime,
        &takeover,
        &contract,
        &fixture.target,
        "0.162.1",
    )
    .await
    .unwrap();
    let routed_bytes = fs::read(&fixture.target).unwrap();
    let active = fixture.database.active_routing_takeover().unwrap().unwrap();
    let failed_restore = RoutingRestoreRequest {
        operation_id: Uuid::new_v4(),
        takeover_operation_id: takeover.operation_id,
        expected_binding_revision: active.binding_revision,
        expected_config_hash: filesystem::sha256_bytes(&routed_bytes),
        confirm: true,
    };
    fixture.database.connection.lock().unwrap().execute_batch("CREATE TEMP TRIGGER reject_restore BEFORE DELETE ON settings WHEN OLD.key='routing.active_takeover.codex' BEGIN SELECT RAISE(ABORT,'fixture restore commit failure'); END;").unwrap();
    RoutingTakeoverService::restore_with_contract(
        &fixture.database,
        &fixture.root.paths,
        fixture.store.as_ref(),
        &runtime,
        &failed_restore,
        &contract,
        &fixture.target,
        "0.162.1",
    )
    .await
    .unwrap_err();
    assert!(
        fixture
            .database
            .active_routing_takeover()
            .unwrap()
            .is_some()
    );
    assert_eq!(
        fixture
            .database
            .tool_binding(&ToolId::Codex)
            .unwrap()
            .revision,
        active.binding_revision
    );
    let direct_bytes = fs::read(&fixture.target).unwrap();
    let route_token = fixture
        .store
        .get(
            &fixture
                .database
                .route_token_current(&ToolId::Codex)
                .unwrap()
                .unwrap()
                .reference,
        )
        .unwrap()
        .unwrap();
    assert!(
        !direct_bytes
            .windows(route_token.bytes().len())
            .any(|window| window == route_token.bytes())
    );
    runtime.stop(port).await.unwrap_err();
    assert!(runtime.status(port).listening);
    fixture
        .database
        .connection
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER reject_restore;")
        .unwrap();
    ToolService::rollback_pending(
        &fixture.database,
        &fixture.root.paths,
        fixture.store.as_ref(),
        &ConfigRecoveryRequest {
            operation_id: failed_restore.operation_id,
            confirm: true,
        },
    )
    .unwrap();
    assert_eq!(fs::read(&fixture.target).unwrap(), routed_bytes);
    assert!(
        fixture
            .database
            .active_routing_takeover()
            .unwrap()
            .is_some()
    );
    let retry = RoutingRestoreRequest {
        operation_id: Uuid::new_v4(),
        takeover_operation_id: takeover.operation_id,
        expected_binding_revision: active.binding_revision,
        expected_config_hash: filesystem::sha256_bytes(&routed_bytes),
        confirm: true,
    };
    RoutingTakeoverService::restore_with_contract(
        &fixture.database,
        &fixture.root.paths,
        fixture.store.as_ref(),
        &runtime,
        &retry,
        &contract,
        &fixture.target,
        "0.162.1",
    )
    .await
    .unwrap();
    assert!(
        fixture
            .database
            .active_routing_takeover()
            .unwrap()
            .is_none()
    );
    runtime.stop(port).await.unwrap();
}

#[test]
fn routing_takeover_persists_atomic_receipt_and_replays_without_republishing() {
    let fixture = Fixture::new();
    let after_hash = fixture.publish_complete();
    let old_token = fixture
        .database
        .route_token_current(&ToolId::Codex)
        .unwrap()
        .unwrap();
    let record = fixture.commit(&after_hash).unwrap();
    assert_eq!(record.token.reference, old_token.reference);
    assert_eq!(record.token.auth_mode, "api_key_token");
    assert_eq!(record.token.revision, old_token.revision + 1);
    assert_eq!(record.binding_revision, 3);
    assert_eq!(
        record.restore_point.backup_type,
        ToolRestorePointKind::ToolTakeover
    );
    assert_eq!(
        fixture.database.active_routing_takeover().unwrap(),
        Some(record.clone())
    );
    assert!(
        fixture
            .database
            .config_pending_target_paths()
            .unwrap()
            .is_empty()
    );
    assert_eq!(fixture.commit(&after_hash).unwrap(), record);
    assert_eq!(
        filesystem::sha256_file(&fixture.target).unwrap(),
        after_hash
    );
    let mut changed = fixture.request.clone();
    changed.model_id = "different-model".into();
    assert!(matches!(
        fixture
            .database
            .commit_routing_takeover(
                &changed,
                &fixture.source_sha256,
                fixture.target.to_str().unwrap(),
                &after_hash
            )
            .unwrap_err()
            .code,
        ErrorCode::OperationIdConflict
    ));
    let token = fixture.store.get(&record.token.reference).unwrap().unwrap();
    let json = serde_json::to_vec(&record).unwrap();
    assert!(
        !json
            .windows(token.bytes().len())
            .any(|window| window == token.bytes())
    );
    fixture
        .database
        .ensure_native_routing_restored()
        .unwrap_err();
    fixture.database.prepare_routing_shutdown().unwrap_err();
    // 当前读回只证明数据库状态，文件哈希仍须Application重新读取。
    let database = fixture.database.clone();
    database
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE route_credentials SET revision=revision+1 WHERE tool_id='codex'",
            [],
        )
        .unwrap();
    assert!(matches!(
        database.active_routing_takeover().unwrap_err().code,
        ErrorCode::RecoveryRequired
    ));
}

#[test]
fn routing_startup_audit_accepts_only_intact_committed_takeover_without_writing_files() {
    use crate::application::routing_takeover_service::RoutingTakeoverService;
    for change in [
        "none", "file", "token", "backup", "contract", "port", "path",
    ] {
        let fixture = Fixture::new();
        let hash = fixture.publish_complete();
        let record = fixture.commit(&hash).unwrap();
        let mut contract = super::routing_projection::contract();
        let mut target = fixture.target.clone();
        match change {
            "file" => fs::write(&target, b"model='externally-changed'\n").unwrap(),
            "token" => fixture
                .store
                .set(&record.token.reference, &SecretValue::new(vec![b'a'; 64]))
                .unwrap(),
            "backup" => fs::write(
                fixture
                    .root
                    .paths
                    .encrypted_backup_path(record.restore_point.backup_id),
                b"damaged-backup",
            )
            .unwrap(),
            "contract" => {
                contract.capabilities.routing = crate::domain::CapabilityState::Unverified
            }
            "port" => {
                fixture.database.connection.lock().unwrap().execute(
                "INSERT INTO settings(key,value_json,revision,updated_at) VALUES('routing.listen_port','15722',0,0)", [],
            ).unwrap();
            }
            "path" => {
                target = fixture.root.root.join("other-native.toml");
                fs::write(&target, fs::read(&fixture.target).unwrap()).unwrap();
            }
            _ => {}
        }
        let before = fs::read(&fixture.target).unwrap();
        for _ in 0..2 {
            let outcome = RoutingTakeoverService::verify_active_for_startup(
                &fixture.database,
                &fixture.root.paths,
                fixture.store.as_ref(),
                &contract,
                &target,
                "0.162.1",
            );
            if change == "none" {
                assert_eq!(outcome.unwrap(), record.request.listen_port);
            } else {
                assert!(outcome.is_err(), "启动应拒绝 {change}");
            }
        }
        assert_eq!(fs::read(&fixture.target).unwrap(), before);
        assert_eq!(
            fixture.database.active_routing_takeover().unwrap(),
            Some(record)
        );
        assert!(
            fixture
                .database
                .config_pending_target_paths()
                .unwrap()
                .is_empty()
        );
    }
}

#[test]
fn routing_startup_audit_rejects_restore_pending_and_keeps_recovery_evidence() {
    use crate::{
        application::routing_takeover_service::RoutingTakeoverService,
        domain::routing_takeover::RoutingRestoreRequest,
    };
    let fixture = Fixture::new();
    let hash = fixture.publish_complete();
    let record = fixture.commit(&hash).unwrap();
    let request = RoutingRestoreRequest {
        operation_id: Uuid::new_v4(),
        takeover_operation_id: record.request.operation_id,
        expected_binding_revision: record.binding_revision,
        expected_config_hash: hash.clone(),
        confirm: true,
    };
    let source_hash = fixture.database.routing_restore_source(&record).unwrap();
    fixture
        .database
        .begin_routing_restore(
            &request,
            &record,
            &source_hash,
            ConfigPendingFile {
                tool_id: crate::domain::ToolId::Codex,
                file_path: record.file_path.clone(),
                before_hash: Some(hash.clone()),
                after_hash: record.before_hash.clone(),
                temp_path: None,
                rollback_temp_path: None,
            },
        )
        .unwrap();
    let error = RoutingTakeoverService::verify_active_for_startup(
        &fixture.database,
        &fixture.root.paths,
        fixture.store.as_ref(),
        &super::routing_projection::contract(),
        &fixture.target,
        "0.162.1",
    )
    .unwrap_err();
    assert!(matches!(error.code, ErrorCode::RecoveryRequired));
    assert_eq!(filesystem::sha256_file(&fixture.target).unwrap(), hash);
    assert_eq!(
        fixture.database.active_routing_takeover().unwrap(),
        Some(record)
    );
    assert_eq!(
        fixture.database.config_pending_target_paths().unwrap(),
        vec![fixture.target.to_str().unwrap().to_owned()]
    );
}

#[test]
fn routing_takeover_database_failure_preserves_pending_and_same_id_can_commit() {
    let fixture = Fixture::new();
    let after_hash = fixture.publish_complete();
    fixture.database.connection.lock().unwrap().execute_batch("CREATE TEMP TRIGGER reject_takeover BEFORE INSERT ON settings WHEN NEW.key='routing.active_takeover.codex' BEGIN SELECT RAISE(ABORT,'fixture commit failure'); END;").unwrap();
    fixture.commit(&after_hash).unwrap_err();
    assert!(
        fixture
            .database
            .active_routing_takeover()
            .unwrap()
            .is_none()
    );
    assert_eq!(
        fixture
            .database
            .route_token_current(&ToolId::Codex)
            .unwrap()
            .unwrap()
            .auth_mode,
        "header_token"
    );
    assert_eq!(
        fixture
            .database
            .config_pending_target_paths()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        filesystem::sha256_file(&fixture.target).unwrap(),
        after_hash
    );
    fixture
        .database
        .connection
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER reject_takeover;")
        .unwrap();
    fixture.commit(&after_hash).unwrap();
    assert!(
        fixture
            .database
            .config_pending_target_paths()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn routing_takeover_requires_all_encrypted_restore_points_before_commit() {
    for missing in [
        ToolRestorePointKind::ToolFirstWrite,
        ToolRestorePointKind::ToolTakeover,
        ToolRestorePointKind::OperationRollback,
    ] {
        let fixture = Fixture::new();
        let kind_list = [
            ToolRestorePointKind::ToolFirstWrite,
            ToolRestorePointKind::ToolTakeover,
            ToolRestorePointKind::OperationRollback,
        ]
        .into_iter()
        .filter(|kind| *kind != missing)
        .collect::<Vec<_>>();
        let after_hash = fixture.publish(&kind_list);
        assert!(matches!(
            fixture.commit(&after_hash).unwrap_err().code,
            ErrorCode::BackupUnavailable
        ));
        assert!(
            fixture
                .database
                .active_routing_takeover()
                .unwrap()
                .is_none()
        );
        if missing != ToolRestorePointKind::OperationRollback {
            fixture.rollback();
        }
    }
}

#[test]
fn routing_takeover_rejects_source_drift_and_can_roll_back_encrypted_original() {
    for sql in [
        "UPDATE providers SET revision=revision+1",
        "UPDATE routing_members SET revision=revision+1",
        "UPDATE provider_models SET revision=revision+1",
        "UPDATE route_credentials SET revision=revision+1 WHERE tool_id='codex'",
        "UPDATE tool_bindings SET revision=revision+1 WHERE tool_id='codex'",
        "INSERT INTO settings(key,value_json,revision,updated_at) VALUES('routing.listen_port','15722',1,0)",
        "UPDATE providers SET verification_state='unverified'",
        "UPDATE provider_credentials SET keychain_account=keychain_account || 'invalid'",
    ] {
        let fixture = Fixture::new();
        let after_hash = fixture.publish_complete();
        fixture
            .database
            .connection
            .lock()
            .unwrap()
            .execute_batch(sql)
            .unwrap();
        fixture.commit(&after_hash).unwrap_err();
        assert!(
            fixture
                .database
                .active_routing_takeover()
                .unwrap()
                .is_none()
        );
        assert_eq!(
            fixture
                .database
                .config_pending_target_paths()
                .unwrap()
                .len(),
            1
        );
        fixture.rollback();
    }
}

#[test]
fn routing_takeover_rejects_incomplete_or_tampered_publication_receipt() {
    for sql in [
        "UPDATE pending_operation_files SET phase='staged'",
        "UPDATE pending_operations SET target_state_json=json_set(target_state_json,'$.filePath','wrong')",
        "UPDATE pending_operations SET target_state_json=json_set(target_state_json,'$.routingTakeoverRequest.modelId','wrong')",
        "UPDATE backup_records SET file_size=file_size+1 WHERE backup_type='tool_takeover'",
        "UPDATE pending_operation_files SET rollback_backup_id=NULL",
    ] {
        let fixture = Fixture::new();
        let after_hash = fixture.publish_complete();
        fixture
            .database
            .connection
            .lock()
            .unwrap()
            .execute_batch(sql)
            .unwrap();
        fixture.commit(&after_hash).unwrap_err();
        assert_eq!(
            fixture
                .database
                .config_pending_target_paths()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            fixture
                .database
                .route_token_current(&ToolId::Codex)
                .unwrap()
                .unwrap()
                .auth_mode,
            "header_token"
        );
    }
}

#[test]
fn routing_takeover_interruption_requires_explicit_rollback_and_cannot_commit() {
    let fixture = Fixture::new();
    let after_hash = fixture.publish_complete();
    assert_eq!(
        fixture
            .database
            .recover_interrupted_config_operations()
            .unwrap(),
        1
    );
    fixture.commit(&after_hash).unwrap_err();
    fixture.rollback();
    fixture.commit(&after_hash).unwrap_err();
    fixture.database.ensure_native_routing_restored().unwrap();
}

#[tokio::test]
async fn routing_takeover_pending_prevents_stop_and_internal_mode_or_port_bypass() {
    use crate::{
        application::routing_runtime::RoutingRuntime,
        domain::{
            ConfigIntent, ConfigWriteRequest, ToolMode,
            settings::{BackupPolicy, SettingsPatch, SettingsWriteRequest, Theme},
        },
    };
    let fixture = Fixture::new();
    let runtime =
        RoutingRuntime::with_dependencies(fixture.database.clone(), fixture.store.clone());
    let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    runtime.start(port).await.unwrap();
    fixture.publish_complete();
    runtime.stop(port).await.unwrap_err();
    assert!(runtime.status(port).listening);
    fixture
        .database
        .set_tool_mode(&ConfigWriteRequest {
            operation_id: Uuid::new_v4(),
            tool_id: ToolId::Codex,
            expected_revision: 2,
            expected_file_hashes: Vec::new(),
            confirm: true,
            intent: ConfigIntent::SetMode {
                mode: ToolMode::Direct,
            },
        })
        .unwrap_err();
    let settings_request = SettingsWriteRequest {
        operation_id: Uuid::new_v4(),
        expected_revision: 0,
        confirm: true,
        patch: SettingsPatch {
            theme: Theme::Dark,
            language: "zh-CN".into(),
            listen_port: 15722,
            backup_policy: BackupPolicy::Manual,
            allow_local_provider: false,
        },
    };
    fixture
        .database
        .update_settings(&settings_request)
        .unwrap_err();
    assert_eq!(fixture.database.settings().unwrap().listen_port, 15721);
    fixture.rollback();
    runtime.stop(port).await.unwrap();
    assert!(!runtime.status(port).listening);
}

#[test]
fn routing_takeover_plan_rejects_stale_source_before_creating_pending() {
    let fixture = Fixture::new();
    fixture
        .database
        .connection
        .lock()
        .unwrap()
        .execute("UPDATE routing_members SET revision=revision+1", [])
        .unwrap();
    fixture
        .database
        .begin_routing_takeover(
            &fixture.request,
            &fixture.source_sha256,
            fixture.planned_file(&"a".repeat(64)),
        )
        .unwrap_err();
    assert!(
        fixture
            .database
            .config_pending_target_paths()
            .unwrap()
            .is_empty()
    );
    assert_eq!(fs::read(&fixture.target).unwrap(), BEFORE.as_bytes());
    let mut invalid = fixture.request.clone();
    invalid.confirm = false;
    invalid.validate().unwrap_err();
    invalid = fixture.request.clone();
    invalid.tool_id = ToolId::ClaudeCode;
    invalid.validate().unwrap_err();
}

#[test]
fn routing_takeover_survives_database_reopen_and_checks_backup_and_snapshot_identity() {
    let fixture = Fixture::new();
    let after_hash = fixture.publish_complete();
    let expected = fixture.commit(&after_hash).unwrap();
    let Fixture { database, root, .. } = fixture;
    drop(database);
    let database = Database::open(&root.paths).unwrap();
    assert_eq!(
        database.active_routing_takeover().unwrap(),
        Some(expected.clone())
    );
    database
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE tool_snapshots SET desired_hash=?1 WHERE tool_id='codex'",
            ["f".repeat(64)],
        )
        .unwrap();
    database.active_routing_takeover().unwrap_err();
    database
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE tool_snapshots SET desired_hash=?1 WHERE tool_id='codex'",
            [&expected.after_hash],
        )
        .unwrap();
    database
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE backup_records SET verified_at=NULL WHERE id=?1",
            [expected.restore_point.backup_id.to_string()],
        )
        .unwrap();
    database.active_routing_takeover().unwrap_err();
}

#[test]
fn routing_takeover_repeated_plan_is_stable_and_active_record_is_not_portable() {
    let fixture = Fixture::new();
    let after_hash = fixture.publish_complete();
    fixture
        .database
        .begin_routing_takeover(
            &fixture.request,
            &fixture.source_sha256,
            fixture.planned_file(&after_hash),
        )
        .unwrap();
    fixture
        .database
        .begin_routing_takeover(
            &fixture.request,
            &fixture.source_sha256,
            fixture.planned_file(&"b".repeat(64)),
        )
        .unwrap_err();
    let record = fixture.commit(&after_hash).unwrap();
    let metadata = fixture.database.collect_portable_metadata().unwrap();
    let json = serde_json::to_string(&metadata).unwrap();
    assert!(!json.contains("active_takeover"));
    assert!(!json.contains(&record.restore_point.backup_id.to_string()));
    assert!(!json.contains(&record.token.reference.account));
    assert!(!json.contains(&record.file_path));
}
