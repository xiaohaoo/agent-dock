use super::*;
use crate::{
    application::{
        portable_import_service::PortableImportService,
        portable_preview_service::{PortablePreviewService, PortablePreviewStore},
        portable_snapshot_service::{PortableSnapshotContent, PortableSnapshotService},
    },
    domain::{portable_import::*, portable_preview::*, portable_snapshot::*},
    platform::filesystem::sha256_bytes,
};
use tokio_util::sync::CancellationToken;

pub(super) fn selections(
    incoming: &PortableSnapshot,
    local: &PortableSnapshot,
    choice: PortableImportChoice,
) -> Vec<PortableImportSelection> {
    compare_snapshots(incoming, local)
        .unwrap()
        .into_iter()
        .filter(|item| item.state != PortableObjectState::Identical)
        .map(|item| PortableImportSelection {
            kind: item.kind,
            identity: item.identity,
            incoming_hash: item.incoming_hash,
            existing_hash: item.existing_hash,
            choice,
        })
        .collect()
}

fn review(
    content: &PortableSnapshotContent,
    database: &Database,
    root: &TestRoot,
) -> (PortablePreviewStore, PortableImportPlanRequest, Vec<u8>) {
    let archive = PortableSnapshotService::encode(content, &CancellationToken::new()).unwrap();
    let store = PortablePreviewStore::default();
    let lease = store
        .reserve(PortablePreviewInput {
            operation_id: Uuid::new_v4(),
            archive_sha256: archive.archive_sha256.clone(),
        })
        .unwrap();
    let page = PortablePreviewService::run(database, &root.paths, lease, &archive.archive).unwrap();
    let local = super::portable_snapshot::capture(database, root);
    let request = PortableImportPlanRequest {
        preview_operation_id: page.operation_id,
        archive_sha256: archive.archive_sha256,
        expected_preview_sha256: page.preview_sha256,
        expected_local_snapshot_sha256: page.local_snapshot_sha256,
        selection_list: selections(
            &content.snapshot,
            &local.snapshot,
            PortableImportChoice::UseIncoming,
        ),
    };
    (store, request, archive.archive)
}

#[test]
fn portable_import_prepares_all_ten_kinds_from_real_archive_without_writing_configuration() {
    let source = TestRoot::new();
    let (source_database, _) = super::portable_snapshot::fixture(&source);
    let content = super::portable_snapshot::capture(&source_database, &source);
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let before = super::portable_snapshot::capture(&database, &root);
    let (store, mut request, archive) = review(&content, &database, &root);
    let keys = MemoryCredentialStore(Mutex::new(HashMap::new()));
    let prepare = |request: &PortableImportPlanRequest| {
        PortableImportService::prepare(
            &database,
            &root.paths,
            &keys,
            &store,
            request,
            &archive,
            &CancellationToken::new(),
        )
        .unwrap()
    };
    let first = prepare(&request);
    assert_eq!(first.selected_item_list.len(), 10);
    assert_eq!(
        compare_snapshots(&content.snapshot, &first.content.snapshot)
            .unwrap()
            .iter()
            .filter(|item| item.state == PortableObjectState::Identical)
            .count(),
        10
    );
    assert_eq!(first.content.resource_map, content.resource_map);
    assert!(first.selected_item_list.iter().any(|item| {
        item.reassociation_list
            .iter()
            .any(|requirement| matches!(requirement.reason, ReassociationReason::MissingLocal))
    }));
    assert!(first.selected_item_list.iter().any(|item| {
        item.reassociation_list
            .iter()
            .any(|requirement| matches!(requirement.reason, ReassociationReason::ProjectDirectory))
    }));
    request.selection_list.reverse();
    let second = prepare(&request);
    assert_eq!(first.selection_sha256, second.selection_sha256);
    assert_eq!(first.plan_sha256, second.plan_sha256);
    assert_eq!(
        fingerprint(&before.snapshot).unwrap(),
        fingerprint(&super::portable_snapshot::capture(&database, &root).snapshot).unwrap()
    );
    assert_eq!(fs::read_dir(&root.paths.skills_dir).unwrap().count(), 0);
    assert!(keys.0.lock().unwrap().is_empty());
    let connection = database.connection.lock().unwrap();
    let count: i64 = connection
        .query_row("SELECT COUNT(*) FROM operations", [], |row| row.get(0))
        .unwrap();
    assert_eq!(count, 1, "只有原只读预览收据，准备不能登记已提交导入");
}

#[test]
fn portable_import_identical_and_keep_local_plans_keep_real_skill_bytes_and_local_only_objects() {
    let root = TestRoot::new();
    let (database, keys) = super::portable_export::fixture(&root);
    let mut content = super::portable_snapshot::capture(&database, &root);
    let (store, request, archive) = review(&content, &database, &root);
    assert!(request.selection_list.is_empty());
    let preparation = PortableImportService::prepare(
        &database,
        &root.paths,
        &keys,
        &store,
        &request,
        &archive,
        &CancellationToken::new(),
    )
    .unwrap();
    assert!(preparation.selected_item_list.is_empty());
    assert_eq!(preparation.content.resource_map, content.resource_map);
    let incoming = content.snapshot.clone();
    let mut extra = content.snapshot.prompt_list[0].clone();
    extra.id = Uuid::new_v4();
    extra.name = "仅本机保留".into();
    extra.binding_list.clear();
    content.snapshot.prompt_list.push(extra.clone());
    let plan = PortableImportPlan::build(&incoming, &content.snapshot, &[]).unwrap();
    assert!(
        plan.snapshot
            .prompt_list
            .iter()
            .any(|item| item.id == extra.id)
    );
}

#[test]
fn portable_import_explicit_keep_local_for_added_objects_skips_everything() {
    let source = TestRoot::new();
    let (source_database, _) = super::portable_snapshot::fixture(&source);
    let content = super::portable_snapshot::capture(&source_database, &source);
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let (store, mut request, archive) = review(&content, &database, &root);
    for selection in &mut request.selection_list {
        selection.choice = PortableImportChoice::KeepLocal;
    }
    let preparation = PortableImportService::prepare(
        &database,
        &root.paths,
        &MemoryCredentialStore(Mutex::new(HashMap::new())),
        &store,
        &request,
        &archive,
        &CancellationToken::new(),
    )
    .unwrap();
    assert!(preparation.selected_item_list.is_empty());
    assert!(preparation.content.resource_map.is_empty());
    assert_eq!(
        fingerprint(&preparation.content.snapshot).unwrap(),
        fingerprint(&super::portable_snapshot::capture(&database, &root).snapshot).unwrap()
    );
}

#[test]
fn portable_import_rejects_missing_duplicate_unknown_identical_and_stale_object_selections() {
    let source = TestRoot::new();
    let (source_database, _) = super::portable_snapshot::fixture(&source);
    let incoming = super::portable_snapshot::capture(&source_database, &source).snapshot;
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let local = super::portable_snapshot::capture(&database, &root).snapshot;
    let list = selections(&incoming, &local, PortableImportChoice::UseIncoming);
    let mut missing = list.clone();
    missing.pop();
    let mut duplicate = list.clone();
    duplicate.push(list[0].clone());
    let mut unknown = list.clone();
    unknown[0].identity = Uuid::new_v4().to_string();
    for selection_list in [missing, duplicate, unknown] {
        assert!(matches!(
            PortableImportPlan::build(&incoming, &local, &selection_list)
                .err()
                .unwrap()
                .code,
            ErrorCode::InvalidInput
        ));
    }
    for change_existing in [false, true] {
        let mut stale = list.clone();
        if change_existing {
            stale[0].existing_hash = Some("0".repeat(64));
        } else {
            stale[0].incoming_hash = "0".repeat(64);
        }
        assert!(matches!(
            PortableImportPlan::build(&incoming, &local, &stale)
                .err()
                .unwrap()
                .code,
            ErrorCode::ExternalModified
        ));
    }
    assert!(matches!(
        PortableImportPlan::build(&incoming, &incoming, &list)
            .err()
            .unwrap()
            .code,
        ErrorCode::InvalidInput
    ));
}

#[test]
fn portable_import_rejects_dangling_model_references_from_either_side_of_mixed_selection() {
    let root = TestRoot::new();
    let (database, _) = super::portable_snapshot::fixture(&root);
    let local = super::portable_snapshot::capture(&database, &root).snapshot;
    let mut incoming = local.clone();
    incoming.provider_list[0].model_list[0].model_id = "model-b".into();
    incoming.tool_provider_binding_list[0]
        .model_mapping
        .insert("default".into(), "model-b".into());
    incoming.routing_list[0].alias_list[0].model_id = "model-b".into();
    incoming.project_list[0].snapshot.tool_list[0]
        .provider_binding
        .as_mut()
        .unwrap()
        .configuration
        .as_mut()
        .unwrap()
        .model_mapping
        .insert("default".into(), "model-b".into());
    incoming.validate().unwrap();
    for keep_provider in [false, true] {
        let mut list = selections(&incoming, &local, PortableImportChoice::UseIncoming);
        for selection in &mut list {
            if (selection.kind == PortableObjectKind::Provider) == keep_provider {
                selection.choice = PortableImportChoice::KeepLocal;
            }
        }
        assert!(matches!(
            PortableImportPlan::build(&incoming, &local, &list)
                .err()
                .unwrap()
                .code,
            ErrorCode::Conflict
        ));
    }
    let complete = PortableImportPlan::build(
        &incoming,
        &local,
        &selections(&incoming, &local, PortableImportChoice::UseIncoming),
    )
    .unwrap();
    assert_eq!(
        complete.snapshot.routing_list[0].alias_list[0].model_id,
        "model-b"
    );
}

#[test]
fn portable_import_rejects_project_binding_and_skill_repository_selection_gaps() {
    let root = TestRoot::new();
    let (database, _) = super::portable_snapshot::fixture(&root);
    let local = super::portable_snapshot::capture(&database, &root).snapshot;
    let mut incoming = local.clone();
    incoming.prompt_list[0].binding_list[0].target_path = "NEW.md".into();
    for resource in &mut incoming.project_list[0].snapshot.tool_list[0].resource_snapshot_list {
        if resource.resource_kind == crate::domain::project::ProjectResourceKind::Prompt {
            resource.target_path = Some("NEW.md".into());
        }
    }
    incoming.validate().unwrap();
    let mut list = selections(&incoming, &local, PortableImportChoice::UseIncoming);
    list.iter_mut()
        .find(|item| item.kind == PortableObjectKind::Prompt)
        .unwrap()
        .choice = PortableImportChoice::KeepLocal;
    assert!(matches!(
        PortableImportPlan::build(&incoming, &local, &list)
            .err()
            .unwrap()
            .code,
        ErrorCode::Conflict
    ));
    let mut incoming = local.clone();
    let repo_id = Uuid::new_v4();
    incoming.skill_repo_list[0].id = repo_id;
    incoming.skill_repo_list[0].repository_url = "https://github.com/example/new-repo".into();
    incoming.skill_list[0].repository_id = Some(repo_id);
    incoming.validate().unwrap();
    let mut list = selections(&incoming, &local, PortableImportChoice::UseIncoming);
    list.iter_mut()
        .find(|item| item.kind == PortableObjectKind::SkillRepo)
        .unwrap()
        .choice = PortableImportChoice::KeepLocal;
    assert!(matches!(
        PortableImportPlan::build(&incoming, &local, &list)
            .err()
            .unwrap()
            .code,
        ErrorCode::Conflict
    ));
}

#[test]
fn portable_import_identity_collisions_allow_explicit_name_swaps_without_deleting_local_ids() {
    let root = TestRoot::new();
    let (database, _) = super::portable_snapshot::fixture(&root);
    let mut local = super::portable_snapshot::capture(&database, &root).snapshot;
    let mut extra = local.prompt_list[0].clone();
    extra.id = Uuid::new_v4();
    extra.name = "第二个 Prompt".into();
    extra.binding_list.clear();
    local.prompt_list.push(extra);
    let mut incoming = local.clone();
    incoming.prompt_list.swap(0, 1);
    let first_name = incoming.prompt_list[0].name.clone();
    incoming.prompt_list[0].name = incoming.prompt_list[1].name.clone();
    incoming.prompt_list[1].name = first_name;
    let list = selections(&incoming, &local, PortableImportChoice::UseIncoming);
    assert_eq!(list.len(), 2);
    assert!(
        compare_snapshots(&incoming, &local)
            .unwrap()
            .iter()
            .filter(|item| item.kind == PortableObjectKind::Prompt)
            .all(|item| item.state == PortableObjectState::IdentityCollision)
    );
    let plan = PortableImportPlan::build(&incoming, &local, &list).unwrap();
    assert_eq!(plan.snapshot.prompt_list.len(), 2);
    for item in &incoming.prompt_list {
        assert_eq!(
            plan.snapshot
                .prompt_list
                .iter()
                .find(|saved| saved.id == item.id)
                .unwrap()
                .name,
            item.name
        );
    }
    let mut partial = list;
    partial[0].choice = PortableImportChoice::KeepLocal;
    assert!(matches!(
        PortableImportPlan::build(&incoming, &local, &partial)
            .err()
            .unwrap()
            .code,
        ErrorCode::Conflict
    ));
}

#[test]
fn portable_import_cross_skill_target_collision_is_rejected_after_merging_valid_snapshots() {
    let root = TestRoot::new();
    let (database, _) = super::portable_snapshot::fixture(&root);
    let local = super::portable_snapshot::capture(&database, &root).snapshot;
    let mut incoming = local.clone();
    incoming.project_list.clear();
    incoming.skill_list[0].id = Uuid::new_v4();
    incoming.skill_list[0].content_hash =
        skill_content_hash(incoming.skill_list[0].id, &incoming.skill_list[0].file_list);
    incoming.skill_list[0].binding_list[0].target_path = incoming.skill_list[0].binding_list[0]
        .target_path
        .to_uppercase();
    incoming.validate().unwrap();
    local.validate().unwrap();
    let list = selections(&incoming, &local, PortableImportChoice::UseIncoming);
    assert!(matches!(
        PortableImportPlan::build(&incoming, &local, &list)
            .err()
            .unwrap()
            .code,
        ErrorCode::Conflict
    ));
}

#[test]
fn portable_import_selected_skill_uses_incoming_bytes_while_kept_prompt_uses_local_content() {
    let root = TestRoot::new();
    let (database, keys) = super::portable_export::fixture(&root);
    let mut content = super::portable_snapshot::capture(&database, &root);
    let original_prompt = content.snapshot.prompt_list[0].content.clone();
    content.snapshot.prompt_list[0].content = "# 新的 Prompt".into();
    content.snapshot.prompt_list[0].content_hash =
        sha256_bytes(content.snapshot.prompt_list[0].content.as_bytes());
    let skill = &mut content.snapshot.skill_list[0];
    let file = skill
        .file_list
        .iter_mut()
        .find(|file| file.relative_path == "SKILL.md")
        .unwrap();
    let body = b"---\nname: imported\ndescription: imported\n---\n# Selected skill\n".to_vec();
    file.size = body.len() as u64;
    file.sha256 = sha256_bytes(&body);
    content
        .resource_map
        .insert(file.archive_path(skill.id), body);
    skill.content_hash = skill_content_hash(skill.id, &skill.file_list);
    let (store, mut request, archive) = review(&content, &database, &root);
    request
        .selection_list
        .iter_mut()
        .find(|item| item.kind == PortableObjectKind::Prompt)
        .unwrap()
        .choice = PortableImportChoice::KeepLocal;
    let preparation = PortableImportService::prepare(
        &database,
        &root.paths,
        &keys,
        &store,
        &request,
        &archive,
        &CancellationToken::new(),
    )
    .unwrap();
    assert_eq!(preparation.content.resource_map, content.resource_map);
    assert_eq!(
        preparation.content.snapshot.prompt_list[0].content,
        original_prompt
    );
    assert_eq!(preparation.selected_item_list.len(), 1);
    assert_eq!(
        preparation.selected_item_list[0].kind,
        PortableObjectKind::Skill
    );
    assert_ne!(
        super::portable_snapshot::capture(&database, &root).resource_map,
        content.resource_map
    );
}

#[test]
fn portable_import_rejects_changed_local_state_tampered_archive_cleared_preview_and_cancellation() {
    let root = TestRoot::new();
    let (database, keys) = super::portable_export::fixture(&root);
    let content = super::portable_snapshot::capture(&database, &root);
    let (store, request, mut archive) = review(&content, &database, &root);
    let cancel = CancellationToken::new();
    cancel.cancel();
    assert!(matches!(
        PortableImportService::prepare(
            &database,
            &root.paths,
            &keys,
            &store,
            &request,
            &archive,
            &cancel
        )
        .err()
        .unwrap()
        .code,
        ErrorCode::Cancelled
    ));
    archive[0] ^= 1;
    assert!(
        PortableImportService::prepare(
            &database,
            &root.paths,
            &keys,
            &store,
            &request,
            &archive,
            &CancellationToken::new()
        )
        .is_err()
    );
    archive[0] ^= 1;
    database
        .connection
        .lock()
        .unwrap()
        .execute("UPDATE prompts SET name=name||' external'", [])
        .unwrap();
    assert!(matches!(
        PortableImportService::prepare(
            &database,
            &root.paths,
            &keys,
            &store,
            &request,
            &archive,
            &CancellationToken::new()
        )
        .err()
        .unwrap()
        .code,
        ErrorCode::ExternalModified
    ));
    store.forget(request.preview_operation_id).unwrap();
    assert!(matches!(
        PortableImportService::prepare(
            &database,
            &root.paths,
            &keys,
            &store,
            &request,
            &archive,
            &CancellationToken::new()
        )
        .err()
        .unwrap()
        .code,
        ErrorCode::NotFound
    ));
}

#[test]
fn portable_import_rejects_embedded_auth_material_even_when_all_objects_are_skipped() {
    let source = TestRoot::new();
    let (source_database, _) = super::portable_snapshot::fixture(&source);
    let mut content = super::portable_snapshot::capture(&source_database, &source);
    content.snapshot.prompt_list[0].content = "Authorization: Bearer credential-marker".into();
    content.snapshot.prompt_list[0].content_hash =
        sha256_bytes(content.snapshot.prompt_list[0].content.as_bytes());
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let (store, mut request, archive) = review(&content, &database, &root);
    for selection in &mut request.selection_list {
        selection.choice = PortableImportChoice::KeepLocal;
    }
    let error = PortableImportService::prepare(
        &database,
        &root.paths,
        &MemoryCredentialStore(Mutex::new(HashMap::new())),
        &store,
        &request,
        &archive,
        &CancellationToken::new(),
    )
    .err()
    .unwrap();
    assert!(matches!(error.code, ErrorCode::CredentialConflict));
    assert!(
        !serde_json::to_string(&error)
            .unwrap()
            .contains("credential-marker")
    );
    assert!(
        super::portable_snapshot::capture(&database, &root)
            .snapshot
            .provider_list
            .is_empty()
    );
}

#[test]
fn portable_import_checks_credential_inventory_missing_keys_pending_and_lock_before_returning_plan()
{
    let root = TestRoot::new();
    let (database, keys) = super::portable_export::fixture(&root);
    let content = super::portable_snapshot::capture(&database, &root);
    let (store, request, archive) = review(&content, &database, &root);
    let prepare = || {
        PortableImportService::prepare(
            &database,
            &root.paths,
            &keys,
            &store,
            &request,
            &archive,
            &CancellationToken::new(),
        )
    };
    let credential_guard = database.credential_write_lock.lock().unwrap();
    assert!(matches!(prepare().err().unwrap().code, ErrorCode::LockBusy));
    drop(credential_guard);
    let saved_map = std::mem::take(&mut *keys.0.lock().unwrap());
    assert!(matches!(
        prepare().err().unwrap().code,
        ErrorCode::KeychainUnavailable
    ));
    *keys.0.lock().unwrap() = saved_map;
    database
        .connection
        .lock()
        .unwrap()
        .execute("UPDATE mcp_credentials SET revision=revision+1", [])
        .unwrap();
    assert!(matches!(
        prepare().err().unwrap().code,
        ErrorCode::ExternalModified
    ));
    database.transaction(|transaction| {
        let operation_id = Uuid::new_v4();
        transaction.execute("INSERT INTO operations(operation_id,operation_kind,owner_kind,phase,status,created_at,updated_at) VALUES(?1,'credential','app','preparing','running',0,0)", [operation_id.to_string()])?;
        transaction.execute("INSERT INTO credential_pending_operations(operation_id,owner_kind,owner_id,operation_type,previous_refs_json,target_refs_json,phase,created_at,updated_at) VALUES(?1,'provider',?2,'update','[]','[]','prepared',0,0)", rusqlite::params![operation_id.to_string(),Uuid::new_v4().to_string()])?;
        Ok(())
    }).unwrap();
    assert!(matches!(
        prepare().err().unwrap().code,
        ErrorCode::RecoveryRequired
    ));
    assert!(database.credential_write_lock.try_lock().is_ok());
}

#[test]
fn portable_import_rejects_known_opaque_credentials_in_skill_bytes_without_writing_a_staging_file()
{
    let root = TestRoot::new();
    let (database, keys) = super::portable_export::fixture(&root);
    let mut content = super::portable_snapshot::capture(&database, &root);
    let secret = keys.0.lock().unwrap().values().next().unwrap().clone();
    let skill = &mut content.snapshot.skill_list[0];
    let file = skill
        .file_list
        .iter_mut()
        .find(|file| file.relative_path == "SKILL.md")
        .unwrap();
    file.size = secret.len() as u64;
    file.sha256 = sha256_bytes(&secret);
    content
        .resource_map
        .insert(file.archive_path(skill.id), secret.clone());
    skill.content_hash = skill_content_hash(skill.id, &skill.file_list);
    let (store, mut request, archive) = review(&content, &database, &root);
    request.selection_list[0].choice = PortableImportChoice::KeepLocal;
    let error = PortableImportService::prepare(
        &database,
        &root.paths,
        &keys,
        &store,
        &request,
        &archive,
        &CancellationToken::new(),
    )
    .err()
    .unwrap();
    assert!(matches!(error.code, ErrorCode::CredentialConflict));
    assert!(
        !serde_json::to_string(&error)
            .unwrap()
            .contains(std::str::from_utf8(&secret).unwrap())
    );
    assert_eq!(
        fs::read_dir(&root.paths.sync_archive_dir).unwrap().count(),
        0
    );
}

#[test]
fn portable_import_keeps_local_skill_and_adds_a_different_skill_from_the_same_archive() {
    let root = TestRoot::new();
    let (database, keys) = super::portable_export::fixture(&root);
    let mut content = super::portable_snapshot::capture(&database, &root);
    let local_resource_map = content.resource_map.clone();
    let local_skill_id = content.snapshot.skill_list[0].id;
    content.snapshot.project_list.clear();
    let skill = &mut content.snapshot.skill_list[0];
    skill.id = Uuid::new_v4();
    skill.binding_list[0].target_path = ".codex/skills/imported-skill".into();
    let incoming_skill_id = skill.id;
    let old_resource_map = std::mem::take(&mut content.resource_map);
    for file in &mut skill.file_list {
        let original_path = file.archive_path(local_skill_id);
        let body = if file.relative_path == "SKILL.md" {
            b"---\nname: imported-skill\n---\n# Imported skill\n".to_vec()
        } else {
            old_resource_map[&original_path].clone()
        };
        file.size = body.len() as u64;
        file.sha256 = sha256_bytes(&body);
        content
            .resource_map
            .insert(file.archive_path(incoming_skill_id), body);
    }
    skill.content_hash = skill_content_hash(skill.id, &skill.file_list);
    let (store, request, archive) = review(&content, &database, &root);
    let preparation = PortableImportService::prepare(
        &database,
        &root.paths,
        &keys,
        &store,
        &request,
        &archive,
        &CancellationToken::new(),
    )
    .unwrap();
    assert_eq!(preparation.content.snapshot.skill_list.len(), 2);
    assert_eq!(
        preparation.content.resource_map.len(),
        local_resource_map.len() + content.resource_map.len()
    );
    for (path, body) in local_resource_map.iter().chain(&content.resource_map) {
        assert_eq!(&preparation.content.resource_map[path], body);
    }
    let project = &preparation.content.snapshot.project_list[0];
    assert!(
        project.snapshot.tool_list[0]
            .resource_snapshot_list
            .iter()
            .any(|resource| resource.resource_kind
                == crate::domain::project::ProjectResourceKind::Skill
                && resource.resource_id == local_skill_id)
    );
    assert_eq!(
        super::portable_snapshot::capture(&database, &root).resource_map,
        local_resource_map
    );
    assert!(
        !root
            .paths
            .skills_dir
            .join(incoming_skill_id.to_string())
            .exists()
    );
}
