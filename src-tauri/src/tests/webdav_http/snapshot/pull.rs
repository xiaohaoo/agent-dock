use super::*;
use crate::domain::{
    portable_execution::RemoteImportSource,
    snapshot_read::SnapshotReadKind,
    sync_target::{SyncTargetDeleteRequest, SyncTargetWriteRequest},
};

mod bidirectional;

async fn prepared(
    root: &TestRoot,
) -> (
    SnapshotFixture,
    PortablePreviewStore,
    PortableImportExecuteRequest,
    Vec<u8>,
) {
    let fixture = SnapshotFixture::new(root, false).await;
    let remote_review = fixture.review().await;
    let download = fixture.download_request(&remote_review);
    fixture.enqueue_download();
    let bytes = fixture.download(download.clone()).await.unwrap();
    let previews = PortablePreviewStore::default();
    let preview = PortablePreviewService::run(
        &fixture.database,
        &root.paths,
        previews
            .reserve(PortablePreviewInput {
                operation_id: Uuid::new_v4(),
                archive_sha256: fixture.archive.archive_sha256.clone(),
            })
            .unwrap(),
        &bytes,
    )
    .unwrap();
    let (_, incoming) = PortableSnapshotService::decode(
        &bytes,
        &fixture.archive.archive_sha256,
        &CancellationToken::new(),
    )
    .unwrap();
    let local = crate::tests::portable_snapshot::capture(&fixture.database, root).snapshot;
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
        remote_source: Some(RemoteImportSource {
            protocol: SnapshotReadKind::Webdav,
            download,
            snapshot_id: fixture.archive.snapshot_id,
            manifest_sha256: fixture.archive.manifest_sha256.clone(),
        }),
    };
    (fixture, previews, request, bytes)
}

fn start(
    fixture: &SnapshotFixture,
    root: &TestRoot,
    previews: &PortablePreviewStore,
    request: &PortableImportExecuteRequest,
    bytes: &[u8],
) -> Result<crate::domain::portable_execution::PortableImportExecutionView, CommandError> {
    PortableExecutionService::start(
        &fixture.database,
        &root.paths,
        fixture.store.as_ref(),
        previews,
        request,
        bytes,
        &CancellationToken::new(),
    )
}

fn edit_request(fixture: &SnapshotFixture) -> SyncTargetWriteRequest {
    let (record, revision) = fixture
        .database
        .sync_target_record(fixture.source.target_id)
        .unwrap();
    SyncTargetWriteRequest {
        operation_id: Uuid::new_v4(),
        target_id: fixture.source.target_id,
        expected_revision: revision,
        name: "修改云端目标".into(),
        config: record.config,
        confirm: true,
    }
}

fn interrupt_preparation(database: &Database) {
    database.connection.lock().unwrap().execute_batch(
        "CREATE TRIGGER stop_pull_backup BEFORE INSERT ON operations WHEN json_extract(NEW.cursor_json,'$.action')='portable_resource_backups' BEGIN SELECT RAISE(ABORT,'injected backup preparation interruption'); END;"
    ).unwrap();
}

#[test]
fn cloud_pull_forged_download_protocol_target_head_snapshot_or_manifest_stops_before_registration()
{
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let (fixture, previews, request, bytes) = prepared(&root).await;
        let before = fingerprint(&fixture.database.collect_portable_metadata().unwrap()).unwrap();
        let backup_count = fs::read_dir(&root.paths.backup_dir).unwrap().count();
        for variant in [
            "download", "protocol", "target", "head", "snapshot", "manifest", "review",
        ] {
            let mut changed = request.clone();
            let source = changed.remote_source.as_mut().unwrap();
            match variant {
                "download" => source.download.source.operation_id = Uuid::new_v4(),
                "protocol" => source.protocol = SnapshotReadKind::S3,
                "target" => source.download.source.target_id = Uuid::new_v4(),
                "head" => source.download.expected_head_sha256 = "0".repeat(64),
                "snapshot" => source.snapshot_id = Uuid::new_v4(),
                "manifest" => source.manifest_sha256 = "0".repeat(64),
                _ => source.download.review_operation_id = Uuid::new_v4(),
            }
            assert!(
                start(&fixture, &root, &previews, &changed, &bytes).is_err(),
                "{variant}"
            );
            assert!(
                fixture
                    .database
                    .import_execution(request.operation_id)
                    .unwrap()
                    .is_none()
            );
        }
        assert_eq!(
            before,
            fingerprint(&fixture.database.collect_portable_metadata().unwrap()).unwrap()
        );
        assert_eq!(
            backup_count,
            fs::read_dir(&root.paths.backup_dir).unwrap().count()
        );
        assert_eq!(fixture.http.request_list.lock().unwrap().len(), 4);
    });
}

#[test]
fn cloud_pull_changed_target_revision_rejects_original_download_without_writing_files() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let (fixture, previews, request, bytes) = prepared(&root).await;
        SyncTargetService::save(&fixture.database, &edit_request(&fixture)).unwrap();
        assert!(matches!(
            start(&fixture, &root, &previews, &request, &bytes)
                .err()
                .unwrap()
                .code,
            ErrorCode::Conflict
        ));
        assert!(
            fixture
                .database
                .import_execution(request.operation_id)
                .unwrap()
                .is_none()
        );
        assert!(
            fixture
                .database
                .pending_import_executions()
                .unwrap()
                .is_empty()
        );
    });
}

#[test]
fn cloud_pull_failed_cancelled_or_tampered_download_receipt_cannot_authorize_local_import() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let (fixture, previews, request, bytes) = prepared(&root).await;
        let id = request
            .remote_source
            .as_ref()
            .unwrap()
            .download
            .source
            .operation_id
            .to_string();
        for change in [
            "status='failed'",
            "status='cancelled'",
            "status='completed',cancel_requested=1",
            "status='completed',cancel_requested=0,cursor_json=json_set(cursor_json,'$.receipt.archiveSha256',printf('%064d',0))",
        ] {
            fixture
                .database
                .connection
                .lock()
                .unwrap()
                .execute(
                    &format!("UPDATE operations SET {change} WHERE operation_id=?1"),
                    [&id],
                )
                .unwrap();
            assert!(start(&fixture, &root, &previews, &request, &bytes).is_err());
            assert!(
                fixture
                    .database
                    .import_execution(request.operation_id)
                    .unwrap()
                    .is_none()
            );
        }
        assert_eq!(fixture.http.request_list.lock().unwrap().len(), 4);
    });
}

#[test]
fn cloud_pull_registered_preparation_reserves_target_until_original_archive_resume_after_reopen() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let (fixture, previews, request, bytes) = prepared(&root).await;
        let edit = edit_request(&fixture);
        interrupt_preparation(&fixture.database);
        assert!(start(&fixture, &root, &previews, &request, &bytes).is_err());
        let view = fixture
            .database
            .import_execution_view(request.operation_id)
            .unwrap();
        assert!(view.needs_archive && view.receipt.is_none());
        assert_eq!(
            fingerprint(&view.remote_source).unwrap(),
            fingerprint(&request.remote_source).unwrap()
        );
        assert!(matches!(
            SyncTargetService::save(&fixture.database, &edit)
                .unwrap_err()
                .code,
            ErrorCode::OperationInProgress
        ));
        assert!(matches!(
            SyncTargetService::delete(
                &fixture.database,
                fixture.store.as_ref(),
                &SyncTargetDeleteRequest {
                    operation_id: Uuid::new_v4(),
                    target_id: edit.target_id,
                    expected_revision: edit.expected_revision,
                    confirm: true,
                },
            )
            .unwrap_err()
            .code,
            ErrorCode::OperationInProgress
        ));
        let read = WebdavSnapshotRequest {
            operation_id: Uuid::new_v4(),
            ..fixture.source.clone()
        };
        assert!(matches!(
            fixture.prepare(&read, None).err().unwrap().code,
            ErrorCode::OperationInProgress
        ));
        let source = request.remote_source.as_ref().unwrap();
        let upload = crate::domain::snapshot_upload::SnapshotUploadRequest {
            remote: crate::domain::snapshot_read::SnapshotDownloadRequest {
                source: read,
                review_operation_id: source.download.review_operation_id,
                expected_head_sha256: source.download.expected_head_sha256.clone(),
            },
            export_review_operation_id: Uuid::new_v4(),
            expected_content_sha256: "0".repeat(64),
            confirm_no_embedded_credentials: true,
            confirm_replace_remote: true,
        };
        assert!(matches!(
            fixture
                .database
                .snapshot_upload_begin(&upload, SnapshotReadKind::Webdav)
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
            .execute_batch("DROP TRIGGER stop_pull_backup")
            .unwrap();
        let SnapshotFixture {
            database,
            store,
            http,
            ..
        } = fixture;
        drop(database);
        drop(previews);
        let database = Database::open(&root.paths).unwrap();
        assert!(SyncTargetService::save(&database, &edit).is_err());
        assert!(
            PortableExecutionService::resume(
                &database,
                &root.paths,
                store.as_ref(),
                request.operation_id,
                b"different archive",
                &CancellationToken::new(),
            )
            .is_err()
        );
        let saved = PortableExecutionService::resume(
            &database,
            &root.paths,
            store.as_ref(),
            request.operation_id,
            &bytes,
            &CancellationToken::new(),
        )
        .unwrap();
        assert!(saved.receipt.is_some());
        assert_eq!(
            fingerprint(&saved.remote_source).unwrap(),
            fingerprint(&request.remote_source).unwrap()
        );
        SyncTargetService::save(&database, &edit).unwrap();
        assert_eq!(http.request_list.lock().unwrap().len(), 4);
    });
}

#[test]
fn cloud_pull_cancel_and_rollback_release_reservation_without_applying_incoming_metadata() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let (fixture, previews, request, bytes) = prepared(&root).await;
        let before = fingerprint(&fixture.database.collect_portable_metadata().unwrap()).unwrap();
        interrupt_preparation(&fixture.database);
        assert!(start(&fixture, &root, &previews, &request, &bytes).is_err());
        fixture
            .database
            .request_operation_cancel(request.operation_id)
            .unwrap();
        let saved = PortableExecutionService::rollback(
            &fixture.database,
            &root.paths,
            fixture.store.as_ref(),
            request.operation_id,
        )
        .unwrap();
        assert!(saved.receipt.is_none());
        assert_eq!(
            before,
            fingerprint(&fixture.database.collect_portable_metadata().unwrap()).unwrap()
        );
        SyncTargetService::save(&fixture.database, &edit_request(&fixture)).unwrap();
        assert_eq!(fixture.http.request_list.lock().unwrap().len(), 4);
    });
}

#[test]
fn cloud_pull_child_commit_with_parent_failure_keeps_target_reserved_until_receipt_reconciliation()
{
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let (fixture, previews, request, bytes) = prepared(&root).await;
        let edit = edit_request(&fixture);
        fixture.database.connection.lock().unwrap().execute_batch(
            "CREATE TRIGGER reject_pull_parent BEFORE UPDATE OF status ON operations WHEN json_extract(NEW.cursor_json,'$.action')='portable_import_execute' AND NEW.status='committed' BEGIN SELECT RAISE(ABORT,'injected parent receipt failure'); END;"
        ).unwrap();
        assert!(start(&fixture, &root, &previews, &request, &bytes).is_err());
        assert!(
            fixture
                .database
                .import_execution_view(request.operation_id)
                .unwrap()
                .receipt
                .is_some()
        );
        assert!(SyncTargetService::save(&fixture.database, &edit).is_err());
        fixture.database.connection.lock().unwrap().execute_batch(
            "DROP TRIGGER reject_pull_parent; UPDATE prompts SET content='later local change',revision=revision+1;"
        ).unwrap();
        let SnapshotFixture {
            database,
            store,
            http,
            ..
        } = fixture;
        drop(database);
        let database = Database::open(&root.paths).unwrap();
        let saved = PortableExecutionService::resume(
            &database,
            &root.paths,
            store.as_ref(),
            request.operation_id,
            &[],
            &CancellationToken::new(),
        )
        .unwrap();
        assert!(saved.receipt.is_some());
        let content: String = database
            .connection
            .lock()
            .unwrap()
            .query_row("SELECT content FROM prompts", [], |row| row.get(0))
            .unwrap();
        assert_eq!(content, "later local change");
        SyncTargetService::save(&database, &edit).unwrap();
        assert_eq!(http.request_list.lock().unwrap().len(), 4);
    });
}

#[test]
fn cloud_pull_historical_download_review_expiry_does_not_replace_the_confirmed_snapshot() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let (fixture, previews, request, bytes) = prepared(&root).await;
        let id = request
            .remote_source
            .as_ref()
            .unwrap()
            .download
            .review_operation_id;
        fixture.database.connection.lock().unwrap().execute(
            "UPDATE operations SET cursor_json=json_set(cursor_json,'$.review.createdAt',0,'$.review.expiresAt',600000) WHERE operation_id=?1", [id.to_string()],
        ).unwrap();
        let saved = start(&fixture, &root, &previews, &request, &bytes).unwrap();
        assert!(saved.receipt.is_some());
        let mut changed = request.clone();
        changed.remote_source = None;
        assert!(matches!(
            start(&fixture, &root, &previews, &changed, &bytes)
                .err()
                .unwrap()
                .code,
            ErrorCode::OperationIdConflict
        ));
        assert_eq!(fixture.http.request_list.lock().unwrap().len(), 4);
    });
}

#[test]
fn cloud_pull_optional_source_preserves_legacy_request_and_persistent_identity_hashes() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let (fixture, previews, mut request, bytes) = prepared(&root).await;
        request.remote_source = None;
        let value = serde_json::to_value(&request).unwrap();
        assert!(value.get("remoteSource").is_none());
        let legacy: PortableImportExecuteRequest = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(
            fingerprint(&legacy).unwrap(),
            fingerprint(&request).unwrap()
        );
        assert_eq!(
            serde_json::to_string(&legacy).unwrap(),
            serde_json::to_string(&request).unwrap()
        );
        assert!(
            start(&fixture, &root, &previews, &legacy, &bytes)
                .unwrap()
                .remote_source
                .is_none()
        );
    });
}
