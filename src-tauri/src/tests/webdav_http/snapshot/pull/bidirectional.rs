use super::*;
use crate::{
    application::{
        snapshot_upload_service::UploadConnection,
        sync_execution_service::SyncExecutionService as SyncService,
    },
    domain::{remote_index::PublicationStage, sync_execution::*},
    platform::{
        filesystem::{FILE_PUBLISH_HOOK, FilePublishBoundary},
        sync_archive,
    },
    sync::s3::S3Transport,
};

mod cleanup;

fn request(
    fixture: &SnapshotFixture,
    root: &TestRoot,
    previews: &PortablePreviewStore,
    mut import: PortableImportExecuteRequest,
    bytes: &[u8],
) -> SyncExecutionRequest {
    let review = SyncService::review(
        &fixture.database,
        &root.paths,
        fixture.store.as_ref(),
        previews,
        &SyncMergeReviewRequest {
            plan: import.plan.clone(),
            remote_source: import.remote_source.clone().unwrap(),
        },
        bytes,
        &CancellationToken::new(),
    )
    .unwrap();
    import.review_sha256 = review.import_review.review_sha256;
    import.credential_owner_set = review.import_review.credential_owner_set;
    import.project_directory_map = review.import_review.project_directory_map;
    SyncExecutionRequest {
        operation_id: Uuid::new_v4(),
        import_request: import,
        expected_content_sha256: review.merged_content_sha256,
        confirm_no_embedded_credentials: true,
        confirm_replace_remote: true,
    }
}

fn apply(
    fixture: &SnapshotFixture,
    root: &TestRoot,
    previews: &PortablePreviewStore,
    request: &SyncExecutionRequest,
    bytes: &[u8],
) -> Result<SyncExecutionView, CommandError> {
    SyncService::start(
        &fixture.database,
        &root.paths,
        fixture.store.as_ref(),
        previews,
        request,
        bytes,
        &CancellationToken::new(),
    )
}

fn enqueue_upload(fixture: &SnapshotFixture, root: &TestRoot, id: Uuid) {
    let plan = fixture
        .database
        .sync_execution_plan(id)
        .unwrap()
        .publication_plan;
    let bytes = sync_archive::read(&root.paths, &plan).unwrap();
    fixture.http.enqueue(Reply::new(
        StatusCode::OK,
        Some("\"head\""),
        &plan.base.as_ref().unwrap().index.encode().unwrap(),
    ));
    fixture
        .http
        .enqueue(Reply::new(StatusCode::NOT_FOUND, None, b""));
    fixture
        .http
        .enqueue(Reply::new(StatusCode::CREATED, Some("\"archive\""), b""));
    fixture
        .http
        .enqueue(Reply::new(StatusCode::CREATED, Some("\"published\""), b""));
    fixture.http.enqueue(Reply::new(
        StatusCode::OK,
        Some("\"published\""),
        &plan.next.encode().unwrap(),
    ));
    fixture
        .http
        .enqueue(Reply::new(StatusCode::OK, Some("\"archive\""), &bytes));
}

async fn run(
    fixture: &SnapshotFixture,
    root: &TestRoot,
    id: Uuid,
) -> Result<SyncExecutionView, CommandError> {
    let connection = UploadConnection::Webdav(WebdavConnection::for_http_test(
        &format!(
            "https://dav.example.test:{}/dav/",
            fixture.http.address.port()
        ),
        WebdavAuth::None,
        "",
        None,
    ));
    SyncService::run(
        fixture.database.clone(),
        &root.paths,
        fixture.store.clone(),
        &fixture.http.transport(),
        &Arc::new(S3Transport::default()),
        &connection,
        id,
    )
    .await
}

struct Hook;
impl Drop for Hook {
    fn drop(&mut self) {
        FILE_PUBLISH_HOOK.with_borrow_mut(|slot| *slot = None);
    }
}

fn reopen(fixture: SnapshotFixture, root: &TestRoot) -> SnapshotFixture {
    let SnapshotFixture {
        database,
        store,
        http,
        source,
        archive,
        index,
    } = fixture;
    drop(database);
    SnapshotFixture {
        database: Arc::new(Database::open(&root.paths).unwrap()),
        store,
        http,
        source,
        archive,
        index,
    }
}

#[test]
fn bidirectional_unknown_archive_write_is_read_back_after_reopen_without_reencoding_or_duplicate_put()
 {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let (fixture, previews, import, bytes) = prepared(&root).await;
        let request = request(&fixture, &root, &previews, import, &bytes);
        apply(&fixture, &root, &previews, &request, &bytes).unwrap();
        let plan = fixture
            .database
            .sync_execution_plan(request.operation_id)
            .unwrap()
            .publication_plan;
        let frozen = sync_archive::read(&root.paths, &plan).unwrap();
        fixture.http.enqueue(Reply::new(
            StatusCode::OK,
            Some("\"head\""),
            &plan.base.as_ref().unwrap().index.encode().unwrap(),
        ));
        fixture
            .http
            .enqueue(Reply::new(StatusCode::NOT_FOUND, None, b""));
        fixture
            .http
            .enqueue(Reply::new(StatusCode::INTERNAL_SERVER_ERROR, None, b""));
        let partial = run(&fixture, &root, request.operation_id).await.unwrap();
        assert!(partial.local.receipt.is_some());
        assert_eq!(
            partial.remote.unwrap().stage,
            PublicationStage::UploadingArchive
        );
        assert!(matches!(
            partial.status.status,
            crate::domain::operation::OperationStatus::RecoveryRequired
        ));
        assert!(
            SyncService::abandon(
                &fixture.database,
                &root.paths,
                fixture.store.as_ref(),
                request.operation_id
            )
            .is_err()
        );
        assert!(SyncTargetService::save(&fixture.database, &edit_request(&fixture)).is_err());
        let fixture = reopen(fixture, &root);
        fixture.database.recover_remote_publications().unwrap();
        assert_eq!(fixture.http.request_list.lock().unwrap().len(), 7);
        SyncService::resume_local(
            &fixture.database,
            &root.paths,
            fixture.store.as_ref(),
            request.operation_id,
            &[],
            &CancellationToken::new(),
        )
        .unwrap();
        assert_eq!(sync_archive::read(&root.paths, &plan).unwrap(), frozen);
        fixture.http.enqueue(Reply::new(
            StatusCode::OK,
            Some("\"head\""),
            &plan.base.as_ref().unwrap().index.encode().unwrap(),
        ));
        fixture
            .http
            .enqueue(Reply::new(StatusCode::OK, Some("\"archive\""), &frozen));
        fixture
            .http
            .enqueue(Reply::new(StatusCode::CREATED, Some("\"published\""), b""));
        fixture.http.enqueue(Reply::new(
            StatusCode::OK,
            Some("\"published\""),
            &plan.next.encode().unwrap(),
        ));
        fixture
            .http
            .enqueue(Reply::new(StatusCode::OK, Some("\"archive\""), &frozen));
        assert!(matches!(
            run(&fixture, &root, request.operation_id)
                .await
                .unwrap()
                .status
                .status,
            crate::domain::operation::OperationStatus::Completed
        ));
        let requests = fixture.http.request_list.lock().unwrap();
        assert_eq!(
            requests
                .iter()
                .filter(|request| request.method == "PUT"
                    && !request.path.ends_with("agent-dock.index.json"))
                .count(),
            1
        );
        assert_eq!(
            requests
                .iter()
                .filter(|request| request.method == "PUT"
                    && request.path.ends_with("agent-dock.index.json"))
                .count(),
            1
        );
    });
}

#[test]
fn bidirectional_completed_remote_with_failed_parent_receipt_keeps_cleanup_protected_and_recovers_read_only()
 {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let (fixture, previews, import, bytes) = prepared(&root).await;
        let request = request(&fixture, &root, &previews, import, &bytes);
        apply(&fixture, &root, &previews, &request, &bytes).unwrap();
        fixture.database.connection.lock().unwrap().execute_batch("CREATE TRIGGER reject_bidirectional_completion BEFORE UPDATE OF status ON operations WHEN json_extract(NEW.cursor_json,'$.action')='sync_bidirectional_execute' AND NEW.status='completed' BEGIN SELECT RAISE(ABORT,'injected parent completion failure'); END;").unwrap();
        enqueue_upload(&fixture, &root, request.operation_id);
        assert!(run(&fixture, &root, request.operation_id).await.is_err());
        let view = fixture
            .database
            .sync_execution_view(request.operation_id)
            .unwrap();
        assert_eq!(view.remote.unwrap().stage, PublicationStage::Completed);
        assert!(view.local.receipt.is_some());
        let archives = fixture.database.sync_archive_page(None, 50).unwrap();
        assert!(archives.item_list.iter().all(|item| !item.can_cleanup));
        assert!(
            fixture
                .database
                .incoming_page(None, 50)
                .unwrap()
                .item_list
                .iter()
                .all(|item| !item.can_cleanup)
        );
        fixture.database.connection.lock().unwrap().execute_batch("DROP TRIGGER reject_bidirectional_completion; UPDATE prompts SET content='edited after both commits',revision=revision+1;").unwrap();
        let fixture = reopen(fixture, &root);
        let view = SyncService::resume_local(
            &fixture.database,
            &root.paths,
            fixture.store.as_ref(),
            request.operation_id,
            &[],
            &CancellationToken::new(),
        )
        .unwrap();
        assert!(matches!(
            view.status.status,
            crate::domain::operation::OperationStatus::Completed
        ));
        assert_eq!(fixture.http.request_list.lock().unwrap().len(), 10);
        assert_eq!(
            fixture
                .database
                .collect_portable_metadata()
                .unwrap()
                .prompt_list[0]
                .content,
            "edited after both commits"
        );
        assert!(
            fixture
                .database
                .sync_archive_page(None, 50)
                .unwrap()
                .item_list
                .iter()
                .any(|item| item.can_cleanup)
        );
    });
}

#[test]
fn bidirectional_lost_publication_parent_link_or_late_cancel_cannot_cross_the_commit_gate() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let (fixture, previews, import, bytes) = prepared(&root).await;
        let request = request(&fixture, &root, &previews, import, &bytes);
        let view = apply(&fixture, &root, &previews, &request, &bytes).unwrap();
        fixture.database.connection.lock().unwrap().execute("UPDATE operations SET cursor_json=json_remove(cursor_json,'$.syncExecutionId') WHERE operation_id=?1", [view.publication_operation_id.to_string()]).unwrap();
        assert!(
            fixture
                .database
                .claim_remote_publication(view.publication_operation_id)
                .is_err()
        );
        fixture.database.connection.lock().unwrap().execute("UPDATE operations SET cursor_json=json_set(cursor_json,'$.syncExecutionId',?2),cancellable=0 WHERE operation_id=?1", rusqlite::params![view.publication_operation_id.to_string(),request.operation_id.to_string()]).unwrap();
        assert!(
            fixture
                .database
                .cancel_sync_execution_if_known(request.operation_id)
                .is_err()
        );
        assert!(
            !fixture
                .database
                .operation_status(request.operation_id)
                .unwrap()
                .cancel_requested
        );
        assert!(
            !fixture
                .database
                .operation_status(view.publication_operation_id)
                .unwrap()
                .cancel_requested
        );
        assert_eq!(fixture.http.request_list.lock().unwrap().len(), 4);
    });
}

#[test]
fn bidirectional_missing_frozen_archive_stops_before_local_application_and_explicit_abandon_preserves_baseline()
 {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let (fixture, previews, import, bytes) = prepared(&root).await;
        let request = request(&fixture, &root, &previews, import, &bytes);
        let before = fingerprint(&fixture.database.collect_portable_metadata().unwrap()).unwrap();
        let database_path = root.paths.database_path.clone();
        let outgoing = root.paths.sync_archive_dir.clone();
        FILE_PUBLISH_HOOK.with_borrow_mut(|slot| *slot = Some(Box::new(move |boundary| {
            if boundary != FilePublishBoundary::Published { return Ok(()); }
            let connection = rusqlite::Connection::open(&database_path).unwrap();
            let id: String = connection.query_row("SELECT json_extract(cursor_json,'$.plan.publicationPlan.operationId') FROM operations WHERE json_extract(cursor_json,'$.action')='sync_bidirectional_execute'", [], |row| row.get(0)).unwrap();
            fs::remove_file(outgoing.join(format!("{id}.adsn.zip"))).unwrap();
            Err(CommandError::internal("注入归档缺失"))
        })));
        let hook = Hook;
        assert!(apply(&fixture, &root, &previews, &request, &bytes).is_err());
        drop(hook);
        let fixture = reopen(fixture, &root);
        assert!(
            SyncService::resume_local(
                &fixture.database,
                &root.paths,
                fixture.store.as_ref(),
                request.operation_id,
                &bytes,
                &CancellationToken::new()
            )
            .is_err()
        );
        let stopped = SyncService::abandon(
            &fixture.database,
            &root.paths,
            fixture.store.as_ref(),
            request.operation_id,
        )
        .unwrap();
        assert!(stopped.abandon_requested && stopped.local.receipt.is_none());
        assert!(matches!(
            stopped.status.status,
            crate::domain::operation::OperationStatus::Cancelled
        ));
        assert_eq!(
            before,
            fingerprint(&fixture.database.collect_portable_metadata().unwrap()).unwrap()
        );
        SyncTargetService::save(&fixture.database, &edit_request(&fixture)).unwrap();
        assert_eq!(fixture.http.request_list.lock().unwrap().len(), 4);
    });
}

#[test]
fn bidirectional_real_local_commit_and_conditional_remote_publication_use_the_frozen_merged_archive()
 {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let (fixture, previews, import, bytes) = prepared(&root).await;
        let request = request(&fixture, &root, &previews, import, &bytes);
        let view = apply(&fixture, &root, &previews, &request, &bytes).unwrap();
        assert!(view.archive_frozen && view.local.receipt.is_some());
        assert!(matches!(
            view.status.status,
            crate::domain::operation::OperationStatus::RecoveryRequired
        ));
        assert_eq!(
            view.remote.as_ref().unwrap().stage,
            PublicationStage::Prepared
        );
        assert!(SyncTargetService::save(&fixture.database, &edit_request(&fixture)).is_err());
        let plan = fixture
            .database
            .sync_execution_plan(request.operation_id)
            .unwrap();
        let archive = sync_archive::read(&root.paths, &plan.publication_plan).unwrap();
        let (_, merged) = PortableSnapshotService::decode(
            &archive,
            &plan.publication_plan.next.archive_sha256,
            &CancellationToken::new(),
        )
        .unwrap();
        assert_eq!(
            crate::application::portable_export_service::content_hash(&merged).unwrap(),
            request.expected_content_sha256
        );
        // 本机应用后的用户修改不进入本次已经冻结的远端归档。
        fixture
            .database
            .connection
            .lock()
            .unwrap()
            .execute(
                "UPDATE prompts SET content='later-local-edit',revision=revision+1",
                [],
            )
            .unwrap();
        enqueue_upload(&fixture, &root, request.operation_id);
        let saved = run(&fixture, &root, request.operation_id).await.unwrap();
        assert!(matches!(
            saved.status.status,
            crate::domain::operation::OperationStatus::Completed
        ));
        assert_eq!(saved.remote.unwrap().stage, PublicationStage::Completed);
        let request_list = fixture.http.request_list.lock().unwrap();
        assert_eq!(request_list.len(), 10);
        assert_eq!(request_list[6].body, archive);
        assert_eq!(request_list[7].header_map["if-match"], "\"head\"");
        drop(request_list);
        let content: String = fixture
            .database
            .connection
            .lock()
            .unwrap()
            .query_row("SELECT content FROM prompts", [], |row| row.get(0))
            .unwrap();
        assert_eq!(content, "later-local-edit");
        let replay = apply(&fixture, &root, &previews, &request, &[]).unwrap();
        assert!(matches!(
            replay.status.status,
            crate::domain::operation::OperationStatus::Completed
        ));
        assert_eq!(fixture.http.request_list.lock().unwrap().len(), 10);
        SyncTargetService::save(&fixture.database, &edit_request(&fixture)).unwrap();
    });
}

#[test]
fn bidirectional_keep_all_local_produces_a_real_zero_change_receipt_and_uploads_the_selected_local_content()
 {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let (fixture, previews, mut import, bytes) = prepared(&root).await;
        let before = fingerprint(&fixture.database.collect_portable_metadata().unwrap()).unwrap();
        for selection in &mut import.plan.selection_list {
            selection.choice = PortableImportChoice::KeepLocal;
        }
        let request = request(&fixture, &root, &previews, import, &bytes);
        let view = apply(&fixture, &root, &previews, &request, &bytes).unwrap();
        assert_eq!(view.local.receipt.unwrap().object_count, 0);
        assert_eq!(
            before,
            fingerprint(&fixture.database.collect_portable_metadata().unwrap()).unwrap()
        );
        enqueue_upload(&fixture, &root, request.operation_id);
        assert!(matches!(
            run(&fixture, &root, request.operation_id)
                .await
                .unwrap()
                .status
                .status,
            crate::domain::operation::OperationStatus::Completed
        ));
    });
}

#[test]
fn bidirectional_changed_merge_digest_or_missing_upload_confirmation_never_registers_a_task() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let (fixture, previews, import, bytes) = prepared(&root).await;
        let original = request(&fixture, &root, &previews, import, &bytes);
        for variant in ["hash", "replace", "credentials"] {
            let mut request = original.clone();
            match variant {
                "hash" => request.expected_content_sha256 = "0".repeat(64),
                "replace" => request.confirm_replace_remote = false,
                _ => request.confirm_no_embedded_credentials = false,
            }
            assert!(apply(&fixture, &root, &previews, &request, &bytes).is_err());
            assert!(
                fixture
                    .database
                    .sync_execution_plan(request.operation_id)
                    .is_err()
            );
            assert!(
                fixture
                    .database
                    .import_execution(request.import_request.operation_id)
                    .unwrap()
                    .is_none()
            );
        }
    });
}

#[test]
fn bidirectional_parent_and_import_registration_roll_back_together_on_child_sql_failure() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let (fixture, previews, import, bytes) = prepared(&root).await;
        let request = request(&fixture, &root, &previews, import, &bytes);
        fixture.database.connection.lock().unwrap().execute_batch("CREATE TRIGGER reject_sync_child BEFORE INSERT ON operations WHEN json_extract(NEW.cursor_json,'$.action')='portable_import_execute' BEGIN SELECT RAISE(ABORT,'injected child registration failure'); END;").unwrap();
        assert!(apply(&fixture, &root, &previews, &request, &bytes).is_err());
        assert!(
            fixture
                .database
                .sync_execution_plan(request.operation_id)
                .is_err()
        );
        assert!(
            fixture
                .database
                .import_execution(request.import_request.operation_id)
                .unwrap()
                .is_none()
        );
        assert_eq!(
            fs::read_dir(&root.paths.sync_archive_dir).unwrap().count(),
            0
        );
        SyncTargetService::save(&fixture.database, &edit_request(&fixture)).unwrap();
    });
}

#[test]
fn bidirectional_complete_archive_with_failed_freeze_checkpoint_recovers_before_local_application()
{
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let (fixture, previews, import, bytes) = prepared(&root).await;
        let request = request(&fixture, &root, &previews, import, &bytes);
        let before = fingerprint(&fixture.database.collect_portable_metadata().unwrap()).unwrap();
        FILE_PUBLISH_HOOK.with_borrow_mut(|slot| {
            *slot = Some(Box::new(|boundary| {
                if boundary == FilePublishBoundary::Published {
                    Err(CommandError::internal("注入完整归档发布后中断"))
                } else {
                    Ok(())
                }
            }))
        });
        let hook = Hook;
        assert!(apply(&fixture, &root, &previews, &request, &bytes).is_err());
        drop(hook);
        let view = fixture
            .database
            .sync_execution_view(request.operation_id)
            .unwrap();
        assert!(!view.archive_frozen && view.local.receipt.is_none());
        assert_eq!(
            before,
            fingerprint(&fixture.database.collect_portable_metadata().unwrap()).unwrap()
        );
        assert!(
            PortableExecutionService::resume(
                &fixture.database,
                &root.paths,
                fixture.store.as_ref(),
                request.import_request.operation_id,
                &bytes,
                &CancellationToken::new()
            )
            .is_err()
        );
        let plan = fixture
            .database
            .sync_execution_plan(request.operation_id)
            .unwrap();
        assert!(
            fixture
                .database
                .prepare_remote_publication(&plan.publication_plan)
                .is_err()
        );
        let view = SyncService::resume_local(
            &fixture.database,
            &root.paths,
            fixture.store.as_ref(),
            request.operation_id,
            &bytes,
            &CancellationToken::new(),
        )
        .unwrap();
        assert!(view.archive_frozen && view.local.receipt.is_some());
        enqueue_upload(&fixture, &root, request.operation_id);
        assert!(matches!(
            run(&fixture, &root, request.operation_id)
                .await
                .unwrap()
                .status
                .status,
            crate::domain::operation::OperationStatus::Completed
        ));
    });
}

#[test]
fn bidirectional_remote_conflict_preserves_local_commit_and_reports_the_two_actual_outcomes() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let (fixture, previews, import, bytes) = prepared(&root).await;
        let request = request(&fixture, &root, &previews, import, &bytes);
        apply(&fixture, &root, &previews, &request, &bytes).unwrap();
        fixture.http.enqueue(Reply::new(
            StatusCode::OK,
            Some("\"another-writer\""),
            &fixture.index.encode().unwrap(),
        ));
        let view = run(&fixture, &root, request.operation_id).await.unwrap();
        assert!(view.local.receipt.is_some());
        assert_eq!(view.remote.unwrap().stage, PublicationStage::Conflict);
        assert!(matches!(
            view.status.status,
            crate::domain::operation::OperationStatus::Failed
        ));
        assert_eq!(
            fixture
                .database
                .collect_portable_metadata()
                .unwrap()
                .prompt_list[0]
                .content,
            "远端真实快照正文"
        );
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
fn bidirectional_cancel_before_remote_writes_uses_child_boundary_and_keeps_the_local_commit() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let (fixture, previews, import, bytes) = prepared(&root).await;
        let request = request(&fixture, &root, &previews, import, &bytes);
        apply(&fixture, &root, &previews, &request, &bytes).unwrap();
        assert!(
            SyncService::abandon(
                &fixture.database,
                &root.paths,
                fixture.store.as_ref(),
                request.operation_id
            )
            .is_err()
        );
        fixture
            .database
            .cancel_sync_execution_if_known(request.operation_id)
            .unwrap()
            .unwrap();
        let view = run(&fixture, &root, request.operation_id).await.unwrap();
        assert!(view.local.receipt.is_some());
        assert_eq!(view.remote.unwrap().stage, PublicationStage::Cancelled);
        assert!(matches!(
            view.status.status,
            crate::domain::operation::OperationStatus::Cancelled
        ));
        assert_eq!(fixture.http.request_list.lock().unwrap().len(), 4);
    });
}
