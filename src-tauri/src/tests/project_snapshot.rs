use super::*;
use crate::domain::project::{
    ProjectApplyRollbackRequest, ProjectConflictState, ProjectExport, ProjectResourceKind,
};

mod configuration_diff;
mod conflict_resolution;
mod prepared_apply;
mod project_projection;
mod provider_binding;
mod publication_intent;
mod publication_sources;

struct Fixture {
    provider_id: Uuid,
    mcp_id: Uuid,
    prompt_id: Uuid,
    skill_id: Uuid,
}

fn seed(database: &Database) -> Fixture {
    let provider = ProviderService::save(database, &create_request("快照 Provider")).unwrap();
    let fixture = Fixture {
        provider_id: provider.provider_id,
        mcp_id: Uuid::new_v4(),
        prompt_id: Uuid::new_v4(),
        skill_id: Uuid::new_v4(),
    };
    database.transaction(|transaction| {
        transaction.execute("UPDATE providers SET revision=3 WHERE id=?1", [fixture.provider_id.to_string()])?;
        transaction.execute("INSERT INTO tool_bindings(tool_id,mode,current_provider_id,revision,updated_at) VALUES('codex','direct',?1,17,0)", [fixture.provider_id.to_string()])?;
        transaction.execute("INSERT INTO mcp_servers(id,name,config_json,revision,created_at,updated_at) VALUES(?1,'测试 MCP','{}',4,0,0)", [fixture.mcp_id.to_string()])?;
        transaction.execute("INSERT INTO mcp_bindings(mcp_id,tool_id,enabled,revision) VALUES(?1,'codex',0,5)", [fixture.mcp_id.to_string()])?;
        transaction.execute("INSERT INTO prompts(id,name,prompt_type,content,revision,created_at,updated_at) VALUES(?1,'测试 Prompt','project','PRIVATE-BODY-MUST-NOT-BE-CAPTURED',6,0,0)", [fixture.prompt_id.to_string()])?;
        transaction.execute("INSERT INTO prompt_bindings(prompt_id,tool_id,target_path,enabled,sort_order,revision) VALUES(?1,'codex','AGENTS.md',1,9,7)", [fixture.prompt_id.to_string()])?;
        transaction.execute("INSERT INTO skills(id,name,install_path,revision,created_at,updated_at) VALUES(?1,'测试 Skill','PRIVATE-PATH-MUST-NOT-BE-CAPTURED',8,0,0)", [fixture.skill_id.to_string()])?;
        transaction.execute("INSERT INTO skill_bindings(skill_id,tool_id,target_path,enabled,revision) VALUES(?1,'codex','.codex/skills/example',1,9)", [fixture.skill_id.to_string()])?;
        Ok(())
    }).unwrap();
    fixture
}

fn save(database: &Database, snapshot: ProjectSnapshot) -> crate::domain::project::ProjectView {
    ProjectService::save(
        database,
        &ProjectSaveRequest {
            operation_id: Uuid::new_v4(),
            project_id: None,
            expected_revision: 0,
            name: "完整工具快照".into(),
            directory_id: "projects/snapshot".into(),
            snapshot,
            confirm: true,
        },
    )
    .unwrap()
}

fn preview(
    database: &Database,
    project: &crate::domain::project::ProjectView,
) -> crate::domain::project::ProjectApplyResult {
    ProjectService::apply(
        database,
        &ProjectApplyRequest {
            operation_id: Uuid::new_v4(),
            project_id: project.project_id,
            snapshot_id: project.snapshot_id,
            expected_project_revision: None,
            expected_current_state_hash: None,
            resolution_list: Vec::new(),
            conflict_policy: ProjectConflictPolicy::PreviewOnly,
            confirm: true,
        },
    )
    .unwrap()
}

#[test]
fn project_apply_review_rejects_changed_project_before_preview_or_commit() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    seed(&database);
    let snapshot = ProjectService::capture(&database, &[ToolId::Codex]).unwrap();
    let project = save(&database, snapshot.clone());
    let mut request = ProjectApplyRequest {
        operation_id: Uuid::new_v4(),
        project_id: project.project_id,
        snapshot_id: project.snapshot_id,
        expected_project_revision: Some(project.revision),
        expected_current_state_hash: None,
        resolution_list: Vec::new(),
        conflict_policy: ProjectConflictPolicy::PreviewOnly,
        confirm: true,
    };
    assert!(
        ProjectService::apply(&database, &request)
            .unwrap()
            .conflict_list
            .is_empty()
    );
    let mut edited_snapshot = snapshot.clone();
    edited_snapshot.tool_list[0].resource_snapshot_list[0].enabled = true;
    let edited = ProjectService::save(
        &database,
        &ProjectSaveRequest {
            operation_id: Uuid::new_v4(),
            project_id: Some(project.project_id),
            expected_revision: project.revision,
            name: project.name.clone(),
            directory_id: project.directory_id.clone(),
            snapshot: edited_snapshot,
            confirm: true,
        },
    )
    .unwrap();
    for policy in [
        ProjectConflictPolicy::PreviewOnly,
        ProjectConflictPolicy::ReplaceLocal,
        ProjectConflictPolicy::KeepLocal,
    ] {
        request.operation_id = Uuid::new_v4();
        request.conflict_policy = policy;
        let error = ProjectService::apply(&database, &request).unwrap_err();
        assert!(matches!(error.code, ErrorCode::Conflict));
        assert!(error.message.contains("重新预检"));
        let operation_count: u64 = database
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
    assert_eq!(
        serde_json::to_value(ProjectService::capture(&database, &[ToolId::Codex]).unwrap())
            .unwrap(),
        serde_json::to_value(snapshot).unwrap()
    );
    request.operation_id = Uuid::new_v4();
    request.expected_project_revision = Some(edited.revision);
    request.conflict_policy = ProjectConflictPolicy::PreviewOnly;
    assert!(
        ProjectService::apply(&database, &request)
            .unwrap()
            .conflict_list
            .is_empty()
    );
}

#[test]
fn project_apply_review_strict_confirmation_rejects_new_binding_conflicts_atomically() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let fixture = seed(&database);
    let project = save(
        &database,
        ProjectService::capture(&database, &[ToolId::Codex]).unwrap(),
    );
    assert!(preview(&database, &project).conflict_list.is_empty());
    database
        .transaction(|transaction| {
            transaction.execute(
                "UPDATE mcp_bindings SET enabled=1,revision=revision+1 WHERE mcp_id=?1",
                [fixture.mcp_id.to_string()],
            )?;
            Ok(())
        })
        .unwrap();
    let before = ProjectService::capture(&database, &[ToolId::Codex]).unwrap();
    let request = ProjectApplyRequest {
        operation_id: Uuid::new_v4(),
        project_id: project.project_id,
        snapshot_id: project.snapshot_id,
        expected_project_revision: Some(project.revision),
        expected_current_state_hash: None,
        resolution_list: Vec::new(),
        conflict_policy: ProjectConflictPolicy::ReplaceLocal,
        confirm: true,
    };
    let error = ProjectService::apply(&database, &request).unwrap_err();
    assert!(matches!(error.code, ErrorCode::Conflict));
    assert_eq!(
        error.details["conflictList"][0]["resourceKind"],
        "mcp_binding"
    );
    assert_eq!(
        serde_json::to_value(ProjectService::capture(&database, &[ToolId::Codex]).unwrap())
            .unwrap(),
        serde_json::to_value(&before).unwrap()
    );
    let operation_count: u64 = database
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
fn project_apply_review_replays_original_commit_after_project_edit_and_database_reopen() {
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
        expected_project_revision: Some(project.revision),
        expected_current_state_hash: None,
        resolution_list: Vec::new(),
        conflict_policy: ProjectConflictPolicy::ReplaceLocal,
        confirm: true,
    };
    let committed = ProjectService::apply(&database, &request).unwrap();
    let after = ProjectService::capture(&database, &[ToolId::Codex]).unwrap();
    ProjectService::save(
        &database,
        &ProjectSaveRequest {
            operation_id: Uuid::new_v4(),
            project_id: Some(project.project_id),
            expected_revision: project.revision,
            name: "后来编辑的项目".into(),
            directory_id: project.directory_id,
            snapshot: after.clone(),
            confirm: true,
        },
    )
    .unwrap();
    drop(database);
    let database = Database::open(&root.paths).unwrap();
    let replayed = ProjectService::apply(&database, &request).unwrap();
    assert_eq!(
        serde_json::to_value(replayed).unwrap(),
        serde_json::to_value(committed).unwrap()
    );
    assert_eq!(
        serde_json::to_value(ProjectService::capture(&database, &[ToolId::Codex]).unwrap())
            .unwrap(),
        serde_json::to_value(after).unwrap()
    );
    let changed_request = ProjectApplyRequest {
        expected_project_revision: Some(project.revision + 1),
        ..request
    };
    assert!(matches!(
        ProjectService::apply(&database, &changed_request)
            .unwrap_err()
            .code,
        ErrorCode::OperationIdConflict
    ));
}

#[test]
fn project_apply_review_rolls_back_database_failure_and_retries_same_frozen_request() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    seed(&database);
    let before = ProjectService::capture(&database, &[ToolId::Codex]).unwrap();
    let mut snapshot = before.clone();
    for resource in &mut snapshot.tool_list[0].resource_snapshot_list {
        resource.enabled = !resource.enabled;
    }
    let project = save(&database, snapshot);
    let request = ProjectApplyRequest {
        operation_id: Uuid::new_v4(),
        project_id: project.project_id,
        snapshot_id: project.snapshot_id,
        expected_project_revision: Some(project.revision),
        expected_current_state_hash: None,
        resolution_list: Vec::new(),
        conflict_policy: ProjectConflictPolicy::ReplaceLocal,
        confirm: true,
    };
    database.transaction(|transaction| {
        transaction.execute_batch("CREATE TRIGGER i292_fail_project_prompt BEFORE UPDATE ON prompt_bindings BEGIN SELECT RAISE(ABORT,'fixture failure'); END;")?;
        Ok(())
    }).unwrap();
    assert!(ProjectService::apply(&database, &request).is_err());
    assert_eq!(
        serde_json::to_value(ProjectService::capture(&database, &[ToolId::Codex]).unwrap())
            .unwrap(),
        serde_json::to_value(&before).unwrap()
    );
    database
        .transaction(|transaction| {
            transaction.execute_batch("DROP TRIGGER i292_fail_project_prompt")?;
            Ok(())
        })
        .unwrap();
    let committed = ProjectService::apply(&database, &request).unwrap();
    assert!(committed.native_projection_pending);
    assert_eq!(committed.operation_id, request.operation_id);
    let after = ProjectService::capture(&database, &[ToolId::Codex]).unwrap();
    assert_eq!(after.tool_list[0].source_revision, 18);
    for (current, previous) in after.tool_list[0]
        .resource_snapshot_list
        .iter()
        .zip(&before.tool_list[0].resource_snapshot_list)
    {
        assert_ne!(current.enabled, previous.enabled);
        assert_eq!(current.binding_revision, previous.binding_revision + 1);
    }
}

#[test]
fn project_apply_review_preserves_legacy_request_hash_and_validates_revision_bounds() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    seed(&database);
    let project = save(
        &database,
        ProjectService::capture(&database, &[ToolId::Codex]).unwrap(),
    );
    let legacy_json = serde_json::json!({
        "operationId": Uuid::new_v4(), "projectId": project.project_id,
        "snapshotId": project.snapshot_id, "conflictPolicy": "preview_only", "confirm": true,
    });
    let mut request: ProjectApplyRequest = serde_json::from_value(legacy_json.clone()).unwrap();
    assert_eq!(request.expected_project_revision, None);
    assert_eq!(serde_json::to_value(&request).unwrap(), legacy_json);
    let original = ProjectService::apply(&database, &request).unwrap();
    let legacy_encoded = format!(
        r#"{{"operationId":"{}","projectId":"{}","snapshotId":"{}","conflictPolicy":"preview_only","confirm":true}}"#,
        request.operation_id, request.project_id, request.snapshot_id,
    );
    assert_eq!(serde_json::to_string(&request).unwrap(), legacy_encoded);
    let original_request_hash =
        crate::platform::filesystem::sha256_bytes(legacy_encoded.as_bytes());
    let stored_hash: String = database.connection.lock().unwrap().query_row(
        "SELECT json_extract(cursor_json,'$.requestHash') FROM operations WHERE operation_id=?1",
        [request.operation_id.to_string()], |row| row.get(0),
    ).unwrap();
    assert_eq!(stored_hash, original_request_hash);
    assert_eq!(
        ProjectService::apply(&database, &request)
            .unwrap()
            .operation_id,
        original.operation_id
    );
    request.operation_id = Uuid::new_v4();
    request.expected_project_revision = Some(i64::MAX as u64 + 1);
    assert!(matches!(
        ProjectService::apply(&database, &request).unwrap_err().code,
        ErrorCode::InvalidInput
    ));
}

#[test]
fn project_capture_reads_distinct_versions_bindings_and_no_sensitive_content() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let fixture = seed(&database);
    let snapshot = ProjectService::capture(&database, &[ToolId::Codex]).unwrap();
    let tool = &snapshot.tool_list[0];
    assert_eq!(tool.provider_id, Some(fixture.provider_id));
    assert_eq!(tool.source_revision, 17);
    assert_eq!(tool.provider_revision, Some(3));
    assert_eq!(tool.resource_snapshot_list.len(), 3);
    let mcp = &tool.resource_snapshot_list[0];
    assert_eq!(mcp.resource_kind, ProjectResourceKind::Mcp);
    assert_eq!(
        (mcp.revision, mcp.binding_revision, mcp.enabled),
        (4, 5, false)
    );
    let prompt = &tool.resource_snapshot_list[1];
    assert_eq!(prompt.target_path.as_deref(), Some("AGENTS.md"));
    assert_eq!(
        (prompt.revision, prompt.binding_revision, prompt.sort_order),
        (6, 7, 9)
    );
    let encoded = serde_json::to_string(&snapshot).unwrap();
    assert!(!encoded.contains("PRIVATE-BODY"));
    assert!(!encoded.contains("PRIVATE-PATH"));
    assert!(
        preview(&database, &save(&database, snapshot))
            .conflict_list
            .is_empty()
    );
}

#[test]
fn project_get_returns_saved_snapshot_after_reopen_and_rejects_stale_editor_revision() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    seed(&database);
    let snapshot = ProjectService::capture(&database, &[ToolId::Codex]).unwrap();
    let saved = save(&database, snapshot);
    let mut request = ProjectSaveRequest {
        operation_id: Uuid::new_v4(),
        project_id: Some(saved.project_id),
        expected_revision: saved.revision,
        name: "路由直接编辑后的项目".into(),
        directory_id: saved.directory_id.clone(),
        snapshot: saved.snapshot.clone(),
        confirm: true,
    };
    let updated = ProjectService::save(&database, &request).unwrap();
    drop(database);
    let database = Database::open(&root.paths).unwrap();
    let loaded = ProjectService::get(&database, saved.project_id).unwrap();
    assert_eq!(loaded.name, request.name);
    assert_eq!(loaded.revision, updated.revision);
    assert_eq!(
        serde_json::to_value(loaded.snapshot).unwrap(),
        serde_json::to_value(request.snapshot.clone()).unwrap()
    );
    request.operation_id = Uuid::new_v4();
    request.name = "旧编辑器不能覆盖".into();
    assert!(ProjectService::save(&database, &request).is_err());
    assert_eq!(
        ProjectService::get(&database, saved.project_id)
            .unwrap()
            .name,
        updated.name
    );
    assert!(matches!(
        ProjectService::get(&database, Uuid::nil())
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    ));
    assert!(matches!(
        ProjectService::get(&database, Uuid::new_v4())
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    ));
}

#[test]
fn project_capture_round_trip_export_import_and_restart_preserve_independent_versions() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    seed(&database);
    let snapshot = ProjectService::capture(&database, &[ToolId::Codex]).unwrap();
    let expected = serde_json::to_value(&snapshot).unwrap();
    let project = save(&database, snapshot);
    let mut exported = ProjectService::export(
        &database,
        &MemoryCredentialStore(Mutex::new(HashMap::new())),
    )
    .unwrap();
    assert_eq!(exported.version, 3);
    exported.project_list[0].directory_id = "projects/imported".into();
    let request = ProjectImportRequest {
        operation_id: Uuid::new_v4(),
        snapshot: exported,
        confirm: true,
    };
    let imported = ProjectService::import(&database, &request).unwrap();
    assert_eq!(
        serde_json::to_value(&imported.imported_list[0].snapshot).unwrap(),
        expected
    );
    assert_eq!(
        ProjectService::import(&database, &request)
            .unwrap()
            .imported_list[0]
            .project_id,
        imported.imported_list[0].project_id
    );
    drop(database);
    let reopened = Database::open(&root.paths).unwrap();
    let result = preview(&reopened, &project);
    assert!(result.conflict_list.is_empty());
    assert!(result.tool_conflict_list.is_empty());
    assert_eq!(result.validated_tool_list, vec![ToolId::Codex]);
}

#[test]
fn project_apply_updates_internal_binding_state_and_marks_native_projection_pending() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let fixture = seed(&database);
    let mut snapshot = ProjectService::capture(&database, &[ToolId::Codex]).unwrap();
    for resource in &mut snapshot.tool_list[0].resource_snapshot_list {
        match resource.resource_kind {
            ProjectResourceKind::Mcp => resource.enabled = true,
            ProjectResourceKind::Prompt => {
                resource.enabled = false;
                resource.sort_order = 12;
            }
            ProjectResourceKind::Skill => resource.enabled = false,
        }
    }
    let project = save(&database, snapshot);
    let result = ProjectService::apply(
        &database,
        &ProjectApplyRequest {
            operation_id: Uuid::new_v4(),
            project_id: project.project_id,
            snapshot_id: project.snapshot_id,
            expected_project_revision: None,
            expected_current_state_hash: None,
            resolution_list: Vec::new(),
            conflict_policy: ProjectConflictPolicy::ReplaceLocal,
            confirm: true,
        },
    )
    .unwrap();
    assert_eq!(result.status, "committed_pending_native_projection");
    assert!(result.native_projection_pending);
    let connection = database.connection.lock().unwrap();
    let mcp_enabled: bool = connection
        .query_row(
            "SELECT enabled FROM mcp_bindings WHERE mcp_id=?1 AND tool_id='codex'",
            [fixture.mcp_id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    let prompt_state: (bool, i64) = connection
        .query_row(
            "SELECT enabled,sort_order FROM prompt_bindings WHERE prompt_id=?1 AND tool_id='codex' AND target_path='AGENTS.md'",
            [fixture.prompt_id.to_string()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    let skill_enabled: bool = connection
        .query_row(
            "SELECT enabled FROM skill_bindings WHERE skill_id=?1 AND tool_id='codex' AND target_path='.codex/skills/example'",
            [fixture.skill_id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    assert!(mcp_enabled);
    assert_eq!(prompt_state, (false, 12));
    assert!(!skill_enabled);
}

#[test]
fn project_apply_keep_local_preserves_changed_provider_and_resource_bindings() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let fixture = seed(&database);
    let mut snapshot = ProjectService::capture(&database, &[ToolId::Codex]).unwrap();
    snapshot.tool_list[0]
        .resource_snapshot_list
        .iter_mut()
        .for_each(|resource| {
            resource.enabled = !resource.enabled;
            resource.sort_order += 10;
        });
    let project = save(&database, snapshot);
    database
        .transaction(|transaction| {
            transaction.execute(
                "UPDATE providers SET revision=revision+1 WHERE id=?1",
                [fixture.provider_id.to_string()],
            )?;
            transaction.execute(
                "UPDATE mcp_bindings SET enabled=1,revision=revision+1 WHERE mcp_id=?1 AND tool_id='codex'",
                [fixture.mcp_id.to_string()],
            )?;
            transaction.execute(
                "UPDATE prompt_bindings SET enabled=0,sort_order=21,revision=revision+1 WHERE prompt_id=?1 AND tool_id='codex' AND target_path='AGENTS.md'",
                [fixture.prompt_id.to_string()],
            )?;
            transaction.execute(
                "UPDATE skill_bindings SET enabled=0,revision=revision+1 WHERE skill_id=?1 AND tool_id='codex' AND target_path='.codex/skills/example'",
                [fixture.skill_id.to_string()],
            )?;
            Ok(())
        })
        .unwrap();

    let result = ProjectService::apply(
        &database,
        &ProjectApplyRequest {
            operation_id: Uuid::new_v4(),
            project_id: project.project_id,
            snapshot_id: project.snapshot_id,
            expected_project_revision: None,
            expected_current_state_hash: None,
            resolution_list: Vec::new(),
            conflict_policy: ProjectConflictPolicy::KeepLocal,
            confirm: true,
        },
    )
    .unwrap();
    assert_eq!(result.status, "committed_pending_native_projection");
    assert_eq!(result.tool_conflict_list.len(), 0);
    assert_eq!(result.conflict_list.len(), 4);

    let connection = database.connection.lock().unwrap();
    let tool_state: (String, Option<String>) = connection
        .query_row(
            "SELECT mode,current_provider_id FROM tool_bindings WHERE tool_id='codex'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(
        tool_state,
        ("direct".into(), Some(fixture.provider_id.to_string()))
    );
    let mcp_state: (bool, u64) = connection
        .query_row(
            "SELECT enabled,revision FROM mcp_bindings WHERE mcp_id=?1 AND tool_id='codex'",
            [fixture.mcp_id.to_string()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(mcp_state, (true, 7));
    let prompt_state: (bool, i64, u64) = connection
        .query_row(
            "SELECT enabled,sort_order,revision FROM prompt_bindings WHERE prompt_id=?1 AND tool_id='codex' AND target_path='AGENTS.md'",
            [fixture.prompt_id.to_string()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(prompt_state, (false, 21, 9));
    let skill_state: (bool, u64) = connection
        .query_row(
            "SELECT enabled,revision FROM skill_bindings WHERE skill_id=?1 AND tool_id='codex' AND target_path='.codex/skills/example'",
            [fixture.skill_id.to_string()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(skill_state, (false, 11));
}

#[test]
fn project_apply_keep_local_skips_tool_revision_conflicts() {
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
                "UPDATE tool_bindings SET mode='routing',revision=revision+1 WHERE tool_id='codex'",
                [],
            )?;
            transaction.execute(
                "UPDATE mcp_bindings SET enabled=1 WHERE mcp_id=?1 AND tool_id='codex'",
                [fixture.mcp_id.to_string()],
            )?;
            Ok(())
        })
        .unwrap();

    let result = ProjectService::apply(
        &database,
        &ProjectApplyRequest {
            operation_id: Uuid::new_v4(),
            project_id: project.project_id,
            snapshot_id: project.snapshot_id,
            expected_project_revision: None,
            expected_current_state_hash: None,
            resolution_list: Vec::new(),
            conflict_policy: ProjectConflictPolicy::KeepLocal,
            confirm: true,
        },
    )
    .unwrap();
    assert_eq!(result.status, "committed");
    assert_eq!(result.tool_conflict_list.len(), 1);
    assert!(result.conflict_list.is_empty());
    let connection = database.connection.lock().unwrap();
    let tool_state: (String, u64) = connection
        .query_row(
            "SELECT mode,revision FROM tool_bindings WHERE tool_id='codex'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(tool_state, ("routing".into(), 18));
    let mcp_enabled: bool = connection
        .query_row(
            "SELECT enabled FROM mcp_bindings WHERE mcp_id=?1 AND tool_id='codex'",
            [fixture.mcp_id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    assert!(mcp_enabled);
}

#[test]
fn project_apply_pending_can_rollback_internal_bindings_and_replay() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let fixture = seed(&database);
    let mut snapshot = ProjectService::capture(&database, &[ToolId::Codex]).unwrap();
    for resource in &mut snapshot.tool_list[0].resource_snapshot_list {
        resource.enabled = !resource.enabled;
        resource.sort_order += 1;
    }
    let project = save(&database, snapshot);
    let operation_id = Uuid::new_v4();
    let applied = ProjectService::apply(
        &database,
        &ProjectApplyRequest {
            operation_id,
            project_id: project.project_id,
            snapshot_id: project.snapshot_id,
            expected_project_revision: None,
            expected_current_state_hash: None,
            resolution_list: Vec::new(),
            conflict_policy: ProjectConflictPolicy::ReplaceLocal,
            confirm: true,
        },
    )
    .unwrap();
    assert!(applied.native_projection_pending);
    drop(database);
    let database = Database::open(&root.paths).unwrap();
    let pending_list = ProjectService::pending_applies(&database).unwrap();
    assert_eq!(pending_list.len(), 1);
    assert_eq!(pending_list[0].project_id, project.project_id);
    assert_eq!(pending_list[0].result.operation_id, operation_id);
    let rolled_back = ProjectService::rollback_apply(
        &database,
        &ProjectApplyRollbackRequest {
            operation_id,
            confirm: true,
        },
    )
    .unwrap();
    assert_eq!(rolled_back.status, "rolled_back");
    assert_eq!(rolled_back.restored_tool_count, 1);
    assert_eq!(rolled_back.restored_resource_count, 3);
    assert!(
        ProjectService::pending_applies(&database)
            .unwrap()
            .is_empty()
    );
    let connection = database.connection.lock().unwrap();
    let tool_state: (String, Option<String>) = connection
        .query_row(
            "SELECT mode,current_provider_id FROM tool_bindings WHERE tool_id='codex'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(tool_state.0, "direct");
    assert_eq!(tool_state.1, Some(fixture.provider_id.to_string()));
    let mcp_state: (bool, u64) = connection
        .query_row(
            "SELECT enabled,revision FROM mcp_bindings WHERE mcp_id=?1 AND tool_id='codex'",
            [fixture.mcp_id.to_string()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(mcp_state, (false, 7));
    drop(connection);
    assert_eq!(
        ProjectService::rollback_apply(
            &database,
            &ProjectApplyRollbackRequest {
                operation_id,
                confirm: true,
            },
        )
        .unwrap()
        .status,
        "rolled_back"
    );
}

#[test]
fn project_pending_apply_rejects_orphaned_project_and_corrupted_cursor() {
    for corruption in ["orphan", "cursor"] {
        let root = TestRoot::new();
        let database = Database::open(&root.paths).unwrap();
        seed(&database);
        let project = save(
            &database,
            ProjectService::capture(&database, &[ToolId::Codex]).unwrap(),
        );
        let operation_id = Uuid::new_v4();
        ProjectService::apply(
            &database,
            &ProjectApplyRequest {
                operation_id,
                project_id: project.project_id,
                snapshot_id: project.snapshot_id,
                expected_project_revision: None,
                expected_current_state_hash: None,
                resolution_list: Vec::new(),
                conflict_policy: ProjectConflictPolicy::ReplaceLocal,
                confirm: true,
            },
        )
        .unwrap();
        database
            .transaction(|transaction| {
                if corruption == "orphan" {
                    transaction.execute(
                        "UPDATE operations SET owner_id=?2 WHERE operation_id=?1",
                        rusqlite::params![operation_id.to_string(), Uuid::new_v4().to_string()],
                    )?;
                } else {
                    transaction.execute(
                        "UPDATE operations SET cursor_json='{}' WHERE operation_id=?1",
                        [operation_id.to_string()],
                    )?;
                }
                Ok(())
            })
            .unwrap();
        let error =
            ProjectService::pending_applies(&database).expect_err("损坏的待处理状态必须安全失败");
        assert!(error.message.contains(if corruption == "orphan" {
            "所属项目不存在"
        } else {
            "项目应用结果缺失"
        }));
    }
}

#[test]
fn project_apply_rollback_stops_when_internal_binding_changed() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let fixture = seed(&database);
    let project = save(
        &database,
        ProjectService::capture(&database, &[ToolId::Codex]).unwrap(),
    );
    let operation_id = Uuid::new_v4();
    ProjectService::apply(
        &database,
        &ProjectApplyRequest {
            operation_id,
            project_id: project.project_id,
            snapshot_id: project.snapshot_id,
            expected_project_revision: None,
            expected_current_state_hash: None,
            resolution_list: Vec::new(),
            conflict_policy: ProjectConflictPolicy::ReplaceLocal,
            confirm: true,
        },
    )
    .unwrap();
    database
        .transaction(|transaction| {
            transaction.execute(
                "UPDATE mcp_bindings SET revision=revision+1 WHERE mcp_id=?1 AND tool_id='codex'",
                [fixture.mcp_id.to_string()],
            )?;
            Ok(())
        })
        .unwrap();
    let error = ProjectService::rollback_apply(
        &database,
        &ProjectApplyRollbackRequest {
            operation_id,
            confirm: true,
        },
    )
    .expect_err("外部修改后应拒绝回滚");
    assert!(error.message.contains("无法安全回滚"));
    let mcp_revision: u64 = database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT revision FROM mcp_bindings WHERE mcp_id=?1 AND tool_id='codex'",
            [fixture.mcp_id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(mcp_revision, 7);
}

#[test]
fn project_preflight_reports_changed_resource_and_binding_revisions_separately() {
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
                "UPDATE providers SET revision=4 WHERE id=?1",
                [fixture.provider_id.to_string()],
            )?;
            transaction.execute(
                "UPDATE prompts SET revision=7 WHERE id=?1",
                [fixture.prompt_id.to_string()],
            )?;
            transaction.execute(
                "UPDATE skill_bindings SET revision=10,enabled=0 WHERE skill_id=?1",
                [fixture.skill_id.to_string()],
            )?;
            transaction.execute(
                "DELETE FROM mcp_bindings WHERE mcp_id=?1",
                [fixture.mcp_id.to_string()],
            )?;
            Ok(())
        })
        .unwrap();
    let result = preview(&database, &project);
    assert!(result.tool_conflict_list.is_empty());
    assert_eq!(result.conflict_list.len(), 4);
    let provider = result
        .conflict_list
        .iter()
        .find(|item| item.resource_kind == "provider")
        .unwrap();
    assert_eq!(
        (provider.source_revision, provider.current_revision),
        (3, Some(4))
    );
    assert!(
        result
            .conflict_list
            .iter()
            .any(|item| item.resource_kind == "mcp_binding"
                && item.state == ProjectConflictState::Missing)
    );
    assert!(
        result
            .conflict_list
            .iter()
            .any(|item| item.resource_kind == "skill_binding"
                && item.source_revision == 9
                && item.current_revision == Some(10))
    );
}

#[test]
fn legacy_project_import_does_not_guess_resource_versions_from_tool_revision() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let fixture = seed(&database);
    let snapshot: ProjectSnapshot = serde_json::from_value(serde_json::json!({"toolList": [{
        "toolId": "codex", "mode": "direct", "providerId": fixture.provider_id,
        "resourceIdList": [fixture.mcp_id], "sourceRevision": 17
    }]}))
    .unwrap();
    let imported = ProjectService::import(
        &database,
        &ProjectImportRequest {
            operation_id: Uuid::new_v4(),
            confirm: true,
            snapshot: ProjectExport {
                format: "agent-dock-project-snapshot".into(),
                version: 1,
                project_list: vec![crate::domain::project::ProjectExportItem {
                    name: "旧快照".into(),
                    directory_id: "projects/legacy".into(),
                    snapshot,
                }],
            },
        },
    )
    .unwrap();
    let project = &imported.imported_list[0];
    let result = preview(&database, project);
    assert_eq!(result.conflict_list.len(), 2);
    assert!(
        result
            .conflict_list
            .iter()
            .all(|item| item.state == ProjectConflictState::VersionUnknown)
    );
    let error = ProjectService::apply(
        &database,
        &ProjectApplyRequest {
            operation_id: Uuid::new_v4(),
            project_id: project.project_id,
            snapshot_id: project.snapshot_id,
            expected_project_revision: None,
            expected_current_state_hash: None,
            resolution_list: Vec::new(),
            conflict_policy: ProjectConflictPolicy::ReplaceLocal,
            confirm: true,
        },
    )
    .unwrap_err();
    assert!(matches!(error.code, ErrorCode::Conflict));
}

#[test]
fn project_capture_rejects_missing_and_duplicate_tools_without_writing_operations() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    seed(&database);
    let before: i64 = database
        .connection
        .lock()
        .unwrap()
        .query_row("SELECT COUNT(*) FROM operations", [], |row| row.get(0))
        .unwrap();
    assert!(ProjectService::capture(&database, &[]).is_err());
    assert!(ProjectService::capture(&database, &[ToolId::Codex, ToolId::Codex]).is_err());
    assert!(matches!(
        ProjectService::capture(&database, &[ToolId::Codex, ToolId::GeminiCli])
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    ));
    let after: i64 = database
        .connection
        .lock()
        .unwrap()
        .query_row("SELECT COUNT(*) FROM operations", [], |row| row.get(0))
        .unwrap();
    assert_eq!(before, after);
}

#[test]
fn project_preflight_identifies_the_changed_target_when_resource_has_multiple_bindings() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let fixture = seed(&database);
    database.transaction(|transaction| {
        transaction.execute("INSERT INTO prompt_bindings(prompt_id,tool_id,target_path,enabled,sort_order,revision) VALUES(?1,'codex','rules/AGENTS.md',0,11,13)", [fixture.prompt_id.to_string()])?;
        Ok(())
    }).unwrap();
    let snapshot = ProjectService::capture(&database, &[ToolId::Codex]).unwrap();
    assert_eq!(snapshot.tool_list[0].resource_snapshot_list.len(), 4);
    let project = save(&database, snapshot);
    database.transaction(|transaction| {
        transaction.execute("UPDATE prompt_bindings SET revision=14 WHERE prompt_id=?1 AND target_path='rules/AGENTS.md'", [fixture.prompt_id.to_string()])?;
        Ok(())
    }).unwrap();
    let result = preview(&database, &project);
    assert_eq!(result.conflict_list.len(), 1);
    let conflict = &result.conflict_list[0];
    assert_eq!(conflict.resource_kind, "prompt_binding");
    assert_eq!(conflict.tool_id, Some(ToolId::Codex));
    assert_eq!(conflict.target_path.as_deref(), Some("rules/AGENTS.md"));
}

#[test]
fn project_typed_reference_is_not_ambiguous_when_another_resource_kind_reuses_the_id() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let fixture = seed(&database);
    database.transaction(|transaction| {
        transaction.execute("INSERT INTO skills(id,name,install_path,revision,created_at,updated_at) VALUES(?1,'不同类型同 ID','config/skills/collision',23,0,0)", [fixture.provider_id.to_string()])?;
        Ok(())
    }).unwrap();
    let snapshot = ProjectService::capture(&database, &[ToolId::Codex]).unwrap();
    let project = save(&database, snapshot.clone());
    assert!(preview(&database, &project).conflict_list.is_empty());
    let mut legacy = snapshot;
    legacy.tool_list[0]
        .resource_id_list
        .push(fixture.provider_id);
    let request = ProjectSaveRequest {
        operation_id: Uuid::new_v4(),
        project_id: None,
        expected_revision: 0,
        name: "旧引用歧义".into(),
        directory_id: "projects/collision".into(),
        snapshot: legacy,
        confirm: true,
    };
    let result = preview(
        &database,
        &ProjectService::save(&database, &request).unwrap(),
    );
    assert_eq!(result.conflict_list.len(), 1);
    assert_eq!(
        result.conflict_list[0].state,
        ProjectConflictState::Ambiguous
    );
}

#[test]
fn project_snapshot_rejects_duplicate_bindings_unsafe_paths_and_invalid_revisions() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    seed(&database);
    let snapshot = ProjectService::capture(&database, &[ToolId::Codex]).unwrap();
    let mut duplicate = snapshot.clone();
    let binding = duplicate.tool_list[0].resource_snapshot_list[0].clone();
    duplicate.tool_list[0].resource_snapshot_list.push(binding);
    assert!(duplicate.validate().is_err());
    for path in [
        "../outside",
        "/absolute",
        "C:/secret",
        "\\\\server\\share",
        "sub//file",
    ] {
        let mut invalid = snapshot.clone();
        invalid.tool_list[0].resource_snapshot_list[1].target_path = Some(path.into());
        assert!(invalid.validate().is_err(), "不安全路径必须拒绝：{path}");
    }
    let mut invalid = snapshot;
    invalid.tool_list[0].provider_revision = Some(u64::MAX);
    assert!(invalid.validate().is_err());
}
