use super::*;
use crate::domain::session::{SessionCopyRequest, SessionExportRequest};
use crate::platform::filesystem::sha256_bytes;

fn populate(database: &Database, session_id: Uuid, count: usize) {
    database.transaction(|transaction| {
        transaction.execute("DELETE FROM session_messages WHERE session_id=?1", [session_id.to_string()])?;
        for sequence in 0..count {
            transaction.execute(
                "INSERT INTO session_messages(id,session_id,sequence,message_type,content,metadata_json) VALUES(?1,?2,?3,?4,?5,?6)",
                rusqlite::params![Uuid::new_v4().to_string(),session_id.to_string(),sequence as i64,
                    if sequence % 3 == 0 {"image"} else {"text"},
                    if sequence % 3 == 1 {None} else {Some(format!("正文-{sequence}"))},
                    r#"{"authorization":"Bearer removed-fixture","path":"README.md"}"#],
            )?;
        }
        Ok(())
    }).unwrap();
}

#[test]
fn session_export_streams_all_events_in_order_and_preserves_empty_and_output_receipts() {
    let (_root, database, store, event) = crate::tests::session_output::fixture();
    for count in [0, 270] {
        populate(&database, event.session_id, count);
        let legacy = SessionService::export_markdown(
            &database,
            &store,
            &SessionExportRequest {
                session_id: event.session_id,
            },
        )
        .unwrap();
        let copied = SessionService::copy_markdown(
            &database,
            &store,
            &SessionCopyRequest {
                session_id: event.session_id,
                turn_anchor_message_id: None,
            },
        )
        .unwrap();
        let request = SessionExportTaskRequest {
            operation_id: Uuid::new_v4(),
            session_id: event.session_id,
        };
        let persisted = SessionService::export_task(&database, &store, &request).unwrap();
        assert_eq!(legacy.content, copied.content);
        assert_eq!(legacy.content, persisted.artifact.content);
        assert_eq!(legacy.content_hash, copied.content_hash);
        assert_eq!(legacy.content_hash, sha256_bytes(legacy.content.as_bytes()));
        assert_eq!(legacy.byte_size, legacy.content.len() as u64);
        assert_eq!(legacy.file_name, "agent-dock-session.md");
        assert_eq!(legacy.content.matches("## 事件 ").count(), count);
        assert!(!legacy.content.contains("removed-fixture"));
        let mut previous = 0;
        for sequence in 0..count {
            let offset = legacy
                .content
                .find(&format!("## 事件 {sequence} ·"))
                .unwrap();
            assert!(offset > previous);
            previous = offset;
        }
        if count > 0 {
            assert!(legacy.content.contains("（该事件没有可直接显示的正文。）"));
            assert!(legacy.content.contains("图片引用保留在脱敏元数据中"));
            assert!(legacy.content.contains("<redacted>"));
        }
        let status = database.operation_status(request.operation_id).unwrap();
        assert!(matches!(status.status, OperationStatus::Completed));
        assert_eq!(status.progress_current, count as u64 + 2);
        assert_eq!(status.progress_total, Some(count as u64 + 2));
    }
}

#[test]
fn session_export_stream_yields_before_later_bad_row_and_cancel_prevents_decoding_it() {
    let (_root, database, _store, event) = crate::tests::session_output::fixture();
    populate(&database, event.session_id, 70);
    database
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE session_messages SET id='bad-later-id' WHERE session_id=?1 AND sequence=33",
            [event.session_id.to_string()],
        )
        .unwrap();
    let request = SessionExportTaskRequest {
        operation_id: Uuid::new_v4(),
        session_id: event.session_id,
    };
    database.begin_session_export(&request).unwrap();
    let mut consumed = 0;
    let failure = database
        .stream_session_complete(
            event.session_id,
            |_| database.check_session_export_cancel(&request),
            |header, messages| {
                assert_eq!(header.message_count, 70);
                assert!(header.message_list.is_empty());
                for message in messages {
                    let message = message?;
                    assert_eq!(message.sequence, consumed);
                    consumed += 1;
                    if consumed == 16 {
                        database.request_operation_cancel(request.operation_id)?;
                    }
                }
                Ok(())
            },
        )
        .unwrap_err();
    assert!(matches!(failure.code, ErrorCode::Cancelled));
    assert_eq!(consumed, 31);
    assert!(matches!(
        database
            .finish_session_export(request.operation_id, Some(&failure))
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
    database
        .connection
        .lock()
        .unwrap()
        .execute(
            "DELETE FROM session_messages WHERE session_id=?1 AND sequence=33",
            [event.session_id.to_string()],
        )
        .unwrap();
    assert_eq!(
        database
            .get_session_complete(event.session_id)
            .unwrap()
            .message_list
            .len(),
        69
    );
}

#[test]
fn session_export_stream_rejects_unread_or_ignored_errors_and_releases_snapshot() {
    let (_root, database, store, event) = crate::tests::session_output::fixture();
    populate(&database, event.session_id, 64);
    let unread = database
        .stream_session_complete(
            event.session_id,
            |_| Ok(()),
            |_, messages| {
                messages.next().transpose()?;
                Ok(())
            },
        )
        .unwrap_err();
    assert!(matches!(unread.code, ErrorCode::Internal));
    // 即使内部回调错误地吞掉取消，Repository也不能发布成功产物。
    let ignored = database
        .stream_session_complete(
            event.session_id,
            |loaded| {
                if loaded == 64 {
                    return Err(CommandError::new(ErrorCode::Cancelled, "测试取消"));
                }
                Ok(())
            },
            |_, messages| {
                for _ in messages {}
                Ok(())
            },
        )
        .unwrap_err();
    assert!(matches!(ignored.code, ErrorCode::Internal));
    database
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE session_messages SET id='bad-last-id' WHERE session_id=?1 AND sequence=63",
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
    let receipt: String = database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT cursor_json FROM operations WHERE operation_id=?1",
            [request.operation_id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(receipt, r#"{"action":"session_markdown_export"}"#);
    database
        .connection
        .lock()
        .unwrap()
        .execute(
            "DELETE FROM session_messages WHERE session_id=?1 AND sequence=63",
            [event.session_id.to_string()],
        )
        .unwrap();
    assert!(
        SessionService::export_task(
            &database,
            &store,
            &SessionExportTaskRequest {
                operation_id: Uuid::new_v4(),
                ..request
            }
        )
        .is_ok()
    );
}

#[test]
fn session_export_stream_keeps_original_snapshot_when_callback_replaces_index() {
    let (_root, database, _store, event) = crate::tests::session_output::fixture();
    populate(&database, event.session_id, 70);
    let mut consumed = 0;
    database
        .stream_session_complete(
            event.session_id,
            |_| Ok(()),
            |header, messages| {
                assert_eq!(header.title.as_deref(), Some("出口检查"));
                assert_eq!(header.message_count, 70);
                for message in messages {
                    let message = message?;
                    assert_eq!(message.sequence, consumed);
                    consumed += 1;
                    if consumed == 32 {
                        database.transaction(|transaction| {
                            transaction.execute(
                                "UPDATE sessions SET title='新标题' WHERE id=?1",
                                [event.session_id.to_string()],
                            )?;
                            transaction.execute(
                                "DELETE FROM session_messages WHERE session_id=?1",
                                [event.session_id.to_string()],
                            )?;
                            Ok(())
                        })?;
                    }
                }
                Ok(())
            },
        )
        .unwrap();
    assert_eq!(consumed, 70);
    let current = database.get_session_complete(event.session_id).unwrap();
    assert_eq!(current.title.as_deref(), Some("新标题"));
    assert!(current.message_list.is_empty());
}
