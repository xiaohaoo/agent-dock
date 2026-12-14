use super::*;
use crate::{
    application::snapshot_service::SnapshotService,
    domain::snapshot::{SnapshotConflictPolicy, SnapshotImportRequest},
};

#[test]
fn config_snapshot_preview_reports_skill_bindings_from_project_resources() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开测试数据库");
    let mut snapshot = atomic_snapshot_fixture();
    snapshot
        .project_snapshot
        .project_list
        .push(crate::domain::project::ProjectExportItem {
            name: "含 Skill 的项目".into(),
            directory_id: "project-skill-count".into(),
            snapshot: crate::domain::project::ProjectSnapshot {
                tool_list: vec![crate::domain::project::ProjectToolSnapshot {
                    tool_id: crate::domain::ToolId::Codex,
                    mode: crate::domain::ToolMode::Direct,
                    provider_id: None,
                    provider_revision: None,
                    provider_binding: None,
                    resource_snapshot_list: vec![crate::domain::project::ProjectResourceSnapshot {
                        resource_id: Uuid::new_v4(),
                        resource_kind: crate::domain::project::ProjectResourceKind::Skill,
                        revision: 1,
                        binding_revision: 1,
                        enabled: true,
                        target_path: Some(".codex/skills/example".into()),
                        sort_order: 0,
                    }],
                    resource_id_list: Vec::new(),
                    source_revision: 1,
                }],
            },
        });
    let preview = SnapshotService::preview(&database, Uuid::new_v4(), &snapshot)
        .expect("预览含 Skill 的快照");
    assert_eq!(preview.skill_count, 1);
}

#[test]
fn config_snapshot_preview_detects_conflicts_and_keep_local_import_is_idempotent() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开测试数据库");
    ProviderService::save(&database, &create_request("快照 Provider")).expect("创建 Provider");

    let mut snapshot = crate::domain::snapshot::ConfigSnapshot {
        format: crate::domain::snapshot::SNAPSHOT_FORMAT.into(),
        version: 1,
        provider_snapshot: ProviderService::export(
            &database,
            &MemoryCredentialStore(Mutex::new(HashMap::new())),
        )
        .expect("导出 Provider"),
        mcp_snapshot: McpService::export(
            &database,
            &MemoryCredentialStore(Mutex::new(HashMap::new())),
        )
        .expect("导出 MCP"),
        prompt_snapshot: crate::application::prompt_service::PromptService::export(
            &database,
            &MemoryCredentialStore(Mutex::new(HashMap::new())),
        )
        .expect("导出 Prompt"),
        project_snapshot: ProjectService::export(
            &database,
            &MemoryCredentialStore(Mutex::new(HashMap::new())),
        )
        .expect("导出项目"),
    };
    snapshot.provider_snapshot.providers[0].base_url = "https://changed.example.invalid/v1".into();
    let operation_id = Uuid::new_v4();
    let preview = SnapshotService::preview(&database, operation_id, &snapshot).expect("预览快照");
    assert_eq!(preview.status, "conflict");
    assert_eq!(preview.conflict_list.len(), 1);

    let artifact = SnapshotService::encode(&snapshot).expect("编码快照");
    let request = SnapshotImportRequest {
        operation_id,
        archive_base64: artifact.archive_base64.clone(),
        archive_sha256: artifact.archive_sha256.clone(),
        conflict_policy: SnapshotConflictPolicy::KeepLocal,
        resolution_list: Vec::new(),
        preview_only: false,
        confirm: true,
    };
    let result = SnapshotService::import(
        &database,
        &MemoryCredentialStore(Mutex::new(HashMap::new())),
        &request,
    )
    .expect("保留本地导入");
    assert_eq!(result.status, "committed");
    assert_eq!(result.skipped_conflict_count, 1);
    assert_eq!(
        ProviderService::list(&database, None, None, 10)
            .expect("读取 Provider")
            .items
            .len(),
        1
    );
    let replay = SnapshotService::import(
        &database,
        &MemoryCredentialStore(Mutex::new(HashMap::new())),
        &SnapshotImportRequest {
            operation_id,
            archive_base64: artifact.archive_base64.clone(),
            archive_sha256: artifact.archive_sha256.clone(),
            conflict_policy: SnapshotConflictPolicy::KeepLocal,
            resolution_list: Vec::new(),
            preview_only: false,
            confirm: true,
        },
    )
    .expect("重放快照导入");
    assert_eq!(
        replay.imported_provider_count,
        result.imported_provider_count
    );

    let mut tampered = SnapshotService::encode(&snapshot).expect("编码快照");
    tampered.archive_sha256 = "0".repeat(64);
    let tampered_request = SnapshotImportRequest {
        operation_id: Uuid::new_v4(),
        archive_base64: tampered.archive_base64,
        archive_sha256: tampered.archive_sha256,
        conflict_policy: SnapshotConflictPolicy::PreviewOnly,
        resolution_list: Vec::new(),
        preview_only: true,
        confirm: true,
    };
    assert!(
        SnapshotService::import(
            &database,
            &MemoryCredentialStore(Mutex::new(HashMap::new())),
            &tampered_request
        )
        .is_err()
    );
}

#[test]
fn config_snapshot_rejects_duplicate_resource_identities_before_preview_or_write() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开测试数据库");
    let mut snapshot = atomic_snapshot_fixture();
    snapshot
        .provider_snapshot
        .providers
        .push(snapshot.provider_snapshot.providers[0].clone());
    let operation_id = Uuid::new_v4();
    let error = SnapshotService::preview(&database, operation_id, &snapshot)
        .expect_err("重复 Provider 身份必须在预览边界拒绝");
    assert!(matches!(error.code, crate::domain::ErrorCode::InvalidInput));

    let mut mcp_snapshot = atomic_snapshot_fixture();
    mcp_snapshot
        .mcp_snapshot
        .mcp_list
        .push(mcp_snapshot.mcp_snapshot.mcp_list[0].clone());
    let error = SnapshotService::preview(&database, Uuid::new_v4(), &mcp_snapshot)
        .expect_err("重复 MCP 身份必须在预览边界拒绝");
    assert!(matches!(error.code, crate::domain::ErrorCode::InvalidInput));

    let mut prompt_snapshot = atomic_snapshot_fixture();
    prompt_snapshot
        .prompt_snapshot
        .prompt_list
        .push(prompt_snapshot.prompt_snapshot.prompt_list[0].clone());
    let error = SnapshotService::preview(&database, Uuid::new_v4(), &prompt_snapshot)
        .expect_err("重复 Prompt 身份必须在预览边界拒绝");
    assert!(matches!(error.code, crate::domain::ErrorCode::InvalidInput));

    let mut project_snapshot = atomic_snapshot_fixture();
    project_snapshot
        .project_snapshot
        .project_list
        .push(project_snapshot.project_snapshot.project_list[0].clone());
    let error =
        SnapshotService::encode(&project_snapshot).expect_err("重复项目目录必须在编码边界拒绝");
    assert!(matches!(error.code, crate::domain::ErrorCode::InvalidInput));
}

#[test]
fn config_snapshot_failure_rolls_back_resources_and_retries_same_operation_after_reopen() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开测试数据库");
    let snapshot = atomic_snapshot_fixture();
    let artifact = SnapshotService::encode(&snapshot).expect("编码快照");
    database
        .connection
        .lock()
        .expect("数据库锁")
        .execute_batch(
            "CREATE TRIGGER fail_snapshot_mcp BEFORE INSERT ON mcp_servers BEGIN SELECT RAISE(FAIL, 'injected snapshot failure'); END;",
        )
        .expect("注入 MCP 失败");
    let operation_id = Uuid::new_v4();
    let request = SnapshotImportRequest {
        operation_id,
        archive_base64: artifact.archive_base64,
        archive_sha256: artifact.archive_sha256,
        conflict_policy: SnapshotConflictPolicy::KeepLocal,
        resolution_list: Vec::new(),
        preview_only: false,
        confirm: true,
    };
    let error = SnapshotService::import(
        &database,
        &MemoryCredentialStore(Mutex::new(HashMap::new())),
        &request,
    )
    .expect_err("MCP 注入失败应停止快照导入");
    assert!(!error.message.is_empty());
    assert_eq!(error.operation_id, Some(operation_id));
    let provider_count: u32 = database
        .connection
        .lock()
        .expect("数据库锁")
        .query_row(
            "SELECT COUNT(*) FROM providers WHERE name='部分失败 Provider'",
            [],
            |row| row.get(0),
        )
        .expect("读取 Provider");
    assert_eq!(provider_count, 0);
    let status = database
        .operation_status(operation_id)
        .expect("读取父操作状态");
    assert!(matches!(
        status.status,
        crate::domain::operation::OperationStatus::Failed
    ));
    assert_eq!(status.progress_current, 0);
    assert!(matches!(
        status.recovery_state,
        crate::domain::operation::RecoveryState::None
    ));
    let child_count: u32 = database
        .connection
        .lock()
        .expect("数据库锁")
        .query_row(
            "SELECT COUNT(*) FROM operations WHERE operation_id!=?1",
            [operation_id.to_string()],
            |row| row.get(0),
        )
        .expect("读取子操作数量");
    assert_eq!(child_count, 0);
    database
        .connection
        .lock()
        .expect("数据库锁")
        .execute_batch("DROP TRIGGER fail_snapshot_mcp")
        .expect("移除注入故障");
    drop(database);
    let database = Database::open(&root.paths).expect("重开数据库");
    let result = SnapshotService::import(
        &database,
        &MemoryCredentialStore(Mutex::new(HashMap::new())),
        &request,
    )
    .expect("复用操作 ID 重试");
    assert_eq!(
        (
            result.imported_provider_count,
            result.imported_mcp_count,
            result.imported_prompt_count,
            result.imported_project_count
        ),
        (1, 1, 1, 1)
    );
    let replay = SnapshotService::import(
        &database,
        &MemoryCredentialStore(Mutex::new(HashMap::new())),
        &request,
    )
    .expect("重放已提交结果");
    assert_eq!(
        serde_json::to_value(&result).unwrap(),
        serde_json::to_value(replay).unwrap()
    );
    let next_request = SnapshotImportRequest {
        operation_id: Uuid::new_v4(),
        ..request.clone()
    };
    let repeat = SnapshotService::import(
        &database,
        &MemoryCredentialStore(Mutex::new(HashMap::new())),
        &next_request,
    )
    .expect("新操作导入同内容");
    assert_eq!(
        (
            repeat.imported_provider_count,
            repeat.imported_mcp_count,
            repeat.imported_prompt_count,
            repeat.imported_project_count
        ),
        (0, 0, 0, 0)
    );
    let export = SnapshotService::export(
        &database,
        &MemoryCredentialStore(Mutex::new(HashMap::new())),
    )
    .expect("从一致性读事务导出四类资源");
    let destination_root = TestRoot::new();
    let destination = Database::open(&destination_root.paths).expect("打开第二个导入目标");
    let round_trip = SnapshotService::import(
        &destination,
        &MemoryCredentialStore(Mutex::new(HashMap::new())),
        &SnapshotImportRequest {
            operation_id: Uuid::new_v4(),
            archive_base64: export.archive_base64,
            archive_sha256: export.archive_sha256,
            conflict_policy: SnapshotConflictPolicy::KeepLocal,
            resolution_list: Vec::new(),
            preview_only: false,
            confirm: true,
        },
    )
    .expect("导入真实导出归档");
    assert_eq!(round_trip.imported_project_count, 1);
    assert_eq!(
        serde_json::to_value(database.collect_config_snapshot().expect("读取源对象")).unwrap(),
        serde_json::to_value(destination.collect_config_snapshot().expect("读取目标对象")).unwrap(),
    );
}

#[test]
fn config_snapshot_rechecks_conflicts_after_preview_and_retains_local_content() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let snapshot = atomic_snapshot_fixture();
    let operation_id = Uuid::new_v4();
    assert!(
        SnapshotService::preview(&database, operation_id, &snapshot)
            .expect("首次预览")
            .conflict_list
            .is_empty()
    );
    let mut patch = create_request(&snapshot.provider_snapshot.providers[0].name);
    patch.patch.base_url = "https://local.example.invalid/v1".into();
    let local = ProviderService::save(&database, &patch).expect("预览后新增同名本地配置");
    let artifact = SnapshotService::encode(&snapshot).expect("编码快照");
    let request = SnapshotImportRequest {
        operation_id,
        archive_base64: artifact.archive_base64,
        archive_sha256: artifact.archive_sha256,
        conflict_policy: SnapshotConflictPolicy::KeepLocal,
        resolution_list: Vec::new(),
        preview_only: false,
        confirm: true,
    };
    let result = SnapshotService::import(
        &database,
        &MemoryCredentialStore(Mutex::new(HashMap::new())),
        &request,
    )
    .expect("写事务内重新预检");
    assert_eq!(result.skipped_conflict_count, 1);
    assert_eq!(result.imported_provider_count, 0);
    assert_eq!(
        ProviderService::get(&database, local.provider_id)
            .expect("读取保留对象")
            .base_url,
        local.base_url
    );
    assert_eq!(result.imported_mcp_count, 1);
}

#[test]
fn config_snapshot_invalid_late_resource_fails_before_any_resource_write() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let mut snapshot = atomic_snapshot_fixture();
    snapshot.project_snapshot.project_list[0].directory_id = "../outside".into();
    let artifact = SnapshotService::encode(&snapshot).expect("编码领域输入待校验的归档");
    let request = SnapshotImportRequest {
        operation_id: Uuid::new_v4(),
        archive_base64: artifact.archive_base64,
        archive_sha256: artifact.archive_sha256,
        conflict_policy: SnapshotConflictPolicy::KeepLocal,
        resolution_list: Vec::new(),
        preview_only: false,
        confirm: true,
    };
    let error = SnapshotService::import(
        &database,
        &MemoryCredentialStore(Mutex::new(HashMap::new())),
        &request,
    )
    .expect_err("非法项目目录应拒绝");
    assert!(matches!(error.code, ErrorCode::InvalidInput));
    let current = database.collect_config_snapshot().expect("读取资源");
    assert!(current.provider_snapshot.providers.is_empty());
    assert!(current.mcp_snapshot.mcp_list.is_empty());
    assert!(current.prompt_snapshot.prompt_list.is_empty());
    let status = database
        .operation_status(request.operation_id)
        .expect("读取失败状态");
    assert_eq!(status.progress_current, 0);
    assert!(matches!(
        status.status,
        crate::domain::operation::OperationStatus::Failed
    ));
}

#[test]
fn config_snapshot_parent_result_failure_rolls_back_all_resources_and_child_results() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let artifact = SnapshotService::encode(&atomic_snapshot_fixture()).expect("编码四类资源快照");
    let request = SnapshotImportRequest {
        operation_id: Uuid::new_v4(),
        archive_base64: artifact.archive_base64,
        archive_sha256: artifact.archive_sha256,
        conflict_policy: SnapshotConflictPolicy::KeepLocal,
        resolution_list: Vec::new(),
        preview_only: false,
        confirm: true,
    };
    database.connection.lock().expect("数据库锁").execute_batch(
        "CREATE TRIGGER fail_snapshot_result BEFORE UPDATE ON operations WHEN NEW.operation_kind='sync' AND NEW.status='committed' BEGIN SELECT RAISE(FAIL,'injected result failure'); END;"
    ).expect("注入父结果提交失败");
    assert!(
        SnapshotService::import(
            &database,
            &MemoryCredentialStore(Mutex::new(HashMap::new())),
            &request
        )
        .is_err()
    );
    assert!(
        ProviderService::list(&database, None, None, 10)
            .expect("读取 Provider")
            .items
            .is_empty()
    );
    let count: u32 = database
        .connection
        .lock()
        .expect("数据库锁")
        .query_row("SELECT COUNT(*) FROM operations", [], |row| row.get(0))
        .expect("读取操作数");
    assert_eq!(count, 1);
    let snapshot = database
        .collect_config_snapshot()
        .expect("读取失败后的资源");
    assert!(snapshot.mcp_snapshot.mcp_list.is_empty());
    assert!(snapshot.prompt_snapshot.prompt_list.is_empty());
    assert!(snapshot.project_snapshot.project_list.is_empty());
    database
        .connection
        .lock()
        .expect("数据库锁")
        .execute_batch("DROP TRIGGER fail_snapshot_result")
        .expect("移除故障");
    let saved = SnapshotService::import(
        &database,
        &MemoryCredentialStore(Mutex::new(HashMap::new())),
        &request,
    )
    .expect("重试父提交");
    assert_eq!(saved.imported_provider_count, 1);
    let status = database
        .operation_status(request.operation_id)
        .expect("读取父提交状态");
    assert_eq!(status.progress_current, 4);
    assert!(matches!(
        status.status,
        crate::domain::operation::OperationStatus::Committed
    ));
    let mut mismatch = request.clone();
    // 同一 ID 换归档时必须拒绝，不能覆盖首次结果。
    let empty_root = TestRoot::new();
    let empty_database = Database::open(&empty_root.paths).expect("打开空库");
    let empty = SnapshotService::export(
        &empty_database,
        &MemoryCredentialStore(Mutex::new(HashMap::new())),
    )
    .expect("导出空快照");
    mismatch.archive_base64 = empty.archive_base64;
    mismatch.archive_sha256 = empty.archive_sha256;
    mismatch.conflict_policy = SnapshotConflictPolicy::KeepLocal;
    assert!(matches!(
        SnapshotService::import(
            &database,
            &MemoryCredentialStore(Mutex::new(HashMap::new())),
            &mismatch
        )
        .expect_err("不同归档应冲突")
        .code,
        ErrorCode::OperationIdConflict
    ));
}

#[test]
fn config_snapshot_deferred_commit_failure_rolls_back_then_retries_without_duplicates() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let artifact = SnapshotService::encode(&atomic_snapshot_fixture()).expect("编码快照");
    let request = SnapshotImportRequest {
        operation_id: Uuid::new_v4(),
        archive_base64: artifact.archive_base64,
        archive_sha256: artifact.archive_sha256,
        conflict_policy: SnapshotConflictPolicy::KeepLocal,
        resolution_list: Vec::new(),
        preview_only: false,
        confirm: true,
    };
    database.connection.lock().expect("数据库锁").execute_batch(
        "CREATE TABLE injected_parent(id INTEGER PRIMARY KEY);
         CREATE TABLE injected_child(parent_id INTEGER REFERENCES injected_parent(id) DEFERRABLE INITIALLY DEFERRED);
         CREATE TRIGGER fail_snapshot_commit AFTER UPDATE ON operations WHEN NEW.operation_kind='sync' AND NEW.status='committed' BEGIN INSERT INTO injected_child(parent_id) VALUES(1); END;"
    ).expect("注入真正 COMMIT 时失败的延迟约束");
    let error = SnapshotService::import(
        &database,
        &MemoryCredentialStore(Mutex::new(HashMap::new())),
        &request,
    )
    .expect_err("延迟约束必须导致提交失败");
    assert!(matches!(error.code, ErrorCode::DatabaseCommitFailed));
    let current = database.collect_config_snapshot().expect("读取回滚后资源");
    assert!(current.provider_snapshot.providers.is_empty());
    assert!(current.mcp_snapshot.mcp_list.is_empty());
    assert!(current.prompt_snapshot.prompt_list.is_empty());
    assert!(current.project_snapshot.project_list.is_empty());
    let status = database
        .operation_status(request.operation_id)
        .expect("读取失败操作");
    assert_eq!(status.progress_current, 0);
    assert!(matches!(
        status.status,
        crate::domain::operation::OperationStatus::Failed
    ));
    database.connection.lock().expect("数据库锁").execute_batch("DROP TRIGGER fail_snapshot_commit; DROP TABLE injected_child; DROP TABLE injected_parent;").expect("移除故障");
    let result = SnapshotService::import(
        &database,
        &MemoryCredentialStore(Mutex::new(HashMap::new())),
        &request,
    )
    .expect("复用原 ID 重试");
    assert_eq!(
        (
            result.imported_provider_count,
            result.imported_mcp_count,
            result.imported_prompt_count,
            result.imported_project_count
        ),
        (1, 1, 1, 1)
    );
}

#[test]
fn config_snapshot_concurrent_same_operation_commits_once_and_returns_same_result() {
    let root = TestRoot::new();
    let database = std::sync::Arc::new(Database::open(&root.paths).expect("打开数据库"));
    let artifact = SnapshotService::encode(&atomic_snapshot_fixture()).expect("编码快照");
    let request = SnapshotImportRequest {
        operation_id: Uuid::new_v4(),
        archive_base64: artifact.archive_base64,
        archive_sha256: artifact.archive_sha256,
        conflict_policy: SnapshotConflictPolicy::KeepLocal,
        resolution_list: Vec::new(),
        preview_only: false,
        confirm: true,
    };
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(4));
    let handle_list = (0..4)
        .map(|_| {
            let database = database.clone();
            let request = request.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                barrier.wait();
                SnapshotService::import(
                    &database,
                    &MemoryCredentialStore(Mutex::new(HashMap::new())),
                    &request,
                )
                .expect("并发重放")
            })
        })
        .collect::<Vec<_>>();
    let result_list = handle_list
        .into_iter()
        .map(|handle| handle.join().expect("等待线程"))
        .collect::<Vec<_>>();
    for result in &result_list {
        assert_eq!(
            serde_json::to_value(result).unwrap(),
            serde_json::to_value(&result_list[0]).unwrap()
        );
    }
    let snapshot = database.collect_config_snapshot().expect("读取结果");
    assert_eq!(
        (
            snapshot.provider_snapshot.providers.len(),
            snapshot.mcp_snapshot.mcp_list.len(),
            snapshot.prompt_snapshot.prompt_list.len(),
            snapshot.project_snapshot.project_list.len()
        ),
        (1, 1, 1, 1)
    );
}

#[test]
fn config_snapshot_startup_classifies_atomic_interruption_and_preserves_legacy_progress() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let artifact = SnapshotService::encode(&atomic_snapshot_fixture()).expect("编码快照");
    let request = SnapshotImportRequest {
        operation_id: Uuid::new_v4(),
        archive_base64: artifact.archive_base64,
        archive_sha256: artifact.archive_sha256,
        conflict_policy: SnapshotConflictPolicy::KeepLocal,
        resolution_list: Vec::new(),
        preview_only: false,
        confirm: true,
    };
    database
        .begin_snapshot_operation(&request)
        .expect("登记待执行操作");
    let legacy_id = Uuid::new_v4();
    database.connection.lock().expect("数据库锁").execute(
        "INSERT INTO operations(operation_id,operation_kind,owner_kind,phase,status,progress_current,progress_total,recovery_state,cursor_json,created_at,updated_at) VALUES(?1,'sync','app','failed','failed',3,4,'required','{}',1,1)",
        [legacy_id.to_string()],
    ).expect("登记旧版部分提交记录");
    drop(database);
    let database = Database::open(&root.paths).expect("重开数据库");
    let interrupted = database
        .operation_status(request.operation_id)
        .expect("查询中断操作");
    assert!(matches!(
        interrupted.status,
        crate::domain::operation::OperationStatus::Failed
    ));
    assert_eq!(interrupted.progress_current, 0);
    let legacy = database.operation_status(legacy_id).expect("查询旧版记录");
    assert_eq!(legacy.progress_current, 3);
    assert!(matches!(
        legacy.recovery_state,
        crate::domain::operation::RecoveryState::Required
    ));
    let result = SnapshotService::import(
        &database,
        &MemoryCredentialStore(Mutex::new(HashMap::new())),
        &request,
    )
    .expect("启动后复用 ID 重试");
    assert_eq!(result.imported_provider_count, 1);
}

#[test]
fn config_snapshot_export_reads_one_wal_snapshot_across_resource_types() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let provider =
        ProviderService::save(&database, &create_request("generation-0")).expect("创建 Provider");
    let prompt = crate::application::prompt_service::PromptService::save(
        &database,
        &MemoryCredentialStore(Mutex::new(HashMap::new())),
        &PromptWriteRequest {
            operation_id: Uuid::new_v4(),
            prompt_id: None,
            expected_revision: 0,
            name: "generation-0".into(),
            prompt_type: "project".into(),
            content: "# 指令".into(),
            enabled: true,
            binding_patch_list: Vec::new(),
            confirm: true,
        },
    )
    .expect("创建 Prompt");
    let mut connection = database.connection.lock().expect("数据库锁");
    let transaction = connection.transaction().expect("开始一致性读取");
    let before: String = transaction
        .query_row(
            "SELECT name FROM providers WHERE id=?1",
            [provider.provider_id.to_string()],
            |row| row.get(0),
        )
        .expect("固定 WAL 快照");
    let mut writer = rusqlite::Connection::open(&root.paths.database_path).expect("打开独立写连接");
    let update = writer.transaction().expect("开始外部写事务");
    update
        .execute(
            "UPDATE providers SET name='generation-1' WHERE id=?1",
            [provider.provider_id.to_string()],
        )
        .expect("更新 Provider");
    update
        .execute(
            "UPDATE prompts SET name='generation-1' WHERE id=?1",
            [prompt.prompt_id.to_string()],
        )
        .expect("更新 Prompt");
    update.commit().expect("提交外部写事务");
    let snapshot =
        Database::collect_config_snapshot_in_transaction(&transaction).expect("事务内收集四类资源");
    assert_eq!(snapshot.provider_snapshot.providers[0].name, before);
    assert_eq!(snapshot.prompt_snapshot.prompt_list[0].name, before);
    transaction.commit().expect("完成读取");
    drop(connection);
    let latest = database
        .collect_config_snapshot()
        .expect("开始新的快照读取");
    assert_eq!(latest.provider_snapshot.providers[0].name, "generation-1");
    assert_eq!(latest.prompt_snapshot.prompt_list[0].name, "generation-1");
}

#[test]
fn provider_verification_snapshot_replacement_clears_all_evidence_for_category_only_change() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    let original = atomic_snapshot_fixture();
    SnapshotService::import(
        &database,
        &store,
        &snapshot_resolution_request(&database, &original),
    )
    .unwrap();
    let provider = database
        .list_providers(None, None, 10)
        .unwrap()
        .items
        .remove(0);
    super::provider_verification::mark_verified(&database, provider.provider_id);
    let mut incoming = original;
    incoming.provider_snapshot.providers[0].category = ProviderCategory::Local;
    let request = snapshot_resolution_request(&database, &incoming);
    assert_eq!(request.resolution_list.len(), 1);
    SnapshotService::import(&database, &store, &request).unwrap();
    super::provider_verification::assert_verification(&database, provider.provider_id, false);
    drop(database);
    let database = Database::open(&root.paths).unwrap();
    super::provider_verification::assert_verification(&database, provider.provider_id, false);
}

#[test]
fn snapshot_resolution_replaces_all_kinds_preserving_ids_credentials_and_model_prices() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    let mut original = atomic_snapshot_fixture();
    original.mcp_snapshot.mcp_list[0]
        .config
        .credential_slot_list
        .push(crate::domain::mcp::McpCredentialSlot {
            slot: "key".into(),
            kind: "api_key".into(),
        });
    original.mcp_snapshot.mcp_list[0].binding_list = vec![
        crate::domain::mcp::McpExportBinding {
            tool_id: ToolId::Codex,
            enabled: true,
        },
        crate::domain::mcp::McpExportBinding {
            tool_id: ToolId::ClaudeCode,
            enabled: true,
        },
    ];
    original.prompt_snapshot.prompt_list[0].binding_list = vec![
        crate::domain::prompt::PromptBindingPatch {
            tool_id: ToolId::Codex,
            target_path: "AGENTS.md".into(),
            enabled: true,
            sort_order: 0,
            expected_revision: 0,
        },
        crate::domain::prompt::PromptBindingPatch {
            tool_id: ToolId::ClaudeCode,
            target_path: "CLAUDE.md".into(),
            enabled: true,
            sort_order: 1,
            expected_revision: 0,
        },
    ];
    SnapshotService::import(
        &database,
        &store,
        &snapshot_resolution_request(&database, &original),
    )
    .unwrap();
    let mcp_id: String = database
        .connection
        .lock()
        .unwrap()
        .query_row("SELECT id FROM mcp_servers", [], |row| row.get(0))
        .unwrap();
    let account = format!("mcp/{mcp_id}/key/{}", Uuid::new_v4());
    store
        .0
        .lock()
        .unwrap()
        .insert(account.clone(), b"opaque-snapshot-fixture-secret".to_vec());
    database.transaction(|transaction| {
        transaction.execute("UPDATE providers SET route_eligibility='allowed',verification_state='verified'", [])?;
        transaction.execute("UPDATE provider_models SET input_price_per_million_nano_usd=123,supports_tools=1", [])?;
        transaction.execute("INSERT INTO mcp_credentials(mcp_id,slot,credential_kind,keychain_service,keychain_account,updated_at) SELECT id,'key','api_key','agent-dock',?1,1 FROM mcp_servers", [&account])?;
        Ok(())
    }).unwrap();
    let before = snapshot_resource_revisions(&database);
    let mut incoming = original.clone();
    incoming.provider_snapshot.providers[0].base_url =
        "https://replacement.example.invalid/v1".into();
    incoming.mcp_snapshot.mcp_list[0].description = Some("已替换".into());
    incoming.mcp_snapshot.mcp_list[0].binding_list.truncate(1);
    incoming.mcp_snapshot.mcp_list[0].binding_list[0].enabled = false;
    incoming.prompt_snapshot.prompt_list[0].content = "# 新指令".into();
    incoming.prompt_snapshot.prompt_list[0]
        .binding_list
        .truncate(1);
    incoming.prompt_snapshot.prompt_list[0].binding_list[0].enabled = false;
    incoming.project_snapshot.project_list[0].name = "重命名项目".into();
    let request = snapshot_resolution_request(&database, &incoming);
    assert_eq!(request.resolution_list.len(), 4);
    let result = SnapshotService::import(&database, &store, &request).unwrap();
    assert_eq!(result.replaced_count, 4);
    assert_eq!(result.skipped_conflict_count, 0);
    assert_eq!(
        (
            result.imported_provider_count,
            result.imported_mcp_count,
            result.imported_prompt_count,
            result.imported_project_count
        ),
        (1, 1, 1, 1)
    );
    let after = snapshot_resource_revisions(&database);
    for (before, after) in before.iter().zip(&after) {
        assert_eq!((&before.0, &before.1), (&after.0, &after.1));
        assert_eq!(after.2, before.2 + 1);
    }
    database
        .transaction(|transaction| {
            let eligibility: (String, String) = transaction.query_row(
                "SELECT route_eligibility,verification_state FROM providers",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            assert_eq!(eligibility, ("unknown".into(), "unverified".into()));
            let model: (i64, bool) = transaction.query_row(
                "SELECT input_price_per_million_nano_usd,supports_tools FROM provider_models",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            assert_eq!(model, (123, true));
            let reference: (String, String) = transaction.query_row(
                "SELECT keychain_service,keychain_account FROM mcp_credentials",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            assert_eq!(reference, ("agent-dock".into(), account.clone()));
            for table in ["mcp_bindings", "prompt_bindings"] {
                let binding: (u32, bool, u64) = transaction.query_row(
                    &format!("SELECT count(*),enabled,revision FROM {table}"),
                    [],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )?;
                assert_eq!(binding, (1, false, 1));
            }
            Ok(())
        })
        .unwrap();
    drop(database);
    let database = Database::open(&root.paths).unwrap();
    let replay = SnapshotService::import(&database, &store, &request).unwrap();
    assert_eq!(
        serde_json::to_value(replay).unwrap(),
        serde_json::to_value(result).unwrap()
    );
    assert_eq!(snapshot_resource_revisions(&database), after);
    let mut changed_request = request;
    changed_request.resolution_list[0].choice =
        crate::domain::snapshot::SnapshotResolutionChoice::KeepLocal;
    assert!(matches!(
        SnapshotService::import(&database, &store, &changed_request)
            .unwrap_err()
            .code,
        ErrorCode::OperationIdConflict
    ));
}

#[test]
fn snapshot_resolution_supports_mixed_choices_and_rejects_incomplete_or_duplicate_choices() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let original = atomic_snapshot_fixture();
    SnapshotService::import(
        &database,
        &MemoryCredentialStore(Mutex::new(HashMap::new())),
        &snapshot_resolution_request(&database, &original),
    )
    .unwrap();
    let mut incoming = original.clone();
    incoming.provider_snapshot.providers[0].base_url = "https://keep.example.invalid/v1".into();
    incoming.prompt_snapshot.prompt_list[0].content = "替换 Prompt".into();
    let mut request = snapshot_resolution_request(&database, &incoming);
    assert_eq!(request.resolution_list.len(), 2);
    let mut incomplete = request.clone();
    incomplete.resolution_list.pop();
    assert!(
        SnapshotService::import(
            &database,
            &MemoryCredentialStore(Mutex::new(HashMap::new())),
            &incomplete
        )
        .is_err()
    );
    let mut duplicate = request.clone();
    duplicate.operation_id = Uuid::new_v4();
    duplicate.resolution_list[1] = duplicate.resolution_list[0].clone();
    assert!(
        SnapshotService::import(
            &database,
            &MemoryCredentialStore(Mutex::new(HashMap::new())),
            &duplicate
        )
        .is_err()
    );
    request.operation_id = Uuid::new_v4();
    request
        .resolution_list
        .iter_mut()
        .find(|item| item.resource_kind == "provider")
        .unwrap()
        .choice = crate::domain::snapshot::SnapshotResolutionChoice::KeepLocal;
    let result = SnapshotService::import(
        &database,
        &MemoryCredentialStore(Mutex::new(HashMap::new())),
        &request,
    )
    .unwrap();
    assert_eq!(result.replaced_count, 1);
    assert_eq!(result.skipped_conflict_count, 1);
    let current = database.collect_config_snapshot().unwrap();
    assert_eq!(
        current.provider_snapshot.providers[0].base_url,
        original.provider_snapshot.providers[0].base_url
    );
    assert_eq!(
        current.prompt_snapshot.prompt_list[0].content,
        "替换 Prompt"
    );
}

#[test]
fn snapshot_resolution_rejects_stale_preview_and_rolls_back_replacements_on_failure() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let original = atomic_snapshot_fixture();
    SnapshotService::import(
        &database,
        &MemoryCredentialStore(Mutex::new(HashMap::new())),
        &snapshot_resolution_request(&database, &original),
    )
    .unwrap();
    let mut incoming = original.clone();
    incoming.provider_snapshot.providers[0].base_url = "https://replace.example.invalid/v1".into();
    incoming.prompt_snapshot.prompt_list[0].content = "新指令".into();
    let request = snapshot_resolution_request(&database, &incoming);
    database
        .transaction(|transaction| {
            transaction.execute(
                "UPDATE prompts SET content='外部编辑',revision=revision+1",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    assert!(matches!(
        SnapshotService::import(
            &database,
            &MemoryCredentialStore(Mutex::new(HashMap::new())),
            &request
        )
        .unwrap_err()
        .code,
        ErrorCode::Conflict
    ));
    assert_eq!(
        database
            .collect_config_snapshot()
            .unwrap()
            .prompt_snapshot
            .prompt_list[0]
            .content,
        "外部编辑"
    );
    let request = snapshot_resolution_request(&database, &incoming);
    let before = snapshot_resource_revisions(&database);
    database.connection.lock().unwrap().execute_batch("CREATE TRIGGER fail_replace_prompt BEFORE UPDATE ON prompts BEGIN SELECT RAISE(FAIL, 'injected replacement failure'); END;").unwrap();
    assert!(
        SnapshotService::import(
            &database,
            &MemoryCredentialStore(Mutex::new(HashMap::new())),
            &request
        )
        .is_err()
    );
    assert_eq!(snapshot_resource_revisions(&database), before);
    assert_eq!(
        database
            .collect_config_snapshot()
            .unwrap()
            .provider_snapshot
            .providers[0]
            .base_url,
        original.provider_snapshot.providers[0].base_url
    );
    database
        .connection
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER fail_replace_prompt")
        .unwrap();
    assert_eq!(
        SnapshotService::import(
            &database,
            &MemoryCredentialStore(Mutex::new(HashMap::new())),
            &request
        )
        .unwrap()
        .replaced_count,
        2
    );
}

#[test]
fn snapshot_resolution_rejects_ambiguous_local_names_and_incompatible_credentials() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    let mut original = atomic_snapshot_fixture();
    original.mcp_snapshot.mcp_list[0]
        .config
        .credential_slot_list
        .push(crate::domain::mcp::McpCredentialSlot {
            slot: "key".into(),
            kind: "api_key".into(),
        });
    SnapshotService::import(
        &database,
        &store,
        &snapshot_resolution_request(&database, &original),
    )
    .unwrap();
    let mcp_id: String = database
        .connection
        .lock()
        .unwrap()
        .query_row("SELECT id FROM mcp_servers", [], |row| row.get(0))
        .unwrap();
    let account = format!("mcp/{mcp_id}/key/{}", Uuid::new_v4());
    store
        .0
        .lock()
        .unwrap()
        .insert(account.clone(), b"opaque-snapshot-fixture-secret".to_vec());
    database.transaction(|transaction| {
        transaction.execute("INSERT INTO mcp_credentials(mcp_id,slot,credential_kind,keychain_service,keychain_account,updated_at) SELECT id,'key','api_key','agent-dock',?1,1 FROM mcp_servers", [&account])?;
        Ok(())
    }).unwrap();
    let mut incoming = original.clone();
    incoming.mcp_snapshot.mcp_list[0]
        .config
        .credential_slot_list
        .clear();
    let request = snapshot_resolution_request(&database, &incoming);
    assert!(matches!(
        SnapshotService::import(&database, &store, &request)
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    ));
    let mut duplicate = create_request(&original.provider_snapshot.providers[0].name);
    duplicate.patch.base_url = "https://duplicate.example.invalid".into();
    ProviderService::save(&database, &duplicate).unwrap();
    assert!(matches!(
        SnapshotService::preview(&database, Uuid::new_v4(), &original)
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    ));
}

#[test]
fn snapshot_resolution_keeps_legacy_request_hash_and_replays_legacy_result() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let snapshot = atomic_snapshot_fixture();
    let mut request = snapshot_resolution_request(&database, &snapshot);
    request.conflict_policy = SnapshotConflictPolicy::KeepLocal;
    let result = SnapshotService::import(
        &database,
        &MemoryCredentialStore(Mutex::new(HashMap::new())),
        &request,
    )
    .unwrap();
    let legacy_hash = crate::platform::filesystem::sha256_bytes(&serde_json::to_vec(&serde_json::json!({
        "archiveSha256":request.archive_sha256,"conflictPolicy":"keep_local","previewOnly":false,"confirm":true,
    })).unwrap());
    database.transaction(|transaction| {
        transaction.execute("UPDATE operations SET cursor_json=json_remove(json_set(cursor_json,'$.requestHash',?2),'$.result.replacedCount') WHERE operation_id=?1", rusqlite::params![request.operation_id.to_string(), legacy_hash])?;
        Ok(())
    }).unwrap();
    let replay = SnapshotService::import(
        &database,
        &MemoryCredentialStore(Mutex::new(HashMap::new())),
        &request,
    )
    .unwrap();
    assert_eq!(
        serde_json::to_value(replay).unwrap(),
        serde_json::to_value(result).unwrap()
    );
}

fn snapshot_resolution_request(
    database: &Database,
    snapshot: &crate::domain::snapshot::ConfigSnapshot,
) -> SnapshotImportRequest {
    let operation_id = Uuid::new_v4();
    let preview = SnapshotService::preview(database, operation_id, snapshot).unwrap();
    let artifact = SnapshotService::encode(snapshot).unwrap();
    SnapshotImportRequest {
        operation_id,
        archive_base64: artifact.archive_base64,
        archive_sha256: artifact.archive_sha256,
        conflict_policy: SnapshotConflictPolicy::AskEach,
        resolution_list: preview
            .conflict_list
            .into_iter()
            .map(|item| crate::domain::snapshot::SnapshotResolution {
                resource_kind: item.resource_kind,
                identity: item.identity,
                incoming_hash: item.incoming_hash,
                existing_hash: item.existing_hash,
                choice: crate::domain::snapshot::SnapshotResolutionChoice::ReplaceLocal,
            })
            .collect(),
        preview_only: false,
        confirm: true,
    }
}

fn snapshot_resource_revisions(database: &Database) -> Vec<(String, String, u64)> {
    database.transaction(|transaction| {
        let mut statement = transaction.prepare("SELECT 'provider',id,revision FROM providers UNION ALL SELECT 'mcp',id,revision FROM mcp_servers UNION ALL SELECT 'prompt',id,revision FROM prompts UNION ALL SELECT 'project',id,revision FROM projects ORDER BY 1")?;
        Ok(statement.query_map([], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?)))?.collect::<Result<Vec<_>,_>>()?)
    }).unwrap()
}

fn atomic_snapshot_fixture() -> crate::domain::snapshot::ConfigSnapshot {
    let mut snapshot = crate::domain::snapshot::ConfigSnapshot {
        format: crate::domain::snapshot::SNAPSHOT_FORMAT.into(),
        version: 1,
        provider_snapshot: crate::domain::ProviderExport {
            format: "agent-dock-provider-snapshot".into(),
            version: 1,
            providers: vec![crate::domain::ProviderExportItem {
                name: "部分失败 Provider".into(),
                name_zh: None,
                category: crate::domain::ProviderCategory::Custom,
                protocol: crate::domain::Protocol::OpenaiChat,
                base_url: "https://partial.example.invalid/v1".into(),
                auth_type: crate::domain::AuthType::None,
                models: vec!["model".into()],
                enabled: true,
            }],
        },
        mcp_snapshot: crate::domain::mcp::McpExport {
            format: "agent-dock-mcp-snapshot".into(),
            version: 1,
            mcp_list: vec![crate::domain::mcp::McpExportItem {
                name: "故障 MCP".into(),
                description: None,
                config: crate::domain::mcp::McpConfig {
                    command: Some("mcp".into()),
                    argument_list: Vec::new(),
                    url: None,
                    credential_slot_list: Vec::new(),
                    native_options: None,
                },
                binding_list: Vec::new(),
            }],
        },
        prompt_snapshot: crate::domain::prompt::PromptExport {
            format: "agent-dock-prompt-snapshot".into(),
            version: 1,
            prompt_list: Vec::new(),
        },
        project_snapshot: crate::domain::project::ProjectExport {
            format: "agent-dock-project-snapshot".into(),
            version: 2,
            project_list: Vec::new(),
        },
    };
    snapshot
        .prompt_snapshot
        .prompt_list
        .push(crate::domain::prompt::PromptExportItem {
            name: "事务 Prompt".into(),
            prompt_type: "project".into(),
            content: "# 指令".into(),
            enabled: true,
            binding_list: Vec::new(),
        });
    snapshot
        .project_snapshot
        .project_list
        .push(crate::domain::project::ProjectExportItem {
            name: "事务项目".into(),
            directory_id: "projects/atomic".into(),
            snapshot: ProjectSnapshot {
                tool_list: Vec::new(),
            },
        });
    snapshot
}
