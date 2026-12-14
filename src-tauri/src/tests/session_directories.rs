use super::TestRoot;
use crate::{
    application::session_service::SessionService,
    domain::{
        ErrorCode,
        session::{SessionDirectoryQuery, SessionQuery},
    },
    repository::Database,
};
use rusqlite::params;
use uuid::Uuid;

fn query(limit: u32) -> SessionDirectoryQuery {
    SessionDirectoryQuery {
        cursor: None,
        limit,
        directory_query: None,
    }
}

fn insert_session(
    database: &Database,
    directory_id: Option<&str>,
    directory: Option<&str>,
    tool: &str,
) {
    let id = Uuid::new_v4().to_string();
    database.connection.lock().unwrap().execute(
        "INSERT INTO sessions(id,tool_id,source_session_id,source_path,updated_at,directory_id,directory) VALUES(?1,?2,?1,'fixture',0,?3,?4)",
        params![id, tool, directory_id, directory],
    ).unwrap();
}

#[test]
fn session_directories_page_entire_index_group_tools_and_skip_unknown_identity() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    for index in 0..205 {
        insert_session(
            &database,
            Some(&format!("dir-{index:03}")),
            Some(&format!("C:/work/{index:03}")),
            "codex",
        );
    }
    insert_session(
        &database,
        Some("dir-000"),
        Some("C:/work/000"),
        "claude_code",
    );
    insert_session(&database, None, Some("C:/unknown"), "codex");
    insert_session(&database, Some("dir-missing"), None, "codex");
    insert_session(&database, Some(""), Some("C:/empty-id"), "codex");
    insert_session(&database, Some("dir-empty-path"), Some(""), "codex");

    let first = SessionService::directories(&database, &query(200)).unwrap();
    assert_eq!(first.items.len(), 200);
    assert_eq!(first.items[0].directory_id, "dir-000");
    assert_eq!(first.items[0].session_count, 2);
    assert!(first.has_more);
    assert_eq!(first.next_cursor.as_deref(), Some("dir-199"));
    let mut next = query(200);
    next.cursor = first.next_cursor;
    let second = SessionService::directories(&database, &next).unwrap();
    assert_eq!(second.items.len(), 5);
    assert_eq!(second.items[4].directory_id, "dir-204");
    assert!(!second.has_more);
    assert!(second.next_cursor.is_none());

    database
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE sessions SET title='current-page-only' WHERE directory_id='dir-000'",
            [],
        )
        .unwrap();
    let mut session_query = SessionQuery {
        cursor: None,
        limit: 1,
        tool: None,
        project_id: None,
        from_utc: None,
        to_utc: None,
        title_query: Some("current-page-only".into()),
        directory_id: None,
        message_query: None,
        session_id: None,
        source_session_id_query: None,
    };
    let current = SessionService::search(&database, &session_query).unwrap();
    assert_eq!(current.items.len(), 1);
    assert_eq!(current.items[0].directory_id.as_deref(), Some("dir-000"));
    // 从候选末页拿到的身份可以切换到当前会话页完全没有的目录。
    session_query.title_query = None;
    session_query.directory_id = Some(second.items[4].directory_id.clone());
    let selected = SessionService::search(&database, &session_query).unwrap();
    assert_eq!(selected.items.len(), 1);
    assert_eq!(selected.items[0].directory.as_deref(), Some("C:/work/204"));
}

#[test]
fn session_directories_search_literals_unicode_and_ascii_case_without_sql_wildcards() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    insert_session(
        &database,
        Some("dir-a"),
        Some("C:/Workspace/中文_%'"),
        "codex",
    );
    insert_session(
        &database,
        Some("dir-b"),
        Some("C:/Workspace/中文-other"),
        "codex",
    );
    insert_session(&database, Some("dir-c"), Some("C:/other"), "codex");
    let mut search = query(1);
    search.directory_query = Some("workspace/中文".into());
    let first = SessionService::directories(&database, &search).unwrap();
    assert_eq!(first.items[0].directory_id, "dir-a");
    assert!(first.has_more);
    search.cursor = first.next_cursor;
    let second = SessionService::directories(&database, &search).unwrap();
    assert_eq!(second.items[0].directory_id, "dir-b");
    assert!(!second.has_more);
    search.cursor = None;
    search.directory_query = Some("_%'".into());
    let literal = SessionService::directories(&database, &search).unwrap();
    assert_eq!(literal.items.len(), 1);
    assert_eq!(literal.items[0].directory_id, "dir-a");
    search.directory_query = Some("' OR 1=1 --".into());
    assert!(
        SessionService::directories(&database, &search)
            .unwrap()
            .items
            .is_empty()
    );
}

#[test]
fn session_directories_keyset_survives_deletion_and_refresh_includes_earlier_insert() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    insert_session(&database, Some("dir-b"), Some("C:/b"), "codex");
    insert_session(&database, Some("dir-c"), Some("C:/c"), "codex");
    let first = SessionService::directories(&database, &query(1)).unwrap();
    database
        .connection
        .lock()
        .unwrap()
        .execute("DELETE FROM sessions WHERE directory_id='dir-b'", [])
        .unwrap();
    insert_session(&database, Some("dir-a"), Some("C:/a"), "codex");
    let mut next = query(1);
    next.cursor = first.next_cursor;
    let remaining = SessionService::directories(&database, &next).unwrap();
    assert_eq!(remaining.items[0].directory_id, "dir-c");
    assert!(!remaining.has_more);
    assert_eq!(
        SessionService::directories(&database, &query(1))
            .unwrap()
            .items[0]
            .directory_id,
        "dir-a"
    );
}

#[test]
fn session_directories_choose_deterministic_path_and_repeated_empty_queries_are_read_only() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    for _ in 0..2 {
        let empty = SessionService::directories(&database, &query(20)).unwrap();
        assert!(empty.items.is_empty());
        assert!(!empty.has_more);
        assert!(empty.next_cursor.is_none());
    }
    insert_session(&database, Some("dir-shared"), Some("C:/z"), "codex");
    insert_session(&database, Some("dir-shared"), Some("C:/a"), "gemini_cli");
    let page = SessionService::directories(&database, &query(20)).unwrap();
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].directory, "C:/a");
    assert_eq!(page.items[0].session_count, 2);
}

#[test]
fn session_directories_reject_invalid_pagination_control_characters_and_long_queries() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let mut invalid_list = vec![query(0), query(201)];
    for value in [
        "".to_owned(),
        "C:/path".into(),
        "dir-\n".into(),
        "x".repeat(201),
    ] {
        let mut invalid = query(20);
        invalid.cursor = Some(value);
        invalid_list.push(invalid);
    }
    for value in ["x".repeat(201), "path\t".into()] {
        let mut invalid = query(20);
        invalid.directory_query = Some(value);
        invalid_list.push(invalid);
    }
    for invalid in invalid_list {
        assert!(matches!(
            SessionService::directories(&database, &invalid)
                .unwrap_err()
                .code,
            ErrorCode::InvalidInput
        ));
    }
}
