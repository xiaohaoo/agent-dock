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

const ORIGINAL: &str = "# Preserve user configuration\nmodel = 'original-model' # preserve model comment\n[permissions]\nnetwork = false # preserve permission comment\n[mcp_servers.user_owned]\ncommand = 'user-command' # preserve MCP comment\nargs = ['keep']\n[unknown]\nkeep = [1, 2]\n";
const PAYLOAD: &[u8] = br#"
[mcp_servers.stdio]
command = 'node'
args = ['fixture.mjs', '--token', 'synthetic-codex-stdio-secret']
[mcp_servers.stdio.env]
FIXTURE_TOKEN = 'synthetic-codex-stdio-secret'
[mcp_servers.http]
url = 'http://127.0.0.1:9/mcp'
[mcp_servers.http.http_headers]
X-Fixture-Key = 'synthetic-codex-header-secret'
"#;

fn contract() -> ToolContract {
    ToolContract::parse(include_str!("../../contracts/tools/codex.toml")).unwrap()
}
fn read(bytes: &[u8]) -> Value {
    crate::config::codex_mcp::read(bytes).unwrap()
}
fn import(database: &Database, store: &dyn CredentialStore, payload: &[u8]) -> Vec<McpView> {
    let importer = NativeMcpImporter::default();
    let preview = importer.preview_codex(database, store, payload).unwrap();
    let encoded = serde_json::to_string(&preview).unwrap();
    assert!(!encoded.contains("synthetic-codex-"));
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
                    .map(|item| item.candidate_id)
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
                        tool_id: ToolId::Codex,
                        enabled: false,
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
        tool_id: ToolId::Codex,
        expected_mcp_revision: item.revision,
        expected_binding_revision: item
            .binding_list
            .iter()
            .find(|binding| binding.tool_id == ToolId::Codex)
            .unwrap()
            .revision,
    }
}
fn batch_selection(item_list: &[McpView], enabled: bool) -> McpToolBatchSelection {
    McpToolBatchSelection {
        tool_id: ToolId::Codex,
        item_list: item_list
            .iter()
            .map(|item| {
                let selected = selection(item);
                McpToolBatchItem {
                    mcp_id: item.mcp_id,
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
        "0.162.1",
    )
    .unwrap();
    assert!(
        preview
            .item_list
            .iter()
            .all(|item| item.path_id == "codex.config")
    );
    McpToolBatchRequest {
        operation_id: Uuid::new_v4(),
        selection: preview.selection,
        expected_config_hash: preview.config_hash,
        expected_cli_revision: None,
        confirm: true,
    }
}
fn publish(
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
        "0.162.1",
        None,
    )
}

#[test]
fn codex_mcp_import_separates_secrets_and_rejects_unsupported_fields_without_partial_import() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    let importer = NativeMcpImporter::default();
    for field in [
        "enabled=false",
        "env_vars=['TOKEN']",
        "cwd='.'",
        "startup_timeout_sec=10",
        "enabled_tools=['probe']",
        "bearer_token_env_var='TOKEN'",
        "env_http_headers={Authorization='TOKEN'}",
        "http_headers_helper='helper'",
        "type='sse'",
        "oauth={client_id='x'}",
    ] {
        let payload = format!(
            "[mcp_servers.good]\ncommand='node'\n[mcp_servers.bad]\nurl='http://127.0.0.1:9/mcp'\n{field}\n"
        );
        assert!(matches!(
            importer
                .preview_codex(&database, &store, payload.as_bytes())
                .unwrap_err()
                .code,
            ErrorCode::UnsupportedVersion
        ));
    }
    for payload in [
        "[mcp_servers.a]\ncommand='node'\ncommand='other'",
        "[mcp_servers.a]\ncommand='node'\nenv={TOKEN='${TOKEN}'}",
        "[mcp_servers.a]\ncommand='node'\nurl='http://127.0.0.1:9/mcp'",
        "mcp_servers={}",
        "mcp_servers=[]",
        "",
    ] {
        assert!(
            importer
                .preview_codex(&database, &store, payload.as_bytes())
                .is_err()
        );
    }
    assert!(store.0.lock().unwrap().is_empty());
    let item_list = import(&database, &store, PAYLOAD);
    assert_eq!(item_list.len(), 2);
    assert_eq!(
        item_list
            .iter()
            .map(|item| item.config.credential_slot_list.len())
            .sum::<usize>(),
        3
    );
    assert!(
        !serde_json::to_string(&item_list)
            .unwrap()
            .contains("synthetic-codex-")
    );
    let inline = importer
        .preview_codex(
            &database,
            &store,
            b"model='ignored'\nmcp_servers={probe={url='http://127.0.0.1:9/mcp'}}",
        )
        .unwrap();
    assert_eq!(inline.candidate_list.len(), 1);
    importer.discard(inline.preview_id).unwrap();
}

#[test]
fn codex_mcp_batch_single_and_replay_preserve_user_tables_comments_and_safe_receipts() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    let target = root.root.join("config.toml");
    fs::write(&target, ORIGINAL).unwrap();
    let item_list = import(&database, &store, PAYLOAD);
    let request = batch_request(&database, &store, &item_list, &target, true);
    assert_eq!(
        publish(&database, &root.paths, &store, &request, &target)
            .unwrap()
            .status,
        "committed"
    );
    let after = fs::read(&target).unwrap();
    assert_eq!(
        publish(&database, &root.paths, &store, &request, &target)
            .unwrap()
            .status,
        "committed"
    );
    assert_eq!(fs::read(&target).unwrap(), after);
    let latest_list = item_list
        .iter()
        .map(|item| database.get_mcp(item.mcp_id).unwrap())
        .collect::<Vec<_>>();
    let repeated = batch_request(&database, &store, &latest_list, &target, true);
    publish(&database, &root.paths, &store, &repeated, &target).unwrap();
    assert_eq!(fs::read(&target).unwrap(), after);
    let native = read(&after);
    let original = read(ORIGINAL.as_bytes());
    for field in ["model", "permissions", "unknown"] {
        assert_eq!(native[field], original[field]);
    }
    assert_eq!(
        native["mcp_servers"]["user_owned"],
        original["mcp_servers"]["user_owned"]
    );
    for comment in [
        "# Preserve user configuration",
        "# preserve model comment",
        "# preserve permission comment",
        "# preserve MCP comment",
    ] {
        assert!(std::str::from_utf8(&after).unwrap().contains(comment));
    }
    assert_eq!(native["mcp_servers"].as_object().unwrap().len(), 3);
    assert!(
        native["mcp_servers"]
            .as_object()
            .unwrap()
            .values()
            .all(|item| item.get("type").is_none())
    );
    let http = item_list.iter().find(|item| item.name == "http").unwrap();
    assert_eq!(
        native["mcp_servers"][format!("agent-dock-{}", http.mcp_id)]["http_headers"]["X-Fixture-Key"],
        "synthetic-codex-header-secret"
    );
    for item in &item_list {
        let latest = database.get_mcp(item.mcp_id).unwrap();
        let selected = selection(&latest);
        let disabled = McpService::set_enabled(
            &database,
            &McpSetEnabledRequest {
                operation_id: Uuid::new_v4(),
                mcp_id: item.mcp_id,
                tool_id: ToolId::Codex,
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
            "0.162.1",
        )
        .unwrap();
        assert_eq!(preview.action, "remove");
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
            "0.162.1",
            None,
        )
        .unwrap();
        assert!(
            McpToolSyncService::operation_status(
                &database,
                single.operation_id,
                &ToolId::Codex,
                Some(item.mcp_id)
            )
            .is_ok()
        );
        for wrong_tool in [ToolId::ClaudeCode, ToolId::GeminiCli] {
            assert!(
                McpToolSyncService::operation_status(
                    &database,
                    single.operation_id,
                    &wrong_tool,
                    Some(item.mcp_id)
                )
                .is_err()
            );
        }
        assert!(
            McpToolSyncService::operation_status(
                &database,
                single.operation_id,
                &ToolId::Codex,
                None
            )
            .is_err()
        );
    }
    assert_eq!(read(&fs::read(&target).unwrap()), original);
    let first = database
        .mcp_sync_first_restore_point(&ToolId::Codex)
        .unwrap()
        .unwrap();
    let restored = crate::platform::backup::decrypt_with_keychain(
        &store,
        &first.keychain_ref,
        &fs::read(root.paths.encrypted_backup_path(first.backup_id)).unwrap(),
    )
    .unwrap();
    assert_eq!(restored.content.bytes(), ORIGINAL.as_bytes());
    assert!(
        database
            .list_pending_config_operations()
            .unwrap()
            .is_empty()
    );
    let safe: String = database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT COALESCE(group_concat(target_state_json),'') FROM pending_operations",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(!safe.contains("synthetic-codex-"));
}

#[test]
fn codex_mcp_provider_and_mcp_share_first_restore_in_both_write_orders() {
    use crate::{
        application::provider_switch_service::ProviderSwitchService,
        domain::{credential::CredentialRef, provider_switch::*},
    };
    for mcp_first in [true, false] {
        let root = TestRoot::new();
        let database = Database::open(&root.paths).unwrap();
        let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
        let target = root.root.join("config.toml");
        fs::write(&target, ORIGINAL).unwrap();
        let item_list = import(&database, &store, PAYLOAD);
        let mut create = create_request("Codex MCP 共享恢复点");
        create.patch.protocol = Protocol::OpenaiResponses;
        create.patch.auth_type = AuthType::ApiKey;
        create.patch.models = vec!["fixture-model".into()];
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
                &SecretValue::new(b"synthetic-codex-provider-secret".to_vec()),
            )
            .unwrap();
        database.connection.lock().unwrap().execute("INSERT INTO provider_credentials(provider_id,credential_kind,slot,keychain_service,keychain_account,updated_at) VALUES(?1,'api_key','',?2,?3,0)", rusqlite::params![provider.provider_id.to_string(), reference.service, reference.account]).unwrap();
        if mcp_first {
            let request = batch_request(&database, &store, &item_list, &target, true);
            publish(&database, &root.paths, &store, &request, &target).unwrap();
        }
        let preview = ProviderSwitchService::preview_with_contract(
            &database,
            &store,
            DirectProviderSelection {
                tool_id: ToolId::Codex,
                provider_id: provider.provider_id,
                model_id: "fixture-model".into(),
                expected_provider_revision: provider.revision,
                expected_binding_revision: None,
                expected_config_hash: crate::platform::filesystem::sha256_file(&target).unwrap(),
                expected_cli_revision: None,
                companion_hash_list: vec![],
            },
            &contract(),
            &target,
            "0.162.1",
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
            &target,
            "0.162.1",
        )
        .unwrap();
        let first = database
            .mcp_sync_first_restore_point(&ToolId::Codex)
            .unwrap()
            .unwrap();
        if !mcp_first {
            let request = batch_request(&database, &store, &item_list, &target, true);
            publish(&database, &root.paths, &store, &request, &target).unwrap();
        }
        assert_eq!(
            database
                .mcp_sync_first_restore_point(&ToolId::Codex)
                .unwrap()
                .unwrap()
                .backup_id,
            first.backup_id
        );
        let content = read(&fs::read(&target).unwrap());
        assert_eq!(content["model"], "fixture-model");
        assert_eq!(content["mcp_servers"].as_object().unwrap().len(), 3);
        let count: i64 = database.connection.lock().unwrap().query_row("SELECT COUNT(*) FROM backup_records WHERE backup_type='tool_first_write' AND tool_id='codex' AND source_path_id='codex.config'", [], |row| row.get(0)).unwrap();
        assert_eq!(count, 1);
        let restored = crate::platform::backup::decrypt_with_keychain(
            &store,
            &first.keychain_ref,
            &fs::read(root.paths.encrypted_backup_path(first.backup_id)).unwrap(),
        )
        .unwrap();
        assert_eq!(restored.content.bytes(), ORIGINAL.as_bytes());
        assert!(
            database
                .mcp_sync_first_restore_point(&ToolId::GeminiCli)
                .unwrap()
                .is_none()
        );
    }
}

#[test]
fn codex_mcp_commit_failure_reopens_and_restores_same_id_without_success_bindings() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    let target = root.root.join("config.toml");
    fs::write(&target, ORIGINAL).unwrap();
    let item_list = import(&database, &store, PAYLOAD);
    let request = batch_request(&database, &store, &item_list, &target, true);
    database.connection.lock().unwrap().execute_batch("CREATE TRIGGER fail_codex_mcp_commit BEFORE UPDATE OF status ON operations WHEN NEW.operation_kind='mcp_sync' AND NEW.status='committed' BEGIN SELECT RAISE(ABORT,'synthetic MCP commit failure'); END;").unwrap();
    assert!(publish(&database, &root.paths, &store, &request, &target).is_err());
    assert_ne!(fs::read(&target).unwrap(), ORIGINAL.as_bytes());
    for item in &item_list {
        assert!(!database.get_mcp(item.mcp_id).unwrap().binding_list[0].enabled);
    }
    assert_eq!(database.list_pending_config_operations().unwrap().len(), 1);
    drop(database);
    let database = Database::open(&root.paths).unwrap();
    assert_eq!(
        ToolService::rollback_pending(
            &database,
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
    assert_eq!(fs::read(&target).unwrap(), ORIGINAL.as_bytes());
    assert!(
        database
            .list_pending_config_operations()
            .unwrap()
            .is_empty()
    );
    assert!(matches!(
        McpToolSyncService::operation_status(&database, request.operation_id, &ToolId::Codex, None)
            .unwrap()
            .status,
        crate::domain::operation::OperationStatus::RolledBack
    ));
}

#[test]
fn codex_mcp_rejects_inline_root_sse_stale_hash_and_foreign_nodes_before_publication() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    let target = root.root.join("config.toml");
    let item_list = import(&database, &store, PAYLOAD);
    for content in ["mcp_servers={}", "mcp_servers=[]", "mcp_servers='invalid'"] {
        fs::write(&target, content).unwrap();
        assert!(
            McpToolSyncService::batch_preview_at(
                &database,
                &store,
                batch_selection(&item_list, true),
                &contract(),
                &target,
                "0.162.1"
            )
            .is_err()
        );
        assert_eq!(fs::read_to_string(&target).unwrap(), content);
    }
    fs::write(&target, ORIGINAL).unwrap();
    assert!(
        McpToolSyncService::batch_preview_at(
            &database,
            &store,
            batch_selection(&item_list, true),
            &contract(),
            &target,
            "0.162.2"
        )
        .is_err()
    );
    let request = batch_request(&database, &store, &item_list, &target, true);
    let external = format!("{ORIGINAL}\n[externally_added]\nkeep=true\n");
    fs::write(&target, &external).unwrap();
    assert!(matches!(
        publish(&database, &root.paths, &store, &request, &target)
            .unwrap_err()
            .code,
        ErrorCode::ExternalModified
    ));
    assert_eq!(fs::read_to_string(&target).unwrap(), external);
    fs::write(
        &target,
        format!(
            "{ORIGINAL}\n[mcp_servers.agent-dock-{}]\ncommand='foreign'\n",
            item_list[0].mcp_id
        ),
    )
    .unwrap();
    assert!(
        McpToolSyncService::batch_preview_at(
            &database,
            &store,
            batch_selection(&item_list, true),
            &contract(),
            &target,
            "0.162.1"
        )
        .is_err()
    );
    let mut source = database
        .mcp_tool_sync_source(&selection(&item_list[0]))
        .unwrap();
    source.config = crate::application::mcp_native_parser::parse(
        br#"{"mcpServers":{"sse":{"type":"sse","url":"http://127.0.0.1:9/sse"}}}"#,
    )
    .unwrap()
    .remove(0)
    .config;
    source.reference_list.clear();
    assert!(matches!(
        crate::application::mcp_tool_projection::node(&source, &store)
            .err()
            .unwrap()
            .code,
        ErrorCode::UnsupportedVersion
    ));
    assert!(
        database
            .list_pending_config_operations()
            .unwrap()
            .is_empty()
    );
    assert!(
        database
            .mcp_sync_first_restore_point(&ToolId::Codex)
            .unwrap()
            .is_none()
    );
}

#[cfg(windows)]
#[test]
#[ignore = "需要随机隔离 CODEX_HOME/PATH、Codex 0.162.1、回环服务及 Windows 系统密钥链"]
fn codex_mcp_real_production_and_keychain() {
    use crate::{
        application::{
            credential_input::CredentialInputStore, credential_service::CredentialService,
            provider_switch_service::ProviderSwitchService,
        },
        domain::{credential::*, provider_switch::*},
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
        PathBuf::from(std::env::var_os("AGENT_DOCK_CODEX_MCP_ROOT").expect("需要明确隔离根目录"));
    let id = root
        .file_name()
        .unwrap()
        .to_str()
        .unwrap()
        .strip_prefix("codex-mcp-")
        .unwrap();
    assert_eq!(Uuid::parse_str(id).unwrap().get_version_num(), 4);
    assert_eq!(
        fs::read_to_string(root.join(".agent-dock-fixture")).unwrap(),
        id
    );
    assert_eq!(
        PathBuf::from(std::env::var_os("CODEX_HOME").unwrap()),
        root.join("home")
    );
    let executable = root.join("bin/codex.exe");
    assert!(executable.is_absolute() && executable.is_file());
    let target = root.join("home/config.toml");
    let original = fs::read(&target).unwrap();
    let native = read(&original);
    let provider_config = &native["model_providers"]["agent_dock"];
    let paths = AppPaths::from_root(root.join("app")).unwrap();
    let database = Database::open(&paths).unwrap();
    let store = ScopedStore(Mutex::new(vec![]));
    let mut create = create_request("Codex MCP 原生联合");
    create.patch.protocol = Protocol::OpenaiResponses;
    create.patch.auth_type = AuthType::ApiKey;
    create.patch.base_url = provider_config["base_url"].as_str().unwrap().into();
    create.patch.models = vec!["fixture-mcp-model".into()];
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
    inputs
        .upload(
            handle,
            provider_config["experimental_bearer_token"]
                .as_str()
                .unwrap()
                .as_bytes(),
        )
        .unwrap();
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
    let direct = ProviderSwitchService::preview(
        &database,
        &paths,
        &store,
        DirectProviderSelection {
            tool_id: ToolId::Codex,
            provider_id: provider.provider_id,
            model_id: "fixture-mcp-model".into(),
            expected_provider_revision: saved.revision,
            expected_binding_revision: None,
            expected_config_hash: crate::platform::filesystem::sha256_bytes(&original),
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
                selection: direct.selection,
                confirm: true
            }
        )
        .unwrap()
        .status,
        "committed"
    );
    let first = database
        .mcp_sync_first_restore_point(&ToolId::Codex)
        .unwrap()
        .unwrap();
    let authenticated = read(&fs::read(&target).unwrap());
    let item_list = import(
        &database,
        &store,
        &fs::read(root.join("payload.toml")).unwrap(),
    );
    assert_eq!(item_list.len(), 2);
    let preview = McpToolSyncService::batch_preview(
        &database,
        &paths,
        &store,
        batch_selection(&item_list, true),
    )
    .unwrap();
    assert_eq!(preview.observed_version, "0.162.1");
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
        let output = std::process::Command::new(&executable)
            .args([
                "exec",
                "--ephemeral",
                "--skip-git-repo-check",
                "--sandbox",
                "read-only",
                "--ignore-rules",
                "--color",
                "never",
                "configuration fixture",
            ])
            .current_dir(root.join("project"))
            .creation_flags(0x08000000)
            .output()
            .unwrap();
        // 不回显原生输出；失败现场仅留在本次隔离目录。
        fs::write(
            root.join(format!("native-{phase}-status.txt")),
            format!("{}", output.status),
        )
        .unwrap();
        assert!(
            output.status.success(),
            "隔离 Codex 会话失败，请检查本次现场"
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("agent-dock-mcp-fixture-ok"));
    };
    run("enabled");
    let http = database
        .get_mcp(
            item_list
                .iter()
                .find(|item| item.name == "http-fixture")
                .unwrap()
                .mcp_id,
        )
        .unwrap();
    let selected = selection(&http);
    let disabled = McpService::set_enabled(
        &database,
        &McpSetEnabledRequest {
            operation_id: Uuid::new_v4(),
            mcp_id: http.mcp_id,
            tool_id: ToolId::Codex,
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
            &ToolId::GeminiCli,
            Some(http.mcp_id)
        )
        .is_err()
    );
    run("http-disabled");
    let latest_list = item_list
        .iter()
        .map(|item| database.get_mcp(item.mcp_id).unwrap())
        .collect::<Vec<_>>();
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
    let mut disabled_configuration = read(&fs::read(&target).unwrap());
    assert!(
        disabled_configuration["mcp_servers"]
            .as_object()
            .unwrap()
            .is_empty()
    );
    // 只拥有服务节点；不因最后一个节点移除而删除可能带用户注释的父表。
    if authenticated.get("mcp_servers").is_none() {
        disabled_configuration
            .as_object_mut()
            .unwrap()
            .remove("mcp_servers");
    }
    assert_eq!(disabled_configuration, authenticated);
    for item in &item_list {
        assert!(!database.get_mcp(item.mcp_id).unwrap().binding_list[0].enabled);
    }
    assert_eq!(
        database
            .mcp_sync_first_restore_point(&ToolId::Codex)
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
    assert_eq!(restored.content.bytes(), original);
    let connection = database.connection.lock().unwrap();
    let snapshot: String = connection
        .query_row(
            "SELECT file_hash FROM tool_snapshots WHERE tool_id='codex' AND file_path=?1",
            [crate::platform::lock::normalize_target_path(&target).unwrap()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        snapshot,
        crate::platform::filesystem::sha256_file(&target).unwrap()
    );
    let count: i64 = connection.query_row("SELECT COUNT(*) FROM backup_records WHERE backup_type='tool_first_write' AND tool_id='codex' AND source_path_id='codex.config'", [], |row| row.get(0)).unwrap();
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
    fs::write(root.join("production-report.json"), serde_json::to_vec_pretty(&json!({"productionProviderAndMcp":true,"sharedEncryptedFirstRestorePoint":true,"sameIdReplay":true,"singleDisablePreservesOtherServers":true,"batchDisableMatchesBindings":true,"snapshotHashConsistent":true,"credentialReferenceCountCleaned":reference_list.len(),"pendingCount":0})).unwrap()).unwrap();
}
