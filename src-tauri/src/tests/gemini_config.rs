use super::{MemoryCredentialStore, TestRoot};
use crate::{
    application::tool_service::ToolService,
    config::{contract::ToolContract, reader},
    domain::{
        CapabilityState, ErrorCode, ToolConfigFieldPatch, ToolConfigPublishRequest, ToolId,
        ToolMode,
    },
    platform::{backup::decrypt_with_keychain, filesystem},
    repository::Database,
};
use std::{collections::HashMap, fs, sync::Mutex};
use uuid::Uuid;

const ORIGINAL: &[u8] = include_bytes!("../../tests/fixtures/gemini/0.64.0/user.env");

#[test]
fn dotenv_isolated_publication_encrypts_original_and_keeps_production_contract_read_only() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    let target = root.root.join("native.env");
    fs::write(&target, ORIGINAL).unwrap();
    let mut contract =
        ToolContract::parse(include_str!("../../contracts/tools/gemini_cli.toml")).unwrap();
    let request = ToolConfigPublishRequest {
        expected_cli_revision: None,
        operation_id: Uuid::new_v4(),
        tool_id: ToolId::GeminiCli,
        mode: ToolMode::Direct,
        expected_config_hash: filesystem::sha256_bytes(ORIGINAL),
        patch_list: vec![ToolConfigFieldPatch {
            key_path: vec!["GEMINI_MODEL".into()],
            value: Some("fixture-selected-model".into()),
        }],
        confirm: true,
    };
    let request_hash = filesystem::sha256_bytes(&serde_json::to_vec(&request).unwrap());
    let publish = |contract: &ToolContract| {
        ToolService::publish_config_file(
            &database,
            &root.paths,
            &store,
            &request,
            contract,
            &target,
            &request_hash,
        )
    };
    assert!(matches!(
        publish(&contract).unwrap_err().code,
        ErrorCode::UnsupportedVersion
    ));
    assert_eq!(fs::read(&target).unwrap(), ORIGINAL);
    assert!(
        database
            .list_pending_config_operations()
            .unwrap()
            .is_empty()
    );
    assert!(store.0.lock().unwrap().is_empty());

    // 仅隔离内部格式管线；不为生产 Gemini 写入授予兼容能力。
    contract.capabilities.direct = CapabilityState::Verified;
    contract.direct_companion = None;
    contract.verified_versions = vec!["synthetic-dotenv-format-1".into()];
    contract.verification_sources =
        vec!["internal format fixture; not production compatibility evidence".into()];
    let receipt = publish(&contract).unwrap();
    assert_eq!(receipt.status, "committed");
    let expected = String::from_utf8(ORIGINAL.to_vec()).unwrap().replace(
        "GEMINI_MODEL=gemini-2.5-flash",
        "GEMINI_MODEL='fixture-selected-model'",
    );
    assert_eq!(fs::read(&target).unwrap(), expected.as_bytes());
    assert!(
        database
            .list_pending_config_operations()
            .unwrap()
            .is_empty()
    );
    let backup_list: Vec<(String, String)> = {
        let connection = database.connection.lock().unwrap();
        let mut statement = connection
            .prepare("SELECT id,keychain_ref_json FROM backup_records WHERE backup_type IN ('tool_first_write','operation_rollback') ORDER BY id")
            .unwrap();
        statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    };
    assert_eq!(backup_list.len(), 2);
    for (backup_id, reference_json) in backup_list {
        let reference = serde_json::from_str(&reference_json).unwrap();
        let envelope = fs::read(
            root.paths
                .encrypted_backup_path(Uuid::parse_str(&backup_id).unwrap()),
        )
        .unwrap();
        assert!(envelope.starts_with(b"ADBK"));
        assert!(
            !envelope
                .windows(b"agent-dock-fixture-old-key".len())
                .any(|window| window == b"agent-dock-fixture-old-key")
        );
        assert_eq!(
            decrypt_with_keychain(&store, &reference, &envelope)
                .unwrap()
                .content
                .bytes(),
            ORIGINAL
        );
    }
    let view = reader::read_file(ToolId::GeminiCli, &contract, &target).unwrap();
    assert!(
        !serde_json::to_string(&view)
            .unwrap()
            .contains("agent-dock-fixture-old-key")
    );
}

#[cfg(windows)]
#[test]
#[ignore = "由 verify-gemini-native.mjs 在隔离 GEMINI_CLI_HOME 子进程中显式执行"]
fn windows_gemini_user_environment_is_discovered_read_only_by_application() {
    let fixture_root =
        std::env::var_os("AGENT_DOCK_GEMINI_FIXTURE_ROOT").expect("需要隔离原生观察目录");
    let fixture_root = std::path::PathBuf::from(fixture_root);
    assert!(fixture_root.is_absolute());
    let path =
        crate::platform::tool_paths::resolve(&ToolId::GeminiCli, "{gemini_home}/.gemini/.env")
            .unwrap();
    assert_eq!(path, fixture_root.join("home/.gemini/.env"));
    let before = fs::read(&path).unwrap();
    let is_duplicate_check = std::env::var_os("AGENT_DOCK_GEMINI_DUPLICATE_CHECK").is_some();
    let query = crate::domain::cli::CliQuery {
        executable: Some(crate::domain::cli::CliExecutable::GeminiCli),
        ..Default::default()
    };
    let paths = crate::platform::AppPaths::from_root(fixture_root.join("dock-discovery")).unwrap();
    let database = Database::open(&paths).unwrap();
    let cli_page =
        crate::application::cli_service::CliService::check_update(&database, &paths, &query)
            .unwrap();
    assert_eq!(cli_page.items.len(), 1);
    let cli_view = &cli_page.items[0];
    assert_eq!(
        cli_view.candidate_count,
        if is_duplicate_check { 2 } else { 1 }
    );
    let expected_version = (!is_duplicate_check).then_some("0.64.0");
    assert_eq!(cli_view.version.as_deref(), expected_version);
    assert_eq!(
        crate::platform::cli::version_for_tool(&ToolId::GeminiCli).as_deref(),
        expected_version
    );
    if is_duplicate_check {
        assert_eq!(cli_view.discovery_status, "duplicate");
        let unique_report: serde_json::Value =
            serde_json::from_slice(&fs::read(fixture_root.join("dock-read-report.json")).unwrap())
                .unwrap();
        let selected_id = unique_report["uniqueLauncherID"]
            .as_str()
            .unwrap()
            .to_owned();
        let selected_page = crate::application::cli_service::CliService::check_update(
            &database,
            &paths,
            &crate::domain::cli::CliQuery {
                candidate_path_id: Some(selected_id),
                ..query
            },
        )
        .unwrap();
        assert_eq!(selected_page.items[0].version.as_deref(), Some("0.64.0"));
        assert_eq!(selected_page.items[0].candidate_count, 2);
        // 选择仅用于这次只读探测，不得悄悄持久化为工具配置的可信版本。
        assert!(crate::platform::cli::version_for_tool(&ToolId::GeminiCli).is_none());
        assert!(!fixture_root.join("duplicate-executed.txt").exists());
    } else {
        assert_eq!(cli_view.discovery_status, "found");
        assert!(cli_view.last_error.is_none());
    }
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let detection_list = ToolService::detect(&database, &root.paths).unwrap();
    let detection = detection_list
        .iter()
        .find(|item| item.tool_id == ToolId::GeminiCli)
        .unwrap();
    assert!(detection.detected);
    assert_eq!(detection.contract_version, 7);
    assert_eq!(detection.version.as_deref(), expected_version);
    assert_eq!(
        detection.capability_state,
        if is_duplicate_check {
            CapabilityState::Unverified
        } else {
            CapabilityState::Verified
        }
    );
    let view = ToolService::read_config(&database, &root.paths, ToolId::GeminiCli).unwrap();
    assert!(view.read_only);
    assert_eq!(view.format, "dotenv");
    assert_eq!(view.managed_value_list.len(), 3);
    assert_eq!(
        view.managed_value_list[1].value.as_deref(),
        Some("\"gemini-2.5-flash\"")
    );
    assert_eq!(
        view.managed_value_list[2].value.as_deref(),
        Some("<secret>")
    );
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    let request = ToolConfigPublishRequest {
        expected_cli_revision: None,
        operation_id: Uuid::new_v4(),
        tool_id: ToolId::GeminiCli,
        mode: ToolMode::Direct,
        expected_config_hash: view.config_hash.clone(),
        patch_list: vec![ToolConfigFieldPatch {
            key_path: vec!["GEMINI_MODEL".into()],
            value: Some("must-not-publish".into()),
        }],
        confirm: true,
    };
    assert!(matches!(
        ToolService::publish_config(&database, &root.paths, &store, request)
            .unwrap_err()
            .code,
        ErrorCode::UnsupportedVersion
    ));
    assert_eq!(fs::read(path).unwrap(), before);
    assert!(
        database
            .list_pending_config_operations()
            .unwrap()
            .is_empty()
    );
    assert!(store.0.lock().unwrap().is_empty());
    if is_duplicate_check {
        let error = crate::application::provider_switch_service::ProviderSwitchService::preview(
            &database,
            &root.paths,
            &store,
            crate::domain::provider_switch::DirectProviderSelection {
                expected_cli_revision: None,
                tool_id: ToolId::GeminiCli,
                provider_id: Uuid::new_v4(),
                model_id: "must-not-publish".into(),
                expected_provider_revision: 1,
                expected_binding_revision: None,
                expected_config_hash: view.config_hash,
                companion_hash_list: Vec::new(),
            },
        )
        .unwrap_err();
        assert!(matches!(error.code, ErrorCode::UnsupportedVersion));
    }
    let report = serde_json::json!({ "detected": true, "readOnly": true, "secretRedacted": true, "genericWriteRefused": true, "directBlockedInDuplicate": is_duplicate_check, "originalUnchanged": true, "noPendingOrCredentialsCreated": true, "candidateCount": cli_view.candidate_count, "version": cli_view.version, "duplicateCheck": is_duplicate_check, "uniqueLauncherID": (!is_duplicate_check).then(|| cli_view.install_path_id.clone()).flatten() });
    fs::write(
        fixture_root.join(if is_duplicate_check {
            "dock-duplicate-report.json"
        } else {
            "dock-read-report.json"
        }),
        serde_json::to_vec_pretty(&report).unwrap(),
    )
    .unwrap();
}
