use super::*;
use crate::{
    application::{
        credential_input::CredentialInputStore, credential_service::CredentialService,
        mcp_service::McpService, prompt_service::PromptService, skill_service::SkillService,
        tool_service::ToolService,
    },
    domain::{credential::*, mcp::*, project::*, prompt::*, skill::*},
    platform::{backup, credential::SystemCredentialStore, filesystem},
};
use std::path::Path;
use tokio_util::sync::CancellationToken;

const RESOURCE: &str = "参考资料/说明.md";
const EMPTY: &str = "参考资料/空白.txt";
const ORIGINAL: &str = "project-native-resource-original-I397";
const UPDATED: &str = "project-native-resource-updated-I397";
const SKILL: &str = "---\nname: project-native-fixture\ndescription: Project native skill discovery I397\n---\n# Project Skill\nProject native skill body I397\nRead the resource at 参考资料/说明.md.\n";

// 只跟踪本轮真实系统密钥链写入；失败清理也不触及其他账户。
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

fn save_preview(
    database: &Database,
    paths: &AppPaths,
    store: &ScopedStore,
    disabled: bool,
) -> ProjectNativeApplyRequest {
    let mut snapshot = ProjectService::capture(database, &[ToolId::ClaudeCode]).unwrap();
    for resource in &mut snapshot.tool_list[0].resource_snapshot_list {
        resource.enabled = !disabled;
    }
    let saved = ProjectService::save(
        database,
        &ProjectSaveRequest {
            operation_id: Uuid::new_v4(),
            project_id: None,
            expected_revision: 0,
            name: "原生联合项目".into(),
            directory_id: format!("projects/{}", Uuid::new_v4()),
            snapshot,
            confirm: true,
        },
    )
    .unwrap();
    let application = ProjectApplyRequest {
        operation_id: Uuid::new_v4(),
        project_id: saved.project_id,
        snapshot_id: saved.snapshot_id,
        expected_project_revision: None,
        expected_current_state_hash: None,
        resolution_list: Vec::new(),
        conflict_policy: ProjectConflictPolicy::ReplaceLocal,
        confirm: true,
    };
    let preview = ProjectService::preview_native(
        database,
        paths,
        store,
        &application,
        &CancellationToken::new(),
    )
    .unwrap();
    assert!(
        preview
            .file_list
            .iter()
            .all(|file| file.observed_version == "2.1.220")
    );
    fs::write(
        paths
            .config_dir
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join(format!("preview-{}.json", application.operation_id)),
        serde_json::to_vec_pretty(&preview).unwrap(),
    )
    .unwrap();
    ProjectNativeApplyRequest {
        application,
        expected_intent_hash: preview.intent_hash,
    }
}

fn apply(
    database: &Database,
    paths: &AppPaths,
    store: &ScopedStore,
    request: &ProjectNativeApplyRequest,
) -> Result<ProjectApplyResult, CommandError> {
    ProjectService::apply_native(database, paths, store, request, &CancellationToken::new())
}

fn observe_cli(root: &Path, phase: &str) {
    fs::write(root.join("phase.txt"), phase).unwrap();
    let identity: serde_json::Value =
        serde_json::from_slice(&fs::read(root.join("identity.json")).unwrap()).unwrap();
    let allowed = format!(
        "Skill,Read,mcp__agent-dock-{}__project_probe",
        identity["mcpId"].as_str().unwrap()
    );
    let output = tauri::async_runtime::block_on(async {
        let mut child = tokio::process::Command::new(root.join("bin/claude.exe"));
        child
            .args([
                "--print",
                "--setting-sources",
                "user",
                "--no-session-persistence",
                "--tools",
                "Skill,Read",
                "--allowedTools",
                &allowed,
                "--",
                "configuration fixture",
            ])
            .current_dir(root.join("project"))
            .creation_flags(0x08000000)
            .kill_on_drop(true);
        tokio::time::timeout(std::time::Duration::from_secs(90), child.output())
            .await
            .expect("原生CLI超时")
            .unwrap()
    });
    let text = String::from_utf8_lossy(&output.stdout);
    // 不保存原始CLI诊断，避免将工具认证内容带入验证日志。
    assert!(output.status.success(), "原生CLI退出失败，阶段{phase}");
    assert!(
        text.contains("agent-dock-project-fixture-ok"),
        "原生CLI未完成阶段{phase}"
    );
}

#[test]
#[ignore = "需要随机标记目录/隔离PATH及CLAUDE_CONFIG_DIR、Claude2.1.220、回环模型/MCP和系统密钥链"]
fn project_native_claude_joint_publication_reopens_and_rolls_back_unicode_resources() {
    let root =
        PathBuf::from(std::env::var_os("AGENT_DOCK_PROJECT_NATIVE_ROOT").expect("需要隔离根"));
    let marker = root
        .file_name()
        .unwrap()
        .to_str()
        .unwrap()
        .strip_prefix("project-native-I397-")
        .unwrap();
    assert_eq!(Uuid::parse_str(marker).unwrap().get_version_num(), 4);
    assert_eq!(
        fs::read_to_string(root.join(".agent-dock-fixture")).unwrap(),
        marker
    );
    assert_eq!(
        PathBuf::from(std::env::var_os("CLAUDE_CONFIG_DIR").unwrap()),
        root.join("native")
    );
    let base_url = std::env::var("AGENT_DOCK_PROJECT_NATIVE_URL").unwrap();
    let url = reqwest::Url::parse(&base_url).unwrap();
    assert_eq!(url.scheme(), "http");
    assert_eq!(url.host_str(), Some("127.0.0.1"));
    assert!(url.port().is_some());
    let paths = AppPaths::from_root(root.join("app")).unwrap();
    let mut database = Database::open(&paths).unwrap();
    let store = ScopedStore(Mutex::new(Vec::new()));
    let mut provider_request = create_request("本机原生联合Provider");
    provider_request.patch.protocol = Protocol::AnthropicMessages;
    provider_request.patch.auth_type = AuthType::ApiKey;
    provider_request.patch.base_url = base_url;
    provider_request.patch.models = vec!["fixture-project-model".into()];
    let provider = ProviderService::save(&database, &provider_request).unwrap();
    let input = CredentialInputStore::default();
    let handle = input
        .prepare(CredentialInputRequest {
            provider_id: provider.provider_id,
            expected_revision: provider.revision,
            kind: CredentialKind::ApiKey,
            slot: String::new(),
        })
        .unwrap();
    let key = std::env::var("AGENT_DOCK_PROJECT_NATIVE_KEY").unwrap();
    input.upload(handle, key.as_bytes()).unwrap();
    CredentialService::update(
        &database,
        &store,
        &input,
        CredentialUpdateRequest {
            operation_id: Uuid::new_v4(),
            provider_id: provider.provider_id,
            expected_revision: provider.revision,
            confirm: true,
            change_list: vec![CredentialEdit::Set {
                kind: CredentialKind::ApiKey,
                slot: String::new(),
                input_handle: handle,
            }],
        },
    )
    .unwrap();
    // 初始绑定是夹具的起点，所有文件修改和后续项目切换均走生产服务入口。
    database.transaction(|transaction| {
        transaction.execute("INSERT INTO tool_bindings(tool_id,mode,current_provider_id,revision,updated_at) VALUES('claude_code','direct',?1,1,0)", [provider.provider_id.to_string()])?;
        transaction.execute("INSERT INTO tool_provider_bindings(tool_id,provider_id,model_mapping_json,revision,updated_at) VALUES('claude_code',?1,'{\"default\":\"fixture-project-model\"}',1,0)", [provider.provider_id.to_string()])?;
        Ok(())
    }).unwrap();
    let mcp = McpService::save(
        &database,
        &store,
        &McpWriteRequest {
            operation_id: Uuid::new_v4(),
            mcp_id: None,
            expected_revision: 0,
            name: "本机项目MCP".into(),
            description: None,
            config: McpConfig {
                command: Some(std::env::var("AGENT_DOCK_PROJECT_NODE").unwrap()),
                argument_list: vec![root.join("mcp.cjs").to_str().unwrap().into()],
                url: None,
                credential_slot_list: Vec::new(),
                native_options: None,
            },
            binding_patch_list: vec![McpBindingPatch {
                tool_id: ToolId::ClaudeCode,
                enabled: true,
                expected_revision: 0,
            }],
            confirm: true,
        },
    )
    .unwrap();
    PromptService::save(
        &database,
        &store,
        &PromptWriteRequest {
            operation_id: Uuid::new_v4(),
            prompt_id: None,
            expected_revision: 0,
            name: "项目指令".into(),
            prompt_type: "project".into(),
            content: "Project managed prompt I397".into(),
            enabled: true,
            binding_patch_list: vec![PromptBindingPatch {
                tool_id: ToolId::ClaudeCode,
                target_path: "CLAUDE.md".into(),
                enabled: true,
                sort_order: 1,
                expected_revision: 0,
            }],
            confirm: true,
        },
    )
    .unwrap();
    let skill_id = Uuid::new_v4();
    let source = paths.skills_dir.join(skill_id.to_string());
    fs::create_dir_all(source.join("参考资料")).unwrap();
    fs::write(source.join("SKILL.md"), SKILL).unwrap();
    fs::write(source.join(RESOURCE), ORIGINAL).unwrap();
    fs::write(source.join(EMPTY), b"").unwrap();
    scan(&database, &paths);
    SkillService::set_binding(
        &database,
        &SkillBindingWriteRequest {
            operation_id: Uuid::new_v4(),
            skill_id,
            tool_id: ToolId::ClaudeCode,
            target_path: format!("skills/agent-dock-{skill_id}"),
            expected_revision: 0,
            expected_binding_exists: None,
            enabled: true,
            confirm: true,
        },
    )
    .unwrap();
    fs::write(
        root.join("identity.json"),
        serde_json::to_vec_pretty(&serde_json::json!({"skillId":skill_id,"mcpId":mcp.mcp_id}))
            .unwrap(),
    )
    .unwrap();
    let target = root
        .join("native/skills")
        .join(format!("agent-dock-{skill_id}"));
    let original_config = fs::read(root.join("native/settings.json")).unwrap();
    let first = save_preview(&database, &paths, &store, false);
    assert_eq!(
        fs::read(root.join("native/settings.json")).unwrap(),
        original_config
    );
    assert!(!target.exists());
    assert_eq!(
        apply(&database, &paths, &store, &first).unwrap().status,
        "committed"
    );
    assert_eq!(
        apply(&database, &paths, &store, &first).unwrap().status,
        "committed"
    );
    assert_eq!(fs::read_to_string(target.join(RESOURCE)).unwrap(), ORIGINAL);
    observe_cli(&root, "enabled");

    fs::write(source.join(RESOURCE), UPDATED).unwrap();
    scan(&database, &paths);
    let updated = save_preview(&database, &paths, &store, false);
    // 已确认后发生的非受管外改也不能自动合并发布，必须取得新的预览摘要。
    let mcp_path = root.join("native/.claude.json");
    let mut native: serde_json::Value =
        serde_json::from_slice(&fs::read(&mcp_path).unwrap()).unwrap();
    native["externalAfterPreviewI397"] = serde_json::json!(true);
    let external = serde_json::to_vec(&native).unwrap();
    fs::write(&mcp_path, &external).unwrap();
    let error = apply(&database, &paths, &store, &updated).unwrap_err();
    assert!(
        matches!(error.code, ErrorCode::ExternalModified),
        "{error:?}"
    );
    assert_eq!(fs::read(&mcp_path).unwrap(), external);
    assert_eq!(fs::read_to_string(target.join(RESOURCE)).unwrap(), ORIGINAL);
    assert!(database.pending_project_publications().unwrap().is_empty());
    let updated = save_preview(&database, &paths, &store, false);
    let operation_id = updated.application.operation_id;
    database.connection.lock().unwrap().execute_batch(&format!("CREATE TRIGGER reject_project_native_complete BEFORE UPDATE ON operations WHEN NEW.operation_id='{operation_id}' AND NEW.phase='completed' BEGIN SELECT RAISE(ABORT,'isolated native project completion');END;")).unwrap();
    assert!(apply(&database, &paths, &store, &updated).is_err());
    database
        .connection
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER reject_project_native_complete")
        .unwrap();
    assert_eq!(fs::read_to_string(target.join(RESOURCE)).unwrap(), UPDATED);
    drop(database);
    database = Database::open(&paths).unwrap();
    assert_eq!(database.pending_project_publications().unwrap().len(), 1);
    let recovery = ConfigRecoveryRequest {
        operation_id,
        confirm: true,
    };
    assert_eq!(
        ProjectService::resume_publication(
            &database,
            &paths,
            &store,
            &recovery,
            &CancellationToken::new()
        )
        .unwrap()
        .status,
        "committed"
    );
    assert_eq!(
        ProjectService::resume_publication(
            &database,
            &paths,
            &store,
            &recovery,
            &CancellationToken::new()
        )
        .unwrap()
        .status,
        "committed"
    );
    observe_cli(&root, "updated");

    let disabled = save_preview(&database, &paths, &store, true);
    let deletion_id = disabled.application.operation_id;
    database.connection.lock().unwrap().execute_batch(&format!("CREATE TRIGGER reject_project_native_delete BEFORE UPDATE ON operations WHEN NEW.operation_id='{deletion_id}' AND NEW.phase='completed' BEGIN SELECT RAISE(ABORT,'isolated native project deletion');END;")).unwrap();
    assert!(apply(&database, &paths, &store, &disabled).is_err());
    database
        .connection
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER reject_project_native_delete")
        .unwrap();
    assert!(!target.join(RESOURCE).exists());
    fs::remove_dir(target.join("参考资料")).unwrap();
    drop(database);
    database = Database::open(&paths).unwrap();
    let rollback = ConfigRecoveryRequest {
        operation_id: deletion_id,
        confirm: true,
    };
    assert_eq!(
        ToolService::rollback_pending(&database, &paths, &store, &rollback)
            .unwrap()
            .status,
        "rolled_back"
    );
    assert_eq!(
        ToolService::rollback_pending(&database, &paths, &store, &rollback)
            .unwrap()
            .status,
        "rolled_back"
    );
    assert_eq!(fs::read_to_string(target.join(RESOURCE)).unwrap(), UPDATED);
    assert!(fs::read(target.join(EMPTY)).unwrap().is_empty());
    observe_cli(&root, "rolled_back");
    let disabled = save_preview(&database, &paths, &store, true);
    assert_eq!(
        apply(&database, &paths, &store, &disabled).unwrap().status,
        "committed"
    );
    assert!(!target.join("SKILL.md").exists());
    observe_cli(&root, "disabled");
    let enabled = save_preview(&database, &paths, &store, false);
    assert_eq!(
        apply(&database, &paths, &store, &enabled).unwrap().status,
        "committed"
    );
    observe_cli(&root, "reenabled");
    assert!(database.pending_project_publications().unwrap().is_empty());
    let settings: serde_json::Value =
        serde_json::from_slice(&fs::read(root.join("native/settings.json")).unwrap()).unwrap();
    assert_eq!(settings["env"]["KEEP"], "original-user-setting");
    assert_eq!(
        settings["permissions"]["allow"],
        serde_json::json!(["Skill", "Read", "mcp__*"])
    );
    assert!(
        fs::read_to_string(root.join("native/CLAUDE.md"))
            .unwrap()
            .contains("Original user prompt I397")
    );
    // 配置恢复点必须从真实系统密钥链解密，原认证字节不能只验证密文存在。
    let (backup_path, reference_json, envelope_hash): (String, String, String) = database.connection.lock().unwrap().query_row("SELECT backup_path,keychain_ref_json,content_hash FROM backup_records WHERE tool_id='claude_code' AND source_path_id='claude_code.config' AND backup_type='tool_first_write'", [], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?))).unwrap();
    let envelope = fs::read(paths.config_dir.join(&backup_path)).unwrap();
    assert_eq!(filesystem::sha256_bytes(&envelope), envelope_hash);
    assert!(
        !envelope
            .windows(original_config.len())
            .any(|window| window == original_config)
    );
    let reference: CredentialRef = serde_json::from_str(&reference_json).unwrap();
    let restored = backup::decrypt_with_keychain(&store, &reference, &envelope).unwrap();
    assert_eq!(restored.content.bytes(), original_config);
    drop(database);
    let reference_list = store.0.lock().unwrap().clone();
    assert!(!reference_list.is_empty());
    for reference in &reference_list {
        SystemCredentialStore.delete(reference).unwrap();
        assert!(SystemCredentialStore.get(reference).unwrap().is_none());
    }
    fs::write(root.join("backend-report.json"), serde_json::to_vec_pretty(&serde_json::json!({"phaseList":["enabled","updated","rolled_back","disabled","reenabled"],"skillId":skill_id,"providerId":provider.provider_id,"mcpId":mcp.mcp_id,"sqlResumeOperationId":operation_id,"sqlRollbackOperationId":deletion_id,"keychainCleanedCount":reference_list.len(),"pendingCount":0,"originalConfigDecrypted":true,"originalEnvelopeHash":envelope_hash,"productionAuthorization":true})).unwrap()).unwrap();
}
