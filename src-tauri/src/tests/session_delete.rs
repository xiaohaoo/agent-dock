use super::*;

fn setup() -> (TestRoot, Database, Vec<Uuid>) {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let id_list = vec![Uuid::new_v4(), Uuid::new_v4()];
    database.transaction(|transaction| {
        transaction.execute("INSERT INTO session_files(file_path,tool_id,file_size,byte_offset,index_status) VALUES('codex/shared.jsonl','codex',100,100,'indexed')", [])?;
        for id in &id_list {
            transaction.execute("INSERT INTO sessions(id,tool_id,source_session_id,source_path,title,updated_at) VALUES(?1,'codex',?1,'codex/shared.jsonl','删除夹具',1)", [id.to_string()])?;
            transaction.execute("INSERT INTO session_messages(id,session_id,sequence,message_type,content) VALUES(?1,?2,0,'text','正文')", rusqlite::params![Uuid::new_v4().to_string(), id.to_string()])?;
        }
        transaction.execute("INSERT INTO request_logs(attempt_id,request_id,tool_id,data_source,is_final_attempt,is_success,created_at) VALUES(?1,'keep-usage','codex','codex_session',1,1,1)", [Uuid::new_v4().to_string()])?;
        Ok(())
    }).unwrap();
    (root, database, id_list)
}

fn request(
    database: &Database,
    id_list: Vec<Uuid>,
    scope: SessionDeleteScope,
) -> SessionDeleteRequest {
    let preview = SessionService::preview_delete(
        database,
        &SessionDeletePreviewRequest {
            session_id_list: id_list.clone(),
            index_scope: scope.clone(),
        },
    )
    .unwrap();
    SessionDeleteRequest {
        operation_id: Uuid::new_v4(),
        session_id_list: id_list,
        index_scope: scope,
        expected_scope_sha256: preview.scope_sha256,
        confirm: true,
    }
}

#[test]
fn session_delete_receipt_binds_canonical_request_and_replays_without_deleting_rescanned_data() {
    let (_root, database, id_list) = setup();
    let mut original = request(
        &database,
        id_list.clone(),
        SessionDeleteScope::IndexedSessions,
    );
    SessionService::delete(&database, &original).unwrap();
    let changes = database.connection.lock().unwrap().total_changes();
    let view = SessionService::delete_status(&database, original.operation_id).unwrap();
    assert_eq!(view.result.deleted_count, 2);
    assert_eq!(view.preview.unwrap().message_count, 2);
    let mut sorted = id_list.clone();
    sorted.sort_unstable();
    assert_eq!(view.request.unwrap().session_id_list, sorted);
    assert_eq!(database.connection.lock().unwrap().total_changes(), changes);
    database.transaction(|transaction| {
        transaction.execute("INSERT INTO sessions(id,tool_id,source_session_id,source_path,updated_at) VALUES(?1,'codex',?1,'codex/shared.jsonl',2)", [id_list[0].to_string()])?;
        Ok(())
    }).unwrap();
    original.session_id_list.reverse();
    original.expected_scope_sha256.make_ascii_uppercase();
    SessionService::delete(&database, &original).unwrap();
    assert!(SessionService::get(&database, id_list[0]).is_ok());
}

#[test]
fn session_delete_reused_operation_rejects_changed_selection_scope_hash_and_owner() {
    let (_root, database, id_list) = setup();
    let original = request(
        &database,
        vec![id_list[0]],
        SessionDeleteScope::IndexedSessions,
    );
    SessionService::delete(&database, &original).unwrap();
    for mut changed in [original.clone(), original.clone(), original.clone()]
        .into_iter()
        .enumerate()
    {
        match changed.0 {
            0 => changed.1.session_id_list = vec![id_list[1]],
            1 => changed.1.index_scope = SessionDeleteScope::SourceFiles,
            _ => changed.1.expected_scope_sha256 = "a".repeat(64),
        }
        assert!(matches!(
            SessionService::delete(&database, &changed.1)
                .unwrap_err()
                .code,
            ErrorCode::OperationIdConflict
        ));
    }
    assert!(SessionService::get(&database, id_list[1]).is_ok());
    database
        .transaction(|transaction| {
            transaction.execute(
                "UPDATE operations SET owner_kind='app' WHERE operation_id=?1",
                [original.operation_id.to_string()],
            )?;
            Ok(())
        })
        .unwrap();
    assert!(SessionService::delete_status(&database, original.operation_id).is_err());
    assert!(SessionService::delete(&database, &original).is_err());
}

#[test]
fn session_delete_legacy_result_is_read_only_and_cannot_authorize_reexecution() {
    let (_root, database, id_list) = setup();
    let original = request(
        &database,
        vec![id_list[0]],
        SessionDeleteScope::IndexedSessions,
    );
    SessionService::delete(&database, &original).unwrap();
    database.transaction(|transaction| { transaction.execute("UPDATE operations SET cursor_json=json_object('result',json_extract(cursor_json,'$.result')) WHERE operation_id=?1", [original.operation_id.to_string()])?; Ok(()) }).unwrap();
    let view = SessionService::delete_status(&database, original.operation_id).unwrap();
    assert!(view.request.is_none());
    assert!(view.preview.is_none());
    assert_eq!(view.result.deleted_count, 1);
    assert!(matches!(
        SessionService::delete(&database, &original)
            .unwrap_err()
            .code,
        ErrorCode::OperationIdConflict
    ));
}

#[test]
fn session_delete_scope_change_and_receipt_commit_failure_rollback_all_index_changes() {
    let (_root, database, id_list) = setup();
    let original = request(&database, vec![id_list[0]], SessionDeleteScope::SourceFiles);
    database.transaction(|transaction| { transaction.execute("INSERT INTO session_messages(id,session_id,sequence,message_type,content) VALUES(?1,?2,1,'text','并发新增')", rusqlite::params![Uuid::new_v4().to_string(),id_list[1].to_string()])?; Ok(()) }).unwrap();
    assert!(matches!(
        SessionService::delete(&database, &original)
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    ));
    let current = request(&database, vec![id_list[0]], SessionDeleteScope::SourceFiles);
    database.connection.lock().unwrap().execute_batch("CREATE TRIGGER reject_delete_receipt BEFORE UPDATE OF cursor_json ON operations WHEN NEW.operation_kind='session_delete' BEGIN SELECT RAISE(ABORT,'fixture'); END;").unwrap();
    assert!(SessionService::delete(&database, &current).is_err());
    for id in &id_list {
        assert!(SessionService::get(&database, *id).is_ok());
    }
    assert_eq!(
        database
            .session_file_cursor("codex/shared.jsonl")
            .unwrap()
            .unwrap()
            .2,
        100
    );
    assert!(matches!(
        SessionService::delete_status(&database, current.operation_id)
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    ));
    database
        .connection
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER reject_delete_receipt")
        .unwrap();
    SessionService::delete(&database, &current).unwrap();
    assert_eq!(
        SessionService::delete_status(&database, current.operation_id)
            .unwrap()
            .result
            .deleted_count,
        2
    );
    assert_eq!(
        database
            .session_file_cursor("codex/shared.jsonl")
            .unwrap()
            .unwrap()
            .2,
        0
    );
    let count: i64 = database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM request_logs WHERE request_id='keep-usage'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(count, 1);
}

#[test]
fn session_delete_rejects_duplicates_invalid_ids_and_empty_actual_scope_without_writes() {
    let (_root, database, id_list) = setup();
    let mut original = request(
        &database,
        vec![id_list[0]],
        SessionDeleteScope::IndexedSessions,
    );
    original.session_id_list.push(id_list[0]);
    assert!(original.validate().is_err());
    assert!(
        SessionService::preview_delete(
            &database,
            &SessionDeletePreviewRequest {
                session_id_list: original.session_id_list.clone(),
                index_scope: original.index_scope.clone()
            }
        )
        .is_err()
    );
    assert!(SessionService::delete_status(&database, Uuid::nil()).is_err());
    let missing = request(
        &database,
        vec![Uuid::new_v4()],
        SessionDeleteScope::IndexedSessions,
    );
    assert!(matches!(
        SessionService::delete(&database, &missing)
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    ));
    assert!(matches!(
        SessionService::delete_status(&database, missing.operation_id)
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    ));
}

#[test]
fn session_delete_status_survives_reopen_and_rejects_corrupt_receipt_without_reexecution() {
    let (root, database, id_list) = setup();
    let original = request(
        &database,
        vec![id_list[0]],
        SessionDeleteScope::IndexedSessions,
    );
    SessionService::delete(&database, &original).unwrap();
    drop(database);
    let reopened = Database::open(&root.paths).unwrap();
    assert_eq!(
        SessionService::delete_status(&reopened, original.operation_id)
            .unwrap()
            .result
            .deleted_count,
        1
    );
    let original_cursor: String = reopened
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT cursor_json FROM operations WHERE operation_id=?1",
            [original.operation_id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    for patch in [
        "json_set(cursor_json,'$.version',2)",
        "json_set(cursor_json,'$.result.deletedCount',9)",
        "json_remove(cursor_json,'$.request')",
        "json_set(cursor_json,'$.preview.sourceFileCount',2)",
        "json_set(cursor_json,'$.preview.sourcePathList[0]','')",
    ] {
        reopened
            .transaction(|transaction| {
                transaction.execute(
                    "UPDATE operations SET cursor_json=?2 WHERE operation_id=?1",
                    rusqlite::params![original.operation_id.to_string(), original_cursor],
                )?;
                transaction.execute(
                    &format!("UPDATE operations SET cursor_json={patch} WHERE operation_id=?1"),
                    [original.operation_id.to_string()],
                )?;
                Ok(())
            })
            .unwrap();
        assert!(SessionService::delete_status(&reopened, original.operation_id).is_err());
        assert!(SessionService::delete(&reopened, &original).is_err());
    }
    assert!(SessionService::get(&reopened, id_list[1]).is_ok());
}

#[test]
fn session_delete_rejects_corrupt_source_before_any_index_write() {
    let (_root, database, id_list) = setup();
    let original = request(
        &database,
        vec![id_list[0]],
        SessionDeleteScope::IndexedSessions,
    );
    for source_path in [
        String::new(),
        format!("bad{}source", char::from(127)),
        "x".repeat(4097),
    ] {
        database
            .transaction(|transaction| {
                transaction.execute(
                    "UPDATE sessions SET source_path=?2 WHERE id=?1",
                    rusqlite::params![id_list[0].to_string(), source_path],
                )?;
                Ok(())
            })
            .unwrap();
        assert!(
            SessionService::preview_delete(
                &database,
                &SessionDeletePreviewRequest {
                    session_id_list: vec![id_list[0]],
                    index_scope: SessionDeleteScope::IndexedSessions
                }
            )
            .is_err()
        );
        assert!(SessionService::delete(&database, &original).is_err());
        assert!(SessionService::get(&database, id_list[0]).is_ok());
        assert!(SessionService::delete_status(&database, original.operation_id).is_err());
    }
}

#[test]
fn session_delete_status_rejects_inconsistent_operation_metadata_without_reexecution() {
    let (_root, database, id_list) = setup();
    let original = request(
        &database,
        vec![id_list[0]],
        SessionDeleteScope::IndexedSessions,
    );
    SessionService::delete(&database, &original).unwrap();
    for patch in [
        "status='failed'",
        "phase='indexing'",
        "progress_current=999",
        "progress_total=999",
        "cancellable=1",
        "cancel_requested=1",
        "error_code='internal'",
        "owner_id='11111111-1111-4111-8111-111111111111'",
        "operation_kind='session_index'",
    ] {
        database.transaction(|transaction| {
            transaction.execute("UPDATE operations SET status='completed',phase='completed',progress_current=1,progress_total=1,cancellable=0,cancel_requested=0,error_code=NULL,owner_id=NULL,operation_kind='session_delete' WHERE operation_id=?1", [original.operation_id.to_string()])?;
            transaction.execute(&format!("UPDATE operations SET {patch} WHERE operation_id=?1"), [original.operation_id.to_string()])?;
            Ok(())
        }).unwrap();
        assert!(
            SessionService::delete_status(&database, original.operation_id).is_err(),
            "{patch}"
        );
        assert!(
            SessionService::delete(&database, &original).is_err(),
            "{patch}"
        );
        assert!(SessionService::get(&database, id_list[1]).is_ok());
    }
}
