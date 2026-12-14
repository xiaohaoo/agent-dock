use super::*;
use crate::{
    application::{
        mcp_native_import_service::NativeMcpImporter, mcp_tool_sync_service::McpToolSyncService,
        tool_service::ToolService,
    },
    config::contract::{McpUserProjectionContract, ToolContract},
    domain::{
        backup::*,
        mcp::{McpSetEnabledRequest, McpView, native::NativeMcpImportRequest, tool_sync::*},
    },
};
use serde_json::{Value, json};

const PAYLOAD: &[u8] = br#"{"mcpServers":{"source-http":{"type":"http","url":"http://127.0.0.1:9/mcp","headers":{"Authorization":"Bearer synthetic-sync-key-with-no-real-account"}}}}"#;
const ORIGINAL: &[u8] = br#"{"theme":"fixture","mcpServers":{"user-owned":{"type":"http","url":"http://127.0.0.1:9/user","headers":{"X-Private":"synthetic-existing-user-secret"}}},"unknown":{"preserve":[true,1]}}"#;

fn contract() -> ToolContract {
    let mut contract =
        ToolContract::parse(include_str!("../../contracts/tools/claude_code.toml")).unwrap();
    contract.capabilities.mcp = CapabilityState::Verified;
    contract.mcp_user_projection = Some(McpUserProjectionContract {
        platform: "windows".into(),
        path_template: "{claude_config_dir}/.claude.json".into(),
        path_id: "claude_code.mcp_user".into(),
        format: "claude_user_mcp_v1".into(),
    });
    contract
}
fn imported(database: &Database, store: &dyn CredentialStore) -> McpView {
    let importer = NativeMcpImporter::default();
    let preview = importer.preview(database, store, PAYLOAD).unwrap();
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
    set_enabled(database, store, receipt.imported_id_list[0], true)
}
fn set_enabled(
    database: &Database,
    store: &dyn CredentialStore,
    mcp_id: Uuid,
    enabled: bool,
) -> McpView {
    let mcp = database.get_mcp(mcp_id).unwrap();
    if mcp.binding_list.is_empty() {
        return McpService::save(
            database,
            store,
            &McpWriteRequest {
                operation_id: Uuid::new_v4(),
                mcp_id: Some(mcp_id),
                expected_revision: mcp.revision,
                name: mcp.name,
                description: mcp.description,
                config: mcp.config,
                binding_patch_list: vec![McpBindingPatch {
                    tool_id: ToolId::ClaudeCode,
                    enabled,
                    expected_revision: 0,
                }],
                confirm: true,
            },
        )
        .unwrap();
    }
    let revision = mcp
        .binding_list
        .iter()
        .find(|entry| entry.tool_id == ToolId::ClaudeCode)
        .map_or(0, |entry| entry.revision);
    McpService::set_enabled(
        database,
        &McpSetEnabledRequest {
            operation_id: Uuid::new_v4(),
            mcp_id,
            tool_id: ToolId::ClaudeCode,
            expected_revision: revision,
            enabled,
            confirm: true,
        },
    )
    .unwrap()
}
fn selection(mcp: &McpView) -> McpToolSyncSelection {
    McpToolSyncSelection {
        mcp_id: mcp.mcp_id,
        tool_id: ToolId::ClaudeCode,
        expected_mcp_revision: mcp.revision,
        expected_binding_revision: mcp
            .binding_list
            .iter()
            .find(|entry| entry.tool_id == ToolId::ClaudeCode)
            .unwrap()
            .revision,
    }
}
fn request(
    database: &Database,
    store: &dyn CredentialStore,
    mcp: &McpView,
    target: &std::path::Path,
) -> McpToolSyncRequest {
    let preview = McpToolSyncService::preview_at(
        database,
        store,
        selection(mcp),
        &contract(),
        target,
        "2.1.220",
    )
    .unwrap();
    let text = serde_json::to_string(&preview).unwrap();
    assert!(!text.contains("synthetic-"));
    McpToolSyncRequest {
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
    request: &McpToolSyncRequest,
    target: &std::path::Path,
) -> Result<OperationAccepted, CommandError> {
    McpToolSyncService::execute_at(
        database,
        paths,
        store,
        request,
        &contract(),
        target,
        "2.1.220",
        None,
    )
}
fn memory_store() -> MemoryCredentialStore {
    MemoryCredentialStore(Mutex::new(HashMap::new()))
}

fn batch_selection(mcp_list: &[McpView], enabled: bool) -> McpToolBatchSelection {
    McpToolBatchSelection {
        tool_id: ToolId::ClaudeCode,
        item_list: mcp_list
            .iter()
            .map(|mcp| {
                let selected = selection(mcp);
                McpToolBatchItem {
                    mcp_id: mcp.mcp_id,
                    expected_mcp_revision: mcp.revision,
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
    selection: McpToolBatchSelection,
    target: &std::path::Path,
) -> McpToolBatchRequest {
    let preview = McpToolSyncService::batch_preview_at(
        database,
        store,
        selection,
        &contract(),
        target,
        "2.1.220",
    )
    .unwrap();
    assert!(
        !serde_json::to_string(&preview)
            .unwrap()
            .contains("synthetic-")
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
        "2.1.220",
        None,
    )
}

#[test]
fn mcp_tool_batch_single_file_commits_all_bindings_and_interoperates_with_single_receipts() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = memory_store();
    let first = imported(&database, &store);
    let second = imported(&database, &store);
    let target = root.root.join(".claude.json");
    fs::write(&target, ORIGINAL).unwrap();
    let first_request = request(&database, &store, &first, &target);
    publish(&database, &root.paths, &store, &first_request, &target).unwrap();
    let batch = batch_request(
        &database,
        &store,
        batch_selection(&[first.clone(), second.clone()], false),
        &target,
    );
    publish_batch(&database, &root.paths, &store, &batch, &target).unwrap();
    let content: Value = serde_json::from_slice(&fs::read(&target).unwrap()).unwrap();
    assert_eq!(content["mcpServers"].as_object().unwrap().len(), 1);
    assert_eq!(content["theme"], "fixture");
    let file_path = crate::platform::lock::normalize_target_path(&target).unwrap();
    let mut disabled_list = Vec::new();
    for mcp in [first, second] {
        let current = database.get_mcp(mcp.mcp_id).unwrap();
        assert!(!current.binding_list[0].enabled);
        assert_eq!(
            current.binding_list[0].revision,
            mcp.binding_list[0].revision + 1
        );
        assert!(
            !database
                .mcp_tool_ownership(mcp.mcp_id, &ToolId::ClaudeCode, &file_path)
                .unwrap()
                .unwrap()
                .source
                .enabled
        );
        database
            .transaction(|tx| Database::ensure_mcp_has_no_native_projection(tx, mcp.mcp_id))
            .unwrap();
        disabled_list.push(current);
    }
    // 相同原 ID 只回执，不因已变化的绑定版本重放。
    assert_eq!(
        publish_batch(&database, &root.paths, &store, &batch, &target)
            .unwrap()
            .status,
        "committed"
    );
    let enable = batch_request(
        &database,
        &store,
        batch_selection(&disabled_list, true),
        &target,
    );
    publish_batch(&database, &root.paths, &store, &enable, &target).unwrap();
    for old in disabled_list {
        assert!(
            database
                .transaction(|tx| Database::ensure_mcp_has_no_native_projection(tx, old.mcp_id))
                .is_err()
        );
        let mcp = set_enabled(&database, &store, old.mcp_id, false);
        let single = request(&database, &store, &mcp, &target);
        publish(&database, &root.paths, &store, &single, &target).unwrap();
        database
            .transaction(|tx| Database::ensure_mcp_has_no_native_projection(tx, old.mcp_id))
            .unwrap();
    }
    assert!(matches!(
        database
            .operation_status(batch.operation_id)
            .unwrap()
            .owner_kind,
        crate::domain::operation::OwnerKind::Tool
    ));
    assert!(
        database
            .list_pending_config_operations()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn mcp_tool_batch_final_commit_failure_reverts_every_binding_and_recovers_original_operation() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = memory_store();
    let first = imported(&database, &store);
    let second = imported(&database, &store);
    let first = set_enabled(&database, &store, first.mcp_id, false);
    let second = set_enabled(&database, &store, second.mcp_id, false);
    let target = root.root.join(".claude.json");
    fs::write(&target, ORIGINAL).unwrap();
    let batch = batch_request(
        &database,
        &store,
        batch_selection(&[first.clone(), second.clone()], true),
        &target,
    );
    database.connection.lock().unwrap().execute_batch("CREATE TRIGGER fail_batch_commit BEFORE UPDATE OF status ON operations WHEN NEW.operation_kind='mcp_sync' AND NEW.owner_kind='tool' AND NEW.status='committed' BEGIN SELECT RAISE(ABORT,'synthetic batch commit failure'); END;").unwrap();
    let error = publish_batch(&database, &root.paths, &store, &batch, &target).unwrap_err();
    assert_eq!(error.operation_id, Some(batch.operation_id));
    assert_ne!(fs::read(&target).unwrap(), ORIGINAL);
    for mcp in [&first, &second] {
        let current = database.get_mcp(mcp.mcp_id).unwrap();
        assert!(!current.binding_list[0].enabled);
        assert_eq!(
            current.binding_list[0].revision,
            mcp.binding_list[0].revision
        );
        assert!(
            database
                .transaction(|tx| Database::ensure_mcp_has_no_native_projection(tx, mcp.mcp_id))
                .is_err()
        );
    }
    assert_eq!(
        database.list_pending_config_operations().unwrap()[0].operation_type,
        "mcp_tool_batch_sync"
    );
    database
        .transaction(|tx| {
            tx.execute(
                "UPDATE operations SET status='running' WHERE operation_id=?1",
                [batch.operation_id.to_string()],
            )?;
            Ok(())
        })
        .unwrap();
    assert_eq!(database.recover_interrupted_config_operations().unwrap(), 1);
    let recovery = ConfigRecoveryRequest {
        operation_id: batch.operation_id,
        confirm: true,
    };
    assert_eq!(
        ToolService::rollback_pending(&database, &root.paths, &store, &recovery)
            .unwrap()
            .status,
        "rolled_back"
    );
    assert_eq!(fs::read(&target).unwrap(), ORIGINAL);
    assert_eq!(
        publish_batch(&database, &root.paths, &store, &batch, &target)
            .unwrap()
            .status,
        "rolled_back"
    );
    for mcp in [first, second] {
        assert!(!database.get_mcp(mcp.mcp_id).unwrap().binding_list[0].enabled);
        database
            .transaction(|tx| Database::ensure_mcp_has_no_native_projection(tx, mcp.mcp_id))
            .unwrap();
    }
}

#[test]
fn mcp_tool_batch_any_stale_source_or_unknown_node_rejects_entire_batch_without_publication() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = memory_store();
    let first = imported(&database, &store);
    let second = imported(&database, &store);
    let target = root.root.join(".claude.json");
    fs::write(&target, ORIGINAL).unwrap();
    let batch = batch_request(
        &database,
        &store,
        batch_selection(&[first.clone(), second.clone()], false),
        &target,
    );
    set_enabled(&database, &store, second.mcp_id, true);
    assert!(matches!(
        publish_batch(&database, &root.paths, &store, &batch, &target)
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    ));
    assert_eq!(fs::read(&target).unwrap(), ORIGINAL);
    assert!(database.get_mcp(first.mcp_id).unwrap().binding_list[0].enabled);
    let second = database.get_mcp(second.mcp_id).unwrap();
    let mut content: Value = serde_json::from_slice(ORIGINAL).unwrap();
    content["mcpServers"][format!("agent-dock-{}", second.mcp_id)] =
        json!({"type":"http","url":"http://127.0.0.1:9/unknown"});
    let bytes = serde_json::to_vec(&content).unwrap();
    fs::write(&target, &bytes).unwrap();
    assert!(matches!(
        McpToolSyncService::batch_preview_at(
            &database,
            &store,
            batch_selection(&[first, second], true),
            &contract(),
            &target,
            "2.1.220"
        )
        .unwrap_err()
        .code,
        ErrorCode::ExternalModified
    ));
    assert_eq!(fs::read(&target).unwrap(), bytes);
    assert!(
        database
            .list_pending_config_operations()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn mcp_tool_batch_unchanged_file_and_bindings_are_not_rewritten_or_reversioned() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = memory_store();
    let first = imported(&database, &store);
    let second = imported(&database, &store);
    let target = root.root.join(".claude.json");
    fs::write(&target, ORIGINAL).unwrap();
    let selected = batch_selection(&[first.clone(), second.clone()], true);
    let batch = batch_request(&database, &store, selected.clone(), &target);
    publish_batch(&database, &root.paths, &store, &batch, &target).unwrap();
    let modified = fs::metadata(&target).unwrap().modified().unwrap();
    let bytes = fs::read(&target).unwrap();
    let next = batch_request(&database, &store, selected, &target);
    publish_batch(&database, &root.paths, &store, &next, &target).unwrap();
    assert_eq!(fs::metadata(&target).unwrap().modified().unwrap(), modified);
    assert_eq!(fs::read(&target).unwrap(), bytes);
    for mcp in [first, second] {
        assert_eq!(
            database.get_mcp(mcp.mcp_id).unwrap().binding_list[0].revision,
            mcp.binding_list[0].revision
        );
    }
    let mut changed = next.clone();
    changed.selection.item_list[1].enabled = false;
    assert!(matches!(
        publish_batch(&database, &root.paths, &store, &changed, &target)
            .unwrap_err()
            .code,
        ErrorCode::OperationIdConflict
    ));
}

#[test]
fn mcp_tool_batch_invalid_size_duplicates_and_confirmation_are_rejected() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = memory_store();
    let first = imported(&database, &store);
    let selected = batch_selection(&[first], true);
    let mut invalid = selected.clone();
    invalid.item_list.clear();
    assert!(invalid.validate().is_err());
    invalid.item_list = vec![selected.item_list[0].clone(); 2];
    assert!(invalid.validate().is_err());
    invalid.item_list = (0..33)
        .map(|_| {
            let mut item = selected.item_list[0].clone();
            item.mcp_id = Uuid::new_v4();
            item
        })
        .collect();
    assert!(invalid.validate().is_err());
    let target = root.root.join(".claude.json");
    fs::write(&target, ORIGINAL).unwrap();
    let mut batch = batch_request(&database, &store, selected, &target);
    batch.confirm = false;
    assert!(publish_batch(&database, &root.paths, &store, &batch, &target).is_err());
    assert_eq!(fs::read(&target).unwrap(), ORIGINAL);
}

#[test]
fn mcp_tool_batch_snapshot_failure_rolls_back_bindings_and_leaves_encrypted_recovery() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = memory_store();
    let first = imported(&database, &store);
    let second = imported(&database, &store);
    let first = set_enabled(&database, &store, first.mcp_id, false);
    let second = set_enabled(&database, &store, second.mcp_id, false);
    let target = root.root.join(".claude.json");
    fs::write(&target, ORIGINAL).unwrap();
    let request = batch_request(
        &database,
        &store,
        batch_selection(&[first.clone(), second.clone()], true),
        &target,
    );
    database.connection.lock().unwrap().execute_batch("CREATE TRIGGER fail_mcp_snapshot BEFORE INSERT ON tool_snapshots WHEN NEW.projection_version='mcp-user-v1' BEGIN SELECT RAISE(ABORT,'synthetic snapshot failure'); END;").unwrap();
    assert_eq!(
        publish_batch(&database, &root.paths, &store, &request, &target)
            .unwrap_err()
            .operation_id,
        Some(request.operation_id)
    );
    for mcp in [first, second] {
        assert!(!database.get_mcp(mcp.mcp_id).unwrap().binding_list[0].enabled);
    }
    let count: u64 = database
        .connection
        .lock()
        .unwrap()
        .query_row("SELECT COUNT(*) FROM tool_snapshots", [], |row| row.get(0))
        .unwrap();
    assert_eq!(count, 0);
    let backup = database
        .config_rollback_plan(request.operation_id)
        .unwrap()
        .file_list[0]
        .rollback_plan
        .clone()
        .unwrap();
    let envelope = fs::read(root.paths.encrypted_backup_path(backup.backup_id)).unwrap();
    assert!(!String::from_utf8_lossy(&envelope).contains("synthetic-"));
    ToolService::rollback_pending(
        &database,
        &root.paths,
        &store,
        &ConfigRecoveryRequest {
            operation_id: request.operation_id,
            confirm: true,
        },
    )
    .unwrap();
    assert_eq!(fs::read(&target).unwrap(), ORIGINAL);
}

#[test]
fn mcp_tool_batch_missing_any_secret_rejects_all_nodes_and_preserves_bindings() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = memory_store();
    let first = imported(&database, &store);
    let second = imported(&database, &store);
    let target = root.root.join(".claude.json");
    fs::write(&target, ORIGINAL).unwrap();
    let request = batch_request(
        &database,
        &store,
        batch_selection(&[first.clone(), second.clone()], true),
        &target,
    );
    store
        .delete(&database.mcp_credential_refs(second.mcp_id).unwrap()[0].reference)
        .unwrap();
    assert!(publish_batch(&database, &root.paths, &store, &request, &target).is_err());
    assert_eq!(fs::read(&target).unwrap(), ORIGINAL);
    assert!(
        database
            .list_pending_config_operations()
            .unwrap()
            .is_empty()
    );
    assert!(database.get_mcp(first.mcp_id).unwrap().binding_list[0].enabled);
}

#[test]
fn mcp_tool_batch_rebases_unrelated_edits_but_refuses_changed_second_managed_node() {
    for change_managed in [false, true] {
        let root = TestRoot::new();
        let database = Database::open(&root.paths).unwrap();
        let memory = memory_store();
        let first = imported(&database, &memory);
        let second = imported(&database, &memory);
        let first = set_enabled(&database, &memory, first.mcp_id, false);
        let second = set_enabled(&database, &memory, second.mcp_id, false);
        let target = root.root.join(".claude.json");
        fs::write(&target, ORIGINAL).unwrap();
        let store = ExternalEditStore {
            memory,
            target: target.clone(),
            node_name: format!("agent-dock-{}", second.mcp_id),
            change_managed,
            backup_count: std::sync::atomic::AtomicUsize::new(0),
            edited: std::sync::atomic::AtomicBool::new(false),
        };
        let request = batch_request(
            &database,
            &store,
            batch_selection(&[first.clone(), second.clone()], true),
            &target,
        );
        let result = publish_batch(&database, &root.paths, &store, &request, &target);
        let content: Value = serde_json::from_slice(&fs::read(&target).unwrap()).unwrap();
        if change_managed {
            assert!(result.is_err());
            assert!(
                content["mcpServers"]
                    .get(format!("agent-dock-{}", first.mcp_id))
                    .is_none()
            );
            assert!(!database.get_mcp(first.mcp_id).unwrap().binding_list[0].enabled);
            assert!(!database.get_mcp(second.mcp_id).unwrap().binding_list[0].enabled);
            assert_eq!(database.list_pending_config_operations().unwrap().len(), 1);
        } else {
            assert_eq!(result.unwrap().status, "committed");
            assert_eq!(content["externalDuringPreparation"], true);
            for mcp in [first, second] {
                assert!(database.get_mcp(mcp.mcp_id).unwrap().binding_list[0].enabled);
            }
            let attempt:u64=database.connection.lock().unwrap().query_row("SELECT json_extract(cursor_json,'$.publicationAttempt') FROM operations WHERE operation_id=?1",[request.operation_id.to_string()],|row|row.get(0)).unwrap();
            assert_eq!(attempt, 2);
            let snapshot_hash: String = database
                .connection
                .lock()
                .unwrap()
                .query_row(
                    "SELECT file_hash FROM tool_snapshots WHERE projection_version='mcp-user-v1'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(
                snapshot_hash,
                crate::platform::filesystem::sha256_file(&target).unwrap()
            );
        }
    }
}

#[test]
fn mcp_tool_sync_stdio_arguments_environment_and_sse_headers_publish_without_plaintext_receipts() {
    let payload=br#"{"mcpServers":{"stdio":{"type":"stdio","command":"fixture-mcp","args":["--token","fixture-argument-authentication-material","","--mode","read"],"env":{"EMPTY":"","API_KEY":"fixture-environment-authentication-material"}},"sse":{"type":"sse","url":"http://127.0.0.1:9/sse","headers":{"X-Fixture-Key":"fixture-header-authentication-material"}}}}"#;
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = memory_store();
    let importer = NativeMcpImporter::default();
    let preview = importer.preview(&database, &store, payload).unwrap();
    let receipt = importer
        .execute(
            &database,
            &store,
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
    let target = root.root.join(".claude.json");
    fs::write(&target, ORIGINAL).unwrap();
    for id in receipt.imported_id_list {
        let mcp = set_enabled(&database, &store, id, true);
        let request = request(&database, &store, &mcp, &target);
        publish(&database, &root.paths, &store, &request, &target).unwrap();
        let root: Value = serde_json::from_slice(&fs::read(&target).unwrap()).unwrap();
        let node = &root["mcpServers"][format!("agent-dock-{id}")];
        if mcp.config.command.is_some() {
            assert_eq!(node["type"], "stdio");
            assert_eq!(
                node["args"],
                json!([
                    "--token",
                    "fixture-argument-authentication-material",
                    "",
                    "--mode",
                    "read"
                ])
            );
            assert_eq!(node["env"]["EMPTY"], "");
            assert_eq!(
                node["env"]["API_KEY"],
                "fixture-environment-authentication-material"
            );
        } else {
            assert_eq!(node["type"], "sse");
            assert_eq!(
                node["headers"]["X-Fixture-Key"],
                "fixture-header-authentication-material"
            );
        }
    }
    let journal: Vec<String> = database
        .transaction(|transaction| {
            let mut query = transaction.prepare("SELECT cursor_json FROM operations")?;
            let row_list = query
                .query_map([], |row| row.get(0))?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(row_list)
        })
        .unwrap();
    let text = journal.join("\n");
    for secret in [
        "fixture-argument-authentication-material",
        "fixture-environment-authentication-material",
        "fixture-header-authentication-material",
        "synthetic-existing-user-secret",
    ] {
        assert!(!text.contains(secret));
    }
}

#[test]
fn mcp_tool_sync_add_replay_update_disable_and_delete_preserve_unmanaged_nodes() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = memory_store();
    let mcp = imported(&database, &store);
    let target = root.root.join(".claude.json");
    fs::write(&target, ORIGINAL).unwrap();
    let request = request(&database, &store, &mcp, &target);
    assert_eq!(
        publish(&database, &root.paths, &store, &request, &target)
            .unwrap()
            .status,
        "committed"
    );
    let published = fs::read(&target).unwrap();
    let native: Value = serde_json::from_slice(&published).unwrap();
    let original: Value = serde_json::from_slice(ORIGINAL).unwrap();
    let name = format!("agent-dock-{}", mcp.mcp_id);
    assert_eq!(
        native["mcpServers"]["user-owned"],
        original["mcpServers"]["user-owned"]
    );
    assert_eq!(native["unknown"], original["unknown"]);
    assert_eq!(
        native["mcpServers"][&name]["headers"]["Authorization"],
        "Bearer synthetic-sync-key-with-no-real-account"
    );
    assert_eq!(
        publish(&database, &root.paths, &store, &request, &target)
            .unwrap()
            .status,
        "committed"
    );
    assert_eq!(fs::read(&target).unwrap(), published);
    assert_eq!(database.list_pending_config_operations().unwrap().len(), 0);
    assert!(McpService::delete(&database, Uuid::new_v4(), mcp.mcp_id, mcp.revision, true).is_err());
    let mut changed = request.clone();
    changed.confirm = false;
    assert!(publish(&database, &root.paths, &store, &changed, &target).is_err());
    changed = request.clone();
    changed.expected_config_hash = "a".repeat(64);
    assert!(matches!(
        publish(&database, &root.paths, &store, &changed, &target)
            .unwrap_err()
            .code,
        ErrorCode::OperationIdConflict
    ));
    // 不相关外部编辑不会取消既有节点归属。
    let mut external = native.clone();
    external["externalSetting"] = json!({"new": true});
    fs::write(&target, serde_json::to_vec(&external).unwrap()).unwrap();
    let mut config = mcp.config.clone();
    config.url = Some("http://127.0.0.1:9/updated".into());
    let updated = McpService::save(
        &database,
        &store,
        &McpWriteRequest {
            operation_id: Uuid::new_v4(),
            mcp_id: Some(mcp.mcp_id),
            expected_revision: mcp.revision,
            name: mcp.name.clone(),
            description: mcp.description.clone(),
            config,
            binding_patch_list: vec![],
            confirm: true,
        },
    )
    .unwrap();
    let update = self::request(&database, &store, &updated, &target);
    publish(&database, &root.paths, &store, &update, &target).unwrap();
    let content: Value = serde_json::from_slice(&fs::read(&target).unwrap()).unwrap();
    assert_eq!(
        content["mcpServers"][&name]["url"],
        "http://127.0.0.1:9/updated"
    );
    assert_eq!(content["externalSetting"], external["externalSetting"]);
    let disabled = set_enabled(&database, &store, mcp.mcp_id, false);
    let removal = self::request(&database, &store, &disabled, &target);
    publish(&database, &root.paths, &store, &removal, &target).unwrap();
    let content: Value = serde_json::from_slice(&fs::read(&target).unwrap()).unwrap();
    assert!(content["mcpServers"].get(&name).is_none());
    assert!(content["mcpServers"].get("user-owned").is_some());
    assert!(
        database
            .mcp_tool_ownership(
                mcp.mcp_id,
                &ToolId::ClaudeCode,
                &crate::platform::lock::normalize_target_path(&target).unwrap()
            )
            .unwrap()
            .is_some()
    );
    let reference_list = database.mcp_credential_refs(mcp.mcp_id).unwrap();
    for reference in reference_list {
        store.delete(&reference.reference).unwrap();
    }
    McpService::delete(
        &database,
        Uuid::new_v4(),
        mcp.mcp_id,
        disabled.revision,
        true,
    )
    .unwrap();
}

#[test]
fn mcp_tool_sync_same_name_unknown_or_modified_node_is_never_adopted() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = memory_store();
    let mcp = imported(&database, &store);
    let target = root.root.join(".claude.json");
    let name = format!("agent-dock-{}", mcp.mcp_id);
    let mut original: Value = serde_json::from_slice(ORIGINAL).unwrap();
    original["mcpServers"][&name] = json!({"type":"http","url":"http://127.0.0.1:9/mcp"});
    let before = serde_json::to_vec(&original).unwrap();
    fs::write(&target, &before).unwrap();
    assert!(matches!(
        McpToolSyncService::preview_at(
            &database,
            &store,
            selection(&mcp),
            &contract(),
            &target,
            "2.1.220"
        )
        .unwrap_err()
        .code,
        ErrorCode::ExternalModified
    ));
    assert_eq!(fs::read(&target).unwrap(), before);
    assert!(
        database
            .list_pending_config_operations()
            .unwrap()
            .is_empty()
    );
    fs::write(&target, ORIGINAL).unwrap();
    let request = request(&database, &store, &mcp, &target);
    publish(&database, &root.paths, &store, &request, &target).unwrap();
    let mut content: Value = serde_json::from_slice(&fs::read(&target).unwrap()).unwrap();
    content["mcpServers"][&name]["url"] = json!("http://127.0.0.1:9/external");
    let before = serde_json::to_vec(&content).unwrap();
    fs::write(&target, &before).unwrap();
    let disabled = set_enabled(&database, &store, mcp.mcp_id, false);
    assert!(matches!(
        McpToolSyncService::preview_at(
            &database,
            &store,
            selection(&disabled),
            &contract(),
            &target,
            "2.1.220"
        )
        .unwrap_err()
        .code,
        ErrorCode::ExternalModified
    ));
    assert_eq!(fs::read(&target).unwrap(), before);
}

#[test]
fn mcp_tool_sync_database_commit_failure_keeps_original_id_and_encrypted_rollback() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = memory_store();
    let mcp = imported(&database, &store);
    let target = root.root.join(".claude.json");
    fs::write(&target, ORIGINAL).unwrap();
    let request = request(&database, &store, &mcp, &target);
    database.connection.lock().unwrap().execute_batch("CREATE TRIGGER fail_mcp_sync_commit BEFORE UPDATE OF status ON operations WHEN NEW.operation_kind='mcp_sync' AND NEW.status='committed' BEGIN SELECT RAISE(ABORT,'synthetic commit failure'); END;").unwrap();
    let error = publish(&database, &root.paths, &store, &request, &target).unwrap_err();
    assert_eq!(error.operation_id, Some(request.operation_id));
    assert_ne!(fs::read(&target).unwrap(), ORIGINAL);
    let pending = database.list_pending_config_operations().unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].operation.operation_id, request.operation_id);
    assert_eq!(pending[0].operation_type, "mcp_tool_sync");
    let plan = database.config_rollback_plan(request.operation_id).unwrap();
    let backup = plan.file_list[0].rollback_plan.as_ref().unwrap();
    let encrypted = fs::read(root.paths.encrypted_backup_path(backup.backup_id)).unwrap();
    assert!(!String::from_utf8_lossy(&encrypted).contains("synthetic-"));
    let restored =
        crate::platform::backup::decrypt_with_keychain(&store, &backup.keychain_ref, &encrypted)
            .unwrap();
    assert_eq!(restored.content.bytes(), ORIGINAL);
    assert!(
        database
            .mcp_tool_ownership(
                mcp.mcp_id,
                &ToolId::ClaudeCode,
                &crate::platform::lock::normalize_target_path(&target).unwrap()
            )
            .unwrap()
            .is_none()
    );
    assert!(matches!(
        publish(&database, &root.paths, &store, &request, &target)
            .unwrap_err()
            .code,
        ErrorCode::RecoveryRequired
    ));
    let recovery = ConfigRecoveryRequest {
        operation_id: request.operation_id,
        confirm: true,
    };
    assert_eq!(
        ToolService::rollback_pending(&database, &root.paths, &store, &recovery)
            .unwrap()
            .status,
        "rolled_back"
    );
    assert_eq!(fs::read(&target).unwrap(), ORIGINAL);
    assert_eq!(
        ToolService::rollback_pending(&database, &root.paths, &store, &recovery)
            .unwrap()
            .status,
        "rolled_back"
    );
    assert_eq!(
        publish(&database, &root.paths, &store, &request, &target)
            .unwrap()
            .status,
        "rolled_back"
    );
}

#[test]
fn mcp_tool_sync_stale_input_bad_json_and_wrong_version_have_no_file_side_effects() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = memory_store();
    let mcp = imported(&database, &store);
    let target = root.root.join(".claude.json");
    fs::write(&target, ORIGINAL).unwrap();
    let request = request(&database, &store, &mcp, &target);
    fs::write(&target, b"{\"external\":true}").unwrap();
    assert!(matches!(
        publish(&database, &root.paths, &store, &request, &target)
            .unwrap_err()
            .code,
        ErrorCode::ExternalModified
    ));
    fs::write(&target, ORIGINAL).unwrap();
    assert!(matches!(
        McpToolSyncService::execute_at(
            &database,
            &root.paths,
            &store,
            &request,
            &contract(),
            &target,
            "2.1.221",
            None
        )
        .unwrap_err()
        .code,
        ErrorCode::UnsupportedVersion
    ));
    assert_eq!(fs::read(&target).unwrap(), ORIGINAL);
    fs::write(&target, b"{\"mcpServers\":{},\"mcpServers\":{}}").unwrap();
    assert!(matches!(
        McpToolSyncService::preview_at(
            &database,
            &store,
            selection(&mcp),
            &contract(),
            &target,
            "2.1.220"
        )
        .unwrap_err()
        .code,
        ErrorCode::ParseFailed
    ));
    assert!(
        database
            .list_pending_config_operations()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn mcp_tool_sync_no_change_does_not_rewrite_or_duplicate_first_restore_point() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = memory_store();
    let mcp = imported(&database, &store);
    let target = root.root.join(".claude.json");
    fs::write(&target, ORIGINAL).unwrap();
    let first = request(&database, &store, &mcp, &target);
    publish(&database, &root.paths, &store, &first, &target).unwrap();
    let before = fs::metadata(&target).unwrap().modified().unwrap();
    let content = fs::read(&target).unwrap();
    let next = request(&database, &store, &mcp, &target);
    publish(&database, &root.paths, &store, &next, &target).unwrap();
    assert_eq!(fs::metadata(&target).unwrap().modified().unwrap(), before);
    assert_eq!(fs::read(&target).unwrap(), content);
    let backups = database
        .list_backups(&BackupListRequest {
            backup_type: None,
            cursor: None,
            limit: 100,
        })
        .unwrap();
    assert_eq!(
        backups
            .items
            .iter()
            .filter(|backup| backup.backup_type == "tool_first_write")
            .count(),
        1
    );
    assert_eq!(
        backups
            .items
            .iter()
            .filter(|backup| backup.backup_type == "operation_rollback")
            .count(),
        1
    );
}

#[test]
fn mcp_tool_sync_missing_key_and_active_credential_rotation_are_rejected() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = memory_store();
    let mcp = imported(&database, &store);
    let target = root.root.join(".claude.json");
    fs::write(&target, ORIGINAL).unwrap();
    let request = request(&database, &store, &mcp, &target);
    publish(&database, &root.paths, &store, &request, &target).unwrap();
    let refs = database.mcp_credential_refs(mcp.mcp_id).unwrap();
    let plan = crate::domain::mcp::McpCredentialPlan {
        operation_id: Uuid::new_v4(),
        mcp_id: mcp.mcp_id,
        expected_revision: mcp.revision,
        delete_owner: false,
        previous_ref_list: refs.clone(),
        target_ref_list: vec![],
        request_hash: "a".repeat(64),
    };
    assert!(database.mcp_credential_prepare(&plan).is_err());
    store.delete(&refs[0].reference).unwrap();
    let before = fs::read(&target).unwrap();
    assert!(
        McpToolSyncService::preview_at(
            &database,
            &store,
            selection(&mcp),
            &contract(),
            &target,
            "2.1.220"
        )
        .is_err()
    );
    assert_eq!(fs::read(&target).unwrap(), before);
}

#[test]
fn mcp_tool_sync_interruption_is_classified_and_external_changes_block_rollback() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = memory_store();
    let mcp = imported(&database, &store);
    let target = root.root.join(".claude.json");
    fs::write(&target, ORIGINAL).unwrap();
    let request = request(&database, &store, &mcp, &target);
    database.connection.lock().unwrap().execute_batch("CREATE TRIGGER fail_mcp_sync_commit BEFORE UPDATE OF status ON operations WHEN NEW.operation_kind='mcp_sync' AND NEW.status='committed' BEGIN SELECT RAISE(ABORT,'synthetic commit failure'); END;").unwrap();
    publish(&database, &root.paths, &store, &request, &target).unwrap_err();
    database
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE operations SET status='running',phase='publishing' WHERE operation_id=?1",
            [request.operation_id.to_string()],
        )
        .unwrap();
    assert_eq!(database.recover_interrupted_config_operations().unwrap(), 1);
    fs::write(&target, b"{\"external\":true}").unwrap();
    assert!(matches!(
        ToolService::rollback_pending(
            &database,
            &root.paths,
            &store,
            &ConfigRecoveryRequest {
                operation_id: request.operation_id,
                confirm: true
            }
        )
        .unwrap_err()
        .code,
        ErrorCode::ExternalModified
    ));
    assert_eq!(fs::read(&target).unwrap(), b"{\"external\":true}");
    assert_eq!(database.list_pending_config_operations().unwrap().len(), 1);
}

struct ExternalEditStore {
    memory: MemoryCredentialStore,
    target: PathBuf,
    node_name: String,
    change_managed: bool,
    backup_count: std::sync::atomic::AtomicUsize,
    edited: std::sync::atomic::AtomicBool,
}
impl CredentialStore for ExternalEditStore {
    fn get(
        &self,
        reference: &crate::domain::credential::CredentialRef,
    ) -> Result<Option<SecretValue>, CommandError> {
        if reference.account.starts_with("backup/")
            && self.backup_count.load(std::sync::atomic::Ordering::SeqCst) >= 2
            && !self.edited.swap(true, std::sync::atomic::Ordering::SeqCst)
        {
            let mut content: Value =
                serde_json::from_slice(&fs::read(&self.target).unwrap()).unwrap();
            if self.change_managed {
                content["mcpServers"][&self.node_name] =
                    json!({"type":"http","url":"http://127.0.0.1:9/external"});
            } else {
                content["externalDuringPreparation"] = json!(true);
            }
            fs::write(&self.target, serde_json::to_vec(&content).unwrap()).unwrap();
        }
        self.memory.get(reference)
    }
    fn set(
        &self,
        reference: &crate::domain::credential::CredentialRef,
        value: &SecretValue,
    ) -> Result<(), CommandError> {
        if reference.account.starts_with("backup/") {
            self.backup_count
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        self.memory.set(reference, value)
    }
    fn delete(
        &self,
        reference: &crate::domain::credential::CredentialRef,
    ) -> Result<(), CommandError> {
        self.memory.delete(reference)
    }
}

#[test]
fn mcp_tool_sync_rebases_unrelated_edit_but_stops_when_managed_node_changes_during_preparation() {
    for change_managed in [false, true] {
        let root = TestRoot::new();
        let database = Database::open(&root.paths).unwrap();
        let memory = memory_store();
        let mcp = imported(&database, &memory);
        let target = root.root.join(".claude.json");
        fs::write(&target, ORIGINAL).unwrap();
        let store = ExternalEditStore {
            memory,
            target: target.clone(),
            node_name: format!("agent-dock-{}", mcp.mcp_id),
            change_managed,
            backup_count: std::sync::atomic::AtomicUsize::new(0),
            edited: std::sync::atomic::AtomicBool::new(false),
        };
        let request = request(&database, &store, &mcp, &target);
        let result = publish(&database, &root.paths, &store, &request, &target);
        let native: Value = serde_json::from_slice(&fs::read(&target).unwrap()).unwrap();
        assert_eq!(
            native["mcpServers"]["user-owned"],
            serde_json::from_slice::<Value>(ORIGINAL).unwrap()["mcpServers"]["user-owned"]
        );
        if change_managed {
            assert!(result.is_err());
            assert_eq!(
                native["mcpServers"][&store.node_name]["url"],
                "http://127.0.0.1:9/external"
            );
            assert_eq!(database.list_pending_config_operations().unwrap().len(), 1);
        } else {
            assert_eq!(result.unwrap().status, "committed");
            assert_eq!(native["externalDuringPreparation"], true);
            assert_eq!(
                native["mcpServers"][&store.node_name]["headers"]["Authorization"],
                "Bearer synthetic-sync-key-with-no-real-account"
            );
            let attempt:u64=database.connection.lock().unwrap().query_row("SELECT json_extract(cursor_json,'$.publicationAttempt') FROM operations WHERE operation_id=?1",[request.operation_id.to_string()],|row|row.get(0)).unwrap();
            assert_eq!(attempt, 2);
        }
    }
}

#[cfg(windows)]
#[test]
#[ignore = "需要显式的随机隔离根目录、Claude Code 2.1.220 和 Windows 系统密钥链"]
fn mcp_tool_sync_real_claude_and_system_keychain_production_entry() {
    use crate::domain::credential::CredentialRef;
    use crate::platform::credential::SystemCredentialStore;
    struct ScopedStore(Mutex<Vec<CredentialRef>>);
    impl CredentialStore for ScopedStore {
        fn get(&self, r: &CredentialRef) -> Result<Option<SecretValue>, CommandError> {
            SystemCredentialStore.get(r)
        }
        fn set(&self, r: &CredentialRef, v: &SecretValue) -> Result<(), CommandError> {
            self.0.lock().unwrap().push(r.clone());
            SystemCredentialStore.set(r, v)
        }
        fn delete(&self, r: &CredentialRef) -> Result<(), CommandError> {
            SystemCredentialStore.delete(r)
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
        PathBuf::from(std::env::var_os("AGENT_DOCK_MCP_SYNC_ROOT").expect("需要明确隔离根目录"));
    let id = root
        .file_name()
        .unwrap()
        .to_str()
        .unwrap()
        .strip_prefix("claude-mcp-sync-")
        .unwrap();
    assert_eq!(Uuid::parse_str(id).unwrap().get_version_num(), 4);
    assert_eq!(
        fs::read_to_string(root.join(".agent-dock-fixture")).unwrap(),
        id
    );
    let config = PathBuf::from(std::env::var_os("CLAUDE_CONFIG_DIR").unwrap());
    assert_eq!(config, root.join("claude"));
    let target = config.join(".claude.json");
    assert!(!target.exists(), "拒绝覆盖已有源文件");
    fs::create_dir_all(&config).unwrap();
    let executable = PathBuf::from(std::env::var_os("AGENT_DOCK_CLAUDE_MCP_EXECUTABLE").unwrap());
    let run = |args: &[&str]| {
        use std::os::windows::process::CommandExt;
        std::process::Command::new(&executable)
            .args(args)
            .current_dir(&root)
            .env("CLAUDE_CONFIG_DIR", &config)
            .env("DISABLE_TELEMETRY", "1")
            .env("DISABLE_ERROR_REPORTING", "1")
            .creation_flags(0x08000000)
            .output()
            .unwrap()
    };
    let version = run(&["--version"]);
    assert!(version.status.success());
    assert_eq!(
        String::from_utf8_lossy(&version.stdout).trim(),
        "2.1.220 (Claude Code)"
    );
    fs::write(&target, ORIGINAL).unwrap();
    let paths = AppPaths::from_root(root.join("app")).unwrap();
    let database = Database::open(&paths).unwrap();
    let store = ScopedStore(Mutex::new(vec![]));
    let mcp = imported(&database, &store);
    let preview = McpToolSyncService::preview(&database, &paths, &store, selection(&mcp)).unwrap();
    assert_eq!(preview.action, "add");
    assert_eq!(preview.observed_version, "2.1.220");
    let request = McpToolSyncRequest {
        operation_id: Uuid::new_v4(),
        selection: preview.selection,
        expected_config_hash: preview.config_hash,
        expected_cli_revision: preview.cli_revision,
        confirm: true,
    };
    assert_eq!(
        McpToolSyncService::execute(&database, &paths, &store, request.clone())
            .unwrap()
            .status,
        "committed"
    );
    let name = format!("agent-dock-{}", mcp.mcp_id);
    let observed = run(&["mcp", "get", &name]);
    // 仅合成回环端口，可连接失败；这里核实原生读取到本应用投影的节点与 URL。
    let stdout = String::from_utf8_lossy(&observed.stdout);
    assert!(stdout.contains(&name));
    assert!(stdout.contains("http://127.0.0.1:9/mcp"));
    assert!(stdout.contains("User config"));
    let before = fs::read(&target).unwrap();
    assert_eq!(
        McpToolSyncService::execute(&database, &paths, &store, request.clone())
            .unwrap()
            .status,
        "committed"
    );
    assert_eq!(fs::read(&target).unwrap(), before);
    let disabled = set_enabled(&database, &store, mcp.mcp_id, false);
    let preview =
        McpToolSyncService::preview(&database, &paths, &store, selection(&disabled)).unwrap();
    assert_eq!(preview.action, "remove");
    let remove = McpToolSyncRequest {
        operation_id: Uuid::new_v4(),
        selection: preview.selection,
        expected_config_hash: preview.config_hash,
        expected_cli_revision: preview.cli_revision,
        confirm: true,
    };
    McpToolSyncService::execute(&database, &paths, &store, remove).unwrap();
    let after: Value = serde_json::from_slice(&fs::read(&target).unwrap()).unwrap();
    assert!(after["mcpServers"].get(&name).is_none());
    assert_eq!(
        after["mcpServers"]["user-owned"],
        serde_json::from_slice::<Value>(ORIGINAL).unwrap()["mcpServers"]["user-owned"]
    );
    let observed_removed = run(&["mcp", "get", &name]);
    assert!(!observed_removed.status.success());

    // 批量入口不得预先改绑定；由正式发布后的同事务提交统一启停。
    let first_disabled = database.get_mcp(mcp.mcp_id).unwrap();
    let second = imported(&database, &store);
    let second_disabled = set_enabled(&database, &store, second.mcp_id, false);
    let disabled_list = vec![first_disabled, second_disabled];
    let batch_preview = McpToolSyncService::batch_preview(
        &database,
        &paths,
        &store,
        batch_selection(&disabled_list, true),
    )
    .unwrap();
    assert!(
        batch_preview
            .item_list
            .iter()
            .all(|item| item.action == "add")
    );
    let batch_enable = McpToolBatchRequest {
        operation_id: Uuid::new_v4(),
        selection: batch_preview.selection,
        expected_config_hash: batch_preview.config_hash,
        expected_cli_revision: batch_preview.cli_revision,
        confirm: true,
    };
    McpToolSyncService::batch_execute(&database, &paths, &store, batch_enable.clone()).unwrap();
    let enabled_list: Vec<_> = disabled_list
        .iter()
        .map(|mcp| database.get_mcp(mcp.mcp_id).unwrap())
        .collect();
    for mcp in &enabled_list {
        assert!(mcp.binding_list[0].enabled);
        let native = run(&["mcp", "get", &format!("agent-dock-{}", mcp.mcp_id)]);
        assert!(native.status.success());
        assert!(String::from_utf8_lossy(&native.stdout).contains("User config"));
    }
    let batch_content = fs::read(&target).unwrap();
    McpToolSyncService::batch_execute(&database, &paths, &store, batch_enable).unwrap();
    assert_eq!(fs::read(&target).unwrap(), batch_content);
    let batch_preview = McpToolSyncService::batch_preview(
        &database,
        &paths,
        &store,
        batch_selection(&enabled_list, false),
    )
    .unwrap();
    assert!(
        batch_preview
            .item_list
            .iter()
            .all(|item| item.action == "remove")
    );
    let batch_disable = McpToolBatchRequest {
        operation_id: Uuid::new_v4(),
        selection: batch_preview.selection,
        expected_config_hash: batch_preview.config_hash,
        expected_cli_revision: batch_preview.cli_revision,
        confirm: true,
    };
    McpToolSyncService::batch_execute(&database, &paths, &store, batch_disable).unwrap();
    let final_content: Value = serde_json::from_slice(&fs::read(&target).unwrap()).unwrap();
    for mcp in &enabled_list {
        assert!(!database.get_mcp(mcp.mcp_id).unwrap().binding_list[0].enabled);
        assert!(
            final_content["mcpServers"]
                .get(format!("agent-dock-{}", mcp.mcp_id))
                .is_none()
        );
    }
    assert_eq!(final_content["mcpServers"].as_object().unwrap().len(), 1);
    assert_eq!(
        final_content["mcpServers"]["user-owned"],
        serde_json::from_slice::<Value>(ORIGINAL).unwrap()["mcpServers"]["user-owned"]
    );
    let snapshot_hash: String = database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT file_hash FROM tool_snapshots WHERE projection_version='mcp-user-v1'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        snapshot_hash,
        crate::platform::filesystem::sha256_file(&target).unwrap()
    );
    let reference_list = store.0.lock().unwrap().clone();
    for reference in &reference_list {
        store.delete(reference).unwrap();
        assert!(store.get(reference).unwrap().is_none());
    }
    let report = json!({"version":"2.1.220","executableSha256":crate::platform::filesystem::sha256_file(&executable).unwrap(),"productionPreviewExecute":true,"nativeReadObserved":true,"nativeGetExitCode":observed.status.code(),"sameIdReplay":true,"disabledNodeRemoved":true,"unmanagedNodePreserved":true,"batchProductionPreviewExecute":true,"batchServiceCount":2,"batchNativeReadObserved":true,"batchBindingEnableDisableConsistent":true,"batchSameIdReplay":true,"snapshotHashConsistent":true,"credentialReferenceCountCleaned":reference_list.len(),"pendingCount":database.list_pending_config_operations().unwrap().len(),"sourceDirectoryIsExplicit":true,"remoteAccountUsed":false});
    fs::write(
        root.join("sync-report.json"),
        serde_json::to_vec_pretty(&report).unwrap(),
    )
    .unwrap();
}
