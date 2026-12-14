use super::*;
use crate::domain::routing::{
    PricingModelSource, RoutingAction, RoutingConfigPatch, RoutingConfigWriteRequest,
    RoutingControlRequest, RoutingModelAliasDeleteRequest, RoutingModelAliasWriteRequest,
    RoutingQueueMemberPatch, RoutingQueueWriteRequest,
};
use crate::domain::{ConfigIntent, ConfigWriteRequest, ToolMode};
use std::sync::Arc;

fn member(provider: &ProviderView, enabled: bool) -> RoutingQueueMemberPatch {
    RoutingQueueMemberPatch {
        provider_id: provider.provider_id,
        expected_provider_revision: provider.revision,
        enabled,
    }
}

fn write_request(
    member_list: Vec<RoutingQueueMemberPatch>,
    expected_revision: u64,
) -> RoutingQueueWriteRequest {
    RoutingQueueWriteRequest {
        operation_id: Uuid::new_v4(),
        tool_id: ToolId::Codex,
        expected_revision,
        member_list,
        confirm: true,
    }
}

fn allow_provider(database: &Database, provider: &ProviderView) {
    database.transaction(|transaction| {
        transaction.execute("UPDATE providers SET route_eligibility='allowed',verification_state='verified' WHERE id=?1", [provider.provider_id.to_string()])?;
        Ok(())
    }).unwrap();
}

#[test]
fn routing_queue_validation_rejects_non_routing_tool() {
    let mut request = write_request(Vec::new(), 0);
    request.tool_id = ToolId::Hermes;
    let error = request.validate().unwrap_err();
    assert!(matches!(error.code, ErrorCode::UnsupportedFormat));
}

#[test]
fn routing_queue_rejects_official_subscription_provider_even_when_marked_allowed() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let mut request = create_request("official-subscription");
    request.patch.category = ProviderCategory::Official;
    request.patch.auth_type = AuthType::OAuth;
    let provider = ProviderService::save(&database, &request).unwrap();
    database
        .transaction(|transaction| {
            transaction.execute(
                "UPDATE providers SET route_eligibility='allowed',verification_state='verified' WHERE id=?1",
                [provider.provider_id.to_string()],
            )?;
            Ok(())
        })
        .unwrap();
    let queue = RoutingService::queue(&database, &ToolId::Codex).unwrap();
    let error = RoutingService::save_queue(
        &database,
        &write_request(vec![member(&provider, true)], queue.config.revision),
    )
    .unwrap_err();
    assert!(matches!(error.code, ErrorCode::Conflict));
}

#[test]
fn route_selection_skips_official_subscription_provider_even_if_member_was_injected() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let mut request = create_request("official-subscription-runtime");
    request.patch.category = ProviderCategory::Official;
    request.patch.auth_type = AuthType::OAuth;
    let provider = ProviderService::save(&database, &request).unwrap();
    database
        .transaction(|transaction| {
            transaction.execute(
                "UPDATE providers SET route_eligibility='allowed',verification_state='verified' WHERE id=?1",
                [provider.provider_id.to_string()],
            )?;
            transaction.execute(
                "INSERT INTO routing_members(tool_id,provider_id,member_type,enabled,is_default) VALUES('codex',?1,'failover',1,0)",
                [provider.provider_id.to_string()],
            )?;
            transaction.execute(
                "INSERT INTO tool_bindings(tool_id,mode,updated_at) VALUES('codex','routing',0)",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    let error = database
        .select_route_provider(&ToolId::Codex, "model-a", &[])
        .unwrap_err();
    assert!(matches!(error.code, ErrorCode::RouteNotFound));
}

#[test]
fn routing_control_rejects_non_routing_tool_before_runtime_or_database() {
    let root = TestRoot::new();
    let database = Arc::new(Database::open(&root.paths).unwrap());
    let request = RoutingControlRequest {
        operation_id: Uuid::new_v4(),
        tool_id: ToolId::Hermes,
        expected_revision: 0,
        action: RoutingAction::Start,
        confirm: true,
    };
    let runtime = RoutingRuntime::default();
    let error = tauri::async_runtime::block_on(RoutingService::control(
        database.clone(),
        &runtime,
        &request,
    ))
    .unwrap_err();
    assert!(matches!(error.code, ErrorCode::UnsupportedFormat));
    database
        .transaction(|transaction| {
            let operation_count: u32 = transaction.query_row(
                "SELECT COUNT(*) FROM operations WHERE operation_id=?1",
                rusqlite::params![request.operation_id.to_string()],
                |row| row.get(0),
            )?;
            assert_eq!(operation_count, 0);
            Ok(())
        })
        .unwrap();
    assert!(!runtime.status(0).listening);
}

#[test]
fn routing_read_services_reject_non_routing_tool_before_database() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let tool_id = ToolId::Hermes;
    for result in [
        RoutingService::aggregation(&database, &tool_id).map(|_| ()),
        RoutingService::queue(&database, &tool_id).map(|_| ()),
        RoutingService::get_config(&database, &tool_id).map(|_| ()),
        RoutingService::health(&database, &tool_id).map(|_| ()),
        RoutingService::model_aliases(&database, &tool_id).map(|_| ()),
        RoutingService::logs(
            &database,
            &UsageQuery {
                cursor: None,
                limit: 1,
                from_utc: None,
                to_utc: None,
                tool: Some(tool_id.clone()),
                provider_id: None,
                model_id: None,
                data_source: None,
            },
        )
        .map(|_| ()),
        RoutingService::logs(
            &database,
            &UsageQuery {
                cursor: None,
                limit: 1,
                from_utc: None,
                to_utc: None,
                tool: Some(ToolId::Codex),
                provider_id: None,
                model_id: None,
                data_source: Some(UsageDataSource::ClaudeSession),
            },
        )
        .map(|_| ()),
    ] {
        assert!(matches!(
            result.unwrap_err().code,
            ErrorCode::UnsupportedFormat
        ));
    }
}

#[test]
fn routing_mode_and_provider_switch_reject_non_routing_tool_before_database() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let provider =
        ProviderService::save(&database, &create_request("unsupported-routing")).unwrap();
    let operation_id = Uuid::new_v4();
    let mode_error = database
        .set_tool_mode(&ConfigWriteRequest {
            operation_id,
            tool_id: ToolId::Hermes,
            expected_revision: 0,
            expected_file_hashes: Vec::new(),
            intent: ConfigIntent::SetMode {
                mode: ToolMode::Routing,
            },
            confirm: true,
        })
        .unwrap_err();
    assert!(matches!(mode_error.code, ErrorCode::UnsupportedFormat));
    let switch_error = database
        .switch_routing_provider(&ConfigWriteRequest {
            operation_id: Uuid::new_v4(),
            tool_id: ToolId::Hermes,
            expected_revision: 0,
            expected_file_hashes: Vec::new(),
            intent: ConfigIntent::SetProvider {
                provider_id: provider.provider_id,
            },
            confirm: true,
        })
        .unwrap_err();
    assert!(matches!(switch_error.code, ErrorCode::UnsupportedFormat));
    database
        .transaction(|transaction| {
            let operation_count: u32 = transaction.query_row(
                "SELECT COUNT(*) FROM operations WHERE operation_id=?1",
                rusqlite::params![operation_id.to_string()],
                |row| row.get(0),
            )?;
            assert_eq!(operation_count, 0);
            Ok(())
        })
        .unwrap();
}

#[test]
fn routing_config_rejects_revision_increment_overflow_before_updating() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let mut request = RoutingConfigWriteRequest {
        operation_id: Uuid::new_v4(),
        tool_id: ToolId::Codex,
        expected_revision: 0,
        patch: RoutingConfigPatch {
            max_attempts: 3,
            first_byte_timeout_seconds: 60,
            idle_timeout_seconds: 120,
            logical_timeout_seconds: 600,
            failover_enabled: true,
            circuit_failure_threshold: 3,
            circuit_success_threshold: 2,
            circuit_open_seconds: 60,
            half_open_max_probes: 1,
            pricing_model_source: PricingModelSource::Response,
        },
        confirm: true,
    };
    assert_eq!(
        RoutingService::update_config(&database, &request)
            .unwrap()
            .revision,
        1
    );
    database
        .transaction(|transaction| {
            transaction.execute(
                "UPDATE routing_configs SET revision=?1 WHERE tool_id='codex'",
                [i64::MAX - 1],
            )?;
            Ok(())
        })
        .unwrap();
    request.operation_id = Uuid::new_v4();
    request.expected_revision = i64::MAX as u64 - 1;
    let saved = RoutingService::update_config(&database, &request).unwrap();
    assert_eq!(saved.revision, i64::MAX as u64);
    assert!(saved.failover_enabled);
    assert_eq!(
        RoutingService::update_config(&database, &request)
            .unwrap()
            .revision,
        saved.revision
    );
    request.operation_id = Uuid::new_v4();
    request.expected_revision = saved.revision;
    request.patch.failover_enabled = false;
    let error = RoutingService::update_config(&database, &request).unwrap_err();
    assert!(matches!(error.code, ErrorCode::Conflict));
    let revision: i64 = database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT revision FROM routing_configs WHERE tool_id='codex'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(revision, i64::MAX);
    assert!(
        database
            .get_routing_config(&ToolId::Codex)
            .unwrap()
            .failover_enabled
    );
    let operation_count: u32 = database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM operations WHERE operation_id=?1",
            [request.operation_id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(operation_count, 0);
}

#[test]
fn routing_shutdown_revision_overflow_preserves_binding_and_settings() {
    for (binding_revision, intent_revision) in [(i64::MAX, 7), (7, i64::MAX)] {
        let root = TestRoot::new();
        let database = Database::open(&root.paths).unwrap();
        database.transaction(|transaction| {
            transaction.execute(
                "INSERT INTO tool_bindings(tool_id,mode,revision,updated_at) VALUES('codex','routing',?1,0)",
                [binding_revision],
            )?;
            transaction.execute(
                "INSERT INTO settings(key,value_json,revision,updated_at) VALUES('routing.restore_modes','[]',?1,0)",
                [intent_revision],
            )?;
            Ok(())
        }).unwrap();
        assert!(matches!(
            database.prepare_routing_shutdown().unwrap_err().code,
            ErrorCode::Conflict
        ));
        let connection = database.connection.lock().unwrap();
        let binding: (String, i64, i64) = connection
            .query_row(
                "SELECT mode,revision,updated_at FROM tool_bindings WHERE tool_id='codex'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(binding, ("routing".into(), binding_revision, 0));
        let intent: (String, i64, i64) = connection.query_row(
            "SELECT value_json,revision,updated_at FROM settings WHERE key='routing.restore_modes'",
            [], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?)),
        ).unwrap();
        assert_eq!(intent, ("[]".into(), intent_revision, 0));
    }
}

#[test]
fn routing_restore_error_revision_overflow_preserves_existing_error() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    database.transaction(|transaction| {
        transaction.execute(
            "INSERT INTO settings(key,value_json,revision,updated_at) VALUES('routing.restore_error',?1,?2,0)",
            rusqlite::params![serde_json::to_string("existing recovery error").unwrap(),i64::MAX],
        )?;
        Ok(())
    }).unwrap();
    assert!(matches!(
        database.set_routing_restore_error(None).unwrap_err().code,
        ErrorCode::Conflict
    ));
    assert_eq!(
        database.routing_restore_error().unwrap().as_deref(),
        Some("existing recovery error")
    );
    let revision: i64 = database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT revision FROM settings WHERE key='routing.restore_error'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(revision, i64::MAX);
}

#[test]
fn routing_stop_receipt_rolls_back_when_restore_intent_revision_overflows() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let request = RoutingControlRequest {
        operation_id: Uuid::new_v4(),
        tool_id: ToolId::Codex,
        expected_revision: 0,
        action: RoutingAction::Stop,
        confirm: true,
    };
    database.begin_routing_control(&request).unwrap();
    database.transaction(|transaction| {
        transaction.execute(
            "INSERT INTO settings(key,value_json,revision,updated_at) VALUES('routing.restore_modes','[]',?1,0)",
            [i64::MAX],
        )?;
        Ok(())
    }).unwrap();
    let runtime = RoutingRuntime::default();
    let error = database
        .finish_routing_control(request.operation_id, Ok(&runtime.status(0)))
        .unwrap_err();
    assert!(matches!(error.code, ErrorCode::Conflict));
    let connection = database.connection.lock().unwrap();
    let receipt: (String, bool) = connection.query_row(
        "SELECT status,json_type(cursor_json,'$.result') IS NULL FROM operations WHERE operation_id=?1",
        [request.operation_id.to_string()], |row| Ok((row.get(0)?,row.get(1)?)),
    ).unwrap();
    assert_eq!(receipt, ("running".into(), true));
    let revision: i64 = connection
        .query_row(
            "SELECT revision FROM settings WHERE key='routing.restore_modes'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(revision, i64::MAX);
}

#[test]
fn routing_restore_revision_overflow_keeps_binding_and_restore_intent() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    database
        .transaction(|transaction| {
            transaction.execute(
                "INSERT INTO tool_bindings(tool_id,mode,revision,updated_at) VALUES('codex','direct',?1,0)",
                [i64::MAX],
            )?;
            transaction.execute(
                "INSERT INTO settings(key,value_json,revision,updated_at) VALUES('routing.restore_modes',?1,0,0)",
                [serde_json::json!([{
                    "toolId":"codex",
                    "mode":"routing",
                    "currentProviderId":null,
                    "directProviderId":null,
                    "bindingRevision": i64::MAX as u64 - 1
                }]).to_string()],
            )?;
            Ok(())
        })
        .unwrap();
    let error = database.restore_routing_intent().unwrap_err();
    assert!(matches!(error.code, ErrorCode::Conflict));
    let revision: i64 = database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT revision FROM tool_bindings WHERE tool_id='codex'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(revision, i64::MAX);
    assert!(database.has_routing_restore_intent().unwrap());
}

#[test]
fn routing_shutdown_and_resume_allow_last_sqlite_revision_and_idempotent_replay() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    database.transaction(|transaction| {
        transaction.execute(
            "INSERT INTO tool_bindings(tool_id,mode,revision,updated_at) VALUES('codex','routing',?1,0)",
            [i64::MAX - 2],
        )?;
        Ok(())
    }).unwrap();
    assert_eq!(database.prepare_routing_shutdown().unwrap(), 1);
    assert_eq!(database.prepare_routing_shutdown().unwrap(), 0);
    let direct = database.tool_binding(&ToolId::Codex).unwrap();
    assert!(matches!(direct.mode, ToolMode::Direct));
    assert_eq!(direct.revision, i64::MAX as u64 - 1);
    for _ in 0..2 {
        assert_eq!(database.restore_routing_intent().unwrap(), 1);
        let binding = database.tool_binding(&ToolId::Codex).unwrap();
        assert!(matches!(binding.mode, ToolMode::Routing));
        assert_eq!(binding.revision, i64::MAX as u64);
    }
}

#[test]
fn routing_restore_intent_rejects_non_routing_tool_before_mode_change() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    database
        .transaction(|transaction| {
            transaction.execute(
                "INSERT INTO tool_bindings(tool_id,mode,revision,updated_at) VALUES('hermes','routing',0,0)",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    let error = database.prepare_routing_shutdown_intent().unwrap_err();
    assert!(matches!(error.code, ErrorCode::UnsupportedFormat));
    assert!(matches!(
        database.tool_binding(&ToolId::Hermes).unwrap().mode,
        ToolMode::Routing
    ));
    database
        .connection
        .lock()
        .unwrap()
        .execute(
            "INSERT INTO settings(key,value_json,revision,updated_at) VALUES('routing.restore_modes',?1,0,0) ON CONFLICT(key) DO UPDATE SET value_json=excluded.value_json",
            [serde_json::json!([{"toolId":"hermes","mode":"routing","currentProviderId":null,"directProviderId":null,"bindingRevision":0}]).to_string()],
        )
        .unwrap();
    let error = database.restore_routing_intent().unwrap_err();
    assert!(matches!(error.code, ErrorCode::UnsupportedFormat));
}

#[test]
fn routing_resume_plan_rejects_non_routing_tool_intent_before_native_resume() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    database
        .transaction(|transaction| {
            transaction.execute(
                "INSERT INTO settings(key,value_json,revision,updated_at) VALUES('routing.restore_modes',?1,0,0)",
                [serde_json::json!([{"toolId":"hermes","mode":"routing","currentProviderId":null,"directProviderId":null,"bindingRevision":0}]).to_string()],
            )?;
            Ok(())
        })
        .unwrap();
    let error = database.routing_resume_plan().unwrap_err();
    assert!(matches!(error.code, ErrorCode::UnsupportedFormat));
}

#[test]
fn routing_queue_cas_replay_order_and_restart_preserve_aggregation() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let first = ProviderService::save(&database, &create_request("first")).unwrap();
    let second = ProviderService::save(&database, &create_request("second")).unwrap();
    allow_provider(&database, &first);
    allow_provider(&database, &second);
    database.transaction(|transaction| {
        transaction.execute("INSERT INTO routing_members(tool_id,provider_id,member_type,is_default,revision) VALUES('codex',?1,'aggregation',1,17)", [first.provider_id.to_string()])?;
        transaction.execute("INSERT INTO tool_bindings(tool_id,mode,updated_at) VALUES('codex','routing',0)", [])?;
        Ok(())
    }).unwrap();
    let request = write_request(vec![member(&second, true), member(&first, true)], 0);
    let saved = RoutingService::save_queue(&database, &request).unwrap();
    assert_eq!(saved.config.revision, 1);
    assert_eq!(
        saved.member_list[0].provider.provider_id,
        second.provider_id
    );
    assert_eq!(
        database
            .select_route_provider(&ToolId::Codex, "model-a", &[])
            .unwrap()
            .provider_id,
        second.provider_id
    );
    let replay = RoutingService::save_queue(&database, &request).unwrap();
    assert_eq!(replay.config.revision, 1);
    let mut conflict = request.clone();
    conflict.member_list.reverse();
    assert!(matches!(
        RoutingService::save_queue(&database, &conflict)
            .unwrap_err()
            .code,
        ErrorCode::OperationIdConflict
    ));
    conflict.operation_id = Uuid::new_v4();
    assert!(matches!(
        RoutingService::save_queue(&database, &conflict)
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    ));
    let mut reordered = request.clone();
    reordered.operation_id = Uuid::new_v4();
    reordered.expected_revision = 1;
    reordered.member_list.reverse();
    let saved = RoutingService::save_queue(&database, &reordered).unwrap();
    assert_eq!(saved.config.revision, 2);
    // 历史 failover 默认标记不能抢占用户顺序，聚合模式仍使用自己的默认成员。
    database.transaction(|transaction| {
        transaction.execute("UPDATE routing_members SET is_default=1 WHERE member_type='failover' AND provider_id=?1", [second.provider_id.to_string()])?;
        Ok(())
    }).unwrap();
    assert_eq!(
        database
            .select_route_provider(&ToolId::Codex, "model-a", &[])
            .unwrap()
            .provider_id,
        first.provider_id
    );
    drop(database);
    let database = Database::open(&root.paths).unwrap();
    let saved = RoutingService::queue(&database, &ToolId::Codex).unwrap();
    assert_eq!(saved.config.revision, 2);
    assert_eq!(saved.member_list[0].provider.provider_id, first.provider_id);
    let mut clear = write_request(Vec::new(), 2);
    let mut rejected = clear.clone();
    rejected.confirm = false;
    assert!(RoutingService::save_queue(&database, &rejected).is_err());
    let cleared = RoutingService::save_queue(&database, &clear).unwrap();
    assert_eq!(cleared.config.revision, 3);
    assert!(cleared.member_list.is_empty());
    assert!(
        database
            .select_route_provider(&ToolId::Codex, "model-a", &[])
            .is_err()
    );
    database
        .transaction(|transaction| {
            transaction.execute(
                "UPDATE tool_bindings SET mode='aggregation' WHERE tool_id='codex'",
                [],
            )?;
            let row: (bool, u64) = transaction.query_row(
                "SELECT is_default,revision FROM routing_members WHERE member_type='aggregation'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            assert_eq!(row, (true, 17));
            Ok(())
        })
        .unwrap();
    assert_eq!(
        database
            .select_route_provider(&ToolId::Codex, "model-a", &[])
            .unwrap()
            .provider_id,
        first.provider_id
    );
    clear.operation_id = Uuid::new_v4();
    assert!(matches!(
        RoutingService::save_queue(&database, &clear)
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    ));
}

#[test]
fn routing_model_alias_is_cas_protected_and_resolves_to_actual_model() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let provider = ProviderService::save(&database, &create_request("alias-provider")).unwrap();
    allow_provider(&database, &provider);
    database
        .transaction(|transaction| {
            transaction.execute(
                "INSERT INTO tool_bindings(tool_id,mode,updated_at) VALUES('codex','aggregation',0)",
                [],
            )?;
            transaction.execute(
                "INSERT INTO routing_members(tool_id,provider_id,member_type,enabled,is_default) VALUES('codex',?1,'aggregation',1,1)",
                [provider.provider_id.to_string()],
            )?;
            Ok(())
        })
        .unwrap();
    let request = RoutingModelAliasWriteRequest {
        operation_id: Uuid::new_v4(),
        tool_id: ToolId::Codex,
        alias: "fast".into(),
        provider_id: provider.provider_id,
        model_id: "model-a".into(),
        expected_revision: 0,
        confirm: true,
    };
    let saved = database.save_routing_model_alias(&request).unwrap();
    assert_eq!(saved.revision, 1);
    assert_eq!(
        database
            .select_route_provider(&ToolId::Codex, "fast", &[])
            .unwrap()
            .model_id,
        "model-a"
    );
    let replay = database.save_routing_model_alias(&request).unwrap();
    assert_eq!(replay.revision, 1);
    let mut stale = request.clone();
    stale.operation_id = Uuid::new_v4();
    stale.model_id = "model-a".into();
    assert!(matches!(
        database.save_routing_model_alias(&stale).unwrap_err().code,
        ErrorCode::Conflict
    ));
    database
        .delete_routing_model_alias(&RoutingModelAliasDeleteRequest {
            operation_id: Uuid::new_v4(),
            tool_id: ToolId::Codex,
            alias: "fast".into(),
            expected_revision: 1,
            confirm: true,
        })
        .unwrap();
    assert!(
        database
            .list_routing_model_aliases(&ToolId::Codex)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn routing_queue_validates_provider_versions_eligibility_and_references() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let provider = ProviderService::save(&database, &create_request("unverified")).unwrap();
    let mut request = write_request(vec![member(&provider, true)], 0);
    assert!(matches!(
        database.save_routing_queue(&request).unwrap_err().code,
        ErrorCode::Conflict
    ));
    request.member_list[0].enabled = false;
    let saved = database.save_routing_queue(&request).unwrap();
    assert_eq!(saved.config.revision, 1);
    let deletion = ProviderDeleteRequest {
        operation_id: Uuid::new_v4(),
        provider_id: provider.provider_id,
        expected_revision: provider.revision,
        confirm: true,
    };
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    assert!(matches!(
        ProviderService::delete(&database, &store, &deletion)
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    ));
    request.operation_id = Uuid::new_v4();
    request.expected_revision = 1;
    request.member_list[0].expected_provider_revision += 1;
    assert!(matches!(
        database.save_routing_queue(&request).unwrap_err().code,
        ErrorCode::Conflict
    ));
    request.member_list[0].expected_provider_revision = provider.revision;
    request.member_list.push(member(&provider, false));
    assert!(matches!(
        database.save_routing_queue(&request).unwrap_err().code,
        ErrorCode::InvalidInput
    ));
    request.member_list = vec![member(&provider, true)];
    allow_provider(&database, &provider);
    database.save_routing_queue(&request).unwrap();
    database
        .transaction(|transaction| {
            transaction.execute(
                "INSERT INTO tool_bindings(tool_id,mode,updated_at) VALUES('codex','routing',0)",
                [],
            )?;
            // 路由选择时仍需重新校验资格，不依赖保存时的 UI 快照。
            transaction.execute(
                "UPDATE providers SET verification_state='expired' WHERE id=?1",
                [provider.provider_id.to_string()],
            )?;
            Ok(())
        })
        .unwrap();
    assert!(
        database
            .select_route_provider(&ToolId::Codex, "model-a", &[])
            .is_err()
    );
    database
        .save_routing_queue(&write_request(Vec::new(), 2))
        .unwrap();
    ProviderService::delete(&database, &store, &deletion).unwrap();
}

#[test]
fn routing_queue_result_failure_rolls_back_members_and_revision() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let provider = ProviderService::save(&database, &create_request("rollback")).unwrap();
    database.transaction(|transaction| {
        transaction.execute_batch("CREATE TRIGGER fail_queue_result BEFORE INSERT ON operations BEGIN SELECT RAISE(ABORT,'injected'); END;")?;
        Ok(())
    }).unwrap();
    let request = write_request(vec![member(&provider, false)], 0);
    assert!(database.save_routing_queue(&request).is_err());
    let view = database.get_routing_queue(&ToolId::Codex).unwrap();
    assert_eq!(view.config.revision, 0);
    assert!(view.member_list.is_empty());
    database
        .transaction(|transaction| {
            transaction.execute_batch("DROP TRIGGER fail_queue_result")?;
            Ok(())
        })
        .unwrap();
    let saved = database.save_routing_queue(&request).unwrap();
    assert_eq!(saved.config.revision, 1);
}

#[test]
fn routing_queue_pending_credentials_block_enable_and_runtime_selection() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let provider = ProviderService::save(&database, &create_request("pending")).unwrap();
    allow_provider(&database, &provider);
    database
        .save_routing_queue(&write_request(vec![member(&provider, true)], 0))
        .unwrap();
    database.transaction(|transaction| {
        let operation_id=Uuid::new_v4().to_string();
        transaction.execute("INSERT INTO operations(operation_id,operation_kind,owner_kind,phase,status,created_at,updated_at) VALUES(?1,'credential','provider','running','running',0,0)",[&operation_id])?;
        transaction.execute("INSERT INTO credential_pending_operations(operation_id,owner_kind,owner_id,operation_type,previous_refs_json,target_refs_json,phase,created_at,updated_at) VALUES(?1,'provider',?2,'update','{}','{}','recovery_required',0,0)",rusqlite::params![operation_id,provider.provider_id.to_string()])?;
        transaction.execute("INSERT INTO tool_bindings(tool_id,mode,updated_at) VALUES('codex','routing',0)",[])?;
        Ok(())
    }).unwrap();
    assert!(
        database
            .select_route_provider(&ToolId::Codex, "model-a", &[])
            .is_err()
    );
    assert!(matches!(
        database
            .save_routing_queue(&write_request(vec![member(&provider, true)], 1))
            .unwrap_err()
            .code,
        ErrorCode::RecoveryRequired
    ));
    let disabled = database
        .save_routing_queue(&write_request(vec![member(&provider, false)], 1))
        .unwrap();
    assert!(!disabled.member_list[0].enabled);
}

#[test]
fn routing_queue_concurrent_absent_drafts_only_commit_once() {
    let root = TestRoot::new();
    let database = std::sync::Arc::new(Database::open(&root.paths).unwrap());
    let provider = ProviderService::save(&database, &create_request("concurrent")).unwrap();
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
    let task_list: Vec<_> = (0..2)
        .map(|_| {
            let database = database.clone();
            let barrier = barrier.clone();
            let request = write_request(vec![member(&provider, false)], 0);
            std::thread::spawn(move || {
                barrier.wait();
                database.save_routing_queue(&request)
            })
        })
        .collect();
    let result_list: Vec<_> = task_list
        .into_iter()
        .map(|task| task.join().unwrap())
        .collect();
    assert_eq!(
        result_list.iter().filter(|result| result.is_ok()).count(),
        1
    );
    assert!(
        result_list
            .iter()
            .any(|result| matches!(result,Err(error) if matches!(error.code,ErrorCode::Conflict)))
    );
}
