use super::{MemoryCredentialStore, TestRoot, create_request};
use crate::{
    application::{
        provider_service::ProviderService, provider_switch_service::ProviderSwitchService,
        tool_service::ToolService,
    },
    config::{contract::ToolContract, gemini_auth, reader},
    domain::{
        AuthType, CommandError, ConfigRecoveryRequest, ErrorCode, OperationAccepted, Protocol,
        ToolId,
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

const ENV_BEFORE: &[u8] = b"# user comment\r\nGOOGLE_GEMINI_BASE_URL=https://old.invalid\r\nGEMINI_MODEL=old-model\r\nGEMINI_API_KEY=old-user-key\r\nKEEP=untouched\r\n";
const AUTH_BEFORE: &[u8] = br#"{"security":{"auth":{"selectedType":"oauth-personal","useExternal":false},"folderTrust":{"enabled":false}},"mcpServers":{"mine":{"command":"keep"}},"unknown":[1,true,null,{"keep":"yes"}]}"#;
const KEY: &[u8] = b"fixture-gemini-provider-key-never-persist-in-dock";

struct Fixture {
    root: TestRoot,
    database: Arc<Database>,
    store: MemoryCredentialStore,
    contract: ToolContract,
    request: DirectProviderSwitchRequest,
    target: PathBuf,
    auth: PathBuf,
}
impl Fixture {
    fn new() -> Self {
        let root = TestRoot::new();
        let database = Arc::new(Database::open(&root.paths).unwrap());
        let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
        let mut create = create_request("Gemini 双文件切换测试");
        create.patch.protocol = Protocol::GeminiNative;
        create.patch.auth_type = AuthType::ApiKey;
        create.patch.models = vec!["gemini-2.5-flash".into()];
        let provider = ProviderService::save(&database, &create).unwrap();
        let reference = CredentialRef {
            service: "agent-dock".into(),
            account: format!(
                "provider/{}/api_key/{}",
                provider.provider_id,
                Uuid::new_v4()
            ),
        };
        store
            .set(&reference, &SecretValue::new(KEY.to_vec()))
            .unwrap();
        database.connection.lock().unwrap().execute(
            "INSERT INTO provider_credentials(provider_id,credential_kind,slot,keychain_service,keychain_account,updated_at) VALUES(?1,'api_key','',?2,?3,0)",
            params![provider.provider_id.to_string(),reference.service,reference.account]).unwrap();
        let target = root.root.join(".env");
        let auth = root.root.join("settings.json");
        fs::write(&target, ENV_BEFORE).unwrap();
        fs::write(&auth, AUTH_BEFORE).unwrap();
        let request = DirectProviderSwitchRequest {
            operation_id: Uuid::new_v4(),
            confirm: true,
            selection: DirectProviderSelection {
                expected_cli_revision: None,
                tool_id: ToolId::GeminiCli,
                provider_id: provider.provider_id,
                model_id: "gemini-2.5-flash".into(),
                expected_provider_revision: provider.revision,
                expected_binding_revision: None,
                expected_config_hash: filesystem::sha256_bytes(ENV_BEFORE),
                companion_hash_list: Vec::new(),
            },
        };
        Self {
            root,
            database,
            store,
            contract: ToolContract::parse(include_str!("../../contracts/tools/gemini_cli.toml"))
                .unwrap(),
            request,
            target,
            auth,
        }
    }
    fn preview(&self) -> Result<DirectProviderPreview, CommandError> {
        ProviderSwitchService::preview_with_contract(
            &self.database,
            &self.store,
            self.request.selection.clone(),
            &self.contract,
            &self.target,
            "0.64.0",
        )
    }
    fn review(&mut self) {
        self.request.selection = self.preview().unwrap().selection;
    }
    fn execute(&self) -> Result<OperationAccepted, CommandError> {
        ProviderSwitchService::execute_with_contract(
            &self.database,
            &self.root.paths,
            &self.store,
            self.request.clone(),
            &self.contract,
            &self.target,
            "0.64.0",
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
    fn assert_original(&self) {
        assert_eq!(fs::read(&self.target).unwrap(), ENV_BEFORE);
        assert_eq!(fs::read(&self.auth).unwrap(), AUTH_BEFORE);
    }
    fn assert_unbound(&self) {
        assert!(matches!(
            self.database
                .tool_binding(&ToolId::GeminiCli)
                .unwrap_err()
                .code,
            ErrorCode::NotFound
        ));
        assert_eq!(
            self.database
                .connection
                .lock()
                .unwrap()
                .query_row("SELECT COUNT(*) FROM tool_snapshots", [], |row| row
                    .get::<_, u64>(0))
                .unwrap(),
            0
        );
    }
}
struct HookReset;
impl Drop for HookReset {
    fn drop(&mut self) {
        FILE_PUBLISH_HOOK.with_borrow_mut(|hook| *hook = None);
    }
}

#[test]
fn gemini_preview_pins_both_files_and_commits_two_snapshots_with_four_encrypted_restore_points() {
    let mut fixture = Fixture::new();
    let preview = fixture.preview().unwrap();
    assert_eq!(preview.contract_version, 7);
    assert_eq!(preview.diff_list.len(), 3);
    assert_eq!(preview.companion_diff_list.len(), 1);
    assert_eq!(preview.companion_diff_list[0].diff_list.len(), 3);
    assert_eq!(
        preview.selection.companion_hash_list[0].sha256,
        filesystem::sha256_bytes(AUTH_BEFORE)
    );
    let encoded = serde_json::to_string(&preview).unwrap();
    for secret in [
        std::str::from_utf8(KEY).unwrap(),
        "old-user-key",
        "command",
        "untouched",
    ] {
        assert!(!encoded.contains(secret));
    }
    assert_eq!(preview.restart_required, Some(true));
    fixture.request.selection = preview.selection;
    assert_eq!(fixture.execute().unwrap().status, "committed");
    assert_eq!(fixture.execute().unwrap().status, "committed");
    assert!(
        fixture
            .database
            .config_pending_target_paths()
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        fixture
            .database
            .tool_binding(&ToolId::GeminiCli)
            .unwrap()
            .current_provider_id,
        Some(fixture.request.selection.provider_id)
    );
    let env = fs::read_to_string(&fixture.target).unwrap();
    assert!(env.contains("KEEP=untouched\r\n"));
    assert!(env.starts_with("# user comment\r\n"));
    assert!(env.contains(std::str::from_utf8(KEY).unwrap()));
    let mut auth: serde_json::Value =
        serde_json::from_slice(&fs::read(&fixture.auth).unwrap()).unwrap();
    assert_eq!(auth["security"]["auth"]["selectedType"], "gemini-api-key");
    auth["security"]["auth"]["selectedType"] = "oauth-personal".into();
    assert_eq!(
        auth,
        serde_json::from_slice::<serde_json::Value>(AUTH_BEFORE).unwrap()
    );
    let backup_list = {
        let connection = fixture.database.connection.lock().unwrap();
        let mut statement = connection.prepare("SELECT id,keychain_ref_json,source_path_id FROM backup_records WHERE storage_format='encrypted' ORDER BY source_path_id,id").unwrap();
        statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
    };
    assert_eq!(backup_list.len(), 4);
    for (id, reference, path_id) in backup_list {
        let envelope = fs::read(
            fixture
                .root
                .paths
                .encrypted_backup_path(Uuid::parse_str(&id).unwrap()),
        )
        .unwrap();
        assert!(envelope.starts_with(b"ADBK"));
        let restored = decrypt_with_keychain(
            &fixture.store,
            &serde_json::from_str(&reference).unwrap(),
            &envelope,
        )
        .unwrap();
        assert_eq!(
            restored.content.bytes(),
            if path_id.ends_with("auth_settings") {
                AUTH_BEFORE
            } else {
                ENV_BEFORE
            }
        );
    }
    let connection = fixture.database.connection.lock().unwrap();
    assert_eq!(connection.query_row("SELECT COUNT(*) FROM tool_snapshots WHERE sync_status='synced' AND restore_backup_id IS NOT NULL", [], |row| row.get::<_, u64>(0)).unwrap(), 2);
    drop(connection);
    for path in [
        &fixture.root.paths.database_path,
        &fixture.root.paths.database_path.with_extension("db-wal"),
    ] {
        if path.exists() {
            assert!(
                !fs::read(path)
                    .unwrap()
                    .windows(KEY.len())
                    .any(|window| window == KEY)
            );
        }
    }
}

#[test]
fn gemini_missing_stale_or_extra_companion_preconditions_never_publish() {
    let mut fixture = Fixture::new();
    assert!(matches!(
        fixture.execute().unwrap_err().code,
        ErrorCode::InvalidInput
    ));
    fixture.review();
    fixture.request.selection.companion_hash_list[0].sha256 = "0".repeat(64);
    assert!(matches!(
        fixture.execute().unwrap_err().code,
        ErrorCode::ExternalModified
    ));
    fixture.assert_original();
    assert!(
        fixture
            .database
            .config_pending_target_paths()
            .unwrap()
            .is_empty()
    );
    fixture.request.selection.companion_hash_list[0].path_id = "other.file".into();
    assert!(matches!(
        fixture.execute().unwrap_err().code,
        ErrorCode::InvalidInput
    ));
    fixture.assert_unbound();
}

#[test]
fn gemini_missing_authentication_file_is_not_created() {
    let fixture = Fixture::new();
    fs::remove_file(&fixture.auth).unwrap();
    assert!(matches!(
        fixture.preview().unwrap_err().code,
        ErrorCode::NotFound
    ));
    assert!(!fixture.auth.exists());
    assert!(
        fixture
            .database
            .config_pending_target_paths()
            .unwrap()
            .is_empty()
    );
    fixture.assert_unbound();
}

#[test]
fn gemini_authentication_guards_reject_unknown_constraints_without_disclosing_contents() {
    for auth in [
        r#"{"selectedType":"private-unknown-auth"}"#,
        r#"{"selectedType":null}"#,
        r#"{"selectedType":3}"#,
        r#"{"enforcedType":"oauth-personal"}"#,
        r#"{"enforcedType":null}"#,
        r#"{"useExternal":true}"#,
        r#"{"useExternal":"false"}"#,
    ] {
        let original = format!(r#"{{"security":{{"auth":{auth}}}}}"#);
        let error = gemini_auth::preview(original.as_bytes()).unwrap_err();
        assert!(matches!(error.code, ErrorCode::UnsupportedVersion));
        assert!(
            !serde_json::to_string(&error)
                .unwrap()
                .contains("private-unknown-auth")
        );
    }
    for original in [b"[]".as_slice(), b"null", br#"{"security":null}"#, br#"{"security":{"auth":[]}}"#,
        br#"{"security":{"auth":{"selectedType":"oauth-personal","selectedType":"gemini-api-key"}}}"#,
        br#"{"unknown":{"a":1,"a":2}}"#, br#"{"unknown":[{"a":1,"a":2}]}"#, b"{/* comment */}", b"{\"unknown\":1,}", b"{}{}"] {
        assert!(matches!(gemini_auth::merge(original).err().unwrap().code, ErrorCode::UnsupportedFormat));
    }
    for selected in [
        "oauth-personal",
        "gemini-api-key",
        "vertex-ai",
        "cloud-shell",
        "compute-default-credentials",
        "gateway",
    ] {
        let original = format!(
            r#"{{"security":{{"auth":{{"selectedType":"{selected}","enforcedType":"gemini-api-key","useExternal":false}}}}}}"#
        );
        assert!(gemini_auth::merge(original.as_bytes()).is_ok());
    }
    assert!(gemini_auth::merge(b"{}").is_ok());
}

#[test]
fn gemini_conflicting_authentication_and_environment_overrides_fail_before_any_pending_or_backup() {
    let mut fixture = Fixture::new();
    fixture.review();
    fs::write(
        &fixture.auth,
        br#"{"security":{"auth":{"enforcedType":"oauth-personal"}}}"#,
    )
    .unwrap();
    fixture.request.selection.companion_hash_list[0].sha256 =
        filesystem::sha256_file(&fixture.auth).unwrap();
    assert!(matches!(
        fixture.execute().unwrap_err().code,
        ErrorCode::UnsupportedVersion
    ));
    fs::write(&fixture.auth, AUTH_BEFORE).unwrap();
    fixture.request.selection.companion_hash_list[0].sha256 = filesystem::sha256_bytes(AUTH_BEFORE);
    for key in [
        "GEMINI_API_KEY_AUTH_MECHANISM",
        "GEMINI_CLI_CUSTOM_HEADERS",
        "GOOGLE_GENAI_API_VERSION",
        "GOOGLE_GENAI_USE_GCA",
        "GOOGLE_GENAI_USE_VERTEXAI",
    ] {
        let bytes = [ENV_BEFORE, format!("{key}=private-value\r\n").as_bytes()].concat();
        fs::write(&fixture.target, &bytes).unwrap();
        fixture.request.selection.expected_config_hash = filesystem::sha256_bytes(&bytes);
        let error = fixture.execute().unwrap_err();
        assert!(matches!(error.code, ErrorCode::UnsupportedVersion));
        assert!(
            !serde_json::to_string(&error)
                .unwrap()
                .contains("private-value")
        );
        assert_eq!(fs::read(&fixture.target).unwrap(), bytes);
    }
    assert!(
        fixture
            .database
            .config_pending_target_paths()
            .unwrap()
            .is_empty()
    );
    assert!(
        fs::read_dir(&fixture.root.paths.encrypted_backup_dir)
            .unwrap()
            .next()
            .is_none()
    );
    fixture.assert_unbound();
}

#[test]
fn gemini_failure_after_first_publish_preserves_operation_and_rolls_back_both_files() {
    let mut fixture = Fixture::new();
    fixture.review();
    let auth_temp =
        FilePublishPlan::temporary_path_for(&fixture.auth, fixture.request.operation_id).unwrap();
    let _reset = HookReset;
    FILE_PUBLISH_HOOK.with_borrow_mut(|hook| {
        *hook = Some(Box::new(move |boundary| {
            if boundary == FilePublishBoundary::Published && auth_temp.exists() {
                fs::write(&auth_temp, b"tampered").unwrap();
            }
            Ok(())
        }))
    });
    let error = fixture.execute().unwrap_err();
    assert_eq!(error.operation_id, Some(fixture.request.operation_id));
    assert_ne!(fs::read(&fixture.target).unwrap(), ENV_BEFORE);
    assert_eq!(fs::read(&fixture.auth).unwrap(), AUTH_BEFORE);
    fixture.assert_unbound();
    FILE_PUBLISH_HOOK.with_borrow_mut(|hook| *hook = None);
    // 未知临时内容不能自行删除；先确认恢复拒绝，再由夹具移除其篡改文件。
    assert!(fixture.rollback().is_err());
    fs::remove_file(
        FilePublishPlan::temporary_path_for(&fixture.auth, fixture.request.operation_id).unwrap(),
    )
    .unwrap();
    assert_eq!(fixture.rollback().unwrap().status, "rolled_back");
    fixture.assert_original();
    fixture.assert_unbound();
}

#[test]
fn gemini_second_snapshot_sql_failure_rolls_back_binding_and_all_snapshots_but_keeps_restore_evidence()
 {
    let mut fixture = Fixture::new();
    fixture.review();
    fixture.database.connection.lock().unwrap().execute_batch("CREATE TRIGGER fail_auth_snapshot BEFORE INSERT ON tool_snapshots WHEN NEW.file_path LIKE '%settings.json' BEGIN SELECT RAISE(ABORT,'injected second snapshot failure'); END;").unwrap();
    assert!(fixture.execute().is_err());
    fixture.assert_unbound();
    assert_ne!(fs::read(&fixture.target).unwrap(), ENV_BEFORE);
    assert_ne!(fs::read(&fixture.auth).unwrap(), AUTH_BEFORE);
    assert_eq!(
        fixture
            .database
            .config_pending_target_paths()
            .unwrap()
            .len(),
        2
    );
    // 重新打开持久库，恢复不依赖执行时的投影闭包或请求正文。
    let Fixture {
        root,
        database,
        store,
        request,
        target,
        auth,
        ..
    } = fixture;
    drop(database);
    let reopened = Database::open(&root.paths).unwrap();
    assert_eq!(
        ToolService::rollback_pending(
            &reopened,
            &root.paths,
            &store,
            &ConfigRecoveryRequest {
                operation_id: request.operation_id,
                confirm: true
            }
        )
        .unwrap()
        .status,
        "rolled_back"
    );
    assert_eq!(fs::read(target).unwrap(), ENV_BEFORE);
    assert_eq!(fs::read(auth).unwrap(), AUTH_BEFORE);
    assert!(reopened.config_pending_target_paths().unwrap().is_empty());
}

#[test]
fn gemini_unknown_field_changes_rebase_whole_group_and_keep_initial_restore_points() {
    let mut fixture = Fixture::new();
    fixture.review();
    let auth = fixture.auth.clone();
    let auth_temp =
        FilePublishPlan::temporary_path_for(&auth, fixture.request.operation_id).unwrap();
    let count = Arc::new(AtomicUsize::new(0));
    let observed = count.clone();
    let _reset = HookReset;
    FILE_PUBLISH_HOOK.with_borrow_mut(|hook| {
        *hook = Some(Box::new(move |boundary| {
            if boundary == FilePublishBoundary::TemporarySynced
                && auth_temp.exists()
                && observed.fetch_add(1, Ordering::SeqCst) == 0
            {
                let mut document: serde_json::Value = serde_json::from_slice(AUTH_BEFORE).unwrap();
                document["external"] = "keep-external".into();
                fs::write(&auth, serde_json::to_vec(&document).unwrap()).unwrap();
            }
            Ok(())
        }))
    });
    assert_eq!(fixture.execute().unwrap().status, "committed");
    assert!(count.load(Ordering::SeqCst) >= 2);
    let auth: serde_json::Value =
        serde_json::from_slice(&fs::read(&fixture.auth).unwrap()).unwrap();
    assert_eq!(auth["external"], "keep-external");
    assert_eq!(auth["security"]["auth"]["selectedType"], "gemini-api-key");
    let connection = fixture.database.connection.lock().unwrap();
    assert_eq!(
        connection
            .query_row(
                "SELECT COUNT(*) FROM backup_records WHERE backup_type='tool_first_write'",
                [],
                |row| row.get::<_, u64>(0)
            )
            .unwrap(),
        2
    );
}

#[test]
fn gemini_auth_constraint_changed_during_preparation_stops_without_publishing_either_file() {
    let mut fixture = Fixture::new();
    fixture.review();
    let auth = fixture.auth.clone();
    let auth_temp =
        FilePublishPlan::temporary_path_for(&auth, fixture.request.operation_id).unwrap();
    let _reset = HookReset;
    FILE_PUBLISH_HOOK.with_borrow_mut(|hook| {
        *hook = Some(Box::new(move |boundary| {
            if boundary == FilePublishBoundary::TemporarySynced && auth_temp.exists() {
                fs::write(
                    &auth,
                    br#"{"security":{"auth":{"selectedType":"vertex-ai"}}}"#,
                )
                .unwrap();
            }
            Ok(())
        }))
    });
    assert!(matches!(
        fixture.execute().unwrap_err().code,
        ErrorCode::Conflict
    ));
    assert_eq!(fs::read(&fixture.target).unwrap(), ENV_BEFORE);
    fixture.assert_unbound();
}

#[test]
fn gemini_already_selected_auth_file_remains_byte_identical_and_has_no_new_backup() {
    let mut fixture = Fixture::new();
    let original =
        b"{ \"security\": {\"auth\": {\"selectedType\": \"gemini-api-key\"}}, \"keep\":true }\r\n";
    fs::write(&fixture.auth, original).unwrap();
    fixture.review();
    assert_eq!(fixture.execute().unwrap().status, "committed");
    assert_eq!(fs::read(&fixture.auth).unwrap(), original);
    let connection = fixture.database.connection.lock().unwrap();
    assert_eq!(
        connection
            .query_row(
                "SELECT COUNT(*) FROM backup_records WHERE storage_format='encrypted'",
                [],
                |row| row.get::<_, u64>(0)
            )
            .unwrap(),
        2
    );
    assert_eq!(
        connection
            .query_row("SELECT COUNT(*) FROM tool_snapshots", [], |row| row
                .get::<_, u64>(0))
            .unwrap(),
        2
    );
}

#[test]
fn single_file_selection_serialization_omits_empty_companion_list_for_historical_receipts() {
    let fixture = Fixture::new();
    let value = serde_json::to_value(&fixture.request).unwrap();
    assert!(value["selection"].get("companionHashList").is_none());
    assert!(
        serde_json::from_value::<DirectProviderSwitchRequest>(value)
            .unwrap()
            .selection
            .companion_hash_list
            .is_empty()
    );
    assert!(
        reader::read_file(ToolId::GeminiCli, &fixture.contract, &fixture.target)
            .unwrap()
            .read_only
    );
}

#[test]
fn gemini_second_confirmed_no_change_switch_reuses_first_restore_points_and_creates_no_backup() {
    let mut fixture = Fixture::new();
    fixture.review();
    fixture.execute().unwrap();
    let first_id_list: Vec<String> = {
        let connection = fixture.database.connection.lock().unwrap();
        let mut statement = connection
            .prepare("SELECT restore_backup_id FROM tool_snapshots ORDER BY file_path")
            .unwrap();
        statement
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    };
    let env_before = fs::read(&fixture.target).unwrap();
    let auth_before = fs::read(&fixture.auth).unwrap();
    fixture.request.operation_id = Uuid::new_v4();
    fixture.request.selection.expected_binding_revision = Some(
        fixture
            .database
            .tool_binding(&ToolId::GeminiCli)
            .unwrap()
            .revision,
    );
    fixture.request.selection.expected_config_hash = filesystem::sha256_bytes(&env_before);
    fixture.request.selection.companion_hash_list.clear();
    let preview = fixture.preview().unwrap();
    assert_eq!(preview.restart_required, Some(false));
    fixture.request.selection = preview.selection;
    assert_eq!(fixture.execute().unwrap().status, "committed");
    assert_eq!(fs::read(&fixture.target).unwrap(), env_before);
    assert_eq!(fs::read(&fixture.auth).unwrap(), auth_before);
    let connection = fixture.database.connection.lock().unwrap();
    assert_eq!(
        connection
            .query_row(
                "SELECT COUNT(*) FROM backup_records WHERE storage_format='encrypted'",
                [],
                |row| row.get::<_, u64>(0)
            )
            .unwrap(),
        4
    );
    let mut statement = connection
        .prepare("SELECT restore_backup_id FROM tool_snapshots ORDER BY file_path")
        .unwrap();
    assert_eq!(
        statement
            .query_map([], |row| row.get::<_, String>(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap(),
        first_id_list
    );
}

#[test]
fn gemini_repository_rejects_missing_extra_or_forged_file_receipts_before_binding_commit() {
    use crate::repository::DirectProviderFileReceipt;
    let mut fixture = Fixture::new();
    fixture.review();
    let source = fixture
        .database
        .direct_provider_source(&fixture.request.selection)
        .unwrap();
    fixture.database.connection.lock().unwrap().execute_batch("CREATE TRIGGER fail_binding BEFORE INSERT ON tool_bindings BEGIN SELECT RAISE(ABORT,'injected commit failure'); END;").unwrap();
    assert!(fixture.execute().is_err());
    let source_after = fixture
        .database
        .direct_provider_source(&fixture.request.selection)
        .unwrap();
    let env_path = fixture.target.to_str().unwrap();
    let auth_path = fixture.auth.to_str().unwrap();
    let env_hash = filesystem::sha256_file(&fixture.target).unwrap();
    let auth_hash = filesystem::sha256_file(&fixture.auth).unwrap();
    let env_first_id = source_after.first_restore_point.unwrap().backup_id;
    let auth_first_id = source_after.companion_restore_point.unwrap().backup_id;
    // 仅隔离 Repository 收据边界：恢复为提交前已有的 files_published 状态，不重放文件。
    {
        let connection = fixture.database.connection.lock().unwrap();
        connection
            .execute_batch("DROP TRIGGER fail_binding;")
            .unwrap();
        for sql in [
            "UPDATE pending_operations SET phase='files_published' WHERE operation_id=?1",
            "UPDATE pending_operation_files SET phase='published' WHERE operation_id=?1",
            "UPDATE operations SET status='running',phase='files_published' WHERE operation_id=?1",
        ] {
            connection
                .execute(sql, [fixture.request.operation_id.to_string()])
                .unwrap();
        }
    }
    let main = || DirectProviderFileReceipt {
        path_id: "gemini_cli.config",
        file_path: env_path,
        after_hash: &env_hash,
        first_backup_id: Some(env_first_id),
        has_change: true,
    };
    let auth = || DirectProviderFileReceipt {
        path_id: "gemini_cli.auth_settings",
        file_path: auth_path,
        after_hash: &auth_hash,
        first_backup_id: Some(auth_first_id),
        has_change: true,
    };
    let forged_hash = "0".repeat(64);
    for file_list in [
        vec![main()],
        vec![main(), auth(), auth()],
        vec![main(), main()],
        vec![
            main(),
            DirectProviderFileReceipt {
                after_hash: &forged_hash,
                ..auth()
            },
        ],
        vec![
            main(),
            DirectProviderFileReceipt {
                first_backup_id: Some(env_first_id),
                ..auth()
            },
        ],
        vec![
            main(),
            DirectProviderFileReceipt {
                has_change: false,
                ..auth()
            },
        ],
        vec![
            main(),
            DirectProviderFileReceipt {
                file_path: env_path,
                ..auth()
            },
        ],
    ] {
        assert!(
            fixture
                .database
                .commit_direct_provider_switch(
                    &fixture.request,
                    &source.source_sha256,
                    &file_list,
                    Some(true)
                )
                .is_err()
        );
        fixture.assert_unbound();
    }
    fixture
        .database
        .commit_direct_provider_switch(
            &fixture.request,
            &source.source_sha256,
            &[main(), auth()],
            Some(true),
        )
        .unwrap();
    assert!(
        fixture
            .database
            .config_pending_target_paths()
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        fixture
            .database
            .tool_binding(&ToolId::GeminiCli)
            .unwrap()
            .revision,
        1
    );
}

#[cfg(windows)]
#[test]
#[ignore = "由 verify-gemini-native.mjs 创建隔离目录、随机凭据并显式调用"]
fn windows_gemini_production_switch_uses_native_keychain_and_both_user_files() {
    use crate::{
        application::{
            credential_input::CredentialInputStore, credential_service::CredentialService,
        },
        domain::credential::{
            CredentialEdit, CredentialInputRequest, CredentialKind, CredentialUpdateRequest,
        },
        platform::{AppPaths, credential::SystemCredentialStore},
    };
    let root = PathBuf::from(std::env::var_os("AGENT_DOCK_GEMINI_FIXTURE_ROOT").unwrap())
        .canonicalize()
        .unwrap();
    let workspace = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join(".playwright-mcp")
        .canonicalize()
        .unwrap();
    assert!(
        root.starts_with(workspace)
            && root
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("gemini-native-")
    );
    assert_eq!(
        PathBuf::from(std::env::var_os("GEMINI_CLI_HOME").unwrap())
            .canonicalize()
            .unwrap(),
        root.join("home").canonicalize().unwrap()
    );
    let target = root.join("home/.gemini/.env");
    let auth = root.join("home/.gemini/settings.json");
    let original_env = fs::read(&target).unwrap();
    let original_auth = fs::read(&auth).unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&original_auth).unwrap()["security"]["auth"]["selectedType"],
        "oauth-personal"
    );
    let endpoint = std::env::var("AGENT_DOCK_GEMINI_FIXTURE_ENDPOINT").unwrap();
    let url = reqwest::Url::parse(&endpoint).unwrap();
    assert_eq!(url.scheme(), "http");
    assert_eq!(url.host_str(), Some("127.0.0.1"));
    assert!(url.port().is_some_and(|port| port > 0));
    assert_eq!(url.path(), "/");
    let key = zeroize::Zeroizing::new(std::env::var("AGENT_DOCK_GEMINI_FIXTURE_KEY").unwrap());
    assert!(key.starts_with("agent-dock-fixture-") && key.len() > 40);
    struct NativeStore(Mutex<Vec<CredentialRef>>);
    impl CredentialStore for NativeStore {
        fn get(&self, reference: &CredentialRef) -> Result<Option<SecretValue>, CommandError> {
            SystemCredentialStore.get(reference)
        }
        fn set(&self, reference: &CredentialRef, secret: &SecretValue) -> Result<(), CommandError> {
            self.0.lock().unwrap().push(reference.clone());
            SystemCredentialStore.set(reference, secret)
        }
        fn delete(&self, reference: &CredentialRef) -> Result<(), CommandError> {
            SystemCredentialStore.delete(reference)
        }
    }
    impl Drop for NativeStore {
        fn drop(&mut self) {
            for reference in self.0.get_mut().unwrap().iter() {
                SystemCredentialStore
                    .delete(reference)
                    .expect("清理随机测试凭据");
            }
        }
    }
    let store = NativeStore(Mutex::new(Vec::new()));
    let paths = AppPaths::from_root(root.join("agent-dock")).unwrap();
    let database = Database::open(&paths).unwrap();
    let mut create = create_request("原生 Gemini 隔离双文件投影");
    create.patch.base_url = endpoint;
    create.patch.protocol = Protocol::GeminiNative;
    create.patch.auth_type = AuthType::ApiKey;
    create.patch.models = vec!["gemini-2.5-flash".into()];
    let provider = ProviderService::save(&database, &create).unwrap();
    let inputs = CredentialInputStore::default();
    let handle = inputs
        .prepare(CredentialInputRequest {
            provider_id: provider.provider_id,
            expected_revision: provider.revision,
            kind: CredentialKind::ApiKey,
            slot: String::new(),
        })
        .unwrap();
    inputs.upload(handle, key.as_bytes()).unwrap();
    let saved = CredentialService::update(
        &database,
        &store,
        &inputs,
        CredentialUpdateRequest {
            operation_id: Uuid::new_v4(),
            provider_id: provider.provider_id,
            expected_revision: provider.revision,
            change_list: vec![CredentialEdit::Set {
                kind: CredentialKind::ApiKey,
                slot: String::new(),
                input_handle: handle,
            }],
            confirm: true,
        },
    )
    .unwrap();
    let selection = DirectProviderSelection {
        expected_cli_revision: None,
        tool_id: ToolId::GeminiCli,
        provider_id: provider.provider_id,
        model_id: "gemini-2.5-flash".into(),
        expected_provider_revision: saved.revision,
        expected_binding_revision: None,
        expected_config_hash: filesystem::sha256_bytes(&original_env),
        companion_hash_list: Vec::new(),
    };
    let preview = ProviderSwitchService::preview(&database, &paths, &store, selection).unwrap();
    assert_eq!(preview.observed_version, "0.64.0");
    assert_eq!(preview.selection.companion_hash_list.len(), 1);
    assert_eq!(
        preview.companion_diff_list[0].diff_list[0]
            .before
            .as_deref(),
        Some("\"oauth-personal\"")
    );
    assert!(
        !serde_json::to_string(&preview)
            .unwrap()
            .contains(key.as_str())
    );
    let request = DirectProviderSwitchRequest {
        operation_id: Uuid::new_v4(),
        selection: preview.selection.clone(),
        confirm: true,
    };
    let receipt =
        ProviderSwitchService::execute(&database, &paths, &store, request.clone()).unwrap();
    assert_eq!(receipt.status, "committed");
    assert_eq!(
        ProviderSwitchService::execute(&database, &paths, &store, request)
            .unwrap()
            .status,
        "committed"
    );
    assert!(database.config_pending_target_paths().unwrap().is_empty());
    assert_eq!(
        database
            .tool_binding(&ToolId::GeminiCli)
            .unwrap()
            .current_provider_id,
        Some(provider.provider_id)
    );
    let mut settings: serde_json::Value =
        serde_json::from_slice(&fs::read(&auth).unwrap()).unwrap();
    assert_eq!(
        settings["security"]["auth"]["selectedType"],
        "gemini-api-key"
    );
    settings["security"]["auth"]["selectedType"] = "oauth-personal".into();
    assert_eq!(
        settings,
        serde_json::from_slice::<serde_json::Value>(&original_auth).unwrap()
    );
    let environment = fs::read_to_string(&target).unwrap();
    assert!(environment.contains(key.as_str()));
    assert!(environment.contains("KEEP=untouched"));
    let backup_list = {
        let connection = database.connection.lock().unwrap();
        let mut statement = connection.prepare("SELECT id,keychain_ref_json,source_path_id FROM backup_records WHERE storage_format='encrypted'").unwrap();
        statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
    };
    assert_eq!(backup_list.len(), 4);
    for (id, reference, path_id) in &backup_list {
        let envelope = fs::read(paths.encrypted_backup_path(Uuid::parse_str(id).unwrap())).unwrap();
        assert!(envelope.starts_with(b"ADBK"));
        assert!(
            !envelope
                .windows(key.len())
                .any(|window| window == key.as_bytes())
        );
        let restored =
            decrypt_with_keychain(&store, &serde_json::from_str(reference).unwrap(), &envelope)
                .unwrap();
        assert_eq!(
            restored.content.bytes(),
            if path_id.ends_with("auth_settings") {
                original_auth.as_slice()
            } else {
                original_env.as_slice()
            }
        );
    }
    assert_eq!(database.connection.lock().unwrap().query_row("SELECT COUNT(*) FROM tool_snapshots WHERE sync_status='synced' AND restore_backup_id IS NOT NULL", [], |row| row.get::<_, u64>(0)).unwrap(), 2);
    for path in [
        &paths.database_path,
        &paths.database_path.with_extension("db-wal"),
    ] {
        if path.exists() {
            assert!(
                !fs::read(path)
                    .unwrap()
                    .windows(key.len())
                    .any(|window| window == key.as_bytes())
            );
        }
    }
    let reference_list = store.0.lock().unwrap().clone();
    drop(store);
    for reference in reference_list {
        assert!(SystemCredentialStore.get(&reference).unwrap().is_none());
    }
    fs::write(root.join("projection-report.json"), serde_json::to_vec_pretty(&serde_json::json!({
        "status": receipt.status, "observedVersion": preview.observed_version, "fileCount":2, "snapshotCount":2,
        "encryptedBackupCount":backup_list.len(), "backupPlaintextMatches":true, "databaseContainsKey":false,
        "otherSettingsPreserved":true, "testCredentialCleanupVerified":true, "pendingCount":0,
    })).unwrap()).unwrap();
}
