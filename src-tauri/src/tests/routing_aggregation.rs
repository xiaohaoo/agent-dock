use super::*;
use crate::application::routing_service::RoutingService;
use crate::domain::routing::{RoutingModelAliasDeleteRequest, RoutingModelAliasWriteRequest};
use crate::domain::routing::{RoutingModelAliasSuggestionRequest, RoutingModelAliasView};

#[test]
fn aggregation_alias_suggestion_persists_only_after_save_and_reuses_mapping_after_rename_and_reopen()
 {
    let fixture = AggregationFixture::new();
    let mut request = RoutingModelAliasSuggestionRequest {
        tool_id: ToolId::Codex,
        provider_id: fixture.alternate.provider_id,
        expected_provider_revision: fixture.alternate.revision,
        model_id: "model-b".into(),
    };
    let suggestion = RoutingService::suggest_model_alias(&fixture.database, &request).unwrap();
    assert_eq!(suggestion.alias, "ad-alternate-model-b");
    assert!(!suggestion.is_existing);
    assert!(
        fixture
            .database
            .list_routing_model_aliases(&ToolId::Codex)
            .unwrap()
            .is_empty()
    );
    let saved = fixture
        .database
        .save_routing_model_alias(&fixture.alias(&suggestion.alias))
        .unwrap();
    fixture
        .database
        .transaction(|transaction| {
            transaction.execute(
                "UPDATE providers SET name='renamed',revision=revision+1 WHERE id=?1",
                [request.provider_id.to_string()],
            )?;
            Ok(())
        })
        .unwrap();
    assert!(matches!(
        RoutingService::suggest_model_alias(&fixture.database, &request)
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    ));
    request.expected_provider_revision += 1;
    drop(fixture.database);
    let database = Database::open(&fixture.root.paths).unwrap();
    let repeated = RoutingService::suggest_model_alias(&database, &request).unwrap();
    assert!(repeated.is_existing);
    assert_eq!(repeated.alias, saved.alias);
    assert_eq!(
        database.list_routing_model_aliases(&ToolId::Codex).unwrap()[0].revision,
        saved.revision
    );
    assert_eq!(
        database
            .select_route_provider(&ToolId::Codex, &repeated.alias, &[])
            .unwrap()
            .provider_id,
        request.provider_id
    );
}

#[test]
fn aggregation_alias_suggestion_resolves_full_namespace_with_bounded_stable_hashes_and_unicode_slugs()
 {
    let request = RoutingModelAliasSuggestionRequest {
        tool_id: ToolId::Codex,
        provider_id: Uuid::from_u128(1),
        expected_provider_revision: 1,
        model_id: "模型 A::V2".into(),
    };
    let mut reserved_list = Vec::new();
    let default_model_list = vec!["ad-provider-a-v2".to_owned()];
    for suffix_length in [12, 20, 32, 64] {
        let candidate = request
            .suggest("服务商", &reserved_list, &default_model_list)
            .unwrap();
        assert_eq!(
            candidate.alias.len(),
            "ad-provider-a-v2-".len() + suffix_length
        );
        assert_eq!(
            candidate.alias,
            request
                .suggest("服务商", &reserved_list, &default_model_list)
                .unwrap()
                .alias
        );
        reserved_list.push(RoutingModelAliasView {
            tool_id: ToolId::Codex,
            alias: candidate.alias,
            provider_id: Uuid::from_u128(2),
            model_id: "other".into(),
            revision: 1,
        });
    }
    assert!(matches!(
        request
            .suggest("服务商", &reserved_list, &default_model_list)
            .unwrap_err()
            .code,
        ErrorCode::PathConflict
    ));
    reserved_list.reverse();
    assert!(matches!(
        request
            .suggest("服务商", &reserved_list, &default_model_list)
            .unwrap_err()
            .code,
        ErrorCode::PathConflict
    ));
    let mut long_request = request.clone();
    long_request.model_id = "M".repeat(200);
    let provider_name = "P".repeat(120);
    let base = long_request
        .suggest(&provider_name, &[], &[])
        .unwrap()
        .alias;
    let mut occupied_list = vec![base];
    for _ in 0..4 {
        let candidate = long_request
            .suggest(&provider_name, &[], &occupied_list)
            .unwrap();
        assert!(candidate.alias.len() <= 200);
        occupied_list.push(candidate.alias);
    }
    assert_eq!(occupied_list.last().unwrap().len(), 199);
    let empty_slug_request = RoutingModelAliasSuggestionRequest {
        model_id: "模型".into(),
        ..request
    };
    assert_eq!(
        empty_slug_request
            .suggest("服务商", &[], &[])
            .unwrap()
            .alias,
        "ad-provider-model"
    );
}

#[test]
fn aggregation_alias_suggestion_keeps_existing_names_and_refuses_historical_default_conflicts() {
    let request = RoutingModelAliasSuggestionRequest {
        tool_id: ToolId::Codex,
        provider_id: Uuid::from_u128(1),
        expected_provider_revision: 1,
        model_id: "model".into(),
    };
    let mut alias_list: Vec<_> = ["z-old", "a-old"]
        .into_iter()
        .map(|alias| RoutingModelAliasView {
            tool_id: ToolId::Codex,
            alias: alias.into(),
            provider_id: request.provider_id,
            model_id: request.model_id.clone(),
            revision: 2,
        })
        .collect();
    let saved = request.suggest("renamed", &alias_list, &[]).unwrap();
    assert_eq!(saved.alias, "a-old");
    assert!(saved.is_existing);
    alias_list.reverse();
    assert_eq!(
        request.suggest("renamed", &alias_list, &[]).unwrap().alias,
        saved.alias
    );
    assert!(matches!(
        request
            .suggest("renamed", &alias_list, &[saved.alias])
            .unwrap_err()
            .code,
        ErrorCode::PathConflict
    ));
    for alias in &mut alias_list {
        alias.tool_id = ToolId::ClaudeCode;
    }
    assert!(
        !request
            .suggest("renamed", &alias_list, &[])
            .unwrap()
            .is_existing
    );
}

#[test]
fn aggregation_alias_suggestion_rejects_ineligible_members_before_writing_any_alias_or_operation() {
    for state in [
        "unsupported_tool",
        "missing_member",
        "disabled_member",
        "disabled_provider",
        "unverified",
        "denied",
        "official_oauth",
        "missing_model",
        "default",
        "stale",
        "credential_pending",
    ] {
        let fixture = AggregationFixture::new();
        let mut request = RoutingModelAliasSuggestionRequest {
            tool_id: ToolId::Codex,
            provider_id: fixture.alternate.provider_id,
            expected_provider_revision: fixture.alternate.revision,
            model_id: "model-b".into(),
        };
        fixture.database.transaction(|transaction| {
            let provider_id = request.provider_id.to_string();
            match state {
                "missing_member" => { transaction.execute("DELETE FROM routing_members WHERE provider_id=?1", [&provider_id])?; }
                "disabled_member" => { transaction.execute("UPDATE routing_members SET enabled=0 WHERE provider_id=?1", [&provider_id])?; }
                "disabled_provider" => { transaction.execute("UPDATE providers SET enabled=0 WHERE id=?1", [&provider_id])?; }
                "unverified" => { transaction.execute("UPDATE providers SET verification_state='unverified' WHERE id=?1", [&provider_id])?; }
                "denied" => { transaction.execute("UPDATE providers SET route_eligibility='denied' WHERE id=?1", [&provider_id])?; }
                "official_oauth" => { transaction.execute("UPDATE providers SET category='official',auth_type='oauth' WHERE id=?1", [&provider_id])?; }
                "credential_pending" => {
                    let operation_id = Uuid::new_v4().to_string();
                    transaction.execute("INSERT INTO operations(operation_id,operation_kind,owner_kind,owner_id,phase,status,created_at,updated_at) VALUES(?1,'credential','provider',?2,'preparing','running',0,0)",rusqlite::params![operation_id,provider_id])?;
                    transaction.execute("INSERT INTO credential_pending_operations(operation_id,owner_kind,owner_id,operation_type,previous_refs_json,target_refs_json,phase,created_at,updated_at) VALUES(?1,'provider',?2,'update','[]','[]','prepared',0,0)",rusqlite::params![operation_id,provider_id])?;
                }
                _ => {}
            }
            Ok(())
        }).unwrap();
        match state {
            "unsupported_tool" => request.tool_id = ToolId::GeminiCli,
            "missing_model" => request.model_id = "missing".into(),
            "default" => {
                request.provider_id = fixture.default.provider_id;
                request.model_id = "model-a".into();
                request.expected_provider_revision = fixture.default.revision;
            }
            "stale" => request.expected_provider_revision += 1,
            _ => {}
        }
        let before: u64 = fixture
            .database
            .connection
            .lock()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM operations", [], |row| row.get(0))
            .unwrap();
        assert!(
            RoutingService::suggest_model_alias(&fixture.database, &request).is_err(),
            "{state}"
        );
        assert!(
            fixture
                .database
                .list_routing_model_aliases(&ToolId::Codex)
                .unwrap()
                .is_empty(),
            "{state}"
        );
        let after: u64 = fixture
            .database
            .connection
            .lock()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM operations", [], |row| row.get(0))
            .unwrap();
        assert_eq!(before, after, "{state}");
    }
}

#[test]
fn aggregation_alias_suggestion_does_not_reserve_names_and_save_rejects_concurrent_occupancy() {
    let fixture = AggregationFixture::new();
    let request = RoutingModelAliasSuggestionRequest {
        tool_id: ToolId::Codex,
        provider_id: fixture.alternate.provider_id,
        expected_provider_revision: fixture.alternate.revision,
        model_id: "model-b".into(),
    };
    let candidate = RoutingService::suggest_model_alias(&fixture.database, &request).unwrap();
    let mut competing = fixture.alias(&candidate.alias);
    competing.provider_id = fixture.default.provider_id;
    competing.model_id = "model-a".into();
    fixture
        .database
        .save_routing_model_alias(&competing)
        .unwrap();
    assert!(matches!(
        fixture
            .database
            .save_routing_model_alias(&fixture.alias(&candidate.alias))
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    ));
    let next = RoutingService::suggest_model_alias(&fixture.database, &request).unwrap();
    assert!(next.alias.starts_with(&(candidate.alias + "-")));
    assert_eq!(
        fixture
            .database
            .list_routing_model_aliases(&ToolId::Codex)
            .unwrap()
            .len(),
        1
    );
}

struct AggregationFixture {
    database: Database,
    default: ProviderView,
    alternate: ProviderView,
    root: TestRoot,
}

impl AggregationFixture {
    fn new() -> Self {
        let root = TestRoot::new();
        let database = Database::open(&root.paths).unwrap();
        let default = ProviderService::save(&database, &create_request("default")).unwrap();
        let mut request = create_request("alternate");
        request.patch.models.push("model-b".into());
        let alternate = ProviderService::save(&database, &request).unwrap();
        database.transaction(|transaction| {
            // 仅隔离数据库授予资格，不开放生产工具模型目录或原生投影。
            transaction.execute("UPDATE providers SET route_eligibility='allowed',verification_state='verified'",[])?;
            transaction.execute("INSERT INTO tool_bindings(tool_id,mode,current_provider_id,route_provider_id,updated_at) VALUES('codex','aggregation',?1,?1,0)",[default.provider_id.to_string()])?;
            for (index, provider) in [&default,&alternate].iter().enumerate() {
                transaction.execute("INSERT INTO routing_members(tool_id,provider_id,member_type,is_default,sort_order) VALUES('codex',?1,'aggregation',?2,?3)",rusqlite::params![provider.provider_id.to_string(),index==0,index as u64])?;
            }
            Ok(())
        }).unwrap();
        Self {
            database,
            default,
            alternate,
            root,
        }
    }

    fn alias(&self, alias: &str) -> RoutingModelAliasWriteRequest {
        RoutingModelAliasWriteRequest {
            operation_id: Uuid::new_v4(),
            tool_id: ToolId::Codex,
            alias: alias.into(),
            provider_id: self.alternate.provider_id,
            model_id: "model-b".into(),
            expected_revision: 0,
            confirm: true,
        }
    }
}

#[test]
fn routing_model_alias_validation_rejects_unsupported_tool() {
    let fixture = AggregationFixture::new();
    let mut request = fixture.alias("unsupported-tool-alias");
    request.tool_id = ToolId::GeminiCli;
    let error = fixture
        .database
        .save_routing_model_alias(&request)
        .unwrap_err();
    assert!(matches!(error.code, ErrorCode::UnsupportedFormat));
}

#[test]
fn aggregation_raw_model_is_default_only_alias_is_pinned_and_routing_ignores_aliases_after_reopen()
{
    let fixture = AggregationFixture::new();
    let alias = fixture.alias("ad-alternate-model-b");
    fixture.database.save_routing_model_alias(&alias).unwrap();
    let selected = fixture
        .database
        .select_route_provider(&ToolId::Codex, "model-a", &[])
        .unwrap();
    assert_eq!(selected.provider_id, fixture.default.provider_id);
    assert!(!selected.is_failover_member);
    assert!(matches!(
        fixture
            .database
            .select_route_provider(&ToolId::Codex, "model-b", &[])
            .unwrap_err()
            .code,
        ErrorCode::RouteNotFound
    ));
    let selected = fixture
        .database
        .select_route_provider(&ToolId::Codex, &alias.alias, &[])
        .unwrap();
    assert_eq!(
        (selected.provider_id, selected.model_id),
        (fixture.alternate.provider_id, "model-b".into())
    );
    assert!(matches!(
        fixture
            .database
            .select_route_provider(
                &ToolId::Codex,
                &alias.alias,
                &[fixture.alternate.provider_id]
            )
            .unwrap_err()
            .code,
        ErrorCode::RouteNotFound
    ));
    fixture.database.transaction(|transaction| {
        transaction.execute("UPDATE tool_bindings SET mode='routing' WHERE tool_id='codex'",[])?;
        transaction.execute("INSERT INTO routing_members(tool_id,provider_id,member_type) VALUES('codex',?1,'failover')",[fixture.alternate.provider_id.to_string()])?;
        Ok(())
    }).unwrap();
    assert!(matches!(
        fixture
            .database
            .select_route_provider(&ToolId::Codex, &alias.alias, &[])
            .unwrap_err()
            .code,
        ErrorCode::RouteNotFound
    ));
    let selected = fixture
        .database
        .select_route_provider(&ToolId::Codex, "model-b", &[])
        .unwrap();
    assert_eq!(selected.provider_id, fixture.alternate.provider_id);
    assert!(selected.is_failover_member);
    fixture
        .database
        .transaction(|transaction| {
            transaction.execute(
                "UPDATE tool_bindings SET mode='aggregation' WHERE tool_id='codex'",
                [],
            )?;
            for tool in [ToolId::ClaudeCode,ToolId::GeminiCli,ToolId::GrokBuild] {
                transaction.execute("INSERT INTO tool_bindings(tool_id,mode,updated_at) VALUES(?1,'aggregation',0)",[tool.as_str()])?;
                transaction.execute("INSERT INTO routing_members(tool_id,provider_id,member_type,is_default) VALUES(?1,?2,'aggregation',1)",rusqlite::params![tool.as_str(),fixture.default.provider_id.to_string()])?;
            }
            Ok(())
        })
        .unwrap();
    assert_eq!(
        fixture
            .database
            .select_route_provider(&ToolId::ClaudeCode, "model-a", &[])
            .unwrap()
            .provider_id,
        fixture.default.provider_id
    );
    for tool in [ToolId::GeminiCli, ToolId::GrokBuild] {
        assert!(matches!(
            fixture
                .database
                .select_route_provider(&tool, "model-a", &[])
                .unwrap_err()
                .code,
            ErrorCode::RouteNotFound
        ));
    }
    drop(fixture.database);
    let database = Database::open(&fixture.root.paths).unwrap();
    assert_eq!(
        database
            .select_route_provider(&ToolId::Codex, &alias.alias, &[])
            .unwrap()
            .provider_id,
        fixture.alternate.provider_id
    );
    assert_eq!(
        database.list_routing_model_aliases(&ToolId::Codex).unwrap()[0].alias,
        alias.alias
    );
}

#[test]
fn aggregation_unavailable_default_never_uses_other_members_or_failover_queue() {
    for state in [
        "missing_model",
        "disabled_member",
        "disabled_provider",
        "unverified",
        "open",
        "credential_pending",
        "missing_default",
    ] {
        let fixture = AggregationFixture::new();
        fixture.database.transaction(|transaction| {
            let provider_id = fixture.default.provider_id.to_string();
            transaction.execute("INSERT INTO routing_members(tool_id,provider_id,member_type) VALUES('codex',?1,'failover')",[fixture.alternate.provider_id.to_string()])?;
            match state {
                "missing_model" => { transaction.execute("DELETE FROM provider_models WHERE provider_id=?1",[&provider_id])?; }
                "disabled_member" => { transaction.execute("UPDATE routing_members SET enabled=0 WHERE provider_id=?1",[&provider_id])?; }
                "disabled_provider" => { transaction.execute("UPDATE providers SET enabled=0 WHERE id=?1",[&provider_id])?; }
                "unverified" => { transaction.execute("UPDATE providers SET verification_state='unverified' WHERE id=?1",[&provider_id])?; }
                "open" => { transaction.execute("INSERT INTO provider_health(tool_id,provider_id,state,opened_at,updated_at) VALUES('codex',?1,'open',?2,0)",rusqlite::params![provider_id,crate::domain::unix_millis()?])?; }
                "credential_pending" => {
                    let operation_id=Uuid::new_v4().to_string();
                    transaction.execute("INSERT INTO operations(operation_id,operation_kind,owner_kind,owner_id,phase,status,created_at,updated_at) VALUES(?1,'credential','provider',?2,'preparing','running',0,0)",rusqlite::params![operation_id,provider_id])?;
                    transaction.execute("INSERT INTO credential_pending_operations(operation_id,owner_kind,owner_id,operation_type,previous_refs_json,target_refs_json,phase,created_at,updated_at) VALUES(?1,'provider',?2,'update','[]','[]','prepared',0,0)",rusqlite::params![operation_id,provider_id])?;
                }
                "missing_default" => { transaction.execute("UPDATE routing_members SET is_default=0 WHERE provider_id=?1",[&provider_id])?; }
                _ => unreachable!(),
            }
            Ok(())
        }).unwrap();
        assert!(
            matches!(
                fixture
                    .database
                    .select_route_provider(&ToolId::Codex, "model-a", &[])
                    .unwrap_err()
                    .code,
                ErrorCode::RouteNotFound
            ),
            "{state}"
        );
        let other_health: u64 = fixture
            .database
            .connection
            .lock()
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM provider_health WHERE provider_id=?1",
                [fixture.alternate.provider_id.to_string()],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            other_health, 0,
            "{state}不能给其他成员租用探测或创建健康状态"
        );
    }
}

#[test]
fn aggregation_conflicts_roll_back_alias_default_switch_provider_models_and_replay_keeps_current_default()
 {
    let fixture = AggregationFixture::new();
    let conflict = fixture.alias("model-a");
    assert!(matches!(
        fixture
            .database
            .save_routing_model_alias(&conflict)
            .unwrap_err()
            .code,
        ErrorCode::PathConflict
    ));
    let alias = fixture.alias("model-b");
    let saved = fixture.database.save_routing_model_alias(&alias).unwrap();
    assert_eq!(saved.revision, 1);
    let switch = ConfigWriteRequest {
        operation_id: Uuid::new_v4(),
        tool_id: ToolId::Codex,
        expected_revision: 0,
        expected_file_hashes: Vec::new(),
        intent: ConfigIntent::SetProvider {
            provider_id: fixture.alternate.provider_id,
        },
        confirm: true,
    };
    assert!(matches!(
        fixture
            .database
            .switch_routing_provider(&switch)
            .unwrap_err()
            .code,
        ErrorCode::PathConflict
    ));
    let mut update = create_request("default");
    update.provider_id = Some(fixture.default.provider_id);
    update.patch.models.push("model-b".into());
    assert!(matches!(
        ProviderService::save(&fixture.database, &update)
            .unwrap_err()
            .code,
        ErrorCode::PathConflict
    ));
    let provider = fixture
        .database
        .get_provider(fixture.default.provider_id)
        .unwrap();
    assert_eq!(provider.revision, fixture.default.revision);
    assert_eq!(provider.models, vec!["model-a"]);
    {
        let connection = fixture.database.connection.lock().unwrap();
        let binding: (u64, String) = connection
            .query_row(
                "SELECT revision,current_provider_id FROM tool_bindings WHERE tool_id='codex'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(binding, (0, fixture.default.provider_id.to_string()));
        let operation_count: u64 = connection
            .query_row(
                "SELECT COUNT(*) FROM operations WHERE operation_id IN (?1,?2,?3)",
                rusqlite::params![
                    conflict.operation_id.to_string(),
                    switch.operation_id.to_string(),
                    update.operation_id.to_string()
                ],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(operation_count, 0, "冲突事务不得留下成功收据");
    }
    fixture.database.transaction(|transaction| {
        // 模拟旧数据库已有歧义：即使默认项熔断也不能把相同名字解释为别名。
        transaction.execute("INSERT INTO routing_model_aliases(tool_id,alias,provider_id,model_id,updated_at) VALUES('codex','model-a',?1,'model-b',0)",[fixture.alternate.provider_id.to_string()])?;
        transaction.execute("INSERT INTO provider_health(tool_id,provider_id,state,opened_at,updated_at) VALUES('codex',?1,'open',?2,0)",rusqlite::params![fixture.default.provider_id.to_string(),crate::domain::unix_millis()?])?;
        Ok(())
    }).unwrap();
    assert!(matches!(
        fixture
            .database
            .select_route_provider(&ToolId::Codex, "model-a", &[])
            .unwrap_err()
            .code,
        ErrorCode::PathConflict
    ));
    fixture
        .database
        .connection
        .lock()
        .unwrap()
        .execute(
            "DELETE FROM routing_model_aliases WHERE alias='model-a'",
            [],
        )
        .unwrap();
    let deletion = RoutingModelAliasDeleteRequest {
        operation_id: Uuid::new_v4(),
        tool_id: ToolId::Codex,
        alias: alias.alias,
        expected_revision: 1,
        confirm: true,
    };
    fixture
        .database
        .delete_routing_model_alias(&deletion)
        .unwrap();
    fixture
        .database
        .delete_routing_model_alias(&deletion)
        .unwrap();
    let stable = fixture.alias("stable-alias");
    fixture.database.save_routing_model_alias(&stable).unwrap();
    fixture.database.switch_routing_provider(&switch).unwrap();
    let back = ConfigWriteRequest {
        operation_id: Uuid::new_v4(),
        expected_revision: 1,
        intent: ConfigIntent::SetProvider {
            provider_id: fixture.default.provider_id,
        },
        ..switch.clone()
    };
    fixture.database.switch_routing_provider(&back).unwrap();
    fixture.database.switch_routing_provider(&switch).unwrap();
    let selected_alias = fixture
        .database
        .list_routing_model_aliases(&ToolId::Codex)
        .unwrap();
    assert_eq!(selected_alias.len(), 1);
    assert_eq!(
        (selected_alias[0].provider_id, selected_alias[0].revision),
        (fixture.alternate.provider_id, 1)
    );
    let current: String = fixture
        .database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT current_provider_id FROM tool_bindings WHERE tool_id='codex'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        current,
        fixture.default.provider_id.to_string(),
        "旧切换收据不能覆盖后续默认选择"
    );
}

#[test]
fn aggregation_alias_cas_credentials_and_native_takeover_guards_preserve_completed_replay() {
    let fixture = AggregationFixture::new();
    let request = fixture.alias("stable-alias");
    let saved = fixture.database.save_routing_model_alias(&request).unwrap();
    let stale = RoutingModelAliasWriteRequest {
        operation_id: Uuid::new_v4(),
        ..request.clone()
    };
    assert!(matches!(
        fixture
            .database
            .save_routing_model_alias(&stale)
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    ));
    fixture.database.transaction(|transaction| {
        let operation_id=Uuid::new_v4().to_string();
        transaction.execute("INSERT INTO operations(operation_id,operation_kind,owner_kind,owner_id,phase,status,created_at,updated_at) VALUES(?1,'credential','provider',?2,'preparing','running',0,0)",rusqlite::params![operation_id,fixture.alternate.provider_id.to_string()])?;
        transaction.execute("INSERT INTO credential_pending_operations(operation_id,owner_kind,owner_id,operation_type,previous_refs_json,target_refs_json,phase,created_at,updated_at) VALUES(?1,'provider',?2,'update','[]','[]','prepared',0,0)",rusqlite::params![operation_id,fixture.alternate.provider_id.to_string()])?;
        Ok(())
    }).unwrap();
    assert!(matches!(
        fixture
            .database
            .save_routing_model_alias(&fixture.alias("pending-alias"))
            .unwrap_err()
            .code,
        ErrorCode::RecoveryRequired
    ));
    assert_eq!(
        fixture
            .database
            .save_routing_model_alias(&request)
            .unwrap()
            .revision,
        saved.revision
    );
    assert!(matches!(
        fixture
            .database
            .select_route_provider(&ToolId::Codex, &request.alias, &[])
            .unwrap_err()
            .code,
        ErrorCode::RouteNotFound
    ));
    fixture
        .database
        .connection
        .lock()
        .unwrap()
        .execute("DELETE FROM credential_pending_operations", [])
        .unwrap();
    fixture.database.connection.lock().unwrap().execute("INSERT INTO settings(key,value_json,updated_at) VALUES('routing.active_takeover.codex','{}',0)",[]).unwrap();
    let deletion = RoutingModelAliasDeleteRequest {
        operation_id: Uuid::new_v4(),
        tool_id: ToolId::Codex,
        alias: request.alias.clone(),
        expected_revision: 1,
        confirm: true,
    };
    assert!(matches!(
        fixture
            .database
            .delete_routing_model_alias(&deletion)
            .unwrap_err()
            .code,
        ErrorCode::RecoveryRequired
    ));
    assert!(matches!(
        fixture
            .database
            .save_routing_model_alias(&fixture.alias("native-active"))
            .unwrap_err()
            .code,
        ErrorCode::RecoveryRequired
    ));
    assert_eq!(
        fixture
            .database
            .save_routing_model_alias(&request)
            .unwrap()
            .revision,
        saved.revision
    );
    let mut conflicting_replay = request.clone();
    conflicting_replay.model_id = "model-a".into();
    assert!(matches!(
        fixture
            .database
            .save_routing_model_alias(&conflicting_replay)
            .unwrap_err()
            .code,
        ErrorCode::OperationIdConflict
    ));
    assert_eq!(
        fixture
            .database
            .list_routing_model_aliases(&ToolId::Codex)
            .unwrap()
            .len(),
        1
    );
}
