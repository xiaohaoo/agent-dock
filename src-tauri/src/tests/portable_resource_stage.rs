use super::*;
use crate::{
    application::portable_resource_stage_service::PortableResourceStageService as Service,
    domain::{
        portable_import::*, portable_preview::*, portable_resource_stage::*, portable_snapshot::*,
    },
    platform::{
        filesystem::{self, FILE_PUBLISH_HOOK, FilePublishBoundary, FilePublishPlan},
        portable_resource_stage::ResourceStageWorkspace,
    },
};
use std::collections::BTreeMap;
use tokio_util::sync::CancellationToken;

fn fixture(
    root: &TestRoot,
) -> (
    Database,
    MemoryCredentialStore,
    PortableSnapshot,
    PortableImportPlan,
    BTreeMap<String, Vec<u8>>,
) {
    let (database, store) = super::portable_export::fixture(root);
    let local = super::portable_snapshot::capture(&database, root);
    let mut incoming = local.snapshot.clone();
    let mut resource_map = local.resource_map;
    let skill = &mut incoming.skill_list[0];
    skill.name = "更新的 Skill".into();
    let body = b"# Imported Skill\nUse the real imported instructions.\n";
    let file = skill
        .file_list
        .iter_mut()
        .find(|file| file.relative_path == "SKILL.md")
        .unwrap();
    file.size = body.len() as u64;
    file.sha256 = filesystem::sha256_bytes(body);
    resource_map.insert(file.archive_path(skill.id), body.to_vec());
    skill.content_hash = skill_content_hash(skill.id, &skill.file_list);
    let selection_list = super::portable_import::selections(
        &incoming,
        &local.snapshot,
        PortableImportChoice::UseIncoming,
    );
    let target = PortableImportPlan::build(&incoming, &local.snapshot, &selection_list).unwrap();
    (database, store, local.snapshot, target, resource_map)
}

fn prepare(
    database: &Database,
    root: &TestRoot,
    store: &dyn CredentialStore,
    local: &PortableSnapshot,
    target: &PortableImportPlan,
    resource_map: &BTreeMap<String, Vec<u8>>,
    operation_id: Uuid,
) -> Result<PortableResourceStagePlan, CommandError> {
    Service::prepare(
        database,
        &root.paths,
        store,
        operation_id,
        local,
        target,
        resource_map,
        &CancellationToken::new(),
    )
}

fn candidate(
    database: &Database,
    local: &PortableSnapshot,
    target: &PortableImportPlan,
    operation_id: Uuid,
) -> PortableResourceStagePlan {
    PortableResourceStagePlan::build(
        operation_id,
        local,
        target,
        fingerprint(&database.export_credential_inventory().unwrap()).unwrap(),
    )
    .unwrap()
}

fn stage_root(root: &TestRoot, operation_id: Uuid) -> PathBuf {
    root.paths
        .sync_dir
        .join("incoming")
        .join(operation_id.to_string())
}

fn staged_path(root: &TestRoot, plan: &PortableResourceStagePlan, file_index: usize) -> PathBuf {
    let skill = &plan.skill_list[0];
    stage_root(root, plan.operation_id).join(
        skill.file_list[file_index]
            .storage_name(skill.skill_id)
            .unwrap(),
    )
}

struct Hook;
impl Hook {
    fn new(
        callback: impl FnMut(FilePublishBoundary) -> Result<(), CommandError> + 'static,
    ) -> Self {
        FILE_PUBLISH_HOOK.with_borrow_mut(|slot| *slot = Some(Box::new(callback)));
        Self
    }
}
impl Drop for Hook {
    fn drop(&mut self) {
        FILE_PUBLISH_HOOK.with_borrow_mut(|slot| *slot = None);
    }
}

#[test]
fn portable_resource_stage_saves_real_selected_bytes_without_modifying_live_skill_or_metadata() {
    let root = TestRoot::new();
    let (database, store, local, target, mut resource_map) = fixture(&root);
    // 未被清单引用的映射项不会变成磁盘路径或被写入。
    resource_map.insert("../../outside".into(), b"unused".to_vec());
    let operation_id = Uuid::new_v4();
    let plan = prepare(
        &database,
        &root,
        &store,
        &local,
        &target,
        &resource_map,
        operation_id,
    )
    .unwrap();
    assert_eq!(plan.skill_list.len(), 1);
    assert_eq!(plan.file_count(), 2);
    assert_eq!(plan.ready_count(), 2);
    for file in &plan.skill_list[0].file_list {
        let path = stage_root(&root, operation_id)
            .join(file.storage_name(plan.skill_list[0].skill_id).unwrap());
        assert_eq!(
            fs::read(&path).unwrap(),
            resource_map[&file.source.archive_path(plan.skill_list[0].skill_id)]
        );
        assert!(path.file_name().unwrap().to_str().unwrap().is_ascii());
        assert_eq!(path.file_name().unwrap().to_str().unwrap().len(), 73);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }
    let status = database.operation_status(operation_id).unwrap();
    assert!(matches!(
        status.status,
        crate::domain::operation::OperationStatus::Running
    ));
    assert!(matches!(
        status.phase,
        Some(crate::domain::operation::OperationPhase::WaitingUser)
    ));
    assert_eq!(status.progress_current, 2);
    assert!(status.result.is_none());
    assert_eq!(
        fingerprint(&super::portable_snapshot::capture(&database, &root).snapshot).unwrap(),
        fingerprint(&local).unwrap()
    );
    let replay = prepare(
        &database,
        &root,
        &store,
        &local,
        &target,
        &resource_map,
        operation_id,
    )
    .unwrap();
    assert_eq!(fingerprint(&replay).unwrap(), fingerprint(&plan).unwrap());
    let cursor: String = database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT cursor_json FROM operations WHERE operation_id=?1",
            [operation_id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    assert!(!cursor.contains("Use the real imported instructions"));
    assert!(!cursor.contains(root.root.to_str().unwrap()));
    assert!(!root.root.join("outside").exists());
    assert!(
        fs::read_dir(&root.paths.encrypted_backup_dir)
            .unwrap()
            .next()
            .is_none()
    );
    assert_eq!(store.0.lock().unwrap().len(), 2);
}

#[test]
fn portable_resource_stage_ready_plan_recovers_from_database_reopen_without_source_bytes() {
    let root = TestRoot::new();
    let (database, store, local, target, resource_map) = fixture(&root);
    let operation_id = Uuid::new_v4();
    let plan = prepare(
        &database,
        &root,
        &store,
        &local,
        &target,
        &resource_map,
        operation_id,
    )
    .unwrap();
    drop(database);
    let database = Database::open(&root.paths).unwrap();
    assert!(matches!(
        database.operation_status(operation_id).unwrap().status,
        crate::domain::operation::OperationStatus::RecoveryRequired
    ));
    let recovered = Service::resume(
        &database,
        &root.paths,
        &store,
        operation_id,
        &CancellationToken::new(),
    )
    .unwrap();
    assert_eq!(
        fingerprint(&recovered).unwrap(),
        fingerprint(&plan).unwrap()
    );
    assert_eq!(
        fs::read_dir(stage_root(&root, operation_id))
            .unwrap()
            .count(),
        2
    );
}

#[test]
fn portable_resource_stage_complete_temporary_or_published_last_file_can_resume_without_bytes() {
    for boundary in [
        FilePublishBoundary::TemporarySynced,
        FilePublishBoundary::Published,
    ] {
        let root = TestRoot::new();
        let (database, store, local, target, resource_map) = fixture(&root);
        let operation_id = Uuid::new_v4();
        let mut count = 0;
        let guard = Hook::new(move |actual| {
            if actual == boundary {
                count += 1;
                if count == 2 {
                    return Err(CommandError::internal("暂存边界中断"));
                }
            }
            Ok(())
        });
        assert!(
            prepare(
                &database,
                &root,
                &store,
                &local,
                &target,
                &resource_map,
                operation_id
            )
            .is_err()
        );
        drop(guard);
        assert_eq!(
            database
                .portable_resource_stage_plan(operation_id)
                .unwrap()
                .ready_count(),
            1
        );
        drop(database);
        let database = Database::open(&root.paths).unwrap();
        let recovered = Service::resume(
            &database,
            &root.paths,
            &store,
            operation_id,
            &CancellationToken::new(),
        )
        .unwrap();
        assert_eq!(recovered.ready_count(), 2);
        assert_eq!(
            fs::read_dir(stage_root(&root, operation_id))
                .unwrap()
                .count(),
            2
        );
    }
}

#[test]
fn portable_resource_stage_partial_temporary_is_retained_even_when_original_bytes_are_resubmitted()
{
    let root = TestRoot::new();
    let (database, store, local, target, resource_map) = fixture(&root);
    let operation_id = Uuid::new_v4();
    let guard = Hook::new(|boundary| {
        if boundary == FilePublishBoundary::TemporaryCreated {
            Err(CommandError::internal("暂存写入前中断"))
        } else {
            Ok(())
        }
    });
    assert!(
        prepare(
            &database,
            &root,
            &store,
            &local,
            &target,
            &resource_map,
            operation_id
        )
        .is_err()
    );
    drop(guard);
    let plan = database.portable_resource_stage_plan(operation_id).unwrap();
    let temporary =
        FilePublishPlan::temporary_path_for(&staged_path(&root, &plan, 0), operation_id).unwrap();
    assert_eq!(fs::metadata(&temporary).unwrap().len(), 0);
    assert!(
        Service::resume(
            &database,
            &root.paths,
            &store,
            operation_id,
            &CancellationToken::new()
        )
        .is_err()
    );
    assert!(
        prepare(
            &database,
            &root,
            &store,
            &local,
            &target,
            &resource_map,
            operation_id
        )
        .is_err()
    );
    assert_eq!(fs::metadata(temporary).unwrap().len(), 0);
    assert_eq!(
        database
            .portable_resource_stage_plan(operation_id)
            .unwrap()
            .ready_count(),
        0
    );
}

#[test]
fn portable_resource_stage_missing_unwritten_files_require_exact_input_and_do_not_get_fabricated() {
    let root = TestRoot::new();
    let (database, store, local, target, resource_map) = fixture(&root);
    let operation_id = Uuid::new_v4();
    let plan = candidate(&database, &local, &target, operation_id);
    database.begin_portable_resource_stage(&plan).unwrap();
    assert!(matches!(
        Service::resume(
            &database,
            &root.paths,
            &store,
            operation_id,
            &CancellationToken::new()
        )
        .err()
        .unwrap()
        .code,
        ErrorCode::RecoveryRequired
    ));
    assert!(
        fs::read_dir(stage_root(&root, operation_id))
            .unwrap()
            .next()
            .is_none()
    );
    let completed = prepare(
        &database,
        &root,
        &store,
        &local,
        &target,
        &resource_map,
        operation_id,
    )
    .unwrap();
    assert_eq!(completed.ready_count(), 2);
}

#[test]
fn portable_resource_stage_progress_commit_failure_keeps_published_bytes_for_recovery() {
    let root = TestRoot::new();
    let (database, store, local, target, resource_map) = fixture(&root);
    let operation_id = Uuid::new_v4();
    database.connection.lock().unwrap().execute_batch("CREATE TRIGGER reject_stage_progress BEFORE UPDATE OF progress_current ON operations WHEN NEW.progress_current > OLD.progress_current BEGIN SELECT RAISE(ABORT,'fixture'); END;").unwrap();
    assert!(
        prepare(
            &database,
            &root,
            &store,
            &local,
            &target,
            &resource_map,
            operation_id
        )
        .is_err()
    );
    let plan = database.portable_resource_stage_plan(operation_id).unwrap();
    assert_eq!(plan.ready_count(), 0);
    let first = fs::read(staged_path(&root, &plan, 0)).unwrap();
    database
        .connection
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER reject_stage_progress")
        .unwrap();
    let mut created_count = 0;
    let guard = Hook::new(move |boundary| {
        if boundary == FilePublishBoundary::TemporaryCreated {
            created_count += 1;
            assert_eq!(created_count, 1, "恢复不能重写第一份已发布字节");
        }
        Ok(())
    });
    let recovered = prepare(
        &database,
        &root,
        &store,
        &local,
        &target,
        &resource_map,
        operation_id,
    )
    .unwrap();
    drop(guard);
    assert_eq!(recovered.ready_count(), 2);
    assert_eq!(fs::read(staged_path(&root, &plan, 0)).unwrap(), first);
}

#[test]
fn portable_resource_stage_corruption_unknown_entry_hard_link_and_missing_ready_file_are_rejected()
{
    for mode in 0..5 {
        let root = TestRoot::new();
        let (database, store, local, target, resource_map) = fixture(&root);
        let operation_id = Uuid::new_v4();
        let plan = prepare(
            &database,
            &root,
            &store,
            &local,
            &target,
            &resource_map,
            operation_id,
        )
        .unwrap();
        let path = staged_path(&root, &plan, 0);
        match mode {
            0 => fs::write(&path, b"externally changed").unwrap(),
            1 => fs::write(
                stage_root(&root, operation_id).join("unexpected"),
                b"preserve",
            )
            .unwrap(),
            2 => fs::hard_link(&path, root.root.join("external-link")).unwrap(),
            3 => fs::remove_file(&path).unwrap(),
            _ => {
                let temporary = FilePublishPlan::temporary_path_for(&path, operation_id).unwrap();
                filesystem::write_private_file(&temporary, &fs::read(&path).unwrap()).unwrap();
            }
        }
        assert!(
            Service::resume(
                &database,
                &root.paths,
                &store,
                operation_id,
                &CancellationToken::new()
            )
            .is_err()
        );
        if mode == 0 {
            assert_eq!(fs::read(&path).unwrap(), b"externally changed");
        }
        if mode == 1 {
            assert_eq!(
                fs::read(stage_root(&root, operation_id).join("unexpected")).unwrap(),
                b"preserve"
            );
        }
        if mode == 2 {
            assert!(root.root.join("external-link").exists());
        }
        if mode == 3 {
            assert!(!path.exists());
            assert!(
                prepare(
                    &database,
                    &root,
                    &store,
                    &local,
                    &target,
                    &resource_map,
                    operation_id
                )
                .is_err()
            );
            assert!(!path.exists());
        }
        if mode == 4 {
            let temporary = FilePublishPlan::temporary_path_for(&path, operation_id).unwrap();
            assert_eq!(fs::read(temporary).unwrap(), fs::read(&path).unwrap());
        }
    }
}

#[test]
fn portable_resource_stage_metadata_real_source_and_credential_inventory_changes_stop_recovery() {
    for mode in 0..3 {
        let root = TestRoot::new();
        let (database, store, local, target, resource_map) = fixture(&root);
        let operation_id = Uuid::new_v4();
        prepare(
            &database,
            &root,
            &store,
            &local,
            &target,
            &resource_map,
            operation_id,
        )
        .unwrap();
        match mode {
            0 => {
                database
                    .connection
                    .lock()
                    .unwrap()
                    .execute("UPDATE providers SET name='external change'", [])
                    .unwrap();
            }
            1 => {
                fs::write(
                    root.paths
                        .skills_dir
                        .join(local.skill_list[0].id.to_string())
                        .join("SKILL.md"),
                    b"changed original",
                )
                .unwrap();
            }
            _ => {
                database
                    .connection
                    .lock()
                    .unwrap()
                    .execute("UPDATE provider_credentials SET revision=revision+1", [])
                    .unwrap();
            }
        }
        assert!(matches!(
            Service::resume(
                &database,
                &root.paths,
                &store,
                operation_id,
                &CancellationToken::new()
            )
            .err()
            .unwrap()
            .code,
            ErrorCode::ExternalModified
        ));
        assert_eq!(
            fs::read_dir(stage_root(&root, operation_id))
                .unwrap()
                .count(),
            2
        );
    }
}

#[test]
fn portable_resource_stage_secrets_missing_keys_and_invalid_bytes_fail_before_any_staging() {
    for mode in 0..3 {
        let root = TestRoot::new();
        let (database, store, local, mut target, mut resource_map) = fixture(&root);
        let operation_id = Uuid::new_v4();
        if mode == 0 {
            let skill = &mut target.snapshot.skill_list[0];
            let file = skill
                .file_list
                .iter_mut()
                .find(|file| file.relative_path == "SKILL.md")
                .unwrap();
            let body = b"# Instructions\nopaque-export-fixture-credential-2048";
            file.size = body.len() as u64;
            file.sha256 = filesystem::sha256_bytes(body);
            resource_map.insert(file.archive_path(skill.id), body.to_vec());
            skill.content_hash = skill_content_hash(skill.id, &skill.file_list);
            target.plan_sha256 = fingerprint(&(
                &target.selection_sha256,
                compare_snapshots(&target.snapshot, &target.snapshot).unwrap(),
            ))
            .unwrap();
        } else if mode == 1 {
            store.0.lock().unwrap().clear();
        } else {
            resource_map.clear();
        }
        assert!(
            prepare(
                &database,
                &root,
                &store,
                &local,
                &target,
                &resource_map,
                operation_id
            )
            .is_err()
        );
        assert!(!root.paths.sync_dir.join("incoming").exists());
        assert!(database.operation_status(operation_id).is_err());
    }
}

#[test]
fn portable_resource_stage_cancel_after_publish_records_one_file_and_keeps_it() {
    let root = TestRoot::new();
    let (database, store, local, target, resource_map) = fixture(&root);
    let operation_id = Uuid::new_v4();
    let cancel = CancellationToken::new();
    let trigger = cancel.clone();
    let guard = Hook::new(move |boundary| {
        if boundary == FilePublishBoundary::Published {
            trigger.cancel();
        }
        Ok(())
    });
    assert!(matches!(
        Service::prepare(
            &database,
            &root.paths,
            &store,
            operation_id,
            &local,
            &target,
            &resource_map,
            &cancel
        )
        .err()
        .unwrap()
        .code,
        ErrorCode::Cancelled
    ));
    drop(guard);
    assert_eq!(
        database
            .portable_resource_stage_plan(operation_id)
            .unwrap()
            .ready_count(),
        1
    );
    assert_eq!(
        fs::read_dir(stage_root(&root, operation_id))
            .unwrap()
            .count(),
        1
    );
    assert!(matches!(
        database.operation_status(operation_id).unwrap().status,
        crate::domain::operation::OperationStatus::Cancelled
    ));
    assert!(
        Service::resume(
            &database,
            &root.paths,
            &store,
            operation_id,
            &CancellationToken::new()
        )
        .is_err()
    );
}

#[test]
fn portable_resource_stage_final_cancel_and_operation_identity_changes_cannot_report_success() {
    let root = TestRoot::new();
    let (database, store, local, target, resource_map) = fixture(&root);
    let operation_id = Uuid::new_v4();
    prepare(
        &database,
        &root,
        &store,
        &local,
        &target,
        &resource_map,
        operation_id,
    )
    .unwrap();
    database.request_operation_cancel(operation_id).unwrap();
    assert!(matches!(
        database
            .finish_portable_resource_stage(operation_id, None)
            .err()
            .unwrap()
            .code,
        ErrorCode::Cancelled
    ));
    let another = Uuid::new_v4();
    let mut plan = candidate(&database, &local, &target, another);
    database.begin_portable_resource_stage(&plan).unwrap();
    plan.import_plan_sha256 = "a".repeat(64);
    assert!(matches!(
        database
            .begin_portable_resource_stage(&plan)
            .err()
            .unwrap()
            .code,
        ErrorCode::OperationIdConflict
    ));
    database.connection.lock().unwrap().execute("UPDATE operations SET cursor_json=json_set(cursor_json,'$.plan.skillList[0].fileList[0].source.is_executable',json('true')) WHERE operation_id=?1",[another.to_string()]).unwrap();
    assert!(matches!(
        database
            .portable_resource_stage_plan(another)
            .err()
            .unwrap()
            .code,
        ErrorCode::Conflict
    ));
}

#[test]
fn portable_resource_stage_budget_counts_unregistered_logical_file_size_before_writing_new_bytes() {
    let root = TestRoot::new();
    let (database, store, local, target, resource_map) = fixture(&root);
    let incoming = root.paths.sync_dir.join("incoming");
    fs::create_dir(&incoming).unwrap();
    fs::File::create(incoming.join("unregistered"))
        .unwrap()
        .set_len(2 * 1024 * 1024 * 1024)
        .unwrap();
    let operation_id = Uuid::new_v4();
    assert!(matches!(
        prepare(
            &database,
            &root,
            &store,
            &local,
            &target,
            &resource_map,
            operation_id
        )
        .err()
        .unwrap()
        .code,
        ErrorCode::BodyTooLarge
    ));
    assert!(
        fs::read_dir(stage_root(&root, operation_id))
            .unwrap()
            .next()
            .is_none()
    );
    assert_eq!(
        database
            .portable_resource_stage_plan(operation_id)
            .unwrap()
            .ready_count(),
        0
    );
    assert_eq!(
        fs::metadata(incoming.join("unregistered")).unwrap().len(),
        2 * 1024 * 1024 * 1024
    );
}

#[test]
fn portable_resource_stage_workspace_serializes_budget_and_rejects_invalid_plan_before_bytes() {
    let root = TestRoot::new();
    let (database, _, local, target, _) = fixture(&root);
    let plan = candidate(&database, &local, &target, Uuid::new_v4());
    let guard = ResourceStageWorkspace::open(&root.paths, &plan).unwrap();
    assert!(matches!(
        ResourceStageWorkspace::open(&root.paths, &plan)
            .err()
            .unwrap()
            .code,
        ErrorCode::LockBusy
    ));
    drop(guard);
    for mode in 0..3 {
        let mut invalid = plan.clone();
        match mode {
            0 => invalid.operation_id = Uuid::nil(),
            1 => invalid.skill_list[0].file_list[0].source.relative_path = "../outside".into(),
            _ => {
                let duplicate = invalid.skill_list[0].file_list[0].clone();
                invalid.skill_list[0].file_list.push(duplicate);
            }
        }
        assert!(invalid.validate().is_err());
    }
}

#[test]
fn portable_resource_stage_no_selected_skills_produces_no_resource_files_or_live_changes() {
    let root = TestRoot::new();
    let (database, store, local, _, resource_map) = fixture(&root);
    let target = PortableImportPlan::build(&local, &local, &[]).unwrap();
    let operation_id = Uuid::new_v4();
    let plan = prepare(
        &database,
        &root,
        &store,
        &local,
        &target,
        &resource_map,
        operation_id,
    )
    .unwrap();
    assert_eq!(plan.file_count(), 0);
    assert!(
        fs::read_dir(stage_root(&root, operation_id))
            .unwrap()
            .next()
            .is_none()
    );
    assert_eq!(
        fingerprint(&super::portable_snapshot::capture(&database, &root).snapshot).unwrap(),
        fingerprint(&local).unwrap()
    );
}

#[test]
fn portable_resource_stage_new_skill_keeps_unicode_paths_and_execution_intent_without_live_install()
{
    let root = TestRoot::new();
    let (database, store, local, _, mut resource_map) = fixture(&root);
    let mut incoming = local.clone();
    let mut skill = local.skill_list[0].clone();
    skill.id = Uuid::new_v4();
    skill.name = "新导入的 Skill".into();
    skill.binding_list.clear();
    let mut file_list = Vec::new();
    for (relative_path, body, is_executable) in [
        ("SKILL.md", b"# New Skill\n".as_slice(), false),
        ("说明/运行.sh", b"echo ready\n".as_slice(), true),
    ] {
        let file = PortableSkillFile {
            relative_path: relative_path.into(),
            size: body.len() as u64,
            sha256: filesystem::sha256_bytes(body),
            is_executable,
        };
        resource_map.insert(file.archive_path(skill.id), body.to_vec());
        file_list.push(file);
    }
    skill.file_list = file_list;
    skill.content_hash = skill_content_hash(skill.id, &skill.file_list);
    let skill_id = skill.id;
    incoming.skill_list.push(skill);
    let selection_list =
        super::portable_import::selections(&incoming, &local, PortableImportChoice::UseIncoming);
    let target = PortableImportPlan::build(&incoming, &local, &selection_list).unwrap();
    let plan = prepare(
        &database,
        &root,
        &store,
        &local,
        &target,
        &resource_map,
        Uuid::new_v4(),
    )
    .unwrap();
    assert_eq!(plan.file_count(), 2);
    assert!(
        plan.skill_list[0]
            .file_list
            .iter()
            .any(|file| file.source.relative_path == "说明/运行.sh" && file.source.is_executable)
    );
    assert!(!root.paths.skills_dir.join(skill_id.to_string()).exists());
    assert_eq!(
        database
            .collect_portable_metadata()
            .unwrap()
            .skill_list
            .len(),
        1
    );
}

#[test]
fn portable_resource_stage_final_status_failure_preserves_all_bytes_and_can_resume_without_rewriting()
 {
    let root = TestRoot::new();
    let (database, store, local, target, resource_map) = fixture(&root);
    let operation_id = Uuid::new_v4();
    database.connection.lock().unwrap().execute_batch("CREATE TRIGGER reject_stage_final BEFORE UPDATE OF phase ON operations WHEN NEW.phase='waiting_user' BEGIN SELECT RAISE(ABORT,'fixture'); END;").unwrap();
    assert!(
        prepare(
            &database,
            &root,
            &store,
            &local,
            &target,
            &resource_map,
            operation_id
        )
        .is_err()
    );
    assert_eq!(
        database
            .portable_resource_stage_plan(operation_id)
            .unwrap()
            .ready_count(),
        2
    );
    assert!(!matches!(
        database.operation_status(operation_id).unwrap().phase,
        Some(crate::domain::operation::OperationPhase::WaitingUser)
    ));
    database
        .connection
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER reject_stage_final")
        .unwrap();
    drop(database);
    let database = Database::open(&root.paths).unwrap();
    let guard = Hook::new(|boundary| {
        assert_ne!(
            boundary,
            FilePublishBoundary::TemporaryCreated,
            "最终状态恢复不能重新写资源"
        );
        Ok(())
    });
    let plan = Service::resume(
        &database,
        &root.paths,
        &store,
        operation_id,
        &CancellationToken::new(),
    )
    .unwrap();
    drop(guard);
    assert_eq!(plan.ready_count(), 2);
}

#[test]
fn portable_resource_stage_rechecks_current_secrets_in_ready_files_on_resume() {
    let root = TestRoot::new();
    let (database, store, local, target, resource_map) = fixture(&root);
    let operation_id = Uuid::new_v4();
    let plan = prepare(
        &database,
        &root,
        &store,
        &local,
        &target,
        &resource_map,
        operation_id,
    )
    .unwrap();
    let content = fs::read(staged_path(&root, &plan, 0)).unwrap();
    {
        let mut key_map = store.0.lock().unwrap();
        let account = key_map
            .keys()
            .find(|key| key.starts_with("provider/"))
            .unwrap()
            .clone();
        key_map.insert(account, content.clone());
    }
    assert!(
        Service::resume(
            &database,
            &root.paths,
            &store,
            operation_id,
            &CancellationToken::new()
        )
        .is_err()
    );
    assert_eq!(fs::read(staged_path(&root, &plan, 0)).unwrap(), content);
    assert!(matches!(
        database.operation_status(operation_id).unwrap().status,
        crate::domain::operation::OperationStatus::RecoveryRequired
    ));
}

#[test]
fn portable_resource_stage_missing_key_during_resume_marks_recovery_and_keeps_staged_bytes() {
    let root = TestRoot::new();
    let (database, store, local, target, resource_map) = fixture(&root);
    let operation_id = Uuid::new_v4();
    let plan = prepare(
        &database,
        &root,
        &store,
        &local,
        &target,
        &resource_map,
        operation_id,
    )
    .unwrap();
    let before = fs::read(staged_path(&root, &plan, 0)).unwrap();
    store.0.lock().unwrap().clear();
    assert!(matches!(
        Service::resume(
            &database,
            &root.paths,
            &store,
            operation_id,
            &CancellationToken::new()
        )
        .err()
        .unwrap()
        .code,
        ErrorCode::KeychainUnavailable
    ));
    assert!(matches!(
        database.operation_status(operation_id).unwrap().status,
        crate::domain::operation::OperationStatus::RecoveryRequired
    ));
    assert_eq!(fs::read(staged_path(&root, &plan, 0)).unwrap(), before);
}

#[test]
fn portable_resource_stage_directory_limit_rejects_retries_without_creating_more_empty_directories()
{
    let root = TestRoot::new();
    let (database, _, local, target, _) = fixture(&root);
    let incoming = root.paths.sync_dir.join("incoming");
    fs::create_dir(&incoming).unwrap();
    for index in 0..4096 {
        fs::create_dir(incoming.join(format!("existing-{index}"))).unwrap();
    }
    for _ in 0..2 {
        let plan = candidate(&database, &local, &target, Uuid::new_v4());
        assert!(matches!(
            ResourceStageWorkspace::open(&root.paths, &plan)
                .err()
                .unwrap()
                .code,
            ErrorCode::BodyTooLarge
        ));
        assert!(!stage_root(&root, plan.operation_id).exists());
    }
    assert_eq!(fs::read_dir(incoming).unwrap().count(), 4096);
}
