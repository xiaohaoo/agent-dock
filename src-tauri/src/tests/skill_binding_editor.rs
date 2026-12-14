use super::*;
use crate::application::skill_service::SkillService;

fn create_skill(database: &Database) -> Uuid {
    let skill_id = Uuid::new_v4();
    database.transaction(|transaction| {
        transaction.execute("INSERT INTO skills(id,name,install_path,enabled,revision,created_at,updated_at) VALUES(?1,'绑定编辑','skills/editor',1,7,1,1)", [skill_id.to_string()])?;
        Ok(())
    }).unwrap();
    skill_id
}

fn request(skill_id: Uuid) -> SkillBindingWriteRequest {
    SkillBindingWriteRequest {
        operation_id: Uuid::new_v4(),
        skill_id,
        tool_id: ToolId::Codex,
        target_path: "skills/绑定-编辑".into(),
        expected_revision: 0,
        expected_binding_exists: Some(false),
        enabled: true,
        confirm: true,
    }
}

fn assert_no_receipt(database: &Database, operation_id: Uuid) {
    let count: i64 = database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT COUNT(1) FROM operations WHERE operation_id=?1",
            [operation_id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(count, 0);
}

#[test]
fn skill_binding_editor_create_and_edit_reopen_and_replay_without_repeating_revision() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let create = request(create_skill(&database));
    let created = SkillService::set_binding(&database, &create).unwrap();
    assert_eq!(created.revision, 7);
    assert_eq!(created.binding_list[0].revision, 0);
    assert_eq!(created.binding_list[0].sync_status, "pending");
    drop(database);
    let database = Database::open(&root.paths).unwrap();
    assert_eq!(
        SkillService::set_binding(&database, &create).unwrap(),
        created
    );
    let mut edit = create.clone();
    edit.operation_id = Uuid::new_v4();
    edit.expected_binding_exists = Some(true);
    edit.enabled = false;
    let edited = SkillService::set_binding(&database, &edit).unwrap();
    assert_eq!(edited.revision, 7);
    assert_eq!(edited.binding_list[0].revision, 1);
    assert!(!edited.binding_list[0].enabled);
    drop(database);
    let database = Database::open(&root.paths).unwrap();
    assert_eq!(database.skill(create.skill_id).unwrap(), edited);
    assert_eq!(SkillService::set_binding(&database, &edit).unwrap(), edited);
    // 即使状态已变化，原新增收据仍优先重放，不能再次应用请求。
    assert_eq!(
        SkillService::set_binding(&database, &create).unwrap(),
        created
    );
    assert_eq!(database.skill(create.skill_id).unwrap(), edited);
    edit.enabled = true;
    assert!(matches!(
        SkillService::set_binding(&database, &edit)
            .unwrap_err()
            .code,
        ErrorCode::OperationIdConflict
    ));
}

#[test]
fn skill_binding_editor_create_rejects_concurrent_revision_zero_binding_without_receipt() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let mut create = request(create_skill(&database));
    let existing = SkillService::set_binding(&database, &create).unwrap();
    create.operation_id = Uuid::new_v4();
    create.enabled = false;
    assert!(matches!(
        SkillService::set_binding(&database, &create)
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    ));
    assert_eq!(database.skill(create.skill_id).unwrap(), existing);
    assert_no_receipt(&database, create.operation_id);
    // 未声明存在性时，保留历史调用的 upsert 行为。
    create.expected_binding_exists = None;
    let legacy_update = SkillService::set_binding(&database, &create).unwrap();
    assert_eq!(legacy_update.binding_list[0].revision, 1);
    assert!(!legacy_update.binding_list[0].enabled);
}

#[test]
fn skill_binding_editor_edit_missing_or_stale_binding_does_not_create_or_leave_receipt() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let mut edit = request(create_skill(&database));
    edit.expected_binding_exists = Some(true);
    assert!(matches!(
        SkillService::set_binding(&database, &edit)
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    ));
    assert!(
        database
            .skill(edit.skill_id)
            .unwrap()
            .binding_list
            .is_empty()
    );
    assert_no_receipt(&database, edit.operation_id);
    let mut create = edit.clone();
    create.operation_id = Uuid::new_v4();
    create.expected_binding_exists = Some(false);
    let baseline = SkillService::set_binding(&database, &create).unwrap();
    edit.expected_revision = 1;
    edit.enabled = false;
    assert!(matches!(
        SkillService::set_binding(&database, &edit)
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    ));
    assert_eq!(database.skill(edit.skill_id).unwrap(), baseline);
    assert_no_receipt(&database, edit.operation_id);
    database
        .transaction(|transaction| {
            transaction.execute(
                "DELETE FROM skill_bindings WHERE skill_id=?1",
                [edit.skill_id.to_string()],
            )?;
            Ok(())
        })
        .unwrap();
    edit.expected_revision = 0;
    assert!(matches!(
        SkillService::set_binding(&database, &edit)
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    ));
    assert!(
        database
            .skill(edit.skill_id)
            .unwrap()
            .binding_list
            .is_empty()
    );
    assert_no_receipt(&database, edit.operation_id);
}

#[test]
fn skill_binding_editor_preserves_global_target_ownership_and_rolls_back_receipt_failure() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let first = request(create_skill(&database));
    SkillService::set_binding(&database, &first).unwrap();
    let second = request(create_skill(&database));
    assert!(matches!(
        SkillService::set_binding(&database, &second)
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    ));
    assert!(
        database
            .skill(second.skill_id)
            .unwrap()
            .binding_list
            .is_empty()
    );
    assert_no_receipt(&database, second.operation_id);
    database.connection.lock().unwrap().execute_batch("CREATE TEMP TRIGGER reject_binding_receipt BEFORE INSERT ON operations BEGIN SELECT RAISE(ABORT,'synthetic receipt failure'); END;").unwrap();
    let mut update = first.clone();
    update.operation_id = Uuid::new_v4();
    update.expected_binding_exists = Some(true);
    update.enabled = false;
    assert!(SkillService::set_binding(&database, &update).is_err());
    let current = database.skill(first.skill_id).unwrap();
    assert!(current.binding_list[0].enabled);
    assert_eq!(current.binding_list[0].revision, 0);
    assert_no_receipt(&database, update.operation_id);
    database
        .connection
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER reject_binding_receipt;")
        .unwrap();
    assert_eq!(
        SkillService::set_binding(&database, &update)
            .unwrap()
            .binding_list[0]
            .revision,
        1
    );
}

#[test]
fn skill_binding_editor_legacy_json_hash_and_receipt_remain_compatible() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let mut create = request(create_skill(&database));
    create.expected_binding_exists = None;
    let legacy_json = format!(
        r#"{{"operationId":"{}","skillId":"{}","toolId":"codex","targetPath":"skills/绑定-编辑","expectedRevision":0,"enabled":true,"confirm":true}}"#,
        create.operation_id, create.skill_id
    );
    let parsed: SkillBindingWriteRequest = serde_json::from_str(&legacy_json).unwrap();
    assert!(parsed.expected_binding_exists.is_none());
    assert_eq!(serde_json::to_string(&parsed).unwrap(), legacy_json);
    let saved = SkillService::set_binding(&database, &parsed).unwrap();
    // 用旧结构的独立 JSON 哈希重建历史收据，验证升级后仍能原 ID 重放。
    let old_hash = crate::platform::filesystem::sha256_bytes(legacy_json.as_bytes());
    let cursor = serde_json::json!({"requestHash": old_hash, "result": saved}).to_string();
    database
        .transaction(|transaction| {
            transaction.execute(
                "UPDATE operations SET cursor_json=?1 WHERE operation_id=?2",
                rusqlite::params![cursor, parsed.operation_id.to_string()],
            )?;
            Ok(())
        })
        .unwrap();
    assert_eq!(
        SkillService::set_binding(&database, &parsed).unwrap(),
        saved
    );
    let mut invalid = create;
    invalid.expected_binding_exists = Some(false);
    invalid.expected_revision = 1;
    assert!(matches!(
        SkillService::set_binding(&database, &invalid)
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    ));
    for path in ["../outside", "/absolute", "bad\\path", "bad\u{0085}path"] {
        invalid.expected_revision = 0;
        invalid.target_path = path.into();
        assert!(matches!(
            invalid.validate().unwrap_err().code,
            ErrorCode::InvalidInput
        ));
    }
    invalid.target_path = "中".repeat(67);
    assert!(matches!(
        invalid.validate().unwrap_err().code,
        ErrorCode::InvalidInput
    ));
}
