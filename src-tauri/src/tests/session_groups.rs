use super::TestRoot;
use crate::{
    application::session_service::SessionService, domain::session::SessionQuery,
    repository::Database,
};
use rusqlite::params;
use uuid::Uuid;

fn insert_project(database: &Database, name: &str) -> Uuid {
    let id = Uuid::new_v4();
    database
        .connection
        .lock()
        .unwrap()
        .execute(
            "INSERT INTO projects(id,name,directory,created_at,updated_at) VALUES(?1,?2,?1,0,0)",
            params![id.to_string(), name],
        )
        .unwrap();
    id
}

fn insert_session(database: &Database, project_id: Option<Uuid>, started_at: Option<i64>) -> Uuid {
    let id = Uuid::new_v4();
    database.connection.lock().unwrap().execute(
        "INSERT INTO sessions(id,tool_id,source_session_id,source_path,updated_at,project_id,started_at) VALUES(?1,'codex',?1,'fixture',0,?2,?3)",
        params![id.to_string(), project_id.map(|id| id.to_string()), started_at],
    ).unwrap();
    id
}

fn query() -> SessionQuery {
    SessionQuery {
        cursor: None,
        limit: 1,
        tool: None,
        project_id: None,
        from_utc: None,
        to_utc: None,
        title_query: None,
        directory_id: None,
        message_query: None,
        session_id: None,
        source_session_id_query: None,
    }
}

#[test]
fn session_groups_resolve_project_name_on_search_get_and_rename_without_reindexing() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let project_id = insert_project(&database, "中文项目");
    let session_id = insert_session(&database, Some(project_id), Some(0));
    let first = SessionService::search(&database, &query()).unwrap();
    assert_eq!(first.items[0].project_name.as_deref(), Some("中文项目"));
    assert_eq!(first.items[0].project_id, Some(project_id));
    database
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE projects SET name='改名后 <项目>' WHERE id=?1",
            [project_id.to_string()],
        )
        .unwrap();
    let current = SessionService::get(&database, session_id).unwrap();
    assert_eq!(current.project_name.as_deref(), Some("改名后 <项目>"));
    let serialized = serde_json::to_value(&current).unwrap();
    assert_eq!(serialized["projectName"], "改名后 <项目>");
    assert_eq!(serialized["projectId"], project_id.to_string());
    assert_eq!(
        SessionService::search(&database, &query()).unwrap().items[0].project_name,
        current.project_name
    );
}

#[test]
fn session_groups_preserve_dangling_project_identity_and_unknown_project_without_guessing() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let project_id = insert_project(&database, "待删除项目");
    let dangling_id = insert_session(&database, Some(project_id), None);
    let unknown_id = insert_session(&database, None, None);
    database
        .connection
        .lock()
        .unwrap()
        .execute("DELETE FROM projects WHERE id=?1", [project_id.to_string()])
        .unwrap();
    let dangling = SessionService::get(&database, dangling_id).unwrap();
    assert_eq!(dangling.project_id, Some(project_id));
    assert!(dangling.project_name.is_none());
    assert!(dangling.started_at.is_none());
    let unknown = SessionService::get(&database, unknown_id).unwrap();
    assert!(unknown.project_id.is_none());
    assert!(unknown.project_name.is_none());
    let serialized = serde_json::to_value(&unknown).unwrap();
    assert!(serialized["projectName"].is_null());
}

#[test]
fn session_groups_keep_same_name_projects_separate_across_filtered_session_pages() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let first_project = insert_project(&database, "同名项目");
    let second_project = insert_project(&database, "同名项目");
    let newest_id = insert_session(&database, Some(first_project), Some(1_000));
    let oldest_id = insert_session(&database, Some(second_project), Some(0));
    let first = SessionService::search(&database, &query()).unwrap();
    assert_eq!(first.items[0].session_id, newest_id);
    assert_eq!(first.items[0].project_name.as_deref(), Some("同名项目"));
    let mut next_query = query();
    next_query.cursor = first.next_cursor;
    let next = SessionService::search(&database, &next_query).unwrap();
    assert_eq!(next.items[0].session_id, oldest_id);
    assert_eq!(next.items[0].project_name.as_deref(), Some("同名项目"));
    assert_ne!(first.items[0].project_id, next.items[0].project_id);
    let mut filtered_query = query();
    filtered_query.project_id = Some(second_project);
    let filtered = SessionService::search(&database, &filtered_query).unwrap();
    assert_eq!(filtered.items.len(), 1);
    assert_eq!(filtered.items[0].session_id, oldest_id);
    assert_eq!(filtered.items[0].project_id, Some(second_project));
    assert!(!filtered.has_more);
}
