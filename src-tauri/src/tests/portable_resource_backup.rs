use super::*;
use crate::{
    application::{
        backup_service::BackupService,
        portable_resource_backup_service::PortableResourceBackupService as Service,
    },
    domain::{
        backup::BackupCleanupRequest, portable_import::*, portable_preview::*,
        portable_resource_backup::*, portable_snapshot::*,
    },
    platform::{
        backup,
        filesystem::{self, FILE_PUBLISH_HOOK, FilePublishBoundary, FilePublishPlan},
    },
};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use tokio_util::sync::CancellationToken;

pub(super) fn fixture(
    root: &TestRoot,
) -> (
    Database,
    MemoryCredentialStore,
    PortableSnapshot,
    PortableImportPlan,
) {
    let (database, store) = super::portable_export::fixture(root);
    let mut local = super::portable_snapshot::capture(&database, root).snapshot;
    let original = &mut local.skill_list[0];
    let sensitive_body = b"# Original Skill\napi_key = 'fixture-original-secret-never-export'\n";
    fs::write(
        root.paths
            .skills_dir
            .join(original.id.to_string())
            .join("SKILL.md"),
        sensitive_body,
    )
    .unwrap();
    let descriptor = original
        .file_list
        .iter_mut()
        .find(|file| file.relative_path == "SKILL.md")
        .unwrap();
    descriptor.size = sensitive_body.len() as u64;
    descriptor.sha256 = filesystem::sha256_bytes(sensitive_body);
    original.content_hash = skill_content_hash(original.id, &original.file_list);
    original.revision += 1;
    database
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE skills SET content_hash=?2,revision=?3 WHERE id=?1",
            rusqlite::params![
                original.id.to_string(),
                original.content_hash,
                original.revision
            ],
        )
        .unwrap();
    let mut incoming = local.clone();
    let skill = &mut incoming.skill_list[0];
    skill
        .file_list
        .retain(|file| file.relative_path == "SKILL.md");
    skill.file_list[0].size = 7;
    skill.file_list[0].sha256 = filesystem::sha256_bytes(b"changed");
    skill.content_hash = skill_content_hash(skill.id, &skill.file_list);
    skill.revision += 1;
    let selection_list =
        super::portable_import::selections(&incoming, &local, PortableImportChoice::UseIncoming);
    let target = PortableImportPlan::build(&incoming, &local, &selection_list).unwrap();
    (database, store, local, target)
}
fn prepare(
    database: &Database,
    root: &TestRoot,
    store: &dyn CredentialStore,
    local: &PortableSnapshot,
    target: &PortableImportPlan,
    operation_id: Uuid,
) -> Result<PortableResourceBackupPlan, CommandError> {
    Service::prepare(
        database,
        &root.paths,
        store,
        operation_id,
        local,
        target,
        &CancellationToken::new(),
    )
}
fn source_bytes(root: &TestRoot, file: &PortableResourceBackupFile) -> Vec<u8> {
    fs::read(
        root.paths
            .skills_dir
            .join(file.skill_id.to_string())
            .join(&file.source.relative_path),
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
fn portable_resource_backup_encrypts_changed_and_removed_originals_and_protects_replay_and_cleanup()
{
    let root = TestRoot::new();
    let (database, store, local, target) = fixture(&root);
    let operation_id = Uuid::new_v4();
    let metadata_hash = metadata_fingerprint(&local).unwrap();
    let plan = prepare(&database, &root, &store, &local, &target, operation_id).unwrap();
    assert_eq!(plan.file_list.len(), 2);
    for file in &plan.file_list {
        assert!(file.is_ready);
        let cipher = fs::read(root.paths.encrypted_backup_path(file.backup_id)).unwrap();
        assert!(cipher.starts_with(b"ADBK"));
        let plain = source_bytes(&root, file);
        assert!(!cipher.windows(plain.len()).any(|bytes| bytes == plain));
        let restored = backup::decrypt_with_keychain(&store, &file.keychain_ref, &cipher).unwrap();
        assert_eq!(restored.content.bytes(), plain);
        assert_eq!(restored.source_hash, file.source.sha256);
    }
    let status = database.operation_status(operation_id).unwrap();
    assert!(matches!(
        status.phase,
        Some(crate::domain::operation::OperationPhase::WaitingUser)
    ));
    assert!(matches!(
        status.status,
        crate::domain::operation::OperationStatus::Running
    ));
    assert_eq!(status.progress_current, 2);
    assert_eq!(
        metadata_fingerprint(&database.collect_portable_metadata().unwrap()).unwrap(),
        metadata_hash
    );
    let replay = prepare(&database, &root, &store, &local, &target, operation_id).unwrap();
    assert_eq!(fingerprint(&replay).unwrap(), fingerprint(&plan).unwrap());
    let candidate_list = database.tool_backup_cleanup_candidates().unwrap();
    assert_eq!(candidate_list.len(), 2);
    assert!(candidate_list.iter().all(|candidate| candidate.protected));
    for file in &plan.file_list {
        assert!(!database.delete_tool_backup_record(file.backup_id).unwrap());
    }
    let cleaned = BackupService::cleanup_tool_restore_points(
        &database,
        &root.paths,
        &store,
        &BackupCleanupRequest {
            operation_id: Uuid::new_v4(),
            confirm: true,
        },
    )
    .unwrap();
    assert_eq!(cleaned.protected_count, 2);
    assert_eq!(cleaned.removed_count, 0);
    let connection = database.connection.lock().unwrap();
    let index_json: String = connection.query_row("SELECT group_concat(backup_path || source_path_id || content_hash) FROM backup_records WHERE backup_type='operation_rollback'",[],|row|row.get(0)).unwrap();
    assert!(!index_json.contains(root.root.to_str().unwrap()));
    let cursor_json: String = connection
        .query_row(
            "SELECT cursor_json FROM operations WHERE operation_id=?1",
            [operation_id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    for persisted in [&index_json, &cursor_json] {
        assert!(!persisted.contains("fixture-original-secret-never-export"));
        assert!(!persisted.contains(root.root.to_str().unwrap()));
    }
    for file in &plan.file_list {
        assert!(!index_json.contains(&file.source.sha256));
    }
}

#[test]
fn portable_resource_backup_complete_stage_and_published_file_resume_after_database_reopen() {
    for boundary in [
        FilePublishBoundary::TemporarySynced,
        FilePublishBoundary::Published,
    ] {
        let root = TestRoot::new();
        let (database, store, local, target) = fixture(&root);
        let operation_id = Uuid::new_v4();
        let guard = Hook::new(move |actual| {
            if actual == boundary {
                Err(CommandError::internal("恢复点边界中断"))
            } else {
                Ok(())
            }
        });
        assert!(prepare(&database, &root, &store, &local, &target, operation_id).is_err());
        drop(guard);
        let before = database
            .portable_resource_backup_plan(operation_id)
            .unwrap();
        assert!(before.file_list[0].envelope_sha256.is_some());
        assert!(!before.file_list[0].is_ready);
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
        assert!(recovered.file_list.iter().all(|file| file.is_ready));
        assert_eq!(
            before.file_list[0].keychain_ref,
            recovered.file_list[0].keychain_ref
        );
        assert_eq!(
            before.file_list[0].envelope_sha256,
            recovered.file_list[0].envelope_sha256
        );
        assert_eq!(
            metadata_fingerprint(&database.collect_portable_metadata().unwrap()).unwrap(),
            metadata_fingerprint(&local).unwrap()
        );
    }
}

#[test]
fn portable_resource_backup_partial_stage_is_retained_and_never_regenerated() {
    let root = TestRoot::new();
    let (database, store, local, target) = fixture(&root);
    let operation_id = Uuid::new_v4();
    let guard = Hook::new(|boundary| {
        if boundary == FilePublishBoundary::TemporaryCreated {
            Err(CommandError::internal("空暂存中断"))
        } else {
            Ok(())
        }
    });
    assert!(prepare(&database, &root, &store, &local, &target, operation_id).is_err());
    drop(guard);
    let before = database
        .portable_resource_backup_plan(operation_id)
        .unwrap();
    let file = &before.file_list[0];
    let publish = FilePublishPlan::new(
        &root.paths.encrypted_backup_path(file.backup_id),
        None,
        file.envelope_sha256.as_deref().unwrap(),
        operation_id,
    )
    .unwrap();
    assert_eq!(fs::read(publish.temporary_path()).unwrap(), b"");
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
    assert_eq!(fs::read(publish.temporary_path()).unwrap(), b"");
    assert_eq!(
        fingerprint(&before).unwrap(),
        fingerprint(
            &database
                .portable_resource_backup_plan(operation_id)
                .unwrap()
        )
        .unwrap()
    );
}

#[test]
fn portable_resource_backup_index_failure_keeps_cipher_and_key_for_exact_recovery() {
    let root = TestRoot::new();
    let (database, store, local, target) = fixture(&root);
    let operation_id = Uuid::new_v4();
    database.connection.lock().unwrap().execute_batch("CREATE TRIGGER reject_resource_backup BEFORE INSERT ON backup_records WHEN NEW.backup_type='operation_rollback' BEGIN SELECT RAISE(ABORT,'injected'); END").unwrap();
    assert!(prepare(&database, &root, &store, &local, &target, operation_id).is_err());
    let before = database
        .portable_resource_backup_plan(operation_id)
        .unwrap();
    let first = &before.file_list[0];
    let cipher = fs::read(root.paths.encrypted_backup_path(first.backup_id)).unwrap();
    assert!(!first.is_ready);
    assert!(store.get(&first.keychain_ref).unwrap().is_some());
    assert!(
        database
            .tool_backup_cleanup_candidates()
            .unwrap()
            .is_empty()
    );
    database
        .connection
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER reject_resource_backup")
        .unwrap();
    let recovered = Service::resume(
        &database,
        &root.paths,
        &store,
        operation_id,
        &CancellationToken::new(),
    )
    .unwrap();
    assert_eq!(
        fs::read(root.paths.encrypted_backup_path(first.backup_id)).unwrap(),
        cipher
    );
    assert!(recovered.file_list.iter().all(|file| file.is_ready));
}

struct FailingStore {
    inner: MemoryCredentialStore,
    fail_set: AtomicBool,
    set_count: AtomicUsize,
}
impl CredentialStore for FailingStore {
    fn get(
        &self,
        reference: &crate::domain::credential::CredentialRef,
    ) -> Result<Option<SecretValue>, CommandError> {
        self.inner.get(reference)
    }
    fn set(
        &self,
        reference: &crate::domain::credential::CredentialRef,
        value: &SecretValue,
    ) -> Result<(), CommandError> {
        self.set_count.fetch_add(1, Ordering::SeqCst);
        if self.fail_set.load(Ordering::SeqCst) {
            Err(CommandError::new(
                ErrorCode::KeychainUnavailable,
                "隔离密钥链写入失败",
            ))
        } else {
            self.inner.set(reference, value)
        }
    }
    fn delete(
        &self,
        reference: &crate::domain::credential::CredentialRef,
    ) -> Result<(), CommandError> {
        self.inner.delete(reference)
    }
}
#[test]
fn portable_resource_backup_sealed_missing_key_and_file_cannot_generate_another_key_on_retry() {
    let root = TestRoot::new();
    let (database, store, local, target) = fixture(&root);
    let store = FailingStore {
        inner: store,
        fail_set: AtomicBool::new(true),
        set_count: AtomicUsize::new(0),
    };
    let operation_id = Uuid::new_v4();
    assert!(matches!(
        prepare(&database, &root, &store, &local, &target, operation_id)
            .err()
            .unwrap()
            .code,
        ErrorCode::BackupUnavailable
    ));
    let before = database
        .portable_resource_backup_plan(operation_id)
        .unwrap();
    assert!(before.file_list[0].envelope_sha256.is_some());
    store.fail_set.store(false, Ordering::SeqCst);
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
    assert_eq!(store.set_count.load(Ordering::SeqCst), 1);
    assert_eq!(
        fingerprint(&before).unwrap(),
        fingerprint(
            &database
                .portable_resource_backup_plan(operation_id)
                .unwrap()
        )
        .unwrap()
    );
}

#[test]
fn portable_resource_backup_missing_key_wrong_key_and_changed_cipher_fail_without_repairing() {
    for mode in ["missing", "wrong", "cipher"] {
        let root = TestRoot::new();
        let (database, store, local, target) = fixture(&root);
        let operation_id = Uuid::new_v4();
        let plan = prepare(&database, &root, &store, &local, &target, operation_id).unwrap();
        let file = &plan.file_list[0];
        let path = root.paths.encrypted_backup_path(file.backup_id);
        match mode {
            "missing" => store.delete(&file.keychain_ref).unwrap(),
            "wrong" => store
                .set(&file.keychain_ref, &SecretValue::new(vec![7; 32]))
                .unwrap(),
            _ => {
                let mut cipher = fs::read(&path).unwrap();
                let last = cipher.len() - 1;
                cipher[last] ^= 1;
                fs::write(&path, &cipher).unwrap();
            }
        }
        let cipher = fs::read(&path).unwrap();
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
        assert_eq!(fs::read(&path).unwrap(), cipher);
        assert_eq!(
            fingerprint(&plan).unwrap(),
            fingerprint(
                &database
                    .portable_resource_backup_plan(operation_id)
                    .unwrap()
            )
            .unwrap()
        );
        assert!(
            database
                .tool_backup_cleanup_candidates()
                .unwrap()
                .iter()
                .all(|candidate| candidate.protected)
        );
    }
}

#[test]
fn portable_resource_backup_metadata_and_real_source_changes_are_detected_before_file_creation() {
    for metadata_changed in [false, true] {
        let root = TestRoot::new();
        let (database, store, local, target) = fixture(&root);
        let operation_id = Uuid::new_v4();
        let plan = PortableResourceBackupPlan::build(operation_id, &local, &target).unwrap();
        database.begin_portable_resource_backups(&plan).unwrap();
        if metadata_changed {
            database
                .connection
                .lock()
                .unwrap()
                .execute("UPDATE prompts SET name='外部修改'", [])
                .unwrap();
        } else {
            fs::write(
                root.paths
                    .skills_dir
                    .join(local.skill_list[0].id.to_string())
                    .join("SKILL.md"),
                b"external",
            )
            .unwrap();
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
        assert!(
            fs::read_dir(&root.paths.encrypted_backup_dir)
                .unwrap()
                .next()
                .is_none()
        );
        assert!(
            database
                .portable_resource_backup_plan(operation_id)
                .unwrap()
                .file_list
                .iter()
                .all(|file| file.envelope_sha256.is_none())
        );
    }
}

#[test]
fn portable_resource_backup_cancellation_waits_for_one_atomic_backup_and_retains_its_reference() {
    let root = TestRoot::new();
    let (database, store, local, target) = fixture(&root);
    let operation_id = Uuid::new_v4();
    let cancel = CancellationToken::new();
    let other_cancel = cancel.clone();
    let guard = Hook::new(move |boundary| {
        if boundary == FilePublishBoundary::Published {
            other_cancel.cancel();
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
            &cancel
        )
        .err()
        .unwrap()
        .code,
        ErrorCode::Cancelled
    ));
    drop(guard);
    let plan = database
        .portable_resource_backup_plan(operation_id)
        .unwrap();
    assert_eq!(
        plan.file_list.iter().filter(|file| file.is_ready).count(),
        1
    );
    assert_eq!(database.tool_backup_cleanup_candidates().unwrap().len(), 1);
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
    assert!(database.tool_backup_cleanup_candidates().unwrap()[0].protected);
}

#[test]
fn portable_resource_backup_unchanged_files_and_new_skills_do_not_create_fictitious_restore_points()
{
    let root = TestRoot::new();
    let (database, store, local, _) = fixture(&root);
    let mut incoming = local.clone();
    incoming.skill_list[0].name = "仅改变名称".into();
    let selection_list =
        super::portable_import::selections(&incoming, &local, PortableImportChoice::UseIncoming);
    let target = PortableImportPlan::build(&incoming, &local, &selection_list).unwrap();
    let plan = prepare(&database, &root, &store, &local, &target, Uuid::new_v4()).unwrap();
    assert!(plan.file_list.is_empty());
    assert!(
        database
            .tool_backup_cleanup_candidates()
            .unwrap()
            .is_empty()
    );
    let destination = TestRoot::new();
    let empty_database = Database::open(&destination.paths).unwrap();
    let empty = super::portable_snapshot::capture(&empty_database, &destination).snapshot;
    let selection_list =
        super::portable_import::selections(&local, &empty, PortableImportChoice::UseIncoming);
    let target = PortableImportPlan::build(&local, &empty, &selection_list).unwrap();
    let plan = prepare(
        &empty_database,
        &destination,
        &store,
        &empty,
        &target,
        Uuid::new_v4(),
    )
    .unwrap();
    assert!(plan.source_list.is_empty() && plan.file_list.is_empty());
    assert!(
        fs::read_dir(&destination.paths.skills_dir)
            .unwrap()
            .next()
            .is_none()
    );
}

#[test]
fn portable_resource_backup_changed_request_duplicate_id_and_invalid_paths_are_rejected() {
    let root = TestRoot::new();
    let (database, store, local, target) = fixture(&root);
    let operation_id = Uuid::new_v4();
    let plan = prepare(&database, &root, &store, &local, &target, operation_id).unwrap();
    let mut changed = plan.clone();
    changed.import_plan_sha256 = "a".repeat(64);
    assert!(matches!(
        database
            .begin_portable_resource_backups(&changed)
            .err()
            .unwrap()
            .code,
        ErrorCode::OperationIdConflict
    ));
    let mut invalid = plan.clone();
    invalid.file_list[1].backup_id = invalid.file_list[0].backup_id;
    assert!(invalid.validate().is_err());
    let mut invalid = plan.clone();
    invalid.file_list[0].source.relative_path = "../outside".into();
    assert!(invalid.validate().is_err());
    let mut invalid = plan.clone();
    invalid.file_list[0].keychain_ref.account = plan.file_list[1].keychain_ref.account.clone();
    assert!(invalid.validate().is_err());
    assert!(PortableResourceBackupPlan::build(Uuid::nil(), &local, &target).is_err());
    let candidate = PortableResourceBackupPlan::build(Uuid::new_v4(), &local, &target).unwrap();
    database.connection.lock().unwrap().execute("INSERT INTO operations(operation_id,operation_kind,owner_kind,phase,status,created_at,updated_at) VALUES(?1,'sync','app','running','running',1,1)",[candidate.operation_id.to_string()]).unwrap();
    assert!(matches!(
        database
            .begin_portable_resource_backups(&candidate)
            .err()
            .unwrap()
            .code,
        ErrorCode::OperationIdConflict
    ));
}

#[test]
fn portable_resource_backup_cancellation_after_all_files_ready_cannot_report_preparation_success() {
    let root = TestRoot::new();
    let (database, store, local, target) = fixture(&root);
    let operation_id = Uuid::new_v4();
    let plan = prepare(&database, &root, &store, &local, &target, operation_id).unwrap();
    database.request_operation_cancel(operation_id).unwrap();
    assert!(matches!(
        database
            .finish_portable_resource_backups(operation_id, None)
            .err()
            .unwrap()
            .code,
        ErrorCode::Cancelled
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
    assert_eq!(
        fingerprint(&plan).unwrap(),
        fingerprint(
            &database
                .portable_resource_backup_plan(operation_id)
                .unwrap()
        )
        .unwrap()
    );
    assert!(
        database
            .tool_backup_cleanup_candidates()
            .unwrap()
            .iter()
            .all(|candidate| candidate.protected)
    );
}

#[test]
fn portable_resource_backup_persisted_identity_change_is_rejected_even_when_request_hash_is_unchanged()
 {
    let root = TestRoot::new();
    let (database, _, local, target) = fixture(&root);
    let operation_id = Uuid::new_v4();
    let plan = PortableResourceBackupPlan::build(operation_id, &local, &target).unwrap();
    database.begin_portable_resource_backups(&plan).unwrap();
    let replacement = Uuid::new_v4();
    let account = format!("backup/{replacement}/{}", Uuid::new_v4());
    database.connection.lock().unwrap().execute("UPDATE operations SET cursor_json=json_set(cursor_json,'$.plan.fileList[0].backupId',?2,'$.plan.fileList[0].keychainRef.account',?3) WHERE operation_id=?1",rusqlite::params![operation_id.to_string(),replacement.to_string(),account]).unwrap();
    assert!(matches!(
        database
            .portable_resource_backup_plan(operation_id)
            .err()
            .unwrap()
            .code,
        ErrorCode::Conflict
    ));
    assert!(
        fs::read_dir(&root.paths.encrypted_backup_dir)
            .unwrap()
            .next()
            .is_none()
    );
}

#[test]
fn portable_resource_backup_budget_rejection_does_not_seal_keys_or_write_more_files() {
    let root = TestRoot::new();
    let (database, store, local, target) = fixture(&root);
    let budget_file = root.paths.encrypted_backup_dir.join("budget-fixture");
    fs::File::create(&budget_file)
        .unwrap()
        .set_len(2 * 1024 * 1024 * 1024)
        .unwrap();
    let operation_id = Uuid::new_v4();
    assert!(matches!(
        prepare(&database, &root, &store, &local, &target, operation_id)
            .err()
            .unwrap()
            .code,
        ErrorCode::BackupUnavailable
    ));
    let plan = database
        .portable_resource_backup_plan(operation_id)
        .unwrap();
    assert!(
        plan.file_list
            .iter()
            .all(|file| file.envelope_sha256.is_none()
                && store.get(&file.keychain_ref).unwrap().is_none())
    );
    assert_eq!(
        fs::read_dir(&root.paths.encrypted_backup_dir)
            .unwrap()
            .count(),
        1
    );
}
