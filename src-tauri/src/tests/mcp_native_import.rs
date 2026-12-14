use super::*;
use crate::application::mcp_native_parser::parse;
use crate::application::{
    export_safety_service::ExportSafetyService, mcp_native_import_service::NativeMcpImporter,
};
use crate::domain::credential::CredentialRef;
use crate::domain::mcp::native::*;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

const PAYLOAD: &[u8] = br#"{"mcpServers":{
  "fixture-stdio":{"type":"stdio","command":"fixture-mcp","args":["--mode","read"],"env":{"FIXTURE_API_KEY":"synthetic-mcp-credential-for-format-observation"}},
  "fixture-http":{"type":"http","url":"http://127.0.0.1:9/mcp","headers":{"Authorization":"Bearer synthetic-http-credential-for-format-observation"}},
  "fixture-sse":{"type":"sse","url":"http://127.0.0.1:9/sse","headers":{"X-Fixture-Key":"synthetic-sse-credential-for-format-observation"}}
}}"#;

struct FaultStore {
    memory: MemoryCredentialStore,
    set_count: AtomicUsize,
    fail_set_on: usize,
    fail_delete: AtomicBool,
    fail_readback: bool,
}
impl FaultStore {
    fn new(fail_set_on: usize, fail_delete: bool) -> Self {
        Self {
            memory: MemoryCredentialStore(Mutex::new(HashMap::new())),
            set_count: AtomicUsize::new(0),
            fail_set_on,
            fail_delete: AtomicBool::new(fail_delete),
            fail_readback: false,
        }
    }
}
impl CredentialStore for FaultStore {
    fn get(&self, reference: &CredentialRef) -> Result<Option<SecretValue>, CommandError> {
        if self.fail_readback && self.set_count.load(Ordering::SeqCst) > 0 {
            return Err(CommandError::new(
                ErrorCode::KeychainUnavailable,
                "合成回读失败",
            ));
        }
        self.memory.get(reference)
    }
    fn set(&self, reference: &CredentialRef, value: &SecretValue) -> Result<(), CommandError> {
        let count = self.set_count.fetch_add(1, Ordering::SeqCst) + 1;
        if count == self.fail_set_on {
            return Err(CommandError::new(
                ErrorCode::KeychainUnavailable,
                "合成写入失败",
            ));
        }
        self.memory.set(reference, value)
    }
    fn delete(&self, reference: &CredentialRef) -> Result<(), CommandError> {
        if self.fail_delete.load(Ordering::SeqCst) {
            return Err(CommandError::new(
                ErrorCode::KeychainUnavailable,
                "合成清理失败",
            ));
        }
        self.memory.delete(reference)
    }
}
fn request(preview: &NativeMcpPreview) -> NativeMcpImportRequest {
    NativeMcpImportRequest {
        operation_id: Uuid::new_v4(),
        preview_id: preview.preview_id,
        candidate_id_list: preview
            .candidate_list
            .iter()
            .map(|item| item.candidate_id)
            .collect(),
        confirm: true,
    }
}
fn object_count(database: &Database) -> i64 {
    database
        .transaction(|transaction| {
            Ok(transaction.query_row("SELECT count(*) FROM mcp_servers", [], |row| row.get(0))?)
        })
        .unwrap()
}

#[test]
fn native_mcp_three_transports_commit_replay_and_snapshot_preserve_mapping_without_secrets() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = FaultStore::new(0, false);
    let importer = NativeMcpImporter::default();
    let preview = importer.preview(&database, &store, PAYLOAD).unwrap();
    let preview_text = serde_json::to_string(&preview).unwrap();
    assert!(!preview_text.contains("synthetic-"));
    let request = request(&preview);
    let receipt = importer.execute(&database, &store, &request).unwrap();
    assert_eq!(receipt.imported_id_list.len(), 3);
    assert_eq!(
        importer
            .execute(&database, &store, &request)
            .unwrap()
            .imported_id_list,
        receipt.imported_id_list
    );
    assert_eq!(store.set_count.load(Ordering::SeqCst), 3);
    for id in &receipt.imported_id_list {
        let view = database.get_mcp(*id).unwrap();
        view.config.validate().unwrap();
        assert!(view.binding_list.is_empty());
        assert_eq!(database.mcp_credential_refs(*id).unwrap().len(), 1);
        let binding = &database.mcp_credential_refs(*id).unwrap()[0];
        assert!(store.get(&binding.reference).unwrap().is_some());
    }
    let export = McpService::export(&database, &store).unwrap();
    let exported = serde_json::to_string(&export).unwrap();
    assert!(!exported.contains("synthetic-"));
    assert!(exported.contains("Authorization"));
    let other_root = TestRoot::new();
    let other_database = Database::open(&other_root.paths).unwrap();
    let imported = McpService::import(
        &other_database,
        &store,
        &McpImportRequest {
            operation_id: Uuid::new_v4(),
            snapshot: serde_json::from_str(&exported).unwrap(),
            confirm: true,
        },
    )
    .unwrap();
    assert_eq!(imported.imported_list.len(), 3);
    for item in &imported.imported_list {
        let original = export
            .mcp_list
            .iter()
            .find(|entry| entry.name == item.name)
            .unwrap();
        assert_eq!(
            serde_json::to_value(&item.config).unwrap(),
            serde_json::to_value(&original.config).unwrap()
        );
        assert!(
            other_database
                .mcp_credential_refs(item.mcp_id)
                .unwrap()
                .is_empty()
        );
    }
    assert!(database.pending_native_mcp_imports().unwrap().is_empty());
    assert!(
        NativeMcpImporter::recover(&database, &store, Some(request.operation_id)).unwrap() == 0
    );
    assert_eq!(store.memory.0.lock().unwrap().len(), 3);
}

#[test]
fn native_mcp_empty_values_and_auth_arguments_roundtrip_and_mapping_tampering_rejected() {
    let candidate_list = parse(br#"{"mcpServers":{"stdio":{"command":"fixture","args":["--token","secret-one-long","--api-key=secret-two-long",""],"env":{"EMPTY":""}},"http":{"type":"http","url":"https://example.com/mcp","headers":{"X-Empty":""}}}}"#).unwrap();
    let config = &candidate_list
        .iter()
        .find(|entry| entry.name == "stdio")
        .unwrap()
        .config;
    assert_eq!(config.argument_list, ["--token", "", "--api-key=", ""]);
    assert_eq!(config.credential_slot_list.len(), 2);
    let options = config.native_options.as_ref().unwrap();
    assert!(matches!(
        options.environment_list[0].value,
        McpNativeValue::Empty
    ));
    let mut changed = config.clone();
    changed.argument_list[0] = "--mode".into();
    assert!(changed.validate().is_err());
    let mut changed = config.clone();
    changed.credential_slot_list[0].kind = "custom_header".into();
    assert!(changed.validate().is_err());
    let mut changed = config.clone();
    changed
        .native_options
        .as_mut()
        .unwrap()
        .argument_credential_list[0]
        .index = 99;
    assert!(changed.validate().is_err());
}

#[test]
fn native_mcp_invalid_or_unsupported_input_rejects_entire_batch() {
    for payload in [
        r#"{"mcpServers":{"x":{"command":"a","command":"b"}}}"#,
        r#"{"mcpServers":{"x":{"command":"a","unknown":true}}}"#,
        r#"{"mcpServers":{"x":{"command":"${EXECUTABLE}"}}}"#,
        r#"{"mcpServers":{"x":{"command":"a","url":"https://example.com"}}}"#,
        r#"{"mcpServers":{"x":{"type":"http","url":"https://user:password@example.com"}}}"#,
        r#"{"mcpServers":{"x":{"type":"http","url":"https://example.com","headers":{"Authorization":"synthetic-long-one","authorization":"synthetic-long-two"}}}}"#,
        r#"{"mcpServers":{"x":{"type":"websocket","url":"https://example.com"}}}"#,
        r#"{"mcpServers":{"x":{"command":"a","env":{"NUMBER":1}}}}"#,
        r#"{"mcpServers":{"x":{"command":"a","args":["--token"]}}}"#,
        r#"{"mcpServers":{"x":{"command":"a","env":{"API_KEY":"copied-secret-value"}},"y":{"command":"copied-secret-value"}}}"#,
        r#"{"mcpServers":{"x":{"command":"a","env":{"API_KEY":"copied-secret-value"}},"y":{"command":"Y29waWVkLXNlY3JldC12YWx1ZQ=="}}}"#,
        r#"{"mcpServers":{}}"#,
    ] {
        assert!(
            parse(payload.as_bytes()).is_err(),
            "应拒绝合成输入 {payload}"
        );
    }
    assert!(parse(&vec![b' '; 2 * 1024 * 1024 + 1]).is_err());
}

#[test]
fn native_mcp_legacy_config_serialization_does_not_add_native_options() {
    let value = serde_json::json!({"command":"fixture","argumentList":[],"url":null,"credentialSlotList":[]});
    let config: McpConfig = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(serde_json::to_value(config).unwrap(), value);
}

#[test]
fn native_mcp_selection_subset_is_new_and_does_not_reuse_same_named_object() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = FaultStore::new(0, false);
    let importer = NativeMcpImporter::default();
    for _ in 0..2 {
        let preview = importer.preview(&database, &store, PAYLOAD).unwrap();
        let mut request = request(&preview);
        request.candidate_id_list.truncate(1);
        assert_eq!(
            importer
                .execute(&database, &store, &request)
                .unwrap()
                .imported_id_list
                .len(),
            1
        );
    }
    assert_eq!(object_count(&database), 2);
    assert_eq!(store.memory.0.lock().unwrap().len(), 2);
}

#[test]
fn native_mcp_invalid_selection_keeps_preview_and_discard_prevents_import() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = FaultStore::new(0, false);
    let importer = NativeMcpImporter::default();
    let preview = importer.preview(&database, &store, PAYLOAD).unwrap();
    let mut invalid = request(&preview);
    invalid.candidate_id_list.push(Uuid::new_v4());
    assert!(importer.execute(&database, &store, &invalid).is_err());
    invalid.candidate_id_list = vec![preview.candidate_list[0].candidate_id; 2];
    assert!(importer.execute(&database, &store, &invalid).is_err());
    importer.discard(preview.preview_id).unwrap();
    importer.discard(preview.preview_id).unwrap();
    assert!(
        importer
            .execute(&database, &store, &request(&preview))
            .is_err()
    );
    assert_eq!(object_count(&database), 0);
}

#[test]
fn native_mcp_preview_capacity_is_bounded_and_discard_releases_capacity() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = FaultStore::new(0, false);
    let importer = NativeMcpImporter::default();
    let first = importer.preview(&database, &store, PAYLOAD).unwrap();
    for _ in 0..3 {
        importer.preview(&database, &store, PAYLOAD).unwrap();
    }
    assert!(matches!(
        importer
            .preview(&database, &store, PAYLOAD)
            .unwrap_err()
            .code,
        ErrorCode::LockBusy
    ));
    importer.discard(first.preview_id).unwrap();
    importer.preview(&database, &store, PAYLOAD).unwrap();
}

#[test]
fn native_mcp_partial_keychain_failure_rolls_back_all_objects_and_new_references() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = FaultStore::new(2, false);
    let importer = NativeMcpImporter::default();
    let request = request(&importer.preview(&database, &store, PAYLOAD).unwrap());
    assert_eq!(
        importer
            .execute(&database, &store, &request)
            .unwrap_err()
            .operation_id,
        Some(request.operation_id)
    );
    assert_eq!(object_count(&database), 0);
    assert!(store.memory.0.lock().unwrap().is_empty());
    assert!(database.pending_native_mcp_imports().unwrap().is_empty());
    assert!(matches!(
        database
            .operation_status(request.operation_id)
            .unwrap()
            .status,
        crate::domain::operation::OperationStatus::RolledBack
    ));
}

#[test]
fn native_mcp_database_receipt_failure_rolls_back_all_objects_and_keychain() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = FaultStore::new(0, false);
    let importer = NativeMcpImporter::default();
    database.connection.lock().unwrap().execute_batch("CREATE TRIGGER fail_native_receipt BEFORE UPDATE ON operations WHEN NEW.status='completed' AND json_extract(NEW.cursor_json,'$.action')='native_mcp_import' BEGIN SELECT RAISE(ABORT,'synthetic receipt failure'); END;").unwrap();
    let request = request(&importer.preview(&database, &store, PAYLOAD).unwrap());
    assert!(importer.execute(&database, &store, &request).is_err());
    assert_eq!(store.set_count.load(Ordering::SeqCst), 3);
    assert_eq!(object_count(&database), 0);
    assert!(store.memory.0.lock().unwrap().is_empty());
    assert!(database.pending_native_mcp_imports().unwrap().is_empty());
}

#[test]
fn native_mcp_cleanup_failure_keeps_original_id_across_reopen_and_recovery_is_idempotent() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = FaultStore::new(2, true);
    let importer = NativeMcpImporter::default();
    let request = request(&importer.preview(&database, &store, PAYLOAD).unwrap());
    assert!(matches!(
        importer
            .execute(&database, &store, &request)
            .unwrap_err()
            .code,
        ErrorCode::RecoveryRequired
    ));
    assert!(database.mcp_credential_pending_ids().unwrap().is_empty());
    assert!(ExportSafetyService::json(&database, &store, || Ok("non-sensitive")).is_err());
    assert_eq!(object_count(&database), 0);
    drop(database);
    let database = Database::open(&root.paths).unwrap();
    assert_eq!(
        database.pending_native_mcp_imports().unwrap()[0].operation_id,
        request.operation_id
    );
    assert_eq!(
        NativeMcpImporter::recover(&database, &store, None).unwrap(),
        0
    );
    assert!(matches!(
        database
            .operation_status(request.operation_id)
            .unwrap()
            .status,
        crate::domain::operation::OperationStatus::RecoveryRequired
    ));
    store.fail_delete.store(false, Ordering::SeqCst);
    assert_eq!(
        NativeMcpImporter::recover(&database, &store, Some(request.operation_id)).unwrap(),
        1
    );
    assert_eq!(
        NativeMcpImporter::recover(&database, &store, Some(request.operation_id)).unwrap(),
        0
    );
    assert!(store.memory.0.lock().unwrap().is_empty());
}

#[test]
fn native_mcp_failed_readback_retains_pending_until_absence_can_be_verified() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let mut store = FaultStore::new(0, false);
    store.fail_readback = true;
    let importer = NativeMcpImporter::default();
    let request = request(&importer.preview(&database, &store, PAYLOAD).unwrap());
    assert!(matches!(
        importer
            .execute(&database, &store, &request)
            .unwrap_err()
            .code,
        ErrorCode::RecoveryRequired
    ));
    assert_eq!(object_count(&database), 0);
    store.fail_readback = false;
    assert_eq!(
        NativeMcpImporter::recover(&database, &store, Some(request.operation_id)).unwrap(),
        1
    );
}

#[test]
fn native_mcp_operation_id_conflict_with_missing_cursor_fields_is_stable() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let id = Uuid::new_v4();
    database.connection.lock().unwrap().execute("INSERT INTO operations(operation_id,operation_kind,owner_kind,phase,status,created_at,updated_at) VALUES(?1,'credential','app','running','running',0,0)", [id.to_string()]).unwrap();
    assert!(matches!(
        database
            .native_mcp_import_replay(id, "different")
            .unwrap_err()
            .code,
        ErrorCode::OperationIdConflict
    ));
    let store = FaultStore::new(0, false);
    assert!(matches!(
        NativeMcpImporter::recover(&database, &store, Some(id))
            .unwrap_err()
            .code,
        ErrorCode::OperationIdConflict
    ));
    assert!(matches!(
        NativeMcpImporter::recover(&database, &store, Some(Uuid::new_v4()))
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    ));
}

#[test]
fn native_mcp_cancel_after_first_keychain_write_never_commits_objects() {
    struct CancellingStore<'a> {
        database: &'a Database,
        operation_id: Uuid,
        memory: MemoryCredentialStore,
    }
    impl CredentialStore for CancellingStore<'_> {
        fn get(&self, reference: &CredentialRef) -> Result<Option<SecretValue>, CommandError> {
            self.memory.get(reference)
        }
        fn set(&self, reference: &CredentialRef, value: &SecretValue) -> Result<(), CommandError> {
            self.memory.set(reference, value)?;
            self.database.request_operation_cancel(self.operation_id)?;
            Ok(())
        }
        fn delete(&self, reference: &CredentialRef) -> Result<(), CommandError> {
            self.memory.delete(reference)
        }
    }
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let id = Uuid::new_v4();
    let store = CancellingStore {
        database: &database,
        operation_id: id,
        memory: MemoryCredentialStore(Mutex::new(HashMap::new())),
    };
    let importer = NativeMcpImporter::default();
    let mut request = request(&importer.preview(&database, &store, PAYLOAD).unwrap());
    request.operation_id = id;
    assert!(matches!(
        importer
            .execute(&database, &store, &request)
            .unwrap_err()
            .code,
        ErrorCode::Cancelled
    ));
    assert!(matches!(
        database.operation_status(id).unwrap().status,
        crate::domain::operation::OperationStatus::Cancelled
    ));
    assert_eq!(object_count(&database), 0);
    assert!(store.memory.0.lock().unwrap().is_empty());
}

#[cfg(windows)]
#[test]
#[ignore = "显式使用随机隔离原生格式产物和系统密钥链，需设置 AGENT_DOCK_NATIVE_MCP_FIXTURE"]
fn native_mcp_real_format_system_keychain_import_and_cleanup() {
    use crate::platform::credential::SystemCredentialStore;
    struct ScopedSystemStore(Mutex<Vec<CredentialRef>>);
    impl CredentialStore for ScopedSystemStore {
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
    impl Drop for ScopedSystemStore {
        fn drop(&mut self) {
            for reference in self.0.get_mut().unwrap().iter() {
                let _ = SystemCredentialStore.delete(reference);
            }
        }
    }
    let fixture_path =
        std::env::var_os("AGENT_DOCK_NATIVE_MCP_FIXTURE").expect("需要显式原生夹具路径");
    let fixture = fs::read(fixture_path).unwrap();
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = ScopedSystemStore(Mutex::new(Vec::new()));
    let importer = NativeMcpImporter::default();
    let preview = importer.preview(&database, &store, &fixture).unwrap();
    let receipt = importer
        .execute(&database, &store, &request(&preview))
        .unwrap();
    let mut reference_list = Vec::new();
    for id in receipt.imported_id_list {
        reference_list.extend(database.mcp_credential_refs(id).unwrap());
    }
    // 先清理再断言，避免后续检查失败时遗留测试引用。
    let readable = reference_list
        .iter()
        .all(|binding| matches!(store.get(&binding.reference), Ok(Some(_))));
    for binding in &reference_list {
        store.delete(&binding.reference).unwrap();
    }
    for binding in &reference_list {
        assert!(store.get(&binding.reference).unwrap().is_none());
    }
    assert_eq!(preview.candidate_list.len(), 3);
    assert_eq!(reference_list.len(), 3);
    assert!(readable);
}
