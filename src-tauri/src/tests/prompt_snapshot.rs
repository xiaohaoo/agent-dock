use super::*;
use crate::{
    application::prompt_service::PromptService,
    domain::{
        ToolId,
        prompt::{
            PromptBindingPatch, PromptExport, PromptExportItem, PromptImportRequest,
            PromptListRequest,
        },
    },
};

#[test]
fn prompt_snapshot_import_replay_does_not_duplicate_items() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开测试数据库");
    let operation_id = Uuid::new_v4();
    let request = PromptImportRequest {
        operation_id,
        confirm: true,
        snapshot: PromptExport {
            format: "agent-dock-prompt-snapshot".into(),
            version: 1,
            prompt_list: vec![PromptExportItem {
                name: "项目约定".into(),
                prompt_type: "project".into(),
                content: "使用现有实现风格".into(),
                enabled: true,
                binding_list: Vec::new(),
            }],
        },
    };

    let first = PromptService::import(
        &database,
        &MemoryCredentialStore(Mutex::new(HashMap::new())),
        &request,
    )
    .expect("首次导入");
    let replay = PromptService::import(
        &database,
        &MemoryCredentialStore(Mutex::new(HashMap::new())),
        &request,
    )
    .expect("重放导入");
    let page = PromptService::list(
        &database,
        &PromptListRequest {
            query: None,
            cursor: None,
            limit: 10,
        },
    )
    .expect("读取导入结果");

    assert_eq!(
        first.imported_list[0].prompt_id,
        replay.imported_list[0].prompt_id
    );
    assert_eq!(page.items.len(), 1);
}

#[test]
fn prompt_snapshot_import_rolls_back_the_whole_batch_on_validation_failure() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开测试数据库");
    let request = PromptImportRequest {
        operation_id: Uuid::new_v4(),
        confirm: true,
        snapshot: PromptExport {
            format: "agent-dock-prompt-snapshot".into(),
            version: 1,
            prompt_list: vec![
                PromptExportItem {
                    name: "第一条".into(),
                    prompt_type: "project".into(),
                    content: "保留或回滚".into(),
                    enabled: true,
                    binding_list: Vec::new(),
                },
                PromptExportItem {
                    name: "第二条".into(),
                    prompt_type: "project".into(),
                    content: "重复绑定应失败".into(),
                    enabled: true,
                    binding_list: vec![
                        PromptBindingPatch {
                            tool_id: ToolId::Codex,
                            target_path: "AGENTS.md".into(),
                            enabled: true,
                            sort_order: 0,
                            expected_revision: 0,
                        },
                        PromptBindingPatch {
                            tool_id: ToolId::Codex,
                            target_path: "AGENTS.md".into(),
                            enabled: true,
                            sort_order: 1,
                            expected_revision: 0,
                        },
                    ],
                },
            ],
        },
    };

    assert!(
        PromptService::import(
            &database,
            &MemoryCredentialStore(Mutex::new(HashMap::new())),
            &request
        )
        .is_err()
    );
    let page = PromptService::list(
        &database,
        &PromptListRequest {
            query: None,
            cursor: None,
            limit: 10,
        },
    )
    .expect("读取导入结果");
    assert!(page.items.is_empty());
}
