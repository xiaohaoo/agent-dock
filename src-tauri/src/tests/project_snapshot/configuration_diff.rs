use super::*;
use crate::domain::project::{ProjectApplyResult, ProjectView};
use rusqlite::params;

fn reviewed_request(project: &ProjectView, preview: &ProjectApplyResult) -> ProjectApplyRequest {
    ProjectApplyRequest {
        operation_id: Uuid::new_v4(),
        project_id: project.project_id,
        snapshot_id: project.snapshot_id,
        expected_project_revision: Some(project.revision),
        expected_current_state_hash: Some(
            preview
                .configuration_diff
                .as_ref()
                .unwrap()
                .current_state_hash
                .clone(),
        ),
        resolution_list: Vec::new(),
        conflict_policy: ProjectConflictPolicy::ReplaceLocal,
        confirm: true,
    }
}

#[test]
fn project_configuration_diff_matches_committed_mode_provider_and_resource_bindings() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let fixture = seed(&database);
    database.transaction(|transaction| {
        transaction.execute("INSERT INTO prompt_bindings(prompt_id,tool_id,target_path,enabled,sort_order,revision) VALUES(?1,'codex','rules/AGENTS.md',0,11,13)", [fixture.prompt_id.to_string()])?;
        Ok(())
    }).unwrap();
    let mut snapshot = ProjectService::capture(&database, &[ToolId::Codex]).unwrap();
    let tool = &mut snapshot.tool_list[0];
    tool.provider_id = None;
    tool.provider_revision = None;
    tool.provider_binding = None;
    tool.resource_snapshot_list
        .retain(|resource| resource.resource_kind != ProjectResourceKind::Skill);
    for resource in &mut tool.resource_snapshot_list {
        if resource.target_path.as_deref() != Some("rules/AGENTS.md") {
            resource.enabled = !resource.enabled;
            resource.sort_order = 3;
        }
    }
    let project = save(&database, snapshot);
    let reviewed = preview(&database, &project);
    assert!(reviewed.conflict_list.is_empty());
    let diff = reviewed.configuration_diff.as_ref().unwrap();
    let tool = &diff.tool_list[0];
    assert_eq!(
        tool.current.as_ref().unwrap().provider_id,
        Some(fixture.provider_id)
    );
    assert_eq!(
        tool.current.as_ref().unwrap().mode,
        crate::domain::ToolMode::Direct
    );
    assert_eq!(tool.desired.provider_id, None);
    assert_eq!(tool.desired.mode, crate::domain::ToolMode::Direct);
    assert_eq!(tool.resource_change_list.len(), 3);
    let removed = tool
        .resource_change_list
        .iter()
        .find(|resource| resource.resource_id == fixture.skill_id)
        .unwrap();
    assert!(!removed.is_in_snapshot);
    assert!(!removed.desired.enabled);
    assert!(removed.current.as_ref().unwrap().enabled);
    assert!(
        !tool
            .resource_change_list
            .iter()
            .any(|resource| resource.target_path.as_deref() == Some("rules/AGENTS.md"))
    );
    let encoded = serde_json::to_string(diff).unwrap();
    assert!(!encoded.contains("PRIVATE-"));
    assert!(!encoded.contains("config_json"));
    let request = reviewed_request(&project, &reviewed);
    let committed = ProjectService::apply(&database, &request).unwrap();
    assert_eq!(
        serde_json::to_value(&committed.configuration_diff).unwrap(),
        serde_json::to_value(diff).unwrap()
    );
    let actual = ProjectService::capture(&database, &[ToolId::Codex]).unwrap();
    assert_eq!(actual.tool_list[0].provider_id, None);
    assert_eq!(actual.tool_list[0].mode, tool.desired.mode);
    for change in &tool.resource_change_list {
        let binding = actual.tool_list[0]
            .resource_snapshot_list
            .iter()
            .find(|resource| {
                resource.resource_id == change.resource_id
                    && resource.resource_kind == change.resource_kind
                    && resource.target_path == change.target_path
            })
            .unwrap();
        assert_eq!(binding.enabled, change.desired.enabled);
        if let Some(order) = change.desired.sort_order {
            assert_eq!(binding.sort_order, order);
        }
    }
    assert!(committed.native_projection_pending);
}

#[test]
fn project_configuration_diff_disables_omitted_prompt_and_resets_its_order_without_deleting_it() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let fixture = seed(&database);
    let mut snapshot = ProjectService::capture(&database, &[ToolId::Codex]).unwrap();
    snapshot.tool_list[0]
        .resource_snapshot_list
        .retain(|resource| resource.resource_kind != ProjectResourceKind::Prompt);
    let project = save(&database, snapshot);
    let reviewed = preview(&database, &project);
    let change =
        &reviewed.configuration_diff.as_ref().unwrap().tool_list[0].resource_change_list[0];
    assert_eq!(change.resource_id, fixture.prompt_id);
    assert_eq!(change.current.as_ref().unwrap().sort_order, Some(9));
    assert_eq!(change.desired.sort_order, Some(0));
    assert!(!change.desired.enabled);
    assert!(!change.is_in_snapshot);
    ProjectService::apply(&database, &reviewed_request(&project, &reviewed)).unwrap();
    let actual = ProjectService::capture(&database, &[ToolId::Codex]).unwrap();
    let binding = actual.tool_list[0]
        .resource_snapshot_list
        .iter()
        .find(|resource| resource.resource_id == fixture.prompt_id)
        .unwrap();
    assert!(!binding.enabled);
    assert_eq!(binding.sort_order, 0);
}

#[test]
fn project_configuration_diff_shows_mode_change_while_preserving_conflict_gate() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    seed(&database);
    let mut snapshot = ProjectService::capture(&database, &[ToolId::Codex]).unwrap();
    snapshot.tool_list[0].mode = crate::domain::ToolMode::Routing;
    let project = save(&database, snapshot);
    let reviewed = preview(&database, &project);
    let tool = &reviewed.configuration_diff.as_ref().unwrap().tool_list[0];
    assert_eq!(
        tool.current.as_ref().unwrap().mode,
        crate::domain::ToolMode::Direct
    );
    assert_eq!(tool.desired.mode, crate::domain::ToolMode::Routing);
    assert_eq!(reviewed.tool_conflict_list.len(), 1);
    assert!(matches!(
        ProjectService::apply(&database, &reviewed_request(&project, &reviewed))
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    ));
}

#[test]
fn project_configuration_diff_hash_is_stable_and_ignores_unbound_resources() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    seed(&database);
    let project = save(
        &database,
        ProjectService::capture(&database, &[ToolId::Codex]).unwrap(),
    );
    let first = preview(&database, &project).configuration_diff.unwrap();
    assert!(first.tool_list[0].resource_change_list.is_empty());
    assert_eq!(
        first.tool_list[0].current.as_ref(),
        Some(&first.tool_list[0].desired)
    );
    ProviderService::save(&database, &create_request("不相关 Provider")).unwrap();
    let second = preview(&database, &project).configuration_diff.unwrap();
    assert_eq!(first.current_state_hash, second.current_state_hash);
    assert_eq!(first.current_state_hash.len(), 64);
}

#[test]
fn project_configuration_diff_rejects_changed_observation_before_any_binding_or_receipt_write() {
    for mutation in [
        "INSERT INTO mcp_servers(id,name,config_json,revision,created_at,updated_at) VALUES('11111111-1111-4111-8111-111111111111','新增 MCP','{}',0,0,0); INSERT INTO mcp_bindings(mcp_id,tool_id,enabled,revision) VALUES('11111111-1111-4111-8111-111111111111','codex',1,0)",
        "DELETE FROM skill_bindings WHERE tool_id='codex'",
        "UPDATE prompt_bindings SET sort_order=88 WHERE tool_id='codex'",
        "UPDATE mcp_bindings SET revision=revision+1 WHERE tool_id='codex'",
        "UPDATE tool_bindings SET direct_provider_id=current_provider_id WHERE tool_id='codex'",
        "UPDATE prompts SET revision=revision+1",
        "UPDATE providers SET revision=revision+1",
    ] {
        let root = TestRoot::new();
        let database = Database::open(&root.paths).unwrap();
        seed(&database);
        let project = save(
            &database,
            ProjectService::capture(&database, &[ToolId::Codex]).unwrap(),
        );
        let request = reviewed_request(&project, &preview(&database, &project));
        database
            .transaction(|transaction| {
                transaction.execute_batch(mutation)?;
                Ok(())
            })
            .unwrap();
        let before = ProjectService::capture(&database, &[ToolId::Codex]).unwrap();
        let error = ProjectService::apply(&database, &request).unwrap_err();
        assert!(matches!(error.code, ErrorCode::Conflict), "{mutation}");
        assert!(error.message.contains("重新预检"));
        assert_eq!(
            serde_json::to_value(ProjectService::capture(&database, &[ToolId::Codex]).unwrap())
                .unwrap(),
            serde_json::to_value(before).unwrap()
        );
        let count: u64 = database
            .connection
            .lock()
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM operations WHERE operation_id=?1",
                [request.operation_id.to_string()],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 0);
    }
}

#[test]
fn project_configuration_diff_replays_original_receipt_after_database_reopen() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    seed(&database);
    let mut snapshot = ProjectService::capture(&database, &[ToolId::Codex]).unwrap();
    snapshot.tool_list[0].resource_snapshot_list[0].enabled = true;
    let project = save(&database, snapshot);
    let request = reviewed_request(&project, &preview(&database, &project));
    let committed = ProjectService::apply(&database, &request).unwrap();
    drop(database);
    let database = Database::open(&root.paths).unwrap();
    let replayed = ProjectService::apply(&database, &request).unwrap();
    assert_eq!(
        serde_json::to_value(&replayed).unwrap(),
        serde_json::to_value(&committed).unwrap()
    );
    assert_eq!(
        ProjectService::capture(&database, &[ToolId::Codex])
            .unwrap()
            .tool_list[0]
            .source_revision,
        18
    );
    let changed = ProjectApplyRequest {
        expected_current_state_hash: Some("f".repeat(64)),
        ..request
    };
    assert!(matches!(
        ProjectService::apply(&database, &changed).unwrap_err().code,
        ErrorCode::OperationIdConflict
    ));
}

#[test]
fn project_configuration_diff_preserves_legacy_receipt_without_inventing_an_empty_diff() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    seed(&database);
    let project = save(
        &database,
        ProjectService::capture(&database, &[ToolId::Codex]).unwrap(),
    );
    let request = ProjectApplyRequest {
        operation_id: Uuid::new_v4(),
        project_id: project.project_id,
        snapshot_id: project.snapshot_id,
        expected_project_revision: None,
        expected_current_state_hash: None,
        resolution_list: Vec::new(),
        conflict_policy: ProjectConflictPolicy::PreviewOnly,
        confirm: true,
    };
    ProjectService::apply(&database, &request).unwrap();
    database.transaction(|transaction| {
        transaction.execute("UPDATE operations SET cursor_json=json_remove(cursor_json,'$.result.configurationDiff') WHERE operation_id=?1", [request.operation_id.to_string()])?;
        Ok(())
    }).unwrap();
    assert!(
        ProjectService::apply(&database, &request)
            .unwrap()
            .configuration_diff
            .is_none()
    );
    assert!(
        !serde_json::to_string(&request)
            .unwrap()
            .contains("expectedCurrentStateHash")
    );
}

#[test]
fn project_configuration_diff_shows_missing_tool_and_path_binding_without_creating_them() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    seed(&database);
    let project = save(
        &database,
        ProjectService::capture(&database, &[ToolId::Codex]).unwrap(),
    );
    database
        .transaction(|transaction| {
            transaction.execute("DELETE FROM tool_bindings WHERE tool_id='codex'", [])?;
            transaction.execute("DELETE FROM prompt_bindings WHERE tool_id='codex'", [])?;
            Ok(())
        })
        .unwrap();
    let reviewed = preview(&database, &project);
    let tool = &reviewed.configuration_diff.as_ref().unwrap().tool_list[0];
    assert!(tool.current.is_none());
    assert_eq!(tool.resource_change_list.len(), 1);
    assert!(tool.resource_change_list[0].current.is_none());
    assert_eq!(
        tool.resource_change_list[0].target_path.as_deref(),
        Some("AGENTS.md")
    );
    assert!(!reviewed.conflict_list.is_empty());
    assert!(ProjectService::apply(&database, &reviewed_request(&project, &reviewed)).is_err());
}

#[test]
fn project_configuration_diff_validates_hash_and_requires_project_revision() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    seed(&database);
    let project = save(
        &database,
        ProjectService::capture(&database, &[ToolId::Codex]).unwrap(),
    );
    let mut request = reviewed_request(&project, &preview(&database, &project));
    for hash in [
        String::new(),
        "a".repeat(63),
        "a".repeat(65),
        "A".repeat(64),
        "密".repeat(64),
    ] {
        request.expected_current_state_hash = Some(hash);
        assert!(matches!(
            ProjectService::apply(&database, &request).unwrap_err().code,
            ErrorCode::InvalidInput
        ));
    }
    request.expected_current_state_hash = Some("a".repeat(64));
    request.expected_project_revision = None;
    assert!(matches!(
        ProjectService::apply(&database, &request).unwrap_err().code,
        ErrorCode::InvalidInput
    ));
}

#[test]
fn project_configuration_diff_keep_local_records_effective_changes_and_bounds_current_bindings() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let fixture = seed(&database);
    let project = save(
        &database,
        ProjectService::capture(&database, &[ToolId::Codex]).unwrap(),
    );
    database
        .transaction(|transaction| {
            transaction.execute(
                "UPDATE tool_bindings SET revision=revision+1 WHERE tool_id='codex'",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    let mut request = reviewed_request(&project, &preview(&database, &project));
    request.conflict_policy = ProjectConflictPolicy::KeepLocal;
    let result = ProjectService::apply(&database, &request).unwrap();
    assert!(result.configuration_diff.unwrap().tool_list.is_empty());
    assert!(!result.native_projection_pending);
    database.transaction(|transaction| {
        for index in 0..512 {
            transaction.execute("INSERT INTO prompt_bindings(prompt_id,tool_id,target_path,enabled,sort_order,revision) VALUES(?1,'codex',?2,0,0,0)", params![fixture.prompt_id.to_string(), format!("rules/{index}.md")])?;
        }
        Ok(())
    }).unwrap();
    let request = ProjectApplyRequest {
        operation_id: Uuid::new_v4(),
        expected_current_state_hash: None,
        resolution_list: Vec::new(),
        conflict_policy: ProjectConflictPolicy::PreviewOnly,
        ..request
    };
    assert!(matches!(
        ProjectService::apply(&database, &request).unwrap_err().code,
        ErrorCode::InvalidInput
    ));
}
