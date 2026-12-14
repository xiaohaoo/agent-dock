use super::*;
use crate::{
    application::cli_install_service::CliInstallService,
    domain::{cli_activation::*, cli_artifact::*, cli_install::*, operation::OperationStatus},
    platform::cli_artifact::CliArtifactWorkspace,
    repository::{CliActivationPlan, CliActivationRecord},
};
use std::sync::Arc;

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

fn ready(db: &Database, version: &str) -> Uuid {
    // 只构造仓储状态，不能作为文件存在或原生版本核实成功的证据。
    let id = Uuid::new_v4();
    db.begin_cli_artifacts(id, &release(version)).unwrap();
    db.finish_cli_artifacts(id, &Ok(())).unwrap();
    id
}

fn activation(db: &Database, request: CliActivationRequest) -> CliActivationPlan {
    match db.begin_cli_activation(&request).unwrap() {
        CliActivationRecord::Pending(plan) => plan,
        _ => panic!("需要新的激活计划"),
    }
}

fn select(db: &Database, id: Uuid) -> CliSelectionView {
    let request = CliActivationRequest {
        operation_id: Uuid::new_v4(),
        expected_revision: db.cli_selection().unwrap().revision,
        confirm: true,
        action: CliActivationAction::Activate {
            artifact_operation_id: id,
        },
    };
    db.commit_cli_activation(&activation(db, request)).unwrap()
}

fn request(id: Uuid, revision: u64) -> CliManagedInstallRequest {
    CliManagedInstallRequest {
        operation_id: id,
        expected_revision: revision,
        confirm: true,
    }
}

fn begin_restore(db: &Database) -> (CliManagedInstallRequest, CliInstallPlan, CliActivationPlan) {
    let id = Uuid::new_v4();
    let review = db
        .review_cli_change(id, CliInstallIntent::RestorePrevious, None)
        .unwrap();
    let request = request(id, review.expected_revision);
    let plan = db.begin_cli_install(&request, false).unwrap().unwrap();
    let child = activation(
        db,
        CliActivationRequest {
            operation_id: plan.activation_operation_id,
            expected_revision: request.expected_revision,
            confirm: true,
            action: CliActivationAction::RestorePrevious,
        },
    );
    (request, plan, child)
}

#[test]
fn cli_change_upgrade_requires_managed_selection_and_strict_semver_increase() {
    let root = TestRoot::new();
    let db = Database::open(&root.paths).unwrap();
    assert!(matches!(
        db.review_cli_change(
            Uuid::new_v4(),
            CliInstallIntent::Upgrade,
            Some(&release("1.11.0"))
        )
        .unwrap_err()
        .code,
        ErrorCode::Conflict
    ));
    select(&db, ready(&db, "1.10.0"));
    for version in ["1.9.0", "1.10.0"] {
        assert!(matches!(
            db.review_cli_change(
                Uuid::new_v4(),
                CliInstallIntent::Upgrade,
                Some(&release(version))
            )
            .unwrap_err()
            .code,
            ErrorCode::Conflict
        ));
    }
    let id = Uuid::new_v4();
    let view = db
        .review_cli_change(id, CliInstallIntent::Upgrade, Some(&release("1.11.0")))
        .unwrap();
    assert_eq!(view.current_declared_version.as_deref(), Some("1.10.0"));
    assert_eq!(view.intent, CliInstallIntent::Upgrade);
    assert!(matches!(
        db.review_cli_change(id, CliInstallIntent::Install, Some(&release("1.11.0")))
            .unwrap_err()
            .code,
        ErrorCode::OperationIdConflict
    ));
    assert!(!root.paths.config_dir.join("cli").exists());
    assert!(
        db.review_cli_change(
            Uuid::new_v4(),
            CliInstallIntent::RestorePrevious,
            Some(&release("1.0.0"))
        )
        .is_err()
    );
}

#[test]
fn cli_change_restore_commits_parent_child_and_swap_then_history_never_rewinds_selection() {
    let root = TestRoot::new();
    let db = Database::open(&root.paths).unwrap();
    assert!(
        db.review_cli_change(Uuid::new_v4(), CliInstallIntent::RestorePrevious, None)
            .is_err()
    );
    let old = ready(&db, "1.0.0");
    select(&db, old);
    let current = ready(&db, "2.0.0");
    select(&db, current);
    let (request, plan, child) = begin_restore(&db);
    assert_eq!(plan.artifact_operation_id, old);
    assert_eq!(plan.release.version, "1.0.0");
    let restored = db
        .commit_cli_activation_with_parent(&child, Some(request.operation_id))
        .unwrap();
    assert_eq!(restored.revision, 3);
    let selected = restored.selection.unwrap();
    assert_eq!(selected.artifact_operation_id, old);
    assert_eq!(selected.previous_artifact_operation_id, Some(current));
    let (next, _, child) = begin_restore(&db);
    let latest = db
        .commit_cli_activation_with_parent(&child, Some(next.operation_id))
        .unwrap();
    assert_eq!(
        latest.selection.as_ref().unwrap().artifact_operation_id,
        current
    );
    assert!(db.begin_cli_install(&request, true).unwrap().is_none());
    assert_eq!(db.cli_selection().unwrap(), latest);
    assert_eq!(
        db.cli_install_view(request.operation_id).unwrap().intent,
        CliInstallIntent::RestorePrevious
    );
}

#[test]
fn cli_change_restore_parent_rejects_activate_action_and_rolls_back_sql_failure_before_resume() {
    let root = TestRoot::new();
    let db = Database::open(&root.paths).unwrap();
    let old = ready(&db, "1.0.0");
    select(&db, old);
    select(&db, ready(&db, "2.0.0"));
    let (request, plan, child) = begin_restore(&db);
    let before = db.cli_selection().unwrap();
    let mut altered = child.clone();
    altered.request.action = CliActivationAction::Activate {
        artifact_operation_id: old,
    };
    assert!(
        db.cli_install_verify_activation(request.operation_id, &altered)
            .is_err()
    );
    db.connection.lock().unwrap().execute_batch("CREATE TRIGGER fail_restore BEFORE UPDATE ON operations WHEN NEW.operation_id IS NOT NULL AND NEW.status='completed' AND json_extract(NEW.cursor_json,'$.intent')='restore_previous' BEGIN SELECT RAISE(ABORT,'fixture'); END;").unwrap();
    assert!(
        db.commit_cli_activation_with_parent(&child, Some(request.operation_id))
            .is_err()
    );
    assert_eq!(db.cli_selection().unwrap(), before);
    assert!(matches!(
        db.operation_status(plan.activation_operation_id)
            .unwrap()
            .status,
        OperationStatus::Running
    ));
    db.connection
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER fail_restore")
        .unwrap();
    db.recover_cli_activations().unwrap();
    db.recover_cli_installs().unwrap();
    assert_eq!(
        db.begin_cli_install(&request, true)
            .unwrap()
            .unwrap()
            .artifact_operation_id,
        old
    );
    let child = activation(&db, child.request.clone());
    db.commit_cli_activation_with_parent(&child, Some(request.operation_id))
        .unwrap();
}

#[test]
fn cli_change_review_detects_frozen_current_or_previous_manifest_changes_and_late_cancel() {
    for change_current in [true, false] {
        let root = TestRoot::new();
        let db = Database::open(&root.paths).unwrap();
        let old = ready(&db, "1.0.0");
        select(&db, old);
        let current = ready(&db, "2.0.0");
        select(&db, current);
        let id = Uuid::new_v4();
        db.review_cli_change(id, CliInstallIntent::RestorePrevious, None)
            .unwrap();
        db.connection.lock().unwrap().execute("UPDATE operations SET cursor_json=json_set(cursor_json,'$.release.version','3.0.0') WHERE operation_id=?1",[if change_current {current} else {old}.to_string()]).unwrap();
        assert!(db.begin_cli_install(&request(id, 2), false).is_err());
        assert_eq!(
            db.cli_selection()
                .unwrap()
                .selection
                .unwrap()
                .artifact_operation_id,
            current
        );
    }
    let root = TestRoot::new();
    let db = Database::open(&root.paths).unwrap();
    select(&db, ready(&db, "1.0.0"));
    select(&db, ready(&db, "2.0.0"));
    let (request, _, child) = begin_restore(&db);
    let before = db.cli_selection().unwrap();
    db.cancel_cli_install(request.operation_id).unwrap();
    assert!(matches!(
        db.commit_cli_activation_with_parent(&child, Some(request.operation_id))
            .unwrap_err()
            .code,
        ErrorCode::Cancelled
    ));
    assert_eq!(db.cli_selection().unwrap(), before);
}

#[test]
fn cli_change_legacy_install_plan_without_new_fields_replays_and_unknown_intent_is_rejected() {
    let root = TestRoot::new();
    let db = Database::open(&root.paths).unwrap();
    let id = Uuid::new_v4();
    db.review_cli_install(id, &release("1.0.0")).unwrap();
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
    assert!(!cursor.contains("intent") && !cursor.contains("beforeRelease"));
    let plan: CliInstallPlan = serde_json::from_str(&cursor).unwrap();
    assert_eq!(plan.intent, CliInstallIntent::Install);
    assert!(serde_json::from_str::<CliInstallIntent>("\"arbitrary\"").is_err());
    assert_eq!(
        db.cli_install_view(id).unwrap().intent,
        CliInstallIntent::Install
    );
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[test]
fn cli_change_missing_old_slot_and_bad_native_binary_do_not_download_create_slot_or_change_current()
{
    tauri::async_runtime::block_on(async {
        for has_files in [false, true] {
            let root = TestRoot::new();
            let db = Arc::new(Database::open(&root.paths).unwrap());
            let old = ready(&db, "1.0.0");
            select(&db, old);
            select(&db, ready(&db, "2.0.0"));
            if has_files {
                let release = release("1.0.0");
                let workspace =
                    CliArtifactWorkspace::open(&root.paths, old, &release.artifact_list).unwrap();
                for artifact in &release.artifact_list {
                    let mut writer = workspace.begin(artifact, old).unwrap();
                    writer.append(b"MZok").await.unwrap();
                    writer.finish().await.unwrap();
                }
            }
            let before = db.cli_selection().unwrap();
            let id = Uuid::new_v4();
            let review = CliInstallService::review(&db, id, CliInstallIntent::RestorePrevious)
                .await
                .unwrap();
            assert_eq!(review.intent, CliInstallIntent::RestorePrevious);
            let error = CliInstallService::execute(db.clone(), &root.paths, &request(id, 2), false)
                .await
                .unwrap_err();
            assert!(
                if has_files {
                    matches!(error.code, ErrorCode::RuntimeUnconfirmed)
                } else {
                    // 恢复只打开已有候选，缺失文件由open_existing明确归为路径冲突。
                    matches!(error.code, ErrorCode::PathConflict)
                },
                "has_files={has_files}, error={error:?}"
            );
            assert_eq!(db.cli_selection().unwrap(), before);
            assert!(matches!(
                db.cli_install_view(id).unwrap().operation.status,
                OperationStatus::RecoveryRequired
            ));
            if !has_files {
                assert!(!root.paths.config_dir.join("cli").exists());
            }
        }
    });
}

#[test]
fn cli_change_restore_can_review_bad_current_manifest_but_not_bad_previous_manifest() {
    let root = TestRoot::new();
    let db = Database::open(&root.paths).unwrap();
    let old = ready(&db, "1.0.0");
    select(&db, old);
    let current = ready(&db, "2.0.0");
    select(&db, current);
    db.connection.lock().unwrap().execute("UPDATE operations SET cursor_json=json_set(cursor_json,'$.release.version','invalid') WHERE operation_id=?1",[current.to_string()]).unwrap();
    let id = Uuid::new_v4();
    let review = db
        .review_cli_change(id, CliInstallIntent::RestorePrevious, None)
        .unwrap();
    assert!(review.current_declared_version.is_none());
    assert_eq!(
        db.begin_cli_install(&request(id, 2), false)
            .unwrap()
            .unwrap()
            .artifact_operation_id,
        old
    );
    db.connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE operations SET status='recovery_required' WHERE operation_id=?1",
            [old.to_string()],
        )
        .unwrap();
    assert!(
        db.review_cli_change(Uuid::new_v4(), CliInstallIntent::RestorePrevious, None)
            .is_err()
    );
}
