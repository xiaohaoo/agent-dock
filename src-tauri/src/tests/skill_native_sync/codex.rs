use super::*;

#[test]
fn codex_skill_identity_pending_reopen_and_rollback_preserve_other_files() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    let (id, target) = setup(&root, &database, ToolId::Codex);
    let first = request(&database, &root, &store, id, &target);
    execute(&database, &root, &store, first.clone(), &target).unwrap();
    let (plan, _) = database
        .skill_sync_plan(first.operation_id)
        .unwrap()
        .unwrap();
    for (index, bundle) in plan.backup_list.iter().enumerate() {
        assert_eq!(bundle.restore_point.tool_id, ToolId::Codex);
        assert_eq!(
            bundle.restore_point.path_id,
            format!("codex.skill.{id}.{index}")
        );
    }
    for tool in [ToolId::ClaudeCode, ToolId::GeminiCli] {
        let mut other = first.preview.selection.clone();
        other.tool_id = tool;
        assert!(database.previous_skill_sync(&other).unwrap().is_none());
        assert!(
            database
                .skill_native_sync_status(first.operation_id, &other)
                .is_err()
        );
    }
    fs::write(
        root.paths.skills_dir.join(id.to_string()).join("SKILL.md"),
        SKILL.replace("Native body marker", "Updated native body marker"),
    )
    .unwrap();
    scan(&database, &root.paths);
    let next = request(&database, &root, &store, id, &target);
    database.connection.lock().unwrap().execute_batch("CREATE TRIGGER fail_codex_skill_commit BEFORE UPDATE OF sync_status ON skill_bindings WHEN NEW.sync_status='synced' BEGIN SELECT RAISE(FAIL,'injected'); END;").unwrap();
    assert!(execute(&database, &root, &store, next.clone(), &target).is_err());
    database
        .connection
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER fail_codex_skill_commit;")
        .unwrap();
    drop(database);
    let reopened = Database::open(&root.paths).unwrap();
    reopened.recover_skill_syncs().unwrap();
    fs::write(target.join("user.txt"), b"user owned").unwrap();
    SkillSyncService::recover_at(
        &reopened,
        &root.paths,
        &store,
        recovery(&next, true),
        &target,
    )
    .unwrap();
    assert_eq!(fs::read_to_string(target.join("SKILL.md")).unwrap(), SKILL);
    assert_eq!(fs::read(target.join("user.txt")).unwrap(), b"user owned");
    assert!(reopened.skill_sync_pending().unwrap().is_empty());
}

#[test]
fn codex_skill_policy_uses_last_matching_rule_for_names_and_unpublished_paths() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    let (id, target) = setup(&root, &database, ToolId::Codex);
    let settings = root.root.join("home/config.toml");
    let path = serde_json::to_string(&target.join("SKILL.md").to_string_lossy()).unwrap();
    let denied_name = "[[skills.config]]\nname='native-skill-fixture'\nenabled=false\n";
    let denied_path = format!("[[skills.config]]\npath={path}\nenabled=false\n");
    for body in [
        denied_name.to_owned(),
        denied_path.clone(),
        "[skills]\ninclude_instructions=false\n".into(),
        "[[skills.config]]\nname='native-skill-fixture'\npath='relative'\nenabled=false\n".into(),
        "[[skills.config]]\nname='native-skill-fixture'\nenabled='invalid'\n".into(),
        "invalid TOML".into(),
    ] {
        fs::write(&settings, &body).unwrap();
        assert!(
            SkillSyncService::preview_at(
                &database,
                &root.paths,
                &store,
                selection(&database, id),
                &target,
                "0.162.1",
                None
            )
            .is_err()
        );
        assert_eq!(fs::read_to_string(&settings).unwrap(), body);
        assert!(!target.exists());
    }
    for body in [
        format!("{denied_name}[[skills.config]]\npath={path}\nenabled=true\n"),
        format!("{denied_path}[[skills.config]]\nname='native-skill-fixture'\nenabled=true\n"),
    ] {
        fs::write(&settings, &body).unwrap();
        assert!(
            SkillSyncService::preview_at(
                &database,
                &root.paths,
                &store,
                selection(&database, id),
                &target,
                "0.162.1",
                None
            )
            .is_ok()
        );
    }
    fs::write(
        &settings,
        "# preserve original\n[skills.bundled]\nenabled=false\n",
    )
    .unwrap();
    let first = request(&database, &root, &store, id, &target);
    execute(&database, &root, &store, first, &target).unwrap();
    fs::write(&settings, denied_name).unwrap();
    let selected = selection(&database, id);
    SkillService::set_binding(
        &database,
        &SkillBindingWriteRequest {
            operation_id: Uuid::new_v4(),
            skill_id: id,
            tool_id: ToolId::Codex,
            target_path: selected.target_path,
            expected_revision: selected.expected_binding_revision,
            expected_binding_exists: None,
            enabled: false,
            confirm: true,
        },
    )
    .unwrap();
    let disabled = request(&database, &root, &store, id, &target);
    execute(&database, &root, &store, disabled, &target).unwrap();
    assert!(!target.join("SKILL.md").exists());
    assert_eq!(fs::read_to_string(&settings).unwrap(), denied_name);
}

#[test]
fn codex_skill_shared_root_checks_recursive_frontmatter_and_ignores_hidden_folders() {
    let root = TestRoot::new();
    let shared = root.root.join("shared");
    let nested = shared.join("nested/deep");
    fs::create_dir_all(&nested).unwrap();
    fs::write(nested.join("SKILL.md"), SKILL).unwrap();
    assert!(
        native_skills::codex::verify_names_under(&shared, None, "native-skill-fixture").is_err()
    );
    assert!(
        native_skills::codex::verify_names_under(&shared, Some(&nested), "native-skill-fixture")
            .is_ok()
    );
    assert!(native_skills::codex::verify_names_under(&shared, None, "different-skill").is_ok());
    fs::write(
        nested.join("SKILL.md"),
        "---\nname: invalid extra fields\n---\n",
    )
    .unwrap();
    assert!(native_skills::codex::verify_names_under(&shared, None, "different-skill").is_err());
    fs::remove_file(nested.join("SKILL.md")).unwrap();
    let hidden = shared.join(".hidden");
    fs::create_dir(&hidden).unwrap();
    fs::write(hidden.join("SKILL.md"), SKILL).unwrap();
    assert!(
        native_skills::codex::verify_names_under(&shared, None, "native-skill-fixture").is_ok()
    );
}

#[test]
#[cfg(windows)]
#[ignore = "需要随机隔离 CODEX_HOME/PATH、Codex 0.162.1、回环模型、空共享目录及系统密钥链"]
fn codex_skill_production_and_system_keychain() {
    use crate::{
        domain::credential::CredentialRef,
        platform::{credential::SystemCredentialStore, filesystem},
    };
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
    let fixture =
        PathBuf::from(std::env::var_os("AGENT_DOCK_CODEX_SKILL_ROOT").expect("需要隔离根目录"));
    let uuid = fixture
        .file_name()
        .unwrap()
        .to_str()
        .unwrap()
        .strip_prefix("codex-skills-")
        .unwrap();
    assert_eq!(Uuid::parse_str(uuid).unwrap().get_version_num(), 4);
    assert_eq!(
        fs::read_to_string(fixture.join(".agent-dock-fixture")).unwrap(),
        uuid
    );
    assert_eq!(
        PathBuf::from(std::env::var_os("CODEX_HOME").unwrap()),
        fixture.join("home")
    );
    let shared = native_skills::codex::shared_root().unwrap();
    assert!(!shared.exists());
    // 已验证的系统 API 路径必须与原用户目录对应；虚假的环境覆盖不构成隔离依据。
    assert!(shared.is_absolute());
    assert!(shared.ends_with(".agents/skills"));
    let root = std::mem::ManuallyDrop::new(TestRoot {
        paths: AppPaths::from_root(fixture.join("app")).unwrap(),
        root: fixture.clone(),
    });
    let database = Database::open(&root.paths).unwrap();
    let store = ScopedStore(Mutex::new(vec![]));
    let (id, target) = setup(&root, &database, ToolId::Codex);
    let config = fixture.join("home/config.toml");
    let auth = fixture.join("home/auth.json");
    let before_config = filesystem::sha256_file(&config).unwrap();
    let before_auth = filesystem::sha256_file(&auth).unwrap();
    let mut phase_list = vec![];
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
                    tool_id: ToolId::Codex,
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
        if phase == "updated" {
            database.connection.lock().unwrap().execute_batch("CREATE TRIGGER fail_codex_native_skill BEFORE UPDATE OF sync_status ON skill_bindings WHEN NEW.sync_status='synced' BEGIN SELECT RAISE(FAIL,'injected'); END;").unwrap();
            assert!(
                SkillSyncService::execute(&database, &root.paths, &store, request.clone()).is_err()
            );
            database
                .connection
                .lock()
                .unwrap()
                .execute_batch("DROP TRIGGER fail_codex_native_skill;")
                .unwrap();
            // 恢复只用固化的密文名称与正文；不信任已被外部改写的源文件。
            fs::write(
                root.paths.skills_dir.join(id.to_string()).join("SKILL.md"),
                b"changed outside pending publication",
            )
            .unwrap();
            assert_eq!(
                SkillSyncService::recover(
                    &database,
                    &root.paths,
                    &store,
                    recovery(&request, false)
                )
                .unwrap()
                .status,
                "committed"
            );
            fs::write(
                root.paths.skills_dir.join(id.to_string()).join("SKILL.md"),
                SKILL.replace("Native body marker", "Updated native body marker"),
            )
            .unwrap();
        } else {
            assert_eq!(
                SkillSyncService::execute(&database, &root.paths, &store, request.clone())
                    .unwrap()
                    .status,
                "committed"
            );
        }
        assert_eq!(
            SkillSyncService::execute(&database, &root.paths, &store, request.clone())
                .unwrap()
                .status,
            "committed"
        );
        fs::write(fixture.join("phase.txt"), phase).unwrap();
        let output = tauri::async_runtime::block_on(async {
            let mut child = tokio::process::Command::new(
                std::env::var_os("AGENT_DOCK_CODEX_SKILL_BINARY").unwrap(),
            );
            child
                .args([
                    "exec",
                    "--ephemeral",
                    "--skip-git-repo-check",
                    "--sandbox",
                    "read-only",
                    "--color",
                    "never",
                    "$native-skill-fixture configuration fixture",
                ])
                .current_dir(fixture.join("project"))
                .creation_flags(0x08000000)
                .kill_on_drop(true);
            tokio::time::timeout(std::time::Duration::from_secs(60), child.output())
                .await
                .expect("原生 CLI 超时")
                .unwrap()
        });
        assert!(output.status.success(), "Codex CLI 未正常退出");
        assert!(String::from_utf8_lossy(&output.stdout).contains("agent-dock-skills-fixture-ok"));
        phase_list.push(serde_json::json!({"phase":phase,"operationId":request.operation_id,"nativeExitSuccess":true,"recoveredSqlFailure":phase=="updated"}));
    }
    assert!(!target.join("SKILL.md").exists());
    assert!(database.skill_sync_pending().unwrap().is_empty());
    assert_eq!(before_config, filesystem::sha256_file(&config).unwrap());
    assert_eq!(before_auth, filesystem::sha256_file(&auth).unwrap());
    assert!(!shared.exists());
    let list = store.0.lock().unwrap().clone();
    for reference in &list {
        SystemCredentialStore.delete(reference).unwrap();
        assert!(SystemCredentialStore.get(reference).unwrap().is_none());
    }
    fs::write(fixture.join("backend-report.json"), serde_json::to_vec_pretty(&serde_json::json!({"skillId":id,"phaseList":phase_list,"keychainCleanedCount":list.len(),"pendingCount":0,"configUnchanged":true,"authUnchanged":true,"sharedRootUnchanged":true})).unwrap()).unwrap();
}
