use super::*;
use crate::{
    application::sync_execution_service::SyncExecutionService as SyncService,
    domain::{
        operation::OperationStatus, portable_execution::RemoteImportSource,
        remote_index::PublicationStage, sync_execution::*,
    },
    platform::sync_archive,
    sync::webdav::WebdavTransport,
};

async fn prepare(root: &TestRoot) -> (SnapshotFixture, SyncExecutionRequest) {
    let fixture = SnapshotFixture::new(root, false).await;
    let remote_review = fixture.review().await;
    let download = fixture.request(&remote_review);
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
    let source = RemoteImportSource {
        protocol: SnapshotReadKind::S3,
        download,
        snapshot_id: fixture.archive.snapshot_id,
        manifest_sha256: fixture.archive.manifest_sha256.clone(),
    };
    let review = SyncService::review(
        &fixture.database,
        &root.paths,
        fixture.store.as_ref(),
        &previews,
        &SyncMergeReviewRequest {
            plan: plan.clone(),
            remote_source: source.clone(),
        },
        &bytes,
        &CancellationToken::new(),
    )
    .unwrap();
    let request = SyncExecutionRequest {
        operation_id: Uuid::new_v4(),
        import_request: PortableImportExecuteRequest {
            operation_id: Uuid::new_v4(),
            plan,
            review_sha256: review.import_review.review_sha256,
            credential_owner_set: review.import_review.credential_owner_set,
            project_directory_map: review.import_review.project_directory_map,
            accept_unlinked_credentials: true,
            remote_source: Some(source),
        },
        expected_content_sha256: review.merged_content_sha256,
        confirm_no_embedded_credentials: true,
        confirm_replace_remote: true,
    };
    let view = SyncService::start(
        &fixture.database,
        &root.paths,
        fixture.store.as_ref(),
        &previews,
        &request,
        &bytes,
        &CancellationToken::new(),
    )
    .unwrap();
    assert!(view.local.receipt.is_some());
    assert_ne!(view.operation_id, view.local.operation_id);
    (fixture, request)
}

async fn run(fixture: &SnapshotFixture, root: &TestRoot, id: Uuid) -> SyncExecutionView {
    let connection = SyncService::connection(&fixture.database, fixture.store.as_ref(), id)
        .unwrap()
        .unwrap();
    SyncService::run(
        fixture.database.clone(),
        &root.paths,
        fixture.store.clone(),
        &WebdavTransport::default(),
        &fixture.http.transport(),
        &connection,
        id,
    )
    .await
    .unwrap()
}

#[test]
fn s3_bidirectional_official_sdk_publishes_the_frozen_merge_with_signed_conditions() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let (fixture, request) = prepare(&root).await;
        let plan = fixture
            .database
            .sync_execution_plan(request.operation_id)
            .unwrap()
            .publication_plan;
        let frozen = sync_archive::read(&root.paths, &plan).unwrap();
        fixture
            .http
            .enqueue(Reply::index(&fixture.index.encode().unwrap()));
        fixture
            .http
            .enqueue(Reply::new(404, b"<Error><Code>NoSuchKey</Code></Error>"));
        fixture.http.enqueue(Reply::index(b""));
        fixture.http.enqueue(Reply::index(b""));
        fixture
            .http
            .enqueue(Reply::index(&plan.next.encode().unwrap()));
        fixture.http.enqueue(Reply::index(&frozen));
        let completed = run(&fixture, &root, request.operation_id).await;
        assert!(matches!(
            completed.status.status,
            OperationStatus::Completed
        ));
        assert!(completed.local.receipt.is_some());
        assert_eq!(completed.remote.unwrap().stage, PublicationStage::Completed);
        assert_eq!(
            fixture
                .database
                .collect_portable_metadata()
                .unwrap()
                .prompt_list[0]
                .content,
            "S3 完整导入正文"
        );
        let request_list = fixture.http.request_list.lock().unwrap();
        assert_eq!(request_list.len(), 10);
        assert!(request_list.iter().all(|item| {
            item.header_map["authorization"]
                .to_str()
                .unwrap()
                .starts_with("AWS4-HMAC-SHA256")
        }));
        let archive_put = &request_list[6];
        let index_put = &request_list[7];
        assert_eq!(archive_put.method, "PUT");
        assert_eq!(archive_put.body, frozen);
        assert_eq!(archive_put.header_map["if-none-match"], "*");
        assert_eq!(index_put.method, "PUT");
        assert_eq!(index_put.body, plan.next.encode().unwrap());
        assert_eq!(index_put.header_map["if-match"], "\"fixture-etag\"");
        for (item, condition) in [(archive_put, "if-none-match"), (index_put, "if-match")] {
            let authorization = item.header_map["authorization"].to_str().unwrap();
            assert!(authorization.contains(condition));
            assert!(authorization.contains("x-amz-checksum-sha256"));
            assert!(!item.header_map.contains_key("content-encoding"));
        }
    });
}

#[test]
fn s3_bidirectional_unknown_archive_write_resumes_the_same_plan_without_replaying_local_commit() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let (fixture, request) = prepare(&root).await;
        let plan = fixture
            .database
            .sync_execution_plan(request.operation_id)
            .unwrap()
            .publication_plan;
        let frozen = sync_archive::read(&root.paths, &plan).unwrap();
        fixture
            .http
            .enqueue(Reply::index(&fixture.index.encode().unwrap()));
        fixture
            .http
            .enqueue(Reply::new(404, b"<Error><Code>NoSuchKey</Code></Error>"));
        fixture.http.enqueue(Reply::new(
            500,
            b"<Error><Code>InternalError</Code></Error>",
        ));
        let partial = run(&fixture, &root, request.operation_id).await;
        assert!(matches!(
            partial.status.status,
            OperationStatus::RecoveryRequired
        ));
        assert!(partial.local.receipt.is_some());
        assert_eq!(
            partial.remote.unwrap().stage,
            PublicationStage::UploadingArchive
        );
        fixture
            .database
            .connection
            .lock()
            .unwrap()
            .execute(
                "UPDATE prompts SET content='同步之后的本机编辑', revision=revision+1",
                [],
            )
            .unwrap();
        let metadata = fingerprint(&fixture.database.collect_portable_metadata().unwrap()).unwrap();
        SyncService::resume_local(
            &fixture.database,
            &root.paths,
            fixture.store.as_ref(),
            request.operation_id,
            &[],
            &CancellationToken::new(),
        )
        .unwrap();
        fixture
            .http
            .enqueue(Reply::index(&fixture.index.encode().unwrap()));
        fixture.http.enqueue(Reply::index(&frozen));
        fixture.http.enqueue(Reply::index(b""));
        fixture
            .http
            .enqueue(Reply::index(&plan.next.encode().unwrap()));
        fixture.http.enqueue(Reply::index(&frozen));
        let completed = run(&fixture, &root, request.operation_id).await;
        assert!(matches!(
            completed.status.status,
            OperationStatus::Completed
        ));
        assert_eq!(
            metadata,
            fingerprint(&fixture.database.collect_portable_metadata().unwrap()).unwrap()
        );
        assert_eq!(sync_archive::read(&root.paths, &plan).unwrap(), frozen);
        assert_eq!(completed.publication_operation_id, plan.operation_id);
        let request_list = fixture.http.request_list.lock().unwrap();
        assert_eq!(request_list.len(), 12);
        assert_eq!(
            request_list
                .iter()
                .filter(|item| item.method == "PUT"
                    && item.uri.contains(&plan.next.snapshot_id.to_string()))
                .count(),
            1
        );
    });
}
