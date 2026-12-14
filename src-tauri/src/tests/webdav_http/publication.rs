use super::*;
use crate::platform::filesystem::sha256_bytes;
use crate::{
    application::webdav_publication_service::WebdavPublicationService, domain::remote_index::*,
};

const ARCHIVE: &[u8] = b"isolated publication payload; not an ADSN compatibility fixture";

mod archive;

fn prepare(
    fixture: &HttpFixture,
    database: &Database,
    paths: &AppPaths,
    base: Option<RemoteHead>,
) -> RemotePublicationPlan {
    let plan = publication_plan(fixture, database, base);
    WebdavPublicationService::prepare(database, paths, &plan, ARCHIVE).unwrap();
    plan
}

fn publication_plan(
    fixture: &HttpFixture,
    database: &Database,
    base: Option<RemoteHead>,
) -> RemotePublicationPlan {
    let (_, request) = create_probe_target(database, fixture);
    let operation_id = Uuid::new_v4();
    let next = RemoteIndex {
        format: "ADIX/1".into(),
        revision: base
            .as_ref()
            .map(|head| head.index.revision + 1)
            .unwrap_or(1),
        publication_id: operation_id,
        snapshot_id: Uuid::new_v4(),
        manifest_sha256: sha256_bytes(b"isolated manifest digest"),
        archive_sha256: sha256_bytes(ARCHIVE),
        archive_size: ARCHIVE.len() as u64,
        published_at: 1_792_234_000_000,
        previous_index_sha256: base.as_ref().map(|head| head.index.sha256().unwrap()),
    };
    RemotePublicationPlan {
        operation_id,
        target_id: request.target_id,
        target_revision: request.expected_revision,
        base,
        next,
    }
}

fn connection(fixture: &HttpFixture) -> WebdavConnection {
    WebdavConnection::for_http_test(
        &format!("https://dav.example.test:{}/dav/", fixture.address.port()),
        WebdavAuth::None,
        "",
        None,
    )
}

fn enqueue_new(fixture: &HttpFixture, plan: &RemotePublicationPlan) {
    if let Some(base) = &plan.base {
        fixture.enqueue(Reply::new(
            StatusCode::OK,
            Some("\"base\""),
            &base.index.encode().unwrap(),
        ));
    } else {
        fixture.enqueue(Reply::new(StatusCode::NOT_FOUND, None, b""));
    }
    fixture.enqueue(Reply::new(StatusCode::NOT_FOUND, None, b""));
    fixture.enqueue(Reply::new(StatusCode::CREATED, Some("\"archive\""), b""));
    fixture.enqueue(Reply::new(StatusCode::CREATED, Some("\"index\""), b""));
    fixture.enqueue(Reply::new(
        StatusCode::OK,
        Some("\"index\""),
        &plan.next.encode().unwrap(),
    ));
    fixture.enqueue(Reply::new(StatusCode::OK, Some("\"archive\""), ARCHIVE));
}

async fn run(
    database: Arc<Database>,
    fixture: &HttpFixture,
    plan: &RemotePublicationPlan,
    paths: &AppPaths,
) -> PublicationJournal {
    WebdavPublicationService::run(
        database,
        paths,
        &fixture.transport(),
        &connection(fixture),
        plan.operation_id,
        &CancellationToken::new(),
    )
    .await
    .unwrap()
}

#[test]
fn webdav_publication_creates_or_replaces_index_only_after_archive_and_replays_without_network() {
    tauri::async_runtime::block_on(async {
        for replace in [false, true] {
            let root = TestRoot::new();
            let paths = root.paths.clone();
            let database = Arc::new(Database::open(&paths).unwrap());
            let fixture = HttpFixture::start().await;
            let base = if replace {
                Some(RemoteHead {
                    index: RemoteIndex {
                        format: "ADIX/1".into(),
                        revision: 1,
                        publication_id: Uuid::new_v4(),
                        snapshot_id: Uuid::new_v4(),
                        manifest_sha256: sha256_bytes(b"old manifest"),
                        archive_sha256: sha256_bytes(b"old archive"),
                        archive_size: 11,
                        published_at: 1,
                        previous_index_sha256: None,
                    },
                    etag: WebdavEtag::parse("\"base\"").unwrap(),
                })
            } else {
                None
            };
            let plan = prepare(&fixture, &database, &root.paths, base);
            enqueue_new(&fixture, &plan);
            let journal = run(database.clone(), &fixture, &plan, &root.paths).await;
            assert_eq!(journal.stage, PublicationStage::Completed);
            assert!(matches!(
                database.operation_status(plan.operation_id).unwrap().status,
                operation::OperationStatus::Completed
            ));
            let received = fixture.request_list.lock().unwrap();
            assert_eq!(
                received
                    .iter()
                    .map(|r| r.method.as_str())
                    .collect::<Vec<_>>(),
                vec!["GET", "GET", "PUT", "PUT", "GET", "GET"]
            );
            assert_eq!(received[2].body, ARCHIVE);
            assert_eq!(received[2].header_map["if-none-match"], "*");
            assert_eq!(received[3].path, "/dav/agent-dock.index.json");
            assert_eq!(RemoteIndex::decode(&received[3].body).unwrap(), plan.next);
            if replace {
                assert_eq!(received[3].header_map["if-match"], "\"base\"");
            } else {
                assert_eq!(received[3].header_map["if-none-match"], "*");
            }
            assert_eq!(received[4].header_map["if-match"], "\"index\"");
            drop(received);
            assert_eq!(
                run(database.clone(), &fixture, &plan, &root.paths)
                    .await
                    .stage,
                PublicationStage::Completed
            );
            assert_eq!(fixture.request_list.lock().unwrap().len(), 6);
            assert_eq!(
                database.prepare_remote_publication(&plan).unwrap().stage,
                PublicationStage::Completed
            );
            let mut changed = plan.clone();
            changed.next.published_at += 1;
            assert!(matches!(
                database
                    .prepare_remote_publication(&changed)
                    .err()
                    .unwrap()
                    .code,
                ErrorCode::OperationIdConflict
            ));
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
        }
    });
}

#[test]
fn webdav_publication_unknown_archive_result_is_verified_before_resuming_without_duplicate_upload()
{
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let paths = root.paths.clone();
        let database = Arc::new(Database::open(&paths).unwrap());
        let fixture = HttpFixture::start().await;
        let plan = prepare(&fixture, &database, &root.paths, None);
        fixture.enqueue(Reply::new(StatusCode::NOT_FOUND, None, b""));
        fixture.enqueue(Reply::new(StatusCode::NOT_FOUND, None, b""));
        fixture.enqueue(Reply::new(StatusCode::CREATED, None, b""));
        assert_eq!(
            run(database.clone(), &fixture, &plan, &root.paths)
                .await
                .stage,
            PublicationStage::UploadingArchive
        );
        assert!(matches!(
            database.operation_status(plan.operation_id).unwrap().status,
            operation::OperationStatus::RecoveryRequired
        ));
        fixture.enqueue(Reply::new(StatusCode::NOT_FOUND, None, b""));
        fixture.enqueue(Reply::new(StatusCode::OK, Some("\"archive\""), ARCHIVE));
        fixture.enqueue(Reply::new(StatusCode::CREATED, Some("\"index\""), b""));
        fixture.enqueue(Reply::new(
            StatusCode::OK,
            Some("\"index\""),
            &plan.next.encode().unwrap(),
        ));
        fixture.enqueue(Reply::new(StatusCode::OK, Some("\"archive\""), ARCHIVE));
        assert_eq!(
            run(database.clone(), &fixture, &plan, &root.paths)
                .await
                .stage,
            PublicationStage::Completed
        );
        let received = fixture.request_list.lock().unwrap();
        assert_eq!(
            received
                .iter()
                .filter(|r| r.method == "PUT" && r.path.ends_with(".zip"))
                .count(),
            1
        );
        assert_eq!(
            received
                .iter()
                .filter(|r| r.method == "PUT" && r.path.ends_with(".json"))
                .count(),
            1
        );
    });
}

#[test]
fn webdav_publication_unknown_index_result_and_local_commit_failure_recover_by_reading_published_head()
 {
    tauri::async_runtime::block_on(async {
        for fail_database in [false, true] {
            let root = TestRoot::new();
            let paths = root.paths.clone();
            let database = Arc::new(Database::open(&paths).unwrap());
            let fixture = HttpFixture::start().await;
            let plan = prepare(&fixture, &database, &root.paths, None);
            if fail_database {
                database.connection.lock().unwrap().execute_batch("CREATE TRIGGER fail_published_result BEFORE UPDATE OF status ON operations WHEN NEW.status='completed' AND json_extract(NEW.cursor_json,'$.action')='webdav_publish' BEGIN SELECT RAISE(ABORT,'injected commit failure'); END;").unwrap();
                enqueue_new(&fixture, &plan);
            } else {
                fixture.enqueue(Reply::new(StatusCode::NOT_FOUND, None, b""));
                fixture.enqueue(Reply::new(StatusCode::NOT_FOUND, None, b""));
                fixture.enqueue(Reply::new(StatusCode::CREATED, Some("\"archive\""), b""));
                fixture.enqueue(Reply::new(StatusCode::CREATED, None, b""));
            }
            let pending = run(database.clone(), &fixture, &plan, &root.paths).await;
            assert!(matches!(
                pending.stage,
                PublicationStage::PublishingIndex | PublicationStage::IndexPublished
            ));
            assert!(matches!(
                database.operation_status(plan.operation_id).unwrap().status,
                operation::OperationStatus::RecoveryRequired
            ));
            if fail_database {
                database
                    .connection
                    .lock()
                    .unwrap()
                    .execute_batch("DROP TRIGGER fail_published_result;")
                    .unwrap();
            }
            drop(database);
            let database = Arc::new(Database::open(&paths).unwrap());
            database.recover_remote_publications().unwrap();
            fixture.enqueue(Reply::new(
                StatusCode::OK,
                Some("\"index\""),
                &plan.next.encode().unwrap(),
            ));
            fixture.enqueue(Reply::new(StatusCode::OK, Some("\"archive\""), ARCHIVE));
            assert_eq!(
                run(database.clone(), &fixture, &plan, &root.paths)
                    .await
                    .stage,
                PublicationStage::Completed
            );
            assert_eq!(
                fixture
                    .request_list
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|r| r.method == "PUT")
                    .count(),
                2
            );
        }
    });
}

#[test]
fn webdav_publication_detects_same_etag_changed_content_and_preserves_orphans_on_cas_conflict() {
    tauri::async_runtime::block_on(async {
        for conflict_after_upload in [false, true] {
            let root = TestRoot::new();
            let paths = root.paths.clone();
            let database = Arc::new(Database::open(&paths).unwrap());
            let fixture = HttpFixture::start().await;
            let base = RemoteHead {
                index: RemoteIndex {
                    format: "ADIX/1".into(),
                    revision: 1,
                    publication_id: Uuid::new_v4(),
                    snapshot_id: Uuid::new_v4(),
                    manifest_sha256: sha256_bytes(b"m"),
                    archive_sha256: sha256_bytes(b"a"),
                    archive_size: 1,
                    published_at: 1,
                    previous_index_sha256: None,
                },
                etag: WebdavEtag::parse("\"base\"").unwrap(),
            };
            let plan = prepare(&fixture, &database, &root.paths, Some(base.clone()));
            let mut observed = base.index.clone();
            if !conflict_after_upload {
                observed.published_at += 1;
            }
            fixture.enqueue(Reply::new(
                StatusCode::OK,
                Some("\"base\""),
                &observed.encode().unwrap(),
            ));
            if conflict_after_upload {
                fixture.enqueue(Reply::new(StatusCode::NOT_FOUND, None, b""));
                fixture.enqueue(Reply::new(StatusCode::CREATED, Some("\"archive\""), b""));
                fixture.enqueue(Reply::new(StatusCode::PRECONDITION_FAILED, None, b""));
            }
            assert_eq!(
                run(database.clone(), &fixture, &plan, &root.paths)
                    .await
                    .stage,
                PublicationStage::Conflict
            );
            let status = database.operation_status(plan.operation_id).unwrap();
            if conflict_after_upload {
                assert!(matches!(
                    status.cleanup_status,
                    operation::CleanupStatus::Pending
                ));
            }
            assert!(
                fixture
                    .request_list
                    .lock()
                    .unwrap()
                    .iter()
                    .all(|r| r.method != "DELETE")
            );
            assert_eq!(
                fixture.request_list.lock().unwrap().len(),
                if conflict_after_upload { 4 } else { 1 }
            );
            assert!(matches!(status.status, operation::OperationStatus::Failed));
            // 终态冲突不再占用目标；清理依据仍保留，不冒充远端回滚。
            let mut target = database.sync_target_list().unwrap().remove(0);
            let request = SyncTargetWriteRequest {
                operation_id: Uuid::new_v4(),
                target_id: target.target_id,
                expected_revision: target.revision,
                name: "冲突后重命名".into(),
                config: target.config.clone(),
                confirm: true,
            };
            target = SyncTargetService::save(&database, &request).unwrap();
            assert!(target.revision > plan.target_revision);
        }
    });
}

#[test]
fn webdav_publication_cancellation_is_atomic_before_writes_and_between_archive_and_index() {
    tauri::async_runtime::block_on(async {
        for archive_uploaded in [false, true] {
            let root = TestRoot::new();
            let paths = root.paths.clone();
            let database = Arc::new(Database::open(&paths).unwrap());
            let fixture = HttpFixture::start().await;
            let plan = prepare(&fixture, &database, &root.paths, None);
            if archive_uploaded {
                let lease = database
                    .claim_remote_publication(plan.operation_id)
                    .unwrap();
                let mut next = lease.journal.clone();
                next.stage = PublicationStage::UploadingArchive;
                next.archive_write_started = true;
                let lease = database
                    .checkpoint_remote_publication(&lease, &next, false)
                    .unwrap();
                assert!(
                    database
                        .request_operation_cancel(plan.operation_id)
                        .is_err()
                );
                next = lease.journal.clone();
                next.stage = PublicationStage::ArchiveUploaded;
                next.archive_etag = Some(WebdavEtag::parse("\"archive\"").unwrap());
                database
                    .checkpoint_remote_publication(&lease, &next, false)
                    .unwrap();
                database.recover_remote_publications().unwrap();
                // 重新领取后仍需通过同一阶段检查，不能用旧执行租约回写。
                let lease = database
                    .claim_remote_publication(plan.operation_id)
                    .unwrap();
                database
                    .checkpoint_remote_publication(&lease, &lease.journal, false)
                    .unwrap();
            }
            database
                .request_operation_cancel(plan.operation_id)
                .unwrap();
            if archive_uploaded {
                database.recover_remote_publications().unwrap();
            }
            let outcome = run(database.clone(), &fixture, &plan, &root.paths).await;
            assert_eq!(outcome.stage, PublicationStage::Cancelled);
            assert!(fixture.request_list.lock().unwrap().is_empty());
            if archive_uploaded {
                assert!(matches!(
                    database
                        .operation_status(plan.operation_id)
                        .unwrap()
                        .cleanup_status,
                    operation::CleanupStatus::Pending
                ));
            }
        }
    });
}

#[test]
fn webdav_publication_rejects_payload_or_connection_mismatch_and_never_overwrites_existing_archive()
{
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let paths = root.paths.clone();
        let database = Arc::new(Database::open(&paths).unwrap());
        let fixture = HttpFixture::start().await;
        let plan = prepare(&fixture, &database, &root.paths, None);
        assert!(
            WebdavPublicationService::prepare(&database, &root.paths, &plan, b"changed").is_err()
        );
        assert!(
            WebdavPublicationService::run(
                database.clone(),
                &root.paths,
                &fixture.transport(),
                &fixture.connection(WebdavAuth::None, "", None),
                plan.operation_id,
                &CancellationToken::new()
            )
            .await
            .is_err()
        );
        assert!(fixture.request_list.lock().unwrap().is_empty());
        fixture.enqueue(Reply::new(StatusCode::NOT_FOUND, None, b""));
        fixture.enqueue(Reply::new(
            StatusCode::OK,
            Some("\"foreign\""),
            b"foreign content",
        ));
        assert_eq!(
            run(database.clone(), &fixture, &plan, &root.paths)
                .await
                .stage,
            PublicationStage::Conflict
        );
        assert!(
            fixture
                .request_list
                .lock()
                .unwrap()
                .iter()
                .all(|r| r.method == "GET")
        );
    });
}

#[test]
fn webdav_publication_recovery_invalidates_old_leases_and_blocks_target_changes_until_terminal() {
    let root = TestRoot::new();
    let paths = root.paths.clone();
    let database = Database::open(&paths).unwrap();
    tauri::async_runtime::block_on(async {
        let fixture = HttpFixture::start().await;
        let plan = prepare(&fixture, &database, &root.paths, None);
        let old = database
            .claim_remote_publication(plan.operation_id)
            .unwrap();
        assert!(matches!(
            database
                .claim_remote_publication(plan.operation_id)
                .err()
                .unwrap()
                .code,
            ErrorCode::OperationInProgress
        ));
        database
            .request_operation_cancel(plan.operation_id)
            .unwrap();
        // 正在执行的任务收到取消请求后仍持有租约，第二个执行者不能趁取消状态抢占。
        assert!(matches!(
            database
                .claim_remote_publication(plan.operation_id)
                .err()
                .unwrap()
                .code,
            ErrorCode::OperationInProgress
        ));
        let target = database.sync_target_list().unwrap().remove(0);
        let request = SyncTargetWriteRequest {
            operation_id: Uuid::new_v4(),
            target_id: target.target_id,
            expected_revision: target.revision,
            name: "不能修改".into(),
            config: target.config,
            confirm: true,
        };
        assert!(matches!(
            SyncTargetService::save(&database, &request)
                .err()
                .unwrap()
                .code,
            ErrorCode::OperationInProgress
        ));
        assert_eq!(database.recover_remote_publications().unwrap(), 1);
        assert!(
            database
                .checkpoint_remote_publication(&old, &old.journal, false)
                .is_err()
        );
        let current = database
            .claim_remote_publication(plan.operation_id)
            .unwrap();
        assert!(
            database
                .checkpoint_remote_publication(&old, &old.journal, false)
                .is_err()
        );
        database
            .checkpoint_remote_publication(&current, &current.journal, false)
            .unwrap();
    });
}

#[test]
fn webdav_publication_resumes_unknown_index_against_original_base_and_waits_for_committed_archive_visibility()
 {
    tauri::async_runtime::block_on(async {
        for archive_temporarily_missing in [false, true] {
            let root = TestRoot::new();
            let database = Arc::new(Database::open(&root.paths).unwrap());
            let fixture = HttpFixture::start().await;
            let plan = prepare(&fixture, &database, &root.paths, None);
            fixture.enqueue(Reply::new(StatusCode::NOT_FOUND, None, b""));
            fixture.enqueue(Reply::new(StatusCode::NOT_FOUND, None, b""));
            fixture.enqueue(Reply::new(StatusCode::CREATED, Some("\"archive\""), b""));
            if archive_temporarily_missing {
                fixture.enqueue(Reply::new(StatusCode::CREATED, Some("\"index\""), b""));
                fixture.enqueue(Reply::new(
                    StatusCode::OK,
                    Some("\"index\""),
                    &plan.next.encode().unwrap(),
                ));
                fixture.enqueue(Reply::new(StatusCode::NOT_FOUND, None, b""));
            } else {
                fixture.enqueue(Reply::new(StatusCode::SERVICE_UNAVAILABLE, None, b""));
            }
            let uncertain = run(database.clone(), &fixture, &plan, &root.paths).await;
            assert!(uncertain.index_write_started);
            assert!(matches!(
                database.operation_status(plan.operation_id).unwrap().status,
                operation::OperationStatus::RecoveryRequired
            ));
            assert!(
                database
                    .request_operation_cancel(plan.operation_id)
                    .is_err()
            );
            if archive_temporarily_missing {
                fixture.enqueue(Reply::new(
                    StatusCode::OK,
                    Some("\"index\""),
                    &plan.next.encode().unwrap(),
                ));
                fixture.enqueue(Reply::new(StatusCode::OK, Some("\"archive\""), ARCHIVE));
            } else {
                fixture.enqueue(Reply::new(StatusCode::NOT_FOUND, None, b""));
                fixture.enqueue(Reply::new(StatusCode::OK, Some("\"archive\""), ARCHIVE));
                fixture.enqueue(Reply::new(StatusCode::CREATED, Some("\"index\""), b""));
                fixture.enqueue(Reply::new(
                    StatusCode::OK,
                    Some("\"index\""),
                    &plan.next.encode().unwrap(),
                ));
                fixture.enqueue(Reply::new(StatusCode::OK, Some("\"archive\""), ARCHIVE));
            }
            assert_eq!(
                run(database.clone(), &fixture, &plan, &root.paths)
                    .await
                    .stage,
                PublicationStage::Completed
            );
            let received = fixture.request_list.lock().unwrap();
            assert_eq!(
                received
                    .iter()
                    .filter(|r| r.method == "PUT" && r.path.ends_with(".zip"))
                    .count(),
                1
            );
            assert_eq!(
                received
                    .iter()
                    .filter(|r| r.method == "PUT" && r.path.ends_with(".json"))
                    .count(),
                if archive_temporarily_missing { 1 } else { 2 }
            );
            assert!(
                received
                    .iter()
                    .filter(|r| r.method == "PUT")
                    .all(|r| r.header_map["if-none-match"] == "*")
            );
        }
    });
}

#[test]
fn webdav_publication_rejects_damaged_durable_plan_before_network_and_validates_parent_chain() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let database = Arc::new(Database::open(&root.paths).unwrap());
        let fixture = HttpFixture::start().await;
        let plan = prepare(&fixture, &database, &root.paths, None);
        database.connection.lock().unwrap().execute("UPDATE operations SET cursor_json=json_set(cursor_json,'$.publication.plan.next.published_at',42) WHERE operation_id=?1",[plan.operation_id.to_string()]).unwrap();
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
        let mut invalid = plan.clone();
        invalid.operation_id = Uuid::new_v4();
        invalid.next.publication_id = invalid.operation_id;
        invalid.base = Some(RemoteHead {
            index: plan.next.clone(),
            etag: WebdavEtag::parse("\"base\"").unwrap(),
        });
        invalid.next.snapshot_id = Uuid::new_v4();
        invalid.next.revision = 2;
        invalid.next.previous_index_sha256 = Some(sha256_bytes(b"wrong parent"));
        assert!(invalid.validate().is_err());
        invalid.next.previous_index_sha256 = Some(plan.next.sha256().unwrap());
        assert!(invalid.validate().is_ok());
        invalid.next.snapshot_id = plan.next.snapshot_id;
        assert!(invalid.validate().is_err());
        invalid.next.snapshot_id = Uuid::new_v4();
        invalid.base.as_mut().unwrap().etag = WebdavEtag::parse("W/\"weak\"").unwrap();
        assert!(invalid.validate().is_err());
    });
}

#[test]
fn remote_index_rejects_ambiguous_json_invalid_identity_hash_size_and_revision_chains() {
    let index = RemoteIndex {
        format: "ADIX/1".into(),
        revision: 1,
        publication_id: Uuid::new_v4(),
        snapshot_id: Uuid::new_v4(),
        manifest_sha256: sha256_bytes(b"m"),
        archive_sha256: sha256_bytes(b"a"),
        archive_size: 1,
        published_at: 0,
        previous_index_sha256: None,
    };
    let bytes = index.encode().unwrap();
    assert_eq!(RemoteIndex::decode(&bytes).unwrap(), index);
    let mut json = serde_json::to_value(&index).unwrap();
    json["unexpectedToken"] = serde_json::json!("never accepted");
    assert!(RemoteIndex::decode(&serde_json::to_vec(&json).unwrap()).is_err());
    let duplicate = String::from_utf8(bytes.clone())
        .unwrap()
        .replacen("{", "{\"revision\":1,", 1);
    assert!(RemoteIndex::decode(duplicate.as_bytes()).is_err());
    for (key, value) in [
        ("format", serde_json::json!("ADIX/2")),
        ("revision", serde_json::json!(0)),
        (
            "archive_size",
            serde_json::json!(MAX_REMOTE_ARCHIVE_BYTES + 1),
        ),
        ("archive_sha256", serde_json::json!("A".repeat(64))),
        ("snapshot_id", serde_json::json!(Uuid::nil())),
        (
            "previous_index_sha256",
            serde_json::json!(sha256_bytes(b"bad parent")),
        ),
    ] {
        let mut json = serde_json::to_value(&index).unwrap();
        json[key] = value;
        assert!(
            RemoteIndex::decode(&serde_json::to_vec(&json).unwrap()).is_err(),
            "{key}"
        );
    }
    let mut reordered: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let head = RemoteIndex::decode(&serde_json::to_vec_pretty(&reordered).unwrap()).unwrap();
    assert_eq!(head.sha256().unwrap(), index.sha256().unwrap());
    reordered["archive_size"] = serde_json::json!(0);
    assert!(RemoteIndex::decode(&serde_json::to_vec(&reordered).unwrap()).is_err());
}

#[test]
fn webdav_publication_stateful_commit_preserves_receipts_during_cancellation_and_recovers_without_republishing()
 {
    tauri::async_runtime::block_on(async {
        for cancel_during_write in [false, true] {
            let root = TestRoot::new();
            let database = Arc::new(Database::open(&root.paths).unwrap());
            let object_map = Arc::new(Mutex::new(HashMap::<String, (Vec<u8>, String)>::new()));
            let request_list = Arc::new(Mutex::new(Vec::<Received>::new()));
            let operation_id = Arc::new(Mutex::new(None::<Uuid>));
            let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
                .await
                .unwrap();
            let address = listener.local_addr().unwrap();
            let remote_objects = object_map.clone();
            let received_requests = request_list.clone();
            let active_operation = operation_id.clone();
            let db = database.clone();
            let cancel = CancellationToken::new();
            let write_cancel = cancel.clone();
            let app = axum::Router::new().fallback(move |request: Request<Body>| {
                let object_map = remote_objects.clone();
                let request_list = received_requests.clone();
                let operation_id = active_operation.clone();
                let database = db.clone();
                let write_cancel = write_cancel.clone();
                async move {
                    let (parts, body) = request.into_parts();
                    let body = axum::body::to_bytes(body, 1024 * 1024)
                        .await
                        .unwrap()
                        .to_vec();
                    let path = parts.uri.path().to_owned();
                    let method = parts.method.clone();
                    let is_index = path.ends_with(".json");
                    request_list.lock().unwrap().push(Received {
                        method: method.to_string(),
                        path: path.clone(),
                        header_map: parts.headers.clone(),
                        body: body.clone(),
                    });
                    if method == axum::http::Method::PUT {
                        // 服务收到写请求时，数据库必须已经持久化对应阶段，通用取消必须被拒绝。
                        let operation_id = operation_id.lock().unwrap().unwrap();
                        let journal = database.remote_publication_journal(operation_id).unwrap();
                        assert_eq!(
                            journal.stage,
                            if is_index {
                                PublicationStage::PublishingIndex
                            } else {
                                PublicationStage::UploadingArchive
                            }
                        );
                        assert!(!database.operation_status(operation_id).unwrap().cancellable);
                        assert!(database.request_operation_cancel(operation_id).is_err());
                    }
                    let mut object_map = object_map.lock().unwrap();
                    if method == axum::http::Method::GET {
                        let Some((bytes, etag)) = object_map.get(&path) else {
                            return StatusCode::NOT_FOUND.into_response();
                        };
                        if parts
                            .headers
                            .get("if-match")
                            .is_some_and(|expected| expected.as_bytes() != etag.as_bytes())
                        {
                            return StatusCode::PRECONDITION_FAILED.into_response();
                        }
                        return Response::builder()
                            .status(StatusCode::OK)
                            .header("etag", etag)
                            .body(Body::from(bytes.clone()))
                            .unwrap();
                    }
                    if method != axum::http::Method::PUT {
                        return StatusCode::METHOD_NOT_ALLOWED.into_response();
                    }
                    if parts
                        .headers
                        .get("if-none-match")
                        .is_some_and(|value| value == "*")
                        && object_map.contains_key(&path)
                        || parts.headers.get("if-match").is_some_and(|expected| {
                            object_map
                                .get(&path)
                                .is_none_or(|(_, etag)| expected.as_bytes() != etag.as_bytes())
                        })
                    {
                        return StatusCode::PRECONDITION_FAILED.into_response();
                    }
                    let etag = format!("\"version-{}\"", object_map.len() + 1);
                    object_map.insert(path, (body, etag.clone()));
                    if is_index && !cancel_during_write {
                        // 索引内容已经在远端提交，但故意丢失 ETag 收据；恢复必须 GET 核验。
                        StatusCode::CREATED.into_response()
                    } else {
                        if is_index {
                            write_cancel.cancel();
                        }
                        Response::builder()
                            .status(StatusCode::CREATED)
                            .header("etag", etag)
                            .body(Body::empty())
                            .unwrap()
                    }
                }
            });
            let task = tokio::spawn(async move {
                axum::serve(listener, app).await.unwrap();
            });
            let fixture = HttpFixture {
                address,
                reply_list: Arc::new(Mutex::new(VecDeque::new())),
                request_list,
                received: Arc::new(tokio::sync::Notify::new()),
                task,
            };
            let plan = prepare(&fixture, &database, &root.paths, None);
            *operation_id.lock().unwrap() = Some(plan.operation_id);
            let uncertain = WebdavPublicationService::run(
                database.clone(),
                &root.paths,
                &fixture.transport(),
                &connection(&fixture),
                plan.operation_id,
                &cancel,
            )
            .await
            .unwrap();
            assert_eq!(
                uncertain.stage,
                if cancel_during_write {
                    PublicationStage::IndexPublished
                } else {
                    PublicationStage::PublishingIndex
                }
            );
            assert_eq!(uncertain.index_etag.is_some(), cancel_during_write);
            assert!(matches!(
                database.operation_status(plan.operation_id).unwrap().status,
                operation::OperationStatus::RecoveryRequired
            ));
            {
                let objects = object_map.lock().unwrap();
                assert_eq!(objects.len(), 2);
                assert_eq!(
                    RemoteIndex::decode(&objects["/dav/agent-dock.index.json"].0).unwrap(),
                    plan.next
                );
                assert_eq!(
                    objects[&format!(
                        "/dav/agent-dock.snapshot.{}.adsn.zip",
                        plan.next.snapshot_id
                    )]
                        .0,
                    ARCHIVE
                );
            }
            assert_eq!(
                run(database.clone(), &fixture, &plan, &root.paths)
                    .await
                    .stage,
                PublicationStage::Completed
            );
            assert_eq!(
                fixture
                    .request_list
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|request| request.method == "PUT")
                    .count(),
                2
            );
        }
    });
}
