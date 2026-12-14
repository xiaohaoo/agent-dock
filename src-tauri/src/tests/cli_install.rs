use super::*;
use crate::{
    application::{cli_install_service::CliInstallService, cli_service::CliService},
    domain::{
        cli::{CliExecutable, CliQuery},
        cli_activation::*,
        cli_artifact::*,
        cli_install::*,
        cli_managed::CliManagedStatus,
    },
    platform::cli_artifact::CliArtifactWorkspace,
    repository::{CliActivationPlan, CliActivationRecord},
};
use std::sync::Arc;

fn release() -> CodexWindowsRelease {
    CodexWindowsRelease {
        version: "1.0.0".into(),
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
fn request(id: Uuid, revision: u64) -> CliManagedInstallRequest {
    CliManagedInstallRequest {
        operation_id: id,
        expected_revision: revision,
        confirm: true,
    }
}
fn prepare_parent(db: &Database) -> (CliManagedInstallRequest, CliInstallPlan, CliActivationPlan) {
    let id = Uuid::new_v4();
    let release = release();
    db.review_cli_install(id, &release).unwrap();
    let request = request(id, 0);
    let plan = db.begin_cli_install(&request, false).unwrap().unwrap();
    db.begin_cli_artifacts(plan.artifact_operation_id, &release)
        .unwrap();
    db.finish_cli_artifacts(plan.artifact_operation_id, &Ok(()))
        .unwrap();
    let activation = match db
        .begin_cli_activation(&CliActivationRequest {
            operation_id: plan.activation_operation_id,
            expected_revision: 0,
            confirm: true,
            action: CliActivationAction::Activate {
                artifact_operation_id: plan.artifact_operation_id,
            },
        })
        .unwrap()
    {
        CliActivationRecord::Pending(plan) => plan,
        _ => panic!("新激活应为pending"),
    };
    (request, plan, activation)
}

#[test]
fn cli_install_review_and_confirmation_reject_changed_input_expiry_and_stale_selection() {
    let root = TestRoot::new();
    let db = Database::open(&root.paths).unwrap();
    let id = Uuid::new_v4();
    let original = release();
    let view = db.review_cli_install(id, &original).unwrap();
    assert!(matches!(
        view.operation.status,
        crate::domain::operation::OperationStatus::Accepted
    ));
    assert!(!root.paths.config_dir.join("cli").exists());
    let mut changed = original.clone();
    changed.version = "2.0.0".into();
    assert!(matches!(
        db.review_cli_install(id, &changed).unwrap_err().code,
        ErrorCode::OperationIdConflict
    ));
    let mut unconfirmed = request(id, 0);
    unconfirmed.confirm = false;
    assert!(db.begin_cli_install(&unconfirmed, false).is_err());
    assert!(matches!(
        db.begin_cli_install(&request(id, 1), false)
            .unwrap_err()
            .code,
        ErrorCode::OperationIdConflict
    ));
    db.connection.lock().unwrap().execute("UPDATE operations SET cursor_json=json_set(cursor_json,'$.reviewExpiresAt',0) WHERE operation_id=?1",[id.to_string()]).unwrap();
    assert!(db.begin_cli_install(&request(id, 0), false).is_err());
    assert!(db.begin_cli_install(&request(id, 0), true).is_err());
    assert!(serde_json::from_value::<CliManagedInstallRequest>(serde_json::json!({"operationId":id,"expectedRevision":0,"confirm":true,"sourceUrl":"https://invalid.example"})).is_err());
}

#[test]
fn cli_install_selection_child_receipt_and_parent_receipt_commit_atomically_and_replay_history() {
    let root = TestRoot::new();
    let db = Database::open(&root.paths).unwrap();
    let (request, plan, activation) = prepare_parent(&db);
    let view = db
        .commit_cli_activation_with_parent(&activation, Some(request.operation_id))
        .unwrap();
    assert_eq!(
        view.selection.as_ref().unwrap().artifact_operation_id,
        plan.artifact_operation_id
    );
    assert_eq!(
        db.cli_install_view(request.operation_id).unwrap().selection,
        Some(view.clone())
    );
    for id in [request.operation_id, plan.activation_operation_id] {
        assert!(matches!(
            db.operation_status(id).unwrap().status,
            crate::domain::operation::OperationStatus::Completed
        ));
    }
    assert!(db.begin_cli_install(&request, false).unwrap().is_none());
    let later_id = Uuid::new_v4();
    db.begin_cli_artifacts(later_id, &release()).unwrap();
    db.finish_cli_artifacts(later_id, &Ok(())).unwrap();
    let later = CliActivationRequest {
        operation_id: Uuid::new_v4(),
        expected_revision: 1,
        confirm: true,
        action: CliActivationAction::Activate {
            artifact_operation_id: later_id,
        },
    };
    let pending = match db.begin_cli_activation(&later).unwrap() {
        CliActivationRecord::Pending(plan) => plan,
        _ => panic!("新选用"),
    };
    let current = db.commit_cli_activation(&pending).unwrap();
    assert!(db.begin_cli_install(&request, true).unwrap().is_none());
    assert_eq!(
        db.cli_install_view(request.operation_id).unwrap().selection,
        Some(view)
    );
    assert_eq!(db.cli_selection().unwrap(), current);
}

#[test]
fn cli_install_parent_commit_failure_rolls_back_selection_and_child_then_resumes_original_plan() {
    let root = TestRoot::new();
    let db = Database::open(&root.paths).unwrap();
    let (request, plan, activation) = prepare_parent(&db);
    db.connection.lock().unwrap().execute_batch("CREATE TRIGGER fail_install_receipt BEFORE UPDATE ON operations WHEN NEW.status='completed' AND json_extract(NEW.cursor_json,'$.action')='codex_windows_install_v1' BEGIN SELECT RAISE(ABORT,'fixture'); END;").unwrap();
    assert!(
        db.commit_cli_activation_with_parent(&activation, Some(request.operation_id))
            .is_err()
    );
    assert_eq!(db.cli_selection().unwrap(), CliSelectionView::default());
    for id in [request.operation_id, plan.activation_operation_id] {
        assert!(matches!(
            db.operation_status(id).unwrap().status,
            crate::domain::operation::OperationStatus::Running
        ));
    }
    db.connection
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER fail_install_receipt")
        .unwrap();
    db.recover_cli_activations().unwrap();
    db.recover_cli_installs().unwrap();
    let resumed = db.begin_cli_install(&request, true).unwrap().unwrap();
    assert_eq!(resumed.artifact_operation_id, plan.artifact_operation_id);
    assert_eq!(
        resumed.activation_operation_id,
        plan.activation_operation_id
    );
    assert_eq!(db.cli_selection().unwrap(), CliSelectionView::default());
}

#[test]
fn cli_install_late_parent_cancel_wins_and_foreign_parent_cannot_commit_activation() {
    let root = TestRoot::new();
    let db = Database::open(&root.paths).unwrap();
    let (request, _, activation) = prepare_parent(&db);
    let other = Uuid::new_v4();
    db.review_cli_install(other, &release()).unwrap();
    db.begin_cli_install(&self::request(other, 0), false)
        .unwrap();
    assert!(
        db.commit_cli_activation_with_parent(&activation, Some(other))
            .is_err()
    );
    db.request_operation_cancel(request.operation_id).unwrap();
    assert!(matches!(
        db.commit_cli_activation_with_parent(&activation, Some(request.operation_id))
            .unwrap_err()
            .code,
        ErrorCode::Cancelled
    ));
    let error = db
        .fail_cli_install(
            request.operation_id,
            &CommandError::internal("与取消同时发生的失败"),
        )
        .unwrap();
    assert!(matches!(error.code, ErrorCode::Cancelled));
    assert_eq!(db.cli_selection().unwrap(), CliSelectionView::default());
    assert!(db.begin_cli_install(&request, true).is_err());
}

#[test]
fn cli_install_restart_does_not_reauthorize_changed_selection_or_reuse_foreign_operation_id() {
    let root = TestRoot::new();
    let db = Database::open(&root.paths).unwrap();
    let (original, plan, activation) = prepare_parent(&db);
    assert!(matches!(
        db.review_cli_install(plan.artifact_operation_id, &release())
            .unwrap_err()
            .code,
        ErrorCode::OperationIdConflict
    ));
    db.recover_cli_installs().unwrap();
    // 独立选用提交后，原安装只允许重新审查，不能把旧确认套到新基线。
    db.commit_cli_activation(&activation).unwrap();
    assert!(matches!(
        db.begin_cli_install(&original, true).unwrap_err().code,
        ErrorCode::Conflict
    ));
}

#[test]
fn cli_install_list_paginates_only_parent_tasks_expires_reviews_and_separates_pending_history() {
    let root = TestRoot::new();
    let db = Database::open(&root.paths).unwrap();
    let mut id_list = Vec::new();
    for _ in 0..6 {
        let id = Uuid::new_v4();
        db.review_cli_install(id, &release()).unwrap();
        id_list.push(id);
    }
    db.cancel_cli_install(id_list[0]).unwrap();
    db.connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE operations SET created_at=100 WHERE operation_kind='cli'",
            [],
        )
        .unwrap();
    db.connection.lock().unwrap().execute("UPDATE operations SET cursor_json=json_set(cursor_json,'$.reviewExpiresAt',0) WHERE operation_id=?1",[id_list[1].to_string()]).unwrap();
    let mut cursor = None;
    let mut found_id_list = Vec::new();
    loop {
        let page = db.cli_install_list(cursor, 2, false).unwrap();
        assert!(page.items.len() <= 2);
        found_id_list.extend(page.items.iter().map(|item| item.operation.operation_id));
        cursor = page.next_cursor;
        if !page.has_more {
            assert!(cursor.is_none());
            break;
        }
    }
    id_list.sort_by(|left, right| right.to_string().cmp(&left.to_string()));
    assert_eq!(found_id_list, id_list);
    let page = db.cli_install_list(None, 50, true).unwrap();
    assert_eq!(page.items.len(), 4);
    assert!(page.items.iter().all(|item| matches!(
        item.operation.status,
        crate::domain::operation::OperationStatus::Accepted
    )));
    assert!(db.cli_install_list(None, 0, false).is_err());
    assert!(db.cli_install_list(None, 51, false).is_err());
    let child = Uuid::new_v4();
    db.begin_cli_artifacts(child, &release()).unwrap();
    assert_eq!(db.cli_install_list(None, 50, false).unwrap().items.len(), 6);
    assert!(matches!(
        db.cli_install_list(Some(child), 2, false).unwrap_err().code,
        ErrorCode::OperationIdConflict
    ));
}

#[test]
fn cli_install_cancel_review_and_abandon_recovery_are_terminal_idempotent_and_keep_evidence() {
    let root = TestRoot::new();
    let db = Database::open(&root.paths).unwrap();
    let id = Uuid::new_v4();
    db.review_cli_install(id, &release()).unwrap();
    for _ in 0..2 {
        let cancelled = db.cancel_cli_install(id).unwrap();
        assert!(matches!(
            cancelled.operation.status,
            crate::domain::operation::OperationStatus::Cancelled
        ));
        assert!(!cancelled.operation.cancellable);
        assert!(matches!(
            cancelled.operation.recovery_state,
            crate::domain::operation::RecoveryState::None
        ));
    }
    assert!(db.begin_cli_install(&request(id, 0), false).is_err());
    let (original, _, activation) = prepare_parent(&db);
    db.recover_cli_installs().unwrap();
    let abandoned = db.cancel_cli_install(original.operation_id).unwrap();
    assert!(matches!(
        abandoned.operation.status,
        crate::domain::operation::OperationStatus::Cancelled
    ));
    assert!(matches!(
        abandoned.operation.recovery_state,
        crate::domain::operation::RecoveryState::Required
    ));
    assert!(
        db.cli_install_list(None, 50, true)
            .unwrap()
            .items
            .is_empty()
    );
    assert!(db.begin_cli_install(&original, true).is_err());
    assert!(matches!(
        db.cancel_cli_install(activation.request.operation_id)
            .unwrap_err()
            .code,
        ErrorCode::OperationIdConflict
    ));
    assert_eq!(db.cli_selection().unwrap(), CliSelectionView::default());
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[test]
fn cli_install_background_duplicate_admission_cancel_and_close_use_persistent_parent_without_network()
 {
    use crate::application::cli_install_service::CliInstallRuntime;
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let root = TestRoot::new();
            let db = Arc::new(Database::open(&root.paths).unwrap());
            let runtime = CliInstallRuntime::default();
            let id = Uuid::new_v4();
            db.review_cli_install(id, &release()).unwrap();
            let original = request(id, 0);
            let lock = crate::platform::lock::TargetLock::acquire_for_path(
                &root.paths.lock_dir,
                &root.paths.config_dir.join("cli-codex-install"),
            )
            .unwrap();
            assert!(matches!(
                CliInstallService::start(
                    &runtime,
                    db.clone(),
                    root.paths.clone(),
                    original.clone(),
                    false
                )
                .unwrap_err()
                .code,
                ErrorCode::LockBusy
            ));
            assert!(!runtime.is_active());
            assert!(matches!(
                db.cli_install_view(id).unwrap().operation.status,
                crate::domain::operation::OperationStatus::Accepted
            ));
            drop(lock);
            let initial = CliInstallService::start(
                &runtime,
                db.clone(),
                root.paths.clone(),
                original.clone(),
                false,
            )
            .unwrap();
            assert!(matches!(
                initial.operation.status,
                crate::domain::operation::OperationStatus::Running
            ));
            assert!(runtime.is_active());
            assert!(matches!(
                CliInstallService::start(
                    &runtime,
                    db.clone(),
                    root.paths.clone(),
                    original.clone(),
                    false
                )
                .unwrap()
                .operation
                .status,
                crate::domain::operation::OperationStatus::Running
            ));
            assert!(matches!(
                CliInstallService::start(
                    &runtime,
                    db.clone(),
                    root.paths.clone(),
                    request(id, 1),
                    false
                )
                .unwrap_err()
                .code,
                ErrorCode::OperationIdConflict
            ));
            let other = Uuid::new_v4();
            db.review_cli_install(other, &release()).unwrap();
            assert!(matches!(
                CliInstallService::start(
                    &runtime,
                    db.clone(),
                    root.paths.clone(),
                    request(other, 0),
                    false
                )
                .unwrap_err()
                .code,
                ErrorCode::LockBusy
            ));
            assert!(matches!(
                runtime.prepare_close().unwrap_err().code,
                ErrorCode::LockBusy
            ));
            db.cancel_cli_install(id).unwrap();
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                while runtime.is_active() {
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
            assert!(matches!(
                db.cli_install_view(id).unwrap().operation.status,
                crate::domain::operation::OperationStatus::Cancelled
            ));
            assert!(!root.paths.config_dir.join("cli").exists());
            runtime.prepare_close().unwrap();
            assert!(
                CliInstallService::start(
                    &runtime,
                    db.clone(),
                    root.paths.clone(),
                    request(other, 0),
                    false
                )
                .is_err()
            );
            runtime.reopen();
            assert!(
                db.cli_install_list(None, 50, true)
                    .unwrap()
                    .items
                    .iter()
                    .any(|view| view.operation.operation_id == other)
            );
        });
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[test]
fn cli_install_background_native_failure_releases_runtime_and_resumes_original_record() {
    use crate::application::cli_install_service::CliInstallRuntime;
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let root = TestRoot::new();
            let db = Arc::new(Database::open(&root.paths).unwrap());
            let runtime = CliInstallRuntime::default();
            let id = Uuid::new_v4();
            db.review_cli_install(id, &release()).unwrap();
            let original = request(id, 0);
            let plan = db.begin_cli_install(&original, false).unwrap().unwrap();
            let workspace = CliArtifactWorkspace::open(
                &root.paths,
                plan.artifact_operation_id,
                &plan.release.artifact_list,
            )
            .unwrap();
            for artifact in &plan.release.artifact_list {
                let mut writer = workspace
                    .begin(artifact, plan.artifact_operation_id)
                    .unwrap();
                writer.append(b"MZok").await.unwrap();
                writer.finish().await.unwrap();
            }
            drop(workspace);
            db.recover_cli_installs().unwrap();
            for _ in 0..2 {
                CliInstallService::start(
                    &runtime,
                    db.clone(),
                    root.paths.clone(),
                    original.clone(),
                    true,
                )
                .unwrap();
                tokio::time::timeout(std::time::Duration::from_secs(5), async {
                    while runtime.is_active() {
                        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                    }
                })
                .await
                .unwrap();
                let failed = db.cli_install_view(id).unwrap();
                assert!(matches!(
                    failed.operation.status,
                    crate::domain::operation::OperationStatus::RecoveryRequired
                ));
                assert!(matches!(
                    failed.operation.error_code,
                    Some(ErrorCode::RuntimeUnconfirmed)
                ));
                assert_eq!(db.cli_selection().unwrap(), CliSelectionView::default());
                assert!(matches!(
                    db.operation_status(plan.artifact_operation_id)
                        .unwrap()
                        .status,
                    crate::domain::operation::OperationStatus::Completed
                ));
            }
            runtime.prepare_close().unwrap();
            db.cancel_cli_install(id).unwrap();
        });
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[test]
fn cli_install_complete_files_do_not_report_success_when_native_binary_cannot_run() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let db = Arc::new(Database::open(&root.paths).unwrap());
        let id = Uuid::new_v4();
        let release = release();
        db.review_cli_install(id, &release).unwrap();
        let plan = db
            .begin_cli_install(&request(id, 0), false)
            .unwrap()
            .unwrap();
        let workspace = CliArtifactWorkspace::open(
            &root.paths,
            plan.artifact_operation_id,
            &release.artifact_list,
        )
        .unwrap();
        for artifact in &release.artifact_list {
            let mut writer = workspace
                .begin(artifact, plan.artifact_operation_id)
                .unwrap();
            writer.append(b"MZok").await.unwrap();
            writer.finish().await.unwrap();
        }
        drop(workspace);
        db.recover_cli_installs().unwrap();
        assert!(matches!(
            CliInstallService::execute(db.clone(), &root.paths, &request(id, 0), true)
                .await
                .unwrap_err()
                .code,
            ErrorCode::RuntimeUnconfirmed
        ));
        assert_eq!(db.cli_selection().unwrap(), CliSelectionView::default());
        assert!(matches!(
            db.operation_status(plan.artifact_operation_id)
                .unwrap()
                .status,
            crate::domain::operation::OperationStatus::Completed
        ));
        assert!(matches!(
            db.operation_status(id).unwrap().status,
            crate::domain::operation::OperationStatus::RecoveryRequired
        ));
    });
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[test]
#[ignore = "显式读取与官方完整SHA256一致的本机Codex三件套，隔离私有暂存/真实激活，不修改原安装或PATH"]
fn cli_install_official_cached_three_artifacts_activate_and_discover_with_real_native_version() {
    use std::{io::Read, path::PathBuf};
    tauri::async_runtime::block_on(async {
        let root =
            PathBuf::from(std::env::var_os("AGENT_DOCK_CLI_INSTALL_ROOT").expect("需要隔离目录"));
        let source = PathBuf::from(
            std::env::var_os("AGENT_DOCK_CLI_INSTALL_SOURCE").expect("需要只读原安装"),
        );
        assert!(root.is_absolute() && source.is_absolute());
        let official = fs::read(root.join("official-release.json")).unwrap();
        let release = CodexWindowsRelease::parse(&official).unwrap();
        assert_eq!(release.version, "0.162.1");
        let paths = AppPaths::from_root(root.clone()).unwrap();
        let db = Arc::new(Database::open(&paths).unwrap());
        let (id, plan) = if let Ok(original) = std::env::var("AGENT_DOCK_CLI_INSTALL_RESUME_ID") {
            let id = Uuid::parse_str(&original).unwrap();
            let cursor: String = db
                .connection
                .lock()
                .unwrap()
                .query_row(
                    "SELECT cursor_json FROM operations WHERE operation_id=?1",
                    [id.to_string()],
                    |row| row.get(0),
                )
                .unwrap();
            let plan: CliInstallPlan = serde_json::from_str(&cursor).unwrap();
            assert_eq!(plan.release, release);
            (id, plan)
        } else {
            let id = Uuid::new_v4();
            db.review_cli_install(id, &release).unwrap();
            let plan = db
                .begin_cli_install(&request(id, 0), false)
                .unwrap()
                .unwrap();
            (id, plan)
        };
        let request = request(id, plan.before.revision);
        let workspace =
            CliArtifactWorkspace::open(&paths, plan.artifact_operation_id, &release.artifact_list)
                .unwrap();
        for artifact in &release.artifact_list {
            if workspace.is_ready(artifact).unwrap() {
                continue;
            }
            let original = source
                .join(if artifact.kind == CliArtifactKind::Codex {
                    "bin"
                } else {
                    "codex-resources"
                })
                .join(artifact.kind.file_name());
            let mut input = fs::File::open(original).unwrap().take(artifact.size + 1);
            let mut writer = workspace
                .begin(artifact, plan.artifact_operation_id)
                .unwrap();
            let mut byte_array = vec![0_u8; 64 * 1024];
            loop {
                let count = input.read(&mut byte_array).unwrap();
                if count == 0 {
                    break;
                }
                writer.append(&byte_array[..count]).await.unwrap();
            }
            assert_eq!(writer.received(), artifact.size);
            writer.finish().await.unwrap();
            assert!(workspace.is_ready(artifact).unwrap());
        }
        drop(workspace);
        db.recover_cli_artifacts().unwrap();
        db.recover_cli_activations().unwrap();
        db.recover_cli_installs().unwrap();
        let is_background = std::env::var_os("AGENT_DOCK_CLI_INSTALL_BACKGROUND").is_some();
        let installed = if is_background {
            let runtime = crate::application::cli_install_service::CliInstallRuntime::default();
            let initial = CliInstallService::start(
                &runtime,
                db.clone(),
                paths.clone(),
                request.clone(),
                true,
            )
            .unwrap();
            if !matches!(
                initial.operation.status,
                crate::domain::operation::OperationStatus::Completed
            ) {
                assert!(runtime.is_active());
                assert!(runtime.prepare_close().is_err());
            }
            tokio::time::timeout(std::time::Duration::from_secs(120), async {
                while runtime.is_active() {
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                }
            })
            .await
            .unwrap();
            runtime.prepare_close().unwrap();
            db.cli_install_view(id).unwrap()
        } else {
            CliInstallService::execute(db.clone(), &paths, &request, true)
                .await
                .unwrap()
        };
        assert!(matches!(
            installed.operation.status,
            crate::domain::operation::OperationStatus::Completed
        ));
        let selected = db.cli_selection().unwrap();
        assert_eq!(installed.selection, Some(selected.clone()));
        for child in [plan.artifact_operation_id, plan.activation_operation_id] {
            assert!(matches!(
                db.operation_status(child).unwrap().status,
                crate::domain::operation::OperationStatus::Completed
            ));
        }
        let page = CliService::check_update(
            &db,
            &paths,
            &CliQuery {
                executable: Some(CliExecutable::Codex),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(page.items[0].candidate_count, 1);
        assert_eq!(page.items[0].version.as_deref(), Some("0.162.1"));
        assert!(matches!(
            page.items[0].managed.as_ref().unwrap().status,
            CliManagedStatus::RuntimeVerified
        ));
        assert_eq!(page.items[0].candidate_list[0].source, "agent_dock");
        let replay = CliInstallService::execute(db.clone(), &paths, &request, false)
            .await
            .unwrap();
        assert_eq!(replay.selection, installed.selection);
        assert_eq!(db.cli_selection().unwrap(), selected);
        fs::write(root.join("native-install-report.json"),serde_json::to_vec_pretty(&serde_json::json!({"scope":"官方0.162.1三件套完整摘要核实的本机缓存复用；不代表0.163.0公网下载或沙箱功能成功","backgroundRuntime":is_background,"installed":installed,"discovery":page,"sourceInstallationModified":false,"pathModified":false,"parentAndChildReceiptsCommitted":true,"historicalReplayPreservesSelection":true})).unwrap()).unwrap();
    });
}
