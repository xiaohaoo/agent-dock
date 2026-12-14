use super::*;
use crate::{
    application::cli_activation_service::CliActivationService,
    domain::{cli_activation::*, cli_artifact::*},
    platform::cli_artifact::CliArtifactWorkspace,
    repository::{CliActivationPlan, CliActivationRecord},
};
use crate::{
    application::cli_service::CliService,
    domain::{
        cli::{CliExecutable, CliQuery},
        cli_managed::CliManagedStatus,
    },
};
use std::sync::Arc;

fn codex_query() -> CliQuery {
    CliQuery {
        executable: Some(CliExecutable::Codex),
        ..Default::default()
    }
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[test]
#[ignore = "由verify-cli-managed.mjs提供隔离PATH、目录别名和真实Node进程；不验证官方安装成功"]
fn cli_managed_isolated_candidates_cancellation_and_snapshot_change_use_production_service() {
    use std::time::{Duration, Instant};
    use tokio_util::sync::CancellationToken;
    let root = std::path::PathBuf::from(
        std::env::var_os("AGENT_DOCK_CLI_DISCOVERY_ROOT").expect("需要隔离目录"),
    );
    assert!(root.is_absolute());
    let paths = AppPaths::from_root(root.clone()).unwrap();
    let db = Arc::new(Database::open(&paths).unwrap());
    let id = Uuid::parse_str(&std::env::var("AGENT_DOCK_CLI_DISCOVERY_ID").unwrap()).unwrap();
    let release = release_fixture("1.0.0");
    db.begin_cli_artifacts(id, &release).unwrap();
    tauri::async_runtime::block_on(async {
        let workspace = CliArtifactWorkspace::open(&paths, id, &release.artifact_list).unwrap();
        for artifact in &release.artifact_list {
            let mut writer = workspace.begin(artifact, id).unwrap();
            writer.append(b"MZok").await.unwrap();
            writer.finish().await.unwrap();
        }
    });
    db.finish_cli_artifacts(id, &Ok(())).unwrap();
    db.commit_cli_activation(&pending(&db, &request(id, 0)))
        .unwrap();
    let page = CliService::check_update(&db, &paths, &codex_query()).unwrap();
    let view = &page.items[0];
    assert_eq!(
        view.candidate_count, 2,
        "受管目录及junction别名只保留一个，独立安装仍保留"
    );
    assert_eq!(view.discovery_status, "duplicate");
    assert!(view.version.is_none());
    assert!(matches!(
        view.managed.as_ref().unwrap().status,
        CliManagedStatus::FilesVerified
    ));
    assert!(!root.join("external-executed.txt").exists());
    let managed_id = view
        .candidate_list
        .iter()
        .find(|candidate| candidate.source == "agent_dock")
        .unwrap()
        .install_path_id
        .clone();
    let external_id = view
        .candidate_list
        .iter()
        .find(|candidate| candidate.source == "path")
        .unwrap()
        .install_path_id
        .clone();
    let selected = CliService::check_update(
        &db,
        &paths,
        &CliQuery {
            candidate_path_id: Some(external_id.clone()),
            ..codex_query()
        },
    )
    .unwrap();
    assert_eq!(selected.items[0].version.as_deref(), Some("9.9.9"));
    assert!(root.join("external-executed.txt").exists());
    fs::remove_file(root.join("external-executed.txt")).unwrap();
    let codex = paths
        .config_dir
        .join("cli/staging")
        .join(id.to_string())
        .join("codex.exe");
    fs::write(&codex, b"evil").unwrap();
    let unavailable = CliService::check_update(&db, &paths, &codex_query()).unwrap();
    assert_eq!(unavailable.items[0].candidate_count, 1);
    assert_eq!(unavailable.items[0].update_status, "managed_unavailable");
    assert!(unavailable.items[0].version.is_none());
    assert!(!root.join("external-executed.txt").exists());
    assert!(
        CliService::check_update(
            &db,
            &paths,
            &CliQuery {
                candidate_path_id: Some(managed_id),
                ..codex_query()
            }
        )
        .is_err()
    );
    let selected = CliService::check_update(
        &db,
        &paths,
        &CliQuery {
            candidate_path_id: Some(external_id),
            ..codex_query()
        },
    )
    .unwrap();
    assert_eq!(selected.items[0].version.as_deref(), Some("9.9.9"));
    assert_eq!(selected.items[0].update_status, "managed_unavailable");
    fs::write(&codex, b"MZok").unwrap();
    // Claude真实探测在文件标记处停留，让选用变更精确发生在初次与返回前快照之间。
    let (second, _) = ready_candidate(&db, "2.0.0");
    let next = pending(&db, &request(second, 1));
    let change_db = db.clone();
    let change_root = root.clone();
    let changer = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !change_root.join("probe-started.txt").exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(change_root.join("probe-started.txt").exists());
        change_db.commit_cli_activation(&next).unwrap();
        fs::write(change_root.join("probe-release.txt"), b"release").unwrap();
    });
    let changed = CliService::check_update(&db, &paths, &CliQuery::default()).unwrap_err();
    changer.join().unwrap();
    assert!(matches!(changed.code, ErrorCode::Conflict));
    fs::remove_file(root.join("probe-started.txt")).unwrap();
    fs::remove_file(root.join("probe-release.txt")).unwrap();
    let before = db.cli_selection().unwrap();
    let cancel = CancellationToken::new();
    let worker_cancel = cancel.clone();
    let cancel_root = root.clone();
    let canceller = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !cancel_root.join("probe-started.txt").exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        let started = cancel_root.join("probe-started.txt").exists();
        worker_cancel.cancel();
        started
    });
    let started = Instant::now();
    assert!(matches!(
        CliService::discover(&db, &paths, &CliQuery::default(), true, &cancel)
            .unwrap_err()
            .code,
        ErrorCode::Cancelled
    ));
    assert!(canceller.join().unwrap());
    assert!(started.elapsed() < Duration::from_secs(10));
    assert_eq!(db.cli_selection().unwrap(), before);
    fs::write(root.join("managed-discovery-report.json"), serde_json::to_vec_pretty(&serde_json::json!({
        "scope":"隔离SQLite、三件套字节夹具和真实Windows Node进程；不代表官方安装成功",
        "initial":page,"externalSelected":selected,"unavailable":unavailable,
        "canonicalAliasDeduplicated":true,"independentCandidateRetained":true,
        "noImplicitPathFallback":true,"damagedManagedAliasExcluded":true,
        "selectionChangeRejected":true,"activeProbeCancellation":true,"selectionPreservedOnCancel":true
    })).unwrap()).unwrap();
}

#[test]
fn cli_managed_without_selection_preserves_path_only_discovery() {
    let root = TestRoot::new();
    let db = Database::open(&root.paths).unwrap();
    let query = codex_query();
    let original = crate::platform::cli::list(&query).unwrap();
    let page = CliService::list(&db, &root.paths, &query).unwrap();
    assert_eq!(
        serde_json::to_value(page).unwrap(),
        serde_json::to_value(original).unwrap()
    );
    assert!(!root.paths.config_dir.join("cli").exists());
}

#[test]
fn cli_managed_rechecks_selection_and_manifest_after_waiting_before_return() {
    for change_selection in [true, false] {
        let root = TestRoot::new();
        let db = Database::open(&root.paths).unwrap();
        let (id, _) = ready_candidate(&db, "1.0.0");
        db.commit_cli_activation(&pending(&db, &request(id, 0)))
            .unwrap();
        let cancel = tokio_util::sync::CancellationToken::new();
        let discovery =
            CliService::inspect(&db, &root.paths, &codex_query(), false, &cancel).unwrap();
        if change_selection {
            let (second, _) = ready_candidate(&db, "2.0.0");
            db.commit_cli_activation(&pending(&db, &request(second, 1)))
                .unwrap();
        } else {
            db.connection.lock().unwrap().execute("UPDATE operations SET cursor_json=json_set(cursor_json,'$.release.version','3.0.0') WHERE operation_id=?1", [id.to_string()]).unwrap();
        }
        assert!(matches!(
            discovery.finish(&db, &cancel).unwrap_err().code,
            ErrorCode::Conflict
        ));
    }
}

#[test]
fn cli_managed_late_cancellation_discards_result_and_preserves_selection() {
    let root = TestRoot::new();
    let db = Database::open(&root.paths).unwrap();
    let cancel = tokio_util::sync::CancellationToken::new();
    let discovery = CliService::inspect(&db, &root.paths, &codex_query(), false, &cancel).unwrap();
    cancel.cancel();
    assert!(matches!(
        discovery.finish(&db, &cancel).unwrap_err().code,
        ErrorCode::Cancelled
    ));
    assert_eq!(db.cli_selection().unwrap(), CliSelectionView::default());
}

#[test]
fn cli_managed_ready_database_receipt_does_not_replace_missing_files_or_run_path_fallback() {
    let root = TestRoot::new();
    let db = Database::open(&root.paths).unwrap();
    let (id, _) = ready_candidate(&db, "1.0.0");
    let selection = db
        .commit_cli_activation(&pending(&db, &request(id, 0)))
        .unwrap();
    let page = CliService::check_update(&db, &root.paths, &codex_query()).unwrap();
    let view = &page.items[0];
    assert!(matches!(
        view.managed.as_ref().unwrap().status,
        CliManagedStatus::VerificationFailed
    ));
    assert_eq!(view.update_status, "managed_unavailable");
    assert!(view.version.is_none());
    assert!(view.install_path_id.is_none());
    assert!(
        view.candidate_list
            .iter()
            .all(|candidate| candidate.source == "path")
    );
    assert!(!root.paths.config_dir.join("cli").exists());
    assert_eq!(db.cli_selection().unwrap(), selection);
}

#[test]
fn cli_managed_missing_or_corrupt_ready_reference_is_reported_as_verification_failure() {
    let root = TestRoot::new();
    let db = Database::open(&root.paths).unwrap();
    let (id, _) = ready_candidate(&db, "1.0.0");
    db.commit_cli_activation(&pending(&db, &request(id, 0)))
        .unwrap();
    for change in [
        "UPDATE operations SET cursor_json='{}' WHERE operation_id=?1",
        "DELETE FROM operations WHERE operation_id=?1",
    ] {
        db.connection
            .lock()
            .unwrap()
            .execute(change, [id.to_string()])
            .unwrap();
        let page = CliService::list(&db, &root.paths, &codex_query()).unwrap();
        let view = page.items[0].managed.as_ref().unwrap();
        assert_eq!(view.artifact_operation_id, id);
        assert!(view.declared_version.is_none());
        assert!(view.error_code.is_some());
        assert!(matches!(view.status, CliManagedStatus::VerificationFailed));
    }
    assert!(!root.paths.config_dir.join("cli").exists());
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[test]
fn cli_managed_discovery_checks_all_artifacts_and_never_calls_manifest_a_runtime_version() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let db = Database::open(&root.paths).unwrap();
        let (id, release) = ready_candidate(&db, "1.0.0");
        let workspace =
            CliArtifactWorkspace::open(&root.paths, id, &release.artifact_list).unwrap();
        for artifact in &release.artifact_list {
            let mut writer = workspace.begin(artifact, id).unwrap();
            writer.append(b"MZok").await.unwrap();
            writer.finish().await.unwrap();
        }
        drop(workspace);
        let selection = db
            .commit_cli_activation(&pending(&db, &request(id, 0)))
            .unwrap();
        let page = CliService::list(&db, &root.paths, &codex_query()).unwrap();
        let view = &page.items[0];
        assert!(matches!(
            view.managed.as_ref().unwrap().status,
            CliManagedStatus::FilesVerified
        ));
        assert!(view.version.is_none());
        let candidate = view
            .candidate_list
            .iter()
            .find(|candidate| candidate.source == "agent_dock")
            .unwrap();
        let page = CliService::check_update(
            &db,
            &root.paths,
            &CliQuery {
                candidate_path_id: Some(candidate.install_path_id.clone()),
                ..codex_query()
            },
        )
        .unwrap();
        assert!(matches!(
            page.items[0].managed.as_ref().unwrap().status,
            CliManagedStatus::VerificationFailed
        ));
        assert!(matches!(
            page.items[0].managed.as_ref().unwrap().error_code,
            Some(ErrorCode::RuntimeUnconfirmed)
        ));
        assert!(page.items[0].version.is_none());
        for artifact in &release.artifact_list {
            let path = root
                .paths
                .config_dir
                .join("cli/staging")
                .join(id.to_string())
                .join(artifact.kind.file_name());
            fs::write(&path, b"evil").unwrap();
            let page = CliService::list(&db, &root.paths, &codex_query()).unwrap();
            assert!(matches!(
                page.items[0].managed.as_ref().unwrap().error_code,
                Some(ErrorCode::ExternalModified)
            ));
            assert!(
                page.items[0]
                    .candidate_list
                    .iter()
                    .all(|candidate| candidate.source == "path")
            );
            fs::write(&path, b"MZok").unwrap();
        }
        assert_eq!(db.cli_selection().unwrap(), selection);
    });
}

#[test]
fn cli_managed_pre_cancelled_discovery_returns_cancelled_without_creating_artifact_directory() {
    let root = TestRoot::new();
    let db = Database::open(&root.paths).unwrap();
    let cancel = tokio_util::sync::CancellationToken::new();
    cancel.cancel();
    for with_selection in [false, true] {
        if with_selection {
            let (id, _) = ready_candidate(&db, "1.0.0");
            db.commit_cli_activation(&pending(&db, &request(id, 0)))
                .unwrap();
        }
        assert!(matches!(
            CliService::discover(&db, &root.paths, &codex_query(), true, &cancel)
                .unwrap_err()
                .code,
            ErrorCode::Cancelled
        ));
        assert!(!root.paths.config_dir.join("cli").exists());
    }
}

fn release_fixture(version: &str) -> CodexWindowsRelease {
    CodexWindowsRelease {
        version: version.into(),
        artifact_list: CliArtifactKind::ALL
            .into_iter()
            .map(|kind| CliArtifact {
                kind,
                size: 4,
                sha256: crate::platform::filesystem::sha256_bytes(b"MZok"),
            })
            .collect(),
    }
}

fn ready_candidate(db: &Database, version: &str) -> (Uuid, CodexWindowsRelease) {
    // 只验证仓储事务；此ready收据不代表磁盘存在或已经通过原生探测。
    let id = Uuid::new_v4();
    let release = release_fixture(version);
    db.begin_cli_artifacts(id, &release).unwrap();
    db.finish_cli_artifacts(id, &Ok(())).unwrap();
    (id, release)
}

#[test]
fn cli_session_resolution_shares_install_lock_and_releases_it_after_failure() {
    let root = TestRoot::new();
    let db = Database::open(&root.paths).unwrap();
    let lock = crate::platform::lock::TargetLock::acquire_for_path(
        &root.paths.lock_dir,
        &root.paths.config_dir.join("cli-codex-install"),
    )
    .unwrap();
    let error = CliService::resolve_for_tool(&db, &root.paths, &ToolId::Codex)
        .err()
        .unwrap();
    assert!(matches!(error.code, ErrorCode::LockBusy));
    drop(lock);
    let (id, _) = ready_candidate(&db, "0.162.1");
    let selection = db
        .commit_cli_activation(&pending(&db, &request(id, 0)))
        .unwrap();
    assert!(CliService::resolve_for_tool(&db, &root.paths, &ToolId::Codex).is_err());
    let _lock = crate::platform::lock::TargetLock::acquire_for_path(
        &root.paths.lock_dir,
        &root.paths.config_dir.join("cli-codex-install"),
    )
    .unwrap();
    assert_eq!(db.cli_selection().unwrap(), selection);
    assert!(!root.paths.config_dir.join("cli").exists());
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[test]
fn cli_session_resolution_rejects_non_native_managed_files_and_damaged_manifest() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let db = Database::open(&root.paths).unwrap();
        let (id, release) = ready_candidate(&db, "0.162.1");
        let workspace =
            CliArtifactWorkspace::open(&root.paths, id, &release.artifact_list).unwrap();
        for artifact in &release.artifact_list {
            let mut writer = workspace.begin(artifact, id).unwrap();
            writer.append(b"MZok").await.unwrap();
            writer.finish().await.unwrap();
        }
        drop(workspace);
        let selection = db
            .commit_cli_activation(&pending(&db, &request(id, 0)))
            .unwrap();
        let error = CliService::resolve_for_tool(&db, &root.paths, &ToolId::Codex)
            .err()
            .unwrap();
        assert!(matches!(error.code, ErrorCode::RuntimeUnconfirmed));
        let index_id = Uuid::new_v4();
        let error = crate::application::session_index_service::SessionIndexService::index(
            &db,
            &MemoryCredentialStore(Mutex::new(HashMap::new())),
            &root.paths,
            &crate::domain::session::SessionIndexRequest {
                operation_id: index_id,
                tool_id: ToolId::Codex,
                relative_path: "not-a-native-source".into(),
                confirm: true,
            },
        )
        .unwrap_err();
        assert!(matches!(error.code, ErrorCode::RuntimeUnconfirmed));
        let count: u64 = db
            .connection
            .lock()
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM operations WHERE operation_id=?1",
                [index_id.to_string()],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 0);
        db.connection
            .lock()
            .unwrap()
            .execute(
                "UPDATE operations SET cursor_json='{}' WHERE operation_id=?1",
                [id.to_string()],
            )
            .unwrap();
        assert!(matches!(
            CliService::resolve_for_tool(&db, &root.paths, &ToolId::Codex)
                .err()
                .unwrap()
                .code,
            ErrorCode::Conflict
        ));
        assert_eq!(db.cli_selection().unwrap(), selection);
    });
}

fn request(artifact_operation_id: Uuid, expected_revision: u64) -> CliActivationRequest {
    CliActivationRequest {
        operation_id: Uuid::new_v4(),
        expected_revision,
        confirm: true,
        action: CliActivationAction::Activate {
            artifact_operation_id,
        },
    }
}

fn pending(db: &Database, request: &CliActivationRequest) -> CliActivationPlan {
    match db.begin_cli_activation(request).unwrap() {
        CliActivationRecord::Pending(plan) => plan,
        CliActivationRecord::Completed(_) => panic!("新操作不应重放旧结果"),
    }
}

#[test]
fn cli_activation_selection_and_previous_version_restore_commit_with_idempotent_receipt() {
    let root = TestRoot::new();
    let db = Database::open(&root.paths).unwrap();
    let (first, _) = ready_candidate(&db, "1.0.0");
    let (second, _) = ready_candidate(&db, "2.0.0");
    assert_eq!(db.cli_selection().unwrap(), CliSelectionView::default());
    let first_request = request(first, 0);
    let first_view = db
        .commit_cli_activation(&pending(&db, &first_request))
        .unwrap();
    assert_eq!(first_view.revision, 1);
    assert_eq!(
        first_view.selection.unwrap().previous_artifact_operation_id,
        None
    );
    let second_request = request(second, 1);
    let second_view = db
        .commit_cli_activation(&pending(&db, &second_request))
        .unwrap();
    assert_eq!(
        second_view
            .selection
            .as_ref()
            .unwrap()
            .previous_artifact_operation_id,
        Some(first)
    );
    assert_eq!(second_view.revision, 2);
    assert!(
        matches!(db.begin_cli_activation(&second_request).unwrap(), CliActivationRecord::Completed(view) if view == second_view)
    );
    let restore = CliActivationRequest {
        operation_id: Uuid::new_v4(),
        expected_revision: 2,
        confirm: true,
        action: CliActivationAction::RestorePrevious,
    };
    let restored = db.commit_cli_activation(&pending(&db, &restore)).unwrap();
    assert_eq!(restored.revision, 3);
    assert_eq!(
        restored.selection.as_ref().unwrap().artifact_operation_id,
        first
    );
    assert_eq!(
        restored
            .selection
            .as_ref()
            .unwrap()
            .previous_artifact_operation_id,
        Some(second)
    );
    // 已完成操作只重放当时结果，不把当前选用倒退回旧收据。
    assert!(
        matches!(db.begin_cli_activation(&second_request).unwrap(), CliActivationRecord::Completed(view) if view == second_view)
    );
    assert_eq!(db.cli_selection().unwrap(), restored);
}

#[test]
fn cli_activation_rejects_unconfirmed_incomplete_duplicate_and_stale_requests() {
    let root = TestRoot::new();
    let db = Database::open(&root.paths).unwrap();
    let (candidate, release) = ready_candidate(&db, "1.0.0");
    let mut unconfirmed = request(candidate, 0);
    unconfirmed.confirm = false;
    assert!(db.begin_cli_activation(&unconfirmed).is_err());
    let incomplete = Uuid::new_v4();
    db.begin_cli_artifacts(incomplete, &release).unwrap();
    assert!(db.begin_cli_activation(&request(incomplete, 0)).is_err());
    assert!(
        db.begin_cli_activation(&request(Uuid::new_v4(), 0))
            .is_err()
    );
    let restore = CliActivationRequest {
        operation_id: Uuid::new_v4(),
        expected_revision: 0,
        confirm: true,
        action: CliActivationAction::RestorePrevious,
    };
    assert!(db.begin_cli_activation(&restore).is_err());
    let install = request(candidate, 0);
    let plan = pending(&db, &install);
    let mut changed = install.clone();
    changed.action = CliActivationAction::RestorePrevious;
    assert!(matches!(
        db.begin_cli_activation(&changed).err().unwrap().code,
        ErrorCode::OperationIdConflict
    ));
    db.commit_cli_activation(&plan).unwrap();
    assert!(db.begin_cli_activation(&request(candidate, 1)).is_err());
    assert!(db.begin_cli_activation(&request(candidate, 0)).is_err());
    let mut reused = request(candidate, 1);
    reused.operation_id = candidate;
    assert!(matches!(
        db.begin_cli_activation(&reused).err().unwrap().code,
        ErrorCode::OperationIdConflict
    ));
}

#[test]
fn cli_activation_concurrent_baseline_and_late_cancellation_preserve_old_selection() {
    let root = TestRoot::new();
    let db = Database::open(&root.paths).unwrap();
    let (first, _) = ready_candidate(&db, "1.0.0");
    let (second, _) = ready_candidate(&db, "2.0.0");
    let earlier = pending(&db, &request(first, 0));
    let later = pending(&db, &request(second, 0));
    let current = db.commit_cli_activation(&earlier).unwrap();
    assert!(db.commit_cli_activation(&later).is_err());
    assert_eq!(db.cli_selection().unwrap(), current);
    let cancelled = pending(&db, &request(second, 1));
    db.request_operation_cancel(cancelled.request.operation_id)
        .unwrap();
    assert!(matches!(
        db.commit_cli_activation(&cancelled).unwrap_err().code,
        ErrorCode::Cancelled
    ));
    let terminal_error = db
        .fail_cli_activation(
            cancelled.request.operation_id,
            &CommandError::new(ErrorCode::RuntimeUnconfirmed, "与取消同时到达的探测失败"),
        )
        .unwrap();
    assert!(matches!(terminal_error.code, ErrorCode::Cancelled));
    assert!(matches!(
        db.operation_status(cancelled.request.operation_id)
            .unwrap()
            .status,
        crate::domain::operation::OperationStatus::Cancelled
    ));
    assert_eq!(db.cli_selection().unwrap(), current);
    assert!(
        db.request_operation_cancel(earlier.request.operation_id)
            .is_err()
    );
}

#[test]
fn cli_activation_result_commit_failure_rolls_back_pointer_and_retains_recoverable_plan() {
    let root = TestRoot::new();
    let db = Database::open(&root.paths).unwrap();
    let (first, _) = ready_candidate(&db, "1.0.0");
    let (second, _) = ready_candidate(&db, "2.0.0");
    let current = db
        .commit_cli_activation(&pending(&db, &request(first, 0)))
        .unwrap();
    let upgrade = request(second, 1);
    let plan = pending(&db, &upgrade);
    db.connection.lock().unwrap().execute_batch("CREATE TRIGGER fail_activation_result BEFORE UPDATE ON operations WHEN NEW.status='completed' AND json_extract(NEW.cursor_json,'$.action')='codex_windows_activation_v1' BEGIN SELECT RAISE(ABORT,'fixture'); END;").unwrap();
    assert!(db.commit_cli_activation(&plan).is_err());
    assert_eq!(db.cli_selection().unwrap(), current);
    assert!(matches!(
        db.operation_status(upgrade.operation_id).unwrap().status,
        crate::domain::operation::OperationStatus::Running
    ));
    db.connection
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER fail_activation_result;")
        .unwrap();
    drop(db);
    let db = Database::open(&root.paths).unwrap();
    assert_eq!(db.recover_cli_activations().unwrap(), 1);
    assert_eq!(db.recover_cli_activations().unwrap(), 0);
    assert_eq!(db.cli_selection().unwrap(), current);
    let resumed = pending(&db, &upgrade);
    assert_eq!(resumed.artifact_operation_id, second);
    assert_eq!(db.commit_cli_activation(&resumed).unwrap().revision, 2);
}

#[test]
fn cli_activation_restart_does_not_rebase_original_plan_or_trust_changed_manifest() {
    let root = TestRoot::new();
    let db = Database::open(&root.paths).unwrap();
    let (first, _) = ready_candidate(&db, "1.0.0");
    let (second, _) = ready_candidate(&db, "2.0.0");
    let original = request(first, 0);
    pending(&db, &original);
    db.recover_cli_activations().unwrap();
    let other = pending(&db, &request(second, 0));
    let current = db.commit_cli_activation(&other).unwrap();
    assert!(db.begin_cli_activation(&original).is_err());
    assert_eq!(db.cli_selection().unwrap(), current);
    let next = request(first, 1);
    let plan = pending(&db, &next);
    db.connection.lock().unwrap().execute("UPDATE operations SET cursor_json=json_set(cursor_json,'$.release.version','3.0.0') WHERE operation_id=?1", [first.to_string()]).unwrap();
    assert!(db.commit_cli_activation(&plan).is_err());
    db.recover_cli_activations().unwrap();
    assert!(db.begin_cli_activation(&next).is_err());
    assert_eq!(db.cli_selection().unwrap(), current);
}

#[test]
#[cfg(all(windows, target_arch = "x86_64"))]
fn cli_activation_ready_database_receipt_cannot_skip_missing_or_non_native_files() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let db = Arc::new(Database::open(&root.paths).unwrap());
        let (candidate, release) = ready_candidate(&db, "1.0.0");
        let missing = request(candidate, 0);
        assert!(
            CliActivationService::activate(db.clone(), &root.paths, &missing)
                .await
                .is_err()
        );
        assert_eq!(db.cli_selection().unwrap(), CliSelectionView::default());
        let workspace =
            CliArtifactWorkspace::open(&root.paths, candidate, &release.artifact_list).unwrap();
        for artifact in &release.artifact_list {
            let mut writer = workspace.begin(artifact, candidate).unwrap();
            writer.append(b"MZok").await.unwrap();
            writer.finish().await.unwrap();
        }
        drop(workspace);
        let invalid_binary = request(candidate, 0);
        assert!(matches!(
            CliActivationService::activate(db.clone(), &root.paths, &invalid_binary)
                .await
                .unwrap_err()
                .code,
            ErrorCode::RuntimeUnconfirmed
        ));
        assert_eq!(db.cli_selection().unwrap(), CliSelectionView::default());
        assert!(matches!(
            db.operation_status(invalid_binary.operation_id)
                .unwrap()
                .status,
            crate::domain::operation::OperationStatus::RecoveryRequired
        ));
        assert!(!root.paths.config_dir.join("cli/current").exists());
    });
}

#[test]
fn cli_activation_release_lease_verifies_all_bytes_and_blocks_windows_writes() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let release = release_fixture("1.0.0");
        let id = Uuid::new_v4();
        let workspace =
            CliArtifactWorkspace::open(&root.paths, id, &release.artifact_list).unwrap();
        for artifact in &release.artifact_list {
            let mut writer = workspace.begin(artifact, id).unwrap();
            writer.append(b"MZok").await.unwrap();
            writer.finish().await.unwrap();
        }
        let cancel = tokio_util::sync::CancellationToken::new();
        let lease = workspace.protect_release(&release, &cancel).unwrap();
        let codex = root
            .paths
            .config_dir
            .join("cli/staging")
            .join(id.to_string())
            .join("codex.exe");
        #[cfg(windows)]
        {
            assert!(fs::write(&codex, b"evil").is_err());
            assert!(fs::remove_file(&codex).is_err());
        }
        drop(lease);
        cancel.cancel();
        assert!(matches!(
            workspace
                .protect_release(&release, &cancel)
                .err()
                .unwrap()
                .code,
            ErrorCode::Cancelled
        ));
        let cancel = tokio_util::sync::CancellationToken::new();
        for artifact in &release.artifact_list {
            let path = codex.parent().unwrap().join(artifact.kind.file_name());
            fs::write(&path, b"evil").unwrap();
            assert!(matches!(
                workspace
                    .protect_release(&release, &cancel)
                    .err()
                    .unwrap()
                    .code,
                ErrorCode::ExternalModified
            ));
            fs::write(path, b"MZok").unwrap();
        }
    });
}
