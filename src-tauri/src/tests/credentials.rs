use super::provider_verification::{assert_verification, mark_verified};
use super::*;
use crate::domain::credential::*;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Default)]
struct FaultCredentialStore {
    value_map: Mutex<HashMap<String, Vec<u8>>>,
    fail_read: AtomicBool,
    fail_delete: AtomicBool,
    corrupt_write: AtomicBool,
    lose_write_response: AtomicBool,
}

impl CredentialStore for FaultCredentialStore {
    fn get(&self, reference: &CredentialRef) -> Result<Option<SecretValue>, CommandError> {
        if self.fail_read.load(Ordering::SeqCst) {
            return Err(CommandError::new(
                ErrorCode::KeychainUnavailable,
                "测试密钥链被锁定",
            ));
        }
        Ok(self
            .value_map
            .lock()
            .unwrap()
            .get(&reference.account)
            .cloned()
            .map(SecretValue::new))
    }
    fn set(&self, reference: &CredentialRef, secret: &SecretValue) -> Result<(), CommandError> {
        let value = if self.corrupt_write.load(Ordering::SeqCst) {
            b"wrong-value".to_vec()
        } else {
            secret.bytes().to_vec()
        };
        self.value_map
            .lock()
            .unwrap()
            .insert(reference.account.clone(), value);
        if self.lose_write_response.load(Ordering::SeqCst) {
            return Err(CommandError::new(
                ErrorCode::KeychainUnavailable,
                "测试写入响应丢失",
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

fn set_request(
    input_store: &CredentialInputStore,
    provider_id: Uuid,
    revision: u64,
    secret: &[u8],
) -> CredentialUpdateRequest {
    let binding = CredentialInputRequest {
        provider_id,
        expected_revision: revision,
        kind: CredentialKind::ApiKey,
        slot: String::new(),
    };
    let handle = input_store.prepare(binding).expect("申请输入句柄");
    input_store.upload(handle, secret).expect("上传输入");
    CredentialUpdateRequest {
        operation_id: Uuid::new_v4(),
        provider_id,
        expected_revision: revision,
        change_list: vec![CredentialEdit::Set {
            kind: CredentialKind::ApiKey,
            slot: String::new(),
            input_handle: handle,
        }],
        confirm: true,
    }
}

fn new_binding(provider_id: Uuid, kind: CredentialKind) -> CredentialBinding {
    CredentialBinding {
        reference: CredentialRef {
            service: "agent-dock".into(),
            account: format!(
                "provider/{provider_id}/{}/{}",
                kind.as_str(),
                Uuid::new_v4()
            ),
        },
        kind,
        slot: String::new(),
    }
}

#[test]
fn provider_verification_credential_set_rotate_clear_and_replay_follow_reference_commit() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let provider = ProviderService::save(&database, &create_request("凭据核验失效")).unwrap();
    let memory = FaultCredentialStore::default();
    let input_store = CredentialInputStore::default();
    for revision in 0..2 {
        mark_verified(&database, provider.provider_id);
        let request = set_request(
            &input_store,
            provider.provider_id,
            revision,
            b"isolated-key",
        );
        let view =
            CredentialService::update(&database, &memory, &input_store, request.clone()).unwrap();
        assert_eq!(view.revision, revision + 1);
        assert_verification(&database, provider.provider_id, false);
        assert_eq!(memory.value_map.lock().unwrap().len(), 1);
        mark_verified(&database, provider.provider_id);
        CredentialService::update(&database, &memory, &input_store, request).unwrap();
        assert_verification(&database, provider.provider_id, true);
    }
    let mut clear = CredentialUpdateRequest {
        operation_id: Uuid::new_v4(),
        provider_id: provider.provider_id,
        expected_revision: 2,
        change_list: vec![CredentialEdit::Clear {
            kind: CredentialKind::ApiKey,
            slot: String::new(),
        }],
        confirm: true,
    };
    CredentialService::update(&database, &memory, &input_store, clear.clone()).unwrap();
    assert_verification(&database, provider.provider_id, false);
    assert!(memory.value_map.lock().unwrap().is_empty());
    mark_verified(&database, provider.provider_id);
    clear.operation_id = Uuid::new_v4();
    clear.expected_revision = 3;
    CredentialService::update(&database, &memory, &input_store, clear).unwrap();
    assert_verification(&database, provider.provider_id, true);
}

#[test]
fn provider_verification_credential_sql_failure_retains_evidence_until_restart_forward_commit() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let provider = ProviderService::save(&database, &create_request("凭据提交恢复")).unwrap();
    let memory = FaultCredentialStore::default();
    let input_store = CredentialInputStore::default();
    CredentialService::update(
        &database,
        &memory,
        &input_store,
        set_request(&input_store, provider.provider_id, 0, b"old-key"),
    )
    .unwrap();
    let previous_ref_list = database.credential_refs(provider.provider_id).unwrap();
    mark_verified(&database, provider.provider_id);
    database.connection.lock().unwrap().execute_batch("CREATE TRIGGER reject_verification_change BEFORE UPDATE OF verification_state ON providers WHEN NEW.verification_state='unverified' BEGIN SELECT RAISE(ABORT,'isolated qualification failure'); END").unwrap();
    let request = set_request(&input_store, provider.provider_id, 1, b"new-key");
    assert!(CredentialService::update(&database, &memory, &input_store, request).is_err());
    assert_verification(&database, provider.provider_id, true);
    assert_eq!(
        database.credential_refs(provider.provider_id).unwrap(),
        previous_ref_list
    );
    assert_eq!(
        database.credential_revision(provider.provider_id).unwrap(),
        1
    );
    assert!(database.credential_pending(provider.provider_id).unwrap());
    drop(database);
    let database = Database::open(&root.paths).unwrap();
    database
        .connection
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER reject_verification_change")
        .unwrap();
    let recovered = CredentialService::recover(&database, &memory).unwrap();
    assert_eq!(recovered.pending_count, 0);
    assert_verification(&database, provider.provider_id, false);
    assert_eq!(
        database.credential_revision(provider.provider_id).unwrap(),
        2
    );
    assert_ne!(
        database.credential_refs(provider.provider_id).unwrap(),
        previous_ref_list
    );
    assert_eq!(memory.value_map.lock().unwrap().len(), 1);
}

#[test]
fn provider_verification_credential_failed_stage_and_rollback_preserve_old_evidence() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let provider = ProviderService::save(&database, &create_request("凭据暂存失败")).unwrap();
    let memory = FaultCredentialStore::default();
    let input_store = CredentialInputStore::default();
    mark_verified(&database, provider.provider_id);
    memory.corrupt_write.store(true, Ordering::SeqCst);
    assert!(
        CredentialService::update(
            &database,
            &memory,
            &input_store,
            set_request(&input_store, provider.provider_id, 0, b"expected-key")
        )
        .is_err()
    );
    assert_verification(&database, provider.provider_id, true);
    assert_eq!(
        CredentialService::recover(&database, &memory)
            .unwrap()
            .pending_count,
        0
    );
    assert_verification(&database, provider.provider_id, true);
    assert!(
        database
            .credential_refs(provider.provider_id)
            .unwrap()
            .is_empty()
    );
    assert!(memory.value_map.lock().unwrap().is_empty());
}

#[test]
fn provider_verification_credential_cleanup_failure_preserves_invalidation_after_recovery() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let provider = ProviderService::save(&database, &create_request("凭据旧代清理")).unwrap();
    let memory = FaultCredentialStore::default();
    let input_store = CredentialInputStore::default();
    CredentialService::update(
        &database,
        &memory,
        &input_store,
        set_request(&input_store, provider.provider_id, 0, b"old-key"),
    )
    .unwrap();
    mark_verified(&database, provider.provider_id);
    memory.fail_delete.store(true, Ordering::SeqCst);
    let saved = CredentialService::update(
        &database,
        &memory,
        &input_store,
        set_request(&input_store, provider.provider_id, 1, b"new-key"),
    )
    .unwrap();
    assert!(saved.cleanup_required);
    assert_verification(&database, provider.provider_id, false);
    memory.fail_delete.store(false, Ordering::SeqCst);
    assert_eq!(
        CredentialService::recover(&database, &memory)
            .unwrap()
            .pending_count,
        0
    );
    assert_verification(&database, provider.provider_id, false);
}

#[test]
fn provider_verification_credential_legacy_committed_plan_invalidates_evidence_during_cleanup_recovery()
 {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let provider = ProviderService::save(&database, &create_request("旧版本已提交计划")).unwrap();
    let memory = FaultCredentialStore::default();
    let target = new_binding(provider.provider_id, CredentialKind::ApiKey);
    memory
        .set(
            &target.reference,
            &SecretValue::new(b"legacy-new-key".to_vec()),
        )
        .unwrap();
    let plan = CredentialPlan {
        operation_id: Uuid::new_v4(),
        provider_id: provider.provider_id,
        expected_revision: 0,
        delete_owner: false,
        previous_ref_list: Vec::new(),
        target_ref_list: vec![target],
        request_hash: "legacy-commit-fixture".into(),
    };
    database.credential_prepare(&plan).unwrap();
    database.credential_mark_staged(plan.operation_id).unwrap();
    database.credential_commit_refs(&plan).unwrap();
    // 模拟升级前实现遗留的状态：新引用已提交，但旧核验仍有效。
    mark_verified(&database, provider.provider_id);
    drop(database);
    let database = Database::open(&root.paths).unwrap();
    assert_verification(&database, provider.provider_id, true);
    assert_eq!(
        CredentialService::recover(&database, &memory)
            .unwrap()
            .pending_count,
        0
    );
    assert_verification(&database, provider.provider_id, false);
    assert_eq!(
        database.credential_revision(provider.provider_id).unwrap(),
        1
    );
    let recovered: CredentialUpdateView = database
        .credential_replay(plan.operation_id, &plan.request_hash)
        .unwrap()
        .unwrap();
    assert_eq!(recovered.revision, 1);
    mark_verified(&database, provider.provider_id);
    assert_eq!(
        CredentialService::recover(&database, &memory)
            .unwrap()
            .completed_count,
        0
    );
    assert_verification(&database, provider.provider_id, true);
}

#[test]
fn credential_replay_uses_original_result_without_reconsuming_secret() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let provider = ProviderService::save(&database, &create_request("凭据幂等")).unwrap();
    let memory = FaultCredentialStore::default();
    let input_store = CredentialInputStore::default();
    let request = set_request(
        &input_store,
        provider.provider_id,
        provider.revision,
        b"private-fixture-value",
    );
    memory.lose_write_response.store(true, Ordering::SeqCst);
    let first = CredentialService::update(&database, &memory, &input_store, request.clone())
        .expect("响应丢失但回读一致");
    let replay = CredentialService::update(&database, &memory, &input_store, request.clone())
        .expect("重放已完成结果");
    assert_eq!(first.revision, replay.revision);
    assert_eq!(memory.value_map.lock().unwrap().len(), 1);
    let mut conflict = request.clone();
    conflict.confirm = false;
    assert!(CredentialService::update(&database, &memory, &input_store, conflict).is_err());
    let mut conflict = request.clone();
    conflict.expected_revision += 1;
    assert!(matches!(
        CredentialService::update(&database, &memory, &input_store, conflict)
            .unwrap_err()
            .code,
        ErrorCode::OperationIdConflict
    ));
    let cursor: String = database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT cursor_json FROM operations WHERE operation_id=?1",
            [request.operation_id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    assert!(!cursor.contains("private-fixture-value"));
    drop(database);
    let reopened = Database::open(&root.paths).unwrap();
    assert_eq!(
        CredentialService::update(&reopened, &memory, &input_store, request)
            .unwrap()
            .revision,
        first.revision
    );
}

#[test]
fn credential_oauth_group_and_undeclared_header_are_rejected_before_consumption() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let provider = ProviderService::save(&database, &create_request("OAuth 同组")).unwrap();
    let memory = FaultCredentialStore::default();
    let input_store = CredentialInputStore::default();
    let binding = CredentialInputRequest {
        provider_id: provider.provider_id,
        expected_revision: provider.revision,
        kind: CredentialKind::OauthAccessToken,
        slot: String::new(),
    };
    let handle = input_store.prepare(binding.clone()).unwrap();
    input_store.upload(handle, b"access").unwrap();
    let mut request = CredentialUpdateRequest {
        operation_id: Uuid::new_v4(),
        provider_id: provider.provider_id,
        expected_revision: provider.revision,
        change_list: vec![CredentialEdit::Set {
            kind: CredentialKind::OauthAccessToken,
            slot: String::new(),
            input_handle: handle,
        }],
        confirm: true,
    };
    assert!(CredentialService::update(&database, &memory, &input_store, request.clone()).is_err());
    assert_eq!(
        input_store.take(handle, &binding).unwrap().bytes(),
        b"access"
    );
    request.change_list = vec![CredentialEdit::Clear {
        kind: CredentialKind::CustomHeader,
        slot: "Authorization".into(),
    }];
    assert!(CredentialService::update(&database, &memory, &input_store, request).is_err());
    assert!(database.credential_pending_ids().unwrap().is_empty());
    assert!(memory.value_map.lock().unwrap().is_empty());
}

#[test]
fn credential_pending_blocks_provider_update_and_reorder_inside_database_transaction() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let create = create_request("凭据事务隔离");
    let provider = ProviderService::save(&database, &create).unwrap();
    let mut stale_plan = CredentialPlan {
        operation_id: Uuid::new_v4(),
        provider_id: provider.provider_id,
        expected_revision: 1,
        delete_owner: false,
        previous_ref_list: Vec::new(),
        target_ref_list: vec![new_binding(provider.provider_id, CredentialKind::ApiKey)],
        request_hash: "fixture".into(),
    };
    assert!(database.credential_prepare(&stale_plan).is_err());
    assert!(database.credential_pending_ids().unwrap().is_empty());
    stale_plan.expected_revision = provider.revision;
    database.credential_prepare(&stale_plan).unwrap();
    let update = ProviderWriteRequest {
        operation_id: Uuid::new_v4(),
        provider_id: Some(provider.provider_id),
        expected_revision: provider.revision,
        ..create
    };
    assert!(matches!(
        database.save_provider(&update).unwrap_err().code,
        ErrorCode::RecoveryRequired
    ));
    let reorder = ProviderReorderRequest {
        operation_id: Uuid::new_v4(),
        item_list: vec![ProviderReorderItem {
            provider_id: provider.provider_id,
            expected_revision: provider.revision,
        }],
        confirm: true,
    };
    assert!(matches!(
        database.reorder_providers(&reorder).unwrap_err().code,
        ErrorCode::RecoveryRequired
    ));
    assert_eq!(
        database.credential_revision(provider.provider_id).unwrap(),
        0
    );
    assert!(database.credential_commit_refs(&stale_plan).is_err());
    let decoded = database
        .credential_pending_plan(stale_plan.operation_id)
        .unwrap()
        .unwrap()
        .0;
    assert_eq!(decoded.expected_revision, 0);
    assert!(!decoded.delete_owner);
}

#[test]
fn credential_restart_forwards_complete_generation_and_clear_keeps_provider() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let provider = ProviderService::save(&database, &create_request("重启前滚")).unwrap();
    let memory = FaultCredentialStore::default();
    let input_store = CredentialInputStore::default();
    let first = CredentialService::update(
        &database,
        &memory,
        &input_store,
        set_request(&input_store, provider.provider_id, 0, b"old-secret"),
    )
    .unwrap();
    let target = new_binding(provider.provider_id, CredentialKind::ApiKey);
    let plan = CredentialPlan {
        operation_id: Uuid::new_v4(),
        provider_id: provider.provider_id,
        expected_revision: first.revision,
        delete_owner: false,
        previous_ref_list: database.credential_refs(provider.provider_id).unwrap(),
        target_ref_list: vec![target.clone()],
        request_hash: "restart-fixture".into(),
    };
    database.credential_prepare(&plan).unwrap();
    memory
        .set(&target.reference, &SecretValue::new(b"new-secret".to_vec()))
        .unwrap();
    memory.delete(&plan.previous_ref_list[0].reference).unwrap();
    drop(database);
    let database = Database::open(&root.paths).unwrap();
    CredentialService::recover(&database, &memory).unwrap();
    assert_eq!(
        database.credential_revision(provider.provider_id).unwrap(),
        2
    );
    assert_eq!(
        database.credential_refs(provider.provider_id).unwrap(),
        vec![target]
    );
    assert_eq!(memory.value_map.lock().unwrap().len(), 1);
    let clear = CredentialPlan {
        operation_id: Uuid::new_v4(),
        provider_id: provider.provider_id,
        expected_revision: 2,
        delete_owner: false,
        previous_ref_list: database.credential_refs(provider.provider_id).unwrap(),
        target_ref_list: Vec::new(),
        request_hash: "clear-fixture".into(),
    };
    database.credential_prepare(&clear).unwrap();
    assert!(
        !database
            .credential_pending_plan(clear.operation_id)
            .unwrap()
            .unwrap()
            .0
            .delete_owner
    );
    CredentialService::recover(&database, &memory).unwrap();
    assert!(database.get_provider(provider.provider_id).is_ok());
    assert!(
        database
            .credential_refs(provider.provider_id)
            .unwrap()
            .is_empty()
    );
    assert!(memory.value_map.lock().unwrap().is_empty());
}

#[test]
fn credential_partial_oauth_restart_rolls_back_new_entries_and_replays_failure() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let provider = ProviderService::save(&database, &create_request("OAuth 中断")).unwrap();
    let memory = FaultCredentialStore::default();
    let target_list = vec![
        new_binding(provider.provider_id, CredentialKind::OauthAccessToken),
        new_binding(provider.provider_id, CredentialKind::OauthRefreshToken),
    ];
    let plan = CredentialPlan {
        operation_id: Uuid::new_v4(),
        provider_id: provider.provider_id,
        expected_revision: 0,
        delete_owner: false,
        previous_ref_list: Vec::new(),
        target_ref_list: target_list.clone(),
        request_hash: "partial-fixture".into(),
    };
    database.credential_prepare(&plan).unwrap();
    memory
        .set(
            &target_list[0].reference,
            &SecretValue::new(b"partial-access".to_vec()),
        )
        .unwrap();
    memory.fail_read.store(true, Ordering::SeqCst);
    CredentialService::recover(&database, &memory).unwrap();
    assert!(database.credential_pending(provider.provider_id).unwrap());
    assert_eq!(memory.value_map.lock().unwrap().len(), 1);
    assert_eq!(
        database.credential_revision(provider.provider_id).unwrap(),
        0
    );
    memory.fail_read.store(false, Ordering::SeqCst);
    CredentialService::recover(&database, &memory).unwrap();
    assert!(memory.value_map.lock().unwrap().is_empty());
    assert!(!database.credential_pending(provider.provider_id).unwrap());
    assert!(matches!(
        database
            .credential_replay::<CredentialUpdateView>(plan.operation_id, &plan.request_hash)
            .unwrap_err()
            .code,
        ErrorCode::CredentialConflict
    ));
}

#[test]
fn credential_readback_mismatch_is_never_published_even_after_recovery() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let provider = ProviderService::save(&database, &create_request("回读不一致")).unwrap();
    let memory = FaultCredentialStore::default();
    let input_store = CredentialInputStore::default();
    memory.corrupt_write.store(true, Ordering::SeqCst);
    let request = set_request(&input_store, provider.provider_id, 0, b"expected-secret");
    assert!(CredentialService::update(&database, &memory, &input_store, request).is_err());
    assert!(
        database
            .credential_refs(provider.provider_id)
            .unwrap()
            .is_empty()
    );
    memory.fail_delete.store(true, Ordering::SeqCst);
    CredentialService::recover(&database, &memory).unwrap();
    assert!(database.credential_pending(provider.provider_id).unwrap());
    assert_eq!(
        database.credential_revision(provider.provider_id).unwrap(),
        0
    );
    memory.fail_delete.store(false, Ordering::SeqCst);
    CredentialService::recover(&database, &memory).unwrap();
    assert!(!database.credential_pending(provider.provider_id).unwrap());
    assert!(memory.value_map.lock().unwrap().is_empty());
    assert_eq!(
        database.credential_revision(provider.provider_id).unwrap(),
        0
    );
}

#[test]
fn credential_cleanup_failure_retains_new_reference_and_delete_owner_recovery_cleans_only_old_entries()
 {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let provider = ProviderService::save(&database, &create_request("清理补偿")).unwrap();
    let memory = FaultCredentialStore::default();
    let input_store = CredentialInputStore::default();
    CredentialService::update(
        &database,
        &memory,
        &input_store,
        set_request(&input_store, provider.provider_id, 0, b"old-secret"),
    )
    .unwrap();
    memory.fail_delete.store(true, Ordering::SeqCst);
    let request = set_request(&input_store, provider.provider_id, 1, b"new-secret");
    let result =
        CredentialService::update(&database, &memory, &input_store, request.clone()).unwrap();
    assert!(result.cleanup_required);
    assert_eq!(
        database.credential_revision(provider.provider_id).unwrap(),
        2
    );
    assert_eq!(memory.value_map.lock().unwrap().len(), 2);
    let new_ref = database.credential_refs(provider.provider_id).unwrap()[0]
        .reference
        .clone();
    assert_eq!(
        memory.get(&new_ref).unwrap().unwrap().bytes(),
        b"new-secret"
    );
    memory.fail_delete.store(false, Ordering::SeqCst);
    CredentialService::recover(&database, &memory).unwrap();
    assert_eq!(memory.value_map.lock().unwrap().len(), 1);
    assert!(
        CredentialService::update(&database, &memory, &input_store, request)
            .unwrap()
            .cleanup_required
    );
    assert!(!database.credential_pending(provider.provider_id).unwrap());
    let delete = ProviderDeleteRequest {
        operation_id: Uuid::new_v4(),
        provider_id: provider.provider_id,
        expected_revision: 2,
        confirm: true,
    };
    memory.fail_delete.store(true, Ordering::SeqCst);
    CredentialService::delete_provider(&database, &memory, &delete).unwrap();
    assert!(matches!(
        database
            .get_provider(provider.provider_id)
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    ));
    assert!(database.credential_pending(provider.provider_id).unwrap());
    assert_eq!(memory.value_map.lock().unwrap().len(), 1);
    memory.fail_delete.store(false, Ordering::SeqCst);
    CredentialService::recover(&database, &memory).unwrap();
    assert!(memory.value_map.lock().unwrap().is_empty());
    assert!(!database.credential_pending(provider.provider_id).unwrap());
    CredentialService::delete_provider(&database, &memory, &delete).expect("删除幂等重放");
}

#[cfg(target_os = "windows")]
#[test]
#[ignore = "显式调用：只读写随机专属测试条目，不访问已有用户凭据"]
fn windows_system_keychain_roundtrip_uses_dedicated_random_entry() {
    let store = crate::platform::credential::SystemCredentialStore;
    let reference = CredentialRef {
        service: "agent-dock".into(),
        account: format!("credential-probe/{}", Uuid::new_v4()),
    };
    let secret = SecretValue::new(Uuid::new_v4().as_bytes().to_vec());
    let verification: Result<(), CommandError> = (|| {
        store.set(&reference, &secret)?;
        let value = store
            .get(&reference)?
            .ok_or_else(|| CommandError::internal("测试条目回读缺失"))?;
        if value.bytes() != secret.bytes() {
            return Err(CommandError::internal("测试条目回读不一致"));
        }
        Ok(())
    })();
    let cleanup = store.delete(&reference);
    verification.expect("系统密钥链写读成功");
    cleanup.expect("清理专属测试条目");
    assert!(store.get(&reference).expect("确认测试条目已删除").is_none());
}

#[test]
fn concurrent_credential_updates_publish_only_one_generation_at_expected_revision() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let provider = ProviderService::save(&database, &create_request("并发凭据更新")).unwrap();
    let store = FaultCredentialStore::default();
    let input_store = CredentialInputStore::default();
    let first = set_request(&input_store, provider.provider_id, 0, b"first");
    let second = set_request(&input_store, provider.provider_id, 0, b"second");
    let barrier = std::sync::Barrier::new(2);
    let result_list = std::thread::scope(|scope| {
        let first_task = scope.spawn(|| {
            barrier.wait();
            CredentialService::update(&database, &store, &input_store, first)
        });
        let second_task = scope.spawn(|| {
            barrier.wait();
            CredentialService::update(&database, &store, &input_store, second)
        });
        [first_task.join().unwrap(), second_task.join().unwrap()]
    });
    assert_eq!(
        result_list.iter().filter(|result| result.is_ok()).count(),
        1
    );
    assert!(
        result_list.iter().any(
            |result| matches!(result, Err(error) if matches!(error.code, ErrorCode::Conflict))
        )
    );
    assert_eq!(
        database.credential_revision(provider.provider_id).unwrap(),
        1
    );
    assert!(!database.credential_pending(provider.provider_id).unwrap());
    assert_eq!(store.value_map.lock().unwrap().len(), 1);
}
