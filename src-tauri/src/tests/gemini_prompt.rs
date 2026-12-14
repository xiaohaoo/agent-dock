use super::*;
use crate::{
    application::{
        prompt_native_import_service::PromptNativeImportService, prompt_service::PromptService,
        prompt_source_service::PromptSourceService, prompt_sync_service::PromptSyncService,
        tool_service::ToolService,
    },
    config::{contract::ToolContract, prompt_markdown},
    domain::prompt_sync::*,
    platform::{filesystem::sha256_bytes, lock},
};
use std::path::Path;

const ORIGINAL: &[u8] =
    b"\xef\xbb\xbf# Existing native instructions\r\nImported original d38b04.\r\n";
fn selection() -> PromptSyncSelection {
    PromptSyncSelection {
        tool_id: ToolId::GeminiCli,
        target_path: "GEMINI.md".into(),
    }
}
fn contract() -> ToolContract {
    contract::catalog()
        .unwrap()
        .into_iter()
        .find(|item| item.tool_id == ToolId::GeminiCli)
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
        "0.64.0",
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
        "0.64.0",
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
        PromptSyncService::preview_at(database, store, selection(), &contract(), target, "0.64.0")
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
fn gemini_prompt_adopts_once_edits_and_disables_without_duplicate_original() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    let target = root.root.join("GEMINI.md");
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
            tool_id: ToolId::GeminiCli,
            target_path: "GEMINI.md".into(),
            expected_revision: updated.binding_list[0].revision,
            enabled: false,
            confirm: true,
        },
    )
    .unwrap();
    sync(&database, &root.paths, &store, &target);
    assert_eq!(fs::read(&target).unwrap(), b"\xef\xbb\xbf");
    let first_restore = database
        .prompt_sync_first_restore_point(&ToolId::GeminiCli)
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
fn gemini_prompt_commit_failure_keeps_no_resource_and_recovers_original_id_after_restart() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    let target = root.root.join("GEMINI.md");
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
fn gemini_prompt_source_reimport_status_and_restore_points_stay_tool_scoped() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    let target = root.root.join("GEMINI.md");
    fs::write(&target, ORIGINAL).unwrap();
    let imported = request(&database, &store, &target);
    publish(&database, &root.paths, &store, &imported, &target, true).unwrap();
    let claude_selection = PromptSyncSelection {
        tool_id: ToolId::ClaudeCode,
        target_path: "CLAUDE.md".into(),
    };
    assert!(
        database
            .prompt_operation_status(
                imported.operation_id,
                &claude_selection,
                PromptOperationType::NativeImport
            )
            .is_err()
    );
    assert!(
        database
            .prompt_operation_status(
                imported.operation_id,
                &selection(),
                PromptOperationType::NativeImport
            )
            .is_ok()
    );
    assert!(
        database
            .prompt_operation_status(
                imported.operation_id,
                &selection(),
                PromptOperationType::SourceReimport
            )
            .is_err()
    );
    let external = fs::read_to_string(&target)
        .unwrap()
        .replace("Imported original d38b04.", "Externally reviewed 48c32a.");
    fs::write(&target, &external).unwrap();
    let preview = PromptSourceService::preview_at(
        &database,
        &store,
        selection(),
        &contract(),
        &target,
        "0.64.0",
    )
    .unwrap();
    assert_eq!(preview.item_list.len(), 1);
    assert!(preview.item_list[0].content_changed);
    let reimport = PromptSyncRequest {
        operation_id: Uuid::new_v4(),
        selection: preview.selection,
        expected_source_hash: preview.source_hash,
        expected_config_hash: preview.config_hash,
        expected_cli_revision: None,
        confirm: true,
    };
    for _ in 0..2 {
        PromptSourceService::execute_at(
            &database,
            &root.paths,
            &store,
            &reimport,
            &contract(),
            &target,
            "0.64.0",
            None,
        )
        .unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), external);
    }
    assert!(
        database
            .prompt_operation_status(
                reimport.operation_id,
                &selection(),
                PromptOperationType::SourceReimport
            )
            .is_ok()
    );
    assert!(
        database
            .prompt_operation_status(
                reimport.operation_id,
                &selection(),
                PromptOperationType::ToolSync
            )
            .is_err()
    );
    assert!(
        database
            .prompt_operation_status(
                reimport.operation_id,
                &selection(),
                PromptOperationType::NativeImport
            )
            .is_err()
    );
    let synced = sync(&database, &root.paths, &store, &target);
    assert!(
        database
            .prompt_operation_status(
                synced.operation_id,
                &selection(),
                PromptOperationType::ToolSync
            )
            .is_ok()
    );
    assert!(
        database
            .prompt_operation_status(
                synced.operation_id,
                &selection(),
                PromptOperationType::NativeImport
            )
            .is_err()
    );
    assert!(
        database
            .prompt_sync_first_restore_point(&ToolId::ClaudeCode)
            .unwrap()
            .is_none()
    );
    let claude_contract = crate::config::contract::catalog()
        .unwrap()
        .into_iter()
        .find(|item| item.tool_id == ToolId::ClaudeCode)
        .unwrap();
    let claude_target = root.root.join("CLAUDE.md");
    fs::write(&claude_target, "Claude original 5c2a").unwrap();
    let preview = PromptNativeImportService::preview_at(
        &database,
        &store,
        claude_selection,
        &claude_contract,
        &claude_target,
        "2.1.220",
    )
    .unwrap();
    let claude_request = PromptSyncRequest {
        operation_id: Uuid::new_v4(),
        selection: preview.selection,
        expected_source_hash: preview.source_hash,
        expected_config_hash: preview.config_hash,
        expected_cli_revision: None,
        confirm: true,
    };
    PromptSyncService::execute_at(
        &database,
        &root.paths,
        &store,
        &claude_request,
        &claude_contract,
        &claude_target,
        "2.1.220",
        None,
        true,
    )
    .unwrap();
    let gemini_restore = database
        .prompt_sync_first_restore_point(&ToolId::GeminiCli)
        .unwrap()
        .unwrap();
    let claude_restore = database
        .prompt_sync_first_restore_point(&ToolId::ClaudeCode)
        .unwrap()
        .unwrap();
    assert_ne!(gemini_restore.backup_id, claude_restore.backup_id);
    for (restore, original) in [
        (gemini_restore, ORIGINAL),
        (claude_restore, b"Claude original 5c2a"),
    ] {
        let envelope = fs::read(root.paths.encrypted_backup_path(restore.backup_id)).unwrap();
        assert_eq!(
            crate::platform::backup::decrypt_with_keychain(
                &store,
                &restore.keychain_ref,
                &envelope
            )
            .unwrap()
            .content
            .bytes(),
            original
        );
    }
    assert_eq!(
        fs::read_to_string(&target)
            .unwrap()
            .matches("48c32a")
            .count(),
        1
    );
}

#[test]
fn gemini_prompt_complete_projection_budget_includes_unmanaged_bytes_and_markers() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    let target = root.root.join("GEMINI.md");
    fs::write(&target, vec![b'a'; 1024 * 1024]).unwrap();
    assert!(matches!(
        preview(&database, &store, &target).unwrap_err().code,
        ErrorCode::BodyTooLarge
    ));
    let item = PromptSyncItem {
        prompt_id: Uuid::new_v4(),
        name: "budget".into(),
        content: "b".into(),
        revision: 0,
        binding_revision: 0,
        enabled: true,
        sort_order: 0,
    };
    let overhead = prompt_markdown::merge(b"", &selection(), "fixture", &[item.clone()], None)
        .unwrap()
        .content
        .bytes()
        .len();
    let original = vec![b'a'; 1024 * 1024 - overhead];
    assert_eq!(
        prompt_markdown::merge(&original, &selection(), "fixture", &[item.clone()], None)
            .unwrap()
            .content
            .bytes()
            .len(),
        1024 * 1024
    );
    assert!(matches!(
        prompt_markdown::merge(
            &[original, b"x".to_vec()].concat(),
            &selection(),
            "fixture",
            &[item],
            None
        )
        .err()
        .unwrap()
        .code,
        ErrorCode::BodyTooLarge
    ));
    fs::write(&target, vec![b'a'; 1024 * 1024 - 250]).unwrap();
    let request = request(&database, &store, &target);
    publish(&database, &root.paths, &store, &request, &target, true).unwrap();
    assert!(fs::metadata(&target).unwrap().len() <= 1024 * 1024);
}

#[test]
fn gemini_prompt_ordinary_sync_preserves_unmanaged_bytes_and_rejects_wrong_tool_or_version() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    let target = root.root.join("GEMINI.md");
    fs::write(&target, ORIGINAL).unwrap();
    let prompt = PromptService::save(
        &database,
        &store,
        &PromptWriteRequest {
            operation_id: Uuid::new_v4(),
            prompt_id: None,
            expected_revision: 0,
            name: "managed".into(),
            prompt_type: "system".into(),
            content: "Gemini managed instruction c98a2d.".into(),
            enabled: true,
            binding_patch_list: vec![crate::domain::prompt::PromptBindingPatch {
                tool_id: ToolId::GeminiCli,
                target_path: "GEMINI.md".into(),
                enabled: true,
                sort_order: 0,
                expected_revision: 0,
            }],
            confirm: true,
        },
    )
    .unwrap();
    for _ in 0..2 {
        sync(&database, &root.paths, &store, &target);
    }
    let published = fs::read(&target).unwrap();
    assert!(published.starts_with(ORIGINAL));
    assert_eq!(
        String::from_utf8_lossy(&published)
            .matches("c98a2d")
            .count(),
        1
    );
    assert!(
        PromptSyncService::preview_at(
            &database,
            &store,
            selection(),
            &contract(),
            &target,
            "0.64.1"
        )
        .is_err()
    );
    assert!(
        PromptSyncService::preview_at(
            &database,
            &store,
            selection(),
            &contract(),
            &root.root.join("AGENTS.md"),
            "0.64.0"
        )
        .is_err()
    );
    let mut wrong = selection();
    wrong.target_path = "CLAUDE.md".into();
    assert!(wrong.validate().is_err());
    let operation = sync(&database, &root.paths, &store, &target);
    let codex = PromptSyncSelection {
        tool_id: ToolId::Codex,
        target_path: "AGENTS.md".into(),
    };
    assert!(
        database
            .prompt_operation_status(
                operation.operation_id,
                &codex,
                PromptOperationType::ToolSync
            )
            .is_err()
    );
    assert!(
        database
            .prompt_sync_first_restore_point(&ToolId::Codex)
            .unwrap()
            .is_none()
    );
    PromptService::set_enabled(
        &database,
        &store,
        &PromptSetEnabledRequest {
            operation_id: Uuid::new_v4(),
            prompt_id: prompt.prompt_id,
            tool_id: ToolId::GeminiCli,
            target_path: "GEMINI.md".into(),
            expected_revision: prompt.binding_list[0].revision,
            enabled: false,
            confirm: true,
        },
    )
    .unwrap();
    sync(&database, &root.paths, &store, &target);
    assert_eq!(fs::read(&target).unwrap(), ORIGINAL);
}

#[test]
fn gemini_prompt_refuses_any_external_edit_while_preparing_backups() {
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
    let target = root.root.join("GEMINI.md");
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

#[cfg(windows)]
#[test]
#[ignore = "需要随机隔离根目录、Gemini CLI 0.64.0、回环服务和 Windows 系统密钥链"]
fn gemini_prompt_real_production_and_keychain() {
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
    let root = PathBuf::from(
        std::env::var_os("AGENT_DOCK_GEMINI_PROMPT_ROOT").expect("需要明确隔离根目录"),
    );
    let id = root
        .file_name()
        .unwrap()
        .to_str()
        .unwrap()
        .strip_prefix("gemini-prompt-")
        .unwrap();
    assert_eq!(Uuid::parse_str(id).unwrap().get_version_num(), 4);
    assert_eq!(
        fs::read_to_string(root.join(".agent-dock-fixture")).unwrap(),
        id
    );
    let config = PathBuf::from(std::env::var_os("GEMINI_CLI_HOME").unwrap());
    let executable = PathBuf::from(std::env::var_os("AGENT_DOCK_GEMINI_PROMPT_ENTRY").unwrap());
    assert_eq!(config, root.join("home"));
    let config = config.join(".gemini");
    assert!(executable.is_absolute() && executable.is_file());
    let node = PathBuf::from(std::env::var_os("AGENT_DOCK_NODE_PATH").unwrap());
    assert!(node.is_absolute() && node.is_file());
    let target = config.join("GEMINI.md");
    let original = b"# User instructions\r\nPreserve this isolated user instruction b15a9c.\r\n";
    assert_eq!(fs::read(&target).unwrap(), original);
    let paths = AppPaths::from_root(root.join("app")).unwrap();
    let database = Database::open(&paths).unwrap();
    let store = ScopedStore(Mutex::new(vec![]));
    let preview =
        PromptNativeImportService::preview(&database, &paths, &store, selection()).unwrap();
    assert_eq!(preview.observed_version, "0.64.0");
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
    let external = fs::read_to_string(&target).unwrap().replace(
        "Edited adopted instruction 81ac72.",
        "Prompt refreshed externally a03f9c.",
    );
    fs::write(&target, &external).unwrap();
    let preview = PromptSourceService::preview(&database, &paths, &store, selection()).unwrap();
    let source_request = PromptSyncRequest {
        operation_id: Uuid::new_v4(),
        selection: preview.selection,
        expected_source_hash: preview.source_hash,
        expected_config_hash: preview.config_hash,
        expected_cli_revision: preview.cli_revision,
        confirm: true,
    };
    for _ in 0..2 {
        PromptSourceService::execute(&database, &paths, &store, source_request.clone()).unwrap();
    }
    assert_eq!(fs::read_to_string(&target).unwrap(), external);
    run();
    PromptService::set_enabled(
        &database,
        &store,
        &PromptSetEnabledRequest {
            operation_id: Uuid::new_v4(),
            prompt_id: prompt.prompt_id,
            tool_id: ToolId::GeminiCli,
            target_path: "GEMINI.md".into(),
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
        .prompt_sync_first_restore_point(&ToolId::GeminiCli)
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
    let report = serde_json::json!({"productionNativePreviewExecute":true,"productionSourceReimport":true,"sameIdReplay":true,"originalAdoptedExactlyOnce":true,"editedOriginalReplaced":true,"disabledRegionRemoved":true,"encryptedOriginalRestoredExactly":true,"snapshotHashConsistent":true,"pendingCount":0,"credentialReferenceCountCleaned":reference_list.len(),"sourceDirectoryIsExplicit":true});
    fs::write(
        root.join("production-report.json"),
        serde_json::to_vec_pretty(&report).unwrap(),
    )
    .unwrap();
}
