use super::*;
use crate::{
    application::backup_service::BackupService,
    application::project_projection_service::{
        ProjectProjectedFile, ProjectProjectionInput, ProjectProjectionPathInput,
        ProjectProjectionResult, ProjectProjectionService,
    },
    domain::{
        backup::ToolRestorePointPlan, credential::CredentialRef, prompt_sync::PromptSyncManifest,
    },
    platform::{filesystem::sha256_bytes, lock},
    repository::ProjectApplyPlan,
};
use rusqlite::params;

const PROVIDER_KEY: &[u8] = b"isolated-project-provider-secret";
const CODEX_CONFIG: &[u8] =
    include_bytes!("../../../tests/fixtures/codex/0.162.1/config-before.toml");
const GEMINI_AUTH: &[u8] = br#"{"security":{"auth":{"selectedType":"oauth-personal"},"folderTrust":{"enabled":false}},"mcpServers":{"mine":{"command":"keep"}},"unknown":[1,true,null]}"#;
const USER_PROMPT: &[u8] = b"# User instructions\r\nKeep these bytes.\r\n";

#[cfg(windows)]
mod native_claude;
#[cfg(windows)]
mod native_codex;
#[cfg(windows)]
mod native_gemini;
#[cfg(windows)]
mod native_support;
mod publication;
mod recovery;
#[cfg(windows)]
mod skills;

struct ProjectionFixture {
    root: TestRoot,
    database: Database,
    store: MemoryCredentialStore,
    tool_id: ToolId,
    mcp_id: Uuid,
    prompt_id: Uuid,
}

impl ProjectionFixture {
    fn new(tool_id: ToolId) -> Self {
        let root = TestRoot::new();
        let database = Database::open(&root.paths).unwrap();
        let mut request = create_request("项目原生投影");
        request.patch.auth_type = AuthType::ApiKey;
        request.patch.protocol = match tool_id {
            ToolId::ClaudeCode => Protocol::AnthropicMessages,
            ToolId::GeminiCli => Protocol::GeminiNative,
            _ => Protocol::OpenaiResponses,
        };
        let provider = ProviderService::save(&database, &request).unwrap();
        let reference = CredentialRef {
            service: "agent-dock".into(),
            account: format!(
                "provider/{}/api_key/{}",
                provider.provider_id,
                Uuid::new_v4()
            ),
        };
        let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
        store
            .set(&reference, &SecretValue::new(PROVIDER_KEY.to_vec()))
            .unwrap();
        let mcp_id = Uuid::from_u128(0x22222222222242228222222222222222);
        let prompt_id = Uuid::from_u128(0x33333333333343338333333333333333);
        let prompt_name = match tool_id {
            ToolId::ClaudeCode => "CLAUDE.md",
            ToolId::GeminiCli => "GEMINI.md",
            _ => "AGENTS.md",
        };
        database.transaction(|transaction| {
            transaction.execute("INSERT INTO tool_bindings(tool_id,mode,current_provider_id,revision,updated_at) VALUES(?1,'direct',?2,1,0)", params![tool_id.as_str(), provider.provider_id.to_string()])?;
            transaction.execute("INSERT INTO tool_provider_bindings(tool_id,provider_id,model_mapping_json,revision,updated_at) VALUES(?1,?2,'{\"default\":\"model-a\"}',1,0)", params![tool_id.as_str(), provider.provider_id.to_string()])?;
            transaction.execute("INSERT INTO provider_credentials(provider_id,credential_kind,slot,keychain_service,keychain_account,updated_at) VALUES(?1,'api_key','',?2,?3,0)", params![provider.provider_id.to_string(), reference.service, reference.account])?;
            transaction.execute("INSERT INTO mcp_servers(id,name,config_json,revision,created_at,updated_at) VALUES(?1,'项目 MCP','{\"command\":\"npx\",\"argumentList\":[\"-y\",\"fixture-mcp\"],\"url\":null}',1,0,0)", [mcp_id.to_string()])?;
            transaction.execute("INSERT INTO mcp_bindings(mcp_id,tool_id,enabled,revision) VALUES(?1,?2,1,1)", params![mcp_id.to_string(), tool_id.as_str()])?;
            transaction.execute("INSERT INTO prompts(id,name,prompt_type,content,revision,created_at,updated_at) VALUES(?1,'项目指令','project','Use the project instructions.',1,0,0)", [prompt_id.to_string()])?;
            transaction.execute("INSERT INTO prompt_bindings(prompt_id,tool_id,target_path,enabled,sort_order,revision) VALUES(?1,?2,?3,1,20,1)", params![prompt_id.to_string(), tool_id.as_str(), prompt_name])?;
            Ok(())
        }).unwrap();
        let fixture = Self {
            root,
            database,
            store,
            tool_id,
            mcp_id,
            prompt_id,
        };
        for input in fixture.inputs() {
            fs::write(&input.file_path, input.original.bytes()).unwrap();
        }
        fixture
    }

    fn snapshot(&self) -> ProjectSnapshot {
        ProjectService::capture(&self.database, &[self.tool_id.clone()]).unwrap()
    }

    fn prepare(&self, snapshot: ProjectSnapshot) -> ProjectApplyPlan {
        let project = ProjectService::save(
            &self.database,
            &ProjectSaveRequest {
                operation_id: Uuid::new_v4(),
                project_id: None,
                expected_revision: 0,
                name: "原生投影快照".into(),
                directory_id: format!("projects/{}", Uuid::new_v4()),
                snapshot,
                confirm: true,
            },
        )
        .unwrap();
        ProjectService::prepare_apply(
            &self.database,
            &ProjectApplyRequest {
                operation_id: Uuid::new_v4(),
                project_id: project.project_id,
                snapshot_id: project.snapshot_id,
                expected_project_revision: None,
                expected_current_state_hash: None,
                resolution_list: Vec::new(),
                conflict_policy: ProjectConflictPolicy::ReplaceLocal,
                confirm: true,
            },
        )
        .unwrap()
    }

    fn inputs(&self) -> Vec<ProjectProjectionInput> {
        let contract = contract::catalog()
            .unwrap()
            .into_iter()
            .find(|item| item.tool_id == self.tool_id)
            .unwrap();
        let file_list: Vec<(&str, &str, &[u8])> = match self.tool_id {
            ToolId::Codex => vec![
                ("codex.config", "config.toml", CODEX_CONFIG),
                ("codex.prompt_user", "AGENTS.md", USER_PROMPT),
            ],
            ToolId::GeminiCli => vec![
                (
                    "gemini_cli.config",
                    ".env",
                    b"# User env\r\nKEEP=untouched\r\nGEMINI_MODEL=old-model\r\n",
                ),
                ("gemini_cli.auth_settings", "settings.json", GEMINI_AUTH),
                ("gemini_cli.prompt_user", "GEMINI.md", USER_PROMPT),
            ],
            _ => vec![
                (
                    "claude_code.config",
                    "settings.json",
                    br#"{"env":{"KEEP":"untouched"},"permissions":{"allow":["Read"]}}"#,
                ),
                (
                    "claude_code.mcp_user",
                    ".claude.json",
                    br#"{"mcpServers":{"mine":{"command":"keep"}},"unknown":[true,null]}"#,
                ),
                ("claude_code.prompt_user", "CLAUDE.md", USER_PROMPT),
            ],
        };
        file_list
            .into_iter()
            .map(|(path_id, name, bytes)| ProjectProjectionInput {
                tool_id: self.tool_id.clone(),
                path_id: path_id.into(),
                file_path: lock::normalize_target_path(&self.root.root.join(name)).unwrap(),
                original: SecretValue::new(bytes.to_vec()),
                before_exists: true,
                contract_version: contract.contract_version,
                observed_version: contract.verified_versions[0].clone(),
                cli_revision: Some(4),
            })
            .collect()
    }

    fn compose(
        &self,
        plan: &ProjectApplyPlan,
        input_list: Vec<ProjectProjectionInput>,
    ) -> Result<ProjectProjectionResult, CommandError> {
        ProjectService::compose_projection(&self.database, &self.store, plan, input_list)
    }

    fn state(&self) -> serde_json::Value {
        let connection = self.database.connection.lock().unwrap();
        let operation_list: Vec<(String, String)> = connection
            .prepare("SELECT operation_id,cursor_json FROM operations ORDER BY operation_id")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        let pending_count: u64 = connection
            .query_row("SELECT COUNT(*) FROM pending_operations", [], |row| {
                row.get(0)
            })
            .unwrap();
        drop(connection);
        let file_list: Vec<_> = self
            .inputs()
            .iter()
            .map(|input| {
                (
                    input.path_id.clone(),
                    sha256_bytes(&fs::read(&input.file_path).unwrap()),
                )
            })
            .collect();
        serde_json::json!({"operations":operation_list,"pending":pending_count,"bindings":self.snapshot(),"files":file_list})
    }

    fn record_ownership(&self, file_list: &[ProjectProjectedFile]) {
        for file in file_list {
            for receipt in &file.ownership_list {
                let receipt: serde_json::Value = serde_json::from_slice(receipt.bytes()).unwrap();
                let (kind, cursor) = if file.plan.path_id.ends_with("prompt_user") {
                    (
                        "prompt_sync",
                        serde_json::json!({"targetState":{"manifest":receipt}}),
                    )
                } else {
                    (
                        "mcp_sync",
                        serde_json::json!({"targetState":{"ownershipList":[receipt]}}),
                    )
                };
                self.record(kind, &cursor);
            }
        }
    }

    fn record(&self, kind: &str, cursor: &serde_json::Value) {
        self.database.connection.lock().unwrap().execute("INSERT INTO operations(operation_id,operation_kind,owner_kind,owner_id,status,phase,cursor_json,created_at,updated_at,completed_at) VALUES(?1,?2,'tool',?3,'committed','completed',?4,0,0,0)", params![Uuid::new_v4().to_string(),kind,self.tool_id.as_str(),cursor.to_string()]).unwrap();
    }

    fn publish(
        &self,
        plan: &ProjectApplyPlan,
        projection: &ProjectProjectionResult,
        backup_guard: &std::sync::MutexGuard<'_, ()>,
    ) {
        for file in &projection.file_list {
            for kind in [
                crate::domain::backup::ToolRestorePointKind::ToolFirstWrite,
                crate::domain::backup::ToolRestorePointKind::OperationRollback,
            ] {
                let restore = ToolRestorePointPlan::new(
                    plan.operation_id(),
                    file.plan.tool_id.clone(),
                    file.plan.path_id.clone(),
                    kind,
                );
                BackupService::capture_tool_file_under_lock(
                    &self.database,
                    &self.root.paths,
                    &self.store,
                    &restore,
                    std::path::Path::new(&file.plan.file_path),
                    backup_guard,
                )
                .unwrap();
            }
        }
        self.database
            .set_config_pending_phase(plan.operation_id(), "publishing")
            .unwrap();
        for file in &projection.file_list {
            let publish = crate::platform::filesystem::FilePublishPlan::new(
                std::path::Path::new(&file.plan.file_path),
                Some(&file.plan.before_hash),
                &file.plan.after_hash,
                plan.operation_id(),
            )
            .unwrap();
            publish.prepare(file.content.bytes()).unwrap();
            self.database
                .set_config_file_phase(plan.operation_id(), &file.plan.file_path, "staged")
                .unwrap();
            publish.publish().unwrap();
            self.database
                .mark_config_file_published(
                    plan.operation_id(),
                    &file.plan.file_path,
                    &file.plan.after_hash,
                )
                .unwrap();
        }
        self.database
            .set_config_pending_phase(plan.operation_id(), "files_published")
            .unwrap();
    }

    fn assert_rejected(
        &self,
        plan: &ProjectApplyPlan,
        input_list: Vec<ProjectProjectionInput>,
        code: ErrorCode,
    ) {
        let before = self.state();
        let error = match self.compose(plan, input_list) {
            Ok(_) => panic!("非法组合不能成功"),
            Err(error) => error,
        };
        assert_eq!(
            std::mem::discriminant(&error.code),
            std::mem::discriminant(&code),
            "实际 {:?}，预期 {:?}：{}",
            error.code,
            code,
            error.message
        );
        assert!(
            !error
                .message
                .contains(std::str::from_utf8(PROVIDER_KEY).unwrap())
        );
        assert_eq!(before, self.state());
    }
}

fn projected_inputs(file_list: &[ProjectProjectedFile]) -> Vec<ProjectProjectionInput> {
    file_list
        .iter()
        .map(|file| ProjectProjectionInput {
            tool_id: file.plan.tool_id.clone(),
            path_id: file.plan.path_id.clone(),
            file_path: file.plan.file_path.clone(),
            original: SecretValue::new(file.content.bytes().to_vec()),
            before_exists: file.before_exists,
            contract_version: file.plan.contract_version,
            observed_version: file.plan.observed_version.clone(),
            cli_revision: file.plan.cli_revision,
        })
        .collect()
}

#[test]
fn project_projection_rejects_invalid_prompt_sources_and_item_budgets() {
    for kind in ["empty", "global_disabled", "oversized", "too_many"] {
        let fixture = ProjectionFixture::new(ToolId::Codex);
        let connection = fixture.database.connection.lock().unwrap();
        match kind {
            "empty" => {
                connection
                    .execute("UPDATE prompts SET content=''", [])
                    .unwrap();
            }
            "global_disabled" => {
                connection
                    .execute("UPDATE prompts SET enabled=0", [])
                    .unwrap();
            }
            "oversized" => {
                connection
                    .execute(
                        "UPDATE prompts SET content=?1",
                        ["a".repeat(1024 * 1024 + 1)],
                    )
                    .unwrap();
            }
            _ => {
                for _ in 0..200 {
                    let id = Uuid::new_v4().to_string();
                    connection.execute("INSERT INTO prompts(id,name,prompt_type,content,created_at,updated_at) VALUES(?1,'额外指令','project','body',0,0)", [&id]).unwrap();
                    connection.execute("INSERT INTO prompt_bindings(prompt_id,tool_id,target_path,enabled,sort_order) VALUES(?1,'codex','AGENTS.md',1,0)", [&id]).unwrap();
                }
            }
        }
        drop(connection);
        let code = match kind {
            "global_disabled" => ErrorCode::Conflict,
            "oversized" => ErrorCode::BodyTooLarge,
            _ => ErrorCode::InvalidInput,
        };
        fixture.assert_rejected(&fixture.prepare(fixture.snapshot()), fixture.inputs(), code);
    }
}

#[test]
fn project_projection_validates_block_receipt_hashes_and_preserves_external_prompt_text() {
    for corrupt in [false, true] {
        let fixture = ProjectionFixture::new(ToolId::Codex);
        let mut first = fixture
            .compose(&fixture.prepare(fixture.snapshot()), fixture.inputs())
            .unwrap();
        if corrupt {
            let prompt = first
                .file_list
                .iter_mut()
                .find(|file| file.plan.path_id.ends_with("prompt_user"))
                .unwrap();
            let mut manifest: PromptSyncManifest =
                serde_json::from_slice(prompt.ownership_list[0].bytes()).unwrap();
            manifest.item_list[0].block_hash = "0".repeat(64);
            prompt.ownership_list[0] = SecretValue::new(serde_json::to_vec(&manifest).unwrap());
        }
        fixture.record_ownership(&first.file_list);
        fixture
            .database
            .connection
            .lock()
            .unwrap()
            .execute(
                "UPDATE prompts SET content='Updated project instructions.'",
                [],
            )
            .unwrap();
        let plan = fixture.prepare(fixture.snapshot());
        let mut input_list = projected_inputs(&first.file_list);
        let prompt_input = input_list
            .iter_mut()
            .find(|input| input.path_id.ends_with("prompt_user"))
            .unwrap();
        let mut original = prompt_input.original.bytes().to_vec();
        original.extend_from_slice(b"# External tail\r\n");
        prompt_input.original = SecretValue::new(original);
        if corrupt {
            fixture.assert_rejected(&plan, input_list, ErrorCode::Conflict);
        } else {
            let before = fixture.state();
            let result = fixture.compose(&plan, input_list).unwrap();
            let prompt = result
                .file_list
                .iter()
                .find(|file| file.plan.path_id.ends_with("prompt_user"))
                .unwrap();
            let expected_prefix = [USER_PROMPT, b"# External tail\r\n"].concat();
            assert!(prompt.content.bytes().starts_with(&expected_prefix));
            assert!(
                std::str::from_utf8(prompt.content.bytes())
                    .unwrap()
                    .contains("Updated project instructions.")
            );
            assert_eq!(before, fixture.state());
        }
    }
}

#[test]
fn project_projection_composes_real_two_tool_plan_and_registers_only_nonsecret_intent() {
    let mut fixture = ProjectionFixture::new(ToolId::Codex);
    let mut input_list = fixture.inputs();
    let mut request = create_request("第二工具 Provider");
    request.patch.protocol = Protocol::AnthropicMessages;
    request.patch.auth_type = AuthType::ApiKey;
    let provider = ProviderService::save(&fixture.database, &request).unwrap();
    let reference = CredentialRef {
        service: "agent-dock".into(),
        account: format!(
            "provider/{}/api_key/{}",
            provider.provider_id,
            Uuid::new_v4()
        ),
    };
    fixture
        .store
        .set(
            &reference,
            &SecretValue::new(b"second-tool-provider-secret".to_vec()),
        )
        .unwrap();
    fixture.database.transaction(|transaction| {
        transaction.execute("INSERT INTO tool_bindings(tool_id,mode,current_provider_id,revision,updated_at) VALUES('claude_code','direct',?1,1,0)", [provider.provider_id.to_string()])?;
        transaction.execute("INSERT INTO tool_provider_bindings(tool_id,provider_id,model_mapping_json,revision,updated_at) VALUES('claude_code',?1,'{\"default\":\"model-a\"}',1,0)", [provider.provider_id.to_string()])?;
        transaction.execute("INSERT INTO provider_credentials(provider_id,credential_kind,slot,keychain_service,keychain_account,updated_at) VALUES(?1,'api_key','',?2,?3,0)", params![provider.provider_id.to_string(),reference.service,reference.account])?;
        transaction.execute("INSERT INTO mcp_bindings(mcp_id,tool_id,enabled,revision) VALUES(?1,'claude_code',1,1)", [fixture.mcp_id.to_string()])?;
        transaction.execute("INSERT INTO prompt_bindings(prompt_id,tool_id,target_path,enabled,sort_order,revision) VALUES(?1,'claude_code','CLAUDE.md',1,20,1)", [fixture.prompt_id.to_string()])?;
        Ok(())
    }).unwrap();
    fixture.tool_id = ToolId::ClaudeCode;
    let second_inputs = fixture.inputs();
    for input in &second_inputs {
        fs::write(&input.file_path, input.original.bytes()).unwrap();
    }
    input_list.extend(second_inputs);
    let snapshot =
        ProjectService::capture(&fixture.database, &[ToolId::Codex, ToolId::ClaudeCode]).unwrap();
    let plan = fixture.prepare(snapshot.clone());
    let before = fixture.state();
    let result = fixture.compose(&plan, input_list).unwrap();
    assert_eq!(result.file_list.len(), 5);
    assert_eq!(before, fixture.state());
    for file in &result.file_list {
        assert_eq!(
            fs::read(&file.plan.file_path).unwrap(),
            file.original.bytes()
        );
    }
    let file_plan_list = result
        .file_list
        .iter()
        .map(|file| file.plan.clone())
        .collect::<Vec<_>>();
    ProjectService::register_publication(&fixture.database, &plan, &file_plan_list).unwrap();
    assert_eq!(
        serde_json::to_value(
            ProjectService::capture(&fixture.database, &[ToolId::Codex, ToolId::ClaudeCode])
                .unwrap()
        )
        .unwrap(),
        serde_json::to_value(snapshot).unwrap()
    );
    let operation_json_list: Vec<String> = fixture
        .database
        .connection
        .lock()
        .unwrap()
        .prepare("SELECT cursor_json FROM operations")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    for json in operation_json_list {
        assert!(!json.contains(std::str::from_utf8(PROVIDER_KEY).unwrap()));
        assert!(!json.contains("second-tool-provider-secret"));
        assert!(!json.contains("Use the project instructions."));
        assert!(!json.contains(&reference.account));
    }
    let credential_guard = fixture.database.credential_write_lock.lock().unwrap();
    let backup_guard = fixture.database.backup_write_lock.lock().unwrap();
    let lock_list: Vec<_> = result
        .file_list
        .iter()
        .map(|file| {
            lock::TargetLock::acquire_for_path(
                &fixture.root.paths.lock_dir,
                std::path::Path::new(&file.plan.file_path),
            )
            .unwrap()
        })
        .collect();
    fixture.publish(&plan, &result, &backup_guard);
    let completed = ProjectService::complete_publication(
        &fixture.database,
        &fixture.store,
        &plan,
        &result,
        &backup_guard,
        &credential_guard,
        &lock_list,
    )
    .unwrap();
    assert_eq!(completed.status, "committed");
    assert!(!completed.native_projection_pending);
    let snapshot_count: u64 = fixture
        .database
        .connection
        .lock()
        .unwrap()
        .query_row("SELECT COUNT(*) FROM tool_snapshots", [], |row| row.get(0))
        .unwrap();
    assert_eq!(snapshot_count, 5);
}

#[test]
fn project_publication_commits_files_bindings_snapshots_and_native_receipts_once() {
    for (tool_id, commit_failure) in [
        (ToolId::ClaudeCode, false),
        (ToolId::Codex, true),
        (ToolId::GeminiCli, false),
    ] {
        let fixture = ProjectionFixture::new(tool_id);
        let plan = fixture.prepare(fixture.snapshot());
        let projection = fixture.compose(&plan, fixture.inputs()).unwrap();
        let file_plan_list = projection
            .file_list
            .iter()
            .map(|file| file.plan.clone())
            .collect::<Vec<_>>();
        ProjectService::register_publication(&fixture.database, &plan, &file_plan_list).unwrap();

        let credential_guard = fixture.database.credential_write_lock.lock().unwrap();
        let backup_guard = fixture.database.backup_write_lock.lock().unwrap();
        let lock_list = projection
            .file_list
            .iter()
            .map(|file| {
                lock::TargetLock::acquire_for_path(
                    &fixture.root.paths.lock_dir,
                    std::path::Path::new(&file.plan.file_path),
                )
                .unwrap()
            })
            .collect::<Vec<_>>();
        fixture.publish(&plan, &projection, &backup_guard);
        let before_bindings = fixture.snapshot();
        let failure_sql = if commit_failure {
            "CREATE TABLE publication_commit_parent(id INTEGER PRIMARY KEY);CREATE TABLE publication_commit_failure(id INTEGER REFERENCES publication_commit_parent(id) DEFERRABLE INITIALLY DEFERRED);CREATE TRIGGER reject_project_completion AFTER UPDATE ON operations WHEN NEW.owner_kind='project' AND NEW.status='committed' BEGIN INSERT INTO publication_commit_failure(id) VALUES(1);END;"
        } else {
            "CREATE TRIGGER reject_project_completion BEFORE UPDATE ON operations WHEN NEW.owner_kind='project' AND NEW.status='committed' BEGIN SELECT RAISE(ABORT,'injected project commit failure'); END;"
        };
        fixture
            .database
            .connection
            .lock()
            .unwrap()
            .execute_batch(failure_sql)
            .unwrap();
        let error = ProjectService::complete_publication(
            &fixture.database,
            &fixture.store,
            &plan,
            &projection,
            &backup_guard,
            &credential_guard,
            &lock_list,
        )
        .unwrap_err();
        if commit_failure {
            assert!(matches!(error.code, ErrorCode::DatabaseCommitFailed));
        }
        assert_eq!(
            serde_json::to_value(fixture.snapshot()).unwrap(),
            serde_json::to_value(before_bindings).unwrap()
        );
        let (pending_count, snapshot_count): (u64, u64) = fixture.database.connection.lock().unwrap().query_row(
        "SELECT (SELECT COUNT(*) FROM pending_operations WHERE operation_id=?1),(SELECT COUNT(*) FROM tool_snapshots WHERE tool_id=?2)",
        rusqlite::params![plan.operation_id().to_string(), fixture.tool_id.as_str()],
        |row| Ok((row.get(0)?, row.get(1)?)),
    ).unwrap();
        assert_eq!(pending_count, 1);
        assert_eq!(snapshot_count, 0);
        fixture
            .database
            .connection
            .lock()
            .unwrap()
            .execute_batch("DROP TRIGGER reject_project_completion")
            .unwrap();
        let completed = ProjectService::complete_publication(
            &fixture.database,
            &fixture.store,
            &plan,
            &projection,
            &backup_guard,
            &credential_guard,
            &lock_list,
        )
        .unwrap();
        assert_eq!(completed.status, "committed");
        assert!(!completed.native_projection_pending);

        let replay = ProjectService::complete_publication(
            &fixture.database,
            &fixture.store,
            &plan,
            &projection,
            &backup_guard,
            &credential_guard,
            &lock_list,
        )
        .unwrap();
        assert_eq!(replay.status, "committed");
        let connection = fixture.database.connection.lock().unwrap();
        let (operation_count, pending_count, result_count): (u64, u64, u64) = connection.query_row(
        "SELECT (SELECT COUNT(*) FROM operations WHERE operation_id=?1),(SELECT COUNT(*) FROM pending_operations WHERE operation_id=?1),(SELECT COUNT(*) FROM config_operation_results WHERE operation_id=?1)",
        [plan.operation_id().to_string()], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?)),
    ).unwrap();
        assert_eq!((operation_count, pending_count, result_count), (1, 0, 1));
        let revision: Option<u64> = connection
            .query_row(
                "SELECT revision FROM config_operation_results WHERE operation_id=?1",
                [plan.operation_id().to_string()],
                |row| row.get(0),
            )
            .unwrap();
        assert!(revision.is_none());
        let (mcp_count, prompt_count): (u64, u64) = connection.query_row(
        "SELECT json_array_length(json_extract(cursor_json,'$.projectNativeReceipts.mcpOwnershipList')),json_array_length(json_extract(cursor_json,'$.projectNativeReceipts.promptManifestList')) FROM operations WHERE operation_id=?1",
        [plan.operation_id().to_string()], |row| Ok((row.get(0)?,row.get(1)?)),
    ).unwrap();
        assert_eq!((mcp_count, prompt_count), (1, 1));
        drop(connection);

        for file in &projection.file_list {
            assert_eq!(
                sha256_bytes(&fs::read(&file.plan.file_path).unwrap()),
                file.plan.after_hash
            );
        }
        let mcp_path = &projection
            .file_list
            .iter()
            .find(|file| {
                !file.ownership_list.is_empty() && !file.plan.path_id.ends_with("prompt_user")
            })
            .unwrap()
            .plan
            .file_path;
        let receipt = fixture
            .database
            .mcp_tool_ownership(fixture.mcp_id, &fixture.tool_id, mcp_path)
            .unwrap()
            .unwrap();
        assert!(receipt.source.enabled);
        let prompt = crate::domain::prompt_sync::PromptSyncSelection {
            tool_id: fixture.tool_id.clone(),
            target_path: match fixture.tool_id {
                ToolId::ClaudeCode => "CLAUDE.md",
                ToolId::Codex => "AGENTS.md",
                _ => "GEMINI.md",
            }
            .into(),
        };
        let prompt_path = &projection
            .file_list
            .iter()
            .find(|file| file.plan.path_id.ends_with("prompt_user"))
            .unwrap()
            .plan
            .file_path;
        assert_eq!(
            fixture
                .database
                .prompt_sync_manifest(&prompt, prompt_path)
                .unwrap()
                .unwrap()
                .item_list
                .len(),
            1
        );
        let receipt_json = fixture
            .database
            .connection
            .lock()
            .unwrap()
            .query_row(
                "SELECT cursor_json FROM operations WHERE operation_id=?1",
                [plan.operation_id().to_string()],
                |row| row.get::<_, String>(0),
            )
            .unwrap();
        assert!(!receipt_json.contains(std::str::from_utf8(PROVIDER_KEY).unwrap()));
        assert!(!receipt_json.contains("Use the project instructions."));

        let next_plan = fixture.prepare(fixture.snapshot());
        let input_list = projection
            .file_list
            .iter()
            .map(|file| ProjectProjectionInput {
                tool_id: file.plan.tool_id.clone(),
                path_id: file.plan.path_id.clone(),
                file_path: file.plan.file_path.clone(),
                original: SecretValue::new(fs::read(&file.plan.file_path).unwrap()),
                before_exists: file.before_exists,
                contract_version: file.plan.contract_version,
                observed_version: file.plan.observed_version.clone(),
                cli_revision: file.plan.cli_revision,
            })
            .collect();
        // 完成后释放锁，再用已提交归属检查下一次投影。
        drop(backup_guard);
        drop(credential_guard);
        let next_projection = fixture.compose(&next_plan, input_list).unwrap();
        for (previous, next) in projection.file_list.iter().zip(&next_projection.file_list) {
            assert_eq!(previous.content.bytes(), next.content.bytes());
        }
        let credential_guard = fixture.database.credential_write_lock.lock().unwrap();
        let backup_guard = fixture.database.backup_write_lock.lock().unwrap();

        // 后续单工具提交覆盖项目归属，旧完成重放不能改写后续状态。
        let mut disabled = receipt;
        disabled.source.enabled = false;
        fixture.record(
            "mcp_sync",
            &serde_json::json!({"targetState":{"ownershipList":[disabled]}}),
        );
        fixture.record("prompt_sync", &serde_json::json!({"targetState":{"manifest":{"toolId":fixture.tool_id,"filePath":prompt_path,"regionHash":null,"itemList":[]}}}));
        assert!(
            !fixture
                .database
                .mcp_tool_ownership(fixture.mcp_id, &fixture.tool_id, mcp_path)
                .unwrap()
                .unwrap()
                .source
                .enabled
        );
        assert!(
            fixture
                .database
                .prompt_sync_manifest(&prompt, prompt_path)
                .unwrap()
                .unwrap()
                .item_list
                .is_empty()
        );
        let before_replay = fixture.state();
        ProjectService::complete_publication(
            &fixture.database,
            &fixture.store,
            &plan,
            &projection,
            &backup_guard,
            &credential_guard,
            &[],
        )
        .unwrap();
        assert_eq!(fixture.state(), before_replay);
    }
}

#[test]
fn project_publication_rejects_drift_missing_evidence_and_restart_without_losing_pending() {
    for scenario in [
        "locks",
        "source",
        "credential",
        "target",
        "ownership",
        "body",
        "unpublished",
        "rollback",
        "first",
        "restart",
        "receipt_budget",
    ] {
        let fixture = ProjectionFixture::new(ToolId::ClaudeCode);
        let mut snapshot = fixture.snapshot();
        // 让成功提交确实需要改变资源绑定，而非只验证无变化快照。
        snapshot.tool_list[0]
            .resource_snapshot_list
            .iter_mut()
            .find(|item| item.resource_id == fixture.prompt_id)
            .unwrap()
            .enabled = false;
        let plan = fixture.prepare(snapshot);
        let mut projection = fixture.compose(&plan, fixture.inputs()).unwrap();
        let file_plan_list: Vec<_> = projection
            .file_list
            .iter()
            .map(|file| file.plan.clone())
            .collect();
        ProjectService::register_publication(&fixture.database, &plan, &file_plan_list).unwrap();
        let credential_guard = fixture.database.credential_write_lock.lock().unwrap();
        let backup_guard = fixture.database.backup_write_lock.lock().unwrap();
        let lock_list: Vec<_> = projection
            .file_list
            .iter()
            .map(|file| {
                lock::TargetLock::acquire_for_path(
                    &fixture.root.paths.lock_dir,
                    std::path::Path::new(&file.plan.file_path),
                )
                .unwrap()
            })
            .collect();
        fixture.publish(&plan, &projection, &backup_guard);
        match scenario {
            "source" => {
                fixture
                    .database
                    .connection
                    .lock()
                    .unwrap()
                    .execute("UPDATE prompts SET content='External source change'", [])
                    .unwrap();
            }
            "credential" => {
                let reference = fixture.database.connection.lock().unwrap().query_row("SELECT keychain_service,keychain_account FROM provider_credentials LIMIT 1", [], |row| Ok(CredentialRef { service: row.get(0)?, account: row.get(1)? })).unwrap();
                fixture
                    .store
                    .set(
                        &reference,
                        &SecretValue::new(b"rotated-provider-secret".to_vec()),
                    )
                    .unwrap();
            }
            "target" => fs::write(
                &projection.file_list[0].plan.file_path,
                b"External file change",
            )
            .unwrap(),
            "ownership" => {
                let file = projection
                    .file_list
                    .iter_mut()
                    .find(|file| !file.ownership_list.is_empty())
                    .unwrap();
                file.ownership_list[0] = SecretValue::new(b"{}".to_vec());
            }
            "body" => {
                projection.file_list[0].content = SecretValue::new(b"Tampered content".to_vec())
            }
            "unpublished" => {
                fixture
                    .database
                    .connection
                    .lock()
                    .unwrap()
                    .execute(
                        "UPDATE pending_operation_files SET phase='staged' WHERE operation_id=?1",
                        [plan.operation_id().to_string()],
                    )
                    .unwrap();
            }
            "rollback" => {
                fixture.database.connection.lock().unwrap().execute("UPDATE backup_records SET verified_at=NULL WHERE operation_id=?1 AND backup_type='operation_rollback'", [plan.operation_id().to_string()]).unwrap();
            }
            "first" => {
                fixture.database.connection.lock().unwrap().execute("UPDATE backup_records SET verified_at=NULL WHERE operation_id=?1 AND backup_type='tool_first_write'", [plan.operation_id().to_string()]).unwrap();
            }
            "restart" => {
                fixture.database.connection.lock().unwrap().execute("UPDATE operations SET status='recovery_required',phase='recovery_required' WHERE operation_id=?1", [plan.operation_id().to_string()]).unwrap();
            }
            "receipt_budget" => {
                // 事务中的其他更新不能把超预算收据带入完成状态。
                fixture.database.connection.lock().unwrap().execute_batch("CREATE TRIGGER enlarge_project_receipt AFTER UPDATE ON tool_bindings BEGIN UPDATE operations SET cursor_json=json_set(cursor_json,'$.padding',replace(hex(zeroblob(16777216)),'00','x')) WHERE owner_kind='project' AND status='running'; END;").unwrap();
            }
            _ => {}
        }
        let before = fixture.state();
        let error = ProjectService::complete_publication(
            &fixture.database,
            &fixture.store,
            &plan,
            &projection,
            &backup_guard,
            &credential_guard,
            if scenario == "locks" { &[] } else { &lock_list },
        )
        .unwrap_err();
        assert!(
            !error
                .message
                .contains(std::str::from_utf8(PROVIDER_KEY).unwrap()),
            "{scenario}"
        );
        assert_eq!(fixture.state(), before, "{scenario}");
        let count: u64 = fixture
            .database
            .connection
            .lock()
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM config_operation_results WHERE operation_id=?1",
                [plan.operation_id().to_string()],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 0, "{scenario}");
    }
}

#[test]
fn project_publication_commits_removal_tombstones_for_omitted_and_orphaned_resources() {
    let fixture = ProjectionFixture::new(ToolId::Codex);
    let initial_plan = fixture.prepare(fixture.snapshot());
    let initial = fixture.compose(&initial_plan, fixture.inputs()).unwrap();
    fixture.record_ownership(&initial.file_list);
    for file in &initial.file_list {
        fs::write(&file.plan.file_path, file.content.bytes()).unwrap();
    }
    let mut snapshot = fixture.snapshot();
    snapshot.tool_list[0].resource_snapshot_list.clear();
    // 原生节点仍受旧收据管理，但内部 MCP 绑定已不存在。
    fixture
        .database
        .connection
        .lock()
        .unwrap()
        .execute(
            "DELETE FROM mcp_bindings WHERE mcp_id=?1",
            [fixture.mcp_id.to_string()],
        )
        .unwrap();
    let plan = fixture.prepare(snapshot);
    let mut input_list = fixture.inputs();
    for input in &mut input_list {
        input.original = SecretValue::new(fs::read(&input.file_path).unwrap());
    }
    let projection = fixture.compose(&plan, input_list).unwrap();
    let file_plan_list: Vec<_> = projection
        .file_list
        .iter()
        .map(|file| file.plan.clone())
        .collect();
    ProjectService::register_publication(&fixture.database, &plan, &file_plan_list).unwrap();
    let credential_guard = fixture.database.credential_write_lock.lock().unwrap();
    let backup_guard = fixture.database.backup_write_lock.lock().unwrap();
    let lock_list: Vec<_> = projection
        .file_list
        .iter()
        .map(|file| {
            lock::TargetLock::acquire_for_path(
                &fixture.root.paths.lock_dir,
                std::path::Path::new(&file.plan.file_path),
            )
            .unwrap()
        })
        .collect();
    fixture.publish(&plan, &projection, &backup_guard);
    ProjectService::complete_publication(
        &fixture.database,
        &fixture.store,
        &plan,
        &projection,
        &backup_guard,
        &credential_guard,
        &lock_list,
    )
    .unwrap();
    let config = projection
        .file_list
        .iter()
        .find(|file| file.plan.path_id == "codex.config")
        .unwrap();
    let ownership = fixture
        .database
        .mcp_tool_ownership(fixture.mcp_id, &fixture.tool_id, &config.plan.file_path)
        .unwrap()
        .unwrap();
    assert!(!ownership.source.enabled);
    assert!(
        !std::str::from_utf8(config.content.bytes())
            .unwrap()
            .contains(&fixture.mcp_id.to_string())
    );
    let prompt = projection
        .file_list
        .iter()
        .find(|file| file.plan.path_id.ends_with("prompt_user"))
        .unwrap();
    let selection = crate::domain::prompt_sync::PromptSyncSelection {
        tool_id: fixture.tool_id.clone(),
        target_path: "AGENTS.md".into(),
    };
    assert!(
        fixture
            .database
            .prompt_sync_manifest(&selection, &prompt.plan.file_path)
            .unwrap()
            .unwrap()
            .item_list
            .is_empty()
    );
    assert_eq!(prompt.content.bytes(), USER_PROMPT);
    fixture
        .database
        .delete_mcp(Uuid::new_v4(), fixture.mcp_id, 1, true)
        .unwrap();
    assert!(
        !fixture.snapshot().tool_list[0]
            .resource_snapshot_list
            .iter()
            .any(|item| item.enabled)
    );
}

#[test]
fn project_pending_blocks_mcp_deletion_until_publication_or_rollback() {
    let fixture = ProjectionFixture::new(ToolId::ClaudeCode);
    let plan = fixture.prepare(fixture.snapshot());
    let projection = fixture.compose(&plan, fixture.inputs()).unwrap();
    let file_plan_list: Vec<_> = projection
        .file_list
        .iter()
        .map(|file| file.plan.clone())
        .collect();
    ProjectService::register_publication(&fixture.database, &plan, &file_plan_list).unwrap();
    let before = fixture.state();
    let error = fixture
        .database
        .delete_mcp(Uuid::new_v4(), fixture.mcp_id, 1, true)
        .unwrap_err();
    assert!(matches!(error.code, ErrorCode::RecoveryRequired));
    assert_eq!(fixture.state(), before);
    fixture
        .database
        .transaction(|transaction| {
            Database::ensure_mcp_has_no_native_projection(transaction, fixture.mcp_id)
        })
        .unwrap_err();
}

#[test]
fn project_projection_checks_snapshot_hashes_and_native_parser_errors_without_publishing() {
    for kind in [
        "snapshot_drift",
        "snapshot_corrupt",
        "snapshot_cross_path",
        "duplicate_json",
        "invalid_toml",
        "blocked_auth",
    ] {
        let fixture = ProjectionFixture::new(if kind == "duplicate_json" {
            ToolId::GeminiCli
        } else {
            ToolId::Codex
        });
        let mut input_list = fixture.inputs();
        if kind.starts_with("snapshot") {
            fixture.database.connection.lock().unwrap().execute("INSERT INTO tool_snapshots(tool_id,file_path,file_hash,desired_hash,projection_version,sync_status) VALUES(?1,?2,?3,?4,'1','synced')", params![fixture.tool_id.as_str(),input_list[0].file_path,if kind == "snapshot_corrupt" {"invalid".into()} else {"0".repeat(64)},sha256_bytes(input_list[0].original.bytes())]).unwrap();
            if kind == "snapshot_cross_path" {
                fixture
                    .database
                    .connection
                    .lock()
                    .unwrap()
                    .execute(
                        "UPDATE tool_snapshots SET file_path=?1",
                        [
                            lock::normalize_target_path(&fixture.root.root.join("other.toml"))
                                .unwrap(),
                        ],
                    )
                    .unwrap();
            }
        }
        if kind == "duplicate_json" {
            input_list[1].original =
                SecretValue::new(br#"{"mcpServers":{},"mcpServers":{}}"#.to_vec());
        }
        if kind == "invalid_toml" {
            input_list[0].original = SecretValue::new(b"model = [".to_vec());
        }
        if kind == "blocked_auth" {
            let mut original = CODEX_CONFIG.to_vec();
            original.extend_from_slice(
                b"\n[model_providers.agent_dock.auth]\nprivate = 'never-print-this'\n",
            );
            input_list[0].original = SecretValue::new(original);
        }
        let code = match kind {
            "snapshot_drift" => ErrorCode::ExternalModified,
            "snapshot_corrupt" | "snapshot_cross_path" => ErrorCode::Conflict,
            "blocked_auth" => ErrorCode::UnsupportedVersion,
            _ => ErrorCode::ParseFailed,
        };
        fixture.assert_rejected(&fixture.prepare(fixture.snapshot()), input_list, code);
    }
}

#[test]
fn project_projection_refuses_unrecorded_or_ambiguous_provider_and_routed_modes() {
    for kind in [
        "unrecorded",
        "no_default",
        "multiple",
        "disabled",
        "routing",
        "aggregation",
        "no_provider",
    ] {
        let fixture = ProjectionFixture::new(ToolId::Codex);
        if matches!(kind, "routing" | "aggregation") {
            fixture
                .database
                .connection
                .lock()
                .unwrap()
                .execute("UPDATE tool_bindings SET mode=?1", [kind])
                .unwrap();
        }
        if kind == "no_provider" {
            fixture
                .database
                .connection
                .lock()
                .unwrap()
                .execute("UPDATE tool_bindings SET current_provider_id=NULL", [])
                .unwrap();
        }
        let mut snapshot = fixture.snapshot();
        let tool = &mut snapshot.tool_list[0];
        match kind {
            "unrecorded" => tool.provider_binding = None,
            "no_provider" => {
                tool.provider_id = None;
                tool.provider_revision = None;
                tool.provider_binding = None;
            }
            "routing" => tool.mode = ToolMode::Routing,
            "aggregation" => tool.mode = ToolMode::Aggregation,
            _ => {
                let binding = tool
                    .provider_binding
                    .as_mut()
                    .unwrap()
                    .configuration
                    .as_mut()
                    .unwrap();
                if kind == "disabled" {
                    binding.enabled = false;
                }
                if kind == "no_default" {
                    binding.model_mapping.remove("default");
                }
                if kind == "multiple" {
                    binding
                        .model_mapping
                        .insert("other".into(), "model-a".into());
                }
            }
        }
        fixture.assert_rejected(
            &fixture.prepare(snapshot),
            fixture.inputs(),
            ErrorCode::UnsupportedVersion,
        );
    }
}

#[test]
fn project_projection_refuses_skill_metadata_and_old_directory_ownership() {
    for kind in ["metadata", "ownership"] {
        let fixture = ProjectionFixture::new(ToolId::Codex);
        if kind == "metadata" {
            fixture.database.transaction(|transaction| {
                let skill_id = Uuid::new_v4().to_string();
                transaction.execute("INSERT INTO skills(id,name,install_path,created_at,updated_at) VALUES(?1,'目录资源','config/skills/example',0,0)", [&skill_id])?;
                transaction.execute("INSERT INTO skill_bindings(skill_id,tool_id,target_path) VALUES(?1,'codex','skills/example')", [&skill_id])?;
                Ok(())
            }).unwrap();
        } else {
            fixture.database.connection.lock().unwrap().execute("INSERT INTO operations(operation_id,operation_kind,owner_kind,owner_id,status,phase,cursor_json,created_at,updated_at,completed_at) VALUES(?1,'skill_sync','skill',?2,'committed','completed',?3,0,0,0)", params![Uuid::new_v4().to_string(),Uuid::new_v4().to_string(),serde_json::json!({"action":"skill_native_sync","plan":{"rootPath":"isolated/skills","request":{"preview":{"selection":{"toolId":"codex"}}}}}).to_string()]).unwrap();
        }
        fixture.assert_rejected(
            &fixture.prepare(fixture.snapshot()),
            fixture.inputs(),
            ErrorCode::UnsupportedVersion,
        );
    }
}

#[test]
fn project_projection_requires_complete_unique_file_set_and_consistent_cli_identity() {
    for kind in [
        "missing",
        "extra",
        "duplicate_identity",
        "same_target",
        "extra_tool",
        "version",
        "contract",
        "cli",
        "relative_path",
    ] {
        let fixture = ProjectionFixture::new(ToolId::GeminiCli);
        let plan = fixture.prepare(fixture.snapshot());
        let mut input_list = fixture.inputs();
        let code = match kind {
            "missing" => {
                input_list.pop();
                ErrorCode::Conflict
            }
            "extra" | "duplicate_identity" => {
                let mut extra = fixture.inputs().remove(0);
                extra.file_path =
                    lock::normalize_target_path(&fixture.root.root.join("extra.env")).unwrap();
                if kind == "extra" {
                    extra.path_id = "gemini_cli.extra".into();
                }
                input_list.push(extra);
                if kind == "extra" {
                    ErrorCode::Conflict
                } else {
                    ErrorCode::PathConflict
                }
            }
            "same_target" => {
                input_list[1].file_path = input_list[0].file_path.clone();
                ErrorCode::PathConflict
            }
            "extra_tool" => {
                input_list[0].tool_id = ToolId::ClaudeCode;
                ErrorCode::Conflict
            }
            "version" => {
                input_list[0].observed_version = "0.0.0".into();
                ErrorCode::UnsupportedVersion
            }
            "contract" => {
                input_list[0].contract_version += 1;
                ErrorCode::UnsupportedVersion
            }
            "cli" => {
                input_list[0].cli_revision = Some(5);
                ErrorCode::Conflict
            }
            _ => {
                input_list[0].file_path = "relative.env".into();
                ErrorCode::InvalidInput
            }
        };
        fixture.assert_rejected(&plan, input_list, code);
    }
}

#[test]
fn project_projection_detects_same_revision_source_drift_before_and_during_composition() {
    let fixture = ProjectionFixture::new(ToolId::Codex);
    let plan = fixture.prepare(fixture.snapshot());
    fixture
        .database
        .connection
        .lock()
        .unwrap()
        .execute("UPDATE prompts SET content='Changed without revision'", [])
        .unwrap();
    fixture.assert_rejected(&plan, fixture.inputs(), ErrorCode::Conflict);
    let plan = fixture.prepare(fixture.snapshot());
    struct ChangingStore<'a> {
        fixture: &'a ProjectionFixture,
        read_count: Mutex<u32>,
    }
    impl CredentialStore for ChangingStore<'_> {
        fn get(&self, reference: &CredentialRef) -> Result<Option<SecretValue>, CommandError> {
            let mut count = self.read_count.lock().unwrap();
            *count += 1;
            if *count == 2 {
                self.fixture
                    .database
                    .connection
                    .lock()
                    .unwrap()
                    .execute("UPDATE prompts SET content='Changed during projection'", [])
                    .unwrap();
            }
            self.fixture.store.get(reference)
        }
        fn set(&self, _: &CredentialRef, _: &SecretValue) -> Result<(), CommandError> {
            unreachable!()
        }
        fn delete(&self, _: &CredentialRef) -> Result<(), CommandError> {
            unreachable!()
        }
    }
    let store = ChangingStore {
        fixture: &fixture,
        read_count: Mutex::new(0),
    };
    let result =
        ProjectService::compose_projection(&fixture.database, &store, &plan, fixture.inputs());
    assert!(matches!(
        result,
        Err(CommandError {
            code: ErrorCode::Conflict,
            ..
        })
    ));
    assert!(
        fixture
            .database
            .config_pending_target_paths()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn project_projection_checks_nonsecret_sources_and_keychain_failures_without_scanning_injected_key()
{
    for kind in [
        "prompt_key",
        "prompt_auth",
        "mcp_key",
        "provider_key",
        "keychain_missing",
    ] {
        let fixture = ProjectionFixture::new(ToolId::Codex);
        match kind {
            "prompt_key" => {
                fixture
                    .database
                    .connection
                    .lock()
                    .unwrap()
                    .execute(
                        "UPDATE prompts SET content=?1",
                        [std::str::from_utf8(PROVIDER_KEY).unwrap()],
                    )
                    .unwrap();
            }
            "prompt_auth" => {
                fixture
                    .database
                    .connection
                    .lock()
                    .unwrap()
                    .execute(
                        "UPDATE prompts SET content='Authorization: Bearer unregistered-secret'",
                        [],
                    )
                    .unwrap();
            }
            "mcp_key" => {
                fixture.database.connection.lock().unwrap().execute("UPDATE mcp_servers SET config_json=?1", [serde_json::json!({"command":"npx","argumentList":["--api-key","unregistered-secret"],"url":null}).to_string()]).unwrap();
            }
            "provider_key" => {
                fixture
                    .database
                    .connection
                    .lock()
                    .unwrap()
                    .execute(
                        "UPDATE providers SET name=?1",
                        [std::str::from_utf8(PROVIDER_KEY).unwrap()],
                    )
                    .unwrap();
            }
            _ => fixture.store.0.lock().unwrap().clear(),
        }
        fixture.assert_rejected(
            &fixture.prepare(fixture.snapshot()),
            fixture.inputs(),
            if kind == "keychain_missing" {
                ErrorCode::KeychainUnavailable
            } else {
                ErrorCode::CredentialConflict
            },
        );
    }
}

#[test]
fn project_projection_stops_when_keychain_value_changes_during_generation() {
    let fixture = ProjectionFixture::new(ToolId::Codex);
    let plan = fixture.prepare(fixture.snapshot());
    struct RotatingStore<'a> {
        memory: &'a MemoryCredentialStore,
        read_count: Mutex<u32>,
    }
    impl CredentialStore for RotatingStore<'_> {
        fn get(&self, reference: &CredentialRef) -> Result<Option<SecretValue>, CommandError> {
            let mut count = self.read_count.lock().unwrap();
            *count += 1;
            if *count >= 3 {
                return Ok(Some(SecretValue::new(b"rotated-provider-secret".to_vec())));
            }
            self.memory.get(reference)
        }
        fn set(&self, _: &CredentialRef, _: &SecretValue) -> Result<(), CommandError> {
            unreachable!()
        }
        fn delete(&self, _: &CredentialRef) -> Result<(), CommandError> {
            unreachable!()
        }
    }
    let before = fixture.state();
    let store = RotatingStore {
        memory: &fixture.store,
        read_count: Mutex::new(0),
    };
    let result =
        ProjectService::compose_projection(&fixture.database, &store, &plan, fixture.inputs());
    assert!(matches!(
        result,
        Err(CommandError {
            code: ErrorCode::ExternalModified,
            ..
        })
    ));
    assert_eq!(before, fixture.state());
}

#[test]
fn project_projection_rejects_corrupt_and_cross_path_receipts() {
    for kind in [
        "bad_mcp",
        "bad_prompt",
        "cross_path",
        "disabled_owner",
        "bad_region_hash",
    ] {
        let fixture = ProjectionFixture::new(ToolId::Codex);
        let first = fixture
            .compose(&fixture.prepare(fixture.snapshot()), fixture.inputs())
            .unwrap();
        for file in &first.file_list {
            for receipt in &file.ownership_list {
                let mut receipt: serde_json::Value =
                    serde_json::from_slice(receipt.bytes()).unwrap();
                let is_prompt = file.plan.path_id.ends_with("prompt_user");
                if kind == "bad_mcp" && !is_prompt {
                    receipt["source"]["mcpId"] = serde_json::json!("invalid");
                }
                if kind == "bad_prompt" && is_prompt {
                    receipt["itemList"][0]["blockHash"] = serde_json::json!("invalid");
                }
                if kind == "cross_path" {
                    receipt["filePath"] = serde_json::json!("C:/unknown/target");
                }
                if kind == "bad_region_hash" && is_prompt {
                    receipt["regionHash"] = serde_json::json!("invalid");
                }
                if kind == "disabled_owner" && !is_prompt {
                    receipt["source"]["enabled"] = serde_json::json!(false);
                }
                let (kind, cursor) = if is_prompt {
                    (
                        "prompt_sync",
                        serde_json::json!({"targetState":{"manifest":receipt}}),
                    )
                } else {
                    (
                        "mcp_sync",
                        serde_json::json!({"targetState":{"ownershipList":[receipt]}}),
                    )
                };
                fixture.record(kind, &cursor);
            }
        }
        fixture.assert_rejected(
            &fixture.prepare(fixture.snapshot()),
            projected_inputs(&first.file_list),
            if kind == "disabled_owner" {
                ErrorCode::ExternalModified
            } else {
                ErrorCode::Conflict
            },
        );
    }
}

#[test]
fn project_projection_enforces_original_document_budget_before_parsing() {
    let fixture = ProjectionFixture::new(ToolId::Codex);
    let plan = fixture.prepare(fixture.snapshot());
    let mut input_list = fixture.inputs();
    input_list[0].original = SecretValue::new(vec![b' '; 64 * 1024 * 1024 + 1]);
    fixture.assert_rejected(&plan, input_list, ErrorCode::BodyTooLarge);
}

#[test]
fn project_projection_path_reader_uses_actual_file_and_rejects_stale_expected_hash() {
    let fixture = ProjectionFixture::new(ToolId::GeminiCli);
    let plan = fixture.prepare(fixture.snapshot());
    for stale in [false, true] {
        let before = fixture.state();
        let input_list = fixture
            .inputs()
            .into_iter()
            .map(|input| ProjectProjectionPathInput {
                tool_id: input.tool_id,
                path_id: input.path_id,
                file_path: input.file_path,
                expected_hash: Some(if stale {
                    "0".repeat(64)
                } else {
                    sha256_bytes(input.original.bytes())
                }),
                contract_version: input.contract_version,
                observed_version: input.observed_version,
                cli_revision: input.cli_revision,
            })
            .collect();
        let result = ProjectProjectionService::compose_from_paths(
            &fixture.database,
            &fixture.store,
            &plan,
            input_list,
        );
        if stale {
            assert!(matches!(
                result,
                Err(CommandError {
                    code: ErrorCode::ExternalModified,
                    ..
                })
            ));
        } else {
            assert_eq!(result.unwrap().file_list.len(), 3);
        }
        assert_eq!(before, fixture.state());
    }
}

#[test]
fn project_projection_composes_three_native_formats_and_shared_files_without_publishing() {
    for tool_id in [ToolId::Codex, ToolId::GeminiCli, ToolId::ClaudeCode] {
        let fixture = ProjectionFixture::new(tool_id.clone());
        let plan = fixture.prepare(fixture.snapshot());
        let before = fixture.state();
        let result = fixture.compose(&plan, fixture.inputs()).unwrap();
        assert_eq!(
            result.file_list.len(),
            if tool_id == ToolId::Codex { 2 } else { 3 }
        );
        let config = result
            .file_list
            .iter()
            .find(|file| file.plan.path_id.ends_with(".config"))
            .unwrap();
        assert!(
            std::str::from_utf8(config.content.bytes())
                .unwrap()
                .contains(std::str::from_utf8(PROVIDER_KEY).unwrap())
        );
        let mcp_file = match tool_id {
            ToolId::Codex => {
                let text = std::str::from_utf8(config.content.bytes()).unwrap();
                let native: serde_json::Value = toml_edit::de::from_str(text).unwrap();
                assert_eq!(native["model"], "model-a");
                assert_eq!(native["model_provider"], "agent_dock");
                assert_eq!(
                    native["model_providers"]["previous"]["name"],
                    "Previous user provider"
                );
                assert!(text.contains("# 用户默认模型"));
                assert!(text.contains("# 保留原有用户注释"));
                config
            }
            ToolId::GeminiCli => {
                let text = std::str::from_utf8(config.content.bytes()).unwrap();
                assert!(text.contains("KEEP=untouched\r\n"));
                let contract = contract::catalog()
                    .unwrap()
                    .into_iter()
                    .find(|item| item.tool_id == tool_id)
                    .unwrap();
                let field_list = crate::config::reader::read_fields(
                    "dotenv",
                    config.content.bytes(),
                    &contract.managed_fields,
                )
                .unwrap();
                assert_eq!(
                    field_list
                        .iter()
                        .find(|field| field.key_path == ["GEMINI_MODEL"])
                        .unwrap()
                        .value
                        .as_deref(),
                    Some("\"model-a\"")
                );
                result
                    .file_list
                    .iter()
                    .find(|file| file.plan.path_id.ends_with("auth_settings"))
                    .unwrap()
            }
            _ => result
                .file_list
                .iter()
                .find(|file| file.plan.path_id.ends_with("mcp_user"))
                .unwrap(),
        };
        let native =
            crate::application::mcp_tool_projection::read(&tool_id, mcp_file.content.bytes())
                .unwrap();
        let root = if tool_id == ToolId::Codex {
            "mcp_servers"
        } else {
            "mcpServers"
        };
        assert_eq!(
            native[root][format!("agent-dock-{}", fixture.mcp_id)]["command"],
            "npx"
        );
        assert_eq!(mcp_file.ownership_list.len(), 1);
        if tool_id != ToolId::Codex {
            assert_eq!(native[root]["mine"]["command"], "keep");
        }
        if tool_id == ToolId::GeminiCli {
            assert_eq!(native["security"]["auth"]["selectedType"], "gemini-api-key");
            assert_eq!(native["security"]["folderTrust"]["enabled"], false);
            assert_eq!(native["unknown"], serde_json::json!([1, true, null]));
        }
        let prompt = result
            .file_list
            .iter()
            .find(|file| file.plan.path_id.ends_with("prompt_user"))
            .unwrap();
        assert!(prompt.content.bytes().starts_with(USER_PROMPT));
        assert!(
            std::str::from_utf8(prompt.content.bytes())
                .unwrap()
                .contains("Use the project instructions.")
        );
        let manifest: PromptSyncManifest =
            serde_json::from_slice(prompt.ownership_list[0].bytes()).unwrap();
        assert_eq!(manifest.item_list[0].prompt_id, fixture.prompt_id);
        for file in &result.file_list {
            assert_eq!(file.plan.before_hash, sha256_bytes(file.original.bytes()));
            assert_eq!(file.plan.after_hash, sha256_bytes(file.content.bytes()));
        }
        assert_eq!(before, fixture.state());
    }
}

#[test]
fn project_projection_reuses_old_receipts_and_preserves_bytes_on_repeated_composition() {
    let fixture = ProjectionFixture::new(ToolId::Codex);
    let first = fixture
        .compose(&fixture.prepare(fixture.snapshot()), fixture.inputs())
        .unwrap();
    fixture.record_ownership(&first.file_list);
    let plan = fixture.prepare(fixture.snapshot());
    let before = fixture.state();
    let second = fixture
        .compose(&plan, projected_inputs(&first.file_list))
        .unwrap();
    for (first, second) in first.file_list.iter().zip(&second.file_list) {
        assert_eq!(first.content.bytes(), second.content.bytes());
        assert_eq!(first.ownership_list.len(), second.ownership_list.len());
    }
    assert_eq!(before, fixture.state());
}

#[test]
fn project_projection_removes_disabled_omitted_and_orphaned_resources_using_old_ownership() {
    for action in ["disabled", "omitted", "deleted", "absent"] {
        let fixture = ProjectionFixture::new(ToolId::Codex);
        let first = fixture
            .compose(&fixture.prepare(fixture.snapshot()), fixture.inputs())
            .unwrap();
        fixture.record_ownership(&first.file_list);
        if action == "deleted" {
            fixture
                .database
                .transaction(|transaction| {
                    transaction.execute("DELETE FROM mcp_bindings", [])?;
                    transaction.execute("DELETE FROM mcp_servers", [])?;
                    transaction.execute("DELETE FROM prompt_bindings", [])?;
                    transaction.execute("DELETE FROM prompts", [])?;
                    Ok(())
                })
                .unwrap();
        }
        let mut snapshot = fixture.snapshot();
        if action == "omitted" {
            snapshot.tool_list[0].resource_snapshot_list.clear();
        } else {
            for resource in &mut snapshot.tool_list[0].resource_snapshot_list {
                resource.enabled = false;
            }
        }
        let plan = fixture.prepare(snapshot);
        let before = fixture.state();
        let input_list = if action == "absent" {
            fixture.inputs()
        } else {
            projected_inputs(&first.file_list)
        };
        let removed = fixture.compose(&plan, input_list).unwrap();
        let native = crate::application::mcp_tool_projection::read(
            &fixture.tool_id,
            removed.file_list[0].content.bytes(),
        )
        .unwrap();
        assert!(
            native["mcp_servers"]
                .get(format!("agent-dock-{}", fixture.mcp_id))
                .is_none()
        );
        let prompt = removed
            .file_list
            .iter()
            .find(|file| file.plan.path_id.ends_with("prompt_user"))
            .unwrap();
        assert_eq!(prompt.content.bytes(), USER_PROMPT);
        let manifest: PromptSyncManifest =
            serde_json::from_slice(prompt.ownership_list[0].bytes()).unwrap();
        assert!(manifest.item_list.is_empty());
        assert_eq!(before, fixture.state());
    }
}

#[test]
fn project_projection_orders_prompts_by_requested_order_and_rejects_sort_overflow() {
    let fixture = ProjectionFixture::new(ToolId::Codex);
    let early_id = Uuid::from_u128(0xaaaaaaaaaaaa4aaa8aaaaaaaaaaaaaaa);
    fixture.database.transaction(|transaction| {
        transaction.execute("INSERT INTO prompts(id,name,prompt_type,content,created_at,updated_at) VALUES(?1,'优先指令','project','Early instructions.',0,0)", [early_id.to_string()])?;
        transaction.execute("INSERT INTO prompt_bindings(prompt_id,tool_id,target_path,enabled,sort_order) VALUES(?1,'codex','AGENTS.md',1,-10)", [early_id.to_string()])?;
        Ok(())
    }).unwrap();
    let result = fixture
        .compose(&fixture.prepare(fixture.snapshot()), fixture.inputs())
        .unwrap();
    let text = std::str::from_utf8(result.file_list.last().unwrap().content.bytes()).unwrap();
    assert!(
        text.find("Early instructions.").unwrap()
            < text.find("Use the project instructions.").unwrap()
    );
    let mut snapshot = fixture.snapshot();
    snapshot.tool_list[0]
        .resource_snapshot_list
        .iter_mut()
        .find(|item| item.resource_id == early_id)
        .unwrap()
        .sort_order = i64::MAX;
    fixture.assert_rejected(
        &fixture.prepare(snapshot),
        fixture.inputs(),
        ErrorCode::InvalidInput,
    );
}

#[test]
fn project_projection_rejects_unknown_or_externally_changed_managed_nodes() {
    for kind in [
        "unknown_mcp",
        "changed_mcp",
        "changed_prompt",
        "unknown_prompt",
    ] {
        let fixture = ProjectionFixture::new(ToolId::Codex);
        let first = fixture
            .compose(&fixture.prepare(fixture.snapshot()), fixture.inputs())
            .unwrap();
        if kind != "unknown_mcp" && kind != "unknown_prompt" {
            fixture.record_ownership(&first.file_list);
        }
        let mut input_list = projected_inputs(&first.file_list);
        for input in &mut input_list {
            if kind == "changed_mcp" && input.path_id == "codex.config" {
                let text = std::str::from_utf8(input.original.bytes())
                    .unwrap()
                    .replace("fixture-mcp", "external-mcp");
                input.original = SecretValue::new(text.into_bytes());
            }
            if kind == "changed_prompt" && input.path_id.ends_with("prompt_user") {
                let text = std::str::from_utf8(input.original.bytes())
                    .unwrap()
                    .replace(
                        "Use the project instructions.",
                        "Externally changed instructions.",
                    );
                input.original = SecretValue::new(text.into_bytes());
            }
            if kind == "unknown_mcp" && input.path_id.ends_with("prompt_user") {
                input.original = SecretValue::new(USER_PROMPT.to_vec());
            }
            if kind == "unknown_prompt" && input.path_id == "codex.config" {
                input.original = SecretValue::new(CODEX_CONFIG.to_vec());
            }
        }
        fixture.assert_rejected(
            &fixture.prepare(fixture.snapshot()),
            input_list,
            if kind == "unknown_mcp" {
                ErrorCode::Conflict
            } else {
                ErrorCode::ExternalModified
            },
        );
    }
}
