use super::*;
use crate::{
    application::{
        portable_execution_service::PortableExecutionService,
        portable_preview_service::{PortablePreviewService, PortablePreviewStore},
        portable_snapshot_service::{PortableSnapshotArchive, PortableSnapshotService},
        s3_snapshot_service::{S3SnapshotPrepared, S3SnapshotService as Service},
    },
    domain::{
        portable_execution::PortableImportExecuteRequest,
        portable_import::{PortableImportChoice, PortableImportPlanRequest},
        portable_preview::{PortablePreviewInput, fingerprint},
        snapshot_read::*,
    },
};

mod bidirectional;

struct SnapshotFixture {
    database: Arc<Database>,
    store: Arc<MemoryCredentialStore>,
    http: HttpFixture,
    source: SnapshotRequest,
    archive: PortableSnapshotArchive,
    index: RemoteIndex,
}
impl SnapshotFixture {
    async fn new(root: &TestRoot, unsafe_content: bool) -> Self {
        let (database, store) = crate::tests::portable_export::fixture(root);
        let mut content = crate::tests::portable_snapshot::capture(&database, root);
        content.snapshot.prompt_list[0].content = if unsafe_content {
            "api_key=unsafe-s3-material"
        } else {
            "S3 完整导入正文"
        }
        .into();
        content.snapshot.prompt_list[0].content_hash = crate::platform::filesystem::sha256_bytes(
            content.snapshot.prompt_list[0].content.as_bytes(),
        );
        let archive = PortableSnapshotService::encode(&content, &CancellationToken::new()).unwrap();
        let http = HttpFixture::start().await;
        let target = create_target(&database, &store, &http, b"fixture-s3-secret");
        let source = SnapshotRequest {
            operation_id: Uuid::new_v4(),
            target_id: target.target_id,
            expected_revision: target.revision,
            confirm: true,
        };
        let index = RemoteIndex {
            format: "ADIX/1".into(),
            revision: 1,
            publication_id: Uuid::new_v4(),
            snapshot_id: archive.snapshot_id,
            manifest_sha256: archive.manifest_sha256.clone(),
            archive_sha256: archive.archive_sha256.clone(),
            archive_size: archive.archive.len() as u64,
            published_at: 1,
            previous_index_sha256: None,
        };
        Self {
            database: Arc::new(database),
            store: Arc::new(store),
            http,
            source,
            archive,
            index,
        }
    }
    fn prepare(
        &self,
        source: &SnapshotRequest,
        download: Option<&SnapshotDownloadRequest>,
    ) -> Result<S3SnapshotPrepared, CommandError> {
        Service::prepare(&self.database, self.store.as_ref(), source, download)
    }
    async fn review(&self) -> SnapshotReview {
        self.http
            .enqueue(Reply::index(&self.index.encode().unwrap()));
        let prepared = self.prepare(&self.source, None).unwrap();
        Service::review(
            self.database.clone(),
            self.store.clone(),
            self.http.transport(),
            self.source.clone(),
            prepared.connection,
        )
        .await
        .unwrap()
    }
    fn request(&self, review: &SnapshotReview) -> SnapshotDownloadRequest {
        SnapshotDownloadRequest {
            source: SnapshotRequest {
                operation_id: Uuid::new_v4(),
                ..self.source.clone()
            },
            review_operation_id: review.operation_id,
            expected_head_sha256: review.head_sha256.clone(),
        }
    }
    fn enqueue_download(&self) {
        self.http
            .enqueue(Reply::index(&self.index.encode().unwrap()));
        self.http.enqueue(Reply::index(&self.archive.archive));
        self.http
            .enqueue(Reply::index(&self.index.encode().unwrap()));
    }
    async fn download(&self, request: SnapshotDownloadRequest) -> Result<Vec<u8>, CommandError> {
        let prepared = self.prepare(&request.source, Some(&request))?;
        Service::download(
            self.database.clone(),
            self.store.clone(),
            self.http.transport(),
            request,
            prepared,
        )
        .await
    }
    fn status(&self, id: Uuid) -> String {
        self.database
            .connection
            .lock()
            .unwrap()
            .query_row(
                "SELECT status FROM operations WHERE operation_id=?1",
                [id.to_string()],
                |row| row.get(0),
            )
            .unwrap()
    }
}

#[test]
fn s3_snapshot_real_sdk_download_enters_preview_and_joint_import() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let fixture = SnapshotFixture::new(&root, false).await;
        let before = fingerprint(&fixture.database.collect_portable_metadata().unwrap()).unwrap();
        let review = fixture.review().await;
        let request = fixture.request(&review);
        fixture.enqueue_download();
        let bytes = fixture.download(request.clone()).await.unwrap();
        assert_eq!(bytes, fixture.archive.archive);
        assert_eq!(fixture.status(request.source.operation_id), "completed");
        assert_eq!(
            before,
            fingerprint(&fixture.database.collect_portable_metadata().unwrap()).unwrap()
        );
        let request_list = fixture.http.request_list.lock().unwrap();
        assert_eq!(request_list.len(), 4);
        assert!(request_list.iter().all(|request| {
            request.method == "GET"
                && request.header_map["authorization"]
                    .to_str()
                    .unwrap()
                    .starts_with("AWS4-HMAC-SHA256")
        }));
        for position in [1, 3] {
            assert_eq!(
                request_list[position].header_map["if-match"],
                "\"fixture-etag\""
            );
            assert!(
                request_list[position].header_map["authorization"]
                    .to_str()
                    .unwrap()
                    .contains("if-match")
            );
        }
        assert!(
            request_list[2]
                .uri
                .contains(&fixture.archive.snapshot_id.to_string())
        );
        drop(request_list);
        assert!(matches!(
            fixture.download(request.clone()).await.err().unwrap().code,
            ErrorCode::OperationIdConflict
        ));
        assert_eq!(fixture.http.request_list.lock().unwrap().len(), 4);
        let cursor: String = fixture
            .database
            .connection
            .lock()
            .unwrap()
            .query_row(
                "SELECT cursor_json FROM operations WHERE operation_id=?1",
                [review.operation_id.to_string()],
                |row| row.get(0),
            )
            .unwrap();
        assert!(cursor.contains("s3_snapshot_review"));
        assert!(!cursor.contains("fixture-s3-secret"));
        let previews = PortablePreviewStore::default();
        let input = PortablePreviewInput {
            operation_id: Uuid::new_v4(),
            archive_sha256: fixture.archive.archive_sha256.clone(),
        };
        let preview = PortablePreviewService::run(
            &fixture.database,
            &root.paths,
            previews.reserve(input).unwrap(),
            &bytes,
        )
        .unwrap();
        let (_, incoming) = PortableSnapshotService::decode(
            &bytes,
            &fixture.archive.archive_sha256,
            &CancellationToken::new(),
        )
        .unwrap();
        let local = crate::tests::portable_snapshot::capture(&fixture.database, &root).snapshot;
        let plan = PortableImportPlanRequest {
            preview_operation_id: preview.operation_id,
            archive_sha256: preview.archive_sha256,
            expected_preview_sha256: preview.preview_sha256,
            expected_local_snapshot_sha256: preview.local_snapshot_sha256,
            selection_list: crate::tests::portable_import::selections(
                &incoming.snapshot,
                &local,
                PortableImportChoice::UseIncoming,
            ),
        };
        let review = PortableExecutionService::review(
            &fixture.database,
            &root.paths,
            fixture.store.as_ref(),
            &previews,
            &plan,
            &bytes,
            &CancellationToken::new(),
        )
        .unwrap();
        let request = PortableImportExecuteRequest {
            operation_id: Uuid::new_v4(),
            plan,
            review_sha256: review.review_sha256,
            credential_owner_set: review.credential_owner_set,
            project_directory_map: review.project_directory_map,
            accept_unlinked_credentials: true,
            remote_source: Some(crate::domain::portable_execution::RemoteImportSource {
                protocol: SnapshotReadKind::S3,
                download: request,
                snapshot_id: fixture.archive.snapshot_id,
                manifest_sha256: fixture.archive.manifest_sha256.clone(),
            }),
        };
        let committed = PortableExecutionService::start(
            &fixture.database,
            &root.paths,
            fixture.store.as_ref(),
            &previews,
            &request,
            &bytes,
            &CancellationToken::new(),
        )
        .unwrap();
        assert!(committed.receipt.is_some());
        assert_eq!(
            fingerprint(&committed.remote_source).unwrap(),
            fingerprint(&request.remote_source).unwrap()
        );
        assert_eq!(
            fixture
                .database
                .collect_portable_metadata()
                .unwrap()
                .prompt_list[0]
                .content,
            "S3 完整导入正文"
        );
    });
}

#[test]
fn s3_snapshot_conditional_changes_before_and_after_archive_never_release_bytes() {
    tauri::async_runtime::block_on(async {
        for changed_after in [false, true] {
            for change_kind in 0..3 {
                let root = TestRoot::new();
                let fixture = SnapshotFixture::new(&root, false).await;
                let review = fixture.review().await;
                let request = fixture.request(&review);
                if changed_after {
                    fixture
                        .http
                        .enqueue(Reply::index(&fixture.index.encode().unwrap()));
                    fixture.http.enqueue(Reply::index(&fixture.archive.archive));
                }
                let reply = if change_kind == 1 {
                    Reply {
                        header_list: vec![("etag", "\"changed\"")],
                        ..Reply::new(200, &fixture.index.encode().unwrap())
                    }
                } else if change_kind == 2 {
                    let mut changed = fixture.index.clone();
                    changed.revision = 2;
                    changed.previous_index_sha256 = Some("e".repeat(64));
                    Reply::index(&changed.encode().unwrap())
                } else {
                    Reply::new(412, b"<Error><Code>PreconditionFailed</Code></Error>")
                };
                fixture.http.enqueue(reply);
                assert!(matches!(
                    fixture.download(request.clone()).await.err().unwrap().code,
                    ErrorCode::Conflict
                ));
                assert_eq!(fixture.status(request.source.operation_id), "failed");
                assert_eq!(
                    fixture.http.request_list.lock().unwrap().len(),
                    if changed_after { 4 } else { 2 }
                );
            }
        }
    });
}

#[test]
fn s3_snapshot_corrupted_size_hash_manifest_and_unsafe_content_never_modify_local_state() {
    tauri::async_runtime::block_on(async {
        for mode in 0..5 {
            let root = TestRoot::new();
            let mut fixture = SnapshotFixture::new(&root, mode == 4).await;
            if mode == 0 {
                fixture.index.archive_size += 1;
            }
            if mode == 1 {
                fixture.index.archive_sha256 = "c".repeat(64);
            }
            if mode == 2 {
                fixture.index.manifest_sha256 = "d".repeat(64);
            }
            let review = fixture.review().await;
            let request = fixture.request(&review);
            let before =
                fingerprint(&fixture.database.collect_portable_metadata().unwrap()).unwrap();
            fixture
                .http
                .enqueue(Reply::index(&fixture.index.encode().unwrap()));
            let mut archive = fixture.archive.archive.clone();
            if mode == 3 {
                let last = archive.len() - 1;
                archive[last] ^= 1;
            }
            fixture.http.enqueue(Reply::index(&archive));
            if mode != 0 {
                fixture
                    .http
                    .enqueue(Reply::index(&fixture.index.encode().unwrap()));
            }
            assert!(fixture.download(request.clone()).await.is_err());
            assert_eq!(fixture.status(request.source.operation_id), "failed");
            assert_eq!(
                before,
                fingerprint(&fixture.database.collect_portable_metadata().unwrap()).unwrap()
            );
        }
    });
}

#[test]
fn s3_snapshot_download_preflight_binds_revision_hash_ttl_protocol_and_confirmation() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let fixture = SnapshotFixture::new(&root, false).await;
        let review = fixture.review().await;
        let original = fixture.request(&review);
        for mode in 0..5 {
            let mut request = original.clone();
            request.source.operation_id = Uuid::new_v4();
            match mode {
                0 => request.source.confirm = false,
                1 => request.source.expected_revision += 1,
                2 => request.expected_head_sha256 = "f".repeat(64),
                3 => request.review_operation_id = Uuid::new_v4(),
                _ => {
                    let bad =
                        crate::application::webdav_snapshot_service::WebdavSnapshotService::prepare(
                            &fixture.database,
                            fixture.store.as_ref(),
                            &request.source,
                            Some(&request),
                        );
                    assert!(bad.is_err());
                    continue;
                }
            }
            assert!(fixture.prepare(&request.source, Some(&request)).is_err());
        }
        fixture.database.connection.lock().unwrap().execute("UPDATE operations SET cursor_json=json_set(cursor_json,'$.review.createdAt',0,'$.review.expiresAt',600000) WHERE operation_id=?1",[review.operation_id.to_string()]).unwrap();
        assert!(fixture.prepare(&original.source, Some(&original)).is_err());
        assert_eq!(fixture.http.request_list.lock().unwrap().len(), 1);
    });
}

#[test]
fn s3_snapshot_empty_index_and_cross_protocol_review_cannot_download() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let fixture = SnapshotFixture::new(&root, false).await;
        let prepared = fixture.prepare(&fixture.source, None).unwrap();
        fixture
            .http
            .enqueue(Reply::new(404, b"<Error><Code>NoSuchKey</Code></Error>"));
        let review = Service::review(
            fixture.database.clone(),
            fixture.store.clone(),
            fixture.http.transport(),
            fixture.source.clone(),
            prepared.connection,
        )
        .await
        .unwrap();
        assert!(review.head.is_none());
        let request = fixture.request(&review);
        assert!(fixture.prepare(&request.source, Some(&request)).is_err());
        fixture.database.connection.lock().unwrap().execute("UPDATE operations SET cursor_json=json_set(cursor_json,'$.action','webdav_snapshot_review') WHERE operation_id=?1",[review.operation_id.to_string()]).unwrap();
        assert!(fixture.prepare(&request.source, Some(&request)).is_err());
        assert_eq!(fixture.http.request_list.lock().unwrap().len(), 1);
    });
}

#[test]
fn s3_snapshot_cancel_and_final_receipt_failure_preserve_truthful_state() {
    tauri::async_runtime::block_on(async {
        for cancelled in [false, true] {
            let root = TestRoot::new();
            let fixture = SnapshotFixture::new(&root, false).await;
            let review = fixture.review().await;
            let request = fixture.request(&review);
            let prepared = fixture.prepare(&request.source, Some(&request)).unwrap();
            if cancelled {
                fixture
                    .database
                    .request_operation_cancel(request.source.operation_id)
                    .unwrap();
            } else {
                fixture.database.connection.lock().unwrap().execute_batch("CREATE TEMP TRIGGER fail_s3_download_receipt BEFORE UPDATE OF completed_at ON operations WHEN json_extract(NEW.cursor_json,'$.action')='s3_snapshot_download' BEGIN SELECT RAISE(FAIL,'isolated failure'); END;").unwrap();
                fixture.enqueue_download();
            }
            let outcome = Service::download(
                fixture.database.clone(),
                fixture.store.clone(),
                fixture.http.transport(),
                request.clone(),
                prepared,
            )
            .await;
            assert!(outcome.is_err());
            if cancelled {
                assert_eq!(fixture.status(request.source.operation_id), "cancelled");
                assert_eq!(fixture.http.request_list.lock().unwrap().len(), 1);
            } else {
                assert_eq!(fixture.status(request.source.operation_id), "running");
                let id = request.source.operation_id;
                drop(fixture);
                let reopened = Database::open(&root.paths).unwrap();
                assert_eq!(reopened.recover_snapshot_reads().unwrap(), 1);
                let status: String = reopened
                    .connection
                    .lock()
                    .unwrap()
                    .query_row(
                        "SELECT status FROM operations WHERE operation_id=?1",
                        [id.to_string()],
                        |row| row.get(0),
                    )
                    .unwrap();
                assert_eq!(status, "failed");
                assert_eq!(reopened.recover_snapshot_reads().unwrap(), 0);
            }
        }
    });
}

#[test]
fn s3_snapshot_transport_limits_archive_by_reviewed_size_and_keeps_error_cap() {
    tauri::async_runtime::block_on(async {
        use crate::sync::s3::S3ObjectKey;
        let fixture = HttpFixture::start().await;
        let connection = fixture.connection(true, "dock", false);
        let transport = fixture.transport();
        let id = Uuid::new_v4();
        let payload = vec![b'x'; 1024 * 1024 + 1];
        fixture.enqueue(Reply::index(&payload));
        let object = transport
            .get_object(
                &connection,
                &S3ObjectKey::Snapshot {
                    snapshot_id: id,
                    expected_size: payload.len() as u64,
                },
                None,
                &CancellationToken::new(),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(object.byte_array, payload);
        fixture.enqueue(Reply {
            streaming: true,
            ..Reply::index(b"1234")
        });
        assert!(matches!(
            transport
                .get_object(
                    &connection,
                    &S3ObjectKey::Snapshot {
                        snapshot_id: id,
                        expected_size: 3
                    },
                    None,
                    &CancellationToken::new()
                )
                .await
                .err()
                .unwrap()
                .error
                .code,
            ErrorCode::BodyTooLarge
        ));
        fixture.enqueue(Reply::new(403, &vec![b'x'; 1024 * 1024 + 1]));
        assert!(matches!(
            transport
                .get_object(
                    &connection,
                    &S3ObjectKey::Snapshot {
                        snapshot_id: id,
                        expected_size: 64 * 1024 * 1024
                    },
                    None,
                    &CancellationToken::new()
                )
                .await
                .err()
                .unwrap()
                .error
                .code,
            ErrorCode::BodyTooLarge
        ));
        assert!(
            transport
                .get_object(
                    &connection,
                    &S3ObjectKey::Snapshot {
                        snapshot_id: id,
                        expected_size: 64 * 1024 * 1024 + 1
                    },
                    None,
                    &CancellationToken::new()
                )
                .await
                .is_err()
        );
        assert_eq!(fixture.request_list.lock().unwrap().len(), 3);
    });
}

#[test]
fn s3_snapshot_rechecks_current_credentials_against_review_before_releasing_archive() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let fixture = SnapshotFixture::new(&root, false).await;
        let review = fixture.review().await;
        let request = fixture.request(&review);
        let (target, _) = fixture
            .database
            .sync_target_record(fixture.source.target_id)
            .unwrap();
        let reference = &target
            .credential_ref_list
            .iter()
            .find(|item| item.slot == "secret_access_key")
            .unwrap()
            .reference;
        // 模拟用户在应用外更改密钥链；目标版本没变，下载仍须按当前秘密检查原审查。
        fixture
            .store
            .set(reference, &SecretValue::new(b"fixture-etag".to_vec()))
            .unwrap();
        fixture.enqueue_download();
        assert!(fixture.download(request.clone()).await.is_err());
        assert_eq!(fixture.status(request.source.operation_id), "failed");
        let cursor: String = fixture
            .database
            .connection
            .lock()
            .unwrap()
            .query_row(
                "SELECT cursor_json FROM operations WHERE operation_id=?1",
                [request.source.operation_id.to_string()],
                |row| row.get(0),
            )
            .unwrap();
        assert!(!cursor.contains("fixture-etag"));
    });
}

#[test]
fn s3_snapshot_cancel_during_pending_archive_body_stops_network_and_discards_bytes() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let fixture = SnapshotFixture::new(&root, false).await;
        let review = fixture.review().await;
        let request = fixture.request(&review);
        let prepared = fixture.prepare(&request.source, Some(&request)).unwrap();
        fixture
            .http
            .enqueue(Reply::index(&fixture.index.encode().unwrap()));
        fixture.http.enqueue(Reply {
            hang: true,
            ..Reply::index(b"pending")
        });
        let download = Service::download(
            fixture.database.clone(),
            fixture.store.clone(),
            fixture.http.transport(),
            request.clone(),
            prepared,
        );
        let cancel = async {
            tokio::time::timeout(Duration::from_secs(3), async {
                loop {
                    if fixture.http.request_list.lock().unwrap().len() >= 3 {
                        break;
                    }
                    fixture.http.received.notified().await;
                }
            })
            .await
            .unwrap();
            fixture
                .database
                .request_operation_cancel(request.source.operation_id)
                .unwrap();
        };
        let (outcome, ()) = tokio::join!(download, cancel);
        assert!(matches!(outcome.err().unwrap().code, ErrorCode::Cancelled));
        assert_eq!(fixture.status(request.source.operation_id), "cancelled");
        assert_eq!(fixture.http.request_list.lock().unwrap().len(), 3);
    });
}
