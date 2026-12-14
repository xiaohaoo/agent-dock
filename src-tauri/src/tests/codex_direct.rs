use super::{MemoryCredentialStore, TestRoot, create_request};
use crate::{
    application::{
        provider_service::ProviderService, provider_switch_service::ProviderSwitchService,
    },
    config::{contract::ToolContract, provider_projection::ProviderProjection},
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

const BEFORE: &str = include_str!("../../tests/fixtures/codex/0.162.1/config-before.toml");

fn contract() -> ToolContract {
    ToolContract::parse(include_str!("../../contracts/tools/codex.toml")).unwrap()
}

#[test]
fn codex_direct_preserves_other_providers_comments_and_rejects_auth_conflicts_before_pending() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    let mut request = create_request("Codex 原生契约");
    request.patch.protocol = Protocol::OpenaiResponses;
    request.patch.auth_type = AuthType::ApiKey;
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
    let target = root.root.join("config.toml");
    let contract = contract();
    let mut without_dock: toml_edit::DocumentMut = BEFORE.parse().unwrap();
    without_dock["model_providers"]
        .as_table_mut()
        .unwrap()
        .remove("agent_dock");
    let key = store.get(&reference).unwrap().unwrap();
    let projection =
        ProviderProjection::new(&contract, &provider, "fixture-selected-model", &key).unwrap();
    let initialized = projection
        .merge(without_dock.to_string().as_bytes())
        .unwrap();
    let initialized_native: serde_json::Value =
        toml_edit::de::from_str(std::str::from_utf8(initialized.bytes()).unwrap()).unwrap();
    assert_eq!(initialized_native["model_provider"], "agent_dock");
    assert_eq!(
        initialized_native["model_providers"]["agent_dock"]["wire_api"],
        "responses"
    );
    assert_eq!(
        projection.merge(initialized.bytes()).unwrap().bytes(),
        initialized.bytes()
    );
    for blocked_path in &contract.direct_provider_profiles[0].blocked_field_path_list {
        for blocked_value in [
            toml_edit::value("must-not-be-rendered"),
            toml_edit::value(false),
            toml_edit::Item::Table(toml_edit::Table::new()),
        ] {
            let mut document: toml_edit::DocumentMut = BEFORE.parse().unwrap();
            let mut parent = document.as_table_mut();
            for key in &blocked_path[..blocked_path.len() - 1] {
                parent = parent[key].as_table_mut().unwrap();
            }
            parent.insert(blocked_path.last().unwrap(), blocked_value);
            let original = document.to_string();
            fs::write(&target, &original).unwrap();
            let selection = DirectProviderSelection {
                expected_cli_revision: None,
                tool_id: ToolId::Codex,
                provider_id: provider.provider_id,
                model_id: "fixture-selected-model".into(),
                expected_provider_revision: provider.revision,
                expected_binding_revision: None,
                expected_config_hash: filesystem::sha256_bytes(original.as_bytes()),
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
                "0.162.1",
            )
            .unwrap_err();
            assert!(matches!(error.code, ErrorCode::UnsupportedVersion));
            assert!(!error.message.contains("must-not-be-rendered"));
            assert_eq!(fs::read_to_string(&target).unwrap(), original);
            assert!(database.config_pending_target_paths().unwrap().is_empty());
        }
    }
    fs::write(&target, BEFORE).unwrap();
    let selection = DirectProviderSelection {
        expected_cli_revision: None,
        tool_id: ToolId::Codex,
        provider_id: provider.provider_id,
        model_id: "fixture-selected-model".into(),
        expected_provider_revision: provider.revision,
        expected_binding_revision: None,
        expected_config_hash: filesystem::sha256_bytes(BEFORE.as_bytes()),
        companion_hash_list: Vec::new(),
    };
    let preview = ProviderSwitchService::preview_with_contract(
        &database,
        &store,
        selection.clone(),
        &contract,
        &target,
        "0.162.1",
    )
    .unwrap();
    let encoded = serde_json::to_string(&preview).unwrap();
    assert!(!encoded.contains("public-fixture"));
    assert_eq!(preview.diff_list.len(), 6);
    assert_eq!(
        preview
            .diff_list
            .iter()
            .filter(|field| field.redacted)
            .count(),
        1
    );
    assert_eq!(preview.restart_required, Some(true));
    let request = DirectProviderSwitchRequest {
        operation_id: Uuid::new_v4(),
        selection,
        confirm: true,
    };
    let receipt = ProviderSwitchService::execute_with_contract(
        &database,
        &root.paths,
        &store,
        request.clone(),
        &contract,
        &target,
        "0.162.1",
    )
    .unwrap();
    assert_eq!(receipt.status, "committed");
    let source = fs::read_to_string(&target).unwrap();
    let native: serde_json::Value = toml_edit::de::from_str(&source).unwrap();
    let original: serde_json::Value = toml_edit::de::from_str(BEFORE).unwrap();
    assert!(source.starts_with("# 保留原有用户注释"));
    assert!(source.contains("'model' = \"fixture-selected-model\" # 用户默认模型"));
    assert_eq!(native["model_provider"], "agent_dock");
    assert_eq!(native["model"], "fixture-selected-model");
    assert_eq!(
        native["model_providers"]["agent_dock"]["experimental_bearer_token"],
        "public-fixture-selected-key"
    );
    assert_eq!(
        native["model_providers"]["agent_dock"]["wire_api"],
        "responses"
    );
    assert_eq!(
        native["model_providers"]["previous"],
        original["model_providers"]["previous"]
    );
    assert_eq!(native["features"], original["features"]);
    assert_eq!(native["approval_policy"], original["approval_policy"]);
    assert_eq!(
        native["model_providers"]["agent_dock"]["stream_idle_timeout_ms"],
        300000
    );
    assert_eq!(
        database
            .tool_binding(&ToolId::Codex)
            .unwrap()
            .current_provider_id,
        Some(provider.provider_id)
    );
    // 历史收据重放不覆盖用户后来的配置。
    fs::write(&target, format!("{source}\n# 用户后来修改\n")).unwrap();
    ProviderSwitchService::execute_with_contract(
        &database,
        &root.paths,
        &store,
        request,
        &contract,
        &target,
        "0.162.1",
    )
    .unwrap();
    assert!(
        fs::read_to_string(&target)
            .unwrap()
            .ends_with("# 用户后来修改\n")
    );
}

#[test]
fn codex_direct_requires_exact_version_and_responses_protocol() {
    let contract = contract();
    contract.verify_observed_version(Some("0.162.1")).unwrap();
    for version in [
        None,
        Some("0.162.0"),
        Some("0.162.2"),
        Some("0.162.1-custom"),
    ] {
        assert!(matches!(
            contract.verify_observed_version(version).unwrap_err().code,
            ErrorCode::UnsupportedVersion
        ));
    }
    for (path, value) in [
        (vec!["model_provider"], Some("openai")),
        (
            vec!["model_providers", "agent_dock", "wire_api"],
            Some("chat"),
        ),
        (vec!["model_providers", "agent_dock", "wire_api"], None),
        (
            vec!["model_providers", "agent_dock", "experimental_bearer_token"],
            Some("must-not-persist"),
        ),
    ] {
        let error = crate::config::writer::merge_managed_fields(
            &contract,
            BEFORE.as_bytes(),
            &[crate::config::writer::ConfigFieldPatch {
                key_path: path.into_iter().map(str::to_owned).collect(),
                value: value.map(str::to_owned),
            }],
        )
        .unwrap_err();
        assert!(matches!(error.code, ErrorCode::UnsupportedVersion));
    }
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let mut request = create_request("不支持的 Codex 协议");
    request.patch.auth_type = AuthType::ApiKey;
    request.patch.protocol = Protocol::OpenaiChat;
    request.patch.models = vec!["fixture-model".into()];
    let provider = ProviderService::save(&database, &request).unwrap();
    assert!(matches!(
        ProviderProjection::profile(&contract, &provider, "fixture-model")
            .unwrap_err()
            .code,
        ErrorCode::UnsupportedVersion
    ));
}

#[cfg(windows)]
#[test]
#[ignore = "显式调用：由 verify-codex-native.mjs 创建隔离目录和随机测试凭据"]
fn windows_codex_production_switch_uses_native_keychain_and_isolated_config_directory() {
    use crate::{
        application::{
            credential_input::CredentialInputStore, credential_service::CredentialService,
            tool_service::ToolService,
        },
        domain::{
            ToolConfigFieldPatch, ToolConfigPreviewRequest, ToolConfigPublishRequest, ToolMode,
        },
        platform::{backup::decrypt_with_keychain, credential::SystemCredentialStore},
    };
    let root = std::path::PathBuf::from(
        std::env::var_os("AGENT_DOCK_CODEX_FIXTURE_ROOT").expect("由隔离验证脚本提供目录"),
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
                .starts_with("codex-native-")
    );
    assert_eq!(
        std::path::PathBuf::from(std::env::var_os("CODEX_HOME").unwrap())
            .canonicalize()
            .unwrap(),
        root
    );
    let endpoint = std::env::var("AGENT_DOCK_CODEX_FIXTURE_ENDPOINT").unwrap();
    let url = reqwest::Url::parse(&endpoint).unwrap();
    assert_eq!(url.scheme(), "http");
    assert_eq!(url.host_str(), Some("127.0.0.1"));
    assert!(url.port().is_some_and(|port| port > 0));
    assert_eq!(url.path(), "/v1");
    let key = zeroize::Zeroizing::new(std::env::var("AGENT_DOCK_CODEX_FIXTURE_KEY").unwrap());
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
    let database = std::sync::Arc::new(Database::open(&paths).unwrap());
    let store = NativeStore(Mutex::new(Vec::new()));
    let managed_source =
        std::env::var_os("AGENT_DOCK_CODEX_MANAGED_SOURCE").map(std::path::PathBuf::from);
    if let Some(source) = &managed_source {
        use crate::{
            application::cli_activation_service::CliActivationService,
            domain::{cli_activation::*, cli_artifact::*},
            platform::cli_artifact::CliArtifactWorkspace,
        };
        use std::io::Read;
        let release =
            CodexWindowsRelease::parse(&fs::read(root.join("official-release.json")).unwrap())
                .unwrap();
        assert_eq!(release.version, "0.162.1");
        tauri::async_runtime::block_on(async {
            let id = Uuid::new_v4();
            database.begin_cli_artifacts(id, &release).unwrap();
            let workspace = CliArtifactWorkspace::open(&paths, id, &release.artifact_list).unwrap();
            for artifact in &release.artifact_list {
                let path = source
                    .join(if artifact.kind == CliArtifactKind::Codex {
                        "bin"
                    } else {
                        "codex-resources"
                    })
                    .join(artifact.kind.file_name());
                let mut input = fs::File::open(path).unwrap().take(artifact.size + 1);
                let mut writer = workspace.begin(artifact, id).unwrap();
                let mut byte_array = vec![0_u8; 64 * 1024];
                loop {
                    let count = input.read(&mut byte_array).unwrap();
                    if count == 0 {
                        break;
                    }
                    writer.append(&byte_array[..count]).await.unwrap();
                }
                writer.finish().await.unwrap();
            }
            drop(workspace);
            database.finish_cli_artifacts(id, &Ok(())).unwrap();
            CliActivationService::activate(
                database.clone(),
                &paths,
                &CliActivationRequest {
                    operation_id: Uuid::new_v4(),
                    expected_revision: 0,
                    confirm: true,
                    action: CliActivationAction::Activate {
                        artifact_operation_id: id,
                    },
                },
            )
            .await
            .unwrap();
        });
        let detection_list = ToolService::detect(&database, &paths).unwrap();
        let detection = detection_list
            .iter()
            .find(|item| item.tool_id == ToolId::Codex)
            .unwrap();
        assert_eq!(detection.version.as_deref(), Some("0.162.1"));
        assert_eq!(detection.version_source.as_deref(), Some("agent_dock"));
        assert_eq!(
            detection.capability_state,
            crate::domain::CapabilityState::Verified
        );
        let read = ToolService::read_config(&database, &paths, ToolId::Codex).unwrap();
        assert!(!read.read_only);
        assert_eq!(read.cli_revision, Some(1));
    }
    let target = root.join("config.toml");
    assert_eq!(fs::read_to_string(&target).unwrap(), BEFORE);
    if std::env::var_os("AGENT_DOCK_CODEX_DUPLICATE_CHECK").is_some() {
        assert!(crate::platform::cli::version_for_tool(&ToolId::Codex).is_none());
        let snapshot = ToolService::read_config(&database, &paths, ToolId::Codex).unwrap();
        assert!(snapshot.read_only);
        let patch_list = vec![ToolConfigFieldPatch {
            key_path: vec!["model".into()],
            value: Some("must-not-publish".into()),
        }];
        assert!(
            ToolService::preview_config(
                &database,
                &paths,
                ToolConfigPreviewRequest {
                    expected_cli_revision: None,
                    tool_id: ToolId::Codex,
                    expected_config_hash: snapshot.config_hash.clone(),
                    patch_list: patch_list.clone()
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
                tool_id: ToolId::Codex,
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
                tool_id: ToolId::Codex,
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
        assert_eq!(fs::read_to_string(&target).unwrap(), BEFORE);
        assert!(database.config_pending_target_paths().unwrap().is_empty());
        assert!(store.0.lock().unwrap().is_empty());
        fs::write(root.join("duplicate-report.json"), r#"{"readOnly":true,"directRejected":true,"genericPublishRejected":true,"targetUnchanged":true,"pendingCount":0}"#).unwrap();
        return;
    }
    let mut request = create_request("原生 Codex 隔离投影");
    request.patch.base_url = endpoint;
    request.patch.protocol = Protocol::OpenaiResponses;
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
        tool_id: ToolId::Codex,
        provider_id: provider.provider_id,
        model_id: "agent-dock-native-fixture-model".into(),
        expected_provider_revision: saved.revision,
        expected_binding_revision: None,
        expected_config_hash: filesystem::sha256_bytes(BEFORE.as_bytes()),
        companion_hash_list: Vec::new(),
    };
    let mut preview =
        ProviderSwitchService::preview(&database, &paths, &store, selection.clone()).unwrap();
    assert_eq!(preview.observed_version, "0.162.1");
    if managed_source.is_some() {
        assert_eq!(preview.selection.expected_cli_revision, Some(1));
        let helper = paths
            .config_dir
            .join("cli/staging")
            .join(
                database
                    .cli_selection()
                    .unwrap()
                    .selection
                    .unwrap()
                    .artifact_operation_id
                    .to_string(),
            )
            .join("codex-command-runner.exe");
        let parked = root.join("held-managed-helper.exe");
        fs::rename(&helper, &parked).unwrap();
        assert!(
            ToolService::read_config(&database, &paths, ToolId::Codex)
                .unwrap()
                .read_only
        );
        assert!(
            ProviderSwitchService::preview(&database, &paths, &store, selection.clone()).is_err()
        );
        assert!(
            ProviderSwitchService::execute(
                &database,
                &paths,
                &store,
                DirectProviderSwitchRequest {
                    operation_id: Uuid::new_v4(),
                    selection: preview.selection.clone(),
                    confirm: true
                }
            )
            .is_err()
        );
        fs::rename(&parked, &helper).unwrap();
        database
            .connection
            .lock()
            .unwrap()
            .execute(
                "UPDATE settings SET revision=revision+1 WHERE key='cli.codex.windows.selection'",
                [],
            )
            .unwrap();
        for expected in [Some(1), None] {
            let mut stale = preview.selection.clone();
            stale.expected_cli_revision = expected;
            assert!(matches!(
                ProviderSwitchService::execute(
                    &database,
                    &paths,
                    &store,
                    DirectProviderSwitchRequest {
                        operation_id: Uuid::new_v4(),
                        selection: stale,
                        confirm: true
                    }
                )
                .unwrap_err()
                .code,
                ErrorCode::Conflict
            ));
        }
        assert_eq!(fs::read_to_string(&target).unwrap(), BEFORE);
        let count: u64 = database
            .connection
            .lock()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM backup_records WHERE backup_type IN ('tool_first_write','tool_takeover','operation_rollback')", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 0);
        assert!(database.config_pending_target_paths().unwrap().is_empty());
        preview =
            ProviderSwitchService::preview(&database, &paths, &store, selection.clone()).unwrap();
        assert_eq!(preview.selection.expected_cli_revision, Some(2));
    }
    assert!(
        !serde_json::to_string(&preview)
            .unwrap()
            .contains(key.as_str())
    );
    let switch_request = DirectProviderSwitchRequest {
        operation_id: Uuid::new_v4(),
        selection: preview.selection.clone(),
        confirm: true,
    };
    let receipt =
        ProviderSwitchService::execute(&database, &paths, &store, switch_request.clone()).unwrap();
    assert_eq!(receipt.status, "committed");
    assert!(database.config_pending_target_paths().unwrap().is_empty());
    assert_eq!(
        database
            .tool_binding(&ToolId::Codex)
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
    if managed_source.is_some() {
        for model in [
            "temporary-managed-generic-model",
            "agent-dock-native-fixture-model",
        ] {
            let read = ToolService::read_config(&database, &paths, ToolId::Codex).unwrap();
            let patch_list = vec![ToolConfigFieldPatch {
                key_path: vec!["model".into()],
                value: Some(model.into()),
            }];
            let generic_preview = ToolService::preview_config(
                &database,
                &paths,
                ToolConfigPreviewRequest {
                    tool_id: ToolId::Codex,
                    expected_config_hash: read.config_hash.clone(),
                    expected_cli_revision: read.cli_revision,
                    patch_list: patch_list.clone(),
                },
            )
            .unwrap();
            assert!(!generic_preview.read_only);
            let mut generic = ToolConfigPublishRequest {
                operation_id: Uuid::new_v4(),
                tool_id: ToolId::Codex,
                mode: ToolMode::Direct,
                expected_config_hash: read.config_hash,
                expected_cli_revision: Some(1),
                patch_list,
                confirm: true,
            };
            assert!(matches!(
                ToolService::publish_config(&database, &paths, &store, generic.clone())
                    .unwrap_err()
                    .code,
                ErrorCode::Conflict
            ));
            generic.expected_cli_revision = generic_preview.cli_revision;
            assert_eq!(
                ToolService::publish_config(&database, &paths, &store, generic)
                    .unwrap()
                    .status,
                "committed"
            );
        }
        database
            .connection
            .lock()
            .unwrap()
            .execute(
                "UPDATE settings SET revision=revision+1 WHERE key='cli.codex.windows.selection'",
                [],
            )
            .unwrap();
        let before_replay = fs::read(&target).unwrap();
        assert_eq!(
            ProviderSwitchService::execute(&database, &paths, &store, switch_request)
                .unwrap()
                .status,
            "committed"
        );
        assert_eq!(fs::read(&target).unwrap(), before_replay);
        assert!(!root.join("external-executed.txt").exists());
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
    assert_eq!(
        backup_list.len(),
        if managed_source.is_some() { 4 } else { 2 }
    );
    let mut original_backup_count = 0;
    for (backup_id, encoded_reference) in &backup_list {
        let reference: CredentialRef = serde_json::from_str(encoded_reference).unwrap();
        let envelope =
            fs::read(paths.encrypted_backup_path(Uuid::parse_str(backup_id).unwrap())).unwrap();
        assert!(envelope.starts_with(b"ADBK"));
        assert!(
            !envelope
                .windows(key.len())
                .any(|window| window == key.as_bytes())
        );
        let restored = decrypt_with_keychain(&store, &reference, &envelope).unwrap();
        if restored.content.bytes() == BEFORE.as_bytes() {
            original_backup_count += 1;
        } else {
            assert!(managed_source.is_some());
            let decoded: serde_json::Value =
                toml_edit::de::from_str(std::str::from_utf8(restored.content.bytes()).unwrap())
                    .unwrap();
            assert_eq!(
                decoded["model_providers"]["agent_dock"]["experimental_bearer_token"],
                key.as_str()
            );
        }
    }
    assert_eq!(original_backup_count, 2);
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
    let source = fs::read_to_string(&target).unwrap();
    let native: serde_json::Value = toml_edit::de::from_str(&source).unwrap();
    let original: serde_json::Value = toml_edit::de::from_str(BEFORE).unwrap();
    assert_eq!(
        native["model_providers"]["agent_dock"]["experimental_bearer_token"],
        key.as_str()
    );
    assert_eq!(
        native["model_providers"]["previous"],
        original["model_providers"]["previous"]
    );
    let reference_list = store.0.lock().unwrap().clone();
    drop(store);
    for reference in &reference_list {
        assert!(SystemCredentialStore.get(reference).unwrap().is_none());
    }
    let managed_executable = database
        .cli_selection()
        .unwrap()
        .selection
        .map(|selection| {
            paths
                .config_dir
                .join("cli/staging")
                .join(selection.artifact_operation_id.to_string())
                .join("codex.exe")
        });
    fs::write(root.join("projection-report.json"), serde_json::to_vec(&serde_json::json!({"status":receipt.status,"observedVersion":preview.observed_version,"encryptedBackupCount":backup_list.len(),"backupPlaintextMatches":true,"databaseContainsKey":false,"nativeCredentialMatched":true,"otherProviderPreserved":true,"testCredentialCleanupVerified":true,"pendingCount":0,"managedExecutable":managed_executable,"expectedCliRevision":preview.selection.expected_cli_revision,"managedGenericPublishCount":if managed_source.is_some(){2}else{0},"staleAndMissingCliRevisionRejected":managed_source.is_some(),"historyReplayPreservesFiles":managed_source.is_some()})).unwrap()).unwrap();
}
