use super::*;
use crate::domain::routing::{ProviderHealthView, RouteProvider};

#[test]
fn routing_circuit_pending_snapshot_cannot_overwrite_reset_or_duplicate_attempt() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    setup(&database);
    let route = database
        .select_route_provider(&ToolId::Codex, "model-a", &[])
        .unwrap();
    let duplicate_attempt_id = Uuid::new_v4();
    database
        .record_routing_attempt(
            duplicate_attempt_id,
            Uuid::new_v4(),
            &ToolId::Codex,
            route.provider_id,
            "model-a",
            Some(200),
            5,
            None,
            Some(true),
            None,
            None,
            Some(&route.circuit_permit),
            None,
        )
        .unwrap();
    database.transaction(|transaction| {
        transaction.execute_batch("CREATE TRIGGER reject_circuit_log BEFORE INSERT ON request_logs BEGIN SELECT RAISE(ABORT,'injected'); END;")?;
        Ok(())
    }).unwrap();
    assert!(
        database
            .record_routing_attempt(
                Uuid::new_v4(),
                Uuid::new_v4(),
                &ToolId::Codex,
                route.provider_id,
                "model-a",
                Some(503),
                5,
                None,
                Some(false),
                Some("upstream_rejected"),
                None,
                Some(&route.circuit_permit),
                None,
            )
            .is_err()
    );
    let reset = RoutingControlRequest {
        operation_id: Uuid::new_v4(),
        tool_id: ToolId::Codex,
        expected_revision: 0,
        action: RoutingAction::ResetCircuit,
        confirm: true,
    };
    database.begin_routing_control(&reset).unwrap();
    database
        .finish_routing_control(
            reset.operation_id,
            Ok(&RoutingRuntime::default().status(15721)),
        )
        .unwrap();
    let repaired = health(&database);
    assert_eq!(repaired.state, "closed");
    assert_eq!(repaired.total_requests, 2);
    assert_eq!(repaired.consecutive_failures, 0);
    assert!(
        database
            .pending_circuit_health_map
            .lock()
            .unwrap()
            .is_empty()
    );
    assert!(
        database
            .record_routing_attempt(
                duplicate_attempt_id,
                Uuid::new_v4(),
                &ToolId::Codex,
                route.provider_id,
                "model-a",
                Some(503),
                5,
                None,
                Some(false),
                Some("upstream_rejected"),
                None,
                Some(&route.circuit_permit),
                None,
            )
            .is_err()
    );
    assert_eq!(health(&database).total_requests, 2);
    assert_eq!(health(&database).consecutive_failures, 0);
    assert!(
        database
            .pending_circuit_health_map
            .lock()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn routing_circuit_failed_half_open_log_repairs_probe_and_recovery_success() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    setup(&database);
    open_circuit(&database);
    expire_cooldown(&database);
    let probe = database
        .select_route_provider(&ToolId::Codex, "model-a", &[])
        .unwrap();
    database.transaction(|transaction| {
        transaction.execute_batch("CREATE TRIGGER reject_circuit_log BEFORE INSERT ON request_logs BEGIN SELECT RAISE(ABORT,'injected'); END;")?;
        Ok(())
    }).unwrap();
    assert!(
        database
            .record_routing_attempt(
                Uuid::new_v4(),
                Uuid::new_v4(),
                &ToolId::Codex,
                probe.provider_id,
                "model-a",
                Some(200),
                5,
                None,
                Some(true),
                None,
                None,
                Some(&probe.circuit_permit),
                None,
            )
            .is_err()
    );
    database
        .release_circuit_probe(&ToolId::Codex, probe.provider_id, &probe.circuit_permit)
        .unwrap();
    let repaired = health(&database);
    assert_eq!(repaired.state, "half_open");
    assert_eq!(repaired.consecutive_successes, 1);
    assert!(!repaired.probe_in_flight);
    database
        .transaction(|transaction| {
            transaction.execute_batch("DROP TRIGGER reject_circuit_log;")?;
            Ok(())
        })
        .unwrap();
    let next = database
        .select_route_provider(&ToolId::Codex, "model-a", &[])
        .unwrap();
    complete(&database, &next, Some(200), Some(true), None);
    assert_eq!(health(&database).state, "closed");
    assert_eq!(health(&database).total_requests, 5);
    assert_eq!(
        database
            .connection
            .lock()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM request_logs", [], |row| row
                .get::<_, u32>(0),)
            .unwrap(),
        4
    );
}

#[test]
fn routing_circuit_log_failure_repairs_health_without_creating_request_usage() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    setup(&database);
    database.transaction(|transaction| {
        transaction.execute_batch("CREATE TRIGGER reject_circuit_log BEFORE INSERT ON request_logs BEGIN SELECT RAISE(ABORT,'injected'); END;")?;
        Ok(())
    }).unwrap();
    for _ in 0..3 {
        let route = database
            .select_route_provider(&ToolId::Codex, "model-a", &[])
            .unwrap();
        assert!(
            database
                .record_routing_attempt(
                    Uuid::new_v4(),
                    Uuid::new_v4(),
                    &ToolId::Codex,
                    route.provider_id,
                    "model-a",
                    Some(503),
                    5,
                    None,
                    Some(false),
                    Some("upstream_rejected"),
                    None,
                    Some(&route.circuit_permit),
                    None,
                )
                .is_err()
        );
        assert_eq!(database.pending_circuit_health_map.lock().unwrap().len(), 1);
    }
    // 选择前恢复已计算的健康状态，不能继续使用回滚后的旧 closed 状态。
    assert!(
        database
            .select_route_provider(&ToolId::Codex, "model-a", &[])
            .is_err()
    );
    let repaired = health(&database);
    assert_eq!(repaired.state, "open");
    assert_eq!(repaired.total_requests, 3);
    assert_eq!(repaired.failed_requests, 3);
    assert_eq!(repaired.consecutive_failures, 3);
    assert!(
        database
            .pending_circuit_health_map
            .lock()
            .unwrap()
            .is_empty()
    );
    assert_eq!(health(&database).total_requests, 3);
    assert_eq!(
        database
            .connection
            .lock()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM request_logs", [], |row| row
                .get::<_, u32>(0),)
            .unwrap(),
        0
    );
    database
        .transaction(|transaction| {
            transaction.execute_batch("DROP TRIGGER reject_circuit_log;")?;
            Ok(())
        })
        .unwrap();
    expire_cooldown(&database);
    for _ in 0..2 {
        let route = database
            .select_route_provider(&ToolId::Codex, "model-a", &[])
            .unwrap();
        complete(&database, &route, Some(200), Some(true), None);
    }
    assert_eq!(health(&database).state, "closed");
    assert_eq!(health(&database).total_requests, 5);
    assert_eq!(
        database
            .connection
            .lock()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM request_logs", [], |row| row
                .get::<_, u32>(0),)
            .unwrap(),
        2
    );
}

#[test]
fn routing_circuit_snapshot_sync_failure_preserves_snapshot_and_blocks_stale_selection() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    setup(&database);
    let route = database
        .select_route_provider(&ToolId::Codex, "model-a", &[])
        .unwrap();
    database.transaction(|transaction| {
        transaction.execute_batch("CREATE TRIGGER reject_circuit_log BEFORE INSERT ON request_logs BEGIN SELECT RAISE(ABORT,'injected'); END;")?;
        Ok(())
    }).unwrap();
    assert!(
        database
            .record_routing_attempt(
                Uuid::new_v4(),
                Uuid::new_v4(),
                &ToolId::Codex,
                route.provider_id,
                "model-a",
                Some(503),
                5,
                None,
                Some(false),
                Some("upstream_rejected"),
                None,
                Some(&route.circuit_permit),
                None,
            )
            .is_err()
    );
    database.transaction(|transaction| {
        transaction.execute_batch("CREATE TRIGGER reject_health_restore BEFORE INSERT ON provider_health BEGIN SELECT RAISE(ABORT,'injected'); END;")?;
        Ok(())
    }).unwrap();
    assert!(
        database
            .select_route_provider(&ToolId::Codex, "model-a", &[])
            .is_err()
    );
    assert!(database.list_provider_health(&ToolId::Codex).is_err());
    assert_eq!(database.pending_circuit_health_map.lock().unwrap().len(), 1);
    database
        .transaction(|transaction| {
            transaction.execute_batch("DROP TRIGGER reject_health_restore;")?;
            Ok(())
        })
        .unwrap();
    let repaired = health(&database);
    assert_eq!(repaired.total_requests, 1);
    assert_eq!(repaired.consecutive_failures, 1);
    assert!(
        database
            .pending_circuit_health_map
            .lock()
            .unwrap()
            .is_empty()
    );
    assert_eq!(health(&database).total_requests, 1);
}

#[test]
fn routing_circuit_concurrent_failed_logs_merge_latest_health_and_fence_late_results() {
    let root = TestRoot::new();
    let database = std::sync::Arc::new(Database::open(&root.paths).unwrap());
    setup(&database);
    let route = database
        .select_route_provider(&ToolId::Codex, "model-a", &[])
        .unwrap();
    database.transaction(|transaction| {
        transaction.execute_batch("CREATE TRIGGER reject_circuit_log BEFORE INSERT ON request_logs BEGIN SELECT RAISE(ABORT,'injected'); END;")?;
        Ok(())
    }).unwrap();
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(8));
    let task_list: Vec<_> = (0..8)
        .map(|_| {
            let database = database.clone();
            let barrier = barrier.clone();
            let route = route.clone();
            std::thread::spawn(move || {
                barrier.wait();
                assert!(
                    database
                        .record_routing_attempt(
                            Uuid::new_v4(),
                            Uuid::new_v4(),
                            &ToolId::Codex,
                            route.provider_id,
                            "model-a",
                            Some(503),
                            5,
                            None,
                            Some(false),
                            Some("upstream_rejected"),
                            None,
                            Some(&route.circuit_permit),
                            None,
                        )
                        .is_err()
                );
            })
        })
        .collect();
    for task in task_list {
        task.join().unwrap();
    }
    let repaired = health(&database);
    assert_eq!(repaired.state, "open");
    assert_eq!(repaired.total_requests, 8);
    assert_eq!(repaired.failed_requests, 8);
    assert_eq!(repaired.consecutive_failures, 3);
    assert_eq!(
        database
            .connection
            .lock()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM request_logs", [], |row| row
                .get::<_, u32>(0),)
            .unwrap(),
        0
    );
}

fn setup(database: &Database) -> ProviderView {
    let provider = ProviderService::save(database, &create_request("circuit")).unwrap();
    database.transaction(|transaction| {
        transaction.execute("UPDATE providers SET route_eligibility='allowed',verification_state='verified' WHERE id=?1",[provider.provider_id.to_string()])?;
        transaction.execute("INSERT INTO tool_bindings(tool_id,mode,updated_at) VALUES('codex','routing',0)",[])?;
        transaction.execute("INSERT INTO routing_members(tool_id,provider_id,member_type) VALUES('codex',?1,'failover')",[provider.provider_id.to_string()])?;
        Ok(())
    }).unwrap();
    provider
}

fn health(database: &Database) -> ProviderHealthView {
    database
        .list_provider_health(&ToolId::Codex)
        .unwrap()
        .remove(0)
}

fn complete(
    database: &Database,
    route: &RouteProvider,
    status: Option<u16>,
    success: Option<bool>,
    error: Option<&str>,
) {
    database
        .record_routing_attempt(
            Uuid::new_v4(),
            Uuid::new_v4(),
            &ToolId::Codex,
            route.provider_id,
            "model-a",
            status,
            5,
            Some(1),
            success,
            error,
            None,
            Some(&route.circuit_permit),
            None,
        )
        .unwrap();
}

fn expire_cooldown(database: &Database) {
    database
        .transaction(|transaction| {
            transaction.execute(
                "UPDATE provider_health SET opened_at=0 WHERE tool_id='codex' AND state='open'",
                [],
            )?;
            Ok(())
        })
        .unwrap();
}

fn open_circuit(database: &Database) {
    for _ in 0..3 {
        let route = database
            .select_route_provider(&ToolId::Codex, "model-a", &[])
            .unwrap();
        complete(
            database,
            &route,
            Some(503),
            Some(false),
            Some("upstream_rejected"),
        );
    }
    assert_eq!(health(database).state, "open");
}

#[test]
fn routing_circuit_cooldown_single_concurrent_probe_and_two_success_recovery() {
    let root = TestRoot::new();
    let database = std::sync::Arc::new(Database::open(&root.paths).unwrap());
    setup(&database);
    open_circuit(&database);
    assert!(
        database
            .select_route_provider(&ToolId::Codex, "model-a", &[])
            .is_err()
    );
    expire_cooldown(&database);
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(12));
    let task_list: Vec<_> = (0..12)
        .map(|_| {
            let database = database.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                barrier.wait();
                database.select_route_provider(&ToolId::Codex, "model-a", &[])
            })
        })
        .collect();
    let route_list: Vec<_> = task_list
        .into_iter()
        .filter_map(|task| task.join().unwrap().ok())
        .collect();
    assert_eq!(route_list.len(), 1);
    assert!(health(&database).probe_in_flight);
    complete(&database, &route_list[0], Some(200), Some(true), None);
    assert_eq!(health(&database).state, "half_open");
    assert_eq!(health(&database).consecutive_successes, 1);
    let cancelled = database
        .select_route_provider(&ToolId::Codex, "model-a", &[])
        .unwrap();
    complete(&database, &cancelled, None, None, Some("cancelled"));
    assert_eq!(health(&database).consecutive_successes, 1);
    let second = database
        .select_route_provider(&ToolId::Codex, "model-a", &[])
        .unwrap();
    complete(&database, &second, Some(200), Some(true), None);
    assert_eq!(health(&database).state, "closed");
    assert!(!health(&database).probe_in_flight);
    assert_eq!(health(&database).total_requests, 6);
    assert_eq!(health(&database).failed_requests, 3);
}

#[test]
fn routing_circuit_half_open_auth_resets_success_failure_reopens_and_reset_fences_old_results() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    setup(&database);
    let old_closed = database
        .select_route_provider(&ToolId::Codex, "model-a", &[])
        .unwrap();
    open_circuit(&database);
    // 先前 closed 的成功不能提前恢复已打开的熔断。
    complete(&database, &old_closed, Some(200), Some(true), None);
    assert_eq!(health(&database).state, "open");
    expire_cooldown(&database);
    let first = database
        .select_route_provider(&ToolId::Codex, "model-a", &[])
        .unwrap();
    complete(&database, &first, Some(200), Some(true), None);
    let auth = database
        .select_route_provider(&ToolId::Codex, "model-a", &[])
        .unwrap();
    complete(
        &database,
        &auth,
        Some(401),
        Some(false),
        Some("upstream_rejected"),
    );
    assert_eq!(health(&database).state, "half_open");
    assert_eq!(health(&database).consecutive_successes, 0);
    assert_eq!(health(&database).consecutive_failures, 0);
    let failed = database
        .select_route_provider(&ToolId::Codex, "model-a", &[])
        .unwrap();
    complete(
        &database,
        &failed,
        None,
        None,
        Some("upstream_result_unknown"),
    );
    assert_eq!(health(&database).state, "open");
    assert!(health(&database).opened_at.unwrap() > 0);
    expire_cooldown(&database);
    let stale_probe = database
        .select_route_provider(&ToolId::Codex, "model-a", &[])
        .unwrap();
    let reset = RoutingControlRequest {
        operation_id: Uuid::new_v4(),
        tool_id: ToolId::Codex,
        expected_revision: 0,
        action: RoutingAction::ResetCircuit,
        confirm: true,
    };
    database.begin_routing_control(&reset).unwrap();
    database
        .finish_routing_control(
            reset.operation_id,
            Ok(&RoutingRuntime::default().status(15721)),
        )
        .unwrap();
    let count = health(&database).total_requests;
    complete(
        &database,
        &stale_probe,
        Some(503),
        Some(false),
        Some("upstream_rejected"),
    );
    database
        .release_circuit_probe(
            &ToolId::Codex,
            stale_probe.provider_id,
            &stale_probe.circuit_permit,
        )
        .unwrap();
    assert_eq!(health(&database).state, "closed");
    assert_eq!(health(&database).consecutive_failures, 0);
    assert_eq!(health(&database).consecutive_successes, 0);
    assert_eq!(health(&database).total_requests, count + 1);
}

#[test]
fn routing_circuit_abandoned_probe_releases_only_matching_token_and_restart_recools() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    setup(&database);
    open_circuit(&database);
    expire_cooldown(&database);
    let old = database
        .select_route_provider(&ToolId::Codex, "model-a", &[])
        .unwrap();
    database
        .release_circuit_probe(&ToolId::Codex, old.provider_id, &old.circuit_permit)
        .unwrap();
    let active = database
        .select_route_provider(&ToolId::Codex, "model-a", &[])
        .unwrap();
    database
        .release_circuit_probe(&ToolId::Codex, old.provider_id, &old.circuit_permit)
        .unwrap();
    assert!(health(&database).probe_in_flight);
    assert!(
        database
            .select_route_provider(&ToolId::Codex, "model-a", &[])
            .is_err()
    );
    drop(database);
    let database = Database::open(&root.paths).unwrap();
    assert_eq!(health(&database).state, "open");
    assert!(!health(&database).probe_in_flight);
    assert_eq!(health(&database).total_requests, 3);
    assert!(
        database
            .select_route_provider(&ToolId::Codex, "model-a", &[])
            .is_err()
    );
    // 旧进程的探测证据不能复用。
    complete(&database, &active, Some(200), Some(true), None);
    assert_eq!(health(&database).state, "open");
}

#[test]
fn routing_circuit_v1_migration_preserves_rows_and_pre_migration_backup() {
    let root = TestRoot::new();
    let provider_id = Uuid::new_v4();
    let connection = rusqlite::Connection::open(&root.paths.database_path).unwrap();
    connection
        .execute_batch(include_str!("../../migrations/0001_initial.sql"))
        .unwrap();
    connection.execute("INSERT INTO providers(id,name,category,protocol,base_url,auth_type,created_at,updated_at) VALUES(?1,'migration','custom','openai_chat','https://example.invalid','none',0,0)",[provider_id.to_string()]).unwrap();
    connection.execute("INSERT INTO provider_health(tool_id,provider_id,state,total_requests,failed_requests,opened_at,updated_at) VALUES('codex',?1,'open',10,3,123,0)",[provider_id.to_string()]).unwrap();
    connection.execute("INSERT INTO routing_configs(tool_id,half_open_max_probes,revision,updated_at) VALUES('codex',5,7,0)",[]).unwrap();
    connection.pragma_update(None, "user_version", 1).unwrap();
    drop(connection);
    let database = Database::open(&root.paths).unwrap();
    assert_eq!(health(&database).total_requests, 10);
    assert_eq!(health(&database).opened_at, Some(123));
    let config = database.get_routing_config(&ToolId::Codex).unwrap();
    assert_eq!(config.half_open_max_probes, 1);
    assert_eq!(config.revision, 8);
    let connection = database.connection.lock().unwrap();
    let backup_path: String = connection
        .query_row(
            "SELECT backup_path FROM backup_records WHERE backup_type='database'",
            [],
            |row| row.get(0),
        )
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
        1
    );
    assert_eq!(
        backup
            .query_row(
                "SELECT half_open_max_probes FROM routing_configs",
                [],
                |row| row.get::<_, u32>(0)
            )
            .unwrap(),
        5
    );
}

#[test]
fn routing_circuit_failed_migration_rolls_back_new_columns_and_version() {
    let root = TestRoot::new();
    let connection = rusqlite::Connection::open(&root.paths.database_path).unwrap();
    connection
        .execute_batch(include_str!("../../migrations/0001_initial.sql"))
        .unwrap();
    connection.execute_batch("CREATE TRIGGER reject_circuit_migration BEFORE UPDATE ON routing_configs BEGIN SELECT RAISE(ABORT,'injected'); END; INSERT INTO routing_configs(tool_id,half_open_max_probes,updated_at) VALUES('codex',2,0); PRAGMA user_version=1;").unwrap();
    drop(connection);
    assert!(matches!(
        Database::open(&root.paths).err().unwrap().code,
        ErrorCode::MigrationFailed
    ));
    let connection = rusqlite::Connection::open(&root.paths.database_path).unwrap();
    assert_eq!(
        connection
            .query_row("PRAGMA user_version", [], |row| row.get::<_, u32>(0))
            .unwrap(),
        1
    );
    assert_eq!(connection.query_row("SELECT COUNT(*) FROM pragma_table_info('provider_health') WHERE name IN ('circuit_epoch','probe_token')",[],|row|row.get::<_,u32>(0)).unwrap(),0);
    assert_eq!(
        connection
            .query_row(
                "SELECT half_open_max_probes FROM routing_configs",
                [],
                |row| row.get::<_, u32>(0)
            )
            .unwrap(),
        2
    );
}
