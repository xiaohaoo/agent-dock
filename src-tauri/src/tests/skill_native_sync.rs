use super::*;
use crate::{
    application::{skill_service::SkillService, skill_sync_service::SkillSyncService},
    domain::skill_sync::*,
    platform::native_skills,
};

const SKILL: &str = "---\nname: native-skill-fixture\ndescription: Native skill fixture\n---\n# Skill\nNative body marker\n";

fn setup(root: &TestRoot, database: &Database, tool: ToolId) -> (Uuid, PathBuf) {
    let id = Uuid::new_v4();
    let source = root.paths.skills_dir.join(id.to_string());
    fs::create_dir_all(source.join("scripts")).unwrap();
    fs::write(source.join("SKILL.md"), SKILL).unwrap();
    fs::write(source.join("scripts/tool.txt"), b"version-one").unwrap();
    scan(database, &root.paths);
    SkillService::set_binding(
        database,
        &SkillBindingWriteRequest {
            operation_id: Uuid::new_v4(),
            skill_id: id,
            tool_id: tool.clone(),
            target_path: format!("skills/agent-dock-{id}"),
            expected_revision: 0,
            expected_binding_exists: None,
            enabled: true,
            confirm: true,
        },
    )
    .unwrap();
    let native = root.root.join(match tool {
        ToolId::GeminiCli => "home/.gemini",
        ToolId::Codex => "home",
        _ => "native",
    });
    fs::create_dir_all(&native).unwrap();
    (id, native.join(format!("skills/agent-dock-{id}")))
}
fn scan(database: &Database, paths: &AppPaths) {
    SkillService::scan(
        database,
        paths,
        &SkillScanRequest {
            operation_id: Uuid::new_v4(),
            confirm: true,
        },
    )
    .unwrap();
}
fn selection(database: &Database, id: Uuid) -> SkillSyncSelection {
    let skill = database.skill(id).unwrap();
    let binding = &skill.binding_list[0];
    SkillSyncSelection {
        skill_id: id,
        tool_id: binding.tool_id.clone(),
        target_path: binding.target_path.clone(),
        expected_skill_revision: skill.revision,
        expected_binding_revision: binding.revision,
    }
}
fn request(
    database: &Database,
    root: &TestRoot,
    store: &dyn CredentialStore,
    id: Uuid,
    target: &std::path::Path,
) -> SkillSyncExecuteRequest {
    SkillSyncExecuteRequest {
        operation_id: Uuid::new_v4(),
        preview: SkillSyncService::preview_at(
            database,
            &root.paths,
            store,
            selection(database, id),
            target,
            match selection(database, id).tool_id {
                ToolId::GeminiCli => "0.64.0",
                ToolId::Codex => "0.162.1",
                _ => "2.1.220",
            },
            None,
        )
        .unwrap(),
        confirm: true,
    }
}
fn execute(
    database: &Database,
    root: &TestRoot,
    store: &dyn CredentialStore,
    request: SkillSyncExecuteRequest,
    target: &std::path::Path,
) -> Result<OperationAccepted, CommandError> {
    let version = request.preview.observed_version.clone();
    SkillSyncService::execute_at(
        database,
        &root.paths,
        store,
        request,
        target,
        &version,
        None,
    )
}
fn recovery(request: &SkillSyncExecuteRequest, rollback: bool) -> SkillSyncRecoveryRequest {
    SkillSyncRecoveryRequest {
        operation_id: request.operation_id,
        selection: request.preview.selection.clone(),
        rollback,
        confirm: true,
    }
}

#[test]
fn native_skill_add_update_remove_disable_preserves_unknown_files_and_encrypted_history() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    let (id, target) = setup(&root, &database, ToolId::ClaudeCode);
    let first = request(&database, &root, &store, id, &target);
    execute(&database, &root, &store, first.clone(), &target).unwrap();
    assert_eq!(fs::read_to_string(target.join("SKILL.md")).unwrap(), SKILL);
    fs::write(target.join("user.txt"), b"user-owned").unwrap();
    let source = root.paths.skills_dir.join(id.to_string());
    fs::remove_file(source.join("scripts/tool.txt")).unwrap();
    fs::write(source.join("new.txt"), b"version-two").unwrap();
    scan(&database, &root.paths);
    let update = request(&database, &root, &store, id, &target);
    assert!(
        update
            .preview
            .file_list
            .iter()
            .any(|file| file.action == "remove")
    );
    execute(&database, &root, &store, update, &target).unwrap();
    assert!(!target.join("scripts/tool.txt").exists());
    assert_eq!(fs::read(target.join("new.txt")).unwrap(), b"version-two");
    assert_eq!(fs::read(target.join("user.txt")).unwrap(), b"user-owned");
    let before = fs::metadata(target.join("SKILL.md"))
        .unwrap()
        .modified()
        .unwrap();
    let unchanged = request(&database, &root, &store, id, &target);
    assert!(
        unchanged
            .preview
            .file_list
            .iter()
            .all(|file| file.action == "unchanged")
    );
    execute(&database, &root, &store, unchanged, &target).unwrap();
    assert_eq!(
        before,
        fs::metadata(target.join("SKILL.md"))
            .unwrap()
            .modified()
            .unwrap()
    );
    let selected = selection(&database, id);
    SkillService::set_binding(
        &database,
        &SkillBindingWriteRequest {
            operation_id: Uuid::new_v4(),
            skill_id: id,
            tool_id: ToolId::ClaudeCode,
            target_path: selected.target_path,
            expected_revision: selected.expected_binding_revision,
            expected_binding_exists: None,
            enabled: false,
            confirm: true,
        },
    )
    .unwrap();
    let disable = request(&database, &root, &store, id, &target);
    assert!(!disable.preview.enabled);
    execute(&database, &root, &store, disable, &target).unwrap();
    assert!(!target.join("SKILL.md").exists());
    assert!(!target.join("new.txt").exists());
    assert_eq!(fs::read(target.join("user.txt")).unwrap(), b"user-owned");
    assert!(database.skill_sync_pending().unwrap().is_empty());
    let (plan, _) = database
        .skill_sync_plan(first.operation_id)
        .unwrap()
        .unwrap();
    assert_eq!(plan.backup_list.len(), 2);
    assert!(plan.backup_list.iter().all(|bundle| bundle.is_ready));
    for bundle in &plan.backup_list {
        let envelope = fs::read(
            root.paths
                .encrypted_backup_path(bundle.restore_point.backup_id),
        )
        .unwrap();
        assert!(
            !envelope
                .windows(18)
                .any(|bytes| bytes == b"Native body marker")
        );
    }
    assert!(
        database
            .tool_backup_cleanup_candidates()
            .unwrap()
            .iter()
            .filter(|entry| entry.backup_type != "database")
            .all(|entry| entry.protected)
    );
}

#[test]
fn native_skill_sync_ignores_unrelated_file_in_skills_parent() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    let (id, target) = setup(&root, &database, ToolId::ClaudeCode);
    let parent = target.parent().unwrap();
    fs::create_dir_all(parent).unwrap();
    fs::write(parent.join("README.txt"), b"user-owned skills note").unwrap();

    let preview = request(&database, &root, &store, id, &target);
    execute(&database, &root, &store, preview, &target).unwrap();

    assert_eq!(fs::read_to_string(target.join("SKILL.md")).unwrap(), SKILL);
    assert_eq!(
        fs::read(parent.join("README.txt")).unwrap(),
        b"user-owned skills note"
    );
}

#[cfg(unix)]
#[test]
fn native_skill_sync_preserves_and_updates_executable_mode() {
    use std::os::unix::fs::PermissionsExt;

    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    let (id, target) = setup(&root, &database, ToolId::ClaudeCode);
    let source_script = root
        .paths
        .skills_dir
        .join(id.to_string())
        .join("scripts/tool.txt");
    fs::set_permissions(&source_script, fs::Permissions::from_mode(0o700)).unwrap();

    let first = request(&database, &root, &store, id, &target);
    execute(&database, &root, &store, first, &target).unwrap();
    assert_eq!(
        fs::metadata(target.join("scripts/tool.txt"))
            .unwrap()
            .permissions()
            .mode()
            & 0o111,
        0o111
    );

    fs::set_permissions(&source_script, fs::Permissions::from_mode(0o600)).unwrap();
    scan(&database, &root.paths);
    let update = request(&database, &root, &store, id, &target);
    assert!(
        update
            .preview
            .file_list
            .iter()
            .any(|file| { file.relative_path == "scripts/tool.txt" && file.action == "update" })
    );
    execute(&database, &root, &store, update, &target).unwrap();
    assert_eq!(
        fs::metadata(target.join("scripts/tool.txt"))
            .unwrap()
            .permissions()
            .mode()
            & 0o111,
        0
    );
}

#[test]
fn native_skill_conflicts_and_source_changes_do_not_create_publication_records() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    let (id, target) = setup(&root, &database, ToolId::ClaudeCode);
    let pending = request(&database, &root, &store, id, &target);
    fs::write(
        root.paths.skills_dir.join(id.to_string()).join("new.txt"),
        b"external-source",
    )
    .unwrap();
    assert!(execute(&database, &root, &store, pending.clone(), &target).is_err());
    assert!(
        database
            .skill_sync_plan(pending.operation_id)
            .unwrap()
            .is_none()
    );
    assert!(!target.exists());
    scan(&database, &root.paths);
    fs::create_dir_all(&target).unwrap();
    fs::write(target.join("SKILL.md"), b"unknown original").unwrap();
    assert!(
        SkillSyncService::preview_at(
            &database,
            &root.paths,
            &store,
            selection(&database, id),
            &target,
            "2.1.220",
            None
        )
        .is_err()
    );
    assert_eq!(
        fs::read(target.join("SKILL.md")).unwrap(),
        b"unknown original"
    );
}

#[test]
fn native_skill_database_commit_failure_reopens_and_completes_original_operation() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    let (id, target) = setup(&root, &database, ToolId::ClaudeCode);
    let request = request(&database, &root, &store, id, &target);
    database.connection.lock().unwrap().execute_batch("CREATE TRIGGER fail_native_commit BEFORE UPDATE OF sync_status ON skill_bindings WHEN NEW.sync_status='synced' BEGIN SELECT RAISE(FAIL,'injected'); END;").unwrap();
    assert!(execute(&database, &root, &store, request.clone(), &target).is_err());
    assert!(target.join("SKILL.md").is_file());
    assert_eq!(database.skill_sync_pending().unwrap().len(), 1);
    database
        .connection
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER fail_native_commit;")
        .unwrap();
    fs::write(target.join("user.txt"), b"user-edited-during-recovery").unwrap();
    fs::write(target.join("new-user.txt"), b"new-user-content").unwrap();
    drop(database);
    let reopened = Database::open(&root.paths).unwrap();
    reopened.recover_skill_syncs().unwrap();
    // 恢复使用固化的加密正文，不再依赖已变化的本地源目录。
    fs::write(
        root.paths.skills_dir.join(id.to_string()).join("SKILL.md"),
        b"external source change",
    )
    .unwrap();
    let receipt = SkillSyncService::recover_at(
        &reopened,
        &root.paths,
        &store,
        recovery(&request, false),
        &target,
    )
    .unwrap();
    assert_eq!(receipt.status, "committed");
    assert!(reopened.skill_sync_pending().unwrap().is_empty());
    assert_eq!(fs::read_to_string(target.join("SKILL.md")).unwrap(), SKILL);
    assert!(
        reopened
            .skill_native_sync_status(request.operation_id, &request.preview.selection)
            .is_ok()
    );
    let mut wrong = request.preview.selection;
    wrong.tool_id = ToolId::Codex;
    assert!(
        reopened
            .skill_native_sync_status(request.operation_id, &wrong)
            .is_err()
    );
}

#[test]
fn native_skill_partial_publication_rolls_back_and_blocks_competing_resource_changes() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    let (id, target) = setup(&root, &database, ToolId::ClaudeCode);
    let request = request(&database, &root, &store, id, &target);
    database.connection.lock().unwrap().execute_batch("CREATE TRIGGER fail_native_progress BEFORE UPDATE OF progress_current ON operations WHEN NEW.operation_kind='skill_sync' AND NEW.phase='publishing' AND NEW.progress_current=1 BEGIN SELECT RAISE(FAIL,'injected'); END;").unwrap();
    assert!(execute(&database, &root, &store, request.clone(), &target).is_err());
    assert!(target.join("scripts/tool.txt").exists());
    assert!(!target.join("SKILL.md").exists());
    assert!(
        SkillService::scan(
            &database,
            &root.paths,
            &SkillScanRequest {
                operation_id: Uuid::new_v4(),
                confirm: true
            }
        )
        .is_err()
    );
    database
        .connection
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER fail_native_progress;")
        .unwrap();
    let receipt = SkillSyncService::recover_at(
        &database,
        &root.paths,
        &store,
        recovery(&request, true),
        &target,
    )
    .unwrap();
    assert_eq!(receipt.status, "rolled_back");
    assert!(!target.join("scripts/tool.txt").exists());
    assert!(database.skill_sync_pending().unwrap().is_empty());
    assert_eq!(
        SkillSyncService::recover_at(
            &database,
            &root.paths,
            &store,
            recovery(&request, true),
            &target
        )
        .unwrap()
        .status,
        "rolled_back"
    );
}

#[test]
fn native_skill_refuses_external_edits_during_recovery() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    let (id, target) = setup(&root, &database, ToolId::ClaudeCode);
    let request = request(&database, &root, &store, id, &target);
    database.connection.lock().unwrap().execute_batch("CREATE TRIGGER fail_native_commit BEFORE UPDATE OF sync_status ON skill_bindings WHEN NEW.sync_status='synced' BEGIN SELECT RAISE(FAIL,'injected'); END;").unwrap();
    assert!(execute(&database, &root, &store, request.clone(), &target).is_err());
    database
        .connection
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER fail_native_commit;")
        .unwrap();
    fs::write(target.join("SKILL.md"), b"externally edited").unwrap();
    let error = SkillSyncService::recover_at(
        &database,
        &root.paths,
        &store,
        recovery(&request, true),
        &target,
    )
    .unwrap_err();
    assert!(matches!(error.code, ErrorCode::ExternalModified));
    assert_eq!(
        fs::read(target.join("SKILL.md")).unwrap(),
        b"externally edited"
    );
}

#[test]
fn native_skill_frontmatter_rejects_unsupported_fields_and_ambiguous_names() {
    assert_eq!(
        native_skills::skill_name(SKILL.as_bytes()).unwrap(),
        "native-skill-fixture"
    );
    for content in [
        "# plain markdown",
        "---\nname: skill\ndescription: ok\nallowed-tools: Bash\n---\nbody",
        "---\nname: skill\nname: other\ndescription: ok\n---\nbody",
        "---\nname: skill\ndescription: |\n  multiline\n---\nbody",
        "---\nname: ../unsafe\ndescription: ok\n---\nbody",
    ] {
        assert!(native_skills::skill_name(content.as_bytes()).is_err());
    }
    assert!(
        native_skills::skill_name(
            b"---\nname: fixture\ndescription: \"quoted: description\"\n---\nbody"
        )
        .is_ok()
    );
}

#[test]
fn native_skill_update_rollback_restores_previous_bytes_and_keeps_unmanaged_files() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    let (id, target) = setup(&root, &database, ToolId::ClaudeCode);
    execute(
        &database,
        &root,
        &store,
        request(&database, &root, &store, id, &target),
        &target,
    )
    .unwrap();
    fs::write(target.join("user.txt"), b"user-owned").unwrap();
    fs::write(
        root.paths
            .skills_dir
            .join(id.to_string())
            .join("scripts/tool.txt"),
        b"changed-version",
    )
    .unwrap();
    scan(&database, &root.paths);
    let pending = request(&database, &root, &store, id, &target);
    database.connection.lock().unwrap().execute_batch("CREATE TRIGGER fail_native_commit BEFORE UPDATE OF sync_status ON skill_bindings WHEN NEW.sync_status='synced' BEGIN SELECT RAISE(FAIL,'injected'); END;").unwrap();
    assert!(execute(&database, &root, &store, pending.clone(), &target).is_err());
    assert_eq!(
        fs::read(target.join("scripts/tool.txt")).unwrap(),
        b"changed-version"
    );
    database
        .connection
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER fail_native_commit;")
        .unwrap();
    fs::write(target.join("user.txt"), b"user-edited-during-recovery").unwrap();
    fs::write(target.join("new-user.txt"), b"new-user-content").unwrap();
    SkillSyncService::recover_at(
        &database,
        &root.paths,
        &store,
        recovery(&pending, true),
        &target,
    )
    .unwrap();
    assert_eq!(
        fs::read(target.join("scripts/tool.txt")).unwrap(),
        b"version-one"
    );
    assert_eq!(
        fs::read(target.join("user.txt")).unwrap(),
        b"user-edited-during-recovery"
    );
    assert_eq!(
        fs::read(target.join("new-user.txt")).unwrap(),
        b"new-user-content"
    );
    assert!(database.skill_sync_pending().unwrap().is_empty());
}

#[test]
fn native_skill_credential_content_and_shape_conflicts_are_rejected_before_journaling() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    let (id, target) = setup(&root, &database, ToolId::ClaudeCode);
    let source = root.paths.skills_dir.join(id.to_string());
    fs::write(
        source.join("credentials.json"),
        br#"{"api_key":"synthetic-native-skill-key"}"#,
    )
    .unwrap();
    scan(&database, &root.paths);
    assert!(
        SkillSyncService::preview_at(
            &database,
            &root.paths,
            &store,
            selection(&database, id),
            &target,
            "2.1.220",
            None
        )
        .is_err()
    );
    assert!(!target.exists());
    fs::remove_file(source.join("credentials.json")).unwrap();
    scan(&database, &root.paths);
    fs::create_dir_all(&target).unwrap();
    fs::write(target.join("scripts"), b"unknown file").unwrap();
    assert!(
        SkillSyncService::preview_at(
            &database,
            &root.paths,
            &store,
            selection(&database, id),
            &target,
            "2.1.220",
            None
        )
        .is_err()
    );
    assert_eq!(fs::read(target.join("scripts")).unwrap(), b"unknown file");
    assert!(database.skill_sync_pending().unwrap().is_empty());
}

#[test]
fn native_skill_cancel_during_backup_preparation_leaves_native_files_untouched() {
    struct CancelStore<'a> {
        inner: MemoryCredentialStore,
        database: &'a Database,
        id: Uuid,
    }
    impl CredentialStore for CancelStore<'_> {
        fn get(
            &self,
            reference: &crate::domain::credential::CredentialRef,
        ) -> Result<Option<SecretValue>, CommandError> {
            self.inner.get(reference)
        }
        fn set(
            &self,
            reference: &crate::domain::credential::CredentialRef,
            value: &SecretValue,
        ) -> Result<(), CommandError> {
            self.inner.set(reference, value)?;
            self.database.request_operation_cancel(self.id)?;
            Ok(())
        }
        fn delete(
            &self,
            reference: &crate::domain::credential::CredentialRef,
        ) -> Result<(), CommandError> {
            self.inner.delete(reference)
        }
    }
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let (id, target) = setup(&root, &database, ToolId::ClaudeCode);
    let operation_id = Uuid::new_v4();
    let store = CancelStore {
        inner: MemoryCredentialStore(Mutex::new(HashMap::new())),
        database: &database,
        id: operation_id,
    };
    let mut pending = request(&database, &root, &store, id, &target);
    pending.operation_id = operation_id;
    assert!(matches!(
        execute(&database, &root, &store, pending.clone(), &target)
            .unwrap_err()
            .code,
        ErrorCode::Cancelled
    ));
    assert!(!target.exists());
    SkillSyncService::recover_at(
        &database,
        &root.paths,
        &store,
        recovery(&pending, true),
        &target,
    )
    .unwrap();
    assert!(database.skill_sync_pending().unwrap().is_empty());
}

#[test]
#[cfg(windows)]
#[ignore = "需要随机隔离 CLAUDE_CONFIG_DIR/PATH、Claude Code 2.1.220、回环模型及 Windows 系统密钥链"]
fn native_skill_production_and_system_keychain() {
    use crate::platform::filesystem;
    use crate::{domain::credential::CredentialRef, platform::credential::SystemCredentialStore};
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
    let fixture_root =
        PathBuf::from(std::env::var_os("AGENT_DOCK_NATIVE_SKILL_ROOT").expect("需要隔离根目录"));
    let uuid = fixture_root
        .file_name()
        .unwrap()
        .to_str()
        .unwrap()
        .strip_prefix("native-skills-")
        .unwrap();
    assert_eq!(Uuid::parse_str(uuid).unwrap().get_version_num(), 4);
    assert_eq!(
        fs::read_to_string(fixture_root.join(".agent-dock-fixture")).unwrap(),
        uuid
    );
    assert_eq!(
        PathBuf::from(std::env::var_os("CLAUDE_CONFIG_DIR").unwrap()),
        fixture_root.join("native")
    );
    let paths = AppPaths::from_root(fixture_root.join("app")).unwrap();
    let root = std::mem::ManuallyDrop::new(TestRoot {
        root: fixture_root.clone(),
        paths,
    });
    let database = Database::open(&root.paths).unwrap();
    let store = ScopedStore(Mutex::new(vec![]));
    let (id, target) = setup(&root, &database, ToolId::ClaudeCode);
    let settings_before =
        filesystem::sha256_file(&fixture_root.join("native/settings.json")).unwrap();
    let executable = fixture_root.join("bin/claude.exe");
    assert!(executable.is_file());
    let mut phase_list = Vec::new();
    for phase in ["enabled", "updated", "disabled"] {
        if phase == "updated" {
            fs::write(
                root.paths.skills_dir.join(id.to_string()).join("SKILL.md"),
                SKILL.replace("Native body marker", "Updated native body marker"),
            )
            .unwrap();
            scan(&database, &root.paths);
        }
        if phase == "disabled" {
            let selected = selection(&database, id);
            SkillService::set_binding(
                &database,
                &SkillBindingWriteRequest {
                    operation_id: Uuid::new_v4(),
                    skill_id: id,
                    tool_id: ToolId::ClaudeCode,
                    target_path: selected.target_path,
                    expected_revision: selected.expected_binding_revision,
                    expected_binding_exists: None,
                    enabled: false,
                    confirm: true,
                },
            )
            .unwrap();
        }
        let preview =
            SkillSyncService::preview(&database, &root.paths, &store, selection(&database, id))
                .unwrap();
        let request = SkillSyncExecuteRequest {
            operation_id: Uuid::new_v4(),
            preview,
            confirm: true,
        };
        assert_eq!(
            SkillSyncService::execute(&database, &root.paths, &store, request.clone())
                .unwrap()
                .status,
            "committed"
        );
        assert_eq!(
            SkillSyncService::execute(&database, &root.paths, &store, request.clone())
                .unwrap()
                .status,
            "committed"
        );
        fs::write(fixture_root.join("phase.txt"), phase).unwrap();
        let output = tauri::async_runtime::block_on(async {
            let mut child = tokio::process::Command::new(&executable);
            child
                .args([
                    "--print",
                    "--setting-sources",
                    "user",
                    "--no-session-persistence",
                    "--tools",
                    "Skill",
                    "--allowedTools",
                    "Skill",
                    "--",
                    "configuration fixture",
                ])
                .current_dir(fixture_root.join("project"))
                .creation_flags(0x08000000)
                .kill_on_drop(true);
            tokio::time::timeout(std::time::Duration::from_secs(60), child.output())
                .await
                .expect("原生 CLI 超时")
                .unwrap()
        });
        assert!(output.status.success(), "原生 CLI 运行失败");
        // 仅保存不含合成认证字段的固定输出摘要。
        assert!(String::from_utf8_lossy(&output.stdout).contains("agent-dock-skills-fixture-ok"));
        phase_list.push(serde_json::json!({"phase":phase,"operationId":request.operation_id,"nativeExitSuccess":true}));
    }
    assert!(!target.join("SKILL.md").exists());
    assert!(database.skill_sync_pending().unwrap().is_empty());
    assert_eq!(
        settings_before,
        filesystem::sha256_file(&fixture_root.join("native/settings.json")).unwrap()
    );
    let reference_list = store.0.lock().unwrap().clone();
    for reference in &reference_list {
        SystemCredentialStore.delete(reference).unwrap();
        assert!(SystemCredentialStore.get(reference).unwrap().is_none());
    }
    fs::write(fixture_root.join("backend-report.json"),serde_json::to_vec_pretty(&serde_json::json!({"skillId":id,"phaseList":phase_list,"keychainCleanedCount":reference_list.len(),"pendingCount":0,"settingsUnchanged":true})).unwrap()).unwrap();
}

mod gemini;

mod codex;
