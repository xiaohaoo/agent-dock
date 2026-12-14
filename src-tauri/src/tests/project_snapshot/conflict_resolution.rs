use super::*;
use crate::domain::project::{
    ProjectApplyResult, ProjectConflictChoice, ProjectConflictResolution, ProjectConflictTarget,
    ProjectView,
};

fn reviewed_request(
    project: &ProjectView,
    result: &ProjectApplyResult,
    choice: ProjectConflictChoice,
) -> ProjectApplyRequest {
    ProjectApplyRequest {
        operation_id: Uuid::new_v4(),
        project_id: project.project_id,
        snapshot_id: project.snapshot_id,
        expected_project_revision: Some(project.revision),
        expected_current_state_hash: Some(
            result
                .configuration_diff
                .as_ref()
                .unwrap()
                .current_state_hash
                .clone(),
        ),
        resolution_list: result
            .resolution_option_list
            .iter()
            .map(|option| ProjectConflictResolution {
                target: option.target.clone(),
                choice,
            })
            .collect(),
        conflict_policy: ProjectConflictPolicy::PreviewOnly,
        confirm: true,
    }
}

#[test]
fn project_resolution_reviews_mixed_current_versions_without_writing_then_applies_saved_binding_values()
 {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    seed(&database);
    let mut snapshot = ProjectService::capture(&database, &[ToolId::Codex]).unwrap();
    for resource in &mut snapshot.tool_list[0].resource_snapshot_list {
        resource.enabled = !resource.enabled;
        resource.sort_order = 3;
    }
    let project = save(&database, snapshot);
    database.transaction(|transaction| {
        transaction.execute_batch("UPDATE tool_bindings SET revision=18 WHERE tool_id='codex'; UPDATE providers SET revision=4; UPDATE mcp_servers SET revision=5; UPDATE prompt_bindings SET revision=8,sort_order=44 WHERE tool_id='codex'")?;
        Ok(())
    }).unwrap();
    let initial = preview(&database, &project);
    assert_eq!(initial.resolution_option_list.len(), 4);
    assert!(
        initial
            .resolution_option_list
            .iter()
            .all(|option| option.can_use_current)
    );
    let before = ProjectService::capture(&database, &[ToolId::Codex]).unwrap();
    let mut request = reviewed_request(&project, &initial, ProjectConflictChoice::UseCurrent);
    let reviewed = ProjectService::apply(&database, &request).unwrap();
    assert!(reviewed.resolutions_reviewed);
    assert_eq!(reviewed.status, "preview");
    assert_eq!(
        serde_json::to_value(ProjectService::capture(&database, &[ToolId::Codex]).unwrap())
            .unwrap(),
        serde_json::to_value(&before).unwrap()
    );
    assert_eq!(
        reviewed
            .configuration_diff
            .as_ref()
            .unwrap()
            .current_state_hash,
        initial
            .configuration_diff
            .as_ref()
            .unwrap()
            .current_state_hash
    );
    request.operation_id = Uuid::new_v4();
    request.conflict_policy = ProjectConflictPolicy::AskEach;
    let committed = ProjectService::apply(&database, &request).unwrap();
    assert!(committed.native_projection_pending);
    assert_eq!(committed.validated_tool_list, vec![ToolId::Codex]);
    assert_eq!(
        serde_json::to_value(&committed.configuration_diff).unwrap(),
        serde_json::to_value(&reviewed.configuration_diff).unwrap()
    );
    let actual = ProjectService::capture(&database, &[ToolId::Codex]).unwrap();
    assert_eq!(actual.tool_list[0].source_revision, 19);
    assert_eq!(actual.tool_list[0].provider_revision, Some(4));
    for (current, previous) in actual.tool_list[0]
        .resource_snapshot_list
        .iter()
        .zip(&before.tool_list[0].resource_snapshot_list)
    {
        assert_ne!(current.enabled, previous.enabled);
        assert_eq!(current.binding_revision, previous.binding_revision + 1);
        if current.resource_kind == ProjectResourceKind::Prompt {
            assert_eq!(current.sort_order, 3);
        }
    }
}

#[test]
fn project_resolution_keeps_entire_resource_including_extra_paths_and_only_preserves_selected_binding()
 {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let fixture = seed(&database);
    let mut snapshot = ProjectService::capture(&database, &[ToolId::Codex]).unwrap();
    for resource in &mut snapshot.tool_list[0].resource_snapshot_list {
        resource.enabled = !resource.enabled;
    }
    let project = save(&database, snapshot);
    database.transaction(|transaction| {
        transaction.execute_batch("UPDATE prompts SET revision=7; UPDATE prompt_bindings SET revision=8,sort_order=44; UPDATE mcp_bindings SET revision=6,enabled=1")?;
        transaction.execute("INSERT INTO prompt_bindings(prompt_id,tool_id,target_path,enabled,sort_order,revision) VALUES(?1,'codex','rules/AGENTS.md',1,99,0)", [fixture.prompt_id.to_string()])?;
        Ok(())
    }).unwrap();
    let initial = preview(&database, &project);
    assert_eq!(initial.resolution_option_list.len(), 3);
    let mut request = reviewed_request(&project, &initial, ProjectConflictChoice::KeepLocal);
    request.conflict_policy = ProjectConflictPolicy::AskEach;
    let result = ProjectService::apply(&database, &request).unwrap();
    let actual = ProjectService::capture(&database, &[ToolId::Codex]).unwrap();
    let resource_list = &actual.tool_list[0].resource_snapshot_list;
    let prompt_list: Vec<_> = resource_list
        .iter()
        .filter(|resource| resource.resource_kind == ProjectResourceKind::Prompt)
        .collect();
    assert_eq!(prompt_list.len(), 2);
    assert!(prompt_list.iter().all(|resource| resource.enabled));
    assert_eq!(prompt_list[0].sort_order, 44);
    assert_eq!(prompt_list[1].sort_order, 99);
    assert!(
        resource_list
            .iter()
            .find(|resource| resource.resource_id == fixture.mcp_id)
            .unwrap()
            .enabled
    );
    assert!(
        !resource_list
            .iter()
            .find(|resource| resource.resource_id == fixture.skill_id)
            .unwrap()
            .enabled
    );
    let diff = result.configuration_diff.unwrap();
    assert_eq!(diff.tool_list[0].resource_change_list.len(), 1);
    assert_eq!(
        diff.tool_list[0].resource_change_list[0].resource_kind,
        ProjectResourceKind::Skill
    );
}

#[test]
fn project_resolution_keep_tool_skips_every_binding_and_retains_original_scope_hash() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    seed(&database);
    let project = save(
        &database,
        ProjectService::capture(&database, &[ToolId::Codex]).unwrap(),
    );
    database
        .transaction(|transaction| {
            transaction.execute_batch(
                "UPDATE tool_bindings SET revision=18; UPDATE providers SET revision=4",
            )?;
            Ok(())
        })
        .unwrap();
    let initial = preview(&database, &project);
    let before = ProjectService::capture(&database, &[ToolId::Codex]).unwrap();
    let mut request = reviewed_request(&project, &initial, ProjectConflictChoice::KeepLocal);
    let review = ProjectService::apply(&database, &request).unwrap();
    assert!(
        review
            .configuration_diff
            .as_ref()
            .unwrap()
            .tool_list
            .is_empty()
    );
    assert_eq!(
        review
            .configuration_diff
            .as_ref()
            .unwrap()
            .current_state_hash,
        request
            .expected_current_state_hash
            .as_ref()
            .unwrap()
            .as_str()
    );
    request.operation_id = Uuid::new_v4();
    request.conflict_policy = ProjectConflictPolicy::AskEach;
    let committed = ProjectService::apply(&database, &request).unwrap();
    assert_eq!(committed.status, "committed");
    assert!(!committed.native_projection_pending);
    assert!(committed.validated_tool_list.is_empty());
    assert_eq!(
        serde_json::to_value(ProjectService::capture(&database, &[ToolId::Codex]).unwrap())
            .unwrap(),
        serde_json::to_value(before).unwrap()
    );
}

#[test]
fn project_resolution_rejects_incomplete_duplicate_extra_unavailable_and_inconsistent_choices() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    seed(&database);
    let project = save(
        &database,
        ProjectService::capture(&database, &[ToolId::Codex]).unwrap(),
    );
    database.transaction(|transaction| { transaction.execute_batch("UPDATE tool_bindings SET revision=18; UPDATE prompts SET revision=7; UPDATE prompt_bindings SET revision=8; DELETE FROM skill_bindings")?; Ok(()) }).unwrap();
    let initial = preview(&database, &project);
    let valid = reviewed_request(&project, &initial, ProjectConflictChoice::KeepLocal);
    for scenario in 0..6 {
        let mut request = valid.clone();
        request.operation_id = Uuid::new_v4();
        match scenario {
            0 => {
                request.resolution_list.pop();
            }
            1 => {
                request.resolution_list[1] = request.resolution_list[0].clone();
            }
            2 => {
                request.resolution_list[1].target = ProjectConflictTarget::ToolBinding {
                    tool_id: ToolId::Hermes,
                };
            }
            3 => {
                request.resolution_list.last_mut().unwrap().choice =
                    ProjectConflictChoice::UseCurrent;
            }
            4 => {
                request.resolution_list[1].choice = ProjectConflictChoice::UseCurrent;
            }
            _ => {
                request.resolution_list[0].choice = ProjectConflictChoice::UseCurrent;
                request.resolution_list[2].choice = ProjectConflictChoice::UseCurrent;
            }
        }
        assert!(
            ProjectService::apply(&database, &request).is_err(),
            "场景 {scenario}"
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
    let mut missing_hash = valid;
    missing_hash.expected_current_state_hash = None;
    assert!(matches!(
        ProjectService::apply(&database, &missing_hash)
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    ));
}

#[test]
fn project_resolution_rejects_drift_for_both_resolution_preview_and_commit() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    seed(&database);
    let project = save(
        &database,
        ProjectService::capture(&database, &[ToolId::Codex]).unwrap(),
    );
    database
        .transaction(|transaction| {
            transaction.execute_batch("UPDATE providers SET revision=4")?;
            Ok(())
        })
        .unwrap();
    let initial = preview(&database, &project);
    let mut request = reviewed_request(&project, &initial, ProjectConflictChoice::UseCurrent);
    database
        .transaction(|transaction| {
            transaction.execute_batch("UPDATE mcp_bindings SET enabled=1,revision=6")?;
            Ok(())
        })
        .unwrap();
    for policy in [
        ProjectConflictPolicy::PreviewOnly,
        ProjectConflictPolicy::AskEach,
    ] {
        request.conflict_policy = policy;
        let error = ProjectService::apply(&database, &request).unwrap_err();
        assert!(matches!(error.code, ErrorCode::Conflict));
        assert!(error.message.contains("重新预检"));
    }
}

#[test]
fn project_resolution_isolates_same_resource_between_tools_and_deduplicates_multiple_path_entity_conflicts()
 {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let fixture = seed(&database);
    database.transaction(|transaction| {
        transaction.execute("INSERT INTO tool_bindings(tool_id,mode,current_provider_id,revision,updated_at) VALUES('claude_code','direct',?1,17,0)", [fixture.provider_id.to_string()])?;
        transaction.execute("INSERT INTO prompt_bindings(prompt_id,tool_id,target_path,enabled,sort_order,revision) VALUES(?1,'claude_code','CLAUDE.md',1,9,7)", [fixture.prompt_id.to_string()])?;
        transaction.execute("INSERT INTO prompt_bindings(prompt_id,tool_id,target_path,enabled,sort_order,revision) VALUES(?1,'codex','rules/AGENTS.md',1,9,7)", [fixture.prompt_id.to_string()])?;
        Ok(())
    }).unwrap();
    let mut snapshot =
        ProjectService::capture(&database, &[ToolId::Codex, ToolId::ClaudeCode]).unwrap();
    for tool in &mut snapshot.tool_list {
        for resource in &mut tool.resource_snapshot_list {
            resource.enabled = false;
        }
    }
    let project = save(&database, snapshot);
    database
        .transaction(|transaction| {
            transaction.execute_batch("UPDATE prompts SET revision=7")?;
            Ok(())
        })
        .unwrap();
    let initial = preview(&database, &project);
    assert_eq!(initial.conflict_list.len(), 3);
    assert_eq!(initial.resolution_option_list.len(), 2);
    let mut request = reviewed_request(&project, &initial, ProjectConflictChoice::KeepLocal);
    request
        .resolution_list
        .iter_mut()
        .filter(|resolution| resolution.target.tool_id() == &ToolId::Codex)
        .for_each(|resolution| resolution.choice = ProjectConflictChoice::UseCurrent);
    request.conflict_policy = ProjectConflictPolicy::AskEach;
    ProjectService::apply(&database, &request).unwrap();
    let actual = ProjectService::capture(&database, &[ToolId::Codex, ToolId::ClaudeCode]).unwrap();
    assert!(
        actual.tool_list[0]
            .resource_snapshot_list
            .iter()
            .filter(|resource| resource.resource_kind == ProjectResourceKind::Prompt)
            .all(|resource| !resource.enabled)
    );
    assert!(actual.tool_list[1].resource_snapshot_list[0].enabled);
}

#[test]
fn project_resolution_preserves_legacy_ambiguous_bindings_without_guessing_a_resource_kind() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let fixture = seed(&database);
    database.transaction(|transaction| {
        transaction.execute("INSERT INTO skills(id,name,install_path,revision,created_at,updated_at) VALUES(?1,'同ID Skill','config/skills/collision',1,0,0)", [fixture.mcp_id.to_string()])?;
        transaction.execute("INSERT INTO skill_bindings(skill_id,tool_id,target_path,enabled,revision) VALUES(?1,'codex','skills/collision',1,0)", [fixture.mcp_id.to_string()])?;
        Ok(())
    }).unwrap();
    let mut snapshot = ProjectService::capture(&database, &[ToolId::Codex]).unwrap();
    snapshot.tool_list[0].resource_snapshot_list.clear();
    snapshot.tool_list[0].resource_id_list.push(fixture.mcp_id);
    let project = save(&database, snapshot);
    let initial = preview(&database, &project);
    assert_eq!(initial.resolution_option_list.len(), 1);
    assert!(!initial.resolution_option_list[0].can_use_current);
    assert_eq!(
        initial.resolution_option_list[0].state,
        ProjectConflictState::Ambiguous
    );
    let mut request = reviewed_request(&project, &initial, ProjectConflictChoice::KeepLocal);
    request.conflict_policy = ProjectConflictPolicy::AskEach;
    ProjectService::apply(&database, &request).unwrap();
    let actual = ProjectService::capture(&database, &[ToolId::Codex]).unwrap();
    assert!(
        actual.tool_list[0]
            .resource_snapshot_list
            .iter()
            .find(
                |resource| resource.resource_kind == ProjectResourceKind::Skill
                    && resource.resource_id == fixture.mcp_id
            )
            .unwrap()
            .enabled
    );
    assert!(
        !actual.tool_list[0]
            .resource_snapshot_list
            .iter()
            .find(|resource| resource.resource_kind == ProjectResourceKind::Mcp)
            .unwrap()
            .enabled
    );
}

#[test]
fn project_resolution_keeps_missing_bindings_without_creating_resources_or_binding_rows() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let fixture = seed(&database);
    let project = save(
        &database,
        ProjectService::capture(&database, &[ToolId::Codex]).unwrap(),
    );
    database
        .transaction(|transaction| {
            transaction.execute_batch("DELETE FROM prompt_bindings; DELETE FROM skills")?;
            Ok(())
        })
        .unwrap();
    let initial = preview(&database, &project);
    assert_eq!(initial.resolution_option_list.len(), 3);
    assert!(
        initial
            .resolution_option_list
            .iter()
            .all(|option| !option.can_use_current)
    );
    let mut request = reviewed_request(&project, &initial, ProjectConflictChoice::KeepLocal);
    request.conflict_policy = ProjectConflictPolicy::AskEach;
    let result = ProjectService::apply(&database, &request).unwrap();
    assert!(result.resolutions_reviewed);
    let connection = database.connection.lock().unwrap();
    assert_eq!(
        connection
            .query_row("SELECT COUNT(*) FROM prompt_bindings", [], |row| row
                .get::<_, u64>(0))
            .unwrap(),
        0
    );
    assert_eq!(
        connection
            .query_row(
                "SELECT COUNT(*) FROM skills WHERE id=?1",
                [fixture.skill_id.to_string()],
                |row| row.get::<_, u64>(0)
            )
            .unwrap(),
        0
    );
    assert_eq!(
        connection
            .query_row(
                "SELECT COUNT(*) FROM skill_bindings WHERE skill_id=?1",
                [fixture.skill_id.to_string()],
                |row| row.get::<_, u64>(0)
            )
            .unwrap(),
        0
    );
}

#[test]
fn project_resolution_keep_provider_preserves_current_selection_while_other_tool_settings_apply() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    seed(&database);
    let mut snapshot = ProjectService::capture(&database, &[ToolId::Codex]).unwrap();
    snapshot.tool_list[0].resource_snapshot_list[0].enabled = true;
    let project = save(&database, snapshot);
    let current = ProviderService::save(&database, &create_request("当前其他 Provider")).unwrap();
    database
        .transaction(|transaction| {
            transaction.execute(
                "UPDATE tool_bindings SET current_provider_id=?1,revision=18 WHERE tool_id='codex'",
                [current.provider_id.to_string()],
            )?;
            transaction.execute(
                "UPDATE providers SET revision=revision+1 WHERE id<>?1",
                [current.provider_id.to_string()],
            )?;
            Ok(())
        })
        .unwrap();
    let initial = preview(&database, &project);
    let mut request = reviewed_request(&project, &initial, ProjectConflictChoice::KeepLocal);
    request
        .resolution_list
        .iter_mut()
        .filter(|resolution| matches!(resolution.target, ProjectConflictTarget::ToolBinding { .. }))
        .for_each(|resolution| resolution.choice = ProjectConflictChoice::UseCurrent);
    request.conflict_policy = ProjectConflictPolicy::AskEach;
    let result = ProjectService::apply(&database, &request).unwrap();
    assert_eq!(
        result.configuration_diff.unwrap().tool_list[0]
            .desired
            .provider_id,
        Some(current.provider_id)
    );
    let actual = ProjectService::capture(&database, &[ToolId::Codex]).unwrap();
    assert_eq!(actual.tool_list[0].provider_id, Some(current.provider_id));
    assert!(actual.tool_list[0].resource_snapshot_list[0].enabled);
}

#[test]
fn project_resolution_missing_tool_can_only_be_kept_without_recreating_its_binding() {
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
            Ok(())
        })
        .unwrap();
    let initial = preview(&database, &project);
    assert_eq!(initial.resolution_option_list.len(), 1);
    assert!(!initial.resolution_option_list[0].can_use_current);
    let mut request = reviewed_request(&project, &initial, ProjectConflictChoice::KeepLocal);
    request.conflict_policy = ProjectConflictPolicy::AskEach;
    let result = ProjectService::apply(&database, &request).unwrap();
    assert_eq!(result.status, "committed");
    assert!(result.configuration_diff.unwrap().tool_list.is_empty());
    assert_eq!(
        database
            .connection
            .lock()
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM tool_bindings WHERE tool_id='codex'",
                [],
                |row| row.get::<_, u64>(0)
            )
            .unwrap(),
        0
    );
}

#[test]
fn project_resolution_rolls_back_sql_failure_retries_original_request_and_replays_after_reopen() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    seed(&database);
    let mut snapshot = ProjectService::capture(&database, &[ToolId::Codex]).unwrap();
    snapshot.tool_list[0].resource_snapshot_list[0].enabled = true;
    let project = save(&database, snapshot);
    database.transaction(|transaction| { transaction.execute_batch("UPDATE providers SET revision=4; CREATE TRIGGER i294_fail BEFORE UPDATE ON prompt_bindings BEGIN SELECT RAISE(ABORT,'fixture'); END;")?; Ok(()) }).unwrap();
    let initial = preview(&database, &project);
    let mut request = reviewed_request(&project, &initial, ProjectConflictChoice::UseCurrent);
    request.conflict_policy = ProjectConflictPolicy::AskEach;
    let before = ProjectService::capture(&database, &[ToolId::Codex]).unwrap();
    assert!(ProjectService::apply(&database, &request).is_err());
    assert_eq!(
        serde_json::to_value(ProjectService::capture(&database, &[ToolId::Codex]).unwrap())
            .unwrap(),
        serde_json::to_value(before).unwrap()
    );
    database
        .transaction(|transaction| {
            transaction.execute_batch("DROP TRIGGER i294_fail")?;
            Ok(())
        })
        .unwrap();
    let committed = ProjectService::apply(&database, &request).unwrap();
    drop(database);
    let database = Database::open(&root.paths).unwrap();
    assert_eq!(
        serde_json::to_value(ProjectService::apply(&database, &request).unwrap()).unwrap(),
        serde_json::to_value(committed).unwrap()
    );
    let mut changed_request = request.clone();
    changed_request.resolution_list[0].choice = ProjectConflictChoice::KeepLocal;
    assert!(matches!(
        ProjectService::apply(&database, &changed_request)
            .unwrap_err()
            .code,
        ErrorCode::OperationIdConflict
    ));
    let rollback = ProjectService::rollback_apply(
        &database,
        &ProjectApplyRollbackRequest {
            operation_id: request.operation_id,
            confirm: true,
        },
    )
    .unwrap();
    assert_eq!(rollback.restored_tool_count, 1);
    assert_eq!(rollback.restored_resource_count, 3);
    assert!(
        !ProjectService::capture(&database, &[ToolId::Codex])
            .unwrap()
            .tool_list[0]
            .resource_snapshot_list[0]
            .enabled
    );
}

#[test]
fn project_resolution_use_current_applies_snapshot_mode_after_explicit_mode_conflict_choice() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let fixture = seed(&database);
    let mut snapshot = ProjectService::capture(&database, &[ToolId::Codex]).unwrap();
    snapshot.tool_list[0].mode = crate::domain::ToolMode::Routing;
    let project = save(&database, snapshot);
    let initial = preview(&database, &project);
    assert_eq!(initial.resolution_option_list.len(), 1);
    assert!(initial.resolution_option_list[0].can_use_current);
    let mut request = reviewed_request(&project, &initial, ProjectConflictChoice::UseCurrent);
    let reviewed = ProjectService::apply(&database, &request).unwrap();
    assert_eq!(
        reviewed.configuration_diff.unwrap().tool_list[0]
            .desired
            .mode,
        crate::domain::ToolMode::Routing
    );
    request.operation_id = Uuid::new_v4();
    request.conflict_policy = ProjectConflictPolicy::AskEach;
    assert!(
        ProjectService::apply(&database, &request)
            .unwrap()
            .native_projection_pending
    );
    let actual = ProjectService::capture(&database, &[ToolId::Codex]).unwrap();
    assert_eq!(actual.tool_list[0].mode, crate::domain::ToolMode::Routing);
    assert_eq!(actual.tool_list[0].source_revision, 18);
    assert_eq!(actual.tool_list[0].provider_revision, Some(3));
    let (direct, route): (Option<String>, Option<String>) = database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT direct_provider_id,route_provider_id FROM tool_bindings WHERE tool_id='codex'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(direct, None);
    assert_eq!(route, Some(fixture.provider_id.to_string()));
}
