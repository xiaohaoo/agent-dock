use super::*;
use crate::{
    application::{
        mcp_native_import_service::NativeMcpImporter, mcp_tool_sync_service::McpToolSyncService,
        tool_service::ToolService,
    },
    config::contract::ToolContract,
    domain::mcp::{McpSetEnabledRequest, McpView, native::NativeMcpImportRequest, tool_sync::*},
};
use serde_json::{Value, json};

const ORIGINAL: &[u8] = br#"{"security":{"auth":{"selectedType":"oauth-personal"}},"mcpServers":{"user-owned":{"type":"http","url":"http://127.0.0.1:9/user"}},"unknown":{"preserve":[true,1]}}"#;
const PAYLOAD: &[u8] = br#"{"mcpServers":{"http":{"type":"http","url":"http://127.0.0.1:9/http","headers":{"X-Fixture":"synthetic-gemini-http-secret"}},"sse":{"type":"sse","url":"http://127.0.0.1:9/sse","headers":{"X-Fixture":"synthetic-gemini-sse-secret"}}}}"#;

fn contract() -> ToolContract {
    ToolContract::parse(include_str!("../../contracts/tools/gemini_cli.toml")).unwrap()
}
fn import(
    database: &Database,
    store: &dyn CredentialStore,
    payload: &[u8],
    enabled: bool,
) -> Vec<McpView> {
    let importer = NativeMcpImporter::default();
    let preview = importer.preview(database, store, payload).unwrap();
    let receipt = importer
        .execute(
            database,
            store,
            &NativeMcpImportRequest {
                operation_id: Uuid::new_v4(),
                preview_id: preview.preview_id,
                candidate_id_list: preview
                    .candidate_list
                    .iter()
                    .map(|entry| entry.candidate_id)
                    .collect(),
                confirm: true,
            },
        )
        .unwrap();
    receipt
        .imported_id_list
        .into_iter()
        .map(|id| {
            let item = database.get_mcp(id).unwrap();
            McpService::save(
                database,
                store,
                &McpWriteRequest {
                    operation_id: Uuid::new_v4(),
                    mcp_id: Some(id),
                    expected_revision: item.revision,
                    name: item.name,
                    description: item.description,
                    config: item.config,
                    binding_patch_list: vec![McpBindingPatch {
                        tool_id: ToolId::GeminiCli,
                        enabled,
                        expected_revision: 0,
                    }],
                    confirm: true,
                },
            )
            .unwrap()
        })
        .collect()
}
fn selection(item: &McpView) -> McpToolSyncSelection {
    McpToolSyncSelection {
        mcp_id: item.mcp_id,
        tool_id: ToolId::GeminiCli,
        expected_mcp_revision: item.revision,
        expected_binding_revision: item
            .binding_list
            .iter()
            .find(|entry| entry.tool_id == ToolId::GeminiCli)
            .unwrap()
            .revision,
    }
}
fn batch_selection(item_list: &[McpView], enabled: bool) -> McpToolBatchSelection {
    McpToolBatchSelection {
        tool_id: ToolId::GeminiCli,
        item_list: item_list
            .iter()
            .map(|item| {
                let selected = selection(item);
                McpToolBatchItem {
                    mcp_id: selected.mcp_id,
                    expected_mcp_revision: selected.expected_mcp_revision,
                    expected_binding_revision: selected.expected_binding_revision,
                    enabled,
                }
            })
            .collect(),
    }
}
fn batch_request(
    database: &Database,
    store: &dyn CredentialStore,
    item_list: &[McpView],
    target: &std::path::Path,
    enabled: bool,
) -> McpToolBatchRequest {
    let preview = McpToolSyncService::batch_preview_at(
        database,
        store,
        batch_selection(item_list, enabled),
        &contract(),
        target,
        "0.64.0",
    )
    .unwrap();
    assert!(
        preview
            .item_list
            .iter()
            .all(|entry| entry.path_id == "gemini_cli.auth_settings")
    );
    McpToolBatchRequest {
        operation_id: Uuid::new_v4(),
        selection: preview.selection,
        expected_config_hash: preview.config_hash,
        expected_cli_revision: None,
        confirm: true,
    }
}
fn publish_batch(
    database: &Database,
    paths: &AppPaths,
    store: &dyn CredentialStore,
    request: &McpToolBatchRequest,
    target: &std::path::Path,
) -> Result<OperationAccepted, CommandError> {
    McpToolSyncService::batch_execute_at(
        database,
        paths,
        store,
        request,
        &contract(),
        target,
        "0.64.0",
        None,
    )
}

#[test]
fn gemini_mcp_batch_and_single_sync_preserve_auth_user_nodes_and_replay_without_secrets() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    let item_list = import(&database, &store, PAYLOAD, false);
    let target = root.root.join("settings.json");
    fs::write(&target, ORIGINAL).unwrap();
    let request = batch_request(&database, &store, &item_list, &target, true);
    assert_eq!(
        publish_batch(&database, &root.paths, &store, &request, &target)
            .unwrap()
            .status,
        "committed"
    );
    let after = fs::read(&target).unwrap();
    assert_eq!(
        publish_batch(&database, &root.paths, &store, &request, &target)
            .unwrap()
            .status,
        "committed"
    );
    assert_eq!(fs::read(&target).unwrap(), after);
    let content: Value = serde_json::from_slice(&after).unwrap();
    let original: Value = serde_json::from_slice(ORIGINAL).unwrap();
    for field in ["security", "unknown"] {
        assert_eq!(content[field], original[field]);
    }
    assert_eq!(
        content["mcpServers"]["user-owned"],
        original["mcpServers"]["user-owned"]
    );
    assert_eq!(content["mcpServers"].as_object().unwrap().len(), 3);
    for item in &item_list {
        let latest = database.get_mcp(item.mcp_id).unwrap();
        let selected = selection(&latest);
        assert!(latest.binding_list[0].enabled);
        let disabled = McpService::set_enabled(
            &database,
            &McpSetEnabledRequest {
                operation_id: Uuid::new_v4(),
                mcp_id: item.mcp_id,
                tool_id: ToolId::GeminiCli,
                expected_revision: selected.expected_binding_revision,
                enabled: false,
                confirm: true,
            },
        )
        .unwrap();
        let preview = McpToolSyncService::preview_at(
            &database,
            &store,
            selection(&disabled),
            &contract(),
            &target,
            "0.64.0",
        )
        .unwrap();
        assert_eq!(preview.action, "remove");
        assert_eq!(preview.path_id, "gemini_cli.auth_settings");
        let single = McpToolSyncRequest {
            operation_id: Uuid::new_v4(),
            selection: preview.selection,
            expected_config_hash: preview.config_hash,
            expected_cli_revision: None,
            confirm: true,
        };
        McpToolSyncService::execute_at(
            &database,
            &root.paths,
            &store,
            &single,
            &contract(),
            &target,
            "0.64.0",
            None,
        )
        .unwrap();
        let status = database
            .mcp_tool_operation_status(single.operation_id, &ToolId::GeminiCli, Some(item.mcp_id))
            .unwrap();
        assert!(matches!(
            status.status,
            crate::domain::operation::OperationStatus::Committed
        ));
        assert!(
            database
                .mcp_tool_operation_status(
                    single.operation_id,
                    &ToolId::ClaudeCode,
                    Some(item.mcp_id)
                )
                .is_err()
        );
        assert!(
            database
                .mcp_tool_operation_status(single.operation_id, &ToolId::GeminiCli, None)
                .is_err()
        );
        assert!(
            database
                .mcp_tool_operation_status(
                    single.operation_id,
                    &ToolId::GeminiCli,
                    Some(Uuid::new_v4())
                )
                .is_err()
        );
    }
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(&target).unwrap()).unwrap(),
        original
    );
    assert!(matches!(
        database
            .mcp_tool_operation_status(request.operation_id, &ToolId::GeminiCli, None)
            .unwrap()
            .status,
        crate::domain::operation::OperationStatus::Committed
    ));
    assert!(
        database
            .mcp_tool_operation_status(request.operation_id, &ToolId::ClaudeCode, None)
            .is_err()
    );
    assert!(
        database
            .mcp_tool_operation_status(
                request.operation_id,
                &ToolId::GeminiCli,
                Some(item_list[0].mcp_id)
            )
            .is_err()
    );
    let connection = database.connection.lock().unwrap();
    let cursor_list: String = connection
        .query_row(
            "SELECT json_group_array(cursor_json) FROM operations",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(!cursor_list.contains("synthetic-gemini-"));
    let snapshot: String = connection
        .query_row(
            "SELECT file_hash FROM tool_snapshots WHERE tool_id='gemini_cli'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        snapshot,
        crate::platform::filesystem::sha256_file(&target).unwrap()
    );
    drop(connection);
    assert!(
        database
            .list_pending_config_operations()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn gemini_mcp_reuses_auth_first_write_without_duplicate_backup_or_claude_leakage() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    let target = root.root.join("settings.json");
    fs::write(&target, ORIGINAL).unwrap();
    use crate::application::provider_switch_service::ProviderSwitchService;
    use crate::domain::{credential::CredentialRef, provider_switch::*};
    let mut create = create_request("Gemini MCP 首写复用");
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
        .set(
            &reference,
            &SecretValue::new(b"synthetic-gemini-auth-first-key".to_vec()),
        )
        .unwrap();
    database.connection.lock().unwrap().execute("INSERT INTO provider_credentials(provider_id,credential_kind,slot,keychain_service,keychain_account,updated_at) VALUES(?1,'api_key','',?2,?3,0)", rusqlite::params![provider.provider_id.to_string(), reference.service, reference.account]).unwrap();
    let env_target = root.root.join(".env");
    fs::write(&env_target, b"KEEP=1\n").unwrap();
    let preview = ProviderSwitchService::preview_with_contract(
        &database,
        &store,
        DirectProviderSelection {
            tool_id: ToolId::GeminiCli,
            provider_id: provider.provider_id,
            model_id: "gemini-2.5-flash".into(),
            expected_provider_revision: provider.revision,
            expected_binding_revision: None,
            expected_config_hash: crate::platform::filesystem::sha256_file(&env_target).unwrap(),
            expected_cli_revision: None,
            companion_hash_list: vec![],
        },
        &contract(),
        &env_target,
        "0.64.0",
    )
    .unwrap();
    ProviderSwitchService::execute_with_contract(
        &database,
        &root.paths,
        &store,
        DirectProviderSwitchRequest {
            operation_id: Uuid::new_v4(),
            selection: preview.selection,
            confirm: true,
        },
        &contract(),
        &env_target,
        "0.64.0",
    )
    .unwrap();
    let first = database
        .mcp_sync_first_restore_point(&ToolId::GeminiCli)
        .unwrap()
        .unwrap();
    let item_list = import(&database, &store, PAYLOAD, false);
    let request = batch_request(&database, &store, &item_list, &target, true);
    publish_batch(&database, &root.paths, &store, &request, &target).unwrap();
    let shared = database
        .mcp_sync_first_restore_point(&ToolId::GeminiCli)
        .unwrap()
        .unwrap();
    assert_eq!(shared.backup_id, first.backup_id);
    assert!(
        database
            .mcp_sync_first_restore_point(&ToolId::ClaudeCode)
            .unwrap()
            .is_none()
    );
    let restored = crate::platform::backup::decrypt_with_keychain(
        &store,
        &shared.keychain_ref,
        &fs::read(root.paths.encrypted_backup_path(shared.backup_id)).unwrap(),
    )
    .unwrap();
    assert!(restored.existed);
    assert_eq!(restored.content.bytes(), ORIGINAL);
    let count: i64 = database.connection.lock().unwrap().query_row("SELECT COUNT(*) FROM backup_records WHERE backup_type='tool_first_write' AND tool_id='gemini_cli' AND source_path_id='gemini_cli.auth_settings'", [], |row| row.get(0)).unwrap();
    assert_eq!(count, 1);
}

#[test]
fn gemini_mcp_failed_batch_commit_reopens_and_rolls_back_same_id_without_binding_success() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    let target = root.root.join("settings.json");
    fs::write(&target, ORIGINAL).unwrap();
    let item_list = import(&database, &store, PAYLOAD, false);
    let request = batch_request(&database, &store, &item_list, &target, true);
    database.connection.lock().unwrap().execute_batch("CREATE TRIGGER fail_gemini_mcp_commit BEFORE UPDATE OF status ON operations WHEN NEW.operation_kind='mcp_sync' AND NEW.status='committed' BEGIN SELECT RAISE(ABORT,'synthetic Gemini MCP commit failure'); END;").unwrap();
    assert!(publish_batch(&database, &root.paths, &store, &request, &target).is_err());
    assert_ne!(fs::read(&target).unwrap(), ORIGINAL);
    for item in &item_list {
        assert!(!database.get_mcp(item.mcp_id).unwrap().binding_list[0].enabled);
    }
    assert_eq!(database.list_pending_config_operations().unwrap().len(), 1);
    drop(database);
    let database = Database::open(&root.paths).unwrap();
    let result = ToolService::rollback_pending(
        &database,
        &root.paths,
        &store,
        &ConfigRecoveryRequest {
            operation_id: request.operation_id,
            confirm: true,
        },
    )
    .unwrap();
    assert_eq!(result.status, "rolled_back");
    assert_eq!(fs::read(&target).unwrap(), ORIGINAL);
    assert!(matches!(
        database
            .mcp_tool_operation_status(request.operation_id, &ToolId::GeminiCli, None)
            .unwrap()
            .status,
        crate::domain::operation::OperationStatus::RolledBack
    ));
    assert!(
        database
            .list_pending_config_operations()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn gemini_mcp_rejects_stale_sources_unknown_nodes_wrong_versions_and_legacy_fields() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    let target = root.root.join("settings.json");
    fs::write(&target, ORIGINAL).unwrap();
    let item_list = import(&database, &store, PAYLOAD, false);
    let request = batch_request(&database, &store, &item_list, &target, true);
    let mut external: Value = serde_json::from_slice(ORIGINAL).unwrap();
    external["mcpServers"][format!("agent-dock-{}", item_list[0].mcp_id)] =
        json!({"type":"http","url":"http://127.0.0.1:9/external"});
    fs::write(&target, serde_json::to_vec(&external).unwrap()).unwrap();
    assert!(publish_batch(&database, &root.paths, &store, &request, &target).is_err());
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(&target).unwrap()).unwrap(),
        external
    );
    assert!(
        McpToolSyncService::preview_at(
            &database,
            &store,
            selection(&item_list[0]),
            &contract(),
            &target,
            "0.64.1"
        )
        .is_err()
    );
    let mut wrong = contract();
    wrong.mcp_user_projection.as_mut().unwrap().path_id = "gemini_cli.mcp_user".into();
    assert!(
        McpToolSyncService::preview_at(
            &database,
            &store,
            selection(&item_list[0]),
            &wrong,
            &target,
            "0.64.0"
        )
        .is_err()
    );
    let importer = NativeMcpImporter::default();
    for payload in [br#"{"mcpServers":{"legacy":{"httpUrl":"http://127.0.0.1:9/mcp"}}}"#.as_slice(), br#"{"mcpServers":{"unmapped":{"type":"http","url":"http://127.0.0.1:9/mcp","trust":true}}}"#.as_slice()] {
        assert!(importer.preview(&database, &store, payload).is_err());
    }
}

#[cfg(windows)]
#[test]
#[ignore = "需要随机隔离根目录、Gemini CLI 0.64.0、回环服务和 Windows 系统密钥链"]
fn gemini_mcp_real_production_and_keychain() {
    use crate::{
        application::{
            credential_input::CredentialInputStore, credential_service::CredentialService,
            provider_switch_service::ProviderSwitchService,
        },
        domain::{AuthType, Protocol, credential::*, provider_switch::*},
        platform::credential::SystemCredentialStore,
    };
    use std::os::windows::process::CommandExt;
    struct ScopedStore(Mutex<Vec<CredentialRef>>);
    impl CredentialStore for ScopedStore {
        fn get(&self, reference: &CredentialRef) -> Result<Option<SecretValue>, CommandError> {
            SystemCredentialStore.get(reference)
        }
        fn set(&self, reference: &CredentialRef, value: &SecretValue) -> Result<(), CommandError> {
            self.0.lock().unwrap().push(reference.clone());
            SystemCredentialStore.set(reference, value)
        }
        fn delete(&self, reference: &CredentialRef) -> Result<(), CommandError> {
            SystemCredentialStore.delete(reference)
        }
    }
    impl Drop for ScopedStore {
        fn drop(&mut self) {
            for reference in self.0.get_mut().unwrap().iter() {
                let _ = SystemCredentialStore.delete(reference);
            }
        }
    }
    let root =
        PathBuf::from(std::env::var_os("AGENT_DOCK_GEMINI_MCP_ROOT").expect("需要明确隔离根目录"));
    let id = root
        .file_name()
        .unwrap()
        .to_str()
        .unwrap()
        .strip_prefix("gemini-mcp-")
        .unwrap();
    assert_eq!(Uuid::parse_str(id).unwrap().get_version_num(), 4);
    assert_eq!(
        fs::read_to_string(root.join(".agent-dock-fixture")).unwrap(),
        id
    );
    assert_eq!(
        PathBuf::from(std::env::var_os("GEMINI_CLI_HOME").unwrap()),
        root.join("home")
    );
    let executable = PathBuf::from(std::env::var_os("AGENT_DOCK_GEMINI_MCP_ENTRY").unwrap());
    let node = PathBuf::from(std::env::var_os("AGENT_DOCK_NODE_PATH").unwrap());
    assert!(
        executable.is_absolute() && executable.is_file() && node.is_absolute() && node.is_file()
    );
    let config = root.join("home/.gemini");
    let target = config.join("settings.json");
    let original = fs::read(&target).unwrap();
    let env_target = config.join(".env");
    let environment = fs::read(&env_target).unwrap();
    let environment_text = std::str::from_utf8(&environment).unwrap();
    let env_value = |name: &str| {
        environment_text
            .lines()
            .find_map(|line| {
                line.strip_prefix(&format!("{name}='"))
                    .and_then(|value| value.strip_suffix('\''))
            })
            .unwrap()
            .to_owned()
    };
    let key = SecretValue::new(env_value("GEMINI_API_KEY").into_bytes());
    let paths = AppPaths::from_root(root.join("app")).unwrap();
    let database = Database::open(&paths).unwrap();
    let store = ScopedStore(Mutex::new(vec![]));
    // 先走正式认证投影，MCP 必须复用同一路径的原始恢复点。
    let mut create = create_request("Gemini MCP 隔离认证");
    create.patch.protocol = Protocol::GeminiNative;
    create.patch.auth_type = AuthType::ApiKey;
    create.patch.base_url = env_value("GOOGLE_GEMINI_BASE_URL");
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
    inputs.upload(handle, key.bytes()).unwrap();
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
    let preview = ProviderSwitchService::preview(
        &database,
        &paths,
        &store,
        DirectProviderSelection {
            tool_id: ToolId::GeminiCli,
            provider_id: provider.provider_id,
            model_id: "gemini-2.5-flash".into(),
            expected_provider_revision: saved.revision,
            expected_binding_revision: None,
            expected_config_hash: crate::platform::filesystem::sha256_bytes(&environment),
            expected_cli_revision: None,
            companion_hash_list: vec![],
        },
    )
    .unwrap();
    assert_eq!(
        ProviderSwitchService::execute(
            &database,
            &paths,
            &store,
            DirectProviderSwitchRequest {
                operation_id: Uuid::new_v4(),
                selection: preview.selection,
                confirm: true
            }
        )
        .unwrap()
        .status,
        "committed"
    );
    let first = database
        .mcp_sync_first_restore_point(&ToolId::GeminiCli)
        .unwrap()
        .unwrap();
    let authenticated: Value = serde_json::from_slice(&fs::read(&target).unwrap()).unwrap();
    assert_eq!(
        authenticated["security"]["auth"]["selectedType"],
        "gemini-api-key"
    );
    let item_list = import(
        &database,
        &store,
        &fs::read(root.join("payload.json")).unwrap(),
        false,
    );
    assert_eq!(item_list.len(), 3);
    let preview = McpToolSyncService::batch_preview(
        &database,
        &paths,
        &store,
        batch_selection(&item_list, true),
    )
    .unwrap();
    assert_eq!(preview.observed_version, "0.64.0");
    let request = McpToolBatchRequest {
        operation_id: Uuid::new_v4(),
        selection: preview.selection,
        expected_config_hash: preview.config_hash,
        expected_cli_revision: preview.cli_revision,
        confirm: true,
    };
    for _ in 0..2 {
        assert_eq!(
            McpToolSyncService::batch_execute(&database, &paths, &store, request.clone())
                .unwrap()
                .status,
            "committed"
        );
    }
    let run = |phase: &str| {
        fs::write(root.join("phase.txt"), phase).unwrap();
        let output = std::process::Command::new(&node)
            .arg(&executable)
            .args([
                "--prompt",
                "configuration fixture",
                "--output-format",
                "text",
                "--extensions",
                "none",
            ])
            .current_dir(root.join("project"))
            .creation_flags(0x08000000)
            .output()
            .unwrap();
        // 不回显原始子进程输出，避免测试失败时泄露原生格式中的合成凭据。
        assert!(
            output.status.success(),
            "隔离原生会话失败，检查本次隔离现场"
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("agent-dock-mcp-fixture-ok"));
    };
    run("enabled");
    let http_item = item_list
        .iter()
        .find(|item| item.name == "http-fixture")
        .unwrap();
    let http_item = database.get_mcp(http_item.mcp_id).unwrap();
    let selected = selection(&http_item);
    let disabled = McpService::set_enabled(
        &database,
        &McpSetEnabledRequest {
            operation_id: Uuid::new_v4(),
            mcp_id: http_item.mcp_id,
            tool_id: ToolId::GeminiCli,
            expected_revision: selected.expected_binding_revision,
            enabled: false,
            confirm: true,
        },
    )
    .unwrap();
    let preview =
        McpToolSyncService::preview(&database, &paths, &store, selection(&disabled)).unwrap();
    assert_eq!(preview.action, "remove");
    let single = McpToolSyncRequest {
        operation_id: Uuid::new_v4(),
        selection: preview.selection,
        expected_config_hash: preview.config_hash,
        expected_cli_revision: preview.cli_revision,
        confirm: true,
    };
    assert_eq!(
        McpToolSyncService::execute(&database, &paths, &store, single.clone())
            .unwrap()
            .status,
        "committed"
    );
    assert!(
        McpToolSyncService::operation_status(
            &database,
            single.operation_id,
            &ToolId::ClaudeCode,
            Some(http_item.mcp_id)
        )
        .is_err()
    );
    run("http-disabled");
    let latest_list: Vec<_> = item_list
        .iter()
        .map(|item| database.get_mcp(item.mcp_id).unwrap())
        .collect();
    let preview = McpToolSyncService::batch_preview(
        &database,
        &paths,
        &store,
        batch_selection(&latest_list, false),
    )
    .unwrap();
    assert_eq!(
        McpToolSyncService::batch_execute(
            &database,
            &paths,
            &store,
            McpToolBatchRequest {
                operation_id: Uuid::new_v4(),
                selection: preview.selection,
                expected_config_hash: preview.config_hash,
                expected_cli_revision: preview.cli_revision,
                confirm: true
            }
        )
        .unwrap()
        .status,
        "committed"
    );
    run("all-disabled");
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(&target).unwrap()).unwrap(),
        authenticated
    );
    for item in &item_list {
        assert!(!database.get_mcp(item.mcp_id).unwrap().binding_list[0].enabled);
    }
    assert_eq!(
        database
            .mcp_sync_first_restore_point(&ToolId::GeminiCli)
            .unwrap()
            .unwrap()
            .backup_id,
        first.backup_id
    );
    let restored = crate::platform::backup::decrypt_with_keychain(
        &store,
        &first.keychain_ref,
        &fs::read(paths.encrypted_backup_path(first.backup_id)).unwrap(),
    )
    .unwrap();
    assert!(restored.existed);
    assert_eq!(restored.content.bytes(), original);
    let connection = database.connection.lock().unwrap();
    let snapshot: String = connection
        .query_row(
            "SELECT file_hash FROM tool_snapshots WHERE tool_id='gemini_cli' AND file_path=?1",
            [crate::platform::lock::normalize_target_path(&target).unwrap()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        snapshot,
        crate::platform::filesystem::sha256_file(&target).unwrap()
    );
    let count: i64 = connection.query_row("SELECT COUNT(*) FROM backup_records WHERE backup_type='tool_first_write' AND tool_id='gemini_cli' AND source_path_id='gemini_cli.auth_settings'", [], |row| row.get(0)).unwrap();
    assert_eq!(count, 1);
    drop(connection);
    assert!(
        database
            .list_pending_config_operations()
            .unwrap()
            .is_empty()
    );
    let reference_list = store.0.lock().unwrap().clone();
    assert!(!reference_list.is_empty());
    for reference in &reference_list {
        store.delete(reference).unwrap();
        assert!(store.get(reference).unwrap().is_none());
    }
    fs::write(root.join("production-report.json"), serde_json::to_vec_pretty(&json!({ "productionAuthAndMcp":true,"sharedEncryptedFirstRestorePoint":true,"sameIdReplay":true,"singleDisablePreservesOtherServers":true,"batchDisableMatchesBindings":true,"snapshotHashConsistent":true,"nativeDiscoveryVerified":true,"modelToolExposureVerified":false,"credentialReferenceCountCleaned":reference_list.len(),"pendingCount":0 })).unwrap()).unwrap();
}
