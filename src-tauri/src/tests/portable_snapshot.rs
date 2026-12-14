use super::*;
use crate::{
    application::{
        portable_snapshot_service::{PortableSnapshotContent, PortableSnapshotService},
        skill_service::SkillService,
    },
    domain::{portable_snapshot::*, snapshot::SnapshotManifest},
    platform::filesystem::sha256_bytes,
};
use rusqlite::params;
use std::{
    collections::BTreeMap,
    io::{Cursor, Read, Write},
};
use tokio_util::sync::CancellationToken;
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

pub(super) fn fixture(root: &TestRoot) -> (Database, Uuid) {
    let database = Database::open(&root.paths).unwrap();
    let provider = ProviderService::save(&database, &create_request("可移植 Provider")).unwrap();
    let mcp = McpService::save(
        &database,
        &MemoryCredentialStore(Mutex::new(HashMap::new())),
        &McpWriteRequest {
            operation_id: Uuid::new_v4(),
            mcp_id: None,
            expected_revision: 0,
            name: "可移植 MCP".into(),
            description: None,
            config: McpConfig {
                command: Some("node".into()),
                argument_list: vec!["server.js".into()],
                url: None,
                credential_slot_list: vec![McpCredentialSlot {
                    slot: "api_key".into(),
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
    .unwrap();
    let prompt = crate::application::prompt_service::PromptService::save(
        &database,
        &MemoryCredentialStore(Mutex::new(HashMap::new())),
        &PromptWriteRequest {
            operation_id: Uuid::new_v4(),
            prompt_id: None,
            expected_revision: 0,
            name: "可移植 Prompt".into(),
            prompt_type: "project".into(),
            content: "# 项目说明\n使用中文。".into(),
            enabled: true,
            binding_patch_list: vec![crate::domain::prompt::PromptBindingPatch {
                tool_id: ToolId::Codex,
                target_path: "AGENTS.md".into(),
                enabled: true,
                sort_order: 2,
                expected_revision: 0,
            }],
            confirm: true,
        },
    )
    .unwrap();
    let skill_id = Uuid::new_v4();
    let skill_dir = root.paths.skills_dir.join(skill_id.to_string());
    fs::create_dir_all(skill_dir.join("scripts")).unwrap();
    fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: portable-fixture\n---\n# 测试 Skill\n",
    )
    .unwrap();
    fs::write(
        skill_dir.join("scripts/run.sh"),
        b"#!/bin/sh\nprintf fixture\n",
    )
    .unwrap();
    SkillService::scan(
        &database,
        &root.paths,
        &SkillScanRequest {
            operation_id: Uuid::new_v4(),
            confirm: true,
        },
    )
    .unwrap();
    SkillService::set_binding(
        &database,
        &SkillBindingWriteRequest {
            operation_id: Uuid::new_v4(),
            skill_id,
            tool_id: ToolId::Codex,
            target_path: ".codex/skills/portable-fixture".into(),
            expected_revision: 0,
            expected_binding_exists: None,
            enabled: true,
            confirm: true,
        },
    )
    .unwrap();
    let repo_id = Uuid::new_v4();
    {
        let connection = database.connection.lock().unwrap();
        connection.execute("UPDATE provider_models SET context_window=128000,supports_tools=1,supports_thinking=1,supports_vision=1,input_price_per_million_nano_usd=123,output_price_per_million_nano_usd=456,cache_read_price_per_million_nano_usd=0,cache_write_price_per_million_nano_usd=NULL,revision=4 WHERE provider_id=?1", [provider.provider_id.to_string()]).unwrap();
        connection.execute("INSERT INTO provider_credentials(provider_id,credential_kind,keychain_service,keychain_account,updated_at) VALUES(?1,'api_key','CREDENTIAL_REFERENCE_MARKER','credential-fixture-account',0)", [provider.provider_id.to_string()]).unwrap();
        connection.execute("INSERT INTO mcp_credentials(mcp_id,slot,credential_kind,keychain_service,keychain_account,updated_at) VALUES(?1,'api_key','api_key','MCP_CREDENTIAL_REFERENCE_MARKER','mcp-fixture-account',0)", [mcp.mcp_id.to_string()]).unwrap();
        connection
            .execute(
                "UPDATE prompts SET source_path='C:/NATIVE_PATH_MARKER/AGENTS.md' WHERE id=?1",
                [prompt.prompt_id.to_string()],
            )
            .unwrap();
        connection.execute("INSERT INTO skill_repos(id,repository_url,branch,enabled,revision,created_at,updated_at) VALUES(?1,'https://github.com/example/portable-fixture','main',1,3,0,0)", [repo_id.to_string()]).unwrap();
        connection.execute("UPDATE skills SET repository_id=?2,repository_path='skills/portable-fixture',source_url='https://github.com/example/portable-fixture',installed_version='fixture-commit' WHERE id=?1", params![skill_id.to_string(), repo_id.to_string()]).unwrap();
        connection.execute("UPDATE skill_bindings SET sync_status='synced',last_synced_hash='SYNC_STATE_MARKER',last_synced_at=123 WHERE skill_id=?1", [skill_id.to_string()]).unwrap();
        connection.execute("INSERT INTO tool_bindings(tool_id,mode,current_provider_id,direct_provider_id,revision,updated_at) VALUES('codex','direct',?1,?1,2,0)", [provider.provider_id.to_string()]).unwrap();
        connection.execute("INSERT INTO tool_provider_bindings(tool_id,provider_id,model_mapping_json,revision,updated_at) VALUES('codex',?1,'{\"default\":\"model-a\"}',2,0)", [provider.provider_id.to_string()]).unwrap();
        connection
            .execute(
                "INSERT INTO routing_configs(tool_id,revision,updated_at) VALUES('codex',3,0)",
                [],
            )
            .unwrap();
        connection.execute("INSERT INTO routing_members(tool_id,provider_id,member_type,is_default,revision) VALUES('codex',?1,'aggregation',1,2)", [provider.provider_id.to_string()]).unwrap();
        connection.execute("INSERT INTO routing_model_aliases(tool_id,alias,provider_id,model_id,revision,updated_at) VALUES('codex','fast',?1,'model-a',3,0)", [provider.provider_id.to_string()]).unwrap();
        connection.execute("INSERT INTO model_pricing(model_id,display_name,input_price_per_million_nano_usd,output_price_per_million_nano_usd,price_source,revision,updated_at) VALUES('model-a','用户价格',900,1200,'user',5,0)", []).unwrap();
        connection.execute("INSERT INTO provider_health(tool_id,provider_id,last_error,updated_at) VALUES('codex',?1,'HEALTH_STATE_MARKER',0)", [provider.provider_id.to_string()]).unwrap();
        connection.execute("INSERT INTO settings(key,value_json,updated_at) VALUES('excluded-fixture','\"SETTINGS_STATE_MARKER\"',0)", []).unwrap();
    }
    let snapshot = database.capture_project_snapshot(&[ToolId::Codex]).unwrap();
    ProjectService::save(
        &database,
        &ProjectSaveRequest {
            operation_id: Uuid::new_v4(),
            project_id: None,
            expected_revision: 0,
            name: "可移植项目".into(),
            directory_id: "workspace/portable-fixture".into(),
            snapshot,
            confirm: true,
        },
    )
    .unwrap();
    (database, skill_id)
}

pub(super) fn capture(database: &Database, root: &TestRoot) -> PortableSnapshotContent {
    PortableSnapshotService::capture(database, &root.paths, &CancellationToken::new(), |_, _| {})
        .unwrap()
}

fn round_trip(content: &PortableSnapshotContent) -> PortableSnapshotContent {
    let archive = PortableSnapshotService::encode(content, &CancellationToken::new()).unwrap();
    let (manifest, decoded) = PortableSnapshotService::decode(
        &archive.archive,
        &archive.archive_sha256,
        &CancellationToken::new(),
    )
    .unwrap();
    assert_eq!(archive.snapshot_id, manifest.snapshot_id);
    assert_eq!(archive.manifest_sha256, manifest.manifest_sha256);
    assert_eq!(
        serde_json::to_vec(&content.snapshot).unwrap(),
        serde_json::to_vec(&decoded.snapshot).unwrap()
    );
    assert_eq!(content.resource_map, decoded.resource_map);
    decoded
}

#[test]
fn portable_snapshot_collects_real_sqlite_relations_prices_and_skill_bytes_without_device_state() {
    let root = TestRoot::new();
    let (database, skill_id) = fixture(&root);
    let mut progress_list = Vec::new();
    let content = PortableSnapshotService::capture(
        &database,
        &root.paths,
        &CancellationToken::new(),
        |current, total| progress_list.push((current, total)),
    )
    .unwrap();
    assert_eq!(progress_list.last(), Some(&(4, 4)));
    let decoded = round_trip(&content);
    assert_eq!(decoded.snapshot.skill_list[0].id, skill_id);
    assert_eq!(decoded.resource_map.len(), 2);
    let model = &decoded.snapshot.provider_list[0].model_list[0];
    assert_eq!(model.context_window, Some(128000));
    assert!(model.supports_tools && model.supports_thinking && model.supports_vision);
    assert_eq!(model.price.input_per_million_nano_usd, Some(123));
    assert_eq!(model.price.cache_read_per_million_nano_usd, Some(0));
    assert_eq!(model.price.cache_write_per_million_nano_usd, None);
    assert_eq!(
        decoded.snapshot.pricing_list[0]
            .price
            .input_per_million_nano_usd,
        Some(900)
    );
    assert_eq!(decoded.snapshot.skill_repo_list[0].revision, 3);
    assert_eq!(decoded.snapshot.routing_list[0].alias_list[0].alias, "fast");
    assert_eq!(
        decoded.snapshot.project_list[0].snapshot.tool_list[0]
            .resource_snapshot_list
            .len(),
        3
    );
    let json = serde_json::to_string(&decoded.snapshot).unwrap();
    for excluded in [
        "CREDENTIAL_REFERENCE_MARKER",
        "NATIVE_PATH_MARKER",
        "SYNC_STATE_MARKER",
        "HEALTH_STATE_MARKER",
        "SETTINGS_STATE_MARKER",
        "keychain_service",
        "keychain_account",
        "install_path",
        "source_path",
        "last_synced",
        "verification_state",
        "route_eligibility",
        "operations",
    ] {
        assert!(!json.contains(excluded), "不应导出：{excluded}");
    }
    assert_eq!(
        decoded.snapshot.mcp_list[0].config.credential_slot_list[0].slot,
        "api_key"
    );
}

#[test]
fn portable_snapshot_empty_database_round_trip_preserves_required_archive_structure() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let decoded = round_trip(&capture(&database, &root));
    assert!(decoded.resource_map.is_empty());
    assert!(decoded.snapshot.provider_list.is_empty());
}

#[test]
fn portable_snapshot_database_change_during_capture_stops_without_snapshot_or_file_writes() {
    let root = TestRoot::new();
    let (database, _) = fixture(&root);
    let attempted = PortableSnapshotService::capture(
        &database,
        &root.paths,
        &CancellationToken::new(),
        |current, _| {
            if current == 2 {
                database
                    .connection
                    .lock()
                    .unwrap()
                    .execute(
                        "UPDATE model_pricing SET display_name='并发修改',revision=revision+1",
                        [],
                    )
                    .unwrap();
            }
        },
    );
    assert!(matches!(
        attempted.err().unwrap().code,
        ErrorCode::ExternalModified
    ));
    assert_eq!(
        fs::read_dir(&root.paths.sync_archive_dir).unwrap().count(),
        0
    );
}

#[test]
fn portable_snapshot_file_change_after_first_capture_is_rejected_before_encoding() {
    let root = TestRoot::new();
    let (database, skill_id) = fixture(&root);
    let attempted = PortableSnapshotService::capture(
        &database,
        &root.paths,
        &CancellationToken::new(),
        |current, _| {
            if current == 2 {
                fs::write(
                    root.paths
                        .skills_dir
                        .join(skill_id.to_string())
                        .join("SKILL.md"),
                    "# 外部改动",
                )
                .unwrap();
            }
        },
    );
    assert!(matches!(
        attempted.err().unwrap().code,
        ErrorCode::ExternalModified
    ));
}

#[test]
fn portable_snapshot_missing_skill_file_or_hard_link_never_becomes_a_valid_resource() {
    let root = TestRoot::new();
    let (database, skill_id) = fixture(&root);
    let path = root
        .paths
        .skills_dir
        .join(skill_id.to_string())
        .join("SKILL.md");
    fs::hard_link(&path, root.root.join("external-alias.md")).unwrap();
    assert!(matches!(
        PortableSnapshotService::capture(
            &database,
            &root.paths,
            &CancellationToken::new(),
            |_, _| {}
        )
        .err()
        .unwrap()
        .code,
        ErrorCode::PathConflict
    ));
    fs::remove_file(root.root.join("external-alias.md")).unwrap();
    fs::remove_file(path).unwrap();
    assert!(
        PortableSnapshotService::capture(
            &database,
            &root.paths,
            &CancellationToken::new(),
            |_, _| {}
        )
        .is_err()
    );
}

#[test]
fn portable_snapshot_unknown_metadata_and_tool_patch_are_not_silently_discarded() {
    let root = TestRoot::new();
    let (database, _) = fixture(&root);
    for sql in [
        "UPDATE providers SET metadata_json='{\"unreviewed\":true}'",
        "UPDATE providers SET metadata_json='{}'; UPDATE tool_provider_bindings SET config_patch_json='{\"header\":\"unreviewed\"}'",
    ] {
        database
            .connection
            .lock()
            .unwrap()
            .execute_batch(sql)
            .unwrap();
        assert!(matches!(
            PortableSnapshotService::capture(
                &database,
                &root.paths,
                &CancellationToken::new(),
                |_, _| {}
            )
            .err()
            .unwrap()
            .code,
            ErrorCode::UnsupportedVersion
        ));
    }
}

#[test]
fn portable_snapshot_dangling_references_and_duplicate_identity_are_rejected() {
    let root = TestRoot::new();
    let (database, _) = fixture(&root);
    let content = capture(&database, &root);
    let mut snapshot = content.snapshot.clone();
    snapshot.tool_binding_list[0].current_provider_id = Some(Uuid::new_v4());
    assert!(snapshot.validate().is_err());
    let mut snapshot = content.snapshot.clone();
    snapshot.skill_list[0].repository_id = Some(Uuid::new_v4());
    assert!(snapshot.validate().is_err());
    let mut snapshot = content.snapshot.clone();
    snapshot.routing_list[0].alias_list[0].model_id = "missing-model".into();
    assert!(snapshot.validate().is_err());
    let mut snapshot = content.snapshot.clone();
    snapshot.tool_provider_binding_list[0]
        .model_mapping
        .insert("missing".into(), "missing-model".into());
    assert!(snapshot.validate().is_err());
    let mut snapshot = content.snapshot.clone();
    snapshot.project_list[0].snapshot.tool_list[0].resource_snapshot_list[0].resource_id =
        Uuid::new_v4();
    assert!(snapshot.validate().is_err());
    let mut snapshot = content.snapshot.clone();
    snapshot
        .provider_list
        .push(snapshot.provider_list[0].clone());
    assert!(snapshot.validate().is_err());
    // 历史快照版本落后是合法的；不得冒充当前资源版本或静默重写历史。
    let mut snapshot = content.snapshot.clone();
    snapshot.project_list[0].snapshot.tool_list[0].resource_snapshot_list[0].revision = 0;
    assert!(snapshot.validate().is_ok());
}

#[test]
fn portable_snapshot_rejects_non_routing_tool_modes_and_members() {
    let root = TestRoot::new();
    let (database, _) = fixture(&root);
    let content = capture(&database, &root);

    let mut snapshot = content.snapshot.clone();
    snapshot.tool_binding_list[0].tool_id = ToolId::Hermes;
    snapshot.tool_binding_list[0].mode = ToolMode::Routing;
    assert!(matches!(
        snapshot.validate().unwrap_err().code,
        ErrorCode::UnsupportedFormat
    ));

    let mut snapshot = content.snapshot.clone();
    snapshot.tool_binding_list[0].tool_id = ToolId::Hermes;
    snapshot.tool_binding_list[0].mode = ToolMode::Aggregation;
    assert!(matches!(
        snapshot.validate().unwrap_err().code,
        ErrorCode::UnsupportedFormat
    ));

    let mut snapshot = content.snapshot.clone();
    snapshot.project_list[0].snapshot.tool_list[0].tool_id = ToolId::Hermes;
    snapshot.project_list[0].snapshot.tool_list[0].mode = ToolMode::Routing;
    assert!(matches!(
        snapshot.validate().unwrap_err().code,
        ErrorCode::UnsupportedFormat
    ));

    let mut snapshot = content.snapshot.clone();
    snapshot.project_list[0].snapshot.tool_list[0].tool_id = ToolId::Hermes;
    snapshot.project_list[0].snapshot.tool_list[0].mode = ToolMode::Aggregation;
    assert!(matches!(
        snapshot.validate().unwrap_err().code,
        ErrorCode::UnsupportedFormat
    ));

    let mut snapshot = content.snapshot.clone();
    snapshot.routing_list[0].tool_id = ToolId::Hermes;
    assert!(matches!(
        snapshot.validate().unwrap_err().code,
        ErrorCode::UnsupportedFormat
    ));

    let mut snapshot = content.snapshot;
    snapshot.routing_list[0].tool_id = ToolId::GeminiCli;
    assert!(matches!(
        snapshot.validate().unwrap_err().code,
        ErrorCode::UnsupportedFormat
    ));
}

#[test]
fn portable_snapshot_rejects_unknown_duplicate_fields_and_old_untyped_project_references() {
    let root = TestRoot::new();
    let (database, _) = fixture(&root);
    let content = capture(&database, &root);
    let mut value = serde_json::to_value(&content.snapshot).unwrap();
    value["provider_list"][0]["keychain_service"] = "forbidden".into();
    assert!(serde_json::from_value::<PortableSnapshot>(value).is_err());
    let json = serde_json::to_string(&content.snapshot).unwrap();
    let duplicate = json.replacen(
        "\"model_mapping\":{\"default\":\"model-a\"}",
        "\"model_mapping\":{\"default\":\"model-a\",\"default\":\"model-a\"}",
        1,
    );
    assert_ne!(duplicate, json);
    assert!(serde_json::from_str::<PortableSnapshot>(&duplicate).is_err());
    let mut snapshot = content.snapshot.clone();
    snapshot.project_list[0].snapshot.tool_list[0]
        .resource_id_list
        .push(Uuid::new_v4());
    assert!(matches!(
        snapshot.validate().unwrap_err().code,
        ErrorCode::UnsupportedVersion
    ));
}

#[test]
fn portable_snapshot_paths_hashes_prices_and_resource_membership_are_validated() {
    let root = TestRoot::new();
    let (database, _) = fixture(&root);
    let content = capture(&database, &root);
    for path in [
        "../escape",
        "/absolute",
        "C:/device",
        "a\\b",
        "NUL.txt",
        "COM¹.txt",
        "trailing. ",
        "a//b",
    ] {
        assert!(validate_relative_path(path).is_err(), "{path}");
    }
    let mut snapshot = content.snapshot.clone();
    let mut file = snapshot.skill_list[0].file_list[0].clone();
    file.relative_path = "skill.md".into();
    snapshot.skill_list[0].file_list.push(file);
    snapshot.skill_list[0].content_hash =
        skill_content_hash(snapshot.skill_list[0].id, &snapshot.skill_list[0].file_list);
    assert!(snapshot.validate().is_err());
    let mut snapshot = content.snapshot.clone();
    snapshot.provider_list[0].model_list[0]
        .price
        .input_per_million_nano_usd = Some(u64::MAX);
    assert!(snapshot.validate().is_err());
    let mut missing = PortableSnapshotContent {
        snapshot: content.snapshot.clone(),
        resource_map: BTreeMap::new(),
    };
    assert!(PortableSnapshotService::encode(&missing, &CancellationToken::new()).is_err());
    missing.resource_map = content.resource_map.clone();
    missing
        .resource_map
        .insert("resources/skills/extra.txt".into(), b"extra".to_vec());
    assert!(PortableSnapshotService::encode(&missing, &CancellationToken::new()).is_err());
}

fn rewrite_zip(archive: &[u8], mut edit: impl FnMut(&str, &mut Vec<u8>)) -> Vec<u8> {
    let mut reader = ZipArchive::new(Cursor::new(archive)).unwrap();
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    for index in 0..reader.len() {
        let mut entry = reader.by_index(index).unwrap();
        let name = entry.name().to_owned();
        let options =
            SimpleFileOptions::default().unix_permissions(entry.unix_mode().unwrap_or(0o600));
        if entry.is_dir() {
            writer.add_directory(&name, options).unwrap();
            continue;
        }
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes).unwrap();
        edit(&name, &mut bytes);
        writer.start_file(name, options).unwrap();
        writer.write_all(&bytes).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

#[test]
fn portable_snapshot_archive_rejects_wrong_hash_manifest_tampering_missing_objects_and_wrong_file_owners()
 {
    let root = TestRoot::new();
    let (database, _) = fixture(&root);
    let archive =
        PortableSnapshotService::encode(&capture(&database, &root), &CancellationToken::new())
            .unwrap();
    assert!(
        PortableSnapshotService::decode(
            &archive.archive,
            &"0".repeat(64),
            &CancellationToken::new()
        )
        .is_err()
    );
    for attack in 0..5 {
        let bytes = rewrite_zip(&archive.archive, |name, bytes| {
            if name != "manifest.json" {
                return;
            }
            let mut manifest: SnapshotManifest = serde_json::from_slice(bytes).unwrap();
            match attack {
                0 => {
                    manifest.contains_device_paths = true;
                }
                1 => {
                    manifest.objects.pop();
                }
                2 => {
                    manifest.objects[2].id = Uuid::new_v4().to_string();
                }
                3 => {
                    manifest.objects[2].deleted = true;
                }
                _ => {
                    manifest.objects[2].relative_path = "../escape".into();
                }
            }
            manifest.manifest_sha256.clear();
            manifest.manifest_sha256 = sha256_bytes(&serde_json::to_vec(&manifest).unwrap());
            *bytes = serde_json::to_vec(&manifest).unwrap();
        });
        assert!(
            PortableSnapshotService::decode(
                &bytes,
                &sha256_bytes(&bytes),
                &CancellationToken::new()
            )
            .is_err(),
            "attack={attack}"
        );
    }
    let bytes = rewrite_zip(&archive.archive, |name, bytes| {
        if name.ends_with("SKILL.md") {
            bytes[0] ^= 1;
        }
    });
    assert!(
        PortableSnapshotService::decode(&bytes, &sha256_bytes(&bytes), &CancellationToken::new())
            .is_err()
    );
}

#[test]
fn portable_snapshot_cancel_stops_collection_encode_and_decode_at_safe_boundaries() {
    let root = TestRoot::new();
    let (database, _) = fixture(&root);
    let content = capture(&database, &root);
    let archive = PortableSnapshotService::encode(&content, &CancellationToken::new()).unwrap();
    let cancel = CancellationToken::new();
    let attempted =
        PortableSnapshotService::capture(&database, &root.paths, &cancel, |_, _| cancel.cancel());
    assert!(matches!(
        attempted.err().unwrap().code,
        ErrorCode::Cancelled
    ));
    assert!(matches!(
        PortableSnapshotService::encode(&content, &cancel)
            .err()
            .unwrap()
            .code,
        ErrorCode::Cancelled
    ));
    assert!(matches!(
        PortableSnapshotService::decode(&archive.archive, &archive.archive_sha256, &cancel)
            .err()
            .unwrap()
            .code,
        ErrorCode::Cancelled
    ));
}

#[cfg(unix)]
#[test]
fn portable_snapshot_preserves_unix_executable_capability_in_hashed_dto_and_zip() {
    use std::os::unix::fs::PermissionsExt;
    let root = TestRoot::new();
    let (database, skill_id) = fixture(&root);
    fs::set_permissions(
        root.paths
            .skills_dir
            .join(skill_id.to_string())
            .join("scripts/run.sh"),
        fs::Permissions::from_mode(0o700),
    )
    .unwrap();
    let content = round_trip(&capture(&database, &root));
    assert!(
        content.snapshot.skill_list[0]
            .file_list
            .iter()
            .find(|file| file.relative_path == "scripts/run.sh")
            .unwrap()
            .is_executable
    );
}

#[test]
fn portable_snapshot_resource_budget_and_pending_skill_recovery_stop_capture() {
    let root = TestRoot::new();
    let (database, skill_id) = fixture(&root);
    let content = capture(&database, &root);
    for (file_limit, byte_limit) in [(1, MAX_RESOURCE_BYTES), (MAX_RESOURCE_FILES, 1)] {
        let attempted = crate::platform::snapshot_resources::capture_skill(
            &root.paths,
            skill_id,
            &content.snapshot.skill_list[0].content_hash,
            file_limit,
            byte_limit,
            || Ok(()),
        );
        assert!(matches!(
            attempted.err().unwrap().code,
            ErrorCode::BodyTooLarge
        ));
    }
    database.connection.lock().unwrap().execute(
        "INSERT INTO operations(operation_id,operation_kind,owner_kind,owner_id,phase,status,created_at,updated_at) VALUES(?1,'skill_install','skill',?2,'recovery_required','recovery_required',0,0)",
        params![Uuid::new_v4().to_string(), skill_id.to_string()]).unwrap();
    assert!(matches!(
        PortableSnapshotService::capture(
            &database,
            &root.paths,
            &CancellationToken::new(),
            |_, _| {}
        )
        .err()
        .unwrap()
        .code,
        ErrorCode::RecoveryRequired
    ));
}

#[test]
fn portable_snapshot_mcp_device_arguments_and_duplicate_database_model_mapping_require_repair() {
    let root = TestRoot::new();
    let (database, _) = fixture(&root);
    let content = capture(&database, &root);
    for path in [
        "/home/example/server.js",
        "--root=C:\\example",
        "--path=~/example",
        "--file=file:///tmp/example",
    ] {
        let mut snapshot = content.snapshot.clone();
        snapshot.mcp_list[0].config.argument_list = vec![path.into()];
        assert!(matches!(
            snapshot.validate().unwrap_err().code,
            ErrorCode::UnsupportedVersion
        ));
    }
    database.connection.lock().unwrap().execute(
        "UPDATE tool_provider_bindings SET model_mapping_json='{\"default\":\"model-a\",\"default\":\"other\"}'", []).unwrap();
    assert!(matches!(
        PortableSnapshotService::capture(
            &database,
            &root.paths,
            &CancellationToken::new(),
            |_, _| {}
        )
        .err()
        .unwrap()
        .code,
        ErrorCode::UnsupportedVersion
    ));
}

#[test]
fn portable_snapshot_zip_rejects_links_executable_mismatch_and_oversized_directory_claims() {
    let root = TestRoot::new();
    let (database, _) = fixture(&root);
    let archive =
        PortableSnapshotService::encode(&capture(&database, &root), &CancellationToken::new())
            .unwrap();
    for attack in 0..3 {
        let mut bytes = archive.archive.clone();
        let mut found = false;
        for offset in 0..bytes.len().saturating_sub(46) {
            if &bytes[offset..offset + 4] != b"PK\x01\x02" {
                continue;
            }
            let size = u16::from_le_bytes([bytes[offset + 28], bytes[offset + 29]]) as usize;
            let Some(name) = bytes.get(offset + 46..offset + 46 + size) else {
                continue;
            };
            if !name.ends_with(b"SKILL.md") {
                continue;
            }
            found = true;
            bytes[offset + 5] = 3;
            match attack {
                0 => bytes[offset + 38..offset + 42]
                    .copy_from_slice(&(0o120777_u32 << 16).to_le_bytes()),
                1 => bytes[offset + 38..offset + 42]
                    .copy_from_slice(&(0o100700_u32 << 16).to_le_bytes()),
                _ => bytes[offset + 24..offset + 28]
                    .copy_from_slice(&((MAX_RESOURCE_FILE_BYTES + 1) as u32).to_le_bytes()),
            }
            break;
        }
        assert!(found);
        assert!(
            PortableSnapshotService::decode(
                &bytes,
                &sha256_bytes(&bytes),
                &CancellationToken::new()
            )
            .is_err(),
            "attack={attack}"
        );
    }
}

#[test]
fn portable_snapshot_zip_duplicate_directory_entries_cannot_be_hidden_by_library_indexing() {
    let root = TestRoot::new();
    let (database, skill_id) = fixture(&root);
    let mut content = capture(&database, &root);
    for path in ["a.txt", "b.txt"] {
        let file = PortableSkillFile {
            relative_path: path.into(),
            size: 1,
            sha256: sha256_bytes(b"x"),
            is_executable: false,
        };
        content
            .resource_map
            .insert(file.archive_path(skill_id), b"x".to_vec());
        content.snapshot.skill_list[0].file_list.push(file);
    }
    content.snapshot.skill_list[0].content_hash =
        skill_content_hash(skill_id, &content.snapshot.skill_list[0].file_list);
    let archive = PortableSnapshotService::encode(&content, &CancellationToken::new()).unwrap();
    let mut bytes = archive.archive;
    let original = format!("resources/skills/{skill_id}/a.txt");
    let replacement = format!("resources/skills/{skill_id}/b.txt");
    let mut replacement_count = 0;
    for offset in 0..=bytes.len() - original.len() {
        if &bytes[offset..offset + original.len()] == original.as_bytes() {
            bytes[offset..offset + original.len()].copy_from_slice(replacement.as_bytes());
            replacement_count += 1;
        }
    }
    assert_eq!(replacement_count, 2);
    assert!(
        PortableSnapshotService::decode(&bytes, &sha256_bytes(&bytes), &CancellationToken::new())
            .is_err()
    );
}
