use super::TestRoot;
use crate::{
    application::session_service::SessionService,
    domain::{
        ErrorCode,
        session::{SessionMessageWindowRequest, SessionOutlineQuery},
    },
    repository::Database,
};
use rusqlite::params;
use uuid::Uuid;

#[test]
fn session_search_fts_deduplicates_matches_and_preserves_combined_filters_and_pages() {
    use crate::domain::{ToolId, session::SessionQuery};
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let session_list = (0..4).map(|_| Uuid::new_v4()).collect::<Vec<_>>();
    database.transaction(|transaction| {
        for (index, session_id) in session_list.iter().enumerate() {
            transaction.execute("INSERT INTO sessions(id,tool_id,source_session_id,directory,directory_id,title,source_path,started_at,updated_at) VALUES(?1,?2,?1,'fixture-directory',?3,?4,'fts-fixture',?5,?5)",
                params![session_id.to_string(),if index==3 {"gemini_cli"} else {"codex"},if index==2 {"other-directory"} else {"selected-directory"},format!("FTS会话{index}"),index as i64])?;
            for sequence in 0..if index==0 {205} else {2} {
                transaction.execute("INSERT INTO session_messages(id,session_id,sequence,message_type,content,metadata_json) VALUES(?1,?2,?3,'text',?4,'{}')",
                    params![Uuid::new_v4().to_string(),session_id.to_string(),sequence,
                    if index!=0 || sequence>=200 {"shared-fts-needle 中文"} else {"unrelated prefix"}])?;
            }
        }
        Ok(())
    }).unwrap();
    let mut query = SessionQuery {
        cursor: None,
        limit: 1,
        tool: Some(ToolId::Codex),
        project_id: None,
        from_utc: Some(0),
        to_utc: Some(2),
        title_query: Some("FTS会话".into()),
        directory_id: Some("selected-directory".into()),
        message_query: Some("shared-fts-needle".into()),
        session_id: None,
        source_session_id_query: None,
    };
    let first = SessionService::search(&database, &query).unwrap();
    assert_eq!(first.items.len(), 1);
    assert_eq!(first.items[0].session_id, session_list[1]);
    assert!(first.has_more);
    query.cursor = first.next_cursor;
    let second = SessionService::search(&database, &query).unwrap();
    assert_eq!(second.items.len(), 1);
    assert_eq!(second.items[0].session_id, session_list[0]);
    assert!(!second.has_more && second.next_cursor.is_none());
    assert_eq!(second.items[0].message_count, 205);
    query.cursor = None;
    query.message_query = Some("absent-search-needle".into());
    assert!(
        SessionService::search(&database, &query)
            .unwrap()
            .items
            .is_empty()
    );
    query.message_query = Some("中文".into());
    assert_eq!(
        SessionService::search(&database, &query).unwrap().items[0].session_id,
        session_list[1]
    );
    query.message_query = Some("shared-fts-needle".into());
    query.session_id = Some(session_list[0]);
    assert_eq!(
        SessionService::search(&database, &query).unwrap().items[0].session_id,
        session_list[0]
    );
}

#[test]
fn session_navigation_searches_metadata_beyond_initial_window_without_duplicate_or_foreign_matches()
{
    use crate::domain::session::SessionMessageQuery;
    let (_root, database, session_id, message_id_list) = fixture();
    let other_session_id = Uuid::new_v4();
    database.transaction(|transaction| {
        transaction.execute("INSERT INTO sessions(id,tool_id,source_session_id,source_path,updated_at) VALUES(?1,'codex',?1,'foreign-search-fixture',0)", [other_session_id.to_string()])?;
        transaction.execute("INSERT INTO session_messages(id,session_id,sequence,message_type,content,metadata_json) VALUES(?1,?2,0,'image',NULL,'{\"name\":\"metadata-needle\"}')",params![Uuid::new_v4().to_string(),other_session_id.to_string()])?;
        for (index, content) in [(1, Some("metadata-needle")), (201, None), (202, Some("")), (203, Some("unrelated"))] {
            transaction.execute("UPDATE session_messages SET message_type=?2,content=?3,metadata_json=?4 WHERE id=?1",params![message_id_list[index].to_string(),if index==203 {"thinking"} else {"image"},content,r#"{"name":"metadata-needle","authorization":"Bearer navigation-fixture-secret"}"#])?;
        }
        Ok(())
    }).unwrap();
    let changes_before: u64 = database
        .connection
        .lock()
        .unwrap()
        .query_row("SELECT total_changes()", [], |row| row.get(0))
        .unwrap();
    let mut query = SessionMessageQuery {
        session_id,
        cursor: None,
        limit: 2,
        message_query: Some("MeTaDaTa-NeEdLe".into()),
        message_type: None,
    };
    let first = SessionService::messages(&database, &query).unwrap();
    assert_eq!(
        first
            .items
            .iter()
            .map(|message| message.sequence)
            .collect::<Vec<_>>(),
        vec![3, 603]
    );
    assert!(first.has_more);
    assert_eq!(first.next_cursor.as_deref(), Some("604"));
    assert_eq!(first.items[1].content, None);
    assert_eq!(first.items[1].metadata_json["authorization"], "<redacted>");
    let repeated = SessionService::messages(&database, &query).unwrap();
    assert_eq!(
        serde_json::to_value(&first).unwrap(),
        serde_json::to_value(repeated).unwrap()
    );
    query.cursor = first.next_cursor;
    let second = SessionService::messages(&database, &query).unwrap();
    assert_eq!(
        second
            .items
            .iter()
            .map(|message| message.sequence)
            .collect::<Vec<_>>(),
        vec![606, 609]
    );
    assert_eq!(second.items[0].content.as_deref(), Some(""));
    assert!(!second.has_more && second.next_cursor.is_none());
    query.cursor = None;
    query.limit = 200;
    query.message_type = Some("image".into());
    assert_eq!(
        SessionService::messages(&database, &query)
            .unwrap()
            .items
            .len(),
        3
    );
    query.message_type = Some("tool_call".into());
    assert!(
        SessionService::messages(&database, &query)
            .unwrap()
            .items
            .is_empty()
    );
    query.message_type = None;
    query.message_query = Some("absent-metadata-needle".into());
    assert!(
        SessionService::messages(&database, &query)
            .unwrap()
            .items
            .is_empty()
    );
    let changes_after: u64 = database
        .connection
        .lock()
        .unwrap()
        .query_row("SELECT total_changes()", [], |row| row.get(0))
        .unwrap();
    assert_eq!(changes_before, changes_after);
}

#[test]
fn session_navigation_metadata_search_keeps_short_empty_literal_and_invalid_query_boundaries() {
    use crate::domain::session::SessionMessageQuery;
    let (_root, database, session_id, message_id_list) = fixture();
    database.connection.lock().unwrap().execute("UPDATE session_messages SET content=NULL,metadata_json=?2 WHERE id=?1",params![message_id_list[204].to_string(),serde_json::json!({"name":"中文结果 原样%_ ; OR 1=1 --", "quote":"quote\"test", "short":"xy"}).to_string()]).unwrap();
    let mut query = SessionMessageQuery {
        session_id,
        cursor: None,
        limit: 200,
        message_query: None,
        message_type: None,
    };
    for needle in ["中文结果", "原样%_", "OR 1=1 --", "quote\\\"test", "xy"] {
        query.message_query = Some(needle.into());
        let page = SessionService::messages(&database, &query).unwrap();
        assert_eq!(page.items.len(), 1, "查询：{needle}");
        assert_eq!(page.items[0].message_id, message_id_list[204]);
        assert!(!page.has_more && page.next_cursor.is_none());
    }
    for needle in ["", "   "] {
        query.message_query = Some(needle.into());
        let page = SessionService::messages(&database, &query).unwrap();
        assert_eq!(page.items.len(), 200);
        assert!(page.has_more);
    }
    query.message_query = Some("中文🚀".into());
    assert_eq!(
        SessionService::messages(&database, &query)
            .unwrap()
            .items
            .len(),
        200
    );
    query.message_query = Some("\" OR * NOT \"".into());
    assert!(
        SessionService::messages(&database, &query)
            .unwrap()
            .items
            .is_empty()
    );
    for needle in ["bad\nquery".to_owned(), "x".repeat(201)] {
        query.message_query = Some(needle);
        assert!(matches!(
            SessionService::messages(&database, &query)
                .unwrap_err()
                .code,
            ErrorCode::InvalidInput
        ));
    }
    query.message_query = Some("中文结果".into());
    query.session_id = Uuid::new_v4();
    assert!(matches!(
        SessionService::messages(&database, &query)
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    ));
}

fn fixture() -> (TestRoot, Database, Uuid, Vec<Uuid>) {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let session_id = Uuid::new_v4();
    let message_id_list = (0..205).map(|_| Uuid::new_v4()).collect::<Vec<_>>();
    database.transaction(|transaction| {
        transaction.execute(
            "INSERT INTO sessions(id,tool_id,source_session_id,source_path,updated_at) VALUES(?1,'codex',?1,'navigation-fixture',0)",
            [session_id.to_string()],
        )?;
        for (index, message_id) in message_id_list.iter().enumerate() {
            transaction.execute(
                "INSERT INTO session_messages(id,session_id,sequence,message_type,content,metadata_json,created_at) VALUES(?1,?2,?3,?4,?5,?6,?3)",
                params![message_id.to_string(),session_id.to_string(),index as i64 * 3,if index==100 {"error"} else {"text"},format!("事件{index} {}", "中文🚀".repeat(80)),r#"{"authorization":"Bearer navigation-fixture-secret","name":"read_file"}"#],
            )?;
        }
        Ok(())
    }).unwrap();
    (root, database, session_id, message_id_list)
}

#[test]
fn session_navigation_outline_pages_entire_index_with_bounded_unicode_summaries() {
    let (_root, database, session_id, message_id_list) = fixture();
    assert!(
        SessionService::get(&database, session_id)
            .unwrap()
            .has_more_messages
    );
    let mut query = SessionOutlineQuery {
        session_id,
        cursor: None,
        limit: 200,
    };
    let first = SessionService::outline(&database, &query).unwrap();
    assert_eq!(first.items.len(), 200);
    assert_eq!(first.items[0].sequence, 0);
    assert_eq!(first.items[0].message_id, message_id_list[0]);
    assert_eq!(
        first.items[0].summary.as_ref().unwrap().chars().count(),
        120
    );
    assert_eq!(first.items[100].message_type, "error");
    assert!(first.has_more);
    assert_eq!(first.next_cursor.as_deref(), Some("597"));
    let encoded = serde_json::to_string(&first).unwrap();
    assert!(!encoded.contains("navigation-fixture-secret"));
    assert!(!encoded.contains("metadataJson"));
    query.cursor = first.next_cursor;
    let second = SessionService::outline(&database, &query).unwrap();
    assert_eq!(second.items.len(), 5);
    assert_eq!(second.items[0].message_id, message_id_list[200]);
    assert!(!second.has_more);
    assert!(second.next_cursor.is_none());
    // 前页被删除后，键集游标仍从原来的末序号继续。
    database
        .connection
        .lock()
        .unwrap()
        .execute(
            "DELETE FROM session_messages WHERE session_id=?1 AND sequence=0",
            [session_id.to_string()],
        )
        .unwrap();
    assert_eq!(
        SessionService::outline(&database, &query).unwrap().items[0].message_id,
        message_id_list[200]
    );
    query.cursor = Some(i64::MAX.to_string());
    assert!(
        SessionService::outline(&database, &query)
            .unwrap()
            .items
            .is_empty()
    );
}

#[test]
fn session_navigation_window_reads_sparse_context_and_redacts_metadata_without_writing() {
    let (_root, database, session_id, message_id_list) = fixture();
    let changes_before: u64 = database
        .connection
        .lock()
        .unwrap()
        .query_row("SELECT total_changes()", [], |row| row.get(0))
        .unwrap();
    let middle = SessionService::message_window(
        &database,
        &SessionMessageWindowRequest {
            session_id,
            message_id: message_id_list[100],
        },
    )
    .unwrap();
    assert_eq!(middle.session_id, session_id);
    assert_eq!(middle.anchor_message_id, message_id_list[100]);
    assert_eq!(middle.message_list.len(), 50);
    assert_eq!(middle.message_list[0].message_id, message_id_list[76]);
    assert_eq!(middle.message_list[24].message_id, message_id_list[100]);
    assert_eq!(middle.message_list[49].message_id, message_id_list[125]);
    assert!(middle.has_earlier && middle.has_later);
    assert_eq!(
        middle.message_list[24].metadata_json["authorization"],
        "<redacted>"
    );
    assert_eq!(middle.message_list[24].metadata_json["name"], "read_file");
    let first = SessionService::message_window(
        &database,
        &SessionMessageWindowRequest {
            session_id,
            message_id: message_id_list[0],
        },
    )
    .unwrap();
    assert_eq!(first.message_list[0].sequence, 0);
    assert!(!first.has_earlier);
    assert!(first.has_later);
    let last = SessionService::message_window(
        &database,
        &SessionMessageWindowRequest {
            session_id,
            message_id: message_id_list[204],
        },
    )
    .unwrap();
    assert_eq!(
        last.message_list.last().unwrap().message_id,
        message_id_list[204]
    );
    assert!(last.has_earlier);
    assert!(!last.has_later);
    let changes_after: u64 = database
        .connection
        .lock()
        .unwrap()
        .query_row("SELECT total_changes()", [], |row| row.get(0))
        .unwrap();
    assert_eq!(changes_before, changes_after);
}

#[test]
fn session_navigation_rejects_foreign_deleted_and_invalid_anchors() {
    let (_root, database, session_id, message_id_list) = fixture();
    let other_session_id = Uuid::new_v4();
    database.connection.lock().unwrap().execute(
        "INSERT INTO sessions(id,tool_id,source_session_id,source_path,updated_at) VALUES(?1,'codex',?1,'empty-fixture',0)", [other_session_id.to_string()],
    ).unwrap();
    for (owner, message_id, expected_code) in [
        (other_session_id, message_id_list[0], ErrorCode::NotFound),
        (session_id, Uuid::new_v4(), ErrorCode::NotFound),
        (Uuid::nil(), message_id_list[0], ErrorCode::InvalidInput),
        (session_id, Uuid::nil(), ErrorCode::InvalidInput),
    ] {
        let error = SessionService::message_window(
            &database,
            &SessionMessageWindowRequest {
                session_id: owner,
                message_id,
            },
        )
        .unwrap_err();
        assert!(matches!(
            (error.code, expected_code),
            (ErrorCode::NotFound, ErrorCode::NotFound)
                | (ErrorCode::InvalidInput, ErrorCode::InvalidInput)
        ));
    }
    let empty = SessionService::outline(
        &database,
        &SessionOutlineQuery {
            session_id: other_session_id,
            cursor: None,
            limit: 50,
        },
    )
    .unwrap();
    assert!(empty.items.is_empty() && !empty.has_more && empty.next_cursor.is_none());
    database
        .connection
        .lock()
        .unwrap()
        .execute(
            "DELETE FROM session_messages WHERE id=?1",
            [message_id_list[100].to_string()],
        )
        .unwrap();
    assert!(matches!(
        SessionService::message_window(
            &database,
            &SessionMessageWindowRequest {
                session_id,
                message_id: message_id_list[100]
            }
        )
        .unwrap_err()
        .code,
        ErrorCode::NotFound
    ));
}

#[test]
fn session_navigation_outline_rejects_invalid_boundaries_and_distinguishes_missing_session() {
    let (_root, database, session_id, _) = fixture();
    for cursor in ["", "-1", "+1", "1.5", "bad", "9223372036854775808"] {
        let error = SessionService::outline(
            &database,
            &SessionOutlineQuery {
                session_id,
                cursor: Some(cursor.into()),
                limit: 50,
            },
        )
        .unwrap_err();
        assert!(matches!(error.code, ErrorCode::InvalidInput));
    }
    for limit in [0, 201] {
        assert!(matches!(
            SessionService::outline(
                &database,
                &SessionOutlineQuery {
                    session_id,
                    cursor: None,
                    limit
                }
            )
            .unwrap_err()
            .code,
            ErrorCode::InvalidInput
        ));
    }
    assert!(matches!(
        SessionService::outline(
            &database,
            &SessionOutlineQuery {
                session_id: Uuid::nil(),
                cursor: None,
                limit: 50
            }
        )
        .unwrap_err()
        .code,
        ErrorCode::InvalidInput
    ));
    assert!(matches!(
        SessionService::outline(
            &database,
            &SessionOutlineQuery {
                session_id: Uuid::new_v4(),
                cursor: None,
                limit: 50
            }
        )
        .unwrap_err()
        .code,
        ErrorCode::NotFound
    ));
}
