use super::*;
use crate::{
    application::{
        portable_resource_backup_service::PortableResourceBackupService,
        portable_resource_publish_service::PortableResourcePublishService as Service,
        portable_resource_stage_service::PortableResourceStageService,
    },
    domain::{portable_commit::*, portable_import::*, portable_preview::*, portable_snapshot::*},
    platform::filesystem::{self, FILE_PUBLISH_HOOK, FilePublishBoundary},
};
use std::collections::{BTreeMap, BTreeSet};
use tokio_util::sync::CancellationToken;

fn fixture(
    root: &TestRoot,
    variant: &str,
) -> (
    Database,
    MemoryCredentialStore,
    Uuid,
    Uuid,
    PortableSnapshot,
    PortableMetadataCommitRequest,
) {
    let (database, store, mut local, old_target) = super::portable_resource_backup::fixture(root);
    if variant == "source_secret" {
        let prompt = &mut local.prompt_list[0];
        prompt.content = "api_key = 'fixture-source-prompt-secret-never-copy'".into();
        prompt.content_hash = filesystem::sha256_bytes(prompt.content.as_bytes());
        prompt.revision += 1;
        database
            .connection
            .lock()
            .unwrap()
            .execute(
                "UPDATE prompts SET content=?2,revision=?3 WHERE id=?1",
                rusqlite::params![prompt.id.to_string(), prompt.content, prompt.revision],
            )
            .unwrap();
    }
    let mut incoming = super::portable_metadata::changed_snapshot(&local);
    incoming.skill_list[0].file_list = old_target.snapshot.skill_list[0].file_list.clone();
    incoming.skill_list[0].content_hash = old_target.snapshot.skill_list[0].content_hash.clone();
    incoming.skill_list[0].revision += 1;
    if variant == "connection" {
        incoming.provider_list[0].base_url = "https://changed.example/v1".into();
    }
    if variant == "secret" {
        incoming.mcp_list[0].description =
            Some("api_key = 'fixture-credential-must-not-be-persisted'".into());
    }
    if variant == "metadata_only" {
        incoming = local.clone();
        incoming.provider_list[0].name = "metadata-only-import".into();
    }
    let selection_list =
        super::portable_import::selections(&incoming, &local, PortableImportChoice::UseIncoming);
    let target = PortableImportPlan::build(&incoming, &local, &selection_list).unwrap();
    let credential_owner_set = selection_list
        .iter()
        .filter(|item| {
            matches!(
                item.kind,
                PortableObjectKind::Provider | PortableObjectKind::Mcp
            ) && item.choice == PortableImportChoice::UseIncoming
        })
        .map(|item| (item.kind, Uuid::parse_str(&item.identity).unwrap()))
        .collect::<BTreeSet<_>>();
    let project_directory_map = incoming
        .project_list
        .iter()
        .filter(|item| {
            target
                .applied_key_set
                .contains(&(PortableObjectKind::Project, item.id.to_string()))
        })
        .map(|item| (item.id, item.directory_id.clone()))
        .collect();
    let request = PortableMetadataCommitRequest {
        incoming,
        selection_list,
        credential_owner_set,
        project_directory_map,
    };
    let mut content_map = BTreeMap::new();
    if variant != "metadata_only" {
        content_map.insert(
            target.snapshot.skill_list[0].file_list[0].archive_path(local.skill_list[0].id),
            b"changed".to_vec(),
        );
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
        &content_map,
        &cancel,
    )
    .unwrap();
    (database, store, backup_id, stage_id, local, request)
}
fn import(
    database: &Database,
    root: &TestRoot,
    store: &dyn CredentialStore,
    id: Uuid,
    backup: Uuid,
    stage: Uuid,
    request: &PortableMetadataCommitRequest,
) -> Result<PortableMetadataCommitReceipt, CommandError> {
    Service::import(
        database,
        &root.paths,
        store,
        id,
        backup,
        stage,
        request,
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
}
fn status(database: &Database, id: Uuid) -> String {
    database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT status FROM operations WHERE operation_id=?1",
            [id.to_string()],
            |row| row.get(0),
        )
        .unwrap()
}
fn unchanged_files(root: &TestRoot, local: &PortableSnapshot) {
    let path = skill_path(root, local);
    assert!(path.join("scripts/run.sh").is_file());
    assert!(
        String::from_utf8(fs::read(path.join("SKILL.md")).unwrap())
            .unwrap()
            .contains("fixture-original-secret-never-export")
    );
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
fn portable_commit_real_resources_and_ten_metadata_kinds_commit_with_one_receipt() {
    let root = TestRoot::new();
    let (database, store, backup, stage, local, request) = fixture(&root, "");
    let id = Uuid::new_v4();
    let inventory = fingerprint(&database.export_credential_inventory().unwrap()).unwrap();
    let receipt = import(&database, &root, &store, id, backup, stage, &request).unwrap();
    assert_eq!(receipt.object_count, 10);
    assert_eq!(receipt.operation_id, id);
    assert_eq!(receipt.target_metadata_sha256, metadata_hash(&database));
    assert_eq!(status(&database, id), "committed");
    assert_eq!(status(&database, backup), "completed");
    assert_eq!(status(&database, stage), "completed");
    let actual = super::portable_snapshot::capture(&database, &root).snapshot;
    assert_eq!(actual.provider_list[0].name, "导入后的 Provider");
    assert_eq!(actual.prompt_list[0].content, "# 导入正文\n");
    assert_eq!(actual.skill_list[0].name, "导入后的 Skill");
    assert!(actual.skill_list[0].revision > local.skill_list[0].revision);
    assert_eq!(
        fs::read(skill_path(&root, &local).join("SKILL.md")).unwrap(),
        b"changed"
    );
    assert!(!skill_path(&root, &local).join("scripts/run.sh").exists());
    assert_eq!(
        fingerprint(&database.export_credential_inventory().unwrap()).unwrap(),
        inventory
    );
    let record = database.portable_resource_publish_record(id).unwrap();
    assert!(record.is_terminal && record.metadata_receipt.is_some());
    let view = database.operation_status(id).unwrap();
    assert!(matches!(
        view.result,
        Some(crate::domain::operation::OperationResult::Committed)
    ));
    assert!(!view.cancellable);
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
    assert!(!cursor.contains(&root.paths.executable_dir.to_string_lossy().to_string()));
}

#[test]
fn portable_commit_replay_returns_historical_receipt_after_reopen_without_rewriting_current_files()
{
    let root = TestRoot::new();
    let (database, store, backup, stage, local, request) = fixture(&root, "");
    let id = Uuid::new_v4();
    let receipt = import(&database, &root, &store, id, backup, stage, &request).unwrap();
    fs::write(
        skill_path(&root, &local).join("SKILL.md"),
        b"user-edited-after-commit",
    )
    .unwrap();
    database
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE providers SET name='user-edited-provider',revision=revision+1",
            [],
        )
        .unwrap();
    let after_hash = metadata_hash(&database);
    drop(database);
    let database = Database::open(&root.paths).unwrap();
    let replay = import(&database, &root, &store, id, backup, stage, &request).unwrap();
    assert_eq!(
        fingerprint(&receipt).unwrap(),
        fingerprint(&replay).unwrap()
    );
    assert_eq!(metadata_hash(&database), after_hash);
    assert_eq!(
        fs::read(skill_path(&root, &local).join("SKILL.md")).unwrap(),
        b"user-edited-after-commit"
    );
    assert!(Service::rollback(&database, &root.paths, &store, id).is_err());
    assert_eq!(status(&database, id), "committed");
}

#[test]
fn portable_commit_metadata_write_and_receipt_write_failures_leave_old_metadata_and_recoverable_resources()
 {
    for receipt_failure in [false, true] {
        let root = TestRoot::new();
        let (database, store, backup, stage, local, request) = fixture(&root, "");
        let original_hash = metadata_hash(&database);
        let id = Uuid::new_v4();
        let trigger = if receipt_failure {
            "CREATE TRIGGER reject_import_write BEFORE UPDATE OF status ON operations WHEN json_extract(NEW.cursor_json,'$.action')='portable_resource_publish' AND NEW.status='committed' BEGIN SELECT RAISE(ABORT,'injected receipt write failure'); END;"
        } else {
            "CREATE TRIGGER reject_import_write BEFORE UPDATE ON projects BEGIN SELECT RAISE(ABORT,'injected metadata write failure'); END;"
        };
        database
            .connection
            .lock()
            .unwrap()
            .execute_batch(trigger)
            .unwrap();
        assert!(import(&database, &root, &store, id, backup, stage, &request).is_err());
        assert_eq!(metadata_hash(&database), original_hash);
        assert_eq!(
            fs::read(skill_path(&root, &local).join("SKILL.md")).unwrap(),
            b"changed"
        );
        assert_eq!(status(&database, id), "recovery_required");
        assert!(
            database
                .portable_resource_publish_record(id)
                .unwrap()
                .metadata_receipt
                .is_none()
        );
        database
            .connection
            .lock()
            .unwrap()
            .execute_batch("DROP TRIGGER reject_import_write")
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
        assert_eq!(status(&database, id), "committed");
        assert_ne!(metadata_hash(&database), original_hash);
    }
}

#[test]
fn portable_commit_outer_sqlite_commit_failure_rolls_back_metadata_and_receipt_together() {
    let root = TestRoot::new();
    let (database, store, backup, stage, _, request) = fixture(&root, "");
    let original_hash = metadata_hash(&database);
    let id = Uuid::new_v4();
    database.connection.lock().unwrap().execute_batch("CREATE TABLE import_commit_parent(id INTEGER PRIMARY KEY);CREATE TABLE import_commit_failure(id INTEGER REFERENCES import_commit_parent(id) DEFERRABLE INITIALLY DEFERRED);CREATE TRIGGER reject_import_commit AFTER UPDATE OF status ON operations WHEN json_extract(NEW.cursor_json,'$.action')='portable_resource_publish' AND NEW.status='committed' BEGIN INSERT INTO import_commit_failure(id) VALUES(1);END;").unwrap();
    assert!(matches!(
        import(&database, &root, &store, id, backup, stage, &request)
            .err()
            .unwrap()
            .code,
        ErrorCode::DatabaseCommitFailed
    ));
    assert_eq!(metadata_hash(&database), original_hash);
    assert_eq!(status(&database, id), "recovery_required");
    assert!(
        database
            .portable_resource_publish_record(id)
            .unwrap()
            .metadata_receipt
            .is_none()
    );
    let count: i64 = database
        .connection
        .lock()
        .unwrap()
        .query_row("SELECT COUNT(*) FROM import_commit_failure", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(count, 0);
    database
        .connection
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER reject_import_commit")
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
    assert_eq!(status(&database, id), "committed");
}

#[test]
fn portable_commit_file_interruption_persists_intent_and_resume_needs_no_original_request_body() {
    for boundary in [
        FilePublishBoundary::TemporarySynced,
        FilePublishBoundary::Published,
    ] {
        let root = TestRoot::new();
        let (database, store, backup, stage, _, request) = fixture(&root, "");
        let original_hash = metadata_hash(&database);
        let id = Uuid::new_v4();
        let hook = Hook::new(move |actual| {
            if actual == boundary {
                Err(CommandError::internal("注入文件中断"))
            } else {
                Ok(())
            }
        });
        assert!(import(&database, &root, &store, id, backup, stage, &request).is_err());
        drop(hook);
        assert_eq!(metadata_hash(&database), original_hash);
        assert!(
            database
                .portable_resource_publish_record(id)
                .unwrap()
                .metadata_intent
                .is_some()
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
        assert_eq!(status(&database, id), "committed");
        assert_ne!(metadata_hash(&database), original_hash);
    }
}

#[test]
fn portable_commit_missing_retention_authorization_and_project_directory_confirmation_stop_before_files()
 {
    for variant in [
        "credential",
        "directory_missing",
        "directory_wrong",
        "directory_extra",
    ] {
        let root = TestRoot::new();
        let (database, store, backup, stage, local, mut request) = fixture(&root, "");
        if variant == "credential" {
            request.credential_owner_set.clear();
        }
        if variant == "directory_missing" {
            request.project_directory_map.clear();
        }
        if variant == "directory_wrong" {
            *request.project_directory_map.values_mut().next().unwrap() = "wrong-directory".into();
        }
        if variant == "directory_extra" {
            request
                .project_directory_map
                .insert(Uuid::new_v4(), "unknown-directory".into());
        }
        let id = Uuid::new_v4();
        assert!(import(&database, &root, &store, id, backup, stage, &request).is_err());
        assert!(database.portable_resource_publish_record(id).is_err());
        unchanged_files(&root, &local);
    }
}

#[test]
fn portable_commit_incompatible_connection_and_secret_metadata_are_rejected_before_registration() {
    for variant in ["connection", "secret"] {
        let root = TestRoot::new();
        let (database, store, backup, stage, local, request) = fixture(&root, variant);
        let id = Uuid::new_v4();
        assert!(import(&database, &root, &store, id, backup, stage, &request).is_err());
        assert!(database.portable_resource_publish_record(id).is_err());
        unchanged_files(&root, &local);
        let cursor_list: Vec<String> = database
            .connection
            .lock()
            .unwrap()
            .prepare("SELECT cursor_json FROM operations")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert!(
            !cursor_list
                .iter()
                .any(|cursor| cursor.contains("fixture-credential-must-not-be-persisted"))
        );
    }
}

#[test]
fn portable_commit_cancelled_import_restores_files_and_cannot_return_committed_receipt() {
    let root = TestRoot::new();
    let (database, store, backup, stage, local, request) = fixture(&root, "");
    let before = metadata_hash(&database);
    let id = Uuid::new_v4();
    let cancel = CancellationToken::new();
    let token = cancel.clone();
    let hook = Hook::new(move |boundary| {
        if boundary == FilePublishBoundary::Published {
            token.cancel();
        }
        Ok(())
    });
    assert!(matches!(
        Service::import(
            &database,
            &root.paths,
            &store,
            id,
            backup,
            stage,
            &request,
            &cancel
        )
        .err()
        .unwrap()
        .code,
        ErrorCode::Cancelled
    ));
    drop(hook);
    assert_eq!(status(&database, id), "cancelled");
    assert_eq!(metadata_hash(&database), before);
    unchanged_files(&root, &local);
    assert!(
        database
            .portable_resource_publish_record(id)
            .unwrap()
            .metadata_receipt
            .is_none()
    );
    assert!(matches!(
        import(&database, &root, &store, id, backup, stage, &request)
            .err()
            .unwrap()
            .code,
        ErrorCode::Cancelled
    ));
}

#[test]
fn portable_commit_explicit_rollback_after_sql_failure_restores_files_and_returns_no_receipt() {
    let root = TestRoot::new();
    let (database, store, backup, stage, local, request) = fixture(&root, "");
    let id = Uuid::new_v4();
    let hook = Hook::new(|boundary| {
        if boundary == FilePublishBoundary::Published {
            Err(CommandError::internal("注入待恢复状态"))
        } else {
            Ok(())
        }
    });
    assert!(import(&database, &root, &store, id, backup, stage, &request).is_err());
    drop(hook);
    Service::rollback(&database, &root.paths, &store, id).unwrap();
    unchanged_files(&root, &local);
    assert_eq!(status(&database, id), "rolled_back");
    assert!(import(&database, &root, &store, id, backup, stage, &request).is_err());
    assert!(
        database
            .portable_resource_publish_record(id)
            .unwrap()
            .metadata_receipt
            .is_none()
    );
}

#[test]
fn portable_commit_operation_id_binds_request_children_and_cannot_upgrade_previously_published_resources()
 {
    let root = TestRoot::new();
    let (database, store, backup, stage, local, request) = fixture(&root, "");
    let id = Uuid::new_v4();
    import(&database, &root, &store, id, backup, stage, &request).unwrap();
    let mut changed = request.clone();
    changed.project_directory_map.clear();
    assert!(matches!(
        import(&database, &root, &store, id, backup, stage, &changed)
            .err()
            .unwrap()
            .code,
        ErrorCode::OperationIdConflict
    ));
    assert!(matches!(
        import(
            &database,
            &root,
            &store,
            id,
            Uuid::new_v4(),
            stage,
            &request
        )
        .err()
        .unwrap()
        .code,
        ErrorCode::OperationIdConflict
    ));
    assert!(Service::rollback(&database, &root.paths, &store, id).is_err());
    assert_eq!(
        fs::read(skill_path(&root, &local).join("SKILL.md")).unwrap(),
        b"changed"
    );
    let root = TestRoot::new();
    let (database, store, backup, stage, _, request) = fixture(&root, "");
    let id = Uuid::new_v4();
    Service::prepare(
        &database,
        &root.paths,
        &store,
        id,
        backup,
        stage,
        &CancellationToken::new(),
    )
    .unwrap();
    assert!(matches!(
        import(&database, &root, &store, id, backup, stage, &request)
            .err()
            .unwrap()
            .code,
        ErrorCode::OperationIdConflict
    ));
    Service::rollback(&database, &root.paths, &store, id).unwrap();
}

#[test]
fn portable_commit_metadata_only_import_commits_without_creating_false_backups_or_rewriting_skills()
{
    let root = TestRoot::new();
    let (database, store, backup, stage, local, request) = fixture(&root, "metadata_only");
    let id = Uuid::new_v4();
    let receipt = import(&database, &root, &store, id, backup, stage, &request).unwrap();
    assert_eq!(receipt.object_count, 1);
    assert!(
        database
            .portable_resource_backup_plan(backup)
            .unwrap()
            .file_list
            .is_empty()
    );
    assert!(
        database
            .portable_resource_stage_plan(stage)
            .unwrap()
            .skill_list
            .is_empty()
    );
    unchanged_files(&root, &local);
    assert_eq!(status(&database, id), "committed");
}

#[test]
fn portable_commit_external_metadata_change_before_commit_is_preserved_and_only_files_can_rollback()
{
    let root = TestRoot::new();
    let (database, store, backup, stage, local, request) = fixture(&root, "");
    let path = root.paths.database_path.clone();
    let id = Uuid::new_v4();
    let hook = Hook::new(move |boundary| {
        if boundary == FilePublishBoundary::Published {
            rusqlite::Connection::open(&path).unwrap().execute("UPDATE providers SET name='external-edit-during-publication',revision=revision+1",[]).unwrap();
        }
        Ok(())
    });
    assert!(import(&database, &root, &store, id, backup, stage, &request).is_err());
    drop(hook);
    assert_eq!(status(&database, id), "recovery_required");
    assert!(
        database
            .portable_resource_publish_record(id)
            .unwrap()
            .metadata_receipt
            .is_none()
    );
    let changed_hash = metadata_hash(&database);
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
    assert_eq!(metadata_hash(&database), changed_hash);
    unchanged_files(&root, &local);
}

#[test]
fn portable_commit_resume_rechecks_persisted_metadata_against_current_keychain_values() {
    let root = TestRoot::new();
    let (database, store, backup, stage, local, request) = fixture(&root, "");
    let id = Uuid::new_v4();
    let hook = Hook::new(|boundary| {
        if boundary == FilePublishBoundary::Published {
            Err(CommandError::internal("中断导入"))
        } else {
            Ok(())
        }
    });
    assert!(import(&database, &root, &store, id, backup, stage, &request).is_err());
    drop(hook);
    let account: String = database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT keychain_account FROM provider_credentials LIMIT 1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    // 库存和代次均未变化，但 OS 凭据值现在与持久元数据正文冲突。
    store.0.lock().unwrap().insert(
        account,
        request.incoming.provider_list[0].name.as_bytes().to_vec(),
    );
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
    assert_eq!(status(&database, id), "recovery_required");
    assert!(
        database
            .portable_resource_publish_record(id)
            .unwrap()
            .metadata_receipt
            .is_none()
    );
    Service::rollback(&database, &root.paths, &store, id).unwrap();
    unchanged_files(&root, &local);
}

#[test]
fn portable_commit_mutated_persistent_intent_is_rejected_and_unknown_fields_are_not_accepted() {
    for unknown in [false, true] {
        let root = TestRoot::new();
        let (database, store, backup, stage, _, request) = fixture(&root, "");
        let id = Uuid::new_v4();
        let hook = Hook::new(|boundary| {
            if boundary == FilePublishBoundary::TemporarySynced {
                Err(CommandError::internal("中断导入"))
            } else {
                Ok(())
            }
        });
        assert!(import(&database, &root, &store, id, backup, stage, &request).is_err());
        drop(hook);
        let hash = metadata_hash(&database);
        if unknown {
            database.connection.lock().unwrap().execute("UPDATE operations SET cursor_json=json_set(cursor_json,'$.metadataIntent.request.unknown',1) WHERE operation_id=?1",[id.to_string()]).unwrap();
        } else {
            database.connection.lock().unwrap().execute("UPDATE operations SET cursor_json=json_set(cursor_json,'$.metadataIntent.targetMetadataSha256',?2) WHERE operation_id=?1",rusqlite::params![id.to_string(),filesystem::sha256_bytes(b"tampered-intent")]).unwrap();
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
        assert_eq!(metadata_hash(&database), hash);
        assert_eq!(status(&database, id), "recovery_required");
    }
}

#[test]
fn portable_commit_oversize_persisted_cursor_is_rejected_without_writing_metadata() {
    let root = TestRoot::new();
    let (database, store, backup, stage, local, request) = fixture(&root, "");
    let id = Uuid::new_v4();
    let before = metadata_hash(&database);
    let hook = Hook::new(|boundary| {
        if boundary == FilePublishBoundary::TemporarySynced {
            Err(CommandError::internal("中断导入"))
        } else {
            Ok(())
        }
    });
    assert!(import(&database, &root, &store, id, backup, stage, &request).is_err());
    drop(hook);
    let original = fs::read(skill_path(&root, &local).join("SKILL.md")).unwrap();
    database
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE operations SET cursor_json=cursor_json || ?2 WHERE operation_id=?1",
            rusqlite::params![id.to_string(), " ".repeat(16 * 1024 * 1024)],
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
    assert_eq!(metadata_hash(&database), before);
    assert_eq!(
        fs::read(skill_path(&root, &local).join("SKILL.md")).unwrap(),
        original
    );
    assert_eq!(status(&database, id), "recovery_required");
}

#[test]
fn portable_commit_does_not_copy_replaced_sensitive_local_prompt_into_operation_intent() {
    let root = TestRoot::new();
    let (database, store, backup, stage, _, request) = fixture(&root, "source_secret");
    let id = Uuid::new_v4();
    import(&database, &root, &store, id, backup, stage, &request).unwrap();
    let cursor_list: Vec<String> = database
        .connection
        .lock()
        .unwrap()
        .prepare("SELECT cursor_json FROM operations")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert!(
        !cursor_list
            .iter()
            .any(|cursor| cursor.contains("fixture-source-prompt-secret-never-copy"))
    );
    assert_eq!(
        database.collect_portable_metadata().unwrap().prompt_list[0].content,
        "# 导入正文\n"
    );
}
