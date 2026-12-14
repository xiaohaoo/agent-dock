use super::{MemoryCredentialStore, TestRoot, create_request};
use crate::{
    application::{
        provider_service::ProviderService, provider_switch_service::ProviderSwitchService,
        tool_service::ToolService,
    },
    config::{
        contract::{DirectLiteralField, DirectProviderProfile, ManagedField, ToolContract},
        provider_projection::ProviderProjection,
    },
    domain::{
        AuthType, CapabilityState, CommandError, ConfigRecoveryRequest, ErrorCode,
        OperationAccepted, Protocol, ProviderDeleteRequest, ToolId,
        credential::CredentialRef,
        provider_switch::{
            DirectProviderPreview, DirectProviderSelection, DirectProviderSwitchRequest,
        },
    },
    platform::{
        backup::decrypt_with_keychain,
        credential::{CredentialStore, SecretValue},
        filesystem::{self, FILE_PUBLISH_HOOK, FilePublishBoundary, FilePublishPlan},
    },
    repository::Database,
};
use rusqlite::params;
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

const API_KEY: &[u8] = b"fixture-provider-key-never-persist-plaintext";
const ORIGINAL: &[u8] = br#"{"env":{"URL":"https://old.invalid","MODEL":"old-model","KEY":"old-native-key","OLD_KEY":"old-secondary-key"},"hooks":{"keep":true},"permissions":["read"],"mcpServers":{"user":{"command":"keep"}},"unknown":1}"#;
const EXTERNAL: &[u8] = br#"{"env":{"URL":"https://old.invalid","MODEL":"old-model","KEY":"old-native-key","OLD_KEY":"old-secondary-key"},"hooks":{"keep":true},"permissions":["read"],"mcpServers":{"user":{"command":"keep"}},"unknown":2}"#;

fn contract(format: &str) -> ToolContract {
    let mut contract =
        ToolContract::parse(include_str!("../../contracts/tools/codex.toml")).unwrap();
    contract.config_format = format.into();
    contract.verified_versions = vec!["synthetic-1".into()];
    contract.verification_date = "2026-10-18".into();
    contract.verification_sources =
        vec!["isolated synthetic fixture; not native compatibility evidence".into()];
    contract.requires_restart = "yes".into();
    contract.capabilities.direct = CapabilityState::Verified;
    contract.managed_fields = [
        (vec!["env", "URL"], "url"),
        (vec!["env", "MODEL"], "model"),
        (vec!["env", "KEY"], "secret"),
        (vec!["env", "OLD_KEY"], "secret"),
        (vec!["provider"], "string"),
    ]
    .into_iter()
    .map(|(path, kind)| ManagedField {
        mode: "direct".into(),
        key_path: path.into_iter().map(str::to_owned).collect(),
        value_type: kind.into(),
        secret_slot: if kind == "secret" {
            "api_key".into()
        } else {
            String::new()
        },
    })
    .collect();
    contract.direct_provider_profiles = vec![DirectProviderProfile {
        protocol: Protocol::AnthropicMessages,
        auth_type: AuthType::ApiKey,
        empty_secret_path_list: Vec::new(),
        blocked_field_path_list: Vec::new(),
        base_url_path: vec!["env".into(), "URL".into()],
        model_path: vec!["env".into(), "MODEL".into()],
        credential_path: vec!["env".into(), "KEY".into()],
        clear_secret_path_list: vec![vec!["env".into(), "OLD_KEY".into()]],
        literal_field_list: vec![DirectLiteralField {
            key_path: vec!["provider".into()],
            value: "declared-provider".into(),
        }],
    }];
    contract
}

struct Fixture {
    database: Arc<Database>,
    store: Arc<MemoryCredentialStore>,
    contract: ToolContract,
    request: DirectProviderSwitchRequest,
    reference: CredentialRef,
    target: PathBuf,
    root: TestRoot,
}

impl Fixture {
    fn new() -> Self {
        let root = TestRoot::new();
        let database = Arc::new(Database::open(&root.paths).unwrap());
        let store = Arc::new(MemoryCredentialStore(Mutex::new(HashMap::new())));
        let mut request = create_request("直连投影隔离测试");
        request.patch.auth_type = AuthType::ApiKey;
        request.patch.protocol = Protocol::AnthropicMessages;
        request.patch.models = vec!["model-primary".into(), "model-secondary".into()];
        let provider = ProviderService::save(&database, &request).unwrap();
        let reference = CredentialRef {
            service: "agent-dock".into(),
            account: format!(
                "provider/{}/api_key/{}",
                provider.provider_id,
                Uuid::new_v4()
            ),
        };
        store
            .set(&reference, &SecretValue::new(API_KEY.to_vec()))
            .unwrap();
        database.connection.lock().unwrap().execute(
            "INSERT INTO provider_credentials(provider_id,credential_kind,slot,keychain_service,keychain_account,updated_at) VALUES(?1,'api_key','',?2,?3,0)",
            params![provider.provider_id.to_string(), reference.service, reference.account]).unwrap();
        let target = root.root.join("native-direct.json");
        fs::write(&target, ORIGINAL).unwrap();
        let request = DirectProviderSwitchRequest {
            operation_id: Uuid::new_v4(),
            confirm: true,
            selection: DirectProviderSelection {
                expected_cli_revision: None,
                tool_id: ToolId::Codex,
                provider_id: provider.provider_id,
                model_id: "model-primary".into(),
                expected_provider_revision: provider.revision,
                expected_binding_revision: None,
                expected_config_hash: filesystem::sha256_bytes(ORIGINAL),
                companion_hash_list: Vec::new(),
            },
        };
        Self {
            database,
            store,
            contract: contract("json"),
            request,
            reference,
            target,
            root,
        }
    }

    fn execute(&self) -> Result<OperationAccepted, CommandError> {
        ProviderSwitchService::execute_with_contract(
            &self.database,
            &self.root.paths,
            self.store.as_ref(),
            self.request.clone(),
            &self.contract,
            &self.target,
            "synthetic-1",
        )
    }
    fn preview(&self) -> Result<DirectProviderPreview, CommandError> {
        ProviderSwitchService::preview_with_contract(
            &self.database,
            self.store.as_ref(),
            self.request.selection.clone(),
            &self.contract,
            &self.target,
            "synthetic-1",
        )
    }
    fn rollback(&self) -> Result<OperationAccepted, CommandError> {
        ToolService::rollback_pending(
            &self.database,
            &self.root.paths,
            self.store.as_ref(),
            &ConfigRecoveryRequest {
                operation_id: self.request.operation_id,
                confirm: true,
            },
        )
    }
    fn assert_no_plaintext_in_owned_storage(&self) {
        let needle = API_KEY;
        let mut path_list = vec![self.root.paths.database_path.clone()];
        let mut wal_name = self.root.paths.database_path.as_os_str().to_owned();
        wal_name.push("-wal");
        path_list.push(PathBuf::from(wal_name));
        path_list.extend(
            fs::read_dir(&self.root.paths.encrypted_backup_dir)
                .unwrap()
                .map(|entry| entry.unwrap().path()),
        );
        for path in path_list.into_iter().filter(|path| path.is_file()) {
            assert!(
                !fs::read(path)
                    .unwrap()
                    .windows(needle.len())
                    .any(|window| window == needle)
            );
        }
    }
    fn assert_original_restore(&self) {
        let source = self
            .database
            .direct_provider_source(&DirectProviderSelection {
                expected_cli_revision: None,
                expected_binding_revision: Some(
                    self.database
                        .tool_binding(&self.request.selection.tool_id)
                        .unwrap()
                        .revision,
                ),
                ..self.request.selection.clone()
            })
            .unwrap();
        let plan = source.first_restore_point.unwrap();
        let bytes = fs::read(self.root.paths.encrypted_backup_path(plan.backup_id)).unwrap();
        assert_eq!(
            decrypt_with_keychain(self.store.as_ref(), &plan.keychain_ref, &bytes)
                .unwrap()
                .content
                .bytes(),
            ORIGINAL
        );
    }
}

struct HookReset;
impl Drop for HookReset {
    fn drop(&mut self) {
        FILE_PUBLISH_HOOK.with_borrow_mut(|hook| *hook = None);
    }
}

fn inject_rebase(fixture: &Fixture, fail_after_publish: bool) -> (HookReset, Arc<AtomicUsize>) {
    let target = fixture.target.clone();
    let temporary =
        FilePublishPlan::temporary_path_for(&target, fixture.request.operation_id).unwrap();
    let database = fixture.database.clone();
    let count = Arc::new(AtomicUsize::new(0));
    let observed = count.clone();
    FILE_PUBLISH_HOOK.with_borrow_mut(|hook| {
        *hook = Some(Box::new(move |boundary| {
            if boundary == FilePublishBoundary::TemporarySynced && temporary.exists() {
                assert!(database.credential_write_lock.try_lock().is_err());
                assert!(database.backup_write_lock.try_lock().is_err());
                if observed.fetch_add(1, Ordering::SeqCst) == 0 {
                    fs::write(&target, EXTERNAL).unwrap();
                }
            }
            if boundary == FilePublishBoundary::Published && fail_after_publish {
                let document: serde_json::Value =
                    serde_json::from_slice(&fs::read(&target).unwrap()).unwrap();
                if document["env"]["MODEL"] == "model-primary" {
                    return Err(CommandError::internal("隔离测试：发布后中断"));
                }
            }
            Ok(())
        }))
    });
    (HookReset, count)
}

#[test]
fn direct_preview_redacts_changed_credentials_and_never_writes_files_or_backups() {
    let fixture = Fixture::new();
    let preview = fixture.preview().unwrap();
    let credential = preview
        .diff_list
        .iter()
        .find(|field| field.key_path == ["env", "KEY"])
        .unwrap();
    assert!(credential.changed && credential.redacted);
    assert_eq!(credential.before.as_deref(), Some("<secret>"));
    assert_eq!(credential.after.as_deref(), Some("<secret>"));
    let encoded = serde_json::to_string(&preview).unwrap();
    assert!(!encoded.contains(std::str::from_utf8(API_KEY).unwrap()));
    assert!(!encoded.contains("old-native-key"));
    assert!(!encoded.contains("old-secondary-key"));
    assert_eq!(fs::read(&fixture.target).unwrap(), ORIGINAL);
    assert!(
        fixture
            .database
            .config_pending_target_paths()
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        fs::read_dir(&fixture.root.paths.encrypted_backup_dir)
            .unwrap()
            .count(),
        0
    );
}

#[test]
fn direct_switch_projects_key_and_commits_binding_model_snapshot_and_receipt_together() {
    let fixture = Fixture::new();
    assert_eq!(fixture.execute().unwrap().status, "committed");
    let document: serde_json::Value =
        serde_json::from_slice(&fs::read(&fixture.target).unwrap()).unwrap();
    assert_eq!(
        document["env"]["KEY"],
        std::str::from_utf8(API_KEY).unwrap()
    );
    assert_eq!(document["env"]["MODEL"], "model-primary");
    assert!(document["env"].get("OLD_KEY").is_none());
    assert_eq!(document["hooks"]["keep"], true);
    assert_eq!(document["permissions"][0], "read");
    assert_eq!(document["mcpServers"]["user"]["command"], "keep");
    let binding = fixture.database.tool_binding(&ToolId::Codex).unwrap();
    assert_eq!(
        binding.current_provider_id,
        Some(fixture.request.selection.provider_id)
    );
    assert_eq!(binding.direct_provider_id, binding.current_provider_id);
    assert_eq!(binding.revision, 1);
    assert!(!binding.native_projection_pending);
    assert_eq!(
        binding.config_hash.as_deref(),
        Some(filesystem::sha256_file(&fixture.target).unwrap().as_str())
    );
    assert!(
        fixture
            .database
            .config_pending_target_paths()
            .unwrap()
            .is_empty()
    );
    fixture.assert_original_restore();
    fixture.assert_no_plaintext_in_owned_storage();
    assert!(fixture.database.credential_write_lock.try_lock().is_ok());
    assert!(fixture.database.backup_write_lock.try_lock().is_ok());
}

#[test]
fn direct_switch_rebase_keeps_unknown_changes_and_projects_the_same_credential() {
    let fixture = Fixture::new();
    let (hook, count) = inject_rebase(&fixture, false);
    fixture.execute().unwrap();
    drop(hook);
    assert_eq!(count.load(Ordering::SeqCst), 2);
    let document: serde_json::Value =
        serde_json::from_slice(&fs::read(&fixture.target).unwrap()).unwrap();
    assert_eq!(document["unknown"], 2);
    assert_eq!(
        document["env"]["KEY"],
        std::str::from_utf8(API_KEY).unwrap()
    );
    fixture.assert_original_restore();
    fixture.assert_no_plaintext_in_owned_storage();
}

#[test]
fn direct_switch_rebase_interruption_rolls_back_files_without_committing_binding() {
    let fixture = Fixture::new();
    let (hook, _) = inject_rebase(&fixture, true);
    assert!(fixture.execute().is_err());
    drop(hook);
    assert!(fixture.database.tool_binding(&ToolId::Codex).is_err());
    fixture.rollback().unwrap();
    assert_eq!(fs::read(&fixture.target).unwrap(), EXTERNAL);
    assert!(fixture.database.tool_binding(&ToolId::Codex).is_err());
    fixture.assert_no_plaintext_in_owned_storage();
}

#[test]
fn direct_switch_receipt_failure_rolls_back_all_metadata_and_blocks_provider_deletion_until_rollback()
 {
    let fixture = Fixture::new();
    fixture.database.connection.lock().unwrap().execute_batch(
        "CREATE TRIGGER fail_direct_receipt BEFORE INSERT ON config_operation_results BEGIN SELECT RAISE(ABORT,'fixture'); END").unwrap();
    let error = fixture.execute().unwrap_err();
    assert_eq!(error.operation_id, Some(fixture.request.operation_id));
    let connection = fixture.database.connection.lock().unwrap();
    for table in [
        "tool_bindings",
        "tool_provider_bindings",
        "tool_snapshots",
        "config_operation_results",
    ] {
        let count: i64 = connection
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(count, 0);
    }
    drop(connection);
    assert!(matches!(
        ProviderService::delete(
            &fixture.database,
            fixture.store.as_ref(),
            &ProviderDeleteRequest {
                operation_id: Uuid::new_v4(),
                provider_id: fixture.request.selection.provider_id,
                expected_revision: fixture.request.selection.expected_provider_revision,
                confirm: true
            }
        )
        .unwrap_err()
        .code,
        ErrorCode::Conflict
    ));
    assert!(fixture.store.get(&fixture.reference).unwrap().is_some());
    fixture
        .database
        .connection
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER fail_direct_receipt")
        .unwrap();
    fixture.rollback().unwrap();
    assert_eq!(fs::read(&fixture.target).unwrap(), ORIGINAL);
    fixture.assert_no_plaintext_in_owned_storage();
}

#[test]
fn direct_switch_unchanged_bytes_commit_selection_without_file_publish_or_restore_point() {
    let mut fixture = Fixture::new();
    let provider = fixture
        .database
        .get_provider(fixture.request.selection.provider_id)
        .unwrap();
    let key = fixture.store.get(&fixture.reference).unwrap().unwrap();
    let projected = ProviderProjection::new(&fixture.contract, &provider, "model-primary", &key)
        .unwrap()
        .merge(ORIGINAL)
        .unwrap();
    fs::write(&fixture.target, projected.bytes()).unwrap();
    fixture.request.selection.expected_config_hash = filesystem::sha256_bytes(projected.bytes());
    FILE_PUBLISH_HOOK
        .with_borrow_mut(|hook| *hook = Some(Box::new(|_| panic!("无变化目标不得发布文件"))));
    let hook = HookReset;
    fixture.execute().unwrap();
    drop(hook);
    assert_eq!(fs::read(&fixture.target).unwrap(), projected.bytes());
    assert_eq!(
        fs::read_dir(&fixture.root.paths.encrypted_backup_dir)
            .unwrap()
            .count(),
        0
    );
    let written: Option<i64> = fixture
        .database
        .connection
        .lock()
        .unwrap()
        .query_row("SELECT last_written_at FROM tool_snapshots", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert!(written.is_none());
    assert_eq!(
        fixture
            .database
            .tool_binding(&ToolId::Codex)
            .unwrap()
            .restart_required,
        Some(false)
    );
}

#[test]
fn direct_switch_historical_replay_does_not_read_keychain_or_rewrite_later_user_edits() {
    let fixture = Fixture::new();
    fixture.execute().unwrap();
    fs::write(&fixture.target, b"later user edit").unwrap();
    fixture.store.0.lock().unwrap().clear();
    assert_eq!(
        ProviderSwitchService::execute(
            &fixture.database,
            &fixture.root.paths,
            fixture.store.as_ref(),
            fixture.request.clone()
        )
        .unwrap()
        .status,
        "committed"
    );
    assert_eq!(fs::read(&fixture.target).unwrap(), b"later user edit");
    assert!(matches!(
        fixture.rollback().unwrap_err().code,
        ErrorCode::Conflict
    ));
    assert_eq!(fs::read(&fixture.target).unwrap(), b"later user edit");
    let mut reused = fixture.request.clone();
    reused.selection.model_id = "model-secondary".into();
    assert!(matches!(
        ProviderSwitchService::execute(
            &fixture.database,
            &fixture.root.paths,
            fixture.store.as_ref(),
            reused
        )
        .unwrap_err()
        .code,
        ErrorCode::OperationIdConflict
    ));
}

#[test]
fn direct_switch_distinguishes_absent_binding_from_existing_revision_zero() {
    let mut fixture = Fixture::new();
    fixture.database.connection.lock().unwrap().execute(
        "INSERT INTO tool_bindings(tool_id,mode,revision,updated_at) VALUES('codex','direct',0,0)", []).unwrap();
    assert!(matches!(
        fixture.execute().unwrap_err().code,
        ErrorCode::Conflict
    ));
    fixture.request.selection.expected_binding_revision = Some(0);
    fixture.execute().unwrap();
    assert_eq!(
        fixture
            .database
            .tool_binding(&ToolId::Codex)
            .unwrap()
            .revision,
        1
    );
}

#[test]
fn direct_switch_model_change_reuses_original_restore_point_and_preserves_other_model_mappings() {
    let mut fixture = Fixture::new();
    fixture.execute().unwrap();
    fixture.database.connection.lock().unwrap().execute(
        "UPDATE tool_provider_bindings SET model_mapping_json=json_set(model_mapping_json,'$.other','model-primary'),revision=revision+1", []).unwrap();
    fixture.request.operation_id = Uuid::new_v4();
    fixture.request.selection.expected_binding_revision = Some(1);
    fixture.request.selection.expected_config_hash =
        filesystem::sha256_file(&fixture.target).unwrap();
    fixture.request.selection.model_id = "model-secondary".into();
    fixture.execute().unwrap();
    let connection = fixture.database.connection.lock().unwrap();
    let (count, mapping):(i64, String) = connection.query_row(
        "SELECT (SELECT COUNT(*) FROM backup_records WHERE backup_type='tool_first_write'),model_mapping_json FROM tool_provider_bindings",
        [], |row| Ok((row.get(0)?, row.get(1)?))).unwrap();
    assert_eq!(count, 1);
    let mapping: serde_json::Value = serde_json::from_str(&mapping).unwrap();
    assert_eq!(mapping["default"], "model-secondary");
    assert_eq!(mapping["other"], "model-primary");
    drop(connection);
    fixture.assert_original_restore();
}

#[test]
fn direct_switch_rejects_unverified_versions_missing_keys_wrong_models_and_unsupported_protocols() {
    for scenario in [
        "version",
        "key",
        "model",
        "protocol",
        "disabled",
        "oauth",
        "secret_path",
    ] {
        let mut fixture = Fixture::new();
        match scenario {
            "version" => fixture.contract.verified_versions.clear(),
            "key" => {
                fixture.store.delete(&fixture.reference).unwrap();
            }
            "model" => fixture.request.selection.model_id = "unknown-model".into(),
            "protocol" => {
                fixture.contract.direct_provider_profiles[0].protocol = Protocol::OpenaiResponses
            }
            "disabled" => {
                fixture
                    .database
                    .connection
                    .lock()
                    .unwrap()
                    .execute("UPDATE providers SET enabled=0", [])
                    .unwrap();
            }
            "oauth" => {
                fixture
                    .database
                    .connection
                    .lock()
                    .unwrap()
                    .execute("UPDATE providers SET auth_type='oauth'", [])
                    .unwrap();
            }
            "secret_path" => {
                fixture.contract.direct_provider_profiles[0].credential_path =
                    vec!["unmanaged".into()]
            }
            _ => unreachable!(),
        }
        assert!(fixture.execute().is_err(), "{scenario}");
        assert_eq!(fs::read(&fixture.target).unwrap(), ORIGINAL);
        assert!(
            fixture
                .database
                .config_pending_target_paths()
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            fs::read_dir(&fixture.root.paths.encrypted_backup_dir)
                .unwrap()
                .count(),
            0
        );
    }
}

#[test]
fn direct_switch_external_source_revision_change_after_publish_keeps_old_binding_and_can_rollback()
{
    let fixture = Fixture::new();
    let target = fixture.target.clone();
    let database = fixture.database.clone();
    FILE_PUBLISH_HOOK.with_borrow_mut(|hook| {
        *hook = Some(Box::new(move |boundary| {
            if boundary == FilePublishBoundary::Published {
                let document: serde_json::Value =
                    serde_json::from_slice(&fs::read(&target).unwrap()).unwrap();
                if document["env"]["MODEL"] == "model-primary" {
                    database
                        .connection
                        .lock()
                        .unwrap()
                        .execute(
                            "UPDATE providers SET name='concurrent-edit',revision=revision+1",
                            [],
                        )
                        .unwrap();
                }
            }
            Ok(())
        }))
    });
    let hook = HookReset;
    assert!(matches!(
        fixture.execute().unwrap_err().code,
        ErrorCode::Conflict
    ));
    drop(hook);
    assert!(fixture.database.tool_binding(&ToolId::Codex).is_err());
    fixture.rollback().unwrap();
    assert_eq!(fs::read(&fixture.target).unwrap(), ORIGINAL);
    assert_eq!(
        fixture
            .database
            .get_provider(fixture.request.selection.provider_id)
            .unwrap()
            .name,
        "concurrent-edit"
    );
}

#[test]
fn direct_switch_keychain_content_change_after_publish_does_not_commit_old_projection() {
    let fixture = Fixture::new();
    let target = fixture.target.clone();
    let store = fixture.store.clone();
    let reference = fixture.reference.clone();
    FILE_PUBLISH_HOOK.with_borrow_mut(|hook| {
        *hook = Some(Box::new(move |boundary| {
            if boundary == FilePublishBoundary::Published {
                let document: serde_json::Value =
                    serde_json::from_slice(&fs::read(&target).unwrap()).unwrap();
                if document["env"]["MODEL"] == "model-primary" {
                    store
                        .set(
                            &reference,
                            &SecretValue::new(b"changed-provider-key".to_vec()),
                        )
                        .unwrap();
                }
            }
            Ok(())
        }))
    });
    let hook = HookReset;
    assert!(matches!(
        fixture.execute().unwrap_err().code,
        ErrorCode::CredentialConflict
    ));
    drop(hook);
    fixture.rollback().unwrap();
    assert_eq!(fs::read(&fixture.target).unwrap(), ORIGINAL);
}

#[test]
fn direct_switch_foreign_credential_reference_and_unapplied_tool_overrides_fail_before_writing() {
    for scenario in ["foreign", "override", "routing"] {
        let mut fixture = Fixture::new();
        match scenario {
            "foreign" => {
                fixture
                    .database
                    .connection
                    .lock()
                    .unwrap()
                    .execute(
                        "UPDATE provider_credentials SET keychain_account=?1",
                        [format!(
                            "provider/{}/api_key/{}",
                            Uuid::new_v4(),
                            Uuid::new_v4()
                        )],
                    )
                    .unwrap();
            }
            "override" => {
                fixture.database.connection.lock().unwrap().execute(
                "INSERT INTO tool_provider_bindings(tool_id,provider_id,config_patch_json,updated_at) VALUES('codex',?1,'{\"base_url\":\"https://override.invalid\"}',0)",
                [fixture.request.selection.provider_id.to_string()]).unwrap();
            }
            "routing" => {
                fixture.database.connection.lock().unwrap().execute("INSERT INTO tool_bindings(tool_id,mode,revision,updated_at) VALUES('codex','routing',1,0)", []).unwrap();
                fixture.request.selection.expected_binding_revision = Some(1);
            }
            _ => unreachable!(),
        }
        assert!(fixture.execute().is_err());
        assert_eq!(fs::read(&fixture.target).unwrap(), ORIGINAL);
        assert!(
            fixture
                .database
                .config_pending_target_paths()
                .unwrap()
                .is_empty()
        );
    }
}

#[test]
fn direct_projection_json_toml_yaml_preserve_unknown_semantics_and_clear_declared_secret_slot() {
    let fixture = Fixture::new();
    let provider = fixture
        .database
        .get_provider(fixture.request.selection.provider_id)
        .unwrap();
    let key = fixture.store.get(&fixture.reference).unwrap().unwrap();
    for (format, original) in [
        ("json", ORIGINAL),
        (
            "toml",
            b"# keep comment\nunknown = 1\n[env]\nURL = 'old'\nKEY = 'old'\nOLD_KEY = 'old'\n"
                .as_slice(),
        ),
        (
            "yaml",
            b"unknown: 1\nenv:\n  URL: old\n  KEY: old\n  OLD_KEY: old\n".as_slice(),
        ),
    ] {
        let contract = contract(format);
        let projection =
            ProviderProjection::new(&contract, &provider, "model-primary", &key).unwrap();
        let projected = projection.merge(original).unwrap();
        let field_list =
            crate::config::reader::read_fields(format, projected.bytes(), &contract.managed_fields)
                .unwrap();
        assert!(field_list[2].redacted && field_list[2].present);
        assert!(!field_list[3].present);
        let diff_list = projection.preview(original).unwrap();
        assert!(
            diff_list
                .iter()
                .find(|diff| diff.key_path == ["env", "KEY"])
                .unwrap()
                .changed
        );
        if format == "toml" {
            assert!(
                std::str::from_utf8(projected.bytes())
                    .unwrap()
                    .contains("# keep comment")
            );
        }
        assert!(
            std::str::from_utf8(projected.bytes())
                .unwrap()
                .contains("unknown")
        );
    }
}

#[test]
fn direct_selection_rejects_secret_or_path_fields_and_unverified_production_contracts_remain_closed()
 {
    let fixture = Fixture::new();
    for key in ["apiKey", "filePath", "patchList"] {
        let mut encoded = serde_json::to_value(&fixture.request.selection).unwrap();
        encoded[key] = serde_json::json!("forbidden");
        assert!(serde_json::from_value::<DirectProviderSelection>(encoded).is_err());
    }
    let mut unverified_request = fixture.request.clone();
    unverified_request.selection.tool_id = ToolId::ClaudeDesktop;
    assert!(matches!(
        ProviderSwitchService::execute(
            &fixture.database,
            &fixture.root.paths,
            fixture.store.as_ref(),
            unverified_request
        )
        .unwrap_err()
        .code,
        ErrorCode::UnsupportedVersion
    ));
    assert!(
        fixture
            .database
            .config_pending_target_paths()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn direct_switch_pending_replay_and_reopened_database_preserve_rebased_rollback() {
    let mut fixture = Fixture::new();
    let (hook, _) = inject_rebase(&fixture, true);
    assert!(fixture.execute().is_err());
    drop(hook);
    let published = fs::read(&fixture.target).unwrap();
    let backup_count = fs::read_dir(&fixture.root.paths.encrypted_backup_dir)
        .unwrap()
        .count();
    assert!(matches!(
        fixture.execute().unwrap_err().code,
        ErrorCode::RecoveryRequired
    ));
    assert_eq!(fs::read(&fixture.target).unwrap(), published);
    assert_eq!(
        fs::read_dir(&fixture.root.paths.encrypted_backup_dir)
            .unwrap()
            .count(),
        backup_count
    );
    // 关闭真实 SQLite 连接后，恢复只依赖持久记录和原密钥，不重交投影计划。
    let Fixture {
        database,
        store,
        contract,
        request,
        reference,
        target,
        root,
    } = fixture;
    drop(database);
    fixture = Fixture {
        database: Arc::new(Database::open(&root.paths).unwrap()),
        store,
        contract,
        request,
        reference,
        target,
        root,
    };
    fixture.rollback().unwrap();
    assert_eq!(fs::read(&fixture.target).unwrap(), EXTERNAL);
    assert!(fixture.database.tool_binding(&ToolId::Codex).is_err());
    fs::write(&fixture.target, b"later user edit after rollback").unwrap();
    fixture.store.0.lock().unwrap().clear();
    assert_eq!(fixture.rollback().unwrap().status, "rolled_back");
    assert_eq!(
        fs::read(&fixture.target).unwrap(),
        b"later user edit after rollback"
    );
    fixture.assert_no_plaintext_in_owned_storage();
}

#[test]
fn direct_switch_shared_provider_keeps_tool_bindings_snapshots_and_restore_points_separate() {
    let mut fixture = Fixture::new();
    fixture.execute().unwrap();
    let codex_target = fixture.target.clone();
    let codex_content = fs::read(&codex_target).unwrap();
    fixture.contract.tool_id = ToolId::ClaudeCode;
    fixture.target = fixture.root.root.join("second-native-direct.json");
    fs::write(&fixture.target, ORIGINAL).unwrap();
    fixture.request.operation_id = Uuid::new_v4();
    fixture.request.selection.tool_id = ToolId::ClaudeCode;
    fixture.request.selection.model_id = "model-secondary".into();
    fixture.execute().unwrap();
    assert_eq!(fs::read(&codex_target).unwrap(), codex_content);
    let connection = fixture.database.connection.lock().unwrap();
    let mut statement = connection.prepare(
        "SELECT b.tool_id,b.current_provider_id,p.model_mapping_json,s.file_path,s.restore_backup_id FROM tool_bindings b JOIN tool_provider_bindings p ON p.tool_id=b.tool_id AND p.provider_id=b.current_provider_id JOIN tool_snapshots s ON s.tool_id=b.tool_id ORDER BY b.tool_id"
    ).unwrap();
    let binding_list: Vec<(String, String, String, String, String)> = statement
        .query_map([], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
            ))
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(binding_list.len(), 2);
    assert_eq!(binding_list[0].0, "claude_code");
    assert_eq!(binding_list[1].0, "codex");
    assert_eq!(binding_list[0].1, binding_list[1].1);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&binding_list[0].2).unwrap()["default"],
        "model-secondary"
    );
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&binding_list[1].2).unwrap()["default"],
        "model-primary"
    );
    assert_ne!(binding_list[0].3, binding_list[1].3);
    assert_ne!(binding_list[0].4, binding_list[1].4);
    drop(statement);
    drop(connection);
    fixture.assert_no_plaintext_in_owned_storage();
}

#[test]
fn direct_profile_toml_parsing_rejects_duplicate_protocols_overlapping_paths_and_wrong_modes() {
    let base = include_str!("../../contracts/fixtures/routing_loopback_test.toml");
    let profile = r#"
[[direct_provider_profiles]]
protocol = "openai_responses"
auth_type = "api_key"
base_url_path = ["test", "url"]
model_path = ["test", "model"]
credential_path = ["test", "key"]
[[managed_fields]]
mode = "direct"
key_path = ["test", "url"]
value_type = "url"
secret_slot = ""
[[managed_fields]]
mode = "direct"
key_path = ["test", "model"]
value_type = "model"
secret_slot = ""
[[managed_fields]]
mode = "direct"
key_path = ["test", "key"]
value_type = "secret"
secret_slot = "api_key"
"#;
    let encoded = format!("{}\n{profile}", base.replace("managed_fields = []", ""));
    assert_eq!(
        ToolContract::parse(&encoded)
            .unwrap()
            .direct_provider_profiles
            .len(),
        1
    );
    let duplicate = format!("{encoded}\n{profile}");
    assert!(ToolContract::parse(&duplicate).is_err());
    assert!(
        ToolContract::parse(&encoded.replace("mode = \"direct\"", "mode = \"routing\"")).is_err()
    );
    let overlapping = encoded
        .replace(
            "credential_path = [\"test\", \"key\"]",
            "credential_path = [\"test\", \"url\", \"key\"]",
        )
        .replace(
            "key_path = [\"test\", \"key\"]",
            "key_path = [\"test\", \"url\", \"key\"]",
        );
    assert!(ToolContract::parse(&overlapping).is_err());
}

#[test]
fn direct_projection_clearing_absent_secret_parent_does_not_create_empty_nodes() {
    let fixture = Fixture::new();
    let provider = fixture
        .database
        .get_provider(fixture.request.selection.provider_id)
        .unwrap();
    let key = fixture.store.get(&fixture.reference).unwrap().unwrap();
    for (format, original) in [
        ("json", b"{}".as_slice()),
        ("toml", b"".as_slice()),
        ("yaml", b"{}".as_slice()),
    ] {
        let mut contract = contract(format);
        let absent_path = vec!["absent_parent".into(), "old_key".into()];
        contract.managed_fields[3].key_path = absent_path.clone();
        contract.direct_provider_profiles[0].clear_secret_path_list = vec![absent_path];
        let projection =
            ProviderProjection::new(&contract, &provider, "model-primary", &key).unwrap();
        let projected = projection.merge(original).unwrap();
        assert!(
            !std::str::from_utf8(projected.bytes())
                .unwrap()
                .contains("absent_parent")
        );
    }
}
