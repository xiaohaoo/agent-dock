use super::*;
use crate::domain::{
    credential::CredentialRef,
    export_safety::ExportContentGuard,
    mcp::{McpExport, McpExportBinding, McpExportItem},
};
use base64::Engine;
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};

fn create_request() -> McpWriteRequest {
    McpWriteRequest {
        operation_id: Uuid::new_v4(),
        mcp_id: None,
        expected_revision: 0,
        name: "凭据检查样例".into(),
        description: None,
        config: McpConfig {
            command: Some("node".into()),
            argument_list: vec!["server.js".into()],
            url: None,
            credential_slot_list: Vec::new(),
            native_options: None,
        },
        binding_patch_list: vec![McpBindingPatch {
            tool_id: ToolId::Codex,
            enabled: true,
            expected_revision: 0,
        }],
        confirm: true,
    }
}

fn database_counts(database: &Database) -> (i64, i64, i64) {
    database.connection.lock().unwrap().query_row(
        "SELECT (SELECT COUNT(1) FROM mcp_servers), (SELECT COUNT(1) FROM mcp_bindings), (SELECT COUNT(1) FROM operations)",
        [], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    ).unwrap()
}

#[test]
fn mcp_plain_save_rejects_inline_token_before_database_or_receipt_write() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开隔离数据库");
    let request = McpWriteRequest {
        operation_id: Uuid::new_v4(),
        mcp_id: None,
        expected_revision: 0,
        name: "认证参数拒绝样例".into(),
        description: None,
        config: McpConfig {
            command: Some("node".into()),
            argument_list: vec!["--token=synthetic-inline-credential-material".into()],
            url: None,
            credential_slot_list: Vec::new(),
            native_options: None,
        },
        binding_patch_list: Vec::new(),
        confirm: true,
    };
    assert!(matches!(
        McpService::save(
            &database,
            &MemoryCredentialStore(Mutex::new(HashMap::new())),
            &request
        )
        .expect_err("普通配置禁止认证参数明文落库")
        .code,
        ErrorCode::CredentialConflict
    ));
    drop(database);
    let database = Database::open(&root.paths).expect("重开数据库核对没有持久化");
    let connection = database.connection.lock().expect("数据库锁");
    let count: i64 = connection
        .query_row("SELECT COUNT(1) FROM mcp_servers", [], |row| row.get(0))
        .expect("服务数量");
    assert_eq!(count, 0);
    let count: i64 = connection
        .query_row(
            "SELECT COUNT(1) FROM operations WHERE operation_id=?1",
            [request.operation_id.to_string()],
            |row| row.get(0),
        )
        .expect("收据数量");
    assert_eq!(count, 0);
}

#[test]
fn export_safety_rejects_paired_and_inline_auth_arguments_including_last_item() {
    let guard = ExportContentGuard::new(&[] as &[&[u8]]).unwrap();
    for flag in [
        "--api-key",
        "--ACCESS_TOKEN",
        "--refresh-token",
        "--auth_token",
        "--token",
        "-password",
        "--client-secret",
        "--secret_access_key",
        "--session-token",
    ] {
        for argument_list in [
            json!([flag, "synthetic-credential"]),
            json!([format!("{flag}=synthetic-credential")]),
            json!(["server.js", format!("{flag}=synthetic-credential")]),
        ] {
            assert!(matches!(
                guard.inspect_json(&argument_list).unwrap_err().code,
                ErrorCode::CredentialConflict
            ));
        }
        for argument_list in [
            json!([flag]),
            json!([flag, ""]),
            json!([format!("{flag}="), "server.js"]),
        ] {
            guard
                .inspect_json(&argument_list)
                .expect("允许未填写或原生映射的空认证占位");
        }
    }
    guard
        .inspect_json(&json!(["--port", "3141", "--name=example"]))
        .unwrap();
}

#[test]
fn mcp_save_known_credentials_and_encoded_copies_are_rejected_without_database_changes_or_echo() {
    let root = TestRoot::new();
    let (database, store) = super::portable_export::fixture(&root);
    let secret = "opaque-export-fixture-credential-2048";
    let count = database_counts(&database);
    for value in [
        secret.to_string(),
        base64::engine::general_purpose::STANDARD.encode(secret),
        secret
            .as_bytes()
            .iter()
            .map(|byte| format!("%{byte:02X}"))
            .collect::<String>(),
    ] {
        for field in ["name", "description", "args"] {
            let mut request = create_request();
            match field {
                "name" => request.name = value.clone(),
                "description" => request.description = Some(value.clone()),
                _ => request.config.argument_list.push(value.clone()),
            }
            let error = McpService::save(&database, &store, &request).unwrap_err();
            assert!(matches!(error.code, ErrorCode::CredentialConflict));
            let error_json = serde_json::to_string(&error).unwrap();
            assert!(!error_json.contains(&value));
            assert!(!error_json.contains(secret));
            assert_eq!(database_counts(&database), count);
        }
    }
}

#[test]
fn mcp_json_import_rejects_whole_batch_when_any_item_contains_authentication() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    let safe = create_request();
    let item = McpExportItem {
        name: safe.name,
        description: None,
        config: safe.config,
        binding_list: vec![McpExportBinding {
            tool_id: ToolId::Codex,
            enabled: true,
        }],
    };
    let mut unsafe_item = item.clone();
    unsafe_item.name = "认证参数".into();
    unsafe_item
        .config
        .argument_list
        .push("--token=synthetic-batch-credential".into());
    let mut request = McpImportRequest {
        operation_id: Uuid::new_v4(),
        snapshot: McpExport {
            format: "agent-dock-mcp-snapshot".into(),
            version: 1,
            mcp_list: vec![item, unsafe_item],
        },
        confirm: true,
    };
    let count = database_counts(&database);
    assert!(matches!(
        McpService::import(&database, &store, &request)
            .unwrap_err()
            .code,
        ErrorCode::CredentialConflict
    ));
    drop(database);
    let database = Database::open(&root.paths).unwrap();
    assert_eq!(database_counts(&database), count);
    // 拒绝的请求未留下收据；清理后同一 ID 可正常执行，重放也不会重复创建。
    request.snapshot.mcp_list[1].config.argument_list.pop();
    let imported = McpService::import(&database, &store, &request).unwrap();
    assert_eq!(imported.imported_list.len(), 2);
    assert_eq!(
        McpService::import(&database, &store, &request)
            .unwrap()
            .imported_list
            .len(),
        2
    );
    request.operation_id = Uuid::new_v4();
    let duplicate = McpService::import(&database, &store, &request).unwrap();
    assert!(duplicate.imported_list.is_empty());
    assert_eq!(duplicate.skipped_count, 2);
}

#[test]
fn mcp_unsafe_edit_keeps_original_config_binding_revision_and_receipt_count() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    let mut request = create_request();
    let original = McpService::save(&database, &store, &request).unwrap();
    let count = database_counts(&database);
    request.operation_id = Uuid::new_v4();
    request.mcp_id = Some(original.mcp_id);
    request.name = "不允许的编辑".into();
    request.config.argument_list = vec!["--token".into(), "synthetic-edit-credential".into()];
    request.binding_patch_list[0].enabled = false;
    assert!(matches!(
        McpService::save(&database, &store, &request)
            .unwrap_err()
            .code,
        ErrorCode::CredentialConflict
    ));
    let current = McpService::get(&database, original.mcp_id).unwrap();
    assert_eq!(
        serde_json::to_value(current).unwrap(),
        serde_json::to_value(original).unwrap()
    );
    assert_eq!(database_counts(&database), count);
}

struct ChangingStore {
    memory: MemoryCredentialStore,
    read_count: AtomicUsize,
    change_at: usize,
    is_unavailable: bool,
}

impl CredentialStore for ChangingStore {
    fn get(&self, reference: &CredentialRef) -> Result<Option<SecretValue>, CommandError> {
        if self.read_count.fetch_add(1, Ordering::SeqCst) + 1 >= self.change_at {
            if self.is_unavailable {
                return Err(CommandError::internal(
                    "synthetic-store-error-must-not-echo",
                ));
            }
            self.memory.set(
                reference,
                &SecretValue::new(b"synthetic-changed-store-value".to_vec()),
            )?;
        }
        self.memory.get(reference)
    }
    fn set(&self, _: &CredentialRef, _: &SecretValue) -> Result<(), CommandError> {
        panic!("普通 MCP 保存不应写入凭据库")
    }
    fn delete(&self, _: &CredentialRef) -> Result<(), CommandError> {
        panic!("普通 MCP 保存不应删除凭据")
    }
}

#[test]
fn mcp_save_keychain_read_failure_or_final_change_rolls_back_config_bindings_and_receipt() {
    for (change_at, is_unavailable) in [(1, true), (5, true), (5, false)] {
        let root = TestRoot::new();
        let (database, memory) = super::portable_export::fixture(&root);
        assert_eq!(
            database
                .export_credential_inventory()
                .unwrap()
                .reference_list
                .len(),
            2
        );
        let count = database_counts(&database);
        let store = ChangingStore {
            memory,
            read_count: AtomicUsize::new(0),
            change_at,
            is_unavailable,
        };
        let request = create_request();
        let error = McpService::save(&database, &store, &request).unwrap_err();
        if is_unavailable {
            assert!(matches!(error.code, ErrorCode::KeychainUnavailable));
        } else {
            assert!(matches!(error.code, ErrorCode::ExternalModified));
        }
        assert_eq!(store.read_count.load(Ordering::SeqCst), change_at);
        let message = serde_json::to_string(&error).unwrap();
        assert!(!message.contains("synthetic-store-error"));
        assert!(!message.contains("synthetic-changed-store-value"));
        drop(database);
        let database = Database::open(&root.paths).unwrap();
        assert_eq!(database_counts(&database), count);
    }
}

#[test]
fn mcp_receipt_insert_failure_rolls_back_then_original_id_can_retry() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    let request = create_request();
    database.connection.lock().unwrap().execute_batch(
        "CREATE TRIGGER reject_mcp_receipt BEFORE INSERT ON operations BEGIN SELECT RAISE(ABORT, 'synthetic receipt failure'); END;"
    ).unwrap();
    let count = database_counts(&database);
    assert!(McpService::save(&database, &store, &request).is_err());
    assert_eq!(database_counts(&database), count);
    database
        .connection
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER reject_mcp_receipt")
        .unwrap();
    let saved = McpService::save(&database, &store, &request).unwrap();
    let replay = McpService::save(&database, &store, &request).unwrap();
    assert_eq!(saved.mcp_id, replay.mcp_id);
    assert_eq!(replay.revision, 0);
    assert_eq!(database_counts(&database), (1, 1, 1));
}

#[test]
fn mcp_save_rejects_polluted_historical_receipt_without_rewriting_history() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    let request = create_request();
    let saved = McpService::save(&database, &store, &request).unwrap();
    database.connection.lock().unwrap().execute(
        "UPDATE operations SET cursor_json=json_set(cursor_json,'$.result.config.argumentList',json_array('--token=synthetic-old-receipt')) WHERE operation_id=?1",
        [request.operation_id.to_string()],
    ).unwrap();
    let count = database_counts(&database);
    let error = McpService::save(&database, &store, &request).unwrap_err();
    assert!(matches!(error.code, ErrorCode::CredentialConflict));
    assert!(
        !serde_json::to_string(&error)
            .unwrap()
            .contains("synthetic-old-receipt")
    );
    assert_eq!(database_counts(&database), count);
    assert_eq!(
        serde_json::to_value(McpService::get(&database, saved.mcp_id).unwrap()).unwrap(),
        serde_json::to_value(saved).unwrap()
    );
    let historical: String = database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT cursor_json FROM operations WHERE operation_id=?1",
            [request.operation_id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    assert!(historical.contains("synthetic-old-receipt"));
}
