use super::TestRoot;
use crate::{
    application::{route_token_service::RouteTokenService, tool_service::ToolService},
    domain::{
        CommandError, ConfigIntent, ConfigWriteRequest, ErrorCode, ToolId, ToolMode,
        credential::CredentialRef,
        route_token::{RouteTokenRecoveryRequest, RouteTokenWriteRequest},
    },
    platform::credential::{CredentialStore, SecretValue},
    repository::Database,
};
use std::{
    collections::HashMap,
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering},
    },
};
use uuid::Uuid;

#[derive(Default)]
struct FaultStore {
    value_map: Mutex<HashMap<String, Vec<u8>>>,
    write_mode: AtomicU8,
    fail_delete: AtomicBool,
    fail_get: AtomicBool,
    set_count: AtomicUsize,
    delete_count: AtomicUsize,
}

fn unavailable() -> CommandError {
    CommandError::new(ErrorCode::KeychainUnavailable, "测试注入的密钥链故障")
}

impl CredentialStore for FaultStore {
    fn get(&self, reference: &CredentialRef) -> Result<Option<SecretValue>, CommandError> {
        if self.fail_get.load(Ordering::SeqCst) {
            return Err(unavailable());
        }
        Ok(self
            .value_map
            .lock()
            .unwrap()
            .get(&reference.account)
            .cloned()
            .map(SecretValue::new))
    }
    fn set(&self, reference: &CredentialRef, value: &SecretValue) -> Result<(), CommandError> {
        self.set_count.fetch_add(1, Ordering::SeqCst);
        let mode = self.write_mode.load(Ordering::SeqCst);
        if mode == 1 {
            return Err(unavailable());
        }
        self.value_map.lock().unwrap().insert(
            reference.account.clone(),
            if mode == 3 {
                b"corrupt".to_vec()
            } else {
                value.bytes().to_vec()
            },
        );
        if mode == 2 {
            return Err(unavailable());
        }
        Ok(())
    }
    fn delete(&self, reference: &CredentialRef) -> Result<(), CommandError> {
        self.delete_count.fetch_add(1, Ordering::SeqCst);
        if self.fail_delete.load(Ordering::SeqCst) {
            return Err(unavailable());
        }
        self.value_map.lock().unwrap().remove(&reference.account);
        Ok(())
    }
}

fn request(tool_id: ToolId, expected_revision: Option<u64>) -> RouteTokenWriteRequest {
    RouteTokenWriteRequest {
        operation_id: Uuid::new_v4(),
        tool_id,
        expected_revision,
        confirm: true,
    }
}

fn recover(
    database: &Database,
    store: &dyn CredentialStore,
    operation_id: Uuid,
) -> Result<String, CommandError> {
    RouteTokenService::recover_operation(
        database,
        store,
        &RouteTokenRecoveryRequest {
            operation_id,
            confirm: true,
        },
    )
    .map(|view| view.status)
}

#[test]
fn route_token_rejects_unconfirmed_invalid_id_tool_and_revision_without_side_effects() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = FaultStore::default();
    let mut unconfirmed = request(ToolId::Codex, None);
    unconfirmed.confirm = false;
    let mut invalid_id = request(ToolId::Codex, None);
    invalid_id.operation_id = Uuid::nil();
    for invalid in [
        unconfirmed,
        invalid_id,
        request(ToolId::Codex, Some(i64::MAX as u64)),
    ] {
        assert!(RouteTokenService::prepare(&database, &store, &invalid).is_err());
    }
    let unsupported: ToolId = serde_json::from_str("\"hermes\"").unwrap();
    assert!(RouteTokenService::prepare(&database, &store, &request(unsupported, None)).is_err());
    assert_eq!(store.set_count.load(Ordering::SeqCst), 0);
    assert!(database.route_token_pending_ids().unwrap().is_empty());
}

#[test]
fn route_token_generates_independent_random_secrets_and_never_serializes_plaintext() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = FaultStore::default();
    assert_eq!(
        serde_json::json!(RouteTokenService::status(&database, &store, &ToolId::Codex).unwrap())["state"],
        "absent"
    );
    let mut secret_list = Vec::new();
    for tool_id in [
        ToolId::ClaudeCode,
        ToolId::Codex,
        ToolId::GeminiCli,
        ToolId::GrokBuild,
    ] {
        let receipt =
            RouteTokenService::prepare(&database, &store, &request(tool_id.clone(), None)).unwrap();
        assert_eq!(receipt.revision, 1);
        let current = database.route_token_current(&tool_id).unwrap().unwrap();
        let secret = store.get(&current.reference).unwrap().unwrap();
        assert_eq!(secret.bytes().len(), 64);
        assert!(secret.bytes().iter().all(u8::is_ascii_hexdigit));
        assert!(
            !secret_list
                .iter()
                .any(|previous: &Vec<u8>| previous == secret.bytes())
        );
        let status =
            serde_json::json!(RouteTokenService::status(&database, &store, &tool_id).unwrap());
        assert_eq!(status["state"], "ready");
        assert!(!status.to_string().contains(&current.reference.account));
        assert!(
            !serde_json::json!(receipt)
                .to_string()
                .contains(std::str::from_utf8(secret.bytes()).unwrap())
        );
        secret_list.push(secret.bytes().to_vec());
    }
    let connection = database.connection.lock().unwrap();
    let mut statement = connection
        .prepare("SELECT cursor_json FROM operations")
        .unwrap();
    for cursor in statement
        .query_map([], |row| row.get::<_, String>(0))
        .unwrap()
    {
        let cursor = cursor.unwrap();
        for secret in &secret_list {
            assert!(!cursor.contains(std::str::from_utf8(secret).unwrap()));
        }
    }
    drop(statement);
    drop(connection);
    drop(database);
    for path in [
        root.paths.database_path.clone(),
        root.paths.database_path.with_extension("db-wal"),
    ] {
        if let Ok(bytes) = std::fs::read(path) {
            for secret in &secret_list {
                assert!(!bytes.windows(secret.len()).any(|window| window == secret));
            }
        }
    }
}

#[test]
fn route_token_rotation_deletes_only_old_slot_and_historical_receipt_never_rewrites_current() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = FaultStore::default();
    let first = request(ToolId::Codex, None);
    RouteTokenService::prepare(&database, &store, &first).unwrap();
    let old = database
        .route_token_current(&ToolId::Codex)
        .unwrap()
        .unwrap();
    let second = request(ToolId::Codex, Some(1));
    RouteTokenService::prepare(&database, &store, &second).unwrap();
    let current = database
        .route_token_current(&ToolId::Codex)
        .unwrap()
        .unwrap();
    assert_ne!(current.reference, old.reference);
    assert_eq!(current.revision, 2);
    assert!(store.get(&old.reference).unwrap().is_none());
    assert!(store.get(&current.reference).unwrap().is_some());
    assert_eq!(
        RouteTokenService::prepare(&database, &store, &first)
            .unwrap()
            .revision,
        1
    );
    assert_eq!(
        database
            .route_token_current(&ToolId::Codex)
            .unwrap()
            .unwrap(),
        current
    );
    assert_eq!(store.set_count.load(Ordering::SeqCst), 2);
    let mut changed = first.clone();
    changed.expected_revision = Some(2);
    assert!(matches!(
        RouteTokenService::prepare(&database, &store, &changed)
            .unwrap_err()
            .code,
        ErrorCode::OperationIdConflict
    ));
    assert!(
        RouteTokenService::prepare(&database, &store, &request(ToolId::Codex, Some(1))).is_err()
    );
}

#[test]
fn route_token_distinguishes_absent_from_existing_zero_revision() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = FaultStore::default();
    assert!(
        RouteTokenService::prepare(&database, &store, &request(ToolId::Codex, Some(0))).is_err()
    );
    let reference = CredentialRef {
        service: "agent-dock".into(),
        account: format!("route/codex/{}", Uuid::new_v4()),
    };
    database.connection.lock().unwrap().execute("INSERT INTO route_credentials(tool_id,auth_mode,keychain_service,keychain_account,revision,updated_at) VALUES('codex','header_token','agent-dock',?1,0,0)",[&reference.account]).unwrap();
    store
        .set(&reference, &SecretValue::new(b"legacy-token".to_vec()))
        .unwrap();
    assert!(RouteTokenService::prepare(&database, &store, &request(ToolId::Codex, None)).is_err());
    assert_eq!(
        RouteTokenService::prepare(&database, &store, &request(ToolId::Codex, Some(0)))
            .unwrap()
            .revision,
        1
    );
    assert!(store.get(&reference).unwrap().is_none());
}

#[test]
fn route_token_blocks_rotation_during_routing_aggregation_and_native_pending() {
    for mode in ["routing", "aggregation", "direct"] {
        let root = TestRoot::new();
        let database = Database::open(&root.paths).unwrap();
        let store = FaultStore::default();
        database.connection.lock().unwrap().execute("INSERT INTO tool_bindings(tool_id,mode,revision,updated_at) VALUES('codex',?1,0,0)",[mode]).unwrap();
        if mode == "direct" {
            let id = Uuid::new_v4().to_string();
            let connection = database.connection.lock().unwrap();
            connection.execute("INSERT INTO operations(operation_id,operation_kind,owner_kind,owner_id,phase,status,created_at,updated_at) VALUES(?1,'config_publish','tool','codex','preparing','accepted',0,0)",[&id]).unwrap();
            connection.execute("INSERT INTO pending_operations(operation_id,tool_id,operation_type,request_hash,expected_revision,phase,created_at,updated_at) VALUES(?1,'codex','test','test',0,'preparing',0,0)",[&id]).unwrap();
        }
        assert!(matches!(
            RouteTokenService::prepare(&database, &store, &request(ToolId::Codex, None))
                .unwrap_err()
                .code,
            ErrorCode::RecoveryRequired
        ));
        assert_eq!(store.set_count.load(Ordering::SeqCst), 0);
        assert!(database.route_token_pending_ids().unwrap().is_empty());
    }
}

#[test]
fn route_token_uncertain_set_reads_back_once_without_regenerating() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = FaultStore::default();
    store.write_mode.store(2, Ordering::SeqCst);
    let receipt =
        RouteTokenService::prepare(&database, &store, &request(ToolId::Codex, None)).unwrap();
    assert!(!receipt.cleanup_required);
    assert_eq!(store.set_count.load(Ordering::SeqCst), 1);
    assert!(database.route_token_pending_ids().unwrap().is_empty());
}

#[test]
fn route_token_failed_or_corrupt_set_rolls_back_original_reference() {
    for write_mode in [1, 3] {
        for has_previous in [false, true] {
            let root = TestRoot::new();
            let database = Database::open(&root.paths).unwrap();
            let store = FaultStore::default();
            if has_previous {
                RouteTokenService::prepare(&database, &store, &request(ToolId::Codex, None))
                    .unwrap();
            }
            let previous = database.route_token_current(&ToolId::Codex).unwrap();
            store.write_mode.store(write_mode, Ordering::SeqCst);
            let attempt = request(
                ToolId::Codex,
                previous.as_ref().map(|record| record.revision),
            );
            let error = RouteTokenService::prepare(&database, &store, &attempt).unwrap_err();
            assert_eq!(error.operation_id, Some(attempt.operation_id));
            assert_eq!(
                database.route_token_pending_id(&ToolId::Codex).unwrap(),
                Some(attempt.operation_id)
            );
            assert_eq!(
                recover(&database, &store, attempt.operation_id).unwrap(),
                "rolled_back"
            );
            assert_eq!(
                recover(&database, &store, attempt.operation_id).unwrap(),
                "rolled_back"
            );
            assert_eq!(
                database.route_token_current(&ToolId::Codex).unwrap(),
                previous
            );
            assert_eq!(
                store.value_map.lock().unwrap().len(),
                usize::from(has_previous)
            );
            assert!(RouteTokenService::prepare(&database, &store, &attempt).is_err());
        }
    }
}

#[test]
fn route_token_commit_failure_recovers_after_database_reopen_without_new_secret() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = FaultStore::default();
    database.connection.lock().unwrap().execute_batch("CREATE TRIGGER reject_token BEFORE INSERT ON route_credentials BEGIN SELECT RAISE(ABORT,'injected'); END;").unwrap();
    let attempt = request(ToolId::Codex, None);
    assert!(RouteTokenService::prepare(&database, &store, &attempt).is_err());
    let (plan, _) = database
        .route_token_plan(attempt.operation_id)
        .unwrap()
        .unwrap();
    assert!(
        database
            .route_token_current(&ToolId::Codex)
            .unwrap()
            .is_none()
    );
    assert!(store.get(&plan.target.reference).unwrap().is_some());
    drop(database);
    let reopened = Database::open(&root.paths).unwrap();
    reopened
        .connection
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER reject_token;")
        .unwrap();
    let recovery = RouteTokenService::recover(&reopened, &store).unwrap();
    assert_eq!(recovery.completed_count, 1);
    assert_eq!(recovery.pending_count, 0);
    assert_eq!(
        reopened.route_token_current(&ToolId::Codex).unwrap(),
        Some(plan.target)
    );
    assert_eq!(store.set_count.load(Ordering::SeqCst), 1);
    assert_eq!(
        recover(&reopened, &store, attempt.operation_id).unwrap(),
        "completed"
    );
}

#[test]
fn route_token_cleanup_failure_is_visible_and_original_id_only_cleans_old_slot() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = FaultStore::default();
    RouteTokenService::prepare(&database, &store, &request(ToolId::Codex, None)).unwrap();
    let previous = database
        .route_token_current(&ToolId::Codex)
        .unwrap()
        .unwrap();
    store.fail_delete.store(true, Ordering::SeqCst);
    let attempt = request(ToolId::Codex, Some(1));
    assert!(
        RouteTokenService::prepare(&database, &store, &attempt)
            .unwrap()
            .cleanup_required
    );
    let target = database
        .route_token_current(&ToolId::Codex)
        .unwrap()
        .unwrap();
    assert_eq!(target.revision, 2);
    assert!(store.get(&target.reference).unwrap().is_some());
    assert_eq!(
        serde_json::json!(RouteTokenService::status(&database, &store, &ToolId::Codex).unwrap())["state"],
        "recovery_required"
    );
    assert_eq!(
        recover(&database, &store, attempt.operation_id).unwrap(),
        "cleanup_required"
    );
    store.fail_delete.store(false, Ordering::SeqCst);
    assert_eq!(
        recover(&database, &store, attempt.operation_id).unwrap(),
        "completed"
    );
    assert!(store.get(&previous.reference).unwrap().is_none());
    assert!(
        !RouteTokenService::prepare(&database, &store, &attempt)
            .unwrap()
            .cleanup_required
    );
    assert_eq!(store.set_count.load(Ordering::SeqCst), 2);
}

#[test]
fn route_token_committed_missing_secret_never_rolls_back_or_deletes_old_secret() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = FaultStore::default();
    RouteTokenService::prepare(&database, &store, &request(ToolId::Codex, None)).unwrap();
    let previous = database
        .route_token_current(&ToolId::Codex)
        .unwrap()
        .unwrap();
    store.fail_delete.store(true, Ordering::SeqCst);
    let attempt = request(ToolId::Codex, Some(1));
    RouteTokenService::prepare(&database, &store, &attempt).unwrap();
    let target = database
        .route_token_current(&ToolId::Codex)
        .unwrap()
        .unwrap();
    let secret = store
        .value_map
        .lock()
        .unwrap()
        .remove(&target.reference.account)
        .unwrap();
    let delete_count = store.delete_count.load(Ordering::SeqCst);
    assert!(recover(&database, &store, attempt.operation_id).is_err());
    assert_eq!(store.delete_count.load(Ordering::SeqCst), delete_count);
    assert_eq!(
        database
            .route_token_plan(attempt.operation_id)
            .unwrap()
            .unwrap()
            .1,
        "cleanup_required"
    );
    assert!(store.get(&previous.reference).unwrap().is_some());
    store
        .value_map
        .lock()
        .unwrap()
        .insert(target.reference.account.clone(), secret);
    store.fail_delete.store(false, Ordering::SeqCst);
    assert_eq!(
        recover(&database, &store, attempt.operation_id).unwrap(),
        "completed"
    );
    assert_eq!(
        database.route_token_current(&ToolId::Codex).unwrap(),
        Some(target)
    );
}

#[test]
fn route_token_unavailable_keychain_retains_plan_until_unlock() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = FaultStore::default();
    store.fail_get.store(true, Ordering::SeqCst);
    let attempt = request(ToolId::Codex, None);
    assert!(RouteTokenService::prepare(&database, &store, &attempt).is_err());
    assert!(recover(&database, &store, attempt.operation_id).is_err());
    assert!(
        database
            .route_token_pending_id(&ToolId::Codex)
            .unwrap()
            .is_some()
    );
    assert_eq!(store.delete_count.load(Ordering::SeqCst), 0);
    store.fail_get.store(false, Ordering::SeqCst);
    assert_eq!(
        recover(&database, &store, attempt.operation_id).unwrap(),
        "completed"
    );
    assert_eq!(store.set_count.load(Ordering::SeqCst), 1);
}

#[test]
fn route_token_tampered_plan_never_touches_other_tool_or_provider_credentials() {
    for field in ["account", "owner", "hash"] {
        let root = TestRoot::new();
        let database = Database::open(&root.paths).unwrap();
        let store = FaultStore::default();
        store.write_mode.store(1, Ordering::SeqCst);
        let attempt = request(ToolId::Codex, None);
        assert!(RouteTokenService::prepare(&database, &store, &attempt).is_err());
        let connection = database.connection.lock().unwrap();
        match field {
            "account" => {
                connection.execute("UPDATE operations SET cursor_json=json_set(cursor_json,'$.routeTokenPlan.target.reference.account',?2) WHERE operation_id=?1",rusqlite::params![attempt.operation_id.to_string(),format!("route/gemini_cli/{}",Uuid::new_v4())]).unwrap();
            }
            "owner" => {
                connection.execute("UPDATE credential_pending_operations SET owner_id='gemini_cli' WHERE operation_id=?1",[attempt.operation_id.to_string()]).unwrap();
            }
            _ => {
                connection.execute("UPDATE operations SET cursor_json=json_set(cursor_json,'$.routeTokenPlan.requestHash',?2) WHERE operation_id=?1",rusqlite::params![attempt.operation_id.to_string(),"f".repeat(64)]).unwrap();
            }
        }
        drop(connection);
        assert!(recover(&database, &store, attempt.operation_id).is_err());
        assert_eq!(store.delete_count.load(Ordering::SeqCst), 0);
    }
}

#[test]
fn route_token_recovery_rejects_other_business_operation_without_modifying_it() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = FaultStore::default();
    let id = Uuid::new_v4();
    database.connection.lock().unwrap().execute("INSERT INTO operations(operation_id,operation_kind,owner_kind,owner_id,phase,status,created_at,updated_at) VALUES(?1,'credential','provider','other','preparing','accepted',0,0)",[id.to_string()]).unwrap();
    database.connection.lock().unwrap().execute("INSERT INTO credential_pending_operations VALUES(?1,'provider','other','update','[]','[]','prepared',0,0)",[id.to_string()]).unwrap();
    assert!(recover(&database, &store, id).is_err());
    let phase: String = database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT phase FROM credential_pending_operations WHERE operation_id=?1",
            [id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(phase, "prepared");
    let status: String = database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT status FROM operations WHERE operation_id=?1",
            [id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(status, "accepted");
    assert_eq!(store.delete_count.load(Ordering::SeqCst), 0);
}

#[test]
fn route_token_pending_blocks_new_rotation_and_mode_activation() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = FaultStore::default();
    store.write_mode.store(1, Ordering::SeqCst);
    assert!(RouteTokenService::prepare(&database, &store, &request(ToolId::Codex, None)).is_err());
    assert!(RouteTokenService::prepare(&database, &store, &request(ToolId::Codex, None)).is_err());
    for mode in [ToolMode::Routing, ToolMode::Aggregation] {
        assert!(matches!(
            ToolService::set_mode(
                &database,
                &ConfigWriteRequest {
                    operation_id: Uuid::new_v4(),
                    tool_id: ToolId::Codex,
                    expected_revision: 0,
                    expected_file_hashes: Vec::new(),
                    intent: ConfigIntent::SetMode { mode },
                    confirm: true
                }
            )
            .unwrap_err()
            .code,
            ErrorCode::RecoveryRequired
        ));
    }
    assert_eq!(store.set_count.load(Ordering::SeqCst), 1);
}

#[test]
fn route_token_refuses_legacy_untrusted_mode_and_cross_tool_current_reference() {
    for auth_mode in ["loopback_untrusted", "header_token"] {
        let root = TestRoot::new();
        let database = Database::open(&root.paths).unwrap();
        let store = FaultStore::default();
        let account = format!("route/gemini_cli/{}", Uuid::new_v4());
        let (service, account) = if auth_mode == "loopback_untrusted" {
            (None, None)
        } else {
            (Some("agent-dock"), Some(account))
        };
        database.connection.lock().unwrap().execute("INSERT INTO route_credentials(tool_id,auth_mode,keychain_service,keychain_account,revision,updated_at) VALUES('codex',?1,?2,?3,0,0)",rusqlite::params![auth_mode, service, account]).unwrap();
        assert!(
            RouteTokenService::prepare(&database, &store, &request(ToolId::Codex, Some(0)))
                .is_err()
        );
        assert_eq!(store.set_count.load(Ordering::SeqCst), 0);
        assert_eq!(store.delete_count.load(Ordering::SeqCst), 0);
        assert!(database.route_token_pending_ids().unwrap().is_empty());
    }
}

#[test]
fn route_token_concurrent_first_prepare_commits_exactly_one_generation() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = FaultStore::default();
    let outcome_list = std::thread::scope(|scope| {
        let first = scope
            .spawn(|| RouteTokenService::prepare(&database, &store, &request(ToolId::Codex, None)));
        let second = scope
            .spawn(|| RouteTokenService::prepare(&database, &store, &request(ToolId::Codex, None)));
        vec![first.join().unwrap(), second.join().unwrap()]
    });
    assert_eq!(
        outcome_list
            .iter()
            .filter(|outcome| outcome.is_ok())
            .count(),
        1
    );
    assert_eq!(store.set_count.load(Ordering::SeqCst), 1);
    assert_eq!(store.value_map.lock().unwrap().len(), 1);
}

#[test]
fn route_token_v9_migration_preserves_all_previous_owner_pending_rows_and_unique_owner() {
    let root = TestRoot::new();
    let connection = rusqlite::Connection::open(&root.paths.database_path).unwrap();
    for migration in [
        include_str!("../../migrations/0001_initial.sql"),
        include_str!("../../migrations/0002_add_circuit_probe_generation.sql"),
        include_str!("../../migrations/0003_add_request_outcome_and_attempt_phase.sql"),
        include_str!("../../migrations/0004_add_deep_link_nonces.sql"),
        include_str!("../../migrations/0005_add_session_message_fts.sql"),
        include_str!("../../migrations/0006_add_usage_latency_rollups.sql"),
        include_str!("../../migrations/0007_add_usage_cache_unknown_rollups.sql"),
        include_str!("../../migrations/0008_add_session_directory_identity.sql"),
    ] {
        connection.execute_batch(migration).unwrap();
    }
    connection.pragma_update(None, "user_version", 8).unwrap();
    for kind in ["provider", "mcp", "sync"] {
        let id = Uuid::new_v4().to_string();
        connection.execute("INSERT INTO operations(operation_id,operation_kind,owner_kind,owner_id,phase,status,created_at,updated_at) VALUES(?1,'credential',?2,'kept','preparing','accepted',12,34)",rusqlite::params![id,kind]).unwrap();
        connection.execute("INSERT INTO credential_pending_operations VALUES(?1,?2,'kept','update','[\"old\"]','[\"new\"]','secrets_staged',12,34)",rusqlite::params![id,kind]).unwrap();
    }
    let before: String = connection.query_row("SELECT json_group_array(json_array(operation_id,owner_kind,owner_id,operation_type,previous_refs_json,target_refs_json,phase,created_at,updated_at)) FROM (SELECT * FROM credential_pending_operations ORDER BY owner_kind)",[],|row|row.get(0)).unwrap();
    drop(connection);
    let database = Database::open(&root.paths).unwrap();
    let connection = database.connection.lock().unwrap();
    let after: String = connection.query_row("SELECT json_group_array(json_array(operation_id,owner_kind,owner_id,operation_type,previous_refs_json,target_refs_json,phase,created_at,updated_at)) FROM (SELECT * FROM credential_pending_operations ORDER BY owner_kind)",[],|row|row.get(0)).unwrap();
    assert_eq!(before, after);
    assert_eq!(
        connection
            .query_row("PRAGMA user_version", [], |row| row.get::<_, u32>(0))
            .unwrap(),
        10
    );
    let duplicate = connection.execute("INSERT INTO credential_pending_operations SELECT ?1,owner_kind,owner_id,operation_type,previous_refs_json,target_refs_json,phase,created_at,updated_at FROM credential_pending_operations LIMIT 1",[Uuid::new_v4().to_string()]);
    assert!(duplicate.is_err());
    let backup: String = connection
        .query_row(
            "SELECT backup_path FROM backup_records WHERE backup_type='database'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let backup = rusqlite::Connection::open(root.paths.config_dir.join(backup)).unwrap();
    assert_eq!(
        backup
            .query_row("PRAGMA user_version", [], |row| row.get::<_, u32>(0))
            .unwrap(),
        8
    );
    assert_eq!(
        backup
            .query_row(
                "SELECT COUNT(*) FROM credential_pending_operations",
                [],
                |row| row.get::<_, u32>(0)
            )
            .unwrap(),
        3
    );
    drop(connection);
    RouteTokenService::prepare(
        &database,
        &FaultStore::default(),
        &request(ToolId::Codex, None),
    )
    .unwrap();
}

#[cfg(windows)]
#[test]
#[ignore = "显式运行真实 Windows 系统密钥链往返、轮换和数据库重开"]
fn route_token_system_keychain_roundtrip_rotation_and_reopen() {
    struct TrackedStore(Mutex<Vec<CredentialRef>>);
    impl CredentialStore for TrackedStore {
        fn get(&self, reference: &CredentialRef) -> Result<Option<SecretValue>, CommandError> {
            crate::platform::credential::SystemCredentialStore.get(reference)
        }
        fn set(&self, reference: &CredentialRef, value: &SecretValue) -> Result<(), CommandError> {
            self.0.lock().unwrap().push(reference.clone());
            crate::platform::credential::SystemCredentialStore.set(reference, value)
        }
        fn delete(&self, reference: &CredentialRef) -> Result<(), CommandError> {
            crate::platform::credential::SystemCredentialStore.delete(reference)
        }
    }
    impl Drop for TrackedStore {
        fn drop(&mut self) {
            for reference in self.0.lock().unwrap().iter() {
                let _ = self.delete(reference);
            }
        }
    }
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = TrackedStore(Mutex::new(Vec::new()));
    RouteTokenService::prepare(&database, &store, &request(ToolId::Codex, None)).unwrap();
    let previous = database
        .route_token_current(&ToolId::Codex)
        .unwrap()
        .unwrap();
    let receipt =
        RouteTokenService::prepare(&database, &store, &request(ToolId::Codex, Some(1))).unwrap();
    assert!(!receipt.cleanup_required);
    assert!(store.get(&previous.reference).unwrap().is_none());
    let current = database
        .route_token_current(&ToolId::Codex)
        .unwrap()
        .unwrap();
    assert_eq!(
        store
            .get(&current.reference)
            .unwrap()
            .unwrap()
            .bytes()
            .len(),
        64
    );
    drop(database);
    let reopened = Database::open(&root.paths).unwrap();
    assert_eq!(
        reopened.route_token_current(&ToolId::Codex).unwrap(),
        Some(current.clone())
    );
    assert_eq!(
        serde_json::json!(RouteTokenService::status(&reopened, &store, &ToolId::Codex).unwrap())["state"],
        "ready"
    );
    assert_eq!(
        recover(&reopened, &store, receipt.operation_id).unwrap(),
        "completed"
    );
    store.delete(&current.reference).unwrap();
    assert!(store.get(&current.reference).unwrap().is_none());
}
