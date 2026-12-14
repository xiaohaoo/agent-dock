use super::*;
use crate::{application::hermes_service::HermesService, domain::credential::CredentialRef};
use base64::Engine;
use std::{
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

const SECRET: &str = "opaque-export-fixture-credential-2048";

#[test]
fn hermes_memory_write_isolated_publication_backup_and_recovery() {
    let root = TestRoot::new();
    let bin = root.root.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let source = bin.join("hermes_fixture.rs");
    fs::write(&source,r#"fn main() { println!("Hermes 0.22.2"); if std::env::var("AGENT_DOCK_HERMES_VERSION_FAIL").is_ok_and(|value| value=="yes") { std::process::exit(1); } }"#).unwrap();
    let executable = bin.join(if cfg!(windows) {
        "hermes.exe"
    } else {
        "hermes"
    });
    let compiler = Command::new("rustc")
        .arg(&source)
        .arg("-o")
        .arg(&executable)
        .output()
        .unwrap();
    assert!(
        compiler.status.success(),
        "版本进程夹具编译失败：{}",
        String::from_utf8_lossy(&compiler.stderr)
    );
    for scenario in [
        "existing",
        "user",
        "new",
        "stale",
        "commit_failure",
        "unsafe_original",
        "credential_rotation",
        "failed_version",
    ] {
        let home = root.root.join(scenario);
        fs::create_dir_all(home.join("memories")).unwrap();
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "tests::hermes_memory::hermes_memory_write_isolated_case",
                "--nocapture",
            ])
            .env("HERMES_HOME", &home)
            .env("PATH", &bin)
            .env("AGENT_DOCK_HERMES_WRITE_SCENARIO", scenario)
            .env(
                "AGENT_DOCK_HERMES_VERSION_FAIL",
                if scenario == "failed_version" {
                    "yes"
                } else {
                    ""
                },
            )
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "隔离写入场景 {scenario} 失败：{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
#[ignore = "父测试用版本进程替身及隔离HERMES_HOME逐项运行；不等于真实Hermes CLI验证"]
fn hermes_memory_write_isolated_case() {
    use crate::domain::hermes::{HermesMemoryKind, HermesMemoryWriteRequest};
    let scenario = std::env::var("AGENT_DOCK_HERMES_WRITE_SCENARIO").unwrap();
    let home = PathBuf::from(std::env::var_os("HERMES_HOME").unwrap());
    assert!(home.starts_with(std::env::temp_dir()));
    let kind = if scenario == "user" {
        HermesMemoryKind::User
    } else {
        HermesMemoryKind::Memory
    };
    let other_kind = if scenario == "user" {
        HermesMemoryKind::Memory
    } else {
        HermesMemoryKind::User
    };
    let target = home.join("memories").join(kind.file_name());
    if scenario != "new" {
        fs::write(&target, "原始长期记忆\n").unwrap();
    }
    let other_target = home.join("memories").join(other_kind.file_name());
    fs::write(&other_target, "用户偏好\n").unwrap();
    let root = TestRoot::new();
    let (database, store) = super::portable_export::fixture(&root);
    let before = fs::read(&target).ok();
    let request = HermesMemoryWriteRequest {
        operation_id: Uuid::new_v4(),
        kind,
        expected_hash: before
            .as_ref()
            .map(|bytes| crate::platform::filesystem::sha256_bytes(bytes)),
        content: "更新后的长期记忆\n".into(),
        confirm: true,
    };
    if scenario == "stale" {
        fs::write(&target, "外部修改").unwrap();
    }
    if scenario == "unsafe_original" {
        fs::write(&target, format!("api_key={SECRET}")).unwrap();
    }
    if scenario == "commit_failure" {
        database.connection.lock().unwrap().execute_batch("CREATE TRIGGER fail_hermes_commit BEFORE UPDATE OF status ON operations WHEN NEW.operation_kind='config_publish' AND NEW.status='committed' BEGIN SELECT RAISE(ABORT,'fixture-commit'); END;").unwrap();
    }
    let result = if scenario == "credential_rotation" {
        let changing = ChangingStore {
            database: &database,
            store: &store,
            calls: AtomicUsize::new(0),
            change_inventory: false,
        };
        HermesService::write_memory(&database, &root.paths, &changing, request.clone())
    } else {
        HermesService::write_memory(&database, &root.paths, &store, request.clone())
    };
    if [
        "stale",
        "unsafe_original",
        "credential_rotation",
        "failed_version",
    ]
    .contains(&scenario.as_str())
    {
        let error = result.unwrap_err();
        assert!(matches!(
            error.code,
            ErrorCode::ExternalModified
                | ErrorCode::CredentialConflict
                | ErrorCode::UnsupportedVersion
        ));
        assert!(database.config_pending_target_paths().unwrap().is_empty());
        if scenario == "stale" {
            assert_eq!(fs::read(&target).unwrap(), "外部修改".as_bytes());
        }
        if scenario == "credential_rotation" || scenario == "failed_version" {
            assert_eq!(fs::read(&target).ok(), before);
        }
        return;
    }
    if scenario == "commit_failure" {
        assert!(result.is_err());
        assert_eq!(fs::read_to_string(&target).unwrap(), request.content);
        assert!(matches!(
            HermesService::write_status(&database, request.operation_id)
                .unwrap()
                .operation
                .status,
            crate::domain::operation::OperationStatus::RecoveryRequired
        ));
        drop(database);
        let database = Database::open(&root.paths).unwrap();
        let recovered = crate::application::tool_service::ToolService::rollback_pending(
            &database,
            &root.paths,
            &store,
            &crate::domain::ConfigRecoveryRequest {
                operation_id: request.operation_id,
                confirm: true,
            },
        )
        .unwrap();
        assert_eq!(recovered.status, "rolled_back");
        assert_eq!(fs::read(&target).ok(), before);
        assert!(matches!(
            HermesService::write_status(&database, request.operation_id)
                .unwrap()
                .operation
                .status,
            crate::domain::operation::OperationStatus::RolledBack
        ));
        return;
    }
    let result = result.unwrap();
    assert_eq!(result.status, "published");
    assert_eq!(fs::read_to_string(&target).unwrap(), request.content);
    assert_eq!(fs::read_to_string(&other_target).unwrap(), "用户偏好\n");
    assert!(matches!(
        HermesService::write_status(&database, request.operation_id)
            .unwrap()
            .operation
            .status,
        crate::domain::operation::OperationStatus::Committed
    ));
    let count: i64 = database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM backup_records WHERE tool_id='hermes'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(count, if scenario == "new" { 0 } else { 2 });
    if scenario == "existing" {
        let backup_path_list = fs::read_dir(&root.paths.encrypted_backup_dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect::<Vec<_>>();
        assert_eq!(backup_path_list.len(), 2);
        for path in backup_path_list {
            if path.is_file() {
                let bytes = fs::read(path).unwrap();
                assert!(bytes.starts_with(b"ADBK"));
                assert!(
                    !bytes
                        .windows("原始长期记忆".len())
                        .any(|value| value == "原始长期记忆".as_bytes())
                );
            }
        }
    }
    let replay = HermesService::write_memory(&database, &root.paths, &store, request).unwrap();
    assert_eq!(replay.status, "committed");
}

#[test]
fn hermes_memory_write_rejects_secrets_and_unavailable_credentials_before_publication() {
    use crate::domain::hermes::{HermesMemoryKind, HermesMemoryWriteRequest};
    for content in [
        SECRET.to_owned(),
        base64::engine::general_purpose::STANDARD.encode(SECRET),
        "Authorization: Bearer private-material".into(),
    ] {
        let root = TestRoot::new();
        let (database, store) = super::portable_export::fixture(&root);
        let before: i64 = database
            .connection
            .lock()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM operations", [], |row| row.get(0))
            .unwrap();
        let request = HermesMemoryWriteRequest {
            operation_id: Uuid::new_v4(),
            kind: HermesMemoryKind::Memory,
            expected_hash: None,
            content,
            confirm: true,
        };
        let error =
            HermesService::write_memory(&database, &root.paths, &store, request).unwrap_err();
        assert!(matches!(error.code, ErrorCode::CredentialConflict));
        let after: i64 = database
            .connection
            .lock()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM operations", [], |row| row.get(0))
            .unwrap();
        assert_eq!(before, after);
        assert!(database.config_pending_target_paths().unwrap().is_empty());
        assert!(database.credential_write_lock.try_lock().is_ok());
    }
    let root = TestRoot::new();
    let (database, store) = super::portable_export::fixture(&root);
    let request = crate::domain::hermes::HermesMemoryWriteRequest {
        operation_id: Uuid::new_v4(),
        kind: crate::domain::hermes::HermesMemoryKind::User,
        expected_hash: None,
        content: "偏好中文".into(),
        confirm: true,
    };
    let guard = database.credential_write_lock.lock().unwrap();
    assert!(matches!(
        HermesService::write_memory(&database, &root.paths, &store, request.clone())
            .unwrap_err()
            .code,
        ErrorCode::LockBusy
    ));
    drop(guard);
    store.0.lock().unwrap().clear();
    assert!(matches!(
        HermesService::write_memory(&database, &root.paths, &store, request)
            .unwrap_err()
            .code,
        ErrorCode::KeychainUnavailable
    ));
    assert!(database.config_pending_target_paths().unwrap().is_empty());
}

fn memory_pending(
    root: &TestRoot,
) -> crate::repository::config_operation_repository::ConfigPendingPlan {
    use crate::repository::config_operation_repository::{ConfigPendingFile, ConfigPendingPlan};
    ConfigPendingPlan {operation_id:Uuid::new_v4(),owner: crate::repository::config_operation_repository::ConfigPendingOwner::Tool(crate::domain::ToolId::Hermes),operation_type:"tool_config_publish".into(),request_hash:"a".repeat(64),target_provider_id:None,target_state_json:serde_json::json!({"kind":"memory","pathId":"hermes/MEMORY.md","beforeHash":null,"afterHash":"b".repeat(64)}).to_string(),expected_revision:0,source_versions_json:serde_json::json!({"verifiedVersion":"0.22.2","pathId":"hermes/MEMORY.md"}).to_string(),file_list:vec![ConfigPendingFile { tool_id: crate::domain::ToolId::Hermes,file_path:root.root.join("memory/MEMORY.md").to_str().unwrap().into(),before_hash:None,after_hash:"b".repeat(64),temp_path:None,rollback_temp_path:None}]}
}

#[test]
fn hermes_memory_status_keeps_original_identity_across_commit_restart_and_recovery() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let plan = memory_pending(&root);
    fs::create_dir_all(root.root.join("memory")).unwrap();
    fs::write(&plan.file_list[0].file_path, "状态查询不能读取此正文").unwrap();
    database.create_config_pending(&plan).unwrap();
    let view = HermesService::write_status(&database, plan.operation_id).unwrap();
    assert_eq!(view.path_id, "hermes/MEMORY.md");
    assert!(view.expected_hash.is_none());
    assert_eq!(view.content_hash, "b".repeat(64));
    assert!(view.operation.files[0].actual_hash.is_none());
    assert!(matches!(
        view.operation.files[0].state,
        crate::domain::OperationFileState::Planned
    ));
    database
        .mark_config_pending_recovery(plan.operation_id, &CommandError::internal("fixture"))
        .unwrap();
    assert!(matches!(
        HermesService::write_status(&database, plan.operation_id)
            .unwrap()
            .operation
            .status,
        crate::domain::operation::OperationStatus::RecoveryRequired
    ));
    database
        .complete_config_pending(plan.operation_id, &plan.request_hash, "not_published", None)
        .unwrap();
    drop(database);
    let database = Database::open(&root.paths).unwrap();
    let view = HermesService::write_status(&database, plan.operation_id).unwrap();
    assert!(matches!(
        view.operation.status,
        crate::domain::operation::OperationStatus::NotPublished
    ));
    assert_eq!(view.content_hash, "b".repeat(64));
    assert!(HermesService::write_status(&database, Uuid::nil()).is_err());
    assert!(HermesService::write_status(&database, Uuid::new_v4()).is_err());
}

#[test]
fn hermes_memory_status_rejects_wrong_owner_tool_hash_and_legacy_identity() {
    for mutation in [
        "UPDATE operations SET owner_kind='app' WHERE operation_id=?1",
        "UPDATE pending_operations SET tool_id='codex' WHERE operation_id=?1",
        "UPDATE operations SET cursor_json=json_set(cursor_json,'$.targetState.afterHash','bad') WHERE operation_id=?1",
        "UPDATE operations SET cursor_json=json_remove(cursor_json,'$.targetState.beforeHash') WHERE operation_id=?1",
        "UPDATE pending_operations SET request_hash='different' WHERE operation_id=?1",
        "UPDATE pending_operation_files SET after_hash='bad' WHERE operation_id=?1",
        "UPDATE operations SET status='committed' WHERE operation_id=?1",
    ] {
        let root = TestRoot::new();
        let database = Database::open(&root.paths).unwrap();
        let plan = memory_pending(&root);
        database.create_config_pending(&plan).unwrap();
        database
            .transaction(|connection| {
                connection.execute(mutation, [plan.operation_id.to_string()])?;
                Ok(())
            })
            .unwrap();
        assert!(
            HermesService::write_status(&database, plan.operation_id).is_err(),
            "{mutation}"
        );
    }
}

#[test]
fn hermes_memory_read_uses_isolated_profile_and_checks_every_output_boundary() {
    // 环境变量只传入子进程，避免修改并行测试或用户当前 profile 的 HERMES_HOME。
    let root = TestRoot::new();
    for scenario in [
        "safe",
        "empty",
        "missing",
        "secret_memory",
        "secret_user",
        "encoded_secret",
        "account",
        "authentication",
        "missing_keychain",
        "pending",
        "busy",
        "rotation",
        "inventory",
        "invalid_utf8",
        "oversized",
    ] {
        let home = root.root.join(scenario);
        fs::create_dir_all(home.join("memories")).unwrap();
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "tests::hermes_memory::hermes_memory_read_isolated_case",
                "--nocapture",
            ])
            .env("HERMES_HOME", &home)
            .env("AGENT_DOCK_HERMES_READ_SCENARIO", scenario)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "隔离场景 {scenario} 失败：{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            !output
                .stdout
                .windows(SECRET.len())
                .any(|value| value == SECRET.as_bytes())
        );
        assert!(
            !output
                .stderr
                .windows(SECRET.len())
                .any(|value| value == SECRET.as_bytes())
        );
    }
}

#[test]
#[ignore = "由父测试设置独立 HERMES_HOME 后逐场景运行"]
fn hermes_memory_read_isolated_case() {
    let scenario = std::env::var("AGENT_DOCK_HERMES_READ_SCENARIO").expect("需要隔离场景");
    let home = PathBuf::from(std::env::var_os("HERMES_HOME").expect("需要隔离 profile"));
    assert!(home.starts_with(std::env::temp_dir()));
    let memory_path = home.join("memories/MEMORY.md");
    let user_path = home.join("memories/USER.md");
    let root = TestRoot::new();
    let (database, store) = super::portable_export::fixture(&root);
    fs::write(&memory_path, "\u{feff}项目约定\r\n").unwrap();
    fs::write(&user_path, "用户偏好\n").unwrap();
    let mut expected_error = None;
    match scenario.as_str() {
        "safe" => {}
        "empty" => {
            fs::write(&memory_path, "").unwrap();
        }
        "missing" => {
            fs::remove_file(&memory_path).unwrap();
            fs::remove_file(&user_path).unwrap();
        }
        "secret_memory" | "secret_user" => {
            fs::write(
                if scenario == "secret_memory" {
                    &memory_path
                } else {
                    &user_path
                },
                SECRET,
            )
            .unwrap();
            expected_error = Some(ErrorCode::CredentialConflict);
        }
        "encoded_secret" => {
            fs::write(
                &memory_path,
                base64::engine::general_purpose::STANDARD.encode(SECRET),
            )
            .unwrap();
            expected_error = Some(ErrorCode::CredentialConflict);
        }
        "account" => {
            fs::write(&user_path, store.0.lock().unwrap().keys().next().unwrap()).unwrap();
            expected_error = Some(ErrorCode::CredentialConflict);
        }
        "authentication" => {
            fs::write(
                &memory_path,
                "Authorization: Bearer unregistered-hermes-fixture",
            )
            .unwrap();
            expected_error = Some(ErrorCode::CredentialConflict);
        }
        "missing_keychain" => {
            store.0.lock().unwrap().clear();
            expected_error = Some(ErrorCode::KeychainUnavailable);
        }
        "pending" => {
            let operation_id = Uuid::new_v4();
            database.transaction(|transaction| {
                transaction.execute("INSERT INTO operations(operation_id,operation_kind,owner_kind,phase,status,created_at,updated_at) VALUES(?1,'credential','app','preparing','running',0,0)", [operation_id.to_string()])?;
                transaction.execute("INSERT INTO credential_pending_operations(operation_id,owner_kind,owner_id,operation_type,previous_refs_json,target_refs_json,phase,created_at,updated_at) VALUES(?1,'provider',?2,'update','[]','[]','prepared',0,0)", rusqlite::params![operation_id.to_string(),Uuid::new_v4().to_string()])?;
                Ok(())
            }).unwrap();
            expected_error = Some(ErrorCode::RecoveryRequired);
        }
        "busy" => {
            expected_error = Some(ErrorCode::LockBusy);
        }
        "rotation" | "inventory" => {
            expected_error = Some(ErrorCode::ExternalModified);
        }
        "invalid_utf8" => {
            fs::write(&user_path, [0xff, 0xfe]).unwrap();
            expected_error = Some(ErrorCode::UnsupportedFormat);
        }
        "oversized" => {
            fs::File::create(&user_path)
                .unwrap()
                .set_len(2 * 1024 * 1024 + 1)
                .unwrap();
            expected_error = Some(ErrorCode::BodyTooLarge);
        }
        _ => panic!("未知隔离场景"),
    }
    let before_memory = fs::read(&memory_path).ok();
    let before_user = fs::read(&user_path).ok();
    let operation_count_before: i64 = database
        .connection
        .lock()
        .unwrap()
        .query_row("SELECT COUNT(*) FROM operations", [], |row| row.get(0))
        .unwrap();
    let lock = (scenario == "busy").then(|| database.credential_write_lock.lock().unwrap());
    let result = if matches!(scenario.as_str(), "rotation" | "inventory") {
        HermesService::read_memory(
            &database,
            &ChangingStore {
                database: &database,
                store: &store,
                calls: AtomicUsize::new(0),
                change_inventory: scenario == "inventory",
            },
        )
    } else {
        HermesService::read_memory(&database, &store)
    };
    drop(lock);
    if let Some(expected) = expected_error {
        let error = result.unwrap_err();
        assert_eq!(
            std::mem::discriminant(&error.code),
            std::mem::discriminant(&expected)
        );
        let serialized = serde_json::to_string(&error).unwrap();
        assert!(!serialized.contains(SECRET));
        assert!(!serialized.contains("项目约定"));
        assert!(!serialized.contains("用户偏好"));
        assert!(!serialized.contains("unregistered-hermes-fixture"));
        assert!(!serialized.contains(home.to_str().unwrap()));
    } else {
        let first = result.unwrap();
        let second = HermesService::read_memory(&database, &store).unwrap();
        assert_eq!(
            serde_json::to_value(&first).unwrap(),
            serde_json::to_value(&second).unwrap()
        );
        assert!(!first.write_supported);
        assert_eq!(first.file_list.len(), 2);
        for (index, original) in [before_memory.as_ref(), before_user.as_ref()]
            .into_iter()
            .enumerate()
        {
            let file = &first.file_list[index];
            assert!(file.read_only);
            assert_eq!(file.exists, original.is_some());
            assert_eq!(
                file.content_hash,
                original.map(|value| crate::platform::filesystem::sha256_bytes(value))
            );
            assert_eq!(
                file.content.as_deref(),
                original.map(|value| std::str::from_utf8(value).unwrap())
            );
        }
    }
    assert_eq!(fs::read(&memory_path).ok(), before_memory);
    assert_eq!(fs::read(&user_path).ok(), before_user);
    assert!(database.credential_write_lock.try_lock().is_ok());
    let operation_count_after: i64 = database
        .connection
        .lock()
        .unwrap()
        .query_row("SELECT COUNT(*) FROM operations", [], |row| row.get(0))
        .unwrap();
    assert_eq!(operation_count_after, operation_count_before);
}

struct ChangingStore<'a> {
    database: &'a Database,
    store: &'a MemoryCredentialStore,
    calls: AtomicUsize,
    change_inventory: bool,
}

impl CredentialStore for ChangingStore<'_> {
    fn get(&self, reference: &CredentialRef) -> Result<Option<SecretValue>, CommandError> {
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        if self.change_inventory && call == 0 {
            self.database
                .connection
                .lock()
                .unwrap()
                .execute("UPDATE provider_credentials SET revision=revision+1", [])
                .unwrap();
        } else if !self.change_inventory && call >= 2 {
            return Ok(Some(SecretValue::new(
                b"changed-hermes-fixture-secret".to_vec(),
            )));
        }
        self.store.get(reference)
    }
    fn set(&self, _: &CredentialRef, _: &SecretValue) -> Result<(), CommandError> {
        unreachable!("只读测试不能写入凭据")
    }
    fn delete(&self, _: &CredentialRef) -> Result<(), CommandError> {
        unreachable!("只读测试不能删除凭据")
    }
}
