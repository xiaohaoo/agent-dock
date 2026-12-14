use super::*;
use crate::domain::preset::*;
use rusqlite::params;

fn create_preset(database: &Database) -> ProviderView {
    ProviderService::apply_preset(
        database,
        &ProviderPresetApplyRequest {
            operation_id: Uuid::new_v4(),
            preset_id: "deepseek".into(),
            confirm: true,
        },
    )
    .unwrap()
}

fn next_seed() -> ProviderPresetView {
    let mut preset = provider_presets()
        .iter()
        .find(|item| item.preset_id == "deepseek")
        .unwrap()
        .clone();
    preset.seed_version += 1;
    preset.name = "DeepSeek New".into();
    preset.name_zh = "新的模板名称".into();
    preset.base_url = "https://updated.example.invalid/v1".into();
    preset.models = vec!["new-model".into()];
    preset
}

fn update_request(preview: &ProviderPresetUpdatePreview) -> ProviderPresetUpdateRequest {
    ProviderPresetUpdateRequest {
        operation_id: Uuid::new_v4(),
        provider_id: preview.provider_id,
        expected_revision: preview.provider_revision,
        preview_hash: preview.preview_hash.clone(),
        confirm: true,
    }
}

fn metadata(database: &Database, provider_id: Uuid) -> serde_json::Value {
    let value: String = database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT metadata_json FROM providers WHERE id=?1",
            [provider_id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    serde_json::from_str(&value).unwrap()
}

#[test]
fn provider_presets_track_sources_and_export_configuration_without_provenance() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let provider = create_preset(&database);
    assert_eq!(
        metadata(&database, provider.provider_id)["presetSource"]["seedVersion"],
        provider_presets()
            .iter()
            .find(|item| item.preset_id == "deepseek")
            .unwrap()
            .seed_version
    );
    let preview = ProviderService::preset_update_preview(&database, provider.provider_id)
        .unwrap()
        .unwrap();
    assert!(!preview.can_update);
    assert!(preview.field_list.iter().all(|field| !field.is_user_owned));
    let snapshot = database.collect_portable_metadata().unwrap();
    assert_eq!(snapshot.provider_list.len(), 1);
    assert!(
        !serde_json::to_string(&snapshot)
            .unwrap()
            .contains("presetSource")
    );
    let exported = ProviderService::export(
        &database,
        &MemoryCredentialStore(Mutex::new(HashMap::new())),
    )
    .unwrap();
    assert_eq!(exported.providers.len(), 1);
    database
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE providers SET metadata_json=json_set(metadata_json,'$.unknown',1) WHERE id=?1",
            [provider.provider_id.to_string()],
        )
        .unwrap();
    assert!(matches!(
        database.collect_portable_metadata().unwrap_err().code,
        ErrorCode::UnsupportedVersion
    ));
}

#[test]
fn provider_presets_update_system_fields_preserve_user_edits_even_after_revert_and_replay() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let provider = create_preset(&database);
    let mut patch = provider_patch(&provider);
    patch.name = "我的连接".into();
    let changed = ProviderService::save(
        &database,
        &ProviderWriteRequest {
            operation_id: Uuid::new_v4(),
            provider_id: Some(provider.provider_id),
            expected_revision: provider.revision,
            patch: patch.clone(),
            credential_changes: vec![],
            confirm: true,
        },
    )
    .unwrap();
    patch.name = provider.name.clone();
    patch.enabled = false;
    let reverted = ProviderService::save(
        &database,
        &ProviderWriteRequest {
            operation_id: Uuid::new_v4(),
            provider_id: Some(provider.provider_id),
            expected_revision: changed.revision,
            patch,
            credential_changes: vec![],
            confirm: true,
        },
    )
    .unwrap();
    let seed_list = vec![next_seed()];
    let preview = database
        .provider_preset_preview(provider.provider_id, &seed_list)
        .unwrap()
        .unwrap();
    let name = preview
        .field_list
        .iter()
        .find(|field| field.field == "name")
        .unwrap();
    assert!(name.is_user_owned);
    assert_eq!(name.proposed_value, provider.name);
    let request = update_request(&preview);
    let updated = database
        .update_provider_preset(&request, &seed_list)
        .unwrap();
    assert_eq!(updated.name, provider.name);
    assert_eq!(updated.name_zh.as_deref(), Some("新的模板名称"));
    assert_eq!(updated.base_url, seed_list[0].base_url);
    assert_eq!(updated.models, seed_list[0].models);
    assert!(!updated.enabled);
    assert_eq!(updated.sort_order, reverted.sort_order);
    assert_eq!(updated.revision, reverted.revision + 1);
    assert!(matches!(
        updated.verification_state,
        VerificationState::Unverified
    ));
    assert_eq!(
        metadata(&database, provider.provider_id)["presetSource"]["userFieldSet"],
        serde_json::json!(["name"])
    );
    assert_eq!(
        database
            .update_provider_preset(&request, &[])
            .unwrap()
            .revision,
        updated.revision
    );
    let mut conflicting = request.clone();
    conflicting.preview_hash = "0".repeat(64);
    assert!(matches!(
        database
            .update_provider_preset(&conflicting, &seed_list)
            .unwrap_err()
            .code,
        ErrorCode::OperationIdConflict
    ));
    drop(database);
    let reopened = Database::open(&root.paths).unwrap();
    assert_eq!(
        reopened
            .get_provider(provider.provider_id)
            .unwrap()
            .revision,
        updated.revision
    );
    assert!(
        !reopened
            .provider_preset_preview(provider.provider_id, &seed_list)
            .unwrap()
            .unwrap()
            .can_update
    );
}

#[test]
fn provider_presets_detect_preflight_changes_and_protect_untracked_field_drift() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let provider = create_preset(&database);
    let seed_list = vec![next_seed()];
    let preview = database
        .provider_preset_preview(provider.provider_id, &seed_list)
        .unwrap()
        .unwrap();
    let request = update_request(&preview);
    database
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE providers SET name='外部修改' WHERE id=?1",
            [provider.provider_id.to_string()],
        )
        .unwrap();
    assert!(matches!(
        database
            .update_provider_preset(&request, &seed_list)
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    ));
    let fresh = database
        .provider_preset_preview(provider.provider_id, &seed_list)
        .unwrap()
        .unwrap();
    assert!(
        fresh
            .field_list
            .iter()
            .find(|field| field.field == "name")
            .unwrap()
            .is_user_owned
    );
    let updated = database
        .update_provider_preset(&update_request(&fresh), &seed_list)
        .unwrap();
    assert_eq!(updated.name, "外部修改");
    assert!(matches!(
        database
            .provider_preset_preview(provider.provider_id, provider_presets())
            .unwrap_err()
            .code,
        ErrorCode::UnsupportedVersion
    ));
}

#[test]
fn provider_presets_reject_missing_sources_same_version_drift_and_unconfirmed_requests() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let custom = ProviderService::save(&database, &create_request("自定义")).unwrap();
    assert!(
        ProviderService::preset_update_preview(&database, custom.provider_id)
            .unwrap()
            .is_none()
    );
    let provider = create_preset(&database);
    let mut seed = next_seed();
    seed.seed_version -= 1;
    assert!(matches!(
        database
            .provider_preset_preview(provider.provider_id, &[seed])
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    ));
    let preview = ProviderService::preset_update_preview(&database, provider.provider_id)
        .unwrap()
        .unwrap();
    let mut request = update_request(&preview);
    request.confirm = false;
    assert!(matches!(
        ProviderService::update_preset(&database, &request)
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    ));
    request.confirm = true;
    assert!(matches!(
        ProviderService::update_preset(&database, &request)
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    ));
    request.provider_id = custom.provider_id;
    assert!(matches!(
        ProviderService::update_preset(&database, &request)
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    ));
}

#[test]
fn provider_presets_model_reference_conflict_rolls_back_provider_source_and_receipt() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let provider = create_preset(&database);
    database.connection.lock().unwrap().execute("INSERT INTO tool_provider_bindings(tool_id,provider_id,model_mapping_json,enabled,sort_order,revision,updated_at) VALUES('codex',?1,?2,1,0,0,0)", params![provider.provider_id.to_string(),serde_json::json!({"default":provider.models[0]}).to_string()]).unwrap();
    let before = metadata(&database, provider.provider_id);
    let seed_list = vec![next_seed()];
    let preview = database
        .provider_preset_preview(provider.provider_id, &seed_list)
        .unwrap()
        .unwrap();
    let request = update_request(&preview);
    assert!(matches!(
        database
            .update_provider_preset(&request, &seed_list)
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    ));
    assert_eq!(metadata(&database, provider.provider_id), before);
    let after = database.get_provider(provider.provider_id).unwrap();
    assert_eq!(after.revision, provider.revision);
    assert_eq!(after.base_url, provider.base_url);
    assert_eq!(
        database
            .connection
            .lock()
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM operations WHERE operation_id=?1",
                [request.operation_id.to_string()],
                |row| row.get::<_, u32>(0)
            )
            .unwrap(),
        0
    );
}

#[test]
fn provider_presets_commit_failure_and_revision_limit_preserve_original_state() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let provider = create_preset(&database);
    let before = metadata(&database, provider.provider_id);
    let seed_list = vec![next_seed()];
    let preview = database
        .provider_preset_preview(provider.provider_id, &seed_list)
        .unwrap()
        .unwrap();
    let request = update_request(&preview);
    database.connection.lock().unwrap().execute_batch("CREATE TRIGGER fail_preset_receipt BEFORE INSERT ON operations BEGIN SELECT RAISE(ABORT,'injected'); END;").unwrap();
    assert!(
        database
            .update_provider_preset(&request, &seed_list)
            .is_err()
    );
    assert_eq!(metadata(&database, provider.provider_id), before);
    assert_eq!(
        database
            .get_provider(provider.provider_id)
            .unwrap()
            .base_url,
        provider.base_url
    );
    database
        .connection
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER fail_preset_receipt;")
        .unwrap();
    let updated = database
        .update_provider_preset(&request, &seed_list)
        .unwrap();
    assert_eq!(updated.revision, provider.revision + 1);
    database
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE providers SET revision=?2 WHERE id=?1",
            params![provider.provider_id.to_string(), i64::MAX],
        )
        .unwrap();
    let mut newer_seed = next_seed();
    newer_seed.seed_version += 1;
    let preview = database
        .provider_preset_preview(provider.provider_id, &[newer_seed.clone()])
        .unwrap()
        .unwrap();
    assert!(matches!(
        database
            .update_provider_preset(&update_request(&preview), &[newer_seed])
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    ));
    assert_eq!(
        database
            .get_provider(provider.provider_id)
            .unwrap()
            .revision,
        i64::MAX as u64
    );
}

#[test]
fn provider_presets_creation_is_atomic_and_legacy_receipt_does_not_invent_provenance() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let preset = provider_presets_seed_zero()
        .iter()
        .find(|item| item.preset_id == "deepseek")
        .unwrap();
    let operation_id = Uuid::new_v4();
    let original = ProviderService::save(
        &database,
        &ProviderWriteRequest {
            operation_id,
            provider_id: None,
            expected_revision: 0,
            patch: preset.patch(),
            credential_changes: vec![],
            confirm: true,
        },
    )
    .unwrap();
    let request = ProviderPresetApplyRequest {
        operation_id,
        preset_id: preset.preset_id.clone(),
        confirm: true,
    };
    let replayed = ProviderService::apply_preset(&database, &request).unwrap();
    assert_eq!(replayed.provider_id, original.provider_id);
    assert!(
        ProviderService::preset_update_preview(&database, original.provider_id)
            .unwrap()
            .is_none()
    );
    database.connection.lock().unwrap().execute_batch("CREATE TRIGGER fail_preset_create BEFORE INSERT ON operations BEGIN SELECT RAISE(ABORT,'injected'); END;").unwrap();
    assert!(
        ProviderService::apply_preset(
            &database,
            &ProviderPresetApplyRequest {
                operation_id: Uuid::new_v4(),
                ..request
            }
        )
        .is_err()
    );
    assert_eq!(
        database
            .list_providers(None, None, 200)
            .unwrap()
            .items
            .len(),
        1
    );
}

#[test]
fn provider_presets_deferred_commit_failure_keeps_source_provider_and_original_retry_id() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let provider = create_preset(&database);
    let before = metadata(&database, provider.provider_id);
    let seed_list = vec![next_seed()];
    let preview = database
        .provider_preset_preview(provider.provider_id, &seed_list)
        .unwrap()
        .unwrap();
    let request = update_request(&preview);
    database.connection.lock().unwrap().execute_batch("CREATE TABLE preset_commit_guard(provider_id TEXT REFERENCES providers(id) DEFERRABLE INITIALLY DEFERRED); CREATE TRIGGER defer_preset_failure AFTER INSERT ON operations BEGIN INSERT INTO preset_commit_guard(provider_id) VALUES('missing-provider'); END;").unwrap();
    assert!(
        database
            .update_provider_preset(&request, &seed_list)
            .is_err()
    );
    assert_eq!(metadata(&database, provider.provider_id), before);
    assert_eq!(
        database
            .get_provider(provider.provider_id)
            .unwrap()
            .revision,
        provider.revision
    );
    assert_eq!(
        database
            .connection
            .lock()
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM operations WHERE operation_id=?1",
                [request.operation_id.to_string()],
                |row| row.get::<_, u32>(0)
            )
            .unwrap(),
        0
    );
    database
        .connection
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER defer_preset_failure; DROP TABLE preset_commit_guard;")
        .unwrap();
    assert_eq!(
        database
            .update_provider_preset(&request, &seed_list)
            .unwrap()
            .revision,
        provider.revision + 1
    );
}

#[test]
fn provider_presets_official_deepseek_seed_updates_only_models_and_preserves_user_fields() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let old_seed = provider_presets_seed_zero()
        .iter()
        .find(|item| item.preset_id == "deepseek")
        .unwrap();
    let current = ProviderService::presets(Some("deepseek"))
        .unwrap()
        .remove(0);
    assert_eq!(old_seed.seed_version, 0);
    assert_eq!(old_seed.models, ["deepseek-chat", "deepseek-reasoner"]);
    // 摘要取自更新前真实桌面的普通新增收据，防止历史基线随目录漂移。
    let legacy_request = ProviderWriteRequest {
        operation_id: Uuid::parse_str("8690772d-ffb4-42e1-9a89-c1f0653462c2").unwrap(),
        provider_id: None,
        expected_revision: 0,
        patch: old_seed.patch(),
        credential_changes: vec![],
        confirm: true,
    };
    assert_eq!(
        crate::platform::filesystem::sha256_bytes(&serde_json::to_vec(&legacy_request).unwrap()),
        "d6a2391db0c3b145288b55f6d9e836aa7ee19be48d2e767d3cdee8f304785c5d"
    );
    assert_eq!(current.seed_version, 1);
    assert_eq!(current.models, ["deepseek-flash", "deepseek-v4-pro"]);
    let old_map = field_map(&old_seed.patch()).unwrap();
    let current_map = field_map(&current.patch()).unwrap();
    assert!(
        PRESET_FIELD_LIST
            .iter()
            .filter(|field| **field != "models")
            .all(|field| old_map.get(*field) == current_map.get(*field))
    );
    for preserve_models in [false, true] {
        let provider = database
            .apply_provider_preset(
                &ProviderPresetApplyRequest {
                    operation_id: Uuid::new_v4(),
                    preset_id: "deepseek".into(),
                    confirm: true,
                },
                old_seed,
            )
            .unwrap();
        if preserve_models {
            let mut patch = provider_patch(&provider);
            patch.models = vec!["user-model".into()];
            patch.name = "我的连接".into();
            ProviderService::save(
                &database,
                &ProviderWriteRequest {
                    operation_id: Uuid::new_v4(),
                    provider_id: Some(provider.provider_id),
                    expected_revision: provider.revision,
                    patch,
                    credential_changes: vec![],
                    confirm: true,
                },
            )
            .unwrap();
        }
        let preview = ProviderService::preset_update_preview(&database, provider.provider_id)
            .unwrap()
            .unwrap();
        assert_eq!(
            (preview.current_seed_version, preview.available_seed_version),
            (0, 1)
        );
        assert!(preview.can_update);
        let updated = ProviderService::update_preset(&database, &update_request(&preview)).unwrap();
        assert_eq!(
            updated.models,
            if preserve_models {
                vec!["user-model".to_owned()]
            } else {
                current.models.clone()
            }
        );
        assert_eq!(
            updated.name,
            if preserve_models {
                "我的连接"
            } else {
                "DeepSeek"
            }
        );
        assert!(matches!(
            updated.verification_state,
            VerificationState::Unverified
        ));
        assert!(matches!(
            updated.route_eligibility,
            RouteEligibility::Unknown
        ));
        assert!(
            !ProviderService::preset_update_preview(&database, provider.provider_id)
                .unwrap()
                .unwrap()
                .can_update
        );
    }
    for old in provider_presets_seed_zero()
        .iter()
        .filter(|item| item.preset_id != "deepseek")
    {
        let actual = provider_presets()
            .iter()
            .find(|item| item.preset_id == old.preset_id)
            .unwrap();
        assert_eq!(
            serde_json::to_value(actual).unwrap(),
            serde_json::to_value(old).unwrap()
        );
    }
}

#[test]
fn provider_presets_official_deepseek_update_keeps_referenced_old_models_and_receipts_unchanged() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let old_seed = provider_presets_seed_zero()
        .iter()
        .find(|item| item.preset_id == "deepseek")
        .unwrap();
    let provider = database
        .apply_provider_preset(
            &ProviderPresetApplyRequest {
                operation_id: Uuid::new_v4(),
                preset_id: "deepseek".into(),
                confirm: true,
            },
            old_seed,
        )
        .unwrap();
    database.connection.lock().unwrap().execute("INSERT INTO tool_provider_bindings(tool_id,provider_id,model_mapping_json,enabled,sort_order,revision,updated_at) VALUES('codex',?1,?2,1,0,0,0)",params![provider.provider_id.to_string(),serde_json::json!({"default":"deepseek-chat"}).to_string()]).unwrap();
    let before = metadata(&database, provider.provider_id);
    let preview = ProviderService::preset_update_preview(&database, provider.provider_id)
        .unwrap()
        .unwrap();
    let request = update_request(&preview);
    assert!(matches!(
        ProviderService::update_preset(&database, &request)
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    ));
    assert_eq!(metadata(&database, provider.provider_id), before);
    assert_eq!(
        database.get_provider(provider.provider_id).unwrap().models,
        provider.models
    );
    assert_eq!(
        database
            .get_provider(provider.provider_id)
            .unwrap()
            .revision,
        provider.revision
    );
    assert_eq!(
        database
            .connection
            .lock()
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM operations WHERE operation_id=?1",
                [request.operation_id.to_string()],
                |row| row.get::<_, u32>(0)
            )
            .unwrap(),
        0
    );
}

#[test]
fn provider_presets_legacy_replay_rejects_different_preset_or_customized_old_patch() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let old = provider_presets_seed_zero()
        .iter()
        .find(|item| item.preset_id == "deepseek")
        .unwrap();
    let operation_id = Uuid::new_v4();
    let mut patch = old.patch();
    patch.name = "用户配置".into();
    let provider = ProviderService::save(
        &database,
        &ProviderWriteRequest {
            operation_id,
            provider_id: None,
            expected_revision: 0,
            patch,
            credential_changes: vec![],
            confirm: true,
        },
    )
    .unwrap();
    for preset_id in ["deepseek", "anthropic"] {
        assert!(matches!(
            ProviderService::apply_preset(
                &database,
                &ProviderPresetApplyRequest {
                    operation_id,
                    preset_id: preset_id.into(),
                    confirm: true
                }
            )
            .unwrap_err()
            .code,
            ErrorCode::OperationIdConflict
        ));
    }
    assert_eq!(
        metadata(&database, provider.provider_id),
        serde_json::json!({})
    );
    assert_eq!(
        database
            .list_providers(None, None, 200)
            .unwrap()
            .items
            .len(),
        1
    );
}

#[test]
fn provider_presets_creation_replay_survives_new_seed_without_resetting_recorded_origin() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let request = ProviderPresetApplyRequest {
        operation_id: Uuid::new_v4(),
        preset_id: "deepseek".into(),
        confirm: true,
    };
    let provider = ProviderService::apply_preset(&database, &request).unwrap();
    let changed_seed = next_seed();
    assert_eq!(
        database
            .apply_provider_preset(&request, &changed_seed)
            .unwrap()
            .provider_id,
        provider.provider_id
    );
    assert_eq!(
        metadata(&database, provider.provider_id)["presetSource"]["seedVersion"],
        provider_presets()
            .iter()
            .find(|item| item.preset_id == "deepseek")
            .unwrap()
            .seed_version
    );
    assert_eq!(
        database
            .list_providers(None, None, 200)
            .unwrap()
            .items
            .len(),
        1
    );
}
