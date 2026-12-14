use super::*;
use crate::{
    application::{provider_switch_service::ProviderSwitchService, tool_service::ToolService},
    domain::{cli_activation::*, cli_artifact::*, provider_switch::*},
    repository::CliActivationRecord,
};

#[test]
fn cli_config_revision_rejects_zero_overflow_and_preserves_old_request_encoding() {
    let mut selection = DirectProviderSelection {
        tool_id: ToolId::Codex,
        provider_id: Uuid::new_v4(),
        model_id: "model".into(),
        expected_provider_revision: 1,
        expected_binding_revision: None,
        expected_config_hash: "0".repeat(64),
        expected_cli_revision: None,
        companion_hash_list: Vec::new(),
    };
    let encoded = serde_json::to_vec(&selection).unwrap();
    assert!(
        !std::str::from_utf8(&encoded)
            .unwrap()
            .contains("expectedCliRevision")
    );
    let decoded: DirectProviderSelection = serde_json::from_slice(&encoded).unwrap();
    assert_eq!(serde_json::to_vec(&decoded).unwrap(), encoded);
    for revision in [0, i64::MAX as u64 + 1, u64::MAX] {
        selection.expected_cli_revision = Some(revision);
        assert!(matches!(
            selection.validate().unwrap_err().code,
            ErrorCode::InvalidInput
        ));
    }
    for revision in [1, i64::MAX as u64] {
        selection.expected_cli_revision = Some(revision);
        selection.validate().unwrap();
    }
    let request = ToolConfigPublishRequest {
        operation_id: Uuid::new_v4(),
        tool_id: ToolId::Codex,
        mode: ToolMode::Direct,
        expected_config_hash: "0".repeat(64),
        expected_cli_revision: None,
        patch_list: Vec::new(),
        confirm: true,
    };
    let encoded = serde_json::to_vec(&request).unwrap();
    assert!(
        !std::str::from_utf8(&encoded)
            .unwrap()
            .contains("expectedCliRevision")
    );
    assert_eq!(
        serde_json::to_vec(&serde_json::from_slice::<ToolConfigPublishRequest>(&encoded).unwrap())
            .unwrap(),
        encoded
    );
}

#[test]
fn cli_config_invalid_revision_stops_before_source_reads_and_creates_no_operations() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    let preview = ToolConfigPreviewRequest {
        tool_id: ToolId::Codex,
        expected_config_hash: "0".repeat(64),
        expected_cli_revision: Some(0),
        patch_list: Vec::new(),
    };
    assert!(matches!(
        ToolService::preview_config(&database, &root.paths, preview)
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    ));
    let request = ToolConfigPublishRequest {
        operation_id: Uuid::new_v4(),
        tool_id: ToolId::Codex,
        mode: ToolMode::Direct,
        expected_config_hash: "0".repeat(64),
        expected_cli_revision: Some(u64::MAX),
        patch_list: Vec::new(),
        confirm: true,
    };
    assert!(matches!(
        ToolService::publish_config(&database, &root.paths, &store, request)
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    ));
    let count: u64 = database
        .connection
        .lock()
        .unwrap()
        .query_row("SELECT COUNT(*) FROM operations", [], |row| row.get(0))
        .unwrap();
    assert_eq!(count, 0);
    assert!(store.0.lock().unwrap().is_empty());
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[test]
fn cli_config_missing_managed_release_rejects_direct_and_generic_publish_without_side_effects() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    let id = Uuid::new_v4();
    let release = CodexWindowsRelease {
        version: "0.162.1".into(),
        artifact_list: CliArtifactKind::ALL
            .into_iter()
            .map(|kind| CliArtifact {
                kind,
                size: 4,
                sha256: crate::platform::filesystem::sha256_bytes(b"MZok"),
            })
            .collect(),
    };
    // 仓储ready仅用于失败注入；磁盘上没有载荷，不代表原生激活成功。
    database.begin_cli_artifacts(id, &release).unwrap();
    database.finish_cli_artifacts(id, &Ok(())).unwrap();
    let activation = CliActivationRequest {
        operation_id: Uuid::new_v4(),
        expected_revision: 0,
        confirm: true,
        action: CliActivationAction::Activate {
            artifact_operation_id: id,
        },
    };
    let CliActivationRecord::Pending(plan) = database.begin_cli_activation(&activation).unwrap()
    else {
        panic!("需要新计划")
    };
    let before = database.commit_cli_activation(&plan).unwrap();
    let selection = DirectProviderSelection {
        tool_id: ToolId::Codex,
        provider_id: Uuid::new_v4(),
        model_id: "model".into(),
        expected_provider_revision: 1,
        expected_binding_revision: None,
        expected_config_hash: "0".repeat(64),
        expected_cli_revision: Some(1),
        companion_hash_list: Vec::new(),
    };
    assert!(
        ProviderSwitchService::preview(&database, &root.paths, &store, selection.clone()).is_err()
    );
    assert!(
        ProviderSwitchService::execute(
            &database,
            &root.paths,
            &store,
            DirectProviderSwitchRequest {
                operation_id: Uuid::new_v4(),
                selection,
                confirm: true
            }
        )
        .is_err()
    );
    let request = ToolConfigPublishRequest {
        operation_id: Uuid::new_v4(),
        tool_id: ToolId::Codex,
        mode: ToolMode::Direct,
        expected_config_hash: "0".repeat(64),
        expected_cli_revision: Some(1),
        patch_list: Vec::new(),
        confirm: true,
    };
    assert!(ToolService::publish_config(&database, &root.paths, &store, request).is_err());
    assert_eq!(database.cli_selection().unwrap(), before);
    assert!(database.config_pending_target_paths().unwrap().is_empty());
    let count: u64 = database
        .connection
        .lock()
        .unwrap()
        .query_row("SELECT COUNT(*) FROM backup_records WHERE backup_type IN ('tool_first_write','tool_takeover','operation_rollback')", [], |row| row.get(0))
        .unwrap();
    assert_eq!(count, 0);
    assert!(store.0.lock().unwrap().is_empty());
    assert!(!root.paths.config_dir.join("cli").exists());
}
