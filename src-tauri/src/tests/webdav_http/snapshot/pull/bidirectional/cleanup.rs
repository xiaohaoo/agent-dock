use super::*;
use crate::{
    application::sync_archive_service::SyncArchiveService as Cleanup,
    domain::{operation::OperationStatus, remote_index::LocalArchiveState, sync_archive::*},
    platform::sync_archive::ArchiveCleanupGuard,
};

async fn frozen(
    root: &TestRoot,
    stop: bool,
) -> (SnapshotFixture, SyncExecutionRequest, ArchiveCleanupRequest) {
    let (fixture, previews, import, bytes) = prepared(root).await;
    let request = request(&fixture, root, &previews, import, &bytes);
    fixture.database.connection.lock().unwrap().execute_batch(
        "CREATE TRIGGER stop_unpublished_import BEFORE INSERT ON operations WHEN json_extract(NEW.cursor_json,'$.action')='portable_resource_backups' BEGIN SELECT RAISE(ABORT,'isolated local preparation interruption'); END;"
    ).unwrap();
    assert!(apply(&fixture, root, &previews, &request, &bytes).is_err());
    let before = fixture
        .database
        .sync_execution_view(request.operation_id)
        .unwrap();
    assert!(before.archive_frozen && before.remote.is_none() && before.local.receipt.is_none());
    if stop {
        let stopped = SyncService::abandon(
            &fixture.database,
            &root.paths,
            fixture.store.as_ref(),
            request.operation_id,
        )
        .unwrap();
        assert!(matches!(stopped.status.status, OperationStatus::Cancelled));
    }
    let entry = fixture
        .database
        .sync_archive_page(None, 50)
        .unwrap()
        .item_list
        .remove(0);
    assert_eq!(entry.sync_operation_id, Some(request.operation_id));
    assert!(entry.publication_stage.is_none());
    let cleanup = ArchiveCleanupRequest {
        operation_id: Uuid::new_v4(),
        publication_operation_id: entry.publication_operation_id,
        sync_operation_id: entry.sync_operation_id,
        expected_revision: entry.revision,
        archive_sha256: entry.archive_sha256,
        archive_size: entry.archive_size,
        confirm: true,
    };
    assert_eq!(entry.can_cleanup, stop);
    (fixture, request, cleanup)
}

fn archive_path(root: &TestRoot, request: &ArchiveCleanupRequest) -> PathBuf {
    root.paths
        .sync_archive_dir
        .join(format!("{}.adsn.zip", request.publication_operation_id))
}

#[test]
fn unpublished_archive_cleanup_removes_only_the_verified_final_file_without_inventing_publication_history()
 {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let (fixture, sync, cleanup) = frozen(&root, true).await;
        fixture.database.connection.lock().unwrap().execute(
            "UPDATE operations SET cursor_json=json_remove(cursor_json,'$.archiveRemoved') WHERE operation_id=?1",
            [sync.operation_id.to_string()],
        ).unwrap();
        let plan = fixture
            .database
            .sync_execution_plan(sync.operation_id)
            .unwrap()
            .publication_plan;
        let bytes = sync_archive::read(&root.paths, &plan).unwrap();
        let baseline = fingerprint(&fixture.database.collect_portable_metadata().unwrap()).unwrap();
        fs::write(root.paths.sync_archive_dir.join("unknown.tmp"), b"preserve").unwrap();
        let outcome = Cleanup::cleanup(&fixture.database, &root.paths, &cleanup).unwrap();
        assert!(matches!(outcome.status.status, OperationStatus::Completed));
        assert!(outcome.outcome == Some(ArchiveCleanupOutcome::Removed));
        assert!(!archive_path(&root, &cleanup).exists());
        assert_eq!(
            fs::read(root.paths.sync_archive_dir.join("unknown.tmp")).unwrap(),
            b"preserve"
        );
        assert_eq!(
            baseline,
            fingerprint(&fixture.database.collect_portable_metadata().unwrap()).unwrap()
        );
        let history = fixture
            .database
            .sync_execution_view(sync.operation_id)
            .unwrap();
        assert!(
            history.remote.is_none()
                && history.local.receipt.is_none()
                && history.archive_frozen
                && history.archive_removed
        );
        assert!(matches!(history.status.status, OperationStatus::Cancelled));
        let entry = fixture
            .database
            .sync_archive_page(None, 50)
            .unwrap()
            .item_list
            .remove(0);
        assert_eq!(entry.local_archive_state, LocalArchiveState::Removed);
        assert!(!entry.can_cleanup);
        assert_eq!(entry.revision, cleanup.expected_revision + 1);
        assert!(
            fixture
                .database
                .remote_publication_journal(cleanup.publication_operation_id)
                .is_err()
        );
        // 已完成清理重放只返回历史收据，不因旧授权删除重新出现的文件。
        sync_archive::ensure_published(&root.paths, &plan, Some(&bytes)).unwrap();
        Cleanup::cleanup(&fixture.database, &root.paths, &cleanup).unwrap();
        Cleanup::resume(&fixture.database, &root.paths, cleanup.operation_id, true).unwrap();
        assert_eq!(fs::read(archive_path(&root, &cleanup)).unwrap(), bytes);
        assert_eq!(fixture.http.request_list.lock().unwrap().len(), 4);
    });
}

#[test]
fn unpublished_archive_cleanup_requires_terminal_parent_local_receipts_and_exact_source_authorization()
 {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let (fixture, sync, original) = frozen(&root, false).await;
        assert!(Cleanup::cleanup(&fixture.database, &root.paths, &original).is_err());
        assert!(
            fixture
                .database
                .archive_cleanup_cursor(original.operation_id)
                .is_err()
        );
        SyncService::abandon(
            &fixture.database,
            &root.paths,
            fixture.store.as_ref(),
            sync.operation_id,
        )
        .unwrap();
        for variant in [
            "source",
            "omit_source",
            "publication",
            "revision",
            "hash",
            "size",
            "confirm",
            "local_active",
            "local_recovery",
            "parent_recovery",
        ] {
            let mut draft = original.clone();
            draft.operation_id = Uuid::new_v4();
            match variant {
                "source" => draft.sync_operation_id = Some(Uuid::new_v4()),
                "omit_source" => draft.sync_operation_id = None,
                "publication" => draft.publication_operation_id = Uuid::new_v4(),
                "revision" => draft.expected_revision += 1,
                "hash" => draft.archive_sha256 = "0".repeat(64),
                "size" => draft.archive_size += 1,
                "confirm" => draft.confirm = false,
                "local_active" => {
                    fixture
                        .database
                        .connection
                        .lock()
                        .unwrap()
                        .execute(
                            "UPDATE operations SET status='running' WHERE operation_id=?1",
                            [sync.import_request.operation_id.to_string()],
                        )
                        .unwrap();
                }
                "local_recovery" => {
                    fixture
                        .database
                        .connection
                        .lock()
                        .unwrap()
                        .execute(
                            "UPDATE operations SET recovery_state='required' WHERE operation_id=?1",
                            [sync.import_request.operation_id.to_string()],
                        )
                        .unwrap();
                }
                _ => {
                    fixture
                        .database
                        .connection
                        .lock()
                        .unwrap()
                        .execute(
                            "UPDATE operations SET recovery_state='required' WHERE operation_id=?1",
                            [sync.operation_id.to_string()],
                        )
                        .unwrap();
                }
            }
            assert!(
                Cleanup::cleanup(&fixture.database, &root.paths, &draft).is_err(),
                "{variant}"
            );
            assert!(
                fixture
                    .database
                    .archive_cleanup_cursor(draft.operation_id)
                    .is_err(),
                "{variant}"
            );
            assert!(archive_path(&root, &original).exists());
            fixture.database.connection.lock().unwrap().execute("UPDATE operations SET status='cancelled',recovery_state='completed' WHERE operation_id IN (?1,?2)", rusqlite::params![sync.operation_id.to_string(),sync.import_request.operation_id.to_string()]).unwrap();
        }
        assert_eq!(fixture.http.request_list.lock().unwrap().len(), 4);
    });
}

#[test]
fn unpublished_archive_cleanup_result_and_parent_removed_marker_roll_back_together_and_recover_after_reopen()
 {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let (fixture, sync, cleanup) = frozen(&root, true).await;
        fixture.database.connection.lock().unwrap().execute_batch(
            "CREATE TEMP TRIGGER reject_parent_archive_removed BEFORE UPDATE OF cursor_json ON operations WHEN json_extract(NEW.cursor_json,'$.archiveRemoved')=1 BEGIN SELECT RAISE(ABORT,'isolated parent marker failure'); END;"
        ).unwrap();
        assert!(Cleanup::cleanup(&fixture.database, &root.paths, &cleanup).is_err());
        assert!(!archive_path(&root, &cleanup).exists());
        let pending = fixture.database.archive_cleanup_pending().unwrap();
        assert_eq!(pending.len(), 1);
        assert!(matches!(
            pending[0].status.status,
            OperationStatus::RecoveryRequired
        ));
        let entry = fixture
            .database
            .sync_archive_page(None, 50)
            .unwrap()
            .item_list
            .remove(0);
        assert!(!entry.can_cleanup && entry.local_archive_state != LocalArchiveState::Removed);
        let mut other = cleanup.clone();
        other.operation_id = Uuid::new_v4();
        assert!(matches!(
            Cleanup::cleanup(&fixture.database, &root.paths, &other)
                .err()
                .unwrap()
                .code,
            ErrorCode::OperationInProgress
        ));
        let fixture = reopen(fixture, &root);
        assert!(
            Cleanup::resume(&fixture.database, &root.paths, cleanup.operation_id, false).is_err()
        );
        let recovered =
            Cleanup::resume(&fixture.database, &root.paths, cleanup.operation_id, true).unwrap();
        assert!(recovered.outcome == Some(ArchiveCleanupOutcome::AlreadyAbsent));
        assert!(
            fixture
                .database
                .archive_cleanup_pending()
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            fixture
                .database
                .sync_archive_page(None, 50)
                .unwrap()
                .item_list[0]
                .local_archive_state,
            LocalArchiveState::Removed
        );
        assert!(
            fixture
                .database
                .sync_execution_view(sync.operation_id)
                .unwrap()
                .remote
                .is_none()
        );
        assert_eq!(fixture.http.request_list.lock().unwrap().len(), 4);
    });
}

#[test]
fn unpublished_archive_cleanup_preserves_changed_files_and_cancel_wins_before_deletion() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let (fixture, _, mut cleanup) = frozen(&root, true).await;
        let path = archive_path(&root, &cleanup);
        let bytes = fs::read(&path).unwrap();
        let mut changed = bytes.clone();
        changed[0] ^= 1;
        fs::write(&path, &changed).unwrap();
        assert!(Cleanup::cleanup(&fixture.database, &root.paths, &cleanup).is_err());
        assert_eq!(fs::read(&path).unwrap(), changed);
        fs::write(&path, &bytes).unwrap();
        cleanup.operation_id = Uuid::new_v4();
        let guard =
            ArchiveCleanupGuard::acquire(&root.paths, cleanup.publication_operation_id).unwrap();
        assert!(fixture.database.archive_cleanup_begin(&cleanup).unwrap());
        guard.verify(&cleanup).unwrap();
        fixture
            .database
            .request_operation_cancel(cleanup.operation_id)
            .unwrap();
        let error = fixture
            .database
            .archive_cleanup_start_deletion(cleanup.operation_id)
            .err()
            .unwrap();
        assert!(matches!(error.code, ErrorCode::Cancelled));
        fixture
            .database
            .archive_cleanup_failed(cleanup.operation_id, &error)
            .unwrap();
        assert_eq!(fs::read(&path).unwrap(), bytes);
        assert!(matches!(
            fixture
                .database
                .archive_cleanup_view(cleanup.operation_id)
                .unwrap()
                .status
                .status,
            OperationStatus::Cancelled
        ));
        assert_eq!(fixture.http.request_list.lock().unwrap().len(), 4);
    });
}

#[test]
fn unpublished_archive_cleanup_legacy_requests_keep_their_original_serialization_and_digest() {
    let original = serde_json::json!({
        "operationId":Uuid::new_v4(), "publicationOperationId":Uuid::new_v4(),
        "expectedRevision":1, "archiveSha256":"b".repeat(64), "archiveSize":123, "confirm":true
    });
    let request: ArchiveCleanupRequest = serde_json::from_value(original.clone()).unwrap();
    request.validate().unwrap();
    assert!(request.sync_operation_id.is_none());
    assert_eq!(serde_json::to_value(&request).unwrap(), original);
    let legacy_json = format!(
        r#"{{"operationId":"{}","publicationOperationId":"{}","expectedRevision":1,"archiveSha256":"{}","archiveSize":123,"confirm":true}}"#,
        request.operation_id, request.publication_operation_id, request.archive_sha256,
    );
    assert_eq!(serde_json::to_string(&request).unwrap(), legacy_json);
    assert_eq!(
        fingerprint(&request).unwrap(),
        crate::platform::filesystem::sha256_bytes(legacy_json.as_bytes())
    );
}

#[test]
fn unpublished_archive_cleanup_after_local_commit_preserves_the_real_joint_receipt_and_cannot_restart_sync()
 {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let (fixture, previews, import, bytes) = prepared(&root).await;
        let sync = request(&fixture, &root, &previews, import, &bytes);
        fixture.database.connection.lock().unwrap().execute_batch(
            "CREATE TEMP TRIGGER stop_remote_registration BEFORE INSERT ON operations WHEN json_extract(NEW.cursor_json,'$.action')='webdav_publish' BEGIN SELECT RAISE(ABORT,'isolated remote registration failure'); END;"
        ).unwrap();
        assert!(apply(&fixture, &root, &previews, &sync, &bytes).is_err());
        let partial = fixture
            .database
            .sync_execution_view(sync.operation_id)
            .unwrap();
        assert!(partial.local.receipt.is_some() && partial.remote.is_none());
        let before = fingerprint(&fixture.database.collect_portable_metadata().unwrap()).unwrap();
        let receipt = fingerprint(&partial.local.receipt).unwrap();
        SyncService::abandon(
            &fixture.database,
            &root.paths,
            fixture.store.as_ref(),
            sync.operation_id,
        )
        .unwrap();
        let entry = fixture
            .database
            .sync_archive_page(None, 50)
            .unwrap()
            .item_list
            .remove(0);
        assert!(entry.can_cleanup && entry.sync_operation_id == Some(sync.operation_id));
        let cleanup = ArchiveCleanupRequest {
            operation_id: Uuid::new_v4(),
            publication_operation_id: entry.publication_operation_id,
            sync_operation_id: entry.sync_operation_id,
            expected_revision: entry.revision,
            archive_sha256: entry.archive_sha256,
            archive_size: entry.archive_size,
            confirm: true,
        };
        assert!(
            Cleanup::cleanup(&fixture.database, &root.paths, &cleanup)
                .unwrap()
                .outcome
                == Some(ArchiveCleanupOutcome::Removed)
        );
        fixture
            .database
            .connection
            .lock()
            .unwrap()
            .execute_batch("DROP TRIGGER stop_remote_registration")
            .unwrap();
        let replay = apply(&fixture, &root, &previews, &sync, &bytes).unwrap();
        assert!(matches!(replay.status.status, OperationStatus::Cancelled));
        assert!(replay.remote.is_none());
        assert_eq!(receipt, fingerprint(&replay.local.receipt).unwrap());
        assert_eq!(
            before,
            fingerprint(&fixture.database.collect_portable_metadata().unwrap()).unwrap()
        );
        assert!(!archive_path(&root, &cleanup).exists());
        assert_eq!(fixture.http.request_list.lock().unwrap().len(), 4);
    });
}

#[test]
fn unpublished_archive_cleanup_mixed_keyset_pages_keep_equal_timestamp_sources_unique_and_published_children_are_not_duplicated()
 {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let (fixture, sync, _) = frozen(&root, true).await;
        let original = fixture
            .database
            .sync_execution_plan(sync.operation_id)
            .unwrap()
            .publication_plan;
        for _ in 0..6 {
            let mut plan = original.clone();
            plan.operation_id = Uuid::new_v4();
            plan.next.publication_id = plan.operation_id;
            fixture.database.prepare_remote_publication(&plan).unwrap();
            fixture.database.connection.lock().unwrap().execute(
                "UPDATE operations SET status='cancelled',recovery_state='completed',cursor_json=json_set(cursor_json,'$.publication.stage','cancelled') WHERE operation_id=?1", [plan.operation_id.to_string()],
            ).unwrap();
        }
        fixture.database.connection.lock().unwrap().execute(
            "UPDATE operations SET created_at=123 WHERE json_extract(cursor_json,'$.action') IN ('sync_bidirectional_execute','webdav_publish')", [],
        ).unwrap();
        let mut id_set = std::collections::BTreeSet::new();
        let mut cursor = None;
        let mut parent_count = 0;
        loop {
            let page = Cleanup::list(&fixture.database, cursor, 2).unwrap();
            for entry in page.item_list {
                assert!(id_set.insert(entry.publication_operation_id));
                parent_count += usize::from(entry.sync_operation_id.is_some());
            }
            cursor = page.next_cursor;
            if cursor.is_none() {
                break;
            }
        }
        assert_eq!(id_set.len(), 7);
        assert_eq!(parent_count, 1);
        // 有真实发布子时列表只显示子 journal，不能再把同一计划计成父来源。
        let root = TestRoot::new();
        let (fixture, previews, import, bytes) = prepared(&root).await;
        let sync = request(&fixture, &root, &previews, import, &bytes);
        let view = apply(&fixture, &root, &previews, &sync, &bytes).unwrap();
        assert!(view.remote.is_some());
        let page = fixture.database.sync_archive_page(None, 50).unwrap();
        assert_eq!(page.item_list.len(), 1);
        assert!(page.item_list[0].sync_operation_id.is_none());
        assert!(page.item_list[0].publication_stage.is_some());
        assert!(!page.item_list[0].can_cleanup);
    });
}

#[test]
fn unpublished_archive_cleanup_complete_final_file_with_missing_freeze_checkpoint_is_verified_after_explicit_abandon()
 {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let (fixture, previews, import, bytes) = prepared(&root).await;
        let sync = request(&fixture, &root, &previews, import, &bytes);
        FILE_PUBLISH_HOOK.with_borrow_mut(|slot| {
            *slot = Some(Box::new(|boundary| {
                if boundary == FilePublishBoundary::Published {
                    return Err(CommandError::internal(
                        "isolated archive checkpoint interruption",
                    ));
                }
                Ok(())
            }))
        });
        let hook = Hook;
        assert!(apply(&fixture, &root, &previews, &sync, &bytes).is_err());
        drop(hook);
        assert!(
            !fixture
                .database
                .sync_execution_view(sync.operation_id)
                .unwrap()
                .archive_frozen
        );
        SyncService::abandon(
            &fixture.database,
            &root.paths,
            fixture.store.as_ref(),
            sync.operation_id,
        )
        .unwrap();
        let entry = fixture
            .database
            .sync_archive_page(None, 50)
            .unwrap()
            .item_list
            .remove(0);
        assert!(entry.can_cleanup);
        assert_eq!(entry.local_archive_state, LocalArchiveState::Pending);
        let cleanup = ArchiveCleanupRequest {
            operation_id: Uuid::new_v4(),
            publication_operation_id: entry.publication_operation_id,
            sync_operation_id: entry.sync_operation_id,
            expected_revision: entry.revision,
            archive_sha256: entry.archive_sha256,
            archive_size: entry.archive_size,
            confirm: true,
        };
        assert!(archive_path(&root, &cleanup).exists());
        let outcome = Cleanup::cleanup(&fixture.database, &root.paths, &cleanup).unwrap();
        assert!(outcome.outcome == Some(ArchiveCleanupOutcome::Removed));
        assert!(!archive_path(&root, &cleanup).exists());
        assert_eq!(fixture.http.request_list.lock().unwrap().len(), 4);
    });
}

#[test]
fn unpublished_archive_cleanup_missing_final_preserves_temporary_files_and_interrupted_intent_requires_explicit_resume()
 {
    tauri::async_runtime::block_on(async {
        for intent in [false, true] {
            let root = TestRoot::new();
            let (fixture, _, cleanup) = frozen(&root, true).await;
            let final_path = archive_path(&root, &cleanup);
            let temporary = root.paths.sync_archive_dir.join(format!(
                "{}.adsn.zip.unmanaged.tmp",
                cleanup.publication_operation_id
            ));
            fs::rename(&final_path, &temporary).unwrap();
            fixture.database.archive_cleanup_begin(&cleanup).unwrap();
            if intent {
                fixture
                    .database
                    .archive_cleanup_start_deletion(cleanup.operation_id)
                    .unwrap();
            }
            let fixture = reopen(fixture, &root);
            assert_eq!(fixture.database.recover_archive_cleanups().unwrap(), 1);
            assert_eq!(fixture.database.recover_archive_cleanups().unwrap(), 0);
            assert!(temporary.exists() && !final_path.exists());
            let saved = fixture
                .database
                .archive_cleanup_view(cleanup.operation_id)
                .unwrap();
            if intent {
                assert!(matches!(
                    saved.status.status,
                    OperationStatus::RecoveryRequired
                ));
                assert!(
                    Cleanup::resume(&fixture.database, &root.paths, cleanup.operation_id, true)
                        .unwrap()
                        .outcome
                        == Some(ArchiveCleanupOutcome::AlreadyAbsent)
                );
            } else {
                assert!(matches!(saved.status.status, OperationStatus::Failed));
                assert!(saved.outcome.is_none());
            }
            assert!(temporary.exists() && !final_path.exists());
            assert_eq!(fixture.http.request_list.lock().unwrap().len(), 4);
        }
    });
}
