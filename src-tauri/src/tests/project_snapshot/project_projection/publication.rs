use super::*;
use crate::{
    application::tool_service::ToolService,
    domain::{
        ConfigRecoveryRequest,
        project::{ProjectApplyResult, ProjectNativeApplyRequest},
    },
    platform::filesystem::{self, FilePublishBoundary, FilePublishPlan},
    repository::ProjectPublicationFile,
};
use tokio_util::sync::CancellationToken;

mod mcp_rebase;
mod preparation_cancel;
#[cfg(windows)]
mod snapshot_identity;

fn restore_points_ready(
    database_path: &std::path::Path,
    operation_id: Uuid,
    expected_count: usize,
) -> bool {
    let connection = rusqlite::Connection::open(database_path).unwrap();
    let count: usize = connection
        .query_row(
            "SELECT COUNT(*) FROM backup_records WHERE operation_id=?1 AND verified_at IS NOT NULL",
            [operation_id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    count == expected_count
}

fn prepared(
    fixture: &ProjectionFixture,
) -> (
    ProjectApplyPlan,
    Vec<ProjectPublicationFile>,
    ProjectNativeApplyRequest,
) {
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
    let before = fixture.state();
    let preview = ProjectProjectionService::preview_publication_in_isolation(
        &fixture.database,
        &fixture.root.paths,
        &fixture.store,
        &plan,
        file_list.clone(),
        &CancellationToken::new(),
    )
    .unwrap();
    assert_eq!(before, fixture.state());
    let request = ProjectNativeApplyRequest {
        application: ProjectApplyRequest {
            operation_id: plan.operation_id(),
            project_id: plan.review().project_id,
            snapshot_id: plan.review().snapshot_id,
            expected_project_revision: None,
            expected_current_state_hash: None,
            resolution_list: Vec::new(),
            conflict_policy: ProjectConflictPolicy::ReplaceLocal,
            confirm: true,
        },
        expected_intent_hash: preview.intent_hash.clone(),
    };
    let json = serde_json::to_string(&preview).unwrap();
    assert!(!json.contains(&fixture.root.root.to_string_lossy().replace('\\', "\\\\")));
    assert!(!json.contains(std::str::from_utf8(PROVIDER_KEY).unwrap()));
    assert_eq!(preview.file_list.len(), file_list.len());
    (plan, file_list, request)
}

fn publish(
    fixture: &ProjectionFixture,
    request: &ProjectNativeApplyRequest,
    file_list: &[ProjectPublicationFile],
    cancel: &CancellationToken,
) -> Result<ProjectApplyResult, CommandError> {
    ProjectProjectionService::publish_in_isolation(
        &fixture.database,
        &fixture.root.paths,
        &fixture.store,
        request,
        file_list.to_vec(),
        cancel,
    )
}

#[test]
fn project_publish_previews_without_writes_then_commits_all_tools_and_replays_original_receipt() {
    for tool_id in [ToolId::ClaudeCode, ToolId::Codex, ToolId::GeminiCli] {
        let fixture = ProjectionFixture::new(tool_id);
        let (_, file_list, request) = prepared(&fixture);
        let result = publish(&fixture, &request, &file_list, &CancellationToken::new()).unwrap();
        assert_eq!(result.status, "committed");
        assert!(!result.native_projection_pending);
        for file in &file_list {
            assert_eq!(
                filesystem::sha256_file(std::path::Path::new(&file.file_path)).unwrap(),
                file.after_hash
            );
            assert!(
                !FilePublishPlan::temporary_path_for(
                    std::path::Path::new(&file.file_path),
                    request.application.operation_id
                )
                .unwrap()
                .exists()
            );
        }
        assert!(
            fixture
                .database
                .pending_project_publications()
                .unwrap()
                .is_empty()
        );
        // 来源和原目标不再可用，完成原ID仍仅重放持久收据。
        fixture
            .database
            .connection
            .lock()
            .unwrap()
            .execute("UPDATE prompts SET content='later',revision=revision+1", [])
            .unwrap();
        fs::remove_file(&file_list[0].file_path).unwrap();
        fs::create_dir(&file_list[0].file_path).unwrap();
        let repeated = publish(&fixture, &request, &[], &CancellationToken::new()).unwrap();
        assert_eq!(
            serde_json::to_value(result).unwrap(),
            serde_json::to_value(repeated).unwrap()
        );
        for change in ["hash", "request"] {
            let mut different = request.clone();
            if change == "hash" {
                different.expected_intent_hash = "0".repeat(64);
            } else {
                different.application.conflict_policy = ProjectConflictPolicy::KeepLocal;
            }
            assert!(matches!(
                publish(&fixture, &different, &[], &CancellationToken::new())
                    .unwrap_err()
                    .code,
                ErrorCode::OperationIdConflict
            ));
        }
    }
}

#[test]
fn project_publish_new_prompt_file_commits_without_creating_restore_points() {
    let fixture = ProjectionFixture::new(ToolId::Codex);
    let mut input_list = fixture.inputs();
    let prompt_input = input_list
        .iter_mut()
        .find(|input| input.path_id == "codex.prompt_user")
        .unwrap();
    fs::remove_file(&prompt_input.file_path).unwrap();
    prompt_input.original = SecretValue::new(Vec::new());
    prompt_input.before_exists = false;

    let plan = fixture.prepare(fixture.snapshot());
    let projection = fixture.compose(&plan, input_list).unwrap();
    let mut file_list: Vec<_> = projection
        .file_list
        .iter()
        .map(|file| file.plan.clone())
        .collect();
    file_list.sort_by(|left, right| left.file_path.cmp(&right.file_path));
    let preview = ProjectProjectionService::preview_publication_in_isolation(
        &fixture.database,
        &fixture.root.paths,
        &fixture.store,
        &plan,
        file_list.clone(),
        &CancellationToken::new(),
    )
    .unwrap();
    let request = ProjectNativeApplyRequest {
        application: ProjectApplyRequest {
            operation_id: plan.operation_id(),
            project_id: plan.review().project_id,
            snapshot_id: plan.review().snapshot_id,
            expected_project_revision: None,
            expected_current_state_hash: None,
            resolution_list: Vec::new(),
            conflict_policy: ProjectConflictPolicy::ReplaceLocal,
            confirm: true,
        },
        expected_intent_hash: preview.intent_hash,
    };

    let mut published_count = 0usize;
    filesystem::FILE_PUBLISH_HOOK.with_borrow_mut(|hook| {
        *hook = Some(Box::new(move |boundary| {
            if boundary == FilePublishBoundary::Published {
                published_count += 1;
            }
            if published_count == 3 {
                return Err(CommandError::new(
                    ErrorCode::PermissionDenied,
                    "新增文件续交回归注入失败",
                ));
            }
            Ok(())
        }))
    });
    let attempt = ProjectProjectionService::publish_in_isolation(
        &fixture.database,
        &fixture.root.paths,
        &fixture.store,
        &request,
        file_list.clone(),
        &CancellationToken::new(),
    );
    filesystem::FILE_PUBLISH_HOOK.with_borrow_mut(|hook| *hook = None);
    assert!(attempt.is_err());
    assert_eq!(
        fixture
            .database
            .pending_project_publications()
            .unwrap()
            .len(),
        1
    );
    let result = ProjectProjectionService::resume_in_isolation(
        &fixture.database,
        &fixture.root.paths,
        &fixture.store,
        &ConfigRecoveryRequest {
            operation_id: request.application.operation_id,
            confirm: true,
        },
        &CancellationToken::new(),
        file_list.clone(),
    )
    .unwrap();
    assert_eq!(result.status, "committed");
    let prompt_file = file_list
        .iter()
        .find(|file| file.path_id == "codex.prompt_user")
        .unwrap();
    assert!(!prompt_file.before_exists);
    assert_eq!(
        fs::read(&prompt_file.file_path).unwrap(),
        projection
            .file_list
            .iter()
            .find(|file| file.plan.path_id == prompt_file.path_id)
            .unwrap()
            .content
            .bytes()
    );
    let connection = fixture.database.connection.lock().unwrap();
    let (restore_backup_id, last_written_at): (Option<String>, Option<i64>) = connection
        .query_row(
            "SELECT restore_backup_id,last_written_at FROM tool_snapshots WHERE tool_id='codex' AND file_path=?1",
            [&prompt_file.file_path],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert!(restore_backup_id.is_none());
    assert!(last_written_at.is_some());
    let backup_count: u64 = connection
        .query_row(
            "SELECT COUNT(*) FROM backup_records WHERE operation_id=?1 AND source_path_id='codex.prompt_user'",
            [plan.operation_id().to_string()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(backup_count, 0);
}

#[test]
fn project_publish_changed_hash_source_or_key_rejects_without_registering_or_writing() {
    for change in ["hash", "file", "source", "key", "cancel"] {
        let fixture = ProjectionFixture::new(ToolId::Codex);
        let (_, file_list, mut request) = prepared(&fixture);
        let cancel = CancellationToken::new();
        match change {
            "hash" => request.expected_intent_hash = "0".repeat(64),
            "file" => fs::write(&file_list[0].file_path, b"# external\n").unwrap(),
            "source" => {
                fixture
                    .database
                    .connection
                    .lock()
                    .unwrap()
                    .execute("UPDATE prompts SET content='later',revision=revision+1", [])
                    .unwrap();
            }
            "key" => {
                let mut reference_map = fixture.store.0.lock().unwrap();
                for secret in reference_map.values_mut() {
                    *secret = b"a-different-provider-secret".to_vec();
                }
            }
            _ => cancel.cancel(),
        }
        let before = fixture.state();
        assert!(
            publish(&fixture, &request, &file_list, &cancel).is_err(),
            "{change}"
        );
        assert_eq!(before, fixture.state(), "{change}");
        assert!(
            fixture
                .database
                .pending_project_publications()
                .unwrap()
                .is_empty()
        );
    }
}

#[test]
fn project_publish_staging_failure_preserves_all_originals_and_explicit_recovery_after_reopen() {
    for fail_at in [
        FilePublishBoundary::TemporaryCreated,
        FilePublishBoundary::TemporarySynced,
        FilePublishBoundary::Published,
    ] {
        let fixture = ProjectionFixture::new(ToolId::ClaudeCode);
        let (_, file_list, request) = prepared(&fixture);
        let database_path = fixture.root.paths.database_path.clone();
        let operation_id = request.application.operation_id;
        let expected_count = file_list
            .iter()
            .filter(|file| file.before_hash != file.after_hash)
            .count()
            * 2;
        let injected = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let injected_observer = injected.clone();
        filesystem::FILE_PUBLISH_HOOK.with_borrow_mut(|hook| {
            *hook = Some(Box::new(move |boundary| {
                if boundary == fail_at
                    && restore_points_ready(&database_path, operation_id, expected_count)
                {
                    injected_observer.store(true, std::sync::atomic::Ordering::SeqCst);
                    return Err(CommandError::new(
                        ErrorCode::PermissionDenied,
                        "隔离发布边界失败",
                    ));
                }
                Ok(())
            }))
        });
        let attempt = publish(&fixture, &request, &file_list, &CancellationToken::new());
        filesystem::FILE_PUBLISH_HOOK.with_borrow_mut(|hook| *hook = None);
        // 先确认命中固定故障阶段，不能把其他准备失败误当作本测试的中断证据。
        assert!(
            injected.load(std::sync::atomic::Ordering::SeqCst),
            "未命中发布故障注入 {fail_at:?}，实际结果：{attempt:?}"
        );
        assert!(attempt.is_err());
        if fail_at != FilePublishBoundary::Published {
            for file in &file_list {
                assert_eq!(
                    filesystem::sha256_file(std::path::Path::new(&file.file_path)).unwrap(),
                    file.before_hash
                );
            }
        }
        let fixture = super::recovery::reopen(fixture);
        let pending = fixture.database.pending_project_publications().unwrap();
        assert_eq!(pending.len(), 1);
        assert!(pending[0].can_resume);
        assert!(matches!(
            publish(&fixture, &request, &file_list, &CancellationToken::new())
                .unwrap_err()
                .code,
            ErrorCode::RecoveryRequired
        ));
        if fail_at == FilePublishBoundary::TemporaryCreated {
            let staged_state_list: Vec<_> = file_list
                .iter()
                .map(|file| {
                    let target = std::path::Path::new(&file.file_path);
                    let temporary =
                        FilePublishPlan::temporary_path_for(target, operation_id).unwrap();
                    (
                        file.path_id.clone(),
                        temporary.is_file(),
                        fs::metadata(&temporary).ok().map(|metadata| metadata.len()),
                    )
                })
                .collect();
            // 未写完的暂存没有可核验内容归属，现有回滚也必须拒绝清理并保留证据。
            let rollback = ToolService::rollback_pending(
                &fixture.database,
                &fixture.root.paths,
                &fixture.store,
                &ConfigRecoveryRequest {
                    operation_id: request.application.operation_id,
                    confirm: true,
                },
            );
            let failure = rollback
                .err()
                .unwrap_or_else(|| panic!("意外回滚成功，暂存状态：{staged_state_list:?}"));
            assert!(
                matches!(failure.code, ErrorCode::ExternalModified),
                "暂存状态：{staged_state_list:?}"
            );
            assert_eq!(
                fixture
                    .database
                    .pending_project_publications()
                    .unwrap()
                    .len(),
                1
            );
            for file in &file_list {
                assert_eq!(
                    filesystem::sha256_file(std::path::Path::new(&file.file_path)).unwrap(),
                    file.before_hash
                );
            }
        } else {
            let result = ProjectProjectionService::resume_in_isolation(
                &fixture.database,
                &fixture.root.paths,
                &fixture.store,
                &ConfigRecoveryRequest {
                    operation_id: request.application.operation_id,
                    confirm: true,
                },
                &CancellationToken::new(),
                file_list.clone(),
            )
            .unwrap();
            assert_eq!(result.status, "committed");
        }
    }
}

#[test]
fn project_publish_cancellation_is_honored_before_publish_and_disabled_after_boundary() {
    for boundary in [
        FilePublishBoundary::TemporarySynced,
        FilePublishBoundary::Published,
    ] {
        let fixture = ProjectionFixture::new(ToolId::Codex);
        let (_, file_list, request) = prepared(&fixture);
        let cancel = CancellationToken::new();
        let hook_cancel = cancel.clone();
        let database_path = fixture.root.paths.database_path.clone();
        let operation_id = request.application.operation_id;
        let expected_count = file_list
            .iter()
            .filter(|file| file.before_hash != file.after_hash)
            .count()
            * 2;
        filesystem::FILE_PUBLISH_HOOK.with_borrow_mut(|hook| {
            *hook = Some(Box::new(move |value| {
                if value == boundary
                    && restore_points_ready(&database_path, operation_id, expected_count)
                {
                    hook_cancel.cancel();
                }
                Ok(())
            }))
        });
        let attempt = publish(&fixture, &request, &file_list, &cancel);
        filesystem::FILE_PUBLISH_HOOK.with_borrow_mut(|hook| *hook = None);
        if boundary == FilePublishBoundary::Published {
            assert_eq!(attempt.unwrap().status, "committed");
        } else {
            assert!(matches!(attempt.unwrap_err().code, ErrorCode::Cancelled));
            for file in &file_list {
                assert_eq!(
                    filesystem::sha256_file(std::path::Path::new(&file.file_path)).unwrap(),
                    file.before_hash
                );
            }
            assert!(fixture.database.pending_project_publications().unwrap()[0].can_resume);
        }
    }
}

#[test]
fn project_publish_durable_cancel_wins_preparing_transaction_and_forbids_resume() {
    let fixture = ProjectionFixture::new(ToolId::Codex);
    let (plan, file_list, request) = prepared(&fixture);
    let operation_id = plan.operation_id();
    let database_path = fixture.root.paths.database_path.clone();
    let expected_count = file_list
        .iter()
        .filter(|file| file.before_hash != file.after_hash)
        .count()
        * 2;
    filesystem::FILE_PUBLISH_HOOK.with_borrow_mut(|hook| *hook = Some(Box::new(move |boundary| {
        if boundary == FilePublishBoundary::TemporarySynced && restore_points_ready(&database_path, operation_id, expected_count) {
            let connection = rusqlite::Connection::open(&database_path).unwrap();
            connection.execute("UPDATE operations SET cancel_requested=1,status='cancel_requested',phase='cancelling' WHERE operation_id=?1 AND cancellable=1", [operation_id.to_string()]).unwrap();
        }
        Ok(())
    })));
    let attempt = publish(&fixture, &request, &file_list, &CancellationToken::new());
    filesystem::FILE_PUBLISH_HOOK.with_borrow_mut(|hook| *hook = None);
    assert!(matches!(attempt.unwrap_err().code, ErrorCode::Cancelled));
    assert!(!fixture.database.pending_project_publications().unwrap()[0].can_resume);
    for file in &file_list {
        assert_eq!(
            filesystem::sha256_file(std::path::Path::new(&file.file_path)).unwrap(),
            file.before_hash
        );
    }
}

#[test]
fn project_publish_reuses_first_restore_points_and_no_change_preserves_original_bytes() {
    let fixture = ProjectionFixture::new(ToolId::Codex);
    let (_, file_list, request) = prepared(&fixture);
    publish(&fixture, &request, &file_list, &CancellationToken::new()).unwrap();
    let first_id_list: Vec<String> = fixture
        .database
        .connection
        .lock()
        .unwrap()
        .prepare("SELECT id FROM backup_records WHERE backup_type='tool_first_write' ORDER BY id")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(first_id_list.len(), 2);
    let before: Vec<_> = file_list
        .iter()
        .map(|file| fs::read(&file.file_path).unwrap())
        .collect();
    let (_, no_change_list, no_change_request) = prepared(&fixture);
    assert!(
        no_change_list
            .iter()
            .all(|file| file.before_hash == file.after_hash)
    );
    publish(
        &fixture,
        &no_change_request,
        &no_change_list,
        &CancellationToken::new(),
    )
    .unwrap();
    assert_eq!(
        before,
        file_list
            .iter()
            .map(|file| fs::read(&file.file_path).unwrap())
            .collect::<Vec<_>>()
    );
    fixture
        .database
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE prompts SET content='Updated project instruction.',revision=revision+1",
            [],
        )
        .unwrap();
    let (_, changed_list, changed_request) = prepared(&fixture);
    publish(
        &fixture,
        &changed_request,
        &changed_list,
        &CancellationToken::new(),
    )
    .unwrap();
    let repeated_first_list: Vec<String> = fixture
        .database
        .connection
        .lock()
        .unwrap()
        .prepare("SELECT id FROM backup_records WHERE backup_type='tool_first_write' ORDER BY id")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(first_id_list, repeated_first_list);
    let backup_count: u32 = fixture
        .database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM backup_records WHERE operation_id=?1",
            [no_change_request.application.operation_id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(backup_count, 0);
}

#[test]
fn project_publish_preserves_files_and_bindings_on_sql_or_commit_failure_then_resumes() {
    for stage in ["publishing", "completed"] {
        for is_commit_failure in [false, true] {
            let fixture = ProjectionFixture::new(ToolId::Codex);
            let (_, file_list, request) = prepared(&fixture);
            let operation_id = request.application.operation_id;
            let trigger = if is_commit_failure {
                format!(
                    "CREATE TABLE publication_parent(id INTEGER PRIMARY KEY);CREATE TABLE publication_failure(id INTEGER REFERENCES publication_parent(id) DEFERRABLE INITIALLY DEFERRED);CREATE TRIGGER reject_publication AFTER UPDATE ON operations WHEN NEW.operation_id='{operation_id}' AND NEW.phase='{stage}' BEGIN INSERT INTO publication_failure(id) VALUES(1);END;"
                )
            } else {
                format!(
                    "CREATE TRIGGER reject_publication BEFORE UPDATE ON operations WHEN NEW.operation_id='{operation_id}' AND NEW.phase='{stage}' BEGIN SELECT RAISE(ABORT,'isolated publication failure');END;"
                )
            };
            fixture
                .database
                .connection
                .lock()
                .unwrap()
                .execute_batch(&trigger)
                .unwrap();
            let bindings = serde_json::to_value(fixture.snapshot()).unwrap();
            let error =
                publish(&fixture, &request, &file_list, &CancellationToken::new()).unwrap_err();
            if is_commit_failure {
                assert!(matches!(error.code, ErrorCode::DatabaseCommitFailed));
            }
            assert_eq!(bindings, serde_json::to_value(fixture.snapshot()).unwrap());
            for file in &file_list {
                assert_eq!(
                    filesystem::sha256_file(std::path::Path::new(&file.file_path)).unwrap(),
                    if stage == "publishing" {
                        &file.before_hash
                    } else {
                        &file.after_hash
                    }
                    .as_str()
                );
            }
            fixture
                .database
                .connection
                .lock()
                .unwrap()
                .execute_batch("DROP TRIGGER reject_publication")
                .unwrap();
            let fixture = super::recovery::reopen(fixture);
            assert_eq!(
                fixture
                    .database
                    .pending_project_publications()
                    .unwrap()
                    .len(),
                1
            );
            assert_eq!(
                ProjectProjectionService::resume_in_isolation(
                    &fixture.database,
                    &fixture.root.paths,
                    &fixture.store,
                    &ConfigRecoveryRequest {
                        operation_id,
                        confirm: true
                    },
                    &CancellationToken::new(),
                    file_list
                )
                .unwrap()
                .status,
                "committed"
            );
        }
    }
}

#[test]
fn project_publish_cancel_api_is_durable_and_atomic_entry_refuses_it() {
    let fixture = ProjectionFixture::new(ToolId::Codex);
    let (plan, file_list, _) = prepared(&fixture);
    ProjectService::register_publication(&fixture.database, &plan, &file_list).unwrap();
    let cancelled = fixture
        .database
        .request_operation_cancel(plan.operation_id())
        .unwrap();
    assert!(cancelled.cancel_requested);
    assert!(matches!(
        fixture
            .database
            .begin_project_publication(&plan, &file_list, |_| Ok(()))
            .unwrap_err()
            .code,
        ErrorCode::Cancelled
    ));
    assert!(matches!(
        fixture
            .database
            .check_project_publication_preparing(plan.operation_id())
            .unwrap_err()
            .code,
        ErrorCode::Cancelled
    ));
    let fixture = super::recovery::reopen(fixture);
    assert!(!fixture.database.pending_project_publications().unwrap()[0].can_resume);
}

#[test]
fn project_publish_rejects_unverified_or_damaged_first_point_without_replacing_original_evidence() {
    for scenario in ["unverified", "envelope", "key", "index_path"] {
        let fixture = ProjectionFixture::new(ToolId::Codex);
        let (_, file_list, request) = prepared(&fixture);
        publish(&fixture, &request, &file_list, &CancellationToken::new()).unwrap();
        let (_, next_file_list, next_request) = prepared(&fixture);
        let (id, reference): (String, String) = fixture.database.connection.lock().unwrap().query_row("SELECT id,keychain_ref_json FROM backup_records WHERE backup_type='tool_first_write' ORDER BY id LIMIT 1", [], |row| Ok((row.get(0)?, row.get(1)?))).unwrap();
        match scenario {
            "unverified" => {
                fixture
                    .database
                    .connection
                    .lock()
                    .unwrap()
                    .execute(
                        "UPDATE backup_records SET verified_at=NULL WHERE id=?1",
                        [&id],
                    )
                    .unwrap();
            }
            "index_path" => {
                fixture.database.connection.lock().unwrap().execute("UPDATE backup_records SET backup_path='backups/encrypted/wrong.adbk' WHERE id=?1", [&id]).unwrap();
            }
            "key" => fixture
                .store
                .delete(&serde_json::from_str::<CredentialRef>(&reference).unwrap())
                .unwrap(),
            _ => fs::write(
                fixture
                    .root
                    .paths
                    .encrypted_backup_path(Uuid::parse_str(&id).unwrap()),
                b"damaged first point",
            )
            .unwrap(),
        }
        let before = fixture.state();
        assert!(
            matches!(
                publish(
                    &fixture,
                    &next_request,
                    &next_file_list,
                    &CancellationToken::new()
                )
                .unwrap_err()
                .code,
                ErrorCode::BackupUnavailable
            ),
            "{scenario}"
        );
        assert_eq!(before, fixture.state());
        let count: u32 = fixture
            .database
            .connection
            .lock()
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM backup_records WHERE backup_type='tool_first_write'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 2);
        assert!(
            fixture
                .database
                .pending_project_publications()
                .unwrap()
                .is_empty()
        );
    }
}
