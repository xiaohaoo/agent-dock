use super::{MemoryCredentialStore, TestRoot};
use crate::{
    application::{backup_service::BackupService, tool_service::ToolService},
    domain::{CommandError, ConfigRecoveryRequest, ErrorCode, ToolId, backup::*},
    platform::{
        credential::{CredentialStore, SecretValue},
        filesystem::{FilePublishPlan, sha256_bytes},
        lock::TargetLock,
    },
    repository::{
        Database,
        config_operation_repository::{
            ConfigFileRebase, ConfigPendingFile, ConfigPendingOwner, ConfigPendingPlan,
        },
    },
};
use rusqlite::{Connection, params};
use std::{collections::HashMap, fs, path::Path, sync::Mutex};
use uuid::Uuid;

const ORIGINAL: &[u8] = b"private-original-fixture-token\n";
const PROJECTED: &[u8] = b"private-projected-fixture-token\n";

struct Fixture {
    database: Database,
    store: MemoryCredentialStore,
    plan: ConfigPendingPlan,
    root: TestRoot,
}

impl Fixture {
    fn new() -> Self {
        let root = TestRoot::new();
        let database = Database::open(&root.paths).unwrap();
        let operation_id = Uuid::new_v4();
        let file_list = [
            (ToolId::Codex, "a-codex.toml"),
            (ToolId::ClaudeCode, "b-claude.json"),
        ]
        .into_iter()
        .map(|(tool_id, name)| {
            let path = root.root.join(name);
            fs::write(&path, ORIGINAL).unwrap();
            ConfigPendingFile {
                tool_id,
                file_path: path.to_str().unwrap().into(),
                before_hash: Some(sha256_bytes(ORIGINAL)),
                after_hash: sha256_bytes(PROJECTED),
                temp_path: Some(
                    FilePublishPlan::temporary_path_for(&path, operation_id)
                        .unwrap()
                        .to_str()
                        .unwrap()
                        .into(),
                ),
                rollback_temp_path: None,
            }
        })
        .collect();
        Self {
            database,
            store: MemoryCredentialStore(Mutex::new(HashMap::new())),
            plan: ConfigPendingPlan {
                operation_id,
                owner: ConfigPendingOwner::Project(Uuid::new_v4()),
                operation_type: "project_native_apply".into(),
                request_hash: sha256_bytes(operation_id.as_bytes()),
                target_provider_id: None,
                target_state_json: "{}".into(),
                expected_revision: 0,
                source_versions_json: "{}".into(),
                file_list,
            },
            root,
        }
    }

    fn register(&self) {
        self.database.create_config_pending(&self.plan).unwrap();
    }

    fn capture(&self) {
        for file in &self.plan.file_list {
            for kind in [
                ToolRestorePointKind::ToolFirstWrite,
                ToolRestorePointKind::OperationRollback,
            ] {
                let plan = ToolRestorePointPlan::new(
                    self.plan.operation_id,
                    file.tool_id.clone(),
                    format!("{}.config", file.tool_id.as_str()),
                    kind,
                );
                BackupService::capture_tool_file(
                    &self.database,
                    &self.root.paths,
                    &self.store,
                    &plan,
                    Path::new(&file.file_path),
                )
                .unwrap();
            }
        }
    }

    fn publish(&self, count: usize) {
        let _guard_list: Vec<_> = self
            .plan
            .file_list
            .iter()
            .map(|file| {
                TargetLock::acquire_for_path(&self.root.paths.lock_dir, Path::new(&file.file_path))
                    .unwrap()
            })
            .collect();
        self.database
            .set_config_pending_phase(self.plan.operation_id, "publishing")
            .unwrap();
        for (index, file) in self.plan.file_list.iter().enumerate() {
            let publish = FilePublishPlan::new(
                Path::new(&file.file_path),
                file.before_hash.as_deref(),
                &file.after_hash,
                self.plan.operation_id,
            )
            .unwrap();
            publish.prepare(PROJECTED).unwrap();
            self.database
                .set_config_file_phase(self.plan.operation_id, &file.file_path, "staged")
                .unwrap();
            if index < count {
                publish.publish().unwrap();
                self.database
                    .mark_config_file_published(
                        self.plan.operation_id,
                        &file.file_path,
                        &file.after_hash,
                    )
                    .unwrap();
            }
        }
    }

    fn recover(&self) {
        self.database
            .mark_config_pending_recovery(
                self.plan.operation_id,
                &CommandError::new(ErrorCode::DatabaseCommitFailed, "isolated failure"),
            )
            .unwrap();
    }

    fn rollback(&self) -> Result<crate::domain::OperationAccepted, CommandError> {
        ToolService::rollback_pending(
            &self.database,
            &self.root.paths,
            &self.store,
            &ConfigRecoveryRequest {
                operation_id: self.plan.operation_id,
                confirm: true,
            },
        )
    }

    fn operation_count(&self) -> u64 {
        self.database
            .connection
            .lock()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM operations", [], |row| row.get(0))
            .unwrap()
    }
}

#[test]
fn config_multi_tool_pending_persists_project_owner_and_distinct_file_tools_without_body() {
    let fixture = Fixture::new();
    fixture.register();
    fixture.register();
    assert_eq!(fixture.operation_count(), 1);
    let connection = fixture.database.connection.lock().unwrap();
    let parent: Option<String> = connection
        .query_row(
            "SELECT tool_id FROM pending_operations WHERE operation_id=?1",
            [fixture.plan.operation_id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(parent, None);
    let cursor: String = connection
        .query_row(
            "SELECT cursor_json FROM operations WHERE operation_id=?1 AND owner_kind='project'",
            [fixture.plan.operation_id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    let cursor: serde_json::Value = serde_json::from_str(&cursor).unwrap();
    assert_eq!(cursor["fileOwnerList"][0]["toolId"], "codex");
    assert_eq!(cursor["fileOwnerList"][1]["toolId"], "claude_code");
    assert!(!cursor.to_string().contains("private-original"));
    assert!(!cursor.to_string().contains("private-projected"));
    let count:u64=connection.query_row("SELECT COUNT(*) FROM pending_operation_files WHERE operation_id=?1 AND tool_id IN ('codex','claude_code')",[fixture.plan.operation_id.to_string()],|row|row.get(0)).unwrap();
    assert_eq!(count, 2);
}

#[test]
fn config_multi_tool_pending_rejects_same_id_with_changed_owner_or_file_tool_even_with_same_hash() {
    let fixture = Fixture::new();
    fixture.register();
    let mut changed = fixture.plan.clone();
    changed.owner = ConfigPendingOwner::Project(Uuid::new_v4());
    assert!(matches!(
        fixture
            .database
            .create_config_pending(&changed)
            .unwrap_err()
            .code,
        ErrorCode::OperationIdConflict
    ));
    changed = fixture.plan.clone();
    changed.file_list[0].tool_id = ToolId::GeminiCli;
    assert!(matches!(
        fixture
            .database
            .create_config_pending(&changed)
            .unwrap_err()
            .code,
        ErrorCode::OperationIdConflict
    ));
    assert_eq!(fixture.operation_count(), 1);
}

#[test]
fn config_multi_tool_pending_rejects_mismatched_single_tool_owner_and_invalid_project_fields() {
    let fixture = Fixture::new();
    for variant in 0..4 {
        let mut plan = fixture.plan.clone();
        match variant {
            0 => plan.owner = ConfigPendingOwner::Tool(ToolId::Codex),
            1 => plan.owner = ConfigPendingOwner::Project(Uuid::nil()),
            2 => plan.operation_type = "tool_config_publish".into(),
            _ => plan.target_provider_id = Some(Uuid::new_v4()),
        }
        assert!(matches!(
            fixture
                .database
                .create_config_pending(&plan)
                .unwrap_err()
                .code,
            ErrorCode::InvalidInput
        ));
    }
    let mut tool_plan = fixture.plan.clone();
    tool_plan.owner = ConfigPendingOwner::Tool(ToolId::Codex);
    tool_plan.operation_type = "tool_config_publish".into();
    assert!(matches!(
        fixture
            .database
            .create_config_pending(&tool_plan)
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    ));
    assert_eq!(fixture.operation_count(), 0);
}

#[test]
fn config_multi_tool_pending_rejects_normalized_duplicate_target_and_file_budget_before_registration()
 {
    let fixture = Fixture::new();
    let mut duplicate = fixture.plan.clone();
    let path = Path::new(&duplicate.file_list[0].file_path);
    duplicate.file_list[1].file_path = path
        .parent()
        .unwrap()
        .join(".")
        .join(path.file_name().unwrap())
        .to_str()
        .unwrap()
        .into();
    assert!(matches!(
        fixture
            .database
            .create_config_pending(&duplicate)
            .unwrap_err()
            .code,
        ErrorCode::PathConflict | ErrorCode::InvalidInput
    ));
    let mut oversized = fixture.plan.clone();
    oversized.file_list = std::iter::repeat_n(oversized.file_list[0].clone(), 9).collect();
    assert!(matches!(
        fixture
            .database
            .create_config_pending(&oversized)
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    ));
    assert_eq!(fixture.operation_count(), 0);
}

#[test]
fn config_multi_tool_pending_reserves_every_tool_and_project_in_both_registration_orders() {
    for project_first in [false, true] {
        let fixture = Fixture::new();
        let mut tool_plan = fixture.plan.clone();
        tool_plan.operation_id = Uuid::new_v4();
        tool_plan.owner = ConfigPendingOwner::Tool(ToolId::ClaudeCode);
        tool_plan.operation_type = "tool_config_publish".into();
        tool_plan.file_list = vec![fixture.plan.file_list[1].clone()];
        tool_plan.file_list[0].file_path = fixture
            .root
            .root
            .join("different-claude.json")
            .to_str()
            .unwrap()
            .into();
        let (first, second) = if project_first {
            (&fixture.plan, &tool_plan)
        } else {
            (&tool_plan, &fixture.plan)
        };
        fixture.database.create_config_pending(first).unwrap();
        assert!(matches!(
            fixture
                .database
                .create_config_pending(second)
                .unwrap_err()
                .code,
            ErrorCode::RecoveryRequired
        ));
        assert_eq!(fixture.operation_count(), 1);
    }
    let fixture = Fixture::new();
    fixture.register();
    let mut second = fixture.plan.clone();
    second.operation_id = Uuid::new_v4();
    second.file_list = vec![second.file_list[0].clone()];
    second.file_list[0].tool_id = ToolId::GeminiCli;
    second.file_list[0].file_path = fixture
        .root
        .root
        .join("different-gemini.json")
        .to_str()
        .unwrap()
        .into();
    assert!(matches!(
        fixture
            .database
            .create_config_pending(&second)
            .unwrap_err()
            .code,
        ErrorCode::RecoveryRequired
    ));
}

#[test]
fn config_multi_tool_pending_checks_native_takeover_for_all_file_tools() {
    let fixture = Fixture::new();
    fixture.database.connection.lock().unwrap().execute("INSERT INTO settings(key,value_json,updated_at) VALUES('routing.active_takeover.codex','{}',0)",[]).unwrap();
    assert!(
        fixture
            .database
            .create_config_pending(&fixture.plan)
            .is_err()
    );
    assert_eq!(fixture.operation_count(), 0);
}

#[test]
fn config_multi_tool_pending_restore_points_are_encrypted_and_isolated_by_file_tool() {
    let fixture = Fixture::new();
    fixture.register();
    let wrong = ToolRestorePointPlan::new(
        fixture.plan.operation_id,
        ToolId::ClaudeCode,
        "claude_code.config".into(),
        ToolRestorePointKind::OperationRollback,
    );
    assert!(
        fixture
            .database
            .plan_tool_restore_point(&wrong, &fixture.plan.file_list[0].file_path)
            .is_err()
    );
    fixture.capture();
    let list = fixture.database.pending_tool_restore_points().unwrap();
    assert_eq!(list.len(), 4);
    for (path, plan, hash) in list {
        assert_eq!(hash, sha256_bytes(ORIGINAL));
        let expected = fixture
            .plan
            .file_list
            .iter()
            .find(|file| file.file_path == path)
            .unwrap();
        assert_eq!(plan.tool_id, expected.tool_id);
        let envelope = fs::read(fixture.root.paths.encrypted_backup_path(plan.backup_id)).unwrap();
        assert!(
            !envelope
                .windows(ORIGINAL.len())
                .any(|window| window == ORIGINAL)
        );
        let restored = crate::platform::backup::decrypt_with_keychain(
            &fixture.store,
            &plan.keychain_ref,
            &envelope,
        )
        .unwrap();
        assert_eq!(restored.content.bytes(), ORIGINAL);
    }
}

#[test]
fn config_multi_tool_pending_partial_publish_restart_and_repeated_rollback_restore_all_files() {
    let fixture = Fixture::new();
    fixture.register();
    fixture.capture();
    fixture.publish(1);
    // 关闭实例后才重开；SQLite持久记录而非进程内计划决定恢复归属。
    let Fixture {
        database: old,
        store,
        plan,
        root,
    } = fixture;
    drop(old);
    let reopened = Fixture {
        database: Database::open(&root.paths).unwrap(),
        store,
        plan,
        root,
    };
    assert!(matches!(
        reopened
            .database
            .operation_status(reopened.plan.operation_id)
            .unwrap()
            .status,
        crate::domain::operation::OperationStatus::RecoveryRequired
    ));
    assert_eq!(
        fs::read(&reopened.plan.file_list[0].file_path).unwrap(),
        PROJECTED
    );
    assert_eq!(
        fs::read(&reopened.plan.file_list[1].file_path).unwrap(),
        ORIGINAL
    );
    assert_eq!(reopened.rollback().unwrap().status, "rolled_back");
    assert_eq!(reopened.rollback().unwrap().status, "rolled_back");
    for file in &reopened.plan.file_list {
        assert_eq!(fs::read(&file.file_path).unwrap(), ORIGINAL);
        assert!(
            !FilePublishPlan::temporary_path_for(
                Path::new(&file.file_path),
                reopened.plan.operation_id
            )
            .unwrap()
            .exists()
        );
    }
    reopened
        .database
        .create_config_pending(&reopened.plan)
        .unwrap();
    let count: u64 = reopened
        .database
        .connection
        .lock()
        .unwrap()
        .query_row("SELECT COUNT(*) FROM pending_operations", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(count, 0);
}

#[test]
fn config_multi_tool_pending_rejects_changed_file_owner_or_restore_operation_before_touching_targets()
 {
    for variant in 0..3 {
        let fixture = Fixture::new();
        fixture.register();
        fixture.capture();
        fixture.publish(2);
        fixture.recover();
        let file = &fixture.plan.file_list[0];
        fixture.database.connection.lock().unwrap().execute(
            match variant {
                0=>"UPDATE pending_operation_files SET tool_id='gemini_cli' WHERE file_path=?1",
                1=>"UPDATE pending_operation_files SET backup_plan_json=json_set(backup_plan_json,'$[1].operationId','00000000-0000-4000-8000-000000000000') WHERE file_path=?1",
                _=>"UPDATE operations SET cursor_json=json_remove(cursor_json,'$.fileOwnerList') WHERE operation_id=(SELECT operation_id FROM pending_operation_files WHERE file_path=?1)",
            },[&file.file_path],
        ).unwrap();
        assert!(fixture.rollback().is_err());
        for file in &fixture.plan.file_list {
            assert_eq!(fs::read(&file.file_path).unwrap(), PROJECTED);
        }
    }
}

#[test]
fn config_multi_tool_pending_rebase_uses_each_file_backup_and_keeps_all_sources_on_failure() {
    let fixture = Fixture::new();
    fixture.register();
    fixture.capture();
    fixture
        .database
        .set_config_pending_phase(fixture.plan.operation_id, "publishing")
        .unwrap();
    let before: String = fixture
        .database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT group_concat(backup_plan_json) FROM pending_operation_files",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let new_before = sha256_bytes(b"external-unmanaged-change");
    let list: Vec<_> = fixture
        .plan
        .file_list
        .iter()
        .map(|file| ConfigFileRebase {
            file_path: &file.file_path,
            before_hash: &new_before,
            after_hash: &file.after_hash,
        })
        .collect();
    fixture
        .database
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE pending_operation_files SET tool_id='gemini_cli' WHERE file_path=?1",
            [&fixture.plan.file_list[1].file_path],
        )
        .unwrap();
    assert!(
        fixture
            .database
            .rebase_config_pending_files(fixture.plan.operation_id, 2, &list)
            .is_err()
    );
    let after: String = fixture
        .database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT group_concat(backup_plan_json) FROM pending_operation_files",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(before, after);
    fixture
        .database
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE pending_operation_files SET tool_id='claude_code' WHERE file_path=?1",
            [&fixture.plan.file_list[1].file_path],
        )
        .unwrap();
    fixture
        .database
        .rebase_config_pending_files(fixture.plan.operation_id, 2, &list)
        .unwrap();
    let count:u64=fixture.database.connection.lock().unwrap().query_row("SELECT COUNT(*) FROM pending_operation_files WHERE before_hash=?1 AND backup_plan_json='[]' AND rollback_backup_id IS NULL",[new_before],|row|row.get(0)).unwrap();
    assert_eq!(count, 2);
}

#[test]
fn config_multi_tool_pending_completion_failure_keeps_immediately_retryable_recovery_and_original_files()
 {
    for deferred in [false, true] {
        let fixture = Fixture::new();
        fixture.register();
        fixture.capture();
        fixture.publish(2);
        fixture.recover();
        fixture.database.connection.lock().unwrap().execute_batch(if deferred {
            "CREATE TABLE completion_guard(id INTEGER PRIMARY KEY);CREATE TABLE completion_dependencies(id INTEGER REFERENCES completion_guard(id) DEFERRABLE INITIALLY DEFERRED);CREATE TRIGGER fail_project_completion AFTER INSERT ON config_operation_results BEGIN INSERT INTO completion_dependencies(id) VALUES(1); END;"
        }else {
            "CREATE TRIGGER fail_project_completion BEFORE INSERT ON config_operation_results BEGIN SELECT RAISE(ABORT,'isolated commit rejection'); END;"
        }).unwrap();
        let error = fixture.rollback().unwrap_err();
        if deferred {
            assert!(matches!(error.code, ErrorCode::DatabaseCommitFailed));
        }
        for file in &fixture.plan.file_list {
            assert_eq!(fs::read(&file.file_path).unwrap(), ORIGINAL);
        }
        assert!(matches!(
            fixture
                .database
                .operation_status(fixture.plan.operation_id)
                .unwrap()
                .status,
            crate::domain::operation::OperationStatus::RecoveryRequired
        ));
        fixture
            .database
            .connection
            .lock()
            .unwrap()
            .execute_batch("DROP TRIGGER fail_project_completion")
            .unwrap();
        assert_eq!(fixture.rollback().unwrap().status, "rolled_back");
    }
}

#[test]
fn config_multi_tool_pending_generic_completion_cannot_report_project_native_success() {
    let fixture = Fixture::new();
    fixture.register();
    let error = fixture
        .database
        .complete_config_pending(
            fixture.plan.operation_id,
            &fixture.plan.request_hash,
            "committed",
            Some(1),
        )
        .unwrap_err();
    assert!(matches!(error.code, ErrorCode::UnsupportedVersion));
    let count: u64 = fixture
        .database
        .connection
        .lock()
        .unwrap()
        .query_row("SELECT COUNT(*) FROM config_operation_results", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(count, 0);
    assert_eq!(fixture.operation_count(), 1);
}

#[test]
fn config_multi_tool_pending_v9_migration_preserves_pending_files_indexes_foreign_keys_and_prior_backup()
 {
    let root = TestRoot::new();
    let operation_id = Uuid::new_v4();
    let connection = Connection::open(&root.paths.database_path).unwrap();
    for sql in [
        include_str!("../../../migrations/0001_initial.sql"),
        include_str!("../../../migrations/0002_add_circuit_probe_generation.sql"),
    ] {
        connection.execute_batch(sql).unwrap();
    }
    // 后续迁移沿用生产原文件，不重写旧迁移。
    connection
        .execute_batch(include_str!(
            "../../../migrations/0003_add_request_outcome_and_attempt_phase.sql"
        ))
        .unwrap();
    connection
        .execute_batch(include_str!(
            "../../../migrations/0004_add_deep_link_nonces.sql"
        ))
        .unwrap();
    let fts: bool = connection
        .query_row(
            "SELECT sqlite_compileoption_used('ENABLE_FTS5')",
            [],
            |row| row.get(0),
        )
        .unwrap();
    if fts {
        connection
            .execute_batch(include_str!(
                "../../../migrations/0005_add_session_message_fts.sql"
            ))
            .unwrap();
    }
    connection
        .execute_batch(include_str!(
            "../../../migrations/0006_add_usage_latency_rollups.sql"
        ))
        .unwrap();
    connection
        .execute_batch(include_str!(
            "../../../migrations/0007_add_usage_cache_unknown_rollups.sql"
        ))
        .unwrap();
    connection
        .execute_batch(include_str!(
            "../../../migrations/0008_add_session_directory_identity.sql"
        ))
        .unwrap();
    connection
        .execute_batch(include_str!(
            "../../../migrations/0009_add_tool_credential_pending.sql"
        ))
        .unwrap();
    connection
        .execute_batch("PRAGMA foreign_keys=ON;PRAGMA user_version=9")
        .unwrap();
    connection.execute("INSERT INTO operations(operation_id,operation_kind,owner_kind,phase,status,cursor_json,created_at,updated_at) VALUES(?1,'config_publish','tool','publishing','running',?2,1,1)",params![operation_id.to_string(),serde_json::json!({"requestHash":"a".repeat(64)}).to_string()]).unwrap();
    connection.execute("INSERT INTO pending_operations(operation_id,tool_id,operation_type,request_hash,expected_revision,phase,created_at,updated_at) VALUES(?1,'codex','tool_config_publish',?2,7,'publishing',1,1)",params![operation_id.to_string(),"a".repeat(64)]).unwrap();
    let path = root.root.join("migrated.toml");
    fs::write(&path, ORIGINAL).unwrap();
    connection.execute("INSERT INTO pending_operation_files(operation_id,file_path,before_hash,after_hash,temp_path,rollback_temp_path,phase) VALUES(?1,?2,?3,?4,'preserved-temp','preserved-rollback','staged')",params![operation_id.to_string(),path.to_str().unwrap(),sha256_bytes(ORIGINAL),sha256_bytes(PROJECTED)]).unwrap();
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    let mut restore = ToolRestorePointPlan::new(
        operation_id,
        ToolId::Codex,
        "codex.config".into(),
        ToolRestorePointKind::OperationRollback,
    );
    let key = SecretValue::new(vec![17; 32]);
    store.set(&restore.keychain_ref, &key).unwrap();
    let envelope = crate::platform::backup::encrypt_with_keychain(
        &key,
        &restore.keychain_ref,
        ORIGINAL,
        &crate::platform::filesystem::normalized_existing_file_path(&path).unwrap(),
        &sha256_bytes(ORIGINAL),
        true,
    )
    .unwrap();
    restore.envelope_hash = Some(sha256_bytes(&envelope));
    restore.file_size = Some(envelope.len() as u64);
    let envelope_path = root.paths.encrypted_backup_path(restore.backup_id);
    let publish = FilePublishPlan::new(
        &envelope_path,
        None,
        restore.envelope_hash.as_deref().unwrap(),
        Uuid::new_v4(),
    )
    .unwrap();
    publish.prepare(&envelope).unwrap();
    publish.publish().unwrap();
    connection.execute("INSERT INTO backup_records(id,backup_type,operation_id,tool_id,source_path_id,backup_path,content_hash,file_size,storage_format,envelope_version,key_wrap_mode,keychain_ref_json,verified_at,created_at) VALUES(?1,'operation_rollback',?2,'codex','codex.config',?3,?4,?5,'encrypted',1,'keychain',?6,1,1)",params![restore.backup_id.to_string(),operation_id.to_string(),restore.relative_path(),restore.envelope_hash,restore.file_size,serde_json::to_string(&restore.keychain_ref).unwrap()]).unwrap();
    connection.execute("UPDATE pending_operation_files SET rollback_backup_id=?2,backup_plan_json=?3 WHERE operation_id=?1",params![operation_id.to_string(),restore.backup_id.to_string(),serde_json::to_string(&vec![restore.clone()]).unwrap()]).unwrap();
    connection
        .execute_batch("CREATE TABLE pending_operations_v10 (collision INTEGER)")
        .unwrap();
    drop(connection);
    assert!(matches!(
        Database::open(&root.paths).err().unwrap().code,
        ErrorCode::MigrationFailed
    ));
    let unchanged = Connection::open(&root.paths.database_path).unwrap();
    let version: u32 = unchanged
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    assert_eq!(version, 9);
    let count: u64 = unchanged
        .query_row(
            "SELECT COUNT(*) FROM pending_operation_files WHERE operation_id=?1",
            [operation_id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(count, 1);
    unchanged
        .execute_batch("DROP TABLE pending_operations_v10")
        .unwrap();
    drop(unchanged);
    let database = Database::open(&root.paths).unwrap();
    let rollback = database.config_rollback_plan(operation_id).unwrap();
    assert_eq!(rollback.file_list[0].tool_id, ToolId::Codex);
    assert_eq!(rollback.file_list[0].rollback_plan.as_ref(), Some(&restore));
    assert_eq!(
        rollback.file_list[0].before_hash.as_deref(),
        Some(sha256_bytes(ORIGINAL).as_str())
    );
    let connection = database.connection.lock().unwrap();
    let row:(String,String)=connection.query_row("SELECT temp_path,rollback_temp_path FROM pending_operation_files WHERE operation_id=?1",[operation_id.to_string()],|row|Ok((row.get(0)?,row.get(1)?))).unwrap();
    assert_eq!(row, ("preserved-temp".into(), "preserved-rollback".into()));
    let index_count:u64=connection.query_row("SELECT COUNT(*) FROM sqlite_master WHERE type='index' AND name IN ('idx_pending_operations_tool_id_phase_updated_at','idx_pending_operation_files_file_path_phase','idx_pending_operation_files_tool_id_operation_id','idx_config_operation_results_cleanup_status')",[],|row|row.get(0)).unwrap();
    assert_eq!(index_count, 4);
    let errors: u64 = connection
        .query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(errors, 0);
    drop(connection);
    let candidates = crate::platform::database_recovery::list_candidates(&root.paths).unwrap();
    assert!(
        candidates
            .iter()
            .any(|candidate| candidate.status == "valid"),
        "{:?}",
        candidates
    );
    for candidate in candidates
        .iter()
        .filter(|candidate| candidate.status == "valid")
    {
        let old = Connection::open(root.paths.config_dir.join(&candidate.relative_path)).unwrap();
        let version: u32 = old
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, 9);
        let count: u64 = old
            .query_row(
                "SELECT COUNT(*) FROM pending_operation_files WHERE operation_id=?1",
                [operation_id.to_string()],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 1);
    }
    fs::write(&path, PROJECTED).unwrap();
    let recovered = ToolService::rollback_pending(
        &database,
        &root.paths,
        &store,
        &ConfigRecoveryRequest {
            operation_id,
            confirm: true,
        },
    )
    .unwrap();
    assert_eq!(recovered.status, "rolled_back");
    assert_eq!(fs::read(path).unwrap(), ORIGINAL);
}
