use super::*;
use crate::{
    application::{
        portable_execution_service::PortableExecutionService,
        portable_preview_service::{PortablePreviewService, PortablePreviewStore},
        portable_snapshot_service::{PortableSnapshotArchive, PortableSnapshotService},
        webdav_snapshot_service::{WebdavSnapshotPrepared, WebdavSnapshotService as Service},
    },
    domain::{
        portable_execution::PortableImportExecuteRequest,
        portable_import::{PortableImportChoice, PortableImportPlanRequest},
        portable_preview::{PortablePreviewInput, fingerprint},
        remote_index::RemoteIndex,
        webdav_snapshot::*,
    },
};

mod pull;

struct SnapshotFixture {
    database: Arc<Database>,
    store: Arc<MemoryCredentialStore>,
    http: HttpFixture,
    source: WebdavSnapshotRequest,
    archive: PortableSnapshotArchive,
    index: RemoteIndex,
}
impl SnapshotFixture {
    async fn new(root: &TestRoot, unsafe_content: bool) -> Self {
        let (database, store) = crate::tests::portable_export::fixture(root);
        let mut content = crate::tests::portable_snapshot::capture(&database, root);
        content.snapshot.prompt_list[0].content = if unsafe_content {
            "api_key=unsafe-remote-material"
        } else {
            "远端真实快照正文"
        }
        .into();
        content.snapshot.prompt_list[0].content_hash = crate::platform::filesystem::sha256_bytes(
            content.snapshot.prompt_list[0].content.as_bytes(),
        );
        let archive = PortableSnapshotService::encode(&content, &CancellationToken::new()).unwrap();
        let http = HttpFixture::start().await;
        let (_, target) = create_probe_target(&database, &http);
        let source = WebdavSnapshotRequest {
            operation_id: Uuid::new_v4(),
            target_id: target.target_id,
            expected_revision: target.expected_revision,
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
        source: &WebdavSnapshotRequest,
        download: Option<&WebdavSnapshotDownloadRequest>,
    ) -> Result<WebdavSnapshotPrepared, CommandError> {
        let mut prepared = Service::prepare(&self.database, self.store.as_ref(), source, download)?;
        prepared.connection = WebdavConnection::for_http_test(
            &format!("https://dav.example.test:{}/dav/", self.http.address.port()),
            WebdavAuth::None,
            "",
            None,
        );
        Ok(prepared)
    }
    async fn review(&self) -> WebdavSnapshotReview {
        self.http.enqueue(Reply::new(
            StatusCode::OK,
            Some("\"head\""),
            &self.index.encode().unwrap(),
        ));
        let prepared = self.prepare(&self.source, None).unwrap();
        Service::review(
            self.database.clone(),
            self.store.clone(),
            Arc::new(self.http.transport()),
            self.source.clone(),
            prepared.connection,
        )
        .await
        .unwrap()
    }
    fn download_request(&self, review: &WebdavSnapshotReview) -> WebdavSnapshotDownloadRequest {
        WebdavSnapshotDownloadRequest {
            source: WebdavSnapshotRequest {
                operation_id: Uuid::new_v4(),
                ..self.source.clone()
            },
            review_operation_id: review.operation_id,
            expected_head_sha256: review.head_sha256.clone(),
        }
    }
    fn enqueue_download(&self) {
        self.http.enqueue(Reply::new(
            StatusCode::OK,
            Some("\"head\""),
            &self.index.encode().unwrap(),
        ));
        self.http.enqueue(Reply::new(
            StatusCode::OK,
            Some("\"archive\""),
            &self.archive.archive,
        ));
        self.http.enqueue(Reply::new(
            StatusCode::OK,
            Some("\"head\""),
            &self.index.encode().unwrap(),
        ));
    }
    async fn download(
        &self,
        request: WebdavSnapshotDownloadRequest,
    ) -> Result<Vec<u8>, CommandError> {
        let prepared = self.prepare(&request.source, Some(&request))?;
        Service::download(
            self.database.clone(),
            self.store.clone(),
            Arc::new(self.http.transport()),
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
    fn cursor(&self, id: Uuid) -> String {
        self.database
            .connection
            .lock()
            .unwrap()
            .query_row(
                "SELECT cursor_json FROM operations WHERE operation_id=?1",
                [id.to_string()],
                |row| row.get(0),
            )
            .unwrap()
    }
}

#[test]
fn webdav_snapshot_real_http_archive_enters_preview_review_and_joint_import() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let fixture = SnapshotFixture::new(&root, false).await;
        let before = fingerprint(&fixture.database.collect_portable_metadata().unwrap()).unwrap();
        let review = fixture.review().await;
        let request = fixture.download_request(&review);
        fixture.enqueue_download();
        let bytes = fixture.download(request.clone()).await.unwrap();
        assert_eq!(bytes, fixture.archive.archive);
        assert_eq!(fixture.status(request.source.operation_id), "completed");
        assert_eq!(
            before,
            fingerprint(&fixture.database.collect_portable_metadata().unwrap()).unwrap()
        );
        let cursor = fixture.cursor(request.source.operation_id);
        assert!(!cursor.contains("远端真实快照正文"));
        assert!(!cursor.contains(&root.paths.executable_dir.to_string_lossy().to_string()));
        let requests = fixture.http.request_list.lock().unwrap();
        assert_eq!(requests.len(), 4);
        assert!(requests.iter().all(|request| request.method == "GET"));
        assert_eq!(requests[1].header_map["if-match"], "\"head\"");
        assert_eq!(requests[3].header_map["if-match"], "\"head\"");
        assert!(
            requests[2]
                .path
                .contains(&fixture.archive.snapshot_id.to_string())
        );
        drop(requests);
        assert!(matches!(
            fixture.download(request.clone()).await.unwrap_err().code,
            ErrorCode::OperationIdConflict
        ));
        assert_eq!(fixture.http.request_list.lock().unwrap().len(), 4);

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
        let execute = PortableImportExecuteRequest {
            operation_id: Uuid::new_v4(),
            plan,
            review_sha256: review.review_sha256,
            credential_owner_set: review.credential_owner_set,
            project_directory_map: review.project_directory_map,
            accept_unlinked_credentials: true,
            remote_source: Some(crate::domain::portable_execution::RemoteImportSource {
                protocol: crate::domain::snapshot_read::SnapshotReadKind::Webdav,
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
            &execute,
            &bytes,
            &CancellationToken::new(),
        )
        .unwrap();
        assert!(committed.receipt.is_some());
        assert_eq!(
            fingerprint(&committed.remote_source).unwrap(),
            fingerprint(&execute.remote_source).unwrap()
        );
        assert_eq!(
            fixture
                .database
                .collect_portable_metadata()
                .unwrap()
                .prompt_list[0]
                .content,
            "远端真实快照正文"
        );
    });
}

#[test]
fn webdav_snapshot_empty_remote_and_weak_etag_cannot_download() {
    tauri::async_runtime::block_on(async {
        for weak in [false, true] {
            let root = TestRoot::new();
            let fixture = SnapshotFixture::new(&root, false).await;
            let prepared = fixture.prepare(&fixture.source, None).unwrap();
            fixture.http.enqueue(if weak {
                Reply::new(
                    StatusCode::OK,
                    Some("W/\"weak\""),
                    &fixture.index.encode().unwrap(),
                )
            } else {
                Reply::new(StatusCode::NOT_FOUND, None, b"")
            });
            let result = Service::review(
                fixture.database.clone(),
                fixture.store.clone(),
                Arc::new(fixture.http.transport()),
                fixture.source.clone(),
                prepared.connection,
            )
            .await;
            if weak {
                assert!(result.is_err());
                assert_eq!(fixture.status(fixture.source.operation_id), "failed");
            } else {
                let review = result.unwrap();
                assert!(review.head.is_none());
                assert!(
                    fixture
                        .download(fixture.download_request(&review))
                        .await
                        .is_err()
                );
            }
            assert_eq!(fixture.http.request_list.lock().unwrap().len(), 1);
        }
    });
}

#[test]
fn webdav_snapshot_download_rejects_changed_head_hash_size_manifest_and_unsafe_content() {
    tauri::async_runtime::block_on(async {
        for scenario in [
            "before",
            "after",
            "hash",
            "size",
            "manifest",
            "identity",
            "unsafe",
            "etag_secret",
            "zip_comment",
        ] {
            let root = TestRoot::new();
            let mut fixture = SnapshotFixture::new(&root, scenario == "unsafe").await;
            if scenario == "zip_comment" {
                let mut writer = zip::ZipWriter::new_append(std::io::Cursor::new(
                    fixture.archive.archive.clone(),
                ))
                .unwrap();
                writer.set_comment("api_key=unsafe-remote-comment");
                fixture.archive.archive = writer.finish().unwrap().into_inner();
                fixture.archive.archive_sha256 =
                    crate::platform::filesystem::sha256_bytes(&fixture.archive.archive);
                fixture.index.archive_sha256 = fixture.archive.archive_sha256.clone();
                fixture.index.archive_size = fixture.archive.archive.len() as u64;
                // 清单及所有资源仍有效，拒绝必须来自完整 ZIP 的内容检查。
                PortableSnapshotService::decode(
                    &fixture.archive.archive,
                    &fixture.archive.archive_sha256,
                    &CancellationToken::new(),
                )
                .unwrap();
            }
            if scenario == "manifest" {
                fixture.index.manifest_sha256 = "a".repeat(64);
            }
            if scenario == "identity" {
                fixture.index.snapshot_id = Uuid::new_v4();
            }
            if scenario == "size" {
                fixture.index.archive_size += 1;
            }
            let review = fixture.review().await;
            let request = fixture.download_request(&review);
            if scenario == "before" {
                fixture.http.enqueue(Reply::new(
                    StatusCode::PRECONDITION_FAILED,
                    None,
                    b"remote body must not leak",
                ));
            } else {
                fixture.http.enqueue(Reply::new(
                    StatusCode::OK,
                    Some("\"head\""),
                    &fixture.index.encode().unwrap(),
                ));
                let mut bytes = fixture.archive.archive.clone();
                if scenario == "hash" {
                    bytes[0] ^= 1;
                }
                fixture
                    .http
                    .enqueue(Reply::new(StatusCode::OK, Some("\"archive\""), &bytes));
                fixture.http.enqueue(if scenario == "after" {
                    Reply::new(StatusCode::PRECONDITION_FAILED, None, b"changed")
                } else if scenario == "etag_secret" {
                    Reply::new(
                        StatusCode::OK,
                        Some("\"unexpected\""),
                        &fixture.index.encode().unwrap(),
                    )
                } else {
                    Reply::new(
                        StatusCode::OK,
                        Some("\"head\""),
                        &fixture.index.encode().unwrap(),
                    )
                });
            }
            let before =
                fingerprint(&fixture.database.collect_portable_metadata().unwrap()).unwrap();
            assert!(
                fixture.download(request.clone()).await.is_err(),
                "{scenario}"
            );
            assert_eq!(
                fixture.status(request.source.operation_id),
                "failed",
                "{scenario}"
            );
            assert_eq!(
                before,
                fingerprint(&fixture.database.collect_portable_metadata().unwrap()).unwrap()
            );
            assert!(
                !fixture
                    .cursor(request.source.operation_id)
                    .contains("remote body")
            );
            let next = WebdavSnapshotRequest {
                operation_id: Uuid::new_v4(),
                ..fixture.source.clone()
            };
            assert!(
                fixture.prepare(&next, None).is_ok(),
                "结束后应释放目标锁：{scenario}"
            );
        }
    });
}

#[test]
fn webdav_snapshot_review_binds_target_revision_digest_ttl_and_operation_identity() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let fixture = SnapshotFixture::new(&root, false).await;
        let review = fixture.review().await;
        for scenario in [
            "revision",
            "digest",
            "same_id",
            "other_review",
            "confirm",
            "target",
            "expired",
            "corrupt",
        ] {
            let mut request = fixture.download_request(&review);
            match scenario {
                "revision" => request.source.expected_revision += 1,
                "digest" => request.expected_head_sha256 = "a".repeat(64),
                "same_id" => request.source.operation_id = request.review_operation_id,
                "other_review" => request.review_operation_id = Uuid::new_v4(),
                "confirm" => request.source.confirm = false,
                "target" => request.source.target_id = Uuid::new_v4(),
                "expired" => {
                    fixture.database.connection.lock().unwrap().execute("UPDATE operations SET cursor_json=json_set(cursor_json,'$.review.createdAt',1,'$.review.expiresAt',600001) WHERE operation_id=?1",[review.operation_id.to_string()]).unwrap();
                }
                _ => {
                    fixture.database.connection.lock().unwrap().execute("UPDATE operations SET cursor_json=json_set(cursor_json,'$.review.headSha256',?2) WHERE operation_id=?1",rusqlite::params![review.operation_id.to_string(),"b".repeat(64)]).unwrap();
                }
            }
            assert!(fixture.download(request).await.is_err(), "{scenario}");
        }
        assert_eq!(fixture.http.request_list.lock().unwrap().len(), 1);
    });
}

#[test]
fn webdav_snapshot_cancel_before_download_and_during_http_never_releases_bytes() {
    tauri::async_runtime::block_on(async {
        for in_flight in [false, true] {
            let root = TestRoot::new();
            let fixture = SnapshotFixture::new(&root, false).await;
            let review = fixture.review().await;
            let request = fixture.download_request(&review);
            let prepared = fixture.prepare(&request.source, Some(&request)).unwrap();
            if in_flight {
                let mut reply = Reply::new(
                    StatusCode::OK,
                    Some("\"head\""),
                    &fixture.index.encode().unwrap(),
                );
                reply.hang = true;
                fixture.http.enqueue(reply);
            } else {
                fixture
                    .database
                    .request_operation_cancel(request.source.operation_id)
                    .unwrap();
            }
            let database = fixture.database.clone();
            let store = fixture.store.clone();
            let transport = Arc::new(fixture.http.transport());
            let cloned = request.clone();
            let task = tauri::async_runtime::spawn(async move {
                Service::download(database, store, transport, cloned, prepared).await
            });
            if in_flight {
                while fixture.http.request_list.lock().unwrap().len() < 2 {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                fixture
                    .database
                    .request_operation_cancel(request.source.operation_id)
                    .unwrap();
            }
            let error = task.await.unwrap().unwrap_err();
            assert!(matches!(error.code, ErrorCode::Cancelled));
            assert_eq!(fixture.status(request.source.operation_id), "cancelled");
            let next = WebdavSnapshotRequest {
                operation_id: Uuid::new_v4(),
                ..fixture.source.clone()
            };
            assert!(fixture.prepare(&next, None).is_ok());
        }
    });
}

#[test]
fn webdav_snapshot_active_read_blocks_target_mutations_and_startup_releases_interrupted_read() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let fixture = SnapshotFixture::new(&root, false).await;
        let _prepared = fixture.prepare(&fixture.source, None).unwrap();
        let target = fixture.database.sync_target_list().unwrap().remove(0);
        let request = SyncTargetWriteRequest {
            operation_id: Uuid::new_v4(),
            target_id: target.target_id,
            expected_revision: target.revision,
            name: "changed".into(),
            config: target.config,
            confirm: true,
        };
        assert!(matches!(
            SyncTargetService::save(&fixture.database, &request)
                .unwrap_err()
                .code,
            ErrorCode::OperationInProgress
        ));
        assert_eq!(fixture.database.recover_snapshot_reads().unwrap(), 1);
        assert_eq!(fixture.database.recover_snapshot_reads().unwrap(), 0);
        assert_eq!(fixture.status(fixture.source.operation_id), "failed");
        assert!(SyncTargetService::save(&fixture.database, &request).is_ok());
    });
}

#[test]
fn webdav_snapshot_terminal_commit_failure_drops_bytes_and_is_recoverable() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let fixture = SnapshotFixture::new(&root, false).await;
        let review = fixture.review().await;
        let request = fixture.download_request(&review);
        fixture.enqueue_download();
        fixture.database.connection.lock().unwrap().execute_batch("CREATE TEMP TRIGGER fail_snapshot_finish BEFORE UPDATE OF status ON operations WHEN NEW.status='completed' AND json_extract(NEW.cursor_json,'$.action')='webdav_snapshot_download' BEGIN SELECT RAISE(ABORT,'isolated snapshot receipt failure'); END;").unwrap();
        assert!(fixture.download(request.clone()).await.is_err());
        assert_eq!(fixture.status(request.source.operation_id), "running");
        fixture
            .database
            .connection
            .lock()
            .unwrap()
            .execute_batch("DROP TRIGGER fail_snapshot_finish")
            .unwrap();
        assert_eq!(fixture.database.recover_snapshot_reads().unwrap(), 1);
        assert_eq!(fixture.status(request.source.operation_id), "failed");
        assert!(fixture.download(request).await.is_err());
        assert_eq!(fixture.http.request_list.lock().unwrap().len(), 4);
    });
}

#[test]
fn webdav_snapshot_review_does_not_persist_keychain_values_in_etag() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let fixture = SnapshotFixture::new(&root, false).await;
        let prepared = fixture.prepare(&fixture.source, None).unwrap();
        fixture.http.enqueue(Reply::new(
            StatusCode::OK,
            Some("\"opaque-export-fixture-credential-2048\""),
            &fixture.index.encode().unwrap(),
        ));
        let error = Service::review(
            fixture.database.clone(),
            fixture.store.clone(),
            Arc::new(fixture.http.transport()),
            fixture.source.clone(),
            prepared.connection,
        )
        .await
        .err()
        .unwrap();
        assert!(matches!(error.code, ErrorCode::CredentialConflict));
        assert!(
            !fixture
                .cursor(fixture.source.operation_id)
                .contains("opaque-export-fixture-credential")
        );
    });
}
