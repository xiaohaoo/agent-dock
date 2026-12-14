use super::TestRoot;
use crate::{
    application::tool_service::ToolService,
    domain::{ConfigIntent, ConfigWriteRequest, ErrorCode, ToolId, ToolMode},
    repository::Database,
};
use uuid::Uuid;

fn request(operation_id: Uuid, expected_revision: u64, mode: ToolMode) -> ConfigWriteRequest {
    ConfigWriteRequest {
        operation_id,
        tool_id: ToolId::Codex,
        expected_revision,
        expected_file_hashes: Vec::new(),
        intent: ConfigIntent::SetMode { mode },
        confirm: true,
    }
}

#[test]
fn tool_mode_commits_internal_binding_and_marks_native_projection_pending() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    database
        .transaction(|transaction| {
            transaction.execute(
                "INSERT INTO tool_bindings(tool_id,mode,revision,updated_at) VALUES('codex','direct',0,0)",
                [],
            )?;
            Ok(())
        })
        .expect("创建工具绑定");

    let operation_id = Uuid::new_v4();
    let first = ToolService::set_mode(&database, &request(operation_id, 0, ToolMode::Routing))
        .expect("提交内部模式");
    assert_eq!(first.status, "committed_pending_native_projection");
    assert_eq!(
        ToolService::set_mode(&database, &request(operation_id, 0, ToolMode::Routing))
            .expect("幂等回放")
            .status,
        "committed_pending_native_projection"
    );
    let binding = database.tool_binding(&ToolId::Codex).expect("读取工具绑定");
    assert!(matches!(binding.mode, ToolMode::Routing));
    assert_eq!(binding.revision, 1);
    assert!(binding.native_projection_pending);
    let status = database
        .operation_status(operation_id)
        .expect("读取操作状态");
    assert!(matches!(
        status.status,
        crate::domain::operation::OperationStatus::Committed
    ));
    assert!(matches!(
        status.recovery_state,
        crate::domain::operation::RecoveryState::None
    ));
}

#[test]
fn tool_mode_rejects_stale_revision_and_native_hashes() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    database
        .transaction(|transaction| {
            transaction.execute(
                "INSERT INTO tool_bindings(tool_id,mode,revision,updated_at) VALUES('codex','direct',2,0)",
                [],
            )?;
            Ok(())
        })
        .expect("创建工具绑定");
    let stale = ToolService::set_mode(&database, &request(Uuid::new_v4(), 1, ToolMode::Routing))
        .expect_err("旧版本应冲突");
    assert!(matches!(stale.code, ErrorCode::Conflict));

    let mut with_hash = request(Uuid::new_v4(), 2, ToolMode::Routing);
    with_hash
        .expected_file_hashes
        .push(crate::domain::FileHashExpectation {
            path_id: "codex.config".into(),
            sha256: None,
        });
    let error = ToolService::set_mode(&database, &with_hash).expect_err("内部切换不应接收原生哈希");
    assert!(matches!(error.code, ErrorCode::InvalidInput));
}

#[test]
fn tool_mode_rejects_revision_increment_overflow_before_updating_binding() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    database
        .transaction(|transaction| {
            transaction.execute(
                "INSERT INTO tool_bindings(tool_id,mode,revision,updated_at) VALUES('codex','direct',?1,0)",
                [i64::MAX],
            )?;
            Ok(())
        })
        .expect("创建边界版本工具绑定");

    let error = ToolService::set_mode(
        &database,
        &request(Uuid::new_v4(), i64::MAX as u64, ToolMode::Routing),
    )
    .expect_err("工具绑定版本达到 SQLite 上限时不得先执行更新");
    assert!(matches!(error.code, ErrorCode::Conflict));
    let revision: i64 = database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT revision FROM tool_bindings WHERE tool_id='codex'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(revision, i64::MAX);
}
