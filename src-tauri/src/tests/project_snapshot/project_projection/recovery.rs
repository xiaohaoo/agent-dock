use super::*;
use crate::{
    domain::{ConfigRecoveryRequest, project::ProjectApplyResult},
    platform::filesystem::{self, FilePublishPlan},
    repository::ProjectPublicationFile,
};
use tokio_util::sync::CancellationToken;

fn interrupted(
    tool_id: ToolId,
    published_count: usize,
    leave_staged: bool,
) -> (ProjectionFixture, Uuid, Vec<ProjectPublicationFile>) {
    let fixture = ProjectionFixture::new(tool_id);
    let mut snapshot = fixture.snapshot();
    snapshot.tool_list[0]
        .resource_snapshot_list
        .iter_mut()
        .find(|item| item.resource_id == fixture.mcp_id)
        .unwrap()
        .enabled = false;
    let plan = fixture.prepare(snapshot);
    let projection = fixture.compose(&plan, fixture.inputs()).unwrap();
    let mut file_list: Vec<_> = projection
        .file_list
        .iter()
        .map(|file| file.plan.clone())
        .collect();
    file_list.sort_by(|left, right| left.file_path.cmp(&right.file_path));
    ProjectService::register_publication(&fixture.database, &plan, &file_list).unwrap();
    {
        let _credential_guard = fixture.database.credential_write_lock.lock().unwrap();
        let backup_guard = fixture.database.backup_write_lock.lock().unwrap();
        let _lock_list: Vec<_> = file_list
            .iter()
            .map(|file| {
                lock::TargetLock::acquire_for_path(
                    &fixture.root.paths.lock_dir,
                    std::path::Path::new(&file.file_path),
                )
                .unwrap()
            })
            .collect();
        for file in &projection.file_list {
            if file.plan.before_hash == file.plan.after_hash {
                continue;
            }
            for kind in [
                crate::domain::backup::ToolRestorePointKind::ToolFirstWrite,
                crate::domain::backup::ToolRestorePointKind::OperationRollback,
            ] {
                BackupService::capture_tool_file_under_lock(
                    &fixture.database,
                    &fixture.root.paths,
                    &fixture.store,
                    &ToolRestorePointPlan::new(
                        plan.operation_id(),
                        file.plan.tool_id.clone(),
                        file.plan.path_id.clone(),
                        kind,
                    ),
                    std::path::Path::new(&file.plan.file_path),
                    &backup_guard,
                )
                .unwrap();
            }
        }
        fixture
            .database
            .set_config_pending_phase(plan.operation_id(), "publishing")
            .unwrap();
        for (index, file) in file_list.iter().enumerate() {
            let content = projection
                .file_list
                .iter()
                .find(|item| item.plan.file_path == file.file_path)
                .unwrap();
            let publish = FilePublishPlan::new(
                std::path::Path::new(&file.file_path),
                Some(&file.before_hash),
                &file.after_hash,
                plan.operation_id(),
            )
            .unwrap();
            if leave_staged || index < published_count {
                publish.prepare(content.content.bytes()).unwrap();
                fixture
                    .database
                    .set_config_file_phase(plan.operation_id(), &file.file_path, "staged")
                    .unwrap();
            }
            if index < published_count {
                publish.publish().unwrap();
                // 故意不登记published，验证恢复按真实哈希而非旧阶段推断。
            }
        }
    }
    (reopen(fixture), plan.operation_id(), file_list)
}

pub(super) fn reopen(fixture: ProjectionFixture) -> ProjectionFixture {
    let ProjectionFixture {
        root,
        database,
        store,
        tool_id,
        mcp_id,
        prompt_id,
    } = fixture;
    drop(database);
    let database = Database::open(&root.paths).unwrap();
    ProjectionFixture {
        root,
        database,
        store,
        tool_id,
        mcp_id,
        prompt_id,
    }
}

fn resume(
    fixture: &ProjectionFixture,
    operation_id: Uuid,
    file_list: &[ProjectPublicationFile],
    cancel: &CancellationToken,
) -> Result<ProjectApplyResult, CommandError> {
    ProjectProjectionService::resume_in_isolation(
        &fixture.database,
        &fixture.root.paths,
        &fixture.store,
        &ConfigRecoveryRequest {
            operation_id,
            confirm: true,
        },
        cancel,
        file_list.to_vec(),
    )
}

#[test]
fn project_resume_reopens_zero_partial_and_all_published_files_and_replays_original_result() {
    for (tool_id, count) in [
        (ToolId::ClaudeCode, 3),
        (ToolId::Codex, 2),
        (ToolId::GeminiCli, 3),
    ] {
        for published_count in [0, 1, count] {
            let (fixture, operation_id, file_list) =
                interrupted(tool_id.clone(), published_count, published_count == 1);
            let result = resume(
                &fixture,
                operation_id,
                &file_list,
                &CancellationToken::new(),
            )
            .unwrap();
            assert_eq!(result.status, "committed");
            assert!(!result.native_projection_pending);
            for file in &file_list {
                assert_eq!(
                    sha256_bytes(&fs::read(&file.file_path).unwrap()),
                    file.after_hash
                );
                assert!(
                    !FilePublishPlan::temporary_path_for(
                        std::path::Path::new(&file.file_path),
                        operation_id
                    )
                    .unwrap()
                    .exists()
                );
            }
            let (pending, receipts): (u64,u64) = fixture.database.connection.lock().unwrap().query_row("SELECT (SELECT COUNT(*) FROM pending_operations WHERE operation_id=?1),(SELECT COUNT(*) FROM config_operation_results WHERE operation_id=?1 AND result='committed' AND tool_id IS NULL AND revision IS NULL)", [operation_id.to_string()], |row| Ok((row.get(0)?,row.get(1)?))).unwrap();
            assert_eq!((pending, receipts), (0, 1));
            let enabled: bool = fixture
                .database
                .connection
                .lock()
                .unwrap()
                .query_row(
                    "SELECT enabled FROM mcp_bindings WHERE mcp_id=?1 AND tool_id=?2",
                    params![fixture.mcp_id.to_string(), fixture.tool_id.as_str()],
                    |row| row.get(0),
                )
                .unwrap();
            assert!(!enabled);
            let fixture = reopen(fixture);
            // 已完成重放不得再碰旧来源、已删除的密文/凭据或后续绑定。
            fixture
                .database
                .connection
                .lock()
                .unwrap()
                .execute("UPDATE prompts SET content='Later source'", [])
                .unwrap();
            fixture.store.0.lock().unwrap().clear();
            fs::write(&file_list[0].file_path, b"Later file").unwrap();
            let before = fixture.state();
            let replay = resume(&fixture, operation_id, &[], &CancellationToken::new()).unwrap();
            assert_eq!(
                serde_json::to_value(replay).unwrap(),
                serde_json::to_value(result).unwrap()
            );
            assert_eq!(fixture.state(), before);
            fs::remove_file(&file_list[0].file_path).unwrap();
            fs::create_dir(&file_list[0].file_path).unwrap();
            let production_replay = ProjectService::resume_publication(
                &fixture.database,
                &fixture.root.paths,
                &fixture.store,
                &ConfigRecoveryRequest {
                    operation_id,
                    confirm: true,
                },
                &CancellationToken::new(),
            )
            .unwrap();
            assert_eq!(production_replay.status, "committed");
        }
    }
}

#[test]
fn project_resume_rejects_drift_and_missing_evidence_before_any_publication() {
    for scenario in [
        "source",
        "credential",
        "envelope",
        "key",
        "index",
        "index_path",
        "backup_budget",
        "target",
        "missing",
        "staged",
        "legacy",
        "rollback",
        "cancel_requested",
        "authorization",
    ] {
        let (fixture, operation_id, mut file_list) = interrupted(ToolId::ClaudeCode, 1, true);
        match scenario {
            "source" => {
                fixture
                    .database
                    .connection
                    .lock()
                    .unwrap()
                    .execute("UPDATE prompts SET content='External source'", [])
                    .unwrap();
            }
            "backup_budget" => {
                fixture.database.connection.lock().unwrap().execute("UPDATE pending_operation_files SET backup_plan_json=json_array(replace(hex(zeroblob(65537)),'00','x')) WHERE operation_id=?1", [operation_id.to_string()]).unwrap();
            }
            "credential" => {
                let reference = fixture.database.connection.lock().unwrap().query_row("SELECT keychain_service,keychain_account FROM provider_credentials LIMIT 1", [], |row| Ok(CredentialRef { service: row.get(0)?,account: row.get(1)? })).unwrap();
                fixture
                    .store
                    .set(&reference, &SecretValue::new(b"new-provider-key".to_vec()))
                    .unwrap();
            }
            "envelope" | "key" | "index" | "index_path" => {
                let (id, reference): (String,String) = fixture.database.connection.lock().unwrap().query_row("SELECT id,keychain_ref_json FROM backup_records WHERE operation_id=?1 AND backup_type='operation_rollback' LIMIT 1", [operation_id.to_string()], |row| Ok((row.get(0)?,row.get(1)?))).unwrap();
                match scenario {
                    "envelope" => fs::write(
                        fixture
                            .root
                            .paths
                            .encrypted_backup_path(Uuid::parse_str(&id).unwrap()),
                        b"Damaged envelope",
                    )
                    .unwrap(),
                    "key" => {
                        fixture
                            .store
                            .delete(&serde_json::from_str::<CredentialRef>(&reference).unwrap())
                            .unwrap();
                    }
                    "index_path" => {
                        fixture.database.connection.lock().unwrap().execute("UPDATE backup_records SET backup_path='backups/encrypted/wrong.adbk' WHERE id=?1", [id]).unwrap();
                    }
                    _ => {
                        fixture
                            .database
                            .connection
                            .lock()
                            .unwrap()
                            .execute(
                                "UPDATE backup_records SET verified_at=NULL WHERE id=?1",
                                [id],
                            )
                            .unwrap();
                    }
                }
            }
            "target" => {
                fs::write(&file_list.last().unwrap().file_path, b"External target").unwrap()
            }
            "missing" => fs::remove_file(&file_list.last().unwrap().file_path).unwrap(),
            "staged" => fs::write(
                FilePublishPlan::temporary_path_for(
                    std::path::Path::new(&file_list.last().unwrap().file_path),
                    operation_id,
                )
                .unwrap(),
                b"Unknown staged",
            )
            .unwrap(),
            "legacy" => {
                fixture.database.connection.lock().unwrap().execute("UPDATE operations SET cursor_json=json_remove(cursor_json,'$.projectResumeContract','$.configRecoveryDirection') WHERE operation_id=?1", [operation_id.to_string()]).unwrap();
            }
            "rollback" => {
                fixture
                    .database
                    .set_config_pending_phase(operation_id, "rolling_back")
                    .unwrap();
                fixture
                    .database
                    .mark_config_pending_recovery(
                        operation_id,
                        &CommandError::conflict("Injected rollback interruption"),
                    )
                    .unwrap();
            }
            "cancel_requested" => {
                fixture
                    .database
                    .connection
                    .lock()
                    .unwrap()
                    .execute(
                        "UPDATE operations SET cancel_requested=1 WHERE operation_id=?1",
                        [operation_id.to_string()],
                    )
                    .unwrap();
            }
            "authorization" => {
                file_list[0].cli_revision = Some(999);
            }
            _ => unreachable!(),
        }
        let before_files: Vec<_> = file_list
            .iter()
            .map(|file| fs::read(&file.file_path).ok())
            .collect();
        let before_snapshot = serde_json::to_value(fixture.snapshot()).unwrap();
        let error = resume(
            &fixture,
            operation_id,
            &file_list,
            &CancellationToken::new(),
        )
        .unwrap_err();
        assert!(
            !error
                .message
                .contains(std::str::from_utf8(PROVIDER_KEY).unwrap()),
            "{scenario}"
        );
        assert_eq!(
            file_list
                .iter()
                .map(|file| fs::read(&file.file_path).ok())
                .collect::<Vec<_>>(),
            before_files,
            "{scenario}"
        );
        assert_eq!(
            serde_json::to_value(fixture.snapshot()).unwrap(),
            before_snapshot,
            "{scenario}"
        );
        let (pending, result): (u64,u64) = fixture.database.connection.lock().unwrap().query_row("SELECT (SELECT COUNT(*) FROM pending_operations WHERE operation_id=?1),(SELECT COUNT(*) FROM config_operation_results WHERE operation_id=?1)",[operation_id.to_string()],|row| Ok((row.get(0)?,row.get(1)?))).unwrap();
        assert_eq!((pending, result), (1, 0), "{scenario}");
    }
}

#[test]
fn project_resume_preserves_pending_on_sql_and_outer_commit_failure_then_retries_after_restart() {
    for fail_phase in [
        "resume_sql",
        "resume_commit",
        "complete_sql",
        "complete_commit",
    ] {
        let (fixture, operation_id, file_list) = interrupted(ToolId::Codex, 1, false);
        let phase = if fail_phase.starts_with("resume") {
            "publishing"
        } else {
            "completed"
        };
        let failure = if fail_phase.ends_with("commit") {
            format!(
                "CREATE TABLE resume_parent(id INTEGER PRIMARY KEY);CREATE TABLE resume_failure(id INTEGER REFERENCES resume_parent(id) DEFERRABLE INITIALLY DEFERRED);CREATE TRIGGER reject_resume AFTER UPDATE ON operations WHEN NEW.operation_id='{operation_id}' AND NEW.phase='{phase}' BEGIN INSERT INTO resume_failure(id) VALUES(1);END;"
            )
        } else {
            format!(
                "CREATE TRIGGER reject_resume BEFORE UPDATE ON operations WHEN NEW.operation_id='{operation_id}' AND NEW.phase='{phase}' BEGIN SELECT RAISE(ABORT,'injected resume failure');END;"
            )
        };
        fixture
            .database
            .connection
            .lock()
            .unwrap()
            .execute_batch(&failure)
            .unwrap();
        let before_snapshot = serde_json::to_value(fixture.snapshot()).unwrap();
        let error = resume(
            &fixture,
            operation_id,
            &file_list,
            &CancellationToken::new(),
        )
        .unwrap_err();
        if fail_phase.ends_with("commit") {
            assert!(
                matches!(error.code, ErrorCode::DatabaseCommitFailed),
                "{fail_phase}"
            );
        }
        assert_eq!(
            serde_json::to_value(fixture.snapshot()).unwrap(),
            before_snapshot
        );
        let (pending,result): (u64,u64) = fixture.database.connection.lock().unwrap().query_row("SELECT (SELECT COUNT(*) FROM pending_operations WHERE operation_id=?1),(SELECT COUNT(*) FROM config_operation_results WHERE operation_id=?1)",[operation_id.to_string()],|row| Ok((row.get(0)?,row.get(1)?))).unwrap();
        assert_eq!((pending, result), (1, 0));
        fixture
            .database
            .connection
            .lock()
            .unwrap()
            .execute_batch("DROP TRIGGER reject_resume")
            .unwrap();
        let fixture = reopen(fixture);
        assert_eq!(
            resume(
                &fixture,
                operation_id,
                &file_list,
                &CancellationToken::new()
            )
            .unwrap()
            .status,
            "committed"
        );
    }
}

#[test]
fn project_resume_cancel_before_publish_keeps_original_files_and_can_resume_or_rollback() {
    for action in ["resume", "rollback"] {
        let (fixture, operation_id, file_list) = interrupted(ToolId::Codex, 0, false);
        let before: Vec<_> = file_list
            .iter()
            .map(|file| fs::read(&file.file_path).unwrap())
            .collect();
        let cancel = CancellationToken::new();
        let hook_cancel = cancel.clone();
        filesystem::FILE_PUBLISH_HOOK.with_borrow_mut(|hook| {
            *hook = Some(Box::new(move |boundary| {
                if boundary == filesystem::FilePublishBoundary::TemporarySynced {
                    hook_cancel.cancel();
                }
                Ok(())
            }))
        });
        let attempt = resume(&fixture, operation_id, &file_list, &cancel);
        filesystem::FILE_PUBLISH_HOOK.with_borrow_mut(|hook| *hook = None);
        assert!(matches!(attempt.unwrap_err().code, ErrorCode::Cancelled));
        assert_eq!(
            file_list
                .iter()
                .map(|file| fs::read(&file.file_path).unwrap())
                .collect::<Vec<_>>(),
            before
        );
        let fixture = reopen(fixture);
        if action == "resume" {
            assert_eq!(
                resume(
                    &fixture,
                    operation_id,
                    &file_list,
                    &CancellationToken::new()
                )
                .unwrap()
                .status,
                "committed"
            );
        } else {
            let result = crate::application::tool_service::ToolService::rollback_pending(
                &fixture.database,
                &fixture.root.paths,
                &fixture.store,
                &ConfigRecoveryRequest {
                    operation_id,
                    confirm: true,
                },
            )
            .unwrap();
            assert_eq!(result.status, "rolled_back");
            assert_eq!(
                file_list
                    .iter()
                    .map(|file| fs::read(&file.file_path).unwrap())
                    .collect::<Vec<_>>(),
                before
            );
        }
    }
}

#[test]
fn project_resume_rejects_missing_confirmation_even_when_result_is_already_committed() {
    let (fixture, operation_id, file_list) = interrupted(ToolId::Codex, 2, false);
    resume(
        &fixture,
        operation_id,
        &file_list,
        &CancellationToken::new(),
    )
    .unwrap();
    let error = ProjectProjectionService::resume_in_isolation(
        &fixture.database,
        &fixture.root.paths,
        &fixture.store,
        &ConfigRecoveryRequest {
            operation_id,
            confirm: false,
        },
        &CancellationToken::new(),
        Vec::new(),
    )
    .unwrap_err();
    assert!(matches!(error.code, ErrorCode::InvalidInput));
}

#[test]
fn project_resume_keeps_first_restore_point_from_an_earlier_operation() {
    let (fixture, operation_id, file_list) = interrupted(ToolId::Codex, 1, false);
    resume(
        &fixture,
        operation_id,
        &file_list,
        &CancellationToken::new(),
    )
    .unwrap();
    fixture
        .database
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE prompts SET content='New current prompt',revision=revision+1",
            [],
        )
        .unwrap();
    let plan = fixture.prepare(fixture.snapshot());
    let mut input_list = fixture.inputs();
    for input in &mut input_list {
        input.original = SecretValue::new(fs::read(&input.file_path).unwrap());
    }
    let projection = fixture.compose(&plan, input_list).unwrap();
    let mut file_list: Vec<_> = projection
        .file_list
        .iter()
        .map(|file| file.plan.clone())
        .collect();
    file_list.sort_by(|left, right| left.file_path.cmp(&right.file_path));
    ProjectService::register_publication(&fixture.database, &plan, &file_list).unwrap();
    {
        let _credential_guard = fixture.database.credential_write_lock.lock().unwrap();
        let backup_guard = fixture.database.backup_write_lock.lock().unwrap();
        let _lock_list: Vec<_> = file_list
            .iter()
            .map(|file| {
                lock::TargetLock::acquire_for_path(
                    &fixture.root.paths.lock_dir,
                    std::path::Path::new(&file.file_path),
                )
                .unwrap()
            })
            .collect();
        for file in &projection.file_list {
            if file.plan.before_hash == file.plan.after_hash {
                continue;
            }
            BackupService::capture_tool_file_under_lock(
                &fixture.database,
                &fixture.root.paths,
                &fixture.store,
                &ToolRestorePointPlan::new(
                    plan.operation_id(),
                    file.plan.tool_id.clone(),
                    file.plan.path_id.clone(),
                    crate::domain::backup::ToolRestorePointKind::OperationRollback,
                ),
                std::path::Path::new(&file.plan.file_path),
                &backup_guard,
            )
            .unwrap();
        }
        fixture
            .database
            .set_config_pending_phase(plan.operation_id(), "publishing")
            .unwrap();
        for file in &projection.file_list {
            let publish = FilePublishPlan::new(
                std::path::Path::new(&file.plan.file_path),
                Some(&file.plan.before_hash),
                &file.plan.after_hash,
                plan.operation_id(),
            )
            .unwrap();
            publish.prepare(file.content.bytes()).unwrap();
            publish.publish().unwrap();
        }
    }
    let fixture = reopen(fixture);
    assert_eq!(
        resume(
            &fixture,
            plan.operation_id(),
            &file_list,
            &CancellationToken::new()
        )
        .unwrap()
        .status,
        "committed"
    );
    let first_operation_list: Vec<String> = fixture
        .database
        .connection
        .lock()
        .unwrap()
        .prepare("SELECT operation_id FROM backup_records WHERE backup_type='tool_first_write'")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert!(!first_operation_list.is_empty());
    assert!(
        first_operation_list
            .iter()
            .all(|id| *id == operation_id.to_string())
    );
}

#[test]
fn project_resume_restarts_after_atomic_publish_failure_and_ignores_cancel_after_publish_begins() {
    for scenario in ["publish_failure", "late_cancel"] {
        let (fixture, operation_id, file_list) = interrupted(ToolId::ClaudeCode, 0, false);
        let cancel = CancellationToken::new();
        let hook_cancel = cancel.clone();
        let should_fail = scenario == "publish_failure";
        let mut fired = false;
        filesystem::FILE_PUBLISH_HOOK.with_borrow_mut(|hook| {
            *hook = Some(Box::new(move |boundary| {
                if boundary == filesystem::FilePublishBoundary::Published && !fired {
                    fired = true;
                    hook_cancel.cancel();
                    if should_fail {
                        return Err(CommandError::new(
                            ErrorCode::PermissionDenied,
                            "Injected readback failure",
                        ));
                    }
                }
                Ok(())
            }))
        });
        let attempt = resume(&fixture, operation_id, &file_list, &cancel);
        filesystem::FILE_PUBLISH_HOOK.with_borrow_mut(|hook| *hook = None);
        if scenario == "late_cancel" {
            assert_eq!(attempt.unwrap().status, "committed");
        } else {
            assert!(matches!(
                attempt.unwrap_err().code,
                ErrorCode::PermissionDenied
            ));
            let after_count = file_list
                .iter()
                .filter(|file| sha256_bytes(&fs::read(&file.file_path).unwrap()) == file.after_hash)
                .count();
            assert!(after_count > 0 && after_count < file_list.len());
            let fixture = reopen(fixture);
            assert_eq!(
                resume(
                    &fixture,
                    operation_id,
                    &file_list,
                    &CancellationToken::new()
                )
                .unwrap()
                .status,
                "committed"
            );
        }
    }
}

#[test]
fn project_resume_cannot_reverse_an_interrupted_rollback_after_restart() {
    let (fixture, operation_id, file_list) = interrupted(ToolId::Codex, 2, false);
    fixture
        .database
        .set_config_pending_phase(operation_id, "rolling_back")
        .unwrap();
    // 真实回滚已经恢复一个文件，即使现场同时含before和after，也不能改为续交。
    let original = fixture
        .inputs()
        .into_iter()
        .find(|file| file.file_path == file_list[0].file_path)
        .unwrap();
    fs::write(&original.file_path, original.original.bytes()).unwrap();
    let fixture = reopen(fixture);
    let before = fixture.state();
    assert!(matches!(
        resume(
            &fixture,
            operation_id,
            &file_list,
            &CancellationToken::new()
        )
        .unwrap_err()
        .code,
        ErrorCode::RecoveryRequired
    ));
    assert_eq!(fixture.state(), before);
    assert_eq!(
        crate::application::tool_service::ToolService::rollback_pending(
            &fixture.database,
            &fixture.root.paths,
            &fixture.store,
            &ConfigRecoveryRequest {
                operation_id,
                confirm: true
            }
        )
        .unwrap()
        .status,
        "rolled_back"
    );
}

#[test]
fn project_resume_keeps_publish_direction_when_rollback_authorization_transaction_fails() {
    let (fixture, operation_id, file_list) = interrupted(ToolId::Codex, 1, true);
    fixture.database.connection.lock().unwrap().execute_batch("CREATE TRIGGER reject_rollback_authorization BEFORE UPDATE ON operations WHEN NEW.phase='rolling_back' BEGIN SELECT RAISE(ABORT,'injected rollback authorization failure');END;").unwrap();
    let before = fixture.state();
    assert!(
        fixture
            .database
            .set_config_pending_phase(operation_id, "rolling_back")
            .is_err()
    );
    assert_eq!(fixture.state(), before);
    fixture
        .database
        .connection
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER reject_rollback_authorization")
        .unwrap();
    assert_eq!(
        resume(
            &fixture,
            operation_id,
            &file_list,
            &CancellationToken::new()
        )
        .unwrap()
        .status,
        "committed"
    );
}

#[test]
fn project_resume_completes_a_real_two_tool_partial_publication_with_one_joint_receipt() {
    let fixture = ProjectionFixture::new(ToolId::ClaudeCode);
    let mut provider_request = create_request("联合Codex Provider");
    provider_request.patch.protocol = Protocol::OpenaiResponses;
    provider_request.patch.auth_type = AuthType::ApiKey;
    let provider = ProviderService::save(&fixture.database, &provider_request).unwrap();
    let reference = CredentialRef {
        service: "agent-dock".into(),
        account: format!(
            "provider/{}/api_key/{}",
            provider.provider_id,
            Uuid::new_v4()
        ),
    };
    fixture
        .store
        .set(
            &reference,
            &SecretValue::new(b"isolated-codex-provider-key".to_vec()),
        )
        .unwrap();
    fixture.database.transaction(|transaction| {
        transaction.execute("INSERT INTO tool_bindings(tool_id,mode,current_provider_id,revision,updated_at) VALUES('codex','direct',?1,1,0)", [provider.provider_id.to_string()])?;
        transaction.execute("INSERT INTO tool_provider_bindings(tool_id,provider_id,model_mapping_json,revision,updated_at) VALUES('codex',?1,'{\"default\":\"model-a\"}',1,0)", [provider.provider_id.to_string()])?;
        transaction.execute("INSERT INTO provider_credentials(provider_id,credential_kind,slot,keychain_service,keychain_account,updated_at) VALUES(?1,'api_key','',?2,?3,0)", params![provider.provider_id.to_string(),reference.service,reference.account])?;
        transaction.execute("INSERT INTO mcp_bindings(mcp_id,tool_id,enabled,revision) VALUES(?1,'codex',1,1)", [fixture.mcp_id.to_string()])?;
        transaction.execute("INSERT INTO prompt_bindings(prompt_id,tool_id,target_path,enabled,sort_order,revision) VALUES(?1,'codex','AGENTS.md',1,10,1)", [fixture.prompt_id.to_string()])?;
        Ok(())
    }).unwrap();
    let mut input_list = fixture.inputs();
    let contract = contract::catalog()
        .unwrap()
        .into_iter()
        .find(|entry| entry.tool_id == ToolId::Codex)
        .unwrap();
    for (path_id, name, bytes) in [
        ("codex.config", "config.toml", CODEX_CONFIG),
        ("codex.prompt_user", "AGENTS.md", USER_PROMPT),
    ] {
        let path = fixture.root.root.join(name);
        fs::write(&path, bytes).unwrap();
        input_list.push(ProjectProjectionInput {
            tool_id: ToolId::Codex,
            path_id: path_id.into(),
            file_path: lock::normalize_target_path(&path).unwrap(),
            original: SecretValue::new(bytes.to_vec()),
            before_exists: true,
            contract_version: contract.contract_version,
            observed_version: contract.verified_versions[0].clone(),
            cli_revision: Some(4),
        });
    }
    let snapshot =
        ProjectService::capture(&fixture.database, &[ToolId::Codex, ToolId::ClaudeCode]).unwrap();
    let plan = fixture.prepare(snapshot);
    let projection = fixture.compose(&plan, input_list).unwrap();
    let mut file_list: Vec<_> = projection
        .file_list
        .iter()
        .map(|file| file.plan.clone())
        .collect();
    file_list.sort_by(|left, right| left.file_path.cmp(&right.file_path));
    ProjectService::register_publication(&fixture.database, &plan, &file_list).unwrap();
    {
        let _credential_guard = fixture.database.credential_write_lock.lock().unwrap();
        let backup_guard = fixture.database.backup_write_lock.lock().unwrap();
        let _lock_list: Vec<_> = file_list
            .iter()
            .map(|file| {
                lock::TargetLock::acquire_for_path(
                    &fixture.root.paths.lock_dir,
                    std::path::Path::new(&file.file_path),
                )
                .unwrap()
            })
            .collect();
        for file in &file_list {
            for kind in [
                crate::domain::backup::ToolRestorePointKind::ToolFirstWrite,
                crate::domain::backup::ToolRestorePointKind::OperationRollback,
            ] {
                BackupService::capture_tool_file_under_lock(
                    &fixture.database,
                    &fixture.root.paths,
                    &fixture.store,
                    &ToolRestorePointPlan::new(
                        plan.operation_id(),
                        file.tool_id.clone(),
                        file.path_id.clone(),
                        kind,
                    ),
                    std::path::Path::new(&file.file_path),
                    &backup_guard,
                )
                .unwrap();
            }
        }
        fixture
            .database
            .set_config_pending_phase(plan.operation_id(), "publishing")
            .unwrap();
        for (index, file) in file_list.iter().enumerate() {
            let projected = projection
                .file_list
                .iter()
                .find(|entry| entry.plan.file_path == file.file_path)
                .unwrap();
            let publish = FilePublishPlan::new(
                std::path::Path::new(&file.file_path),
                Some(&file.before_hash),
                &file.after_hash,
                plan.operation_id(),
            )
            .unwrap();
            publish.prepare(projected.content.bytes()).unwrap();
            if index < 2 {
                publish.publish().unwrap();
            }
        }
    }
    let fixture = reopen(fixture);
    let result = resume(
        &fixture,
        plan.operation_id(),
        &file_list,
        &CancellationToken::new(),
    )
    .unwrap();
    assert_eq!(result.status, "committed");
    let connection = fixture.database.connection.lock().unwrap();
    let (snapshots,receipt_count,pending_count): (u64,u64,u64) = connection.query_row("SELECT (SELECT COUNT(*) FROM tool_snapshots),(SELECT COUNT(*) FROM config_operation_results WHERE operation_id=?1),(SELECT COUNT(*) FROM pending_operations)", [plan.operation_id().to_string()], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?))).unwrap();
    assert_eq!((snapshots, receipt_count, pending_count), (5, 1, 0));
    let (mcp_count,prompt_count): (u64,u64) = connection.query_row("SELECT json_array_length(json_extract(cursor_json,'$.projectNativeReceipts.mcpOwnershipList')),json_array_length(json_extract(cursor_json,'$.projectNativeReceipts.promptManifestList')) FROM operations WHERE operation_id=?1", [plan.operation_id().to_string()], |row| Ok((row.get(0)?,row.get(1)?))).unwrap();
    assert_eq!((mcp_count, prompt_count), (2, 2));
    drop(connection);
    for file in file_list {
        assert_eq!(
            sha256_bytes(&fs::read(file.file_path).unwrap()),
            file.after_hash
        );
    }
}
