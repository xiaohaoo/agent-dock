use super::*;
use crate::{
    domain::{
        credential::CredentialKind,
        project::{ProjectConflictPolicy, ProjectView},
    },
    repository::{ProjectApplyPlan, ProjectResourceContent},
};
use rusqlite::params;

fn request(project: &ProjectView) -> ProjectApplyRequest {
    ProjectApplyRequest {
        operation_id: Uuid::new_v4(),
        project_id: project.project_id,
        snapshot_id: project.snapshot_id,
        expected_project_revision: None,
        expected_current_state_hash: None,
        resolution_list: Vec::new(),
        conflict_policy: ProjectConflictPolicy::ReplaceLocal,
        confirm: true,
    }
}

fn prepared(database: &Database) -> (ProjectView, ProjectApplyRequest, ProjectApplyPlan) {
    let project = save(
        database,
        ProjectService::capture(database, &[ToolId::Codex]).unwrap(),
    );
    let request = request(&project);
    let plan = ProjectService::prepare_apply(database, &request).unwrap();
    (project, request, plan)
}

fn operation_count(database: &Database) -> u64 {
    database
        .connection
        .lock()
        .unwrap()
        .query_row("SELECT COUNT(*) FROM operations", [], |row| row.get(0))
        .unwrap()
}

fn current_json(database: &Database) -> serde_json::Value {
    serde_json::to_value(ProjectService::capture(database, &[ToolId::Codex]).unwrap()).unwrap()
}

fn insert_credential(database: &Database, fixture: &Fixture, provider: bool) -> String {
    let id = if provider {
        fixture.provider_id
    } else {
        fixture.mcp_id
    };
    let account = if provider {
        format!("provider/{id}/api_key/{}", Uuid::new_v4())
    } else {
        format!("mcp/{id}/api_key/{}", Uuid::new_v4())
    };
    let connection = database.connection.lock().unwrap();
    if provider {
        connection.execute("INSERT INTO provider_credentials(provider_id,credential_kind,slot,keychain_service,keychain_account,updated_at) VALUES(?1,'api_key','','agent-dock',?2,0)", params![id.to_string(), account]).unwrap();
    } else {
        connection.execute("INSERT INTO mcp_credentials(mcp_id,slot,credential_kind,keychain_service,keychain_account,updated_at) VALUES(?1,'api_key','api_key','agent-dock',?2,0)", params![id.to_string(), account]).unwrap();
    }
    account
}

fn record(
    database: &Database,
    kind: &str,
    owner_id: Option<Uuid>,
    target: serde_json::Value,
    time: i64,
) -> Uuid {
    let id = Uuid::new_v4();
    database.connection.lock().unwrap().execute(
        "INSERT INTO operations(operation_id,operation_kind,owner_kind,owner_id,status,phase,cursor_json,created_at,updated_at,completed_at) VALUES(?1,?2,CASE WHEN ?2='skill_sync' THEN 'skill' ELSE 'tool' END,?3,'committed','completed',?4,?5,?5,?5)",
        params![id.to_string(),kind,owner_id.map(|id|id.to_string()),target.to_string(),time],
    ).unwrap();
    id
}

fn receipt(fixture: &Fixture, kind: &str, version: &str) -> serde_json::Value {
    match kind {
        "mcp" => {
            serde_json::json!({"targetState":{"ownershipList":[{"source":{"mcpId":fixture.mcp_id,"toolId":"codex"},"filePath":"C:/isolated/config.toml","marker":version}]}})
        }
        "prompt" => {
            serde_json::json!({"targetState":{"manifest":{"toolId":"codex","filePath":"C:/isolated/AGENTS.md","marker":version}}})
        }
        _ => {
            serde_json::json!({"action":"skill_native_sync","plan":{"rootPath":"C:/isolated/skills/example","request":{"preview":{"selection":{"toolId":"codex","targetPath":"skills/example"}}},"marker":version}})
        }
    }
}

#[test]
fn project_publication_sources_prepare_freezes_real_current_sources_and_desired_values_without_writes()
 {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let fixture = seed(&database);
    let provider_account = insert_credential(&database, &fixture, true);
    let mcp_account = insert_credential(&database, &fixture, false);
    let mut snapshot = ProjectService::capture(&database, &[ToolId::Codex]).unwrap();
    for resource in &mut snapshot.tool_list[0].resource_snapshot_list {
        resource.enabled = !resource.enabled;
        resource.sort_order = 3;
    }
    let project = save(&database, snapshot.clone());
    let request = request(&project);
    let before = current_json(&database);
    let count = operation_count(&database);
    let plan = ProjectService::prepare_apply(&database, &request).unwrap();
    let sources = plan.publication_sources().unwrap();
    assert_eq!(sources.source_sha256().len(), 64);
    let tool = &sources.tool_list()[0];
    assert_eq!(tool.tool.tool_id, ToolId::Codex);
    assert_eq!(
        serde_json::to_value(&tool.tool).unwrap(),
        serde_json::to_value(&snapshot.tool_list[0]).unwrap()
    );
    let provider = tool.provider.as_ref().unwrap();
    assert_eq!(provider.provider.provider_id, fixture.provider_id);
    assert_eq!(
        provider.credential_list[0].reference.account,
        provider_account
    );
    assert_eq!(provider.credential_list[0].kind, CredentialKind::ApiKey);
    assert_eq!(tool.resource_list.len(), 3);
    for resource in &tool.resource_list {
        let expected = snapshot.tool_list[0]
            .resource_snapshot_list
            .iter()
            .find(|item| item.resource_id == resource.desired.resource_id)
            .unwrap();
        assert_eq!(
            serde_json::to_value(&resource.desired).unwrap(),
            serde_json::to_value(expected).unwrap()
        );
        match &resource.current {
            ProjectResourceContent::Mcp {
                resource: Some(current),
                credential_list,
            } => {
                assert_eq!(current.mcp_id, fixture.mcp_id);
                assert!(!current.binding_list[0].enabled);
                assert_eq!(credential_list[0].reference.account, mcp_account);
            }
            ProjectResourceContent::Prompt(Some(current)) => {
                assert_eq!(current.content, "PRIVATE-BODY-MUST-NOT-BE-CAPTURED");
                assert_eq!(current.binding_list[0].sort_order, 9);
            }
            ProjectResourceContent::Skill(Some(current)) => {
                assert_eq!(current.skill_id, fixture.skill_id);
                assert!(current.content_hash.is_none());
            }
            _ => panic!("实体必须来自真实数据库"),
        }
    }
    assert!(tool.ownership_list.is_empty());
    assert!(tool.file_snapshot_list.is_empty());
    assert_eq!(operation_count(&database), count);
    assert_eq!(current_json(&database), before);
    let second = ProjectService::prepare_apply(&database, &request).unwrap();
    assert_eq!(
        second.publication_sources().unwrap().source_sha256(),
        sources.source_sha256()
    );
    let result = ProjectService::apply_prepared(&database, &plan).unwrap();
    assert!(result.native_projection_pending);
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
    for private in [
        &provider_account,
        &mcp_account,
        "PRIVATE-BODY-MUST-NOT-BE-CAPTURED",
    ] {
        assert!(!cursor.contains(private));
    }
}

#[test]
fn project_publication_sources_include_omitted_binding_as_disabled_and_keep_unknown_model_unrecorded()
 {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let fixture = seed(&database);
    let mut snapshot = ProjectService::capture(&database, &[ToolId::Codex]).unwrap();
    snapshot.tool_list[0].provider_binding = None;
    snapshot.tool_list[0]
        .resource_snapshot_list
        .retain(|resource| resource.resource_kind != ProjectResourceKind::Prompt);
    let project = save(&database, snapshot);
    let plan = ProjectService::prepare_apply(&database, &request(&project)).unwrap();
    let tool = &plan.publication_sources().unwrap().tool_list()[0];
    assert!(tool.tool.provider_binding.is_none());
    let prompt = tool
        .resource_list
        .iter()
        .find(|resource| resource.desired.resource_id == fixture.prompt_id)
        .unwrap();
    assert!(!prompt.desired.enabled);
    assert_eq!(prompt.desired.sort_order, 0);
    assert_eq!(prompt.desired.target_path.as_deref(), Some("AGENTS.md"));
    assert!(
        matches!(&prompt.current,ProjectResourceContent::Prompt(Some(current)) if current.binding_list[0].enabled)
    );
}

#[test]
fn project_publication_sources_keep_global_disable_separate_from_desired_binding_enable() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    seed(&database);
    database
        .connection
        .lock()
        .unwrap()
        .execute_batch("UPDATE prompts SET enabled=0;UPDATE skills SET enabled=0")
        .unwrap();
    let (_, _, plan) = prepared(&database);
    for resource in &plan.publication_sources().unwrap().tool_list()[0].resource_list {
        match &resource.current {
            ProjectResourceContent::Prompt(Some(current)) => {
                assert!(!current.enabled);
                assert!(resource.desired.enabled);
            }
            ProjectResourceContent::Skill(Some(current)) => {
                assert!(!current.enabled);
                assert!(resource.desired.enabled);
            }
            _ => {}
        }
    }
}

#[test]
fn project_publication_sources_reject_same_revision_resource_provider_or_skill_metadata_drift() {
    for sql in [
        "UPDATE prompts SET content='PRIVATE-CHANGED'",
        "UPDATE prompts SET enabled=0",
        "UPDATE mcp_servers SET config_json='{\"command\":\"changed\"}'",
        "UPDATE providers SET base_url='https://changed.invalid/v1'",
        "UPDATE providers SET enabled=0",
        "UPDATE provider_models SET model_id='new-model'",
        "UPDATE skills SET installed_version='changed-version'",
        "UPDATE skills SET content_hash='changed-hash'",
        "UPDATE skills SET enabled=0",
        "UPDATE skills SET install_path='PRIVATE-CHANGED-PATH'",
    ] {
        let root = TestRoot::new();
        let database = Database::open(&root.paths).unwrap();
        seed(&database);
        let (_, request, plan) = prepared(&database);
        database
            .connection
            .lock()
            .unwrap()
            .execute(sql, [])
            .unwrap();
        let before = current_json(&database);
        let count = operation_count(&database);
        let error = ProjectService::apply_prepared(&database, &plan).unwrap_err();
        assert!(matches!(error.code, ErrorCode::Conflict), "{sql}");
        let encoded = serde_json::to_string(&error).unwrap();
        assert!(!encoded.contains("PRIVATE-"));
        assert_eq!(operation_count(&database), count);
        assert_eq!(current_json(&database), before);
        assert!(database.operation_status(request.operation_id).is_err());
    }
}

#[test]
fn project_publication_sources_detect_provider_and_mcp_credential_reference_rotation() {
    for provider in [true, false] {
        let root = TestRoot::new();
        let database = Database::open(&root.paths).unwrap();
        let fixture = seed(&database);
        let original = insert_credential(&database, &fixture, provider);
        let (_, _, plan) = prepared(&database);
        let changed =
            original.rsplit_once('/').unwrap().0.to_owned() + "/" + &Uuid::new_v4().to_string();
        database
            .connection
            .lock()
            .unwrap()
            .execute(
                if provider {
                    "UPDATE provider_credentials SET keychain_account=?1"
                } else {
                    "UPDATE mcp_credentials SET keychain_account=?1"
                },
                [changed],
            )
            .unwrap();
        assert!(matches!(
            ProjectService::apply_prepared(&database, &plan)
                .unwrap_err()
                .code,
            ErrorCode::Conflict
        ));
        assert_eq!(plan.publication_sources().unwrap().tool_list().len(), 1);
    }
}

#[test]
fn project_publication_sources_reject_pending_credentials_during_prepare_and_delayed_commit() {
    for provider in [true, false] {
        let root = TestRoot::new();
        let database = Database::open(&root.paths).unwrap();
        let fixture = seed(&database);
        let (project, _, plan) = prepared(&database);
        let owner_id = if provider {
            fixture.provider_id
        } else {
            fixture.mcp_id
        };
        let pending_id = record(
            &database,
            "credential",
            Some(owner_id),
            serde_json::json!({}),
            0,
        );
        database.connection.lock().unwrap().execute("UPDATE operations SET owner_kind=?2,status='running',phase='preparing',completed_at=NULL WHERE operation_id=?1",params![pending_id.to_string(),if provider{"provider"}else{"mcp"}]).unwrap();
        database.connection.lock().unwrap().execute("INSERT INTO credential_pending_operations(operation_id,owner_kind,owner_id,operation_type,previous_refs_json,target_refs_json,phase,created_at,updated_at) VALUES(?1,?2,?3,'update','[]','[]','prepared',0,0)",params![pending_id.to_string(),if provider{"provider"}else{"mcp"},owner_id.to_string()]).unwrap();
        for error in [
            ProjectService::prepare_apply(&database, &request(&project))
                .err()
                .unwrap(),
            ProjectService::apply_prepared(&database, &plan).unwrap_err(),
        ] {
            assert!(matches!(error.code, ErrorCode::RecoveryRequired));
        }
    }
}

#[test]
fn project_publication_sources_freeze_latest_mcp_prompt_and_skill_ownership_and_reject_new_receipts()
 {
    for kind in ["mcp", "prompt", "skill"] {
        let root = TestRoot::new();
        let database = Database::open(&root.paths).unwrap();
        let fixture = seed(&database);
        let operation_kind = format!("{kind}_sync");
        record(
            &database,
            &operation_kind,
            Some(if kind == "skill" {
                fixture.skill_id
            } else {
                fixture.mcp_id
            }),
            receipt(&fixture, kind, "older"),
            1,
        );
        record(
            &database,
            &operation_kind,
            Some(if kind == "skill" {
                fixture.skill_id
            } else {
                fixture.mcp_id
            }),
            receipt(&fixture, kind, "latest"),
            2,
        );
        let (_, _, plan) = prepared(&database);
        let tool = &plan.publication_sources().unwrap().tool_list()[0];
        assert_eq!(tool.ownership_list.len(), 1);
        assert_eq!(tool.ownership_list[0].resource_kind, kind);
        let body = std::str::from_utf8(tool.ownership_list[0].receipt.bytes()).unwrap();
        assert!(body.contains("latest"));
        assert!(!body.contains("older"));
        record(
            &database,
            &operation_kind,
            Some(if kind == "skill" {
                fixture.skill_id
            } else {
                fixture.mcp_id
            }),
            receipt(&fixture, kind, "after-prepare"),
            3,
        );
        assert!(matches!(
            ProjectService::apply_prepared(&database, &plan)
                .unwrap_err()
                .code,
            ErrorCode::Conflict
        ));
    }
}

#[test]
fn project_publication_sources_freeze_native_snapshot_rows_and_detect_same_revision_mutation() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    seed(&database);
    database.connection.lock().unwrap().execute("INSERT INTO tool_snapshots(tool_id,file_path,file_hash,desired_hash,projection_version,last_written_at,revision,sync_status) VALUES('codex','C:/isolated/config.toml','before','desired','v1',0,2,'synced')",[]).unwrap();
    let (_, _, plan) = prepared(&database);
    let tool = &plan.publication_sources().unwrap().tool_list()[0];
    assert_eq!(tool.file_snapshot_list.len(), 1);
    assert!(
        std::str::from_utf8(tool.file_snapshot_list[0].bytes())
            .unwrap()
            .contains("C:/isolated/config.toml")
    );
    database
        .connection
        .lock()
        .unwrap()
        .execute("UPDATE tool_snapshots SET file_hash='outside'", [])
        .unwrap();
    assert!(matches!(
        ProjectService::apply_prepared(&database, &plan)
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    ));
}

#[test]
fn project_publication_sources_committed_receipt_replay_precedes_resource_and_credential_checks() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    seed(&database);
    let (_, request, plan) = prepared(&database);
    let committed = ProjectService::apply_prepared(&database, &plan).unwrap();
    database.connection.lock().unwrap().execute_batch("UPDATE prompts SET content='after-commit';UPDATE skills SET installed_version='after-commit'").unwrap();
    let before = current_json(&database);
    let count = operation_count(&database);
    drop(database);
    let database = Database::open(&root.paths).unwrap();
    let replayed = ProjectService::apply_prepared(&database, &plan).unwrap();
    assert_eq!(
        serde_json::to_value(replayed).unwrap(),
        serde_json::to_value(committed).unwrap()
    );
    assert_eq!(current_json(&database), before);
    assert_eq!(operation_count(&database), count);
    assert!(database.operation_status(request.operation_id).is_ok());
}

#[test]
fn project_publication_sources_reject_corrupt_mcp_or_oversize_prompt_before_recording_operation() {
    for oversized in [true, false] {
        let root = TestRoot::new();
        let database = Database::open(&root.paths).unwrap();
        seed(&database);
        let (project, request, plan) = prepared(&database);
        if oversized {
            database
                .connection
                .lock()
                .unwrap()
                .execute(
                    "UPDATE prompts SET content=?1",
                    ["x".repeat(8 * 1024 * 1024 + 1)],
                )
                .unwrap();
        } else {
            database
                .connection
                .lock()
                .unwrap()
                .execute(
                    "UPDATE mcp_servers SET config_json='{\"transport\":\"PRIVATE-INVALID\"}'",
                    [],
                )
                .unwrap();
        }
        let count = operation_count(&database);
        for error in [
            ProjectService::prepare_apply(&database, &request)
                .err()
                .unwrap(),
            ProjectService::apply_prepared(&database, &plan).unwrap_err(),
        ] {
            assert!(
                !serde_json::to_string(&error)
                    .unwrap()
                    .contains("PRIVATE-INVALID")
            );
        }
        assert_eq!(operation_count(&database), count);
        assert_eq!(
            database.get_project(project.project_id).unwrap().revision,
            project.revision
        );
    }
}

#[test]
fn project_publication_sources_ignored_other_tool_bindings_do_not_change_sources_but_current_tool_targets_do()
 {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let fixture = seed(&database);
    let (project, _, plan) = prepared(&database);
    database.connection.lock().unwrap().execute("INSERT INTO prompt_bindings(prompt_id,tool_id,target_path,enabled,sort_order,revision) VALUES(?1,'claude_code','CLAUDE.md',1,1,10)",[fixture.prompt_id.to_string()]).unwrap();
    let fresh = ProjectService::prepare_apply(&database, &request(&project)).unwrap();
    assert_eq!(
        plan.publication_sources().unwrap().source_sha256(),
        fresh.publication_sources().unwrap().source_sha256()
    );
    database.connection.lock().unwrap().execute("INSERT INTO prompt_bindings(prompt_id,tool_id,target_path,enabled,sort_order,revision) VALUES(?1,'codex','rules/AGENTS.md',1,1,10)",[fixture.prompt_id.to_string()]).unwrap();
    assert!(ProjectService::apply_prepared(&database, &plan).is_err());
}

#[test]
fn project_publication_sources_keep_multiple_paths_and_tools_separate() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let fixture = seed(&database);
    database.transaction(|transaction| {
        transaction.execute("INSERT INTO tool_bindings(tool_id,mode,current_provider_id,revision,updated_at) VALUES('claude_code','direct',?1,5,0)",[fixture.provider_id.to_string()])?;
        transaction.execute("INSERT INTO prompt_bindings(prompt_id,tool_id,target_path,enabled,sort_order,revision) VALUES(?1,'claude_code','CLAUDE.md',1,4,3),(?1,'codex','rules/AGENTS.md',0,11,12)",[fixture.prompt_id.to_string()])?;
        Ok(())
    }).unwrap();
    let mut snapshot =
        ProjectService::capture(&database, &[ToolId::Codex, ToolId::ClaudeCode]).unwrap();
    for tool in &mut snapshot.tool_list {
        for resource in &mut tool.resource_snapshot_list {
            if resource.resource_kind == ProjectResourceKind::Prompt {
                resource.enabled = tool.tool_id == ToolId::Codex;
                resource.sort_order = if tool.tool_id == ToolId::Codex { 7 } else { 2 };
            }
        }
    }
    let project = save(&database, snapshot);
    let plan = ProjectService::prepare_apply(&database, &request(&project)).unwrap();
    let list = plan.publication_sources().unwrap().tool_list();
    assert_eq!(list.len(), 2);
    for tool in list {
        let prompt_list: Vec<_> = tool
            .resource_list
            .iter()
            .filter(|resource| resource.desired.resource_kind == ProjectResourceKind::Prompt)
            .collect();
        assert_eq!(
            prompt_list.len(),
            if tool.tool.tool_id == ToolId::Codex {
                2
            } else {
                1
            }
        );
        for resource in prompt_list {
            assert_eq!(resource.desired.enabled, tool.tool.tool_id == ToolId::Codex);
            assert_eq!(
                resource.desired.sort_order,
                if tool.tool.tool_id == ToolId::Codex {
                    7
                } else {
                    2
                }
            );
            if let ProjectResourceContent::Prompt(Some(current)) = &resource.current {
                assert!(
                    current
                        .binding_list
                        .iter()
                        .all(|binding| binding.tool_id == tool.tool.tool_id)
                );
            } else {
                panic!("必须包含当前正文");
            }
        }
    }
}

#[test]
fn project_publication_sources_skip_kept_tool_but_keep_original_binding_observation() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    seed(&database);
    let project = save(
        &database,
        ProjectService::capture(&database, &[ToolId::Codex]).unwrap(),
    );
    database
        .connection
        .lock()
        .unwrap()
        .execute("UPDATE tool_bindings SET revision=revision+1", [])
        .unwrap();
    let mut request = request(&project);
    request.conflict_policy = ProjectConflictPolicy::KeepLocal;
    let plan = ProjectService::prepare_apply(&database, &request).unwrap();
    assert!(plan.publication_sources().unwrap().tool_list().is_empty());
    database
        .connection
        .lock()
        .unwrap()
        .execute("UPDATE tool_bindings SET revision=revision+1", [])
        .unwrap();
    assert!(ProjectService::apply_prepared(&database, &plan).is_err());
}

#[test]
fn project_publication_sources_capture_dangling_outside_resource_as_unknown_instead_of_revision_zero()
 {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let fixture = seed(&database);
    let mut snapshot = ProjectService::capture(&database, &[ToolId::Codex]).unwrap();
    snapshot.tool_list[0]
        .resource_snapshot_list
        .retain(|resource| resource.resource_kind != ProjectResourceKind::Prompt);
    let project = save(&database, snapshot);
    database
        .connection
        .lock()
        .unwrap()
        .execute_batch("PRAGMA foreign_keys=OFF")
        .unwrap();
    database
        .connection
        .lock()
        .unwrap()
        .execute(
            "DELETE FROM prompts WHERE id=?1",
            [fixture.prompt_id.to_string()],
        )
        .unwrap();
    database
        .connection
        .lock()
        .unwrap()
        .execute_batch("PRAGMA foreign_keys=ON")
        .unwrap();
    let plan = ProjectService::prepare_apply(&database, &request(&project)).unwrap();
    let source = plan.publication_sources().unwrap().tool_list()[0]
        .resource_list
        .iter()
        .find(|resource| resource.desired.resource_id == fixture.prompt_id)
        .unwrap();
    assert!(!source.desired.enabled);
    assert_eq!(source.desired.revision, None);
    assert!(matches!(
        source.current,
        ProjectResourceContent::Prompt(None)
    ));
}

#[test]
fn project_publication_sources_reject_invalid_credential_ownership_without_returning_account() {
    for provider in [true, false] {
        let root = TestRoot::new();
        let database = Database::open(&root.paths).unwrap();
        let fixture = seed(&database);
        insert_credential(&database, &fixture, provider);
        let (project, _, plan) = prepared(&database);
        database
            .connection
            .lock()
            .unwrap()
            .execute(
                if provider {
                    "UPDATE provider_credentials SET keychain_account='PRIVATE-WRONG-OWNER'"
                } else {
                    "UPDATE mcp_credentials SET keychain_account='PRIVATE-WRONG-OWNER'"
                },
                [],
            )
            .unwrap();
        for error in [
            ProjectService::prepare_apply(&database, &request(&project))
                .err()
                .unwrap(),
            ProjectService::apply_prepared(&database, &plan).unwrap_err(),
        ] {
            assert!(matches!(error.code, ErrorCode::CredentialConflict));
            assert!(
                !serde_json::to_string(&error)
                    .unwrap()
                    .contains("PRIVATE-WRONG-OWNER")
            );
        }
    }
}

#[test]
fn project_publication_sources_ignore_superseded_or_uncommitted_ownership_but_detect_current_receipt_edit()
 {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let fixture = seed(&database);
    let old = record(
        &database,
        "prompt_sync",
        None,
        receipt(&fixture, "prompt", "old"),
        1,
    );
    let latest = record(
        &database,
        "prompt_sync",
        None,
        receipt(&fixture, "prompt", "latest"),
        2,
    );
    let (project, _, plan) = prepared(&database);
    database
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE operations SET cursor_json=?1 WHERE operation_id=?2",
            params![
                receipt(&fixture, "prompt", "edited-old").to_string(),
                old.to_string()
            ],
        )
        .unwrap();
    let ignored = record(
        &database,
        "prompt_sync",
        None,
        receipt(&fixture, "prompt", "uncommitted"),
        3,
    );
    database
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE operations SET status='failed' WHERE operation_id=?1",
            [ignored.to_string()],
        )
        .unwrap();
    let fresh = ProjectService::prepare_apply(&database, &request(&project)).unwrap();
    assert_eq!(
        plan.publication_sources().unwrap().source_sha256(),
        fresh.publication_sources().unwrap().source_sha256()
    );
    database
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE operations SET cursor_json=?1 WHERE operation_id=?2",
            params![
                receipt(&fixture, "prompt", "changed-current").to_string(),
                latest.to_string()
            ],
        )
        .unwrap();
    assert!(ProjectService::apply_prepared(&database, &plan).is_err());
}

#[test]
fn project_publication_sources_reject_corrupt_or_oversize_ownership_without_writing_or_disclosing_body()
 {
    for oversized in [false, true] {
        let root = TestRoot::new();
        let database = Database::open(&root.paths).unwrap();
        let fixture = seed(&database);
        let (project, _, plan) = prepared(&database);
        let mut target = receipt(
            &fixture,
            if oversized { "prompt" } else { "mcp" },
            "PRIVATE-RECEIPT",
        );
        if oversized {
            target["targetState"]["manifest"]["marker"] =
                format!("PRIVATE-RECEIPT{}", "x".repeat(8 * 1024 * 1024)).into();
        } else {
            target["targetState"]["ownershipList"] = serde_json::json!(["PRIVATE-RECEIPT"]);
        }
        record(
            &database,
            if oversized { "prompt_sync" } else { "mcp_sync" },
            None,
            target,
            1,
        );
        let count = operation_count(&database);
        let before = current_json(&database);
        for error in [
            ProjectService::prepare_apply(&database, &request(&project))
                .err()
                .unwrap(),
            ProjectService::apply_prepared(&database, &plan).unwrap_err(),
        ] {
            assert!(matches!(
                error.code,
                ErrorCode::Conflict | ErrorCode::InvalidInput
            ));
            assert!(
                !serde_json::to_string(&error)
                    .unwrap()
                    .contains("PRIVATE-RECEIPT")
            );
        }
        assert_eq!(operation_count(&database), count);
        assert_eq!(current_json(&database), before);
    }
}

#[test]
fn project_publication_sources_enforce_aggregate_budget_before_writing_any_receipt() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let fixture = seed(&database);
    database
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE prompts SET content=?1",
            ["x".repeat(7 * 1024 * 1024)],
        )
        .unwrap();
    for index in 0..9 {
        database.connection.lock().unwrap().execute("INSERT INTO prompt_bindings(prompt_id,tool_id,target_path,enabled,sort_order,revision) VALUES(?1,'codex',?2,1,0,1)",params![fixture.prompt_id.to_string(),format!("rules/{index}/AGENTS.md")]).unwrap();
    }
    let project = save(
        &database,
        ProjectService::capture(&database, &[ToolId::Codex]).unwrap(),
    );
    let count = operation_count(&database);
    let error = ProjectService::prepare_apply(&database, &request(&project))
        .err()
        .unwrap();
    assert!(matches!(error.code, ErrorCode::InvalidInput));
    assert_eq!(operation_count(&database), count);
}
