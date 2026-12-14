use super::{MemoryCredentialStore, TestRoot};
use crate::{
    application::{backup_service::BackupService, tool_service::ToolService},
    config::{
        contract::{ManagedField, ToolContract},
        reader,
    },
    domain::{
        CapabilityState, CommandError, ConfigRecoveryRequest, ErrorCode, OperationAccepted,
        ToolConfigFieldPatch, ToolConfigPublishRequest, ToolId, ToolMode,
        credential::CredentialRef,
    },
    platform::{
        backup::decrypt_with_keychain,
        credential::{CredentialStore, SecretValue},
        filesystem::{self, FILE_PUBLISH_HOOK, FilePublishBoundary, FilePublishPlan},
    },
    repository::Database,
};
use std::{
    collections::HashMap,
    fs,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};
use uuid::Uuid;

const ORIGINAL: &[u8] =
    br#"{"provider":{"base_url":"https://old.invalid","token":"fixture-secret-only"},"unknown":1}"#;
const EXTERNAL: &[u8] =
    br#"{"provider":{"base_url":"https://old.invalid","token":"fixture-secret-only"},"unknown":2}"#;
const EXTERNAL_NEXT: &[u8] =
    br#"{"provider":{"base_url":"https://old.invalid","token":"fixture-secret-only"},"unknown":3}"#;
const EXTERNAL_LAST: &[u8] =
    br#"{"provider":{"base_url":"https://old.invalid","token":"fixture-secret-only"},"unknown":4}"#;

struct Fixture {
    database: Arc<Database>,
    store: MemoryCredentialStore,
    contract: ToolContract,
    request: ToolConfigPublishRequest,
    target: PathBuf,
    root: TestRoot,
}

impl Fixture {
    fn new() -> Self {
        let root = TestRoot::new();
        let database = Arc::new(Database::open(&root.paths).unwrap());
        let target = root.root.join("native-config.json");
        fs::write(&target, ORIGINAL).unwrap();
        // 合成契约只进入内部隔离管线，生产工具契约与门禁不变。
        let mut contract =
            ToolContract::parse(include_str!("../../../contracts/tools/codex.toml")).unwrap();
        contract.config_format = "json".into();
        contract.verified_versions = vec!["synthetic-config-publication-1".into()];
        contract.verification_date = "2026-10-18".into();
        contract.verification_sources =
            vec!["internal synthetic fixture; not a production compatibility claim".into()];
        contract.capabilities.direct = CapabilityState::Verified;
        contract.managed_fields = vec![
            ManagedField {
                mode: "direct".into(),
                key_path: vec!["provider".into(), "base_url".into()],
                value_type: "url".into(),
                secret_slot: String::new(),
            },
            ManagedField {
                mode: "direct".into(),
                key_path: vec!["provider".into(), "token".into()],
                value_type: "secret".into(),
                secret_slot: "api_key".into(),
            },
        ];
        let request = ToolConfigPublishRequest {
            expected_cli_revision: None,
            operation_id: Uuid::new_v4(),
            tool_id: ToolId::Codex,
            mode: ToolMode::Direct,
            expected_config_hash: filesystem::sha256_bytes(ORIGINAL),
            patch_list: vec![ToolConfigFieldPatch {
                key_path: vec!["provider".into(), "base_url".into()],
                value: Some("https://new.invalid".into()),
            }],
            confirm: true,
        };
        Self {
            database,
            store: MemoryCredentialStore(Mutex::new(HashMap::new())),
            contract,
            request,
            target,
            root,
        }
    }

    fn publish(&self) -> Result<OperationAccepted, CommandError> {
        self.publish_with_store(&self.store)
    }

    fn publish_with_store(
        &self,
        store: &dyn CredentialStore,
    ) -> Result<OperationAccepted, CommandError> {
        let request_hash = filesystem::sha256_bytes(&serde_json::to_vec(&self.request).unwrap());
        ToolService::publish_config_file(
            &self.database,
            &self.root.paths,
            store,
            &self.request,
            &self.contract,
            &self.target,
            &request_hash,
        )
    }

    fn rollback(&self) -> Result<OperationAccepted, CommandError> {
        ToolService::rollback_pending(
            &self.database,
            &self.root.paths,
            &self.store,
            &ConfigRecoveryRequest {
                operation_id: self.request.operation_id,
                confirm: true,
            },
        )
    }

    fn assert_first_restore_point(&self) {
        let (backup_id, reference_json): (String, String) = self.database.connection.lock().unwrap()
            .query_row("SELECT id,keychain_ref_json FROM backup_records WHERE backup_type='tool_first_write'", [],
                |row| Ok((row.get(0)?, row.get(1)?))).unwrap();
        let envelope = fs::read(
            self.root
                .paths
                .encrypted_backup_path(Uuid::parse_str(&backup_id).unwrap()),
        )
        .unwrap();
        let reference: CredentialRef = serde_json::from_str(&reference_json).unwrap();
        let restored = decrypt_with_keychain(&self.store, &reference, &envelope).unwrap();
        assert_eq!(restored.content.bytes(), ORIGINAL);
        assert!(
            !envelope
                .windows(b"fixture-secret-only".len())
                .any(|window| window == b"fixture-secret-only")
        );
    }
}

struct HookReset;
impl Drop for HookReset {
    fn drop(&mut self) {
        FILE_PUBLISH_HOOK.with_borrow_mut(|hook| *hook = None);
    }
}

// 恢复点也使用同一 Platform 发布器；仅在本次原生目标暂存项存在时干预。
fn inject_external_changes(
    fixture: &Fixture,
    replacement_list: Vec<&'static [u8]>,
    fail_after_publish: bool,
) -> (HookReset, Arc<AtomicUsize>) {
    let target = fixture.target.clone();
    let operation_id = fixture.request.operation_id;
    let temporary_path = FilePublishPlan::temporary_path_for(&target, operation_id).unwrap();
    let database = fixture.database.clone();
    let stage_count = Arc::new(AtomicUsize::new(0));
    let observed_count = stage_count.clone();
    FILE_PUBLISH_HOOK.with_borrow_mut(|hook| *hook = Some(Box::new(move |boundary| {
            if boundary == FilePublishBoundary::TemporarySynced && temporary_path.exists() {
                assert!(database.backup_write_lock.try_lock().is_err());
            let attempt_index = observed_count.fetch_add(1, Ordering::SeqCst);
            let (before_hash, after_hash): (String, String) = database.connection.lock().unwrap()
                .query_row("SELECT before_hash,after_hash FROM pending_operation_files WHERE operation_id=?1",
                    [operation_id.to_string()], |row| Ok((row.get(0)?, row.get(1)?))).unwrap();
            assert_eq!(before_hash, filesystem::sha256_file(&target).unwrap());
            assert_eq!(after_hash, filesystem::sha256_file(&temporary_path).unwrap());
            if let Some(replacement) = replacement_list.get(attempt_index) { fs::write(&target, replacement).unwrap(); }
        }
        if boundary == FilePublishBoundary::Published && fail_after_publish {
            let current: serde_json::Value = serde_json::from_slice(&fs::read(&target).unwrap()).unwrap();
            if current["provider"]["base_url"] == "https://new.invalid" {
                let planned: String = database.connection.lock().unwrap().query_row(
                    "SELECT after_hash FROM pending_operation_files WHERE operation_id=?1",
                    [operation_id.to_string()], |row| row.get(0)).unwrap();
                assert_eq!(planned, filesystem::sha256_file(&target).unwrap());
                return Err(CommandError::internal("隔离测试：发布后中断"));
            }
        }
        Ok(())
    })));
    (HookReset, stage_count)
}

#[test]
fn rebase_commits_preserved_unknown_fields_and_keeps_original_encrypted_restore_point() {
    let fixture = Fixture::new();
    let (hook, stage_count) = inject_external_changes(&fixture, vec![EXTERNAL], false);
    assert_eq!(fixture.publish().unwrap().status, "committed");
    drop(hook);
    assert_eq!(stage_count.load(Ordering::SeqCst), 2);
    assert!(fixture.database.backup_write_lock.try_lock().is_ok());
    let current: serde_json::Value =
        serde_json::from_slice(&fs::read(&fixture.target).unwrap()).unwrap();
    assert_eq!(current["unknown"], 2);
    assert_eq!(current["provider"]["base_url"], "https://new.invalid");
    assert_eq!(current["provider"]["token"], "fixture-secret-only");
    fixture.assert_first_restore_point();
    let connection = fixture.database.connection.lock().unwrap();
    let (backup_count, cursor): (i64, String) = connection.query_row(
        "SELECT (SELECT COUNT(*) FROM backup_records WHERE storage_format='encrypted'),cursor_json FROM operations WHERE operation_id=?1",
        [fixture.request.operation_id.to_string()], |row| Ok((row.get(0)?, row.get(1)?))).unwrap();
    assert_eq!(backup_count, 3);
    assert!(!cursor.contains("fixture-secret-only"));
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&cursor).unwrap()["publicationAttempt"],
        2
    );
    drop(connection);
    // 历史成功收据不得重新执行文件写入，即使用户此后已再次编辑。
    fs::write(&fixture.target, EXTERNAL_NEXT).unwrap();
    assert_eq!(
        ToolService::publish_config(
            &fixture.database,
            &fixture.root.paths,
            &fixture.store,
            fixture.request.clone()
        )
        .unwrap()
        .status,
        "committed"
    );
    assert_eq!(fs::read(&fixture.target).unwrap(), EXTERNAL_NEXT);
}

#[test]
fn rebase_publish_interruption_reopens_and_rolls_back_to_accepted_external_baseline() {
    let fixture = Fixture::new();
    let (hook, _) = inject_external_changes(&fixture, vec![EXTERNAL], true);
    assert!(fixture.publish().is_err());
    drop(hook);
    let before_reopen = fs::read(&fixture.target).unwrap();
    assert_ne!(before_reopen, EXTERNAL);
    let Fixture {
        database,
        store,
        contract,
        request,
        target,
        root,
    } = fixture;
    drop(database);
    let fixture = Fixture {
        database: Arc::new(Database::open(&root.paths).unwrap()),
        store,
        contract,
        request,
        target,
        root,
    };
    assert_eq!(fixture.rollback().unwrap().status, "rolled_back");
    assert_eq!(fs::read(&fixture.target).unwrap(), EXTERNAL);
    fixture.assert_first_restore_point();
}

#[test]
fn rebase_checkpoint_sql_failure_does_not_prepare_or_publish_a_second_target_generation() {
    let fixture = Fixture::new();
    fixture.database.connection.lock().unwrap().execute_batch(
        "CREATE TRIGGER fail_rebase BEFORE UPDATE OF cursor_json ON operations WHEN json_extract(NEW.cursor_json,'$.publicationAttempt')=2 BEGIN SELECT RAISE(ABORT,'fixture'); END;"
    ).unwrap();
    let (hook, stage_count) = inject_external_changes(&fixture, vec![EXTERNAL], false);
    assert!(fixture.publish().is_err());
    drop(hook);
    assert_eq!(stage_count.load(Ordering::SeqCst), 1);
    assert_eq!(fs::read(&fixture.target).unwrap(), EXTERNAL);
    let plan = fixture
        .database
        .config_rollback_plan(fixture.request.operation_id)
        .unwrap();
    assert_eq!(
        plan.file_list[0].before_hash.as_deref(),
        Some(filesystem::sha256_bytes(ORIGINAL).as_str())
    );
    assert!(matches!(
        fixture.rollback().unwrap_err().code,
        ErrorCode::ExternalModified
    ));
    assert_eq!(fs::read(&fixture.target).unwrap(), EXTERNAL);
}

#[test]
fn rebase_final_receipt_sql_failure_keeps_exact_published_hash_and_new_rollback_point() {
    let fixture = Fixture::new();
    fixture.database.connection.lock().unwrap().execute_batch(
        "CREATE TRIGGER fail_receipt BEFORE INSERT ON config_operation_results BEGIN SELECT RAISE(ABORT,'fixture'); END;"
    ).unwrap();
    let (hook, stage_count) = inject_external_changes(&fixture, vec![EXTERNAL], false);
    assert!(fixture.publish().is_err());
    drop(hook);
    assert_eq!(stage_count.load(Ordering::SeqCst), 2);
    let plan = fixture
        .database
        .config_rollback_plan(fixture.request.operation_id)
        .unwrap();
    assert_eq!(
        plan.file_list[0].after_hash,
        filesystem::sha256_file(&fixture.target).unwrap()
    );
    assert_eq!(
        plan.file_list[0].before_hash.as_deref(),
        Some(filesystem::sha256_bytes(EXTERNAL).as_str())
    );
    fixture
        .database
        .connection
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER fail_receipt")
        .unwrap();
    fixture.rollback().unwrap();
    assert_eq!(fs::read(&fixture.target).unwrap(), EXTERNAL);
}

#[test]
fn rebase_rejects_changed_secret_even_though_both_ui_snapshots_are_redacted() {
    let fixture = Fixture::new();
    const CHANGED_SECRET: &[u8] = br#"{"provider":{"base_url":"https://old.invalid","token":"different-private-token"},"unknown":2}"#;
    let old_view = reader::read_file(ToolId::Codex, &fixture.contract, &fixture.target).unwrap();
    let (hook, stage_count) = inject_external_changes(&fixture, vec![CHANGED_SECRET], false);
    let error = fixture.publish().unwrap_err();
    drop(hook);
    assert!(matches!(error.code, ErrorCode::Conflict));
    assert!(!error.message.contains("different-private-token"));
    assert_eq!(stage_count.load(Ordering::SeqCst), 1);
    let new_view = reader::read_file(ToolId::Codex, &fixture.contract, &fixture.target).unwrap();
    assert_eq!(
        old_view.managed_value_list[1].value,
        new_view.managed_value_list[1].value
    );
    assert_eq!(fs::read(&fixture.target).unwrap(), CHANGED_SECRET);
}

#[test]
fn rebase_exhausts_three_attempts_without_overwriting_last_external_change() {
    let fixture = Fixture::new();
    let (hook, stage_count) = inject_external_changes(
        &fixture,
        vec![EXTERNAL, EXTERNAL_NEXT, EXTERNAL_LAST],
        false,
    );
    assert!(matches!(
        fixture.publish().unwrap_err().code,
        ErrorCode::ExternalModified
    ));
    drop(hook);
    assert_eq!(stage_count.load(Ordering::SeqCst), 3);
    assert_eq!(fs::read(&fixture.target).unwrap(), EXTERNAL_LAST);
    assert!(matches!(
        fixture.rollback().unwrap_err().code,
        ErrorCode::ExternalModified
    ));
    assert_eq!(fs::read(&fixture.target).unwrap(), EXTERNAL_LAST);
    fixture.assert_first_restore_point();
}

#[test]
fn third_attempt_interruption_uses_the_last_accepted_baseline_for_rollback() {
    let fixture = Fixture::new();
    let (hook, stage_count) =
        inject_external_changes(&fixture, vec![EXTERNAL, EXTERNAL_NEXT], true);
    assert!(fixture.publish().is_err());
    drop(hook);
    assert_eq!(stage_count.load(Ordering::SeqCst), 3);
    let plan = fixture
        .database
        .config_rollback_plan(fixture.request.operation_id)
        .unwrap();
    assert_eq!(
        plan.file_list[0].after_hash,
        filesystem::sha256_file(&fixture.target).unwrap()
    );
    fixture.rollback().unwrap();
    assert_eq!(fs::read(&fixture.target).unwrap(), EXTERNAL_NEXT);
    fixture.assert_first_restore_point();
}

#[test]
fn rebase_cleanup_removes_only_superseded_rollback_and_preserves_both_recovery_baselines() {
    let fixture = Fixture::new();
    let (hook, _) = inject_external_changes(&fixture, vec![EXTERNAL], true);
    assert!(fixture.publish().is_err());
    drop(hook);
    fixture
        .database
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE backup_records SET created_at=1 WHERE storage_format='encrypted'",
            [],
        )
        .unwrap();
    let cleaned = BackupService::cleanup_tool_restore_points(
        &fixture.database,
        &fixture.root.paths,
        &fixture.store,
        &crate::domain::backup::BackupCleanupRequest {
            operation_id: Uuid::new_v4(),
            confirm: true,
        },
    )
    .unwrap();
    assert_eq!(cleaned.removed_count, 1);
    assert_eq!(cleaned.protected_count, 2);
    fixture.assert_first_restore_point();
    fixture.rollback().unwrap();
    assert_eq!(fs::read(&fixture.target).unwrap(), EXTERNAL);
}

struct FailRebaseKeychain<'a> {
    store: &'a MemoryCredentialStore,
    write_count: AtomicUsize,
}
impl CredentialStore for FailRebaseKeychain<'_> {
    fn get(&self, reference: &CredentialRef) -> Result<Option<SecretValue>, CommandError> {
        self.store.get(reference)
    }
    fn set(&self, reference: &CredentialRef, value: &SecretValue) -> Result<(), CommandError> {
        if self.write_count.fetch_add(1, Ordering::SeqCst) >= 2 {
            return Err(CommandError::new(
                ErrorCode::KeychainUnavailable,
                "隔离测试：密钥链不可用",
            ));
        }
        self.store.set(reference, value)
    }
    fn delete(&self, reference: &CredentialRef) -> Result<(), CommandError> {
        self.store.delete(reference)
    }
}

#[test]
fn rebase_keychain_failure_leaves_external_content_and_can_finish_without_file_rollback() {
    let fixture = Fixture::new();
    let store = FailRebaseKeychain {
        store: &fixture.store,
        write_count: AtomicUsize::new(0),
    };
    let (hook, stage_count) = inject_external_changes(&fixture, vec![EXTERNAL], false);
    assert!(matches!(
        fixture.publish_with_store(&store).unwrap_err().code,
        ErrorCode::BackupUnavailable
    ));
    drop(hook);
    assert_eq!(stage_count.load(Ordering::SeqCst), 1);
    assert_eq!(fs::read(&fixture.target).unwrap(), EXTERNAL);
    assert_eq!(fixture.rollback().unwrap().status, "rolled_back");
    assert_eq!(fs::read(&fixture.target).unwrap(), EXTERNAL);
    fixture.assert_first_restore_point();
}

#[test]
fn pending_target_reservation_blocks_another_tool_and_the_original_pending_replay() {
    let mut fixture = Fixture::new();
    let (hook, _) = inject_external_changes(&fixture, vec![], true);
    assert!(fixture.publish().is_err());
    drop(hook);
    assert!(matches!(
        fixture.publish().unwrap_err().code,
        ErrorCode::RecoveryRequired
    ));
    fixture.request.operation_id = Uuid::new_v4();
    fixture.request.tool_id = ToolId::ClaudeCode;
    fixture.contract.tool_id = ToolId::ClaudeCode;
    fixture.request.expected_config_hash = filesystem::sha256_file(&fixture.target).unwrap();
    #[cfg(windows)]
    {
        fixture.target = PathBuf::from(fixture.target.to_str().unwrap().to_uppercase());
    }
    assert!(matches!(
        fixture.publish().unwrap_err().code,
        ErrorCode::RecoveryRequired
    ));
    let pending_count: i64 = fixture
        .database
        .connection
        .lock()
        .unwrap()
        .query_row("SELECT COUNT(*) FROM pending_operations", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(pending_count, 1);
}

#[test]
fn rebase_rejects_unverified_contract_before_backup_or_file_mutation() {
    let mut fixture = Fixture::new();
    fixture.contract.capabilities.direct = CapabilityState::Unverified;
    assert!(matches!(
        fixture.publish().unwrap_err().code,
        ErrorCode::UnsupportedVersion
    ));
    assert_eq!(fs::read(&fixture.target).unwrap(), ORIGINAL);
    assert!(
        fixture
            .database
            .config_pending_target_paths()
            .unwrap()
            .is_empty()
    );
    assert!(fixture.store.0.lock().unwrap().is_empty());
}

#[test]
fn direct_publication_cannot_edit_fields_of_an_unverified_routing_mode() {
    let mut fixture = Fixture::new();
    fixture.contract.managed_fields.push(ManagedField {
        mode: "routing".into(),
        key_path: vec!["route".into()],
        value_type: "string".into(),
        secret_slot: String::new(),
    });
    fixture.request.patch_list.push(ToolConfigFieldPatch {
        key_path: vec!["route".into()],
        value: Some("forbidden".into()),
    });
    assert!(matches!(
        fixture.publish().unwrap_err().code,
        ErrorCode::InvalidInput
    ));
    assert_eq!(fs::read(&fixture.target).unwrap(), ORIGINAL);
    assert!(
        fixture
            .database
            .config_pending_target_paths()
            .unwrap()
            .is_empty()
    );
    assert!(fixture.store.0.lock().unwrap().is_empty());
}
