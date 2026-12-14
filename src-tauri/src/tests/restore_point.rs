use super::{MemoryCredentialStore, TestRoot};
use crate::{
    application::backup_service::BackupService,
    domain::{CommandError, ErrorCode, ToolId, backup::*, credential::CredentialRef},
    platform::{
        backup::{self, decrypt_with_keychain, encrypt_with_keychain},
        credential::{CredentialStore, SecretValue},
        filesystem::{self, FILE_PUBLISH_HOOK, FilePublishBoundary, FilePublishPlan, sha256_bytes},
    },
    repository::Database,
};
use chacha20poly1305::{
    KeyInit, XChaCha20Poly1305, XNonce,
    aead::{Aead, Payload},
};
use rusqlite::params;
use std::{
    collections::HashMap,
    fs,
    path::PathBuf,
    sync::{
        Mutex,
        atomic::{AtomicU8, Ordering},
    },
};
use uuid::Uuid;

const SOURCE: &[u8] = b"api_key = 'fixture-credential-never-log'\nunknown = true\n";

fn store() -> MemoryCredentialStore {
    MemoryCredentialStore(Mutex::new(HashMap::new()))
}

fn register_pending(
    root: &TestRoot,
    database: &Database,
    source: Option<&[u8]>,
) -> (Uuid, PathBuf) {
    let directory = root.root.join("native-fixture");
    fs::create_dir_all(&directory).unwrap();
    let path = directory.join("config.toml");
    if let Some(source) = source {
        fs::write(&path, source).unwrap();
    }
    let operation_id = Uuid::new_v4();
    let before_hash = source.map(sha256_bytes);
    let publish = FilePublishPlan::new(
        &path,
        before_hash.as_deref(),
        &sha256_bytes(b"projected"),
        operation_id,
    )
    .unwrap();
    database.transaction(|transaction| {
        transaction.execute("INSERT INTO operations(operation_id,operation_kind,owner_kind,phase,status,created_at,updated_at) VALUES(?1,'config_publish','tool','preparing','accepted',1,1)", [operation_id.to_string()])?;
        transaction.execute("INSERT INTO pending_operations(operation_id,tool_id,operation_type,request_hash,expected_revision,phase,created_at,updated_at) VALUES(?1,'codex','set_provider',?2,0,'preparing',1,1)", params![operation_id.to_string(), sha256_bytes(b"non-sensitive fixture intent")])?;
        transaction.execute("INSERT INTO pending_operation_files(operation_id,file_path,tool_id,before_hash,after_hash,temp_path,phase) VALUES(?1,?2,'codex',?3,?4,?5,'planned')", params![operation_id.to_string(), path.to_str().unwrap(), before_hash, sha256_bytes(b"projected"), publish.temporary_path().to_str().unwrap()])?;
        Ok(())
    }).unwrap();
    (operation_id, path)
}

fn candidate(operation_id: Uuid, kind: ToolRestorePointKind) -> ToolRestorePointPlan {
    ToolRestorePointPlan::new(operation_id, ToolId::Codex, "codex.config".into(), kind)
}

#[test]
fn restore_point_skill_nested_identity_accepts_safe_paths_and_rejects_unsafe_or_foreign_ids() {
    let mut point = candidate(Uuid::new_v4(), ToolRestorePointKind::OperationRollback);
    let skill_id = Uuid::parse_str("00000000-0000-4000-8000-000000000001").unwrap();
    for relative_path in [
        "scripts/run.sh",
        "references/nested/file.txt",
        "scripts/a file.sh",
        "参考资料/嵌套/run.sh",
        "手册/示例/data.txt",
        "参考资料/嵌套/说明.md",
        "scripts/中文.sh",
        "参考资料/📚.txt",
    ] {
        point.path_id = format!("codex.skill.{skill_id}.{relative_path}");
        point.validate().unwrap();
    }
    for relative_path in [
        "../escape",
        "scripts/../escape",
        "scripts/./run.sh",
        "/absolute",
        "scripts//run.sh",
        "scripts/run.sh/",
        "scripts\\run.sh",
        "scripts/NUL.txt",
        "scripts/config:stream",
        "scripts/trailing.",
        "scripts/trailing ",
        "scripts/é.sh",
        "scripts/Σ.sh",
        "Ä/scripts/run.sh",
        "İ/run.sh",
        "scripts/\nrun.sh",
    ] {
        point.path_id = format!("codex.skill.{skill_id}.{relative_path}");
        assert!(matches!(
            point.validate().unwrap_err().code,
            ErrorCode::BackupUnavailable
        ));
    }
    for path_id in [
        format!("claude_code.skill.{skill_id}.scripts/run.sh"),
        "codex.config/scripts/run.sh".into(),
        "codex.skill.invalid.scripts/run.sh".into(),
        "codex.skill.00000000-0000-0000-0000-000000000000.scripts/run.sh".into(),
        format!("codex.skill.{skill_id}.scripts/{}", "x".repeat(241)),
    ] {
        point.path_id = path_id;
        assert!(matches!(
            point.validate().unwrap_err().code,
            ErrorCode::BackupUnavailable
        ));
    }
}

#[test]
fn restore_point_skill_identity_uses_relative_path_budget_and_keeps_other_ids_bounded() {
    let skill_id = Uuid::parse_str("abcdef01-0000-4000-8000-000000000001").unwrap();
    let maximum_path = format!(
        "{}/{}/{}",
        "a".repeat(180),
        "b".repeat(180),
        "c".repeat(150)
    );
    assert_eq!(maximum_path.len(), 512);
    for tool_id in [ToolId::ClaudeCode, ToolId::Codex, ToolId::GeminiCli] {
        let mut point = ToolRestorePointPlan::new(
            Uuid::new_v4(),
            tool_id.clone(),
            format!("{}.skill.{skill_id}.{maximum_path}", tool_id.as_str()),
            ToolRestorePointKind::OperationRollback,
        );
        point.validate().unwrap();
        assert_eq!(
            serde_json::from_str::<ToolRestorePointPlan>(&serde_json::to_string(&point).unwrap())
                .unwrap(),
            point
        );
        for relative_path in [
            maximum_path.clone() + "x",
            "x".repeat(241),
            vec!["x"; 33].join("/"),
        ] {
            point.path_id = format!("{}.skill.{skill_id}.{relative_path}", tool_id.as_str());
            assert!(matches!(
                point.validate().unwrap_err().code,
                ErrorCode::BackupUnavailable
            ));
        }
        for relative_path in ["x".repeat(240), vec!["x"; 32].join("/")] {
            point.path_id = format!("{}.skill.{skill_id}.{relative_path}", tool_id.as_str());
            point.validate().unwrap();
        }
        for suffix in [
            "invalid.file.txt".into(),
            format!("{}.file.txt", skill_id.to_string().to_uppercase()),
            "00000000-0000-0000-0000-000000000000.file.txt".into(),
            format!("{skill_id}.."),
            format!("{skill_id}.NUL"),
            format!("{skill_id}.file."),
        ] {
            point.path_id = format!("{}.skill.{suffix}", tool_id.as_str());
            assert!(matches!(
                point.validate().unwrap_err().code,
                ErrorCode::BackupUnavailable
            ));
        }
        let ordinary_prefix = format!("{}.config_", tool_id.as_str());
        point.path_id = ordinary_prefix.clone() + &"x".repeat(160 - ordinary_prefix.len());
        point.validate().unwrap();
        point.path_id.push('x');
        assert!(matches!(
            point.validate().unwrap_err().code,
            ErrorCode::BackupUnavailable
        ));
    }
}

fn load_plan(database: &Database, operation_id: Uuid) -> ToolRestorePointPlan {
    database
        .pending_tool_restore_points()
        .unwrap()
        .into_iter()
        .find(|(_, plan, _)| plan.operation_id == operation_id)
        .unwrap()
        .1
}

fn encrypted_count(database: &Database) -> i64 {
    database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM backup_records WHERE storage_format='encrypted'",
            [],
            |row| row.get(0),
        )
        .unwrap()
}

struct HookGuard;
impl HookGuard {
    fn fail(boundary: FilePublishBoundary) -> Self {
        FILE_PUBLISH_HOOK.with_borrow_mut(|slot| {
            *slot = Some(Box::new(move |actual| {
                if actual == boundary {
                    return Err(CommandError::internal("注入恢复点文件阶段中断"));
                }
                Ok(())
            }))
        });
        Self
    }
}
impl Drop for HookGuard {
    fn drop(&mut self) {
        FILE_PUBLISH_HOOK.with_borrow_mut(|slot| *slot = None);
    }
}

#[test]
fn encrypted_restore_points_cover_all_kinds_replay_and_store_only_cipher_fingerprints() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = store();
    let (operation_id, path) = register_pending(&root, &database, Some(SOURCE));
    let mut rollback_id = None;
    for kind in [
        ToolRestorePointKind::ToolFirstWrite,
        ToolRestorePointKind::ToolTakeover,
        ToolRestorePointKind::OperationRollback,
    ] {
        let request = candidate(operation_id, kind.clone());
        let view =
            BackupService::capture_tool_file(&database, &root.paths, &store, &request, &path)
                .unwrap();
        let replay = BackupService::capture_tool_file(
            &database,
            &root.paths,
            &store,
            &candidate(operation_id, kind.clone()),
            &path,
        )
        .unwrap();
        assert_eq!(view.backup_id, replay.backup_id);
        assert_eq!(view.verified_at, replay.verified_at);
        assert_eq!(view.storage_format, "encrypted");
        assert_eq!(view.key_wrap_mode, "keychain");
        assert_ne!(view.content_hash, sha256_bytes(SOURCE));
        let envelope = fs::read(root.paths.encrypted_backup_path(view.backup_id)).unwrap();
        assert_eq!(sha256_bytes(&envelope), view.content_hash);
        assert!(
            !envelope
                .windows(SOURCE.len())
                .any(|window| window == SOURCE)
        );
        let normalized_path = filesystem::normalized_existing_file_path(&path).unwrap();
        assert!(
            !envelope
                .windows(normalized_path.len())
                .any(|window| window == normalized_path.as_bytes())
        );
        let restored = decrypt_with_keychain(&store, &request.keychain_ref, &envelope).unwrap();
        assert_eq!(restored.content.bytes(), SOURCE);
        assert_eq!(restored.normalized_path, normalized_path);
        assert_eq!(restored.source_hash, sha256_bytes(SOURCE));
        if kind == ToolRestorePointKind::OperationRollback {
            rollback_id = Some(view.backup_id.to_string());
        }
    }
    let connection = database.connection.lock().unwrap();
    let actual_rollback_id: Option<String> = connection
        .query_row(
            "SELECT rollback_backup_id FROM pending_operation_files WHERE operation_id=?1",
            [operation_id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(actual_rollback_id, rollback_id);
    let index_text: String = connection.query_row("SELECT group_concat(source_path_id || backup_path || content_hash || keychain_ref_json) FROM backup_records WHERE storage_format='encrypted'", [], |row| row.get(0)).unwrap();
    assert!(!index_text.contains("fixture-credential-never-log"));
    assert!(!index_text.contains(&sha256_bytes(SOURCE)));
    assert!(!index_text.contains(path.to_str().unwrap()));
    drop(connection);
    assert_eq!(encrypted_count(&database), 3);
    assert_eq!(store.0.lock().unwrap().len(), 3);
    assert!(
        database
            .has_tool_first_write_restore_point(&ToolId::Codex, "codex.config")
            .unwrap()
    );
    assert!(
        !database
            .has_tool_first_write_restore_point(&ToolId::Codex, "other.config")
            .unwrap()
    );
    assert_eq!(fs::read(&path).unwrap(), SOURCE);
    assert!(matches!(
        database.operation_status(operation_id).unwrap().status,
        crate::domain::operation::OperationStatus::Accepted
    ));
}

#[test]
fn backup_listing_rejects_corrupt_identity_and_negative_size_instead_of_silent_defaults() {
    for (backup_id, operation_id, file_size) in [
        (
            "not-a-uuid".to_owned(),
            Some(Uuid::new_v4().to_string()),
            1_i64,
        ),
        (
            Uuid::new_v4().to_string(),
            Some("not-a-uuid".to_owned()),
            1_i64,
        ),
        (Uuid::new_v4().to_string(), None, -1_i64),
    ] {
        let root = TestRoot::new();
        let database = Database::open(&root.paths).unwrap();
        let connection = database.connection.lock().unwrap();
        if file_size < 0 {
            connection
                .execute_batch("PRAGMA ignore_check_constraints = ON")
                .unwrap();
        }
        connection
            .execute(
                "INSERT INTO backup_records(id,backup_type,operation_id,source_path_id,backup_path,content_hash,file_size,storage_format,key_wrap_mode,verified_at,created_at) VALUES(?1,'database',?2,'config.db',?3,?4,?5,'plain','none',1,1)",
                params![backup_id, operation_id, format!("backups/database/{backup_id}.db"), "a".repeat(64), file_size],
            )
            .unwrap();
        drop(connection);
        assert!(
            database
                .list_backups(&BackupListRequest {
                    backup_type: None,
                    cursor: None,
                    limit: 10,
                })
                .is_err()
        );
    }
}

#[test]
fn tool_restore_point_cleanup_removes_old_unreferenced_file_and_key() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = store();
    let (operation_id, path) = register_pending(&root, &database, Some(SOURCE));
    let request = candidate(operation_id, ToolRestorePointKind::OperationRollback);
    let view =
        BackupService::capture_tool_file(&database, &root.paths, &store, &request, &path).unwrap();
    database
        .complete_config_pending(
            operation_id,
            &sha256_bytes(b"non-sensitive fixture intent"),
            "not_published",
            None,
        )
        .unwrap();
    database
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE backup_records SET created_at=1 WHERE id=?1",
            [view.backup_id.to_string()],
        )
        .unwrap();

    let result = BackupService::cleanup_tool_restore_points(
        &database,
        &root.paths,
        &store,
        &BackupCleanupRequest {
            operation_id: Uuid::new_v4(),
            confirm: true,
        },
    )
    .unwrap();
    assert_eq!(result.removed_count, 1);
    assert_eq!(result.failed_count, 0);
    assert!(!root.paths.encrypted_backup_path(view.backup_id).exists());
    assert_eq!(encrypted_count(&database), 0);
    assert!(store.0.lock().unwrap().is_empty());
}

#[test]
fn original_first_write_and_takeover_restore_points_survive_cleanup_without_active_references() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = store();
    let (operation_id, path) = register_pending(&root, &database, Some(SOURCE));
    let mut saved_plan_list = Vec::new();
    for kind in [
        ToolRestorePointKind::ToolFirstWrite,
        ToolRestorePointKind::ToolTakeover,
    ] {
        let request = candidate(operation_id, kind);
        let view =
            BackupService::capture_tool_file(&database, &root.paths, &store, &request, &path)
                .unwrap();
        saved_plan_list.push((request, view));
    }
    database
        .complete_config_pending(
            operation_id,
            &sha256_bytes(b"non-sensitive fixture intent"),
            "not_published",
            None,
        )
        .unwrap();
    database
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE backup_records SET created_at=1 WHERE storage_format='encrypted'",
            [],
        )
        .unwrap();
    assert!(
        database
            .tool_backup_cleanup_candidates()
            .unwrap()
            .iter()
            .all(|entry| entry.protected)
    );
    let cleaned = BackupService::cleanup_tool_restore_points(
        &database,
        &root.paths,
        &store,
        &BackupCleanupRequest {
            operation_id: Uuid::new_v4(),
            confirm: true,
        },
    )
    .unwrap();
    assert_eq!(cleaned.protected_count, 2);
    assert_eq!(cleaned.removed_count, 0);
    assert_eq!(encrypted_count(&database), 2);
    assert_eq!(store.0.lock().unwrap().len(), 2);
    for (plan, view) in saved_plan_list {
        assert!(!database.delete_tool_backup_record(view.backup_id).unwrap());
        let envelope = fs::read(root.paths.encrypted_backup_path(view.backup_id)).unwrap();
        assert_eq!(
            decrypt_with_keychain(&store, &plan.keychain_ref, &envelope)
                .unwrap()
                .content
                .bytes(),
            SOURCE
        );
    }
}

#[test]
fn missing_original_and_missing_pending_do_not_create_files_keys_or_indexes() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = store();
    let (operation_id, path) = register_pending(&root, &database, None);
    assert!(
        BackupService::capture_tool_file(
            &database,
            &root.paths,
            &store,
            &candidate(operation_id, ToolRestorePointKind::ToolFirstWrite),
            &path
        )
        .is_err()
    );
    assert!(
        BackupService::capture_tool_file(
            &database,
            &root.paths,
            &store,
            &candidate(Uuid::new_v4(), ToolRestorePointKind::ToolFirstWrite),
            &path
        )
        .is_err()
    );
    assert_eq!(encrypted_count(&database), 0);
    assert!(database.pending_tool_restore_points().unwrap().is_empty());
    assert_eq!(store.0.lock().unwrap().len(), 0);
    assert_eq!(
        fs::read_dir(&root.paths.encrypted_backup_dir)
            .unwrap()
            .count(),
        0
    );
    assert!(!path.exists());
}

#[test]
fn changed_original_fails_before_key_creation_and_can_retry_only_when_source_matches() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = store();
    let (operation_id, path) = register_pending(&root, &database, Some(SOURCE));
    fs::write(&path, b"external change").unwrap();
    let error = BackupService::capture_tool_file(
        &database,
        &root.paths,
        &store,
        &candidate(operation_id, ToolRestorePointKind::ToolFirstWrite),
        &path,
    )
    .unwrap_err();
    assert!(matches!(error.code, ErrorCode::ExternalModified));
    assert!(store.0.lock().unwrap().is_empty());
    assert_eq!(encrypted_count(&database), 0);
    assert!(load_plan(&database, operation_id).envelope_hash.is_none());
    assert_eq!(
        BackupService::recover_tool_restore_points(&database, &root.paths, &store).unwrap(),
        1
    );
    fs::write(&path, SOURCE).unwrap();
    assert_eq!(
        BackupService::recover_tool_restore_points(&database, &root.paths, &store).unwrap(),
        0
    );
    assert_eq!(encrypted_count(&database), 1);
    assert_eq!(fs::read(&path).unwrap(), SOURCE);
    assert!(matches!(
        database.operation_status(operation_id).unwrap().status,
        crate::domain::operation::OperationStatus::RecoveryRequired
    ));
}

#[test]
fn verified_stage_and_unindexed_published_cipher_recover_after_database_reopen() {
    for boundary in [
        FilePublishBoundary::TemporarySynced,
        FilePublishBoundary::Published,
    ] {
        let root = TestRoot::new();
        let database = Database::open(&root.paths).unwrap();
        let store = store();
        let (operation_id, path) = register_pending(&root, &database, Some(SOURCE));
        let request = candidate(operation_id, ToolRestorePointKind::OperationRollback);
        let guard = HookGuard::fail(boundary);
        assert!(
            BackupService::capture_tool_file(&database, &root.paths, &store, &request, &path)
                .is_err()
        );
        drop(guard);
        let plan = load_plan(&database, operation_id);
        assert!(plan.envelope_hash.is_some());
        assert_eq!(encrypted_count(&database), 0);
        assert_eq!(fs::read(&path).unwrap(), SOURCE);
        assert_eq!(store.0.lock().unwrap().len(), 1);
        drop(database);
        let reopened = Database::open(&root.paths).unwrap();
        assert_eq!(
            BackupService::recover_tool_restore_points(&reopened, &root.paths, &store).unwrap(),
            0
        );
        assert_eq!(encrypted_count(&reopened), 1);
        assert_eq!(load_plan(&reopened, operation_id), plan);
        assert_eq!(store.0.lock().unwrap().len(), 1);
        assert_eq!(fs::read(&path).unwrap(), SOURCE);
        let envelope = fs::read(root.paths.encrypted_backup_path(plan.backup_id)).unwrap();
        assert_eq!(
            decrypt_with_keychain(&store, &plan.keychain_ref, &envelope)
                .unwrap()
                .content
                .bytes(),
            SOURCE
        );
    }
}

#[test]
fn partial_cipher_stage_is_retained_and_never_promoted_to_usable_backup() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = store();
    let (operation_id, path) = register_pending(&root, &database, Some(SOURCE));
    let request = candidate(operation_id, ToolRestorePointKind::ToolFirstWrite);
    let guard = HookGuard::fail(FilePublishBoundary::TemporaryCreated);
    assert!(
        BackupService::capture_tool_file(&database, &root.paths, &store, &request, &path).is_err()
    );
    drop(guard);
    let plan = load_plan(&database, operation_id);
    let backup_path = root.paths.encrypted_backup_path(plan.backup_id);
    let writer = FilePublishPlan::new(
        &backup_path,
        None,
        plan.envelope_hash.as_deref().unwrap(),
        operation_id,
    )
    .unwrap();
    assert_eq!(fs::read(writer.temporary_path()).unwrap(), b"");
    assert_eq!(
        BackupService::recover_tool_restore_points(&database, &root.paths, &store).unwrap(),
        1
    );
    assert!(!backup_path.exists());
    assert!(writer.temporary_path().exists());
    assert_eq!(encrypted_count(&database), 0);
    assert_eq!(store.0.lock().unwrap().len(), 1);
    assert_eq!(fs::read(&path).unwrap(), SOURCE);
}

#[test]
fn envelope_plan_is_committed_before_any_key_or_cipher_file_is_created() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = store();
    let (operation_id, path) = register_pending(&root, &database, Some(SOURCE));
    database.connection.lock().unwrap().execute_batch("CREATE TRIGGER fail_envelope_plan BEFORE UPDATE OF backup_plan_json ON pending_operation_files WHEN json_extract(NEW.backup_plan_json,'$[0].envelopeHash') IS NOT NULL BEGIN SELECT RAISE(FAIL,'fixture plan failure'); END;").unwrap();
    let request = candidate(operation_id, ToolRestorePointKind::ToolFirstWrite);
    assert!(
        BackupService::capture_tool_file(&database, &root.paths, &store, &request, &path).is_err()
    );
    assert!(load_plan(&database, operation_id).envelope_hash.is_none());
    assert!(store.0.lock().unwrap().is_empty());
    assert_eq!(
        fs::read_dir(&root.paths.encrypted_backup_dir)
            .unwrap()
            .count(),
        0
    );
    assert_eq!(fs::read(&path).unwrap(), SOURCE);
    database
        .connection
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER fail_envelope_plan")
        .unwrap();
    let boundary_list = std::sync::Arc::new(Mutex::new(Vec::new()));
    let boundary_observer = boundary_list.clone();
    FILE_PUBLISH_HOOK.with_borrow_mut(|slot| {
        *slot = Some(Box::new(move |boundary| {
            boundary_observer.lock().unwrap().push(boundary);
            Ok(())
        }));
    });
    let observer_guard = HookGuard;
    let unavailable_count =
        BackupService::recover_tool_restore_points(&database, &root.paths, &store).unwrap();
    drop(observer_guard);
    assert_eq!(
        unavailable_count,
        0,
        "恢复失败代码：{:?}，已达文件边界：{:?}",
        database.operation_status(operation_id).unwrap().error_code,
        boundary_list.lock().unwrap()
    );
    assert_eq!(encrypted_count(&database), 1);
}

#[test]
fn backup_index_and_rollback_reference_commit_atomically_and_can_be_retried() {
    for rollback_trigger in [false, true] {
        let root = TestRoot::new();
        let database = Database::open(&root.paths).unwrap();
        let store = store();
        let (operation_id, path) = register_pending(&root, &database, Some(SOURCE));
        database.connection.lock().unwrap().execute_batch(if rollback_trigger {
            "CREATE TRIGGER fail_restore_index BEFORE UPDATE OF rollback_backup_id ON pending_operation_files BEGIN SELECT RAISE(FAIL,'fixture index failure'); END;"
        } else {
            "CREATE TRIGGER fail_restore_index BEFORE INSERT ON backup_records WHEN NEW.storage_format='encrypted' BEGIN SELECT RAISE(FAIL,'fixture index failure'); END;"
        }).unwrap();
        let request = candidate(operation_id, ToolRestorePointKind::OperationRollback);
        assert!(
            BackupService::capture_tool_file(&database, &root.paths, &store, &request, &path)
                .is_err()
        );
        assert_eq!(encrypted_count(&database), 0);
        let rollback_id: Option<String> = database
            .connection
            .lock()
            .unwrap()
            .query_row(
                "SELECT rollback_backup_id FROM pending_operation_files WHERE operation_id=?1",
                [operation_id.to_string()],
                |row| row.get(0),
            )
            .unwrap();
        assert!(rollback_id.is_none());
        let plan = load_plan(&database, operation_id);
        let envelope = fs::read(root.paths.encrypted_backup_path(plan.backup_id)).unwrap();
        database
            .connection
            .lock()
            .unwrap()
            .execute_batch("DROP TRIGGER fail_restore_index")
            .unwrap();
        // 恢复依据来自加密原文，不把此时外部修改后的源文件误当作原始恢复点。
        fs::write(&path, b"external after backup").unwrap();
        drop(database);
        let reopened = Database::open(&root.paths).unwrap();
        assert_eq!(
            BackupService::recover_tool_restore_points(&reopened, &root.paths, &store).unwrap(),
            0
        );
        assert_eq!(encrypted_count(&reopened), 1);
        assert_eq!(
            fs::read(root.paths.encrypted_backup_path(plan.backup_id)).unwrap(),
            envelope
        );
        assert_eq!(fs::read(&path).unwrap(), b"external after backup");
        assert_eq!(store.0.lock().unwrap().len(), 1);
    }
}

#[derive(Default)]
struct FaultStore {
    value_map: Mutex<HashMap<String, Vec<u8>>>,
    mode: AtomicU8,
}
impl CredentialStore for FaultStore {
    fn get(&self, reference: &CredentialRef) -> Result<Option<SecretValue>, CommandError> {
        if self.mode.load(Ordering::SeqCst) == 1 {
            return Err(CommandError::new(ErrorCode::KeychainUnavailable, "fixture"));
        }
        Ok(self
            .value_map
            .lock()
            .unwrap()
            .get(&reference.account)
            .map(|value| {
                SecretValue::new(if self.mode.load(Ordering::SeqCst) == 3 {
                    vec![0xA5; 32]
                } else {
                    value.clone()
                })
            }))
    }
    fn set(&self, reference: &CredentialRef, value: &SecretValue) -> Result<(), CommandError> {
        if self.mode.load(Ordering::SeqCst) == 2 {
            return Err(CommandError::new(ErrorCode::KeychainUnavailable, "fixture"));
        }
        self.value_map
            .lock()
            .unwrap()
            .insert(reference.account.clone(), value.bytes().to_vec());
        Ok(())
    }
    fn delete(&self, reference: &CredentialRef) -> Result<(), CommandError> {
        self.value_map.lock().unwrap().remove(&reference.account);
        Ok(())
    }
}

#[test]
fn staged_cipher_requires_working_original_key_before_recovery_publishes_it() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = FaultStore::default();
    let (operation_id, path) = register_pending(&root, &database, Some(SOURCE));
    let request = candidate(operation_id, ToolRestorePointKind::ToolFirstWrite);
    let guard = HookGuard::fail(FilePublishBoundary::TemporarySynced);
    assert!(
        BackupService::capture_tool_file(&database, &root.paths, &store, &request, &path).is_err()
    );
    drop(guard);
    let plan = load_plan(&database, operation_id);
    let backup_path = root.paths.encrypted_backup_path(plan.backup_id);
    let writer = FilePublishPlan::new(
        &backup_path,
        None,
        plan.envelope_hash.as_deref().unwrap(),
        operation_id,
    )
    .unwrap();
    store.mode.store(3, Ordering::SeqCst);
    assert_eq!(
        BackupService::recover_tool_restore_points(&database, &root.paths, &store).unwrap(),
        1
    );
    assert!(!backup_path.exists());
    writer.verify_staged().unwrap();
    assert_eq!(encrypted_count(&database), 0);
    store.mode.store(0, Ordering::SeqCst);
    assert_eq!(
        BackupService::recover_tool_restore_points(&database, &root.paths, &store).unwrap(),
        0
    );
    assert_eq!(encrypted_count(&database), 1);
    assert_eq!(store.value_map.lock().unwrap().len(), 1);
    assert_eq!(load_plan(&database, operation_id), plan);
}

#[test]
fn unavailable_or_mismatched_keychain_never_becomes_successful_by_reencrypting_on_retry() {
    for mode in [1, 2, 3] {
        let root = TestRoot::new();
        let database = Database::open(&root.paths).unwrap();
        let store = FaultStore::default();
        store.mode.store(mode, Ordering::SeqCst);
        let (operation_id, path) = register_pending(&root, &database, Some(SOURCE));
        let request = candidate(operation_id, ToolRestorePointKind::OperationRollback);
        let error =
            BackupService::capture_tool_file(&database, &root.paths, &store, &request, &path)
                .unwrap_err();
        assert!(matches!(error.code, ErrorCode::BackupUnavailable));
        let plan = load_plan(&database, operation_id);
        assert_eq!(
            BackupService::recover_tool_restore_points(&database, &root.paths, &store).unwrap(),
            1
        );
        assert_eq!(load_plan(&database, operation_id), plan);
        assert_eq!(encrypted_count(&database), 0);
        assert_eq!(fs::read(&path).unwrap(), SOURCE);
        assert!(!root.paths.encrypted_backup_path(plan.backup_id).exists());
        assert_eq!(
            store.value_map.lock().unwrap().len(),
            if mode == 3 { 1 } else { 0 }
        );
    }
}

#[test]
fn missing_keys_tampered_cipher_and_missing_indexed_file_block_reuse_without_fallback() {
    for fault in ["key", "cipher", "file"] {
        let root = TestRoot::new();
        let database = Database::open(&root.paths).unwrap();
        let store = store();
        let (operation_id, path) = register_pending(&root, &database, Some(SOURCE));
        let request = candidate(operation_id, ToolRestorePointKind::ToolFirstWrite);
        BackupService::capture_tool_file(&database, &root.paths, &store, &request, &path).unwrap();
        let plan = load_plan(&database, operation_id);
        let backup_path = root.paths.encrypted_backup_path(plan.backup_id);
        match fault {
            "key" => store.delete(&plan.keychain_ref).unwrap(),
            "cipher" => {
                let mut bytes = fs::read(&backup_path).unwrap();
                *bytes.last_mut().unwrap() ^= 1;
                fs::write(&backup_path, &bytes).unwrap();
            }
            _ => fs::remove_file(&backup_path).unwrap(),
        }
        assert!(
            BackupService::capture_tool_file(&database, &root.paths, &store, &request, &path)
                .is_err()
        );
        assert_eq!(
            BackupService::recover_tool_restore_points(&database, &root.paths, &store).unwrap(),
            1
        );
        assert_eq!(load_plan(&database, operation_id), plan);
        assert_eq!(encrypted_count(&database), 1);
        assert_eq!(fs::read(&path).unwrap(), SOURCE);
    }
}

#[test]
fn concurrent_capture_keeps_one_identity_one_key_and_one_cipher_file() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = store();
    let (operation_id, path) = register_pending(&root, &database, Some(SOURCE));
    let barrier = std::sync::Barrier::new(2);
    let id_list = std::thread::scope(|scope| {
        let handle_list: Vec<_> = (0..2)
            .map(|_| {
                scope.spawn(|| {
                    let request = candidate(operation_id, ToolRestorePointKind::ToolFirstWrite);
                    barrier.wait();
                    BackupService::capture_tool_file(
                        &database,
                        &root.paths,
                        &store,
                        &request,
                        &path,
                    )
                    .unwrap()
                    .backup_id
                })
            })
            .collect();
        handle_list
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect::<Vec<_>>()
    });
    assert_eq!(id_list[0], id_list[1]);
    assert_eq!(encrypted_count(&database), 1);
    assert_eq!(store.0.lock().unwrap().len(), 1);
    assert_eq!(
        fs::read_dir(&root.paths.encrypted_backup_dir)
            .unwrap()
            .count(),
        1
    );
}

#[test]
fn keychain_envelope_authenticates_every_byte_has_fresh_randomness_and_binds_expected_reference() {
    let store = store();
    let reference = candidate(Uuid::new_v4(), ToolRestorePointKind::ToolFirstWrite).keychain_ref;
    let key = backup::generate_data_key().unwrap();
    store.set(&reference, &key).unwrap();
    let hash = sha256_bytes(SOURCE);
    let envelope = encrypt_with_keychain(
        &key,
        &reference,
        SOURCE,
        "/fixture/config.toml",
        &hash,
        true,
    )
    .unwrap();
    assert_eq!(&envelope[..8], b"ADBK\x01\x00\x01\x02");
    assert_eq!(&envelope[8..20], &[0; 12]);
    let second = encrypt_with_keychain(
        &key,
        &reference,
        SOURCE,
        "/fixture/config.toml",
        &hash,
        true,
    )
    .unwrap();
    assert_ne!(&envelope[20..60], &second[20..60]);
    for index in 0..envelope.len() {
        let mut tampered = envelope.clone();
        tampered[index] ^= 1;
        assert!(
            decrypt_with_keychain(&store, &reference, &tampered).is_err(),
            "必须认证信封字节 {index}"
        );
    }
    let other_reference =
        candidate(Uuid::new_v4(), ToolRestorePointKind::ToolFirstWrite).keychain_ref;
    assert!(decrypt_with_keychain(&store, &other_reference, &envelope).is_err());
    assert!(backup::decrypt_with_password("correct horse battery", &envelope).is_err());
    assert_eq!(
        decrypt_with_keychain(&store, &reference, &envelope)
            .unwrap()
            .content
            .bytes(),
        SOURCE
    );
}

// 用固定合同偏移和测试自己的密钥构造带有效标签的非法载荷，验证语义校验不只依赖 AEAD。
fn forge_payload(
    template: &[u8],
    key: &SecretValue,
    plain: &[u8],
    reference: &CredentialRef,
) -> Vec<u8> {
    let mut aad = template[..66 + reference.account.len()].to_vec();
    aad[62..66].copy_from_slice(&((plain.len() + 16) as u32).to_be_bytes());
    let cipher = XChaCha20Poly1305::new_from_slice(key.bytes()).unwrap();
    let ciphertext = cipher
        .encrypt(
            XNonce::from_slice(&aad[36..60]),
            Payload {
                msg: plain,
                aad: &aad,
            },
        )
        .unwrap();
    aad.extend_from_slice(&ciphertext);
    aad
}

#[test]
fn authenticated_but_invalid_payloads_and_noncanonical_cbor_are_rejected() {
    use ciborium::Value;
    let store = store();
    let reference = candidate(Uuid::new_v4(), ToolRestorePointKind::ToolFirstWrite).keychain_ref;
    let key = backup::generate_data_key().unwrap();
    store.set(&reference, &key).unwrap();
    let template = encrypt_with_keychain(
        &key,
        &reference,
        b"body",
        "/fixture/config.toml",
        &sha256_bytes(b"body"),
        true,
    )
    .unwrap();
    let valid_field_list = vec![
        (Value::Text("bytes".into()), Value::Bytes(b"body".to_vec())),
        (Value::Text("existed".into()), Value::Bool(true)),
        (
            Value::Text("format_version".into()),
            Value::Integer(1.into()),
        ),
        (
            Value::Text("normalized_path".into()),
            Value::Text("/fixture/config.toml".into()),
        ),
        (
            Value::Text("source_hash".into()),
            Value::Text(sha256_bytes(b"body")),
        ),
    ];
    for mutation in 0..10 {
        let mut field_list = valid_field_list.clone();
        match mutation {
            1 => field_list[4].1 = Value::Text(sha256_bytes(b"different")),
            2 => field_list[1].1 = Value::Bool(false),
            3 => field_list[2].1 = Value::Integer(2.into()),
            4 => field_list[3].1 = Value::Text("relative/config.toml".into()),
            5 => field_list.reverse(),
            6 => field_list.push(field_list[0].clone()),
            7 => field_list.push((Value::Text("extra".into()), Value::Bool(false))),
            8 => field_list[0].1 = Value::Array(vec![Value::Integer(1.into())]),
            _ => (),
        }
        let mut plain = Vec::new();
        ciborium::into_writer(&Value::Map(field_list), &mut plain).unwrap();
        if mutation == 9 {
            plain.push(0);
        }
        let forged = forge_payload(&template, &key, &plain, &reference);
        let decoded = decrypt_with_keychain(&store, &reference, &forged);
        if mutation == 0 {
            assert_eq!(decoded.unwrap().content.bytes(), b"body");
        } else {
            assert!(decoded.is_err(), "应拒绝带有效标签的非法载荷 {mutation}");
        }
    }
}

#[test]
fn envelope_bounds_absence_semantics_and_source_paths_are_validated_without_fallback() {
    let store = store();
    let reference = candidate(Uuid::new_v4(), ToolRestorePointKind::ToolFirstWrite).keychain_ref;
    let key = backup::generate_data_key().unwrap();
    store.set(&reference, &key).unwrap();
    let oversized_byte_array = vec![0; backup::MAX_SOURCE_SIZE + 1];
    assert!(
        encrypt_with_keychain(
            &key,
            &reference,
            &oversized_byte_array,
            "/fixture/config.toml",
            &sha256_bytes(b""),
            true
        )
        .is_err()
    );
    drop(oversized_byte_array);
    assert!(
        encrypt_with_keychain(
            &key,
            &reference,
            b"body",
            &format!("/{}", "x".repeat(32768)),
            &sha256_bytes(b"body"),
            true
        )
        .is_err()
    );
    for path in ["/fixture/config.toml", r"C:\fixture\config.toml"] {
        let envelope =
            encrypt_with_keychain(&key, &reference, b"", path, &sha256_bytes(b""), false).unwrap();
        assert!(
            !decrypt_with_keychain(&store, &reference, &envelope)
                .unwrap()
                .existed
        );
    }
    assert!(
        encrypt_with_keychain(
            &key,
            &reference,
            b"body",
            "/fixture/config.toml",
            &sha256_bytes(b"body"),
            false
        )
        .is_err()
    );
    assert!(
        encrypt_with_keychain(
            &key,
            &reference,
            b"body",
            "/fixture/../escape",
            &sha256_bytes(b"body"),
            true
        )
        .is_err()
    );
    assert!(
        encrypt_with_keychain(
            &key,
            &reference,
            b"body",
            "/fixture/config.toml",
            "wrong hash",
            true
        )
        .is_err()
    );
    let envelope = encrypt_with_keychain(
        &key,
        &reference,
        b"body",
        "/fixture/config.toml",
        &sha256_bytes(b"body"),
        true,
    )
    .unwrap();
    for length in [0, 4, 65, 66, envelope.len() - 1] {
        assert!(decrypt_with_keychain(&store, &reference, &envelope[..length]).is_err());
    }
    let mut trailing = envelope.clone();
    trailing.push(0);
    assert!(decrypt_with_keychain(&store, &reference, &trailing).is_err());
    let mut length_bomb = envelope.clone();
    length_bomb[62..66].copy_from_slice(&u32::MAX.to_be_bytes());
    assert!(decrypt_with_keychain(&store, &reference, &length_bomb).is_err());
    assert!(
        encrypt_with_keychain(
            &SecretValue::new(vec![0; 31]),
            &reference,
            b"body",
            "/fixture/config.toml",
            &sha256_bytes(b"body"),
            true
        )
        .is_err()
    );
}

#[cfg(windows)]
#[test]
#[ignore = "显式调用：只读写随机恢复点专属密钥链条目和隔离测试文件"]
fn windows_native_keychain_encrypted_file_and_database_reopen_restore_original_bytes() {
    const CHILD_ROOT: &str = "AGENT_DOCK_NATIVE_BACKUP_TEST_ROOT";
    const CHILD_OPERATION: &str = "AGENT_DOCK_NATIVE_BACKUP_TEST_OPERATION";
    const CHILD_BOUNDARY: &str = "AGENT_DOCK_NATIVE_BACKUP_TEST_BOUNDARY";
    let store = crate::platform::credential::SystemCredentialStore;
    if let Some(directory) = std::env::var_os(CHILD_ROOT) {
        let directory = PathBuf::from(directory);
        assert!(directory.starts_with(std::env::temp_dir()));
        assert!(
            directory
                .file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with("agent-dock-test-")
        );
        let paths = crate::platform::AppPaths::from_root(directory).unwrap();
        let database = Database::open(&paths).unwrap();
        let operation_id = Uuid::parse_str(&std::env::var(CHILD_OPERATION).unwrap()).unwrap();
        let boundary = if std::env::var(CHILD_BOUNDARY).unwrap() == "staged" {
            FilePublishBoundary::TemporarySynced
        } else {
            FilePublishBoundary::Published
        };
        let (source_path, plan, _) = database
            .pending_tool_restore_points()
            .unwrap()
            .into_iter()
            .find(|(_, plan, _)| plan.operation_id == operation_id)
            .unwrap();
        assert!(PathBuf::from(&source_path).starts_with(&paths.executable_dir));
        FILE_PUBLISH_HOOK.with_borrow_mut(|slot| {
            *slot = Some(Box::new(move |actual| {
                if actual == boundary {
                    std::process::exit(83);
                }
                Ok(())
            }))
        });
        BackupService::capture_tool_file(
            &database,
            &paths,
            &store,
            &plan,
            &PathBuf::from(source_path),
        )
        .unwrap();
        panic!("原生恢复点子进程必须在约定边界无析构退出");
    }

    struct NativeKeyCleanup(CredentialRef);
    impl Drop for NativeKeyCleanup {
        fn drop(&mut self) {
            let _ = crate::platform::credential::SystemCredentialStore.delete(&self.0);
        }
    }
    for boundary in ["staged", "published"] {
        let root = TestRoot::new();
        let database = Database::open(&root.paths).unwrap();
        let (operation_id, path) = register_pending(&root, &database, Some(SOURCE));
        let request = candidate(operation_id, ToolRestorePointKind::ToolFirstWrite);
        let _key_cleanup = NativeKeyCleanup(request.keychain_ref.clone());
        database
            .plan_tool_restore_point(&request, path.to_str().unwrap())
            .unwrap();
        drop(database);
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", "tests::restore_point::windows_native_keychain_encrypted_file_and_database_reopen_restore_original_bytes", "--nocapture"])
            .env(CHILD_ROOT, &root.root).env(CHILD_OPERATION, operation_id.to_string()).env(CHILD_BOUNDARY, boundary)
            .output().unwrap();
        assert_eq!(
            child.status.code(),
            Some(83),
            "{boundary}: {}",
            String::from_utf8_lossy(&child.stderr)
        );
        let reopened = Database::open(&root.paths).unwrap();
        assert_eq!(encrypted_count(&reopened), 0);
        assert!(store.get(&request.keychain_ref).unwrap().is_some());
        assert_eq!(
            BackupService::recover_tool_restore_points(&reopened, &root.paths, &store).unwrap(),
            0
        );
        assert_eq!(encrypted_count(&reopened), 1);
        let plan = load_plan(&reopened, operation_id);
        let envelope = fs::read(root.paths.encrypted_backup_path(plan.backup_id)).unwrap();
        let restored = decrypt_with_keychain(&store, &plan.keychain_ref, &envelope).unwrap();
        assert_eq!(restored.content.bytes(), SOURCE);
        assert_eq!(fs::read(&path).unwrap(), SOURCE);
        store
            .delete(&request.keychain_ref)
            .expect("清理专属恢复点密钥");
        assert!(store.get(&request.keychain_ref).unwrap().is_none());
        eprintln!("Windows 原生密钥链：{boundary} 无析构退出、父进程恢复及专属密钥清理通过");
    }
}
