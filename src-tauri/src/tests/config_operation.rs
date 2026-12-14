use super::{MemoryCredentialStore, TestRoot};
use crate::{
    application::{backup_service::BackupService, tool_service::ToolService},
    domain::{CommandError, ErrorCode},
    domain::{
        ConfigRecoveryRequest, ToolId,
        backup::{ToolRestorePointKind, ToolRestorePointPlan},
    },
    repository::{
        Database,
        config_operation_repository::{ConfigPendingFile, ConfigPendingPlan},
    },
};
use std::fs;
use std::{collections::HashMap, sync::Mutex};
use uuid::Uuid;

mod multi_tool;
mod publication;

fn plan(root: &TestRoot, operation_id: Uuid) -> ConfigPendingPlan {
    let path = root.root.join("tool-config.json");
    fs::write(&path, br#"{"provider":"old"}"#).unwrap();
    ConfigPendingPlan {
        operation_id,
        owner: crate::repository::config_operation_repository::ConfigPendingOwner::Tool(
            crate::domain::ToolId::Codex,
        ),
        operation_type: "set_provider".into(),
        request_hash: "a".repeat(64),
        target_provider_id: Some(Uuid::new_v4()),
        target_state_json: r#"{"providerId":"fixture"}"#.into(),
        expected_revision: 3,
        source_versions_json: r#"{"codex.config":"old"}"#.into(),
        file_list: vec![ConfigPendingFile {
            tool_id: crate::domain::ToolId::Codex,
            file_path: path.to_string_lossy().into_owned(),
            before_hash: Some(crate::platform::filesystem::sha256_bytes(
                br#"{"provider":"old"}"#,
            )),
            after_hash: "b".repeat(64),
            temp_path: Some(path.with_extension("tmp").to_string_lossy().into_owned()),
            rollback_temp_path: None,
        }],
    }
}

#[test]
fn config_pending_is_idempotent_and_rejects_reused_operation_id() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let operation_id = Uuid::new_v4();
    let pending = plan(&root, operation_id);
    database.create_config_pending(&pending).unwrap();
    database.create_config_pending(&pending).unwrap();
    let conflict = ConfigPendingPlan {
        request_hash: "c".repeat(64),
        ..pending.clone()
    };
    assert!(matches!(
        database.create_config_pending(&conflict).unwrap_err().code,
        ErrorCode::OperationIdConflict
    ));
    let status = database.operation_status(operation_id).unwrap();
    assert!(matches!(
        status.status,
        crate::domain::operation::OperationStatus::Accepted
    ));
    assert_eq!(status.files.len(), 1);
}

#[test]
fn config_pending_tracks_file_phases_and_requires_recovery_before_completion() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let operation_id = Uuid::new_v4();
    let pending = plan(&root, operation_id);
    let file_path = pending.file_list[0].file_path.clone();
    database.create_config_pending(&pending).unwrap();
    database
        .set_config_pending_phase(operation_id, "prepared")
        .unwrap();
    database
        .set_config_file_phase(operation_id, &file_path, "staged")
        .unwrap();
    database
        .set_config_pending_phase(operation_id, "publishing")
        .unwrap();
    database
        .mark_config_pending_recovery(
            operation_id,
            &CommandError::new(ErrorCode::ExternalModified, "fixture"),
        )
        .unwrap();
    let status = database.operation_status(operation_id).unwrap();
    assert!(matches!(
        status.status,
        crate::domain::operation::OperationStatus::RecoveryRequired
    ));
    assert!(matches!(
        status.files[0].state,
        crate::domain::OperationFileState::RecoveryRequired
    ));
    assert!(
        database
            .set_config_pending_phase(operation_id, "publishing")
            .is_err()
    );
}

#[test]
fn config_pending_completion_persists_result_and_removes_recovery_rows() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let operation_id = Uuid::new_v4();
    let pending = plan(&root, operation_id);
    database.create_config_pending(&pending).unwrap();
    database
        .complete_config_pending(operation_id, &pending.request_hash, "committed", Some(4))
        .unwrap();
    assert_eq!(
        database
            .completed_config_operation_result(operation_id, &pending.request_hash)
            .unwrap()
            .as_deref(),
        Some("committed")
    );
    assert!(matches!(
        database
            .completed_config_operation_result(
                operation_id,
                &crate::platform::filesystem::sha256_bytes(b"other")
            )
            .unwrap_err()
            .code,
        ErrorCode::OperationIdConflict
    ));
    database
        .complete_config_pending(operation_id, &pending.request_hash, "committed", Some(4))
        .unwrap();
    database.create_config_pending(&pending).unwrap();
    assert!(matches!(
        database
            .complete_config_pending(operation_id, &pending.request_hash, "rolled_back", Some(4))
            .unwrap_err()
            .code,
        ErrorCode::OperationIdConflict
    ));
    let status = database.operation_status(operation_id).unwrap();
    assert!(matches!(
        status.status,
        crate::domain::operation::OperationStatus::Committed
    ));
    assert_eq!(status.revision, Some(4));
    let connection = database.connection.lock().unwrap();
    let pending_count: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM pending_operations WHERE operation_id=?1",
            [operation_id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(pending_count, 0);
}

#[test]
fn config_pending_completion_rejects_revision_outside_sqlite_range_before_mutation() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let operation_id = Uuid::new_v4();
    let pending = plan(&root, operation_id);
    database.create_config_pending(&pending).unwrap();
    assert!(matches!(
        database
            .complete_config_pending(
                operation_id,
                &pending.request_hash,
                "committed",
                Some(i64::MAX as u64 + 1),
            )
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    ));
    assert!(matches!(
        database.operation_status(operation_id).unwrap().status,
        crate::domain::operation::OperationStatus::Accepted
    ));
    let pending_count: i64 = database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM pending_operations WHERE operation_id=?1",
            [operation_id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(pending_count, 1);
}

#[test]
fn interrupted_config_pending_is_marked_for_recovery_on_next_start() {
    let root = TestRoot::new();
    let operation_id = Uuid::new_v4();
    {
        let database = Database::open(&root.paths).unwrap();
        let pending = plan(&root, operation_id);
        database.create_config_pending(&pending).unwrap();
        database
            .set_config_pending_phase(operation_id, "publishing")
            .unwrap();
    }

    let database = Database::open(&root.paths).unwrap();
    let status = database.operation_status(operation_id).unwrap();
    assert!(matches!(
        status.status,
        crate::domain::operation::OperationStatus::RecoveryRequired
    ));
    assert!(matches!(
        status.recovery_state,
        crate::domain::operation::RecoveryState::Required
    ));
    assert!(matches!(
        status.files[0].state,
        crate::domain::OperationFileState::RecoveryRequired
    ));
}

#[test]
fn config_pending_rollback_restores_encrypted_original_file() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let operation_id = Uuid::new_v4();
    let path = root.root.join("tool-config.json");
    let original = br#"{"provider":"old"}"#;
    let changed = br#"{"provider":"new"}"#;
    fs::write(&path, original).unwrap();
    let mut pending = plan(&root, operation_id);
    pending.file_list[0].file_path = path.to_string_lossy().into_owned();
    pending.file_list[0].before_hash = Some(crate::platform::filesystem::sha256_bytes(original));
    pending.file_list[0].after_hash = crate::platform::filesystem::sha256_bytes(changed);
    database.create_config_pending(&pending).unwrap();
    let restore_plan = ToolRestorePointPlan::new(
        operation_id,
        ToolId::Codex,
        "codex.config".into(),
        ToolRestorePointKind::OperationRollback,
    );
    database
        .plan_tool_restore_point(&restore_plan, path.to_str().unwrap())
        .unwrap();
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    BackupService::capture_tool_file(&database, &root.paths, &store, &restore_plan, &path).unwrap();
    fs::write(&path, changed).unwrap();
    database
        .set_config_pending_phase(operation_id, "publishing")
        .unwrap();
    database
        .mark_config_pending_recovery(
            operation_id,
            &CommandError::new(ErrorCode::ExternalModified, "fixture"),
        )
        .unwrap();

    let result = ToolService::rollback_pending(
        &database,
        &root.paths,
        &store,
        &ConfigRecoveryRequest {
            operation_id,
            confirm: true,
        },
    )
    .unwrap();
    assert_eq!(result.status, "rolled_back");
    assert_eq!(fs::read(&path).unwrap(), original);
    assert!(matches!(
        database.operation_status(operation_id).unwrap().status,
        crate::domain::operation::OperationStatus::RolledBack
    ));
}

#[test]
fn config_pending_rollback_removes_file_created_by_failed_publish() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let operation_id = Uuid::new_v4();
    let path = root.root.join("new-tool-config.json");
    let changed = br#"{"provider":"new"}"#;
    fs::write(&path, changed).unwrap();
    let mut pending = plan(&root, operation_id);
    pending.file_list[0].file_path = path.to_string_lossy().into_owned();
    pending.file_list[0].before_hash = None;
    pending.file_list[0].after_hash = crate::platform::filesystem::sha256_bytes(changed);
    database.create_config_pending(&pending).unwrap();
    database
        .set_config_pending_phase(operation_id, "publishing")
        .unwrap();
    database
        .mark_config_pending_recovery(
            operation_id,
            &CommandError::new(ErrorCode::ExternalModified, "fixture"),
        )
        .unwrap();
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    ToolService::rollback_pending(
        &database,
        &root.paths,
        &store,
        &ConfigRecoveryRequest {
            operation_id,
            confirm: true,
        },
    )
    .unwrap();
    assert!(!path.exists());
    assert!(matches!(
        database.operation_status(operation_id).unwrap().status,
        crate::domain::operation::OperationStatus::RolledBack
    ));
}

#[test]
fn config_pending_rollback_acquires_all_targets_before_restoring_any_file() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let operation_id = Uuid::new_v4();
    let mut pending = plan(&root, operation_id);
    let first = root.root.join("a-new.json");
    let second = root.root.join("b-new.json");
    let content = b"published-content";
    fs::write(&first, content).unwrap();
    fs::write(&second, content).unwrap();
    pending.file_list = [&first, &second]
        .into_iter()
        .map(|path| ConfigPendingFile {
            tool_id: crate::domain::ToolId::Codex,
            file_path: path.to_str().unwrap().into(),
            before_hash: None,
            after_hash: crate::platform::filesystem::sha256_bytes(content),
            temp_path: None,
            rollback_temp_path: None,
        })
        .collect();
    database.create_config_pending(&pending).unwrap();
    database
        .set_config_pending_phase(operation_id, "publishing")
        .unwrap();
    database
        .mark_config_pending_recovery(
            operation_id,
            &CommandError::new(ErrorCode::ExternalModified, "测试中断"),
        )
        .unwrap();
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    let guard =
        crate::platform::lock::TargetLock::acquire_for_path(&root.paths.lock_dir, &second).unwrap();
    let request = ConfigRecoveryRequest {
        operation_id,
        confirm: true,
    };
    let phase_before =
        serde_json::to_value(database.operation_status(operation_id).unwrap().phase).unwrap();
    assert!(matches!(
        ToolService::rollback_pending(&database, &root.paths, &store, &request)
            .unwrap_err()
            .code,
        ErrorCode::LockBusy
    ));
    assert_eq!(fs::read(&first).unwrap(), content);
    assert_eq!(fs::read(&second).unwrap(), content);
    assert_eq!(
        serde_json::to_value(database.operation_status(operation_id).unwrap().phase).unwrap(),
        phase_before
    );
    // 已取得的首个锁也必须在第二个锁失败后释放。
    assert!(
        crate::platform::lock::TargetLock::acquire_for_path(&root.paths.lock_dir, &first).is_ok()
    );
    drop(guard);
    ToolService::rollback_pending(&database, &root.paths, &store, &request).unwrap();
    assert!(!first.exists());
    assert!(!second.exists());
    assert!(matches!(
        database.operation_status(operation_id).unwrap().status,
        crate::domain::operation::OperationStatus::RolledBack
    ));
    assert!(
        crate::platform::lock::TargetLock::acquire_for_path(&root.paths.lock_dir, &first).is_ok()
    );
}
