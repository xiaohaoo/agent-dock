use super::*;
use crate::{
    application::{
        prompt_native_import_service::PromptNativeImportService, prompt_service::PromptService,
        prompt_sync_service::PromptSyncService, tool_service::ToolService,
    },
    config::{contract::ToolContract, prompt_markdown},
    domain::{prompt::PromptBindingPatch, prompt_sync::*},
    platform::{filesystem::sha256_bytes, lock},
};
use std::path::Path;

const ORIGINAL: &[u8] =
    b"\xef\xbb\xbf# Existing native instructions\r\nImported original d38b04.\r\n";
fn selection() -> PromptSyncSelection {
    PromptSyncSelection {
        tool_id: ToolId::ClaudeCode,
        target_path: "CLAUDE.md".into(),
    }
}
fn contract() -> ToolContract {
    contract::catalog()
        .unwrap()
        .into_iter()
        .find(|item| item.tool_id == ToolId::ClaudeCode)
        .unwrap()
}
fn preview(
    database: &Database,
    store: &dyn CredentialStore,
    target: &Path,
) -> Result<PromptNativePreview, CommandError> {
    PromptNativeImportService::preview_at(
        database,
        store,
        selection(),
        &contract(),
        target,
        "2.1.220",
    )
}
fn request(database: &Database, store: &dyn CredentialStore, target: &Path) -> PromptSyncRequest {
    let preview = preview(database, store, target).unwrap();
    PromptSyncRequest {
        operation_id: Uuid::new_v4(),
        selection: preview.selection,
        expected_source_hash: preview.source_hash,
        expected_config_hash: preview.config_hash,
        expected_cli_revision: None,
        confirm: true,
    }
}
fn publish(
    database: &Database,
    paths: &AppPaths,
    store: &dyn CredentialStore,
    request: &PromptSyncRequest,
    target: &Path,
    native: bool,
) -> Result<OperationAccepted, CommandError> {
    PromptSyncService::execute_at(
        database,
        paths,
        store,
        request,
        &contract(),
        target,
        "2.1.220",
        None,
        native,
    )
}
fn sync(
    database: &Database,
    paths: &AppPaths,
    store: &dyn CredentialStore,
    target: &Path,
) -> PromptSyncRequest {
    let preview =
        PromptSyncService::preview_at(database, store, selection(), &contract(), target, "2.1.220")
            .unwrap();
    let request = PromptSyncRequest {
        operation_id: Uuid::new_v4(),
        selection: preview.selection,
        expected_source_hash: preview.source_hash,
        expected_config_hash: preview.config_hash,
        expected_cli_revision: None,
        confirm: true,
    };
    publish(database, paths, store, &request, target, false).unwrap();
    request
}

#[test]
fn prompt_native_import_adopts_once_edits_and_disables_without_duplicate_original() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    let target = root.root.join("CLAUDE.md");
    fs::write(&target, ORIGINAL).unwrap();
    let first = preview(&database, &store, &target).unwrap();
    assert_eq!(first.existing_prompt_count, 0);
    assert_eq!(first.content.as_bytes(), &ORIGINAL[3..]);
    assert_eq!(fs::read(&target).unwrap(), ORIGINAL);
    assert!(
        database
            .list_prompts(&PromptListRequest {
                query: None,
                cursor: None,
                limit: 10
            })
            .unwrap()
            .items
            .is_empty()
    );
    let request = request(&database, &store, &target);
    assert_eq!(
        publish(&database, &root.paths, &store, &request, &target, true)
            .unwrap()
            .status,
        "committed"
    );
    assert!(matches!(
        database
            .prompt_native_status(request.operation_id)
            .unwrap()
            .result,
        Some(crate::domain::operation::OperationResult::Committed)
    ));
    let original_published = fs::read(&target).unwrap();
    let text = String::from_utf8(original_published.clone()).unwrap();
    assert!(original_published.starts_with(b"\xef\xbb\xbf"));
    assert_eq!(text.matches("Imported original d38b04.").count(), 1);
    let prompt = database.get_prompt(request.operation_id).unwrap();
    assert_eq!(prompt.content, first.content);
    assert!(prompt.enabled && prompt.binding_list[0].enabled);
    let provenance: (String, String) = database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT source_path,source_hash FROM prompts WHERE id=?1",
            [prompt.prompt_id.to_string()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(
        provenance,
        (
            lock::normalize_target_path(&target).unwrap(),
            sha256_bytes(ORIGINAL)
        )
    );
    assert_eq!(
        publish(&database, &root.paths, &store, &request, &target, true)
            .unwrap()
            .status,
        "committed"
    );
    assert_eq!(fs::read(&target).unwrap(), original_published);
    assert!(matches!(
        preview(&database, &store, &target).unwrap_err().code,
        ErrorCode::Conflict
    ));
    let ordinary = sync(&database, &root.paths, &store, &target);
    assert!(
        database
            .prompt_native_status(ordinary.operation_id)
            .is_err()
    );
    assert!(database.prompt_native_status(Uuid::new_v4()).is_err());
    assert_eq!(fs::read(&target).unwrap(), original_published);
    let updated = PromptService::save(
        &database,
        &store,
        &PromptWriteRequest {
            operation_id: Uuid::new_v4(),
            prompt_id: Some(prompt.prompt_id),
            expected_revision: 0,
            name: prompt.name.clone(),
            prompt_type: prompt.prompt_type.clone(),
            content: "Edited imported instruction 52bba9.".into(),
            enabled: true,
            binding_patch_list: vec![],
            confirm: true,
        },
    )
    .unwrap();
    sync(&database, &root.paths, &store, &target);
    let text = fs::read_to_string(&target).unwrap();
    assert!(!text.contains("d38b04"));
    assert_eq!(
        text.matches("Edited imported instruction 52bba9.").count(),
        1
    );
    PromptService::set_enabled(
        &database,
        &store,
        &PromptSetEnabledRequest {
            operation_id: Uuid::new_v4(),
            prompt_id: prompt.prompt_id,
            tool_id: ToolId::ClaudeCode,
            target_path: "CLAUDE.md".into(),
            expected_revision: updated.binding_list[0].revision,
            enabled: false,
            confirm: true,
        },
    )
    .unwrap();
    sync(&database, &root.paths, &store, &target);
    assert_eq!(fs::read(&target).unwrap(), b"\xef\xbb\xbf");
    let first_restore = database
        .prompt_sync_first_restore_point(&ToolId::ClaudeCode)
        .unwrap()
        .unwrap();
    let envelope = fs::read(root.paths.encrypted_backup_path(first_restore.backup_id)).unwrap();
    assert!(!String::from_utf8_lossy(&envelope).contains("d38b04"));
    assert_eq!(
        crate::platform::backup::decrypt_with_keychain(
            &store,
            &first_restore.keychain_ref,
            &envelope
        )
        .unwrap()
        .content
        .bytes(),
        ORIGINAL
    );
    let cursor: String = database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT cursor_json FROM operations WHERE operation_id=?1",
            [request.operation_id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    assert!(!cursor.contains("d38b04") && !cursor.contains("Existing native instructions"));
    assert!(
        database
            .list_pending_config_operations()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn prompt_native_import_commit_failure_keeps_no_resource_and_recovers_original_id_after_restart() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    let target = root.root.join("CLAUDE.md");
    fs::write(&target, ORIGINAL).unwrap();
    let request = request(&database, &store, &target);
    database.connection.lock().unwrap().execute_batch("CREATE TRIGGER fail_native_insert BEFORE INSERT ON prompts BEGIN SELECT RAISE(ABORT,'fixture-native-insert'); END;").unwrap();
    let error = publish(&database, &root.paths, &store, &request, &target, true).unwrap_err();
    assert_eq!(error.operation_id, Some(request.operation_id));
    assert_ne!(fs::read(&target).unwrap(), ORIGINAL);
    assert!(database.get_prompt(request.operation_id).is_err());
    assert_eq!(
        database.list_pending_config_operations().unwrap()[0].operation_type,
        "prompt_native_import"
    );
    let snapshot_count: u64 = database
        .connection
        .lock()
        .unwrap()
        .query_row("SELECT count(*) FROM tool_snapshots", [], |row| row.get(0))
        .unwrap();
    assert_eq!(snapshot_count, 0);
    assert!(matches!(
        preview(&database, &store, &target).unwrap_err().code,
        ErrorCode::RecoveryRequired
    ));
    database
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE operations SET status='running',phase='publishing' WHERE operation_id=?1",
            [request.operation_id.to_string()],
        )
        .unwrap();
    drop(database);
    let database = Database::open(&root.paths).unwrap();
    assert!(matches!(
        database
            .operation_status(request.operation_id)
            .unwrap()
            .status,
        crate::domain::operation::OperationStatus::RecoveryRequired
    ));
    assert_eq!(database.recover_interrupted_config_operations().unwrap(), 0);
    let recovery = ToolService::rollback_pending(
        &database,
        &root.paths,
        &store,
        &crate::domain::ConfigRecoveryRequest {
            operation_id: request.operation_id,
            confirm: true,
        },
    )
    .unwrap();
    assert_eq!(recovery.status, "rolled_back");
    assert!(matches!(
        database
            .prompt_native_status(request.operation_id)
            .unwrap()
            .status,
        crate::domain::operation::OperationStatus::RolledBack
    ));
    assert_eq!(fs::read(&target).unwrap(), ORIGINAL);
    assert!(database.get_prompt(request.operation_id).is_err());
    assert_eq!(
        publish(&database, &root.paths, &store, &request, &target, true)
            .unwrap()
            .status,
        "rolled_back"
    );
}

#[test]
fn prompt_native_import_stale_file_local_sources_and_reused_request_id_refuse() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    let target = root.root.join("CLAUDE.md");
    fs::write(&target, ORIGINAL).unwrap();
    let old = request(&database, &store, &target);
    fs::write(&target, b"External edit before confirmation").unwrap();
    assert!(matches!(
        publish(&database, &root.paths, &store, &old, &target, true)
            .unwrap_err()
            .code,
        ErrorCode::ExternalModified
    ));
    assert_eq!(
        fs::read(&target).unwrap(),
        b"External edit before confirmation"
    );
    fs::write(&target, ORIGINAL).unwrap();
    PromptService::save(
        &database,
        &store,
        &PromptWriteRequest {
            operation_id: Uuid::new_v4(),
            prompt_id: None,
            expected_revision: 0,
            name: "已有资源".into(),
            prompt_type: "system".into(),
            content: "Keep an existing local resource".into(),
            enabled: true,
            binding_patch_list: vec![PromptBindingPatch {
                tool_id: ToolId::ClaudeCode,
                target_path: "CLAUDE.md".into(),
                enabled: true,
                sort_order: 4,
                expected_revision: 0,
            }],
            confirm: true,
        },
    )
    .unwrap();
    assert!(matches!(
        publish(&database, &root.paths, &store, &old, &target, true)
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    ));
    assert!(
        database
            .list_pending_config_operations()
            .unwrap()
            .is_empty()
    );
    let fresh = request(&database, &store, &target);
    publish(&database, &root.paths, &store, &fresh, &target, true).unwrap();
    let text = fs::read_to_string(&target).unwrap();
    assert_eq!(text.matches("d38b04").count(), 1);
    assert!(text.find("Keep an existing local resource").unwrap() < text.find("d38b04").unwrap());
    let mut changed = fresh;
    changed.expected_source_hash = "f".repeat(64);
    assert!(matches!(
        publish(&database, &root.paths, &store, &changed, &target, true)
            .unwrap_err()
            .code,
        ErrorCode::OperationIdConflict
    ));
    changed.expected_source_hash = old.expected_source_hash;
    // 同一个操作 ID 不能换成普通同步来复用初次接管的授权。
    assert!(matches!(
        publish(&database, &root.paths, &store, &changed, &target, false)
            .unwrap_err()
            .code,
        ErrorCode::OperationIdConflict
    ));
}

#[test]
fn prompt_native_import_parser_enforces_utf8_nonempty_markers_controls_and_body_budget() {
    for bytes in [
        b"".as_slice(),
        b" \r\n\t",
        b"\xef\xbb\xbf",
        b"\xff",
        b"hello\0world",
        b"hello\x01world",
        b"<!-- agent-dock:prompt:unknown:begin -->",
        b"\n<!-- agent-dock:prompts:begin -->\npartial",
    ] {
        assert!(prompt_markdown::read_native_source(bytes).is_err());
    }
    assert_eq!(
        prompt_markdown::read_native_source(&vec![b'a'; 1024 * 1024])
            .unwrap()
            .len(),
        1024 * 1024
    );
    assert!(prompt_markdown::read_native_source(&vec![b'a'; 1024 * 1024 + 1]).is_err());
}

#[test]
fn prompt_native_import_rejects_secrets_missing_keys_and_unverified_contracts_before_publication() {
    let root = TestRoot::new();
    let (database, store) = super::portable_export::fixture(&root);
    let target = root.root.join("CLAUDE.md");
    for text in [
        "Authorization: Bearer synthetic-native-value",
        "opaque-export-fixture-credential-2048",
    ] {
        fs::write(&target, text).unwrap();
        let error = preview(&database, &store, &target).unwrap_err();
        assert!(matches!(error.code, ErrorCode::CredentialConflict));
        assert!(!serde_json::to_string(&error).unwrap().contains(text));
        assert_eq!(fs::read_to_string(&target).unwrap(), text);
    }
    fs::write(&target, ORIGINAL).unwrap();
    assert!(matches!(
        preview(
            &database,
            &MemoryCredentialStore(Mutex::new(HashMap::new())),
            &target
        )
        .unwrap_err()
        .code,
        ErrorCode::KeychainUnavailable
    ));
    assert!(
        PromptNativeImportService::preview_at(
            &database,
            &store,
            selection(),
            &contract(),
            &target,
            "2.1.221"
        )
        .is_err()
    );
    assert!(
        PromptNativeImportService::preview_at(
            &database,
            &store,
            PromptSyncSelection {
                tool_id: ToolId::Codex,
                target_path: "AGENTS.md".into()
            },
            &contract(),
            &target,
            "2.1.220"
        )
        .is_err()
    );
    assert!(
        database
            .list_pending_config_operations()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn prompt_native_import_rejects_occupied_id_and_target_count_size_sort_limits_without_publication()
{
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    let target = root.root.join("CLAUDE.md");
    fs::write(&target, ORIGINAL).unwrap();
    let occupied = request(&database, &store, &target);
    {
        let connection = database.connection.lock().unwrap();
        connection.execute("INSERT INTO prompts(id,name,prompt_type,content,enabled,created_at,updated_at) VALUES(?1,'existing','system','existing',0,0,0)", [occupied.operation_id.to_string()]).unwrap();
    }
    assert!(matches!(
        publish(&database, &root.paths, &store, &occupied, &target, true)
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    ));
    assert_eq!(fs::read(&target).unwrap(), ORIGINAL);
    assert!(database.operation_status(occupied.operation_id).is_err());
    for (count, body_size, sort_order) in [(200, 1, 0), (8, 1024 * 1024, 0), (1, 1, i32::MAX)] {
        database.transaction(|transaction| {
            transaction.execute("DELETE FROM prompts", [])?;
            let content = "a".repeat(body_size);
            for _ in 0..count {
                let id = Uuid::new_v4().to_string();
                transaction.execute("INSERT INTO prompts(id,name,prompt_type,content,enabled,created_at,updated_at) VALUES(?1,'fixture','system',?2,1,0,0)", rusqlite::params![id, content])?;
                transaction.execute("INSERT INTO prompt_bindings(prompt_id,tool_id,target_path,enabled,sort_order,revision) VALUES(?1,'claude_code','CLAUDE.md',1,?2,0)", rusqlite::params![id, sort_order])?;
            }
            Ok(())
        }).unwrap();
        assert!(preview(&database, &store, &target).is_err());
        assert!(
            database
                .list_pending_config_operations()
                .unwrap()
                .is_empty()
        );
        assert_eq!(fs::read(&target).unwrap(), ORIGINAL);
    }
}

#[test]
fn prompt_native_import_refuses_any_external_edit_while_preparing_backups() {
    use crate::domain::credential::CredentialRef;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    struct EditingStore {
        memory: MemoryCredentialStore,
        target: PathBuf,
        count: AtomicUsize,
        edited: AtomicBool,
    }
    impl CredentialStore for EditingStore {
        fn get(&self, reference: &CredentialRef) -> Result<Option<SecretValue>, CommandError> {
            if reference.account.starts_with("backup/")
                && self.count.load(Ordering::SeqCst) >= 2
                && !self.edited.swap(true, Ordering::SeqCst)
            {
                fs::write(
                    &self.target,
                    [ORIGINAL, b"External unmanaged addition.\r\n"].concat(),
                )
                .unwrap();
            }
            self.memory.get(reference)
        }
        fn set(&self, reference: &CredentialRef, value: &SecretValue) -> Result<(), CommandError> {
            if reference.account.starts_with("backup/") {
                self.count.fetch_add(1, Ordering::SeqCst);
            }
            self.memory.set(reference, value)
        }
        fn delete(&self, reference: &CredentialRef) -> Result<(), CommandError> {
            self.memory.delete(reference)
        }
    }
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let target = root.root.join("CLAUDE.md");
    fs::write(&target, ORIGINAL).unwrap();
    let store = EditingStore {
        memory: MemoryCredentialStore(Mutex::new(HashMap::new())),
        target: target.clone(),
        count: AtomicUsize::new(0),
        edited: AtomicBool::new(false),
    };
    let request = request(&database, &store, &target);
    assert!(publish(&database, &root.paths, &store, &request, &target, true).is_err());
    assert!(store.edited.load(Ordering::SeqCst));
    assert_eq!(
        fs::read(&target).unwrap(),
        [ORIGINAL, b"External unmanaged addition.\r\n"].concat()
    );
    assert!(database.get_prompt(request.operation_id).is_err());
    assert_eq!(database.list_pending_config_operations().unwrap().len(), 1);
}

#[test]
fn prompt_native_import_final_verification_rolls_back_resource_binding_snapshot_and_receipt() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    let target = root.root.join("CLAUDE.md");
    fs::write(&target, ORIGINAL).unwrap();
    let request = request(&database, &store, &target);
    database.connection.lock().unwrap().execute_batch("CREATE TRIGGER fail_native_insert BEFORE INSERT ON prompts BEGIN SELECT RAISE(ABORT,'fixture-native-insert'); END;").unwrap();
    assert!(publish(&database, &root.paths, &store, &request, &target, true).is_err());
    let cursor: String = database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT cursor_json FROM operations WHERE operation_id=?1",
            [request.operation_id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    let cursor: serde_json::Value = serde_json::from_str(&cursor).unwrap();
    let manifest: PromptSyncManifest =
        serde_json::from_value(cursor["targetState"]["manifest"].clone()).unwrap();
    let native = PromptSyncItem {
        prompt_id: request.operation_id,
        name: "Claude Code 用户指令".into(),
        content: String::from_utf8(ORIGINAL[3..].to_vec()).unwrap(),
        revision: 0,
        binding_revision: 0,
        enabled: true,
        sort_order: 0,
    };
    database
        .connection
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER fail_native_insert; UPDATE pending_operations SET phase='files_published'; UPDATE pending_operation_files SET phase='published'; UPDATE operations SET status='running',phase='files_published'")
        .unwrap();
    let count = std::cell::Cell::new(0);
    let error = database
        .commit_prompt_sync(
            &request,
            &crate::application::prompt_sync_service::request_hash(&request, true).unwrap(),
            &manifest,
            &sha256_bytes(&fs::read(&target).unwrap()),
            Some(&native),
            |_| {
                count.set(count.get() + 1);
                if count.get() == 2 {
                    fs::write(&target, b"External edit during final commit").unwrap();
                    return Err(CommandError::new(
                        ErrorCode::ExternalModified,
                        "终态复核失败",
                    ));
                }
                Ok(())
            },
        )
        .unwrap_err();
    assert!(
        matches!(error.code, ErrorCode::ExternalModified),
        "{error:?}"
    );
    assert_eq!(count.get(), 2);
    assert!(database.get_prompt(request.operation_id).is_err());
    let connection = database.connection.lock().unwrap();
    for table in ["prompts", "prompt_bindings", "tool_snapshots"] {
        assert_eq!(
            connection
                .query_row(&format!("SELECT count(*) FROM {table}"), [], |row| row
                    .get::<_, u64>(0))
                .unwrap(),
            0
        );
    }
    drop(connection);
    assert_eq!(database.list_pending_config_operations().unwrap().len(), 1);
    assert_eq!(
        fs::read(&target).unwrap(),
        b"External edit during final commit"
    );
    database.connection.lock().unwrap().execute("UPDATE operations SET cursor_json=json_set(cursor_json,'$.targetState.nativeImport.promptId',?2) WHERE operation_id=?1", rusqlite::params![request.operation_id.to_string(), Uuid::new_v4().to_string()]).unwrap();
    assert!(database.prompt_native_status(request.operation_id).is_err());
}

#[cfg(windows)]
#[test]
#[ignore = "需要随机隔离根目录、Claude Code 2.1.220、回环服务和 Windows 系统密钥链"]
fn prompt_native_import_real_claude_production_and_keychain() {
    use crate::domain::credential::CredentialRef;
    use crate::platform::credential::SystemCredentialStore;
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
        PathBuf::from(std::env::var_os("AGENT_DOCK_PROMPT_ROOT").expect("需要明确隔离根目录"));
    let id = root
        .file_name()
        .unwrap()
        .to_str()
        .unwrap()
        .strip_prefix("claude-prompt-")
        .unwrap();
    assert_eq!(Uuid::parse_str(id).unwrap().get_version_num(), 4);
    assert_eq!(
        fs::read_to_string(root.join(".agent-dock-fixture")).unwrap(),
        id
    );
    let config = PathBuf::from(std::env::var_os("CLAUDE_CONFIG_DIR").unwrap());
    let executable = PathBuf::from(std::env::var_os("AGENT_DOCK_PROMPT_EXECUTABLE").unwrap());
    assert_eq!(config, root.join("claude"));
    assert_eq!(executable, root.join("bin/claude.exe"));
    let target = config.join("CLAUDE.md");
    let original = b"# User instructions\r\nPreserve this isolated user instruction b15a9c.\r\n";
    assert_eq!(fs::read(&target).unwrap(), original);
    let paths = AppPaths::from_root(root.join("app")).unwrap();
    let database = Database::open(&paths).unwrap();
    let store = ScopedStore(Mutex::new(vec![]));
    let preview =
        PromptNativeImportService::preview(&database, &paths, &store, selection()).unwrap();
    assert_eq!(preview.observed_version, "2.1.220");
    let request = PromptSyncRequest {
        operation_id: Uuid::new_v4(),
        selection: preview.selection,
        expected_source_hash: preview.source_hash,
        expected_config_hash: preview.config_hash,
        expected_cli_revision: preview.cli_revision,
        confirm: true,
    };
    assert_eq!(
        PromptNativeImportService::execute(&database, &paths, &store, request.clone())
            .unwrap()
            .status,
        "committed"
    );
    assert!(matches!(
        database
            .prompt_native_status(request.operation_id)
            .unwrap()
            .result,
        Some(crate::domain::operation::OperationResult::Committed)
    ));
    let run = || {
        let output = std::process::Command::new(&executable)
            .args([
                "--print",
                "--setting-sources",
                "user",
                "--no-session-persistence",
                "--tools",
                "",
                "--disable-slash-commands",
                "configuration fixture",
            ])
            .current_dir(root.join("project"))
            .creation_flags(0x08000000)
            .output()
            .unwrap();
        assert!(output.status.success(), "隔离 CLI 请求失败，原始错误不回显");
        assert!(String::from_utf8_lossy(&output.stdout).contains("agent-dock-prompt-fixture-ok"));
    };
    run();
    let published = fs::read(&target).unwrap();
    assert_eq!(
        String::from_utf8_lossy(&published)
            .matches("b15a9c")
            .count(),
        1
    );
    PromptNativeImportService::execute(&database, &paths, &store, request.clone()).unwrap();
    assert_eq!(fs::read(&target).unwrap(), published);
    assert!(PromptNativeImportService::preview(&database, &paths, &store, selection()).is_err());
    let prompt = database.get_prompt(request.operation_id).unwrap();
    PromptService::save(
        &database,
        &store,
        &PromptWriteRequest {
            operation_id: Uuid::new_v4(),
            prompt_id: Some(prompt.prompt_id),
            expected_revision: prompt.revision,
            name: prompt.name,
            prompt_type: prompt.prompt_type,
            content: "Edited adopted instruction 81ac72.".into(),
            enabled: true,
            binding_patch_list: vec![],
            confirm: true,
        },
    )
    .unwrap();
    let sync = || {
        let preview = PromptSyncService::preview(&database, &paths, &store, selection()).unwrap();
        PromptSyncService::execute(
            &database,
            &paths,
            &store,
            PromptSyncRequest {
                operation_id: Uuid::new_v4(),
                selection: preview.selection,
                expected_source_hash: preview.source_hash,
                expected_config_hash: preview.config_hash,
                expected_cli_revision: preview.cli_revision,
                confirm: true,
            },
        )
        .unwrap();
    };
    sync();
    run();
    assert!(!fs::read_to_string(&target).unwrap().contains("b15a9c"));
    PromptService::set_enabled(
        &database,
        &store,
        &PromptSetEnabledRequest {
            operation_id: Uuid::new_v4(),
            prompt_id: prompt.prompt_id,
            tool_id: ToolId::ClaudeCode,
            target_path: "CLAUDE.md".into(),
            expected_revision: prompt.binding_list[0].revision,
            enabled: false,
            confirm: true,
        },
    )
    .unwrap();
    sync();
    run();
    assert!(fs::read(&target).unwrap().is_empty());
    let restore = database
        .prompt_sync_first_restore_point(&ToolId::ClaudeCode)
        .unwrap()
        .unwrap();
    let envelope = fs::read(paths.encrypted_backup_path(restore.backup_id)).unwrap();
    assert!(!String::from_utf8_lossy(&envelope).contains("b15a9c"));
    assert_eq!(
        crate::platform::backup::decrypt_with_keychain(&store, &restore.keychain_ref, &envelope)
            .unwrap()
            .content
            .bytes(),
        original
    );
    let snapshot_hash: String = database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT file_hash FROM tool_snapshots WHERE projection_version='prompt-markdown-v1'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        snapshot_hash,
        crate::platform::filesystem::sha256_file(&target).unwrap()
    );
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
    let report = serde_json::json!({"productionNativePreviewExecute":true,"sameIdReplay":true,"originalAdoptedExactlyOnce":true,"editedOriginalReplaced":true,"disabledRegionRemoved":true,"encryptedOriginalRestoredExactly":true,"snapshotHashConsistent":true,"pendingCount":0,"credentialReferenceCountCleaned":reference_list.len(),"sourceDirectoryIsExplicit":true});
    fs::write(
        root.join("production-report.json"),
        serde_json::to_vec_pretty(&report).unwrap(),
    )
    .unwrap();
}
