use super::*;
use crate::{
    application::{
        portable_export_service::{PortableExportRuntime, PortableExportService},
        portable_snapshot_service::PortableSnapshotService,
        s3_snapshot_service::S3SnapshotService,
        snapshot_upload_service::{SnapshotUploadService as Service, UploadConnection},
    },
    domain::{operation::OperationStatus, remote_index::*, snapshot_read::*, snapshot_upload::*},
    platform::sync_archive,
};
use crate::{
    domain::remote_index::WebdavEtag,
    sync::{s3::S3ObjectKey, webdav::PublishCondition},
};
use base64::Engine;
use sha2::{Digest, Sha256};

fn written() -> Reply {
    Reply {
        header_list: vec![("etag", "\"written\"")],
        ..Reply::new(200, b"")
    }
}

#[test]
fn s3_delete_archive_uses_strong_etag_without_retry_or_index_scope() {
    tauri::async_runtime::block_on(async {
        let fixture = HttpFixture::start().await;
        let archive_id = Uuid::new_v4();
        fixture.enqueue(Reply::new(204, b""));
        tokio::time::timeout(
            std::time::Duration::from_secs(8),
            fixture.transport().delete_object(
                &fixture.connection(true, "dock/中文 空间", true),
                &S3ObjectKey::Snapshot {
                    snapshot_id: archive_id,
                    expected_size: 321,
                },
                &WebdavEtag::parse("\"archive-etag\"").unwrap(),
                &CancellationToken::new(),
            ),
        )
        .await
        .expect("S3 删除测试超时")
        .unwrap();
        let request_list = fixture.request_list.lock().unwrap();
        assert_eq!(request_list.len(), 1);
        let request = &request_list[0];
        assert_eq!(request.method, "DELETE");
        assert!(request.body.is_empty());
        assert!(request.uri.ends_with(&format!(
            "agent-dock.snapshot.{archive_id}.adsn.zip?x-id=DeleteObject"
        )));
        assert_eq!(request.header_map["if-match"], "\"archive-etag\"");
        assert!(
            request.header_map["authorization"]
                .to_str()
                .unwrap()
                .contains("if-match")
        );
        drop(request_list);

        fixture.enqueue(Reply::new(
            412,
            b"<Error><Code>PreconditionFailed</Code></Error>",
        ));
        let error = fixture
            .transport()
            .delete_object(
                &fixture.connection(true, "", false),
                &S3ObjectKey::Snapshot {
                    snapshot_id: archive_id,
                    expected_size: 321,
                },
                &WebdavEtag::parse("\"stale-etag\"").unwrap(),
                &CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert!(matches!(error.error.code, ErrorCode::Conflict));

        let error = fixture
            .transport()
            .delete_object(
                &fixture.connection(true, "", false),
                &S3ObjectKey::Index,
                &WebdavEtag::parse("\"index-etag\"").unwrap(),
                &CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert!(matches!(error.error.code, ErrorCode::InvalidInput));
        assert_eq!(fixture.request_list.lock().unwrap().len(), 2);
    });
}

#[test]
fn s3_upload_sdk_signs_conditional_create_and_replace_without_streaming_encoding() {
    tauri::async_runtime::block_on(async {
        let fixture = HttpFixture::start().await;
        for path_style in [true, false] {
            for condition in [
                PublishCondition::Create,
                PublishCondition::Replace(WebdavEtag::parse("\"base\"").unwrap()),
            ] {
                fixture.enqueue(written());
                let bytes = index().encode().unwrap();
                let size = bytes.len();
                let sha = base64::engine::general_purpose::STANDARD.encode(Sha256::digest(&bytes));
                fixture
                    .transport()
                    .put_object(
                        &fixture.connection(path_style, "dock/中文 空间", true),
                        &S3ObjectKey::Index,
                        bytes,
                        condition,
                        &CancellationToken::new(),
                    )
                    .await
                    .unwrap();
                let request_list = fixture.request_list.lock().unwrap();
                let request = request_list.last().unwrap();
                assert_eq!(request.method, "PUT");
                assert!(
                    request
                        .uri
                        .ends_with("agent-dock.index.json?x-id=PutObject")
                );
                assert_eq!(request.uri.starts_with("/fixture-bucket/"), path_style);
                assert_eq!(request.body.len(), size);
                assert_eq!(request.header_map["content-length"], size.to_string());
                assert_eq!(request.header_map["x-amz-checksum-sha256"], sha);
                assert!(!request.header_map.contains_key("content-encoding"));
                assert!(!request.header_map.contains_key("transfer-encoding"));
                let auth = request.header_map["authorization"].to_str().unwrap();
                assert!(auth.starts_with("AWS4-HMAC-SHA256 "));
                assert!(auth.contains(if request_list.len() % 2 == 1 {
                    "if-none-match"
                } else {
                    "if-match"
                }));
                assert!(auth.contains("x-amz-checksum-sha256"));
                assert_eq!(
                    request.header_map["x-amz-security-token"],
                    "fixture-session-token"
                );
            }
        }
        assert_eq!(fixture.request_list.lock().unwrap().len(), 4);
    });
}

fn absent() -> Reply {
    Reply::new(404, b"<Error><Code>NoSuchKey</Code></Error>")
}
fn with_etag(bytes: &[u8], etag: &'static str) -> Reply {
    Reply {
        header_list: vec![("etag", etag)],
        ..Reply::new(200, bytes)
    }
}

struct UploadFixture {
    database: Arc<Database>,
    store: Arc<MemoryCredentialStore>,
    http: HttpFixture,
    request: SnapshotUploadRequest,
}
impl UploadFixture {
    async fn new(root: &TestRoot, replace: bool) -> Self {
        let (database, store) = crate::tests::portable_export::fixture(root);
        let http = HttpFixture::start().await;
        let target = create_target(&database, &store, &http, b"fixture-s3-secret");
        let local = PortableExportService::review(
            &database,
            &root.paths,
            &store,
            PortableExportRuntime::default()
                .reserve(Uuid::new_v4())
                .unwrap(),
        )
        .unwrap();
        let source = SnapshotRequest {
            operation_id: Uuid::new_v4(),
            target_id: target.target_id,
            expected_revision: target.revision,
            confirm: true,
        };
        let prepared = S3SnapshotService::prepare(&database, &store, &source, None).unwrap();
        http.enqueue(if replace {
            with_etag(&index().encode().unwrap(), "\"base\"")
        } else {
            absent()
        });
        let database = Arc::new(database);
        let store = Arc::new(store);
        let review = S3SnapshotService::review(
            database.clone(),
            store.clone(),
            http.transport(),
            source.clone(),
            prepared.connection,
        )
        .await
        .unwrap();
        let request = SnapshotUploadRequest {
            remote: SnapshotDownloadRequest {
                source: SnapshotRequest {
                    operation_id: Uuid::new_v4(),
                    ..source
                },
                review_operation_id: review.operation_id,
                expected_head_sha256: review.head_sha256,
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
    fn prepare(&self, root: &TestRoot) -> Result<Option<UploadConnection>, CommandError> {
        Service::prepare_for(
            &self.database,
            &root.paths,
            self.store.as_ref(),
            PortableExportRuntime::default().reserve(self.id()).unwrap(),
            &self.request,
            SnapshotReadKind::S3,
        )
    }
    fn id(&self) -> Uuid {
        self.request.remote.source.operation_id
    }
    fn view(&self) -> SnapshotUploadView {
        self.database
            .snapshot_upload_view(self.id(), SnapshotReadKind::S3)
            .unwrap()
    }
    fn plan(&self) -> RemotePublicationPlan {
        self.view().publication.unwrap().plan
    }
    fn enqueue_base(&self) {
        self.http.enqueue(if let Some(head) = self.plan().base {
            with_etag(&head.index.encode().unwrap(), "\"base\"")
        } else {
            absent()
        });
    }
    fn enqueue_upload(&self, root: &TestRoot) {
        let plan = self.plan();
        let archive = sync_archive::read(&root.paths, &plan).unwrap();
        self.enqueue_base();
        self.http.enqueue(absent());
        self.http.enqueue(with_etag(b"", "\"archive\""));
        self.http.enqueue(with_etag(b"", "\"published\""));
        self.http
            .enqueue(with_etag(&plan.next.encode().unwrap(), "\"published\""));
        self.http.enqueue(with_etag(&archive, "\"archive\""));
    }
    async fn run(&self, root: &TestRoot) -> Result<SnapshotUploadView, CommandError> {
        let prepared = Service::resume_prepare_for(
            &self.database,
            &root.paths,
            self.store.as_ref(),
            self.id(),
            SnapshotReadKind::S3,
        )?;
        let Some(UploadConnection::S3(connection)) = prepared else {
            return Ok(self.view());
        };
        Service::run_s3(
            self.database.clone(),
            &root.paths,
            self.store.clone(),
            &self.http.transport(),
            &connection,
            self.id(),
        )
        .await
    }
}

#[test]
fn s3_upload_full_archive_creates_and_replaces_index_and_keeps_protocol_history_separate() {
    tauri::async_runtime::block_on(async {
        for replace in [false, true] {
            let root = TestRoot::new();
            let fixture = UploadFixture::new(&root, replace).await;
            assert!(fixture.prepare(&root).unwrap().is_some());
            let plan = fixture.plan();
            assert_eq!(plan.next.revision, if replace { 2 } else { 1 });
            fixture.enqueue_upload(&root);
            let view = fixture.run(&root).await.unwrap();
            assert!(matches!(view.status.status, OperationStatus::Completed));
            assert!(view.protocol == SnapshotReadKind::S3);
            assert_eq!(view.publication.unwrap().stage, PublicationStage::Completed);
            let request_list = fixture.http.request_list.lock().unwrap();
            assert_eq!(request_list.len(), 7);
            let archive = &request_list[3];
            let index = &request_list[4];
            assert_eq!(archive.method, "PUT");
            assert_eq!(archive.header_map["if-none-match"], "*");
            plan.verify_archive(&archive.body).unwrap();
            let (_, content) = PortableSnapshotService::decode(
                &archive.body,
                &plan.next.archive_sha256,
                &CancellationToken::new(),
            )
            .unwrap();
            assert_eq!(content.resource_map.len(), 2);
            assert_eq!(content.snapshot.provider_list.len(), 1);
            assert_eq!(RemoteIndex::decode(&index.body).unwrap(), plan.next);
            assert_eq!(
                index.header_map[if replace { "if-match" } else { "if-none-match" }],
                if replace { "\"base\"" } else { "*" }
            );
            assert!(request_list[5].header_map.contains_key("if-match"));
            drop(request_list);
            assert!(fixture.prepare(&root).unwrap().is_none());
            assert!(fixture.database.webdav_upload_view(fixture.id()).is_err());
            assert!(
                fixture
                    .database
                    .pending_webdav_uploads()
                    .unwrap()
                    .is_empty()
            );
            let page = fixture.database.sync_archive_page(None, 20).unwrap();
            assert_eq!(page.item_list.len(), 1);
            assert!(page.item_list[0].can_cleanup);
            assert_eq!(fixture.http.request_list.lock().unwrap().len(), 7);
            let cursor: String = fixture
                .database
                .connection
                .lock()
                .unwrap()
                .query_row(
                    "SELECT cursor_json FROM operations WHERE operation_id=?1",
                    [fixture.id().to_string()],
                    |row| row.get(0),
                )
                .unwrap();
            assert!(cursor.contains("s3_publish"));
            assert!(!cursor.contains("fixture-s3-secret"));
            assert!(!cursor.contains("opaque-export-fixture-credential"));
            assert!(!cursor.contains(&root.paths.executable_dir.to_string_lossy().to_string()));
        }
    });
}

#[test]
fn s3_upload_stale_or_unconfirmed_reviews_and_changed_local_content_never_put() {
    tauri::async_runtime::block_on(async {
        for scenario in [
            "revision",
            "confirm",
            "content-confirm",
            "replace",
            "hash",
            "review",
            "expired",
            "local",
            "protocol",
        ] {
            let root = TestRoot::new();
            let mut fixture = UploadFixture::new(&root, false).await;
            match scenario {
                "revision" => fixture.request.remote.source.expected_revision += 1,
                "confirm" => fixture.request.remote.source.confirm = false,
                "content-confirm" => fixture.request.confirm_no_embedded_credentials = false,
                "replace" => fixture.request.confirm_replace_remote = false,
                "hash" => fixture.request.remote.expected_head_sha256 = "a".repeat(64),
                "review" => fixture.request.remote.review_operation_id = Uuid::new_v4(),
                "expired" => {
                    fixture.database.connection.lock().unwrap().execute("UPDATE operations SET cursor_json=json_set(cursor_json,'$.review.expiresAt',1) WHERE operation_id=?1",[fixture.request.remote.review_operation_id.to_string()]).unwrap();
                }
                "local" => {
                    fixture
                        .database
                        .connection
                        .lock()
                        .unwrap()
                        .execute(
                            "UPDATE prompts SET content='later local change',revision=revision+1",
                            [],
                        )
                        .unwrap();
                }
                "protocol" => {
                    assert!(
                        Service::prepare(
                            &fixture.database,
                            &root.paths,
                            fixture.store.as_ref(),
                            PortableExportRuntime::default()
                                .reserve(fixture.id())
                                .unwrap(),
                            &fixture.request
                        )
                        .is_err()
                    );
                    continue;
                }
                _ => unreachable!(),
            }
            assert!(fixture.prepare(&root).is_err(), "{scenario}");
            assert_eq!(
                fixture.http.request_list.lock().unwrap().len(),
                1,
                "{scenario}"
            );
            assert_eq!(
                std::fs::read_dir(&root.paths.sync_archive_dir)
                    .unwrap()
                    .count(),
                0
            );
        }
    });
}

#[test]
fn s3_upload_archive_unknown_and_conditional_conflicts_resume_by_reading_same_archive() {
    tauri::async_runtime::block_on(async {
        for status in [409, 412, 503] {
            let root = TestRoot::new();
            let fixture = UploadFixture::new(&root, true).await;
            fixture.prepare(&root).unwrap();
            let plan = fixture.plan();
            let bytes = sync_archive::read(&root.paths, &plan).unwrap();
            fixture.enqueue_base();
            fixture.http.enqueue(absent());
            fixture.http.enqueue(Reply::new(
                status,
                b"<Error><Code>ConditionalRequestConflict</Code></Error>",
            ));
            let unknown = fixture.run(&root).await.unwrap();
            assert!(matches!(
                unknown.status.status,
                OperationStatus::RecoveryRequired
            ));
            assert_eq!(fixture.http.request_list.lock().unwrap().len(), 4);
            assert!(unknown.publication.unwrap().archive_write_started);
            assert!(
                fixture
                    .database
                    .pending_snapshot_uploads(SnapshotReadKind::S3)
                    .unwrap()
                    .len()
                    == 1
            );
            assert!(
                fixture
                    .database
                    .pending_webdav_uploads()
                    .unwrap()
                    .is_empty()
            );
            fixture.enqueue_base();
            fixture.http.enqueue(with_etag(&bytes, "\"archive\""));
            fixture.http.enqueue(with_etag(b"", "\"published\""));
            fixture
                .http
                .enqueue(with_etag(&plan.next.encode().unwrap(), "\"published\""));
            fixture.http.enqueue(with_etag(&bytes, "\"archive\""));
            let completed = fixture.run(&root).await.unwrap();
            assert!(matches!(
                completed.status.status,
                OperationStatus::Completed
            ));
            let request_list = fixture.http.request_list.lock().unwrap();
            assert_eq!(
                request_list
                    .iter()
                    .filter(|request| request.method == "PUT" && request.uri.contains("snapshot."))
                    .count(),
                1
            );
            assert_eq!(
                request_list
                    .iter()
                    .filter(|request| request.method == "PUT" && request.uri.contains("index.json"))
                    .count(),
                1
            );
        }
    });
}

#[test]
fn s3_upload_receipt_failure_reopens_database_and_recovers_already_published_without_put() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let fixture = UploadFixture::new(&root, false).await;
        fixture.prepare(&root).unwrap();
        let plan = fixture.plan();
        let bytes = sync_archive::read(&root.paths, &plan).unwrap();
        fixture.database.connection.lock().unwrap().execute_batch("CREATE TEMP TRIGGER reject_s3_receipt BEFORE UPDATE OF status ON operations WHEN NEW.status='completed' AND json_extract(NEW.cursor_json,'$.action')='s3_publish' BEGIN SELECT RAISE(ABORT,'isolated receipt failure'); END;").unwrap();
        fixture.enqueue_upload(&root);
        let unknown = fixture.run(&root).await.unwrap();
        assert!(matches!(
            unknown.status.status,
            OperationStatus::RecoveryRequired
        ));
        let UploadFixture {
            database,
            store,
            http,
            request,
        } = fixture;
        assert_eq!(Arc::strong_count(&database), 1);
        drop(database);
        let fixture = UploadFixture {
            database: Arc::new(Database::open(&root.paths).unwrap()),
            store,
            http,
            request,
        };
        assert_eq!(fixture.database.recover_remote_publications().unwrap(), 0);
        fixture.database.connection.lock().unwrap().execute("UPDATE prompts SET content='new local content is not uploaded',revision=revision+1",[]).unwrap();
        fixture
            .http
            .enqueue(with_etag(&plan.next.encode().unwrap(), "\"published\""));
        fixture.http.enqueue(with_etag(&bytes, "\"archive\""));
        let completed = fixture.run(&root).await.unwrap();
        assert!(matches!(
            completed.status.status,
            OperationStatus::Completed
        ));
        let request_list = fixture.http.request_list.lock().unwrap();
        assert_eq!(request_list.len(), 9);
        assert!(
            request_list[7..]
                .iter()
                .all(|request| request.method == "GET")
        );
    });
}

#[test]
fn s3_upload_cancel_before_network_and_changed_head_do_not_publish() {
    tauri::async_runtime::block_on(async {
        for cancel in [true, false] {
            let root = TestRoot::new();
            let fixture = UploadFixture::new(&root, false).await;
            fixture.prepare(&root).unwrap();
            if cancel {
                fixture
                    .database
                    .request_operation_cancel(fixture.id())
                    .unwrap();
            } else {
                fixture
                    .http
                    .enqueue(with_etag(&index().encode().unwrap(), "\"other\""));
            }
            let view = fixture.run(&root).await.unwrap();
            assert!(matches!(
                (&view.status.status, cancel),
                (OperationStatus::Cancelled, true) | (OperationStatus::Failed, false)
            ));
            assert_eq!(
                fixture.http.request_list.lock().unwrap().len(),
                if cancel { 1 } else { 2 }
            );
            assert!(!view.publication.unwrap().archive_write_started);
        }
    });
}

#[test]
fn s3_upload_transport_rejects_invalid_inputs_and_never_retries_ambiguous_writes() {
    tauri::async_runtime::block_on(async {
        let fixture = HttpFixture::start().await;
        let transport = fixture.transport();
        let connection = fixture.connection(true, "dock", false);
        let archive = S3ObjectKey::Snapshot {
            snapshot_id: Uuid::new_v4(),
            expected_size: 4,
        };
        assert!(
            transport
                .put_object(
                    &connection,
                    &archive,
                    vec![0; 3],
                    PublishCondition::Create,
                    &CancellationToken::new()
                )
                .await
                .is_err()
        );
        assert!(
            transport
                .put_object(
                    &connection,
                    &archive,
                    vec![0; 4],
                    PublishCondition::Replace(WebdavEtag::parse("\"base\"").unwrap()),
                    &CancellationToken::new()
                )
                .await
                .is_err()
        );
        assert!(
            transport
                .put_object(
                    &connection,
                    &S3ObjectKey::Index,
                    b"{}".to_vec(),
                    PublishCondition::Create,
                    &CancellationToken::new()
                )
                .await
                .is_err()
        );
        let cancel = CancellationToken::new();
        cancel.cancel();
        assert!(
            transport
                .put_object(
                    &connection,
                    &archive,
                    vec![0; 4],
                    PublishCondition::Create,
                    &cancel
                )
                .await
                .is_err()
        );
        assert!(fixture.request_list.lock().unwrap().is_empty());
        for reply in [Reply::new(200,b""),with_etag(b"","W/\"weak\""),Reply::new(301,b""),Reply::new(403,b"<Error><Code>AccessDenied</Code><Message>fixture-signing-secret</Message></Error>"),Reply::new(409,b"<Error><Code>ConditionalRequestConflict</Code></Error>"),Reply::new(412,b"<Error><Code>PreconditionFailed</Code></Error>")] {
            fixture.enqueue(reply);let failure=transport.put_object(&connection,&archive,vec![0;4],PublishCondition::Create,&CancellationToken::new()).await.err().unwrap();
            assert!(failure.remote_may_have_changed);assert!(!failure.error.message.contains("fixture-signing-secret"));
        }
        assert_eq!(fixture.request_list.lock().unwrap().len(), 6);
        fixture.enqueue(Reply {
            hang: true,
            ..Reply::new(200, b"")
        });
        let transport = S3Transport::for_http_test(fixture.address, Duration::from_millis(100));
        let failure = transport
            .put_object(
                &connection,
                &archive,
                vec![0; 4],
                PublishCondition::Create,
                &CancellationToken::new(),
            )
            .await
            .err()
            .unwrap();
        assert!(failure.remote_may_have_changed);
        assert!(matches!(failure.error.code, ErrorCode::UpstreamTimeout));
        assert_eq!(fixture.request_list.lock().unwrap().len(), 7);
    });
}

#[test]
fn s3_upload_interrupted_index_put_reopens_and_only_reads_already_committed_objects() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let fixture = UploadFixture::new(&root, false).await;
        let Some(UploadConnection::S3(connection)) = fixture.prepare(&root).unwrap() else {
            panic!("需要 S3 连接")
        };
        let plan = fixture.plan();
        let bytes = sync_archive::read(&root.paths, &plan).unwrap();
        fixture.enqueue_base();
        fixture.http.enqueue(absent());
        fixture.http.enqueue(with_etag(b"", "\"archive\""));
        fixture.http.enqueue(Reply {
            hang: true,
            ..with_etag(b"", "\"published\"")
        });
        let (database, store, transport, paths, id) = (
            fixture.database.clone(),
            fixture.store.clone(),
            fixture.http.transport(),
            root.paths.clone(),
            fixture.id(),
        );
        let task = tokio::spawn(async move {
            Service::run_s3(database, &paths, store, &transport, &connection, id).await
        });
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if fixture.http.request_list.lock().unwrap().len() >= 5 {
                    break;
                }
                fixture.http.received.notified().await;
            }
        })
        .await
        .unwrap();
        let pending = fixture.view();
        assert!(!pending.status.cancellable);
        assert!(pending.publication.unwrap().index_write_started);
        task.abort();
        assert!(matches!(task.await, Err(error) if error.is_cancelled()));
        let UploadFixture {
            database,
            store,
            http,
            request,
        } = fixture;
        assert_eq!(Arc::strong_count(&database), 1);
        drop(database);
        let fixture = UploadFixture {
            database: Arc::new(Database::open(&root.paths).unwrap()),
            store,
            http,
            request,
        };
        assert_eq!(fixture.database.recover_remote_publications().unwrap(), 1);
        assert_eq!(fixture.database.recover_remote_publications().unwrap(), 0);
        fixture
            .http
            .enqueue(with_etag(&plan.next.encode().unwrap(), "\"published\""));
        fixture.http.enqueue(with_etag(&bytes, "\"archive\""));
        let completed = fixture.run(&root).await.unwrap();
        assert!(matches!(
            completed.status.status,
            OperationStatus::Completed
        ));
        let request_list = fixture.http.request_list.lock().unwrap();
        assert_eq!(request_list.len(), 7);
        assert!(
            request_list[5..]
                .iter()
                .all(|request| request.method == "GET")
        );
    });
}

#[test]
fn s3_upload_rechecks_current_secret_before_persisting_remote_base_or_archive() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let fixture = UploadFixture::new(&root, true).await;
        let (target, _) = fixture
            .database
            .sync_target_record(fixture.request.remote.source.target_id)
            .unwrap();
        let reference = &target
            .credential_ref_list
            .iter()
            .find(|item| item.slot == "secret_access_key")
            .unwrap()
            .reference;
        fixture
            .store
            .set(reference, &SecretValue::new(b"\"base\"".to_vec()))
            .unwrap();
        assert!(fixture.prepare(&root).is_err());
        let view = fixture.view();
        assert!(matches!(view.status.status, OperationStatus::Failed));
        assert!(view.publication.is_none());
        let cursor: String = fixture
            .database
            .connection
            .lock()
            .unwrap()
            .query_row(
                "SELECT cursor_json FROM operations WHERE operation_id=?1",
                [fixture.id().to_string()],
                |row| row.get(0),
            )
            .unwrap();
        assert!(!cursor.contains("base"));
        assert_eq!(
            std::fs::read_dir(&root.paths.sync_archive_dir)
                .unwrap()
                .count(),
            0
        );
        assert_eq!(fixture.http.request_list.lock().unwrap().len(), 1);
    });
}
