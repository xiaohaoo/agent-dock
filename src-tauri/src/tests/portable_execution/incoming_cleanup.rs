use super::*;
use crate::{
    application::incoming_cleanup_service::IncomingCleanupService as Cleanup,
    domain::{
        incoming_cleanup::*,
        operation::{CleanupStatus, OperationStatus},
    },
    platform::{filesystem, portable_resource_stage::IncomingCleanupGuard},
};

fn completed(
    root: &TestRoot,
) -> (
    Database,
    MemoryCredentialStore,
    PortablePreviewStore,
    PortableImportExecuteRequest,
    IncomingCleanupRequest,
    PortableSnapshot,
) {
    let (database, keys, local, target) = super::super::portable_resource_backup::fixture(root);
    let mut incoming = super::super::portable_metadata::changed_snapshot(&local);
    let skill = &mut incoming.skill_list[0];
    skill.file_list = target.snapshot.skill_list[0].file_list.clone();
    skill.file_list.push(PortableSkillFile {
        relative_path: "extra.txt".into(),
        size: 5,
        sha256: filesystem::sha256_bytes(b"extra"),
        is_executable: false,
    });
    skill.content_hash = skill_content_hash(skill.id, &skill.file_list);
    let content = PortableSnapshotContent {
        resource_map: BTreeMap::from([
            (
                skill.file_list[0].archive_path(skill.id),
                b"changed".to_vec(),
            ),
            (skill.file_list[1].archive_path(skill.id), b"extra".to_vec()),
        ]),
        snapshot: incoming,
    };
    let (previews, request, archive) = review(&database, root, &keys, &content);
    start(&database, root, &keys, &previews, &request, &archive).unwrap();
    let entry = Cleanup::list(&database, None, 50)
        .unwrap()
        .item_list
        .remove(0);
    assert!(entry.can_cleanup);
    let cleanup = IncomingCleanupRequest {
        operation_id: Uuid::new_v4(),
        import_operation_id: entry.import_operation_id,
        stage_id: entry.stage_id,
        expected_stage_sha256: entry.stage_sha256,
        confirm: true,
    };
    (database, keys, previews, request, cleanup, local)
}
fn stage_root(root: &TestRoot, request: &IncomingCleanupRequest) -> PathBuf {
    root.paths
        .sync_dir
        .join("incoming")
        .join(request.stage_id.to_string())
}
fn staged_path(
    root: &TestRoot,
    request: &IncomingCleanupRequest,
    plan: &crate::domain::portable_resource_stage::PortableResourceStagePlan,
    index: usize,
) -> PathBuf {
    stage_root(root, request).join(&cleanup_file_list(plan).unwrap()[index].storage_name)
}
fn backup_map(root: &TestRoot) -> BTreeMap<String, Vec<u8>> {
    fs::read_dir(&root.paths.encrypted_backup_dir)
        .unwrap()
        .filter_map(|entry| {
            let path = entry.unwrap().path();
            path.is_file().then(|| {
                (
                    path.file_name().unwrap().to_string_lossy().into_owned(),
                    fs::read(path).unwrap(),
                )
            })
        })
        .collect()
}

#[test]
fn incoming_cleanup_cancelled_preparation_cleans_complete_temporary_file_and_preserves_partial_file()
 {
    for partial in [false, true] {
        let root = TestRoot::new();
        let (database, keys, previews, request, archive, local) = fixture(&root);
        let database_path = root.paths.database_path.clone();
        let hook = Hook::new(move |boundary| {
            let expected = if partial {
                FilePublishBoundary::TemporaryCreated
            } else {
                FilePublishBoundary::TemporarySynced
            };
            if boundary != expected {
                return Ok(());
            }
            let connection = rusqlite::Connection::open(&database_path).unwrap();
            let is_staging: bool = connection.query_row("SELECT EXISTS(SELECT 1 FROM operations WHERE json_extract(cursor_json,'$.action')='portable_resource_stage')", [], |row|row.get(0)).unwrap();
            if is_staging {
                Err(CommandError::new(ErrorCode::Cancelled, "注入暂存准备取消"))
            } else {
                Ok(())
            }
        });
        let before = fs::read(skill_path(&root, &local)).unwrap();
        assert!(matches!(
            start(&database, &root, &keys, &previews, &request, &archive)
                .err()
                .unwrap()
                .code,
            ErrorCode::Cancelled
        ));
        drop(hook);
        let entry = Cleanup::list(&database, None, 50)
            .unwrap()
            .item_list
            .remove(0);
        assert!(entry.can_cleanup);
        let cleanup = IncomingCleanupRequest {
            operation_id: Uuid::new_v4(),
            import_operation_id: entry.import_operation_id,
            stage_id: entry.stage_id,
            expected_stage_sha256: entry.stage_sha256,
            confirm: true,
        };
        let saved = Cleanup::cleanup(&database, &root.paths, &cleanup);
        if partial {
            assert!(saved.is_err());
            assert_eq!(
                fs::read_dir(stage_root(&root, &cleanup)).unwrap().count(),
                1
            );
            assert_eq!(
                fs::read_dir(stage_root(&root, &cleanup))
                    .unwrap()
                    .next()
                    .unwrap()
                    .unwrap()
                    .metadata()
                    .unwrap()
                    .len(),
                0
            );
        } else {
            let saved = saved.unwrap();
            assert_eq!(saved.confirmed_removed_count, 1);
            assert_eq!(saved.confirmed_removed_bytes, 7);
            assert_eq!(saved.already_absent_count, 1);
            assert!(!stage_root(&root, &cleanup).exists());
        }
        assert_eq!(fs::read(skill_path(&root, &local)).unwrap(), before);
        assert!(
            database
                .import_execution_view(request.operation_id)
                .unwrap()
                .receipt
                .is_none()
        );
    }
}

#[test]
fn incoming_cleanup_removes_only_staged_copies_and_preserves_active_skills_recovery_points_keys_and_history()
 {
    let root = TestRoot::new();
    let (database, keys, previews, request, cleanup, local) = completed(&root);
    let plan = database
        .portable_resource_stage_plan(cleanup.stage_id)
        .unwrap();
    let before_metadata = metadata_hash(&database);
    let before_inventory = fingerprint(&database.export_credential_inventory().unwrap()).unwrap();
    let before_backups = backup_map(&root);
    assert!(!before_backups.is_empty());
    let parent = database
        .import_execution(request.operation_id)
        .unwrap()
        .unwrap();
    let backup = database
        .portable_resource_backup_plan(parent.backup_id)
        .unwrap();
    let before_receipt = fingerprint(
        &database
            .import_execution_view(request.operation_id)
            .unwrap()
            .receipt,
    )
    .unwrap();
    let saved = Cleanup::cleanup(&database, &root.paths, &cleanup).unwrap();
    assert!(matches!(saved.status.status, OperationStatus::Completed));
    assert_eq!(saved.confirmed_removed_count, 2);
    assert_eq!(saved.confirmed_removed_bytes, 12);
    assert_eq!(saved.already_absent_count, 0);
    assert!(!stage_root(&root, &cleanup).exists());
    assert_eq!(metadata_hash(&database), before_metadata);
    assert_eq!(
        fingerprint(&database.export_credential_inventory().unwrap()).unwrap(),
        before_inventory
    );
    assert_eq!(backup_map(&root), before_backups);
    for file in &backup.file_list {
        let restored = crate::platform::portable_resource_backup::read_for_resource_restore(
            &root.paths,
            &keys,
            file,
        )
        .unwrap();
        assert_eq!(
            filesystem::sha256_bytes(restored.bytes()),
            file.source.sha256
        );
    }
    assert_eq!(fs::read(skill_path(&root, &local)).unwrap(), b"changed");
    assert_eq!(
        fs::read(
            skill_path(&root, &local)
                .parent()
                .unwrap()
                .join("extra.txt")
        )
        .unwrap(),
        b"extra"
    );
    assert_eq!(
        fingerprint(
            &start(&database, &root, &keys, &previews, &request, &[])
                .unwrap()
                .receipt
        )
        .unwrap(),
        before_receipt
    );
    assert!(
        database
            .portable_resource_stage_plan(cleanup.stage_id)
            .is_err()
    );
    assert!(database.begin_portable_resource_stage(&plan).is_err());
    assert!(matches!(
        database
            .operation_status(cleanup.stage_id)
            .unwrap()
            .cleanup_status,
        CleanupStatus::Completed
    ));
    let entry = Cleanup::list(&database, None, 50)
        .unwrap()
        .item_list
        .remove(0);
    assert!(!entry.can_cleanup && entry.cleanup_status == "completed");
    // 历史重放不能再次删除后来出现的文件。
    fs::create_dir(stage_root(&root, &cleanup)).unwrap();
    fs::write(stage_root(&root, &cleanup).join("keep.txt"), b"later").unwrap();
    assert_eq!(
        Cleanup::cleanup(&database, &root.paths, &cleanup)
            .unwrap()
            .confirmed_removed_count,
        2
    );
    Cleanup::resume(&database, &root.paths, cleanup.operation_id, true).unwrap();
    assert_eq!(
        fs::read(stage_root(&root, &cleanup).join("keep.txt")).unwrap(),
        b"later"
    );
    let mut changed = cleanup.clone();
    changed.expected_stage_sha256 = "0".repeat(64);
    assert!(matches!(
        Cleanup::cleanup(&database, &root.paths, &changed)
            .err()
            .unwrap()
            .code,
        ErrorCode::OperationIdConflict
    ));
    let cursor = serde_json::to_string(
        &database
            .incoming_cleanup_cursor(cleanup.operation_id)
            .unwrap(),
    )
    .unwrap();
    assert!(!cursor.contains("fixture-original-secret"));
    assert!(!cursor.contains("extra.txt"));
    assert!(!cursor.contains(&root.paths.executable_dir.to_string_lossy().to_string()));
}

#[test]
fn incoming_cleanup_rejects_changed_hash_unknown_files_directories_and_hard_links_before_any_deletion()
 {
    for scenario in ["changed", "unknown", "directory", "hard_link"] {
        let root = TestRoot::new();
        let (database, _, _, _, cleanup, _) = completed(&root);
        let plan = database
            .portable_resource_stage_plan(cleanup.stage_id)
            .unwrap();
        let path = staged_path(&root, &cleanup, &plan, 1);
        match scenario {
            "changed" => fs::write(&path, b"altered").unwrap(),
            "unknown" => {
                fs::write(stage_root(&root, &cleanup).join("unknown.txt"), b"keep").unwrap()
            }
            "directory" => fs::create_dir(stage_root(&root, &cleanup).join("unknown-dir")).unwrap(),
            _ => fs::hard_link(&path, root.paths.sync_dir.join("external-link")).unwrap(),
        }
        assert!(
            Cleanup::cleanup(&database, &root.paths, &cleanup).is_err(),
            "{scenario}"
        );
        assert!(staged_path(&root, &cleanup, &plan, 0).exists());
        assert!(path.exists());
        let view = database
            .incoming_cleanup_view(cleanup.operation_id)
            .unwrap();
        assert!(matches!(view.status.status, OperationStatus::Failed));
        assert_eq!(view.confirmed_removed_count, 0);
        assert!(matches!(
            database
                .operation_status(cleanup.stage_id)
                .unwrap()
                .cleanup_status,
            CleanupStatus::None
        ));
    }
}

#[test]
fn incoming_cleanup_missing_files_are_not_counted_as_deleted_bytes() {
    let root = TestRoot::new();
    let (database, _, _, _, cleanup, _) = completed(&root);
    let plan = database
        .portable_resource_stage_plan(cleanup.stage_id)
        .unwrap();
    fs::remove_file(staged_path(&root, &cleanup, &plan, 0)).unwrap();
    let view = Cleanup::cleanup(&database, &root.paths, &cleanup).unwrap();
    assert_eq!(view.confirmed_removed_count, 1);
    assert_eq!(view.confirmed_removed_bytes, 5);
    assert_eq!(view.already_absent_count, 1);
}

#[test]
fn incoming_cleanup_requires_confirmed_identity_terminal_parent_and_terminal_publication() {
    for scenario in [
        "confirm",
        "hash",
        "parent_pending",
        "child_pending",
        "receipt",
        "occupied_id",
    ] {
        let root = TestRoot::new();
        let (database, _, _, request, mut cleanup, _) = completed(&root);
        let parent = database
            .import_execution(request.operation_id)
            .unwrap()
            .unwrap();
        match scenario {
            "confirm" => cleanup.confirm = false,
            "hash" => cleanup.expected_stage_sha256 = "0".repeat(64),
            "parent_pending" => {
                database.connection.lock().unwrap().execute("UPDATE operations SET status='recovery_required',recovery_state='required' WHERE operation_id=?1",[request.operation_id.to_string()]).unwrap();
            }
            "child_pending" => {
                database
                    .connection
                    .lock()
                    .unwrap()
                    .execute(
                        "UPDATE operations SET recovery_state='required' WHERE operation_id=?1",
                        [parent.publication_id.to_string()],
                    )
                    .unwrap();
            }
            "receipt" => {
                database.connection.lock().unwrap().execute("UPDATE operations SET cursor_json=json_set(cursor_json,'$.metadataReceipt',NULL) WHERE operation_id=?1",[parent.publication_id.to_string()]).unwrap();
            }
            _ => cleanup.operation_id = parent.backup_id,
        }
        assert!(
            Cleanup::cleanup(&database, &root.paths, &cleanup).is_err(),
            "{scenario}"
        );
        assert_eq!(
            fs::read_dir(stage_root(&root, &cleanup)).unwrap().count(),
            2
        );
        assert!(
            database
                .incoming_cleanup_cursor(cleanup.operation_id)
                .is_err()
        );
        assert!(matches!(
            database
                .operation_status(cleanup.stage_id)
                .unwrap()
                .cleanup_status,
            CleanupStatus::None
        ));
    }
}

#[test]
fn incoming_cleanup_serializes_with_stage_writes_and_cancel_before_intent_releases_reservation() {
    let root = TestRoot::new();
    let (database, _, _, _, cleanup, _) = completed(&root);
    let plan = database
        .portable_resource_stage_plan(cleanup.stage_id)
        .unwrap();
    let guard = IncomingCleanupGuard::acquire(&root.paths, cleanup.stage_id).unwrap();
    assert!(matches!(
        Cleanup::cleanup(&database, &root.paths, &cleanup)
            .err()
            .unwrap()
            .code,
        ErrorCode::LockBusy
    ));
    assert!(
        crate::platform::portable_resource_stage::ResourceStageWorkspace::open(&root.paths, &plan)
            .is_err()
    );
    database.incoming_cleanup_begin(&cleanup).unwrap();
    assert!(
        database
            .portable_resource_stage_plan(cleanup.stage_id)
            .is_err()
    );
    guard
        .verify(&plan, 0, || {
            database.incoming_cleanup_checkpoint(cleanup.operation_id)
        })
        .unwrap();
    database
        .request_operation_cancel(cleanup.operation_id)
        .unwrap();
    let error = database
        .incoming_cleanup_start_deletion(cleanup.operation_id)
        .err()
        .unwrap();
    assert!(matches!(error.code, ErrorCode::Cancelled));
    database
        .incoming_cleanup_failed(cleanup.operation_id, &error)
        .unwrap();
    assert!(matches!(
        database
            .incoming_cleanup_view(cleanup.operation_id)
            .unwrap()
            .status
            .status,
        OperationStatus::Cancelled
    ));
    assert!(
        database
            .portable_resource_stage_plan(cleanup.stage_id)
            .is_ok()
    );
    drop(guard);
    assert!(matches!(
        Cleanup::cleanup(&database, &root.paths, &cleanup)
            .unwrap()
            .status
            .status,
        OperationStatus::Cancelled
    ));
    assert_eq!(
        fs::read_dir(stage_root(&root, &cleanup)).unwrap().count(),
        2
    );
}

#[test]
fn incoming_cleanup_partial_deletion_reopens_and_resumes_original_intent_without_double_counting() {
    let root = TestRoot::new();
    let (database, _, _, _, cleanup, _) = completed(&root);
    let plan = database
        .portable_resource_stage_plan(cleanup.stage_id)
        .unwrap();
    let guard = IncomingCleanupGuard::acquire(&root.paths, cleanup.stage_id).unwrap();
    database.incoming_cleanup_begin(&cleanup).unwrap();
    guard
        .verify(&plan, 0, || {
            database.incoming_cleanup_checkpoint(cleanup.operation_id)
        })
        .unwrap();
    database
        .incoming_cleanup_start_deletion(cleanup.operation_id)
        .unwrap();
    assert!(
        database
            .request_operation_cancel(cleanup.operation_id)
            .is_err()
    );
    let outcome = guard.remove(&cleanup_file_list(&plan).unwrap()[0]).unwrap();
    database
        .incoming_cleanup_record_file(cleanup.operation_id, 0, outcome)
        .unwrap();
    assert!(!staged_path(&root, &cleanup, &plan, 0).exists());
    assert!(staged_path(&root, &cleanup, &plan, 1).exists());
    drop(guard);
    drop(database);
    let database = Database::open(&root.paths).unwrap();
    assert_eq!(database.recover_incoming_cleanups().unwrap(), 1);
    assert_eq!(database.recover_incoming_cleanups().unwrap(), 0);
    assert_eq!(database.incoming_cleanup_pending().unwrap().len(), 1);
    assert!(matches!(
        database
            .incoming_cleanup_view(cleanup.operation_id)
            .unwrap()
            .status
            .status,
        OperationStatus::RecoveryRequired
    ));
    assert!(Cleanup::resume(&database, &root.paths, cleanup.operation_id, false).is_err());
    let mut other = cleanup.clone();
    other.operation_id = Uuid::new_v4();
    assert!(matches!(
        Cleanup::cleanup(&database, &root.paths, &other)
            .err()
            .unwrap()
            .code,
        ErrorCode::OperationInProgress
    ));
    let saved = Cleanup::resume(&database, &root.paths, cleanup.operation_id, true).unwrap();
    assert!(matches!(saved.status.status, OperationStatus::Completed));
    assert_eq!(saved.confirmed_removed_count, 2);
    assert_eq!(saved.confirmed_removed_bytes, 12);
    assert_eq!(saved.already_absent_count, 0);
    assert!(!stage_root(&root, &cleanup).exists());
}

#[test]
fn incoming_cleanup_failed_file_checkpoint_or_final_receipt_preserves_recovery_and_reconciles_absence()
 {
    for boundary in ["file", "receipt"] {
        let root = TestRoot::new();
        let (database, _, _, _, cleanup, _) = completed(&root);
        let condition = if boundary == "file" {
            "NEW.progress_current>0"
        } else {
            "NEW.status='completed'"
        };
        database.connection.lock().unwrap().execute_batch(&format!("CREATE TEMP TRIGGER reject_incoming_checkpoint BEFORE UPDATE ON operations WHEN json_extract(NEW.cursor_json,'$.action')='incoming_cleanup' AND {condition} BEGIN SELECT RAISE(ABORT,'isolated checkpoint failure'); END;")).unwrap();
        assert!(
            Cleanup::cleanup(&database, &root.paths, &cleanup).is_err(),
            "{boundary}"
        );
        // 文件检查点触发器可能连错误登记也拒绝；启动分类必须仍可从持久删除意图恢复。
        assert!(matches!(
            database
                .operation_status(cleanup.stage_id)
                .unwrap()
                .cleanup_status,
            CleanupStatus::Pending
        ));
        drop(database);
        let database = Database::open(&root.paths).unwrap();
        database.recover_incoming_cleanups().unwrap();
        assert_eq!(database.incoming_cleanup_pending().unwrap().len(), 1);
        let saved = Cleanup::resume(&database, &root.paths, cleanup.operation_id, true).unwrap();
        assert!(matches!(saved.status.status, OperationStatus::Completed));
        if boundary == "file" {
            assert_eq!(saved.confirmed_removed_count, 1);
            assert_eq!(saved.confirmed_removed_bytes, 5);
            assert_eq!(saved.already_absent_count, 1);
        } else {
            assert_eq!(saved.confirmed_removed_count, 2);
            assert_eq!(saved.confirmed_removed_bytes, 12);
            assert_eq!(saved.already_absent_count, 0);
        }
        assert!(!stage_root(&root, &cleanup).exists());
        assert!(database.incoming_cleanup_pending().unwrap().is_empty());
    }
}

#[test]
fn incoming_cleanup_startup_without_deletion_intent_fails_safely_and_releases_stage() {
    for cancel in [false, true] {
        let root = TestRoot::new();
        let (database, _, _, _, cleanup, _) = completed(&root);
        database.incoming_cleanup_begin(&cleanup).unwrap();
        if cancel {
            database
                .request_operation_cancel(cleanup.operation_id)
                .unwrap();
        }
        drop(database);
        let database = Database::open(&root.paths).unwrap();
        assert_eq!(database.recover_incoming_cleanups().unwrap(), 1);
        let view = database
            .incoming_cleanup_view(cleanup.operation_id)
            .unwrap();
        assert!(if cancel {
            matches!(view.status.status, OperationStatus::Cancelled)
        } else {
            matches!(view.status.status, OperationStatus::Failed)
        });
        assert!(
            database
                .portable_resource_stage_plan(cleanup.stage_id)
                .is_ok()
        );
        assert_eq!(
            fs::read_dir(stage_root(&root, &cleanup)).unwrap().count(),
            2
        );
        Cleanup::resume(&database, &root.paths, cleanup.operation_id, true).unwrap();
        assert_eq!(
            fs::read_dir(stage_root(&root, &cleanup)).unwrap().count(),
            2
        );
    }
}

#[test]
fn incoming_cleanup_reappeared_finalized_file_stops_recovery_and_keeps_remaining_files() {
    let root = TestRoot::new();
    let (database, _, _, _, cleanup, _) = completed(&root);
    let plan = database
        .portable_resource_stage_plan(cleanup.stage_id)
        .unwrap();
    let path = staged_path(&root, &cleanup, &plan, 0);
    let original = fs::read(&path).unwrap();
    let guard = IncomingCleanupGuard::acquire(&root.paths, cleanup.stage_id).unwrap();
    database.incoming_cleanup_begin(&cleanup).unwrap();
    database
        .incoming_cleanup_start_deletion(cleanup.operation_id)
        .unwrap();
    let outcome = guard.remove(&cleanup_file_list(&plan).unwrap()[0]).unwrap();
    database
        .incoming_cleanup_record_file(cleanup.operation_id, 0, outcome)
        .unwrap();
    drop(guard);
    database.recover_incoming_cleanups().unwrap();
    fs::write(&path, &original).unwrap();
    assert!(Cleanup::resume(&database, &root.paths, cleanup.operation_id, true).is_err());
    assert!(path.exists() && staged_path(&root, &cleanup, &plan, 1).exists());
    assert!(matches!(
        database
            .incoming_cleanup_view(cleanup.operation_id)
            .unwrap()
            .status
            .status,
        OperationStatus::RecoveryRequired
    ));
}

#[test]
fn incoming_cleanup_pagination_and_other_parent_references_are_checked_without_exposing_resource_text()
 {
    let root = TestRoot::new();
    let (database, _, _, request, cleanup, _) = completed(&root);
    let original = database
        .import_execution(request.operation_id)
        .unwrap()
        .unwrap();
    // 多个有效历史父记录引用同一 stage，覆盖相同时间戳下的父 ID 分页及引用保护。
    let mut other_id = Uuid::nil();
    for _ in 0..3 {
        let mut other = original.clone();
        other.request.operation_id = Uuid::new_v4();
        other.identity_sha256 = other.identity().unwrap();
        other_id = other.request.operation_id;
        database.connection.lock().unwrap().execute("INSERT INTO operations(operation_id,operation_kind,owner_kind,status,phase,recovery_state,cursor_json,created_at,updated_at) VALUES(?1,'sync','app','committed','completed','completed',?2,123,123)",rusqlite::params![other_id.to_string(),serde_json::to_string(&other).unwrap()]).unwrap();
    }
    let first = Cleanup::list(&database, None, 2).unwrap();
    let second = Cleanup::list(&database, first.next_cursor.clone(), 2).unwrap();
    assert_eq!(first.item_list.len(), 2);
    assert_eq!(second.item_list.len(), 2);
    assert!(second.next_cursor.is_none());
    let id_set = first
        .item_list
        .iter()
        .chain(&second.item_list)
        .map(|entry| entry.import_operation_id)
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(id_set.len(), 4);
    let json = serde_json::to_string(&first).unwrap();
    assert!(!json.contains("extra.txt") && !json.contains("fixture-original-secret"));
    database.connection.lock().unwrap().execute("UPDATE operations SET status='recovery_required',recovery_state='required' WHERE operation_id=?1",[other_id.to_string()]).unwrap();
    assert!(
        !Cleanup::list(&database, None, 50)
            .unwrap()
            .item_list
            .iter()
            .any(|entry| entry.can_cleanup)
    );
    assert!(Cleanup::cleanup(&database, &root.paths, &cleanup).is_err());
    assert!(Cleanup::list(&database, None, 0).is_err());
    assert!(Cleanup::list(&database, None, 101).is_err());
    assert!(Cleanup::list(&database, Some("x".repeat(257)), 50).is_err());
    assert!(Cleanup::list(&database, Some("{}".into()), 50).is_err());
}
