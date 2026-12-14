use super::*;
use crate::{
    application::{
        portable_preview_service::{PortablePreviewService, PortablePreviewStore},
        portable_snapshot_service::{PortableSnapshotContent, PortableSnapshotService},
    },
    domain::portable_preview::*,
    platform::filesystem::sha256_bytes,
};
use tokio_util::sync::CancellationToken;

fn query(operation_id: Uuid) -> PortablePreviewQuery {
    PortablePreviewQuery {
        operation_id,
        cursor: None,
        limit: 200,
        kind: None,
        state: None,
    }
}
fn preview(
    content: &PortableSnapshotContent,
    root: &TestRoot,
    database: &Database,
    store: &PortablePreviewStore,
) -> PortablePreviewPage {
    let archive = PortableSnapshotService::encode(content, &CancellationToken::new()).unwrap();
    let input = PortablePreviewInput {
        operation_id: Uuid::new_v4(),
        archive_sha256: archive.archive_sha256,
    };
    let lease = store.reserve(input).unwrap();
    PortablePreviewService::run(database, &root.paths, lease, &archive.archive).unwrap()
}

#[test]
fn portable_preview_same_ids_and_canonical_unordered_collections_are_identical() {
    let root = TestRoot::new();
    let (database, _) = super::portable_snapshot::fixture(&root);
    let mut local = super::portable_snapshot::capture(&database, &root).snapshot;
    let mut model = local.provider_list[0].model_list[0].clone();
    model.id = Uuid::new_v4();
    model.model_id = "model-b".into();
    local.provider_list[0].model_list.push(model);
    let mut incoming = local.clone();
    incoming.provider_list[0].model_list.reverse();
    incoming.skill_list[0].file_list.reverse();
    incoming.project_list[0].snapshot.tool_list[0]
        .resource_snapshot_list
        .reverse();
    let item_list = compare_snapshots(&incoming, &local).unwrap();
    assert_eq!(item_list.len(), 10);
    assert!(
        item_list
            .iter()
            .all(|item| item.state == PortableObjectState::Identical
                && item.existing_hash.as_ref() == Some(&item.incoming_hash))
    );
}

#[test]
fn portable_preview_revisions_prices_and_executable_capabilities_change_object_fingerprints() {
    let root = TestRoot::new();
    let (database, _) = super::portable_snapshot::fixture(&root);
    let local = super::portable_snapshot::capture(&database, &root).snapshot;
    let mut incoming = local.clone();
    incoming.pricing_list[0].price.input_per_million_nano_usd = Some(1000);
    incoming.skill_list[0].file_list[0].is_executable =
        !incoming.skill_list[0].file_list[0].is_executable;
    incoming.provider_list[0].revision = 9_007_199_254_740_993;
    let item_list = compare_snapshots(&incoming, &local).unwrap();
    assert_eq!(
        item_list
            .iter()
            .filter(|item| item.state == PortableObjectState::Conflict)
            .count(),
        3
    );
    let provider = item_list
        .iter()
        .find(|item| item.kind == PortableObjectKind::Provider)
        .unwrap();
    assert_eq!(provider.incoming_revision, "9007199254740993");
    let json = serde_json::to_string(provider).unwrap();
    assert!(json.contains("\"incomingRevision\":\"9007199254740993\""));
}

#[test]
fn portable_preview_same_names_on_another_device_are_identity_collisions_without_automatic_uuid_mapping()
 {
    let source = TestRoot::new();
    let (source_database, _) = super::portable_snapshot::fixture(&source);
    let target = TestRoot::new();
    let (target_database, _) = super::portable_snapshot::fixture(&target);
    let incoming = super::portable_snapshot::capture(&source_database, &source);
    let local = super::portable_snapshot::capture(&target_database, &target);
    let item_list = compare_snapshots(&incoming.snapshot, &local.snapshot).unwrap();
    for kind in [
        PortableObjectKind::Provider,
        PortableObjectKind::Mcp,
        PortableObjectKind::Prompt,
        PortableObjectKind::SkillRepo,
        PortableObjectKind::Project,
    ] {
        let item = item_list.iter().find(|item| item.kind == kind).unwrap();
        assert_eq!(item.state, PortableObjectState::IdentityCollision);
        assert!(item.existing_hash.is_none());
        assert_eq!(item.collision_list.len(), 1);
        assert_ne!(item.collision_list[0].identity, item.identity);
    }
    let skill = item_list
        .iter()
        .find(|item| item.kind == PortableObjectKind::Skill)
        .unwrap();
    assert_eq!(
        skill.state,
        PortableObjectState::Added,
        "Skill 名称本来就不要求唯一"
    );
}

#[test]
fn portable_preview_nested_model_uuid_owned_by_another_provider_blocks_ordinary_replacement() {
    let root = TestRoot::new();
    let (database, _) = super::portable_snapshot::fixture(&root);
    let mut local = super::portable_snapshot::capture(&database, &root).snapshot;
    let mut other = local.provider_list[0].clone();
    other.id = Uuid::new_v4();
    other.name = "其他 Provider".into();
    other.model_list[0].id = Uuid::new_v4();
    let mut incoming = local.clone();
    incoming.provider_list[0].model_list[0].id = other.model_list[0].id;
    let other_id = other.id;
    local.provider_list.push(other);
    let item_list = compare_snapshots(&incoming, &local).unwrap();
    let item = item_list
        .iter()
        .find(|item| item.kind == PortableObjectKind::Provider)
        .unwrap();
    assert_eq!(item.state, PortableObjectState::IdentityCollision);
    assert_eq!(item.collision_list[0].identity, other_id.to_string());
}

#[test]
fn portable_preview_real_archive_is_read_only_and_receipt_has_no_resource_body_names_or_credentials()
 {
    let source = TestRoot::new();
    let (source_database, _) = super::portable_snapshot::fixture(&source);
    let content = super::portable_snapshot::capture(&source_database, &source);
    let target = TestRoot::new();
    let database = Database::open(&target.paths).unwrap();
    let before =
        serde_json::to_vec(&super::portable_snapshot::capture(&database, &target).snapshot)
            .unwrap();
    let store = PortablePreviewStore::default();
    let page = preview(&content, &target, &database, &store);
    assert_eq!(page.counts.total, 10);
    assert_eq!(page.counts.added, 10);
    assert_eq!(
        page.counts.identical + page.counts.conflict + page.counts.identity_collision,
        0
    );
    assert!(page.counts.reassociation > 0);
    assert_eq!(
        before,
        serde_json::to_vec(&super::portable_snapshot::capture(&database, &target).snapshot)
            .unwrap()
    );
    assert_eq!(fs::read_dir(&target.paths.skills_dir).unwrap().count(), 0);
    assert_eq!(
        fs::read_dir(&target.paths.sync_archive_dir)
            .unwrap()
            .count(),
        0
    );
    let status = database.operation_status(page.operation_id).unwrap();
    assert!(matches!(
        status.status,
        crate::domain::operation::OperationStatus::Completed
    ));
    assert_eq!(status.progress_current, 3);
    let receipt: String = database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT cursor_json FROM operations WHERE operation_id=?1",
            [page.operation_id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    for excluded in [
        "可移植",
        "项目说明",
        "SKILL.md",
        "REFERENCE_MARKER",
        "NATIVE_PATH_MARKER",
        "keychain",
        "archiveBase64",
        "source_url",
    ] {
        assert!(!receipt.contains(excluded), "{excluded}");
    }
    let json = serde_json::to_string(&store.page(&query(page.operation_id)).unwrap()).unwrap();
    for excluded in [
        "项目说明",
        "使用中文",
        "#!/bin/sh",
        "REFERENCE_MARKER",
        "NATIVE_PATH_MARKER",
        "keychain_service",
        "keychain_account",
    ] {
        assert!(!json.contains(excluded), "{excluded}");
    }
}

#[test]
fn portable_preview_pagination_is_bound_to_filters_and_cannot_be_read_after_forget() {
    let source = TestRoot::new();
    let (source_database, _) = super::portable_snapshot::fixture(&source);
    let content = super::portable_snapshot::capture(&source_database, &source);
    let target = TestRoot::new();
    let database = Database::open(&target.paths).unwrap();
    let store = PortablePreviewStore::default();
    let page = preview(&content, &target, &database, &store);
    let mut request = query(page.operation_id);
    request.limit = 1;
    let first = store.page(&request).unwrap();
    assert_eq!(first.items.len(), 1);
    assert!(first.has_more);
    request.cursor = first.next_cursor;
    let second = store.page(&request).unwrap();
    assert_ne!(first.items[0].kind, second.items[0].kind);
    assert_eq!(first.preview_sha256, second.preview_sha256);
    request.kind = Some(PortableObjectKind::Mcp);
    assert!(matches!(
        store.page(&request).unwrap_err().code,
        ErrorCode::InvalidInput
    ));
    request.cursor = None;
    let mcp_page = store.page(&request).unwrap();
    assert_eq!(mcp_page.items.len(), 1);
    assert!(!mcp_page.has_more);
    request.limit = 201;
    assert!(store.page(&request).is_err());
    store.forget(page.operation_id).unwrap();
    store.forget(page.operation_id).unwrap();
    assert!(matches!(
        store.page(&query(page.operation_id)).unwrap_err().code,
        ErrorCode::NotFound
    ));
    assert!(
        database.operation_status(page.operation_id).is_ok(),
        "清除内存预览不删除操作收据"
    );
}

#[test]
fn portable_preview_existing_references_remain_unverified_and_identity_changes_require_reassociation()
 {
    let root = TestRoot::new();
    let (database, _) = super::portable_snapshot::fixture(&root);
    database
        .connection
        .lock()
        .unwrap()
        .execute("UPDATE providers SET auth_type='api_key'", [])
        .unwrap();
    let content = super::portable_snapshot::capture(&database, &root);
    let store = PortablePreviewStore::default();
    let first = preview(&content, &root, &database, &store);
    let provider = first
        .items
        .iter()
        .find(|item| item.kind == PortableObjectKind::Provider)
        .unwrap();
    assert!(matches!(
        provider.reassociation_list[0].reason,
        ReassociationReason::ReferenceUnverified
    ));
    let mcp = first
        .items
        .iter()
        .find(|item| item.kind == PortableObjectKind::Mcp)
        .unwrap();
    assert!(
        mcp.reassociation_list
            .iter()
            .any(|item| matches!(item.reason, ReassociationReason::ReferenceUnverified))
    );
    store.forget(first.operation_id).unwrap();
    {
        let connection = database.connection.lock().unwrap();
        connection
            .execute(
                "UPDATE providers SET base_url='https://changed.invalid/v1',revision=revision+1",
                [],
            )
            .unwrap();
        connection
            .execute("DELETE FROM mcp_credentials", [])
            .unwrap();
    }
    let changed = preview(&content, &root, &database, &store);
    let provider = changed
        .items
        .iter()
        .find(|item| item.kind == PortableObjectKind::Provider)
        .unwrap();
    assert!(matches!(
        provider.reassociation_list[0].reason,
        ReassociationReason::ConnectionChanged
    ));
    let mcp = changed
        .items
        .iter()
        .find(|item| item.kind == PortableObjectKind::Mcp)
        .unwrap();
    assert!(
        mcp.reassociation_list
            .iter()
            .any(|item| matches!(item.reason, ReassociationReason::MissingSlot))
    );
}

#[test]
fn portable_preview_native_resource_bindings_require_association_even_without_provider_tool_binding()
 {
    let source = TestRoot::new();
    let (source_database, _) = super::portable_snapshot::fixture(&source);
    let mut content = super::portable_snapshot::capture(&source_database, &source);
    content.snapshot.tool_binding_list.clear();
    let target = TestRoot::new();
    let database = Database::open(&target.paths).unwrap();
    let store = PortablePreviewStore::default();
    let page = preview(&content, &target, &database, &store);
    for kind in [
        PortableObjectKind::Mcp,
        PortableObjectKind::Prompt,
        PortableObjectKind::Skill,
        PortableObjectKind::Project,
        PortableObjectKind::ToolProviderBinding,
    ] {
        let item = page.items.iter().find(|item| item.kind == kind).unwrap();
        assert!(item.reassociation_list.iter().any(|association| matches!(
            association.reason,
            ReassociationReason::NativeToolConfiguration
        ) && association.tool_id
            == Some(ToolId::Codex)));
    }
    let project = page
        .items
        .iter()
        .find(|item| item.kind == PortableObjectKind::Project)
        .unwrap();
    assert!(
        project
            .reassociation_list
            .iter()
            .any(|item| matches!(item.reason, ReassociationReason::ProjectDirectory))
    );
}

#[test]
fn portable_preview_admission_limits_running_tasks_and_releases_failed_leases() {
    let store = PortablePreviewStore::default();
    let input = || PortablePreviewInput {
        operation_id: Uuid::new_v4(),
        archive_sha256: "a".repeat(64),
    };
    let first = store.reserve(input()).unwrap();
    let second = store.reserve(input()).unwrap();
    assert!(matches!(
        store.reserve(input()).err().unwrap().code,
        ErrorCode::LockBusy
    ));
    drop(first);
    let third = store.reserve(input()).unwrap();
    drop((second, third));
    assert!(store.reserve(input()).is_ok());
}

#[test]
fn portable_preview_cancelled_or_malformed_work_has_no_cache_and_a_persisted_terminal_status() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let content = super::portable_snapshot::capture(&database, &root);
    let archive = PortableSnapshotService::encode(&content, &CancellationToken::new()).unwrap();
    let store = PortablePreviewStore::default();
    let operation_id = Uuid::new_v4();
    let lease = store
        .reserve(PortablePreviewInput {
            operation_id,
            archive_sha256: archive.archive_sha256,
        })
        .unwrap();
    store.cancel_registered(operation_id).unwrap();
    assert!(matches!(
        PortablePreviewService::run(&database, &root.paths, lease, &archive.archive)
            .unwrap_err()
            .code,
        ErrorCode::Cancelled
    ));
    assert!(matches!(
        database.operation_status(operation_id).unwrap().status,
        crate::domain::operation::OperationStatus::Cancelled
    ));
    assert!(store.page(&query(operation_id)).is_err());
    let mut bad = archive.archive;
    bad.push(0);
    let operation_id = Uuid::new_v4();
    let lease = store
        .reserve(PortablePreviewInput {
            operation_id,
            archive_sha256: sha256_bytes(&bad),
        })
        .unwrap();
    assert!(PortablePreviewService::run(&database, &root.paths, lease, &bad).is_err());
    assert!(matches!(
        database.operation_status(operation_id).unwrap().status,
        crate::domain::operation::OperationStatus::Failed
    ));
    assert!(store.page(&query(operation_id)).is_err());
}

#[test]
fn portable_preview_cancel_receipt_wins_over_late_success_and_interrupted_work_requires_reselection()
 {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let input = PortablePreviewInput {
        operation_id: Uuid::new_v4(),
        archive_sha256: "a".repeat(64),
    };
    database.portable_preview_prepare(&input).unwrap();
    database
        .request_operation_cancel(input.operation_id)
        .unwrap();
    let counts = PortablePreviewCounts {
        total: 0,
        added: 0,
        identical: 0,
        conflict: 0,
        identity_collision: 0,
        reassociation: 0,
    };
    assert!(matches!(
        database
            .portable_preview_finish(
                &input,
                Some((&"b".repeat(64), &"c".repeat(64), &counts)),
                None
            )
            .unwrap_err()
            .code,
        ErrorCode::Cancelled
    ));
    assert!(matches!(
        database
            .operation_status(input.operation_id)
            .unwrap()
            .status,
        crate::domain::operation::OperationStatus::Cancelled
    ));
    let interrupted = PortablePreviewInput {
        operation_id: Uuid::new_v4(),
        archive_sha256: "d".repeat(64),
    };
    database.portable_preview_prepare(&interrupted).unwrap();
    drop(database);
    let reopened = Database::open(&root.paths).unwrap();
    assert_eq!(reopened.recover_portable_previews().unwrap(), 1);
    assert_eq!(reopened.recover_portable_previews().unwrap(), 0);
    let status = reopened.operation_status(interrupted.operation_id).unwrap();
    assert!(matches!(
        status.status,
        crate::domain::operation::OperationStatus::Failed
    ));
    assert!(matches!(
        status.error_code,
        Some(ErrorCode::RuntimeUnconfirmed)
    ));
    assert!(
        PortablePreviewStore::default()
            .page(&query(interrupted.operation_id))
            .is_err()
    );
}

#[test]
fn portable_preview_database_completion_failure_does_not_publish_staged_cache() {
    let source = TestRoot::new();
    let (source_database, _) = super::portable_snapshot::fixture(&source);
    let content = super::portable_snapshot::capture(&source_database, &source);
    let archive = PortableSnapshotService::encode(&content, &CancellationToken::new()).unwrap();
    let target = TestRoot::new();
    let database = Database::open(&target.paths).unwrap();
    database.connection.lock().unwrap().execute_batch("CREATE TEMP TRIGGER fail_preview_finish BEFORE UPDATE ON operations WHEN NEW.status='completed' AND json_extract(NEW.cursor_json,'$.action')='portable_snapshot_preview' BEGIN SELECT RAISE(ABORT,'isolated commit failure'); END;").unwrap();
    let store = PortablePreviewStore::default();
    let operation_id = Uuid::new_v4();
    let lease = store
        .reserve(PortablePreviewInput {
            operation_id,
            archive_sha256: archive.archive_sha256,
        })
        .unwrap();
    assert!(
        PortablePreviewService::run(&database, &target.paths, lease, &archive.archive).is_err()
    );
    assert!(store.page(&query(operation_id)).is_err());
    assert_eq!(database.recover_portable_previews().unwrap(), 1);
    assert!(
        super::portable_snapshot::capture(&database, &target)
            .snapshot
            .provider_list
            .is_empty()
    );
    assert_eq!(fs::read_dir(&target.paths.skills_dir).unwrap().count(), 0);
}
