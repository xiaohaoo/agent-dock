use super::*;
use crate::domain::project::{
    ProjectConflictChoice, ProjectConflictResolution, ProjectProviderConfiguration, ProjectView,
};
use rusqlite::params;

fn request(project: &ProjectView) -> ProjectApplyRequest {
    ProjectApplyRequest {
        operation_id: Uuid::new_v4(),
        project_id: project.project_id,
        snapshot_id: project.snapshot_id,
        expected_project_revision: Some(project.revision),
        expected_current_state_hash: None,
        resolution_list: Vec::new(),
        conflict_policy: ProjectConflictPolicy::ReplaceLocal,
        confirm: true,
    }
}

fn configuration(model: &str) -> ProjectProviderConfiguration {
    ProjectProviderConfiguration {
        enabled: true,
        sort_order: 7,
        model_mapping: [
            ("default".into(), model.into()),
            ("other".into(), model.into()),
        ]
        .into_iter()
        .collect(),
    }
}

fn bind(database: &Database, fixture: &Fixture) -> String {
    let model: String = database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT model_id FROM provider_models WHERE provider_id=?1 LIMIT 1",
            [fixture.provider_id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    let mapping = serde_json::to_string(&configuration(&model).model_mapping).unwrap();
    database.transaction(|transaction| {
        transaction.execute("INSERT INTO tool_provider_bindings(tool_id,provider_id,enabled,sort_order,model_mapping_json,revision,updated_at) VALUES('codex',?1,1,7,?2,11,0)", params![fixture.provider_id.to_string(), mapping])?;
        Ok(())
    }).unwrap();
    model
}

fn captured(database: &Database) -> ProjectSnapshot {
    ProjectService::capture(database, &[ToolId::Codex]).unwrap()
}

fn assert_unchanged(database: &Database, before: &ProjectSnapshot, operation_id: Uuid) {
    assert_eq!(
        serde_json::to_value(captured(database)).unwrap(),
        serde_json::to_value(before).unwrap()
    );
    let count: u64 = database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM operations WHERE operation_id=?1",
            [operation_id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(count, 0);
}

fn resolve(
    database: &Database,
    project: &ProjectView,
    choice: ProjectConflictChoice,
) -> ProjectApplyRequest {
    let review = preview(database, project);
    let mut request = request(project);
    request.conflict_policy = ProjectConflictPolicy::AskEach;
    request.expected_current_state_hash =
        Some(review.configuration_diff.unwrap().current_state_hash);
    request.resolution_list = review
        .resolution_option_list
        .into_iter()
        .map(|option| {
            if choice == ProjectConflictChoice::UseCurrent {
                assert!(option.can_use_current);
            }
            ProjectConflictResolution {
                target: option.target,
                choice,
            }
        })
        .collect();
    request
}

#[test]
fn project_provider_snapshot_captures_mapping_and_distinguishes_absent_from_legacy() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let fixture = seed(&database);
    let absent = captured(&database);
    let binding = absent.tool_list[0].provider_binding.as_ref().unwrap();
    assert_eq!(binding.revision, None);
    assert!(binding.configuration.is_none());
    let model = bind(&database, &fixture);
    let snapshot = captured(&database);
    let binding = snapshot.tool_list[0].provider_binding.as_ref().unwrap();
    assert_eq!(binding.revision, Some(11));
    assert_eq!(binding.configuration, Some(configuration(&model)));
    let mut legacy_json = serde_json::to_value(snapshot).unwrap();
    legacy_json["toolList"][0]
        .as_object_mut()
        .unwrap()
        .remove("providerBinding");
    let legacy: ProjectSnapshot = serde_json::from_value(legacy_json.clone()).unwrap();
    assert!(legacy.tool_list[0].provider_binding.is_none());
    assert_eq!(serde_json::to_value(&legacy).unwrap(), legacy_json);
    let project = save(&database, legacy);
    ProjectService::apply(&database, &request(&project)).unwrap();
    assert_eq!(
        captured(&database).tool_list[0]
            .provider_binding
            .as_ref()
            .unwrap()
            .revision,
        Some(11)
    );
}

#[test]
fn project_provider_snapshot_applies_and_rolls_back_complete_mapping_without_touching_other_provider()
 {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let fixture = seed(&database);
    let model = bind(&database, &fixture);
    let other = ProviderService::save(&database, &create_request("其他 Provider")).unwrap();
    database.connection.lock().unwrap().execute("INSERT INTO tool_provider_bindings(tool_id,provider_id,revision,updated_at) VALUES('codex',?1,21,0)", [other.provider_id.to_string()]).unwrap();
    let mut snapshot = captured(&database);
    let desired = snapshot.tool_list[0]
        .provider_binding
        .as_mut()
        .unwrap()
        .configuration
        .as_mut()
        .unwrap();
    desired.enabled = false;
    desired.sort_order = -4;
    desired.model_mapping.remove("other");
    let project = save(&database, snapshot.clone());
    let request = request(&project);
    let review = preview(&database, &project);
    let diff = review
        .configuration_diff
        .unwrap()
        .tool_list
        .remove(0)
        .provider_binding_change
        .unwrap();
    assert_eq!(diff.current, Some(configuration(&model)));
    assert_eq!(
        diff.desired,
        snapshot.tool_list[0]
            .provider_binding
            .as_ref()
            .unwrap()
            .configuration
    );
    let result = ProjectService::apply(&database, &request).unwrap();
    assert!(result.native_projection_pending);
    assert_eq!(
        captured(&database).tool_list[0]
            .provider_binding
            .as_ref()
            .unwrap()
            .revision,
        Some(12)
    );
    assert_eq!(
        serde_json::to_value(ProjectService::apply(&database, &request).unwrap()).unwrap(),
        serde_json::to_value(result).unwrap()
    );
    let restored = ProjectService::rollback_apply(
        &database,
        &ProjectApplyRollbackRequest {
            operation_id: request.operation_id,
            confirm: true,
        },
    )
    .unwrap();
    assert_eq!(restored.restored_resource_count, 4);
    let binding = captured(&database)
        .tool_list
        .remove(0)
        .provider_binding
        .unwrap();
    assert_eq!(binding.configuration, Some(configuration(&model)));
    assert_eq!(binding.revision, Some(13));
    let revision: u64 = database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT revision FROM tool_provider_bindings WHERE provider_id=?1",
            [other.provider_id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(revision, 21);
    assert_eq!(
        ProjectService::rollback_apply(
            &database,
            &ProjectApplyRollbackRequest {
                operation_id: request.operation_id,
                confirm: true
            }
        )
        .unwrap()
        .restored_resource_count,
        4
    );
}

#[test]
fn project_provider_snapshot_creates_and_removes_binding_with_reversible_absence() {
    for create in [true, false] {
        let root = TestRoot::new();
        let database = Database::open(&root.paths).unwrap();
        let fixture = seed(&database);
        let model = bind(&database, &fixture);
        let mut snapshot = captured(&database);
        if create {
            database
                .connection
                .lock()
                .unwrap()
                .execute("DELETE FROM tool_provider_bindings", [])
                .unwrap();
            snapshot.tool_list[0]
                .provider_binding
                .as_mut()
                .unwrap()
                .revision = None;
        } else {
            snapshot.tool_list[0]
                .provider_binding
                .as_mut()
                .unwrap()
                .configuration = None;
        }
        let project = save(&database, snapshot);
        let request = request(&project);
        ProjectService::apply(&database, &request).unwrap();
        let after = captured(&database)
            .tool_list
            .remove(0)
            .provider_binding
            .unwrap();
        assert_eq!(after.configuration.is_some(), create);
        assert_eq!(after.revision, create.then_some(1));
        ProjectService::rollback_apply(
            &database,
            &ProjectApplyRollbackRequest {
                operation_id: request.operation_id,
                confirm: true,
            },
        )
        .unwrap();
        let restored = captured(&database)
            .tool_list
            .remove(0)
            .provider_binding
            .unwrap();
        assert_eq!(
            restored.configuration,
            (!create).then(|| configuration(&model))
        );
        assert_eq!(restored.revision, (!create).then_some(13));
    }
}

#[test]
fn project_provider_snapshot_resolves_changed_and_missing_bindings_using_current_observation() {
    for scenario in ["changed", "deleted", "added"] {
        for choice in [
            ProjectConflictChoice::UseCurrent,
            ProjectConflictChoice::KeepLocal,
        ] {
            let root = TestRoot::new();
            let database = Database::open(&root.paths).unwrap();
            let fixture = seed(&database);
            if scenario != "added" {
                bind(&database, &fixture);
            }
            let project = save(&database, captured(&database));
            match scenario {
                "changed" => {
                    database
                        .connection
                        .lock()
                        .unwrap()
                        .execute(
                            "UPDATE tool_provider_bindings SET enabled=0,revision=12",
                            [],
                        )
                        .unwrap();
                }
                "deleted" => {
                    database
                        .connection
                        .lock()
                        .unwrap()
                        .execute("DELETE FROM tool_provider_bindings", [])
                        .unwrap();
                }
                _ => {
                    bind(&database, &fixture);
                }
            }
            let before = captured(&database);
            assert!(ProjectService::apply(&database, &request(&project)).is_err());
            let request = resolve(&database, &project, choice);
            let mut review_request = request.clone();
            review_request.operation_id = Uuid::new_v4();
            review_request.conflict_policy = ProjectConflictPolicy::PreviewOnly;
            let review = ProjectService::apply(&database, &review_request).unwrap();
            assert_eq!(
                review.configuration_diff.as_ref().unwrap().tool_list[0]
                    .provider_binding_change
                    .is_none(),
                choice == ProjectConflictChoice::KeepLocal
            );
            ProjectService::apply(&database, &request).unwrap();
            let current = captured(&database)
                .tool_list
                .remove(0)
                .provider_binding
                .unwrap();
            let expected = if choice == ProjectConflictChoice::KeepLocal {
                &before
            } else {
                &project.snapshot
            };
            assert_eq!(
                current.configuration,
                expected.tool_list[0]
                    .provider_binding
                    .as_ref()
                    .unwrap()
                    .configuration
            );
        }
    }
}

#[test]
fn project_provider_snapshot_keep_local_parent_preserves_current_provider_and_mapping() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let fixture = seed(&database);
    bind(&database, &fixture);
    let mut snapshot = captured(&database);
    snapshot.tool_list[0]
        .provider_binding
        .as_mut()
        .unwrap()
        .configuration
        .as_mut()
        .unwrap()
        .enabled = false;
    let project = save(&database, snapshot);
    database
        .connection
        .lock()
        .unwrap()
        .execute("UPDATE providers SET revision=revision+1", [])
        .unwrap();
    let mut request = request(&project);
    request.conflict_policy = ProjectConflictPolicy::KeepLocal;
    ProjectService::apply(&database, &request).unwrap();
    assert!(
        captured(&database).tool_list[0]
            .provider_binding
            .as_ref()
            .unwrap()
            .configuration
            .as_ref()
            .unwrap()
            .enabled
    );
}

#[test]
fn project_provider_snapshot_parent_decisions_require_consistent_binding_choice() {
    for keep in [true, false] {
        let root = TestRoot::new();
        let database = Database::open(&root.paths).unwrap();
        let fixture = seed(&database);
        bind(&database, &fixture);
        let mut snapshot = captured(&database);
        snapshot.tool_list[0]
            .provider_binding
            .as_mut()
            .unwrap()
            .configuration
            .as_mut()
            .unwrap()
            .enabled = false;
        let project = save(&database, snapshot);
        database.connection.lock().unwrap().execute_batch("UPDATE providers SET revision=revision+1; UPDATE tool_provider_bindings SET revision=revision+1").unwrap();
        let request = resolve(
            &database,
            &project,
            if keep {
                ProjectConflictChoice::KeepLocal
            } else {
                ProjectConflictChoice::UseCurrent
            },
        );
        if keep {
            let mut invalid = request.clone();
            invalid.resolution_list.iter_mut().find(|resolution| matches!(&resolution.target,
                crate::domain::project::ProjectConflictTarget::Resource {resource_kind, ..} if resource_kind == "provider_binding"
            )).unwrap().choice = ProjectConflictChoice::UseCurrent;
            let before = captured(&database);
            assert!(matches!(
                ProjectService::apply(&database, &invalid).unwrap_err().code,
                ErrorCode::InvalidInput
            ));
            assert_unchanged(&database, &before, invalid.operation_id);
        }
        ProjectService::apply(&database, &request).unwrap();
        let binding = captured(&database)
            .tool_list
            .remove(0)
            .provider_binding
            .unwrap();
        assert_eq!(binding.revision, Some(if keep { 12 } else { 13 }));
        assert_eq!(binding.configuration.unwrap().enabled, keep);
    }
}

#[test]
fn project_provider_snapshot_detects_mapping_body_and_unselected_binding_drift_after_preparation() {
    for scenario in ["body", "unselected"] {
        let root = TestRoot::new();
        let database = Database::open(&root.paths).unwrap();
        let fixture = seed(&database);
        bind(&database, &fixture);
        let project = save(&database, captured(&database));
        let request = request(&project);
        let plan = ProjectService::prepare_apply(&database, &request).unwrap();
        if scenario == "body" {
            database
                .connection
                .lock()
                .unwrap()
                .execute(
                    "UPDATE tool_provider_bindings SET model_mapping_json='{}'",
                    [],
                )
                .unwrap();
        } else {
            let other = ProviderService::save(&database, &create_request("观察外绑定")).unwrap();
            database.connection.lock().unwrap().execute("INSERT INTO tool_provider_bindings(tool_id,provider_id,updated_at) VALUES('codex',?1,0)", [other.provider_id.to_string()]).unwrap();
        }
        let before = captured(&database);
        assert!(ProjectService::apply_prepared(&database, &plan).is_err());
        assert_unchanged(&database, &before, request.operation_id);
    }
}

#[test]
fn project_provider_snapshot_rejects_unknown_patch_duplicate_mapping_and_invalid_model_without_leaking_input()
 {
    for invalid in ["patch", "array_patch", "duplicate", "unknown_model"] {
        let root = TestRoot::new();
        let database = Database::open(&root.paths).unwrap();
        let fixture = seed(&database);
        bind(&database, &fixture);
        let mut snapshot = captured(&database);
        if invalid == "unknown_model" {
            snapshot.tool_list[0]
                .provider_binding
                .as_mut()
                .unwrap()
                .configuration
                .as_mut()
                .unwrap()
                .model_mapping
                .insert("default".into(), "missing-model".into());
            let project = save(&database, snapshot);
            let request = request(&project);
            let before = captured(&database);
            assert!(matches!(
                ProjectService::apply(&database, &request).unwrap_err().code,
                ErrorCode::Conflict
            ));
            assert_unchanged(&database, &before, request.operation_id);
        } else {
            let sql = if invalid == "array_patch" {
                "UPDATE tool_provider_bindings SET config_patch_json='[]'"
            } else if invalid == "patch" {
                "UPDATE tool_provider_bindings SET config_patch_json='{\"authorization\":\"PRIVATE-INPUT\"}'"
            } else {
                "UPDATE tool_provider_bindings SET model_mapping_json='{\"default\":\"a\",\"default\":\"PRIVATE-INPUT\"}'"
            };
            database
                .connection
                .lock()
                .unwrap()
                .execute(sql, [])
                .unwrap();
            let error = ProjectService::capture(&database, &[ToolId::Codex]).unwrap_err();
            assert!(matches!(error.code, ErrorCode::UnsupportedFormat));
            assert!(
                !serde_json::to_string(&error)
                    .unwrap()
                    .contains("PRIVATE-INPUT")
            );
        }
    }
}

#[test]
fn project_provider_snapshot_reserves_rollback_revision_before_updates_or_deletion() {
    for delete in [true, false] {
        let root = TestRoot::new();
        let database = Database::open(&root.paths).unwrap();
        let fixture = seed(&database);
        bind(&database, &fixture);
        database
            .connection
            .lock()
            .unwrap()
            .execute(
                "UPDATE tool_provider_bindings SET revision=9223372036854775806",
                [],
            )
            .unwrap();
        let mut snapshot = captured(&database);
        if delete {
            snapshot.tool_list[0]
                .provider_binding
                .as_mut()
                .unwrap()
                .configuration = None;
        }
        let project = save(&database, snapshot);
        let request = request(&project);
        let before = captured(&database);
        assert!(matches!(
            ProjectService::apply(&database, &request).unwrap_err().code,
            ErrorCode::Conflict
        ));
        assert_unchanged(&database, &before, request.operation_id);
    }
}

#[test]
fn project_provider_snapshot_binding_validation_rejects_duplicate_keys_and_invalid_versions() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let fixture = seed(&database);
    bind(&database, &fixture);
    let snapshot = captured(&database);
    let json = serde_json::to_string(&snapshot).unwrap();
    let duplicate = json.replace(
        "\"modelMapping\":{",
        "\"modelMapping\":{\"default\":\"duplicate\",",
    );
    assert!(serde_json::from_str::<ProjectSnapshot>(&duplicate).is_err());
    for scenario in ["revision", "provider", "empty", "limit", "control"] {
        let mut invalid = snapshot.clone();
        let tool = &mut invalid.tool_list[0];
        match scenario {
            "revision" => tool.provider_binding.as_mut().unwrap().revision = Some(u64::MAX),
            "provider" => {
                tool.provider_id = None;
                tool.provider_revision = None;
            }
            _ => {
                let mapping = &mut tool
                    .provider_binding
                    .as_mut()
                    .unwrap()
                    .configuration
                    .as_mut()
                    .unwrap()
                    .model_mapping;
                match scenario {
                    "empty" => {
                        mapping.insert("".into(), "x".into());
                    }
                    "limit" => {
                        mapping.insert("x".into(), "x".repeat(201));
                    }
                    _ => {
                        mapping.insert("x".into(), "x\n".into());
                    }
                }
            }
        }
        assert!(invalid.validate().is_err(), "{scenario}");
    }
}

#[test]
fn project_provider_snapshot_conflicting_rollback_preserves_whole_project() {
    for deleted in [true, false] {
        let root = TestRoot::new();
        let database = Database::open(&root.paths).unwrap();
        let fixture = seed(&database);
        bind(&database, &fixture);
        let project = save(&database, captured(&database));
        let request = request(&project);
        ProjectService::apply(&database, &request).unwrap();
        database
            .connection
            .lock()
            .unwrap()
            .execute(
                if deleted {
                    "DELETE FROM tool_provider_bindings"
                } else {
                    "UPDATE tool_provider_bindings SET revision=revision+1"
                },
                [],
            )
            .unwrap();
        let before = captured(&database);
        let error = ProjectService::rollback_apply(
            &database,
            &ProjectApplyRollbackRequest {
                operation_id: request.operation_id,
                confirm: true,
            },
        )
        .unwrap_err();
        assert_eq!(
            error.details["conflictList"][0]["resourceKind"],
            "provider_binding"
        );
        assert_eq!(
            serde_json::to_value(captured(&database)).unwrap(),
            serde_json::to_value(before).unwrap()
        );
    }
}

#[test]
fn project_provider_snapshot_sql_and_outer_commit_failure_roll_back_mapping_and_all_bindings() {
    for commit_failure in [false, true] {
        let root = TestRoot::new();
        let database = Database::open(&root.paths).unwrap();
        let fixture = seed(&database);
        bind(&database, &fixture);
        let mut snapshot = captured(&database);
        snapshot.tool_list[0]
            .provider_binding
            .as_mut()
            .unwrap()
            .configuration
            .as_mut()
            .unwrap()
            .model_mapping
            .clear();
        let project = save(&database, snapshot);
        let request = request(&project);
        let before = captured(&database);
        let sql = if commit_failure {
            "CREATE TABLE project_model_parent(id INTEGER PRIMARY KEY);CREATE TABLE project_model_child(id INTEGER REFERENCES project_model_parent(id) DEFERRABLE INITIALLY DEFERRED);CREATE TRIGGER fail_model_apply AFTER INSERT ON operations WHEN NEW.operation_id='OPERATION' BEGIN INSERT INTO project_model_child VALUES(9); END;"
        } else {
            "CREATE TRIGGER fail_model_apply BEFORE UPDATE ON mcp_bindings BEGIN SELECT RAISE(ABORT,'model apply fixture'); END;"
        }.replace("OPERATION", &request.operation_id.to_string());
        database
            .connection
            .lock()
            .unwrap()
            .execute_batch(&sql)
            .unwrap();
        assert!(ProjectService::apply(&database, &request).is_err());
        assert_unchanged(&database, &before, request.operation_id);
        database
            .connection
            .lock()
            .unwrap()
            .execute_batch("DROP TRIGGER fail_model_apply")
            .unwrap();
        ProjectService::apply(&database, &request).unwrap();
        assert!(
            captured(&database).tool_list[0]
                .provider_binding
                .as_ref()
                .unwrap()
                .configuration
                .as_ref()
                .unwrap()
                .model_mapping
                .is_empty()
        );
    }
}

#[test]
fn project_provider_snapshot_export_v3_roundtrip_and_legacy_import_remain_explicit() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let fixture = seed(&database);
    bind(&database, &fixture);
    save(&database, captured(&database));
    let exported = database.export_projects().unwrap();
    assert_eq!(exported.version, 3);
    for version in [1, 2, 3] {
        let mut export = exported.clone();
        export.version = version;
        let mut request = crate::domain::project::ProjectImportRequest {
            operation_id: Uuid::new_v4(),
            snapshot: export,
            confirm: true,
        };
        assert_eq!(
            ProjectService::validate_import(&request).is_ok(),
            version == 3
        );
        if version < 3 {
            request.snapshot.project_list[0].snapshot.tool_list[0].provider_binding = None;
        }
        let other_root = TestRoot::new();
        let other = Database::open(&other_root.paths).unwrap();
        let imported = ProjectService::import(&other, &request).unwrap();
        assert_eq!(
            serde_json::to_value(&imported.imported_list[0].snapshot).unwrap(),
            serde_json::to_value(&request.snapshot.project_list[0].snapshot).unwrap()
        );
    }
}
