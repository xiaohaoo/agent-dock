use super::*;
use crate::application::{
    export_safety_service::ExportSafetyService, prompt_service::PromptService,
    snapshot_service::SnapshotService,
};
use base64::Engine;
use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, Ordering};

const SECRET: &str = "opaque-export-fixture-credential-2048";
const EXPORT_KIND_LIST: [&str; 5] = ["provider", "mcp", "prompt", "project", "subset"];

#[test]
fn export_safety_detects_authentication_fields_with_arbitrary_prefixes_and_case() {
    let guard = crate::domain::export_safety::ExportContentGuard::new(&[] as &[&[u8]]).unwrap();
    for content in [
        "TENANT_API_KEY=opaque-fixture",
        "foo-bar-access_token: opaque-fixture",
        "verylongprefixclient_secret='opaque-fixture'",
        "workspace_password: opaque-fixture",
        "x-api-key: opaque-fixture",
        "nested.secret_access_key: opaque-fixture",
    ] {
        assert!(matches!(
            guard.inspect_bytes(content.as_bytes()).unwrap_err().code,
            ErrorCode::CredentialConflict
        ));
    }
    guard
        .inspect_bytes(b"verylongprefix without authentication assignments")
        .unwrap();
}

#[test]
fn export_safety_allows_only_exact_redacted_json_values_and_checks_known_bytes_first() {
    use crate::domain::export_safety::ExportContentGuard;
    let guard = ExportContentGuard::new(&[SECRET.as_bytes()]).unwrap();
    guard
        .inspect_bytes(br#"{"authorization":"<redacted>","api_key":"<redacted>"}"#)
        .unwrap();
    guard
        .inspect_json(&json!({"authorization":"<redacted>"}))
        .unwrap();
    for content in [
        r#"{"authorization":"<redacted>suffix"}"#,
        r#"{"authorization":"<redacted>"suffix}"#,
        r#"{"authorization":"prefix<redacted>"}"#,
        r#"{"authorization":"\u003credacted>"}"#,
        r#"authorization: <redacted>"#,
        r#"{"authorization":"<redacted>","password":"real-fixture"}"#,
    ] {
        assert!(matches!(
            guard.inspect_bytes(content.as_bytes()).unwrap_err().code,
            ErrorCode::CredentialConflict
        ));
    }
    for secret in [SECRET, "<redacted>", "authorization"] {
        let guard = ExportContentGuard::new(&[secret.as_bytes()]).unwrap();
        let content = format!("{{\"authorization\":\"<redacted>\",\"note\":\"{secret}\"}}");
        assert!(matches!(
            guard.inspect_bytes(content.as_bytes()).unwrap_err().code,
            ErrorCode::CredentialConflict
        ));
    }
}

fn export(
    database: &Database,
    store: &dyn CredentialStore,
    kind: &str,
) -> Result<Value, CommandError> {
    let value = match kind {
        "provider" => serde_json::to_value(ProviderService::export(database, store)?),
        "mcp" => serde_json::to_value(McpService::export(database, store)?),
        "prompt" => serde_json::to_value(PromptService::export(database, store)?),
        "project" => serde_json::to_value(ProjectService::export(database, store)?),
        "subset" => serde_json::to_value(SnapshotService::export(database, store)?),
        _ => unreachable!("测试只使用固定导出类型"),
    };
    Ok(value.unwrap())
}

fn embed(database: &Database, kind: &str, text: &str) {
    let connection = database.connection.lock().unwrap();
    match kind {
        "provider" => connection.execute("UPDATE providers SET name=?1", [text]),
        "mcp" => connection.execute(
            "UPDATE mcp_servers SET config_json=json_set(config_json,'$.argumentList',json_array(?1))",
            [text],
        ),
        "prompt" | "subset" => connection.execute("UPDATE prompts SET content=?1", [text]),
        "project" => connection.execute("UPDATE projects SET name=?1", [text]),
        _ => unreachable!("测试只使用固定导出类型"),
    }
    .unwrap();
}

#[test]
fn config_exports_keep_real_formats_and_exclude_credential_values_and_accounts() {
    let root = TestRoot::new();
    let (database, store) = super::portable_export::fixture(&root);
    for kind in EXPORT_KIND_LIST {
        let value = export(&database, &store, kind).unwrap();
        let text = serde_json::to_string(&value).unwrap();
        assert!(!text.contains(SECRET), "{kind}");
        assert!(!text.contains("keychain"), "{kind}");
        let expected = match kind {
            "provider" => "agent-dock-provider-snapshot",
            "mcp" => "agent-dock-mcp-snapshot",
            "prompt" => "agent-dock-prompt-snapshot",
            "project" => "agent-dock-project-snapshot",
            "subset" => "ADSN/1",
            _ => unreachable!(),
        };
        assert_eq!(value["format"], expected);
        if kind == "project" {
            assert_eq!(value["version"], 3);
        }
        if kind == "subset" {
            let byte_array = base64::engine::general_purpose::STANDARD
                .decode(value["archiveBase64"].as_str().unwrap())
                .unwrap();
            let mut archive = zip::ZipArchive::new(std::io::Cursor::new(byte_array)).unwrap();
            use std::io::Read;
            let mut content = String::new();
            archive
                .by_name("database.json")
                .unwrap()
                .read_to_string(&mut content)
                .unwrap();
            let snapshot: crate::domain::snapshot::ConfigSnapshot =
                serde_json::from_str(&content).unwrap();
            assert_eq!(snapshot.provider_snapshot.providers.len(), 1);
            assert_eq!(snapshot.mcp_snapshot.mcp_list.len(), 1);
            assert_eq!(snapshot.prompt_snapshot.prompt_list.len(), 1);
            assert_eq!(snapshot.project_snapshot.project_list.len(), 1);
            assert!(!content.contains(SECRET));
            assert!(!content.contains("keychain"));
        }
    }
}

#[test]
fn config_exports_reject_embedded_managed_secret_and_base64_without_echo_or_files() {
    for kind in EXPORT_KIND_LIST {
        for text in [
            SECRET.to_owned(),
            base64::engine::general_purpose::STANDARD.encode(SECRET),
        ] {
            let root = TestRoot::new();
            let (database, store) = super::portable_export::fixture(&root);
            embed(&database, kind, &text);
            let error = export(&database, &store, kind).unwrap_err();
            assert!(
                matches!(error.code, ErrorCode::CredentialConflict),
                "{kind}"
            );
            let message = serde_json::to_string(&error).unwrap();
            assert!(!message.contains(&text));
            assert!(!message.contains(SECRET));
            assert_eq!(
                fs::read_dir(&root.paths.sync_archive_dir).unwrap().count(),
                0
            );
        }
    }
}

#[test]
fn config_exports_do_not_skip_missing_keychain_entries_even_for_unrelated_objects() {
    let root = TestRoot::new();
    let (database, store) = super::portable_export::fixture(&root);
    store.0.lock().unwrap().clear();
    for kind in EXPORT_KIND_LIST {
        assert!(
            matches!(
                export(&database, &store, kind).unwrap_err().code,
                ErrorCode::KeychainUnavailable
            ),
            "{kind}"
        );
    }
}

#[test]
fn config_exports_refuse_pending_credentials_before_reading_or_returning_content() {
    let root = TestRoot::new();
    let (database, store) = super::portable_export::fixture(&root);
    let operation_id = Uuid::new_v4();
    database.transaction(|transaction| {
        transaction.execute("INSERT INTO operations(operation_id,operation_kind,owner_kind,phase,status,created_at,updated_at) VALUES(?1,'credential','app','preparing','running',0,0)", [operation_id.to_string()])?;
        transaction.execute("INSERT INTO credential_pending_operations(operation_id,owner_kind,owner_id,operation_type,previous_refs_json,target_refs_json,phase,created_at,updated_at) VALUES(?1,'provider',?2,'update','[]','[]','prepared',0,0)", rusqlite::params![operation_id.to_string(),Uuid::new_v4().to_string()])?;
        Ok(())
    }).unwrap();
    for kind in EXPORT_KIND_LIST {
        assert!(
            matches!(
                export(&database, &store, kind).unwrap_err().code,
                ErrorCode::RecoveryRequired
            ),
            "{kind}"
        );
    }
    assert!(database.credential_write_lock.try_lock().is_ok());
}

#[test]
fn config_exports_allow_empty_database_and_repeat_without_creating_operations() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    for kind in EXPORT_KIND_LIST {
        for _ in 0..2 {
            assert!(export(&database, &store, kind).is_ok(), "{kind}");
        }
    }
    let count: i64 = database
        .connection
        .lock()
        .unwrap()
        .query_row("SELECT COUNT(*) FROM operations", [], |row| row.get(0))
        .unwrap();
    assert_eq!(count, 0);
    assert!(store.0.lock().unwrap().is_empty());
}

#[test]
fn config_exports_without_managed_keys_still_reject_authentication_syntax() {
    for kind in EXPORT_KIND_LIST {
        let root = TestRoot::new();
        let (database, store) = super::portable_export::fixture(&root);
        database
            .transaction(|transaction| {
                transaction.execute("DELETE FROM provider_credentials", [])?;
                transaction.execute("DELETE FROM mcp_credentials", [])?;
                Ok(())
            })
            .unwrap();
        embed(
            &database,
            kind,
            "Authorization: Bearer not-a-managed-fixture-value",
        );
        assert!(
            matches!(
                export(&database, &store, kind).unwrap_err().code,
                ErrorCode::CredentialConflict
            ),
            "{kind}"
        );
    }
}

#[test]
fn config_export_lock_blocks_collection_and_releases_after_success_and_failure() {
    let root = TestRoot::new();
    let (database, store) = super::portable_export::fixture(&root);
    let collected = AtomicBool::new(false);
    let lock = database.credential_write_lock.lock().unwrap();
    let error = ExportSafetyService::json(&database, &store, || {
        collected.store(true, Ordering::SeqCst);
        Ok(json!({"content": "safe"}))
    })
    .unwrap_err();
    assert!(matches!(error.code, ErrorCode::LockBusy));
    assert!(!collected.load(Ordering::SeqCst));
    drop(lock);
    ExportSafetyService::json(&database, &store, || {
        assert!(database.credential_write_lock.try_lock().is_err());
        Ok(json!({"content": "safe"}))
    })
    .unwrap();
    assert!(database.credential_write_lock.try_lock().is_ok());
    let failed: Result<Value, _> = ExportSafetyService::json(&database, &store, || {
        Err(CommandError::invalid("测试采集失败"))
    });
    assert!(matches!(failed.unwrap_err().code, ErrorCode::InvalidInput));
    assert!(database.credential_write_lock.try_lock().is_ok());
    assert!(export(&database, &store, "provider").is_ok());
}

#[test]
fn config_export_rechecks_external_secret_and_credential_generation_before_returning() {
    for change_value in [true, false] {
        let root = TestRoot::new();
        let (database, store) = super::portable_export::fixture(&root);
        let error = ExportSafetyService::json(&database, &store, || {
            if change_value {
                for value in store.0.lock().unwrap().values_mut() {
                    *value = b"changed-opaque-credential".to_vec();
                }
            } else {
                database
                    .connection
                    .lock()
                    .unwrap()
                    .execute("UPDATE provider_credentials SET revision=revision+1", [])
                    .unwrap();
            }
            Ok(json!({"content": "safe"}))
        })
        .unwrap_err();
        assert!(matches!(error.code, ErrorCode::ExternalModified));
        let text = serde_json::to_string(&error).unwrap();
        assert!(!text.contains(SECRET));
        assert!(!text.contains("changed-opaque-credential"));
        assert!(database.credential_write_lock.try_lock().is_ok());
    }
}

#[test]
fn config_mcp_export_rejects_separate_auth_flag_and_preserves_empty_safe_arguments() {
    let root = TestRoot::new();
    let (database, store) = super::portable_export::fixture(&root);
    for (argument_list, should_pass) in [
        (json!(["--token", "unregistered-opaque-fixture"]), false),
        (json!(["--token", ""]), true),
        (json!(["server.js", "--help"]), true),
    ] {
        database.connection.lock().unwrap().execute(
            "UPDATE mcp_servers SET config_json=json_set(config_json,'$.argumentList',json(?1))",
            [argument_list.to_string()],
        ).unwrap();
        let result = McpService::export(&database, &store);
        if should_pass {
            let value = serde_json::to_value(result.unwrap()).unwrap();
            assert_eq!(value["mcpList"][0]["config"]["argumentList"], argument_list);
        } else {
            assert!(matches!(
                result.unwrap_err().code,
                ErrorCode::CredentialConflict
            ));
        }
    }
}
