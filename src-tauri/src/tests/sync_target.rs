use super::*;
use crate::{
    application::{credential_input::CredentialInputStore, sync_target_service::SyncTargetService},
    domain::{credential::*, sync_target::*},
};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

#[derive(Default)]
struct SyncTestStore {
    value_map: Mutex<HashMap<String, Vec<u8>>>,
    set_mode: AtomicU8,
    fail_delete: AtomicBool,
}
impl CredentialStore for SyncTestStore {
    fn get(&self, reference: &CredentialRef) -> Result<Option<SecretValue>, CommandError> {
        Ok(self
            .value_map
            .lock()
            .unwrap()
            .get(&reference.account)
            .cloned()
            .map(SecretValue::new))
    }
    fn set(&self, reference: &CredentialRef, value: &SecretValue) -> Result<(), CommandError> {
        let mode = self.set_mode.load(Ordering::SeqCst);
        if mode != 1 {
            self.value_map.lock().unwrap().insert(
                reference.account.clone(),
                if mode == 3 {
                    b"wrong".to_vec()
                } else {
                    value.bytes().to_vec()
                },
            );
        }
        if mode == 1 || mode == 2 {
            return Err(CommandError::new(
                ErrorCode::KeychainUnavailable,
                "测试密钥链不可用",
            ));
        }
        Ok(())
    }
    fn delete(&self, reference: &CredentialRef) -> Result<(), CommandError> {
        if self.fail_delete.load(Ordering::SeqCst) {
            return Err(CommandError::new(
                ErrorCode::KeychainUnavailable,
                "测试清理失败",
            ));
        }
        self.value_map.lock().unwrap().remove(&reference.account);
        Ok(())
    }
}

fn write_request() -> SyncTargetWriteRequest {
    SyncTargetWriteRequest {
        operation_id: Uuid::new_v4(),
        target_id: Uuid::new_v4(),
        expected_revision: 0,
        name: "工作配置".into(),
        config: SyncTargetConfig::Webdav {
            endpoint_url: "https://dav.example.com/agent-dock/".into(),
            auth: WebdavAuth::Basic,
            username: "account".into(),
        },
        confirm: true,
    }
}
fn secret_request(
    input: &CredentialInputStore,
    target: &SyncTargetView,
    value: &[u8],
) -> SyncCredentialUpdateRequest {
    let binding = SyncCredentialInputRequest {
        target_id: target.target_id,
        expected_revision: target.revision,
        slot: "password".into(),
    };
    let handle = input.prepare_sync(binding).unwrap();
    input.upload(handle, value).unwrap();
    SyncCredentialUpdateRequest {
        operation_id: Uuid::new_v4(),
        target_id: target.target_id,
        expected_revision: target.revision,
        change_list: vec![CredentialEdit::Set {
            kind: CredentialKind::ApiKey,
            slot: "password".into(),
            input_handle: handle,
        }],
        confirm: true,
    }
}

#[test]
fn sync_target_crud_uses_settings_cas_and_replays_after_reopen() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = SyncTestStore::default();
    let mut request = write_request();
    let target = SyncTargetService::save(&database, &request).unwrap();
    assert_eq!(target.revision, 1);
    assert_eq!(
        SyncTargetService::save(&database, &request)
            .unwrap()
            .revision,
        1
    );
    request.name = "changed".into();
    assert!(matches!(
        SyncTargetService::save(&database, &request)
            .unwrap_err()
            .code,
        ErrorCode::OperationIdConflict
    ));
    request.operation_id = Uuid::new_v4();
    assert!(matches!(
        SyncTargetService::save(&database, &request)
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    ));
    request.expected_revision = 1;
    let saved = SyncTargetService::save(&database, &request).unwrap();
    assert_eq!(saved.revision, 2);
    assert_eq!(database.settings().unwrap().revision, 0);
    let delete = SyncTargetDeleteRequest {
        operation_id: Uuid::new_v4(),
        target_id: target.target_id,
        expected_revision: 1,
        confirm: true,
    };
    assert!(SyncTargetService::delete(&database, &store, &delete).is_err());
    let delete = SyncTargetDeleteRequest {
        expected_revision: 2,
        ..delete
    };
    SyncTargetService::delete(&database, &store, &delete).unwrap();
    assert!(SyncTargetService::list(&database).unwrap().is_empty());
    drop(database);
    let reopened = Database::open(&root.paths).unwrap();
    assert_eq!(
        SyncTargetService::delete(&reopened, &store, &delete)
            .unwrap()
            .revision,
        3
    );
}

#[test]
fn sync_target_rejects_secret_urls_private_literals_and_undeclared_fields() {
    let valid = write_request();
    valid.config.validate().unwrap();
    for endpoint in [
        "http://dav.example.com/",
        "https://user:pass@dav.example.com/",
        "https://dav.example.com/?token=x",
        "https://dav.example.com/#secret",
        "https://127.1/",
        "https://10.0.0.1/",
        "https://100.64.0.1/",
        "https://169.254.169.254/",
        "https://192.0.2.1/",
        "https://[::1]/",
        "https://[::ffff:8.8.8.8]/",
        "https://[2001:db8::1]/",
        "https://host.local/",
        "https://localhost./",
        "https://printer/",
        "https://dav.example.com/path",
    ] {
        let config = SyncTargetConfig::Webdav {
            endpoint_url: endpoint.into(),
            auth: WebdavAuth::None,
            username: String::new(),
        };
        assert!(config.validate().is_err(), "{endpoint}");
    }
    for endpoint in ["https://8.8.8.8/", "https://[2606:4700:4700::1111]/"] {
        SyncTargetConfig::Webdav {
            endpoint_url: endpoint.into(),
            auth: WebdavAuth::None,
            username: String::new(),
        }
        .validate()
        .unwrap();
    }
    let mut json = serde_json::to_value(valid).unwrap();
    json["config"]["password"] = serde_json::json!("never-accept");
    assert!(serde_json::from_value::<SyncTargetWriteRequest>(json).is_err());
    let config = SyncTargetConfig::S3 {
        endpoint_url: "https://s3.example.com/".into(),
        region: "us-east-1".into(),
        bucket: "dock-config".into(),
        prefix: "agent-dock/".into(),
        access_key_id: "account-id".into(),
        force_path_style: true,
    };
    config.validate().unwrap();
    let mut json = serde_json::to_value(config).unwrap();
    json["prefix"] = serde_json::json!("../escape");
    assert!(
        serde_json::from_value::<SyncTargetConfig>(json)
            .unwrap()
            .validate()
            .is_err()
    );
}

#[test]
fn sync_secrets_roll_forward_stay_out_of_json_and_require_clear_before_identity_change() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = SyncTestStore::default();
    let input = CredentialInputStore::default();
    let mut request = write_request();
    let target = SyncTargetService::save(&database, &request).unwrap();
    let secret = secret_request(&input, &target, b"private-sync-password-123");
    // 部分密钥链实现写成功后仍报错，最终以回读结果为准。
    store.set_mode.store(2, Ordering::SeqCst);
    let saved =
        SyncTargetService::update_credential(&database, &store, &input, secret.clone()).unwrap();
    assert_eq!(saved.revision, 2);
    assert_eq!(
        SyncTargetService::update_credential(&database, &store, &input, secret)
            .unwrap()
            .revision,
        2
    );
    let target = SyncTargetService::list(&database).unwrap().remove(0);
    assert_eq!(target.configured_slot_list, vec!["password"]);
    assert!(
        SyncTargetService::status(&database, &store, target.target_id)
            .unwrap()
            .slot_list[0]
            .readable
    );
    let connection = database.connection.lock().unwrap();
    for sql in [
        "SELECT value_json FROM settings",
        "SELECT cursor_json FROM operations",
    ] {
        let mut statement = connection.prepare(sql).unwrap();
        for value in statement
            .query_map([], |row| row.get::<_, String>(0))
            .unwrap()
        {
            assert!(!value.unwrap().contains("private-sync-password-123"));
        }
    }
    drop(connection);
    request.operation_id = Uuid::new_v4();
    request.expected_revision = 2;
    request.config = SyncTargetConfig::Webdav {
        endpoint_url: "https://other.example.com/".into(),
        auth: WebdavAuth::Basic,
        username: "account".into(),
    };
    assert!(matches!(
        SyncTargetService::save(&database, &request)
            .unwrap_err()
            .code,
        ErrorCode::CredentialConflict
    ));
    let clear = SyncCredentialUpdateRequest {
        operation_id: Uuid::new_v4(),
        target_id: target.target_id,
        expected_revision: 2,
        change_list: vec![CredentialEdit::Clear {
            kind: CredentialKind::ApiKey,
            slot: "password".into(),
        }],
        confirm: true,
    };
    SyncTargetService::update_credential(&database, &store, &input, clear).unwrap();
    assert!(store.value_map.lock().unwrap().is_empty());
    request.expected_revision = 3;
    SyncTargetService::save(&database, &request).unwrap();
}

#[test]
fn sync_readback_mismatch_preserves_old_credentials_and_recovery_cleans_staged_value() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = SyncTestStore::default();
    let input = CredentialInputStore::default();
    let target = SyncTargetService::save(&database, &write_request()).unwrap();
    SyncTargetService::update_credential(
        &database,
        &store,
        &input,
        secret_request(&input, &target, b"old-secret"),
    )
    .unwrap();
    let target = SyncTargetService::list(&database).unwrap().remove(0);
    store.set_mode.store(3, Ordering::SeqCst);
    let request = secret_request(&input, &target, b"new-secret");
    assert!(matches!(
        SyncTargetService::update_credential(&database, &store, &input, request.clone())
            .unwrap_err()
            .code,
        ErrorCode::KeychainUnavailable
    ));
    assert!(database.sync_target_pending(target.target_id).unwrap());
    assert_eq!(database.sync_target_record(target.target_id).unwrap().1, 2);
    assert_eq!(
        SyncTargetService::recover(&database, &store)
            .unwrap()
            .pending_count,
        0
    );
    let (record, _) = database.sync_target_record(target.target_id).unwrap();
    assert_eq!(
        store
            .get(&record.credential_ref_list[0].reference)
            .unwrap()
            .unwrap()
            .bytes(),
        b"old-secret"
    );
    assert_eq!(store.value_map.lock().unwrap().len(), 1);
    assert!(matches!(
        SyncTargetService::update_credential(&database, &store, &input, request)
            .unwrap_err()
            .code,
        ErrorCode::CredentialConflict
    ));
}

#[test]
fn sync_credential_commit_failure_and_restart_resume_registered_plan() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = SyncTestStore::default();
    let input = CredentialInputStore::default();
    let target = SyncTargetService::save(&database, &write_request()).unwrap();
    database.connection.lock().unwrap().execute_batch("CREATE TRIGGER fail_sync_commit BEFORE UPDATE ON settings WHEN NEW.key GLOB 'sync.target.*' BEGIN SELECT RAISE(ABORT,'injected'); END;").unwrap();
    let request = secret_request(&input, &target, b"staged-secret");
    assert!(
        SyncTargetService::update_credential(&database, &store, &input, request.clone()).is_err()
    );
    assert!(database.sync_target_pending(target.target_id).unwrap());
    database
        .connection
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER fail_sync_commit;")
        .unwrap();
    drop(database);
    let reopened = Database::open(&root.paths).unwrap();
    assert_eq!(
        SyncTargetService::recover(&reopened, &store)
            .unwrap()
            .completed_count,
        1
    );
    assert_eq!(
        SyncTargetService::update_credential(&reopened, &store, &input, request)
            .unwrap()
            .revision,
        2
    );
}

#[test]
fn sync_delete_cleanup_failure_blocks_recreation_and_can_be_recovered_after_restart() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = SyncTestStore::default();
    let input = CredentialInputStore::default();
    let original = write_request();
    let target = SyncTargetService::save(&database, &original).unwrap();
    SyncTargetService::update_credential(
        &database,
        &store,
        &input,
        secret_request(&input, &target, b"delete-secret"),
    )
    .unwrap();
    store.fail_delete.store(true, Ordering::SeqCst);
    let request = SyncTargetDeleteRequest {
        operation_id: Uuid::new_v4(),
        target_id: target.target_id,
        expected_revision: 2,
        confirm: true,
    };
    assert!(
        SyncTargetService::delete(&database, &store, &request)
            .unwrap()
            .cleanup_required
    );
    assert!(SyncTargetService::list(&database).unwrap().is_empty());
    let recreate = SyncTargetWriteRequest {
        operation_id: Uuid::new_v4(),
        ..original
    };
    assert!(matches!(
        SyncTargetService::save(&database, &recreate)
            .unwrap_err()
            .code,
        ErrorCode::RecoveryRequired
    ));
    drop(database);
    let reopened = Database::open(&root.paths).unwrap();
    assert_eq!(
        SyncTargetService::recover(&reopened, &store)
            .unwrap()
            .pending_count,
        1
    );
    store.fail_delete.store(false, Ordering::SeqCst);
    assert_eq!(
        SyncTargetService::recover(&reopened, &store)
            .unwrap()
            .pending_count,
        0
    );
    assert!(store.value_map.lock().unwrap().is_empty());
    assert!(
        !SyncTargetService::delete(&reopened, &store, &request)
            .unwrap()
            .cleanup_required
    );
}

#[test]
fn sync_inputs_are_bound_to_target_revision_slot_and_owner_kind() {
    let input = CredentialInputStore::default();
    let binding = SyncCredentialInputRequest {
        target_id: Uuid::new_v4(),
        expected_revision: 2,
        slot: "password".into(),
    };
    let handle = input.prepare_sync(binding.clone()).unwrap();
    input.upload(handle, b"secret").unwrap();
    assert!(
        input
            .take_sync(
                handle,
                &SyncCredentialInputRequest {
                    expected_revision: 3,
                    ..binding.clone()
                }
            )
            .is_err()
    );
    assert!(
        input
            .take_sync(
                handle,
                &SyncCredentialInputRequest {
                    slot: "token".into(),
                    ..binding.clone()
                }
            )
            .is_err()
    );
    assert!(
        input
            .take_sync(
                handle,
                &SyncCredentialInputRequest {
                    target_id: Uuid::new_v4(),
                    ..binding.clone()
                }
            )
            .is_err()
    );
    assert!(
        input
            .take(
                handle,
                &CredentialInputRequest {
                    provider_id: binding.target_id,
                    expected_revision: 2,
                    kind: CredentialKind::ApiKey,
                    slot: String::new()
                }
            )
            .is_err()
    );
    assert_eq!(
        input.take_sync(handle, &binding).unwrap().bytes(),
        b"secret"
    );
    assert!(input.take_sync(handle, &binding).is_err());
}

#[test]
fn sync_pending_request_references_block_mutation_and_delete() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let mut request = write_request();
    let target = SyncTargetService::save(&database, &request).unwrap();
    database.connection.lock().unwrap().execute("INSERT INTO operations(operation_id,operation_kind,owner_kind,owner_id,phase,status,recovery_state,created_at,updated_at) VALUES(?1,'sync','sync',?2,'preparing','accepted','pending',1,1)", rusqlite::params![Uuid::new_v4().to_string(),target.target_id.to_string()]).unwrap();
    request.operation_id = Uuid::new_v4();
    request.expected_revision = 1;
    assert!(matches!(
        SyncTargetService::save(&database, &request)
            .unwrap_err()
            .code,
        ErrorCode::OperationInProgress
    ));
    assert!(matches!(
        SyncTargetService::delete(
            &database,
            &SyncTestStore::default(),
            &SyncTargetDeleteRequest {
                operation_id: Uuid::new_v4(),
                target_id: target.target_id,
                expected_revision: 1,
                confirm: true
            }
        )
        .unwrap_err()
        .code,
        ErrorCode::OperationInProgress
    ));
}

#[test]
fn s3_secret_and_session_token_commit_as_one_change_and_duplicate_slot_is_rejected() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = SyncTestStore::default();
    let input = CredentialInputStore::default();
    let mut request = write_request();
    request.config = SyncTargetConfig::S3 {
        endpoint_url: "https://s3.example.com/".into(),
        region: "us-east-1".into(),
        bucket: "agent-dock".into(),
        prefix: "snapshots/".into(),
        access_key_id: "account-id".into(),
        force_path_style: true,
    };
    let target = SyncTargetService::save(&database, &request).unwrap();
    let mut change_list = Vec::new();
    for (slot, kind) in [
        ("secret_access_key", CredentialKind::ApiKey),
        ("session_token", CredentialKind::OauthAccessToken),
    ] {
        let handle = input
            .prepare_sync(SyncCredentialInputRequest {
                target_id: target.target_id,
                expected_revision: 1,
                slot: slot.into(),
            })
            .unwrap();
        input.upload(handle, b"isolated-test-credential").unwrap();
        change_list.push(CredentialEdit::Set {
            kind,
            slot: slot.into(),
            input_handle: handle,
        });
    }
    let mut update = SyncCredentialUpdateRequest {
        operation_id: Uuid::new_v4(),
        target_id: target.target_id,
        expected_revision: 1,
        change_list: vec![change_list[0].clone(), change_list[0].clone()],
        confirm: true,
    };
    assert!(
        SyncTargetService::update_credential(&database, &store, &input, update.clone()).is_err()
    );
    assert!(store.value_map.lock().unwrap().is_empty());
    update.change_list = change_list;
    let saved = SyncTargetService::update_credential(&database, &store, &input, update).unwrap();
    assert_eq!(saved.revision, 2);
    assert_eq!(
        SyncTargetService::status(&database, &store, target.target_id)
            .unwrap()
            .slot_list
            .len(),
        2
    );
    assert_eq!(store.value_map.lock().unwrap().len(), 2);
}

#[test]
fn sync_metadata_and_operation_result_roll_back_together_when_result_cannot_be_saved() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let request = write_request();
    database.connection.lock().unwrap().execute_batch("CREATE TRIGGER fail_sync_result BEFORE INSERT ON operations WHEN NEW.owner_kind='sync' BEGIN SELECT RAISE(ABORT,'injected'); END;").unwrap();
    assert!(SyncTargetService::save(&database, &request).is_err());
    assert!(SyncTargetService::list(&database).unwrap().is_empty());
    database
        .connection
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER fail_sync_result;")
        .unwrap();
    assert_eq!(
        SyncTargetService::save(&database, &request)
            .unwrap()
            .revision,
        1
    );
}

#[test]
fn sync_request_rejects_unregistered_wrong_kind_and_stale_target_before_transport_gate() {
    use crate::domain::sync::*;
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let target = SyncTargetService::save(&database, &write_request()).unwrap();
    let mut request = SyncRequest {
        operation_id: Uuid::new_v4(),
        expected_revision: 1,
        direction: SyncDirection::Push,
        conflict_policy: ConflictPolicy::PreviewOnly,
        target: SyncTarget::Webdav {
            target_id: Uuid::new_v4(),
        },
        snapshot_id: Uuid::new_v4(),
        confirm: true,
    };
    assert!(matches!(
        SyncTargetService::validate_sync_request(&database, &request)
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    ));
    request.target = SyncTarget::S3 {
        target_id: target.target_id,
    };
    assert!(matches!(
        SyncTargetService::validate_sync_request(&database, &request)
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    ));
    request.target = SyncTarget::Webdav {
        target_id: target.target_id,
    };
    request.expected_revision = 0;
    assert!(matches!(
        SyncTargetService::validate_sync_request(&database, &request)
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    ));
    request.expected_revision = 1;
    SyncTargetService::validate_sync_request(&database, &request).unwrap();
}
