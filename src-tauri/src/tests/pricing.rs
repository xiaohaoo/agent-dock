use super::*;
use crate::{
    application::pricing_service::PricingService,
    domain::{credential::CredentialPlan, pricing::PricingQuery},
};

fn default_patch() -> PricingPatch {
    PricingPatch {
        provider_id: None,
        model_record_id: None,
        model_id: "model-a".into(),
        display_name: "默认价格".into(),
        input_price_nano_usd: Some(100),
        output_price_nano_usd: Some(200),
        cache_read_price_nano_usd: None,
        cache_write_price_nano_usd: Some(0),
        expected_revision: 0,
        confirm: true,
    }
}

#[test]
fn pricing_update_receipt_preserves_original_request_after_later_changes_and_reopen() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let operation_id = Uuid::new_v4();
    let patch = default_patch();
    let saved = PricingService::save(&database, operation_id, &patch).unwrap();
    let before = database.connection.lock().unwrap().total_changes();
    let task = PricingService::update_status(&database, operation_id).unwrap();
    assert_eq!(task.request.unwrap(), patch);
    assert_eq!(task.result.revision, saved.revision);
    assert_eq!(database.connection.lock().unwrap().total_changes(), before);
    let changed = PricingPatch {
        expected_revision: saved.revision,
        input_price_nano_usd: Some(999),
        ..patch.clone()
    };
    PricingService::save(&database, Uuid::new_v4(), &changed).unwrap();
    assert_eq!(
        PricingService::save(&database, operation_id, &patch)
            .unwrap()
            .revision,
        saved.revision
    );
    assert!(PricingService::save(&database, operation_id, &changed).is_err());
    drop(database);
    let reopened = Database::open(&root.paths).unwrap();
    assert_eq!(
        PricingService::update_status(&reopened, operation_id)
            .unwrap()
            .result
            .input_price_nano_usd,
        patch.input_price_nano_usd
    );
    assert_eq!(
        PricingService::get(
            &reopened,
            &PricingQuery {
                provider_id: None,
                model_id: patch.model_id
            }
        )
        .unwrap()
        .input_price_nano_usd,
        Some(999)
    );
}

#[test]
fn pricing_update_receipt_validates_each_corruption_and_legacy_cannot_authorize_retry() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let operation_id = Uuid::new_v4();
    let patch = default_patch();
    PricingService::save(&database, operation_id, &patch).unwrap();
    let original: String = database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT cursor_json FROM operations WHERE operation_id=?1",
            [operation_id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    for patch_sql in [
        "json_set(cursor_json,'$.version',2)",
        "json_set(cursor_json,'$.requestHash','bad')",
        "json_set(cursor_json,'$.pricingRequest.inputPriceNanoUsd',999)",
        "json_set(cursor_json,'$.result.inputPriceNanoUsd',999)",
        "json_set(cursor_json,'$.result.revision',99)",
        "json_remove(cursor_json,'$.pricingRequest')",
    ] {
        database
            .transaction(|transaction| {
                transaction.execute(
                    "UPDATE operations SET cursor_json=?2 WHERE operation_id=?1",
                    rusqlite::params![operation_id.to_string(), original],
                )?;
                transaction.execute(
                    &format!("UPDATE operations SET cursor_json={patch_sql} WHERE operation_id=?1"),
                    [operation_id.to_string()],
                )?;
                Ok(())
            })
            .unwrap();
        assert!(
            PricingService::update_status(&database, operation_id).is_err(),
            "{patch_sql}"
        );
        assert!(
            PricingService::save(&database, operation_id, &patch).is_err(),
            "{patch_sql}"
        );
    }
    database.transaction(|transaction| { transaction.execute("UPDATE operations SET cursor_json=json_remove(?2,'$.version','$.pricingRequest') WHERE operation_id=?1", rusqlite::params![operation_id.to_string(),original])?; Ok(()) }).unwrap();
    assert!(
        PricingService::update_status(&database, operation_id)
            .unwrap()
            .request
            .is_none()
    );
    assert!(PricingService::save(&database, operation_id, &patch).is_err());
}

#[test]
fn pricing_update_receipt_rejects_wrong_operation_owner_state_and_rolls_back_failed_receipt() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let patch = default_patch();
    let operation_id = Uuid::new_v4();
    database.connection.lock().unwrap().execute_batch("CREATE TRIGGER reject_pricing_receipt BEFORE UPDATE OF cursor_json ON operations BEGIN SELECT RAISE(ABORT,'fixture'); END").unwrap();
    assert!(PricingService::save(&database, operation_id, &patch).is_err());
    assert!(
        PricingService::get(
            &database,
            &PricingQuery {
                provider_id: None,
                model_id: patch.model_id.clone()
            }
        )
        .is_err()
    );
    assert!(PricingService::update_status(&database, operation_id).is_err());
    database
        .connection
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER reject_pricing_receipt")
        .unwrap();
    PricingService::save(&database, operation_id, &patch).unwrap();
    for patch_sql in [
        "operation_kind='session_delete'",
        "owner_kind='provider'",
        "owner_id='11111111-1111-4111-8111-111111111111'",
        "status='failed'",
        "phase='indexing'",
        "cancellable=1",
        "cancel_requested=1",
        "progress_current=1",
        "progress_total=1",
        "error_code='internal'",
    ] {
        database.transaction(|transaction| {
            transaction.execute("UPDATE operations SET operation_kind='config_publish',owner_kind='app',owner_id=NULL,status='committed',phase='completed',cancellable=0,cancel_requested=0,progress_current=0,progress_total=NULL,error_code=NULL WHERE operation_id=?1", [operation_id.to_string()])?;
            transaction.execute(&format!("UPDATE operations SET {patch_sql} WHERE operation_id=?1"), [operation_id.to_string()])?; Ok(())
        }).unwrap();
        assert!(
            PricingService::update_status(&database, operation_id).is_err(),
            "{patch_sql}"
        );
        assert!(
            PricingService::save(&database, operation_id, &patch).is_err(),
            "{patch_sql}"
        );
    }
    assert!(PricingService::update_status(&database, Uuid::nil()).is_err());
}

#[test]
fn pricing_read_rejects_negative_revision_instead_of_using_zero() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    PricingService::save(&database, Uuid::new_v4(), &default_patch()).unwrap();
    database
        .connection
        .lock()
        .unwrap()
        .execute_batch(
            "PRAGMA ignore_check_constraints=ON;
             UPDATE model_pricing SET revision=-1 WHERE model_id='model-a';",
        )
        .unwrap();

    assert!(matches!(
        PricingService::get(
            &database,
            &PricingQuery {
                provider_id: None,
                model_id: "model-a".into(),
            },
        )
        .unwrap_err()
        .code,
        ErrorCode::Internal
    ));
}

#[test]
fn pricing_update_provider_receipt_remains_readable_after_model_removal_and_reopen() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let provider = ProviderService::save(&database, &create_request("历史价格")).unwrap();
    let current = PricingService::get(
        &database,
        &PricingQuery {
            provider_id: Some(provider.provider_id),
            model_id: "model-a".into(),
        },
    )
    .unwrap();
    let patch = PricingPatch {
        provider_id: Some(provider.provider_id),
        model_record_id: current.model_record_id,
        expected_revision: current.revision,
        ..default_patch()
    };
    let operation_id = Uuid::new_v4();
    let saved = PricingService::save(&database, operation_id, &patch).unwrap();
    database
        .transaction(|transaction| {
            transaction.execute(
                "DELETE FROM provider_models WHERE id=?1",
                [current.model_record_id.unwrap().to_string()],
            )?;
            Ok(())
        })
        .unwrap();
    drop(database);
    let reopened = Database::open(&root.paths).unwrap();
    let view = PricingService::update_status(&reopened, operation_id).unwrap();
    assert_eq!(view.request.unwrap(), patch);
    assert_eq!(view.result.revision, saved.revision);
    assert_eq!(view.result.model_record_id, current.model_record_id);
    assert_eq!(
        PricingService::save(&reopened, operation_id, &patch)
            .unwrap()
            .model_record_id,
        current.model_record_id
    );
    let row_count: i64 = reopened
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM provider_models WHERE id=?1",
            [current.model_record_id.unwrap().to_string()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(row_count, 0);
}

#[test]
fn provider_pricing_falls_back_per_field_preserves_free_prices_and_history() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let provider = ProviderService::save(&database, &create_request("覆盖价格")).unwrap();
    let default_price = PricingService::save(&database, Uuid::new_v4(), &default_patch()).unwrap();
    database.transaction(|transaction| {
        transaction.execute("UPDATE provider_models SET context_window=8192,supports_tools=1,metadata_json='{\"preserved\":true}' WHERE provider_id=?1",[provider.provider_id.to_string()])?;
        transaction.execute("INSERT INTO request_logs(attempt_id,request_id,tool_id,data_source,requested_model,is_final_attempt,cost_nano_usd,pricing_status,pricing_snapshot_json,created_at) VALUES('history-attempt','history-request','codex','routing','model-a',1,123,'priced','{\"snapshot\":456}',0)",[])?;
        Ok(())
    }).unwrap();
    let query = PricingQuery {
        provider_id: Some(provider.provider_id),
        model_id: "model-a".into(),
    };
    let loaded = PricingService::get(&database, &query).unwrap();
    assert_eq!(loaded.input_price_nano_usd, None);
    assert_eq!(loaded.effective_input_price_nano_usd, Some(100));
    assert_eq!(loaded.effective_cache_read_price_nano_usd, None);
    assert_eq!(loaded.updated_at, None);
    let patch = PricingPatch {
        provider_id: Some(provider.provider_id),
        model_record_id: loaded.model_record_id,
        input_price_nano_usd: Some(0),
        output_price_nano_usd: Some(900),
        cache_write_price_nano_usd: None,
        ..default_patch()
    };
    let operation_id = Uuid::new_v4();
    let saved = PricingService::save(&database, operation_id, &patch).unwrap();
    assert_eq!(saved.revision, loaded.revision + 1);
    assert_eq!(saved.effective_input_price_nano_usd, Some(0));
    assert_eq!(saved.effective_output_price_nano_usd, Some(900));
    assert_eq!(saved.effective_cache_read_price_nano_usd, None);
    assert_eq!(saved.effective_cache_write_price_nano_usd, Some(0));
    assert_eq!(saved.display_name, "model-a");
    assert_eq!(
        database
            .get_provider(provider.provider_id)
            .unwrap()
            .revision,
        provider.revision
    );
    PricingService::save(
        &database,
        Uuid::new_v4(),
        &PricingPatch {
            expected_revision: default_price.revision,
            cache_write_price_nano_usd: Some(300),
            ..default_patch()
        },
    )
    .unwrap();
    assert_eq!(
        PricingService::get(&database, &query)
            .unwrap()
            .effective_cache_write_price_nano_usd,
        Some(300)
    );
    assert_eq!(
        PricingService::save(&database, operation_id, &patch)
            .unwrap()
            .effective_cache_write_price_nano_usd,
        Some(0)
    );
    assert!(matches!(
        PricingService::save(&database, Uuid::new_v4(), &patch)
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    ));
    let changed = PricingPatch {
        input_price_nano_usd: Some(1),
        ..patch.clone()
    };
    assert!(matches!(
        PricingService::save(&database, operation_id, &changed)
            .unwrap_err()
            .code,
        ErrorCode::OperationIdConflict
    ));
    let clear = PricingPatch {
        input_price_nano_usd: None,
        output_price_nano_usd: None,
        cache_read_price_nano_usd: None,
        cache_write_price_nano_usd: None,
        expected_revision: saved.revision,
        ..patch
    };
    let cleared = PricingService::save(&database, Uuid::new_v4(), &clear).unwrap();
    assert_eq!(cleared.effective_input_price_nano_usd, Some(100));
    assert_eq!(cleared.price_source, "user");
    let connection = database.connection.lock().unwrap();
    let retained:(i64,bool,String)=connection.query_row("SELECT context_window,supports_tools,metadata_json FROM provider_models WHERE provider_id=?1",[provider.provider_id.to_string()],|row|Ok((row.get(0)?,row.get(1)?,row.get(2)?))).unwrap();
    assert_eq!(retained, (8192, true, "{\"preserved\":true}".into()));
    let history:(i64,String)=connection.query_row("SELECT cost_nano_usd,pricing_snapshot_json FROM request_logs WHERE attempt_id='history-attempt'",[],|row|Ok((row.get(0)?,row.get(1)?))).unwrap();
    assert_eq!(history, (123, "{\"snapshot\":456}".into()));
    drop(connection);
    drop(database);
    let reopened = Database::open(&root.paths).unwrap();
    assert_eq!(
        PricingService::get(&reopened, &query).unwrap().revision,
        cleared.revision
    );
}

#[test]
fn provider_pricing_rejects_stale_draft_after_model_was_removed_and_recreated() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let create = create_request("模型代次");
    let provider = ProviderService::save(&database, &create).unwrap();
    let query = PricingQuery {
        provider_id: Some(provider.provider_id),
        model_id: "model-a".into(),
    };
    let loaded = PricingService::get(&database, &query).unwrap();
    let mut update = ProviderWriteRequest {
        operation_id: Uuid::new_v4(),
        provider_id: Some(provider.provider_id),
        expected_revision: provider.revision,
        ..create
    };
    update.patch.models = vec!["model-b".into()];
    let removed = ProviderService::save(&database, &update).unwrap();
    update.operation_id = Uuid::new_v4();
    update.expected_revision = removed.revision;
    update.patch.models = vec!["model-a".into()];
    ProviderService::save(&database, &update).unwrap();
    let current = PricingService::get(&database, &query).unwrap();
    assert_ne!(current.model_record_id, loaded.model_record_id);
    assert_eq!(current.revision, loaded.revision);
    let stale = PricingPatch {
        provider_id: Some(provider.provider_id),
        model_record_id: loaded.model_record_id,
        ..default_patch()
    };
    assert!(matches!(
        PricingService::save(&database, Uuid::new_v4(), &stale)
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    ));
    assert_eq!(
        PricingService::get(&database, &query)
            .unwrap()
            .input_price_nano_usd,
        None
    );
}

#[test]
fn provider_pricing_preserves_unknown_and_blocks_pending_credentials_and_invalid_targets() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let provider = ProviderService::save(&database, &create_request("价格边界")).unwrap();
    let query = PricingQuery {
        provider_id: Some(provider.provider_id),
        model_id: "model-a".into(),
    };
    let loaded = PricingService::get(&database, &query).unwrap();
    assert_eq!(loaded.effective_input_price_nano_usd, None);
    let mut patch = PricingPatch {
        provider_id: Some(provider.provider_id),
        model_record_id: loaded.model_record_id,
        ..default_patch()
    };
    patch.input_price_nano_usd = Some(u64::MAX);
    assert!(matches!(
        PricingService::save(&database, Uuid::new_v4(), &patch)
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    ));
    patch.input_price_nano_usd = Some(1);
    patch.expected_revision = i64::MAX as u64;
    assert!(PricingService::save(&database, Uuid::new_v4(), &patch).is_err());
    patch.expected_revision = 0;
    patch.model_record_id = None;
    assert!(PricingService::save(&database, Uuid::new_v4(), &patch).is_err());
    patch.model_record_id = loaded.model_record_id;
    patch.model_id = "absent-model".into();
    assert!(PricingService::save(&database, Uuid::new_v4(), &patch).is_err());
    patch.model_id = "model-a".into();
    let plan = CredentialPlan {
        operation_id: Uuid::new_v4(),
        provider_id: provider.provider_id,
        expected_revision: provider.revision,
        delete_owner: false,
        previous_ref_list: Vec::new(),
        target_ref_list: Vec::new(),
        request_hash: "pending-fixture".into(),
    };
    database.credential_prepare(&plan).unwrap();
    assert!(matches!(
        PricingService::save(&database, Uuid::new_v4(), &patch)
            .unwrap_err()
            .code,
        ErrorCode::RecoveryRequired
    ));
    assert_eq!(PricingService::get(&database, &query).unwrap().revision, 0);
}

#[test]
fn global_price_creation_does_not_overwrite_another_draft_using_absent_revision() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let first = PricingService::save(&database, Uuid::new_v4(), &default_patch()).unwrap();
    assert_eq!(first.revision, 1);
    let stale_creation = PricingPatch {
        input_price_nano_usd: Some(999),
        ..default_patch()
    };
    assert!(matches!(
        PricingService::save(&database, Uuid::new_v4(), &stale_creation)
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    ));
    let query = PricingQuery {
        provider_id: None,
        model_id: "model-a".into(),
    };
    assert_eq!(
        PricingService::get(&database, &query)
            .unwrap()
            .input_price_nano_usd,
        Some(100)
    );
}

#[test]
fn provider_pricing_accepts_the_same_unicode_model_ids_as_provider_configuration() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let model_id = "模型".repeat(80);
    let mut create = create_request("Unicode 模型");
    create.patch.models = vec![model_id.clone()];
    let provider = ProviderService::save(&database, &create).unwrap();
    let query = PricingQuery {
        provider_id: Some(provider.provider_id),
        model_id: model_id.clone(),
    };
    let loaded = PricingService::get(&database, &query).unwrap();
    let patch = PricingPatch {
        provider_id: Some(provider.provider_id),
        model_record_id: loaded.model_record_id,
        model_id,
        ..default_patch()
    };
    assert_eq!(
        PricingService::save(&database, Uuid::new_v4(), &patch)
            .unwrap()
            .input_price_nano_usd,
        Some(100)
    );
}
