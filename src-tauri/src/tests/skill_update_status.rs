use super::*;
use crate::domain::skill::SkillUpdateResult;

#[test]
fn skill_update_history_keyset_survives_equal_times_new_insert_and_restart() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let mut id_list = Vec::new();
    for _ in 0..5 {
        let request = begin_batch(&database, SkillUpdateAction::Check);
        complete_batch(&database, &request);
        id_list.push(request.operation_id);
    }
    database.transaction(|connection| {
        connection.execute("UPDATE operations SET created_at=100,updated_at=200 WHERE operation_kind='skill_install'", [])?;
        Ok(())
    }).unwrap();
    id_list.sort_by(|left, right| right.to_string().cmp(&left.to_string()));
    let query = crate::domain::skill::SkillUpdateListQuery {
        cursor: None,
        limit: 2,
        pending_only: false,
    };
    let first = SkillRecoveryService::update_history(&database, query.clone()).unwrap();
    assert_eq!(
        first
            .items
            .iter()
            .map(|item| item.task.operation.operation_id)
            .collect::<Vec<_>>(),
        id_list[..2]
    );
    assert!(first.has_more);
    let inserted = begin_batch(&database, SkillUpdateAction::Check);
    complete_batch(&database, &inserted);
    drop(database);
    let database = Database::open(&root.paths).unwrap();
    let mut cursor = first.next_cursor;
    let mut found_list = id_list[..2].to_vec();
    while let Some(value) = cursor {
        let page = SkillRecoveryService::update_history(
            &database,
            crate::domain::skill::SkillUpdateListQuery {
                cursor: Some(Uuid::parse_str(&value).unwrap()),
                ..query.clone()
            },
        )
        .unwrap();
        found_list.extend(
            page.items
                .iter()
                .map(|item| item.task.operation.operation_id),
        );
        cursor = page.next_cursor;
    }
    assert_eq!(found_list, id_list);
    let refreshed = SkillRecoveryService::update_history(&database, query).unwrap();
    assert_eq!(
        refreshed.items[0].task.operation.operation_id,
        inserted.operation_id
    );
}

#[test]
fn skill_update_history_pending_cursor_can_finish_and_failed_checks_remain_in_all() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let first = begin_batch(&database, SkillUpdateAction::Check);
    let second = begin_batch(&database, SkillUpdateAction::Apply);
    database
        .transaction(|connection| {
            connection.execute(
                "UPDATE operations SET created_at=100 WHERE operation_id=?1",
                [first.operation_id.to_string()],
            )?;
            connection.execute(
                "UPDATE operations SET created_at=200 WHERE operation_id=?1",
                [second.operation_id.to_string()],
            )?;
            Ok(())
        })
        .unwrap();
    let query = crate::domain::skill::SkillUpdateListQuery {
        cursor: None,
        limit: 1,
        pending_only: true,
    };
    let page = SkillRecoveryService::update_history(&database, query.clone()).unwrap();
    assert_eq!(
        page.items[0].task.operation.operation_id,
        second.operation_id
    );
    complete_batch(&database, &second);
    let page = SkillRecoveryService::update_history(
        &database,
        crate::domain::skill::SkillUpdateListQuery {
            cursor: Some(second.operation_id),
            ..query
        },
    )
    .unwrap();
    assert_eq!(
        page.items[0].task.operation.operation_id,
        first.operation_id
    );
    drop(database);
    let database = Database::open(&root.paths).unwrap();
    let pending = SkillRecoveryService::update_history(
        &database,
        crate::domain::skill::SkillUpdateListQuery {
            cursor: None,
            limit: 20,
            pending_only: true,
        },
    )
    .unwrap();
    assert!(pending.items.is_empty());
    let all = SkillRecoveryService::update_history(
        &database,
        crate::domain::skill::SkillUpdateListQuery {
            cursor: None,
            limit: 20,
            pending_only: false,
        },
    )
    .unwrap();
    assert_eq!(all.items.len(), 2);
    assert!(matches!(
        all.items[1].task.operation.status,
        crate::domain::operation::OperationStatus::Failed
    ));
}

#[test]
fn skill_update_history_rejects_bad_limits_cursor_and_damaged_records() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    for limit in [0, 51, usize::MAX] {
        assert!(
            SkillRecoveryService::update_history(
                &database,
                crate::domain::skill::SkillUpdateListQuery {
                    cursor: None,
                    limit,
                    pending_only: false
                }
            )
            .is_err()
        );
    }
    for cursor in [Uuid::nil(), Uuid::new_v4()] {
        assert!(
            SkillRecoveryService::update_history(
                &database,
                crate::domain::skill::SkillUpdateListQuery {
                    cursor: Some(cursor),
                    limit: 20,
                    pending_only: false
                }
            )
            .is_err()
        );
    }
    for mutation in [
        "json_set(cursor_json,'$.requestHash','corrupt')",
        "json_remove(cursor_json,'$.action')",
        "json_set(cursor_json,'$.action','unknown')",
    ] {
        let root = TestRoot::new();
        let database = Database::open(&root.paths).unwrap();
        let request = begin_batch(&database, SkillUpdateAction::Check);
        database
            .transaction(|connection| {
                connection.execute(
                    &format!("UPDATE operations SET cursor_json={mutation} WHERE operation_id=?1"),
                    [request.operation_id.to_string()],
                )?;
                Ok(())
            })
            .unwrap();
        assert!(
            SkillRecoveryService::update_history(
                &database,
                crate::domain::skill::SkillUpdateListQuery {
                    cursor: None,
                    limit: 20,
                    pending_only: false
                }
            )
            .is_err(),
            "{mutation}"
        );
    }
}

#[test]
fn skill_update_history_excludes_other_owners_and_supports_legacy_receipt() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let legacy = begin_batch(&database, SkillUpdateAction::Check);
    complete_batch(&database, &legacy);
    let foreign = begin_batch(&database, SkillUpdateAction::Check);
    let single = begin_batch(&database, SkillUpdateAction::Check);
    let cleanup = begin_batch(&database, SkillUpdateAction::Apply);
    database.transaction(|connection| {
        connection.execute("UPDATE operations SET cursor_json=json_remove(cursor_json,'$.targetList','$.action') WHERE operation_id=?1",[legacy.operation_id.to_string()])?;
        connection.execute("UPDATE operations SET owner_kind='tool',owner_id=?2 WHERE operation_id=?1",rusqlite::params![foreign.operation_id.to_string(),Uuid::new_v4().to_string()])?;
        connection.execute("UPDATE operations SET cursor_json=json('{\"requestHash\":\"single\",\"skillId\":\"x\"}') WHERE operation_id=?1",[single.operation_id.to_string()])?;
        connection.execute("UPDATE operations SET cursor_json=json('{\"requestHash\":\"cleanup\",\"cleanupOperationId\":\"x\"}') WHERE operation_id=?1",[cleanup.operation_id.to_string()])?;
        Ok(())
    }).unwrap();
    let page = SkillRecoveryService::update_history(
        &database,
        crate::domain::skill::SkillUpdateListQuery {
            cursor: None,
            limit: 20,
            pending_only: false,
        },
    )
    .unwrap();
    assert_eq!(page.items.len(), 1);
    assert_eq!(
        page.items[0].task.operation.operation_id,
        legacy.operation_id
    );
    assert!(page.items[0].task.target_list.is_none());
    assert!(!page.items[0].task.can_resume);
    for cursor in [
        foreign.operation_id,
        single.operation_id,
        cleanup.operation_id,
    ] {
        assert!(
            SkillRecoveryService::update_history(
                &database,
                crate::domain::skill::SkillUpdateListQuery {
                    cursor: Some(cursor),
                    limit: 20,
                    pending_only: false
                }
            )
            .is_err()
        );
    }
}

#[test]
fn skill_update_status_interrupted_check_is_failed_without_automatic_replay() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let request = begin_batch(&database, SkillUpdateAction::Check);
    drop(database);
    let database = Database::open(&root.paths).unwrap();
    let view = SkillRecoveryService::update_status(&database, request.operation_id).unwrap();
    assert!(matches!(
        view.operation.status,
        crate::domain::operation::OperationStatus::Failed
    ));
    assert!(!view.can_resume);
    assert!(!view.operation.cancellable);
    assert!(view.item_list.is_empty());
}

fn begin_batch(database: &Database, action: SkillUpdateAction) -> SkillUpdateRequest {
    let request = SkillUpdateRequest {
        operation_id: Uuid::new_v4(),
        action,
        confirm: true,
        target_list: vec![SkillUpdateTarget {
            skill_id: Uuid::new_v4(),
            expected_revision: 4,
        }],
    };
    database
        .begin_skill_update(
            &request,
            &crate::repository::skill_request_hash(&request).unwrap(),
        )
        .unwrap();
    request
}

fn complete_batch(database: &Database, request: &SkillUpdateRequest) {
    let item = SkillUpdateItem {
        skill_id: request.target_list[0].skill_id,
        status: "up_to_date".into(),
        current_version: Some("before".into()),
        latest_version: Some("before".into()),
        error_code: None,
    };
    database
        .record_skill_update_item(request.operation_id, &item)
        .unwrap();
    database
        .finish_skill_update(
            request,
            &crate::repository::skill_request_hash(request).unwrap(),
            &SkillUpdateResult {
                operation_id: request.operation_id,
                action: request.action,
                item_list: vec![item],
            },
        )
        .unwrap();
}

#[test]
fn skill_update_status_reopens_running_and_completed_without_replaying_work() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let request = begin_batch(&database, SkillUpdateAction::Check);
    let view = SkillRecoveryService::update_status(&database, request.operation_id).unwrap();
    assert!(view.item_list.is_empty());
    assert_eq!(view.target_list.unwrap()[0].expected_revision, 4);
    assert!(!view.can_resume);
    complete_batch(&database, &request);
    drop(database);
    let database = Database::open(&root.paths).unwrap();
    for _ in 0..2 {
        let view = SkillRecoveryService::update_status(&database, request.operation_id).unwrap();
        assert!(matches!(
            view.operation.status,
            crate::domain::operation::OperationStatus::Completed
        ));
        assert_eq!(view.item_list.len(), 1);
        assert_eq!(
            view.target_list.unwrap()[0].skill_id,
            request.target_list[0].skill_id
        );
    }
}

#[test]
fn skill_update_status_exposes_only_verified_original_apply_recovery() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let apply = begin_batch(&database, SkillUpdateAction::Apply);
    let check = begin_batch(&database, SkillUpdateAction::Check);
    database
        .mark_skill_install_recovery(apply.operation_id, &CommandError::internal("interrupted"))
        .unwrap();
    database
        .mark_skill_install_recovery(check.operation_id, &CommandError::internal("interrupted"))
        .unwrap();
    assert!(
        SkillRecoveryService::update_status(&database, apply.operation_id)
            .unwrap()
            .can_resume
    );
    assert!(
        !SkillRecoveryService::update_status(&database, check.operation_id)
            .unwrap()
            .can_resume
    );
    // 修改原目标但不更新请求摘要不能获得恢复授权。
    database.transaction(|transaction| { transaction.execute("UPDATE operations SET cursor_json=json_set(cursor_json,'$.targetList[0].expectedRevision',5) WHERE operation_id=?1", [apply.operation_id.to_string()])?; Ok(()) }).unwrap();
    assert!(SkillRecoveryService::update_status(&database, apply.operation_id).is_err());
}

#[test]
fn skill_update_status_legacy_receipt_is_read_only_without_invented_revision() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let request = begin_batch(&database, SkillUpdateAction::Apply);
    complete_batch(&database, &request);
    database.transaction(|transaction| { transaction.execute("UPDATE operations SET cursor_json=json_remove(cursor_json,'$.targetList','$.action') WHERE operation_id=?1", [request.operation_id.to_string()])?; Ok(()) }).unwrap();
    let view = SkillRecoveryService::update_status(&database, request.operation_id).unwrap();
    assert!(view.target_list.is_none());
    assert!(!view.can_resume);
    assert_eq!(view.item_list.len(), 1);
}

#[test]
fn skill_update_status_rejects_missing_identity_owner_and_non_batch_cursor() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    assert!(SkillRecoveryService::update_status(&database, Uuid::nil()).is_err());
    assert!(SkillRecoveryService::update_status(&database, Uuid::new_v4()).is_err());
    for mutation in [
        "owner_kind='skill'",
        "owner_id='00000000-0000-0000-0000-000000000001'",
        "operation_kind='cli'",
        "cursor_json='{}'",
    ] {
        let request = begin_batch(&database, SkillUpdateAction::Check);
        database
            .transaction(|transaction| {
                transaction.execute(
                    &format!("UPDATE operations SET {mutation} WHERE operation_id=?1"),
                    [request.operation_id.to_string()],
                )?;
                Ok(())
            })
            .unwrap();
        assert!(
            SkillRecoveryService::update_status(&database, request.operation_id).is_err(),
            "{mutation}"
        );
    }
}

#[test]
fn skill_update_status_rejects_corrupt_checkpoint_and_terminal_receipt() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    for mutation in [
        "json_set(cursor_json,'$.result.operationId','00000000-0000-0000-0000-000000000001')",
        "json_set(cursor_json,'$.result.action','apply')",
        "json_set(cursor_json,'$.result.itemList[0].status','updated')",
        "json_set(cursor_json,'$.result.itemList[0].skillId','00000000-0000-0000-0000-000000000001')",
        "json_set(cursor_json,'$.result.itemList',json('[]'))",
        "json_set(cursor_json,'$.result.itemList[1]',json_extract(cursor_json,'$.result.itemList[0]'))",
        "json_remove(cursor_json,'$.result')",
    ] {
        let request = begin_batch(&database, SkillUpdateAction::Check);
        complete_batch(&database, &request);
        database
            .transaction(|transaction| {
                transaction.execute(
                    &format!("UPDATE operations SET cursor_json={mutation} WHERE operation_id=?1"),
                    [request.operation_id.to_string()],
                )?;
                Ok(())
            })
            .unwrap();
        assert!(
            SkillRecoveryService::update_status(&database, request.operation_id).is_err(),
            "{mutation}"
        );
    }
}

#[test]
fn skill_update_status_retains_cancelled_items_without_fabricating_progress() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let request = begin_batch(&database, SkillUpdateAction::Apply);
    let item = SkillUpdateItem {
        skill_id: request.target_list[0].skill_id,
        status: "cancelled".into(),
        current_version: None,
        latest_version: None,
        error_code: Some("cancelled".into()),
    };
    database
        .finish_skill_update(
            &request,
            &crate::repository::skill_request_hash(&request).unwrap(),
            &SkillUpdateResult {
                operation_id: request.operation_id,
                action: request.action,
                item_list: vec![item],
            },
        )
        .unwrap();
    let view = SkillRecoveryService::update_status(&database, request.operation_id).unwrap();
    assert!(matches!(
        view.operation.status,
        crate::domain::operation::OperationStatus::Cancelled
    ));
    assert_eq!(view.operation.progress_current, 0);
    assert_eq!(view.item_list[0].status, "cancelled");
    assert!(!view.can_resume);
}
