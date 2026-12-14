use super::*;
use crate::application::session_index_service::SessionIndexService;
use crate::domain::operation::OperationStatus;

#[test]
fn session_index_status_reads_exact_receipt_and_latest_without_touching_source() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let path = root.paths.sessions_dir.join("status.jsonl");
    fs::write(
        &path,
        b"{\"sessionId\":\"s1\",\"type\":\"user\",\"content\":\"hello\"}\n",
    )
    .unwrap();
    let id = Uuid::new_v4();
    let result =
        SessionIndexService::index_jsonl(&database, &ToolId::Codex, "status.jsonl", &path, id)
            .unwrap();
    fs::remove_file(&path).unwrap();
    let changes = database.connection.lock().unwrap().total_changes();
    let view = SessionIndexService::status(&database, id).unwrap();
    assert_eq!(view.request.operation_id, id);
    assert_eq!(view.request.relative_path, "status.jsonl");
    assert_eq!(view.request.tool_id, ToolId::Codex);
    assert!(matches!(view.status.status, OperationStatus::Completed));
    assert_eq!(
        serde_json::to_value(view.result.unwrap()).unwrap(),
        serde_json::to_value(result).unwrap()
    );
    assert_eq!(
        SessionIndexService::latest(&database, &ToolId::Codex, "status.jsonl")
            .unwrap()
            .unwrap()
            .request
            .operation_id,
        id
    );
    assert!(
        SessionIndexService::latest(&database, &ToolId::ClaudeCode, "status.jsonl")
            .unwrap()
            .is_none()
    );
    assert_eq!(database.connection.lock().unwrap().total_changes(), changes);
}

#[test]
fn session_index_latest_uses_registration_order_even_when_clock_moves_backwards() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let first = Uuid::new_v4();
    let second = Uuid::new_v4();
    database
        .begin_session_index(first, "order.jsonl", &ToolId::Codex)
        .unwrap();
    database
        .fail_session_index(first, "order.jsonl", &CommandError::invalid("中断夹具"))
        .unwrap();
    database
        .begin_session_index(second, "order.jsonl", &ToolId::Codex)
        .unwrap();
    database
        .transaction(|transaction| {
            transaction.execute(
                "UPDATE operations SET created_at=CASE WHEN operation_id=?1 THEN 999999 ELSE 0 END",
                [first.to_string()],
            )?;
            Ok(())
        })
        .unwrap();
    let view = SessionIndexService::latest(&database, &ToolId::Codex, "order.jsonl")
        .unwrap()
        .unwrap();
    assert_eq!(view.request.operation_id, second);
    assert!(view.result.is_none());
    assert!(matches!(view.status.status, OperationStatus::Running));
}

#[test]
fn session_index_status_rejects_other_kind_owner_and_invalid_source() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    assert!(matches!(
        SessionIndexService::status(&database, Uuid::nil())
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    ));
    assert!(matches!(
        SessionIndexService::status(&database, Uuid::new_v4())
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    ));
    for (kind, owner) in [("quota", "session"), ("session_index", "provider")] {
        let id = Uuid::new_v4();
        database
            .begin_session_index(id, "owner.jsonl", &ToolId::Codex)
            .unwrap();
        database
            .transaction(|transaction| {
                transaction.execute(
                    "UPDATE operations SET operation_kind=?1,owner_kind=?2 WHERE operation_id=?3",
                    rusqlite::params![kind, owner, id.to_string()],
                )?;
                Ok(())
            })
            .unwrap();
        assert!(matches!(
            SessionIndexService::status(&database, id).unwrap_err().code,
            ErrorCode::NotFound
        ));
    }
    for path in ["", "../outside", "C:/outside", "/outside", "line\nfeed"] {
        assert!(matches!(
            SessionIndexService::latest(&database, &ToolId::Codex, path)
                .unwrap_err()
                .code,
            ErrorCode::InvalidInput
        ));
    }
}

#[test]
fn session_file_listing_rejects_negative_size_and_offset_instead_of_silent_zero() {
    for (file_size, byte_offset) in [(-1_i64, 0_i64), (0_i64, -1_i64)] {
        let root = TestRoot::new();
        let database = Database::open(&root.paths).unwrap();
        let connection = database.connection.lock().unwrap();
        connection
            .execute_batch("PRAGMA ignore_check_constraints = ON")
            .unwrap();
        connection
            .execute(
                "INSERT INTO session_files(file_path,tool_id,file_size,byte_offset,index_status) VALUES(?1,'codex',?2,?3,'pending')",
                rusqlite::params![format!("corrupt-{file_size}-{byte_offset}.jsonl"), file_size, byte_offset],
            )
            .unwrap();
        drop(connection);
        assert!(database.list_session_file_records().is_err());
    }
}

#[test]
fn session_file_cursor_rejects_negative_size_and_offset_instead_of_silent_zero() {
    for (file_size, byte_offset) in [(-1_i64, 0_i64), (0_i64, -1_i64)] {
        let root = TestRoot::new();
        let database = Database::open(&root.paths).unwrap();
        let connection = database.connection.lock().unwrap();
        connection
            .execute_batch("PRAGMA ignore_check_constraints = ON")
            .unwrap();
        let file_path = format!("cursor-corrupt-{file_size}-{byte_offset}.jsonl");
        connection
            .execute(
                "INSERT INTO session_files(file_path,tool_id,file_size,byte_offset,index_status) VALUES(?1,'codex',?2,?3,'pending')",
                rusqlite::params![file_path, file_size, byte_offset],
            )
            .unwrap();
        drop(connection);
        assert!(database.session_file_cursor(&file_path).is_err());
    }
}

#[test]
fn session_index_status_rejects_corrupt_cursor_mismatched_result_and_missing_receipt() {
    for patch in [
        "json_set(cursor_json,'$.unexpected',1)",
        "json_set(cursor_json,'$.result',json('{\"operationId\":\"11111111-1111-4111-8111-111111111111\",\"filePath\":\"bad.jsonl\",\"status\":\"pending\",\"indexedMessageCount\":0,\"byteOffset\":0,\"hasMore\":true,\"errorOffset\":null}'))",
        "json_remove(cursor_json,'$.filePath')",
    ] {
        let root = TestRoot::new();
        let database = Database::open(&root.paths).unwrap();
        let id = Uuid::new_v4();
        database
            .begin_session_index(id, "bad.jsonl", &ToolId::Codex)
            .unwrap();
        database
            .transaction(|transaction| {
                transaction.execute(
                    &format!("UPDATE operations SET cursor_json={patch} WHERE operation_id=?1"),
                    [id.to_string()],
                )?;
                Ok(())
            })
            .unwrap();
        assert!(SessionIndexService::status(&database, id).is_err());
    }
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let id = Uuid::new_v4();
    database
        .begin_session_index(id, "bad.jsonl", &ToolId::Codex)
        .unwrap();
    database
        .transaction(|transaction| {
            transaction.execute(
                "UPDATE operations SET status='completed' WHERE operation_id=?1",
                [id.to_string()],
            )?;
            Ok(())
        })
        .unwrap();
    assert!(SessionIndexService::status(&database, id).is_err());
}

#[test]
fn session_index_status_keeps_parse_prefix_result_and_cancel_without_success_receipt() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let path = root.paths.sessions_dir.join("bad.jsonl");
    fs::write(
        &path,
        b"{\"sessionId\":\"s1\",\"type\":\"user\",\"content\":\"valid\"}\ninvalid\n",
    )
    .unwrap();
    let id = Uuid::new_v4();
    assert!(
        SessionIndexService::index_jsonl(&database, &ToolId::Codex, "bad.jsonl", &path, id)
            .is_err()
    );
    let view = SessionIndexService::status(&database, id).unwrap();
    assert!(matches!(view.status.status, OperationStatus::Failed));
    let result = view.result.unwrap();
    assert_eq!(result.indexed_message_count, 1);
    assert_eq!(result.error_offset, Some(result.byte_offset));
    let cancel_id = Uuid::new_v4();
    database
        .begin_session_index(cancel_id, "cancel.jsonl", &ToolId::Codex)
        .unwrap();
    database.request_operation_cancel(cancel_id).unwrap();
    database
        .fail_session_index(
            cancel_id,
            "cancel.jsonl",
            &CommandError::new(ErrorCode::Cancelled, "取消夹具"),
        )
        .unwrap();
    let view = SessionIndexService::status(&database, cancel_id).unwrap();
    assert!(matches!(view.status.status, OperationStatus::Cancelled));
    assert!(view.result.is_none());
}

#[test]
fn session_index_status_reads_interrupted_original_after_reopen_without_resuming() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let id = Uuid::new_v4();
    database
        .begin_session_index(id, "interrupted.jsonl", &ToolId::Codex)
        .unwrap();
    drop(database);
    let reopened = Database::open(&root.paths).unwrap();
    let view = SessionIndexService::status(&reopened, id).unwrap();
    assert!(matches!(view.status.status, OperationStatus::Failed));
    assert!(view.result.is_none());
    assert!(matches!(view.status.error_code, Some(ErrorCode::Cancelled)));
    assert_eq!(
        SessionIndexService::latest(&reopened, &ToolId::Codex, "interrupted.jsonl")
            .unwrap()
            .unwrap()
            .request
            .operation_id,
        id
    );
}

#[test]
fn session_index_status_serializes_active_source_and_retries_only_failed_original() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let first = Uuid::new_v4();
    database
        .begin_session_index(first, "busy.jsonl", &ToolId::Codex)
        .unwrap();
    for (id, tool) in [
        (first, ToolId::Codex),
        (Uuid::new_v4(), ToolId::Codex),
        (Uuid::new_v4(), ToolId::ClaudeCode),
    ] {
        assert!(matches!(
            database
                .begin_session_index(id, "busy.jsonl", &tool)
                .unwrap_err()
                .code,
            ErrorCode::LockBusy
        ));
    }
    database
        .fail_session_index(first, "busy.jsonl", &CommandError::invalid("中断夹具"))
        .unwrap();
    assert!(
        database
            .begin_session_index(first, "busy.jsonl", &ToolId::Codex)
            .unwrap()
            .is_none()
    );
    let view = SessionIndexService::status(&database, first).unwrap();
    assert!(matches!(view.status.status, OperationStatus::Running));
    assert!(view.status.error_code.is_none());
    assert!(view.result.is_none());
}

#[test]
fn session_index_latest_does_not_hide_old_active_task_behind_newer_terminal_receipt() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let first = Uuid::new_v4();
    let second = Uuid::new_v4();
    database
        .begin_session_index(first, "legacy.jsonl", &ToolId::Codex)
        .unwrap();
    database
        .fail_session_index(first, "legacy.jsonl", &CommandError::invalid("中断夹具"))
        .unwrap();
    database
        .begin_session_index(second, "legacy.jsonl", &ToolId::Codex)
        .unwrap();
    database
        .fail_session_index(second, "legacy.jsonl", &CommandError::invalid("中断夹具"))
        .unwrap();
    // 模拟旧版本遗留了多条同来源活动记录的数据库。
    database.transaction(|transaction| {
        transaction.execute("UPDATE operations SET status='running',phase='indexing',cancellable=1 WHERE operation_id=?1", [first.to_string()])?;
        Ok(())
    }).unwrap();
    assert_eq!(
        SessionIndexService::latest(&database, &ToolId::Codex, "legacy.jsonl")
            .unwrap()
            .unwrap()
            .request
            .operation_id,
        first
    );
}

#[test]
fn session_index_status_missing_completed_receipt_cannot_restart() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let id = Uuid::new_v4();
    database
        .begin_session_index(id, "missing.jsonl", &ToolId::Codex)
        .unwrap();
    database
        .transaction(|transaction| {
            transaction.execute(
                "UPDATE operations SET status='completed' WHERE operation_id=?1",
                [id.to_string()],
            )?;
            Ok(())
        })
        .unwrap();
    assert!(
        database
            .begin_session_index(id, "missing.jsonl", &ToolId::Codex)
            .is_err()
    );
    assert!(SessionIndexService::status(&database, id).is_err());
}
