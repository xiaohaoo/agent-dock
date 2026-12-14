use super::*;
use crate::{
    application::{
        portable_execution_service::{PortableExecutionService as Service, PortableImportRuntime},
        portable_preview_service::{PortablePreviewService, PortablePreviewStore},
        portable_snapshot_service::{PortableSnapshotContent, PortableSnapshotService},
    },
    domain::{
        portable_execution::*, portable_import::*, portable_preview::*, portable_snapshot::*,
    },
    platform::filesystem::{FILE_PUBLISH_HOOK, FilePublishBoundary},
};
use std::collections::BTreeMap;
use tokio_util::sync::CancellationToken;

mod incoming_cleanup;

fn review(
    database: &Database,
    root: &TestRoot,
    keys: &dyn CredentialStore,
    content: &PortableSnapshotContent,
) -> (PortablePreviewStore, PortableImportExecuteRequest, Vec<u8>) {
    let archive = PortableSnapshotService::encode(content, &CancellationToken::new()).unwrap();
    let previews = PortablePreviewStore::default();
    let lease = previews
        .reserve(PortablePreviewInput {
            operation_id: Uuid::new_v4(),
            archive_sha256: archive.archive_sha256.clone(),
        })
        .unwrap();
    let page = PortablePreviewService::run(database, &root.paths, lease, &archive.archive).unwrap();
    let local = super::portable_snapshot::capture(database, root).snapshot;
    let plan = PortableImportPlanRequest {
        preview_operation_id: page.operation_id,
        archive_sha256: archive.archive_sha256,
        expected_preview_sha256: page.preview_sha256,
        expected_local_snapshot_sha256: page.local_snapshot_sha256,
        selection_list: super::portable_import::selections(
            &content.snapshot,
            &local,
            PortableImportChoice::UseIncoming,
        ),
    };
    let review = Service::review(
        database,
        &root.paths,
        keys,
        &previews,
        &plan,
        &archive.archive,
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
        remote_source: None,
    };
    (previews, request, archive.archive)
}
fn fixture(
    root: &TestRoot,
) -> (
    Database,
    MemoryCredentialStore,
    PortablePreviewStore,
    PortableImportExecuteRequest,
    Vec<u8>,
    PortableSnapshot,
) {
    let (database, keys, local, target) = super::portable_resource_backup::fixture(root);
    let mut incoming = super::portable_metadata::changed_snapshot(&local);
    incoming.skill_list[0].file_list = target.snapshot.skill_list[0].file_list.clone();
    incoming.skill_list[0].content_hash = target.snapshot.skill_list[0].content_hash.clone();
    let content = PortableSnapshotContent {
        resource_map: BTreeMap::from([(
            incoming.skill_list[0].file_list[0].archive_path(incoming.skill_list[0].id),
            b"changed".to_vec(),
        )]),
        snapshot: incoming,
    };
    let (previews, request, archive) = review(&database, root, &keys, &content);
    (database, keys, previews, request, archive, local)
}
fn start(
    database: &Database,
    root: &TestRoot,
    keys: &dyn CredentialStore,
    previews: &PortablePreviewStore,
    request: &PortableImportExecuteRequest,
    archive: &[u8],
) -> Result<PortableImportExecutionView, CommandError> {
    Service::start(
        database,
        &root.paths,
        keys,
        previews,
        request,
        archive,
        &CancellationToken::new(),
    )
}
fn metadata_hash(database: &Database) -> String {
    metadata_fingerprint(&database.collect_portable_metadata().unwrap()).unwrap()
}
fn skill_path(root: &TestRoot, local: &PortableSnapshot) -> PathBuf {
    root.paths
        .skills_dir
        .join(local.skill_list[0].id.to_string())
        .join("SKILL.md")
}
struct Hook;
impl Hook {
    fn new(callback: impl Fn(FilePublishBoundary) -> Result<(), CommandError> + 'static) -> Self {
        FILE_PUBLISH_HOOK.with_borrow_mut(|slot| *slot = Some(Box::new(callback)));
        Self
    }
}
impl Drop for Hook {
    fn drop(&mut self) {
        FILE_PUBLISH_HOOK.with_borrow_mut(|slot| *slot = None);
    }
}
fn publication_hook(root: &TestRoot, id: Uuid, cancel: bool) -> Hook {
    let path = root.paths.database_path.clone();
    Hook::new(move |boundary| {
        if boundary != FilePublishBoundary::Published {
            return Ok(());
        }
        let connection = rusqlite::Connection::open(&path).unwrap();
        let started:bool=connection.query_row("SELECT EXISTS(SELECT 1 FROM operations WHERE json_extract(cursor_json,'$.action')='portable_resource_publish')",[],|row|row.get(0)).unwrap();
        if !started {
            return Ok(());
        }
        if cancel {
            connection.execute("UPDATE operations SET cancel_requested=1,status='cancel_requested' WHERE operation_id=?1",[id.to_string()]).unwrap();
            Ok(())
        } else {
            Err(CommandError::internal("注入受管发布中断"))
        }
    })
}

#[test]
fn portable_execution_real_preview_review_and_ten_kind_import_commit_with_historical_replay() {
    let root = TestRoot::new();
    let (database, keys, previews, request, archive, local) = fixture(&root);
    let before_inventory = fingerprint(&database.export_credential_inventory().unwrap()).unwrap();
    let first = start(&database, &root, &keys, &previews, &request, &archive).unwrap();
    assert_eq!(first.receipt.as_ref().unwrap().object_count, 10);
    assert!(matches!(
        first.status.status,
        crate::domain::operation::OperationStatus::Committed
    ));
    assert!(first.publication_started && !first.needs_archive);
    assert_eq!(fs::read(skill_path(&root, &local)).unwrap(), b"changed");
    assert_eq!(
        fingerprint(&database.export_credential_inventory().unwrap()).unwrap(),
        before_inventory
    );
    assert!(database.pending_import_executions().unwrap().is_empty());
    let cursor: String = database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT cursor_json FROM operations WHERE operation_id=?1",
            [request.operation_id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    assert!(!cursor.contains("fixture-original-secret-never-export"));
    assert!(!cursor.contains(&root.paths.executable_dir.to_string_lossy().to_string()));
    previews.forget(request.plan.preview_operation_id).unwrap();
    fs::write(skill_path(&root, &local), b"user-edited-after-import").unwrap();
    database
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE providers SET name='after-import',revision=revision+1",
            [],
        )
        .unwrap();
    let after = metadata_hash(&database);
    drop(database);
    let database = Database::open(&root.paths).unwrap();
    let replay = start(&database, &root, &keys, &previews, &request, &[]).unwrap();
    assert_eq!(
        fingerprint(&first.receipt).unwrap(),
        fingerprint(&replay.receipt).unwrap()
    );
    assert_eq!(metadata_hash(&database), after);
    assert_eq!(
        fs::read(skill_path(&root, &local)).unwrap(),
        b"user-edited-after-import"
    );
    assert!(Service::rollback(&database, &root.paths, &keys, request.operation_id).is_err());
}

#[test]
fn portable_execution_changed_review_retention_and_directory_authorization_stop_before_registration()
 {
    for variant in ["review", "credential", "directory", "directory_wrong"] {
        let root = TestRoot::new();
        let (database, keys, previews, mut request, archive, local) = fixture(&root);
        match variant {
            "review" => request.review_sha256 = "0".repeat(64),
            "credential" => request.credential_owner_set.clear(),
            "directory" => request.project_directory_map.clear(),
            _ => {
                *request.project_directory_map.values_mut().next().unwrap() =
                    "different-relative-directory".into();
            }
        }
        let before = fs::read(skill_path(&root, &local)).unwrap();
        let backup_count = fs::read_dir(&root.paths.backup_dir).unwrap().count();
        assert!(start(&database, &root, &keys, &previews, &request, &archive).is_err());
        assert!(
            database
                .import_execution(request.operation_id)
                .unwrap()
                .is_none()
        );
        assert_eq!(fs::read(skill_path(&root, &local)).unwrap(), before);
        assert_eq!(
            fs::read_dir(&root.paths.backup_dir).unwrap().count(),
            backup_count
        );
    }
}

#[test]
fn portable_execution_preparation_interruption_reopens_and_requires_identical_archive() {
    let root = TestRoot::new();
    let (database, keys, previews, request, archive, local) = fixture(&root);
    let before = fs::read(skill_path(&root, &local)).unwrap();
    let hook = Hook::new(|boundary| {
        if boundary == FilePublishBoundary::Published {
            Err(CommandError::internal("注入恢复点发布中断"))
        } else {
            Ok(())
        }
    });
    assert!(start(&database, &root, &keys, &previews, &request, &archive).is_err());
    drop(hook);
    let view = database
        .import_execution_view(request.operation_id)
        .unwrap();
    assert!(view.needs_archive && !view.publication_started && view.receipt.is_none());
    assert_eq!(fs::read(skill_path(&root, &local)).unwrap(), before);
    drop(database);
    drop(previews);
    let database = Database::open(&root.paths).unwrap();
    for content in [&[][..], b"wrong archive".as_slice()] {
        assert!(
            Service::resume(
                &database,
                &root.paths,
                &keys,
                request.operation_id,
                content,
                &CancellationToken::new()
            )
            .is_err()
        );
    }
    let result = Service::resume(
        &database,
        &root.paths,
        &keys,
        request.operation_id,
        &archive,
        &CancellationToken::new(),
    )
    .unwrap();
    assert!(result.receipt.is_some());
}

#[test]
fn portable_execution_published_interruption_recovers_without_preview_or_archive() {
    let root = TestRoot::new();
    let (database, keys, previews, request, archive, _) = fixture(&root);
    let before = metadata_hash(&database);
    let hook = publication_hook(&root, request.operation_id, false);
    assert!(start(&database, &root, &keys, &previews, &request, &archive).is_err());
    drop(hook);
    assert_eq!(metadata_hash(&database), before);
    assert!(
        !database
            .import_execution_view(request.operation_id)
            .unwrap()
            .needs_archive
    );
    drop(database);
    drop(previews);
    let database = Database::open(&root.paths).unwrap();
    let result = Service::resume(
        &database,
        &root.paths,
        &keys,
        request.operation_id,
        &[],
        &CancellationToken::new(),
    )
    .unwrap();
    assert!(result.receipt.is_some());
    assert_ne!(metadata_hash(&database), before);
}

#[test]
fn portable_execution_parent_status_commit_failure_reconciles_child_receipt_after_user_changes() {
    let root = TestRoot::new();
    let (database, keys, previews, request, archive, local) = fixture(&root);
    database.connection.lock().unwrap().execute_batch("CREATE TRIGGER reject_parent_status BEFORE UPDATE OF status ON operations WHEN json_extract(NEW.cursor_json,'$.action')='portable_import_execute' AND NEW.status='committed' BEGIN SELECT RAISE(ABORT,'injected parent receipt failure');END;").unwrap();
    assert!(start(&database, &root, &keys, &previews, &request, &archive).is_err());
    let view = database
        .import_execution_view(request.operation_id)
        .unwrap();
    assert!(view.receipt.is_some());
    database.connection.lock().unwrap().execute_batch("DROP TRIGGER reject_parent_status;UPDATE providers SET name='edited-after-child-commit',revision=revision+1;").unwrap();
    fs::write(skill_path(&root, &local), b"after-child-commit").unwrap();
    let after = metadata_hash(&database);
    drop(database);
    let database = Database::open(&root.paths).unwrap();
    let result = Service::resume(
        &database,
        &root.paths,
        &keys,
        request.operation_id,
        &[],
        &CancellationToken::new(),
    )
    .unwrap();
    assert!(matches!(
        result.status.status,
        crate::domain::operation::OperationStatus::Committed
    ));
    assert_eq!(metadata_hash(&database), after);
    assert_eq!(
        fs::read(skill_path(&root, &local)).unwrap(),
        b"after-child-commit"
    );
}

#[test]
fn portable_execution_parent_only_cancel_during_publish_rolls_back_files_before_reporting_cancelled()
 {
    let root = TestRoot::new();
    let (database, keys, previews, request, archive, local) = fixture(&root);
    let before = fs::read(skill_path(&root, &local)).unwrap();
    let hash = metadata_hash(&database);
    let hook = publication_hook(&root, request.operation_id, true);
    let attempted = start(&database, &root, &keys, &previews, &request, &archive);
    drop(hook);
    if let Err(error) = attempted {
        assert!(matches!(error.code, ErrorCode::Cancelled));
    }
    let view = database
        .import_execution_view(request.operation_id)
        .unwrap();
    assert!(view.receipt.is_none());
    assert!(matches!(
        view.status.status,
        crate::domain::operation::OperationStatus::Cancelled
    ));
    assert_eq!(fs::read(skill_path(&root, &local)).unwrap(), before);
    assert_eq!(metadata_hash(&database), hash);
}

#[test]
fn portable_execution_explicit_abandon_before_and_after_publication_preserves_original_configuration()
 {
    for published in [false, true] {
        let root = TestRoot::new();
        let (database, keys, previews, request, archive, local) = fixture(&root);
        let before = fs::read(skill_path(&root, &local)).unwrap();
        let hash = metadata_hash(&database);
        let hook = if published {
            publication_hook(&root, request.operation_id, false)
        } else {
            Hook::new(|boundary| {
                if boundary == FilePublishBoundary::Published {
                    Err(CommandError::internal("注入准备中断"))
                } else {
                    Ok(())
                }
            })
        };
        assert!(start(&database, &root, &keys, &previews, &request, &archive).is_err());
        drop(hook);
        let view = Service::rollback(&database, &root.paths, &keys, request.operation_id).unwrap();
        assert!(matches!(
            view.status.status,
            crate::domain::operation::OperationStatus::RolledBack
        ));
        assert!(view.receipt.is_none());
        assert_eq!(fs::read(skill_path(&root, &local)).unwrap(), before);
        assert_eq!(metadata_hash(&database), hash);
        let replay = Service::resume(
            &database,
            &root.paths,
            &keys,
            request.operation_id,
            &[],
            &CancellationToken::new(),
        )
        .unwrap();
        assert!(replay.receipt.is_none());
    }
}

#[test]
fn portable_execution_missing_credentials_require_explicit_acceptance_and_stay_unlinked() {
    let source = TestRoot::new();
    let (source_database, _) = super::portable_export::fixture(&source);
    let content = super::portable_snapshot::capture(&source_database, &source);
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let keys = MemoryCredentialStore(Mutex::new(HashMap::new()));
    let (previews, mut request, archive) = review(&database, &root, &keys, &content);
    assert!(request.credential_owner_set.is_empty());
    request.accept_unlinked_credentials = false;
    assert!(start(&database, &root, &keys, &previews, &request, &archive).is_err());
    assert!(
        database
            .import_execution(request.operation_id)
            .unwrap()
            .is_none()
    );
    request.accept_unlinked_credentials = true;
    assert!(
        start(&database, &root, &keys, &previews, &request, &archive)
            .unwrap()
            .receipt
            .is_some()
    );
    assert!(
        database
            .export_credential_inventory()
            .unwrap()
            .reference_list
            .is_empty()
    );
}

#[test]
fn portable_execution_stale_preview_and_incompatible_retention_do_not_create_parent() {
    for changed_connection in [false, true] {
        let root = TestRoot::new();
        let (database, keys, previews, mut request, mut archive, local) = fixture(&root);
        if changed_connection {
            let mut content = PortableSnapshotService::decode(
                &archive,
                &request.plan.archive_sha256,
                &CancellationToken::new(),
            )
            .unwrap()
            .1;
            content.snapshot.provider_list[0].base_url = "https://different.example/v1".into();
            previews.forget(request.plan.preview_operation_id).unwrap();
            let (next_previews, next_request, next_archive) =
                review(&database, &root, &keys, &content);
            request = next_request;
            archive = next_archive;
            assert!(start(&database, &root, &keys, &next_previews, &request, &archive).is_err());
        } else {
            database
                .connection
                .lock()
                .unwrap()
                .execute(
                    "UPDATE providers SET name='external-change',revision=revision+1",
                    [],
                )
                .unwrap();
            assert!(start(&database, &root, &keys, &previews, &request, &archive).is_err());
        }
        assert!(
            database
                .import_execution(request.operation_id)
                .unwrap()
                .is_none()
        );
        assert!(
            String::from_utf8(fs::read(skill_path(&root, &local)).unwrap())
                .unwrap()
                .contains("fixture-original-secret")
        );
    }
}

#[test]
fn portable_execution_existing_operation_binds_original_authorization_and_unknown_fields_are_rejected()
 {
    let root = TestRoot::new();
    let (database, keys, previews, mut request, archive, _) = fixture(&root);
    let hook = publication_hook(&root, request.operation_id, false);
    assert!(start(&database, &root, &keys, &previews, &request, &archive).is_err());
    drop(hook);
    request.accept_unlinked_credentials = false;
    assert!(matches!(
        start(&database, &root, &keys, &previews, &request, &archive)
            .err()
            .unwrap()
            .code,
        ErrorCode::OperationIdConflict
    ));
    database.connection.lock().unwrap().execute("UPDATE operations SET cursor_json=json_set(cursor_json,'$.unknown',1) WHERE operation_id=?1",[request.operation_id.to_string()]).unwrap();
    assert!(
        database
            .import_execution_view(request.operation_id)
            .is_err()
    );
}

#[test]
fn portable_execution_runtime_excludes_parallel_work_and_releases_on_drop() {
    let runtime = PortableImportRuntime::default();
    let id = Uuid::new_v4();
    let lease = runtime.reserve(id).unwrap();
    assert!(runtime.reserve(Uuid::new_v4()).is_err());
    runtime.cancel(id).unwrap();
    assert!(lease.cancel.is_cancelled());
    drop(lease);
    assert!(runtime.reserve(Uuid::new_v4()).is_ok());
    assert!(runtime.reserve(Uuid::nil()).is_err());
}

#[test]
fn portable_execution_cancelled_preparation_keeps_terminal_status_on_repeated_abandon() {
    let root = TestRoot::new();
    let (database, keys, previews, request, archive, local) = fixture(&root);
    let before = fs::read(skill_path(&root, &local)).unwrap();
    let cancel = CancellationToken::new();
    let notification = cancel.clone();
    let hook = Hook::new(move |boundary| {
        if boundary == FilePublishBoundary::Published {
            notification.cancel();
        }
        Ok(())
    });
    let failure = Service::start(
        &database,
        &root.paths,
        &keys,
        &previews,
        &request,
        &archive,
        &cancel,
    )
    .err()
    .unwrap();
    drop(hook);
    assert!(matches!(failure.code, ErrorCode::Cancelled));
    for _ in 0..2 {
        let view = Service::rollback(&database, &root.paths, &keys, request.operation_id).unwrap();
        assert!(matches!(
            view.status.status,
            crate::domain::operation::OperationStatus::Cancelled
        ));
        assert!(!view.publication_started && view.receipt.is_none());
    }
    assert_eq!(fs::read(skill_path(&root, &local)).unwrap(), before);
}

#[test]
fn portable_execution_binary_frame_enforces_boundaries_types_and_unknown_fields() {
    let id = Uuid::new_v4();
    let json = serde_json::to_vec(&serde_json::json!({"operationId":id})).unwrap();
    let mut bytes = (json.len() as u32).to_le_bytes().to_vec();
    bytes.extend_from_slice(&json);
    bytes.extend_from_slice(b"archive");
    let (input, archive) = decode_import_frame::<PortableImportResumeRequest>(&bytes).unwrap();
    assert_eq!(input.operation_id, id);
    assert_eq!(archive, b"archive");
    for invalid in [
        vec![],
        vec![0, 0, 0],
        vec![0, 0, 0, 0],
        vec![255, 255, 255, 255],
        vec![5, 0, 0, 0, b'{'],
    ] {
        assert!(decode_import_frame::<PortableImportResumeRequest>(&invalid).is_err());
    }
    let invalid =
        serde_json::to_vec(&serde_json::json!({"operationId":id,"unknown":true})).unwrap();
    let mut frame = (invalid.len() as u32).to_le_bytes().to_vec();
    frame.extend(invalid);
    assert!(decode_import_frame::<PortableImportResumeRequest>(&frame).is_err());
}
