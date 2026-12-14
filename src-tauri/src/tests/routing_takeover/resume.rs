use super::Fixture;
use crate::{
    application::{
        routing_runtime::RoutingRuntime, routing_takeover_service::RoutingTakeoverService,
        tool_service::ToolService,
    },
    config::contract::ToolContract,
    domain::{ConfigRecoveryRequest, ErrorCode, ToolId, ToolMode},
    platform::{credential::CredentialStore, filesystem},
    repository::Database,
};
use std::{fs, sync::Arc};
use uuid::Uuid;

async fn restored_fixture() -> (Fixture, RoutingRuntime, ToolContract) {
    let mut fixture = Fixture::new();
    let probe = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = probe.local_addr().unwrap().port();
    drop(probe);
    fixture.request.listen_port = port;
    fixture.database.connection.lock().unwrap().execute(
        "INSERT INTO settings(key,value_json,revision,updated_at) VALUES('routing.listen_port',?1,1,0)", [port.to_string()],
    ).unwrap();
    let contract = crate::tests::routing_projection::contract();
    let runtime =
        RoutingRuntime::with_dependencies(fixture.database.clone(), fixture.store.clone())
            .with_test_contracts(vec![crate::tests::routing_projection::contract()]);
    runtime.start(port).await.unwrap();
    RoutingTakeoverService::take_over_with_contract(
        &fixture.database,
        &fixture.root.paths,
        fixture.store.as_ref(),
        &runtime,
        &fixture.request,
        &contract,
        &fixture.target,
        "0.162.1",
    )
    .await
    .unwrap();
    fixture.database.prepare_routing_shutdown_intent().unwrap();
    RoutingTakeoverService::restore_active_with_contract(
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
    runtime.stop(port).await.unwrap();
    (fixture, runtime, contract)
}

#[tokio::test]
async fn routing_resume_reprojects_after_database_reopen_and_repeated_start_does_not_publish_again()
{
    let (fixture, runtime, contract) = restored_fixture().await;
    let plan = fixture.database.routing_resume_plan().unwrap().unwrap();
    let direct_bytes = fs::read(&fixture.target).unwrap();
    let portable =
        serde_json::to_string(&fixture.database.collect_portable_metadata().unwrap()).unwrap();
    assert!(!portable.contains("nativeResumePlan"));
    assert!(!portable.contains(&plan.file_path));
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
    assert_eq!(database.routing_resume_plan().unwrap(), Some(plan.clone()));
    let runtime = RoutingRuntime::with_dependencies(database.clone(), store.clone())
        .with_test_contracts(vec![crate::tests::routing_projection::contract()]);
    let backup_count: u64 = database
        .connection
        .lock()
        .unwrap()
        .query_row("SELECT COUNT(*) FROM backup_records", [], |row| row.get(0))
        .unwrap();
    for _ in 0..2 {
        let receipt = RoutingTakeoverService::resume_with_contract(
            &database,
            &root.paths,
            store.as_ref(),
            &runtime,
            &contract,
            &target,
            "0.162.1",
        )
        .await
        .unwrap();
        assert_eq!(receipt.operation_id, plan.request.operation_id);
        assert_eq!(receipt.status, "committed");
        assert!(runtime.status(plan.request.listen_port).listening);
        let active = database.active_routing_takeover().unwrap().unwrap();
        assert_eq!(active.request, plan.request);
        assert_eq!(active.before_hash, filesystem::sha256_bytes(&direct_bytes));
        assert_eq!(filesystem::sha256_file(&target).unwrap(), active.after_hash);
        assert_eq!(database.routing_resume_plan().unwrap(), None);
        assert_eq!(database.restore_routing_intent().unwrap(), 1);
        let count: u64 = database
            .connection
            .lock()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM backup_records", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, backup_count + 2);
    }
    // 再次正常退出必须以新接管身份准备下一轮计划，而非复用旧操作。
    database.prepare_routing_shutdown_intent().unwrap();
    RoutingTakeoverService::restore_active_with_contract(
        &database,
        &root.paths,
        store.as_ref(),
        &runtime,
        &contract,
        &target,
        "0.162.1",
    )
    .await
    .unwrap()
    .unwrap();
    runtime.stop(plan.request.listen_port).await.unwrap();
    let next_plan = database.routing_resume_plan().unwrap().unwrap();
    assert_ne!(next_plan.request.operation_id, plan.request.operation_id);
    assert_eq!(
        next_plan.previous_takeover_operation_id,
        plan.request.operation_id
    );
    assert_eq!(
        next_plan.request.expected_binding_revision,
        plan.request.expected_binding_revision + 2
    );
    assert_eq!(fs::read(&target).unwrap(), direct_bytes);
}

#[tokio::test]
async fn routing_resume_rejects_changed_sources_without_publishing_or_losing_intent() {
    for scenario in [
        "file", "binding", "token", "provider", "member", "port", "contract", "version", "path",
        "plan", "receipt", "snapshot", "legacy", "backup", "keychain", "occupied",
    ] {
        let (fixture, runtime, mut contract) = restored_fixture().await;
        let plan = fixture.database.routing_resume_plan().unwrap().unwrap();
        let mut target = fixture.target.clone();
        let mut observed_version = "0.162.1";
        let mut occupied = None;
        match scenario {
            "file" => fs::write(
                &fixture.target,
                format!(
                    "{}\n# 外部修改\n",
                    fs::read_to_string(&fixture.target).unwrap()
                ),
            )
            .unwrap(),
            "binding" => {
                fixture
                    .database
                    .connection
                    .lock()
                    .unwrap()
                    .execute(
                        "UPDATE tool_bindings SET revision=revision+1 WHERE tool_id='codex'",
                        [],
                    )
                    .unwrap();
            }
            "token" => {
                fixture
                    .database
                    .connection
                    .lock()
                    .unwrap()
                    .execute(
                        "UPDATE route_credentials SET revision=revision+1 WHERE tool_id='codex'",
                        [],
                    )
                    .unwrap();
            }
            "provider" => {
                fixture
                    .database
                    .connection
                    .lock()
                    .unwrap()
                    .execute(
                        "UPDATE providers SET route_eligibility='unknown' WHERE id=?1",
                        [plan.request.provider_id.to_string()],
                    )
                    .unwrap();
            }
            "member" => {
                fixture
                    .database
                    .connection
                    .lock()
                    .unwrap()
                    .execute(
                        "UPDATE routing_members SET enabled=0 WHERE tool_id='codex'",
                        [],
                    )
                    .unwrap();
            }
            "port" => {
                fixture
                    .database
                    .connection
                    .lock()
                    .unwrap()
                    .execute(
                        "UPDATE settings SET value_json='1024' WHERE key='routing.listen_port'",
                        [],
                    )
                    .unwrap();
            }
            "contract" => {
                contract.capabilities.routing = crate::domain::CapabilityState::Unverified
            }
            "version" => observed_version = "0.162.2",
            "path" => {
                target = fixture.root.root.join("other-config.toml");
                fs::write(&target, fs::read(&fixture.target).unwrap()).unwrap();
            }
            "plan" => {
                fixture.database.connection.lock().unwrap().execute("UPDATE settings SET value_json=json_set(value_json,'$[0].nativeResumePlan.request.modelId','tampered') WHERE key='routing.restore_modes'", []).unwrap();
            }
            "receipt" => {
                fixture.database.connection.lock().unwrap().execute("UPDATE operations SET cursor_json=json_remove(cursor_json,'$.routingResumePlan') WHERE operation_id=?1", [plan.restore_operation_id.to_string()]).unwrap();
            }
            "snapshot" => {
                fixture
                    .database
                    .connection
                    .lock()
                    .unwrap()
                    .execute(
                        "UPDATE tool_snapshots SET sync_status='conflict' WHERE tool_id='codex'",
                        [],
                    )
                    .unwrap();
            }
            "legacy" => {
                fixture.database.connection.lock().unwrap().execute("UPDATE settings SET value_json=json_remove(value_json,'$[0].nativeResumePlan') WHERE key='routing.restore_modes'", []).unwrap();
            }
            "backup" => {
                let backup_id: String = fixture
                    .database
                    .connection
                    .lock()
                    .unwrap()
                    .query_row(
                        "SELECT id FROM backup_records WHERE backup_type='tool_first_write'",
                        [],
                        |row| row.get(0),
                    )
                    .unwrap();
                fs::write(
                    fixture
                        .root
                        .paths
                        .encrypted_backup_path(Uuid::parse_str(&backup_id).unwrap()),
                    b"invalid-envelope",
                )
                .unwrap();
            }
            "keychain" => {
                let reference = fixture
                    .database
                    .credential_refs(plan.request.provider_id)
                    .unwrap()
                    .remove(0)
                    .reference;
                fixture.store.delete(&reference).unwrap();
            }
            "occupied" => {
                occupied = Some(
                    std::net::TcpListener::bind((
                        std::net::Ipv4Addr::LOCALHOST,
                        plan.request.listen_port,
                    ))
                    .unwrap(),
                );
            }
            _ => unreachable!(),
        }
        let before = fs::read(&fixture.target).unwrap();
        let backup_count: u64 = fixture
            .database
            .connection
            .lock()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM backup_records", [], |row| row.get(0))
            .unwrap();
        let outcome = RoutingTakeoverService::resume_with_contract(
            &fixture.database,
            &fixture.root.paths,
            fixture.store.as_ref(),
            &runtime,
            &contract,
            &target,
            observed_version,
        )
        .await;
        assert!(outcome.is_err(), "{scenario}");
        assert!(
            !runtime.status(plan.request.listen_port).listening,
            "{scenario}"
        );
        assert!(
            fixture.database.has_routing_restore_intent().unwrap(),
            "{scenario}"
        );
        assert!(
            fixture
                .database
                .active_routing_takeover()
                .unwrap()
                .is_none(),
            "{scenario}"
        );
        assert!(
            fixture
                .database
                .config_pending_target_paths()
                .unwrap()
                .is_empty(),
            "{scenario}"
        );
        assert!(matches!(
            fixture.database.tool_binding(&ToolId::Codex).unwrap().mode,
            ToolMode::Direct
        ));
        assert_eq!(fs::read(&fixture.target).unwrap(), before, "{scenario}");
        let count: u64 = fixture
            .database
            .connection
            .lock()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM backup_records", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, backup_count, "{scenario}");
        drop(occupied);
    }
}

#[tokio::test]
async fn routing_resume_commit_failure_keeps_original_plan_listener_and_rollback_evidence() {
    let (fixture, runtime, contract) = restored_fixture().await;
    let plan = fixture.database.routing_resume_plan().unwrap().unwrap();
    let direct_bytes = fs::read(&fixture.target).unwrap();
    fixture.database.connection.lock().unwrap().execute_batch("CREATE TEMP TRIGGER reject_resume BEFORE INSERT ON settings WHEN NEW.key='routing.active_takeover.codex' BEGIN SELECT RAISE(ABORT,'fixture resume commit failure'); END;").unwrap();
    let error = RoutingTakeoverService::resume_with_contract(
        &fixture.database,
        &fixture.root.paths,
        fixture.store.as_ref(),
        &runtime,
        &contract,
        &fixture.target,
        "0.162.1",
    )
    .await
    .unwrap_err();
    assert_eq!(error.operation_id, Some(plan.request.operation_id));
    assert!(runtime.status(plan.request.listen_port).listening);
    assert!(
        fixture
            .database
            .active_routing_takeover()
            .unwrap()
            .is_none()
    );
    assert_eq!(
        fixture.database.routing_resume_plan().unwrap(),
        Some(plan.clone())
    );
    assert_ne!(fs::read(&fixture.target).unwrap(), direct_bytes);
    runtime.stop(plan.request.listen_port).await.unwrap_err();
    let error = RoutingTakeoverService::resume_with_contract(
        &fixture.database,
        &fixture.root.paths,
        fixture.store.as_ref(),
        &runtime,
        &contract,
        &fixture.target,
        "0.162.1",
    )
    .await
    .unwrap_err();
    assert!(matches!(error.code, ErrorCode::RecoveryRequired));
    fixture
        .database
        .connection
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER reject_resume;")
        .unwrap();
    ToolService::rollback_pending(
        &fixture.database,
        &fixture.root.paths,
        fixture.store.as_ref(),
        &ConfigRecoveryRequest {
            operation_id: plan.request.operation_id,
            confirm: true,
        },
    )
    .unwrap();
    assert_eq!(fs::read(&fixture.target).unwrap(), direct_bytes);
    runtime.stop(plan.request.listen_port).await.unwrap();
    assert!(matches!(
        fixture.database.routing_resume_plan().unwrap_err().code,
        ErrorCode::RecoveryRequired
    ));
    let outcome = RoutingTakeoverService::resume_with_contract(
        &fixture.database,
        &fixture.root.paths,
        fixture.store.as_ref(),
        &runtime,
        &contract,
        &fixture.target,
        "0.162.1",
    )
    .await;
    assert!(outcome.is_err());
    assert!(!runtime.status(plan.request.listen_port).listening);
    assert!(fixture.database.has_routing_restore_intent().unwrap());
}

#[tokio::test]
async fn routing_resume_plan_change_during_backup_stops_before_file_publication() {
    let (fixture, runtime, contract) = restored_fixture().await;
    let plan = fixture.database.routing_resume_plan().unwrap().unwrap();
    let direct_bytes = fs::read(&fixture.target).unwrap();
    fixture.database.connection.lock().unwrap().execute_batch(&format!(
        "CREATE TEMP TRIGGER change_resume AFTER INSERT ON backup_records WHEN NEW.operation_id='{}' BEGIN UPDATE settings SET value_json=json_remove(value_json,'$[0].nativeResumePlan') WHERE key='routing.restore_modes'; END;",
        plan.request.operation_id,
    )).unwrap();
    let error = RoutingTakeoverService::resume_with_contract(
        &fixture.database,
        &fixture.root.paths,
        fixture.store.as_ref(),
        &runtime,
        &contract,
        &fixture.target,
        "0.162.1",
    )
    .await
    .unwrap_err();
    assert_eq!(error.operation_id, Some(plan.request.operation_id));
    assert_eq!(fs::read(&fixture.target).unwrap(), direct_bytes);
    assert!(
        fixture
            .database
            .active_routing_takeover()
            .unwrap()
            .is_none()
    );
    assert!(runtime.status(plan.request.listen_port).listening);
    assert_eq!(
        fixture.database.config_pending_target_paths().unwrap(),
        vec![fixture.target.to_str().unwrap().to_owned()]
    );
    fixture
        .database
        .connection
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER change_resume;")
        .unwrap();
    ToolService::rollback_pending(
        &fixture.database,
        &fixture.root.paths,
        fixture.store.as_ref(),
        &ConfigRecoveryRequest {
            operation_id: plan.request.operation_id,
            confirm: true,
        },
    )
    .unwrap();
    runtime.stop(plan.request.listen_port).await.unwrap();
    assert_eq!(fs::read(&fixture.target).unwrap(), direct_bytes);
}
