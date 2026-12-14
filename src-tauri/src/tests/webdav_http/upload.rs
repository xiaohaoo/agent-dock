use super::*;
mod cleanup;
use crate::{
    application::{
        portable_export_service::{PortableExportRuntime, PortableExportService},
        portable_snapshot_service::PortableSnapshotService,
        webdav_snapshot_service::WebdavSnapshotService,
        webdav_upload_service::WebdavUploadService as Service,
    },
    domain::{remote_index::*, webdav_snapshot::*, webdav_upload::*},
    platform::{filesystem::sha256_bytes, sync_archive},
};

struct UploadFixture {
    database: Arc<Database>,
    store: Arc<MemoryCredentialStore>,
    http: HttpFixture,
    request: WebdavUploadRequest,
}
impl UploadFixture {
    async fn new(root: &TestRoot, replace: bool) -> Self {
        Self::new_with_etag(root, replace, "\"base\"").await
    }
    async fn new_with_etag(root: &TestRoot, replace: bool, etag: &'static str) -> Self {
        let (database, store) = crate::tests::portable_export::fixture(root);
        let database = Arc::new(database);
        let store = Arc::new(store);
        let http = HttpFixture::start().await;
        let (_, target) = create_probe_target(&database, &http);
        let local = PortableExportService::review(
            &database,
            &root.paths,
            store.as_ref(),
            PortableExportRuntime::default()
                .reserve(Uuid::new_v4())
                .unwrap(),
        )
        .unwrap();
        let source = WebdavSnapshotRequest {
            operation_id: Uuid::new_v4(),
            target_id: target.target_id,
            expected_revision: target.expected_revision,
            confirm: true,
        };
        let base = if replace {
            Some(RemoteIndex {
                format: "ADIX/1".into(),
                revision: 1,
                publication_id: Uuid::new_v4(),
                snapshot_id: Uuid::new_v4(),
                manifest_sha256: sha256_bytes(b"old manifest"),
                archive_sha256: sha256_bytes(b"old archive"),
                archive_size: 11,
                published_at: 1,
                previous_index_sha256: None,
            })
        } else {
            None
        };
        let prepared =
            WebdavSnapshotService::prepare(&database, store.as_ref(), &source, None).unwrap();
        drop(prepared.connection);
        http.enqueue(if let Some(base) = &base {
            Reply::new(StatusCode::OK, Some(etag), &base.encode().unwrap())
        } else {
            Reply::new(StatusCode::NOT_FOUND, None, b"")
        });
        let connection = WebdavConnection::for_http_test(
            &format!("https://dav.example.test:{}/dav/", http.address.port()),
            WebdavAuth::None,
            "",
            None,
        );
        let remote = WebdavSnapshotService::review(
            database.clone(),
            store.clone(),
            Arc::new(http.transport()),
            source.clone(),
            connection,
        )
        .await
        .unwrap();
        let request = WebdavUploadRequest {
            remote: WebdavSnapshotDownloadRequest {
                source: WebdavSnapshotRequest {
                    operation_id: Uuid::new_v4(),
                    ..source
                },
                review_operation_id: remote.operation_id,
                expected_head_sha256: remote.head_sha256,
            },
            export_review_operation_id: local.operation_id,
            expected_content_sha256: local.content_sha256,
            confirm_no_embedded_credentials: true,
            confirm_replace_remote: true,
        };
        Self {
            database,
            store,
            http,
            request,
        }
    }
    fn prepare(&self, root: &TestRoot) -> Result<Option<WebdavConnection>, CommandError> {
        Service::prepare(
            &self.database,
            &root.paths,
            self.store.as_ref(),
            PortableExportRuntime::default()
                .reserve(self.request.remote.source.operation_id)
                .unwrap(),
            &self.request,
        )
    }
    fn plan(&self) -> RemotePublicationPlan {
        self.database
            .webdav_upload_view(self.request.remote.source.operation_id)
            .unwrap()
            .publication
            .unwrap()
            .plan
    }
    fn enqueue_upload(&self, root: &TestRoot) {
        let plan = self.plan();
        let archive = sync_archive::read(&root.paths, &plan).unwrap();
        self.http.enqueue(if let Some(base) = &plan.base {
            Reply::new(
                StatusCode::OK,
                Some("\"base\""),
                &base.index.encode().unwrap(),
            )
        } else {
            Reply::new(StatusCode::NOT_FOUND, None, b"")
        });
        self.http
            .enqueue(Reply::new(StatusCode::NOT_FOUND, None, b""));
        self.http
            .enqueue(Reply::new(StatusCode::CREATED, Some("\"archive\""), b""));
        self.http
            .enqueue(Reply::new(StatusCode::CREATED, Some("\"published\""), b""));
        self.http.enqueue(Reply::new(
            StatusCode::OK,
            Some("\"published\""),
            &plan.next.encode().unwrap(),
        ));
        self.http
            .enqueue(Reply::new(StatusCode::OK, Some("\"archive\""), &archive));
    }
    async fn run(&self, root: &TestRoot) -> Result<WebdavUploadView, CommandError> {
        let connection = WebdavConnection::for_http_test(
            &format!("https://dav.example.test:{}/dav/", self.http.address.port()),
            WebdavAuth::None,
            "",
            None,
        );
        Service::run(
            self.database.clone(),
            &root.paths,
            self.store.clone(),
            &self.http.transport(),
            &connection,
            self.request.remote.source.operation_id,
        )
        .await
    }
}

#[test]
fn webdav_upload_real_full_archive_creates_and_replaces_head_after_authorized_review() {
    tauri::async_runtime::block_on(async {
        for replace in [false, true] {
            let root = TestRoot::new();
            let fixture = UploadFixture::new(&root, replace).await;
            assert!(fixture.prepare(&root).unwrap().is_some());
            let plan = fixture.plan();
            assert_eq!(plan.next.revision, if replace { 2 } else { 1 });
            let archive = sync_archive::read(&root.paths, &plan).unwrap();
            fixture.enqueue_upload(&root);
            let completed = fixture.run(&root).await.unwrap();
            assert_eq!(
                completed.publication.unwrap().stage,
                PublicationStage::Completed
            );
            let requests = fixture.http.request_list.lock().unwrap();
            assert_eq!(requests.len(), 7);
            let archive_put = &requests[3];
            let index_put = &requests[4];
            assert_eq!(archive_put.method, "PUT");
            assert_eq!(archive_put.body, archive);
            assert_eq!(archive_put.header_map["if-none-match"], "*");
            assert_eq!(index_put.method, "PUT");
            assert_eq!(RemoteIndex::decode(&index_put.body).unwrap(), plan.next);
            assert_eq!(
                index_put.header_map[if replace { "if-match" } else { "if-none-match" }],
                if replace { "\"base\"" } else { "*" }
            );
            let (_, content) = PortableSnapshotService::decode(
                &archive_put.body,
                &plan.next.archive_sha256,
                &CancellationToken::new(),
            )
            .unwrap();
            assert_eq!(content.resource_map.len(), 2);
            assert_eq!(content.snapshot.provider_list.len(), 1);
            drop(requests);
            let cursor: String = fixture
                .database
                .connection
                .lock()
                .unwrap()
                .query_row(
                    "SELECT cursor_json FROM operations WHERE operation_id=?1",
                    [plan.operation_id.to_string()],
                    |row| row.get(0),
                )
                .unwrap();
            assert!(!cursor.contains("opaque-export-fixture-credential"));
            assert!(!cursor.contains(&root.paths.executable_dir.to_string_lossy().to_string()));
            assert!(!cursor.contains("使用中文"));
            assert!(fixture.prepare(&root).unwrap().is_none());
            assert!(
                Service::resume_prepare(
                    &fixture.database,
                    &root.paths,
                    fixture.store.as_ref(),
                    plan.operation_id
                )
                .unwrap()
                .is_none()
            );
            assert_eq!(fixture.http.request_list.lock().unwrap().len(), 7);
        }
    });
}

#[test]
fn webdav_upload_changed_content_secrets_stale_reviews_and_false_confirmation_never_publish() {
    tauri::async_runtime::block_on(async {
        for scenario in [
            "content", "secret", "head", "digest", "revision", "confirm", "replace", "expired",
        ] {
            let root = TestRoot::new();
            let mut fixture = UploadFixture::new(&root, false).await;
            match scenario {
                "content" | "secret" => {
                    fixture
                        .database
                        .connection
                        .lock()
                        .unwrap()
                        .execute(
                            "UPDATE prompts SET content=?1,revision=revision+1",
                            [if scenario == "secret" {
                                "api_key=unsafe-in-upload"
                            } else {
                                "changed after review"
                            }],
                        )
                        .unwrap();
                }
                "head" => fixture.request.remote.expected_head_sha256 = "b".repeat(64),
                "digest" => fixture.request.expected_content_sha256 = "b".repeat(64),
                "revision" => fixture.request.remote.source.expected_revision += 1,
                "confirm" => fixture.request.confirm_no_embedded_credentials = false,
                "replace" => fixture.request.confirm_replace_remote = false,
                _ => {
                    fixture.database.connection.lock().unwrap().execute("UPDATE operations SET cursor_json=json_set(cursor_json,'$.receipt.summary.createdAt',1,'$.receipt.summary.expiresAt',600001) WHERE operation_id=?1",[fixture.request.export_review_operation_id.to_string()]).unwrap();
                }
            }
            assert!(fixture.prepare(&root).is_err(), "{scenario}");
            assert_eq!(fixture.http.request_list.lock().unwrap().len(), 1);
            assert_eq!(
                fs::read_dir(&root.paths.sync_archive_dir).unwrap().count(),
                0
            );
        }
    });
}

#[test]
fn webdav_upload_remote_conflict_preserves_local_content_and_does_not_put() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let fixture = UploadFixture::new(&root, false).await;
        fixture.prepare(&root).unwrap();
        let mut changed = fixture.plan().next;
        changed.publication_id = Uuid::new_v4();
        fixture.http.enqueue(Reply::new(
            StatusCode::OK,
            Some("\"other\""),
            &changed.encode().unwrap(),
        ));
        let view = fixture.run(&root).await.unwrap();
        assert_eq!(view.publication.unwrap().stage, PublicationStage::Conflict);
        assert!(
            fixture
                .http
                .request_list
                .lock()
                .unwrap()
                .iter()
                .all(|request| request.method == "GET")
        );
        assert!(
            fixture
                .database
                .pending_webdav_uploads()
                .unwrap()
                .is_empty()
        );
    });
}

#[test]
fn webdav_upload_cancel_before_send_and_missing_archive_can_terminate_without_network() {
    tauri::async_runtime::block_on(async {
        for missing in [false, true] {
            let root = TestRoot::new();
            let fixture = UploadFixture::new(&root, false).await;
            fixture.prepare(&root).unwrap();
            let plan = fixture.plan();
            if missing {
                fs::remove_file(
                    root.paths
                        .sync_archive_dir
                        .join(format!("{}.adsn.zip", plan.operation_id)),
                )
                .unwrap();
                assert!(
                    Service::resume_prepare(
                        &fixture.database,
                        &root.paths,
                        fixture.store.as_ref(),
                        plan.operation_id
                    )
                    .is_err()
                );
            }
            fixture
                .database
                .request_operation_cancel(plan.operation_id)
                .unwrap();
            assert!(
                Service::resume_prepare(
                    &fixture.database,
                    &root.paths,
                    fixture.store.as_ref(),
                    plan.operation_id
                )
                .unwrap()
                .is_some()
            );
            let view = fixture.run(&root).await.unwrap();
            assert_eq!(view.publication.unwrap().stage, PublicationStage::Cancelled);
            assert_eq!(fixture.http.request_list.lock().unwrap().len(), 1);
        }
    });
}

#[test]
fn webdav_upload_remote_committed_local_receipt_failure_recovers_without_put_or_recapture() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let fixture = UploadFixture::new(&root, false).await;
        fixture.prepare(&root).unwrap();
        let plan = fixture.plan();
        fixture.enqueue_upload(&root);
        fixture.database.connection.lock().unwrap().execute_batch("CREATE TEMP TRIGGER reject_upload_receipt BEFORE UPDATE OF status ON operations WHEN NEW.status='completed' AND json_extract(NEW.cursor_json,'$.action')='webdav_publish' BEGIN SELECT RAISE(ABORT,'isolated upload receipt failure'); END;").unwrap();
        let interrupted = fixture.run(&root).await.unwrap();
        assert!(matches!(
            interrupted.status.status,
            crate::domain::operation::OperationStatus::RecoveryRequired
        ));
        assert_ne!(
            interrupted.publication.unwrap().stage,
            PublicationStage::Completed
        );
        fixture.database.connection.lock().unwrap().execute_batch("DROP TRIGGER reject_upload_receipt; UPDATE prompts SET content='local changes after frozen upload',revision=revision+1; DELETE FROM operations WHERE json_extract(cursor_json,'$.action') IN ('portable_export_review','webdav_snapshot_review');").unwrap();
        assert!(
            Service::resume_prepare(
                &fixture.database,
                &root.paths,
                fixture.store.as_ref(),
                plan.operation_id
            )
            .unwrap()
            .is_some()
        );
        fixture.http.enqueue(Reply::new(
            StatusCode::OK,
            Some("\"published\""),
            &plan.next.encode().unwrap(),
        ));
        fixture.http.enqueue(Reply::new(
            StatusCode::OK,
            Some("\"archive\""),
            &sync_archive::read(&root.paths, &plan).unwrap(),
        ));
        let completed = fixture.run(&root).await.unwrap();
        assert_eq!(
            completed.publication.unwrap().stage,
            PublicationStage::Completed
        );
        assert!(
            fixture.http.request_list.lock().unwrap()[7..]
                .iter()
                .all(|request| request.method == "GET")
        );
        assert_eq!(
            fixture
                .database
                .collect_portable_metadata()
                .unwrap()
                .prompt_list[0]
                .content,
            "local changes after frozen upload"
        );
    });
}

#[test]
fn webdav_upload_secret_response_etag_is_not_persisted_and_keeps_write_intent() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let fixture = UploadFixture::new(&root, false).await;
        fixture.prepare(&root).unwrap();
        let plan = fixture.plan();
        fixture
            .http
            .enqueue(Reply::new(StatusCode::NOT_FOUND, None, b""));
        fixture
            .http
            .enqueue(Reply::new(StatusCode::NOT_FOUND, None, b""));
        fixture.http.enqueue(Reply::new(
            StatusCode::CREATED,
            Some("\"opaque-export-fixture-credential-2048\""),
            b"",
        ));
        let view = fixture.run(&root).await.unwrap();
        assert!(matches!(
            view.status.status,
            crate::domain::operation::OperationStatus::RecoveryRequired
        ));
        let journal = view.publication.unwrap();
        assert!(journal.archive_write_started);
        assert!(journal.archive_etag.is_none());
        assert!(matches!(
            journal.error_code,
            Some(ErrorCode::CredentialConflict)
        ));
        let cursor: String = fixture
            .database
            .connection
            .lock()
            .unwrap()
            .query_row(
                "SELECT cursor_json FROM operations WHERE operation_id=?1",
                [plan.operation_id.to_string()],
                |row| row.get(0),
            )
            .unwrap();
        assert!(!cursor.contains("opaque-export-fixture-credential"));
        assert_eq!(
            fixture
                .http
                .request_list
                .lock()
                .unwrap()
                .iter()
                .filter(|request| request.method == "PUT")
                .count(),
            1
        );
    });
}

#[test]
fn webdav_upload_rechecks_reviewed_base_against_current_credentials_before_persisting_plan() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let secret = "new-managed-credential-matched-only-in-remote-etag-2048";
        let fixture = UploadFixture::new_with_etag(
            &root,
            true,
            "\"new-managed-credential-matched-only-in-remote-etag-2048\"",
        )
        .await;
        let account: String = fixture
            .database
            .connection
            .lock()
            .unwrap()
            .query_row(
                "SELECT keychain_account FROM provider_credentials LIMIT 1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        // 审查时 ETag 无秘密；之后密钥链值变化，本机内容仍与原审查一致。
        fixture
            .store
            .0
            .lock()
            .unwrap()
            .insert(account, secret.as_bytes().to_vec());
        {
            let guard = fixture.database.credential_write_lock.lock().unwrap();
            let content = crate::application::portable_export_service::capture_checked(
                &fixture.database,
                &root.paths,
                fixture.store.as_ref(),
                &guard,
                &CancellationToken::new(),
            )
            .unwrap();
            assert_eq!(
                crate::application::portable_export_service::content_hash(&content).unwrap(),
                fixture.request.expected_content_sha256
            );
        }
        let error = fixture.prepare(&root).err().unwrap();
        assert!(matches!(error.code, ErrorCode::CredentialConflict));
        let view = fixture
            .database
            .webdav_upload_view(fixture.request.remote.source.operation_id)
            .unwrap();
        assert!(view.publication.is_none());
        assert!(matches!(
            view.status.status,
            crate::domain::operation::OperationStatus::Failed
        ));
        let cursor: String = fixture
            .database
            .connection
            .lock()
            .unwrap()
            .query_row(
                "SELECT cursor_json FROM operations WHERE operation_id=?1",
                [view.operation_id.to_string()],
                |row| row.get(0),
            )
            .unwrap();
        assert!(!cursor.contains(secret));
        assert!(
            serde_json::from_str::<serde_json::Value>(&cursor)
                .unwrap()
                .get("base")
                .is_none()
        );
        assert_eq!(
            fs::read_dir(&root.paths.sync_archive_dir).unwrap().count(),
            0
        );
        assert_eq!(fixture.http.request_list.lock().unwrap().len(), 1);
    });
}

#[test]
fn webdav_upload_interrupted_preparation_reopens_as_failure_and_releases_target() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let fixture = UploadFixture::new(&root, false).await;
        let request = fixture.request.clone();
        fixture.database.webdav_upload_begin(&request).unwrap();
        let target = fixture.database.sync_target_list().unwrap().remove(0);
        let edit = SyncTargetWriteRequest {
            operation_id: Uuid::new_v4(),
            target_id: target.target_id,
            expected_revision: target.revision,
            name: "renamed after recovery".into(),
            config: target.config,
            confirm: true,
        };
        assert!(matches!(
            SyncTargetService::save(&fixture.database, &edit)
                .unwrap_err()
                .code,
            ErrorCode::OperationInProgress
        ));
        drop(fixture);
        let database = Database::open(&root.paths).unwrap();
        assert_eq!(database.recover_webdav_upload_preparations().unwrap(), 1);
        assert_eq!(database.recover_webdav_upload_preparations().unwrap(), 0);
        assert!(matches!(
            database
                .webdav_upload_view(request.remote.source.operation_id)
                .unwrap()
                .status
                .status,
            crate::domain::operation::OperationStatus::Failed
        ));
        assert!(SyncTargetService::save(&database, &edit).is_ok());
    });
}

#[test]
fn webdav_upload_cancel_is_rechecked_in_atomic_promotion_without_creating_archive() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let fixture = UploadFixture::new(&root, false).await;
        let base = fixture
            .database
            .webdav_upload_begin(&fixture.request)
            .unwrap();
        let content = crate::tests::portable_snapshot::capture(&fixture.database, &root);
        let archive = PortableSnapshotService::encode(&content, &CancellationToken::new()).unwrap();
        let id = fixture.request.remote.source.operation_id;
        let plan = RemotePublicationPlan {
            operation_id: id,
            target_id: fixture.request.remote.source.target_id,
            target_revision: fixture.request.remote.source.expected_revision,
            base,
            next: RemoteIndex {
                format: "ADIX/1".into(),
                revision: 1,
                publication_id: id,
                snapshot_id: archive.snapshot_id,
                manifest_sha256: archive.manifest_sha256,
                archive_sha256: archive.archive_sha256,
                archive_size: archive.archive.len() as u64,
                published_at: 1,
                previous_index_sha256: None,
            },
        };
        fixture.database.request_operation_cancel(id).unwrap();
        let error = fixture
            .database
            .webdav_upload_promote(&fixture.request, &plan)
            .err()
            .unwrap();
        assert!(matches!(error.code, ErrorCode::Cancelled));
        fixture
            .database
            .webdav_upload_prepare_failed(id, &error)
            .unwrap();
        let view = fixture.database.webdav_upload_view(id).unwrap();
        assert!(view.publication.is_none());
        assert!(matches!(
            view.status.status,
            crate::domain::operation::OperationStatus::Cancelled
        ));
        assert_eq!(
            fs::read_dir(&root.paths.sync_archive_dir).unwrap().count(),
            0
        );
        assert_eq!(fixture.http.request_list.lock().unwrap().len(), 1);
    });
}
