use super::*;
use crate::{
    application::{
        portable_export_service::content_hash,
        sync_preview_service::{PreparedSyncPreview, SyncPreviewService as Service},
    },
    domain::{
        remote_index::RemoteIndex,
        sync::{
            ConflictPolicy, SyncDirection, SyncPreview, SyncPreviewStatus, SyncRequest, SyncTarget,
        },
    },
    sync::s3::S3Transport,
};

struct PreviewFixture {
    database: Arc<Database>,
    store: Arc<MemoryCredentialStore>,
    http: HttpFixture,
    request: SyncRequest,
}

impl PreviewFixture {
    async fn new(root: &TestRoot) -> Self {
        let (database, store) = crate::tests::portable_export::fixture(root);
        let http = HttpFixture::start().await;
        let (_, probe) = create_probe_target(&database, &http);
        Self {
            database: Arc::new(database),
            store: Arc::new(store),
            http,
            request: SyncRequest {
                operation_id: Uuid::new_v4(),
                expected_revision: probe.expected_revision,
                direction: SyncDirection::Push,
                conflict_policy: ConflictPolicy::PreviewOnly,
                target: SyncTarget::Webdav {
                    target_id: probe.target_id,
                },
                snapshot_id: Uuid::new_v4(),
                confirm: true,
            },
        }
    }

    fn prepare(&self, root: &TestRoot, request: &SyncRequest) -> PreparedSyncPreview {
        Service::prepare_local(
            &self.database,
            &root.paths,
            self.store.as_ref(),
            request,
            &CancellationToken::new(),
        )
        .unwrap()
    }

    async fn run(&self, prepared: PreparedSyncPreview) -> Result<SyncPreview, CommandError> {
        Service::run(
            self.database.clone(),
            self.store.clone(),
            prepared,
            Arc::new(self.http.transport()),
            Arc::new(S3Transport::default()),
            CancellationToken::new(),
        )
        .await
    }

    fn index(&self, snapshot_id: Uuid) -> Vec<u8> {
        RemoteIndex {
            format: "ADIX/1".into(),
            revision: 1,
            publication_id: Uuid::new_v4(),
            snapshot_id,
            manifest_sha256: "a".repeat(64),
            archive_sha256: "b".repeat(64),
            archive_size: 1,
            published_at: 1,
            previous_index_sha256: None,
        }
        .encode()
        .unwrap()
    }
}

#[test]
fn sync_preview_empty_remote_and_repeated_capture_have_stable_local_content_hash() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let fixture = PreviewFixture::new(&root).await;
        let expected_hash = content_hash(&crate::tests::portable_snapshot::capture(
            &fixture.database,
            &root,
        ))
        .unwrap();
        for direction in [
            SyncDirection::Push,
            SyncDirection::Pull,
            SyncDirection::Bidirectional,
        ] {
            let request = SyncRequest {
                operation_id: Uuid::new_v4(),
                direction,
                ..fixture.request.clone()
            };
            let prepared = fixture.prepare(&root, &request);
            fixture
                .http
                .enqueue(Reply::new(StatusCode::NOT_FOUND, None, b""));
            let preview = fixture.run(prepared).await.unwrap();
            assert_eq!(preview.status, SyncPreviewStatus::RemoteEmpty);
            assert_eq!(preview.conflict_count, 0);
            assert_eq!(preview.local_content_sha256, expected_hash);
            assert!(preview.manifest_hash.is_none());
            assert!(preview.remote_snapshot_id.is_none());
            assert_eq!(
                fixture
                    .database
                    .sync_status(request.operation_id)
                    .unwrap()
                    .status,
                "completed"
            );
        }
        let request_list = fixture.http.request_list.lock().unwrap();
        assert_eq!(request_list.len(), 3);
        assert!(request_list.iter().all(|request| request.method == "GET"
            && request.path.ends_with("agent-dock.index.json")
            && request.body.is_empty()));
    });
}

#[test]
fn sync_preview_remote_identity_match_never_claims_local_content_is_synchronized() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let fixture = PreviewFixture::new(&root).await;
        for direction in [
            SyncDirection::Push,
            SyncDirection::Pull,
            SyncDirection::Bidirectional,
        ] {
            let request = SyncRequest {
                operation_id: Uuid::new_v4(),
                direction,
                ..fixture.request.clone()
            };
            let prepared = fixture.prepare(&root, &request);
            fixture.http.enqueue(Reply::new(
                StatusCode::OK,
                Some("\"v1\""),
                &fixture.index(request.snapshot_id),
            ));
            let preview = fixture.run(prepared).await.unwrap();
            assert_eq!(preview.status, SyncPreviewStatus::RemoteIdentityMatches);
            assert_eq!(preview.snapshot_id, request.snapshot_id);
            assert_eq!(preview.remote_snapshot_id, Some(request.snapshot_id));
            assert_eq!(preview.conflict_count, 0);
            assert_eq!(preview.manifest_hash, Some("a".repeat(64)));
            assert_eq!(preview.direction, direction);
        }
    });
}

#[test]
fn sync_preview_remote_identity_change_reports_one_index_conflict_for_all_directions() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let fixture = PreviewFixture::new(&root).await;
        for direction in [
            SyncDirection::Push,
            SyncDirection::Pull,
            SyncDirection::Bidirectional,
        ] {
            let request = SyncRequest {
                operation_id: Uuid::new_v4(),
                direction,
                ..fixture.request.clone()
            };
            let prepared = fixture.prepare(&root, &request);
            let remote_id = Uuid::new_v4();
            fixture.http.enqueue(Reply::new(
                StatusCode::OK,
                Some("\"v1\""),
                &fixture.index(remote_id),
            ));
            let preview = fixture.run(prepared).await.unwrap();
            assert_eq!(preview.status, SyncPreviewStatus::ConflictsDetected);
            assert_eq!(preview.conflict_count, 1);
            assert_eq!(preview.remote_snapshot_id, Some(remote_id));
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
    });
}

#[test]
fn sync_preview_webdav_error_and_weak_etag_are_persisted_without_response_body_or_writes() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let fixture = PreviewFixture::new(&root).await;
        for (status, etag, body, code) in [
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                None,
                b"private remote error".to_vec(),
                ErrorCode::UpstreamUnavailable,
            ),
            (
                StatusCode::OK,
                Some("W/\"weak\""),
                fixture.index(fixture.request.snapshot_id),
                ErrorCode::Conflict,
            ),
        ] {
            let request = SyncRequest {
                operation_id: Uuid::new_v4(),
                ..fixture.request.clone()
            };
            let prepared = fixture.prepare(&root, &request);
            fixture.http.enqueue(Reply::new(status, etag, &body));
            let error = fixture.run(prepared).await.unwrap_err();
            assert_eq!(
                serde_json::to_string(&error.code).unwrap(),
                serde_json::to_string(&code).unwrap()
            );
            assert!(!error.message.contains("private remote error"));
            assert_eq!(
                fixture
                    .database
                    .sync_status(request.operation_id)
                    .unwrap()
                    .status,
                "failed"
            );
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
    });
}

#[test]
fn sync_preview_cancel_before_network_blocks_read_and_operation_id_reuse() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let fixture = PreviewFixture::new(&root).await;
        let prepared = fixture.prepare(&root, &fixture.request);
        fixture
            .database
            .request_operation_cancel(fixture.request.operation_id)
            .unwrap();
        let error = fixture.run(prepared).await.unwrap_err();
        assert!(matches!(error.code, ErrorCode::Cancelled));
        assert_eq!(
            fixture
                .database
                .sync_status(fixture.request.operation_id)
                .unwrap()
                .status,
            "cancelled"
        );
        assert!(
            Service::prepare_local(
                &fixture.database,
                &root.paths,
                fixture.store.as_ref(),
                &fixture.request,
                &CancellationToken::new()
            )
            .is_err()
        );
        assert!(fixture.http.request_list.lock().unwrap().is_empty());
    });
}

#[test]
fn sync_preview_cancel_during_stream_read_saves_cancelled_without_retry() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let fixture = PreviewFixture::new(&root).await;
        let prepared = fixture.prepare(&root, &fixture.request);
        let mut reply = Reply::new(StatusCode::OK, Some("\"v1\""), b"{");
        reply.hang = true;
        fixture.http.enqueue(reply);
        let (outcome, ()) = tokio::join!(fixture.run(prepared), async {
            fixture.http.received.notified().await;
            fixture
                .database
                .request_operation_cancel(fixture.request.operation_id)
                .unwrap();
        });
        assert!(matches!(outcome.unwrap_err().code, ErrorCode::Cancelled));
        assert_eq!(
            fixture
                .database
                .sync_status(fixture.request.operation_id)
                .unwrap()
                .status,
            "cancelled"
        );
        assert_eq!(fixture.http.request_list.lock().unwrap().len(), 1);
    });
}

#[test]
fn sync_preview_preparation_cancel_and_stale_revision_never_register_or_read() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let fixture = PreviewFixture::new(&root).await;
        let cancel = CancellationToken::new();
        cancel.cancel();
        let error = Service::prepare_local(
            &fixture.database,
            &root.paths,
            fixture.store.as_ref(),
            &fixture.request,
            &cancel,
        )
        .err()
        .unwrap();
        assert!(matches!(error.code, ErrorCode::Cancelled));
        let stale = SyncRequest {
            expected_revision: 0,
            ..fixture.request.clone()
        };
        let error = Service::prepare_local(
            &fixture.database,
            &root.paths,
            fixture.store.as_ref(),
            &stale,
            &CancellationToken::new(),
        )
        .err()
        .unwrap();
        assert!(matches!(error.code, ErrorCode::Conflict));
        assert!(
            fixture
                .database
                .operation_status(fixture.request.operation_id)
                .is_err()
        );
        assert!(fixture.http.request_list.lock().unwrap().is_empty());
    });
}

#[test]
fn sync_preview_receipt_commit_failure_requires_startup_classification_without_retry() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let fixture = PreviewFixture::new(&root).await;
        let prepared = fixture.prepare(&root, &fixture.request);
        fixture.database.connection.lock().unwrap().execute_batch("CREATE TRIGGER fail_preview_receipt BEFORE UPDATE ON operations WHEN NEW.status='completed' BEGIN SELECT RAISE(ABORT,'injected'); END;").unwrap();
        fixture
            .http
            .enqueue(Reply::new(StatusCode::NOT_FOUND, None, b""));
        assert!(fixture.run(prepared).await.is_err());
        assert_eq!(
            fixture
                .database
                .sync_status(fixture.request.operation_id)
                .unwrap()
                .status,
            "running"
        );
        fixture
            .database
            .connection
            .lock()
            .unwrap()
            .execute_batch("DROP TRIGGER fail_preview_receipt;")
            .unwrap();
        let operation_id = fixture.request.operation_id;
        assert_eq!(fixture.http.request_list.lock().unwrap().len(), 1);
        drop(fixture);
        let reopened = Database::open(&root.paths).unwrap();
        assert_eq!(reopened.recover_snapshot_reads().unwrap(), 1);
        assert_eq!(reopened.recover_snapshot_reads().unwrap(), 0);
        assert_eq!(reopened.sync_status(operation_id).unwrap().status, "failed");
    });
}

#[test]
fn sync_preview_registered_read_protects_target_until_finish() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let fixture = PreviewFixture::new(&root).await;
        let prepared = fixture.prepare(&root, &fixture.request);
        let write = SyncTargetWriteRequest {
            operation_id: Uuid::new_v4(),
            target_id: fixture.request.target.target_id(),
            expected_revision: fixture.request.expected_revision,
            name: "读取期间修改目标".into(),
            config: SyncTargetService::list(&fixture.database).unwrap()[0]
                .config
                .clone(),
            confirm: true,
        };
        assert!(matches!(
            SyncTargetService::save(&fixture.database, &write)
                .unwrap_err()
                .code,
            ErrorCode::OperationInProgress
        ));
        fixture
            .http
            .enqueue(Reply::new(StatusCode::NOT_FOUND, None, b""));
        fixture.run(prepared).await.unwrap();
        SyncTargetService::save(&fixture.database, &write).unwrap();
    });
}

#[test]
fn sync_preview_checks_uncompressed_skill_content_before_registering_or_connecting() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let fixture = PreviewFixture::new(&root).await;
        let skill_id: String = fixture
            .database
            .connection
            .lock()
            .unwrap()
            .query_row("SELECT id FROM skills LIMIT 1", [], |row| row.get(0))
            .unwrap();
        fs::write(
            root.paths.skills_dir.join(skill_id).join("SKILL.md"),
            "---\nname: portable-fixture\n---\napi_key=unsafe-compressed-skill-material\n",
        )
        .unwrap();
        crate::application::skill_service::SkillService::scan(
            &fixture.database,
            &root.paths,
            &SkillScanRequest {
                operation_id: Uuid::new_v4(),
                confirm: true,
            },
        )
        .unwrap();
        let error = Service::prepare_local(
            &fixture.database,
            &root.paths,
            fixture.store.as_ref(),
            &fixture.request,
            &CancellationToken::new(),
        )
        .err()
        .unwrap();
        assert!(matches!(error.code, ErrorCode::CredentialConflict));
        assert!(
            fixture
                .database
                .operation_status(fixture.request.operation_id)
                .is_err()
        );
        assert!(fixture.http.request_list.lock().unwrap().is_empty());
    });
}

#[test]
fn sync_preview_checks_remote_index_against_current_keychain_before_persisting_it() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let fixture = PreviewFixture::new(&root).await;
        let prepared = fixture.prepare(&root, &fixture.request);
        // 准备后外部更改密钥链，远端摘要恰好包含新凭据，最终复核仍必须拒绝。
        for secret in fixture.store.0.lock().unwrap().values_mut() {
            *secret = "a".repeat(64).into_bytes();
        }
        fixture.http.enqueue(Reply::new(
            StatusCode::OK,
            Some("\"v1\""),
            &fixture.index(fixture.request.snapshot_id),
        ));
        let error = fixture.run(prepared).await.unwrap_err();
        assert!(matches!(error.code, ErrorCode::CredentialConflict));
        let cursor: String = fixture
            .database
            .connection
            .lock()
            .unwrap()
            .query_row(
                "SELECT cursor_json FROM operations WHERE operation_id=?1",
                [fixture.request.operation_id.to_string()],
                |row| row.get(0),
            )
            .unwrap();
        assert!(!cursor.contains(&"a".repeat(64)));
        assert_eq!(
            fixture
                .database
                .sync_status(fixture.request.operation_id)
                .unwrap()
                .status,
            "failed"
        );
    });
}
