use super::native_support::{ScopedStore, apply, save_preview, scan};
use super::*;
use crate::{
    application::{
        credential_input::CredentialInputStore, credential_service::CredentialService,
        mcp_service::McpService, prompt_service::PromptService, skill_service::SkillService,
        tool_service::ToolService,
    },
    domain::{credential::*, mcp::*, prompt::*, skill::*},
    platform::{backup, credential::SystemCredentialStore, filesystem},
};
use std::path::Path;
use tokio_util::sync::CancellationToken;

const RESOURCE: &str = "参考资料/说明.md";
const EMPTY: &str = "参考资料/空白.txt";
const ORIGINAL: &str = "project-native-resource-original-I400";
const UPDATED: &str = "project-native-resource-updated-I400";
const SKILL: &str = "---\nname: project-native-fixture\ndescription: Project native skill discovery I400\n---\n# Project Skill\nProject native skill body I400\nRead the resource at 参考资料/说明.md.\n";

fn observe_cli(root: &Path, phase: &str) {
    fs::write(root.join("phase.txt"), phase).unwrap();
    let output = tauri::async_runtime::block_on(async {
        let mut child =
            tokio::process::Command::new(std::env::var_os("AGENT_DOCK_PROJECT_NODE").unwrap());
        child
            .arg(std::env::var_os("AGENT_DOCK_PROJECT_GEMINI_ENTRY").unwrap())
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
            .kill_on_drop(true);
        tokio::time::timeout(std::time::Duration::from_secs(90), child.output())
            .await
            .expect("原生 Gemini CLI超时")
            .unwrap()
    });
    // 不持久保存原生诊断或模型请求，断言只报告阶段和退出状态。
    assert!(
        output.status.success(),
        "原生 Gemini CLI退出失败，阶段{phase}"
    );
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("agent-dock-project-fixture-ok"),
        "原生 Gemini CLI未完成阶段{phase}"
    );
}

#[test]
#[ignore = "需要随机标记目录/隔离PATH及GEMINI_CLI_HOME、Gemini CLI 0.64.0/Node 22、回环模型/MCP和系统密钥链"]
fn project_native_gemini_cli_joint_publication_reopens_and_rolls_back_unicode_resources() {
    let root =
        PathBuf::from(std::env::var_os("AGENT_DOCK_PROJECT_NATIVE_ROOT").expect("需要隔离根"));
    let marker = root
        .file_name()
        .unwrap()
        .to_str()
        .unwrap()
        .strip_prefix("project-gemini-I400-")
        .unwrap();
    assert_eq!(Uuid::parse_str(marker).unwrap().get_version_num(), 4);
    assert_eq!(
        fs::read_to_string(root.join(".agent-dock-fixture")).unwrap(),
        marker
    );
    assert_eq!(
        PathBuf::from(std::env::var_os("GEMINI_CLI_HOME").unwrap()),
        root.join("home")
    );
    assert!(!root.join("home/.agents/skills").exists());
    let original_auth = fs::read(root.join("home/.gemini/settings.json")).unwrap();
    let base_url = std::env::var("AGENT_DOCK_PROJECT_NATIVE_URL").unwrap();
    let url = reqwest::Url::parse(&base_url).unwrap();
    assert_eq!(url.scheme(), "http");
    assert_eq!(url.host_str(), Some("127.0.0.1"));
    assert!(url.port().is_some());
    let paths = AppPaths::from_root(root.join("app")).unwrap();
    let mut database = Database::open(&paths).unwrap();
    let store = ScopedStore(Mutex::new(Vec::new()));
    let mut provider_request = create_request("本机原生联合Provider");
    provider_request.patch.protocol = Protocol::GeminiNative;
    provider_request.patch.auth_type = AuthType::ApiKey;
    provider_request.patch.base_url = base_url;
    provider_request.patch.models = vec!["gemini-2.5-flash".into()];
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
        transaction.execute("INSERT INTO tool_bindings(tool_id,mode,current_provider_id,revision,updated_at) VALUES('gemini_cli','direct',?1,1,0)", [provider.provider_id.to_string()])?;
        transaction.execute("INSERT INTO tool_provider_bindings(tool_id,provider_id,model_mapping_json,revision,updated_at) VALUES('gemini_cli',?1,'{\"default\":\"gemini-2.5-flash\"}',1,0)", [provider.provider_id.to_string()])?;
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
                tool_id: ToolId::GeminiCli,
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
            content: "Project managed prompt I400".into(),
            enabled: true,
            binding_patch_list: vec![PromptBindingPatch {
                tool_id: ToolId::GeminiCli,
                target_path: "GEMINI.md".into(),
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
            tool_id: ToolId::GeminiCli,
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
        .join("home/.gemini/skills")
        .join(format!("agent-dock-{skill_id}"));
    let original_config = fs::read(root.join("home/.gemini/.env")).unwrap();
    let first = save_preview(&database, &paths, &store, false, ToolId::GeminiCli);
    assert_eq!(
        fs::read(root.join("home/.gemini/.env")).unwrap(),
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
    let updated = save_preview(&database, &paths, &store, false, ToolId::GeminiCli);
    // 已确认的预览不能覆盖后来发生的外改；用户恢复原字节后才重新准备。
    let config_path = root.join("home/.gemini/.env");
    let confirmed_config = fs::read(&config_path).unwrap();
    let mut external = confirmed_config.clone();
    external.extend_from_slice(b"\n# externalAfterPreviewI400\n");
    fs::write(&config_path, &external).unwrap();
    let error = apply(&database, &paths, &store, &updated).unwrap_err();
    assert!(
        matches!(error.code, ErrorCode::ExternalModified),
        "{error:?}"
    );
    assert_eq!(fs::read(&config_path).unwrap(), external);
    assert_eq!(fs::read_to_string(target.join(RESOURCE)).unwrap(), ORIGINAL);
    assert!(database.pending_project_publications().unwrap().is_empty());
    fs::write(&config_path, confirmed_config).unwrap();
    let updated = save_preview(&database, &paths, &store, false, ToolId::GeminiCli);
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

    let disabled = save_preview(&database, &paths, &store, true, ToolId::GeminiCli);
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
    let disabled = save_preview(&database, &paths, &store, true, ToolId::GeminiCli);
    assert_eq!(
        apply(&database, &paths, &store, &disabled).unwrap().status,
        "committed"
    );
    assert!(!target.join("SKILL.md").exists());
    observe_cli(&root, "disabled");
    let enabled = save_preview(&database, &paths, &store, false, ToolId::GeminiCli);
    assert_eq!(
        apply(&database, &paths, &store, &enabled).unwrap().status,
        "committed"
    );
    observe_cli(&root, "reenabled");
    assert!(database.pending_project_publications().unwrap().is_empty());
    let environment = fs::read_to_string(root.join("home/.gemini/.env")).unwrap();
    assert!(environment.contains("# Preserve isolated original comment I400"));
    assert!(environment.contains("FIXTURE_USER_SETTING='original-user-setting'"));
    let settings: serde_json::Value =
        serde_json::from_slice(&fs::read(root.join("home/.gemini/settings.json")).unwrap())
            .unwrap();
    assert_eq!(settings["unknown"]["keep"], "original-user-setting");
    assert_eq!(
        settings["security"]["auth"]["selectedType"],
        "gemini-api-key"
    );
    assert_eq!(
        settings["tools"]["core"],
        serde_json::json!(["activate_skill"])
    );
    assert!(!root.join("home/.agents/skills").exists());
    assert!(
        fs::read_to_string(root.join("home/.gemini/GEMINI.md"))
            .unwrap()
            .contains("Original user prompt I400")
    );
    // 两个配置文件分别恢复，不能只检查密文存在或仅验证一个文件。
    let mut decrypted_source_list = Vec::new();
    for (source_id, original) in [
        ("gemini_cli.config", &original_config),
        ("gemini_cli.auth_settings", &original_auth),
    ] {
        let (backup_path, reference_json, envelope_hash): (String, String, String) = database.connection.lock().unwrap().query_row("SELECT backup_path,keychain_ref_json,content_hash FROM backup_records WHERE tool_id='gemini_cli' AND source_path_id=?1 AND backup_type='tool_first_write'", [source_id], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?))).unwrap();
        let envelope = fs::read(paths.config_dir.join(&backup_path)).unwrap();
        assert_eq!(filesystem::sha256_bytes(&envelope), envelope_hash);
        assert!(
            !envelope
                .windows(original.len())
                .any(|window| window == original)
        );
        let reference: CredentialRef = serde_json::from_str(&reference_json).unwrap();
        let restored = backup::decrypt_with_keychain(&store, &reference, &envelope).unwrap();
        assert!(restored.content.bytes() == original);
        decrypted_source_list.push(source_id);
    }
    drop(database);
    let reference_list = store.0.lock().unwrap().clone();
    assert!(!reference_list.is_empty());
    for reference in &reference_list {
        SystemCredentialStore.delete(reference).unwrap();
        assert!(SystemCredentialStore.get(reference).unwrap().is_none());
    }
    fs::write(root.join("backend-report.json"), serde_json::to_vec_pretty(&serde_json::json!({"phaseList":["enabled","updated","rolled_back","disabled","reenabled"],"skillId":skill_id,"providerId":provider.provider_id,"mcpId":mcp.mcp_id,"sqlResumeOperationId":operation_id,"sqlRollbackOperationId":deletion_id,"keychainCleanedCount":reference_list.len(),"pendingCount":0,"originalConfigDecrypted":true,"decryptedSourceList":decrypted_source_list,"productionAuthorization":true,"unmanagedSettingsPreserved":true,"nativeAliasRootAbsent":true,"postPreviewExternalChangeRejected":true})).unwrap()).unwrap();
}
