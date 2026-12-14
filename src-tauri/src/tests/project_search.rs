use super::TestRoot;
use crate::{
    application::project_service::ProjectService,
    domain::{ErrorCode, project::ProjectQuery},
    repository::Database,
};
use rusqlite::params;
use uuid::Uuid;

fn insert_project(database: &Database, name: &str, directory: &str) -> Uuid {
    let id = Uuid::new_v4();
    database
        .connection
        .lock()
        .unwrap()
        .execute(
            "INSERT INTO projects(id,name,directory,created_at,updated_at) VALUES(?1,?2,?3,0,0)",
            params![id.to_string(), name, directory],
        )
        .unwrap();
    id
}

fn query(text: Option<&str>) -> ProjectQuery {
    ProjectQuery {
        project_id: None,
        query: text.map(str::to_owned),
        cursor: None,
        limit: 200,
    }
}

#[test]
fn project_search_matches_name_or_directory_as_literal_substring() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let alpha = insert_project(&database, "Alpha 工作", "projects/alpha");
    let beta = insert_project(&database, "Beta", "projects/中文%_目录");
    let other = insert_project(&database, "Other", "projects/unrelated");
    for (text, expected_id) in [("aLpHa", alpha), ("中文", beta), ("%_", beta)] {
        let page = ProjectService::list(&database, &query(Some(text))).unwrap();
        assert_eq!(page.items.len(), 1, "搜索词：{text}");
        assert_eq!(page.items[0].project_id, expected_id);
        assert!(!page.has_more);
        assert!(page.next_cursor.is_none());
    }
    assert!(
        ProjectService::list(&database, &query(Some("missing")))
            .unwrap()
            .items
            .is_empty()
    );
    for text in [None, Some("")] {
        let page = ProjectService::list(&database, &query(text)).unwrap();
        assert_eq!(
            page.items
                .iter()
                .map(|item| item.project_id)
                .collect::<Vec<_>>(),
            [alpha, beta, other]
        );
    }
}

#[test]
fn project_search_combines_exact_id_and_text_without_leaking_other_projects() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let first_id = insert_project(&database, "Common", "one/common");
    insert_project(&database, "Common", "two/common");
    let mut request = query(Some("common"));
    request.project_id = Some(first_id);
    let page = ProjectService::list(&database, &request).unwrap();
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].project_id, first_id);
    request.query = Some("two".into());
    assert!(
        ProjectService::list(&database, &request)
            .unwrap()
            .items
            .is_empty()
    );
    request.query = None;
    assert_eq!(
        ProjectService::list(&database, &request)
            .unwrap()
            .items
            .len(),
        1
    );
    request.project_id = Some(Uuid::new_v4());
    assert!(
        ProjectService::list(&database, &request)
            .unwrap()
            .items
            .is_empty()
    );
}

#[test]
fn project_search_pages_over_two_hundred_matching_projects_and_exports_all() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    insert_project(&database, "Not matched", "other");
    let mut expected_id_list = Vec::new();
    for index in 0..203 {
        expected_id_list.push(insert_project(
            &database,
            "Same name",
            &format!("match/{index}"),
        ));
    }
    expected_id_list.sort();
    let first = ProjectService::list(&database, &query(Some("match/"))).unwrap();
    assert_eq!(first.items.len(), 200);
    assert!(first.has_more);
    assert_eq!(first.next_cursor.as_deref(), Some("200"));
    let mut next_request = query(Some("match/"));
    next_request.cursor = first.next_cursor;
    let next = ProjectService::list(&database, &next_request).unwrap();
    assert_eq!(next.items.len(), 3);
    assert!(!next.has_more);
    assert!(next.next_cursor.is_none());
    assert_eq!(
        first
            .items
            .iter()
            .chain(&next.items)
            .map(|item| item.project_id)
            .collect::<Vec<_>>(),
        expected_id_list
    );
    let replay = ProjectService::list(&database, &next_request).unwrap();
    assert_eq!(
        replay
            .items
            .iter()
            .map(|item| item.project_id)
            .collect::<Vec<_>>(),
        next.items
            .iter()
            .map(|item| item.project_id)
            .collect::<Vec<_>>()
    );
    assert_eq!(database.export_projects().unwrap().project_list.len(), 204);
}

#[test]
fn project_search_rejects_invalid_boundaries_and_accepts_empty_database() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    assert!(
        ProjectService::list(&database, &query(None))
            .unwrap()
            .items
            .is_empty()
    );
    let mut invalid_request_list = Vec::new();
    for limit in [0, 201] {
        let mut request = query(None);
        request.limit = limit;
        invalid_request_list.push(request);
    }
    for cursor in ["bad", "-1", "4294967296"] {
        let mut request = query(None);
        request.cursor = Some(cursor.into());
        invalid_request_list.push(request);
    }
    invalid_request_list.push(query(Some(&"中".repeat(201))));
    for request in invalid_request_list {
        assert!(matches!(
            ProjectService::list(&database, &request).unwrap_err().code,
            ErrorCode::InvalidInput
        ));
    }
    assert!(
        ProjectService::list(&database, &query(Some(&"中".repeat(200))))
            .unwrap()
            .items
            .is_empty()
    );
}
