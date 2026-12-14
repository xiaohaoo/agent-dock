use super::*;
use crate::{
    application::{
        cli_batch_service::CliBatchService,
        cli_install_service::{CliInstallRuntime, CliInstallService},
    },
    domain::{
        cli::CliExecutable, cli_activation::*, cli_artifact::*, cli_batch::*, cli_install::*,
        operation::OperationStatus,
    },
    repository::CliActivationRecord,
};
use std::sync::Arc;

fn request(id: Uuid) -> CliManagedInstallRequest {
    CliManagedInstallRequest {
        operation_id: id,
        expected_revision: 0,
        confirm: true,
    }
}
fn batch(db: &Database, tool_list: Vec<CliExecutable>) -> CliBatchView {
    db.create_cli_batch(&CliBatchReviewRequest {
        operation_id: Uuid::new_v4(),
        executable_list: tool_list,
    })
    .unwrap()
}
fn release(version: &str) -> CodexWindowsRelease {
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
fn select(db: &Database, version: &str) {
    // 仓储夹具只验证事务和身份，不作为文件或真实原生升级成功的证据。
    let id = Uuid::new_v4();
    db.begin_cli_artifacts(id, &release(version)).unwrap();
    db.finish_cli_artifacts(id, &Ok(())).unwrap();
    let request = CliActivationRequest {
        operation_id: Uuid::new_v4(),
        expected_revision: db.cli_selection().unwrap().revision,
        confirm: true,
        action: CliActivationAction::Activate {
            artifact_operation_id: id,
        },
    };
    let CliActivationRecord::Pending(plan) = db.begin_cli_activation(&request).unwrap() else {
        panic!("需要新计划")
    };
    db.commit_cli_activation(&plan).unwrap();
}
fn reviewed(db: &Database) -> (Uuid, Uuid) {
    select(db, "1.0.0");
    let view = batch(db, vec![CliExecutable::Codex]);
    let id = view.operation.operation_id;
    let child = view.item_list[0].item.operation_id;
    db.review_cli_change_for_batch(
        child,
        CliInstallIntent::Upgrade,
        Some(&release("2.0.0")),
        Some(id),
    )
    .unwrap();
    db.set_cli_batch_item(id, child, CliBatchItemStatus::Ready, None)
        .unwrap();
    db.finish_cli_batch(id).unwrap();
    (id, child)
}

#[test]
fn cli_batch_identity_validation_replay_and_changed_order() {
    let root = TestRoot::new();
    let db = Database::open(&root.paths).unwrap();
    for executable_list in [vec![], vec![CliExecutable::Codex, CliExecutable::Codex]] {
        assert!(
            db.create_cli_batch(&CliBatchReviewRequest {
                operation_id: Uuid::new_v4(),
                executable_list
            })
            .is_err()
        );
    }
    let original = CliBatchReviewRequest {
        operation_id: Uuid::new_v4(),
        executable_list: vec![
            CliExecutable::ClaudeCode,
            CliExecutable::Codex,
            CliExecutable::GeminiCli,
        ],
    };
    let a = db.create_cli_batch(&original).unwrap();
    let b = db.create_cli_batch(&original).unwrap();
    assert_eq!(
        a.item_list[1].item.operation_id,
        b.item_list[1].item.operation_id
    );
    let mut changed = original.clone();
    changed.executable_list.reverse();
    assert!(matches!(
        db.create_cli_batch(&changed).unwrap_err().code,
        ErrorCode::OperationIdConflict
    ));
    assert!(!root.paths.config_dir.join("cli").exists());
}

#[test]
fn cli_batch_unsupported_is_failure_and_cannot_forge_success() {
    let root = TestRoot::new();
    let db = Database::open(&root.paths).unwrap();
    let view = batch(
        &db,
        vec![CliExecutable::ClaudeCode, CliExecutable::GeminiCli],
    );
    let id = view.operation.operation_id;
    assert!(
        db.set_cli_batch_item(
            id,
            view.item_list[0].item.operation_id,
            CliBatchItemStatus::Completed,
            None
        )
        .is_err()
    );
    for item in view.item_list {
        db.set_cli_batch_item(
            id,
            item.item.operation_id,
            CliBatchItemStatus::Unsupported,
            Some(ErrorCode::UnsupportedVersion),
        )
        .unwrap();
    }
    assert!(matches!(
        db.finish_cli_batch(id).unwrap().operation.status,
        OperationStatus::Failed
    ));
    assert!(
        db.set_cli_batch_item(
            id,
            Uuid::new_v4(),
            CliBatchItemStatus::Cancelled,
            Some(ErrorCode::Cancelled)
        )
        .is_err()
    );
}

#[test]
fn cli_batch_child_cannot_escape_owner_or_normal_list() {
    let root = TestRoot::new();
    let db = Arc::new(Database::open(&root.paths).unwrap());
    let (id, child) = reviewed(&db);
    assert!(db.require_cli_install_owner(child, None).is_err());
    assert!(
        db.require_cli_install_owner(child, Some(Uuid::new_v4()))
            .is_err()
    );
    db.require_cli_install_owner(child, Some(id)).unwrap();
    assert!(
        db.cli_install_list(None, 50, false)
            .unwrap()
            .items
            .is_empty()
    );
    assert!(db.cli_install_list(Some(child), 50, false).is_err());
    assert!(db.request_operation_cancel(child).is_err());
    assert!(db.request_operation_cancel(id).is_err());
    assert!(
        CliInstallService::start(
            &CliInstallRuntime::default(),
            db.clone(),
            root.paths.clone(),
            request(child),
            false
        )
        .is_err()
    );
    assert!(
        db.review_cli_change_for_batch(
            Uuid::new_v4(),
            CliInstallIntent::Upgrade,
            Some(&release("2.0.0")),
            Some(id)
        )
        .is_err()
    );
    let other = batch(&db, vec![CliExecutable::ClaudeCode]);
    assert!(
        db.review_cli_change_for_batch(
            other.item_list[0].item.operation_id,
            CliInstallIntent::Upgrade,
            Some(&release("2.0.0")),
            Some(other.operation.operation_id)
        )
        .is_err()
    );
}

#[test]
fn cli_batch_confirmation_explicit_revision_and_original_recovery() {
    let root = TestRoot::new();
    let db = Database::open(&root.paths).unwrap();
    let (id, child) = reviewed(&db);
    let mut wrong = request(id);
    wrong.expected_revision = 1;
    assert!(db.begin_cli_batch(&wrong, false).is_err());
    wrong = request(id);
    wrong.confirm = false;
    assert!(db.begin_cli_batch(&wrong, false).is_err());
    let view = db.begin_cli_batch(&request(id), false).unwrap();
    assert_eq!(view.stage, CliBatchStage::Apply);
    assert!(db.begin_cli_batch(&request(id), false).is_err());
    assert_eq!(db.recover_cli_batches().unwrap(), 1);
    assert_eq!(db.recover_cli_batches().unwrap(), 0);
    let resumed = db.begin_cli_batch(&request(id), true).unwrap();
    assert_eq!(resumed.item_list[0].item.operation_id, child);
    assert_eq!(resumed.stage, CliBatchStage::Apply);
}

#[test]
fn cli_batch_late_cancel_closes_unstarted_children_in_same_transaction() {
    let root = TestRoot::new();
    let db = Database::open(&root.paths).unwrap();
    let (id, child) = reviewed(&db);
    db.begin_cli_batch(&request(id), false).unwrap();
    db.cancel_cli_batch(id).unwrap();
    let view = db.finish_cli_batch(id).unwrap();
    assert!(matches!(view.operation.status, OperationStatus::Cancelled));
    assert_eq!(view.item_list[0].item.status, CliBatchItemStatus::Cancelled);
    assert!(matches!(
        db.cli_install_view(child).unwrap().operation.status,
        OperationStatus::Cancelled
    ));
    assert!(db.begin_cli_batch(&request(id), true).is_ok());
    assert!(
        db.set_cli_batch_item(id, child, CliBatchItemStatus::Ready, None)
            .is_err()
    );
}

#[test]
fn cli_batch_no_update_keeps_original_evidence_and_rejects_changed_selection() {
    let root = TestRoot::new();
    let db = Database::open(&root.paths).unwrap();
    select(&db, "2.0.0");
    let snapshot = db.cli_selected_release().unwrap();
    let view = batch(&db, vec![CliExecutable::Codex]);
    let id = view.operation.operation_id;
    let child = view.item_list[0].item.operation_id;
    assert!(
        db.set_cli_batch_item(id, child, CliBatchItemStatus::UpToDate, None)
            .is_err()
    );
    assert!(
        db.record_cli_batch_no_update(id, child, &snapshot, &release("3.0.0"))
            .is_err()
    );
    db.record_cli_batch_no_update(id, child, &snapshot, &release("2.0.0"))
        .unwrap();
    let done = db.finish_cli_batch(id).unwrap();
    assert!(matches!(done.operation.status, OperationStatus::Completed));
    assert_eq!(
        done.item_list[0]
            .item
            .no_update
            .as_ref()
            .unwrap()
            .current_version,
        "2.0.0"
    );
    let next = batch(&db, vec![CliExecutable::Codex]);
    select(&db, "1.0.0");
    assert!(
        db.record_cli_batch_no_update(
            next.operation.operation_id,
            next.item_list[0].item.operation_id,
            &snapshot,
            &release("2.0.0")
        )
        .is_err()
    );
}

#[test]
fn cli_batch_history_stable_cursor_and_pending_limit() {
    let root = TestRoot::new();
    let db = Database::open(&root.paths).unwrap();
    let mut id_list = Vec::new();
    for _ in 0..10 {
        id_list.push(
            batch(&db, vec![CliExecutable::Codex])
                .operation
                .operation_id,
        );
    }
    assert!(matches!(
        db.create_cli_batch(&CliBatchReviewRequest {
            operation_id: Uuid::new_v4(),
            executable_list: vec![CliExecutable::Codex]
        })
        .unwrap_err()
        .code,
        ErrorCode::LockBusy
    ));
    db.connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE operations SET created_at=123 WHERE operation_kind='cli'",
            [],
        )
        .unwrap();
    id_list.sort_by(|a, b| b.cmp(a));
    let mut collected = Vec::new();
    let mut cursor = None;
    loop {
        let page = db.cli_batch_list(cursor, 3, false).unwrap();
        collected.extend(page.items.iter().map(|view| view.operation.operation_id));
        if !page.has_more {
            break;
        }
        cursor = Some(Uuid::parse_str(page.next_cursor.as_ref().unwrap()).unwrap());
    }
    assert_eq!(collected, id_list);
    assert!(db.cli_batch_list(None, 0, false).is_err());
    assert!(db.cli_batch_list(Some(Uuid::new_v4()), 3, false).is_err());
}

#[test]
fn cli_batch_pending_history_filters_terminal_records_and_keeps_changed_cursor_position() {
    let root = TestRoot::new();
    let db = Database::open(&root.paths).unwrap();
    let completed = batch(&db, vec![CliExecutable::Codex])
        .operation
        .operation_id;
    let child = db.cli_batch_status(completed).unwrap().item_list[0]
        .item
        .operation_id;
    select(&db, "2.0.0");
    db.record_cli_batch_no_update(
        completed,
        child,
        &db.cli_selected_release().unwrap(),
        &release("2.0.0"),
    )
    .unwrap();
    db.finish_cli_batch(completed).unwrap();
    let failed = batch(&db, vec![CliExecutable::ClaudeCode]);
    db.set_cli_batch_item(
        failed.operation.operation_id,
        failed.item_list[0].item.operation_id,
        CliBatchItemStatus::Unsupported,
        Some(ErrorCode::UnsupportedVersion),
    )
    .unwrap();
    db.finish_cli_batch(failed.operation.operation_id).unwrap();
    let cancelled = batch(&db, vec![CliExecutable::Codex])
        .operation
        .operation_id;
    db.cancel_cli_batch(cancelled).unwrap();
    db.finish_cli_batch(cancelled).unwrap();
    let (accepted, _) = reviewed(&db);
    let running = batch(&db, vec![CliExecutable::Codex])
        .operation
        .operation_id;
    let recovering = batch(&db, vec![CliExecutable::Codex])
        .operation
        .operation_id;
    db.fail_cli_batch(recovering).unwrap();
    let cancelling = batch(&db, vec![CliExecutable::Codex])
        .operation
        .operation_id;
    db.cancel_cli_batch(cancelling).unwrap();
    db.connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE operations SET created_at=123 WHERE json_extract(cursor_json,'$.action')=?1",
            [CLI_BATCH_ACTION],
        )
        .unwrap();
    let mut pending_id_list = vec![accepted, running, recovering, cancelling];
    pending_id_list.sort_by(|a, b| b.cmp(a));
    let page = db.cli_batch_list(None, 2, true).unwrap();
    assert_eq!(
        page.items
            .iter()
            .map(|view| view.operation.operation_id)
            .collect::<Vec<_>>(),
        pending_id_list[..2]
    );
    assert!(page.has_more);
    let cursor = page.items.last().unwrap().operation.operation_id;
    // 游标记录完成后仍是原创建位置，不能使下一页失效或重读首页。
    db.cancel_cli_batch(cursor).unwrap();
    db.finish_cli_batch(cursor).unwrap();
    let next = db.cli_batch_list(Some(cursor), 2, true).unwrap();
    assert_eq!(
        next.items
            .iter()
            .map(|view| view.operation.operation_id)
            .collect::<Vec<_>>(),
        pending_id_list[2..]
    );
    assert!(!next.has_more);
    assert!(next.next_cursor.is_none());
    let all = db.cli_batch_list(None, 50, false).unwrap();
    assert_eq!(all.items.len(), 7);
    assert!(
        all.items
            .iter()
            .any(|view| view.operation.operation_id == completed
                && matches!(view.operation.status, OperationStatus::Completed))
    );
    assert!(db.cli_batch_list(Some(Uuid::new_v4()), 2, true).is_err());
    assert!(db.cli_batch_list(None, 51, true).is_err());
    let ordinary = Uuid::new_v4();
    db.review_cli_change(ordinary, CliInstallIntent::Upgrade, Some(&release("3.0.0")))
        .unwrap();
    assert!(db.cli_batch_list(Some(ordinary), 2, true).is_err());
}

#[test]
fn cli_batch_corrupt_identity_receipt_and_stage_are_rejected() {
    let root = TestRoot::new();
    let db = Database::open(&root.paths).unwrap();
    let view = batch(&db, vec![CliExecutable::Codex]);
    let id = view.operation.operation_id;
    db.connection.lock().unwrap().execute("UPDATE operations SET cursor_json=json_set(cursor_json,'$.itemList[0].status','completed') WHERE operation_id=?1",[id.to_string()]).unwrap();
    assert!(db.cli_batch_status(id).is_err());
    let view = batch(&db, vec![CliExecutable::Codex]);
    let id = view.operation.operation_id;
    db.connection.lock().unwrap().execute("UPDATE operations SET cursor_json=json_set(cursor_json,'$.itemList[0].operationId',?1) WHERE operation_id=?1",[id.to_string()]).unwrap();
    assert!(db.cli_batch_status(id).is_err());
}

#[test]
fn cli_batch_cancel_inactive_accepted_and_cross_process_lock() {
    let root = TestRoot::new();
    let db = Database::open(&root.paths).unwrap();
    let (id, child) = reviewed(&db);
    let runtime = CliInstallRuntime::default();
    let lock = crate::platform::lock::TargetLock::acquire_for_path(
        &root.paths.lock_dir,
        &root.paths.config_dir.join("cli-codex-install"),
    )
    .unwrap();
    let view = CliBatchService::cancel(&runtime, &db, &root.paths, id).unwrap();
    assert!(matches!(
        view.operation.status,
        OperationStatus::CancelRequested
    ));
    assert!(matches!(
        db.cli_install_view(child).unwrap().operation.status,
        OperationStatus::Accepted
    ));
    drop(lock);
    assert!(matches!(
        CliBatchService::cancel(&runtime, &db, &root.paths, id)
            .unwrap()
            .operation
            .status,
        OperationStatus::Cancelled
    ));
    assert!(matches!(
        CliBatchService::cancel(&runtime, &db, &root.paths, id)
            .unwrap()
            .operation
            .status,
        OperationStatus::Cancelled
    ));
}

#[test]
fn cli_batch_background_review_unsupported_releases_shared_runtime_and_never_installs() {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let root = TestRoot::new();
            let db = Arc::new(Database::open(&root.paths).unwrap());
            let runtime = CliInstallRuntime::default();
            let id = Uuid::new_v4();
            let review = CliBatchReviewRequest {
                operation_id: id,
                executable_list: vec![CliExecutable::ClaudeCode, CliExecutable::GeminiCli],
            };
            CliBatchService::review(&runtime, db.clone(), root.paths.clone(), review.clone())
                .unwrap();
            assert!(runtime.is_active());
            assert!(runtime.prepare_close().is_err());
            assert!(runtime.claim(&request(Uuid::new_v4())).is_err());
            tokio::time::timeout(std::time::Duration::from_secs(3), async {
                while runtime.is_active() {
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
            let view = db.cli_batch_status(id).unwrap();
            assert!(matches!(view.operation.status, OperationStatus::Failed));
            assert!(
                view.item_list
                    .iter()
                    .all(|item| item.item.status == CliBatchItemStatus::Unsupported
                        && item.task.is_none())
            );
            assert!(
                CliBatchService::review(&runtime, db.clone(), root.paths.clone(), review).is_ok()
            );
            assert!(!runtime.is_active());
            assert!(!root.paths.config_dir.join("cli").exists());
            runtime.prepare_close().unwrap();
            assert!(
                CliBatchService::review(
                    &runtime,
                    db.clone(),
                    root.paths.clone(),
                    CliBatchReviewRequest {
                        operation_id: Uuid::new_v4(),
                        executable_list: vec![CliExecutable::Codex]
                    }
                )
                .is_err()
            );
        });
}

#[test]
fn cli_batch_completed_child_receipt_survives_cancel_and_replay() {
    let root = TestRoot::new();
    let db = Arc::new(Database::open(&root.paths).unwrap());
    let (id, child) = reviewed(&db);
    db.begin_cli_batch(&request(id), false).unwrap();
    db.set_cli_batch_item(id, child, CliBatchItemStatus::Running, None)
        .unwrap();
    let view = db.cli_install_view(child).unwrap();
    let plan = db
        .begin_cli_install(
            &CliManagedInstallRequest {
                operation_id: child,
                expected_revision: view.expected_revision,
                confirm: true,
            },
            false,
        )
        .unwrap()
        .unwrap();
    db.begin_cli_artifacts(plan.artifact_operation_id, &plan.release)
        .unwrap();
    db.finish_cli_artifacts(plan.artifact_operation_id, &Ok(()))
        .unwrap();
    let CliActivationRecord::Pending(activation) = db
        .begin_cli_activation(&CliActivationRequest {
            operation_id: plan.activation_operation_id,
            expected_revision: plan.before.revision,
            confirm: true,
            action: CliActivationAction::Activate {
                artifact_operation_id: plan.artifact_operation_id,
            },
        })
        .unwrap()
    else {
        panic!("需要原激活计划")
    };
    db.commit_cli_activation_with_parent(&activation, Some(child))
        .unwrap();
    db.cancel_cli_batch(id).unwrap();
    let done = db.finish_cli_batch(id).unwrap();
    assert_eq!(done.item_list[0].item.status, CliBatchItemStatus::Completed);
    assert!(done.item_list[0].task.as_ref().unwrap().selection.is_some());
    let selection = db.cli_selection().unwrap();
    let mut wrong = request(id);
    wrong.expected_revision = 1;
    assert!(
        CliBatchService::start(
            &CliInstallRuntime::default(),
            db.clone(),
            root.paths.clone(),
            wrong,
            false
        )
        .is_err()
    );
    assert!(
        CliBatchService::start(
            &CliInstallRuntime::default(),
            db.clone(),
            root.paths.clone(),
            request(id),
            true
        )
        .is_ok()
    );
    assert_eq!(db.cli_selection().unwrap(), selection);
}

#[test]
fn cli_batch_cancel_running_child_requires_recovery_until_safe_boundary() {
    let root = TestRoot::new();
    let db = Database::open(&root.paths).unwrap();
    let (id, child) = reviewed(&db);
    db.begin_cli_batch(&request(id), false).unwrap();
    let task = db.cli_install_view(child).unwrap();
    db.begin_cli_install(
        &CliManagedInstallRequest {
            operation_id: child,
            expected_revision: task.expected_revision,
            confirm: true,
        },
        false,
    )
    .unwrap();
    db.cancel_cli_batch(id).unwrap();
    assert!(matches!(
        db.finish_cli_batch(id).unwrap().operation.status,
        OperationStatus::RecoveryRequired
    ));
    db.recover_cli_installs().unwrap();
    let view =
        CliBatchService::cancel(&CliInstallRuntime::default(), &db, &root.paths, id).unwrap();
    assert!(matches!(view.operation.status, OperationStatus::Cancelled));
    assert!(matches!(
        db.cli_install_view(child).unwrap().operation.status,
        OperationStatus::Cancelled
    ));
}

#[test]
#[cfg(all(windows, target_arch = "x86_64"))]
fn cli_batch_background_apply_missing_files_retains_original_recovery_and_releases_runtime() {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let root = TestRoot::new();
            let db = Arc::new(Database::open(&root.paths).unwrap());
            let (id, child) = reviewed(&db);
            let plan: CliInstallPlan = serde_json::from_str(
                &db.connection
                    .lock()
                    .unwrap()
                    .query_row(
                        "SELECT cursor_json FROM operations WHERE operation_id=?1",
                        [child.to_string()],
                        |row| row.get::<_, String>(0),
                    )
                    .unwrap(),
            )
            .unwrap();
            // 已准备的仓储记录故意没有落盘文件，保证正式执行器安全失败且不访问公网。
            db.begin_cli_artifacts(plan.artifact_operation_id, &plan.release)
                .unwrap();
            db.finish_cli_artifacts(plan.artifact_operation_id, &Ok(()))
                .unwrap();
            let runtime = CliInstallRuntime::default();
            let before = db.cli_selection().unwrap();
            for resume in [false, true] {
                let initial = CliBatchService::start(
                    &runtime,
                    db.clone(),
                    root.paths.clone(),
                    request(id),
                    resume,
                )
                .unwrap();
                assert!(matches!(initial.operation.status, OperationStatus::Running));
                assert!(runtime.is_active());
                assert!(runtime.prepare_close().is_err());
                let replay = CliBatchService::start(
                    &runtime,
                    db.clone(),
                    root.paths.clone(),
                    request(id),
                    resume,
                )
                .unwrap();
                assert_eq!(replay.item_list[0].item.operation_id, child);
                tokio::time::timeout(std::time::Duration::from_secs(5), async {
                    while runtime.is_active() {
                        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                    }
                })
                .await
                .unwrap();
                let failed = db.cli_batch_status(id).unwrap();
                assert!(matches!(
                    failed.operation.status,
                    OperationStatus::RecoveryRequired
                ));
                assert_eq!(failed.item_list[0].item.operation_id, child);
                assert_eq!(failed.item_list[0].item.status, CliBatchItemStatus::Failed);
                assert!(matches!(
                    failed.item_list[0].task.as_ref().unwrap().operation.status,
                    OperationStatus::RecoveryRequired
                ));
                assert_eq!(db.cli_selection().unwrap(), before);
            }
            let cancelled = CliBatchService::cancel(&runtime, &db, &root.paths, id).unwrap();
            assert!(matches!(
                cancelled.operation.status,
                OperationStatus::Cancelled
            ));
            assert_eq!(db.cli_selection().unwrap(), before);
            runtime.prepare_close().unwrap();
        });
}

#[test]
#[cfg(all(windows, target_arch = "x86_64"))]
fn cli_batch_expired_child_fails_before_network_without_orphan_review() {
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async{
        let root=TestRoot::new();let db=Arc::new(Database::open(&root.paths).unwrap());let(id,child)=reviewed(&db);
        db.connection.lock().unwrap().execute("UPDATE operations SET cursor_json=json_set(cursor_json,'$.reviewExpiresAt',1) WHERE operation_id=?1",[child.to_string()]).unwrap();
        let runtime=CliInstallRuntime::default();CliBatchService::start(&runtime,db.clone(),root.paths.clone(),request(id),false).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(3),async{while runtime.is_active(){tokio::time::sleep(std::time::Duration::from_millis(10)).await;}}).await.unwrap();
        let view=db.cli_batch_status(id).unwrap();assert!(matches!(view.operation.status,OperationStatus::Failed));assert_eq!(view.item_list[0].item.status,CliBatchItemStatus::Failed);assert!(matches!(view.item_list[0].task.as_ref().unwrap().operation.status,OperationStatus::Failed));assert!(!root.paths.config_dir.join("cli").exists());
    });
}

#[test]
fn cli_batch_missing_managed_selection_does_not_stop_other_reviews_or_access_network() {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let root = TestRoot::new();
            let db = Arc::new(Database::open(&root.paths).unwrap());
            let runtime = CliInstallRuntime::default();
            let id = Uuid::new_v4();
            CliBatchService::review(
                &runtime,
                db.clone(),
                root.paths.clone(),
                CliBatchReviewRequest {
                    operation_id: id,
                    executable_list: vec![
                        CliExecutable::Codex,
                        CliExecutable::ClaudeCode,
                        CliExecutable::GeminiCli,
                    ],
                },
            )
            .unwrap();
            tokio::time::timeout(std::time::Duration::from_secs(3), async {
                while runtime.is_active() {
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
            let view = db.cli_batch_status(id).unwrap();
            assert!(matches!(view.operation.status, OperationStatus::Failed));
            assert_eq!(
                view.item_list[0].item.status,
                if cfg!(all(windows, target_arch = "x86_64")) {
                    CliBatchItemStatus::Failed
                } else {
                    CliBatchItemStatus::Unsupported
                }
            );
            assert!(
                view.item_list[1..]
                    .iter()
                    .all(|item| item.item.status == CliBatchItemStatus::Unsupported)
            );
            assert!(view.item_list.iter().all(|item| item.task.is_none()));
            assert!(!root.paths.config_dir.join("cli").exists());
        });
}
