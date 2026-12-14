use super::*;

pub(super) fn mark_verified(database: &Database, provider_id: Uuid) {
    // 仅用于隔离数据库的历史状态回归，不构成生产资格证明。
    database.transaction(|transaction| {
        transaction.execute(
            "UPDATE providers SET route_eligibility='allowed',verification_state='verified',verified_at=123,verification_source='isolated-fixture' WHERE id=?1",
            [provider_id.to_string()],
        )?;
        Ok(())
    }).unwrap();
}

pub(super) fn assert_verification(database: &Database, provider_id: Uuid, is_verified: bool) {
    let actual: (String, String, Option<i64>, Option<String>) = database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT route_eligibility,verification_state,verified_at,verification_source FROM providers WHERE id=?1",
            [provider_id.to_string()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap();
    let expected = if is_verified {
        (
            "allowed".into(),
            "verified".into(),
            Some(123),
            Some("isolated-fixture".into()),
        )
    } else {
        ("unknown".into(), "unverified".into(), None, None)
    };
    assert_eq!(actual, expected);
}

#[test]
fn provider_verification_identity_changes_exclude_existing_queue_and_alias_after_reopen() {
    for field in ["category", "protocol", "base_url", "auth_type"] {
        let root = TestRoot::new();
        let database = Database::open(&root.paths).unwrap();
        let create = create_request("核验目标");
        let provider = ProviderService::save(&database, &create).unwrap();
        let fallback = ProviderService::save(&database, &create_request("后备 Provider")).unwrap();
        mark_verified(&database, provider.provider_id);
        mark_verified(&database, fallback.provider_id);
        database.transaction(|transaction| {
            transaction.execute("INSERT INTO tool_bindings(tool_id,mode,route_provider_id,updated_at) VALUES('codex','aggregation',?1,0)", [provider.provider_id.to_string()])?;
            for (order, id) in [provider.provider_id, fallback.provider_id].iter().enumerate() {
                transaction.execute("INSERT INTO routing_members(tool_id,provider_id,member_type,sort_order) VALUES('codex',?1,'failover',?2)", rusqlite::params![id.to_string(), order as i64])?;
                transaction.execute("INSERT INTO routing_members(tool_id,provider_id,member_type,sort_order,is_default) VALUES('codex',?1,'aggregation',?2,?3)", rusqlite::params![id.to_string(), order as i64,order==0])?;
            }
            transaction.execute("INSERT INTO routing_model_aliases(tool_id,alias,provider_id,model_id,updated_at) VALUES('codex','pinned',?1,'model-a',0)", [provider.provider_id.to_string()])?;
            Ok(())
        }).unwrap();
        assert_eq!(
            database
                .select_route_provider(&ToolId::Codex, "pinned", &[])
                .unwrap()
                .provider_id,
            provider.provider_id
        );
        let mut update = ProviderWriteRequest {
            operation_id: Uuid::new_v4(),
            provider_id: Some(provider.provider_id),
            ..create
        };
        match field {
            "category" => update.patch.category = ProviderCategory::Local,
            "protocol" => update.patch.protocol = Protocol::OpenaiChat,
            "base_url" => update.patch.base_url = "https://changed.example.invalid/v1".into(),
            "auth_type" => update.patch.auth_type = AuthType::ApiKey,
            _ => unreachable!(),
        }
        let saved = ProviderService::save(&database, &update).unwrap();
        assert!(matches!(saved.route_eligibility, RouteEligibility::Unknown));
        assert!(matches!(
            saved.verification_state,
            VerificationState::Unverified
        ));
        assert_verification(&database, provider.provider_id, false);
        database
            .transaction(|transaction| {
                transaction.execute(
                    "UPDATE tool_bindings SET mode='routing' WHERE tool_id='codex'",
                    [],
                )?;
                Ok(())
            })
            .unwrap();
        assert_eq!(
            database
                .select_route_provider(&ToolId::Codex, "model-a", &[])
                .unwrap()
                .provider_id,
            fallback.provider_id
        );
        database
            .transaction(|transaction| {
                transaction.execute(
                    "UPDATE tool_bindings SET mode='aggregation' WHERE tool_id='codex'",
                    [],
                )?;
                Ok(())
            })
            .unwrap();
        assert!(matches!(
            database
                .select_route_provider(&ToolId::Codex, "pinned", &[])
                .unwrap_err()
                .code,
            ErrorCode::RouteNotFound
        ));
        assert_eq!(
            database
                .get_routing_queue(&ToolId::Codex)
                .unwrap()
                .member_list
                .len(),
            2
        );
        drop(database);
        let database = Database::open(&root.paths).unwrap();
        assert_verification(&database, provider.provider_id, false);
        assert!(matches!(
            database
                .select_route_provider(&ToolId::Codex, "pinned", &[])
                .unwrap_err()
                .code,
            ErrorCode::RouteNotFound
        ));
        // 幂等重放不能再次修改核验状态，避免撤销后续独立核验。
        mark_verified(&database, provider.provider_id);
        assert_eq!(
            ProviderService::save(&database, &update).unwrap().revision,
            saved.revision
        );
        assert_verification(&database, provider.provider_id, true);
    }
}

#[test]
fn provider_verification_cosmetic_edits_and_sort_preserve_connection_evidence() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let create = create_request("连接不变");
    let provider = ProviderService::save(&database, &create).unwrap();
    mark_verified(&database, provider.provider_id);
    let update = ProviderWriteRequest {
        operation_id: Uuid::new_v4(),
        provider_id: Some(provider.provider_id),
        patch: ProviderPatch {
            name: "名称已改".into(),
            name_zh: Some("中文名已改".into()),
            ..create.patch
        },
        ..create
    };
    let saved = ProviderService::save(&database, &update).unwrap();
    assert_verification(&database, provider.provider_id, true);
    database
        .reorder_providers(&ProviderReorderRequest {
            operation_id: Uuid::new_v4(),
            item_list: vec![ProviderReorderItem {
                provider_id: provider.provider_id,
                expected_revision: saved.revision,
            }],
            confirm: true,
        })
        .unwrap();
    assert_verification(&database, provider.provider_id, true);
}

#[test]
fn provider_reorder_persists_across_database_reopen() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let first = ProviderService::save(&database, &create_request("顺序一")).unwrap();
    let second = ProviderService::save(&database, &create_request("顺序二")).unwrap();

    let error = database
        .reorder_providers(&ProviderReorderRequest {
            operation_id: Uuid::new_v4(),
            item_list: vec![ProviderReorderItem {
                provider_id: second.provider_id,
                expected_revision: second.revision,
            }],
            confirm: true,
        })
        .unwrap_err();
    assert!(matches!(error.code, ErrorCode::Conflict));

    database
        .reorder_providers(&ProviderReorderRequest {
            operation_id: Uuid::new_v4(),
            item_list: vec![
                ProviderReorderItem {
                    provider_id: second.provider_id,
                    expected_revision: second.revision,
                },
                ProviderReorderItem {
                    provider_id: first.provider_id,
                    expected_revision: first.revision,
                },
            ],
            confirm: true,
        })
        .unwrap();

    let before_reopen = database.list_providers(None, None, 10).unwrap();
    assert_eq!(
        before_reopen
            .items
            .iter()
            .map(|item| item.provider_id)
            .collect::<Vec<_>>(),
        vec![second.provider_id, first.provider_id]
    );
    drop(database);

    let reopened = Database::open(&root.paths).unwrap();
    let after_reopen = reopened.list_providers(None, None, 10).unwrap();
    assert_eq!(
        after_reopen
            .items
            .iter()
            .map(|item| item.provider_id)
            .collect::<Vec<_>>(),
        vec![second.provider_id, first.provider_id]
    );
}

#[test]
fn provider_verification_outer_commit_failure_rolls_back_identity_evidence_and_operation_receipt() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let create = create_request("外层提交失败");
    let provider = ProviderService::save(&database, &create).unwrap();
    mark_verified(&database, provider.provider_id);
    let mut update = ProviderWriteRequest {
        operation_id: Uuid::new_v4(),
        provider_id: Some(provider.provider_id),
        ..create
    };
    update.patch.base_url = "https://changed.example.invalid/v1".into();
    let error = database
        .transaction(|transaction| {
            Database::save_provider_in_transaction(transaction, &update)?;
            transaction.pragma_update(None, "defer_foreign_keys", true)?;
            transaction.execute(
                "INSERT INTO mcp_bindings(mcp_id,tool_id,enabled) VALUES(?1,'codex',1)",
                [Uuid::new_v4().to_string()],
            )?;
            Ok(())
        })
        .unwrap_err();
    assert!(matches!(error.code, ErrorCode::DatabaseCommitFailed));
    assert_verification(&database, provider.provider_id, true);
    assert_eq!(
        database
            .get_provider(provider.provider_id)
            .unwrap()
            .base_url,
        provider.base_url
    );
    // 同一操作 ID 可以重试，失败事务没有留下已完成收据。
    let saved = ProviderService::save(&database, &update).unwrap();
    assert_eq!(saved.revision, 1);
    assert_verification(&database, provider.provider_id, false);
}

#[test]
fn provider_verification_stale_revision_and_late_model_failure_preserve_original_evidence() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let create = create_request("事务边界");
    let provider = ProviderService::save(&database, &create).unwrap();
    mark_verified(&database, provider.provider_id);
    let mut update = ProviderWriteRequest {
        operation_id: Uuid::new_v4(),
        provider_id: Some(provider.provider_id),
        expected_revision: 1,
        ..create
    };
    update.patch.base_url = "https://changed.example.invalid/v1".into();
    assert!(matches!(
        ProviderService::save(&database, &update).unwrap_err().code,
        ErrorCode::Conflict
    ));
    assert_verification(&database, provider.provider_id, true);
    update.expected_revision = 0;
    update.patch.models = vec!["reject-me".into()];
    database.connection.lock().unwrap().execute_batch("CREATE TRIGGER reject_verification_model BEFORE INSERT ON provider_models WHEN NEW.model_id='reject-me' BEGIN SELECT RAISE(ABORT,'isolated model failure'); END").unwrap();
    assert!(ProviderService::save(&database, &update).is_err());
    assert_verification(&database, provider.provider_id, true);
    drop(database);
    let database = Database::open(&root.paths).unwrap();
    assert_verification(&database, provider.provider_id, true);
    let unchanged = database.get_provider(provider.provider_id).unwrap();
    assert_eq!(unchanged.base_url, provider.base_url);
    assert_eq!(unchanged.revision, provider.revision);
    assert_eq!(unchanged.models, provider.models);
}
