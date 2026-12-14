use crate::{
    config::{contract::ToolContract, routing_projection::CodexRoutingProjection},
    domain::{CapabilityState, ErrorCode},
    platform::credential::{SecretValue, generate_route_token},
};
use serde_json::Value;

const BEFORE: &str = include_str!("../../tests/fixtures/codex/0.162.1/config-before.toml");

pub(super) fn contract() -> ToolContract {
    ToolContract::parse(include_str!("../../contracts/tools/codex.toml")).unwrap()
}

fn decode(bytes: &[u8]) -> Value {
    toml_edit::de::from_str(std::str::from_utf8(bytes).unwrap()).unwrap()
}

#[test]
fn routing_projection_preserves_native_fields_and_redacts_changed_credentials() {
    let contract = contract();
    let token = generate_route_token().unwrap();
    let projection =
        CodexRoutingProjection::new(&contract, "0.162.1", 15721, "route-model", &token).unwrap();
    let output = projection.merge(BEFORE.as_bytes()).unwrap();
    let value = decode(output.bytes());
    let original = decode(BEFORE.as_bytes());
    assert_eq!(value["model"], "route-model");
    assert_eq!(value["model_provider"], "agent_dock");
    assert_eq!(
        value["model_providers"]["agent_dock"]["base_url"],
        "http://127.0.0.1:15721/agent-dock/codex/v1"
    );
    assert_eq!(
        value["model_providers"]["agent_dock"]["wire_api"],
        "responses"
    );
    assert!(
        value["model_providers"]["agent_dock"]["experimental_bearer_token"]
            .as_str()
            .unwrap()
            .as_bytes()
            == token.bytes()
    );
    assert_eq!(
        value["model_providers"]["previous"],
        original["model_providers"]["previous"]
    );
    assert_eq!(value["features"], original["features"]);
    assert_eq!(
        value["model_providers"]["agent_dock"]["stream_idle_timeout_ms"],
        300000
    );
    assert!(
        std::str::from_utf8(output.bytes())
            .unwrap()
            .contains("# 用户默认模型")
    );
    assert!(projection.merge(output.bytes()).unwrap().bytes() == output.bytes());
    let diff_list = projection.preview(BEFORE.as_bytes()).unwrap();
    let secret = diff_list.iter().find(|diff| diff.redacted).unwrap();
    assert!(secret.changed);
    assert_eq!(secret.before.as_deref(), Some("<secret>"));
    assert_eq!(secret.after.as_deref(), Some("<secret>"));
    let encoded = serde_json::to_vec(&diff_list).unwrap();
    assert!(
        !encoded
            .windows(token.bytes().len())
            .any(|window| window == token.bytes())
    );
}

#[test]
fn routing_restore_keeps_external_edits_and_is_idempotent_after_restoration() {
    let contract = contract();
    let token = generate_route_token().unwrap();
    let projection =
        CodexRoutingProjection::new(&contract, "0.162.1", 15721, "route-model", &token).unwrap();
    let routed = projection.merge(BEFORE.as_bytes()).unwrap();
    let external = format!(
        "{}\n# 外部新增\n[projects.demo]\ntrust_level = 'trusted'\n",
        std::str::from_utf8(routed.bytes()).unwrap()
    );
    let restored = projection
        .restore(BEFORE.as_bytes(), external.as_bytes())
        .unwrap();
    let value = decode(restored.bytes());
    let baseline = decode(BEFORE.as_bytes());
    assert_eq!(value["model"], baseline["model"]);
    assert_eq!(value["model_provider"], baseline["model_provider"]);
    assert!(value["model_providers"]["agent_dock"] == baseline["model_providers"]["agent_dock"]);
    assert_eq!(value["projects"]["demo"]["trust_level"], "trusted");
    assert!(
        std::str::from_utf8(restored.bytes())
            .unwrap()
            .contains("# 外部新增")
    );
    assert!(
        projection
            .restore(BEFORE.as_bytes(), restored.bytes())
            .unwrap()
            .bytes()
            == restored.bytes()
    );
}

#[test]
fn routing_restore_removes_absent_fields_without_removing_new_user_settings() {
    let contract = contract();
    let token = generate_route_token().unwrap();
    let projection =
        CodexRoutingProjection::new(&contract, "0.162.1", 15721, "route-model", &token).unwrap();
    for baseline in [
        "",
        "model = 'old'\n",
        "[model_providers.agent_dock]\nstream_idle_timeout_ms = 300000\n",
    ] {
        let routed = projection.merge(baseline.as_bytes()).unwrap();
        let external = format!(
            "{}\n[features]\nexample = true\n",
            std::str::from_utf8(routed.bytes()).unwrap()
        );
        let restored = projection
            .restore(baseline.as_bytes(), external.as_bytes())
            .unwrap();
        let value = decode(restored.bytes());
        assert_eq!(value["features"]["example"], true);
        assert!(
            value["model_providers"]["agent_dock"]
                .get("experimental_bearer_token")
                .is_none()
        );
        assert!(value.get("model_provider").is_none());
        assert!(
            !restored
                .bytes()
                .windows(token.bytes().len())
                .any(|window| window == token.bytes())
        );
    }
}

#[test]
fn routing_restore_rejects_modified_model_address_token_or_partial_restoration() {
    let contract = contract();
    let token = generate_route_token().unwrap();
    let projection =
        CodexRoutingProjection::new(&contract, "0.162.1", 15721, "route-model", &token).unwrap();
    let routed = projection.merge(BEFORE.as_bytes()).unwrap();
    for (path, value) in [
        (vec!["model"], "external-model"),
        (vec!["model_provider"], "previous"),
        (
            vec!["model_providers", "agent_dock", "base_url"],
            "http://127.0.0.1:18000/v1",
        ),
        (
            vec!["model_providers", "agent_dock", "experimental_bearer_token"],
            "external-private-value",
        ),
    ] {
        let mut document: toml_edit::DocumentMut = std::str::from_utf8(routed.bytes())
            .unwrap()
            .parse()
            .unwrap();
        let mut current = document.as_table_mut();
        for key in &path[..path.len() - 1] {
            current = current.get_mut(key).unwrap().as_table_mut().unwrap();
        }
        current.insert(path.last().unwrap(), toml_edit::value(value));
        let current = document.to_string();
        let error = projection
            .restore(BEFORE.as_bytes(), current.as_bytes())
            .err()
            .unwrap();
        assert!(matches!(error.code, ErrorCode::ExternalModified));
        assert!(!error.message.contains(value));
    }
}

#[test]
fn routing_projection_requires_exact_contract_port_model_and_generated_token() {
    let contract = contract();
    let token = generate_route_token().unwrap();
    let production = ToolContract::parse(include_str!("../../contracts/tools/codex.toml")).unwrap();
    assert!(CodexRoutingProjection::new(&production, "0.162.1", 15721, "m", &token).is_ok());
    let mut unverified = super::routing_projection::contract();
    unverified.capabilities.routing = CapabilityState::Unverified;
    assert!(CodexRoutingProjection::new(&unverified, "0.162.1", 15721, "m", &token).is_err());
    for version in ["0.162.0", "", "0.163.0"] {
        assert!(CodexRoutingProjection::new(&contract, version, 15721, "m", &token).is_err());
    }
    for port in [0, 1, 1023] {
        assert!(CodexRoutingProjection::new(&contract, "0.162.1", port, "m", &token).is_err());
    }
    for model in ["", " x", "m\n"] {
        assert!(CodexRoutingProjection::new(&contract, "0.162.1", 15721, model, &token).is_err());
    }
    for bytes in [
        vec![],
        vec![b'a'; 63],
        vec![b'A'; 64],
        vec![b'g'; 64],
        b"provider-api-key".to_vec(),
    ] {
        let invalid = SecretValue::new(bytes);
        assert!(CodexRoutingProjection::new(&contract, "0.162.1", 15721, "m", &invalid).is_err());
    }
    for mutation in ["suffix", "auth", "header", "slot", "base"] {
        let mut changed = super::routing_projection::contract();
        match mutation {
            "suffix" => changed.route_suffix_template = "/responses".into(),
            "auth" => changed.route_auth = "header_token".into(),
            "header" => changed.route_auth_header = "x-other".into(),
            "slot" => changed.route_api_key_path = vec!["key".into()],
            _ => changed.route_base_url_template = "http://localhost:{port}".into(),
        }
        assert!(CodexRoutingProjection::new(&changed, "0.162.1", 15721, "m", &token).is_err());
    }
}

#[test]
fn routing_projection_rejects_auth_overrides_types_and_invalid_sources_before_restoration() {
    let contract = contract();
    let token = generate_route_token().unwrap();
    let projection = CodexRoutingProjection::new(&contract, "0.162.1", 15721, "m", &token).unwrap();
    for source in [
        "model = 1",
        "[model_providers]\nagent_dock = false",
        "model = [",
        "profile = 'other'",
        "[model_providers.agent_dock]\nhttp_headers = {}",
        "[model_providers.agent_dock]\nsupports_websockets = false",
    ] {
        assert!(projection.merge(source.as_bytes()).is_err());
        assert!(
            projection
                .restore(BEFORE.as_bytes(), source.as_bytes())
                .is_err()
        );
    }
    assert!(
        projection
            .restore(b"", b"[model_providers]\nagent_dock = false")
            .is_err()
    );
}

#[test]
fn routing_projection_uses_encrypted_takeover_backup_and_atomic_writer_for_field_restoration() {
    use super::{MemoryCredentialStore, TestRoot};
    use crate::{
        application::backup_service::BackupService,
        config::{reader, writer},
        domain::{
            ToolId,
            backup::{ToolRestorePointKind, ToolRestorePointPlan},
        },
        platform::{backup::decrypt_with_keychain, filesystem, lock::TargetLock},
        repository::Database,
    };
    use std::{collections::HashMap, fs, sync::Mutex};
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    let target = root.root.join("native-config.toml");
    fs::write(&target, BEFORE).unwrap();
    let contract = contract();
    let token = generate_route_token().unwrap();
    let projection =
        CodexRoutingProjection::new(&contract, "0.162.1", 15721, "route-model", &token).unwrap();
    let operation_id = uuid::Uuid::new_v4();
    let backup_guard = database.backup_write_lock.lock().unwrap();
    let target_lock = TargetLock::acquire_for_path(&root.paths.lock_dir, &target).unwrap();
    let backup_plan = ToolRestorePointPlan::new(
        operation_id,
        ToolId::Codex,
        "codex.config".into(),
        ToolRestorePointKind::ToolTakeover,
    );
    let before_hash = filesystem::sha256_bytes(BEFORE.as_bytes());
    let published = writer::publish_config_projection(
        &contract,
        &target,
        &target_lock,
        operation_id,
        Some(&before_hash),
        |source| projection.merge(source),
        |_, before_hash, after_hash| {
            database.create_config_pending(
                &crate::repository::config_operation_repository::ConfigPendingPlan {
                    operation_id,
                    owner: crate::repository::config_operation_repository::ConfigPendingOwner::Tool(
                        crate::domain::ToolId::Codex,
                    ),
                    operation_type: "tool_config_publish".into(),
                    request_hash: filesystem::sha256_bytes(operation_id.as_bytes()),
                    target_provider_id: None,
                    target_state_json: "{}".into(),
                    expected_revision: 0,
                    source_versions_json: "{}".into(),
                    file_list: vec![
                        crate::repository::config_operation_repository::ConfigPendingFile {
                            tool_id: crate::domain::ToolId::Codex,
                            file_path: target.to_str().unwrap().into(),
                            before_hash: Some(before_hash.into()),
                            after_hash: after_hash.into(),
                            temp_path: Some(
                                filesystem::FilePublishPlan::temporary_path_for(
                                    &target,
                                    operation_id,
                                )?
                                .to_str()
                                .unwrap()
                                .into(),
                            ),
                            rollback_temp_path: None,
                        },
                    ],
                },
            )?;
            BackupService::capture_tool_file_under_lock(
                &database,
                &root.paths,
                &store,
                &backup_plan,
                &target,
                &backup_guard,
            )?;
            database.set_config_pending_phase(operation_id, "prepared")?;
            database.set_config_pending_phase(operation_id, "publishing")?;
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(
        filesystem::sha256_file(&target).unwrap(),
        published.after_hash
    );
    database
        .mark_config_file_published(
            operation_id,
            target.to_str().unwrap(),
            &published.after_hash,
        )
        .unwrap();
    database
        .set_config_pending_phase(operation_id, "files_published")
        .unwrap();
    let envelope = fs::read(root.paths.encrypted_backup_path(backup_plan.backup_id)).unwrap();
    assert!(
        !envelope
            .windows(b"public-fixture-old-dock-key".len())
            .any(|window| window == b"public-fixture-old-dock-key")
    );
    let baseline = decrypt_with_keychain(&store, &backup_plan.keychain_ref, &envelope).unwrap();
    assert!(baseline.content.bytes() == BEFORE.as_bytes());
    let (routed, _) = reader::read_source(&target).unwrap();
    fs::write(
        &target,
        format!(
            "{}\n[projects.external]\ntrust_level='trusted'\n",
            std::str::from_utf8(&routed).unwrap()
        ),
    )
    .unwrap();
    let (_, current_hash) = reader::read_source(&target).unwrap();
    let restored = writer::publish_config_projection(
        &contract,
        &target,
        &target_lock,
        uuid::Uuid::new_v4(),
        Some(&current_hash),
        |source| projection.restore(baseline.content.bytes(), source),
        |_, _, _| Ok(()),
    )
    .unwrap();
    assert_eq!(
        filesystem::sha256_file(&target).unwrap(),
        restored.after_hash
    );
    let final_bytes = fs::read(&target).unwrap();
    let value = decode(&final_bytes);
    assert!(value["model_providers"] == decode(BEFORE.as_bytes())["model_providers"]);
    assert_eq!(value["projects"]["external"]["trust_level"], "trusted");
    assert!(
        !final_bytes
            .windows(token.bytes().len())
            .any(|window| window == token.bytes())
    );
    // 此测试保留未提交计划，不能把组件协作误记为正式接管完成。
    assert_eq!(database.config_pending_target_paths().unwrap().len(), 1);
}
