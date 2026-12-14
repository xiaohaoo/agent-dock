use super::*;

fn populate(database: &Database, session_id: Uuid) {
    database.transaction(|transaction| {
        transaction.execute("DELETE FROM session_messages WHERE session_id=?1", [session_id.to_string()])?;
        for sequence in 0..70 {
            transaction.execute(
                "INSERT INTO session_messages(id,session_id,sequence,message_type,content,metadata_json) VALUES(?1,?2,?3,'text',?4,'{}')",
                rusqlite::params![Uuid::new_v4().to_string(),session_id.to_string(),sequence,format!("old-body-{sequence}")],
            )?;
        }
        Ok(())
    }).unwrap();
}

#[test]
fn session_export_snapshot_read_allows_persistent_cancel_before_remaining_rows() {
    let (_root, database, _store, event) = crate::tests::session_output::fixture();
    populate(&database, event.session_id);
    let request = SessionExportTaskRequest {
        operation_id: Uuid::new_v4(),
        session_id: event.session_id,
    };
    database.begin_session_export(&request).unwrap();
    let (started, observed) = mpsc::channel();
    let (release, released) = mpsc::channel();
    std::thread::scope(|scope| {
        let database = &database;
        let request = &request;
        let worker = scope.spawn(move || {
            database.get_session_complete_with_checkpoint(event.session_id, |loaded| {
                if loaded == 32 {
                    started.send(()).unwrap();
                    released.recv_timeout(Duration::from_secs(10)).unwrap();
                }
                database.check_session_export_cancel(request)
            })
        });
        observed.recv_timeout(Duration::from_secs(10)).unwrap();
        // 主连接仍可登记取消，不能等完整正文读取结束后才取得互斥锁。
        assert!(
            database
                .request_operation_cancel(request.operation_id)
                .unwrap()
                .cancel_requested
        );
        release.send(()).unwrap();
        assert!(matches!(
            worker.join().unwrap().unwrap_err().code,
            ErrorCode::Cancelled
        ));
    });
    assert!(matches!(
        database
            .finish_session_export(request.operation_id, None)
            .unwrap_err()
            .code,
        ErrorCode::Cancelled
    ));
    assert!(matches!(
        database
            .operation_status(request.operation_id)
            .unwrap()
            .status,
        OperationStatus::Cancelled
    ));
    assert_eq!(
        database
            .get_session_complete(event.session_id)
            .unwrap()
            .message_count,
        70
    );
}

#[test]
fn session_export_snapshot_keeps_header_count_and_messages_during_replace_or_delete() {
    for delete_session in [false, true] {
        let (_root, database, _store, event) = crate::tests::session_output::fixture();
        populate(&database, event.session_id);
        let (started, observed) = mpsc::channel();
        let (release, released) = mpsc::channel();
        let captured = std::thread::scope(|scope| {
            let database = &database;
            let worker = scope.spawn(move || {
                database.get_session_complete_with_checkpoint(event.session_id, |loaded| {
                    if loaded == 32 {
                        started.send(()).unwrap();
                        released.recv_timeout(Duration::from_secs(10)).unwrap();
                    }
                    Ok(())
                })
            });
            observed.recv_timeout(Duration::from_secs(10)).unwrap();
            database.transaction(|transaction| {
                transaction.execute("DELETE FROM session_messages WHERE session_id=?1", [event.session_id.to_string()])?;
                if delete_session {
                    transaction.execute("DELETE FROM sessions WHERE id=?1", [event.session_id.to_string()])?;
                } else {
                    transaction.execute("UPDATE sessions SET title='new-title' WHERE id=?1", [event.session_id.to_string()])?;
                    transaction.execute("INSERT INTO session_messages(id,session_id,sequence,message_type,content,metadata_json) VALUES(?1,?2,0,'text','new-body','{}')",rusqlite::params![Uuid::new_v4().to_string(),event.session_id.to_string()])?;
                }
                Ok(())
            }).unwrap();
            release.send(()).unwrap();
            worker.join().unwrap().unwrap()
        });
        assert_eq!(captured.title.as_deref(), Some("出口检查"));
        assert_eq!(captured.message_count, 70);
        assert_eq!(captured.message_list.len(), 70);
        assert!(!captured.has_more_messages && captured.message_next_cursor.is_none());
        for (sequence, message) in captured.message_list.iter().enumerate() {
            assert_eq!(message.sequence, sequence as u64);
            assert_eq!(
                message.content.as_deref(),
                Some(format!("old-body-{sequence}").as_str())
            );
        }
        let fresh = database.get_session_complete(event.session_id);
        if delete_session {
            assert!(matches!(fresh.unwrap_err().code, ErrorCode::NotFound));
        } else {
            let fresh = fresh.unwrap();
            assert_eq!(fresh.title.as_deref(), Some("new-title"));
            assert_eq!(fresh.message_count, 1);
            assert_eq!(fresh.message_list[0].content.as_deref(), Some("new-body"));
        }
    }
}

#[test]
fn session_export_snapshot_empty_missing_and_decode_failure_release_connections() {
    let (_root, database, store, event) = crate::tests::session_output::fixture();
    populate(&database, event.session_id);
    database
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE session_messages SET id='invalid-message-id' WHERE session_id=?1 AND sequence=33",
            [event.session_id.to_string()],
        )
        .unwrap();
    let request = SessionExportTaskRequest {
        operation_id: Uuid::new_v4(),
        session_id: event.session_id,
    };
    assert!(SessionService::export_task(&database, &store, &request).is_err());
    assert!(matches!(
        database
            .operation_status(request.operation_id)
            .unwrap()
            .status,
        OperationStatus::Failed
    ));
    database
        .connection
        .lock()
        .unwrap()
        .execute(
            "DELETE FROM session_messages WHERE session_id=?1",
            [event.session_id.to_string()],
        )
        .unwrap();
    let mut checkpoints = 0;
    let empty = database
        .get_session_complete_with_checkpoint(event.session_id, |loaded| {
            assert_eq!(loaded, 0);
            checkpoints += 1;
            Ok(())
        })
        .unwrap();
    assert_eq!(empty.message_count, 0);
    assert!(empty.message_list.is_empty() && checkpoints >= 2);
    let empty_request = SessionExportTaskRequest {
        operation_id: Uuid::new_v4(),
        ..request
    };
    let exported = SessionService::export_task(&database, &store, &empty_request).unwrap();
    assert!(exported.artifact.content.contains("出口检查"));
    assert!(matches!(
        database
            .operation_status(empty_request.operation_id)
            .unwrap()
            .status,
        OperationStatus::Completed
    ));
    let missing_request = SessionExportTaskRequest {
        operation_id: Uuid::new_v4(),
        session_id: Uuid::new_v4(),
    };
    assert!(matches!(
        SessionService::export_task(&database, &store, &missing_request)
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    ));
    assert!(matches!(
        database
            .operation_status(missing_request.operation_id)
            .unwrap()
            .status,
        OperationStatus::Failed
    ));
}

#[test]
fn session_export_read_checkpoint_rejects_wrong_owner_action_and_terminal_state() {
    let (_root, database, _store, event) = crate::tests::session_output::fixture();
    let request = SessionExportTaskRequest {
        operation_id: Uuid::new_v4(),
        session_id: event.session_id,
    };
    assert!(matches!(
        database
            .check_session_export_cancel(&request)
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    ));
    database.begin_session_export(&request).unwrap();
    database.check_session_export_cancel(&request).unwrap();
    assert!(matches!(
        database
            .check_session_export_cancel(&SessionExportTaskRequest {
                session_id: Uuid::new_v4(),
                ..request
            })
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    ));
    database
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE operations SET cursor_json='{}' WHERE operation_id=?1",
            [request.operation_id.to_string()],
        )
        .unwrap();
    assert!(matches!(
        database
            .check_session_export_cancel(&request)
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    ));
    database.connection.lock().unwrap().execute("UPDATE operations SET cursor_json='{\"action\":\"session_markdown_export\"}' WHERE operation_id=?1", [request.operation_id.to_string()]).unwrap();
    database
        .finish_session_export(request.operation_id, None)
        .unwrap();
    assert!(matches!(
        database
            .check_session_export_cancel(&request)
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    ));
    assert!(matches!(
        database
            .operation_status(request.operation_id)
            .unwrap()
            .status,
        OperationStatus::Completed
    ));
}
