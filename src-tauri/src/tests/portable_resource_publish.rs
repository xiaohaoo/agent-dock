use super::*;
use crate::{
    application::{
        portable_resource_backup_service::PortableResourceBackupService,
        portable_resource_publish_service::PortableResourcePublishService as Service,
        portable_resource_stage_service::PortableResourceStageService,
    },
    domain::{
        portable_import::*, portable_preview::*, portable_resource_publish::*, portable_snapshot::*,
    },
    platform::filesystem::{self, FILE_PUBLISH_HOOK, FilePublishBoundary, FilePublishPlan},
};
use std::collections::BTreeMap;
use tokio_util::sync::CancellationToken;

fn prepared(
    root: &TestRoot,
    variant: &str,
) -> (
    Database,
    MemoryCredentialStore,
    Uuid,
    Uuid,
    Uuid,
    PortableSnapshot,
) {
    let (database, store, mut local, mut target) = super::portable_resource_backup::fixture(root);
    let skill_id = local.skill_list[0].id;
    let mut resource_map = BTreeMap::new();
    resource_map.insert(
        target.snapshot.skill_list[0].file_list[0].archive_path(skill_id),
        b"changed".to_vec(),
    );
    let mut incoming = target.snapshot.clone();
    if variant == "new" {
        let skill = &mut incoming.skill_list[0];
        skill.id = Uuid::new_v4();
        skill.name = "new-imported-skill".into();
        skill.binding_list.clear();
        skill.content_hash = skill_content_hash(skill.id, &skill.file_list);
        resource_map.insert(
            skill.file_list[0].archive_path(skill.id),
            b"changed".to_vec(),
        );
        // 原 Skill 留在本机；新 Skill 与旧身份无关联。
        incoming.skill_list.push(local.skill_list[0].clone());
    }
    if variant == "shape" {
        let root = root.paths.skills_dir.join(skill_id.to_string());
        fs::create_dir_all(root.join("empty/nested")).unwrap();
        fs::write(root.join("node"), b"old-node").unwrap();
        local.skill_list[0].file_list.push(PortableSkillFile {
            relative_path: "node".into(),
            size: 8,
            sha256: filesystem::sha256_bytes(b"old-node"),
            is_executable: false,
        });
        local.skill_list[0]
            .file_list
            .sort_by(|a, b| a.relative_path.cmp(&b.relative_path));
        local.skill_list[0].content_hash =
            skill_content_hash(skill_id, &local.skill_list[0].file_list);
        database
            .connection
            .lock()
            .unwrap()
            .execute(
                "UPDATE skills SET content_hash=?1",
                [&local.skill_list[0].content_hash],
            )
            .unwrap();
        for (path, body) in [
            ("node/说明.txt", b"nested-new".as_slice()),
            ("scripts", b"directory-to-file".as_slice()),
            ("新增.txt", b"unicode-new".as_slice()),
        ] {
            let file = PortableSkillFile {
                relative_path: path.into(),
                size: body.len() as u64,
                sha256: filesystem::sha256_bytes(body),
                is_executable: false,
            };
            resource_map.insert(file.archive_path(skill_id), body.to_vec());
            incoming.skill_list[0].file_list.push(file);
        }
        incoming.skill_list[0]
            .file_list
            .sort_by(|a, b| a.relative_path.cmp(&b.relative_path));
        incoming.skill_list[0].content_hash =
            skill_content_hash(skill_id, &incoming.skill_list[0].file_list);
    }
    if variant == "long" {
        let file = PortableSkillFile {
            relative_path: format!("{}/{}/brief.txt", "a".repeat(210), "b".repeat(210)),
            size: 8,
            sha256: filesystem::sha256_bytes(b"long-new"),
            is_executable: false,
        };
        resource_map.insert(file.archive_path(skill_id), b"long-new".to_vec());
        incoming.skill_list[0].file_list.push(file);
        incoming.skill_list[0].content_hash =
            skill_content_hash(skill_id, &incoming.skill_list[0].file_list);
    }
    if variant == "case" || variant == "directory_case" {
        let mut file = local.skill_list[0]
            .file_list
            .iter()
            .find(|file| file.relative_path == "scripts/run.sh")
            .unwrap()
            .clone();
        file.relative_path = if variant == "case" {
            "scripts/RUN.sh"
        } else {
            "Scripts/run.sh"
        }
        .into();
        let body = fs::read(
            root.paths
                .skills_dir
                .join(skill_id.to_string())
                .join("scripts/run.sh"),
        )
        .unwrap();
        resource_map.insert(file.archive_path(skill_id), body);
        incoming.skill_list[0].file_list.push(file);
        incoming.skill_list[0].content_hash =
            skill_content_hash(skill_id, &incoming.skill_list[0].file_list);
    }
    if !variant.is_empty() {
        let selections = super::portable_import::selections(
            &incoming,
            &local,
            PortableImportChoice::UseIncoming,
        );
        target = PortableImportPlan::build(&incoming, &local, &selections).unwrap();
    }
    let backup_id = Uuid::new_v4();
    let stage_id = Uuid::new_v4();
    let cancel = CancellationToken::new();
    PortableResourceBackupService::prepare(
        &database,
        &root.paths,
        &store,
        backup_id,
        &local,
        &target,
        &cancel,
    )
    .unwrap();
    PortableResourceStageService::prepare(
        &database,
        &root.paths,
        &store,
        stage_id,
        &local,
        &target,
        &resource_map,
        &cancel,
    )
    .unwrap();
    (database, store, backup_id, stage_id, skill_id, local)
}
fn publish(
    database: &Database,
    root: &TestRoot,
    store: &dyn CredentialStore,
    id: Uuid,
    backup: Uuid,
    stage: Uuid,
) -> Result<PortableResourcePublishPlan, CommandError> {
    Service::prepare(
        database,
        &root.paths,
        store,
        id,
        backup,
        stage,
        &CancellationToken::new(),
    )
}
fn phase(database: &Database, id: Uuid) -> (String, String) {
    database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT status,phase FROM operations WHERE operation_id=?1",
            [id.to_string()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap()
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
fn portable_resource_publish_changes_real_files_preserves_metadata_and_restores_encrypted_originals()
 {
    let root = TestRoot::new();
    let (database, store, backup, stage, skill_id, local) = prepared(&root, "");
    let id = Uuid::new_v4();
    let before = metadata_fingerprint(&local).unwrap();
    let plan = publish(&database, &root, &store, id, backup, stage).unwrap();
    let skill = root.paths.skills_dir.join(skill_id.to_string());
    assert_eq!(fs::read(skill.join("SKILL.md")).unwrap(), b"changed");
    assert!(!skill.join("scripts/run.sh").exists());
    assert!(skill.join("scripts").is_dir());
    assert_eq!(
        phase(&database, id),
        ("running".into(), "files_published".into())
    );
    assert_eq!(
        metadata_fingerprint(&database.collect_portable_metadata().unwrap()).unwrap(),
        before
    );
    Service::resume(
        &database,
        &root.paths,
        &store,
        id,
        &CancellationToken::new(),
    )
    .unwrap();
    assert!(publish(&database, &root, &store, id, backup, stage).is_err());
    Service::rollback(&database, &root.paths, &store, id).unwrap();
    assert_eq!(
        phase(&database, id),
        ("rolled_back".into(), "completed".into())
    );
    assert!(
        String::from_utf8(fs::read(skill.join("SKILL.md")).unwrap())
            .unwrap()
            .contains("fixture-original-secret-never-export")
    );
    assert!(skill.join("scripts/run.sh").is_file());
    assert_eq!(
        super::portable_snapshot::capture(&database, &root)
            .snapshot
            .skill_list[0]
            .file_list,
        local.skill_list[0].file_list
    );
    Service::rollback(&database, &root.paths, &store, id).unwrap();
    let cursor: String = database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT cursor_json FROM operations WHERE operation_id=?1",
            [id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    assert!(!cursor.contains("fixture-original-secret-never-export"));
    assert_eq!(plan.backup.file_list.len(), 2);
}

#[test]
fn portable_resource_publish_supports_shape_changes_unicode_and_restores_empty_directories() {
    let root = TestRoot::new();
    let (database, store, backup, stage, skill_id, _) = prepared(&root, "shape");
    let id = Uuid::new_v4();
    publish(&database, &root, &store, id, backup, stage).unwrap();
    let skill = root.paths.skills_dir.join(skill_id.to_string());
    assert_eq!(
        fs::read(skill.join("node/说明.txt")).unwrap(),
        b"nested-new"
    );
    assert_eq!(
        fs::read(skill.join("scripts")).unwrap(),
        b"directory-to-file"
    );
    assert_eq!(fs::read(skill.join("新增.txt")).unwrap(), b"unicode-new");
    assert!(skill.join("empty/nested").is_dir());
    Service::rollback(&database, &root.paths, &store, id).unwrap();
    assert_eq!(fs::read(skill.join("node")).unwrap(), b"old-node");
    assert!(skill.join("scripts/run.sh").is_file());
    assert!(skill.join("empty/nested").is_dir());
    assert!(!skill.join("新增.txt").exists());
}

#[test]
fn portable_resource_publish_new_skill_creates_no_false_backup_and_rollback_removes_only_empty_root()
 {
    let root = TestRoot::new();
    let (database, store, backup, stage, old_id, _) = prepared(&root, "new");
    let id = Uuid::new_v4();
    let plan = publish(&database, &root, &store, id, backup, stage).unwrap();
    assert!(plan.backup.file_list.is_empty());
    assert!(plan.source_directory_map.is_empty());
    let new_id = plan.stage.skill_list[0].skill_id;
    assert_ne!(new_id, old_id);
    assert_eq!(
        fs::read(
            root.paths
                .skills_dir
                .join(new_id.to_string())
                .join("SKILL.md")
        )
        .unwrap(),
        b"changed"
    );
    Service::rollback(&database, &root.paths, &store, id).unwrap();
    assert!(!root.paths.skills_dir.join(new_id.to_string()).exists());
    assert!(root.paths.skills_dir.join(old_id.to_string()).exists());
}

#[test]
fn portable_resource_publish_synced_temporary_and_published_failure_resume_after_database_reopen() {
    for boundary in [
        FilePublishBoundary::TemporarySynced,
        FilePublishBoundary::Published,
    ] {
        let root = TestRoot::new();
        let (database, store, backup, stage, skill_id, _) = prepared(&root, "");
        let id = Uuid::new_v4();
        let hook = Hook::new(move |actual| {
            if actual == boundary {
                Err(CommandError::internal("注入文件边界故障"))
            } else {
                Ok(())
            }
        });
        assert!(publish(&database, &root, &store, id, backup, stage).is_err());
        drop(hook);
        assert_eq!(phase(&database, id).0, "recovery_required");
        drop(database);
        let database = Database::open(&root.paths).unwrap();
        Service::resume(
            &database,
            &root.paths,
            &store,
            id,
            &CancellationToken::new(),
        )
        .unwrap();
        assert_eq!(
            fs::read(
                root.paths
                    .skills_dir
                    .join(skill_id.to_string())
                    .join("SKILL.md")
            )
            .unwrap(),
            b"changed"
        );
        Service::rollback(&database, &root.paths, &store, id).unwrap();
    }
}

#[test]
fn portable_resource_publish_cancellation_after_publish_persists_rollback_and_restores_original() {
    let root = TestRoot::new();
    let (database, store, backup, stage, skill_id, _) = prepared(&root, "");
    let id = Uuid::new_v4();
    let cancel = CancellationToken::new();
    let token = cancel.clone();
    let hook = Hook::new(move |boundary| {
        if boundary == FilePublishBoundary::Published {
            token.cancel();
        }
        Ok(())
    });
    let error = Service::prepare(&database, &root.paths, &store, id, backup, stage, &cancel)
        .err()
        .unwrap();
    drop(hook);
    assert!(matches!(error.code, ErrorCode::Cancelled));
    assert_eq!(phase(&database, id).0, "cancelled");
    let record = database.portable_resource_publish_record(id).unwrap();
    assert!(record.direction == ResourcePublishDirection::Rollback);
    assert!(record.is_terminal && record.was_cancelled);
    assert!(
        root.paths
            .skills_dir
            .join(skill_id.to_string())
            .join("scripts/run.sh")
            .exists()
    );
    assert!(matches!(
        Service::resume(
            &database,
            &root.paths,
            &store,
            id,
            &CancellationToken::new()
        )
        .err()
        .unwrap()
        .code,
        ErrorCode::Cancelled
    ));
}

#[test]
fn portable_resource_publish_preserves_external_changes_and_damaged_temporaries() {
    for partial in [true, false] {
        let root = TestRoot::new();
        let (database, store, backup, stage, skill_id, _) = prepared(&root, "");
        let id = Uuid::new_v4();
        let boundary = if partial {
            FilePublishBoundary::TemporaryCreated
        } else {
            FilePublishBoundary::Published
        };
        let hook = Hook::new(move |actual| {
            if actual == boundary {
                Err(CommandError::internal("注入中断"))
            } else {
                Ok(())
            }
        });
        assert!(publish(&database, &root, &store, id, backup, stage).is_err());
        drop(hook);
        let skill = root.paths.skills_dir.join(skill_id.to_string());
        if !partial {
            fs::write(skill.join("outsider.txt"), b"keep-external").unwrap();
        }
        assert!(
            Service::resume(
                &database,
                &root.paths,
                &store,
                id,
                &CancellationToken::new()
            )
            .is_err()
        );
        assert!(Service::rollback(&database, &root.paths, &store, id).is_err());
        assert_eq!(phase(&database, id).0, "recovery_required");
        if partial {
            let temp = FilePublishPlan::temporary_path_for(&skill.join("SKILL.md"), id).unwrap();
            assert!(temp.exists());
            assert_eq!(fs::metadata(temp).unwrap().len(), 0);
        } else {
            assert_eq!(
                fs::read(skill.join("outsider.txt")).unwrap(),
                b"keep-external"
            );
        }
    }
}

#[test]
fn portable_resource_publish_missing_backup_key_rejects_before_any_live_modification() {
    let root = TestRoot::new();
    let (database, store, backup, stage, skill_id, _) = prepared(&root, "");
    let key = database
        .portable_resource_backup_plan(backup)
        .unwrap()
        .file_list[0]
        .keychain_ref
        .account
        .clone();
    store.0.lock().unwrap().remove(&key);
    let id = Uuid::new_v4();
    assert!(publish(&database, &root, &store, id, backup, stage).is_err());
    let skill = root.paths.skills_dir.join(skill_id.to_string());
    assert!(skill.join("scripts/run.sh").exists());
    assert_ne!(fs::read(skill.join("SKILL.md")).unwrap(), b"changed");
    assert_eq!(phase(&database, id).0, "recovery_required");
}

#[test]
fn portable_resource_publish_rollback_does_not_depend_on_provider_keys_or_unchanged_metadata() {
    let root = TestRoot::new();
    let (database, store, backup, stage, skill_id, _) = prepared(&root, "");
    let id = Uuid::new_v4();
    publish(&database, &root, &store, id, backup, stage).unwrap();
    let staged = database.portable_resource_stage_plan(stage).unwrap();
    let staged_file = &staged.skill_list[0].file_list[0];
    fs::remove_file(
        root.paths
            .sync_dir
            .join("incoming")
            .join(stage.to_string())
            .join(staged_file.storage_name(skill_id).unwrap()),
    )
    .unwrap();
    store
        .0
        .lock()
        .unwrap()
        .retain(|account, _| account.starts_with("backup/"));
    database
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE providers SET name='external-metadata-change',revision=revision+1",
            [],
        )
        .unwrap();
    assert!(
        Service::resume(
            &database,
            &root.paths,
            &store,
            id,
            &CancellationToken::new()
        )
        .is_err()
    );
    Service::rollback(&database, &root.paths, &store, id).unwrap();
    assert!(
        root.paths
            .skills_dir
            .join(skill_id.to_string())
            .join("scripts/run.sh")
            .exists()
    );
    let name: String = database
        .connection
        .lock()
        .unwrap()
        .query_row("SELECT name FROM providers", [], |row| row.get(0))
        .unwrap();
    assert_eq!(name, "external-metadata-change");
}

#[test]
fn portable_resource_publish_preserves_file_case_rename_and_restores_original_spelling() {
    let root = TestRoot::new();
    let (database, store, backup, stage, skill_id, _) = prepared(&root, "case");
    let id = Uuid::new_v4();
    publish(&database, &root, &store, id, backup, stage).unwrap();
    let scripts = root
        .paths
        .skills_dir
        .join(skill_id.to_string())
        .join("scripts");
    let names = || {
        fs::read_dir(&scripts)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(names(), vec!["RUN.sh"]);
    Service::rollback(&database, &root.paths, &store, id).unwrap();
    assert_eq!(names(), vec!["run.sh"]);
}

#[test]
fn portable_resource_publish_progress_and_final_sqlite_failures_preserve_recoverable_files() {
    for final_commit in [false, true] {
        let root = TestRoot::new();
        let (database, store, backup, stage, skill_id, _) = prepared(&root, "");
        let id = Uuid::new_v4();
        let trigger = if final_commit {
            "CREATE TRIGGER reject_resource_progress BEFORE UPDATE OF phase ON operations WHEN json_extract(NEW.cursor_json,'$.action')='portable_resource_publish' AND NEW.phase='files_published' BEGIN SELECT RAISE(ABORT,'injected final commit failure'); END;"
        } else {
            "CREATE TRIGGER reject_resource_progress BEFORE UPDATE OF progress_current ON operations WHEN json_extract(NEW.cursor_json,'$.action')='portable_resource_publish' BEGIN SELECT RAISE(ABORT,'injected progress failure'); END;"
        };
        database
            .connection
            .lock()
            .unwrap()
            .execute_batch(trigger)
            .unwrap();
        assert!(publish(&database, &root, &store, id, backup, stage).is_err());
        assert_eq!(phase(&database, id).0, "recovery_required");
        database
            .connection
            .lock()
            .unwrap()
            .execute_batch("DROP TRIGGER reject_resource_progress")
            .unwrap();
        drop(database);
        let database = Database::open(&root.paths).unwrap();
        Service::resume(
            &database,
            &root.paths,
            &store,
            id,
            &CancellationToken::new(),
        )
        .unwrap();
        assert_eq!(phase(&database, id).1, "files_published");
        assert_eq!(
            fs::read(
                root.paths
                    .skills_dir
                    .join(skill_id.to_string())
                    .join("SKILL.md")
            )
            .unwrap(),
            b"changed"
        );
        Service::rollback(&database, &root.paths, &store, id).unwrap();
    }
}

#[test]
fn portable_resource_publish_rollback_failure_reopens_in_persisted_rollback_direction() {
    let root = TestRoot::new();
    let (database, store, backup, stage, skill_id, _) = prepared(&root, "");
    let id = Uuid::new_v4();
    publish(&database, &root, &store, id, backup, stage).unwrap();
    let hook = Hook::new(|boundary| {
        if boundary == FilePublishBoundary::Published {
            Err(CommandError::internal("中断回滚"))
        } else {
            Ok(())
        }
    });
    assert!(Service::rollback(&database, &root.paths, &store, id).is_err());
    drop(hook);
    assert!(
        database
            .portable_resource_publish_record(id)
            .unwrap()
            .direction
            == ResourcePublishDirection::Rollback
    );
    drop(database);
    let database = Database::open(&root.paths).unwrap();
    Service::resume(
        &database,
        &root.paths,
        &store,
        id,
        &CancellationToken::new(),
    )
    .unwrap();
    assert_eq!(phase(&database, id).0, "rolled_back");
    assert!(
        root.paths
            .skills_dir
            .join(skill_id.to_string())
            .join("scripts/run.sh")
            .exists()
    );
}

#[test]
fn portable_resource_publish_blocks_skill_mutations_until_rollback_releases_reservation() {
    use crate::domain::skill::*;
    let root = TestRoot::new();
    let (database, store, backup, stage, skill_id, _) = prepared(&root, "");
    let id = Uuid::new_v4();
    publish(&database, &root, &store, id, backup, stage).unwrap();
    let install = SkillInstallRequest {
        operation_id: Uuid::new_v4(),
        skill_id: Uuid::new_v4(),
        origin: SkillInstallOrigin::GithubRepository {
            repository_id: Uuid::new_v4(),
            repository_url: "https://github.com/example/skills".into(),
            branch: "main".into(),
            repository_path: None,
            expected_tree_sha: None,
        },
        confirm: true,
    };
    let update = SkillUpdateRequest {
        operation_id: Uuid::new_v4(),
        action: SkillUpdateAction::Apply,
        target_list: vec![SkillUpdateTarget {
            skill_id,
            expected_revision: 1,
        }],
        confirm: true,
    };
    let scan = SkillScanRequest {
        operation_id: Uuid::new_v4(),
        confirm: true,
    };
    let report = crate::platform::skills::SkillScanReport {
        skill_list: vec![],
        issue_list: vec![],
    };
    let binding = SkillBindingWriteRequest {
        operation_id: Uuid::new_v4(),
        skill_id,
        tool_id: ToolId::Codex,
        target_path: "skills/fixture".into(),
        expected_revision: 0,
        expected_binding_exists: None,
        enabled: true,
        confirm: true,
    };
    let batch = SkillSetBindingsEnabledRequest {
        operation_id: Uuid::new_v4(),
        skill_id,
        binding_list: vec![],
        enabled: true,
        confirm: true,
    };
    let cleanup = SkillCleanupRequest {
        operation_id: Uuid::new_v4(),
        cleanup_operation_id: Uuid::new_v4(),
        confirm: true,
    };
    let recovery = SkillRecoveryRequest {
        operation_id: Uuid::new_v4(),
        install_operation_id: Uuid::new_v4(),
        action: SkillRecoveryAction::Discard,
        confirm: true,
    };
    assert!(matches!(
        database
            .begin_skill_install(&install, "hash")
            .err()
            .unwrap()
            .code,
        ErrorCode::RecoveryRequired
    ));
    assert!(matches!(
        database
            .begin_skill_update(&update, "hash")
            .err()
            .unwrap()
            .code,
        ErrorCode::RecoveryRequired
    ));
    assert!(matches!(
        database.scan_skills(&scan, &report).err().unwrap().code,
        ErrorCode::RecoveryRequired
    ));
    assert!(matches!(
        database.set_skill_binding(&binding).err().unwrap().code,
        ErrorCode::RecoveryRequired
    ));
    assert!(matches!(
        database
            .set_skill_bindings_enabled(&batch)
            .err()
            .unwrap()
            .code,
        ErrorCode::RecoveryRequired
    ));
    assert!(matches!(
        database
            .begin_skill_cleanup(&cleanup, "hash")
            .err()
            .unwrap()
            .code,
        ErrorCode::RecoveryRequired
    ));
    assert!(matches!(
        database
            .begin_skill_install_recovery(&recovery)
            .err()
            .unwrap()
            .code,
        ErrorCode::RecoveryRequired
    ));
    Service::rollback(&database, &root.paths, &store, id).unwrap();
    database.scan_skills(&scan, &report).unwrap();
}

#[test]
fn portable_resource_publish_frozen_child_plan_and_backup_index_must_match_registered_sources() {
    for damage_index in [false, true] {
        let root = TestRoot::new();
        let (database, store, backup_id, stage_id, _, _) = prepared(&root, "");
        let backup = database.portable_resource_backup_plan(backup_id).unwrap();
        let mut stage = database.portable_resource_stage_plan(stage_id).unwrap();
        let session = crate::platform::portable_resource_publish::ResourcePublishSession::acquire(
            &root.paths,
            &backup,
            &stage,
        )
        .unwrap();
        let directories = session.source_directories(&backup, &stage).unwrap();
        if damage_index {
            database
                .connection
                .lock()
                .unwrap()
                .execute(
                    "UPDATE backup_records SET content_hash=?1",
                    [filesystem::sha256_bytes(b"wrong-cipher")],
                )
                .unwrap();
        } else {
            stage.skill_list[0].file_list[0].source.sha256 =
                filesystem::sha256_bytes(b"unregistered-target");
            stage.skill_list[0].file_list[0].source.size = 19;
            stage.skill_list[0].content_hash = skill_content_hash(
                stage.skill_list[0].skill_id,
                &stage.skill_list[0]
                    .file_list
                    .iter()
                    .map(|file| file.source.clone())
                    .collect::<Vec<_>>(),
            );
        }
        let id = Uuid::new_v4();
        let plan = PortableResourcePublishPlan::build(id, backup, stage, directories).unwrap();
        assert!(database.begin_portable_resource_publish(&plan).is_err());
        assert!(database.portable_resource_publish_record(id).is_err());
        assert!(store.0.lock().unwrap().len() > 0);
    }
}

#[test]
fn portable_resource_publish_final_cancellation_cannot_report_files_ready() {
    let root = TestRoot::new();
    let (database, store, backup, stage, _, _) = prepared(&root, "");
    let id = Uuid::new_v4();
    database.connection.lock().unwrap().execute_batch("CREATE TRIGGER cancel_last_resource AFTER UPDATE OF progress_current ON operations WHEN json_extract(NEW.cursor_json,'$.action')='portable_resource_publish' AND json_extract(NEW.cursor_json,'$.direction')='forward' AND NEW.progress_current=NEW.progress_total BEGIN UPDATE operations SET cancel_requested=1 WHERE operation_id=NEW.operation_id; END;").unwrap();
    assert!(matches!(
        publish(&database, &root, &store, id, backup, stage)
            .err()
            .unwrap()
            .code,
        ErrorCode::Cancelled
    ));
    assert_eq!(phase(&database, id).0, "cancelled");
    assert!(
        database
            .portable_resource_publish_record(id)
            .unwrap()
            .is_terminal
    );
}

#[test]
fn portable_resource_publish_real_target_lock_blocks_competing_publish_and_releases_after_failure()
{
    use crate::platform::lock::TargetLock;
    let root = TestRoot::new();
    let (database, store, backup, stage, skill_id, _) = prepared(&root, "");
    let lock = TargetLock::acquire_for_path(
        &root.paths.lock_dir,
        &root
            .paths
            .skills_dir
            .join(skill_id.to_string())
            .join("SKILL.md"),
    )
    .unwrap();
    let id = Uuid::new_v4();
    assert!(matches!(
        publish(&database, &root, &store, id, backup, stage)
            .err()
            .unwrap()
            .code,
        ErrorCode::LockBusy
    ));
    assert!(database.portable_resource_publish_record(id).is_err());
    drop(lock);
    publish(&database, &root, &store, id, backup, stage).unwrap();
    Service::rollback(&database, &root.paths, &store, id).unwrap();
}

#[test]
fn portable_resource_publish_external_hardlink_and_damaged_stage_do_not_modify_live_files() {
    for hardlink in [true, false] {
        let root = TestRoot::new();
        let (database, store, backup, stage_id, skill_id, _) = prepared(&root, "");
        let skill = root.paths.skills_dir.join(skill_id.to_string());
        let before = fs::read(skill.join("SKILL.md")).unwrap();
        if hardlink {
            fs::hard_link(
                skill.join("SKILL.md"),
                root.paths.executable_dir.join("external-link.txt"),
            )
            .unwrap();
        } else {
            let stage = database.portable_resource_stage_plan(stage_id).unwrap();
            let file = &stage.skill_list[0].file_list[0];
            let path = root
                .paths
                .sync_dir
                .join("incoming")
                .join(stage_id.to_string())
                .join(file.storage_name(skill_id).unwrap());
            fs::write(path, b"corrupt-stage").unwrap();
        }
        let id = Uuid::new_v4();
        assert!(publish(&database, &root, &store, id, backup, stage_id).is_err());
        assert_eq!(fs::read(skill.join("SKILL.md")).unwrap(), before);
        assert!(skill.join("scripts/run.sh").is_file());
    }
}

#[test]
fn portable_resource_publish_outer_transaction_commit_failure_does_not_claim_completion() {
    let root = TestRoot::new();
    let (database, store, backup, stage, _, _) = prepared(&root, "");
    let id = Uuid::new_v4();
    database.connection.lock().unwrap().execute_batch("CREATE TABLE resource_commit_parent(id INTEGER PRIMARY KEY); CREATE TABLE resource_commit_failure(id INTEGER REFERENCES resource_commit_parent(id) DEFERRABLE INITIALLY DEFERRED); CREATE TRIGGER fail_resource_commit AFTER UPDATE OF phase ON operations WHEN json_extract(NEW.cursor_json,'$.action')='portable_resource_publish' AND NEW.phase='files_published' BEGIN INSERT INTO resource_commit_failure(id) VALUES(1); END;").unwrap();
    assert!(matches!(
        publish(&database, &root, &store, id, backup, stage)
            .err()
            .unwrap()
            .code,
        ErrorCode::DatabaseCommitFailed
    ));
    assert_eq!(phase(&database, id).0, "recovery_required");
    let count: u64 = database
        .connection
        .lock()
        .unwrap()
        .query_row("SELECT COUNT(*) FROM resource_commit_failure", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(count, 0);
    database
        .connection
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER fail_resource_commit")
        .unwrap();
    drop(database);
    let database = Database::open(&root.paths).unwrap();
    Service::resume(
        &database,
        &root.paths,
        &store,
        id,
        &CancellationToken::new(),
    )
    .unwrap();
    assert_eq!(phase(&database, id).1, "files_published");
    Service::rollback(&database, &root.paths, &store, id).unwrap();
}

#[test]
fn portable_resource_publish_cancelled_rollback_interruption_cannot_restart_forward_after_reopen() {
    let root = TestRoot::new();
    let (database, store, backup, stage, _, local) = prepared(&root, "");
    let id = Uuid::new_v4();
    let cancel = CancellationToken::new();
    let token = cancel.clone();
    let mut publication_count = 0;
    let hook = Hook::new(move |boundary| {
        if boundary == FilePublishBoundary::Published {
            publication_count += 1;
            if publication_count == 1 {
                token.cancel();
            } else {
                return Err(CommandError::internal("取消回滚中断"));
            }
        }
        Ok(())
    });
    assert!(Service::prepare(&database, &root.paths, &store, id, backup, stage, &cancel).is_err());
    drop(hook);
    let record = database.portable_resource_publish_record(id).unwrap();
    assert!(
        record.direction == ResourcePublishDirection::Rollback
            && record.was_cancelled
            && !record.is_terminal
    );
    assert_eq!(phase(&database, id).0, "recovery_required");
    drop(database);
    let database = Database::open(&root.paths).unwrap();
    assert!(matches!(
        Service::resume(
            &database,
            &root.paths,
            &store,
            id,
            &CancellationToken::new()
        )
        .err()
        .unwrap()
        .code,
        ErrorCode::Cancelled
    ));
    assert_eq!(phase(&database, id).0, "cancelled");
    assert_eq!(
        super::portable_snapshot::capture(&database, &root)
            .snapshot
            .skill_list[0]
            .file_list,
        local.skill_list[0].file_list
    );
}

#[cfg(windows)]
#[test]
fn portable_resource_publish_directory_case_alias_is_rejected_before_modification() {
    let root = TestRoot::new();
    let (database, store, backup, stage, skill_id, _) = prepared(&root, "directory_case");
    let id = Uuid::new_v4();
    assert!(publish(&database, &root, &store, id, backup, stage).is_err());
    assert!(database.portable_resource_publish_record(id).is_err());
    let skill = root.paths.skills_dir.join(skill_id.to_string());
    assert!(skill.join("scripts/run.sh").is_file());
    assert_ne!(fs::read(skill.join("SKILL.md")).unwrap(), b"changed");
}

#[test]
fn portable_resource_publish_long_relative_path_temporary_can_resume_without_widening_input_paths()
{
    let root = TestRoot::new();
    let (database, store, backup, stage, skill_id, _) = prepared(&root, "long");
    let id = Uuid::new_v4();
    let mut count = 0;
    let hook = Hook::new(move |boundary| {
        if boundary == FilePublishBoundary::TemporarySynced {
            count += 1;
            if count == 2 {
                return Err(CommandError::internal("中断长路径暂存"));
            }
        }
        Ok(())
    });
    assert!(publish(&database, &root, &store, id, backup, stage).is_err());
    drop(hook);
    drop(database);
    let database = Database::open(&root.paths).unwrap();
    Service::resume(
        &database,
        &root.paths,
        &store,
        id,
        &CancellationToken::new(),
    )
    .unwrap();
    let path = root
        .paths
        .skills_dir
        .join(skill_id.to_string())
        .join(format!("{}/{}/brief.txt", "a".repeat(210), "b".repeat(210)));
    assert_eq!(fs::read(path).unwrap(), b"long-new");
    Service::rollback(&database, &root.paths, &store, id).unwrap();
}
