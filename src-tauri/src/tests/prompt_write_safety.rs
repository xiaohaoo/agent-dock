use super::*;
use crate::{
    application::{
        deep_link_service::DeepLinkService, prompt_service::PromptService,
        snapshot_service::SnapshotService,
    },
    domain::{credential::CredentialRef, prompt::*, snapshot::*},
};
use base64::{Engine, engine::general_purpose};
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};

const SECRET: &str = "opaque-export-fixture-credential-2048";

fn write_request() -> PromptWriteRequest {
    PromptWriteRequest {
        operation_id: Uuid::new_v4(),
        prompt_id: None,
        expected_revision: 0,
        name: "安全写入检查".into(),
        prompt_type: "project".into(),
        content: "# 约定\n保留 Markdown 和中文。".into(),
        enabled: true,
        binding_patch_list: vec![PromptBindingPatch {
            tool_id: ToolId::ClaudeCode,
            target_path: "CLAUDE.md".into(),
            enabled: true,
            sort_order: 0,
            expected_revision: 0,
        }],
        confirm: true,
    }
}

fn import_request(content: &str) -> PromptImportRequest {
    PromptImportRequest {
        operation_id: Uuid::new_v4(),
        snapshot: PromptExport {
            format: "agent-dock-prompt-snapshot".into(),
            version: 1,
            prompt_list: vec![PromptExportItem {
                name: "导入检查".into(),
                prompt_type: "custom".into(),
                content: content.into(),
                enabled: true,
                binding_list: Vec::new(),
            }],
        },
        confirm: true,
    }
}

fn counts(database: &Database) -> (u64, u64, u64) {
    database.connection.lock().unwrap().query_row(
        "SELECT (SELECT count(*) FROM prompts),(SELECT count(*) FROM prompt_bindings),(SELECT count(*) FROM operations)",
        [], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    ).unwrap()
}

fn assert_blocked(error: CommandError, forbidden: &str) {
    assert!(matches!(error.code, ErrorCode::CredentialConflict));
    let encoded = serde_json::to_string(&error).unwrap();
    assert!(!encoded.contains(forbidden));
    assert!(!encoded.contains(SECRET));
}

#[test]
fn prompt_write_safety_rejects_authentication_in_all_free_fields_without_receipts() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    let before = counts(&database);
    for field in ["name", "content", "target"] {
        let mut request = write_request();
        let text = "api_key=synthetic-write-material";
        match field {
            "name" => request.name = text.into(),
            "content" => request.content = text.into(),
            _ => request.binding_patch_list[0].target_path = text.into(),
        }
        assert_blocked(
            PromptService::save(&database, &store, &request).unwrap_err(),
            text,
        );
        assert_eq!(counts(&database), before);
    }
    let mut safe = write_request();
    safe.content = "示例：{\"authorization\":\"<redacted>\"}\n使用密钥链。".into();
    let created = PromptService::save(&database, &store, &safe).unwrap();
    let replay = PromptService::save(&database, &store, &safe).unwrap();
    assert_eq!(created.prompt_id, replay.prompt_id);
    assert_eq!(created.content, safe.content);
    assert_eq!(counts(&database), (1, 1, before.2 + 1));
}

#[test]
fn prompt_write_safety_rejects_managed_secret_and_encodings_preserving_existing_revision() {
    let root = TestRoot::new();
    let (database, store) = super::portable_export::fixture(&root);
    let created = PromptService::save(&database, &store, &write_request()).unwrap();
    let before = counts(&database);
    for content in [
        SECRET.to_owned(),
        general_purpose::STANDARD.encode(SECRET),
        SECRET.bytes().map(|byte| format!("%{byte:02X}")).collect(),
    ] {
        let mut request = write_request();
        request.prompt_id = Some(created.prompt_id);
        request.expected_revision = created.revision;
        request.content = content.clone();
        assert_blocked(
            PromptService::save(&database, &store, &request).unwrap_err(),
            &content,
        );
        assert_eq!(counts(&database), before);
        let unchanged = database.get_prompt(created.prompt_id).unwrap();
        assert_eq!(unchanged.content, created.content);
        assert_eq!(unchanged.revision, created.revision);
        assert_eq!(unchanged.binding_list[0].revision, 0);
    }
}

#[test]
fn prompt_write_safety_rejects_whole_import_then_allows_clean_same_id_and_replay() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    let mut request = import_request("First safe instruction");
    let mut second = request.snapshot.prompt_list[0].clone();
    second.name = "第二项".into();
    second.content = "Authorization: Bearer synthetic-batch-material".into();
    request.snapshot.prompt_list.push(second);
    let before = counts(&database);
    assert_blocked(
        PromptService::import(&database, &store, &request).unwrap_err(),
        "synthetic-batch-material",
    );
    assert_eq!(counts(&database), before);
    request.snapshot.prompt_list[1].content = "Second safe instruction".into();
    let first = PromptService::import(&database, &store, &request).unwrap();
    let replay = PromptService::import(&database, &store, &request).unwrap();
    assert_eq!(
        serde_json::to_value(first).unwrap(),
        serde_json::to_value(replay).unwrap()
    );
    assert_eq!(counts(&database), (2, 0, before.2 + 2));
}

#[test]
fn prompt_write_safety_legacy_body_cannot_be_copied_into_binding_receipts() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    let prompt = PromptService::save(&database, &store, &write_request()).unwrap();
    // 模拟旧版已持久化的正文，不通过当前生产写入口构造污染数据。
    database
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE prompts SET content='x-api-key: synthetic-legacy-material' WHERE id=?1",
            [prompt.prompt_id.to_string()],
        )
        .unwrap();
    let before = counts(&database);
    let single = PromptSetEnabledRequest {
        operation_id: Uuid::new_v4(),
        prompt_id: prompt.prompt_id,
        tool_id: ToolId::ClaudeCode,
        target_path: "CLAUDE.md".into(),
        expected_revision: 0,
        enabled: false,
        confirm: true,
    };
    assert_blocked(
        PromptService::set_enabled(&database, &store, &single).unwrap_err(),
        "synthetic-legacy-material",
    );
    let batch = PromptSetBindingsEnabledRequest {
        operation_id: Uuid::new_v4(),
        prompt_id: prompt.prompt_id,
        binding_list: vec![PromptBindingRevision {
            tool_id: ToolId::ClaudeCode,
            target_path: "CLAUDE.md".into(),
            expected_revision: 0,
        }],
        enabled: false,
        confirm: true,
    };
    assert_blocked(
        PromptService::set_bindings_enabled(&database, &store, &batch).unwrap_err(),
        "synthetic-legacy-material",
    );
    assert_eq!(counts(&database), before);
    let unchanged = database.get_prompt(prompt.prompt_id).unwrap();
    assert!(unchanged.binding_list[0].enabled);
    assert_eq!(unchanged.binding_list[0].revision, 0);
    let mut cleanup = write_request();
    cleanup.prompt_id = Some(prompt.prompt_id);
    PromptService::save(&database, &store, &cleanup).unwrap();
    let mut single = single;
    single.expected_revision = 1;
    assert!(
        !PromptService::set_enabled(&database, &store, &single)
            .unwrap()
            .binding_list[0]
            .enabled
    );
}

#[test]
fn prompt_write_safety_missing_or_pending_credentials_do_not_skip_unrelated_slots() {
    let root = TestRoot::new();
    let (database, store) = super::portable_export::fixture(&root);
    let before = counts(&database);
    let empty = MemoryCredentialStore(Mutex::new(HashMap::new()));
    assert!(matches!(
        PromptService::save(&database, &empty, &write_request())
            .unwrap_err()
            .code,
        ErrorCode::KeychainUnavailable
    ));
    assert_eq!(counts(&database), before);
    let pending_id = Uuid::new_v4();
    database.transaction(|transaction| {
        transaction.execute("INSERT INTO operations(operation_id,operation_kind,owner_kind,phase,status,created_at,updated_at) VALUES(?1,'credential','app','preparing','running',0,0)", [pending_id.to_string()])?;
        transaction.execute("INSERT INTO credential_pending_operations(operation_id,owner_kind,owner_id,operation_type,previous_refs_json,target_refs_json,phase,created_at,updated_at) VALUES(?1,'provider',?2,'update','[]','[]','prepared',0,0)", rusqlite::params![pending_id.to_string(), Uuid::new_v4().to_string()])?;
        Ok(())
    }).unwrap();
    let before = counts(&database);
    assert!(matches!(
        PromptService::import(&database, &store, &import_request("safe"))
            .unwrap_err()
            .code,
        ErrorCode::RecoveryRequired
    ));
    assert_eq!(counts(&database), before);
}

#[test]
fn prompt_write_safety_rechecks_secret_values_before_commit_and_rolls_back_batch() {
    struct ChangingStore {
        memory: MemoryCredentialStore,
        read_count: AtomicUsize,
    }
    impl CredentialStore for ChangingStore {
        fn get(&self, reference: &CredentialRef) -> Result<Option<SecretValue>, CommandError> {
            let previous = self.memory.get(reference)?;
            if self.read_count.fetch_add(1, Ordering::SeqCst) >= 4 {
                return Ok(Some(SecretValue::new(
                    b"externally-changed-fixture-value".to_vec(),
                )));
            }
            Ok(previous)
        }
        fn set(&self, reference: &CredentialRef, value: &SecretValue) -> Result<(), CommandError> {
            self.memory.set(reference, value)
        }
        fn delete(&self, reference: &CredentialRef) -> Result<(), CommandError> {
            self.memory.delete(reference)
        }
    }
    let root = TestRoot::new();
    let (database, memory) = super::portable_export::fixture(&root);
    let store = ChangingStore {
        memory,
        read_count: AtomicUsize::new(0),
    };
    let before = counts(&database);
    let request = import_request("Safe request before external credential change");
    let error = PromptService::import(&database, &store, &request).unwrap_err();
    assert!(matches!(error.code, ErrorCode::ExternalModified));
    assert_eq!(counts(&database), before);
    assert!(database.credential_write_lock.try_lock().is_ok());
    // 故障解除后原操作 ID 可重试，不存在误提交的子收据。
    assert_eq!(
        PromptService::import(&database, &store.memory, &request)
            .unwrap()
            .imported_list
            .len(),
        1
    );
}

#[test]
fn prompt_write_safety_rechecks_credential_generation_inside_the_write_transaction() {
    let root = TestRoot::new();
    let (database, store) = super::portable_export::fixture(&root);
    let before = counts(&database);
    database.connection.lock().unwrap().execute_batch(
        "CREATE TRIGGER prompt_change_credential_generation AFTER INSERT ON prompts BEGIN UPDATE provider_credentials SET revision=revision+1; END;",
    ).unwrap();
    let request = write_request();
    assert!(matches!(
        PromptService::save(&database, &store, &request)
            .unwrap_err()
            .code,
        ErrorCode::ExternalModified
    ));
    assert_eq!(counts(&database), before);
    database
        .connection
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER prompt_change_credential_generation")
        .unwrap();
    PromptService::save(&database, &store, &request).unwrap();
}

#[test]
fn prompt_write_safety_deep_link_and_legacy_snapshot_cannot_bypass_the_guard() {
    let root = TestRoot::new();
    let (database, store) = super::portable_export::fixture(&root);
    for secret in [SECRET, "Authorization: Bearer synthetic-indirect-material"] {
        let incoming = import_request(secret);
        let before = counts(&database);
        let envelope = json!({
            "version": 1, "nonce": Uuid::new_v4().to_string(),
            "expires_at": unix_millis().unwrap() + 60_000, "payload": incoming.snapshot,
        });
        let url = format!(
            "agent-dock://import/prompt/{}",
            general_purpose::URL_SAFE_NO_PAD.encode(serde_json::to_vec(&envelope).unwrap())
        );
        assert_blocked(
            DeepLinkService::preview(&database, &store, &url).unwrap_err(),
            secret,
        );
        assert_eq!(counts(&database), before);
        // 模拟旧版已登记的只含摘要的确认记录，执行仍不能绕过检查。
        let parsed = crate::domain::deep_link::ParsedDeepLink::parse(&url).unwrap();
        let preview_id = Uuid::new_v4();
        database
            .transaction(|transaction| {
                Database::reserve_deep_link_nonce_in_transaction(
                    transaction,
                    preview_id,
                    &parsed.nonce,
                    "prompt",
                    &parsed.payload_hash,
                    parsed.expires_at,
                )
            })
            .unwrap();
        assert_blocked(
            DeepLinkService::import(&database, &store, preview_id, &url, true).unwrap_err(),
            secret,
        );
        assert_eq!(counts(&database), (before.0, before.1, before.2 + 1));
        assert_eq!(
            database.deep_link_operation(preview_id).unwrap().unwrap().3,
            "accepted"
        );

        let mut snapshot = database.collect_config_snapshot().unwrap();
        snapshot
            .prompt_snapshot
            .prompt_list
            .push(incoming.snapshot.prompt_list[0].clone());
        let artifact = SnapshotService::encode(&snapshot).unwrap();
        let request = SnapshotImportRequest {
            operation_id: Uuid::new_v4(),
            archive_base64: artifact.archive_base64,
            archive_sha256: artifact.archive_sha256,
            conflict_policy: SnapshotConflictPolicy::KeepLocal,
            resolution_list: Vec::new(),
            preview_only: false,
            confirm: true,
        };
        assert_blocked(
            SnapshotService::import(&database, &store, &request).unwrap_err(),
            secret,
        );
        assert_eq!(counts(&database), (before.0, before.1, before.2 + 2));
        let cursor_list = database
            .connection
            .lock()
            .unwrap()
            .prepare("SELECT cursor_json FROM operations")
            .unwrap()
            .query_map([], |row| row.get::<_, String>(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert!(cursor_list.iter().all(|cursor| !cursor.contains(secret)));
    }
}

#[test]
fn prompt_write_safety_deep_link_nonce_is_checked_and_safe_confirmation_replays() {
    let root = TestRoot::new();
    let (database, store) = super::portable_export::fixture(&root);
    let incoming = import_request("Safe deep link instruction");
    let before = counts(&database);
    let build_url = |nonce: &str| {
        let envelope = json!({
            "version": 1, "nonce": nonce,
            "expires_at": unix_millis().unwrap() + 60_000,
            "payload": incoming.snapshot,
        });
        format!(
            "agent-dock://import/prompt/{}",
            general_purpose::URL_SAFE_NO_PAD.encode(serde_json::to_vec(&envelope).unwrap())
        )
    };
    assert_blocked(
        DeepLinkService::preview(&database, &store, &build_url(SECRET)).unwrap_err(),
        SECRET,
    );
    assert_eq!(counts(&database), before);
    let url = build_url(&Uuid::new_v4().to_string());
    let preview = DeepLinkService::preview(&database, &store, &url).unwrap();
    assert_eq!(preview.affected_count, 1);
    assert_eq!(counts(&database), (before.0, before.1, before.2 + 1));
    assert!(DeepLinkService::import(&database, &store, preview.operation_id, &url, false).is_err());
    DeepLinkService::import(&database, &store, preview.operation_id, &url, true).unwrap();
    let after = counts(&database);
    assert_eq!(after, (before.0 + 1, before.1, before.2 + 2));
    DeepLinkService::import(&database, &store, preview.operation_id, &url, true).unwrap();
    assert_eq!(counts(&database), after);
}

#[test]
fn prompt_write_safety_replay_checks_legacy_body_in_receipts() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    let request = write_request();
    PromptService::save(&database, &store, &request).unwrap();
    database.connection.lock().unwrap().execute(
        "UPDATE operations SET cursor_json=json_set(cursor_json,'$.result.content','api_key=synthetic-receipt-material') WHERE operation_id=?1",
        [request.operation_id.to_string()],
    ).unwrap();
    let before = counts(&database);
    assert_blocked(
        PromptService::save(&database, &store, &request).unwrap_err(),
        "synthetic-receipt-material",
    );
    assert_eq!(counts(&database), before);
}
