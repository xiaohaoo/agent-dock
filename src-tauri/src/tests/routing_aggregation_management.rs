use super::*;
use crate::application::routing_service::RoutingService;
use crate::application::tool_service::ToolService;
use crate::domain::routing::{
    RoutingAggregationWriteRequest, RoutingModelAliasWriteRequest, RoutingQueueMemberPatch,
};
use crate::domain::{ConfigIntent, ConfigWriteRequest, ErrorCode, ToolId, ToolMode};

fn member(provider: &ProviderView, enabled: bool) -> RoutingQueueMemberPatch {
    RoutingQueueMemberPatch {
        provider_id: provider.provider_id,
        expected_provider_revision: provider.revision,
        enabled,
    }
}

#[test]
fn aggregation_management_commits_default_and_mode_activation_uses_it() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let provider =
        ProviderService::save(&database, &create_request("aggregation-default")).unwrap();
    database.transaction(|transaction| {
        transaction.execute("UPDATE providers SET route_eligibility='allowed',verification_state='verified' WHERE id=?1", [provider.provider_id.to_string()])?;
        transaction.execute("INSERT INTO tool_bindings(tool_id,mode,revision,updated_at) VALUES('codex','direct',0,0)", [])?;
        Ok(())
    }).unwrap();
    let view = RoutingService::aggregation(&database, &ToolId::Codex).unwrap();
    let request = RoutingAggregationWriteRequest {
        operation_id: Uuid::new_v4(),
        tool_id: ToolId::Codex,
        expected_revision: view.config.revision,
        expected_binding_revision: view.binding_revision,
        member_list: vec![member(&provider, true)],
        default_provider_id: Some(provider.provider_id),
        confirm: true,
    };
    let saved = RoutingService::save_aggregation(&database, &request).unwrap();
    let replay = RoutingService::save_aggregation(&database, &request).unwrap();
    assert_eq!(replay.config.revision, saved.config.revision);
    assert_eq!(saved.default_provider_id, Some(provider.provider_id));
    let mode = ToolService::set_mode(
        &database,
        &ConfigWriteRequest {
            operation_id: Uuid::new_v4(),
            tool_id: ToolId::Codex,
            expected_revision: 0,
            expected_file_hashes: vec![],
            intent: ConfigIntent::SetMode {
                mode: ToolMode::Aggregation,
            },
            confirm: true,
        },
    )
    .unwrap();
    assert_eq!(mode.status, "committed_pending_native_projection");
    let binding = database.tool_binding(&ToolId::Codex).unwrap();
    assert!(matches!(binding.mode, ToolMode::Aggregation));
    assert_eq!(binding.current_provider_id, Some(provider.provider_id));
    assert_eq!(binding.route_provider_id, Some(provider.provider_id));
}

#[test]
fn aggregation_management_rejects_stale_default_and_alias_referenced_removal() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let first = ProviderService::save(&database, &create_request("aggregation-first")).unwrap();
    let second = ProviderService::save(&database, &create_request("aggregation-second")).unwrap();
    database.transaction(|transaction| {
        transaction.execute("UPDATE providers SET route_eligibility='allowed',verification_state='verified'", [])?;
        transaction.execute("INSERT INTO tool_bindings(tool_id,mode,revision,updated_at) VALUES('codex','direct',0,0)", [])?;
        Ok(())
    }).unwrap();
    let initial = RoutingService::aggregation(&database, &ToolId::Codex).unwrap();
    let saved = RoutingService::save_aggregation(
        &database,
        &RoutingAggregationWriteRequest {
            operation_id: Uuid::new_v4(),
            tool_id: ToolId::Codex,
            expected_revision: initial.config.revision,
            expected_binding_revision: initial.binding_revision,
            member_list: vec![member(&first, true), member(&second, false)],
            default_provider_id: Some(first.provider_id),
            confirm: true,
        },
    )
    .unwrap();
    let alias = RoutingService::save_model_alias(
        &database,
        &RoutingModelAliasWriteRequest {
            operation_id: Uuid::new_v4(),
            tool_id: ToolId::Codex,
            alias: "first-alias".into(),
            provider_id: first.provider_id,
            model_id: "model-a".into(),
            expected_revision: 0,
            confirm: true,
        },
    )
    .unwrap();
    let error = RoutingService::save_aggregation(
        &database,
        &RoutingAggregationWriteRequest {
            operation_id: Uuid::new_v4(),
            tool_id: ToolId::Codex,
            expected_revision: saved.config.revision,
            expected_binding_revision: saved.binding_revision,
            member_list: vec![member(&second, true)],
            default_provider_id: Some(second.provider_id),
            confirm: true,
        },
    )
    .unwrap_err();
    assert!(matches!(error.code, ErrorCode::Conflict));
    let stale = RoutingService::save_aggregation(
        &database,
        &RoutingAggregationWriteRequest {
            operation_id: Uuid::new_v4(),
            tool_id: ToolId::Codex,
            expected_revision: initial.config.revision,
            expected_binding_revision: initial.binding_revision,
            member_list: vec![member(&first, true)],
            default_provider_id: Some(first.provider_id),
            confirm: true,
        },
    )
    .unwrap_err();
    assert!(matches!(stale.code, ErrorCode::Conflict));
    assert_eq!(
        database.list_routing_model_aliases(&ToolId::Codex).unwrap()[0].revision,
        alias.revision
    );
}
