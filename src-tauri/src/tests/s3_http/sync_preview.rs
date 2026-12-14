use super::*;
use crate::{
    application::sync_preview_service::SyncPreviewService as Service,
    domain::sync::{ConflictPolicy, SyncDirection, SyncPreviewStatus, SyncRequest, SyncTarget},
    sync::webdav::WebdavTransport,
};

fn create_preview(
    root: &TestRoot,
    http: &HttpFixture,
) -> (Arc<Database>, Arc<MemoryCredentialStore>, SyncRequest) {
    let (database, store) = crate::tests::portable_export::fixture(root);
    let target = create_target(&database, &store, http, b"preview-s3-signing-secret");
    let request = SyncRequest {
        operation_id: Uuid::new_v4(),
        expected_revision: target.revision,
        direction: SyncDirection::Push,
        conflict_policy: ConflictPolicy::PreviewOnly,
        target: SyncTarget::S3 {
            target_id: target.target_id,
        },
        snapshot_id: Uuid::new_v4(),
        confirm: true,
    };
    (Arc::new(database), Arc::new(store), request)
}

#[test]
fn sync_preview_s3_signed_get_handles_empty_index_without_publishing() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let http = HttpFixture::start().await;
        let (database, store, request) = create_preview(&root, &http);
        let prepared = Service::prepare_local(
            &database,
            &root.paths,
            store.as_ref(),
            &request,
            &CancellationToken::new(),
        )
        .unwrap();
        http.enqueue(Reply::new(404, b"<Error><Code>NoSuchKey</Code></Error>"));
        let preview = Service::run(
            database.clone(),
            store,
            prepared,
            Arc::new(WebdavTransport::default()),
            http.transport(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
        assert_eq!(preview.status, SyncPreviewStatus::RemoteEmpty);
        assert!(preview.remote_snapshot_id.is_none());
        assert_eq!(
            database.sync_status(request.operation_id).unwrap().status,
            "completed"
        );
        let request_list = http.request_list.lock().unwrap();
        assert_eq!(request_list.len(), 1);
        assert_eq!(request_list[0].method, "GET");
        assert!(
            request_list[0]
                .uri
                .starts_with("/fixture-bucket/dock/agent-dock.index.json")
        );
        assert!(
            request_list[0].header_map["authorization"]
                .to_str()
                .unwrap()
                .starts_with("AWS4-HMAC-SHA256")
        );
        assert!(request_list[0].body.is_empty());
    });
}

#[test]
fn sync_preview_s3_reports_matching_and_changed_remote_identity_using_current_local_hash() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let http = HttpFixture::start().await;
        let (database, store, request) = create_preview(&root, &http);
        for matches_baseline in [true, false] {
            let request = SyncRequest {
                operation_id: Uuid::new_v4(),
                direction: SyncDirection::Bidirectional,
                ..request.clone()
            };
            let prepared = Service::prepare_local(
                &database,
                &root.paths,
                store.as_ref(),
                &request,
                &CancellationToken::new(),
            )
            .unwrap();
            let mut remote = index();
            if matches_baseline {
                remote.snapshot_id = request.snapshot_id;
            }
            http.enqueue(Reply::index(&remote.encode().unwrap()));
            let preview = Service::run(
                database.clone(),
                store.clone(),
                prepared,
                Arc::new(WebdavTransport::default()),
                http.transport(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
            assert_eq!(preview.remote_snapshot_id, Some(remote.snapshot_id));
            assert_eq!(
                preview.status,
                if matches_baseline {
                    SyncPreviewStatus::RemoteIdentityMatches
                } else {
                    SyncPreviewStatus::ConflictsDetected
                }
            );
            assert_eq!(preview.conflict_count, u32::from(!matches_baseline));
            assert_eq!(preview.manifest_hash, Some(remote.manifest_sha256));
            assert_eq!(
                preview.local_content_sha256,
                crate::application::portable_export_service::content_hash(
                    &crate::tests::portable_snapshot::capture(&database, &root)
                )
                .unwrap()
            );
        }
        let request_list = http.request_list.lock().unwrap();
        assert_eq!(request_list.len(), 2);
        assert!(request_list.iter().all(|request| request.method == "GET"));
    });
}

#[test]
fn sync_preview_s3_permission_and_read_errors_do_not_masquerade_as_empty_or_retry() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let http = HttpFixture::start().await;
        let (database, store, request) = create_preview(&root, &http);
        for (status, code) in [
            (403, ErrorCode::PermissionDenied),
            (500, ErrorCode::UpstreamUnavailable),
        ] {
            let request = SyncRequest {
                operation_id: Uuid::new_v4(),
                ..request.clone()
            };
            let prepared = Service::prepare_local(
                &database,
                &root.paths,
                store.as_ref(),
                &request,
                &CancellationToken::new(),
            )
            .unwrap();
            http.enqueue(Reply::new(
                status,
                b"<Error><Code>AccessDenied</Code><Message>private remote text</Message></Error>",
            ));
            let error = Service::run(
                database.clone(),
                store.clone(),
                prepared,
                Arc::new(WebdavTransport::default()),
                http.transport(),
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
            assert_eq!(
                serde_json::to_string(&error.code).unwrap(),
                serde_json::to_string(&code).unwrap()
            );
            assert!(!error.message.contains("private remote text"));
            assert_eq!(
                database.sync_status(request.operation_id).unwrap().status,
                "failed"
            );
        }
        let request_list = http.request_list.lock().unwrap();
        assert_eq!(request_list.len(), 2);
        assert!(request_list.iter().all(|request| request.method == "GET"));
    });
}
