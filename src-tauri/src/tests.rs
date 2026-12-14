use crate::{
    application::credential_input::CredentialInputStore,
    application::credential_service::CredentialService,
    application::mcp_service::McpService,
    application::project_service::ProjectService,
    application::routing_runtime::RoutingRuntime,
    application::routing_service::RoutingService,
    application::skill_recovery_service::SkillRecoveryService,
    domain::backup::{BackupCleanupRequest, BackupCreateRequest, BackupListRequest},
    domain::credential::{CredentialInputRequest, CredentialKind},
    domain::mcp::{
        McpBindingPatch, McpConfig, McpCredentialSlot, McpImportRequest, McpListRequest,
        McpSetBindingsEnabledRequest, McpWriteRequest,
    },
    domain::pricing::PricingPatch,
    domain::project::{
        ProjectApplyRequest, ProjectConflictPolicy, ProjectImportRequest, ProjectQuery,
        ProjectSaveRequest, ProjectSnapshot, ProjectToolSnapshot,
    },
    domain::prompt::{
        PromptListRequest, PromptSetBindingsEnabledRequest, PromptSetEnabledRequest,
        PromptWriteRequest,
    },
    domain::routing::{
        PricingModelSource, RoutingAction, RoutingConfigPatch, RoutingConfigWriteRequest,
        RoutingControlRequest,
    },
    domain::skill::{
        SkillBindingWriteRequest, SkillCleanupRequest, SkillInstallOrigin, SkillInstallRequest,
        SkillInstallResult, SkillInstallSource, SkillScanRequest, SkillSearchRequest,
        SkillSetBindingsEnabledRequest, SkillUpdateAction, SkillUpdateItem, SkillUpdateRequest,
        SkillUpdateTarget,
    },
    domain::{
        session::{
            SessionDeletePreviewRequest, SessionDeleteRequest, SessionDeleteScope,
            SessionExportRequest, SessionMessageQuery, SessionQuery,
        },
        usage::{UsageDataSource, UsageQuery},
    },
    platform::{
        backup::{decrypt_with_password, encrypt_with_password},
        credential::{CredentialStore, SecretValue},
        filesystem::atomic_publish,
    },
};
use crate::{
    application::{
        provider_service::ProviderService, session_service::SessionService,
        settings_service::SettingsService,
    },
    config::contract,
    domain::{settings::*, *},
    platform::AppPaths,
    repository::Database,
};
use std::collections::HashMap;
use std::sync::Mutex;
use std::{fs, path::PathBuf};
use uuid::Uuid;

mod account_contract;
mod billing;
mod claude_direct;
mod claude_session;
mod cli_activation;
mod cli_artifact;
mod cli_batch;
mod cli_change;
#[cfg(all(windows, target_arch = "x86_64"))]
mod cli_change_native;
mod cli_config;
mod cli_contract;
mod cli_install;
#[cfg(all(windows, target_arch = "x86_64"))]
mod cli_session_native;
mod codex_direct;
mod codex_mcp;
mod codex_prompt;
mod codex_session;
mod config_composition;
mod config_group;
mod config_operation;
mod credentials;
mod database_recovery;
mod export_safety;
mod file_publish;
mod gemini_config;
mod gemini_direct;
mod gemini_mcp;
mod gemini_prompt;
mod gemini_session;
mod hermes_memory;
mod mcp_credentials;
mod mcp_editor;
mod mcp_native_import;
mod mcp_tool_sync;
mod mcp_write_safety;
mod portable_commit;
mod portable_execution;
mod portable_export;
mod portable_import;
mod portable_metadata;
mod portable_preview;
mod portable_resource_backup;
mod portable_resource_publish;
mod portable_resource_stage;
mod portable_snapshot;
mod pricing;
mod pricing_import;
mod project_search;
mod project_snapshot;
mod prompt_editor;
mod prompt_native_import;
mod prompt_snapshot;
mod prompt_sync;
mod prompt_write_safety;
mod provider_network;
mod provider_presets;
mod provider_probe;
mod provider_qualification;
mod provider_switch;
mod provider_verification;
mod quota;
mod remote_archive_cleanup;
mod restore_point;
mod route_token;
mod routing_aggregation;
mod routing_aggregation_management;
mod routing_chat_stream;
mod routing_circuit;
mod routing_circuit_http;
mod routing_log;
mod routing_projection;
mod routing_queue;
mod routing_responses;
mod routing_responses_conversion;
mod routing_retry;
mod routing_takeover;
mod s3_http;
mod session_delete;
mod session_directories;
mod session_discovery;
mod session_export;
mod session_groups;
mod session_index;
mod session_index_status;
mod session_navigation;
mod skill_archive;
mod skill_binding_editor;
mod skill_capture;
mod skill_contract;
mod skill_native_sync;
mod skill_recovery;
mod skill_update_cancel;
mod skill_update_status;
mod snapshot;
mod sync_contract;
mod sync_target;
#[cfg(windows)]
mod target_lock;
mod tool_mode;
mod tool_reader;
mod usage_request;
mod webdav_http;
mod wsl;

struct MemoryCredentialStore(Mutex<HashMap<String, Vec<u8>>>);
mod session_output;
impl CredentialStore for MemoryCredentialStore {
    fn get(
        &self,
        reference: &crate::domain::credential::CredentialRef,
    ) -> Result<Option<SecretValue>, crate::domain::CommandError> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .get(&reference.account)
            .cloned()
            .map(SecretValue::new))
    }
    fn set(
        &self,
        reference: &crate::domain::credential::CredentialRef,
        value: &SecretValue,
    ) -> Result<(), crate::domain::CommandError> {
        self.0
            .lock()
            .unwrap()
            .insert(reference.account.clone(), value.bytes().to_vec());
        Ok(())
    }
    fn delete(
        &self,
        reference: &crate::domain::credential::CredentialRef,
    ) -> Result<(), crate::domain::CommandError> {
        self.0.lock().unwrap().remove(&reference.account);
        Ok(())
    }
}

pub(crate) struct TestRoot {
    root: PathBuf,
    pub(crate) paths: AppPaths,
}
impl TestRoot {
    pub(crate) fn new() -> Self {
        let root = std::env::temp_dir().join(format!("agent-dock-test-{}", Uuid::new_v4()));
        let paths = AppPaths::from_root(root.clone()).expect("准备测试目录");
        Self { root, paths }
    }
}
impl Drop for TestRoot {
    fn drop(&mut self) {
        assert!(self.root.starts_with(std::env::temp_dir()));
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn create_request(name: &str) -> ProviderWriteRequest {
    ProviderWriteRequest {
        operation_id: Uuid::new_v4(),
        provider_id: None,
        expected_revision: 0,
        credential_changes: Vec::new(),
        confirm: true,
        patch: ProviderPatch {
            name: name.into(),
            name_zh: Some("测试连接".into()),
            category: ProviderCategory::Custom,
            protocol: Protocol::OpenaiResponses,
            base_url: "https://example.invalid/v1".into(),
            auth_type: AuthType::None,
            models: vec!["model-a".into()],
            enabled: true,
        },
    }
}

fn seed_route_qualifications(connection: &rusqlite::Connection) -> Result<(), CommandError> {
    // 仅隔离路由回归使用合成证据；生产流程必须消费真实诊断收据，不识别此来源。
    let model_list = {
        let mut statement = connection.prepare("SELECT p.id,m.model_id FROM providers p JOIN provider_models m ON m.provider_id=p.id WHERE p.route_eligibility='allowed' AND p.verification_state='verified' AND p.auth_type IN ('api_key','none') ORDER BY p.id,m.model_id")?;
        statement.query_map([], |row| Ok((row.get::<_,String>(0)?,row.get::<_,String>(1)?)))?.collect::<Result<Vec<_>,_>>()?
    };
    let checked_at = unix_millis()?;
    let mut records = std::collections::BTreeMap::<String, serde_json::Value>::new();
    for (id, model_id) in model_list {
        let provider_id = Uuid::parse_str(&id).map_err(|_| CommandError::internal("隔离Provider ID无效"))?;
        let identity = serde_json::to_value(crate::repository::provider_qualification_repository::probe_identity(connection, provider_id, &model_id)?).map_err(|_| CommandError::internal("隔离诊断身份无法编码"))?;
        let record = records.entry(id).or_insert_with(|| serde_json::json!({"accountKind":"api_service","connectionHash":identity["connectionHash"],"grantList":[]}));
        record["grantList"].as_array_mut().unwrap().push(serde_json::json!({"modelId":model_id,"identity":identity,"probeOperationId":Uuid::new_v4(),"checkedAt":checked_at,"expiresAt":checked_at+crate::domain::provider_qualification::QUALIFICATION_LIFETIME_MS,"evidenceVersion":1}));
    }
    for (id, record) in records {
        connection.execute("INSERT INTO settings(key,value_json,revision,updated_at) VALUES(?1,?2,1,?3) ON CONFLICT(key) DO UPDATE SET value_json=excluded.value_json,revision=settings.revision+1,updated_at=excluded.updated_at",rusqlite::params![format!("provider.route_qualification.{id}"),record.to_string(),checked_at])?;
    }
    Ok(())
}

#[test]
fn initial_migration_creates_all_tables_and_verified_online_backup() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开测试数据库");
    let connection = database.connection.lock().expect("读取测试数据库");
    let count: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'",
            [],
            |row| row.get(0),
        )
        .expect("读取表数量");
    assert!(count >= 36, "初始迁移表数量不足：{count}");
    let version: i64 = connection
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("读取版本");
    assert_eq!(version, 10);
    let integrity: String = connection
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .expect("校验");
    assert_eq!(integrity, "ok");
    let backup_path:String=connection.query_row("SELECT backup_path FROM backup_records WHERE backup_type='database' AND verified_at IS NOT NULL",[],|row|row.get(0)).expect("迁移前备份");
    assert!(root.paths.config_dir.join(backup_path).is_file());
    let fts: i64 = connection
        .query_row(
            "SELECT sqlite_compileoption_used('ENABLE_FTS5')",
            [],
            |row| row.get(0),
        )
        .expect("探测 FTS5");
    assert_eq!(fts, 1, "当前 bundled SQLite 应具有 FTS5");
    let fts_table: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='session_message_fts'",
            [],
            |row| row.get(0),
        )
        .expect("读取会话全文索引");
    assert_eq!(fts_table, 1);
}

#[test]
fn v5_database_migrates_usage_rollup_latency_fields_to_v7() {
    let root = TestRoot::new();
    {
        let connection = rusqlite::Connection::open(&root.paths.database_path).unwrap();
        connection
            .execute_batch(include_str!("../migrations/0001_initial.sql"))
            .unwrap();
        connection
            .execute_batch(include_str!(
                "../migrations/0002_add_circuit_probe_generation.sql"
            ))
            .unwrap();
        connection
            .execute_batch(include_str!(
                "../migrations/0003_add_request_outcome_and_attempt_phase.sql"
            ))
            .unwrap();
        connection
            .execute_batch(include_str!("../migrations/0004_add_deep_link_nonces.sql"))
            .unwrap();
        let fts5_enabled: i64 = connection
            .query_row(
                "SELECT sqlite_compileoption_used('ENABLE_FTS5')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        if fts5_enabled == 1 {
            connection
                .execute_batch(include_str!(
                    "../migrations/0005_add_session_message_fts.sql"
                ))
                .unwrap();
        }
        connection.pragma_update(None, "user_version", 5).unwrap();
    }
    let database = Database::open(&root.paths).unwrap();
    let connection = database.connection.lock().unwrap();
    let version: u32 = connection
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    assert_eq!(version, 10);
    let column_count: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM pragma_table_info('usage_daily_rollups') WHERE name IN ('first_byte_sum_ms','output_rate_sample_count')",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(column_count, 2);
}

#[test]
fn encrypted_recovery_point_rejects_tampering_and_weak_password() {
    let encrypted = encrypt_with_password(
        "correct horse battery",
        b"secret-content",
        "/fixture/config.toml",
        &crate::platform::filesystem::sha256_bytes(b"secret-content"),
        true,
    )
    .expect("创建加密恢复点");
    assert_eq!(&encrypted[..8], b"ADBK\x01\x01\x01\x01");
    assert_eq!(&encrypted[8..20], &[0, 1, 0, 0, 0, 0, 0, 3, 0, 0, 0, 1]);
    let restored = decrypt_with_password("correct horse battery", &encrypted).expect("解密恢复点");
    assert_eq!(
        (
            restored.content.bytes(),
            restored.normalized_path.as_str(),
            restored.source_hash,
            restored.existed
        ),
        (
            b"secret-content".as_slice(),
            "/fixture/config.toml",
            crate::platform::filesystem::sha256_bytes(b"secret-content"),
            true
        )
    );
    let mut tampered = encrypted.clone();
    let last = tampered.len() - 1;
    tampered[last] ^= 1;
    assert!(decrypt_with_password("correct horse battery", &tampered).is_err());
    assert!(decrypt_with_password("incorrect recovery password", &encrypted).is_err());
    assert!(encrypt_with_password("too-short", b"x", "p", "h", false).is_err());
}

#[test]
fn credential_input_is_bound_and_single_use() {
    let store = CredentialInputStore::default();
    let provider_id = Uuid::new_v4();
    let request = CredentialInputRequest {
        provider_id,
        expected_revision: 0,
        kind: CredentialKind::ApiKey,
        slot: String::new(),
    };
    let handle = store.prepare(request.clone()).expect("申请凭据句柄");
    store.upload(handle, b"secret-value").expect("上传凭据");
    let secret = store.take(handle, &request).expect("消费凭据");
    assert_eq!(secret.bytes(), b"secret-value");
    assert!(store.take(handle, &request).is_err());
}

#[test]
fn atomic_publish_checks_create_update_and_external_hash() {
    let root = TestRoot::new();
    let path = root.paths.config_dir.join("atomic.txt");
    let operation_id = Uuid::new_v4();
    let first = atomic_publish(&path, b"one", None, operation_id).expect("原子新建");
    assert_eq!(std::fs::read(&path).expect("读取新文件"), b"one");
    let second = atomic_publish(&path, b"two", Some(&first), Uuid::new_v4()).expect("原子更新");
    assert_ne!(first, second);
    assert!(atomic_publish(&path, b"three", Some(&first), Uuid::new_v4()).is_err());
    assert_eq!(std::fs::read(&path).expect("读取原文件"), b"two");
}

#[test]
fn credential_rotation_commits_reference_then_cleans_old_entry() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let provider =
        ProviderService::save(&database, &create_request("凭据测试")).expect("创建 Provider");
    let input_store = CredentialInputStore::default();
    let input_request = CredentialInputRequest {
        provider_id: provider.provider_id,
        expected_revision: provider.revision,
        kind: CredentialKind::ApiKey,
        slot: String::new(),
    };
    let handle = input_store
        .prepare(input_request.clone())
        .expect("申请句柄");
    input_store
        .upload(handle, b"first-secret")
        .expect("上传秘密");
    let memory = MemoryCredentialStore(Mutex::new(HashMap::new()));
    let first = CredentialService::update(
        &database,
        &memory,
        &input_store,
        crate::domain::credential::CredentialUpdateRequest {
            operation_id: Uuid::new_v4(),
            provider_id: provider.provider_id,
            expected_revision: provider.revision,
            change_list: vec![crate::domain::credential::CredentialEdit::Set {
                kind: CredentialKind::ApiKey,
                slot: String::new(),
                input_handle: handle,
            }],
            confirm: true,
        },
    )
    .expect("首次轮换");
    let refs = database
        .credential_refs(provider.provider_id)
        .expect("读取凭据引用");
    assert_eq!(refs.len(), 1);
    assert_eq!(memory.0.lock().unwrap().len(), 1);
    let clear = CredentialService::update(
        &database,
        &memory,
        &input_store,
        crate::domain::credential::CredentialUpdateRequest {
            operation_id: Uuid::new_v4(),
            provider_id: provider.provider_id,
            expected_revision: first.revision,
            change_list: vec![crate::domain::credential::CredentialEdit::Clear {
                kind: CredentialKind::ApiKey,
                slot: String::new(),
            }],
            confirm: true,
        },
    )
    .expect("清理凭据");
    assert!(!clear.cleanup_required);
    assert!(
        database
            .credential_refs(provider.provider_id)
            .expect("读取清理结果")
            .is_empty()
    );
    assert!(memory.0.lock().unwrap().is_empty());
}

#[test]
fn mcp_crud_search_binding_cas_and_delete_are_persistent() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let config = McpConfig {
        command: Some("node".into()),
        argument_list: vec!["server.js".into()],
        url: None,
        credential_slot_list: Vec::new(),
        native_options: None,
    };
    let created = McpService::save(
        &database,
        &MemoryCredentialStore(Mutex::new(HashMap::new())),
        &McpWriteRequest {
            operation_id: Uuid::new_v4(),
            mcp_id: None,
            expected_revision: 0,
            name: "本地 MCP".into(),
            description: Some("测试服务".into()),
            config: config.clone(),
            binding_patch_list: Vec::new(),
            confirm: true,
        },
    )
    .expect("创建 MCP");
    assert_eq!(created.revision, 0);
    let listed = McpService::list(
        &database,
        &McpListRequest {
            query: Some("本地".into()),
            cursor: None,
            limit: 20,
        },
    )
    .expect("搜索 MCP");
    assert_eq!(listed.items.len(), 1);
    let updated = McpService::save(
        &database,
        &MemoryCredentialStore(Mutex::new(HashMap::new())),
        &McpWriteRequest {
            operation_id: Uuid::new_v4(),
            mcp_id: Some(created.mcp_id),
            expected_revision: 0,
            name: "本地 MCP".into(),
            description: Some("更新".into()),
            config,
            binding_patch_list: vec![McpBindingPatch {
                tool_id: ToolId::Codex,
                enabled: true,
                expected_revision: 0,
            }],
            confirm: true,
        },
    )
    .expect("更新 MCP");
    assert_eq!(updated.revision, 1);
    assert_eq!(updated.binding_list.len(), 1);
    let replay = McpService::save(
        &database,
        &MemoryCredentialStore(Mutex::new(HashMap::new())),
        &McpWriteRequest {
            operation_id: Uuid::new_v4(),
            mcp_id: Some(created.mcp_id),
            expected_revision: 1,
            name: "本地 MCP".into(),
            description: Some("更新".into()),
            config: McpConfig {
                command: Some("node".into()),
                argument_list: vec!["server.js".into()],
                url: None,
                credential_slot_list: Vec::new(),
                native_options: None,
            },
            binding_patch_list: Vec::new(),
            confirm: true,
        },
    )
    .expect("再次更新 MCP");
    assert_eq!(replay.revision, 2);
    let disabled = McpService::set_enabled(
        &database,
        &crate::domain::mcp::McpSetEnabledRequest {
            operation_id: Uuid::new_v4(),
            mcp_id: created.mcp_id,
            tool_id: ToolId::Codex,
            expected_revision: replay.binding_list[0].revision,
            enabled: false,
            confirm: true,
        },
    )
    .expect("批量启停基础操作");
    assert!(!disabled.binding_list[0].enabled);
    McpService::delete(
        &database,
        Uuid::new_v4(),
        created.mcp_id,
        replay.revision,
        true,
    )
    .expect("删除 MCP");
    assert!(McpService::get(&database, created.mcp_id).is_err());
}

#[test]
fn mcp_batch_enable_is_atomic_and_idempotent() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let created = McpService::save(
        &database,
        &MemoryCredentialStore(Mutex::new(HashMap::new())),
        &McpWriteRequest {
            operation_id: Uuid::new_v4(),
            mcp_id: None,
            expected_revision: 0,
            name: "批量 MCP".into(),
            description: None,
            config: McpConfig {
                command: Some("mcp-server".into()),
                argument_list: Vec::new(),
                url: None,
                credential_slot_list: Vec::new(),
                native_options: None,
            },
            binding_patch_list: vec![
                McpBindingPatch {
                    tool_id: ToolId::Codex,
                    enabled: false,
                    expected_revision: 0,
                },
                McpBindingPatch {
                    tool_id: ToolId::ClaudeCode,
                    enabled: false,
                    expected_revision: 0,
                },
            ],
            confirm: true,
        },
    )
    .expect("创建批量 MCP");
    let operation_id = Uuid::new_v4();
    let request = McpSetBindingsEnabledRequest {
        operation_id,
        mcp_id: created.mcp_id,
        binding_list: created
            .binding_list
            .iter()
            .map(|binding| crate::domain::mcp::McpBindingRevision {
                tool_id: binding.tool_id.clone(),
                expected_revision: binding.revision,
            })
            .collect(),
        enabled: true,
        confirm: true,
    };
    let mut stale_request = request.clone();
    stale_request.binding_list[1].expected_revision = 9;
    assert!(McpService::set_bindings_enabled(&database, &stale_request).is_err());
    let after_conflict = McpService::get(&database, created.mcp_id).expect("读取冲突后的 MCP");
    assert!(
        after_conflict
            .binding_list
            .iter()
            .all(|binding| !binding.enabled)
    );
    let committed = McpService::set_bindings_enabled(&database, &request).expect("批量启用");
    assert!(committed.binding_list.iter().all(|binding| binding.enabled));
    let replay = McpService::set_bindings_enabled(&database, &request).expect("幂等重放");
    assert_eq!(
        serde_json::to_value(replay).expect("序列化幂等结果"),
        serde_json::to_value(committed).expect("序列化首次结果")
    );
}

#[test]
fn mcp_snapshot_import_export_preserves_bindings_without_secret_values() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let created = McpService::save(
        &database,
        &MemoryCredentialStore(Mutex::new(HashMap::new())),
        &McpWriteRequest {
            operation_id: Uuid::new_v4(),
            mcp_id: None,
            expected_revision: 0,
            name: "快照 MCP".into(),
            description: Some("非敏感配置".into()),
            config: McpConfig {
                command: None,
                argument_list: Vec::new(),
                url: Some("https://mcp.example.invalid".into()),
                credential_slot_list: vec![McpCredentialSlot {
                    slot: "token".into(),
                    kind: "api_key".into(),
                }],
                native_options: None,
            },
            binding_patch_list: vec![McpBindingPatch {
                tool_id: ToolId::Codex,
                enabled: true,
                expected_revision: 0,
            }],
            confirm: true,
        },
    )
    .expect("创建 MCP");
    let snapshot = McpService::export(
        &database,
        &MemoryCredentialStore(Mutex::new(HashMap::new())),
    )
    .expect("导出 MCP");
    assert_eq!(snapshot.mcp_list.len(), 1);
    assert!(
        serde_json::to_string(&snapshot)
            .expect("快照编码")
            .contains("token")
    );
    assert!(
        !serde_json::to_string(&snapshot)
            .expect("快照编码")
            .contains("secret-value")
    );

    let mut import_snapshot = snapshot.clone();
    import_snapshot.mcp_list[0].name = "导入 MCP".into();
    import_snapshot.mcp_list.push(snapshot.mcp_list[0].clone());
    let request = McpImportRequest {
        operation_id: Uuid::new_v4(),
        snapshot: import_snapshot,
        confirm: true,
    };
    let result = McpService::import(
        &database,
        &MemoryCredentialStore(Mutex::new(HashMap::new())),
        &request,
    )
    .expect("导入 MCP");
    assert_eq!(result.imported_list.len(), 1);
    assert_eq!(result.skipped_count, 1);
    assert_eq!(
        result.imported_list[0].binding_list[0].tool_id,
        ToolId::Codex
    );
    assert_eq!(
        result.imported_list[0].config.credential_slot_list[0].slot,
        "token"
    );
    assert_eq!(
        McpService::import(
            &database,
            &MemoryCredentialStore(Mutex::new(HashMap::new())),
            &request
        )
        .expect("幂等重放")
        .skipped_count,
        1
    );
    assert_ne!(created.mcp_id, result.imported_list[0].mcp_id);
}

#[test]
fn prompt_crud_search_content_hash_binding_and_delete_are_persistent() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let created = crate::application::prompt_service::PromptService::save(
        &database,
        &MemoryCredentialStore(Mutex::new(HashMap::new())),
        &PromptWriteRequest {
            operation_id: Uuid::new_v4(),
            prompt_id: None,
            expected_revision: 0,
            name: "项目规则".into(),
            prompt_type: "project".into(),
            content: "请使用中文回答。".into(),
            enabled: true,
            binding_patch_list: vec![crate::domain::prompt::PromptBindingPatch {
                tool_id: ToolId::Codex,
                target_path: "AGENTS.md".into(),
                enabled: true,
                sort_order: 0,
                expected_revision: 0,
            }],
            confirm: true,
        },
    )
    .expect("创建 Prompt");
    assert_eq!(created.revision, 0);
    assert!(!created.content_hash.is_empty());
    let listed = crate::application::prompt_service::PromptService::list(
        &database,
        &PromptListRequest {
            query: Some("中文".into()),
            cursor: None,
            limit: 20,
        },
    )
    .expect("搜索 Prompt");
    assert_eq!(listed.items.len(), 1);
    let updated = crate::application::prompt_service::PromptService::save(
        &database,
        &MemoryCredentialStore(Mutex::new(HashMap::new())),
        &PromptWriteRequest {
            operation_id: Uuid::new_v4(),
            prompt_id: Some(created.prompt_id),
            expected_revision: 0,
            name: "项目规则".into(),
            prompt_type: "project".into(),
            content: "请使用中文并保留 Markdown。".into(),
            enabled: true,
            binding_patch_list: Vec::new(),
            confirm: true,
        },
    )
    .expect("更新 Prompt");
    assert_eq!(updated.revision, 1);
    let disabled = crate::application::prompt_service::PromptService::set_enabled(
        &database,
        &MemoryCredentialStore(Mutex::new(HashMap::new())),
        &PromptSetEnabledRequest {
            operation_id: Uuid::new_v4(),
            prompt_id: created.prompt_id,
            tool_id: ToolId::Codex,
            target_path: "AGENTS.md".into(),
            expected_revision: updated.binding_list[0].revision,
            enabled: false,
            confirm: true,
        },
    )
    .expect("禁用 Prompt 绑定");
    assert!(!disabled.binding_list[0].enabled);
    crate::application::prompt_service::PromptService::delete(
        &database,
        Uuid::new_v4(),
        created.prompt_id,
        updated.revision,
        true,
    )
    .expect("删除 Prompt");
    assert!(
        crate::application::prompt_service::PromptService::get(&database, created.prompt_id)
            .is_err()
    );
}

#[test]
fn prompt_batch_enable_is_atomic_and_idempotent() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let created = crate::application::prompt_service::PromptService::save(
        &database,
        &MemoryCredentialStore(Mutex::new(HashMap::new())),
        &PromptWriteRequest {
            operation_id: Uuid::new_v4(),
            prompt_id: None,
            expected_revision: 0,
            name: "批量 Prompt".into(),
            prompt_type: "project".into(),
            content: "批量状态测试".into(),
            enabled: true,
            binding_patch_list: vec![
                crate::domain::prompt::PromptBindingPatch {
                    tool_id: ToolId::Codex,
                    target_path: "AGENTS.md".into(),
                    enabled: false,
                    sort_order: 0,
                    expected_revision: 0,
                },
                crate::domain::prompt::PromptBindingPatch {
                    tool_id: ToolId::ClaudeCode,
                    target_path: "CLAUDE.md".into(),
                    enabled: false,
                    sort_order: 1,
                    expected_revision: 0,
                },
            ],
            confirm: true,
        },
    )
    .expect("创建批量 Prompt");
    let operation_id = Uuid::new_v4();
    let request = PromptSetBindingsEnabledRequest {
        operation_id,
        prompt_id: created.prompt_id,
        binding_list: created
            .binding_list
            .iter()
            .map(|binding| crate::domain::prompt::PromptBindingRevision {
                tool_id: binding.tool_id.clone(),
                target_path: binding.target_path.clone(),
                expected_revision: binding.revision,
            })
            .collect(),
        enabled: true,
        confirm: true,
    };
    let mut stale_request = request.clone();
    stale_request.binding_list[1].expected_revision = 8;
    assert!(
        crate::application::prompt_service::PromptService::set_bindings_enabled(
            &database,
            &MemoryCredentialStore(Mutex::new(HashMap::new())),
            &stale_request,
        )
        .is_err()
    );
    let after_conflict =
        crate::application::prompt_service::PromptService::get(&database, created.prompt_id)
            .expect("读取冲突后的 Prompt");
    assert!(
        after_conflict
            .binding_list
            .iter()
            .all(|binding| !binding.enabled)
    );
    let committed = crate::application::prompt_service::PromptService::set_bindings_enabled(
        &database,
        &MemoryCredentialStore(Mutex::new(HashMap::new())),
        &request,
    )
    .expect("批量启用 Prompt");
    assert!(committed.binding_list.iter().all(|binding| binding.enabled));
    let replay = crate::application::prompt_service::PromptService::set_bindings_enabled(
        &database,
        &MemoryCredentialStore(Mutex::new(HashMap::new())),
        &request,
    )
    .expect("幂等重放 Prompt");
    assert_eq!(
        serde_json::to_value(replay).expect("序列化幂等结果"),
        serde_json::to_value(committed).expect("序列化首次结果")
    );
}

#[test]
fn database_backup_create_is_indexed_and_listed_after_consistent_snapshot() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let operation_id = Uuid::new_v4();
    let backup = crate::application::backup_service::BackupService::create(
        &database,
        &root.paths,
        &BackupCreateRequest {
            operation_id,
            backup_type: "database".into(),
            confirm: true,
        },
    )
    .expect("创建数据库恢复点");
    assert_eq!(backup.backup_type, "database");
    assert!(backup.file_size > 0);
    let backup_path = root
        .paths
        .database_backup_dir
        .join(format!("{}.db", backup.backup_id));
    let temporary_path = crate::platform::filesystem::FilePublishPlan::temporary_path_for(
        &backup_path,
        operation_id,
    )
    .expect("计算备份暂存路径");
    assert!(backup_path.is_file());
    assert!(!temporary_path.exists());
    let backup_database = rusqlite::Connection::open_with_flags(
        &backup_path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .expect("打开最终数据库备份");
    assert_eq!(
        backup_database
            .query_row("PRAGMA integrity_check", [], |row| row.get::<_, String>(0))
            .expect("检查最终备份完整性"),
        "ok"
    );
    let page = crate::application::backup_service::BackupService::list(
        &database,
        &BackupListRequest {
            cursor: None,
            limit: 20,
            backup_type: Some("database".into()),
        },
    )
    .expect("读取恢复点");
    assert!(
        page.items
            .iter()
            .any(|item| item.backup_id == backup.backup_id && item.verified_at.is_some())
    );
}

#[test]
fn startup_recovery_reindexes_published_database_backup_idempotently() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let backup = crate::application::backup_service::BackupService::create(
        &database,
        &root.paths,
        &BackupCreateRequest {
            operation_id: Uuid::new_v4(),
            backup_type: "database".into(),
            confirm: true,
        },
    )
    .expect("创建数据库恢复点");
    let operation_id = backup.operation_id.expect("备份 operation ID");
    database
        .transaction(|transaction| {
            transaction.execute(
                "DELETE FROM backup_records WHERE id=?1",
                [backup.backup_id.to_string()],
            )?;
            transaction.execute(
                "UPDATE operations SET phase='files_published',status='running',recovery_state='pending',cursor_json=?2 WHERE operation_id=?1",
                rusqlite::params![
                    operation_id.to_string(),
                    serde_json::json!({
                        "backupId": backup.backup_id,
                        "phase": "files_published",
                        "contentHash": backup.content_hash,
                        "fileSize": backup.file_size,
                    }).to_string(),
                ],
            )?;
            Ok(())
        })
        .expect("模拟文件已发布而索引事务未提交");

    let unavailable_count =
        crate::application::backup_service::BackupService::recover_database_backups(
            &database,
            &root.paths,
        )
        .expect("恢复数据库备份索引");
    assert_eq!(unavailable_count, 0);
    assert_eq!(
        crate::application::backup_service::BackupService::recover_database_backups(
            &database,
            &root.paths,
        )
        .expect("重复执行启动恢复"),
        0
    );
    assert!(
        database
            .list_backups(&BackupListRequest {
                cursor: None,
                limit: 20,
                backup_type: Some("database".into()),
            })
            .unwrap()
            .items
            .iter()
            .any(|item| item.backup_id == backup.backup_id)
    );
}

#[test]
fn startup_recovery_publishes_only_the_registered_valid_database_backup_stage() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let operation_id = Uuid::new_v4();
    let backup = crate::application::backup_service::BackupService::create(
        &database,
        &root.paths,
        &BackupCreateRequest {
            operation_id,
            backup_type: "database".into(),
            confirm: true,
        },
    )
    .expect("创建数据库恢复点");
    let backup_path = root
        .paths
        .database_backup_dir
        .join(format!("{}.db", backup.backup_id));
    let stage_path = crate::platform::filesystem::FilePublishPlan::temporary_path_for(
        &backup_path,
        operation_id,
    )
    .expect("计算暂存路径");
    fs::rename(&backup_path, &stage_path).expect("模拟原子发布前中断");
    database
        .transaction(|transaction| {
            transaction.execute(
                "DELETE FROM backup_records WHERE id=?1",
                [backup.backup_id.to_string()],
            )?;
            transaction.execute(
                "UPDATE operations SET phase='recovery_required',status='recovery_required',recovery_state='required',cursor_json=?2 WHERE operation_id=?1",
                rusqlite::params![
                    operation_id.to_string(),
                    serde_json::json!({
                        "backupId": backup.backup_id,
                        "phase": "publish_uncertain",
                        "stagePath": format!("backups/database/{}", stage_path.file_name().unwrap().to_string_lossy()),
                    }).to_string(),
                ],
            )?;
            Ok(())
        })
        .expect("模拟暂存库已校验");
    let unavailable_count =
        crate::application::backup_service::BackupService::recover_database_backups(
            &database,
            &root.paths,
        )
        .expect("从已登记暂存库恢复发布");
    let recovery_error: Option<String> = database
        .connection
        .lock()
        .expect("读取恢复错误")
        .query_row(
            "SELECT error_message FROM operations WHERE operation_id=?1",
            [operation_id.to_string()],
            |row| row.get(0),
        )
        .expect("读取操作恢复错误");
    assert_eq!(unavailable_count, 0, "恢复错误：{recovery_error:?}");
    assert!(backup_path.is_file());
    assert!(!stage_path.exists());
    assert!(
        database
            .list_backups(&BackupListRequest {
                cursor: None,
                limit: 20,
                backup_type: Some("database".into()),
            })
            .unwrap()
            .items
            .iter()
            .any(|item| item.backup_id == backup.backup_id)
    );
}

#[test]
fn startup_recovery_preserves_invalid_database_backup_and_marks_operation() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let backup = crate::application::backup_service::BackupService::create(
        &database,
        &root.paths,
        &BackupCreateRequest {
            operation_id: Uuid::new_v4(),
            backup_type: "database".into(),
            confirm: true,
        },
    )
    .expect("创建数据库恢复点");
    let operation_id = backup.operation_id.expect("备份 operation ID");
    let backup_path = root
        .paths
        .database_backup_dir
        .join(format!("{}.db", backup.backup_id));
    database
        .transaction(|transaction| {
            transaction.execute(
                "DELETE FROM backup_records WHERE id=?1",
                [backup.backup_id.to_string()],
            )?;
            transaction.execute(
                "UPDATE operations SET phase='files_published',status='running',cursor_json=?2 WHERE operation_id=?1",
                rusqlite::params![
                    operation_id.to_string(),
                    serde_json::json!({
                        "backupId": backup.backup_id,
                        "phase": "files_published",
                        "contentHash": backup.content_hash,
                        "fileSize": backup.file_size,
                    }).to_string(),
                ],
            )?;
            Ok(())
        })
        .expect("模拟索引提交中断");
    fs::write(&backup_path, b"invalid database").expect("模拟损坏的发布文件");

    assert_eq!(
        crate::application::backup_service::BackupService::recover_database_backups(
            &database,
            &root.paths,
        )
        .expect("恢复时保留无效备份"),
        1
    );
    assert!(backup_path.is_file());
    let connection = database.connection.lock().expect("读取操作状态");
    let (status, recovery_state): (String, String) = connection
        .query_row(
            "SELECT status,recovery_state FROM operations WHERE operation_id=?1",
            [operation_id.to_string()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("读取恢复状态");
    assert_eq!(status, "recovery_required");
    assert_eq!(recovery_state, "required");
}

#[test]
fn automatic_backup_follows_on_change_policy_without_repeating_itself() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    assert!(
        crate::application::backup_service::BackupService::automatic_once(&database, &root.paths)
            .expect("检查初始备份")
            .is_none()
    );
    ProviderService::save(&database, &create_request("触发自动备份")).expect("写入 Provider");
    let backup =
        crate::application::backup_service::BackupService::automatic_once(&database, &root.paths)
            .expect("创建自动备份")
            .expect("变更策略应创建备份");
    assert_eq!(backup.backup_type, "database");
    database
        .transaction(|transaction| {
            transaction.execute(
                "UPDATE operations SET updated_at=?2 WHERE operation_id=?1",
                rusqlite::params![
                    backup.operation_id.expect("备份操作 ID").to_string(),
                    backup.created_at + 60_000,
                ],
            )?;
            Ok(())
        })
        .expect("更新时间夹具");
    assert!(
        crate::application::backup_service::BackupService::automatic_once(&database, &root.paths)
            .expect("检查重复自动备份")
            .is_none()
    );
}

#[test]
fn automatic_backup_respects_daily_window_and_manual_policy() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let policy_request = |operation_id, expected_revision, backup_policy| SettingsWriteRequest {
        operation_id,
        expected_revision,
        confirm: true,
        patch: SettingsPatch {
            theme: Theme::System,
            language: "zh-CN".into(),
            listen_port: 15721,
            backup_policy,
            allow_local_provider: false,
        },
    };

    SettingsService::save(
        &database,
        &policy_request(Uuid::new_v4(), 0, BackupPolicy::Daily),
    )
    .expect("设置每日备份");
    database
        .transaction(|transaction| {
            transaction.execute(
                "UPDATE backup_records SET created_at=0 WHERE backup_type='database'",
                [],
            )?;
            Ok(())
        })
        .expect("将初始化恢复点设为过期");
    let first_backup =
        crate::application::backup_service::BackupService::automatic_once(&database, &root.paths)
            .expect("执行每日备份")
            .expect("首次每日检查应创建备份");
    assert!(
        crate::application::backup_service::BackupService::automatic_once(&database, &root.paths,)
            .expect("检查每日窗口")
            .is_none()
    );

    database
        .transaction(|transaction| {
            transaction.execute(
                "UPDATE backup_records SET created_at=created_at-86400000 WHERE id=?1",
                [first_backup.backup_id.to_string()],
            )?;
            Ok(())
        })
        .expect("推进每日窗口");
    assert!(
        crate::application::backup_service::BackupService::automatic_once(&database, &root.paths,)
            .expect("每日窗口到期后创建")
            .is_some()
    );

    SettingsService::save(
        &database,
        &policy_request(Uuid::new_v4(), 1, BackupPolicy::Manual),
    )
    .expect("设置手动备份");
    ProviderService::save(&database, &create_request("手动策略不触发自动备份"))
        .expect("写入 Provider");
    assert!(
        crate::application::backup_service::BackupService::automatic_once(&database, &root.paths,)
            .expect("检查手动策略")
            .is_none()
    );
}

#[test]
fn backup_storage_usage_scans_all_fixed_backup_files() {
    let root = TestRoot::new();
    let database_backup = root.paths.database_backup_dir.join("unindexed.db");
    let encrypted_dir = root.paths.encrypted_backup_dir.join("nested");
    fs::create_dir_all(&encrypted_dir).expect("创建加密恢复点目录");
    fs::write(&database_backup, b"db-bytes").expect("写入数据库备份样例");
    fs::write(encrypted_dir.join("point.adbk"), b"encrypted-bytes").expect("写入加密恢复点样例");

    let usage = crate::platform::backup::storage_usage(&root.paths);
    assert_eq!(usage.total_bytes, 8 + 15);
    assert_eq!(usage.file_count, 2);
    assert_eq!(usage.issue_count, 0);
}

#[test]
fn backup_create_stops_when_backup_directory_reaches_capacity_limit() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let oversized_path = root.paths.backup_dir.join("capacity-marker.bin");
    let file = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&oversized_path)
        .expect("创建容量边界样例");
    file.set_len(2 * 1024 * 1024 * 1024)
        .expect("设置容量边界样例大小");
    drop(file);

    let error = crate::application::backup_service::BackupService::create(
        &database,
        &root.paths,
        &BackupCreateRequest {
            operation_id: Uuid::new_v4(),
            backup_type: "database".into(),
            confirm: true,
        },
    )
    .expect_err("容量达到上限时应停止写入");
    assert!(matches!(
        error.code,
        crate::domain::ErrorCode::BackupUnavailable
    ));
    let connection = database.connection.lock().expect("读取数据库");
    assert_eq!(
        connection
            .query_row(
                "SELECT COUNT(*) FROM operations WHERE operation_kind='backup'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .expect("读取备份操作数量"),
        0
    );
}

#[cfg(unix)]
#[test]
fn backup_storage_usage_does_not_follow_symlinks() {
    let root = TestRoot::new();
    let external_dir = root.root.join("outside-backups");
    fs::create_dir_all(&external_dir).expect("创建外部目录");
    fs::write(external_dir.join("secret-size.bin"), vec![0; 4096]).expect("写入外部文件");
    std::os::unix::fs::symlink(&external_dir, root.paths.backup_dir.join("external"))
        .expect("创建符号链接");

    let usage = crate::platform::backup::storage_usage(&root.paths);
    assert_eq!(usage.total_bytes, 0);
    assert_eq!(usage.file_count, 0);
    assert_eq!(usage.issue_count, 1);
}

#[test]
fn backup_cleanup_removes_only_verified_owned_database_files() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let backup = crate::application::backup_service::BackupService::create(
        &database,
        &root.paths,
        &BackupCreateRequest {
            operation_id: Uuid::new_v4(),
            backup_type: "database".into(),
            confirm: true,
        },
    )
    .expect("创建数据库备份");
    database
        .transaction(|transaction| {
            transaction.execute(
                "UPDATE backup_records SET created_at=0 WHERE id=?1",
                [backup.backup_id.to_string()],
            )?;
            Ok(())
        })
        .expect("调整隔离备份时间");
    let result = crate::application::backup_service::BackupService::cleanup(
        &database,
        &root.paths,
        &BackupCleanupRequest {
            operation_id: Uuid::new_v4(),
            confirm: true,
        },
    )
    .expect("清理旧备份");
    assert_eq!(result.removed_count, 1);
    assert!(
        !root
            .paths
            .database_backup_dir
            .join(format!("{}.db", backup.backup_id))
            .exists()
    );
    assert!(
        database
            .list_backups(&BackupListRequest {
                cursor: None,
                limit: 20,
                backup_type: Some("database".into()),
            })
            .unwrap()
            .items
            .iter()
            .all(|item| item.backup_id != backup.backup_id)
    );
}

#[test]
fn backup_cleanup_removes_index_after_backup_body_was_deleted_before_interruption() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let backup = crate::application::backup_service::BackupService::create(
        &database,
        &root.paths,
        &BackupCreateRequest {
            operation_id: Uuid::new_v4(),
            backup_type: "database".into(),
            confirm: true,
        },
    )
    .expect("创建数据库备份");
    database
        .transaction(|transaction| {
            transaction.execute(
                "UPDATE backup_records SET created_at=0 WHERE id=?1",
                [backup.backup_id.to_string()],
            )?;
            Ok(())
        })
        .expect("调整隔离备份时间");
    let backup_path = root
        .paths
        .database_backup_dir
        .join(format!("{}.db", backup.backup_id));
    fs::remove_file(&backup_path).expect("模拟清理正文后进程中断");

    let result = crate::application::backup_service::BackupService::cleanup(
        &database,
        &root.paths,
        &BackupCleanupRequest {
            operation_id: Uuid::new_v4(),
            confirm: true,
        },
    )
    .expect("重试清理");

    assert_eq!(result.removed_count, 1);
    assert_eq!(result.removed_bytes, 0);
    assert_eq!(result.failed_count, 0);
    assert!(
        database
            .list_backups(&BackupListRequest {
                cursor: None,
                limit: 20,
                backup_type: Some("database".into()),
            })
            .unwrap()
            .items
            .iter()
            .all(|item| item.backup_id != backup.backup_id)
    );
}

#[test]
fn backup_cleanup_preserves_backup_referenced_by_pending_operation() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let backup = crate::application::backup_service::BackupService::create(
        &database,
        &root.paths,
        &BackupCreateRequest {
            operation_id: Uuid::new_v4(),
            backup_type: "database".into(),
            confirm: true,
        },
    )
    .expect("创建数据库备份");
    database
        .transaction(|transaction| {
            transaction.execute(
                "UPDATE backup_records SET created_at=0 WHERE id=?1",
                [backup.backup_id.to_string()],
            )?;
            let operation_id = Uuid::new_v4();
            transaction.execute(
                "INSERT INTO operations(operation_id,operation_kind,owner_kind,phase,status,created_at,updated_at) VALUES(?1,'config_publish','app','preparing','accepted',1,1)",
                [operation_id.to_string()],
            )?;
            transaction.execute(
                "INSERT INTO pending_operations(operation_id,tool_id,operation_type,request_hash,expected_revision,phase,created_at,updated_at) VALUES(?1,'codex','test','hash',0,'preparing',1,1)",
                [operation_id.to_string()],
            )?;
            transaction.execute(
                "INSERT INTO pending_operation_files(operation_id,file_path,tool_id,after_hash,rollback_backup_id,phase) VALUES(?1,'config.toml','codex','after',?2,'planned')",
                rusqlite::params![operation_id.to_string(), backup.backup_id.to_string()],
            )?;
            Ok(())
        })
        .expect("登记待完成引用");
    let result = crate::application::backup_service::BackupService::cleanup(
        &database,
        &root.paths,
        &BackupCleanupRequest {
            operation_id: Uuid::new_v4(),
            confirm: true,
        },
    )
    .expect("执行备份清理");
    assert_eq!(result.removed_count, 0);
    assert_eq!(result.protected_count, 1);
    assert!(
        root.paths
            .database_backup_dir
            .join(format!("{}.db", backup.backup_id))
            .is_file()
    );
    assert!(
        database
            .list_backups(&BackupListRequest {
                cursor: None,
                limit: 20,
                backup_type: Some("database".into()),
            })
            .unwrap()
            .items
            .iter()
            .any(|item| item.backup_id == backup.backup_id)
    );
}

#[test]
fn operation_status_reports_pending_file_hash_state_without_exposing_absolute_path() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let target = root.paths.config_dir.join("pending.toml");
    std::fs::write(&target, b"before = true\n").expect("写入待发布目标");
    let operation_id = Uuid::new_v4();
    let before_hash = crate::platform::filesystem::sha256_bytes(b"before = true\n");
    let after_hash = crate::platform::filesystem::sha256_bytes(b"after = true\n");
    database
        .transaction(|transaction| {
            transaction.execute(
                "INSERT INTO operations(operation_id,operation_kind,owner_kind,phase,status,created_at,updated_at) VALUES(?1,'config_publish','tool','preparing','accepted',1,1)",
                [operation_id.to_string()],
            )?;
            transaction.execute(
                "INSERT INTO pending_operations(operation_id,tool_id,operation_type,request_hash,expected_revision,phase,created_at,updated_at) VALUES(?1,'codex','set_provider','hash',0,'prepared',1,1)",
                [operation_id.to_string()],
            )?;
            transaction.execute(
                "INSERT INTO pending_operation_files(operation_id,file_path,tool_id,before_hash,after_hash,phase) VALUES(?1,?2,'codex',?3,?4,'staged')",
                rusqlite::params![operation_id.to_string(), target.to_string_lossy(), before_hash, after_hash],
            )?;
            Ok(())
        })
        .expect("登记待发布文件");
    let status = database
        .operation_status(operation_id)
        .expect("读取操作状态");
    assert_eq!(status.files.len(), 1);
    assert!(matches!(status.files[0].state, OperationFileState::Before));
    assert!(status.files[0].path_id.starts_with("path-"));
    assert!(
        !status.files[0]
            .path_id
            .contains(target.to_string_lossy().as_ref())
    );
    assert_eq!(
        status.files[0].actual_hash.as_deref(),
        Some(before_hash.as_str())
    );
}

#[test]
fn backup_cleanup_preserves_tampered_database_file_and_reports_failure() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let backup = crate::application::backup_service::BackupService::create(
        &database,
        &root.paths,
        &BackupCreateRequest {
            operation_id: Uuid::new_v4(),
            backup_type: "database".into(),
            confirm: true,
        },
    )
    .expect("创建数据库备份");
    database
        .transaction(|transaction| {
            transaction.execute(
                "UPDATE backup_records SET created_at=0 WHERE id=?1",
                [backup.backup_id.to_string()],
            )?;
            Ok(())
        })
        .expect("调整隔离备份时间");
    let backup_path = root
        .paths
        .database_backup_dir
        .join(format!("{}.db", backup.backup_id));
    fs::write(&backup_path, b"tampered").expect("篡改备份文件");
    let result = crate::application::backup_service::BackupService::cleanup(
        &database,
        &root.paths,
        &BackupCleanupRequest {
            operation_id: Uuid::new_v4(),
            confirm: true,
        },
    )
    .expect("执行备份清理");
    assert_eq!(result.removed_count, 0);
    assert_eq!(result.failed_count, 1);
    assert!(backup_path.is_file());
    assert!(
        database
            .list_backups(&BackupListRequest {
                cursor: None,
                limit: 20,
                backup_type: Some("database".into()),
            })
            .unwrap()
            .items
            .iter()
            .any(|item| item.backup_id == backup.backup_id)
    );
}

#[test]
fn session_search_and_usage_summary_preserve_unknown_values() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let session_id = Uuid::new_v4();
    let message_id = Uuid::new_v4();
    let attempt_id = Uuid::new_v4();
    {
        let connection = database.connection.lock().expect("读取数据库");
        connection.execute("INSERT INTO sessions(id,tool_id,source_session_id,title,source_path,started_at,updated_at) VALUES(?1,'codex',?2,?3,?4,?5,?5)", rusqlite::params![session_id.to_string(), "source-1", "部署任务", "sessions/source-1.jsonl", 1000_i64]).expect("写入会话");
        connection.execute("INSERT INTO session_messages(id,session_id,sequence,message_type,content,metadata_json,created_at) VALUES(?1,?2,0,'text',?3,'{}',1000)", rusqlite::params![message_id.to_string(), session_id.to_string(), "请检查发布日志"]).expect("写入消息");
        connection.execute("INSERT INTO request_logs(attempt_id,request_id,tool_id,data_source,is_final_attempt,is_success,input_tokens,output_tokens,latency_ms,pricing_status,created_at) VALUES(?1,'request-1','codex','codex_session',1,1,NULL,20,100,'unpriced',1000)", rusqlite::params![attempt_id.to_string()]).expect("写入用量");
    }
    let page = database
        .list_sessions(&SessionQuery {
            cursor: None,
            limit: 20,
            tool: None,
            project_id: None,
            from_utc: None,
            to_utc: None,
            title_query: Some("部署".into()),
            directory_id: None,
            message_query: Some("发布".into()),
            session_id: None,
            source_session_id_query: None,
        })
        .expect("搜索会话");
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].message_list.len(), 1);
    let external_id_page = database
        .list_sessions(&SessionQuery {
            cursor: None,
            limit: 20,
            tool: None,
            project_id: None,
            from_utc: None,
            to_utc: None,
            title_query: None,
            directory_id: None,
            message_query: None,
            session_id: None,
            source_session_id_query: Some("source-1".into()),
        })
        .expect("按原始会话 ID 搜索");
    assert_eq!(external_id_page.items.len(), 1);
    let summary = database
        .usage_summary(&UsageQuery {
            cursor: None,
            limit: 20,
            from_utc: None,
            to_utc: None,
            tool: None,
            provider_id: None,
            model_id: None,
            data_source: None,
        })
        .expect("统计用量");
    assert_eq!(summary.request_count, 1);
    assert_eq!(summary.output_tokens, Some(20));
    assert_eq!(summary.input_tokens, None);
    assert_eq!(summary.unknown_usage_attempt_count, 1);
    assert_eq!(summary.cost_nano_usd, None);
    let session_summary = database
        .usage_summary(&UsageQuery {
            cursor: None,
            limit: 20,
            from_utc: None,
            to_utc: None,
            tool: None,
            provider_id: None,
            model_id: None,
            data_source: Some(UsageDataSource::CodexSession),
        })
        .expect("按数据来源筛选用量");
    assert_eq!(session_summary.request_count, 1);
    let routing_summary = database
        .usage_summary(&UsageQuery {
            cursor: None,
            limit: 20,
            from_utc: None,
            to_utc: None,
            tool: None,
            provider_id: None,
            model_id: None,
            data_source: Some(UsageDataSource::Routing),
        })
        .expect("筛选不存在的数据来源");
    assert_eq!(routing_summary.request_count, 0);
    let session_trend = database
        .usage_trend(&UsageQuery {
            cursor: None,
            limit: 20,
            from_utc: None,
            to_utc: None,
            tool: None,
            provider_id: None,
            model_id: None,
            data_source: Some(UsageDataSource::CodexSession),
        })
        .expect("按来源查询趋势");
    assert_eq!(session_trend.len(), 1);
    assert_eq!(session_trend[0].request_count, 1);
    let trend = crate::application::usage_service::UsageService::trend(
        &database,
        &UsageQuery {
            cursor: None,
            limit: 20,
            from_utc: None,
            to_utc: None,
            tool: None,
            provider_id: None,
            model_id: None,
            data_source: None,
        },
    )
    .expect("查询用量趋势");
    assert_eq!(trend.len(), 1);
    assert_eq!(trend[0].request_count, 1);
    let markdown = crate::application::session_service::SessionService::export_markdown(
        &database,
        &MemoryCredentialStore(Mutex::new(HashMap::new())),
        &SessionExportRequest { session_id },
    )
    .expect("导出会话");
    assert!(markdown.content.contains("部署任务"));
    assert!(markdown.content.contains("请检查发布日志"));
    assert_eq!(markdown.byte_size, markdown.content.len() as u64);
    assert_eq!(markdown.file_name, "agent-dock-session.md");
    assert_eq!(
        markdown.content_hash,
        crate::platform::filesystem::sha256_bytes(markdown.content.as_bytes())
    );
}

#[test]
fn session_message_fts_tracks_insert_update_and_delete() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let session_id = Uuid::new_v4();
    let message_id = Uuid::new_v4();
    {
        let connection = database.connection.lock().expect("读取数据库");
        connection
            .execute(
                "INSERT INTO sessions(id,tool_id,source_session_id,source_path,updated_at) VALUES(?1,'codex',?2,?3,0)",
                rusqlite::params![session_id.to_string(), "fts-source", "sessions/fts.jsonl"],
            )
            .expect("写入会话");
        connection
            .execute(
                "INSERT INTO session_messages(id,session_id,sequence,message_type,content,metadata_json) VALUES(?1,?2,0,'text',?3,'{}')",
                rusqlite::params![message_id.to_string(), session_id.to_string(), "release verification"],
            )
            .expect("写入全文消息");
    }
    let query = |message_query: &str| {
        database
            .list_sessions(&SessionQuery {
                cursor: None,
                limit: 20,
                tool: None,
                project_id: None,
                from_utc: None,
                to_utc: None,
                title_query: None,
                directory_id: None,
                message_query: Some(message_query.into()),
                session_id: None,
                source_session_id_query: None,
            })
            .expect("全文搜索")
            .items
            .len()
    };
    assert_eq!(query("release"), 1);
    {
        let connection = database.connection.lock().expect("读取数据库");
        connection
            .execute(
                "UPDATE session_messages SET content='deployment verification' WHERE id=?1",
                [message_id.to_string()],
            )
            .expect("更新全文消息");
    }
    assert_eq!(query("release"), 0);
    assert_eq!(query("deployment"), 1);
    {
        let connection = database.connection.lock().expect("读取数据库");
        connection
            .execute(
                "DELETE FROM session_messages WHERE id=?1",
                [message_id.to_string()],
            )
            .expect("删除全文消息");
    }
    assert_eq!(query("deployment"), 0);
}

#[test]
fn session_delete_has_explicit_index_scope_and_preserves_usage_logs() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let first_id = Uuid::new_v4();
    let second_id = Uuid::new_v4();
    let message_id = Uuid::new_v4();
    database
        .transaction(|transaction| {
            transaction.execute("INSERT INTO session_files(file_path,tool_id,file_size,byte_offset,index_status) VALUES('codex/events.jsonl','codex',42,42,'indexed')", [])?;
            transaction.execute("INSERT INTO sessions(id,tool_id,source_session_id,source_path,title,updated_at) VALUES(?1,'codex','first','codex/events.jsonl','第一条',1)", [first_id.to_string()])?;
            transaction.execute("INSERT INTO sessions(id,tool_id,source_session_id,source_path,title,updated_at) VALUES(?1,'codex','second','codex/events.jsonl','第二条',1)", [second_id.to_string()])?;
            transaction.execute("INSERT INTO session_messages(id,session_id,sequence,message_type,content) VALUES(?1,?2,0,'text','保留的正文')", rusqlite::params![message_id.to_string(), first_id.to_string()])?;
            transaction.execute("INSERT INTO request_logs(attempt_id,request_id,tool_id,data_source,is_final_attempt,is_success,created_at) VALUES(?1,'request-session','codex','codex_session',1,1,1)", [Uuid::new_v4().to_string()])?;
            Ok(())
    })
    .expect("写入会话夹具");
    let indexed_preview = database
        .preview_session_delete(&SessionDeletePreviewRequest {
            session_id_list: vec![first_id],
            index_scope: SessionDeleteScope::IndexedSessions,
        })
        .expect("预览单会话删除范围");
    assert_eq!(indexed_preview.session_count, 1);
    assert_eq!(indexed_preview.message_count, 1);
    assert_eq!(indexed_preview.source_file_count, 1);
    let source_preview = database
        .preview_session_delete(&SessionDeletePreviewRequest {
            session_id_list: vec![first_id],
            index_scope: SessionDeleteScope::SourceFiles,
        })
        .expect("预览源文件删除范围");
    assert_eq!(source_preview.session_count, 2);
    assert_eq!(source_preview.message_count, 1);
    let concurrent_id = Uuid::new_v4();
    database
        .transaction(|transaction| {
            transaction.execute("INSERT INTO sessions(id,tool_id,source_session_id,source_path,title,updated_at) VALUES(?1,'codex','concurrent','codex/events.jsonl','并发新增',2)", [concurrent_id.to_string()])?;
            Ok(())
        })
        .expect("模拟预览后的并发索引");
    let stale_request = SessionDeleteRequest {
        operation_id: Uuid::new_v4(),
        session_id_list: vec![first_id],
        index_scope: SessionDeleteScope::SourceFiles,
        expected_scope_sha256: source_preview.scope_sha256.clone(),
        confirm: true,
    };
    assert!(matches!(
        SessionService::delete(&database, &stale_request)
            .expect_err("删除范围变化后必须拒绝")
            .code,
        ErrorCode::Conflict
    ));
    assert!(SessionService::get(&database, first_id).is_ok());
    assert!(SessionService::get(&database, second_id).is_ok());
    assert!(SessionService::get(&database, concurrent_id).is_ok());
    database
        .transaction(|transaction| {
            transaction.execute(
                "DELETE FROM sessions WHERE id=?1",
                [concurrent_id.to_string()],
            )?;
            Ok(())
        })
        .expect("清理并发索引夹具");
    let request = SessionDeleteRequest {
        operation_id: Uuid::new_v4(),
        session_id_list: vec![first_id],
        index_scope: SessionDeleteScope::IndexedSessions,
        expected_scope_sha256: indexed_preview.scope_sha256,
        confirm: true,
    };
    let accepted = SessionService::delete(&database, &request).expect("删除索引会话");
    assert_eq!(accepted.status, "completed");
    assert!(SessionService::get(&database, first_id).is_err());
    assert!(SessionService::get(&database, second_id).is_ok());
    let remaining_log_count: i64 = database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM request_logs WHERE request_id='request-session'",
            [],
            |row| row.get(0),
        )
        .expect("读取用量记录");
    assert_eq!(remaining_log_count, 1);
    assert_eq!(
        SessionService::delete(&database, &request)
            .expect("删除操作重放")
            .operation_id,
        request.operation_id
    );
    let current_source_preview = database
        .preview_session_delete(&SessionDeletePreviewRequest {
            session_id_list: vec![second_id],
            index_scope: SessionDeleteScope::SourceFiles,
        })
        .expect("重新预览当前源文件索引范围");
    let source_file_request = SessionDeleteRequest {
        operation_id: Uuid::new_v4(),
        session_id_list: vec![second_id],
        index_scope: SessionDeleteScope::SourceFiles,
        expected_scope_sha256: current_source_preview.scope_sha256,
        confirm: true,
    };
    SessionService::delete(&database, &source_file_request).expect("删除源文件索引");
    assert!(SessionService::get(&database, second_id).is_err());
    let cursor = database
        .session_file_cursor("codex/events.jsonl")
        .expect("读取索引游标")
        .expect("游标仍保留");
    assert_eq!(cursor.1, 0);
    assert_eq!(cursor.2, 0);
}

#[test]
fn pricing_user_override_uses_cas_and_operation_id() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let patch = PricingPatch {
        model_id: "model-x".into(),
        provider_id: None,
        model_record_id: None,
        display_name: "模型 X".into(),
        input_price_nano_usd: Some(100),
        output_price_nano_usd: Some(200),
        cache_read_price_nano_usd: None,
        cache_write_price_nano_usd: None,
        expected_revision: 0,
        confirm: true,
    };
    let saved = crate::application::pricing_service::PricingService::save(
        &database,
        Uuid::new_v4(),
        &patch,
    )
    .expect("保存价格");
    assert_eq!(saved.price_source, "user");
    let updated_patch = PricingPatch {
        expected_revision: saved.revision,
        output_price_nano_usd: Some(300),
        ..patch.clone()
    };
    let updated = crate::application::pricing_service::PricingService::save(
        &database,
        Uuid::new_v4(),
        &updated_patch,
    )
    .expect("CAS 更新价格");
    assert_eq!(updated.output_price_nano_usd, Some(300));
    assert!(
        crate::application::pricing_service::PricingService::save(
            &database,
            Uuid::new_v4(),
            &PricingPatch {
                expected_revision: 0,
                ..patch
            },
        )
        .is_err()
    );
}

#[test]
fn usage_metrics_count_final_outcomes_and_preserve_unknown_and_empty_samples() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let query = UsageQuery {
        cursor: None,
        limit: 20,
        from_utc: None,
        to_utc: None,
        tool: Some(ToolId::Codex),
        provider_id: None,
        model_id: None,
        data_source: None,
    };
    let empty = database.usage_summary(&query).expect("空数据返回未知指标");
    assert_eq!(empty.request_count, 0);
    assert_eq!(empty.unknown_usage_attempt_count, 0);
    assert_eq!(empty.failure_rate, None);
    assert_eq!(empty.cache_hit_rate, None);
    assert_eq!(empty.output_tokens_per_second, None);
    database.transaction(|transaction| {
        for (request_id, is_final, outcome, output, duration, first_byte) in [
            ("retry", false, Some(false), Some(10_i64), None, None),
            ("retry", true, Some(true), Some(30), Some(1000_i64), Some(100_i64)),
            ("failed", true, Some(false), Some(20), Some(2000), Some(200)),
            ("unknown", true, None, None, Some(3000), Some(300)),
            ("running", false, Some(true), Some(99), None, None),
        ] {
            transaction.execute("INSERT INTO request_logs(attempt_id,request_id,tool_id,data_source,requested_model,is_final_attempt,is_success,input_tokens,cache_read_tokens,output_tokens,request_latency_ms,request_first_byte_ms,created_at) VALUES(?1,?2,'codex','routing','model-a',?3,?4,100,100,?5,?6,?7,1000)", rusqlite::params![Uuid::new_v4().to_string(), request_id, is_final, outcome, output, duration, first_byte])?;
        }
        Ok(())
    }).expect("写入重试、未知与运行中样本");
    let summary = database.usage_summary(&query).expect("计算真实指标");
    assert_eq!(summary.request_count, 3);
    assert_eq!(summary.attempt_count, 5);
    assert_eq!(summary.success_count, 1);
    assert_eq!(summary.failed_count, 1);
    assert_eq!(summary.outcome_sample_count, 2);
    assert_eq!(summary.failure_rate, Some(0.5));
    assert_eq!(summary.cache_hit_rate, Some(0.5));
    assert_eq!(summary.output_tokens_per_second, Some(20.0));
    assert_eq!(summary.output_rate_sample_count, 2);
    assert_eq!(summary.latency_average_ms, Some(2000));
    assert_eq!(summary.first_byte_average_ms, Some(200));
    assert_eq!(summary.unknown_usage_attempt_count, 1);
    let trend_point = &database.usage_trend(&query).expect("统计日趋势")[0];
    assert_eq!(trend_point.request_count, 3);
    assert_eq!(trend_point.latency_average_ms, Some(2000));
    assert_eq!(trend_point.first_byte_average_ms, Some(200));
    assert!(
        (trend_point.output_tokens_per_second.unwrap() - (60.0 * 1000.0 / 3000.0)).abs() < 1e-9
    );
    assert_eq!(
        trend_point.output_tokens_per_second,
        summary.output_tokens_per_second
    );
    assert_eq!(trend_point.output_rate_sample_count, 2);
    assert_eq!(trend_point.outcome_sample_count, 2);
    assert_eq!(trend_point.failure_rate, Some(0.5));
    assert_eq!(trend_point.cache_sample_count, 4);
    assert_eq!(trend_point.cache_hit_rate, Some(0.5));
    let rollup_count: i64 = database
        .connection
        .lock()
        .expect("读取归档表")
        .query_row("SELECT COUNT(*) FROM usage_daily_rollups", [], |row| {
            row.get(0)
        })
        .expect("读取归档数量");
    assert_eq!(rollup_count, 1);
    database
        .transaction(|transaction| {
            transaction.execute(
                "UPDATE request_logs SET cache_read_tokens=NULL WHERE request_id='unknown'",
                [],
            )?;
            Ok(())
        })
        .expect("注入未知缓存量");
    assert_eq!(
        database
            .usage_summary(&query)
            .expect("未知缓存不能作为零命中")
            .cache_hit_rate,
        None
    );
}

#[test]
fn usage_trend_returns_complete_leap_year_for_heatmap_even_with_list_limit() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let day_millis = 86_400_000_i64;
    let first_day = 1_704_067_200_000_i64; // 2024-01-01T00:00:00Z
    database
        .transaction(|transaction| {
            for day_index in 0..366_i64 {
                let created_at = first_day + day_index * day_millis;
                transaction.execute(
                    "INSERT INTO request_logs(attempt_id,request_id,tool_id,data_source,requested_model,is_final_attempt,is_success,input_tokens,output_tokens,pricing_status,created_at) VALUES(?1,?2,'codex','routing','heatmap-model',1,1,10,20,'unpriced',?3)",
                    rusqlite::params![Uuid::new_v4().to_string(), format!("heatmap-{day_index}"), created_at],
                )?;
            }
            Ok(())
        })
        .expect("写入闰年逐日用量");

    let trend = database
        .usage_trend(&UsageQuery {
            cursor: None,
            limit: 1,
            from_utc: Some(first_day),
            to_utc: Some(first_day + 365 * day_millis + day_millis - 1),
            tool: Some(crate::domain::ToolId::Codex),
            provider_id: None,
            model_id: Some("heatmap-model".into()),
            data_source: Some(UsageDataSource::Routing),
        })
        .expect("读取完整闰年趋势");

    assert_eq!(trend.len(), 366);
    assert_eq!(
        trend.first().map(|point| point.usage_date.as_str()),
        Some("2024-01-01")
    );
    assert_eq!(
        trend.last().map(|point| point.usage_date.as_str()),
        Some("2024-12-31")
    );
    assert!(trend.iter().all(|point| point.request_count == 1));
}

#[test]
fn usage_archive_removes_only_expired_complete_requests_and_preserves_dimensions() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let now = crate::domain::unix_millis().expect("读取当前时间");
    let old_timestamp = now - 40 * 86_400_000;
    let recent_timestamp = now - 5 * 86_400_000;
    let final_provider = Uuid::new_v4();
    let retry_provider = Uuid::new_v4();

    database
        .transaction(|transaction| {
            transaction.execute(
                "INSERT INTO request_logs(
                    attempt_id,request_id,tool_id,data_source,provider_id,requested_model,actual_model,pricing_model,
                    is_final_attempt,is_success,input_tokens,output_tokens,request_latency_ms,created_at
                ) VALUES(?1,'expired-request','codex','routing',?2,'retry-model','retry-actual','retry-price',0,0,10,5,100,?3)",
                rusqlite::params![Uuid::new_v4().to_string(), retry_provider.to_string(), old_timestamp],
            )?;
            transaction.execute(
                "INSERT INTO request_logs(
                    attempt_id,request_id,tool_id,data_source,provider_id,requested_model,actual_model,pricing_model,
                    is_final_attempt,is_success,input_tokens,output_tokens,request_latency_ms,created_at
                ) VALUES(?1,'expired-request','codex','routing',?2,'final-model','final-actual','final-price',1,1,20,30,200,?3)",
                rusqlite::params![Uuid::new_v4().to_string(), final_provider.to_string(), old_timestamp],
            )?;
            transaction.execute(
                "INSERT INTO request_logs(attempt_id,request_id,tool_id,data_source,is_final_attempt,is_success,created_at)
                 VALUES(?1,'active-request','codex','routing',0,NULL,?2)",
                rusqlite::params![Uuid::new_v4().to_string(), old_timestamp],
            )?;
            transaction.execute(
                "INSERT INTO request_logs(attempt_id,request_id,tool_id,data_source,is_final_attempt,is_success,output_tokens,created_at)
                 VALUES(?1,'cross-cutoff','codex','routing',0,0,5,?2)",
                rusqlite::params![Uuid::new_v4().to_string(), old_timestamp],
            )?;
            transaction.execute(
                "INSERT INTO request_logs(attempt_id,request_id,tool_id,data_source,is_final_attempt,is_success,output_tokens,created_at)
                 VALUES(?1,'cross-cutoff','codex','routing',1,1,10,?2)",
                rusqlite::params![Uuid::new_v4().to_string(), recent_timestamp],
            )?;
            transaction.execute(
                "INSERT INTO request_logs(attempt_id,request_id,tool_id,data_source,is_final_attempt,is_success,output_tokens,created_at)
                 VALUES(?1,'recent-request','codex','routing',1,1,8,?2)",
                rusqlite::params![Uuid::new_v4().to_string(), recent_timestamp],
            )?;
            Ok(())
        })
        .expect("写入归档夹具");

    database.archive_expired_usage().expect("归档过期用量");
    let remaining_count: i64 = database
        .connection
        .lock()
        .expect("读取数据库")
        .query_row("SELECT COUNT(*) FROM request_logs", [], |row| row.get(0))
        .expect("读取剩余明细");
    assert_eq!(remaining_count, 4);
    let rollup: (i64, String, String, String, String, i64) = database
        .connection
        .lock()
        .expect("读取归档表")
        .query_row(
            "SELECT request_count,provider_id,requested_model,actual_model,pricing_model,cache_unknown_attempt_count
             FROM usage_daily_rollups WHERE provider_id=?1",
            [final_provider.to_string()],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                ))
            },
        )
        .expect("读取按维度归档");
    assert_eq!(
        rollup,
        (
            1,
            final_provider.to_string(),
            "final-model".into(),
            "final-actual".into(),
            "final-price".into(),
            1
        )
    );

    database.archive_expired_usage().expect("重复归档应幂等");
    let (rollup_count, attempt_count): (i64, i64) = database
        .connection
        .lock()
        .expect("读取归档表")
        .query_row(
            "SELECT COUNT(*),COALESCE(SUM(attempt_count),0) FROM usage_daily_rollups",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("读取归档计数");
    assert_eq!(rollup_count, 2);
    assert_eq!(attempt_count, 2);

    database
        .transaction(|transaction| {
            transaction.execute(
                "INSERT INTO request_logs(
                    attempt_id,request_id,tool_id,data_source,provider_id,requested_model,actual_model,pricing_model,
                    is_final_attempt,is_success,input_tokens,output_tokens,request_latency_ms,created_at
                ) VALUES(?1,'expired-request-2','codex','routing',?2,'final-model','final-actual','final-price',1,1,7,9,150,?3)",
                rusqlite::params![Uuid::new_v4().to_string(), final_provider.to_string(), old_timestamp],
            )?;
            Ok(())
        })
        .expect("写入第二批过期用量");
    database
        .archive_expired_usage()
        .expect("归档第二批过期用量");
    let (final_request_count, final_attempt_count): (i64, i64) = database
        .connection
        .lock()
        .expect("读取追加归档")
        .query_row(
            "SELECT request_count,attempt_count FROM usage_daily_rollups WHERE provider_id=?1",
            [final_provider.to_string()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("读取追加维度");
    assert_eq!((final_request_count, final_attempt_count), (2, 2));

    let filtered_trend = database
        .usage_trend(&UsageQuery {
            cursor: None,
            limit: 20,
            from_utc: None,
            to_utc: None,
            tool: Some(crate::domain::ToolId::Codex),
            provider_id: Some(final_provider),
            model_id: Some("final-model".into()),
            data_source: None,
        })
        .expect("按 Provider 和模型查询归档趋势");
    assert_eq!(
        filtered_trend
            .iter()
            .map(|point| point.request_count)
            .sum::<u64>(),
        2
    );
    let archived_rate = database
        .usage_summary(&UsageQuery {
            cursor: None,
            limit: 20,
            from_utc: None,
            to_utc: None,
            tool: Some(crate::domain::ToolId::Codex),
            provider_id: Some(final_provider),
            model_id: Some("final-model".into()),
            data_source: Some(UsageDataSource::Routing),
        })
        .expect("按最终 Provider 查询归档速率");
    assert_eq!(
        archived_rate.output_tokens_per_second,
        Some(44.0 * 1000.0 / 350.0)
    );
    assert_eq!(archived_rate.output_rate_sample_count, 2);
}

#[test]
fn usage_summary_merges_archived_rollups_and_live_details() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let old_timestamp = crate::domain::unix_millis().expect("读取当前时间") - 40 * 86_400_000;
    let recent_timestamp = crate::domain::unix_millis().expect("读取当前时间") - 2 * 86_400_000;
    let provider_id = Uuid::new_v4();

    database
        .transaction(|transaction| {
            transaction.execute(
                "INSERT INTO request_logs(
                    attempt_id,request_id,tool_id,data_source,provider_id,requested_model,
                    is_final_attempt,is_success,input_tokens,output_tokens,created_at
                ) VALUES(?1,'archived-summary','codex','routing',?2,'summary-model',1,1,NULL,22,?3)",
                rusqlite::params![
                    Uuid::new_v4().to_string(),
                    provider_id.to_string(),
                    old_timestamp
                ],
            )?;
            transaction.execute(
                "INSERT INTO request_logs(
                    attempt_id,request_id,tool_id,data_source,provider_id,requested_model,
                    is_final_attempt,is_success,input_tokens,output_tokens,created_at
                ) VALUES(?1,'live-summary','codex','routing',?2,'summary-model',1,1,3,4,?3)",
                rusqlite::params![
                    Uuid::new_v4().to_string(),
                    provider_id.to_string(),
                    recent_timestamp
                ],
            )?;
            Ok(())
        })
        .expect("写入摘要夹具");

    database.archive_expired_usage().expect("归档摘要夹具");
    let summary = database
        .usage_summary(&UsageQuery {
            cursor: None,
            limit: 20,
            from_utc: None,
            to_utc: None,
            tool: Some(crate::domain::ToolId::Codex),
            provider_id: Some(provider_id),
            model_id: Some("summary-model".into()),
            data_source: Some(UsageDataSource::Routing),
        })
        .expect("合并归档与当前明细");
    assert_eq!(summary.request_count, 2);
    assert_eq!(summary.attempt_count, 2);
    assert_eq!(summary.success_count, 2);
    assert_eq!(summary.input_tokens, Some(3));
    assert_eq!(summary.output_tokens, Some(26));
    assert_eq!(summary.unknown_usage_attempt_count, 1);
}

#[test]
fn usage_trend_uses_request_details_for_partial_utc_days() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let utc_day_millis = 86_400_000_i64;
    database
        .transaction(|transaction| {
            for (request_id, created_at) in [
                ("before-window", utc_day_millis + 3_600_000),
                ("inside-window", utc_day_millis + 12 * 3_600_000),
                ("after-window", utc_day_millis + 23 * 3_600_000),
            ] {
                transaction.execute(
                    "INSERT INTO request_logs(attempt_id,request_id,tool_id,data_source,requested_model,is_final_attempt,is_success,input_tokens,cache_read_tokens,output_tokens,created_at) VALUES(?1,?2,'codex','routing','model-a',1,1,10,10,5,?3)",
                    rusqlite::params![Uuid::new_v4().to_string(), request_id, created_at],
                )?;
            }
            Ok(())
        })
        .expect("写入跨边界用量");
    let trend = database
        .usage_trend(&UsageQuery {
            cursor: None,
            limit: 20,
            from_utc: Some(utc_day_millis + 6 * 3_600_000),
            to_utc: Some(utc_day_millis + 18 * 3_600_000),
            tool: Some(ToolId::Codex),
            provider_id: None,
            model_id: None,
            data_source: None,
        })
        .expect("按明细统计非整日范围");
    assert_eq!(trend.len(), 1);
    assert_eq!(trend[0].usage_date, "1970-01-02");
    assert_eq!(trend[0].request_count, 1);
    assert_eq!(trend[0].cache_sample_count, 1);
    assert_eq!(trend[0].cache_hit_rate, Some(0.5));
}

#[test]
fn usage_output_rate_excludes_logical_requests_with_missing_attempt_usage() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let query = UsageQuery {
        cursor: None,
        limit: 20,
        from_utc: None,
        to_utc: None,
        tool: Some(ToolId::Codex),
        provider_id: None,
        model_id: None,
        data_source: None,
    };
    database
        .transaction(|transaction| {
            transaction.execute("INSERT INTO request_logs(attempt_id,request_id,tool_id,data_source,requested_model,is_final_attempt,is_success,output_tokens,request_latency_ms,request_first_byte_ms,created_at) VALUES(?1,'partial','codex','routing','model-a',0,0,NULL,NULL,NULL,1000)", [Uuid::new_v4().to_string()])?;
            transaction.execute("INSERT INTO request_logs(attempt_id,request_id,tool_id,data_source,requested_model,is_final_attempt,is_success,output_tokens,request_latency_ms,request_first_byte_ms,created_at) VALUES(?1,'partial','codex','routing','model-a',1,1,50,1000,100,1000)", [Uuid::new_v4().to_string()])?;
            Ok(())
        })
        .expect("写入缺失尝试用量");
    let summary = database.usage_summary(&query).expect("计算输出速率");
    assert_eq!(summary.request_count, 1);
    assert_eq!(summary.attempt_count, 2);
    assert_eq!(summary.output_tokens, Some(50));
    assert_eq!(summary.output_tokens_per_second, None);
    assert_eq!(summary.output_rate_sample_count, 0);
}

#[test]
fn session_preview_is_bounded_but_message_search_and_export_use_complete_history() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let session_id = Uuid::new_v4();
    database.transaction(|transaction| {
        transaction.execute("INSERT INTO sessions(id,tool_id,source_session_id,source_path,title,updated_at) VALUES(?1,'codex','source-long','sessions/fixture.jsonl','完整历史',0)", [session_id.to_string()])?;
        for sequence in 0..7 {
            transaction.execute("INSERT INTO session_messages(id,session_id,sequence,message_type,content,metadata_json) VALUES(?1,?2,?3,'text',?4,'{}')", rusqlite::params![Uuid::new_v4().to_string(), session_id.to_string(), sequence, format!("第 {sequence} 个事件")])?;
        }
        Ok(())
    }).expect("创建多事件会话");
    let page = database
        .list_sessions(&SessionQuery {
            cursor: None,
            limit: 20,
            tool: None,
            project_id: None,
            from_utc: None,
            to_utc: None,
            title_query: None,
            directory_id: None,
            message_query: Some("第 6".into()),
            session_id: None,
            source_session_id_query: None,
        })
        .expect("正文筛选不受预览范围限制");
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].message_list.len(), 3);
    assert_eq!(page.items[0].message_count, 7);
    assert!(page.items[0].has_more_messages);
    let complete = crate::application::session_service::SessionService::get(&database, session_id)
        .expect("获取完整会话");
    assert_eq!(complete.message_list.len(), 7);
    assert!(!complete.has_more_messages);
    let exported = crate::application::session_service::SessionService::export_markdown(
        &database,
        &MemoryCredentialStore(Mutex::new(HashMap::new())),
        &SessionExportRequest { session_id },
    )
    .expect("导出完整正文");
    assert!(exported.content.contains("第 6 个事件"));
    assert!(exported.content.contains("工具：`codex`"));
    assert!(!exported.content.contains("步骤"));
}

#[test]
fn session_message_page_uses_sequence_cursor_and_redacts_metadata() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let session_id = Uuid::new_v4();
    database
        .transaction(|transaction| {
            transaction.execute(
                "INSERT INTO sessions(id,tool_id,source_session_id,source_path,title,updated_at) VALUES(?1,'codex','paged','sessions/paged.jsonl','分页会话',0)",
                [session_id.to_string()],
            )?;
            for sequence in 0..5 {
                transaction.execute(
                    "INSERT INTO session_messages(id,session_id,sequence,message_type,content,metadata_json) VALUES(?1,?2,?3,'text',?4,?5)",
                    rusqlite::params![
                        Uuid::new_v4().to_string(),
                        session_id.to_string(),
                        sequence,
                        format!("事件 {sequence}"),
                        if sequence == 0 { r#"{"authorization":"Bearer secret"}"# } else { "{}" },
                    ],
                )?;
            }
            Ok(())
        })
        .expect("创建分页会话");

    let first_page = database
        .list_session_messages(&SessionMessageQuery {
            session_id,
            cursor: None,
            limit: 2,
            message_query: None,
            message_type: None,
        })
        .expect("读取首批会话消息");
    assert_eq!(first_page.items.len(), 2);
    assert_eq!(first_page.items[0].sequence, 0);
    assert_eq!(first_page.next_cursor.as_deref(), Some("2"));
    assert!(first_page.has_more);
    assert_eq!(
        first_page.items[0].metadata_json["authorization"],
        "<redacted>"
    );

    let second_page = database
        .list_session_messages(&SessionMessageQuery {
            session_id,
            cursor: first_page.next_cursor,
            limit: 10,
            message_query: None,
            message_type: None,
        })
        .expect("读取剩余会话消息");
    assert_eq!(second_page.items.len(), 3);
    assert_eq!(second_page.items[0].sequence, 2);
    assert!(!second_page.has_more);
    assert!(second_page.next_cursor.is_none());

    let searched_page = database
        .list_session_messages(&SessionMessageQuery {
            session_id,
            cursor: None,
            limit: 10,
            message_query: Some("事件 4".into()),
            message_type: None,
        })
        .expect("搜索全部会话消息");
    assert_eq!(searched_page.items.len(), 1);
    assert_eq!(searched_page.items[0].sequence, 4);

    database
        .connection
        .lock()
        .expect("更新消息类型")
        .execute(
            "UPDATE session_messages SET message_type='tool_call' WHERE session_id=?1 AND sequence=4",
            [session_id.to_string()],
        )
        .expect("设置工具调用类型");
    let typed_page = database
        .list_session_messages(&SessionMessageQuery {
            session_id,
            cursor: None,
            limit: 10,
            message_query: None,
            message_type: Some("tool_call".into()),
        })
        .expect("按事件类型筛选全部消息");
    assert_eq!(typed_page.items.len(), 1);
    assert_eq!(typed_page.items[0].sequence, 4);

    let literal_operator_page = database
        .list_session_messages(&SessionMessageQuery {
            session_id,
            cursor: None,
            limit: 10,
            message_query: Some("事件 OR 不存在".into()),
            message_type: None,
        })
        .expect("按字面搜索包含 FTS 运算符的文本");
    assert!(literal_operator_page.items.is_empty());
}

#[test]
fn session_get_bounds_large_message_history_but_complete_export_remains_available() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let session_id = Uuid::new_v4();
    database
        .transaction(|transaction| {
            transaction.execute(
                "INSERT INTO sessions(id,tool_id,source_session_id,source_path,title,updated_at) VALUES(?1,'codex','large','sessions/large.jsonl','长会话',0)",
                [session_id.to_string()],
            )?;
            for sequence in 0..201 {
                transaction.execute(
                    "INSERT INTO session_messages(id,session_id,sequence,message_type,content,metadata_json) VALUES(?1,?2,?3,'text',?4,'{}')",
                    rusqlite::params![
                        Uuid::new_v4().to_string(),
                        session_id.to_string(),
                        sequence,
                        format!("事件 {sequence}"),
                    ],
                )?;
            }
            Ok(())
        })
        .expect("创建长会话");

    let detail = SessionService::get(&database, session_id).expect("读取首批消息");
    assert_eq!(detail.message_count, 201);
    assert_eq!(detail.message_list.len(), 200);
    assert!(detail.has_more_messages);
    assert_eq!(detail.message_next_cursor.as_deref(), Some("200"));

    let exported = SessionService::export_markdown(
        &database,
        &MemoryCredentialStore(Mutex::new(HashMap::new())),
        &SessionExportRequest { session_id },
    )
    .expect("导出完整历史");
    assert!(exported.content.contains("事件 200"));
}

#[test]
fn session_export_preserves_structured_metadata_without_credentials() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let session_id = Uuid::new_v4();
    database
        .transaction(|transaction| {
            transaction.execute(
                "INSERT INTO sessions(id,tool_id,source_session_id,source_path,title,updated_at) VALUES(?1,'codex','structured','sessions/structured.jsonl','结构化会话',0)",
                [session_id.to_string()],
            )?;
            transaction.execute(
                "INSERT INTO session_messages(id,session_id,sequence,message_type,content,metadata_json) VALUES(?1,?2,0,'tool_call',NULL,?3)",
                rusqlite::params![
                    Uuid::new_v4().to_string(),
                    session_id.to_string(),
                    r#"{"name":"read_file","arguments":{"path":"README.md"},"authorization":"Bearer secret"}"#,
                ],
            )?;
            transaction.execute(
                "INSERT INTO session_messages(id,session_id,sequence,message_type,content,metadata_json) VALUES(?1,?2,1,'image',NULL,?3)",
                rusqlite::params![
                    Uuid::new_v4().to_string(),
                    session_id.to_string(),
                    r#"{"url":"file:///tmp/image.png"}"#,
                ],
            )?;
            Ok(())
        })
        .expect("写入结构化事件");
    let exported = crate::application::session_service::SessionService::export_markdown(
        &database,
        &MemoryCredentialStore(Mutex::new(HashMap::new())),
        &SessionExportRequest { session_id },
    )
    .expect("导出结构化会话");
    let viewed = crate::application::session_service::SessionService::get(&database, session_id)
        .expect("读取结构化会话");
    assert_eq!(
        viewed.message_list[0].metadata_json["authorization"],
        "<redacted>"
    );
    assert!(exported.content.contains("read_file"));
    assert!(exported.content.contains("<redacted>"));
    assert!(!exported.content.contains("Bearer secret"));
    assert!(exported.content.contains("图片引用保留"));
}

#[test]
fn pricing_rejects_unsigned_values_outside_sqlite_range() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let patch = PricingPatch {
        model_id: "large-price".into(),
        provider_id: None,
        model_record_id: None,
        display_name: "越界价格".into(),
        input_price_nano_usd: Some(u64::MAX),
        output_price_nano_usd: None,
        cache_read_price_nano_usd: None,
        cache_write_price_nano_usd: None,
        expected_revision: 0,
        confirm: true,
    };
    assert!(matches!(
        crate::application::pricing_service::PricingService::save(
            &database,
            Uuid::new_v4(),
            &patch
        )
        .expect_err("禁止绕回负数写库")
        .code,
        ErrorCode::InvalidInput
    ));
    assert!(matches!(
        database
            .get_pricing(&crate::domain::pricing::PricingQuery {
                provider_id: None,
                model_id: "large-price".into()
            })
            .expect_err("不写入越界价格")
            .code,
        ErrorCode::NotFound
    ));
}

#[test]
fn second_instance_cannot_write_and_reopen_preserves_provider() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("首次打开");
    let error = Database::open(&root.paths).err().expect("第二实例必须失败");
    assert!(matches!(error.code, ErrorCode::LockBusy));
    let provider = ProviderService::save(&database, &create_request("persisted")).expect("创建");
    drop(database);
    let reopened = Database::open(&root.paths).expect("重启打开");
    assert_eq!(
        reopened
            .get_provider(provider.provider_id)
            .expect("持久化对象")
            .name,
        "persisted"
    );
}

#[test]
fn provider_cas_and_operation_id_prevent_duplicates_and_conflicts() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let create = create_request("first");
    let first = ProviderService::save(&database, &create).expect("创建");
    let replay = ProviderService::save(&database, &create).expect("重复创建");
    assert_eq!(first.provider_id, replay.provider_id);
    assert_eq!(
        database
            .list_providers(None, None, 200)
            .expect("列表")
            .items
            .len(),
        1
    );
    let mut different = create.clone();
    different.patch.name = "different".into();
    assert!(matches!(
        ProviderService::save(&database, &different)
            .expect_err("操作 ID 冲突")
            .code,
        ErrorCode::OperationIdConflict
    ));
    let mut update = create.clone();
    update.operation_id = Uuid::new_v4();
    update.provider_id = Some(first.provider_id);
    update.patch.name = "updated".into();
    let updated = ProviderService::save(&database, &update).expect("更新");
    assert_eq!(updated.revision, 1);
    let mut stale = update.clone();
    stale.operation_id = Uuid::new_v4();
    assert!(matches!(
        ProviderService::save(&database, &stale)
            .expect_err("版本冲突")
            .code,
        ErrorCode::Conflict
    ));
    assert_eq!(
        database
            .get_provider(first.provider_id)
            .expect("保留对象")
            .name,
        "updated"
    );
}

#[test]
fn model_insert_failure_rolls_back_provider_and_revision() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let create = create_request("original");
    let first = ProviderService::save(&database, &create).expect("创建");
    database.transaction(|transaction| {transaction.execute_batch("CREATE TRIGGER fail_model BEFORE INSERT ON provider_models WHEN NEW.model_id='reject-me' BEGIN SELECT RAISE(ABORT,'injected failure'); END;")?;Ok(())}).expect("注入失败");
    let mut update = create.clone();
    update.operation_id = Uuid::new_v4();
    update.provider_id = Some(first.provider_id);
    update.patch.name = "changed".into();
    update.patch.models = vec!["reject-me".into()];
    assert!(ProviderService::save(&database, &update).is_err());
    let actual = database
        .get_provider(first.provider_id)
        .expect("读取真实对象");
    assert_eq!(actual.name, "original");
    assert_eq!(actual.revision, 0);
    assert_eq!(actual.models, vec!["model-a"]);
}

#[test]
fn retained_models_keep_capabilities_and_prices() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let create = create_request("original");
    let first = ProviderService::save(&database, &create).expect("创建");
    database.transaction(|transaction| {transaction.execute("UPDATE provider_models SET supports_vision=1,input_price_per_million_nano_usd=123 WHERE provider_id=?1",[first.provider_id.to_string()])?;Ok(())}).expect("记录已知模型信息");
    let mut update = create.clone();
    update.operation_id = Uuid::new_v4();
    update.provider_id = Some(first.provider_id);
    update.patch.name = "renamed".into();
    ProviderService::save(&database, &update).expect("更新名称");
    let connection = database.connection.lock().expect("读取真实数据");
    let values:(bool,i64)=connection.query_row("SELECT supports_vision,input_price_per_million_nano_usd FROM provider_models WHERE provider_id=?1",[first.provider_id.to_string()],|row|Ok((row.get(0)?,row.get(1)?))).expect("模型仍存在");
    assert_eq!(values, (true, 123));
}

#[test]
fn project_snapshot_save_list_and_cas_are_persistent() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let request = ProjectSaveRequest {
        operation_id: Uuid::new_v4(),
        project_id: None,
        expected_revision: 0,
        name: "工作项目".into(),
        directory_id: "projects/demo".into(),
        snapshot: ProjectSnapshot {
            tool_list: vec![ProjectToolSnapshot {
                tool_id: ToolId::Codex,
                mode: ToolMode::Direct,
                provider_id: None,
                provider_revision: None,
                provider_binding: None,
                resource_snapshot_list: Vec::new(),
                resource_id_list: vec![],
                source_revision: 0,
            }],
        },
        confirm: true,
    };
    let saved = ProjectService::save(&database, &request).expect("保存项目");
    assert_eq!(saved.directory_id, "projects/demo");
    let project_id = saved.project_id;
    let replay = ProjectService::save(&database, &request).expect("重复操作应返回已提交结果");
    assert_eq!(replay.project_id, project_id);
    let page = ProjectService::list(
        &database,
        &ProjectQuery {
            project_id: Some(project_id),
            query: None,
            cursor: None,
            limit: 20,
        },
    )
    .expect("查询项目");
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].snapshot.tool_list.len(), 1);
    let mut update = request;
    update.operation_id = Uuid::new_v4();
    update.project_id = Some(project_id);
    update.expected_revision = saved.revision;
    update.name = "更新项目".into();
    let updated = ProjectService::save(&database, &update).expect("更新项目");
    assert_eq!(updated.revision, 1);
    let mut stale = update;
    stale.operation_id = Uuid::new_v4();
    stale.expected_revision = saved.revision;
    stale.name = "过期更新".into();
    assert!(matches!(
        ProjectService::save(&database, &stale)
            .expect_err("旧版本应冲突")
            .code,
        ErrorCode::Conflict
    ));
}

#[test]
fn project_apply_preflight_reports_missing_resource_and_replays() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let project = ProjectService::save(
        &database,
        &ProjectSaveRequest {
            operation_id: Uuid::new_v4(),
            project_id: None,
            expected_revision: 0,
            name: "应用预检".into(),
            directory_id: "projects/apply-preflight".into(),
            snapshot: ProjectSnapshot {
                tool_list: vec![ProjectToolSnapshot {
                    tool_id: ToolId::Codex,
                    mode: ToolMode::Direct,
                    provider_id: Some(Uuid::new_v4()),
                    provider_revision: Some(0),
                    provider_binding: None,
                    resource_snapshot_list: Vec::new(),
                    resource_id_list: Vec::new(),
                    source_revision: 0,
                }],
            },
            confirm: true,
        },
    )
    .expect("保存项目");
    database
        .transaction(|transaction| {
            transaction.execute(
                "INSERT INTO tool_bindings(tool_id,mode,revision,updated_at) VALUES('codex','direct',0,0)",
                [],
            )?;
            Ok(())
        })
        .expect("创建工具绑定");
    let request = ProjectApplyRequest {
        operation_id: Uuid::new_v4(),
        project_id: project.project_id,
        snapshot_id: project.snapshot_id,
        expected_project_revision: None,
        expected_current_state_hash: None,
        resolution_list: Vec::new(),
        conflict_policy: ProjectConflictPolicy::PreviewOnly,
        confirm: true,
    };
    let preview = ProjectService::apply(&database, &request).expect("生成应用预检");
    assert_eq!(preview.status, "preview");
    assert_eq!(preview.conflict_list.len(), 1);
    assert_eq!(
        preview.conflict_list[0].state,
        crate::domain::project::ProjectConflictState::Missing
    );
    assert_eq!(
        ProjectService::apply(&database, &request)
            .expect("预检幂等重放")
            .conflict_list
            .len(),
        1
    );
}

#[test]
fn project_apply_commits_internal_state_until_native_projection_is_available() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let provider = ProviderService::save(&database, &create_request("项目应用 Provider"))
        .expect("创建 Provider");
    database
        .transaction(|transaction| {
            transaction.execute(
                "INSERT INTO tool_bindings(tool_id,mode,current_provider_id,direct_provider_id,revision,updated_at) VALUES('codex','direct',?1,?1,0,0)",
                [provider.provider_id.to_string()],
            )?;
            Ok(())
        })
        .expect("创建工具绑定");
    let project = ProjectService::save(
        &database,
        &ProjectSaveRequest {
            operation_id: Uuid::new_v4(),
            project_id: None,
            expected_revision: 0,
            name: "应用阻塞".into(),
            directory_id: "projects/apply-blocked".into(),
            snapshot: ProjectSnapshot {
                tool_list: vec![ProjectToolSnapshot {
                    tool_id: ToolId::Codex,
                    mode: ToolMode::Direct,
                    provider_id: Some(provider.provider_id),
                    provider_revision: Some(provider.revision),
                    provider_binding: None,
                    resource_snapshot_list: Vec::new(),
                    resource_id_list: Vec::new(),
                    source_revision: 0,
                }],
            },
            confirm: true,
        },
    )
    .expect("保存项目");
    let committed = ProjectService::apply(
        &database,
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
    .expect("内部绑定应先提交并保留原生投影待处理状态");
    assert_eq!(committed.status, "committed_pending_native_projection");
    assert!(committed.native_projection_pending);
    assert!(
        committed
            .native_projection_block_reason
            .as_deref()
            .is_some_and(|reason| reason.contains("原生工具文件投影"))
    );
    let binding_revision: u64 = database
        .connection
        .lock()
        .expect("读取数据库锁")
        .query_row(
            "SELECT revision FROM tool_bindings WHERE tool_id='codex'",
            [],
            |row| row.get(0),
        )
        .expect("读取内部工具版本");
    assert_eq!(binding_revision, 1);
    let mut provider_update = create_request("项目应用 Provider");
    provider_update.operation_id = Uuid::new_v4();
    provider_update.provider_id = Some(provider.provider_id);
    provider_update.expected_revision = 0;
    provider_update.patch.name = "项目应用 Provider 更新".into();
    ProviderService::save(&database, &provider_update).expect("更新 Provider 版本");
    let stale_preview = ProjectService::apply(
        &database,
        &ProjectApplyRequest {
            operation_id: Uuid::new_v4(),
            project_id: project.project_id,
            snapshot_id: project.snapshot_id,
            expected_project_revision: None,
            expected_current_state_hash: None,
            resolution_list: Vec::new(),
            conflict_policy: ProjectConflictPolicy::PreviewOnly,
            confirm: true,
        },
    )
    .expect("读取版本冲突预览");
    assert_eq!(
        stale_preview.conflict_list[0].state,
        crate::domain::project::ProjectConflictState::RevisionMismatch
    );
}

#[test]
fn project_snapshot_import_export_is_non_sensitive_deduplicated_and_idempotent() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let request = ProjectSaveRequest {
        operation_id: Uuid::new_v4(),
        project_id: None,
        expected_revision: 0,
        name: "导出项目".into(),
        directory_id: "projects/export".into(),
        snapshot: ProjectSnapshot {
            tool_list: vec![ProjectToolSnapshot {
                tool_id: ToolId::Codex,
                mode: ToolMode::Routing,
                provider_id: None,
                provider_revision: None,
                provider_binding: None,
                resource_snapshot_list: Vec::new(),
                resource_id_list: vec![],
                source_revision: 0,
            }],
        },
        confirm: true,
    };
    ProjectService::save(&database, &request).expect("创建项目");
    let snapshot = ProjectService::export(
        &database,
        &MemoryCredentialStore(Mutex::new(HashMap::new())),
    )
    .expect("导出项目");
    assert_eq!(snapshot.project_list.len(), 1);
    let mut import_snapshot = snapshot.clone();
    import_snapshot.project_list[0].name = "导入项目".into();
    import_snapshot.project_list[0].directory_id = "projects/import".into();
    import_snapshot
        .project_list
        .push(snapshot.project_list[0].clone());
    let import_request = ProjectImportRequest {
        operation_id: Uuid::new_v4(),
        snapshot: import_snapshot,
        confirm: true,
    };
    let result = ProjectService::import(&database, &import_request).expect("导入项目");
    assert_eq!(result.imported_list.len(), 1);
    assert_eq!(result.skipped_count, 1);
    assert_eq!(
        ProjectService::import(&database, &import_request)
            .expect("幂等重放")
            .skipped_count,
        1
    );
}

#[test]
fn routing_config_defaults_update_replay_and_cas_are_persistent() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let tool_id = ToolId::Codex;
    let defaults = RoutingService::get_config(&database, &tool_id).expect("读取默认路由策略");
    assert_eq!(defaults.max_attempts, 3);
    let request = RoutingConfigWriteRequest {
        operation_id: Uuid::new_v4(),
        tool_id: tool_id.clone(),
        expected_revision: 0,
        patch: RoutingConfigPatch {
            max_attempts: 2,
            first_byte_timeout_seconds: 10,
            idle_timeout_seconds: 30,
            logical_timeout_seconds: 120,
            failover_enabled: true,
            circuit_failure_threshold: 4,
            circuit_success_threshold: 2,
            circuit_open_seconds: 90,
            half_open_max_probes: 1,
            pricing_model_source: PricingModelSource::Request,
        },
        confirm: true,
    };
    let saved = RoutingService::update_config(&database, &request).expect("保存路由策略");
    assert_eq!(saved.revision, 1);
    assert_eq!(saved.pricing_model_source, PricingModelSource::Request);
    let replay = RoutingService::update_config(&database, &request).expect("重复操作应返回结果");
    assert_eq!(replay.max_attempts, 2);
    let mut stale_create = request.clone();
    stale_create.operation_id = Uuid::new_v4();
    assert!(matches!(
        RoutingService::update_config(&database, &stale_create)
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    ));
    stale_create.patch.half_open_max_probes = 2;
    assert!(matches!(
        database
            .save_routing_config(&stale_create)
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    ));
    let mut update = request.clone();
    update.operation_id = Uuid::new_v4();
    update.expected_revision = saved.revision;
    update.patch.max_attempts = 3;
    let updated = RoutingService::update_config(&database, &update).expect("更新路由策略");
    assert_eq!(updated.revision, 2);
    let mut stale = update;
    stale.operation_id = Uuid::new_v4();
    stale.patch.max_attempts = 1;
    assert!(matches!(
        RoutingService::update_config(&database, &stale)
            .expect_err("旧版本应冲突")
            .code,
        ErrorCode::Conflict
    ));
}

#[test]
fn skill_search_reads_installed_metadata_without_exposing_install_path() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let skill_id = Uuid::new_v4();
    database.transaction(|transaction| {
        transaction.execute("INSERT INTO skills(id,name,repository_path,source_url,installed_version,install_path,content_hash,enabled,revision,created_at,updated_at) VALUES(?1,'review-helper','tools/review','https://example.com/review.git','1.2.0','C:/private/config/skills/review','abc',1,0,1,1)", [skill_id.to_string()])?;
        transaction.execute("UPDATE skills SET source_url='https://user:secret@example.com/review.git?token=hidden' WHERE id=?1", [skill_id.to_string()])?;
        Ok(())
    }).expect("插入 Skill 元数据");
    let page = crate::application::skill_service::SkillService::search(
        &database,
        &SkillSearchRequest {
            query: Some("review".into()),
            cursor: None,
            limit: 20,
        },
    )
    .expect("搜索 Skill");
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].skill_id, skill_id);
    assert_eq!(page.items[0].installed_version.as_deref(), Some("1.2.0"));
    let encoded = serde_json::to_string(&page.items[0]).expect("编码 Skill");
    assert!(!encoded.contains("C:/private"));
    assert!(!encoded.contains("secret"));
}

#[test]
fn skill_binding_is_persisted_with_cas_and_operation_idempotency() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let skill_id = Uuid::new_v4();
    database.transaction(|transaction| {
        transaction.execute("INSERT INTO skills(id,name,install_path,enabled,revision,created_at,updated_at) VALUES(?1,'review-helper','skills/review',1,0,1,1)", [skill_id.to_string()])?;
        Ok(())
    }).expect("插入 Skill");
    let operation_id = Uuid::new_v4();
    let request = SkillBindingWriteRequest {
        operation_id,
        skill_id,
        tool_id: crate::domain::ToolId::Codex,
        target_path: "skills/review".into(),
        expected_revision: 0,
        expected_binding_exists: None,
        enabled: true,
        confirm: true,
    };
    let saved = crate::application::skill_service::SkillService::set_binding(&database, &request)
        .expect("新增 Skill 绑定");
    assert_eq!(saved.binding_list.len(), 1);
    assert!(saved.binding_list[0].enabled);
    let replay = crate::application::skill_service::SkillService::set_binding(&database, &request)
        .expect("重放 Skill 绑定");
    assert_eq!(replay.binding_list, saved.binding_list);
    let mut stale = request.clone();
    stale.operation_id = Uuid::new_v4();
    stale.enabled = false;
    stale.expected_revision = 1;
    assert!(matches!(
        crate::application::skill_service::SkillService::set_binding(&database, &stale)
            .expect_err("旧版本应冲突")
            .code,
        crate::domain::ErrorCode::Conflict
    ));
    let another_skill_id = Uuid::new_v4();
    database.transaction(|transaction| {
        transaction.execute("INSERT INTO skills(id,name,install_path,enabled,revision,created_at,updated_at) VALUES(?1,'another-skill','skills/another',1,0,1,1)", [another_skill_id.to_string()])?;
        Ok(())
    }).expect("插入第二个 Skill");
    let duplicate_path = SkillBindingWriteRequest {
        operation_id: Uuid::new_v4(),
        skill_id: another_skill_id,
        tool_id: crate::domain::ToolId::Codex,
        target_path: "skills/review".into(),
        expected_revision: 0,
        expected_binding_exists: None,
        enabled: true,
        confirm: true,
    };
    assert!(matches!(
        crate::application::skill_service::SkillService::set_binding(&database, &duplicate_path)
            .expect_err("重复工具目标路径应冲突")
            .code,
        crate::domain::ErrorCode::Conflict
    ));
}

#[test]
fn skill_batch_enable_is_atomic_and_idempotent() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let skill_id = Uuid::new_v4();
    database
        .transaction(|transaction| {
            transaction.execute("INSERT INTO skills(id,name,install_path,enabled,revision,created_at,updated_at) VALUES(?1,'batch-skill','skills/batch',1,0,1,1)", [skill_id.to_string()])?;
            transaction.execute("INSERT INTO skill_bindings(skill_id,tool_id,target_path,enabled,sync_status,revision) VALUES(?1,'codex','skills/batch-codex',0,'pending',0)", [skill_id.to_string()])?;
            transaction.execute("INSERT INTO skill_bindings(skill_id,tool_id,target_path,enabled,sync_status,revision) VALUES(?1,'claude_code','skills/batch-claude',0,'pending',0)", [skill_id.to_string()])?;
            Ok(())
        })
        .expect("创建批量 Skill");
    let operation_id = Uuid::new_v4();
    let request = SkillSetBindingsEnabledRequest {
        operation_id,
        skill_id,
        binding_list: vec![
            crate::domain::skill::SkillBindingRevision {
                tool_id: ToolId::Codex,
                target_path: "skills/batch-codex".into(),
                expected_revision: 0,
            },
            crate::domain::skill::SkillBindingRevision {
                tool_id: ToolId::ClaudeCode,
                target_path: "skills/batch-claude".into(),
                expected_revision: 0,
            },
        ],
        enabled: true,
        confirm: true,
    };
    let mut stale_request = request.clone();
    stale_request.binding_list[1].expected_revision = 8;
    assert!(
        crate::application::skill_service::SkillService::set_bindings_enabled(
            &database,
            &stale_request,
        )
        .is_err()
    );
    let after_conflict = crate::application::skill_service::SkillService::search(
        &database,
        &SkillSearchRequest {
            query: Some("batch-skill".into()),
            cursor: None,
            limit: 20,
        },
    )
    .expect("读取冲突后的 Skill")
    .items
    .remove(0);
    assert!(
        after_conflict
            .binding_list
            .iter()
            .all(|binding| !binding.enabled)
    );
    let committed =
        crate::application::skill_service::SkillService::set_bindings_enabled(&database, &request)
            .expect("批量启用 Skill");
    assert!(committed.binding_list.iter().all(|binding| binding.enabled));
    let replay =
        crate::application::skill_service::SkillService::set_bindings_enabled(&database, &request)
            .expect("幂等重放 Skill");
    assert_eq!(replay.binding_list, committed.binding_list);
}

#[test]
fn local_skill_scan_discovers_hashes_and_updates_metadata() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let skill_id = Uuid::new_v4();
    let skill_path = root.paths.skills_dir.join(skill_id.to_string());
    fs::create_dir_all(skill_path.join("docs")).expect("创建 Skill 目录");
    fs::write(skill_path.join("SKILL.md"), "# Review Helper\n\n说明\n").expect("写入 Skill 正文");
    fs::write(skill_path.join("docs/reference.txt"), "reference").expect("写入 Skill 文件");

    let first_request = SkillScanRequest {
        operation_id: Uuid::new_v4(),
        confirm: true,
    };
    let first = crate::application::skill_service::SkillService::scan(
        &database,
        &root.paths,
        &first_request,
    )
    .expect("扫描本地 Skill");
    assert_eq!(
        (
            first.discovered_count,
            first.updated_count,
            first.unchanged_count
        ),
        (1, 1, 0)
    );
    assert!(first.issue_list.is_empty());
    let page = crate::application::skill_service::SkillService::search(
        &database,
        &SkillSearchRequest {
            query: Some("Review".into()),
            cursor: None,
            limit: 20,
        },
    )
    .expect("读取扫描后的 Skill");
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].name, "Review Helper");
    assert!(page.items[0].content_hash.is_some());
    let replay = crate::application::skill_service::SkillService::scan(
        &database,
        &root.paths,
        &first_request,
    )
    .expect("重放本地 Skill 扫描");
    assert_eq!(
        (
            replay.discovered_count,
            replay.updated_count,
            replay.unchanged_count
        ),
        (
            first.discovered_count,
            first.updated_count,
            first.unchanged_count
        )
    );

    fs::write(skill_path.join("docs/reference.txt"), "reference changed").expect("修改 Skill 文件");
    let second = crate::application::skill_service::SkillService::scan(
        &database,
        &root.paths,
        &SkillScanRequest {
            operation_id: Uuid::new_v4(),
            confirm: true,
        },
    )
    .expect("重新扫描本地 Skill");
    assert_eq!(
        (
            second.discovered_count,
            second.updated_count,
            second.unchanged_count
        ),
        (1, 1, 0)
    );
}

#[test]
fn skill_install_operation_is_persisted_and_replayed_after_metadata_commit() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let skill_id = Uuid::new_v4();
    let repository_id = Uuid::new_v4();
    let request = SkillInstallRequest {
        operation_id: Uuid::new_v4(),
        skill_id,
        origin: SkillInstallOrigin::GithubRepository {
            repository_id,
            repository_url: "https://github.com/example/skill".into(),
            branch: "main".into(),
            repository_path: None,
            expected_tree_sha: None,
        },
        confirm: true,
    };
    let request_hash = crate::repository::skill_request_hash(&request).expect("计算请求哈希");
    assert!(
        database
            .begin_skill_install(&request, &request_hash)
            .expect("登记安装操作")
            .is_none()
    );
    let scanned = crate::platform::skills::ScannedSkill {
        skill_id,
        name: "Installed Skill".into(),
        install_path: format!("skills/{skill_id}"),
        content_hash: "a".repeat(64),
    };
    let result = SkillInstallResult {
        operation_id: request.operation_id,
        skill_id,
        repository_id: Some(repository_id),
        source: SkillInstallSource::GithubRepository,
        source_url: "https://github.com/example/skill".into(),
        branch: Some("main".into()),
        repository_path: Some(String::new()),
        installed_version: "tree-sha".into(),
        content_hash: scanned.content_hash.clone(),
        file_count: 1,
        status: "completed".into(),
    };
    database
        .commit_skill_install(&request, &request_hash, &result, &scanned)
        .expect("提交安装元数据");
    let replay = database
        .begin_skill_install(&request, &request_hash)
        .expect("重放安装操作")
        .expect("应返回持久化结果");
    assert_eq!(replay.content_hash, result.content_hash);
    let page = database
        .search_skills(&SkillSearchRequest {
            query: Some("Installed".into()),
            cursor: None,
            limit: 20,
        })
        .expect("查询安装 Skill");
    assert_eq!(page.items.len(), 1);
    assert_eq!(
        page.items[0].source_url.as_deref(),
        Some("https://github.com/example/skill")
    );
}

#[test]
fn skill_update_operation_reports_each_item_and_replays_result() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let request = SkillUpdateRequest {
        operation_id: Uuid::new_v4(),
        action: SkillUpdateAction::Check,
        target_list: vec![SkillUpdateTarget {
            skill_id: Uuid::new_v4(),
            expected_revision: 0,
        }],
        confirm: true,
    };
    let request_hash = crate::repository::skill_request_hash(&request).expect("计算更新请求哈希");
    assert!(
        database
            .begin_skill_update(&request, &request_hash)
            .expect("登记更新操作")
            .is_none()
    );
    let result = crate::domain::skill::SkillUpdateResult {
        operation_id: request.operation_id,
        action: SkillUpdateAction::Check,
        item_list: vec![SkillUpdateItem {
            skill_id: request.target_list[0].skill_id,
            status: "update_available".into(),
            current_version: Some("old".into()),
            latest_version: Some("new".into()),
            error_code: None,
        }],
    };
    database
        .finish_skill_update(&request, &request_hash, &result)
        .expect("保存更新结果");
    let replay = database
        .begin_skill_update(&request, &request_hash)
        .expect("重放更新操作")
        .expect("应返回更新结果");
    assert_eq!(replay.item_list[0].status, "update_available");
}

#[test]
fn skill_cleanup_operation_is_idempotent_and_persists_terminal_status() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let update_request = SkillUpdateRequest {
        operation_id: Uuid::new_v4(),
        action: SkillUpdateAction::Check,
        target_list: vec![],
        confirm: true,
    };
    let request_hash =
        crate::repository::skill_request_hash(&update_request).expect("计算更新哈希");
    database
        .begin_skill_update(&update_request, &request_hash)
        .expect("登记更新操作");
    let update_result = crate::domain::skill::SkillUpdateResult {
        operation_id: update_request.operation_id,
        action: SkillUpdateAction::Check,
        item_list: vec![],
    };
    database
        .finish_skill_update(&update_request, &request_hash, &update_result)
        .expect("提交更新结果");

    let cleanup_request = SkillCleanupRequest {
        operation_id: Uuid::new_v4(),
        cleanup_operation_id: update_request.operation_id,
        confirm: true,
    };
    let result =
        SkillRecoveryService::cleanup_updates(&database, &root.paths, cleanup_request.clone())
            .expect("执行无备份清理");
    assert_eq!(result.removed_count, 0);
    assert_eq!(result.failed_count, 0);
    let replay =
        SkillRecoveryService::cleanup_updates(&database, &root.paths, cleanup_request.clone())
            .expect("重放清理操作");
    assert_eq!(replay.operation_id, cleanup_request.operation_id);
    assert!(matches!(
        database
            .operation_status(cleanup_request.operation_id)
            .expect("读取清理状态")
            .status,
        crate::domain::operation::OperationStatus::Completed
    ));
}

#[test]
fn skill_update_recovery_keeps_batch_request_and_committed_item_checkpoints_after_restart() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let request = SkillUpdateRequest {
        operation_id: Uuid::new_v4(),
        action: SkillUpdateAction::Apply,
        target_list: vec![SkillUpdateTarget {
            skill_id: Uuid::new_v4(),
            expected_revision: 7,
        }],
        confirm: true,
    };
    let request_hash = crate::repository::skill_request_hash(&request).expect("计算更新请求哈希");
    assert!(
        database
            .begin_skill_update(&request, &request_hash)
            .expect("登记批量更新")
            .is_none()
    );
    let item = SkillUpdateItem {
        skill_id: request.target_list[0].skill_id,
        status: "update_available".into(),
        current_version: Some("old".into()),
        latest_version: Some("new".into()),
        error_code: None,
    };
    database
        .record_skill_update_item(request.operation_id, &item)
        .expect("保存逐项结果");
    database
        .mark_skill_install_recovery(request.operation_id, &CommandError::conflict("injected"))
        .expect("标记恢复");
    drop(database);

    let database = Database::open(&root.paths).expect("重启后打开数据库");
    let recovery_list = database
        .list_skill_update_recoveries()
        .expect("读取待恢复批量更新");
    assert_eq!(recovery_list.len(), 1);
    assert_eq!(recovery_list[0].operation_id, request.operation_id);
    assert_eq!(recovery_list[0].request.target_list[0].expected_revision, 7);
    assert_eq!(recovery_list[0].item_list[0].status, "update_available");
    assert!(
        database
            .begin_skill_update(&request, &request_hash)
            .expect("复用原请求继续")
            .is_none()
    );
    assert_eq!(
        database
            .read_skill_update_progress(request.operation_id)
            .expect("读取检查点")
            .item_list[0]
            .status,
        "update_available"
    );
}

#[test]
fn skill_content_hash_is_stable_when_update_renames_the_directory_to_backup() {
    let root = TestRoot::new();
    let skill_id = Uuid::new_v4();
    let target_path = root.paths.skills_dir.join(skill_id.to_string());
    fs::create_dir_all(&target_path).expect("创建原 Skill 目录");
    fs::write(target_path.join("SKILL.md"), "# Stable hash\n").expect("写入 Skill 文件");
    let target_scan = crate::platform::skills::scan_skill_directory(
        &root.paths.skills_dir,
        &target_path,
        skill_id,
    )
    .expect("扫描原 Skill");
    let backup_path = root
        .paths
        .skills_dir
        .join(format!(".agent-dock-backup-{}-{skill_id}", Uuid::new_v4()));
    fs::rename(&target_path, &backup_path).expect("改名为恢复备份");
    let backup_scan = crate::platform::skills::scan_skill_directory(
        &root.paths.skills_dir,
        &backup_path,
        skill_id,
    )
    .expect("扫描恢复备份");
    assert_eq!(backup_scan.content_hash, target_scan.content_hash);
}

#[test]
fn routing_runtime_binds_loopback_health_and_stops() {
    let runtime = RoutingRuntime::default();
    let probe =
        std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).expect("分配测试端口");
    let port = probe.local_addr().expect("读取测试端口").port();
    drop(probe);
    let started = tauri::async_runtime::block_on(runtime.start(port)).expect("启动路由监听");
    assert!(started.listening);
    let response = tauri::async_runtime::block_on(async {
        for _ in 0..20 {
            if let Ok(response) = reqwest::get(format!("http://127.0.0.1:{port}/health")).await {
                return response;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("健康端点未启动");
    });
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    let stopped = tauri::async_runtime::block_on(runtime.stop(port)).expect("停止路由监听");
    assert!(!stopped.listening);
}

#[test]
fn routing_runtime_forwards_openai_chat_and_records_attempt() {
    let root = TestRoot::new();
    let database = std::sync::Arc::new(Database::open(&root.paths).expect("打开数据库"));
    let provider_request = create_request("route-provider");
    let provider = ProviderService::save(&database, &provider_request).expect("创建路由 Provider");
    let upstream_probe =
        std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).expect("分配上游端口");
    let upstream_port = upstream_probe.local_addr().expect("读取上游端口").port();
    drop(upstream_probe);
    database.transaction(|transaction| {
        transaction.execute("UPDATE providers SET base_url=?1,protocol='openai_chat',auth_type='api_key',route_eligibility='allowed',verification_state='verified' WHERE id=?2", rusqlite::params![format!("http://127.0.0.1:{upstream_port}/v1"), provider.provider_id.to_string()])?;
        transaction.execute("INSERT INTO provider_credentials(provider_id,credential_kind,keychain_service,keychain_account,updated_at) VALUES(?1,'api_key','agent-dock','provider-key-fixture',0)", [provider.provider_id.to_string()])?;
        transaction.execute("INSERT INTO tool_bindings(tool_id,mode,updated_at) VALUES('codex','routing',0)", [])?;
        transaction.execute("INSERT INTO routing_members(tool_id,provider_id,member_type) VALUES('codex',?1,'failover')", [provider.provider_id.to_string()])?;
        transaction.execute("INSERT INTO routing_configs(tool_id,first_byte_timeout_seconds,idle_timeout_seconds,request_timeout_seconds,updated_at) VALUES('codex',1,1,3,0)", [])?;
        transaction.execute("INSERT INTO model_pricing(model_id,display_name,input_price_per_million_nano_usd,output_price_per_million_nano_usd,cache_read_price_per_million_nano_usd,price_source,updated_at) VALUES('model-a-actual','实际响应模型',1000000000,2000000000,500000000,'user',0)", [])?;
        Ok(())
    }).expect("准备路由 Provider");
    let listen_probe =
        std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).expect("分配路由端口");
    let listen_port = listen_probe.local_addr().expect("读取路由端口").port();
    drop(listen_probe);
    let credential_store = std::sync::Arc::new(MemoryCredentialStore(Mutex::new(HashMap::from([
        ("route-token-fixture".into(), b"local-tool-token".to_vec()),
        (
            "provider-key-fixture".into(),
            b"upstream-provider-key".to_vec(),
        ),
    ]))));
    let test_contract = contract::ToolContract::parse(
        &include_str!("../contracts/fixtures/routing_loopback_test.toml").replace(
            "route_auth = \"loopback_untrusted\"",
            "route_auth = \"header_token\"",
        ),
    )
    .expect("读取隔离路由契约");
    database.transaction(|transaction| {
        transaction.execute("INSERT INTO route_credentials(tool_id,auth_mode,keychain_service,keychain_account,updated_at) VALUES('codex','header_token','agent-dock','route-token-fixture',0)", [])?;
        Ok(())
    }).expect("显式登记测试工具的回环认证模式");
    provider_network::permit_fixture_loopback(&database);
    let runtime = RoutingRuntime::with_dependencies(database.clone(), credential_store)
        .with_test_contracts(vec![test_contract]);
    let database_for_requests = database.clone();
    tauri::async_runtime::block_on(async move {
        let upstream_listener =
            tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, upstream_port))
                .await
                .expect("启动上游监听");
        let (upstream_shutdown, upstream_receiver) = tokio::sync::oneshot::channel();
        let upstream_task = tokio::spawn(async move {
            let router = axum::Router::new().route(
                "/v1/chat/completions",
                axum::routing::post(
                    |header_map: axum::http::HeaderMap,
                     axum::Json(payload): axum::Json<serde_json::Value>| async move {
                        use axum::response::IntoResponse;
                        assert_eq!(
                            header_map.get("authorization").expect("读取上游认证"),
                            "Bearer upstream-provider-key"
                        );
                        assert!(!header_map.contains_key("x-agent-dock-token"));
                        match payload.get("fixture").and_then(serde_json::Value::as_str) {
                            Some("reject") => (
                                axum::http::StatusCode::UNAUTHORIZED,
                                "sk-secret-upstream-error",
                            )
                                .into_response(),
                            Some("redirect") => (
                                axum::http::StatusCode::TEMPORARY_REDIRECT,
                                [("location", "/must-not-follow")],
                                "secret-redirect",
                            )
                                .into_response(),
                            Some("wait") => {
                                let first = futures_util::stream::once(async {
                                    Ok::<_, std::io::Error>("{\"partial\":")
                                });
                                let stream = futures_util::StreamExt::chain(
                                    first,
                                    futures_util::stream::pending(),
                                );
                                ([("content-type","application/json")],axum::body::Body::from_stream(stream)).into_response()
                            }
                            Some("stream" | "truncated_stream") => {
                                let data=include_str!("../contracts/fixtures/openai_chat_usage/stream.sse");
                                let data=if payload["fixture"]=="truncated_stream" {data.split("data: [DONE]").next().unwrap().to_owned()}else{data.to_owned()};
                                ([("content-type","text/event-stream")],data).into_response()
                            }
                            Some("heartbeats") => {
                                let stream = futures_util::stream::unfold(0u32,|count|async move {
                                    if count>=30 {return None;}
                                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                                    Some((Ok::<_,std::io::Error>(": heartbeat\n\n"),count+1))
                                });
                                ([("content-type","text/event-stream")],axum::body::Body::from_stream(stream)).into_response()
                            }
                            _ => axum::Json(serde_json::json!({"id":"upstream-ok","object":"chat.completion","model":"model-a-actual","choices":[{"index":0,"message":{"role":"assistant","content":"实际响应"},"finish_reason":"stop"}],"usage":{"prompt_tokens":10,"completion_tokens":4,"total_tokens":14,"prompt_tokens_details":{"cached_tokens":3,"cache_write_tokens":0}}}))
                                .into_response(),
                        }
                    },
                ),
            );
            let _ = axum::serve(upstream_listener, router)
                .with_graceful_shutdown(async {
                    let _ = upstream_receiver.await;
                })
                .await;
        });
        runtime.start(listen_port).await.expect("启动路由");
        assert_eq!(
            runtime.status(listen_port).active_tools,
            vec!["codex".to_owned()]
        );
        let route_url =
            format!("http://127.0.0.1:{listen_port}/agent-dock/codex/v1/chat/completions");
        let unauthorized = reqwest::Client::new()
            .post(&route_url)
            .header("X-Agent-Dock-Token", "wrong-token")
            .json(&serde_json::json!({"model":"model-a","messages":[]}))
            .send()
            .await
            .expect("请求错误认证");
        assert_eq!(unauthorized.status(), reqwest::StatusCode::UNAUTHORIZED);
        let bad_content_type = reqwest::Client::new()
            .post(&route_url)
            .header("X-Agent-Dock-Token", "local-tool-token")
            .header("content-type", "text/plain")
            .body("{}")
            .send()
            .await
            .expect("请求错误内容类型");
        assert_eq!(
            bad_content_type.status(),
            reqwest::StatusCode::UNSUPPORTED_MEDIA_TYPE
        );
        let response = reqwest::Client::new()
            .post(format!(
                "http://127.0.0.1:{listen_port}/agent-dock/codex/v1/chat/completions"
            ))
            .header("X-Agent-Dock-Token", "local-tool-token")
            .json(&serde_json::json!({"model":"model-a","messages":[]}))
            .send()
            .await
            .expect("请求路由");
        assert_eq!(response.status(), reqwest::StatusCode::OK);
        assert!(
            response
                .text()
                .await
                .expect("读取路由响应")
                .contains("upstream-ok")
        );
        for fixture in ["reject", "redirect"] {
            let response = reqwest::Client::new()
                .post(&route_url)
                .header("X-Agent-Dock-Token", "local-tool-token")
                .json(&serde_json::json!({"model":"model-a","messages":[],"fixture":fixture}))
                .send()
                .await
                .expect("请求上游失败路径");
            assert_eq!(
                response.status(),
                if fixture == "reject" {
                    reqwest::StatusCode::UNAUTHORIZED
                } else {
                    reqwest::StatusCode::BAD_GATEWAY
                }
            );
            let body = response.text().await.expect("读取稳定错误");
            assert!(body.contains("upstream_rejected"));
            assert!(!body.contains("sk-secret"));
            assert!(!body.contains("secret-redirect"));
        }
        let timed_out = reqwest::Client::new()
            .post(&route_url)
            .header("X-Agent-Dock-Token", "local-tool-token")
            .json(&serde_json::json!({"model":"model-a","messages":[],"fixture":"wait"}))
            .send()
            .await
            .expect("启动空闲超时响应");
        assert_eq!(timed_out.status(), reqwest::StatusCode::GATEWAY_TIMEOUT);
        assert!(
            timed_out
                .text()
                .await
                .unwrap()
                .contains("upstream_result_unknown")
        );
        let waiting = reqwest::Client::new()
            .post(&route_url)
            .header("X-Agent-Dock-Token", "local-tool-token")
            .json(&serde_json::json!({"model":"model-a","messages":[],"fixture":"wait"}))
            .timeout(std::time::Duration::from_millis(100))
            .send()
            .await;
        assert!(waiting.is_err(), "缓冲完成前客户端可以取消等待");
        for fixture in ["stream", "truncated_stream", "heartbeats"] {
            let response=reqwest::Client::new().post(&route_url)
                .header("X-Agent-Dock-Token","local-tool-token")
                .json(&serde_json::json!({"model":"model-a","messages":[],"stream":true,"stream_options":{"include_usage":true},"fixture":fixture}))
                .send().await.expect("请求流式用量路径");
            let body = response.bytes().await;
            if fixture == "stream" {
                let body = String::from_utf8(body.unwrap().to_vec()).unwrap();
                assert_eq!(body.matches("[DONE]").count(), 1);
                let actual_list: Vec<serde_json::Value> = body
                    .lines()
                    .filter_map(|line| line.strip_prefix("data: "))
                    .filter(|line| *line != "[DONE]")
                    .map(|line| serde_json::from_str(line).unwrap())
                    .collect();
                let expected_list: Vec<serde_json::Value> =
                    include_str!("../contracts/fixtures/openai_chat_usage/stream.sse")
                        .lines()
                        .filter_map(|line| line.strip_prefix("data: "))
                        .filter(|line| *line != "[DONE]")
                        .map(|line| {
                            let mut value: serde_json::Value = serde_json::from_str(line).unwrap();
                            if value["choices"]
                                .as_array()
                                .is_some_and(|list| !list.is_empty())
                            {
                                value["usage"] = serde_json::Value::Null;
                            }
                            value
                        })
                        .collect();
                assert_eq!(
                    actual_list, expected_list,
                    "完整事件保留原正文、工具和用量；usage按客户端选项补null"
                );
            } else {
                let body = String::from_utf8(body.unwrap().to_vec()).unwrap();
                assert!(
                    body.contains("agent_dock_error"),
                    "缺少终态或只有心跳返回明确错误"
                );
                assert!(!body.contains("[DONE]"));
            }
        }
        // 让取消日志持久化后再注入磁盘写入故障。
        for _ in 0..100 {
            let page = database_for_requests
                .routing_logs(&UsageQuery {
                    cursor: None,
                    limit: 20,
                    tool: Some(ToolId::Codex),
                    provider_id: None,
                    model_id: None,
                    data_source: None,
                    from_utc: None,
                    to_utc: None,
                })
                .expect("读取取消日志");
            if page.items.len() == 8 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        database_for_requests.transaction(|transaction| {
            transaction.execute_batch("CREATE TRIGGER reject_log_insert BEFORE INSERT ON request_logs BEGIN SELECT RAISE(ABORT,'fixture'); END;")?;
            Ok(())
        }).expect("注入日志写入失败");
        let response = reqwest::Client::new()
            .post(&route_url)
            .header("X-Agent-Dock-Token", "local-tool-token")
            .json(&serde_json::json!({"model":"model-a","messages":[]}))
            .send()
            .await
            .expect("请求日志故障路径");
        assert!(
            response
                .text()
                .await
                .expect("日志失败不改写上游结果")
                .contains("upstream-ok")
        );
        assert_eq!(runtime.status(listen_port).log_write_failures, 1);
        runtime.stop(listen_port).await.expect("停止路由");
        let _ = upstream_shutdown.send(());
        let _ = upstream_task.await;
    });
    let mut count = 0_i64;
    for _ in 0..20 {
        let connection = database.connection.lock().expect("读取路由日志");
        count = connection
            .query_row(
                "SELECT COUNT(*) FROM request_logs WHERE data_source='routing' AND provider_id=?1",
                [provider.provider_id.to_string()],
                |row| row.get(0),
            )
            .expect("统计路由日志");
        drop(connection);
        if count == 8 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(count, 8);
    let connection = database.connection.lock().expect("读取失败与取消统计");
    let counts: (i64, i64) = connection
        .query_row(
            "SELECT SUM(is_success=1),SUM(error_code='cancelled') FROM request_logs",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("统计终态");
    assert_eq!(counts, (2, 1));
    let usage: (String,String,i64,i64,i64,i64,i64) = connection.query_row("SELECT actual_model,pricing_model,input_tokens,output_tokens,cache_read_tokens,cache_write_tokens,cost_nano_usd FROM request_logs WHERE is_success=1 AND output_tokens=4",[],|row|Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?,row.get(4)?,row.get(5)?,row.get(6)?))).unwrap();
    assert_eq!(
        usage,
        (
            "model-a-actual".into(),
            "model-a-actual".into(),
            7,
            4,
            3,
            0,
            16500
        )
    );
    let unknown: (Option<bool>, Option<i64>, Option<i64>) = connection.query_row("SELECT is_success,first_byte_ms,latency_ms FROM request_logs WHERE error_code='upstream_result_unknown'", [], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?))).expect("读取结果未知及耗时");
    assert_eq!(unknown.0, None);
    assert!(unknown.2 > unknown.1);
    let stream_cost: i64 = connection
        .query_row(
            "SELECT cost_nano_usd FROM request_logs WHERE is_success=1 AND output_tokens=5",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(stream_cost, 18500);
    let parse_failed:(i64,i64)=connection.query_row("SELECT COUNT(*),COUNT(cost_nano_usd) FROM request_logs WHERE error_code='parse_failed' AND is_success=0",[],|row|Ok((row.get(0)?,row.get(1)?))).unwrap();
    assert_eq!(parse_failed, (1, 0));
}

#[test]
fn routing_runtime_translates_anthropic_stream_to_openai_chat_sse() {
    let root = TestRoot::new();
    let database = std::sync::Arc::new(Database::open(&root.paths).expect("打开数据库"));
    let mut provider_request = create_request("anthropic-stream-provider");
    provider_request.patch.protocol = Protocol::AnthropicMessages;
    provider_request.patch.auth_type = AuthType::None;
    let provider = ProviderService::save(&database, &provider_request).expect("创建 Provider");
    let upstream_probe =
        std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).expect("分配上游端口");
    let upstream_port = upstream_probe.local_addr().expect("读取上游端口").port();
    drop(upstream_probe);
    database
        .transaction(|transaction| {
            transaction.execute(
                "UPDATE providers SET base_url=?1,protocol='anthropic_messages',auth_type='none',route_eligibility='allowed',verification_state='verified' WHERE id=?2",
                rusqlite::params![format!("http://127.0.0.1:{upstream_port}/v1"), provider.provider_id.to_string()],
            )?;
            transaction.execute("INSERT INTO tool_bindings(tool_id,mode,updated_at) VALUES('codex','routing',0)", [])?;
            transaction.execute("INSERT INTO routing_members(tool_id,provider_id,member_type) VALUES('codex',?1,'failover')", [provider.provider_id.to_string()])?;
            transaction.execute("INSERT INTO routing_configs(tool_id,first_byte_timeout_seconds,idle_timeout_seconds,request_timeout_seconds,updated_at) VALUES('codex',1,1,5,0)", [])?;
            transaction.execute("INSERT INTO route_credentials(tool_id,auth_mode,updated_at) VALUES('codex','loopback_untrusted',0)", [])?;
            Ok(())
        })
        .expect("准备路由 Provider");
    let listen_probe =
        std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).expect("分配路由端口");
    let listen_port = listen_probe.local_addr().expect("读取路由端口").port();
    drop(listen_probe);
    let contract = contract::ToolContract::parse(include_str!(
        "../contracts/fixtures/routing_loopback_test.toml"
    ))
    .expect("读取隔离路由契约");
    provider_network::permit_fixture_loopback(&database);
    let runtime = RoutingRuntime::with_dependencies(
        database,
        std::sync::Arc::new(MemoryCredentialStore(Mutex::new(HashMap::new()))),
    )
    .with_test_contracts(vec![contract]);
    tauri::async_runtime::block_on(async move {
        let upstream_listener =
            tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, upstream_port))
                .await
                .expect("启动上游监听");
        let (upstream_shutdown, upstream_receiver) = tokio::sync::oneshot::channel();
        let upstream_task = tokio::spawn(async move {
            let router = axum::Router::new().route(
                "/v1/messages",
                axum::routing::post(|| async {
                    let body = concat!(
                        "event: message_start\n",
                        "data: {\"type\":\"message_start\",\"message\":{\"id\":\"a1\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"claude-test\",\"content\":[],\"usage\":{\"input_tokens\":4,\"cache_read_input_tokens\":0,\"cache_creation_input_tokens\":0}}}\n\n",
                        "event: content_block_start\n",
                        "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
                        "event: content_block_delta\n",
                        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"translated\"}}\n\n",
                        "event: content_block_stop\n",
                        "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
                        "event: message_delta\n",
                        "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":2}}\n\n",
                        "event: message_stop\n",
                        "data: {\"type\":\"message_stop\"}\n\n"
                    );
                    ([ ("content-type", "text/event-stream") ], body)
                }),
            );
            let _ = axum::serve(upstream_listener, router)
                .with_graceful_shutdown(async {
                    let _ = upstream_receiver.await;
                })
                .await;
        });
        runtime.start(listen_port).await.expect("启动路由");
        let response = reqwest::Client::new()
            .post(format!("http://127.0.0.1:{listen_port}/agent-dock/codex/v1/chat/completions"))
            .json(&serde_json::json!({"model":"model-a","messages":[{"role":"user","content":"hello"}],"max_tokens":32,"stream":true,"stream_options":{"include_usage":true}}))
            .send()
            .await
            .expect("请求路由");
        assert_eq!(response.status(), reqwest::StatusCode::OK);
        let body = response.text().await.expect("读取转换后的流");
        assert!(body.contains("translated"), "转换响应缺少正文：{body}");
        assert!(body.contains("[DONE]"));
        assert!(body.contains("\"prompt_tokens\":4"));
        runtime.stop(listen_port).await.expect("停止路由");
        let _ = upstream_shutdown.send(());
        let _ = upstream_task.await;
    });
}

#[test]
fn routing_control_replay_conflict_and_interrupted_record_survive_restart() {
    let root = TestRoot::new();
    let database = std::sync::Arc::new(Database::open(&root.paths).expect("打开数据库"));
    let runtime = RoutingRuntime::default();
    let request = RoutingControlRequest {
        operation_id: Uuid::new_v4(),
        tool_id: ToolId::Codex,
        expected_revision: 0,
        action: RoutingAction::Stop,
        confirm: true,
    };
    let stopped = tauri::async_runtime::block_on(RoutingService::control(
        database.clone(),
        &runtime,
        &request,
    ))
    .expect("停止未监听服务");
    assert!(!stopped.listening);
    let replay = tauri::async_runtime::block_on(RoutingService::control(
        database.clone(),
        &runtime,
        &request,
    ))
    .expect("读取持久化重复结果");
    assert_eq!(replay.status, stopped.status);
    assert!(matches!(
        database
            .operation_status(request.operation_id)
            .expect("查询完成状态")
            .status,
        crate::domain::operation::OperationStatus::Completed
    ));
    let mut conflict = request.clone();
    conflict.expected_revision = 1;
    assert!(matches!(
        tauri::async_runtime::block_on(RoutingService::control(
            database.clone(),
            &runtime,
            &conflict
        ))
        .expect_err("同 ID 不同参数应冲突")
        .code,
        ErrorCode::OperationIdConflict
    ));
    let interrupted = RoutingControlRequest {
        operation_id: Uuid::new_v4(),
        ..request
    };
    assert!(
        database
            .begin_routing_control(&interrupted)
            .expect("登记待执行监听操作")
            .is_none()
    );
    drop(database);
    let reopened = Database::open(&root.paths).expect("重新启动");
    let status = reopened
        .operation_status(interrupted.operation_id)
        .expect("读取中断状态");
    assert!(matches!(
        status.status,
        crate::domain::operation::OperationStatus::Failed
    ));
    assert!(matches!(status.error_code, Some(ErrorCode::Cancelled)));
    assert!(matches!(
        reopened
            .begin_routing_control(&interrupted)
            .expect_err("不重放中断监听")
            .code,
        ErrorCode::Cancelled
    ));
}

#[test]
fn routing_control_replay_rejects_corrupt_persisted_error() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let request = RoutingControlRequest {
        operation_id: Uuid::new_v4(),
        tool_id: ToolId::Codex,
        expected_revision: 0,
        action: RoutingAction::Stop,
        confirm: true,
    };
    database
        .begin_routing_control(&request)
        .expect("登记路由操作");
    let error = CommandError::conflict("测试失败");
    database
        .finish_routing_control(request.operation_id, Err(&error))
        .expect("保存路由错误");
    database
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE operations SET cursor_json=json_set(cursor_json,'$.error',json(?2)) WHERE operation_id=?1",
            rusqlite::params![request.operation_id.to_string(), serde_json::json!("损坏").to_string()],
        )
        .unwrap();
    assert!(matches!(
        database
            .begin_routing_control(&request)
            .expect_err("损坏的错误收据不能降级为通用冲突")
            .code,
        ErrorCode::Internal
    ));
}

#[test]
fn routing_control_records_port_failure_and_replays_without_starting_again() {
    let root = TestRoot::new();
    let database = std::sync::Arc::new(Database::open(&root.paths).expect("打开数据库"));
    let listener =
        std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).expect("占用测试端口");
    let port = listener.local_addr().expect("读取测试端口").port();
    let settings = database.settings().expect("读取设置");
    SettingsService::save(
        &database,
        &SettingsWriteRequest {
            operation_id: Uuid::new_v4(),
            expected_revision: settings.revision,
            patch: SettingsPatch {
                theme: settings.theme,
                language: settings.language,
                listen_port: port,
                backup_policy: settings.backup_policy,
                allow_local_provider: false,
            },
            confirm: true,
        },
    )
    .expect("设置测试端口");
    let runtime = RoutingRuntime::default();
    let request = RoutingControlRequest {
        operation_id: Uuid::new_v4(),
        tool_id: ToolId::Codex,
        expected_revision: 0,
        action: RoutingAction::Start,
        confirm: true,
    };
    assert!(matches!(
        tauri::async_runtime::block_on(RoutingService::control(
            database.clone(),
            &runtime,
            &request
        ))
        .expect_err("端口占用应失败")
        .code,
        ErrorCode::PortUnavailable
    ));
    assert!(matches!(
        database
            .operation_status(request.operation_id)
            .expect("读取失败结果")
            .status,
        crate::domain::operation::OperationStatus::Failed
    ));
    drop(listener);
    assert!(matches!(
        tauri::async_runtime::block_on(RoutingService::control(
            database.clone(),
            &runtime,
            &request
        ))
        .expect_err("同 ID 返回原失败")
        .code,
        ErrorCode::PortUnavailable
    ));
    assert!(!runtime.status(port).listening);
    let retry = RoutingControlRequest {
        operation_id: Uuid::new_v4(),
        ..request
    };
    tauri::async_runtime::block_on(async {
        assert!(
            RoutingService::control(database, &runtime, &retry)
                .await
                .expect("新操作可启动")
                .listening
        );
        runtime.stop(port).await.expect("释放测试端口");
    });
}

#[test]
fn routing_start_persists_restore_intent_and_failed_start_clears_it() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    database
        .transaction(|transaction| {
            transaction.execute(
                "INSERT INTO tool_bindings(tool_id,mode,direct_provider_id,revision,updated_at) VALUES('codex','routing',NULL,0,0)",
                [],
            )?;
            Ok(())
        })
        .expect("登记路由工具");
    let request = RoutingControlRequest {
        operation_id: Uuid::new_v4(),
        tool_id: ToolId::Codex,
        expected_revision: 0,
        action: RoutingAction::Start,
        confirm: true,
    };
    database
        .begin_routing_control(&request)
        .expect("登记启动操作");
    assert!(database.has_routing_restore_intent().expect("读取恢复意图"));
    drop(database);
    let database = Database::open(&root.paths).expect("重启后读取数据库");
    assert!(
        database
            .has_routing_restore_intent()
            .expect("恢复意图跨重启保留")
    );
    assert_eq!(
        database
            .restore_routing_intent()
            .expect("路由已保持接管状态时恢复应幂等"),
        1
    );
    let error = CommandError::new(ErrorCode::PortUnavailable, "测试端口不可用");
    database
        .finish_routing_control(request.operation_id, Err(&error))
        .expect("登记启动失败");
    assert!(
        !database
            .has_routing_restore_intent()
            .expect("读取已清理恢复意图")
    );
}

#[test]
fn routing_shutdown_restores_internal_binding_after_restart() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    database
        .transaction(|transaction| {
            transaction.execute(
                "INSERT INTO tool_bindings(tool_id,mode,revision,updated_at) VALUES('codex','routing',3,0)",
                [],
            )?;
            Ok(())
        })
        .expect("登记路由绑定");

    assert_eq!(
        database.prepare_routing_shutdown().expect("退出前恢复直连"),
        1
    );
    let direct_binding = database.tool_binding(&ToolId::Codex).expect("读取直连绑定");
    assert!(matches!(direct_binding.mode, ToolMode::Direct));
    assert_eq!(direct_binding.revision, 4);
    assert!(database.has_routing_restore_intent().expect("读取恢复意图"));

    assert_eq!(
        database
            .prepare_routing_shutdown()
            .expect("重复退出准备保留恢复意图"),
        0
    );
    assert!(
        database
            .has_routing_restore_intent()
            .expect("重试后仍有恢复意图")
    );

    drop(database);
    let database = Database::open(&root.paths).expect("重启后打开数据库");
    assert_eq!(
        database.restore_routing_intent().expect("按意图恢复路由"),
        1
    );
    let restored_binding = database
        .tool_binding(&ToolId::Codex)
        .expect("读取恢复后的绑定");
    assert!(matches!(restored_binding.mode, ToolMode::Routing));
    assert_eq!(restored_binding.revision, 5);
}

#[tokio::test]
async fn app_prepare_close_serializes_with_routing_control_and_restores_binding() {
    use crate::application::app_service::AppService;
    use std::sync::Arc;

    let root = TestRoot::new();
    let database = Arc::new(Database::open(&root.paths).expect("打开数据库"));
    let credential_store = Arc::new(MemoryCredentialStore(Mutex::new(HashMap::new())));
    let runtime = RoutingRuntime::with_dependencies(database.clone(), credential_store.clone());
    let probe =
        std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).expect("申请临时端口");
    let port = probe.local_addr().expect("读取临时端口").port();
    drop(probe);
    database
        .transaction(|transaction| {
            transaction.execute(
                "INSERT INTO settings(key,value_json,revision,updated_at) VALUES('routing.listen_port',?1,0,0)",
                [port.to_string()],
            )?;
            transaction.execute(
                "INSERT INTO tool_bindings(tool_id,mode,revision,updated_at) VALUES('codex','routing',3,0)",
                [],
            )?;
            Ok(())
        })
        .expect("登记路由端口和工具绑定");
    runtime.start(port).await.expect("启动本地路由");

    let control_guard = runtime.control_gate.lock().await;
    let database_for_close = database.clone();
    let paths_for_close = root.paths.clone();
    let credential_store_for_close = credential_store.clone();
    let runtime_for_close = runtime.clone();
    let mut close_task = tokio::spawn(async move {
        AppService::prepare_close(
            database_for_close,
            &paths_for_close,
            credential_store_for_close.as_ref(),
            &runtime_for_close,
        )
        .await
    });
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(20), &mut close_task)
            .await
            .is_err()
    );
    assert!(runtime.status(port).listening);
    drop(control_guard);

    let status = close_task
        .await
        .expect("关闭准备任务应完成")
        .expect("关闭准备成功");
    assert!(!status.listening);
    assert!(
        database
            .has_routing_restore_intent()
            .expect("保留启动恢复意图")
    );
    assert!(matches!(
        database
            .tool_binding(&ToolId::Codex)
            .expect("读取工具绑定")
            .mode,
        ToolMode::Direct
    ));
}

#[tokio::test]
async fn app_routing_startup_restores_intent_and_exposes_port_or_intent_errors() {
    use crate::application::app_service::AppService;
    use std::sync::Arc;
    for scenario in ["none", "restore", "occupied", "invalid_intent"] {
        let root = TestRoot::new();
        let database = Arc::new(Database::open(&root.paths).unwrap());
        let store = Arc::new(MemoryCredentialStore(Mutex::new(HashMap::new())));
        let runtime = RoutingRuntime::with_dependencies(database.clone(), store.clone());
        let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let occupied = if scenario == "occupied" {
            Some(listener)
        } else {
            drop(listener);
            None
        };
        database.transaction(|transaction| {
            transaction.execute("INSERT INTO settings(key,value_json,revision,updated_at) VALUES('routing.listen_port',?1,0,0)", [port.to_string()])?;
            if scenario != "none" {
                transaction.execute("INSERT INTO tool_bindings(tool_id,mode,revision,updated_at) VALUES('codex','routing',3,0)", [])?;
            }
            Ok(())
        }).unwrap();
        if scenario != "none" {
            database.prepare_routing_shutdown().unwrap();
        }
        if scenario == "invalid_intent" {
            database
                .connection
                .lock()
                .unwrap()
                .execute(
                    "UPDATE settings SET value_json='{}' WHERE key='routing.restore_modes'",
                    [],
                )
                .unwrap();
        }
        let outcome = AppService::resume_routing(
            database.clone(),
            root.paths.clone(),
            store.clone(),
            &runtime,
        )
        .await;
        match scenario {
            "restore" => {
                outcome.unwrap();
                assert!(runtime.status(port).listening);
                assert!(database.routing_restore_error().unwrap().is_none());
                let revision = database.tool_binding(&ToolId::Codex).unwrap().revision;
                AppService::resume_routing(database.clone(), root.paths.clone(), store, &runtime)
                    .await
                    .unwrap();
                assert_eq!(
                    database.tool_binding(&ToolId::Codex).unwrap().revision,
                    revision
                );
                runtime.stop(port).await.unwrap();
            }
            "none" => {
                outcome.unwrap();
                assert!(!runtime.status(port).listening);
            }
            _ => {
                outcome.unwrap_err();
                assert!(!runtime.status(port).listening);
                assert!(database.routing_restore_error().unwrap().is_some());
                if scenario == "occupied" {
                    assert!(database.has_routing_restore_intent().unwrap());
                }
            }
        }
        drop(occupied);
    }
}

#[tokio::test]
async fn app_routing_startup_cancelled_waiter_keeps_control_until_worker_and_listener_finish() {
    use crate::application::app_service::AppService;
    use std::sync::Arc;
    let root = TestRoot::new();
    let database = Arc::new(Database::open(&root.paths).unwrap());
    let store = Arc::new(MemoryCredentialStore(Mutex::new(HashMap::new())));
    let runtime = RoutingRuntime::with_dependencies(database.clone(), store.clone());
    let probe = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = probe.local_addr().unwrap().port();
    drop(probe);
    database.transaction(|transaction| {
        transaction.execute("INSERT INTO settings(key,value_json,revision,updated_at) VALUES('routing.listen_port',?1,0,0)", [port.to_string()])?;
        transaction.execute("INSERT INTO tool_bindings(tool_id,mode,revision,updated_at) VALUES('codex','routing',3,0)", [])?;
        Ok(())
    }).unwrap();
    database.prepare_routing_shutdown().unwrap();
    let connection_guard = database.connection.lock().unwrap();
    let database_for_start = database.clone();
    let runtime_for_start = runtime.clone();
    let paths_for_start = root.paths.clone();
    let start_task = tokio::spawn(async move {
        AppService::resume_routing(
            database_for_start,
            paths_for_start,
            store,
            &runtime_for_start,
        )
        .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while runtime.control_gate.try_lock().is_ok() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    start_task.abort();
    assert!(start_task.await.unwrap_err().is_cancelled());
    assert!(runtime.control_gate.try_lock().is_err());
    drop(connection_guard);
    let control_guard = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        runtime.control_gate.lock(),
    )
    .await
    .unwrap();
    assert!(runtime.status(port).listening);
    assert!(database.routing_restore_error().unwrap().is_none());
    drop(control_guard);
    database.prepare_routing_shutdown().unwrap();
    runtime.stop(port).await.unwrap();
}

#[test]
fn routing_restore_intent_rejects_changed_provider_and_exhausted_revision() {
    for revision in [3, 5] {
        let root = TestRoot::new();
        let database = Database::open(&root.paths).unwrap();
        let changed_provider =
            ProviderService::save(&database, &create_request("恢复后变更的Provider")).unwrap();
        database.transaction(|transaction| {
            transaction.execute("INSERT INTO tool_bindings(tool_id,mode,revision,updated_at) VALUES('codex','routing',3,0)", [])?;
            Ok(())
        }).unwrap();
        database.prepare_routing_shutdown_intent().unwrap();
        database
            .connection
            .lock()
            .unwrap()
            .execute(
                "UPDATE tool_bindings SET revision=?1,current_provider_id=?2 WHERE tool_id='codex'",
                rusqlite::params![revision, changed_provider.provider_id.to_string()],
            )
            .unwrap();
        assert!(matches!(
            database.restore_routing_intent().unwrap_err().code,
            ErrorCode::Conflict
        ));
        assert_eq!(
            database.tool_binding(&ToolId::Codex).unwrap().revision,
            revision as u64
        );
    }
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    database.transaction(|transaction| {
        transaction.execute("INSERT INTO tool_bindings(tool_id,mode,revision,updated_at) VALUES('codex','routing',?1,0)", [i64::MAX - 1])?;
        Ok(())
    }).unwrap();
    database.prepare_routing_shutdown().unwrap();
    database.restore_routing_intent().unwrap_err();
    assert_eq!(
        database.tool_binding(&ToolId::Codex).unwrap().revision,
        i64::MAX as u64
    );
    assert!(database.has_routing_restore_intent().unwrap());
}

#[test]
fn routing_restore_intent_rejects_external_binding_change() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    database
        .transaction(|transaction| {
            transaction.execute(
                "INSERT INTO tool_bindings(tool_id,mode,revision,updated_at) VALUES('codex','routing',0,0)",
                [],
            )?;
            Ok(())
        })
        .expect("登记路由绑定");
    database.prepare_routing_shutdown().expect("退出前恢复直连");
    database
        .transaction(|transaction| {
            transaction.execute(
                "UPDATE tool_bindings SET revision=8 WHERE tool_id='codex'",
                [],
            )?;
            Ok(())
        })
        .expect("模拟外部绑定变化");

    assert!(matches!(
        database
            .restore_routing_intent()
            .expect_err("外部变化应停止恢复")
            .code,
        ErrorCode::Conflict
    ));
    let binding = database.tool_binding(&ToolId::Codex).expect("读取原绑定");
    assert!(matches!(binding.mode, ToolMode::Direct));
    assert_eq!(binding.revision, 8);
}

#[test]
fn routing_provider_selection_requires_tool_membership_and_rejects_open_circuit() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let provider = ProviderService::save(&database, &create_request("tool-membership"))
        .expect("创建 Provider");
    database.transaction(|transaction| {
        transaction.execute("UPDATE providers SET route_eligibility='allowed',verification_state='verified' WHERE id=?1", [provider.provider_id.to_string()])?;
        Ok(())
    }).expect("登记可用资格");
    assert!(matches!(
        database
            .select_route_provider(&ToolId::Codex, "model-a", &[])
            .expect_err("不能回退到全局 Provider")
            .code,
        ErrorCode::RouteNotFound
    ));
    database.transaction(|transaction| {
        transaction.execute("INSERT INTO tool_bindings(tool_id,mode,updated_at) VALUES('codex','routing',0)", [])?;
        transaction.execute("INSERT INTO routing_members(tool_id,provider_id,member_type) VALUES('codex',?1,'failover')", [provider.provider_id.to_string()])?;
        Ok(())
    }).expect("登记工具成员");
    assert_eq!(
        database
            .select_route_provider(&ToolId::Codex, "model-a", &[])
            .expect("使用所属工具成员")
            .provider_id,
        provider.provider_id
    );
    assert!(matches!(
        database
            .select_route_provider(&ToolId::ClaudeCode, "model-a", &[])
            .expect_err("其他工具不能借用成员")
            .code,
        ErrorCode::RouteNotFound
    ));
    database
        .transaction(|transaction| {
            transaction.execute(
                "UPDATE provider_health SET state='open' WHERE tool_id='codex' AND provider_id=?1",
                [provider.provider_id.to_string()],
            )?;
            Ok(())
        })
        .expect("打开熔断");
    assert!(matches!(
        database
            .select_route_provider(&ToolId::Codex, "model-a", &[])
            .expect_err("熔断成员不得放行")
            .code,
        ErrorCode::RouteNotFound
    ));
    let stop = RoutingControlRequest {
        operation_id: Uuid::new_v4(),
        tool_id: ToolId::Codex,
        expected_revision: 0,
        action: RoutingAction::Stop,
        confirm: true,
    };
    assert!(matches!(
        database
            .begin_routing_control(&stop)
            .expect_err("尚未恢复直连时禁止停止")
            .code,
        ErrorCode::UnsupportedVersion
    ));
}

#[test]
fn routing_switch_provider_updates_internal_default_with_cas_and_idempotency() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let provider = ProviderService::save(&database, &create_request("内部路由 Provider"))
        .expect("创建 Provider");
    let fallback = ProviderService::save(&database, &create_request("内部路由备用 Provider"))
        .expect("创建备用 Provider");
    database
        .transaction(|transaction| {
            transaction.execute(
                "UPDATE providers SET route_eligibility='allowed',verification_state='verified' WHERE id IN (?1,?2)",
                rusqlite::params![provider.provider_id.to_string(), fallback.provider_id.to_string()],
            )?;
            transaction.execute(
                "INSERT INTO tool_bindings(tool_id,mode,revision,updated_at) VALUES('codex','routing',0,0)",
                [],
            )?;
            transaction.execute(
                "INSERT INTO routing_members(tool_id,provider_id,member_type,enabled,revision) VALUES('codex',?1,'failover',1,0)",
                [provider.provider_id.to_string()],
            )?;
            transaction.execute(
                "INSERT INTO routing_members(tool_id,provider_id,member_type,sort_order,enabled,revision) VALUES('codex',?1,'failover',1,1,0)",
                [fallback.provider_id.to_string()],
            )?;
            Ok(())
        })
        .expect("准备内部路由绑定");
    let request = ConfigWriteRequest {
        operation_id: Uuid::new_v4(),
        tool_id: ToolId::Codex,
        expected_revision: 0,
        expected_file_hashes: Vec::new(),
        intent: ConfigIntent::SetProvider {
            provider_id: fallback.provider_id,
        },
        confirm: true,
    };
    let accepted =
        crate::application::tool_service::ToolService::switch_routing_provider(&database, &request)
            .expect("切换内部路由 Provider");
    assert_eq!(accepted.status, "committed");
    let binding = database
        .tool_binding(&ToolId::Codex)
        .expect("读取内部路由绑定");
    assert_eq!(binding.route_provider_id, Some(fallback.provider_id));
    assert_eq!(binding.revision, 1);
    assert_eq!(
        crate::application::tool_service::ToolService::switch_routing_provider(&database, &request)
            .expect("幂等重放")
            .operation_id,
        request.operation_id
    );
    assert_eq!(
        database
            .operation_status(request.operation_id)
            .expect("读取切换操作状态")
            .revision,
        Some(1)
    );
    assert_eq!(
        database
            .select_route_provider(&ToolId::Codex, "model-a", &[])
            .expect("选择切换后的默认 Provider")
            .provider_id,
        fallback.provider_id
    );
    let mut stale = request.clone();
    stale.operation_id = Uuid::new_v4();
    stale.expected_revision = 0;
    assert!(matches!(
        crate::application::tool_service::ToolService::switch_routing_provider(&database, &stale)
            .expect_err("过期切换应冲突")
            .code,
        ErrorCode::Conflict
    ));
}

#[test]
fn routing_health_ignores_auth_errors_and_reset_preserves_history_and_other_tools() {
    let root = TestRoot::new();
    let database = std::sync::Arc::new(Database::open(&root.paths).expect("打开数据库"));
    let provider =
        ProviderService::save(&database, &create_request("health-test")).expect("创建 Provider");
    for _ in 0..3 {
        database
            .record_routing_attempt(
                Uuid::new_v4(),
                Uuid::new_v4(),
                &ToolId::Codex,
                provider.provider_id,
                "model-a",
                Some(401),
                12,
                Some(12),
                Some(false),
                Some("upstream_rejected"),
                None,
                None,
                None,
            )
            .expect("登记认证失败");
    }
    let health = database
        .list_provider_health(&ToolId::Codex)
        .expect("读取健康状态");
    assert_eq!(health[0].state, "closed");
    assert_eq!(health[0].consecutive_failures, 0);
    for tool in [ToolId::Codex, ToolId::ClaudeCode] {
        for _ in 0..3 {
            database
                .record_routing_attempt(
                    Uuid::new_v4(),
                    Uuid::new_v4(),
                    &tool,
                    provider.provider_id,
                    "model-a",
                    Some(503),
                    20,
                    Some(20),
                    Some(false),
                    Some("upstream_rejected"),
                    None,
                    None,
                    None,
                )
                .expect("登记服务失败");
        }
    }
    assert_eq!(
        database
            .list_provider_health(&ToolId::Codex)
            .expect("读取熔断状态")[0]
            .state,
        "open"
    );
    let request = RoutingControlRequest {
        operation_id: Uuid::new_v4(),
        tool_id: ToolId::Codex,
        expected_revision: 0,
        action: RoutingAction::ResetCircuit,
        confirm: true,
    };
    tauri::async_runtime::block_on(RoutingService::control(
        database.clone(),
        &RoutingRuntime::default(),
        &request,
    ))
    .expect("重置所选工具熔断");
    let reset = database
        .list_provider_health(&ToolId::Codex)
        .expect("读取重置状态");
    assert_eq!(reset[0].state, "closed");
    assert_eq!(reset[0].consecutive_failures, 0);
    assert_eq!(reset[0].total_requests, 6);
    assert_eq!(reset[0].failed_requests, 6);
    assert_eq!(
        database
            .list_provider_health(&ToolId::ClaudeCode)
            .expect("读取其他工具状态")[0]
            .state,
        "open"
    );
    let query = UsageQuery {
        cursor: None,
        limit: 2,
        from_utc: None,
        to_utc: None,
        tool: Some(ToolId::Codex),
        provider_id: Some(provider.provider_id),
        model_id: Some("model-a".into()),
        data_source: None,
    };
    let page = RoutingService::logs(&database, &query).expect("筛选路由日志");
    assert_eq!(page.items.len(), 2);
    assert!(page.has_more);
    assert!(page.items.iter().all(
        |item| item.data_source == "routing" && item.provider_id == Some(provider.provider_id)
    ));
    let mut next = query;
    next.cursor = page.next_cursor;
    assert_eq!(
        RoutingService::logs(&database, &next)
            .expect("查询第二页")
            .items
            .len(),
        2
    );
}

#[test]
fn routing_runtime_rejects_origin_unknown_path_and_unverified_contract() {
    let root = TestRoot::new();
    let database = std::sync::Arc::new(Database::open(&root.paths).expect("打开数据库"));
    let runtime = RoutingRuntime::with_dependencies(
        database.clone(),
        std::sync::Arc::new(MemoryCredentialStore(Mutex::new(HashMap::new()))),
    );
    let probe = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).expect("分配端口");
    let port = probe.local_addr().expect("读取端口").port();
    drop(probe);
    tauri::async_runtime::block_on(async {
        runtime.start(port).await.expect("启动监听");
        let client = reqwest::Client::new();
        let origin = client
            .get(format!("http://127.0.0.1:{port}/health"))
            .header("origin", "https://example.invalid")
            .send()
            .await
            .expect("请求浏览器来源");
        assert_eq!(origin.status(), reqwest::StatusCode::UNAUTHORIZED);
        let unknown = client
            .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
            .json(&serde_json::json!({"model":"model-a","messages":[]}))
            .send()
            .await
            .expect("请求无工具归属入口");
        assert_eq!(unknown.status(), reqwest::StatusCode::NOT_FOUND);
        let unverified = client
            .post(format!(
                "http://127.0.0.1:{port}/agent-dock/codex/v1/chat/completions"
            ))
            .json(&serde_json::json!({"model":"model-a","messages":[]}))
            .send()
            .await
            .expect("请求未核实工具入口");
        assert_eq!(unverified.status(), reqwest::StatusCode::NOT_IMPLEMENTED);
        runtime.stop(port).await.expect("停止监听");
        runtime.start(port).await.expect("同端口重新启动");
        runtime.stop(port).await.expect("再次停止监听");
    });
    assert_eq!(
        database
            .routing_logs(&UsageQuery {
                cursor: None,
                limit: 20,
                tool: None,
                provider_id: None,
                model_id: None,
                data_source: None,
                from_utc: None,
                to_utc: None
            })
            .expect("查询转发日志")
            .items
            .len(),
        0
    );
}

#[test]
fn referenced_provider_cannot_be_deleted_and_replay_does_not_delete_twice() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let first = ProviderService::save(&database, &create_request("referenced")).expect("创建");
    database.transaction(|transaction| {transaction.execute("INSERT INTO projects(id,name,directory,created_at,updated_at) VALUES('project-1','fixture','project-fixture',0,0)",[])?;
        transaction.execute("INSERT INTO project_snapshots(project_id,provider_snapshot_json,mcp_snapshot_json,skill_snapshot_json,prompt_snapshot_json,updated_at) VALUES('project-1',?1,'{}','{}','{}',0)",[format!("{{\"codex\":{{\"providerId\":\"{}\"}}}}",first.provider_id)])?;Ok(())}).expect("创建项目引用");
    let delete = ProviderDeleteRequest {
        operation_id: Uuid::new_v4(),
        provider_id: first.provider_id,
        expected_revision: 0,
        confirm: true,
    };
    assert!(matches!(
        ProviderService::delete(
            &database,
            &MemoryCredentialStore(Mutex::new(HashMap::new())),
            &delete
        )
        .expect_err("引用不能删除")
        .code,
        ErrorCode::Conflict
    ));
    database
        .transaction(|transaction| {
            transaction.execute("DELETE FROM projects WHERE id='project-1'", [])?;
            Ok(())
        })
        .expect("解除引用");
    ProviderService::delete(
        &database,
        &MemoryCredentialStore(Mutex::new(HashMap::new())),
        &delete,
    )
    .expect("删除");
    ProviderService::delete(
        &database,
        &MemoryCredentialStore(Mutex::new(HashMap::new())),
        &delete,
    )
    .expect("重复删除");
    assert!(matches!(
        database
            .get_provider(first.provider_id)
            .expect_err("已删除")
            .code,
        ErrorCode::NotFound
    ));
}

#[test]
fn pagination_search_and_reorder_are_persistent_and_atomic() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let first = ProviderService::save(&database, &create_request("alpha")).expect("创建 alpha");
    let second = ProviderService::save(&database, &create_request("beta")).expect("创建 beta");
    let page = ProviderService::list(&database, None, None, 1).expect("分页");
    assert!(page.has_more);
    assert_eq!(page.items[0].provider_id, first.provider_id);
    let next =
        ProviderService::list(&database, None, page.next_cursor.as_deref(), 1).expect("第二页");
    assert!(!next.has_more);
    assert_eq!(next.items[0].provider_id, second.provider_id);
    assert_eq!(
        ProviderService::list(&database, Some("model-a"), None, 200)
            .expect("模型搜索")
            .items
            .len(),
        2
    );
    assert!(ProviderService::list(&database, None, None, 0).is_err());
    let request = ProviderReorderRequest {
        operation_id: Uuid::new_v4(),
        confirm: true,
        item_list: vec![
            ProviderReorderItem {
                provider_id: second.provider_id,
                expected_revision: 0,
            },
            ProviderReorderItem {
                provider_id: first.provider_id,
                expected_revision: 0,
            },
        ],
    };
    ProviderService::reorder(&database, &request).expect("保存顺序");
    let mut stale = request.clone();
    stale.operation_id = Uuid::new_v4();
    stale.item_list.reverse();
    assert!(ProviderService::reorder(&database, &stale).is_err());
    assert_eq!(
        database
            .list_providers(None, None, 200)
            .expect("真实顺序")
            .items[0]
            .provider_id,
        second.provider_id
    );
}

#[test]
fn provider_presets_are_searchable_non_sensitive_and_apply_idempotently() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let preset_list = ProviderService::presets(Some("deepseek")).expect("搜索预设");
    assert_eq!(preset_list.len(), 1);
    let preset = &preset_list[0];
    assert_eq!(preset.preset_id, "deepseek");
    assert!(preset.note.contains("非敏感"));
    assert!(preset.base_url.starts_with("https://"));
    let request = crate::domain::preset::ProviderPresetApplyRequest {
        operation_id: Uuid::new_v4(),
        preset_id: preset.preset_id.clone(),
        confirm: true,
    };
    let created = ProviderService::apply_preset(&database, &request).expect("应用预设");
    assert_eq!(created.name, "DeepSeek");
    assert!(matches!(created.category, ProviderCategory::Preset));
    assert!(matches!(
        created.verification_state,
        VerificationState::Unverified
    ));
    assert_eq!(
        ProviderService::apply_preset(&database, &request)
            .expect("幂等重放")
            .provider_id,
        created.provider_id
    );
    assert!(matches!(
        ProviderService::apply_preset(
            &database,
            &crate::domain::preset::ProviderPresetApplyRequest {
                operation_id: Uuid::new_v4(),
                preset_id: "missing".into(),
                confirm: true,
            },
        )
        .expect_err("未知预设")
        .code,
        ErrorCode::NotFound
    ));
}

#[test]
fn provider_connection_test_uses_keychain_reference_without_persisting_request_data() {
    let root = TestRoot::new();
    let database = std::sync::Arc::new(Database::open(&root.paths).expect("打开数据库"));
    let provider =
        ProviderService::save(&database, &create_request("连接测试")).expect("创建 Provider");
    let credential_generation = Uuid::new_v4();
    let credential_store = MemoryCredentialStore(Mutex::new(HashMap::from([(
        format!(
            "provider/{}/api_key/{credential_generation}",
            provider.provider_id
        ),
        b"test-key".to_vec(),
    )])));
    tauri::async_runtime::block_on(async {
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .expect("启动连接测试服务");
        let port = listener.local_addr().expect("读取连接测试端口").port();
        database
            .transaction(|transaction| {
                transaction.execute(
                    "UPDATE providers SET base_url=?1,auth_type='api_key' WHERE id=?2",
                    rusqlite::params![
                        format!("http://127.0.0.1:{port}/health"),
                        provider.provider_id.to_string()
                    ],
                )?;
                transaction.execute(
                    "INSERT INTO provider_credentials(provider_id,credential_kind,slot,keychain_service,keychain_account,updated_at) VALUES(?1,'api_key','', 'agent-dock',?2,0)",
                    rusqlite::params![
                        provider.provider_id.to_string(),
                        format!("provider/{}/api_key/{credential_generation}", provider.provider_id)
                    ],
                )?;
                Ok(())
            })
            .expect("登记连接测试凭据引用");
        let (shutdown_sender, shutdown_receiver) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                axum::Router::new().route(
                    "/health",
                    axum::routing::get(|headers: axum::http::HeaderMap| async move {
                        assert_eq!(
                            headers
                                .get("authorization")
                                .and_then(|value| value.to_str().ok()),
                            Some("Bearer test-key")
                        );
                        axum::http::StatusCode::NO_CONTENT
                    }),
                ),
            )
            .with_graceful_shutdown(async {
                let _ = shutdown_receiver.await;
            })
            .await
            .expect("连接测试服务退出");
        });
        provider_network::permit_fixture_loopback(&database);
        let result = ProviderService::test_connection(
            &database,
            &credential_store,
            &ConnectionTestRequest {
                provider_id: provider.provider_id,
                expected_revision: provider.revision,
                timeout_seconds: 5,
                credential_slot: None,
                credential_operation_id: None,
            },
        )
        .await
        .expect("执行连接测试");
        assert_eq!(result.status, "reachable");
        assert_eq!(result.status_code, Some(204));
        assert_eq!(
            credential_store
                .0
                .lock()
                .expect("读取凭据测试存储")
                .get(&format!(
                    "provider/{}/api_key/{credential_generation}",
                    provider.provider_id
                ))
                .map(Vec::as_slice),
            Some(b"test-key".as_slice())
        );
        let _ = shutdown_sender.send(());
        server.await.expect("等待连接测试服务");
    });
}

#[test]
fn provider_snapshot_import_export_is_non_sensitive_deduplicated_and_idempotent() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let created = ProviderService::save(&database, &create_request("导出连接")).expect("创建");
    let snapshot = ProviderService::export(
        &database,
        &MemoryCredentialStore(Mutex::new(HashMap::new())),
    )
    .expect("导出");
    assert_eq!(snapshot.format, "agent-dock-provider-snapshot");
    assert_eq!(snapshot.version, 1);
    assert_eq!(snapshot.providers.len(), 1);
    assert!(
        !serde_json::to_string(&snapshot)
            .expect("快照编码")
            .contains("keychain")
    );

    let mut import_snapshot = snapshot.clone();
    let mut new_item = import_snapshot.providers[0].clone();
    new_item.name = "导入连接".into();
    import_snapshot.providers.push(new_item);
    let request = ProviderImportRequest {
        operation_id: Uuid::new_v4(),
        snapshot: import_snapshot,
        confirm: true,
    };
    let imported = ProviderService::import(&database, &request).expect("重复快照导入");
    assert_eq!(imported.imported_list.len(), 1);
    assert_eq!(imported.skipped_count, 1);
    assert_eq!(
        ProviderService::import(&database, &request)
            .expect("幂等重放")
            .skipped_count,
        1
    );
    assert_eq!(
        ProviderService::get(&database, created.provider_id)
            .expect("原 Provider 保留")
            .models,
        vec!["model-a"]
    );
}

#[test]
fn settings_are_cas_protected_and_survive_restart() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    assert_eq!(database.settings().expect("默认设置").listen_port, 15721);
    let request = SettingsWriteRequest {
        operation_id: Uuid::new_v4(),
        expected_revision: 0,
        confirm: true,
        patch: SettingsPatch {
            theme: Theme::Dark,
            language: "zh-CN".into(),
            listen_port: 18080,
            backup_policy: BackupPolicy::Daily,
            allow_local_provider: false,
        },
    };
    assert_eq!(
        SettingsService::save(&database, &request)
            .expect("保存设置")
            .revision,
        1
    );
    assert_eq!(
        SettingsService::save(&database, &request)
            .expect("重复操作")
            .revision,
        1
    );
    let mut stale = request.clone();
    stale.operation_id = Uuid::new_v4();
    assert!(matches!(
        SettingsService::save(&database, &stale)
            .expect_err("过期设置")
            .code,
        ErrorCode::Conflict
    ));
    drop(database);
    let reopened = Database::open(&root.paths).expect("重启");
    let actual = reopened.settings().expect("持久化设置");
    assert_eq!(actual.listen_port, 18080);
    assert_eq!(actual.theme, Theme::Dark);
    assert_eq!(actual.revision, 1);
}

#[test]
fn boundary_rejects_secret_urls_duplicate_models_and_unknown_fields() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let mut request = create_request("invalid");
    request.patch.base_url = "https://account:sk-secret@example.invalid/v1?api_key=secret".into();
    let error = ProviderService::save(&database, &request).expect_err("禁止 URL 凭据");
    assert!(!error.message.contains("sk-secret"));
    assert!(!error.message.contains("account"));
    request.patch.base_url = "https://example.invalid/v1".into();
    request.patch.models = vec!["duplicate".into(), "duplicate".into()];
    assert!(ProviderService::save(&database, &request).is_err());
    request.patch.models = vec!["model-a".into()];
    request.confirm = false;
    assert!(ProviderService::save(&database, &request).is_err());
    let patch = serde_json::json!({"name":"test","category":"custom","protocol":"openai_chat","baseUrl":"https://example.invalid","authType":"none","models":["model-a"],"enabled":true,"apiKey":"sk-secret"});
    assert!(serde_json::from_value::<ProviderPatch>(patch).is_err());
    assert!(
        database
            .list_providers(None, None, 200)
            .expect("仍为空")
            .items
            .is_empty()
    );
}

#[test]
fn compiled_tool_contracts_only_enable_evidence_backed_windows_direct_profiles() {
    let contract_list = contract::catalog().expect("编译期契约有效");
    let id_set: std::collections::HashSet<_> = contract_list
        .iter()
        .map(|item| item.tool_id.as_str())
        .collect();
    assert_eq!(contract_list.len(), 10);
    assert_eq!(id_set.len(), 10);
    for item in &contract_list {
        if matches!(
            item.tool_id,
            ToolId::ClaudeCode | ToolId::Codex | ToolId::GeminiCli
        ) {
            let version = match item.tool_id {
                ToolId::ClaudeCode => "2.1.220",
                ToolId::Codex => "0.162.1",
                ToolId::GeminiCli => "0.64.0",
                _ => unreachable!(),
            };
            assert_eq!(item.verified_versions, [version]);
            assert_eq!(item.capabilities.direct, CapabilityState::Verified);
            assert_eq!(item.direct_provider_profiles.len(), 1);
            assert_eq!(item.paths.len(), 1);
            assert_eq!(item.paths[0].platform, "windows");
            assert_eq!(
                item.capabilities.routing,
                if item.tool_id == ToolId::Codex {
                    CapabilityState::Verified
                } else {
                    CapabilityState::Unverified
                }
            );
        } else {
            assert_eq!(item.capabilities.direct, CapabilityState::Unverified);
            assert!(item.direct_provider_profiles.is_empty());
            assert!(item.verified_versions.is_empty());
            assert!(item.managed_fields.is_empty());
        }
        if item.tool_id == ToolId::GeminiCli {
            assert_eq!(item.config_format, "dotenv");
            assert_eq!(item.managed_fields.len(), 3);
            assert_eq!(
                item.direct_companion.as_ref().unwrap().path_id,
                "gemini_cli.auth_settings"
            );
        } else {
            assert!(item.direct_companion.is_none());
        }
    }
    assert_eq!(
        serde_json::to_string(&AuthType::OAuth).expect("认证枚举"),
        "\"oauth\""
    );
    assert_eq!(
        serde_json::to_string(&ToolId::MiniMaxCode).expect("工具枚举"),
        "\"minimax_code\""
    );
}

#[test]
fn operation_status_is_persistent_and_missing_operation_is_not_success() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let request = create_request("operation-fixture");
    let created = ProviderService::save(&database, &request).expect("创建");
    let status = database
        .operation_status(request.operation_id)
        .expect("读取持久化操作");
    assert!(matches!(
        status.status,
        crate::domain::operation::OperationStatus::Committed
    ));
    assert_eq!(status.owner_id, Some(created.provider_id));
    assert_eq!(status.revision, Some(0));
    assert!(status.files.is_empty());
    assert!(!status.cancellable);
    assert!(matches!(
        database
            .operation_status(Uuid::new_v4())
            .expect_err("不存在的操作")
            .code,
        ErrorCode::NotFound
    ));
}

#[test]
fn pending_backup_operations_only_returns_recoverable_backup_states() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let pending_id = Uuid::new_v4();
    let completed_id = Uuid::new_v4();
    let other_id = Uuid::new_v4();
    database
        .transaction(|transaction| {
            transaction.execute(
                "INSERT INTO operations(operation_id,operation_kind,owner_kind,phase,status,recovery_state,created_at,updated_at) VALUES(?1,'backup','app','recovery_required','recovery_required','required',1,1)",
                [pending_id.to_string()],
            )?;
            transaction.execute(
                "INSERT INTO operations(operation_id,operation_kind,owner_kind,phase,status,created_at,updated_at) VALUES(?1,'backup','app','completed','completed',2,2)",
                [completed_id.to_string()],
            )?;
            transaction.execute(
                "INSERT INTO operations(operation_id,operation_kind,owner_kind,phase,status,created_at,updated_at) VALUES(?1,'sync','app','running','running',0,0)",
                [other_id.to_string()],
            )?;
            Ok(())
        })
        .expect("创建操作夹具");

    let operation_list = database
        .pending_backup_operations()
        .expect("读取待处理备份操作");
    assert_eq!(operation_list.len(), 1);
    assert_eq!(operation_list[0].operation_id, pending_id);
    assert!(matches!(
        operation_list[0].recovery_state,
        crate::domain::operation::RecoveryState::Required
    ));
}

#[test]
fn sync_status_returns_safe_checkpoint_metadata_without_raw_cursor() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let operation_id = Uuid::new_v4();
    database
        .transaction(|transaction| {
            transaction.execute(
                "INSERT INTO operations(operation_id,operation_kind,owner_kind,phase,status,progress_current,progress_total,error_code,remote_etag,remote_manifest_hash,cursor_json,created_at,updated_at) VALUES(?1,'sync','app','transferring','running',2,4,'upstream_timeout','etag-1','manifest-1',?2,0,0)",
                rusqlite::params![
                    operation_id.to_string(),
                    serde_json::json!({
                        "direction": "pull",
                        "targetId": "sync-target-1",
                        "phase": "transferring",
                        "conflictCount": 2,
                        "credential": "must-not-cross-ipc"
                    })
                    .to_string()
                ],
            )?;
            Ok(())
        })
        .expect("创建同步操作");

    let status = database.sync_status(operation_id).expect("读取同步状态");
    assert!(matches!(
        status.direction,
        Some(crate::domain::sync::SyncDirection::Pull)
    ));
    assert_eq!(status.target_id.as_deref(), Some("sync-target-1"));
    assert_eq!(status.remote_etag.as_deref(), Some("etag-1"));
    assert_eq!(status.manifest_hash.as_deref(), Some("manifest-1"));
    assert_eq!(status.conflict_count, 2);
    assert_eq!(status.last_error.as_deref(), Some("upstream_timeout"));
    assert!(status.cursor_summary.resumable);
    let serialized = serde_json::to_string(&status).expect("序列化同步状态");
    assert!(!serialized.contains("must-not-cross-ipc"));
}

#[test]
fn sync_status_rejects_non_sync_operation() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let request = create_request("sync-status-non-sync");
    ProviderService::save(&database, &request).expect("创建 Provider");
    assert!(matches!(
        database
            .sync_status(request.operation_id)
            .expect_err("非同步操作")
            .code,
        ErrorCode::NotFound
    ));
}

#[test]
fn sync_status_rejects_corrupt_conflict_count_instead_of_using_zero() {
    for conflict_count in [
        serde_json::json!(-1),
        serde_json::json!("2"),
        serde_json::json!(u64::from(u32::MAX) + 1),
    ] {
        let root = TestRoot::new();
        let database = Database::open(&root.paths).expect("打开数据库");
        let operation_id = Uuid::new_v4();
        database
            .transaction(|transaction| {
                transaction.execute(
                    "INSERT INTO operations(operation_id,operation_kind,owner_kind,phase,status,cursor_json,created_at,updated_at) VALUES(?1,'sync','app','transferring','running',?2,0,0)",
                    rusqlite::params![
                        operation_id.to_string(),
                        serde_json::json!({"conflictCount": conflict_count}).to_string()
                    ],
                )?;
                Ok(())
            })
            .expect("创建同步操作");
        assert!(matches!(
            database.sync_status(operation_id).unwrap_err().code,
            ErrorCode::Internal
        ));
    }
}

#[test]
fn sync_status_rejects_corrupt_checkpoint_metadata_instead_of_treating_it_as_missing() {
    for (field, value) in [
        ("direction", serde_json::json!("sideways")),
        ("targetId", serde_json::json!(123)),
        ("phase", serde_json::json!(["transferring"])),
    ] {
        let root = TestRoot::new();
        let database = Database::open(&root.paths).expect("打开数据库");
        let operation_id = Uuid::new_v4();
        database
            .transaction(|transaction| {
                transaction.execute(
                    "INSERT INTO operations(operation_id,operation_kind,owner_kind,phase,status,cursor_json,created_at,updated_at) VALUES(?1,'sync','app','transferring','running',?2,0,0)",
                    rusqlite::params![
                        operation_id.to_string(),
                        serde_json::json!({field: value}).to_string()
                    ],
                )?;
                Ok(())
            })
            .expect("创建同步操作");
        assert!(matches!(
            database.sync_status(operation_id).unwrap_err().code,
            ErrorCode::Internal
        ));
    }
}

#[test]
fn operation_status_rejects_corrupt_result_revision_instead_of_dropping_it() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let operation_id = Uuid::new_v4();
    database
        .transaction(|transaction| {
            transaction.execute(
                "INSERT INTO operations(operation_id,operation_kind,owner_kind,phase,status,cursor_json,created_at,updated_at) VALUES(?1,'config_publish','tool','completed','completed',?2,0,0)",
                rusqlite::params![
                    operation_id.to_string(),
                    serde_json::json!({"result": {"revision": "损坏"}}).to_string()
                ],
            )?;
            Ok(())
        })
        .expect("创建操作");
    assert!(matches!(
        database.operation_status(operation_id).unwrap_err().code,
        ErrorCode::Internal
    ));
}

#[test]
fn operation_status_keeps_null_result_revision_as_unknown() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let operation_id = Uuid::new_v4();
    database
        .transaction(|transaction| {
            transaction.execute(
                "INSERT INTO operations(operation_id,operation_kind,owner_kind,phase,status,cursor_json,created_at,updated_at) VALUES(?1,'config_publish','tool','completed','completed',?2,0,0)",
                rusqlite::params![
                    operation_id.to_string(),
                    serde_json::json!({"result": {"revision": null}}).to_string()
                ],
            )?;
            Ok(())
        })
        .expect("创建无版本操作");
    assert_eq!(
        database
            .operation_status(operation_id)
            .expect("读取无版本操作")
            .revision,
        None
    );
}

#[test]
fn operation_cancel_persists_request_and_is_idempotent() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let operation_id = Uuid::new_v4();
    database
        .transaction(|transaction| {
            transaction.execute(
                "INSERT INTO operations(operation_id,operation_kind,owner_kind,phase,status,cancellable,cursor_json,created_at,updated_at) VALUES(?1,'sync','app','running','running',1,'{}',0,0)",
                [operation_id.to_string()],
            )?;
            Ok(())
        })
        .expect("创建可取消操作");
    let status = database
        .request_operation_cancel(operation_id)
        .expect("请求取消");
    assert!(matches!(
        status.status,
        crate::domain::operation::OperationStatus::CancelRequested
    ));
    assert!(matches!(
        status.phase,
        Some(crate::domain::operation::OperationPhase::Cancelling)
    ));
    assert!(status.cancel_requested);
    let replay = database
        .request_operation_cancel(operation_id)
        .expect("重复请求取消");
    assert_eq!(replay.cancel_requested, status.cancel_requested);
    assert!(matches!(
        database
            .request_operation_cancel(Uuid::new_v4())
            .expect_err("不存在的操作")
            .code,
        ErrorCode::NotFound
    ));
}

#[test]
fn higher_database_version_is_rejected_without_changing_bytes() {
    let root = TestRoot::new();
    let connection = rusqlite::Connection::open(&root.paths.database_path).expect("创建未来数据库");
    connection.execute_batch("CREATE TABLE future_table(id INTEGER PRIMARY KEY);INSERT INTO future_table(id) VALUES(42);PRAGMA user_version=99;").expect("模拟未来结构");
    drop(connection);
    let before =
        crate::platform::filesystem::sha256_file(&root.paths.database_path).expect("修改前哈希");
    assert!(matches!(
        Database::open(&root.paths)
            .err()
            .expect("拒绝未来版本")
            .code,
        ErrorCode::UnsupportedVersion
    ));
    let after =
        crate::platform::filesystem::sha256_file(&root.paths.database_path).expect("修改后哈希");
    assert_eq!(before, after);
}
