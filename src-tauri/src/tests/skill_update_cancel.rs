use super::*;
use crate::application::skill_install_service::SkillInstallService;
use crate::domain::operation::OperationStatus;
use crate::domain::skill::SkillUpdateResult;

#[tokio::test]
async fn skill_update_cancel_preserves_committed_items_and_replays_after_restart() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let first_id = Uuid::new_v4();
    let second_id = Uuid::new_v4();
    let repository_id = Uuid::new_v4();
    for skill_id in [first_id, second_id] {
        let target = root.paths.skills_dir.join(skill_id.to_string());
        fs::create_dir(&target).unwrap();
        fs::write(target.join("SKILL.md"), "# Original\n").unwrap();
    }
    database.transaction(|transaction| {
        transaction.execute("INSERT INTO skill_repos(id,repository_url,branch,created_at,updated_at) VALUES(?1,'https://github.com/example/skill','main',1,1)", [repository_id.to_string()])?;
        for skill_id in [first_id, second_id] {
            transaction.execute("INSERT INTO skills(id,name,repository_id,repository_path,installed_version,install_path,content_hash,enabled,revision,created_at,updated_at) VALUES(?1,'Original',?2,'','old','skills/'||?1,'before',1,0,1,1)", rusqlite::params![skill_id.to_string(), repository_id.to_string()])?;
        }
        Ok(())
    }).unwrap();
    let request = SkillUpdateRequest {
        operation_id: Uuid::new_v4(),
        action: SkillUpdateAction::Apply,
        target_list: vec![
            SkillUpdateTarget {
                skill_id: first_id,
                expected_revision: 0,
            },
            SkillUpdateTarget {
                skill_id: second_id,
                expected_revision: 0,
            },
        ],
        confirm: true,
    };
    let request_hash = crate::repository::skill_request_hash(&request).unwrap();
    database
        .begin_skill_update(&request, &request_hash)
        .unwrap();
    database
        .record_skill_update_item(
            request.operation_id,
            &SkillUpdateItem {
                skill_id: first_id,
                status: "up_to_date".into(),
                current_version: Some("old".into()),
                latest_version: Some("old".into()),
                error_code: None,
            },
        )
        .unwrap();
    database
        .request_operation_cancel(request.operation_id)
        .unwrap();
    database
        .mark_skill_install_recovery(request.operation_id, &CommandError::internal("interrupted"))
        .unwrap();
    drop(database);
    let database = Database::open(&root.paths).unwrap();
    // 恢复沿用原请求，并在新的网络请求或目录发布前兑现持久化取消意图。
    let result = SkillInstallService::update(&database, &root.paths, request.clone())
        .await
        .unwrap();
    assert_eq!(result.item_list.len(), 2);
    assert_eq!(result.item_list[0].status, "up_to_date");
    assert_eq!(result.item_list[1].status, "cancelled");
    assert_eq!(result.item_list[1].current_version.as_deref(), Some("old"));
    let status = database.operation_status(request.operation_id).unwrap();
    assert!(matches!(status.status, OperationStatus::Cancelled));
    assert!(!status.cancellable);
    assert_eq!(status.progress_current, 1);
    assert_eq!(status.progress_total, Some(2));
    let backup_path = root.paths.skills_dir.join(format!(
        ".agent-dock-backup-{}-{}",
        request.operation_id, first_id
    ));
    fs::create_dir(&backup_path).unwrap();
    fs::write(backup_path.join("SKILL.md"), "# Original\n").unwrap();
    let original_hash = crate::platform::skills::scan_skill_directory(
        &root.paths.skills_dir,
        &root.paths.skills_dir.join(first_id.to_string()),
        first_id,
    )
    .unwrap()
    .content_hash;
    let backup_list = serde_json::json!([{"skillId": first_id, "contentHash": original_hash}]);
    database.transaction(|transaction| {
        transaction.execute("UPDATE operations SET cleanup_status='failed',cursor_json=json_set(cursor_json,'$.backupList',json(?2)) WHERE operation_id=?1", rusqlite::params![request.operation_id.to_string(), backup_list.to_string()])?;
        Ok(())
    }).unwrap();
    assert_eq!(database.list_skill_cleanup_recoveries().unwrap().len(), 1);
    // 已取消的父批次仍须验证旧备份哈希；外部修改不能被清理重试吞掉。
    fs::write(backup_path.join("SKILL.md"), "# External edit\n").unwrap();
    let failed_cleanup = SkillRecoveryService::cleanup_updates(
        &database,
        &root.paths,
        SkillCleanupRequest {
            operation_id: Uuid::new_v4(),
            cleanup_operation_id: request.operation_id,
            confirm: true,
        },
    )
    .unwrap();
    assert_eq!(failed_cleanup.failed_count, 1);
    assert!(backup_path.exists());
    assert_eq!(database.list_skill_cleanup_recoveries().unwrap().len(), 1);
    fs::write(backup_path.join("SKILL.md"), "# Original\n").unwrap();
    let cleanup_request = SkillCleanupRequest {
        operation_id: Uuid::new_v4(),
        cleanup_operation_id: request.operation_id,
        confirm: true,
    };
    let cleanup =
        SkillRecoveryService::cleanup_updates(&database, &root.paths, cleanup_request.clone())
            .unwrap();
    assert_eq!(cleanup.removed_count, 1);
    assert_eq!(cleanup.failed_count, 0);
    assert!(!backup_path.exists());
    assert!(database.list_skill_cleanup_recoveries().unwrap().is_empty());
    let cleanup_replay =
        SkillRecoveryService::cleanup_updates(&database, &root.paths, cleanup_request).unwrap();
    assert_eq!(
        serde_json::to_value(cleanup_replay).unwrap(),
        serde_json::to_value(cleanup).unwrap()
    );
    for skill_id in [first_id, second_id] {
        assert_eq!(
            fs::read_to_string(
                root.paths
                    .skills_dir
                    .join(skill_id.to_string())
                    .join("SKILL.md")
            )
            .unwrap(),
            "# Original\n"
        );
    }
    drop(database);
    let database = Database::open(&root.paths).unwrap();
    let replay = SkillInstallService::update(&database, &root.paths, request)
        .await
        .unwrap();
    assert_eq!(
        serde_json::to_value(replay).unwrap(),
        serde_json::to_value(result).unwrap()
    );
    assert!(database.list_skill_update_recoveries().unwrap().is_empty());
}

#[test]
fn skill_update_cancel_and_publish_are_mutually_exclusive() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    for cancel_first in [true, false] {
        let request = SkillUpdateRequest {
            operation_id: Uuid::new_v4(),
            action: SkillUpdateAction::Apply,
            target_list: vec![SkillUpdateTarget {
                skill_id: Uuid::new_v4(),
                expected_revision: 0,
            }],
            confirm: true,
        };
        let hash = crate::repository::skill_request_hash(&request).unwrap();
        database.begin_skill_update(&request, &hash).unwrap();
        let plan = serde_json::json!({"version": 1});
        if cancel_first {
            database
                .request_operation_cancel(request.operation_id)
                .unwrap();
            assert!(matches!(
                database
                    .checkpoint_skill_update_plan(request.operation_id, &plan)
                    .unwrap_err()
                    .code,
                ErrorCode::Cancelled
            ));
            assert!(
                database
                    .read_skill_update_plan(request.operation_id)
                    .unwrap()
                    .is_none()
            );
        } else {
            database
                .checkpoint_skill_update_plan(request.operation_id, &plan)
                .unwrap();
            assert!(
                database
                    .request_operation_cancel(request.operation_id)
                    .is_err()
            );
            assert!(
                !database
                    .skill_update_cancel_requested(request.operation_id)
                    .unwrap()
            );
            database
                .mark_skill_install_recovery(
                    request.operation_id,
                    &CommandError::internal("interrupted"),
                )
                .unwrap();
            database.begin_skill_update(&request, &hash).unwrap();
            assert!(
                !database
                    .operation_status(request.operation_id)
                    .unwrap()
                    .cancellable
            );
            assert!(
                database
                    .finish_skill_update(
                        &request,
                        &hash,
                        &SkillUpdateResult {
                            operation_id: request.operation_id,
                            action: request.action,
                            item_list: vec![]
                        }
                    )
                    .is_err()
            );
        }
    }
}

#[test]
fn skill_update_late_cancel_keeps_all_finished_results_completed() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let request = SkillUpdateRequest {
        operation_id: Uuid::new_v4(),
        action: SkillUpdateAction::Check,
        target_list: vec![SkillUpdateTarget {
            skill_id: Uuid::new_v4(),
            expected_revision: 0,
        }],
        confirm: true,
    };
    let hash = crate::repository::skill_request_hash(&request).unwrap();
    database.begin_skill_update(&request, &hash).unwrap();
    database
        .request_operation_cancel(request.operation_id)
        .unwrap();
    let item = SkillUpdateItem {
        skill_id: request.target_list[0].skill_id,
        status: "up_to_date".into(),
        current_version: Some("old".into()),
        latest_version: Some("old".into()),
        error_code: None,
    };
    database
        .record_skill_update_item(request.operation_id, &item)
        .unwrap();
    database
        .finish_skill_update(
            &request,
            &hash,
            &SkillUpdateResult {
                operation_id: request.operation_id,
                action: request.action,
                item_list: vec![item],
            },
        )
        .unwrap();
    let status = database.operation_status(request.operation_id).unwrap();
    assert!(matches!(status.status, OperationStatus::Completed));
    assert!(!status.cancellable);
    assert_eq!(status.progress_current, 1);
}
