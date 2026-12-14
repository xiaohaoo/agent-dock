use super::{MemoryCredentialStore, TestRoot};
use crate::{
    application::{backup_service::BackupService, tool_service::ToolService},
    config::{
        contract::{ManagedField, ToolContract},
        writer::{self, ProjectedField, group::*},
    },
    domain::{
        CommandError, ConfigRecoveryRequest, ErrorCode, ToolId,
        backup::{ToolRestorePointKind, ToolRestorePointPlan},
    },
    platform::{
        backup::decrypt_with_keychain,
        credential::SecretValue,
        filesystem::{self, FILE_PUBLISH_HOOK, FilePublishBoundary, FilePublishPlan},
        lock::{self, TargetLock},
    },
    repository::{
        Database,
        config_operation_repository::{ConfigFileRebase, ConfigPendingFile, ConfigPendingPlan},
    },
};
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};
use uuid::Uuid;

const ENV_BEFORE: &[u8] = b"# native fixture\r\nGEMINI_MODEL=old-model\r\nGEMINI_API_KEY=group-old-secret\r\nKEEP=unchanged\r\n";
const AUTH_BEFORE: &[u8] =
    br#"{"security":{"auth":{"selectedType":"oauth-personal"}},"unknown":1}"#;
const KEY: &str = "group-projected-key-never-persist-in-dock";

struct Fixture {
    root: TestRoot,
    database: Arc<Database>,
    store: MemoryCredentialStore,
    operation_id: Uuid,
    target_list: Vec<PathBuf>,
    contract_list: Vec<ToolContract>,
    expected_hash_list: Vec<String>,
}

impl Fixture {
    fn new() -> Self {
        let root = TestRoot::new();
        let database = Arc::new(Database::open(&root.paths).unwrap());
        let target_list = vec![root.root.join(".env"), root.root.join("settings.json")];
        fs::write(&target_list[0], ENV_BEFORE).unwrap();
        fs::write(&target_list[1], AUTH_BEFORE).unwrap();
        let mut environment =
            ToolContract::parse(include_str!("../../contracts/tools/gemini_cli.toml")).unwrap();
        environment.verified_versions = vec!["synthetic-config-group-1".into()];
        environment.verification_sources =
            vec!["internal group fixture; no production compatibility claim".into()];
        let mut authentication =
            ToolContract::parse(include_str!("../../contracts/tools/gemini_cli.toml")).unwrap();
        authentication.config_format = "json".into();
        authentication.managed_fields = ["selectedType", "enforcedType"]
            .map(|name| ManagedField {
                mode: "direct".into(),
                key_path: vec!["security".into(), "auth".into(), name.into()],
                value_type: "string".into(),
                secret_slot: String::new(),
            })
            .into();
        Self {
            root,
            database,
            store: MemoryCredentialStore(Mutex::new(HashMap::new())),
            operation_id: Uuid::new_v4(),
            target_list,
            contract_list: vec![environment, authentication],
            expected_hash_list: vec![
                filesystem::sha256_bytes(ENV_BEFORE),
                filesystem::sha256_bytes(AUTH_BEFORE),
            ],
        }
    }

    fn project(&self, index: usize, original: &[u8]) -> Result<SecretValue, CommandError> {
        let field_list = &self.contract_list[index].managed_fields;
        let patch_list = if index == 0 {
            vec![
                ProjectedField {
                    key_path: &field_list[1].key_path,
                    value: Some("new-model"),
                },
                ProjectedField {
                    key_path: &field_list[2].key_path,
                    value: Some(KEY),
                },
            ]
        } else {
            vec![ProjectedField {
                key_path: &field_list[0].key_path,
                value: Some("gemini-api-key"),
            }]
        };
        Ok(SecretValue::new(writer::merge_projected_fields(
            &self.contract_list[index].config_format,
            original,
            &patch_list,
        )?))
    }

    fn temporary_path(&self, index: usize) -> PathBuf {
        FilePublishPlan::temporary_path_for(&self.target_list[index], self.operation_id).unwrap()
    }

    fn execute(&self) -> Result<ConfigGroupPublishResult, ConfigGroupPublishFailure> {
        let backup_guard = self.database.backup_write_lock.lock().unwrap();
        let mut ordered_list = self
            .target_list
            .iter()
            .map(|path| (lock::normalize_target_path(path).unwrap(), path))
            .collect::<Vec<_>>();
        ordered_list.sort_by(|left, right| left.0.cmp(&right.0));
        let mut target_lock_map = BTreeMap::new();
        for (_, path) in ordered_list {
            target_lock_map.insert(
                path,
                TargetLock::acquire_for_path(&self.root.paths.lock_dir, path).unwrap(),
            );
        }
        let mut project_env = |original: &[u8]| self.project(0, original);
        let mut project_auth = |original: &[u8]| self.project(1, original);
        let mut target_list = [
            ConfigProjectionTarget {
                path: &self.target_list[0],
                config_format: &self.contract_list[0].config_format,
                managed_fields: &self.contract_list[0].managed_fields,
                target_lock: &target_lock_map[&self.target_list[0]],
                expected_hash: Some(&self.expected_hash_list[0]),
                merge: &mut project_env,
            },
            ConfigProjectionTarget {
                path: &self.target_list[1],
                config_format: &self.contract_list[1].config_format,
                managed_fields: &self.contract_list[1].managed_fields,
                target_lock: &target_lock_map[&self.target_list[1]],
                expected_hash: Some(&self.expected_hash_list[1]),
                merge: &mut project_auth,
            },
        ];
        let request_hash = filesystem::sha256_bytes(self.operation_id.as_bytes());
        let outcome = publish_config_projection_group(
            self.operation_id,
            &mut target_list,
            |attempt, generation_list| {
                let file_list = generation_list
                    .iter()
                    .enumerate()
                    .map(|(index, generation)| ConfigPendingFile {
                        tool_id: crate::domain::ToolId::GeminiCli,
                        file_path: self.target_list[index].to_str().unwrap().into(),
                        before_hash: Some(generation.before_hash.clone()),
                        after_hash: generation.after_hash.clone(),
                        temp_path: Some(self.temporary_path(index).to_str().unwrap().into()),
                        rollback_temp_path: None,
                    })
                    .collect::<Vec<_>>();
                if attempt == 1 {
                    self.database.create_config_pending(&ConfigPendingPlan {
                    operation_id: self.operation_id, owner: crate::repository::config_operation_repository::ConfigPendingOwner::Tool(crate::domain::ToolId::GeminiCli), operation_type: "tool_config_publish".into(),
                    request_hash: request_hash.clone(), target_provider_id: None, expected_revision: 0,
                    target_state_json: serde_json::json!({"fileHashList":file_list.iter().map(|file| serde_json::json!({"filePath":file.file_path,"afterHash":file.after_hash})).collect::<Vec<_>>()} ).to_string(),
                    source_versions_json: r#"{"fixture":"internal-group-only"}"#.into(), file_list,
                })?;
                } else {
                    self.database.rebase_config_pending_files(
                        self.operation_id,
                        attempt,
                        &file_list
                            .iter()
                            .map(|file| ConfigFileRebase {
                                file_path: &file.file_path,
                                before_hash: file.before_hash.as_deref().unwrap(),
                                after_hash: &file.after_hash,
                            })
                            .collect::<Vec<_>>(),
                    )?;
                }
                for (index, generation) in generation_list.iter().enumerate() {
                    if !generation.has_change() {
                        continue;
                    }
                    if attempt == 1 {
                        BackupService::capture_tool_file_under_lock(
                            &self.database,
                            &self.root.paths,
                            &self.store,
                            &ToolRestorePointPlan::new(
                                self.operation_id,
                                ToolId::GeminiCli,
                                format!("gemini_cli.fixture_{index}"),
                                ToolRestorePointKind::ToolFirstWrite,
                            ),
                            &self.target_list[index],
                            &backup_guard,
                        )?;
                    }
                    BackupService::capture_tool_file_under_lock(
                        &self.database,
                        &self.root.paths,
                        &self.store,
                        &ToolRestorePointPlan::new(
                            self.operation_id,
                            ToolId::GeminiCli,
                            format!("gemini_cli.fixture_{index}"),
                            ToolRestorePointKind::OperationRollback,
                        ),
                        &self.target_list[index],
                        &backup_guard,
                    )?;
                }
                self.database
                    .set_config_pending_phase(self.operation_id, "prepared")?;
                self.database
                    .set_config_pending_phase(self.operation_id, "publishing")
            },
            |index, hash| {
                self.database.mark_config_file_published(
                    self.operation_id,
                    self.target_list[index].to_str().unwrap(),
                    hash,
                )
            },
        );
        match outcome {
            Ok(receipt) => {
                self.database
                    .set_config_pending_phase(self.operation_id, "files_published")?;
                self.database.complete_config_pending(
                    self.operation_id,
                    &request_hash,
                    "committed",
                    None,
                )?;
                Ok(receipt)
            }
            Err(failure) => {
                if !self
                    .database
                    .list_pending_config_operations()
                    .unwrap()
                    .is_empty()
                {
                    self.database
                        .mark_config_pending_recovery(self.operation_id, &failure.error)
                        .unwrap();
                }
                Err(failure)
            }
        }
    }

    fn rollback(&self) -> Result<(), CommandError> {
        ToolService::rollback_pending(
            &self.database,
            &self.root.paths,
            &self.store,
            &ConfigRecoveryRequest {
                operation_id: self.operation_id,
                confirm: true,
            },
        )
        .map(|_| ())
    }

    fn assert_encrypted(&self, expected_count: usize) {
        let record_list = {
            let connection = self.database.connection.lock().unwrap();
            let mut statement = connection.prepare("SELECT id,keychain_ref_json,source_path_id FROM backup_records WHERE storage_format='encrypted' ORDER BY id").unwrap();
            statement
                .query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                })
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap()
        };
        assert_eq!(record_list.len(), expected_count);
        for (id, reference_json, path_id) in record_list {
            let envelope = fs::read(
                self.root
                    .paths
                    .encrypted_backup_path(Uuid::parse_str(&id).unwrap()),
            )
            .unwrap();
            assert!(envelope.starts_with(b"ADBK"));
            let restored = decrypt_with_keychain(
                &self.store,
                &serde_json::from_str(&reference_json).unwrap(),
                &envelope,
            )
            .unwrap();
            assert_eq!(
                restored.normalized_path,
                filesystem::normalized_existing_file_path(
                    &self.target_list[if path_id.ends_with('0') { 0 } else { 1 }]
                )
                .unwrap()
            );
            assert!(
                !envelope
                    .windows(b"group-old-secret".len())
                    .any(|part| part == b"group-old-secret")
            );
        }
        for path in [
            self.root.paths.database_path.clone(),
            self.root.paths.config_dir.join("config.db-wal"),
        ] {
            if let Ok(content) = fs::read(path) {
                for secret in [KEY.as_bytes(), b"group-old-secret"] {
                    assert!(!content.windows(secret.len()).any(|part| part == secret));
                }
            }
        }
    }
}

struct HookReset;
impl Drop for HookReset {
    fn drop(&mut self) {
        FILE_PUBLISH_HOOK.with_borrow_mut(|hook| *hook = None);
    }
}

fn change_environment_on_stage(
    fixture: &Fixture,
    replacement_limit: usize,
    change_secret: bool,
) -> (HookReset, Arc<AtomicUsize>) {
    let temporary = fixture.temporary_path(0);
    let companion_temporary = fixture.temporary_path(1);
    let target = fixture.target_list[0].clone();
    let count = Arc::new(AtomicUsize::new(0));
    let observed = count.clone();
    FILE_PUBLISH_HOOK.with_borrow_mut(|hook| {
        *hook = Some(Box::new(move |boundary| {
            if boundary == FilePublishBoundary::TemporarySynced
                && temporary.exists()
                && !companion_temporary.exists()
            {
                let index = observed.fetch_add(1, Ordering::SeqCst);
                if index < replacement_limit {
                    let mut changed = String::from_utf8(ENV_BEFORE.to_vec()).unwrap();
                    if change_secret {
                        changed = changed.replace("group-old-secret", "external-native-key");
                    }
                    changed.push_str(&format!("EXTERNAL_NOTE=revision-{index}\r\n"));
                    fs::write(&target, changed).unwrap();
                }
            }
            Ok(())
        }))
    });
    (HookReset, count)
}

#[test]
fn group_rebases_all_files_together_and_retains_original_first_restore_points() {
    let fixture = Fixture::new();
    let (reset, count) = change_environment_on_stage(&fixture, 1, false);
    let receipt = fixture.execute().unwrap();
    drop(reset);
    assert_eq!(receipt.attempt_count, 2);
    assert_eq!(count.load(Ordering::SeqCst), 2);
    let environment = fs::read_to_string(&fixture.target_list[0]).unwrap();
    assert!(environment.contains(KEY));
    assert!(environment.contains("EXTERNAL_NOTE=revision-0"));
    fixture.assert_encrypted(6);
    let connection = fixture.database.connection.lock().unwrap();
    let cursor: String = connection
        .query_row(
            "SELECT cursor_json FROM operations WHERE operation_id=?1",
            [fixture.operation_id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    let cursor: serde_json::Value = serde_json::from_str(&cursor).unwrap();
    assert_eq!(cursor["publicationAttempt"], 2);
    assert_eq!(
        cursor["targetState"]["fileHashList"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let first_list = connection.prepare("SELECT id,keychain_ref_json,source_path_id FROM backup_records WHERE backup_type='tool_first_write'").unwrap()
        .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?))).unwrap().collect::<Result<Vec<_>, _>>().unwrap();
    drop(connection);
    assert_eq!(first_list.len(), 2);
    for (id, reference_json, path_id) in first_list {
        let envelope = fs::read(
            fixture
                .root
                .paths
                .encrypted_backup_path(Uuid::parse_str(&id).unwrap()),
        )
        .unwrap();
        let restored = decrypt_with_keychain(
            &fixture.store,
            &serde_json::from_str(&reference_json).unwrap(),
            &envelope,
        )
        .unwrap();
        assert_eq!(
            restored.content.bytes(),
            if path_id.ends_with('0') {
                ENV_BEFORE
            } else {
                AUTH_BEFORE
            }
        );
    }
}

#[test]
fn group_refuses_changed_secret_instead_of_merging_redacted_equal_values() {
    let fixture = Fixture::new();
    let (reset, count) = change_environment_on_stage(&fixture, 1, true);
    let failure = fixture.execute().unwrap_err();
    drop(reset);
    assert!(matches!(failure.error.code, ErrorCode::Conflict));
    assert!(failure.published_index_list.is_empty());
    assert_eq!(count.load(Ordering::SeqCst), 1);
    assert!(
        !serde_json::to_string(&failure.error)
            .unwrap()
            .contains("external-native-key")
    );
    assert_eq!(fs::read(&fixture.target_list[1]).unwrap(), AUTH_BEFORE);
    assert!(
        fs::read_to_string(&fixture.target_list[0])
            .unwrap()
            .contains("external-native-key")
    );
    assert!(matches!(
        fixture.rollback().unwrap_err().code,
        ErrorCode::ExternalModified
    ));
}

#[test]
fn group_stops_after_three_generations_without_replacing_external_content() {
    let fixture = Fixture::new();
    let (reset, count) = change_environment_on_stage(&fixture, 3, false);
    let failure = fixture.execute().unwrap_err();
    drop(reset);
    assert!(matches!(failure.error.code, ErrorCode::ExternalModified));
    assert!(failure.published_index_list.is_empty());
    assert_eq!(count.load(Ordering::SeqCst), 3);
    assert!(
        fs::read_to_string(&fixture.target_list[0])
            .unwrap()
            .contains("EXTERNAL_NOTE=revision-2")
    );
    assert_eq!(fs::read(&fixture.target_list[1]).unwrap(), AUTH_BEFORE);
    fixture.assert_encrypted(8);
}

#[test]
fn group_keeps_tampered_staging_and_never_retries_or_publishes_it() {
    let fixture = Fixture::new();
    let first_temporary = fixture.temporary_path(0);
    let second_temporary = fixture.temporary_path(1);
    FILE_PUBLISH_HOOK.with_borrow_mut(|hook| {
        *hook = Some(Box::new(move |boundary| {
            if boundary == FilePublishBoundary::TemporarySynced && second_temporary.exists() {
                fs::write(&first_temporary, b"unowned-staging-content").unwrap();
            }
            Ok(())
        }))
    });
    let reset = HookReset;
    let failure = fixture.execute().unwrap_err();
    drop(reset);
    assert!(failure.published_index_list.is_empty());
    assert!(matches!(failure.error.code, ErrorCode::ExternalModified));
    assert_eq!(fs::read(&fixture.target_list[0]).unwrap(), ENV_BEFORE);
    assert_eq!(fs::read(&fixture.target_list[1]).unwrap(), AUTH_BEFORE);
    assert_eq!(
        fs::read(fixture.temporary_path(0)).unwrap(),
        b"unowned-staging-content"
    );
    assert!(fixture.rollback().is_err());
    assert_eq!(
        fixture
            .database
            .list_pending_config_operations()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn second_file_receipt_failure_preserves_both_published_facts_for_rollback() {
    let fixture = Fixture::new();
    fixture.database.connection.lock().unwrap().execute_batch(
        "CREATE TRIGGER fail_second_receipt BEFORE UPDATE OF phase ON pending_operation_files WHEN NEW.phase='published' AND NEW.file_path LIKE '%settings.json' BEGIN SELECT RAISE(ABORT,'fixture receipt failure'); END;"
    ).unwrap();
    let failure = fixture.execute().unwrap_err();
    assert_eq!(failure.published_index_list, vec![0, 1]);
    assert!(failure.uncertain_index.is_none());
    assert!(
        fs::read_to_string(&fixture.target_list[0])
            .unwrap()
            .contains(KEY)
    );
    assert_ne!(fs::read(&fixture.target_list[1]).unwrap(), AUTH_BEFORE);
    fixture
        .database
        .connection
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER fail_second_receipt")
        .unwrap();
    fixture.rollback().unwrap();
    assert_eq!(fs::read(&fixture.target_list[0]).unwrap(), ENV_BEFORE);
    assert_eq!(fs::read(&fixture.target_list[1]).unwrap(), AUTH_BEFORE);
}

#[test]
fn unchanged_target_is_verified_but_not_counted_as_an_actual_publication() {
    let mut fixture = Fixture::new();
    let projected = fixture.project(0, ENV_BEFORE).unwrap();
    fs::write(&fixture.target_list[0], projected.bytes()).unwrap();
    fixture.expected_hash_list[0] = filesystem::sha256_bytes(projected.bytes());
    let receipt = fixture.execute().unwrap();
    assert_eq!(receipt.published_index_list, vec![1]);
    assert!(!receipt.file_list[0].has_change());
    fixture.assert_encrypted(2);
}

#[test]
fn all_unchanged_targets_complete_without_staging_or_new_restore_points() {
    let mut fixture = Fixture::new();
    for (index, before) in [ENV_BEFORE, AUTH_BEFORE].into_iter().enumerate() {
        let projected = fixture.project(index, before).unwrap();
        fs::write(&fixture.target_list[index], projected.bytes()).unwrap();
        fixture.expected_hash_list[index] = filesystem::sha256_bytes(projected.bytes());
    }
    let receipt = fixture.execute().unwrap();
    assert!(receipt.published_index_list.is_empty());
    assert!(
        receipt
            .file_list
            .iter()
            .all(|generation| !generation.has_change())
    );
    fixture.assert_encrypted(0);
    assert!(!fixture.temporary_path(0).exists());
    assert!(!fixture.temporary_path(1).exists());
}

#[test]
fn stale_companion_hash_or_missing_companion_is_rejected_before_registering_or_staging() {
    let mut fixture = Fixture::new();
    fixture.expected_hash_list[1] = "0".repeat(64);
    assert!(matches!(
        fixture.execute().unwrap_err().error.code,
        ErrorCode::ExternalModified
    ));
    assert!(
        fixture
            .database
            .list_pending_config_operations()
            .unwrap()
            .is_empty()
    );
    assert!(!fixture.temporary_path(0).exists());
    fixture.assert_encrypted(0);
    fs::remove_file(&fixture.target_list[1]).unwrap();
    assert!(matches!(
        fixture.execute().unwrap_err().error.code,
        ErrorCode::NotFound
    ));
    assert_eq!(fs::read(&fixture.target_list[0]).unwrap(), ENV_BEFORE);
    assert!(
        fixture
            .database
            .list_pending_config_operations()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn duplicate_targets_and_mismatched_target_locks_never_invoke_checkpoint() {
    let fixture = Fixture::new();
    let target_lock =
        TargetLock::acquire_for_path(&fixture.root.paths.lock_dir, &fixture.target_list[0])
            .unwrap();
    for second_path in [&fixture.target_list[0], &fixture.target_list[1]] {
        let mut first_project = |original: &[u8]| fixture.project(0, original);
        let mut second_project = |original: &[u8]| fixture.project(0, original);
        let mut target_list = [
            ConfigProjectionTarget {
                path: &fixture.target_list[0],
                config_format: &fixture.contract_list[0].config_format,
                managed_fields: &fixture.contract_list[0].managed_fields,
                target_lock: &target_lock,
                expected_hash: Some(&fixture.expected_hash_list[0]),
                merge: &mut first_project,
            },
            ConfigProjectionTarget {
                path: second_path,
                config_format: &fixture.contract_list[0].config_format,
                managed_fields: &fixture.contract_list[0].managed_fields,
                target_lock: &target_lock,
                expected_hash: Some(&fixture.expected_hash_list[0]),
                merge: &mut second_project,
            },
        ];
        let failure = publish_config_projection_group(
            fixture.operation_id,
            &mut target_list,
            |_, _| panic!("无效目标不应登记检查点"),
            |_, _| panic!("无效目标不应发布"),
        )
        .unwrap_err();
        assert!(matches!(failure.error.code, ErrorCode::PathConflict));
        assert!(failure.published_index_list.is_empty());
    }
}

fn interrupt_after_both_publications(fixture: &Fixture) {
    let authentication = fixture.target_list[1].clone();
    FILE_PUBLISH_HOOK.with_borrow_mut(|hook| {
        *hook = Some(Box::new(move |boundary| {
            if boundary == FilePublishBoundary::Published
                && fs::read(&authentication).unwrap() != AUTH_BEFORE
            {
                return Err(CommandError::internal("隔离：两个原生文件发布后中断"));
            }
            Ok(())
        }))
    });
    let reset = HookReset;
    let failure = fixture.execute().unwrap_err();
    drop(reset);
    assert_eq!(failure.published_index_list, vec![0, 1]);
}

#[test]
fn interrupted_rollback_preparation_reuses_only_verified_original_staging() {
    let fixture = Fixture::new();
    interrupt_after_both_publications(&fixture);
    let first_temporary = fixture.temporary_path(0);
    FILE_PUBLISH_HOOK.with_borrow_mut(|hook| {
        *hook = Some(Box::new(move |boundary| {
            if boundary == FilePublishBoundary::TemporarySynced && first_temporary.exists() {
                return Err(CommandError::internal("隔离：回滚准备中断"));
            }
            Ok(())
        }))
    });
    let reset = HookReset;
    assert!(fixture.rollback().is_err());
    drop(reset);
    assert_ne!(fs::read(&fixture.target_list[0]).unwrap(), ENV_BEFORE);
    assert_ne!(fs::read(&fixture.target_list[1]).unwrap(), AUTH_BEFORE);
    assert_eq!(fs::read(fixture.temporary_path(0)).unwrap(), ENV_BEFORE);
    fixture.rollback().unwrap();
    assert_eq!(fs::read(&fixture.target_list[0]).unwrap(), ENV_BEFORE);
    assert_eq!(fs::read(&fixture.target_list[1]).unwrap(), AUTH_BEFORE);
}

#[test]
fn interrupted_partial_rollback_resumes_remaining_prepared_original_file() {
    let fixture = Fixture::new();
    interrupt_after_both_publications(&fixture);
    let target = fixture.target_list[0].clone();
    FILE_PUBLISH_HOOK.with_borrow_mut(|hook| {
        *hook = Some(Box::new(move |boundary| {
            if boundary == FilePublishBoundary::Published
                && fs::read(&target).unwrap() == ENV_BEFORE
            {
                return Err(CommandError::internal("隔离：首个文件回滚发布后中断"));
            }
            Ok(())
        }))
    });
    let reset = HookReset;
    assert!(fixture.rollback().is_err());
    drop(reset);
    assert_eq!(fs::read(&fixture.target_list[0]).unwrap(), ENV_BEFORE);
    assert_ne!(fs::read(&fixture.target_list[1]).unwrap(), AUTH_BEFORE);
    assert_eq!(fs::read(fixture.temporary_path(1)).unwrap(), AUTH_BEFORE);
    fixture.rollback().unwrap();
    assert_eq!(fs::read(&fixture.target_list[1]).unwrap(), AUTH_BEFORE);
    assert!(!fixture.temporary_path(1).exists());
}

#[test]
fn rollback_does_not_replace_external_changes_after_partial_publication() {
    let fixture = Fixture::new();
    interrupt_after_both_publications(&fixture);
    fs::write(&fixture.target_list[1], b"external-authentication-file").unwrap();
    let primary = fs::read(&fixture.target_list[0]).unwrap();
    assert!(matches!(
        fixture.rollback().unwrap_err().code,
        ErrorCode::ExternalModified
    ));
    assert_eq!(fs::read(&fixture.target_list[0]).unwrap(), primary);
    assert_eq!(
        fs::read(&fixture.target_list[1]).unwrap(),
        b"external-authentication-file"
    );
    assert_eq!(
        fixture
            .database
            .list_pending_config_operations()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn group_rebase_rejects_incomplete_or_published_sets_and_rolls_back_failed_sql_updates() {
    let fixture = Fixture::new();
    let temporary = fixture.temporary_path(1);
    FILE_PUBLISH_HOOK.with_borrow_mut(|hook| {
        *hook = Some(Box::new(move |boundary| {
            if boundary == FilePublishBoundary::TemporarySynced && temporary.exists() {
                return Err(CommandError::internal("隔离：保留全组准备检查点"));
            }
            Ok(())
        }))
    });
    let reset = HookReset;
    assert!(fixture.execute().is_err());
    drop(reset);
    let generation_list = {
        let connection = fixture.database.connection.lock().unwrap();
        let mut statement = connection.prepare("SELECT file_path,before_hash,after_hash FROM pending_operation_files WHERE operation_id=?1 ORDER BY file_path").unwrap();
        statement
            .query_map([fixture.operation_id.to_string()], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
    };
    for (file_path, before, after) in &generation_list {
        FilePublishPlan::new(
            std::path::Path::new(file_path),
            Some(before),
            after,
            fixture.operation_id,
        )
        .unwrap()
        .cleanup_staged()
        .unwrap();
    }
    fixture
        .database
        .transaction(|transaction| {
            transaction.execute(
                "UPDATE pending_operations SET phase='publishing' WHERE operation_id=?1",
                [fixture.operation_id.to_string()],
            )?;
            transaction.execute(
                "UPDATE operations SET phase='publishing',status='running' WHERE operation_id=?1",
                [fixture.operation_id.to_string()],
            )?;
            Ok(())
        })
        .unwrap();
    let rebase_list = generation_list
        .iter()
        .map(|(file_path, before_hash, after_hash)| ConfigFileRebase {
            file_path,
            before_hash,
            after_hash,
        })
        .collect::<Vec<_>>();
    let pending_state = || -> (String, String, String) {
        fixture.database.connection.lock().unwrap().query_row(
            "SELECT (SELECT json_group_array(json_object('filePath',file_path,'before',before_hash,'after',after_hash,'rollback',rollback_backup_id,'plans',backup_plan_json)) FROM (SELECT file_path,before_hash,after_hash,rollback_backup_id,backup_plan_json FROM pending_operation_files WHERE operation_id=?1 ORDER BY file_path)),o.cursor_json,p.phase FROM pending_operations p JOIN operations o ON o.operation_id=p.operation_id WHERE p.operation_id=?1",
            [fixture.operation_id.to_string()], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?))).unwrap()
    };
    let before = pending_state();
    assert!(matches!(
        fixture
            .database
            .rebase_config_pending_files(fixture.operation_id, 2, &rebase_list[..1])
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    ));
    let duplicate_list = [&rebase_list[0], &rebase_list[0]].map(|file| ConfigFileRebase {
        file_path: file.file_path,
        before_hash: file.before_hash,
        after_hash: file.after_hash,
    });
    assert!(matches!(
        fixture
            .database
            .rebase_config_pending_files(fixture.operation_id, 2, &duplicate_list)
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    ));
    assert!(matches!(
        fixture
            .database
            .rebase_config_pending_files(fixture.operation_id, 3, &rebase_list)
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    ));
    assert_eq!(pending_state(), before);
    fixture.database.connection.lock().unwrap().execute("UPDATE pending_operation_files SET phase='published' WHERE operation_id=?1 AND file_path=?2", rusqlite::params![fixture.operation_id.to_string(), rebase_list[0].file_path]).unwrap();
    assert!(matches!(
        fixture
            .database
            .rebase_config_pending_files(fixture.operation_id, 2, &rebase_list)
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    ));
    fixture
        .database
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE pending_operation_files SET phase='planned' WHERE operation_id=?1",
            [fixture.operation_id.to_string()],
        )
        .unwrap();
    fixture.database.connection.lock().unwrap().execute_batch("CREATE TRIGGER fail_second_rebase BEFORE UPDATE OF before_hash ON pending_operation_files WHEN NEW.file_path LIKE '%settings.json' BEGIN SELECT RAISE(ABORT,'fixture rebase failure'); END;").unwrap();
    assert!(
        fixture
            .database
            .rebase_config_pending_files(fixture.operation_id, 2, &rebase_list)
            .is_err()
    );
    assert_eq!(
        pending_state(),
        before,
        "第二文件SQL失败必须撤回第一文件检查点更新"
    );
    fixture
        .database
        .connection
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER fail_second_rebase")
        .unwrap();
    fixture
        .database
        .rebase_config_pending_files(fixture.operation_id, 2, &rebase_list)
        .unwrap();
    let after = pending_state();
    assert_eq!(after.2, "preparing");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&after.1).unwrap()["publicationAttempt"],
        2
    );
    assert!(
        serde_json::from_str::<serde_json::Value>(&after.0)
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .all(|file| file["rollback"].is_null() && file["plans"] == "[]")
    );
    fixture.assert_encrypted(4);
}

#[test]
fn group_stages_both_formats_before_first_publication_and_encrypts_each_restore_point() {
    let fixture = Fixture::new();
    let temporary_list = [fixture.temporary_path(0), fixture.temporary_path(1)];
    let target_list = fixture.target_list.clone();
    let observed_count = Arc::new(AtomicUsize::new(0));
    let count = observed_count.clone();
    FILE_PUBLISH_HOOK.with_borrow_mut(|hook| {
        *hook = Some(Box::new(move |boundary| {
            if boundary == FilePublishBoundary::BeforePublish && temporary_list[0].exists() {
                assert!(
                    temporary_list[1].exists(),
                    "第一个文件发布前必须已经准备第二个文件"
                );
                assert_eq!(fs::read(&target_list[0]).unwrap(), ENV_BEFORE);
                assert_eq!(fs::read(&target_list[1]).unwrap(), AUTH_BEFORE);
                count.fetch_add(1, Ordering::SeqCst);
            }
            Ok(())
        }))
    });
    let reset = HookReset;
    let receipt = fixture.execute().unwrap();
    drop(reset);
    assert_eq!(receipt.attempt_count, 1);
    assert_eq!(receipt.published_index_list, vec![0, 1]);
    assert_eq!(receipt.file_list.len(), 2);
    assert_eq!(observed_count.load(Ordering::SeqCst), 1);
    assert!(
        fs::read_to_string(&fixture.target_list[0])
            .unwrap()
            .contains(KEY)
    );
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&fs::read(&fixture.target_list[1]).unwrap())
            .unwrap()["unknown"],
        1
    );
    fixture.assert_encrypted(4);
    assert!(
        fixture
            .database
            .list_pending_config_operations()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn second_file_preparation_failure_keeps_both_targets_and_rollback_cleans_verified_staging() {
    let fixture = Fixture::new();
    let temporary = fixture.temporary_path(1);
    FILE_PUBLISH_HOOK.with_borrow_mut(|hook| {
        *hook = Some(Box::new(move |boundary| {
            if boundary == FilePublishBoundary::TemporarySynced && temporary.exists() {
                return Err(CommandError::internal("隔离：第二文件准备失败"));
            }
            Ok(())
        }))
    });
    let reset = HookReset;
    let failure = fixture.execute().unwrap_err();
    drop(reset);
    assert!(failure.published_index_list.is_empty());
    assert!(failure.uncertain_index.is_none());
    assert_eq!(fs::read(&fixture.target_list[0]).unwrap(), ENV_BEFORE);
    assert_eq!(fs::read(&fixture.target_list[1]).unwrap(), AUTH_BEFORE);
    fixture.rollback().unwrap();
    fixture.rollback().unwrap();
    assert!(!fixture.temporary_path(0).exists());
    assert!(!fixture.temporary_path(1).exists());
    fixture.assert_encrypted(4);
}

#[test]
fn partial_publication_is_not_retried_and_reopened_database_restores_both_targets() {
    let fixture = Fixture::new();
    let target = fixture.target_list[0].clone();
    FILE_PUBLISH_HOOK.with_borrow_mut(|hook| {
        *hook = Some(Box::new(move |boundary| {
            if boundary == FilePublishBoundary::Published
                && fs::read_to_string(&target).unwrap().contains(KEY)
            {
                return Err(CommandError::internal("隔离：第一个原生文件已发布后中断"));
            }
            Ok(())
        }))
    });
    let reset = HookReset;
    let failure = fixture.execute().unwrap_err();
    drop(reset);
    assert_eq!(failure.published_index_list, vec![0]);
    assert!(failure.uncertain_index.is_none());
    assert_eq!(fs::read(&fixture.target_list[1]).unwrap(), AUTH_BEFORE);
    let Fixture {
        root,
        database,
        store,
        operation_id,
        target_list,
        contract_list,
        expected_hash_list,
    } = fixture;
    drop(database);
    let fixture = Fixture {
        database: Arc::new(Database::open(&root.paths).unwrap()),
        root,
        store,
        operation_id,
        target_list,
        contract_list,
        expected_hash_list,
    };
    fixture.rollback().unwrap();
    assert_eq!(fs::read(&fixture.target_list[0]).unwrap(), ENV_BEFORE);
    assert_eq!(fs::read(&fixture.target_list[1]).unwrap(), AUTH_BEFORE);
    assert!(!fixture.temporary_path(1).exists());
}
