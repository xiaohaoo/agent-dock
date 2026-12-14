use super::*;
use crate::platform::{
    filesystem::{self, FILE_PUBLISH_HOOK, FilePublishBoundary, FilePublishPlan},
    sync_archive,
};

fn path(paths: &AppPaths, plan: &RemotePublicationPlan) -> PathBuf {
    paths
        .sync_archive_dir
        .join(format!("{}.adsn.zip", plan.operation_id))
}

struct HookGuard;
impl Drop for HookGuard {
    fn drop(&mut self) {
        FILE_PUBLISH_HOOK.with_borrow_mut(|slot| *slot = None);
    }
}

#[cfg(windows)]
#[test]
fn webdav_archive_recovery_requires_flush_access_before_publishing_existing_complete_stage() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let database = Arc::new(Database::open(&root.paths).unwrap());
        let fixture = HttpFixture::start().await;
        let plan = publication_plan(&fixture, &database, None);
        database.prepare_remote_publication(&plan).unwrap();
        let file_plan = FilePublishPlan::new(
            &path(&root.paths, &plan),
            None,
            &plan.next.archive_sha256,
            plan.operation_id,
        )
        .unwrap();
        file_plan.prepare(ARCHIVE).unwrap();
        let temporary = file_plan.temporary_path().to_path_buf();
        let mut permissions = fs::metadata(&temporary).unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&temporary, permissions).unwrap();
        let attempted = WebdavPublicationService::run(
            database.clone(),
            &root.paths,
            &fixture.transport(),
            &connection(&fixture),
            plan.operation_id,
            &CancellationToken::new(),
        )
        .await;
        let mut permissions = fs::metadata(&temporary).unwrap().permissions();
        permissions.set_readonly(false);
        fs::set_permissions(&temporary, permissions).unwrap();
        assert!(attempted.is_err());
        assert!(!path(&root.paths, &plan).exists());
        assert!(fixture.request_list.lock().unwrap().is_empty());
        assert_eq!(
            database
                .remote_publication_journal(plan.operation_id)
                .unwrap()
                .local_archive_state,
            LocalArchiveState::Pending
        );
        enqueue_new(&fixture, &plan);
        assert_eq!(
            run(database.clone(), &fixture, &plan, &root.paths)
                .await
                .stage,
            PublicationStage::Completed
        );
    });
}

#[test]
fn webdav_archive_prepare_persists_private_file_and_records_no_body_or_device_path() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let database = Arc::new(Database::open(&root.paths).unwrap());
        let fixture = HttpFixture::start().await;
        let plan = prepare(&fixture, &database, &root.paths, None);
        assert_eq!(sync_archive::read(&root.paths, &plan).unwrap(), ARCHIVE);
        assert_eq!(
            database
                .remote_publication_journal(plan.operation_id)
                .unwrap()
                .local_archive_state,
            LocalArchiveState::Ready
        );
        let json = database
            .connection
            .lock()
            .unwrap()
            .query_row(
                "SELECT cursor_json FROM operations WHERE operation_id=?1",
                [plan.operation_id.to_string()],
                |row| row.get::<_, String>(0),
            )
            .unwrap();
        assert!(!json.contains("isolated publication payload"));
        assert!(!json.contains(&root.root.to_string_lossy().to_string()));
        assert!(fixture.request_list.lock().unwrap().is_empty());
        enqueue_new(&fixture, &plan);
        assert_eq!(
            run(database.clone(), &fixture, &plan, &root.paths)
                .await
                .stage,
            PublicationStage::Completed
        );
        fs::remove_file(path(&root.paths, &plan)).unwrap();
        // 终态按记录重放，无需本地正文，不创建新文件也不重新联网。
        assert_eq!(
            run(database.clone(), &fixture, &plan, &root.paths)
                .await
                .stage,
            PublicationStage::Completed
        );
        assert!(!path(&root.paths, &plan).exists());
        assert_eq!(fixture.request_list.lock().unwrap().len(), 6);
    });
}

#[test]
fn webdav_archive_file_publication_failures_preserve_evidence_and_resume_without_supplied_bytes() {
    tauri::async_runtime::block_on(async {
        for boundary in [
            FilePublishBoundary::TemporaryCreated,
            FilePublishBoundary::TemporarySynced,
            FilePublishBoundary::BeforePublish,
            FilePublishBoundary::Published,
        ] {
            let root = TestRoot::new();
            let database = Arc::new(Database::open(&root.paths).unwrap());
            let fixture = HttpFixture::start().await;
            let plan = publication_plan(&fixture, &database, None);
            let check_database = database.clone();
            let operation_id = plan.operation_id;
            FILE_PUBLISH_HOOK.with_borrow_mut(|slot| {
                *slot = Some(Box::new(move |current| {
                    let journal = check_database
                        .remote_publication_journal(operation_id)
                        .unwrap();
                    assert_eq!(journal.local_archive_state, LocalArchiveState::Pending);
                    assert!(!journal.archive_write_started);
                    if current == boundary {
                        return Err(CommandError::new(
                            ErrorCode::PermissionDenied,
                            "injected file boundary failure",
                        ));
                    }
                    Ok(())
                }))
            });
            let guard = HookGuard;
            assert!(
                WebdavPublicationService::prepare(&database, &root.paths, &plan, ARCHIVE).is_err()
            );
            drop(guard);
            assert_eq!(
                database
                    .remote_publication_journal(plan.operation_id)
                    .unwrap()
                    .local_archive_state,
                LocalArchiveState::Pending
            );
            let temporary =
                FilePublishPlan::temporary_path_for(&path(&root.paths, &plan), plan.operation_id)
                    .unwrap();
            assert!(temporary.exists() || path(&root.paths, &plan).exists());
            assert!(fixture.request_list.lock().unwrap().is_empty());
            drop(database);
            let database = Arc::new(Database::open(&root.paths).unwrap());
            database.recover_remote_publications().unwrap();
            if boundary == FilePublishBoundary::TemporaryCreated {
                assert!(
                    WebdavPublicationService::run(
                        database.clone(),
                        &root.paths,
                        &fixture.transport(),
                        &connection(&fixture),
                        plan.operation_id,
                        &CancellationToken::new()
                    )
                    .await
                    .is_err()
                );
                assert_eq!(fs::read(&temporary).unwrap(), b"");
                assert!(!path(&root.paths, &plan).exists());
                // 即使重新提供原正文，也不能覆盖无法验证的残留。
                assert!(
                    WebdavPublicationService::prepare(&database, &root.paths, &plan, ARCHIVE)
                        .is_err()
                );
                database
                    .request_operation_cancel(plan.operation_id)
                    .unwrap();
                assert_eq!(
                    run(database.clone(), &fixture, &plan, &root.paths)
                        .await
                        .stage,
                    PublicationStage::Cancelled
                );
                assert!(temporary.exists());
                assert!(fixture.request_list.lock().unwrap().is_empty());
            } else {
                enqueue_new(&fixture, &plan);
                assert_eq!(
                    run(database.clone(), &fixture, &plan, &root.paths)
                        .await
                        .stage,
                    PublicationStage::Completed
                );
                assert!(!temporary.exists());
                assert_eq!(fs::read(path(&root.paths, &plan)).unwrap(), ARCHIVE);
            }
        }
    });
}

#[test]
fn webdav_archive_ready_commit_failure_recovers_published_file_after_database_reopen() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let database = Arc::new(Database::open(&root.paths).unwrap());
        let fixture = HttpFixture::start().await;
        let plan = publication_plan(&fixture, &database, None);
        database.connection.lock().unwrap().execute_batch("CREATE TRIGGER fail_archive_ready BEFORE UPDATE OF cursor_json ON operations WHEN json_extract(NEW.cursor_json,'$.publication.localArchiveState')='ready' AND json_extract(OLD.cursor_json,'$.publication.localArchiveState')='pending' BEGIN SELECT RAISE(ABORT,'injected ready failure'); END;").unwrap();
        assert!(WebdavPublicationService::prepare(&database, &root.paths, &plan, ARCHIVE).is_err());
        let modified = fs::metadata(path(&root.paths, &plan))
            .unwrap()
            .modified()
            .unwrap();
        assert_eq!(fs::read(path(&root.paths, &plan)).unwrap(), ARCHIVE);
        assert_eq!(
            database
                .remote_publication_journal(plan.operation_id)
                .unwrap()
                .local_archive_state,
            LocalArchiveState::Pending
        );
        database
            .connection
            .lock()
            .unwrap()
            .execute_batch("DROP TRIGGER fail_archive_ready;")
            .unwrap();
        drop(database);
        let database = Arc::new(Database::open(&root.paths).unwrap());
        database.recover_remote_publications().unwrap();
        enqueue_new(&fixture, &plan);
        assert_eq!(
            run(database.clone(), &fixture, &plan, &root.paths)
                .await
                .stage,
            PublicationStage::Completed
        );
        assert_eq!(
            fs::metadata(path(&root.paths, &plan))
                .unwrap()
                .modified()
                .unwrap(),
            modified
        );
    });
}

#[test]
fn webdav_archive_missing_or_changed_after_ready_stops_before_network_and_allows_safe_cancel() {
    tauri::async_runtime::block_on(async {
        for missing in [false, true] {
            let root = TestRoot::new();
            let database = Arc::new(Database::open(&root.paths).unwrap());
            let fixture = HttpFixture::start().await;
            let plan = prepare(&fixture, &database, &root.paths, None);
            if missing {
                fs::remove_file(path(&root.paths, &plan)).unwrap();
            } else {
                fs::write(path(&root.paths, &plan), vec![b'x'; ARCHIVE.len()]).unwrap();
            }
            assert!(
                WebdavPublicationService::run(
                    database.clone(),
                    &root.paths,
                    &fixture.transport(),
                    &connection(&fixture),
                    plan.operation_id,
                    &CancellationToken::new()
                )
                .await
                .is_err()
            );
            assert!(fixture.request_list.lock().unwrap().is_empty());
            assert!(matches!(
                database.operation_status(plan.operation_id).unwrap().status,
                operation::OperationStatus::RecoveryRequired
            ));
            database
                .request_operation_cancel(plan.operation_id)
                .unwrap();
            assert_eq!(
                run(database.clone(), &fixture, &plan, &root.paths)
                    .await
                    .stage,
                PublicationStage::Cancelled
            );
            if !missing {
                assert_eq!(
                    fs::read(path(&root.paths, &plan)).unwrap(),
                    vec![b'x'; ARCHIVE.len()]
                );
            }
            assert!(fixture.request_list.lock().unwrap().is_empty());
        }
    });
}

#[test]
fn webdav_archive_recovers_same_operation_hard_link_but_preserves_external_aliases() {
    tauri::async_runtime::block_on(async {
        for same_operation in [false, true] {
            let root = TestRoot::new();
            let database = Arc::new(Database::open(&root.paths).unwrap());
            let fixture = HttpFixture::start().await;
            let plan = publication_plan(&fixture, &database, None);
            database.prepare_remote_publication(&plan).unwrap();
            filesystem::write_private_file(&path(&root.paths, &plan), ARCHIVE).unwrap();
            let alias = if same_operation {
                FilePublishPlan::temporary_path_for(&path(&root.paths, &plan), plan.operation_id)
                    .unwrap()
            } else {
                root.paths.config_dir.join("external-alias.zip")
            };
            fs::hard_link(path(&root.paths, &plan), &alias).unwrap();
            if same_operation {
                enqueue_new(&fixture, &plan);
                assert_eq!(
                    run(database.clone(), &fixture, &plan, &root.paths)
                        .await
                        .stage,
                    PublicationStage::Completed
                );
                assert!(!alias.exists());
                assert_eq!(fs::read(path(&root.paths, &plan)).unwrap(), ARCHIVE);
            } else {
                assert!(
                    WebdavPublicationService::run(
                        database.clone(),
                        &root.paths,
                        &fixture.transport(),
                        &connection(&fixture),
                        plan.operation_id,
                        &CancellationToken::new()
                    )
                    .await
                    .is_err()
                );
                assert_eq!(fs::read(&alias).unwrap(), ARCHIVE);
                assert!(fixture.request_list.lock().unwrap().is_empty());
            }
        }
    });
}

#[test]
fn webdav_archive_rejects_redirected_layout_unknown_entries_and_conflicting_targets_without_overwrite()
 {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let database = Arc::new(Database::open(&root.paths).unwrap());
        let fixture = HttpFixture::start().await;
        let plan = publication_plan(&fixture, &database, None);
        let mut redirected = root.paths.clone();
        redirected.sync_archive_dir = root.paths.config_dir.clone();
        assert!(matches!(
            sync_archive::ensure_published(&redirected, &plan, Some(ARCHIVE))
                .err()
                .unwrap()
                .code,
            ErrorCode::PathConflict
        ));
        fs::create_dir(root.paths.sync_archive_dir.join("unknown-directory")).unwrap();
        assert!(WebdavPublicationService::prepare(&database, &root.paths, &plan, ARCHIVE).is_err());
        assert!(!path(&root.paths, &plan).exists());
        fs::remove_dir(root.paths.sync_archive_dir.join("unknown-directory")).unwrap();
        filesystem::write_private_file(&path(&root.paths, &plan), b"foreign bytes").unwrap();
        assert!(WebdavPublicationService::prepare(&database, &root.paths, &plan, ARCHIVE).is_err());
        assert_eq!(
            fs::read(path(&root.paths, &plan)).unwrap(),
            b"foreign bytes"
        );
        assert!(fixture.request_list.lock().unwrap().is_empty());
    });
}

#[test]
fn webdav_archive_budget_lock_prevents_parallel_file_writes_and_retry_reuses_original_plan() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let database = Arc::new(Database::open(&root.paths).unwrap());
        let fixture = HttpFixture::start().await;
        let plan = publication_plan(&fixture, &database, None);
        let budget_lock = crate::platform::lock::TargetLock::acquire_for_path(
            &root.paths.lock_dir,
            &root.paths.sync_archive_dir.join("archive-budget"),
        )
        .unwrap();
        assert!(WebdavPublicationService::prepare(&database, &root.paths, &plan, ARCHIVE).is_err());
        assert!(!path(&root.paths, &plan).exists());
        drop(budget_lock);
        let journal =
            WebdavPublicationService::prepare(&database, &root.paths, &plan, ARCHIVE).unwrap();
        assert_eq!(journal.local_archive_state, LocalArchiveState::Ready);
        assert_eq!(sync_archive::read(&root.paths, &plan).unwrap(), ARCHIVE);
        assert!(fixture.request_list.lock().unwrap().is_empty());
    });
}

#[test]
fn webdav_archive_legacy_record_requires_file_verification_and_register_failure_writes_no_file() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let database = Arc::new(Database::open(&root.paths).unwrap());
        let fixture = HttpFixture::start().await;
        let plan = publication_plan(&fixture, &database, None);
        database.connection.lock().unwrap().execute_batch("CREATE TRIGGER fail_archive_registration BEFORE INSERT ON operations WHEN json_extract(NEW.cursor_json,'$.action')='webdav_publish' BEGIN SELECT RAISE(ABORT,'injected registration failure'); END;").unwrap();
        assert!(WebdavPublicationService::prepare(&database, &root.paths, &plan, ARCHIVE).is_err());
        assert_eq!(
            fs::read_dir(&root.paths.sync_archive_dir).unwrap().count(),
            0
        );
        database
            .connection
            .lock()
            .unwrap()
            .execute_batch("DROP TRIGGER fail_archive_registration;")
            .unwrap();
        WebdavPublicationService::prepare(&database, &root.paths, &plan, ARCHIVE).unwrap();
        database.connection.lock().unwrap().execute("UPDATE operations SET cursor_json=json_remove(cursor_json,'$.publication.localArchiveState') WHERE operation_id=?1",[plan.operation_id.to_string()]).unwrap();
        assert_eq!(
            database
                .remote_publication_journal(plan.operation_id)
                .unwrap()
                .local_archive_state,
            LocalArchiveState::Pending
        );
        assert!(matches!(
            database
                .claim_remote_publication(plan.operation_id)
                .err()
                .unwrap()
                .code,
            ErrorCode::RecoveryRequired
        ));
        enqueue_new(&fixture, &plan);
        assert_eq!(
            run(database.clone(), &fixture, &plan, &root.paths)
                .await
                .stage,
            PublicationStage::Completed
        );
    });
}
