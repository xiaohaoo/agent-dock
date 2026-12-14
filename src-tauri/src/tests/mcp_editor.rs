use super::*;
use crate::domain::mcp::McpSetEnabledRequest;

#[test]
fn mcp_editor_reopens_exact_record_and_replays_save_without_duplicate_or_revision_change() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开隔离数据库");
    let create_request = McpWriteRequest {
        operation_id: Uuid::new_v4(),
        mcp_id: None,
        expected_revision: 0,
        name: "独立编辑器".into(),
        description: Some("本地配置".into()),
        config: McpConfig {
            command: Some("node".into()),
            argument_list: vec!["server.js".into()],
            url: None,
            credential_slot_list: vec![McpCredentialSlot {
                slot: "api_key".into(),
                kind: "api_key".into(),
            }],
            native_options: None,
        },
        binding_patch_list: vec![McpBindingPatch {
            tool_id: ToolId::Codex,
            enabled: true,
            expected_revision: 0,
        }],
        confirm: true,
    };
    let created = McpService::save(
        &database,
        &MemoryCredentialStore(Mutex::new(HashMap::new())),
        &create_request,
    )
    .expect("创建配置与绑定");
    drop(database);
    let database = Database::open(&root.paths).expect("重开数据库");
    let replay = McpService::save(
        &database,
        &MemoryCredentialStore(Mutex::new(HashMap::new())),
        &create_request,
    )
    .expect("响应丢失后原 ID 重试");
    assert_eq!(replay.mcp_id, created.mcp_id);
    assert_eq!(replay.revision, 0);
    assert_eq!(replay.binding_list[0].revision, 0);
    let edit_request = McpWriteRequest {
        operation_id: Uuid::new_v4(),
        mcp_id: Some(created.mcp_id),
        expected_revision: 0,
        name: "已修改服务".into(),
        description: None,
        config: create_request.config.clone(),
        binding_patch_list: vec![McpBindingPatch {
            tool_id: ToolId::Codex,
            enabled: false,
            expected_revision: 0,
        }],
        confirm: true,
    };
    McpService::save(
        &database,
        &MemoryCredentialStore(Mutex::new(HashMap::new())),
        &edit_request,
    )
    .expect("按独立版本保存服务及绑定");
    drop(database);
    let database = Database::open(&root.paths).expect("编辑后重开数据库");
    let replay = McpService::save(
        &database,
        &MemoryCredentialStore(Mutex::new(HashMap::new())),
        &edit_request,
    )
    .expect("编辑按原 ID 重试");
    assert_eq!(replay.revision, 1);
    assert_eq!(replay.binding_list[0].revision, 1);
    assert!(!replay.binding_list[0].enabled);
    let loaded = McpService::get(&database, created.mcp_id).expect("不依赖列表读取编辑基线");
    assert_eq!(loaded.name, "已修改服务");
    assert_eq!(
        serde_json::to_value(loaded.config).expect("配置编码"),
        serde_json::to_value(&create_request.config).expect("原配置编码")
    );
    assert_eq!(loaded.revision, replay.revision);
    assert_eq!(loaded.binding_list[0].revision, 1);
    let page = McpService::list(
        &database,
        &McpListRequest {
            query: None,
            cursor: None,
            limit: 20,
        },
    )
    .expect("重读列表确认没有重复创建");
    assert_eq!(page.items.len(), 1);

    let mut changed_request = edit_request.clone();
    changed_request.name = "相同 ID 不同补丁".into();
    assert!(matches!(
        McpService::save(
            &database,
            &MemoryCredentialStore(Mutex::new(HashMap::new())),
            &changed_request
        )
        .expect_err("收据禁止不同请求重用 ID")
        .code,
        ErrorCode::OperationIdConflict
    ));
    changed_request.operation_id = Uuid::new_v4();
    assert!(matches!(
        McpService::save(
            &database,
            &MemoryCredentialStore(Mutex::new(HashMap::new())),
            &changed_request
        )
        .expect_err("过期服务版本不能覆盖")
        .code,
        ErrorCode::Conflict
    ));
    changed_request.expected_revision = 1;
    assert!(matches!(
        McpService::save(
            &database,
            &MemoryCredentialStore(Mutex::new(HashMap::new())),
            &changed_request
        )
        .expect_err("过期绑定版本回滚服务更新")
        .code,
        ErrorCode::Conflict
    ));
    let unchanged = McpService::get(&database, created.mcp_id).expect("读取冲突后的配置");
    assert_eq!(unchanged.name, "已修改服务");
    assert_eq!(unchanged.revision, 1);
    assert_eq!(unchanged.binding_list[0].revision, 1);
    assert!(!unchanged.binding_list[0].enabled);
    assert!(matches!(
        McpService::get(&database, Uuid::new_v4())
            .expect_err("缺失服务返回稳定错误")
            .code,
        ErrorCode::NotFound
    ));
}

#[test]
fn mcp_editor_rejects_corrupt_binding_revision_instead_of_using_zero() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let request = McpWriteRequest {
        operation_id: Uuid::new_v4(),
        mcp_id: None,
        expected_revision: 0,
        name: "损坏版本夹具".into(),
        description: None,
        config: McpConfig {
            command: Some("node".into()),
            argument_list: Vec::new(),
            url: None,
            credential_slot_list: Vec::new(),
            native_options: None,
        },
        binding_patch_list: vec![McpBindingPatch {
            tool_id: ToolId::Codex,
            enabled: true,
            expected_revision: 0,
        }],
        confirm: true,
    };
    let created = McpService::save(
        &database,
        &MemoryCredentialStore(Mutex::new(HashMap::new())),
        &request,
    )
    .unwrap();
    database
        .connection
        .lock()
        .unwrap()
        .execute_batch("PRAGMA ignore_check_constraints = ON")
        .unwrap();
    database
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE mcp_bindings SET revision=-1 WHERE mcp_id=?1",
            [created.mcp_id.to_string()],
        )
        .unwrap();
    assert!(McpService::get(&database, created.mcp_id).is_err());
}

#[test]
fn mcp_revision_inputs_outside_sqlite_range_fail_before_any_write() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let request = McpWriteRequest {
        operation_id: Uuid::new_v4(),
        mcp_id: None,
        expected_revision: 0,
        name: "版本边界夹具".into(),
        description: None,
        config: McpConfig {
            command: Some("node".into()),
            argument_list: Vec::new(),
            url: None,
            credential_slot_list: Vec::new(),
            native_options: None,
        },
        binding_patch_list: vec![McpBindingPatch {
            tool_id: ToolId::Codex,
            enabled: true,
            expected_revision: 0,
        }],
        confirm: true,
    };
    let created = McpService::save(
        &database,
        &MemoryCredentialStore(Mutex::new(HashMap::new())),
        &request,
    )
    .unwrap();
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));

    let mut edit = request.clone();
    edit.operation_id = Uuid::new_v4();
    edit.mcp_id = Some(created.mcp_id);
    edit.expected_revision = u64::MAX;
    assert!(matches!(
        McpService::save(&database, &store, &edit)
            .expect_err("超范围 MCP 版本不得折叠为负数")
            .code,
        ErrorCode::InvalidInput
    ));

    let binding_revision = created.binding_list[0].revision;
    let set_error = McpService::set_enabled(
        &database,
        &McpSetEnabledRequest {
            operation_id: Uuid::new_v4(),
            mcp_id: created.mcp_id,
            tool_id: ToolId::Codex,
            expected_revision: u64::MAX,
            enabled: false,
            confirm: true,
        },
    )
    .expect_err("超范围绑定版本不得折叠为负数");
    assert!(matches!(set_error.code, ErrorCode::InvalidInput));

    let delete_error = database
        .delete_mcp(Uuid::new_v4(), created.mcp_id, u64::MAX, true)
        .expect_err("超范围删除版本不得折叠为负数");
    assert!(matches!(delete_error.code, ErrorCode::InvalidInput));

    let unchanged = database.get_mcp(created.mcp_id).unwrap();
    assert_eq!(unchanged.revision, 0);
    assert_eq!(unchanged.binding_list[0].revision, binding_revision);
    assert!(unchanged.binding_list[0].enabled);
}
