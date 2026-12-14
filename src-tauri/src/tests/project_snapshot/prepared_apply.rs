use super::*;
use crate::domain::project::{
    ProjectConflictChoice, ProjectConflictResolution, ProjectConflictTarget, ProjectView,
};
use rusqlite::params;

fn request(project: &ProjectView, policy: ProjectConflictPolicy) -> ProjectApplyRequest {
    ProjectApplyRequest {
        operation_id: Uuid::new_v4(),
        project_id: project.project_id,
        snapshot_id: project.snapshot_id,
        expected_project_revision: None,
        expected_current_state_hash: None,
        resolution_list: Vec::new(),
        conflict_policy: policy,
        confirm: true,
    }
}

fn captured(database: &Database) -> serde_json::Value {
    serde_json::to_value(ProjectService::capture(database, &[ToolId::Codex]).unwrap()).unwrap()
}

fn operation_count(database: &Database) -> u64 {
    database
        .connection
        .lock()
        .unwrap()
        .query_row("SELECT COUNT(*) FROM operations", [], |row| row.get(0))
        .unwrap()
}

fn has_operation(database: &Database, operation_id: Uuid) -> bool {
    database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM operations WHERE operation_id=?1)",
            [operation_id.to_string()],
            |row| row.get(0),
        )
        .unwrap()
}

#[test]
fn project_prepared_plan_reads_effective_snapshot_without_registering_or_modifying_bindings() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    seed(&database);
    let mut desired = ProjectService::capture(&database, &[ToolId::Codex]).unwrap();
    for resource in &mut desired.tool_list[0].resource_snapshot_list {
        resource.enabled = !resource.enabled;
        resource.sort_order = 3;
    }
    let project = save(&database, desired.clone());
    let before = captured(&database);
    let count = operation_count(&database);
    let request = request(&project, ProjectConflictPolicy::ReplaceLocal);
    let plan = ProjectService::prepare_apply(&database, &request).unwrap();
    assert_eq!(
        serde_json::to_value(plan.snapshot()).unwrap(),
        serde_json::to_value(desired).unwrap()
    );
    assert_eq!(plan.review().status, "preview");
    assert_eq!(plan.review().operation_id, request.operation_id);
    assert_eq!(
        plan.source_state_hash(),
        plan.review()
            .configuration_diff
            .as_ref()
            .unwrap()
            .current_state_hash
    );
    assert_eq!(plan.project_revision(), project.revision);
    assert_eq!(operation_count(&database), count);
    assert_eq!(captured(&database), before);
    assert!(!has_operation(&database, request.operation_id));
    assert!(
        database
            .list_pending_config_operations()
            .unwrap()
            .is_empty()
    );
    let repeated = ProjectService::prepare_apply(&database, &request).unwrap();
    assert_eq!(repeated.source_state_hash(), plan.source_state_hash());
    drop(plan);
    drop(repeated);
    assert_eq!(operation_count(&database), count);
    assert_eq!(captured(&database), before);
}

#[test]
fn project_prepared_plan_freezes_request_and_commits_then_replays_after_database_reopen() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    seed(&database);
    let mut desired = ProjectService::capture(&database, &[ToolId::Codex]).unwrap();
    desired.tool_list[0].resource_snapshot_list[0].enabled = true;
    let project = save(&database, desired);
    let mut request = request(&project, ProjectConflictPolicy::ReplaceLocal);
    let original_id = request.operation_id;
    let plan = ProjectService::prepare_apply(&database, &request).unwrap();
    request.operation_id = Uuid::new_v4();
    request.project_id = Uuid::new_v4();
    request.confirm = false;
    let result = ProjectService::apply_prepared(&database, &plan).unwrap();
    assert_eq!(result.operation_id, original_id);
    assert_eq!(result.status, "committed_pending_native_projection");
    assert!(result.native_projection_pending);
    assert!(!has_operation(&database, request.operation_id));
    let after = captured(&database);
    assert_eq!(
        ProjectService::apply_prepared(&database, &plan)
            .unwrap()
            .operation_id,
        original_id
    );
    assert_eq!(captured(&database), after);
    drop(database);
    let database = Database::open(&root.paths).unwrap();
    database.transaction(|transaction| {
        transaction.execute("UPDATE projects SET revision=revision+1 WHERE id=?1", [project.project_id.to_string()])?;
        transaction.execute_batch("UPDATE providers SET revision=revision+1;UPDATE tool_bindings SET revision=revision+1")?;
        Ok(())
    }).unwrap();
    let drifted = captured(&database);
    let replayed = ProjectService::apply_prepared(&database, &plan).unwrap();
    assert_eq!(
        serde_json::to_value(replayed).unwrap(),
        serde_json::to_value(result).unwrap()
    );
    assert_eq!(captured(&database), drifted);
}

#[test]
fn project_prepared_plan_rejects_project_or_snapshot_drift_even_without_request_preconditions() {
    for scenario in ["revision", "snapshot"] {
        let root = TestRoot::new();
        let database = Database::open(&root.paths).unwrap();
        seed(&database);
        let project = save(
            &database,
            ProjectService::capture(&database, &[ToolId::Codex]).unwrap(),
        );
        let request = request(&project, ProjectConflictPolicy::ReplaceLocal);
        let plan = ProjectService::prepare_apply(&database, &request).unwrap();
        database.transaction(|transaction| {
            if scenario == "revision" {
                transaction.execute("UPDATE projects SET revision=revision+1 WHERE id=?1", [project.project_id.to_string()])?;
            } else {
                let mut edited = project.snapshot.clone();
                edited.tool_list[0].resource_snapshot_list[0].enabled = true;
                transaction.execute("UPDATE project_snapshots SET provider_snapshot_json=?2 WHERE project_id=?1", params![project.project_id.to_string(), serde_json::to_string(&edited).unwrap()])?;
            }
            Ok(())
        }).unwrap();
        let before = captured(&database);
        assert!(matches!(
            ProjectService::apply_prepared(&database, &plan)
                .unwrap_err()
                .code,
            ErrorCode::Conflict
        ));
        assert_eq!(captured(&database), before);
        assert!(!has_operation(&database, request.operation_id));
    }
}

#[test]
fn project_prepared_plan_checks_complete_observation_for_keep_local_and_snapshot_external_bindings()
{
    for scenario in [
        "existing_binding",
        "new_binding",
        "provider",
        "removed_binding",
    ] {
        let root = TestRoot::new();
        let database = Database::open(&root.paths).unwrap();
        let fixture = seed(&database);
        let mut snapshot = ProjectService::capture(&database, &[ToolId::Codex]).unwrap();
        snapshot.tool_list[0].resource_snapshot_list.clear();
        let project = save(&database, snapshot);
        let request = request(&project, ProjectConflictPolicy::KeepLocal);
        let plan = ProjectService::prepare_apply(&database, &request).unwrap();
        database.transaction(|transaction| {
            match scenario {
                "existing_binding" => { transaction.execute_batch("UPDATE prompt_bindings SET sort_order=33,revision=revision+1")?; }
                "new_binding" => { transaction.execute("INSERT INTO prompt_bindings(prompt_id,tool_id,target_path,enabled,revision) VALUES(?1,'codex','rules/AGENTS.md',1,0)", [fixture.prompt_id.to_string()])?; }
                "provider" => { transaction.execute_batch("UPDATE providers SET revision=revision+1")?; }
                "removed_binding" => { transaction.execute_batch("DELETE FROM mcp_bindings")?; }
                _ => unreachable!(),
            }
            Ok(())
        }).unwrap();
        let before = captured(&database);
        assert!(
            matches!(
                ProjectService::apply_prepared(&database, &plan)
                    .unwrap_err()
                    .code,
                ErrorCode::Conflict
            ),
            "{scenario}"
        );
        assert_eq!(captured(&database), before);
        assert!(!has_operation(&database, request.operation_id));
    }
}

#[test]
fn project_prepared_plan_keeps_skipped_tools_in_original_observation() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    seed(&database);
    let project = save(
        &database,
        ProjectService::capture(&database, &[ToolId::Codex]).unwrap(),
    );
    database
        .transaction(|transaction| {
            transaction.execute_batch("UPDATE tool_bindings SET revision=18")?;
            Ok(())
        })
        .unwrap();
    let request = request(&project, ProjectConflictPolicy::KeepLocal);
    let plan = ProjectService::prepare_apply(&database, &request).unwrap();
    assert!(plan.snapshot().tool_list.is_empty());
    database
        .transaction(|transaction| {
            transaction.execute_batch("UPDATE mcp_bindings SET enabled=1,revision=6")?;
            Ok(())
        })
        .unwrap();
    assert!(matches!(
        ProjectService::apply_prepared(&database, &plan)
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    ));
    assert!(!has_operation(&database, request.operation_id));
}

#[test]
fn project_prepared_plan_resolves_three_resource_kinds_without_writing_until_commit() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    seed(&database);
    let mut snapshot = ProjectService::capture(&database, &[ToolId::Codex]).unwrap();
    for resource in &mut snapshot.tool_list[0].resource_snapshot_list {
        resource.enabled = !resource.enabled;
    }
    let project = save(&database, snapshot);
    database.transaction(|transaction| {
        transaction.execute_batch("UPDATE mcp_servers SET revision=5;UPDATE prompts SET revision=7;UPDATE skills SET revision=9")?;
        Ok(())
    }).unwrap();
    let initial = preview(&database, &project);
    let mut request = request(&project, ProjectConflictPolicy::AskEach);
    request.expected_project_revision = Some(project.revision);
    request.expected_current_state_hash = Some(
        initial
            .configuration_diff
            .as_ref()
            .unwrap()
            .current_state_hash
            .clone(),
    );
    request.resolution_list = initial.resolution_option_list.iter().map(|option| {
        let is_prompt = matches!(&option.target, ProjectConflictTarget::Resource { resource_kind, .. } if resource_kind == "prompt");
        ProjectConflictResolution {
            target: option.target.clone(),
            choice: if is_prompt { ProjectConflictChoice::KeepLocal } else { ProjectConflictChoice::UseCurrent },
        }
    }).collect();
    let before = captured(&database);
    let plan = ProjectService::prepare_apply(&database, &request).unwrap();
    assert_eq!(captured(&database), before);
    assert!(!has_operation(&database, request.operation_id));
    let resource_list = &plan.snapshot().tool_list[0].resource_snapshot_list;
    assert!(
        resource_list
            .iter()
            .find(|resource| resource.resource_kind == ProjectResourceKind::Mcp)
            .unwrap()
            .enabled
    );
    assert!(
        resource_list
            .iter()
            .find(|resource| resource.resource_kind == ProjectResourceKind::Prompt)
            .unwrap()
            .enabled
    );
    assert!(
        !resource_list
            .iter()
            .find(|resource| resource.resource_kind == ProjectResourceKind::Skill)
            .unwrap()
            .enabled
    );
    ProjectService::apply_prepared(&database, &plan).unwrap();
    let after = ProjectService::capture(&database, &[ToolId::Codex]).unwrap();
    for desired in resource_list {
        let actual = after.tool_list[0]
            .resource_snapshot_list
            .iter()
            .find(|resource| resource.resource_id == desired.resource_id)
            .unwrap();
        assert_eq!(actual.enabled, desired.enabled);
    }
}

#[test]
fn project_prepared_plan_preview_and_empty_effective_plan_preserve_existing_receipt_semantics() {
    for policy in [
        ProjectConflictPolicy::PreviewOnly,
        ProjectConflictPolicy::KeepLocal,
    ] {
        let root = TestRoot::new();
        let database = Database::open(&root.paths).unwrap();
        seed(&database);
        let project = save(
            &database,
            ProjectService::capture(&database, &[ToolId::Codex]).unwrap(),
        );
        database
            .transaction(|transaction| {
                transaction.execute_batch("UPDATE tool_bindings SET revision=18")?;
                Ok(())
            })
            .unwrap();
        let request = request(&project, policy);
        let before = captured(&database);
        let plan = ProjectService::prepare_apply(&database, &request).unwrap();
        let result = ProjectService::apply_prepared(&database, &plan).unwrap();
        assert_eq!(
            result.status,
            if matches!(request.conflict_policy, ProjectConflictPolicy::PreviewOnly) {
                "preview"
            } else {
                "committed"
            }
        );
        assert!(!result.native_projection_pending);
        assert_eq!(captured(&database), before);
        assert!(has_operation(&database, request.operation_id));
        assert!(
            ProjectService::pending_applies(&database)
                .unwrap()
                .is_empty()
        );
    }
}

#[test]
fn project_prepared_plan_database_statement_or_outer_commit_failure_rolls_back_then_retries_same_plan()
 {
    for commit_failure in [false, true] {
        let root = TestRoot::new();
        let database = Database::open(&root.paths).unwrap();
        seed(&database);
        let mut snapshot = ProjectService::capture(&database, &[ToolId::Codex]).unwrap();
        snapshot.tool_list[0].resource_snapshot_list[0].enabled = true;
        let project = save(&database, snapshot);
        let request = request(&project, ProjectConflictPolicy::ReplaceLocal);
        let plan = ProjectService::prepare_apply(&database, &request).unwrap();
        let before = captured(&database);
        {
            let connection = database.connection.lock().unwrap();
            if commit_failure {
                connection.execute_batch("CREATE TABLE project_commit_parent(id INTEGER PRIMARY KEY);CREATE TABLE project_commit_failure(id INTEGER REFERENCES project_commit_parent(id) DEFERRABLE INITIALLY DEFERRED);CREATE TRIGGER reject_project_commit AFTER INSERT ON operations WHEN NEW.owner_kind='project' AND NEW.phase='waiting_user' BEGIN INSERT INTO project_commit_failure(id) VALUES(1);END;").unwrap();
            } else {
                connection.execute_batch("CREATE TRIGGER reject_project_commit BEFORE INSERT ON operations WHEN NEW.owner_kind='project' AND NEW.phase='waiting_user' BEGIN SELECT RAISE(ABORT,'isolated statement failure');END;").unwrap();
            }
        }
        let error = ProjectService::apply_prepared(&database, &plan).unwrap_err();
        if commit_failure {
            assert!(matches!(error.code, ErrorCode::DatabaseCommitFailed));
        }
        assert_eq!(captured(&database), before);
        assert!(!has_operation(&database, request.operation_id));
        assert!(
            ProjectService::pending_applies(&database)
                .unwrap()
                .is_empty()
        );
        database
            .connection
            .lock()
            .unwrap()
            .execute_batch("DROP TRIGGER reject_project_commit")
            .unwrap();
        assert_eq!(
            ProjectService::apply_prepared(&database, &plan)
                .unwrap()
                .operation_id,
            request.operation_id
        );
        assert_eq!(database.tool_binding(&ToolId::Codex).unwrap().revision, 18);
        ProjectService::rollback_apply(
            &database,
            &ProjectApplyRollbackRequest {
                operation_id: request.operation_id,
                confirm: true,
            },
        )
        .unwrap();
        let restored = ProjectService::capture(&database, &[ToolId::Codex]).unwrap();
        let original: ProjectSnapshot = serde_json::from_value(before).unwrap();
        for resource in &restored.tool_list[0].resource_snapshot_list {
            assert_eq!(
                resource.enabled,
                original.tool_list[0]
                    .resource_snapshot_list
                    .iter()
                    .find(|entry| entry.resource_id == resource.resource_id)
                    .unwrap()
                    .enabled
            );
        }
    }
}

#[test]
fn project_prepared_plan_rejects_reused_operation_id_or_changed_request() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    seed(&database);
    let project = save(
        &database,
        ProjectService::capture(&database, &[ToolId::Codex]).unwrap(),
    );
    let mut request = request(&project, ProjectConflictPolicy::ReplaceLocal);
    let plan = ProjectService::prepare_apply(&database, &request).unwrap();
    ProjectService::apply_prepared(&database, &plan).unwrap();
    assert!(matches!(
        ProjectService::prepare_apply(&database, &request)
            .err()
            .unwrap()
            .code,
        ErrorCode::OperationIdConflict
    ));
    request.conflict_policy = ProjectConflictPolicy::KeepLocal;
    assert!(matches!(
        ProjectService::prepare_apply(&database, &request)
            .err()
            .unwrap()
            .code,
        ErrorCode::OperationIdConflict
    ));
    assert!(matches!(
        ProjectService::apply(&database, &request).unwrap_err().code,
        ErrorCode::OperationIdConflict
    ));
}

#[test]
fn project_prepared_plan_same_plan_concurrent_commits_increment_binding_only_once() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    seed(&database);
    let project = save(
        &database,
        ProjectService::capture(&database, &[ToolId::Codex]).unwrap(),
    );
    let request = request(&project, ProjectConflictPolicy::ReplaceLocal);
    let plan = ProjectService::prepare_apply(&database, &request).unwrap();
    std::thread::scope(|scope| {
        let first = scope.spawn(|| ProjectService::apply_prepared(&database, &plan).unwrap());
        let second = scope.spawn(|| ProjectService::apply_prepared(&database, &plan).unwrap());
        assert_eq!(first.join().unwrap().operation_id, request.operation_id);
        assert_eq!(second.join().unwrap().operation_id, request.operation_id);
    });
    assert_eq!(database.tool_binding(&ToolId::Codex).unwrap().revision, 18);
}

#[test]
fn project_prepared_plan_validation_matches_existing_application_boundary() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    seed(&database);
    let project = save(
        &database,
        ProjectService::capture(&database, &[ToolId::Codex]).unwrap(),
    );
    let valid = request(&project, ProjectConflictPolicy::ReplaceLocal);
    let count = operation_count(&database);
    for scenario in [
        "confirm",
        "uuid",
        "project",
        "revision",
        "hash",
        "hash_revision",
    ] {
        let mut request = valid.clone();
        match scenario {
            "confirm" => request.confirm = false,
            "uuid" => request.operation_id = Uuid::nil(),
            "project" => request.project_id = Uuid::nil(),
            "revision" => request.expected_project_revision = Some(i64::MAX as u64 + 1),
            "hash" => {
                request.expected_project_revision = Some(0);
                request.expected_current_state_hash = Some("invalid".into());
            }
            "hash_revision" => request.expected_current_state_hash = Some("a".repeat(64)),
            _ => unreachable!(),
        }
        assert!(matches!(
            ProjectService::prepare_apply(&database, &request)
                .err()
                .unwrap()
                .code,
            ErrorCode::InvalidInput
        ));
    }
    assert_eq!(operation_count(&database), count);
}

#[test]
fn project_prepared_plan_cannot_bypass_native_takeover_guard_at_commit() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    seed(&database);
    let project = save(
        &database,
        ProjectService::capture(&database, &[ToolId::Codex]).unwrap(),
    );
    let request = request(&project, ProjectConflictPolicy::ReplaceLocal);
    let plan = ProjectService::prepare_apply(&database, &request).unwrap();
    database.transaction(|transaction| {
        transaction.execute("INSERT INTO settings(key,value_json,revision,updated_at) VALUES('routing.active_takeover.codex','{}',0,0)", [])?;
        Ok(())
    }).unwrap();
    let before = captured(&database);
    assert!(ProjectService::apply_prepared(&database, &plan).is_err());
    assert!(ProjectService::prepare_apply(&database, &request).is_err());
    assert_eq!(captured(&database), before);
    assert!(!has_operation(&database, request.operation_id));
}

#[test]
fn project_prepared_plan_missing_project_or_snapshot_never_uses_frozen_copy_as_source() {
    for remove_project in [false, true] {
        let root = TestRoot::new();
        let database = Database::open(&root.paths).unwrap();
        seed(&database);
        let project = save(
            &database,
            ProjectService::capture(&database, &[ToolId::Codex]).unwrap(),
        );
        let request = request(&project, ProjectConflictPolicy::ReplaceLocal);
        let plan = ProjectService::prepare_apply(&database, &request).unwrap();
        database
            .transaction(|transaction| {
                if remove_project {
                    transaction.execute(
                        "DELETE FROM projects WHERE id=?1",
                        [project.project_id.to_string()],
                    )?;
                } else {
                    transaction.execute(
                        "DELETE FROM project_snapshots WHERE project_id=?1",
                        [project.project_id.to_string()],
                    )?;
                }
                Ok(())
            })
            .unwrap();
        let before = captured(&database);
        assert!(matches!(
            ProjectService::apply_prepared(&database, &plan)
                .unwrap_err()
                .code,
            ErrorCode::NotFound
        ));
        assert_eq!(captured(&database), before);
        assert!(!has_operation(&database, request.operation_id));
    }
}
