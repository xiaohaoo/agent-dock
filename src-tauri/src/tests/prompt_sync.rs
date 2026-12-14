use super::*;
use crate::{
    application::{
        prompt_service::PromptService, prompt_source_service::PromptSourceService,
        prompt_sync_service::PromptSyncService, tool_service::ToolService,
    },
    config::prompt_markdown,
    domain::prompt_sync::*,
};

const ORIGINAL: &[u8] = b"\xef\xbb\xbf# User instructions\r\nPreserve original bytes.\r\n";
fn selected() -> PromptSyncSelection {
    PromptSyncSelection {
        tool_id: ToolId::ClaudeCode,
        target_path: "CLAUDE.md".into(),
    }
}
fn save(
    database: &Database,
    store: &dyn CredentialStore,
    id: Option<Uuid>,
    name: &str,
    content: &str,
    sort: i32,
    enabled: bool,
) -> crate::domain::prompt::PromptView {
    let old = id.map(|id| database.get_prompt(id).unwrap());
    PromptService::save(
        database,
        store,
        &PromptWriteRequest {
            operation_id: Uuid::new_v4(),
            prompt_id: id,
            expected_revision: old.as_ref().map_or(0, |item| item.revision),
            name: name.into(),
            prompt_type: "system".into(),
            content: content.into(),
            enabled: true,
            binding_patch_list: vec![crate::domain::prompt::PromptBindingPatch {
                tool_id: ToolId::ClaudeCode,
                target_path: "CLAUDE.md".into(),
                enabled,
                sort_order: sort,
                expected_revision: old.as_ref().map_or(0, |item| item.binding_list[0].revision),
            }],
            confirm: true,
        },
    )
    .unwrap()
}
fn request(
    database: &Database,
    store: &dyn CredentialStore,
    target: &std::path::Path,
) -> PromptSyncRequest {
    let contract = contract::catalog()
        .unwrap()
        .into_iter()
        .find(|item| item.tool_id == ToolId::ClaudeCode)
        .unwrap();
    let preview =
        PromptSyncService::preview_at(database, store, selected(), &contract, target, "2.1.220")
            .unwrap();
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
    target: &std::path::Path,
) -> Result<OperationAccepted, CommandError> {
    let contract = contract::catalog()?
        .into_iter()
        .find(|item| item.tool_id == ToolId::ClaudeCode)
        .unwrap();
    PromptSyncService::execute_at(
        database, paths, store, request, &contract, target, "2.1.220", None, false,
    )
}
fn store() -> MemoryCredentialStore {
    MemoryCredentialStore(Mutex::new(HashMap::new()))
}

#[test]
fn prompt_sync_add_update_order_disable_and_delete_preserve_unmanaged_bytes() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = store();
    let target = root.root.join("CLAUDE.md");
    fs::write(&target, ORIGINAL).unwrap();
    let first = save(
        &database,
        &store,
        None,
        "first",
        "First instruction",
        20,
        true,
    );
    let second = save(
        &database,
        &store,
        None,
        "second",
        "Second instruction",
        10,
        true,
    );
    let sync = request(&database, &store, &target);
    publish(&database, &root.paths, &store, &sync, &target).unwrap();
    let bytes = fs::read(&target).unwrap();
    assert!(bytes.starts_with(ORIGINAL));
    let text = String::from_utf8(bytes).unwrap();
    assert!(text.find("Second instruction").unwrap() < text.find("First instruction").unwrap());
    assert_eq!(
        database.get_prompt(first.prompt_id).unwrap().content_hash,
        first.content_hash
    );
    let first = save(
        &database,
        &store,
        Some(first.prompt_id),
        "first",
        "Updated instruction",
        0,
        true,
    );
    let sync = request(&database, &store, &target);
    publish(&database, &root.paths, &store, &sync, &target).unwrap();
    let text = fs::read_to_string(&target).unwrap();
    assert!(text.find("Updated instruction").unwrap() < text.find("Second instruction").unwrap());
    save(
        &database,
        &store,
        Some(first.prompt_id),
        "first",
        "Updated instruction",
        0,
        false,
    );
    let sync = request(&database, &store, &target);
    publish(&database, &root.paths, &store, &sync, &target).unwrap();
    let text = fs::read_to_string(&target).unwrap();
    assert!(!text.contains("Updated instruction"));
    assert!(text.contains("Second instruction"));
    PromptService::delete(
        &database,
        Uuid::new_v4(),
        second.prompt_id,
        second.revision,
        true,
    )
    .unwrap();
    let sync = request(&database, &store, &target);
    publish(&database, &root.paths, &store, &sync, &target).unwrap();
    assert_eq!(fs::read(&target).unwrap(), ORIGINAL);
    assert!(
        database
            .list_pending_config_operations()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn prompt_sync_replay_and_unchanged_content_do_not_rewrite_file_or_duplicate_backups() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = store();
    let target = root.root.join("CLAUDE.md");
    fs::write(&target, ORIGINAL).unwrap();
    save(&database, &store, None, "one", "One instruction", 0, true);
    let sync = request(&database, &store, &target);
    publish(&database, &root.paths, &store, &sync, &target).unwrap();
    let before = fs::read(&target).unwrap();
    let modified = fs::metadata(&target).unwrap().modified().unwrap();
    publish(&database, &root.paths, &store, &sync, &target).unwrap();
    let next = request(&database, &store, &target);
    publish(&database, &root.paths, &store, &next, &target).unwrap();
    assert_eq!(fs::read(&target).unwrap(), before);
    assert_eq!(fs::metadata(&target).unwrap().modified().unwrap(), modified);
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
            .filter(|item| item.source_path_id.as_deref() == Some("claude_code.prompt_user"))
            .count(),
        2
    );
    let mut changed = next;
    changed.expected_source_hash = "f".repeat(64);
    assert!(matches!(
        publish(&database, &root.paths, &store, &changed, &target)
            .unwrap_err()
            .code,
        ErrorCode::OperationIdConflict
    ));
}

#[test]
fn prompt_sync_stale_source_file_hash_and_unverified_version_refuse_before_pending() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = store();
    let target = root.root.join("CLAUDE.md");
    fs::write(&target, ORIGINAL).unwrap();
    let item = save(&database, &store, None, "one", "One instruction", 0, true);
    let stale = request(&database, &store, &target);
    save(
        &database,
        &store,
        Some(item.prompt_id),
        "one",
        "Changed",
        0,
        true,
    );
    assert!(matches!(
        publish(&database, &root.paths, &store, &stale, &target)
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    ));
    let sync = request(&database, &store, &target);
    fs::write(&target, b"external edit").unwrap();
    assert!(matches!(
        publish(&database, &root.paths, &store, &sync, &target)
            .unwrap_err()
            .code,
        ErrorCode::ExternalModified
    ));
    assert_eq!(fs::read(&target).unwrap(), b"external edit");
    let contract = contract::catalog()
        .unwrap()
        .into_iter()
        .find(|item| item.tool_id == ToolId::ClaudeCode)
        .unwrap();
    assert!(matches!(
        PromptSyncService::preview_at(&database, &store, selected(), &contract, &target, "2.1.221")
            .unwrap_err()
            .code,
        ErrorCode::UnsupportedVersion
    ));
    assert!(
        database
            .list_pending_config_operations()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn prompt_sync_global_disable_and_request_validation_preserve_file_until_confirmed() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = store();
    let target = root.root.join("CLAUDE.md");
    fs::write(&target, ORIGINAL).unwrap();
    let item = save(&database, &store, None, "one", "One instruction", 0, true);
    let sync = request(&database, &store, &target);
    for case in 0..7 {
        let mut invalid = sync.clone();
        match case {
            0 => invalid.confirm = false,
            1 => invalid.operation_id = Uuid::nil(),
            2 => invalid.expected_source_hash = "F".repeat(64),
            3 => invalid.expected_config_hash = "bad".into(),
            4 => invalid.expected_cli_revision = Some(0),
            5 => invalid.selection.target_path = "../CLAUDE.md".into(),
            _ => invalid.selection.tool_id = ToolId::Codex,
        }
        assert!(publish(&database, &root.paths, &store, &invalid, &target).is_err());
        assert_eq!(fs::read(&target).unwrap(), ORIGINAL);
        assert!(
            database
                .list_pending_config_operations()
                .unwrap()
                .is_empty()
        );
    }
    publish(&database, &root.paths, &store, &sync, &target).unwrap();
    PromptService::save(
        &database,
        &store,
        &PromptWriteRequest {
            operation_id: Uuid::new_v4(),
            prompt_id: Some(item.prompt_id),
            expected_revision: item.revision,
            name: item.name,
            prompt_type: item.prompt_type,
            content: item.content,
            enabled: false,
            binding_patch_list: vec![],
            confirm: true,
        },
    )
    .unwrap();
    let disabled = database.get_prompt(item.prompt_id).unwrap();
    assert!(disabled.binding_list[0].enabled);
    let sync = request(&database, &store, &target);
    publish(&database, &root.paths, &store, &sync, &target).unwrap();
    assert_eq!(fs::read(&target).unwrap(), ORIGINAL);
}

#[test]
fn prompt_sync_unknown_modified_and_malformed_markers_never_gain_ownership() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = store();
    let target = root.root.join("CLAUDE.md");
    fs::write(&target, ORIGINAL).unwrap();
    save(&database, &store, None, "one", "One instruction", 0, true);
    let source = database.prompt_sync_source(&selected()).unwrap();
    let generated =
        prompt_markdown::merge(ORIGINAL, &selected(), "fixture", &source, None).unwrap();
    fs::write(&target, generated.content.bytes()).unwrap();
    let contract = contract::catalog()
        .unwrap()
        .into_iter()
        .find(|item| item.tool_id == ToolId::ClaudeCode)
        .unwrap();
    assert!(matches!(
        PromptSyncService::preview_at(&database, &store, selected(), &contract, &target, "2.1.220")
            .unwrap_err()
            .code,
        ErrorCode::ExternalModified
    ));
    for bytes in [
        b"<!-- agent-dock:prompt:unknown:begin -->".as_slice(),
        b"\n<!-- agent-dock:prompts:begin -->\n",
        b"\xff",
        b"nul\0content",
    ] {
        fs::write(&target, bytes).unwrap();
        assert!(
            PromptSyncService::preview_at(
                &database,
                &store,
                selected(),
                &contract,
                &target,
                "2.1.220"
            )
            .is_err()
        );
        assert_eq!(fs::read(&target).unwrap(), bytes);
    }
    fs::write(&target, ORIGINAL).unwrap();
    let sync = request(&database, &store, &target);
    publish(&database, &root.paths, &store, &sync, &target).unwrap();
    let edited = fs::read_to_string(&target)
        .unwrap()
        .replace("One instruction", "External managed instruction");
    fs::write(&target, edited.as_bytes()).unwrap();
    assert!(
        PromptSyncService::preview_at(&database, &store, selected(), &contract, &target, "2.1.220")
            .is_err()
    );
    assert_eq!(fs::read_to_string(&target).unwrap(), edited);
}

#[test]
fn prompt_sync_commit_failure_retains_encrypted_restore_and_original_id_across_reopen() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = store();
    let target = root.root.join("CLAUDE.md");
    fs::write(&target, ORIGINAL).unwrap();
    save(&database, &store, None, "one", "One instruction", 0, true);
    let sync = request(&database, &store, &target);
    database.connection.lock().unwrap().execute_batch("CREATE TRIGGER fail_prompt_commit BEFORE UPDATE OF status ON operations WHEN NEW.operation_kind='prompt_sync' AND NEW.status='committed' BEGIN SELECT RAISE(ABORT,'synthetic commit failure'); END;").unwrap();
    assert_eq!(
        publish(&database, &root.paths, &store, &sync, &target)
            .unwrap_err()
            .operation_id,
        Some(sync.operation_id)
    );
    let published = fs::read(&target).unwrap();
    assert_ne!(published, ORIGINAL);
    assert_eq!(
        database.list_pending_config_operations().unwrap()[0].operation_type,
        "prompt_tool_sync"
    );
    let plan = database.config_rollback_plan(sync.operation_id).unwrap();
    let backup = plan.file_list[0].rollback_plan.as_ref().unwrap();
    let envelope = fs::read(root.paths.encrypted_backup_path(backup.backup_id)).unwrap();
    assert!(!String::from_utf8_lossy(&envelope).contains("Preserve original"));
    assert_eq!(
        crate::platform::backup::decrypt_with_keychain(&store, &backup.keychain_ref, &envelope)
            .unwrap()
            .content
            .bytes(),
        ORIGINAL
    );
    let count: u64 = database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM tool_snapshots WHERE projection_version='prompt-markdown-v1'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(count, 0);
    database
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE operations SET status='running' WHERE operation_id=?1",
            [sync.operation_id.to_string()],
        )
        .unwrap();
    drop(database);
    let database = Database::open(&root.paths).unwrap();
    assert!(matches!(
        database.operation_status(sync.operation_id).unwrap().status,
        crate::domain::operation::OperationStatus::RecoveryRequired
    ));
    assert_eq!(database.recover_interrupted_config_operations().unwrap(), 0);
    fs::write(&target, b"external change after failure").unwrap();
    let recover = crate::domain::ConfigRecoveryRequest {
        operation_id: sync.operation_id,
        confirm: true,
    };
    assert!(matches!(
        ToolService::rollback_pending(&database, &root.paths, &store, &recover)
            .unwrap_err()
            .code,
        ErrorCode::ExternalModified
    ));
    fs::write(&target, published).unwrap();
    assert_eq!(
        ToolService::rollback_pending(&database, &root.paths, &store, &recover)
            .unwrap()
            .status,
        "rolled_back"
    );
    assert_eq!(fs::read(&target).unwrap(), ORIGINAL);
    assert_eq!(
        publish(&database, &root.paths, &store, &sync, &target)
            .unwrap()
            .status,
        "rolled_back"
    );
}

#[test]
fn prompt_sync_source_change_after_publication_never_commits_success() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = store();
    let target = root.root.join("CLAUDE.md");
    fs::write(&target, ORIGINAL).unwrap();
    save(&database, &store, None, "one", "One instruction", 0, true);
    let sync = request(&database, &store, &target);
    database.connection.lock().unwrap().execute_batch("CREATE TRIGGER change_prompt_source AFTER UPDATE OF phase ON pending_operation_files WHEN NEW.phase='published' BEGIN UPDATE prompts SET revision=revision+1; END;").unwrap();
    assert_eq!(
        publish(&database, &root.paths, &store, &sync, &target)
            .unwrap_err()
            .operation_id,
        Some(sync.operation_id)
    );
    assert!(matches!(
        database.operation_status(sync.operation_id).unwrap().status,
        crate::domain::operation::OperationStatus::RecoveryRequired
    ));
    ToolService::rollback_pending(
        &database,
        &root.paths,
        &store,
        &crate::domain::ConfigRecoveryRequest {
            operation_id: sync.operation_id,
            confirm: true,
        },
    )
    .unwrap();
    assert_eq!(fs::read(&target).unwrap(), ORIGINAL);
}

#[test]
fn prompt_sync_reserved_content_or_authentication_material_is_rejected_without_file_changes() {
    for content in [
        "<!-- agent-dock:prompt:injected:begin -->",
        "Authorization: Bearer synthetic-prompt-secret",
    ] {
        let root = TestRoot::new();
        let database = Database::open(&root.paths).unwrap();
        let store = store();
        let target = root.root.join("CLAUDE.md");
        fs::write(&target, ORIGINAL).unwrap();
        let item = save(&database, &store, None, "one", "Safe original", 0, true);
        // 人为构造旧库内容，独立核实发布入口仍会拒绝。
        database
            .connection
            .lock()
            .unwrap()
            .execute(
                "UPDATE prompts SET content=?1 WHERE id=?2",
                rusqlite::params![content, item.prompt_id.to_string()],
            )
            .unwrap();
        let contract = contract::catalog()
            .unwrap()
            .into_iter()
            .find(|item| item.tool_id == ToolId::ClaudeCode)
            .unwrap();
        assert!(
            PromptSyncService::preview_at(
                &database,
                &store,
                selected(),
                &contract,
                &target,
                "2.1.220"
            )
            .is_err()
        );
        assert_eq!(fs::read(&target).unwrap(), ORIGINAL);
    }
}

#[test]
fn prompt_sync_rebases_unmanaged_edits_but_stops_on_managed_edits_during_preparation() {
    use crate::domain::credential::CredentialRef;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    struct EditingStore {
        memory: MemoryCredentialStore,
        target: PathBuf,
        change_managed: bool,
        set_count: AtomicUsize,
        edited: AtomicBool,
    }
    impl CredentialStore for EditingStore {
        fn get(&self, reference: &CredentialRef) -> Result<Option<SecretValue>, CommandError> {
            if reference.account.starts_with("backup/")
                && self.set_count.load(Ordering::SeqCst) >= 2
                && !self.edited.swap(true, Ordering::SeqCst)
            {
                let mut bytes = fs::read(&self.target).unwrap();
                bytes.extend_from_slice(if self.change_managed { b"\n<!-- agent-dock:prompts:begin -->\nexternal\n<!-- agent-dock:prompts:end -->\n" } else { b"External unmanaged addition.\r\n" });
                fs::write(&self.target, bytes).unwrap();
            }
            self.memory.get(reference)
        }
        fn set(&self, reference: &CredentialRef, value: &SecretValue) -> Result<(), CommandError> {
            if reference.account.starts_with("backup/") {
                self.set_count.fetch_add(1, Ordering::SeqCst);
            }
            self.memory.set(reference, value)
        }
        fn delete(&self, reference: &CredentialRef) -> Result<(), CommandError> {
            self.memory.delete(reference)
        }
    }
    for change_managed in [false, true] {
        let root = TestRoot::new();
        let database = Database::open(&root.paths).unwrap();
        let target = root.root.join("CLAUDE.md");
        fs::write(&target, ORIGINAL).unwrap();
        let store = EditingStore {
            memory: store(),
            target: target.clone(),
            change_managed,
            set_count: AtomicUsize::new(0),
            edited: AtomicBool::new(false),
        };
        save(
            &database,
            &store,
            None,
            "one",
            "Managed instruction",
            0,
            true,
        );
        let sync = request(&database, &store, &target);
        let outcome = publish(&database, &root.paths, &store, &sync, &target);
        assert!(store.edited.load(Ordering::SeqCst));
        let bytes = fs::read(&target).unwrap();
        assert!(bytes.starts_with(ORIGINAL));
        if change_managed {
            assert!(outcome.is_err());
            assert!(!String::from_utf8_lossy(&bytes).contains("Managed instruction"));
            assert_eq!(database.list_pending_config_operations().unwrap().len(), 1);
        } else {
            assert_eq!(outcome.unwrap().status, "committed");
            assert!(String::from_utf8_lossy(&bytes).contains("External unmanaged addition.\r\n"));
            let attempt: u64 = database.connection.lock().unwrap().query_row("SELECT json_extract(cursor_json,'$.publicationAttempt') FROM operations WHERE operation_id=?1", [sync.operation_id.to_string()], |row| row.get(0)).unwrap();
            assert_eq!(attempt, 2);
        }
    }
}

#[cfg(windows)]
#[test]
#[ignore = "需要随机隔离根目录、Claude Code 2.1.220、回环服务和 Windows 系统密钥链"]
fn prompt_tool_sync_real_claude_production_and_keychain() {
    use crate::domain::credential::CredentialRef;
    use crate::platform::{credential::SystemCredentialStore, filesystem};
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
    let prompt = save(
        &database,
        &store,
        None,
        "Isolated Prompt",
        "Agent Dock isolated managed instruction 7d34e2.",
        0,
        true,
    );
    let build_request = || {
        let preview = PromptSyncService::preview(&database, &paths, &store, selected()).unwrap();
        assert_eq!(preview.observed_version, "2.1.220");
        PromptSyncRequest {
            operation_id: Uuid::new_v4(),
            selection: preview.selection,
            expected_source_hash: preview.source_hash,
            expected_config_hash: preview.config_hash,
            expected_cli_revision: preview.cli_revision,
            confirm: true,
        }
    };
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
    let first = build_request();
    assert_eq!(
        PromptSyncService::execute(&database, &paths, &store, first.clone())
            .unwrap()
            .status,
        "committed"
    );
    run();
    let published = fs::read(&target).unwrap();
    PromptSyncService::execute(&database, &paths, &store, first).unwrap();
    assert_eq!(fs::read(&target).unwrap(), published);
    let external = fs::read_to_string(&target).unwrap().replace(
        "Agent Dock isolated managed instruction 7d34e2.",
        "Agent Dock isolated managed instruction 7d34e2.\nPrompt refreshed externally a03f9c.",
    );
    fs::write(&target, external.as_bytes()).unwrap();
    let preview = PromptSourceService::preview(&database, &paths, &store, selected()).unwrap();
    assert!(preview.item_list[0].content_changed);
    let reimport = PromptSyncRequest {
        operation_id: Uuid::new_v4(),
        selection: preview.selection,
        expected_source_hash: preview.source_hash,
        expected_config_hash: preview.config_hash,
        expected_cli_revision: preview.cli_revision,
        confirm: true,
    };
    assert_eq!(
        PromptSourceService::execute(&database, &paths, &store, reimport.clone())
            .unwrap()
            .imported_count,
        1
    );
    assert_eq!(fs::read(&target).unwrap(), external.as_bytes());
    PromptSourceService::execute(&database, &paths, &store, reimport).unwrap();
    assert!(
        database
            .get_prompt(prompt.prompt_id)
            .unwrap()
            .content
            .contains("a03f9c")
    );
    run();
    save(
        &database,
        &store,
        Some(prompt.prompt_id),
        "Isolated Prompt",
        "Agent Dock isolated managed instruction 7d34e2.",
        0,
        false,
    );
    PromptSyncService::execute(&database, &paths, &store, build_request()).unwrap();
    run();
    assert_eq!(fs::read(&target).unwrap(), original);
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
    assert_eq!(snapshot_hash, filesystem::sha256_file(&target).unwrap());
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
    let report = serde_json::json!({"productionPreviewExecute":true,"sourceReimportProduction":true,"sourceReimportPreservesFile":true,"sameIdReplay":true,"disabledRegionRemoved":true,"unmanagedBytesPreserved":true,"snapshotHashConsistent":true,"pendingCount":0,"credentialReferenceCountCleaned":reference_list.len(),"sourceDirectoryIsExplicit":true});
    fs::write(
        root.join("production-report.json"),
        serde_json::to_vec_pretty(&report).unwrap(),
    )
    .unwrap();
}

fn source_request(
    database: &Database,
    store: &dyn CredentialStore,
    target: &std::path::Path,
) -> PromptSyncRequest {
    let preview = PromptSourceService::preview_at(
        database,
        store,
        selected(),
        &contract::catalog()
            .unwrap()
            .into_iter()
            .find(|item| item.tool_id == ToolId::ClaudeCode)
            .unwrap(),
        target,
        "2.1.220",
    )
    .unwrap();
    PromptSyncRequest {
        operation_id: Uuid::new_v4(),
        selection: preview.selection,
        expected_source_hash: preview.source_hash,
        expected_config_hash: preview.config_hash,
        expected_cli_revision: None,
        confirm: true,
    }
}
fn reimport(
    database: &Database,
    paths: &AppPaths,
    store: &dyn CredentialStore,
    request: &PromptSyncRequest,
    target: &std::path::Path,
) -> Result<PromptSourceResult, CommandError> {
    PromptSourceService::execute_at(
        database,
        paths,
        store,
        request,
        &contract::catalog()?
            .into_iter()
            .find(|item| item.tool_id == ToolId::ClaudeCode)
            .unwrap(),
        target,
        "2.1.220",
        None,
    )
}

#[test]
fn prompt_source_reimports_external_body_preserves_file_and_recognizes_next_sync() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = store();
    let target = root.root.join("CLAUDE.md");
    fs::write(&target, ORIGINAL).unwrap();
    let item = save(
        &database,
        &store,
        None,
        "one",
        "Initial instruction",
        7,
        true,
    );
    publish(
        &database,
        &root.paths,
        &store,
        &request(&database, &store, &target),
        &target,
    )
    .unwrap();
    let external = fs::read_to_string(&target)
        .unwrap()
        .replace("Initial instruction", "External new instruction");
    fs::write(&target, external.as_bytes()).unwrap();
    let review = source_request(&database, &store, &target);
    let receipt = reimport(&database, &root.paths, &store, &review, &target).unwrap();
    assert_eq!(receipt.imported_count, 1);
    assert_eq!(fs::read(&target).unwrap(), external.as_bytes());
    let imported = database.get_prompt(item.prompt_id).unwrap();
    assert_eq!(imported.content, "External new instruction");
    assert_eq!(imported.revision, item.revision + 1);
    assert!(imported.enabled && imported.binding_list[0].enabled);
    let (path, hash): (String, String) = database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT source_path,source_hash FROM prompts WHERE id=?1",
            [item.prompt_id.to_string()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(
        path,
        crate::platform::lock::normalize_target_path(&target).unwrap()
    );
    assert_eq!(hash, review.expected_config_hash);
    let cursor: String = database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT cursor_json FROM operations WHERE operation_id=?1",
            [review.operation_id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    assert!(!cursor.contains("External new instruction"));
    assert!(!cursor.contains("Preserve original"));
    assert_eq!(
        reimport(&database, &root.paths, &store, &review, &target)
            .unwrap()
            .imported_count,
        1
    );
    assert_eq!(
        database.get_prompt(item.prompt_id).unwrap().revision,
        imported.revision
    );
    save(
        &database,
        &store,
        Some(item.prompt_id),
        "one",
        "Edited locally after import",
        0,
        true,
    );
    let after_hash: String = database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT source_hash FROM prompts WHERE id=?1",
            [item.prompt_id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(after_hash, hash);
    assert_eq!(
        database.get_prompt(item.prompt_id).unwrap().content_hash,
        crate::platform::filesystem::sha256_bytes(b"Edited locally after import")
    );
    publish(
        &database,
        &root.paths,
        &store,
        &request(&database, &store, &target),
        &target,
    )
    .unwrap();
    assert!(
        fs::read_to_string(&target)
            .unwrap()
            .contains("Edited locally after import")
    );
    assert!(fs::read(&target).unwrap().starts_with(ORIGINAL));
}

#[test]
fn prompt_source_commit_failure_rolls_back_content_order_provenance_and_ownership() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = store();
    let target = root.root.join("CLAUDE.md");
    fs::write(&target, ORIGINAL).unwrap();
    let item = save(
        &database,
        &store,
        None,
        "one",
        "Initial instruction",
        9,
        true,
    );
    publish(
        &database,
        &root.paths,
        &store,
        &request(&database, &store, &target),
        &target,
    )
    .unwrap();
    let external = fs::read_to_string(&target)
        .unwrap()
        .replace("Initial instruction", "External new instruction");
    fs::write(&target, external.as_bytes()).unwrap();
    let review = source_request(&database, &store, &target);
    database.connection.lock().unwrap().execute_batch("CREATE TRIGGER fail_prompt_source BEFORE INSERT ON operations WHEN json_extract(NEW.cursor_json,'$.command')='prompt_source_reimport' BEGIN SELECT RAISE(ABORT,'synthetic source failure'); END;").unwrap();
    assert!(reimport(&database, &root.paths, &store, &review, &target).is_err());
    let local = database.get_prompt(item.prompt_id).unwrap();
    assert_eq!(local.content, item.content);
    assert_eq!(local.revision, item.revision);
    assert_eq!(local.binding_list[0].sort_order, 9);
    let hash: Option<String> = database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT source_hash FROM prompts WHERE id=?1",
            [item.prompt_id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    assert!(hash.is_none());
    assert_eq!(fs::read(&target).unwrap(), external.as_bytes());
    database
        .connection
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER fail_prompt_source")
        .unwrap();
    reimport(&database, &root.paths, &store, &review, &target).unwrap();
}

#[test]
fn prompt_source_stale_local_file_and_operation_parameters_refuse_without_changes() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = store();
    let target = root.root.join("CLAUDE.md");
    fs::write(&target, ORIGINAL).unwrap();
    let item = save(
        &database,
        &store,
        None,
        "one",
        "Initial instruction",
        0,
        true,
    );
    publish(
        &database,
        &root.paths,
        &store,
        &request(&database, &store, &target),
        &target,
    )
    .unwrap();
    let review = source_request(&database, &store, &target);
    save(
        &database,
        &store,
        Some(item.prompt_id),
        "one",
        "Local later edit",
        0,
        true,
    );
    assert!(matches!(
        reimport(&database, &root.paths, &store, &review, &target)
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    ));
    let review = source_request(&database, &store, &target);
    let external = fs::read_to_string(&target)
        .unwrap()
        .replace("Initial instruction", "External edit");
    fs::write(&target, external.as_bytes()).unwrap();
    assert!(matches!(
        reimport(&database, &root.paths, &store, &review, &target)
            .unwrap_err()
            .code,
        ErrorCode::ExternalModified
    ));
    let review = source_request(&database, &store, &target);
    reimport(&database, &root.paths, &store, &review, &target).unwrap();
    let mut invalid = review;
    invalid.expected_config_hash = "f".repeat(64);
    assert!(matches!(
        reimport(&database, &root.paths, &store, &invalid, &target)
            .unwrap_err()
            .code,
        ErrorCode::OperationIdConflict
    ));
}

#[test]
fn prompt_source_unknown_deleted_duplicate_empty_and_sensitive_blocks_cannot_be_imported() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = store();
    let target = root.root.join("CLAUDE.md");
    fs::write(&target, ORIGINAL).unwrap();
    assert!(
        PromptSourceService::preview_at(
            &database,
            &store,
            selected(),
            &contract::catalog()
                .unwrap()
                .into_iter()
                .find(|entry| entry.tool_id == ToolId::ClaudeCode)
                .unwrap(),
            &target,
            "2.1.220"
        )
        .is_err()
    );
    let item = save(
        &database,
        &store,
        None,
        "one",
        "Initial instruction",
        0,
        true,
    );
    publish(
        &database,
        &root.paths,
        &store,
        &request(&database, &store, &target),
        &target,
    )
    .unwrap();
    let original = fs::read_to_string(&target).unwrap();
    for text in [
        original.replace(&item.prompt_id.to_string(), &Uuid::new_v4().to_string()),
        String::from_utf8_lossy(ORIGINAL).into_owned(),
        original.replace("Initial instruction", ""),
        original.replace(
            "Initial instruction",
            "Authorization: Bearer synthetic-source-material",
        ),
        original.replace(
            "Initial instruction",
            "<!-- agent-dock:prompt:unknown:begin -->",
        ),
    ] {
        fs::write(&target, text.as_bytes()).unwrap();
        assert!(
            PromptSourceService::preview_at(
                &database,
                &store,
                selected(),
                &contract::catalog()
                    .unwrap()
                    .into_iter()
                    .find(|entry| entry.tool_id == ToolId::ClaudeCode)
                    .unwrap(),
                &target,
                "2.1.220"
            )
            .is_err()
        );
        assert_eq!(
            database.get_prompt(item.prompt_id).unwrap().content,
            "Initial instruction"
        );
        assert_eq!(fs::read(&target).unwrap(), text.as_bytes());
    }
}

#[test]
fn prompt_source_reorders_all_known_blocks_without_reenabling_disabled_bindings() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = store();
    let target = root.root.join("CLAUDE.md");
    fs::write(&target, ORIGINAL).unwrap();
    let first = save(&database, &store, None, "first", "First", 0, true);
    let second = save(&database, &store, None, "second", "Second", 1, true);
    publish(
        &database,
        &root.paths,
        &store,
        &request(&database, &store, &target),
        &target,
    )
    .unwrap();
    save(
        &database,
        &store,
        Some(first.prompt_id),
        "first",
        "First",
        0,
        false,
    );
    let block = |id, text| {
        format!(
            "<!-- agent-dock:prompt:{id}:begin -->\n{text}\n<!-- agent-dock:prompt:{id}:end -->\n"
        )
    };
    let region = format!(
        "\n<!-- agent-dock:prompts:begin -->\n{}{}<!-- agent-dock:prompts:end -->\n",
        block(second.prompt_id, "Second external"),
        block(first.prompt_id, "First external")
    );
    let external = [ORIGINAL, region.as_bytes()].concat();
    fs::write(&target, &external).unwrap();
    let review = source_request(&database, &store, &target);
    reimport(&database, &root.paths, &store, &review, &target).unwrap();
    let first = database.get_prompt(first.prompt_id).unwrap();
    let second = database.get_prompt(second.prompt_id).unwrap();
    assert!(!first.binding_list[0].enabled);
    assert_eq!(first.binding_list[0].sort_order, 1);
    assert_eq!(second.binding_list[0].sort_order, 0);
    assert_eq!(fs::read(&target).unwrap(), external);
    let sync_status: String = database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT sync_status FROM tool_snapshots WHERE projection_version='prompt-markdown-v1'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(sync_status, "pending");
    let source = source_request(&database, &store, &target);
    reimport(&database, &root.paths, &store, &source, &target).unwrap();
    assert_eq!(
        database.get_prompt(first.prompt_id).unwrap().revision,
        first.revision
    );
    assert_eq!(
        database.get_prompt(second.prompt_id).unwrap().binding_list[0].revision,
        second.binding_list[0].revision
    );
    let duplicate = format!(
        "\n<!-- agent-dock:prompts:begin -->\n{}{}<!-- agent-dock:prompts:end -->\n",
        block(first.prompt_id, "First external"),
        block(first.prompt_id, "First external")
    );
    fs::write(&target, duplicate).unwrap();
    assert!(
        PromptSourceService::preview_at(
            &database,
            &store,
            selected(),
            &contract::catalog()
                .unwrap()
                .into_iter()
                .find(|entry| entry.tool_id == ToolId::ClaudeCode)
                .unwrap(),
            &target,
            "2.1.220"
        )
        .is_err()
    );
}

#[test]
fn prompt_source_final_file_verification_failure_rolls_back_the_database_transaction() {
    use std::cell::Cell;
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = store();
    let target = root.root.join("CLAUDE.md");
    fs::write(&target, ORIGINAL).unwrap();
    let item = save(&database, &store, None, "one", "First", 0, true);
    publish(
        &database,
        &root.paths,
        &store,
        &request(&database, &store, &target),
        &target,
    )
    .unwrap();
    let external = fs::read_to_string(&target)
        .unwrap()
        .replace("First", "Reviewed external");
    fs::write(&target, external).unwrap();
    let review = source_request(&database, &store, &target);
    let file_path = crate::platform::lock::normalize_target_path(&target).unwrap();
    let (_, previous, _) = database
        .prompt_source_state(&selected(), &file_path)
        .unwrap();
    let (block_list, manifest) = prompt_markdown::read_source_blocks(
        &fs::read(&target).unwrap(),
        &selected(),
        &file_path,
        &previous,
    )
    .unwrap();
    let count = Cell::new(0);
    assert!(
        database
            .commit_prompt_source(
                &review,
                "test-request-hash",
                &manifest,
                &block_list,
                &review.expected_config_hash,
                || {
                    count.set(count.get() + 1);
                    if count.get() == 2 {
                        fs::write(&target, b"External edit during commit").unwrap();
                        return Err(CommandError::new(
                            ErrorCode::ExternalModified,
                            "test external modification",
                        ));
                    }
                    Ok(())
                }
            )
            .is_err()
    );
    assert_eq!(count.get(), 2);
    assert_eq!(
        database.get_prompt(item.prompt_id).unwrap().content,
        "First"
    );
    assert_eq!(fs::read(&target).unwrap(), b"External edit during commit");
    assert!(database.operation_status(review.operation_id).is_err());
}
