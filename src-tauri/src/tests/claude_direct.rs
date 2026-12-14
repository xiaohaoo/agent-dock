use super::{MemoryCredentialStore, TestRoot, create_request};
use crate::{
    application::{
        provider_service::ProviderService, provider_switch_service::ProviderSwitchService,
    },
    config::contract::ToolContract,
    domain::{AuthType, ErrorCode, Protocol, ToolId, credential::*, provider_switch::*},
    platform::{
        AppPaths,
        credential::{CredentialStore, SecretValue},
        filesystem,
    },
    repository::Database,
};
use std::{collections::HashMap, fs, sync::Mutex};
use uuid::Uuid;

const BEFORE: &[u8] =
    include_bytes!("../../tests/fixtures/claude_code/2.1.220/settings-before.json");

fn contract() -> ToolContract {
    ToolContract::parse(include_str!("../../contracts/tools/claude_code.toml")).unwrap()
}

#[test]
fn claude_native_profile_publishes_only_declared_fields_and_rejects_conflicts_before_pending() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    let mut request = create_request("Claude 原生契约");
    request.patch.auth_type = AuthType::ApiKey;
    request.patch.protocol = Protocol::AnthropicMessages;
    request.patch.models = vec!["fixture-selected-model".into()];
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
        .set(
            &reference,
            &SecretValue::new(b"public-fixture-selected-key".to_vec()),
        )
        .unwrap();
    database.connection.lock().unwrap().execute("INSERT INTO provider_credentials(provider_id,credential_kind,slot,keychain_service,keychain_account,updated_at) VALUES(?1,'api_key','',?2,?3,0)", rusqlite::params![provider.provider_id.to_string(), reference.service, reference.account]).unwrap();
    let target = root.root.join("settings.json");
    let contract = contract();
    for blocked_path in &contract.direct_provider_profiles[0].blocked_field_path_list {
        let mut original: serde_json::Value = serde_json::from_slice(BEFORE).unwrap();
        let mut parent = &mut original;
        for key in &blocked_path[..blocked_path.len() - 1] {
            parent = &mut parent[key];
        }
        parent[blocked_path.last().unwrap()] =
            serde_json::json!({"private":"must-not-be-rendered"});
        let original = serde_json::to_vec(&original).unwrap();
        fs::write(&target, &original).unwrap();
        let selection = DirectProviderSelection {
            expected_cli_revision: None,
            tool_id: ToolId::ClaudeCode,
            provider_id: provider.provider_id,
            model_id: "fixture-selected-model".into(),
            expected_provider_revision: provider.revision,
            expected_binding_revision: None,
            expected_config_hash: filesystem::sha256_bytes(&original),
            companion_hash_list: Vec::new(),
        };
        let error = ProviderSwitchService::execute_with_contract(
            &database,
            &root.paths,
            &store,
            DirectProviderSwitchRequest {
                operation_id: Uuid::new_v4(),
                selection,
                confirm: true,
            },
            &contract,
            &target,
            "2.1.220",
        )
        .unwrap_err();
        assert!(matches!(error.code, ErrorCode::UnsupportedVersion));
        assert!(!error.message.contains("must-not-be-rendered"));
        assert_eq!(fs::read(&target).unwrap(), original);
        assert!(database.config_pending_target_paths().unwrap().is_empty());
    }
    fs::write(&target, BEFORE).unwrap();
    let selection = DirectProviderSelection {
        expected_cli_revision: None,
        tool_id: ToolId::ClaudeCode,
        provider_id: provider.provider_id,
        model_id: "fixture-selected-model".into(),
        expected_provider_revision: provider.revision,
        expected_binding_revision: None,
        expected_config_hash: filesystem::sha256_bytes(BEFORE),
        companion_hash_list: Vec::new(),
    };
    let preview = ProviderSwitchService::preview_with_contract(
        &database,
        &store,
        selection.clone(),
        &contract,
        &target,
        "2.1.220",
    )
    .unwrap();
    let encoded = serde_json::to_string(&preview).unwrap();
    assert!(!encoded.contains("public-fixture"));
    assert_eq!(preview.restart_required, Some(true));
    let receipt = ProviderSwitchService::execute_with_contract(
        &database,
        &root.paths,
        &store,
        DirectProviderSwitchRequest {
            operation_id: Uuid::new_v4(),
            selection,
            confirm: true,
        },
        &contract,
        &target,
        "2.1.220",
    )
    .unwrap();
    assert_eq!(receipt.status, "committed");
    let native: serde_json::Value = serde_json::from_slice(&fs::read(&target).unwrap()).unwrap();
    assert_eq!(
        native["env"]["ANTHROPIC_API_KEY"],
        "public-fixture-selected-key"
    );
    assert_eq!(native["env"]["ANTHROPIC_AUTH_TOKEN"], "");
    assert_eq!(native["env"]["ANTHROPIC_MODEL"], "fixture-selected-model");
    assert_eq!(native["env"]["USER_KEEP"], "retained");
    assert_eq!(native["model"], "old-top-level-model");
    assert_eq!(native["permissions"]["allow"], serde_json::json!(["Read"]));
    assert_eq!(native["unknownUserSetting"]["retained"], true);
    assert_eq!(
        database
            .tool_binding(&ToolId::ClaudeCode)
            .unwrap()
            .current_provider_id,
        Some(provider.provider_id)
    );
}

#[test]
fn claude_profile_requires_exact_version_and_rejects_overlapping_or_wrong_kind_guards() {
    let mut contract = contract();
    contract.verify_observed_version(Some("2.1.220")).unwrap();
    for version in [
        None,
        Some("2.1.219"),
        Some("2.1.296"),
        Some("2.1.220-custom"),
    ] {
        assert!(matches!(
            contract.verify_observed_version(version).unwrap_err().code,
            ErrorCode::UnsupportedVersion
        ));
    }
    contract.direct_provider_profiles[0]
        .blocked_field_path_list
        .push(vec!["env".into()]);
    assert!(
        contract.direct_provider_profiles[0]
            .validate(&contract)
            .is_err()
    );
    let mut contract = self::contract();
    contract.direct_provider_profiles[0]
        .empty_secret_path_list
        .push(vec!["env".into(), "ANTHROPIC_MODEL".into()]);
    assert!(
        contract.direct_provider_profiles[0]
            .validate(&contract)
            .is_err()
    );
}

#[cfg(windows)]
#[test]
#[ignore = "显式调用：由 verify-claude-native.mjs 创建隔离目录和随机测试凭据"]
fn windows_claude_production_switch_uses_native_keychain_and_isolated_config_directory() {
    use crate::application::{
        credential_input::CredentialInputStore, credential_service::CredentialService,
    };
    use crate::platform::credential::SystemCredentialStore;
    let root = std::path::PathBuf::from(
        std::env::var_os("AGENT_DOCK_CLAUDE_FIXTURE_ROOT").expect("由隔离验证脚本提供目录"),
    )
    .canonicalize()
    .unwrap();
    let workspace = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join(".playwright-mcp")
        .canonicalize()
        .unwrap();
    assert!(
        root.starts_with(&workspace)
            && root
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("claude-native-")
    );
    assert_eq!(
        std::path::PathBuf::from(std::env::var_os("CLAUDE_CONFIG_DIR").unwrap())
            .canonicalize()
            .unwrap(),
        root
    );
    let endpoint = std::env::var("AGENT_DOCK_CLAUDE_FIXTURE_ENDPOINT").unwrap();
    let url = reqwest::Url::parse(&endpoint).unwrap();
    assert_eq!(url.scheme(), "http");
    assert_eq!(url.host_str(), Some("127.0.0.1"));
    assert!(url.port().is_some_and(|port| port > 0));
    let key = zeroize::Zeroizing::new(std::env::var("AGENT_DOCK_CLAUDE_FIXTURE_KEY").unwrap());
    assert!(key.starts_with("agent-dock-fixture-"));
    struct NativeStore(Mutex<Vec<CredentialRef>>);
    impl CredentialStore for NativeStore {
        fn get(
            &self,
            reference: &CredentialRef,
        ) -> Result<Option<SecretValue>, crate::domain::CommandError> {
            SystemCredentialStore.get(reference)
        }
        fn set(
            &self,
            reference: &CredentialRef,
            secret: &SecretValue,
        ) -> Result<(), crate::domain::CommandError> {
            self.0.lock().unwrap().push(reference.clone());
            SystemCredentialStore.set(reference, secret)
        }
        fn delete(&self, reference: &CredentialRef) -> Result<(), crate::domain::CommandError> {
            SystemCredentialStore.delete(reference)
        }
    }
    impl Drop for NativeStore {
        fn drop(&mut self) {
            for reference in self.0.get_mut().unwrap().iter() {
                SystemCredentialStore
                    .delete(reference)
                    .expect("清理随机测试密钥");
            }
        }
    }
    let paths = AppPaths::from_root(root.join("agent-dock")).unwrap();
    let database = Database::open(&paths).unwrap();
    let store = NativeStore(Mutex::new(Vec::new()));
    let target = root.join("settings.json");
    assert_eq!(fs::read(&target).unwrap(), BEFORE);
    if std::env::var_os("AGENT_DOCK_CLAUDE_DUPLICATE_CHECK").is_some() {
        use crate::{application::tool_service::ToolService, domain::*};
        assert!(crate::platform::cli::version_for_tool(&ToolId::ClaudeCode).is_none());
        let snapshot = ToolService::read_config(&database, &paths, ToolId::ClaudeCode).unwrap();
        assert!(snapshot.read_only);
        let patch_list = vec![ToolConfigFieldPatch {
            key_path: vec!["env".into(), "ANTHROPIC_MODEL".into()],
            value: Some("must-not-publish".into()),
        }];
        assert!(
            ToolService::preview_config(
                &database,
                &paths,
                ToolConfigPreviewRequest {
                    expected_cli_revision: None,
                    tool_id: ToolId::ClaudeCode,
                    expected_config_hash: snapshot.config_hash.clone(),
                    patch_list: patch_list.clone(),
                }
            )
            .unwrap()
            .read_only
        );
        let error = ToolService::publish_config(
            &database,
            &paths,
            &store,
            ToolConfigPublishRequest {
                expected_cli_revision: None,
                operation_id: Uuid::new_v4(),
                tool_id: ToolId::ClaudeCode,
                mode: ToolMode::Direct,
                expected_config_hash: snapshot.config_hash.clone(),
                patch_list,
                confirm: true,
            },
        )
        .unwrap_err();
        assert!(matches!(error.code, ErrorCode::UnsupportedVersion));
        let error = ProviderSwitchService::preview(
            &database,
            &paths,
            &store,
            DirectProviderSelection {
                expected_cli_revision: None,
                tool_id: ToolId::ClaudeCode,
                provider_id: Uuid::new_v4(),
                model_id: "must-not-publish".into(),
                expected_provider_revision: 1,
                expected_binding_revision: None,
                expected_config_hash: snapshot.config_hash,
                companion_hash_list: Vec::new(),
            },
        )
        .unwrap_err();
        assert!(matches!(error.code, ErrorCode::UnsupportedVersion));
        assert_eq!(fs::read(&target).unwrap(), BEFORE);
        assert!(database.config_pending_target_paths().unwrap().is_empty());
        assert!(store.0.lock().unwrap().is_empty());
        fs::write(root.join("duplicate-report.json"), r#"{"readOnly":true,"directRejected":true,"genericPublishRejected":true,"targetUnchanged":true,"pendingCount":0}"#).unwrap();
        return;
    }
    let mut request = create_request("原生 CLI 隔离投影");
    request.patch.base_url = endpoint;
    request.patch.protocol = Protocol::AnthropicMessages;
    request.patch.auth_type = AuthType::ApiKey;
    request.patch.models = vec!["agent-dock-native-fixture-model".into()];
    let provider = ProviderService::save(&database, &request).unwrap();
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
        tool_id: ToolId::ClaudeCode,
        provider_id: provider.provider_id,
        model_id: "agent-dock-native-fixture-model".into(),
        expected_provider_revision: saved.revision,
        expected_binding_revision: None,
        expected_config_hash: filesystem::sha256_bytes(BEFORE),
        companion_hash_list: Vec::new(),
    };
    let preview =
        ProviderSwitchService::preview(&database, &paths, &store, selection.clone()).unwrap();
    assert_eq!(preview.observed_version, "2.1.220");
    assert!(
        !serde_json::to_string(&preview)
            .unwrap()
            .contains(key.as_str())
    );
    let receipt = ProviderSwitchService::execute(
        &database,
        &paths,
        &store,
        DirectProviderSwitchRequest {
            operation_id: Uuid::new_v4(),
            selection,
            confirm: true,
        },
    )
    .unwrap();
    assert_eq!(receipt.status, "committed");
    assert!(database.config_pending_target_paths().unwrap().is_empty());
    assert_eq!(
        database
            .tool_binding(&ToolId::ClaudeCode)
            .unwrap()
            .current_provider_id,
        Some(provider.provider_id)
    );
    let binding = database
        .credential_refs(provider.provider_id)
        .unwrap()
        .remove(0);
    assert_eq!(
        store.get(&binding.reference).unwrap().unwrap().bytes(),
        key.as_bytes()
    );
    let restored_count = fs::read_dir(&paths.encrypted_backup_dir).unwrap().count();
    assert!(restored_count >= 2);
    for file in fs::read_dir(&paths.encrypted_backup_dir).unwrap() {
        let bytes = fs::read(file.unwrap().path()).unwrap();
        assert!(bytes.starts_with(b"ADBK"));
        assert!(
            !bytes
                .windows(key.len())
                .any(|window| window == key.as_bytes())
        );
    }
    let backup_list = {
        let connection = database.connection.lock().unwrap();
        let mut statement = connection
            .prepare(
                "SELECT id,keychain_ref_json FROM backup_records WHERE storage_format='encrypted'",
            )
            .unwrap();
        statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
    };
    assert_eq!(backup_list.len(), restored_count);
    for (backup_id, encoded_reference) in &backup_list {
        let reference: CredentialRef = serde_json::from_str(encoded_reference).unwrap();
        let envelope =
            fs::read(paths.encrypted_backup_path(Uuid::parse_str(backup_id).unwrap())).unwrap();
        let restored =
            crate::platform::backup::decrypt_with_keychain(&store, &reference, &envelope).unwrap();
        assert_eq!(restored.content.bytes(), BEFORE);
    }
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
    let source = fs::read(&target).unwrap();
    let native: serde_json::Value = serde_json::from_slice(&source).unwrap();
    assert_eq!(native["env"]["ANTHROPIC_API_KEY"], key.as_str());
    assert_eq!(native["env"]["ANTHROPIC_AUTH_TOKEN"], "");
    let reference_list = store.0.lock().unwrap().clone();
    drop(store);
    for reference in &reference_list {
        assert!(SystemCredentialStore.get(reference).unwrap().is_none());
    }
    fs::write(root.join("projection-report.json"), serde_json::to_vec(&serde_json::json!({"status":receipt.status,"observedVersion":preview.observed_version,"encryptedBackupCount":restored_count,"backupPlaintextMatches":true,"databaseContainsKey":false,"nativeCredentialMatched":true,"testCredentialCleanupVerified":true,"pendingCount":0})).unwrap()).unwrap();
}
