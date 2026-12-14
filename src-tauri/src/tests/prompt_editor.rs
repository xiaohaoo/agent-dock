use super::*;
use crate::{
    application::prompt_service::PromptService,
    domain::{
        export_safety::ExportContentGuard,
        prompt::{PromptBindingPatch, PromptWriteRequest},
    },
    platform::filesystem::sha256_bytes,
};

fn request() -> PromptWriteRequest {
    PromptWriteRequest {
        operation_id: Uuid::new_v4(),
        prompt_id: None,
        expected_revision: 0,
        name: "独立编辑 Prompt".into(),
        prompt_type: "project".into(),
        content: "\u{feff}# 项目约定\r\n\r\n  保留缩进、中文和尾部换行。\r\n".into(),
        enabled: true,
        binding_patch_list: vec![PromptBindingPatch {
            tool_id: ToolId::Codex,
            target_path: "AGENTS.md".into(),
            enabled: true,
            sort_order: 7,
            expected_revision: 0,
        }],
        confirm: true,
    }
}

#[test]
fn prompt_editor_reopens_exact_content_and_replays_create_edit_with_independent_binding_revision() {
    let root = TestRoot::new();
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    let database = Database::open(&root.paths).unwrap();
    let create = request();
    let created = PromptService::save(&database, &store, &create).unwrap();
    drop(database);
    let database = Database::open(&root.paths).unwrap();
    let replay = PromptService::save(&database, &store, &create).unwrap();
    assert_eq!(replay.prompt_id, created.prompt_id);
    assert_eq!(replay.revision, 0);
    assert_eq!(replay.binding_list[0].revision, 0);
    let loaded = PromptService::get(&database, created.prompt_id).unwrap();
    assert_eq!(loaded.content.as_bytes(), create.content.as_bytes());
    assert_eq!(loaded.content_hash, sha256_bytes(create.content.as_bytes()));
    assert_eq!(loaded.binding_list[0].sort_order, 7);
    let edit = PromptWriteRequest {
        operation_id: Uuid::new_v4(),
        prompt_id: Some(loaded.prompt_id),
        expected_revision: loaded.revision,
        name: "已编辑正文".into(),
        prompt_type: "custom".into(),
        content: format!("{}\r\n追加正文。\r\n", loaded.content),
        enabled: false,
        binding_patch_list: vec![PromptBindingPatch {
            tool_id: loaded.binding_list[0].tool_id.clone(),
            target_path: loaded.binding_list[0].target_path.clone(),
            enabled: false,
            sort_order: loaded.binding_list[0].sort_order,
            expected_revision: loaded.binding_list[0].revision,
        }],
        confirm: true,
    };
    let edited = PromptService::save(&database, &store, &edit).unwrap();
    drop(database);
    let database = Database::open(&root.paths).unwrap();
    let replay = PromptService::save(&database, &store, &edit).unwrap();
    assert_eq!(replay.revision, 1);
    assert_eq!(replay.binding_list[0].revision, 1);
    assert_eq!(
        serde_json::to_value(&replay).unwrap(),
        serde_json::to_value(edited).unwrap()
    );
    let loaded = PromptService::get(&database, created.prompt_id).unwrap();
    assert_eq!(loaded.content.as_bytes(), edit.content.as_bytes());
    assert_eq!(loaded.prompt_type, "custom");
    assert!(!loaded.enabled);
    assert!(!loaded.binding_list[0].enabled);
    assert_eq!(loaded.binding_list[0].sort_order, 7);
    assert_eq!(loaded.content_hash, sha256_bytes(edit.content.as_bytes()));
    let mut changed = edit.clone();
    changed.content.push_str("不同请求不能重用操作 ID");
    assert!(matches!(
        PromptService::save(&database, &store, &changed)
            .unwrap_err()
            .code,
        ErrorCode::OperationIdConflict
    ));
    let count: i64 = database
        .connection
        .lock()
        .unwrap()
        .query_row("SELECT COUNT(1) FROM prompts", [], |row| row.get(0))
        .unwrap();
    assert_eq!(count, 1);
}

#[test]
fn prompt_repository_rejects_out_of_range_revision_before_sql_write() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    let created = PromptService::save(&database, &store, &request()).unwrap();
    let mut edit = request();
    edit.operation_id = Uuid::new_v4();
    edit.prompt_id = Some(created.prompt_id);
    edit.expected_revision = u64::MAX;
    let guard = ExportContentGuard::new(&[] as &[&[u8]]).unwrap();
    let error = database
        .transaction(|transaction| Database::save_prompt_in_transaction(transaction, &edit, &guard))
        .expect_err("超范围 Prompt 版本不得折叠为负数");
    assert!(matches!(error.code, ErrorCode::InvalidInput));
    let unchanged = database.get_prompt(created.prompt_id).unwrap();
    assert_eq!(unchanged.revision, 0);
    assert_eq!(unchanged.content, request().content);
}

#[test]
fn prompt_editor_rejects_stale_service_or_binding_and_rolls_back_content_and_receipt() {
    let root = TestRoot::new();
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    let database = Database::open(&root.paths).unwrap();
    let mut edit = request();
    let saved = PromptService::save(&database, &store, &edit).unwrap();
    edit.operation_id = Uuid::new_v4();
    edit.prompt_id = Some(saved.prompt_id);
    edit.content = "# 第一版编辑".into();
    edit.binding_patch_list[0].enabled = false;
    let current = PromptService::save(&database, &store, &edit).unwrap();
    // 资源已更新时，即便绑定补丁仍是旧版本，也不能先覆盖正文。
    edit.operation_id = Uuid::new_v4();
    edit.content = "不得写入的旧草稿".into();
    assert!(matches!(
        PromptService::save(&database, &store, &edit)
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    ));
    edit.expected_revision = current.revision;
    edit.binding_patch_list[0].enabled = true;
    assert!(matches!(
        PromptService::save(&database, &store, &edit)
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    ));
    let loaded = PromptService::get(&database, saved.prompt_id).unwrap();
    assert_eq!(
        serde_json::to_value(loaded).unwrap(),
        serde_json::to_value(current).unwrap()
    );
    let receipt_count: i64 = database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT COUNT(1) FROM operations WHERE operation_id=?1",
            [edit.operation_id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(receipt_count, 0);
    edit.operation_id = Uuid::new_v4();
    edit.binding_patch_list[0].expected_revision = 1;
    edit.binding_patch_list
        .push(edit.binding_patch_list[0].clone());
    assert!(matches!(
        PromptService::save(&database, &store, &edit)
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    ));
    assert!(matches!(
        PromptService::get(&database, Uuid::new_v4())
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    ));
}
