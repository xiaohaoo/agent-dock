use super::*;

#[test]
fn gemini_skill_sync_keeps_tool_identity_and_can_rollback_database_failure() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    let (id, target) = setup(&root, &database, ToolId::GeminiCli);
    let first = request(&database, &root, &store, id, &target);
    execute(&database, &root, &store, first.clone(), &target).unwrap();
    let (plan, _) = database
        .skill_sync_plan(first.operation_id)
        .unwrap()
        .unwrap();
    assert_eq!(plan.version, 1);
    for (index, bundle) in plan.backup_list.iter().enumerate() {
        assert_eq!(bundle.restore_point.tool_id, ToolId::GeminiCli);
        assert_eq!(
            bundle.restore_point.path_id,
            format!("gemini_cli.skill.{id}.{index}")
        );
    }
    let mut tampered = plan.clone();
    tampered.backup_list[0].restore_point.tool_id = ToolId::ClaudeCode;
    assert!(tampered.validate().is_err());
    let mut other = first.preview.selection.clone();
    other.tool_id = ToolId::ClaudeCode;
    assert!(database.previous_skill_sync(&other).unwrap().is_none());
    assert!(
        database
            .skill_native_sync_status(first.operation_id, &other)
            .is_err()
    );
    fs::write(
        root.paths.skills_dir.join(id.to_string()).join("SKILL.md"),
        SKILL.replace("Native body marker", "Updated native body marker"),
    )
    .unwrap();
    scan(&database, &root.paths);
    let next = request(&database, &root, &store, id, &target);
    database.connection.lock().unwrap().execute_batch("CREATE TRIGGER fail_gemini_skill_commit BEFORE UPDATE OF sync_status ON skill_bindings WHEN NEW.sync_status='synced' BEGIN SELECT RAISE(FAIL,'injected'); END;").unwrap();
    assert!(execute(&database, &root, &store, next.clone(), &target).is_err());
    database
        .connection
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER fail_gemini_skill_commit;")
        .unwrap();
    drop(database);
    let reopened = Database::open(&root.paths).unwrap();
    reopened.recover_skill_syncs().unwrap();
    fs::write(target.join("unmanaged.txt"), b"user-owned").unwrap();
    assert!(
        SkillSyncService::recover_at(
            &reopened,
            &root.paths,
            &store,
            recovery(&next, true),
            &root.root.join("wrong/skills/target")
        )
        .is_err()
    );
    SkillSyncService::recover_at(
        &reopened,
        &root.paths,
        &store,
        recovery(&next, true),
        &target,
    )
    .unwrap();
    assert_eq!(fs::read_to_string(target.join("SKILL.md")).unwrap(), SKILL);
    assert_eq!(
        fs::read(target.join("unmanaged.txt")).unwrap(),
        b"user-owned"
    );
    assert!(reopened.skill_sync_pending().unwrap().is_empty());
}

#[test]
fn gemini_skill_alias_and_user_disabled_policy_stop_enabling_but_allow_disable() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    let (id, target) = setup(&root, &database, ToolId::GeminiCli);
    let first = request(&database, &root, &store, id, &target);
    execute(&database, &root, &store, first, &target).unwrap();
    let settings = root.root.join("home/.gemini/settings.json");
    for body in [
        r#"{"skills":{"disabled":["native-skill-fixture"]}}"#,
        r#"{"admin":{"skills":{"enabled":false}}}"#,
        r#"{"skills":{"disabled":"invalid"}}"#,
        "[]",
        "malformed",
    ] {
        fs::write(&settings, body).unwrap();
        assert!(
            SkillSyncService::preview_at(
                &database,
                &root.paths,
                &store,
                selection(&database, id),
                &target,
                "0.64.0",
                None
            )
            .is_err()
        );
        assert_eq!(fs::read_to_string(&settings).unwrap(), body);
    }
    let policy = r#"{"skills":{"disabled":["native-skill-fixture"]},"userOwned":true}"#;
    fs::write(&settings, policy).unwrap();
    let selected = selection(&database, id);
    SkillService::set_binding(
        &database,
        &SkillBindingWriteRequest {
            operation_id: Uuid::new_v4(),
            skill_id: id,
            tool_id: ToolId::GeminiCli,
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
    assert_eq!(fs::read_to_string(&settings).unwrap(), policy);
    fs::remove_file(&settings).unwrap();
    let alias = root.root.join("home/.agents/skills/other");
    fs::create_dir_all(&alias).unwrap();
    fs::write(alias.join("SKILL.md"), SKILL).unwrap();
    assert!(
        native_skills::verify_user_discovery(&ToolId::GeminiCli, &target, "native-skill-fixture")
            .is_err()
    );
    assert!(
        native_skills::verify_user_discovery(&ToolId::GeminiCli, &target, "different-skill")
            .is_ok()
    );
    assert!(
        native_skills::verify_user_discovery(&ToolId::ClaudeCode, &target, "native-skill-fixture")
            .is_ok()
    );
}

#[test]
#[cfg(windows)]
#[ignore = "需要随机隔离 GEMINI_CLI_HOME/PATH、Gemini CLI 0.64.0、Node 22、回环模型及系统密钥链"]
fn gemini_skill_production_and_system_keychain() {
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
        PathBuf::from(std::env::var_os("AGENT_DOCK_GEMINI_SKILL_ROOT").expect("需要隔离根目录"));
    let uuid = fixture
        .file_name()
        .unwrap()
        .to_str()
        .unwrap()
        .strip_prefix("gemini-skills-")
        .unwrap();
    assert_eq!(Uuid::parse_str(uuid).unwrap().get_version_num(), 4);
    assert_eq!(
        fs::read_to_string(fixture.join(".agent-dock-fixture")).unwrap(),
        uuid
    );
    assert_eq!(
        PathBuf::from(std::env::var_os("GEMINI_CLI_HOME").unwrap()),
        fixture.join("home")
    );
    let root = std::mem::ManuallyDrop::new(TestRoot {
        paths: AppPaths::from_root(fixture.join("app")).unwrap(),
        root: fixture.clone(),
    });
    let database = Database::open(&root.paths).unwrap();
    let store = ScopedStore(Mutex::new(vec![]));
    let (id, target) = setup(&root, &database, ToolId::GeminiCli);
    let settings = fixture.join("home/.gemini/settings.json");
    let settings_before = filesystem::sha256_file(&settings).unwrap();
    let env_file = fixture.join("home/.gemini/.env");
    let env_before = filesystem::sha256_file(&env_file).unwrap();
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
                    tool_id: ToolId::GeminiCli,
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
            database.connection.lock().unwrap().execute_batch("CREATE TRIGGER fail_gemini_native_commit BEFORE UPDATE OF sync_status ON skill_bindings WHEN NEW.sync_status='synced' BEGIN SELECT RAISE(FAIL,'injected'); END;").unwrap();
            assert!(
                SkillSyncService::execute(&database, &root.paths, &store, request.clone()).is_err()
            );
            database
                .connection
                .lock()
                .unwrap()
                .execute_batch("DROP TRIGGER fail_gemini_native_commit;")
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
            let mut child =
                tokio::process::Command::new(std::env::var_os("AGENT_DOCK_NODE_PATH").unwrap());
            child
                .arg(std::env::var_os("AGENT_DOCK_GEMINI_SKILL_ENTRY").unwrap())
                .args([
                    "--prompt",
                    "configuration fixture",
                    "--output-format",
                    "text",
                    "--extensions",
                    "none",
                ])
                .current_dir(fixture.join("project"))
                .creation_flags(0x08000000)
                .kill_on_drop(true);
            tokio::time::timeout(std::time::Duration::from_secs(60), child.output())
                .await
                .expect("原生 CLI 超时")
                .unwrap()
        });
        assert!(output.status.success(), "Gemini CLI 未正常退出");
        assert!(String::from_utf8_lossy(&output.stdout).contains("agent-dock-skills-fixture-ok"));
        phase_list.push(serde_json::json!({"phase":phase,"operationId":request.operation_id,"nativeExitSuccess":true,"recoveredSqlFailure":phase=="updated"}));
    }
    assert!(!target.join("SKILL.md").exists());
    assert!(database.skill_sync_pending().unwrap().is_empty());
    assert_eq!(settings_before, filesystem::sha256_file(&settings).unwrap());
    assert_eq!(env_before, filesystem::sha256_file(&env_file).unwrap());
    let list = store.0.lock().unwrap().clone();
    for reference in &list {
        SystemCredentialStore.delete(reference).unwrap();
        assert!(SystemCredentialStore.get(reference).unwrap().is_none());
    }
    fs::write(fixture.join("backend-report.json"), serde_json::to_vec_pretty(&serde_json::json!({"skillId":id,"phaseList":phase_list,"keychainCleanedCount":list.len(),"pendingCount":0,"settingsUnchanged":true,"envUnchanged":true})).unwrap()).unwrap();
}
