use super::*;
use crate::{
    application::remote_archive_cleanup_service::RemoteArchiveCleanupService,
    application::sync_archive_service::SyncArchiveService as Cleanup,
    domain::{
        operation::OperationStatus,
        remote_archive_cleanup::{
            RemoteArchiveCleanupOutcome, RemoteArchiveCleanupRequest, RemoteArchiveCleanupView,
        },
        remote_index::{PublicationStage, WebdavEtag},
        sync_archive::*,
    },
    platform::sync_archive::ArchiveCleanupGuard,
    sync::s3::S3Transport,
};

async fn cancelled(root: &TestRoot) -> (UploadFixture, ArchiveCleanupRequest) {
    let fixture = UploadFixture::new(root, false).await;
    fixture.prepare(root).unwrap();
    fixture
        .database
        .request_operation_cancel(fixture.request.remote.source.operation_id)
        .unwrap();
    assert!(matches!(
        fixture.run(root).await.unwrap().status.status,
        OperationStatus::Cancelled
    ));
    let entry = fixture
        .database
        .sync_archive_page(None, 50)
        .unwrap()
        .item_list
        .remove(0);
    assert!(entry.can_cleanup);
    let request = ArchiveCleanupRequest {
        operation_id: Uuid::new_v4(),
        publication_operation_id: entry.publication_operation_id,
        sync_operation_id: None,
        expected_revision: entry.revision,
        archive_sha256: entry.archive_sha256,
        archive_size: entry.archive_size,
        confirm: true,
    };
    (fixture, request)
}
fn path(root: &TestRoot, request: &ArchiveCleanupRequest) -> PathBuf {
    root.paths
        .sync_archive_dir
        .join(format!("{}.adsn.zip", request.publication_operation_id))
}

async fn remote_orphan(root: &TestRoot) -> (UploadFixture, RemoteArchiveCleanupRequest) {
    let fixture = UploadFixture::new(root, false).await;
    fixture.prepare(root).unwrap();
    let publication_id = fixture.request.remote.source.operation_id;
    let lease = fixture
        .database
        .claim_remote_publication(publication_id)
        .unwrap();
    let mut failed = lease.journal.clone();
    failed.stage = PublicationStage::Failed;
    failed.archive_write_started = true;
    failed.archive_etag = Some(WebdavEtag::parse("\"archive\"").unwrap());
    fixture
        .database
        .checkpoint_remote_publication(&lease, &failed, false)
        .unwrap();
    let entry = fixture
        .database
        .sync_archive_page(None, 50)
        .unwrap()
        .item_list
        .remove(0);
    assert!(entry.can_remote_cleanup);
    let request = RemoteArchiveCleanupRequest {
        operation_id: Uuid::new_v4(),
        publication_operation_id: entry.publication_operation_id,
        expected_revision: entry.revision,
        archive_sha256: entry.archive_sha256,
        archive_size: entry.archive_size,
        expected_archive_etag: WebdavEtag::parse("\"archive\"").unwrap(),
        confirm: true,
    };
    (fixture, request)
}

async fn run_remote_cleanup(
    fixture: &UploadFixture,
    request: &RemoteArchiveCleanupRequest,
    resume: bool,
) -> Result<RemoteArchiveCleanupView, CommandError> {
    let connection = if resume {
        RemoteArchiveCleanupService::resume_prepare(
            &fixture.database,
            fixture.store.as_ref(),
            request.operation_id,
        )?
    } else {
        RemoteArchiveCleanupService::prepare(&fixture.database, fixture.store.as_ref(), request)?
    };
    let Some(connection) = connection else {
        return fixture
            .database
            .remote_archive_cleanup_view(request.operation_id);
    };
    RemoteArchiveCleanupService::run(
        fixture.database.clone(),
        &Arc::new(fixture.http.transport()),
        &Arc::new(S3Transport::default()),
        connection,
        request.operation_id,
    )
    .await
}

#[test]
fn sync_archive_cleanup_deletes_verified_file_preserves_unmanaged_files_and_replay_never_deletes_again()
 {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let (fixture, request) = cancelled(&root).await;
        let plan = fixture.plan();
        let bytes = sync_archive::read(&root.paths, &plan).unwrap();
        fs::write(root.paths.sync_archive_dir.join("unknown.tmp"), b"preserve").unwrap();
        let before = fixture
            .database
            .operation_status(request.publication_operation_id)
            .unwrap();
        let saved = Cleanup::cleanup(&fixture.database, &root.paths, &request).unwrap();
        assert!(matches!(saved.status.status, OperationStatus::Completed));
        assert!(saved.outcome == Some(ArchiveCleanupOutcome::Removed));
        assert!(!path(&root, &request).exists());
        assert_eq!(
            fs::read(root.paths.sync_archive_dir.join("unknown.tmp")).unwrap(),
            b"preserve"
        );
        assert_eq!(
            serde_json::to_value(before.cleanup_status).unwrap(),
            serde_json::to_value(
                fixture
                    .database
                    .operation_status(request.publication_operation_id)
                    .unwrap()
                    .cleanup_status
            )
            .unwrap()
        );
        assert_eq!(
            fixture
                .database
                .remote_publication_journal(request.publication_operation_id)
                .unwrap()
                .local_archive_state,
            LocalArchiveState::Removed
        );
        assert!(
            !fixture
                .database
                .sync_archive_page(None, 50)
                .unwrap()
                .item_list[0]
                .can_cleanup
        );
        sync_archive::ensure_published(&root.paths, &plan, Some(&bytes)).unwrap();
        assert!(
            Cleanup::cleanup(&fixture.database, &root.paths, &request)
                .unwrap()
                .outcome
                == Some(ArchiveCleanupOutcome::Removed)
        );
        assert!(
            Cleanup::resume(&fixture.database, &root.paths, request.operation_id, true).is_ok()
        );
        assert_eq!(fs::read(path(&root, &request)).unwrap(), bytes);
        let mut changed = request.clone();
        changed.archive_size += 1;
        assert!(matches!(
            Cleanup::cleanup(&fixture.database, &root.paths, &changed)
                .err()
                .unwrap()
                .code,
            ErrorCode::OperationIdConflict
        ));
        assert_eq!(fixture.http.request_list.lock().unwrap().len(), 1);
        let cursor = fixture
            .database
            .archive_cleanup_cursor(request.operation_id)
            .unwrap();
        let json = serde_json::to_string(&cursor).unwrap();
        assert!(!json.contains("opaque-export-fixture-credential"));
        assert!(!json.contains(&root.root.to_string_lossy().to_string()));
    });
}

#[test]
fn sync_archive_cleanup_completed_remote_publication_keeps_history_and_never_requests_remote_deletion()
 {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let fixture = UploadFixture::new(&root, false).await;
        fixture.prepare(&root).unwrap();
        fixture.enqueue_upload(&root);
        assert!(matches!(
            fixture.run(&root).await.unwrap().status.status,
            OperationStatus::Completed
        ));
        let entry = fixture
            .database
            .sync_archive_page(None, 50)
            .unwrap()
            .item_list
            .remove(0);
        let request = ArchiveCleanupRequest {
            operation_id: Uuid::new_v4(),
            publication_operation_id: entry.publication_operation_id,
            sync_operation_id: None,
            expected_revision: entry.revision,
            archive_sha256: entry.archive_sha256,
            archive_size: entry.archive_size,
            confirm: true,
        };
        assert!(
            Cleanup::cleanup(&fixture.database, &root.paths, &request)
                .unwrap()
                .outcome
                == Some(ArchiveCleanupOutcome::Removed)
        );
        let history = fixture
            .database
            .webdav_upload_view(request.publication_operation_id)
            .unwrap();
        assert!(matches!(history.status.status, OperationStatus::Completed));
        let journal = history.publication.unwrap();
        assert_eq!(journal.stage, PublicationStage::Completed);
        assert_eq!(journal.local_archive_state, LocalArchiveState::Removed);
        assert!(
            Service::resume_prepare(
                &fixture.database,
                &root.paths,
                fixture.store.as_ref(),
                request.publication_operation_id
            )
            .unwrap()
            .is_none()
        );
        assert_eq!(fixture.http.request_list.lock().unwrap().len(), 7);
        assert!(
            fixture
                .http
                .request_list
                .lock()
                .unwrap()
                .iter()
                .all(|request| request.method != "DELETE")
        );
    });
}

#[test]
fn remote_archive_cleanup_reads_strong_etag_and_deletes_only_isolated_webdav_snapshot() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let (fixture, request) = remote_orphan(&root).await;
        let archive = sync_archive::read(&root.paths, &fixture.plan()).unwrap();
        fixture
            .http
            .enqueue(Reply::new(StatusCode::OK, Some("\"archive\""), &archive));
        fixture
            .http
            .enqueue(Reply::new(StatusCode::NO_CONTENT, None, b""));
        let view = run_remote_cleanup(&fixture, &request, false).await.unwrap();
        assert!(matches!(
            view.outcome,
            Some(crate::domain::remote_archive_cleanup::RemoteArchiveCleanupOutcome::Removed)
        ));
        assert!(matches!(view.status.status, OperationStatus::Completed));
        let requests = fixture.http.request_list.lock().unwrap();
        assert_eq!(requests.len(), 3);
        assert_eq!(requests[1].method, "GET");
        assert_eq!(requests[2].method, "DELETE");
        assert_eq!(
            requests[2]
                .header_map
                .get("if-match")
                .and_then(|value| value.to_str().ok()),
            Some("\"archive\"")
        );
        assert!(requests[2].body.is_empty());
        let archive_path = format!(
            "/dav/agent-dock.snapshot.{}.adsn.zip",
            fixture.plan().next.snapshot_id
        );
        assert_eq!(requests[1].path, archive_path);
        assert_eq!(requests[2].path, archive_path);
        assert_eq!(requests[1].header_map["if-match"], "\"archive\"");
        drop(requests);
        let saved = fixture
            .database
            .remote_archive_cleanup_view(request.operation_id)
            .unwrap();
        assert!(saved.outcome == Some(RemoteArchiveCleanupOutcome::Removed));
        assert!(
            fixture
                .database
                .remote_archive_cleanup_pending()
                .unwrap()
                .is_empty()
        );
        assert!(
            !fixture
                .database
                .sync_archive_page(None, 50)
                .unwrap()
                .item_list[0]
                .can_remote_cleanup
        );
        assert_eq!(
            sync_archive::read(&root.paths, &fixture.plan()).unwrap(),
            archive
        );
        run_remote_cleanup(&fixture, &request, false).await.unwrap();
        assert_eq!(fixture.http.request_list.lock().unwrap().len(), 3);
        let mut next = request.clone();
        next.operation_id = Uuid::new_v4();
        next.expected_revision = fixture
            .database
            .sync_archive_page(None, 50)
            .unwrap()
            .item_list[0]
            .revision;
        assert!(run_remote_cleanup(&fixture, &next, false).await.is_err());
    });
}

#[test]
fn remote_archive_cleanup_rejects_changed_etag_or_content_before_delete() {
    tauri::async_runtime::block_on(async {
        for scenario in ["etag", "content", "size", "precondition"] {
            let root = TestRoot::new();
            let (fixture, request) = remote_orphan(&root).await;
            let mut archive = sync_archive::read(&root.paths, &fixture.plan()).unwrap();
            if scenario == "content" {
                archive[0] ^= 1;
            }
            if scenario == "size" {
                archive.pop();
            }
            fixture.http.enqueue(Reply::new(
                if scenario == "precondition" {
                    StatusCode::PRECONDITION_FAILED
                } else {
                    StatusCode::OK
                },
                Some(if scenario == "etag" {
                    "\"changed\""
                } else {
                    "\"archive\""
                }),
                &archive,
            ));
            assert!(
                run_remote_cleanup(&fixture, &request, false).await.is_err(),
                "{scenario}"
            );
            let saved = fixture
                .database
                .remote_archive_cleanup_view(request.operation_id)
                .unwrap();
            assert!(
                matches!(saved.status.status, OperationStatus::Failed),
                "{scenario}"
            );
            assert!(saved.outcome.is_none());
            assert!(
                !fixture
                    .database
                    .remote_archive_cleanup_cursor(request.operation_id)
                    .unwrap()
                    .deletion_started
            );
            assert_eq!(fixture.http.request_list.lock().unwrap().len(), 2);
            assert!(
                fixture
                    .http
                    .request_list
                    .lock()
                    .unwrap()
                    .iter()
                    .all(|request| request.method == "GET")
            );
        }
    });
}

#[test]
fn remote_archive_cleanup_cancel_before_delete_and_missing_object_never_send_delete() {
    tauri::async_runtime::block_on(async {
        for cancel in [true, false] {
            let root = TestRoot::new();
            let (fixture, request) = remote_orphan(&root).await;
            fixture
                .database
                .remote_archive_cleanup_begin(&request)
                .unwrap();
            if cancel {
                fixture
                    .database
                    .request_operation_cancel(request.operation_id)
                    .unwrap();
            }
            let connection =
                crate::application::remote_archive_cleanup_service::RemoteCleanupConnection::Webdav(
                    WebdavConnection::for_http_test(
                        &format!(
                            "https://dav.example.test:{}/dav/",
                            fixture.http.address.port()
                        ),
                        WebdavAuth::None,
                        "",
                        None,
                    ),
                );
            fixture
                .http
                .enqueue(Reply::new(StatusCode::NOT_FOUND, None, b""));
            let saved = RemoteArchiveCleanupService::run(
                fixture.database.clone(),
                &Arc::new(fixture.http.transport()),
                &Arc::new(S3Transport::default()),
                connection,
                request.operation_id,
            )
            .await;
            if cancel {
                assert!(matches!(saved.err().unwrap().code, ErrorCode::Cancelled));
                assert!(matches!(
                    fixture
                        .database
                        .remote_archive_cleanup_view(request.operation_id)
                        .unwrap()
                        .status
                        .status,
                    OperationStatus::Cancelled
                ));
            } else {
                assert!(saved.unwrap().outcome == Some(RemoteArchiveCleanupOutcome::AlreadyAbsent));
            }
            assert_eq!(fixture.http.request_list.lock().unwrap().len(), 2);
            assert!(
                fixture
                    .http
                    .request_list
                    .lock()
                    .unwrap()
                    .iter()
                    .all(|request| request.method == "GET")
            );
        }
    });
}

#[test]
fn remote_archive_cleanup_receipt_failure_and_unknown_delete_resume_without_second_delete() {
    tauri::async_runtime::block_on(async {
        for receipt_failure in [true, false] {
            let root = TestRoot::new();
            let (fixture, request) = remote_orphan(&root).await;
            let archive = sync_archive::read(&root.paths, &fixture.plan()).unwrap();
            fixture
                .http
                .enqueue(Reply::new(StatusCode::OK, Some("\"archive\""), &archive));
            fixture.http.enqueue(Reply::new(
                if receipt_failure {
                    StatusCode::NO_CONTENT
                } else {
                    StatusCode::INTERNAL_SERVER_ERROR
                },
                None,
                b"",
            ));
            if receipt_failure {
                fixture.database.connection.lock().unwrap().execute_batch("CREATE TEMP TRIGGER reject_remote_cleanup_receipt BEFORE UPDATE OF status ON operations WHEN NEW.status='completed' AND json_extract(NEW.cursor_json,'$.action')='sync_remote_archive_cleanup' BEGIN SELECT RAISE(ABORT,'isolated remote receipt failure'); END;").unwrap();
            }
            let error = run_remote_cleanup(&fixture, &request, false)
                .await
                .err()
                .unwrap();
            assert_eq!(error.operation_id, Some(request.operation_id));
            let pending = fixture.database.remote_archive_cleanup_pending().unwrap();
            assert_eq!(pending.len(), 1);
            assert!(matches!(
                pending[0].status.status,
                OperationStatus::RecoveryRequired
            ));
            assert!(!pending[0].status.cancellable);
            assert!(
                fixture
                    .database
                    .request_operation_cancel(request.operation_id)
                    .is_err()
            );
            assert_eq!(fixture.http.request_list.lock().unwrap().len(), 3);
            if receipt_failure {
                fixture
                    .database
                    .connection
                    .lock()
                    .unwrap()
                    .execute_batch("DROP TRIGGER reject_remote_cleanup_receipt;")
                    .unwrap();
            }
            fixture
                .http
                .enqueue(Reply::new(StatusCode::NOT_FOUND, None, b""));
            let recovered = run_remote_cleanup(&fixture, &request, true).await.unwrap();
            assert!(matches!(
                recovered.status.status,
                OperationStatus::Completed
            ));
            assert!(recovered.outcome == Some(RemoteArchiveCleanupOutcome::AlreadyAbsent));
            assert!(
                fixture
                    .database
                    .remote_archive_cleanup_pending()
                    .unwrap()
                    .is_empty()
            );
            let request_list = fixture.http.request_list.lock().unwrap();
            assert_eq!(request_list.len(), 4);
            assert_eq!(
                request_list
                    .iter()
                    .filter(|request| request.method == "DELETE")
                    .count(),
                1
            );
        }
    });
}

#[test]
fn remote_archive_cleanup_startup_classifies_intent_once_and_resumes_original_id() {
    tauri::async_runtime::block_on(async {
        for deletion_started in [true, false] {
            let root = TestRoot::new();
            let (fixture, request) = remote_orphan(&root).await;
            fixture
                .database
                .remote_archive_cleanup_begin(&request)
                .unwrap();
            if deletion_started {
                fixture
                    .database
                    .remote_archive_cleanup_start_deletion(request.operation_id)
                    .unwrap();
            }
            let UploadFixture {
                database,
                store,
                http,
                request: upload_request,
            } = fixture;
            drop(database);
            let database = Arc::new(Database::open(&root.paths).unwrap());
            assert_eq!(database.recover_remote_archive_cleanups().unwrap(), 1);
            assert_eq!(database.recover_remote_archive_cleanups().unwrap(), 0);
            let fixture = UploadFixture {
                database,
                store,
                http,
                request: upload_request,
            };
            let saved = fixture
                .database
                .remote_archive_cleanup_view(request.operation_id)
                .unwrap();
            if deletion_started {
                assert!(matches!(
                    saved.status.status,
                    OperationStatus::RecoveryRequired
                ));
                fixture
                    .http
                    .enqueue(Reply::new(StatusCode::NOT_FOUND, None, b""));
                let recovered = run_remote_cleanup(&fixture, &request, true).await.unwrap();
                assert!(recovered.outcome == Some(RemoteArchiveCleanupOutcome::AlreadyAbsent));
                assert_eq!(fixture.http.request_list.lock().unwrap().len(), 2);
            } else {
                assert!(matches!(saved.status.status, OperationStatus::Failed));
                assert!(
                    RemoteArchiveCleanupService::resume_prepare(
                        &fixture.database,
                        fixture.store.as_ref(),
                        request.operation_id
                    )
                    .unwrap()
                    .is_none()
                );
                assert_eq!(fixture.http.request_list.lock().unwrap().len(), 1);
            }
            assert!(
                fixture
                    .http
                    .request_list
                    .lock()
                    .unwrap()
                    .iter()
                    .all(|request| request.method == "GET")
            );
        }
    });
}

#[test]
fn remote_archive_cleanup_saturated_transport_never_leaves_unrecoverable_running_state() {
    tauri::async_runtime::block_on(async {
        for resume in [true, false] {
            let root = TestRoot::new();
            let (fixture, request) = remote_orphan(&root).await;
            let connection = RemoteArchiveCleanupService::prepare(
                &fixture.database,
                fixture.store.as_ref(),
                &request,
            )
            .unwrap()
            .unwrap();
            let connection = if resume {
                fixture
                    .database
                    .remote_archive_cleanup_start_deletion(request.operation_id)
                    .unwrap();
                fixture
                    .database
                    .remote_archive_cleanup_failed(
                        request.operation_id,
                        &CommandError::conflict("隔离结果未知"),
                    )
                    .unwrap();
                RemoteArchiveCleanupService::resume_prepare(
                    &fixture.database,
                    fixture.store.as_ref(),
                    request.operation_id,
                )
                .unwrap()
                .unwrap()
            } else {
                connection
            };
            let transport = Arc::new(fixture.http.transport());
            let permit_list: Vec<_> = (0..4)
                .map(|_| transport.try_probe_slot().unwrap())
                .collect();
            let error = RemoteArchiveCleanupService::run(
                fixture.database.clone(),
                &transport,
                &Arc::new(S3Transport::default()),
                connection,
                request.operation_id,
            )
            .await
            .err()
            .unwrap();
            assert!(matches!(error.code, ErrorCode::LockBusy));
            assert_eq!(error.operation_id, Some(request.operation_id));
            let saved = fixture
                .database
                .remote_archive_cleanup_view(request.operation_id)
                .unwrap();
            if resume {
                assert!(matches!(
                    saved.status.status,
                    OperationStatus::RecoveryRequired
                ));
            } else {
                assert!(matches!(saved.status.status, OperationStatus::Failed));
            }
            assert_eq!(fixture.http.request_list.lock().unwrap().len(), 1);
            drop(permit_list);
        }
    });
}

#[test]
fn remote_archive_cleanup_reserves_target_and_excludes_local_cleanup_until_terminal() {
    tauri::async_runtime::block_on(async {
        for remote_first in [true, false] {
            let root = TestRoot::new();
            let (fixture, request) = remote_orphan(&root).await;
            let local = ArchiveCleanupRequest {
                operation_id: Uuid::new_v4(),
                publication_operation_id: request.publication_operation_id,
                sync_operation_id: None,
                expected_revision: request.expected_revision,
                archive_sha256: request.archive_sha256.clone(),
                archive_size: request.archive_size,
                confirm: true,
            };
            if !remote_first {
                fixture.database.archive_cleanup_begin(&local).unwrap();
                assert!(matches!(
                    fixture
                        .database
                        .remote_archive_cleanup_begin(&request)
                        .err()
                        .unwrap()
                        .code,
                    ErrorCode::OperationInProgress
                ));
                continue;
            }
            fixture
                .database
                .remote_archive_cleanup_begin(&request)
                .unwrap();
            assert!(matches!(
                fixture
                    .database
                    .archive_cleanup_begin(&local)
                    .err()
                    .unwrap()
                    .code,
                ErrorCode::OperationInProgress
            ));
            let entry = fixture
                .database
                .sync_archive_page(None, 50)
                .unwrap()
                .item_list
                .remove(0);
            assert!(!entry.can_cleanup && !entry.can_remote_cleanup);
            let (record, revision) = fixture
                .database
                .sync_target_record(entry.target_id)
                .unwrap();
            let edit = crate::domain::sync_target::SyncTargetWriteRequest {
                operation_id: Uuid::new_v4(),
                target_id: entry.target_id,
                expected_revision: revision,
                name: "清理期间编辑".into(),
                config: record.config,
                confirm: true,
            };
            assert!(matches!(
                SyncTargetService::save(&fixture.database, &edit)
                    .err()
                    .unwrap()
                    .code,
                ErrorCode::OperationInProgress
            ));
            fixture
                .database
                .remote_archive_cleanup_failed(
                    request.operation_id,
                    &CommandError::conflict("隔离测试终止"),
                )
                .unwrap();
            SyncTargetService::save(&fixture.database, &edit).unwrap();
            let mut changed_target = request.clone();
            changed_target.operation_id = Uuid::new_v4();
            assert!(matches!(
                fixture
                    .database
                    .remote_archive_cleanup_begin(&changed_target)
                    .err()
                    .unwrap()
                    .code,
                ErrorCode::Conflict
            ));
        }
    });
}

#[test]
fn sync_archive_cleanup_rejects_active_recovery_stale_or_unconfirmed_authorization() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let (fixture, request) = cancelled(&root).await;
        for scenario in ["revision", "hash", "size", "confirm", "active", "recovery"] {
            let mut draft = request.clone();
            draft.operation_id = Uuid::new_v4();
            match scenario {
                "revision" => draft.expected_revision += 1,
                "hash" => draft.archive_sha256 = "a".repeat(64),
                "size" => draft.archive_size += 1,
                "confirm" => draft.confirm = false,
                "active" => {
                    fixture
                        .database
                        .connection
                        .lock()
                        .unwrap()
                        .execute(
                            "UPDATE operations SET status='running' WHERE operation_id=?1",
                            [request.publication_operation_id.to_string()],
                        )
                        .unwrap();
                }
                _ => {
                    fixture.database.connection.lock().unwrap().execute("UPDATE operations SET status='cancelled',recovery_state='required' WHERE operation_id=?1",[request.publication_operation_id.to_string()]).unwrap();
                }
            }
            assert!(
                Cleanup::cleanup(&fixture.database, &root.paths, &draft).is_err(),
                "{scenario}"
            );
            assert!(path(&root, &request).exists());
        }
    });
}

#[test]
fn sync_archive_cleanup_preserves_changed_hardlinked_and_non_file_targets_and_marks_missing_without_freed_bytes()
 {
    tauri::async_runtime::block_on(async {
        for scenario in ["changed", "same_size", "hardlink", "directory", "missing"] {
            let root = TestRoot::new();
            let (fixture, request) = cancelled(&root).await;
            let target = path(&root, &request);
            match scenario {
                "changed" => fs::write(&target, b"external replacement").unwrap(),
                "same_size" => {
                    let mut bytes = fs::read(&target).unwrap();
                    bytes[0] ^= 1;
                    fs::write(&target, bytes).unwrap();
                }
                "hardlink" => {
                    fs::hard_link(&target, root.paths.sync_archive_dir.join("other-link")).unwrap()
                }
                "directory" => {
                    fs::remove_file(&target).unwrap();
                    fs::create_dir(&target).unwrap();
                }
                _ => fs::remove_file(&target).unwrap(),
            }
            let result = Cleanup::cleanup(&fixture.database, &root.paths, &request);
            if scenario == "missing" {
                assert!(result.unwrap().outcome == Some(ArchiveCleanupOutcome::AlreadyAbsent));
            } else {
                assert!(result.is_err(), "{scenario}");
                assert!(target.exists());
                assert_ne!(
                    fixture
                        .database
                        .remote_publication_journal(request.publication_operation_id)
                        .unwrap()
                        .local_archive_state,
                    LocalArchiveState::Removed
                );
            }
        }
    });
}

#[test]
fn sync_archive_cleanup_cancel_wins_before_deletion_and_budget_lock_excludes_concurrent_publishers()
{
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let (fixture, request) = cancelled(&root).await;
        let guard =
            ArchiveCleanupGuard::acquire(&root.paths, request.publication_operation_id).unwrap();
        assert!(matches!(
            Cleanup::cleanup(&fixture.database, &root.paths, &request)
                .err()
                .unwrap()
                .code,
            ErrorCode::LockBusy
        ));
        assert!(
            fixture
                .database
                .archive_cleanup_cursor(request.operation_id)
                .is_err()
        );
        assert!(sync_archive::ensure_published(&root.paths, &fixture.plan(), None).is_err());
        assert!(fixture.database.archive_cleanup_begin(&request).unwrap());
        guard.verify(&request).unwrap();
        fixture
            .database
            .request_operation_cancel(request.operation_id)
            .unwrap();
        let error = fixture
            .database
            .archive_cleanup_start_deletion(request.operation_id)
            .err()
            .unwrap();
        assert!(matches!(error.code, ErrorCode::Cancelled));
        fixture
            .database
            .archive_cleanup_failed(request.operation_id, &error)
            .unwrap();
        assert!(matches!(
            fixture
                .database
                .archive_cleanup_view(request.operation_id)
                .unwrap()
                .status
                .status,
            OperationStatus::Cancelled
        ));
        assert!(path(&root, &request).exists());
        drop(guard);
        assert!(matches!(
            Cleanup::cleanup(&fixture.database, &root.paths, &request)
                .unwrap()
                .status
                .status,
            OperationStatus::Cancelled
        ));
    });
}

#[test]
fn sync_archive_cleanup_removed_file_receipt_commit_failure_recovers_without_recreating_or_double_deleting()
 {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let (fixture, request) = cancelled(&root).await;
        fixture.database.connection.lock().unwrap().execute_batch("CREATE TEMP TRIGGER reject_cleanup_receipt BEFORE UPDATE OF status ON operations WHEN NEW.status='completed' AND json_extract(NEW.cursor_json,'$.action')='sync_archive_cleanup' BEGIN SELECT RAISE(ABORT,'isolated cleanup receipt failure'); END;").unwrap();
        assert!(Cleanup::cleanup(&fixture.database, &root.paths, &request).is_err());
        assert!(!path(&root, &request).exists());
        let pending = fixture.database.archive_cleanup_pending().unwrap();
        assert_eq!(pending.len(), 1);
        assert!(matches!(
            pending[0].status.status,
            OperationStatus::RecoveryRequired
        ));
        assert_ne!(
            fixture
                .database
                .remote_publication_journal(request.publication_operation_id)
                .unwrap()
                .local_archive_state,
            LocalArchiveState::Removed
        );
        assert!(
            !fixture
                .database
                .sync_archive_page(None, 50)
                .unwrap()
                .item_list[0]
                .can_cleanup
        );
        let mut other = request.clone();
        other.operation_id = Uuid::new_v4();
        assert!(matches!(
            Cleanup::cleanup(&fixture.database, &root.paths, &other)
                .err()
                .unwrap()
                .code,
            ErrorCode::OperationInProgress
        ));
        fixture
            .database
            .connection
            .lock()
            .unwrap()
            .execute_batch("DROP TRIGGER reject_cleanup_receipt;")
            .unwrap();
        assert!(
            Cleanup::resume(&fixture.database, &root.paths, request.operation_id, false).is_err()
        );
        let saved =
            Cleanup::resume(&fixture.database, &root.paths, request.operation_id, true).unwrap();
        assert!(matches!(saved.status.status, OperationStatus::Completed));
        assert!(saved.outcome == Some(ArchiveCleanupOutcome::AlreadyAbsent));
        assert!(
            fixture
                .database
                .archive_cleanup_pending()
                .unwrap()
                .is_empty()
        );
        assert_eq!(fixture.http.request_list.lock().unwrap().len(), 1);
    });
}

#[test]
fn sync_archive_cleanup_startup_classification_reopens_database_and_only_resumes_original_deletion_intent()
 {
    tauri::async_runtime::block_on(async {
        for intent in [false, true] {
            let root = TestRoot::new();
            let (fixture, request) = cancelled(&root).await;
            fixture.database.archive_cleanup_begin(&request).unwrap();
            if intent {
                fixture
                    .database
                    .archive_cleanup_start_deletion(request.operation_id)
                    .unwrap();
            }
            drop(fixture);
            let database = Database::open(&root.paths).unwrap();
            assert_eq!(database.recover_archive_cleanups().unwrap(), 1);
            assert_eq!(database.recover_archive_cleanups().unwrap(), 0);
            assert!(path(&root, &request).exists());
            let saved = database.archive_cleanup_view(request.operation_id).unwrap();
            if intent {
                assert!(matches!(
                    saved.status.status,
                    OperationStatus::RecoveryRequired
                ));
                assert!(
                    Cleanup::resume(&database, &root.paths, request.operation_id, true)
                        .unwrap()
                        .outcome
                        == Some(ArchiveCleanupOutcome::Removed)
                );
                assert!(!path(&root, &request).exists());
            } else {
                assert!(matches!(saved.status.status, OperationStatus::Failed));
                Cleanup::resume(&database, &root.paths, request.operation_id, true).unwrap();
                assert!(path(&root, &request).exists());
            }
        }
    });
}

#[test]
fn sync_archive_cleanup_keyset_pagination_keeps_all_same_timestamp_publications_unique() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let empty = Database::open(&root.paths).unwrap();
        let page = empty.sync_archive_page(None, 50).unwrap();
        assert!(page.item_list.is_empty() && page.next_cursor.is_none());
        assert!(empty.sync_archive_page(None, 0).is_err());
        assert!(empty.sync_archive_page(None, 201).is_err());
        assert!(Cleanup::list(&empty, Some("x".repeat(257)), 50).is_err());
        assert!(Cleanup::list(&empty, Some("invalid".into()), 50).is_err());
        drop(empty);
        let (fixture, _) = cancelled(&root).await;
        let original = fixture.plan();
        for _ in 0..52 {
            let mut plan = original.clone();
            plan.operation_id = Uuid::new_v4();
            plan.next.publication_id = plan.operation_id;
            plan.next.snapshot_id = Uuid::new_v4();
            fixture.database.prepare_remote_publication(&plan).unwrap();
            fixture.database.connection.lock().unwrap().execute("UPDATE operations SET status='cancelled',recovery_state='completed',cursor_json=json_set(cursor_json,'$.publication.stage','cancelled') WHERE operation_id=?1",[plan.operation_id.to_string()]).unwrap();
        }
        fixture.database.connection.lock().unwrap().execute("UPDATE operations SET created_at=123 WHERE json_extract(cursor_json,'$.action')='webdav_publish'",[]).unwrap();
        let first = Cleanup::list(&fixture.database, None, 50).unwrap();
        assert_eq!(first.item_list.len(), 50);
        let second = Cleanup::list(&fixture.database, first.next_cursor.clone(), 50).unwrap();
        assert_eq!(second.item_list.len(), 3);
        assert!(second.next_cursor.is_none());
        let id_set = first
            .item_list
            .into_iter()
            .chain(second.item_list)
            .map(|entry| entry.publication_operation_id)
            .collect::<std::collections::HashSet<_>>();
        assert_eq!(id_set.len(), 53);
    });
}
