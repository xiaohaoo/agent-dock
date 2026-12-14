use super::provider_verification::{assert_verification, mark_verified};
use super::*;
use crate::{
    application::portable_snapshot_service::PortableSnapshotContent,
    domain::{portable_import::*, portable_preview::*, portable_snapshot::*},
};
use std::collections::BTreeSet;

fn choices(incoming: &PortableSnapshot, local: &PortableSnapshot) -> Vec<PortableImportSelection> {
    super::portable_import::selections(incoming, local, PortableImportChoice::UseIncoming)
}
fn authorization(list: &[PortableImportSelection]) -> BTreeSet<(PortableObjectKind, Uuid)> {
    list.iter()
        .filter(|item| {
            matches!(
                item.kind,
                PortableObjectKind::Provider | PortableObjectKind::Mcp
            ) && item.choice == PortableImportChoice::UseIncoming
        })
        .map(|item| (item.kind, Uuid::parse_str(&item.identity).unwrap()))
        .collect()
}
fn apply(
    database: &Database,
    local: &PortableSnapshot,
    incoming: &PortableSnapshot,
) -> Result<String, CommandError> {
    let list = choices(incoming, local);
    let credential_hash = fingerprint(&database.export_credential_inventory()?).unwrap();
    database.transaction(|transaction| {
        Database::apply_portable_metadata_in_transaction(
            transaction,
            local,
            incoming,
            &list,
            &authorization(&list),
            &credential_hash,
        )
        .map(|applied| applied.target_metadata_sha256)
    })
}
fn capture(database: &Database, root: &TestRoot) -> PortableSnapshot {
    super::portable_snapshot::capture(database, root).snapshot
}

#[test]
fn portable_metadata_provider_preset_import_tracks_changed_fields_before_model_staging() {
    let root = TestRoot::new();
    let (database, _) = super::portable_export::fixture(&root);
    let preset = ProviderService::apply_preset(
        &database,
        &crate::domain::preset::ProviderPresetApplyRequest {
            operation_id: Uuid::new_v4(),
            preset_id: "deepseek".into(),
            confirm: true,
        },
    )
    .unwrap();
    let local = capture(&database, &root);
    let mut incoming = local.clone();
    incoming
        .provider_list
        .iter_mut()
        .find(|item| item.id == preset.provider_id)
        .unwrap()
        .name_zh = Some("导入自定义名称".into());
    apply(&database, &local, &incoming).unwrap();
    let local = capture(&database, &root);
    let mut incoming = local.clone();
    incoming
        .provider_list
        .iter_mut()
        .find(|item| item.id == preset.provider_id)
        .unwrap()
        .name_zh = preset.name_zh;
    apply(&database, &local, &incoming).unwrap();
    let preview = ProviderService::preset_update_preview(&database, preset.provider_id)
        .unwrap()
        .unwrap();
    assert_eq!(
        preview
            .field_list
            .iter()
            .filter(|field| field.is_user_owned)
            .map(|field| field.field.as_str())
            .collect::<Vec<_>>(),
        ["nameZh"]
    );
}

#[test]
fn portable_metadata_project_provider_binding_rebases_source_revision_and_preserves_saved_model_selection()
 {
    let root = TestRoot::new();
    let (database, _) = super::portable_export::fixture(&root);
    let local = capture(&database, &root);
    let mut incoming = local.clone();
    incoming.tool_provider_binding_list[0].revision = 100;
    incoming.tool_provider_binding_list[0].sort_order = 99;
    incoming.project_list[0].name = "含模型的远端项目".into();
    let binding = incoming.project_list[0].snapshot.tool_list[0]
        .provider_binding
        .as_mut()
        .unwrap();
    binding.revision = Some(100);
    binding.configuration.as_mut().unwrap().enabled = false;
    let expected_configuration = binding.configuration.clone();
    apply(&database, &local, &incoming).unwrap();
    let actual = capture(&database, &root);
    assert_eq!(actual.tool_provider_binding_list[0].revision, 101);
    let binding = actual.project_list[0].snapshot.tool_list[0]
        .provider_binding
        .as_ref()
        .unwrap();
    assert_eq!(binding.revision, Some(101));
    assert_eq!(binding.configuration, expected_configuration);
    assert!(actual.tool_provider_binding_list[0].enabled);
}

#[test]
fn portable_metadata_project_provider_binding_rejects_ambiguous_device_revision_and_missing_model()
{
    let root = TestRoot::new();
    let (database, _) = super::portable_export::fixture(&root);
    let local = capture(&database, &root);
    let mut incoming = local.clone();
    incoming.tool_provider_binding_list[0].revision = 100;
    incoming.tool_provider_binding_list[0].sort_order = 99;
    incoming.project_list[0].name = "冲突模型项目".into();
    let mut list = choices(&incoming, &local);
    list.iter_mut()
        .find(|item| item.kind == PortableObjectKind::ToolProviderBinding)
        .unwrap()
        .choice = PortableImportChoice::KeepLocal;
    let mut plan = PortableImportPlan::build(&incoming, &local, &list).unwrap();
    assert!(matches!(
        plan.rebase_versions(&local, &incoming).unwrap_err().code,
        ErrorCode::Conflict
    ));
    incoming.project_list[0].snapshot.tool_list[0]
        .provider_binding
        .as_mut()
        .unwrap()
        .configuration
        .as_mut()
        .unwrap()
        .model_mapping
        .insert("default".into(), "missing-model".into());
    assert!(matches!(
        incoming.validate().unwrap_err().code,
        ErrorCode::Conflict
    ));
}

#[test]
fn provider_verification_portable_import_preserves_cosmetics_and_invalidates_category_only_change()
{
    let root = TestRoot::new();
    let (database, _) = super::portable_export::fixture(&root);
    let local = capture(&database, &root);
    let provider_id = local.provider_list[0].id;
    mark_verified(&database, provider_id);
    let incoming = changed_snapshot(&local);
    apply(&database, &local, &incoming).unwrap();
    assert_verification(&database, provider_id, true);
    let local = capture(&database, &root);
    let mut incoming = local.clone();
    incoming.provider_list[0].category = ProviderCategory::Local;
    apply(&database, &local, &incoming).unwrap();
    assert_verification(&database, provider_id, false);
    drop(database);
    let database = Database::open(&root.paths).unwrap();
    assert_verification(&database, provider_id, false);
}

#[test]
fn provider_verification_portable_import_late_failure_rolls_back_identity_and_evidence() {
    let root = TestRoot::new();
    let (database, _) = super::portable_export::fixture(&root);
    let local = capture(&database, &root);
    let provider_id = local.provider_list[0].id;
    mark_verified(&database, provider_id);
    let mut incoming = changed_snapshot(&local);
    incoming.provider_list[0].base_url = "https://changed.example.invalid/v1".into();
    database.connection.lock().unwrap().execute_batch("CREATE TRIGGER reject_verification_price BEFORE UPDATE ON model_pricing BEGIN SELECT RAISE(ABORT,'isolated late failure'); END").unwrap();
    assert!(apply(&database, &local, &incoming).is_err());
    assert_verification(&database, provider_id, true);
    assert_eq!(
        metadata_fingerprint(&capture(&database, &root)).unwrap(),
        metadata_fingerprint(&local).unwrap()
    );
}

#[test]
fn portable_metadata_replaced_prompt_clears_both_native_source_fields_and_kept_content_preserves_them()
 {
    let root = TestRoot::new();
    let (database, _) = super::portable_export::fixture(&root);
    let local = capture(&database, &root);
    let id = local.prompt_list[0].id.to_string();
    let apply_prompt = |local: &PortableSnapshot, incoming: &PortableSnapshot| {
        let selection_list: Vec<_> = choices(incoming, local)
            .into_iter()
            .filter(|item| item.kind == PortableObjectKind::Prompt)
            .collect();
        let credential_hash = fingerprint(&database.export_credential_inventory()?).unwrap();
        database.transaction(|transaction| {
            Database::apply_portable_metadata_in_transaction(
                transaction,
                local,
                incoming,
                &selection_list,
                &BTreeSet::new(),
                &credential_hash,
            )
            .map(|_| ())
        })
    };
    database
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE prompts SET source_path='C:/isolated/CLAUDE.md',source_hash=?2 WHERE id=?1",
            rusqlite::params![id, "f".repeat(64)],
        )
        .unwrap();
    apply_prompt(&local, &local).unwrap();
    let source: (Option<String>, Option<String>) = database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT source_path,source_hash FROM prompts WHERE id=?1",
            [&id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(source.0.as_deref(), Some("C:/isolated/CLAUDE.md"));
    assert_eq!(source.1, Some("f".repeat(64)));
    let local = capture(&database, &root);
    let mut incoming = local.clone();
    incoming.prompt_list[0].content = "Changed incoming body".into();
    incoming.prompt_list[0].content_hash =
        crate::platform::filesystem::sha256_bytes(incoming.prompt_list[0].content.as_bytes());
    apply_prompt(&local, &incoming).unwrap();
    let source: (Option<String>, Option<String>) = database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT source_path,source_hash FROM prompts WHERE id=?1",
            [&id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert!(source.0.is_none() && source.1.is_none());
}
fn materialize(root: &TestRoot, content: &PortableSnapshotContent) {
    // 仅隔离测试发布真实字节；不将此帮助函数作为生产资源发布/恢复实现。
    for (path, body) in &content.resource_map {
        let relative = path.strip_prefix("resources/").unwrap();
        let target = root.paths.config_dir.join(relative);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        crate::platform::filesystem::write_private_file(&target, body).unwrap();
    }
}
pub(super) fn changed_snapshot(local: &PortableSnapshot) -> PortableSnapshot {
    let mut incoming = local.clone();
    incoming.provider_list[0].name = "导入后的 Provider".into();
    incoming.provider_list[0].model_list[0].display_name = Some("导入模型".into());
    incoming.tool_binding_list[0].revision += 7;
    incoming.tool_provider_binding_list[0].sort_order += 3;
    incoming.mcp_list[0].description = Some("导入后的 MCP".into());
    incoming.prompt_list[0].content = "# 导入正文\n".into();
    incoming.prompt_list[0].content_hash =
        crate::platform::filesystem::sha256_bytes(incoming.prompt_list[0].content.as_bytes());
    incoming.skill_repo_list[0].branch = "imported-branch".into();
    incoming.skill_list[0].name = "导入后的 Skill".into();
    incoming.project_list[0].name = "导入后的项目".into();
    incoming.project_list[0].snapshot.tool_list[0].source_revision =
        incoming.tool_binding_list[0].revision;
    incoming.pricing_list[0].price.input_per_million_nano_usd = Some(12345);
    incoming.routing_list[0].policy.idle_timeout_seconds += 1;
    incoming.validate().unwrap();
    incoming
}

#[test]
fn portable_metadata_real_ten_kind_import_retains_ids_prices_and_resources_without_device_state() {
    let source = TestRoot::new();
    let (source_database, _) = super::portable_export::fixture(&source);
    let content = super::portable_snapshot::capture(&source_database, &source);
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let local = capture(&database, &root);
    materialize(&root, &content);
    let list = choices(&content.snapshot, &local);
    assert_eq!(list.len(), 10);
    let inventory = fingerprint(&database.export_credential_inventory().unwrap()).unwrap();
    let result = database
        .transaction(|transaction| {
            Database::apply_portable_metadata_in_transaction(
                transaction,
                &local,
                &content.snapshot,
                &list,
                &BTreeSet::new(),
                &inventory,
            )
        })
        .unwrap();
    assert_eq!(result.object_count, 10);
    let actual = capture(&database, &root);
    assert_eq!(
        metadata_fingerprint(&actual).unwrap(),
        result.target_metadata_sha256
    );
    assert!(
        compare_snapshots(&content.snapshot, &actual)
            .unwrap()
            .iter()
            .all(|item| item.state == PortableObjectState::Identical)
    );
    assert_eq!(
        super::portable_snapshot::capture(&database, &root).resource_map,
        content.resource_map
    );
    let connection = database.connection.lock().unwrap();
    for table in [
        "provider_credentials",
        "mcp_credentials",
        "route_credentials",
        "provider_health",
    ] {
        let count: i64 = connection
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(count, 0);
    }
    let state: (String, String) = connection
        .query_row(
            "SELECT route_eligibility,verification_state FROM providers",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(state, ("unknown".into(), "unverified".into()));
    let skill_state: (String, Option<String>) = connection
        .query_row(
            "SELECT sync_status,last_synced_hash FROM skill_bindings",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(skill_state, ("pending".into(), None));
    drop(connection);
    let repeated = capture(&database, &root);
    assert!(choices(&content.snapshot, &repeated).is_empty());
    apply(&database, &repeated, &content.snapshot).unwrap();
    drop(database);
    let reopened = Database::open(&root.paths).unwrap();
    assert_eq!(
        metadata_fingerprint(&capture(&reopened, &root)).unwrap(),
        result.target_metadata_sha256
    );
}

#[test]
fn portable_metadata_updates_all_kinds_and_rebases_current_project_references_atomically() {
    let root = TestRoot::new();
    let (database, _) = super::portable_export::fixture(&root);
    let local = capture(&database, &root);
    let incoming = changed_snapshot(&local);
    assert_eq!(choices(&incoming, &local).len(), 10);
    let expected = apply(&database, &local, &incoming).unwrap();
    let actual = capture(&database, &root);
    assert_eq!(metadata_fingerprint(&actual).unwrap(), expected);
    assert!(actual.provider_list[0].revision > local.provider_list[0].revision);
    assert!(
        actual.provider_list[0].model_list[0].revision
            > local.provider_list[0].model_list[0].revision
    );
    assert_eq!(
        actual.mcp_list[0].binding_list[0].revision,
        local.mcp_list[0].binding_list[0].revision
    );
    assert_eq!(
        actual.pricing_list[0].price.input_per_million_nano_usd,
        Some(12345)
    );
    let project = &actual.project_list[0].snapshot.tool_list[0];
    assert_eq!(
        project.provider_revision,
        Some(actual.provider_list[0].revision)
    );
    assert_eq!(
        project.source_revision,
        actual.tool_binding_list[0].revision
    );
    assert_eq!(
        project.provider_binding.as_ref().unwrap().revision,
        Some(actual.tool_provider_binding_list[0].revision)
    );
    for resource in &project.resource_snapshot_list {
        let revision = match resource.resource_kind {
            crate::domain::project::ProjectResourceKind::Mcp => actual.mcp_list[0].revision,
            crate::domain::project::ProjectResourceKind::Prompt => actual.prompt_list[0].revision,
            crate::domain::project::ProjectResourceKind::Skill => actual.skill_list[0].revision,
        };
        assert_eq!(resource.revision, revision);
    }
    let connection = database.connection.lock().unwrap();
    assert_eq!(
        connection
            .query_row("SELECT COUNT(*) FROM provider_credentials", [], |row| row
                .get::<_, i64>(
                0
            ))
            .unwrap(),
        1
    );
    assert_eq!(
        connection
            .query_row("SELECT last_error FROM provider_health", [], |row| row
                .get::<_, String>(
                0
            ))
            .unwrap(),
        "HEALTH_STATE_MARKER"
    );
}

#[test]
fn portable_metadata_catches_unversioned_external_edits_and_changed_credential_references() {
    let root = TestRoot::new();
    let (database, _) = super::portable_export::fixture(&root);
    let local = capture(&database, &root);
    let incoming = changed_snapshot(&local);
    database
        .connection
        .lock()
        .unwrap()
        .execute("UPDATE prompts SET name='外部更名'", [])
        .unwrap();
    assert!(matches!(
        apply(&database, &local, &incoming).unwrap_err().code,
        ErrorCode::ExternalModified
    ));
    let local = capture(&database, &root);
    let incoming = changed_snapshot(&local);
    let list = choices(&incoming, &local);
    let inventory = fingerprint(&database.export_credential_inventory().unwrap()).unwrap();
    let provider_id = local.provider_list[0].id;
    let new_account = format!("provider/{provider_id}/api_key/{}", Uuid::new_v4());
    database
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE provider_credentials SET keychain_account=?1",
            [new_account],
        )
        .unwrap();
    let error = database
        .transaction(|transaction| {
            Database::apply_portable_metadata_in_transaction(
                transaction,
                &local,
                &incoming,
                &list,
                &authorization(&list),
                &inventory,
            )
        })
        .err()
        .unwrap();
    assert!(matches!(error.code, ErrorCode::ExternalModified));
    assert_eq!(
        metadata_fingerprint(&capture(&database, &root)).unwrap(),
        metadata_fingerprint(&local).unwrap()
    );
}

#[test]
fn portable_metadata_late_failure_rolls_back_savepoint_even_when_outer_transaction_continues() {
    let root = TestRoot::new();
    let (database, _) = super::portable_export::fixture(&root);
    let local = capture(&database, &root);
    let incoming = changed_snapshot(&local);
    let list = choices(&incoming, &local);
    let inventory = fingerprint(&database.export_credential_inventory().unwrap()).unwrap();
    database.connection.lock().unwrap().execute_batch("CREATE TRIGGER reject_portable_price BEFORE UPDATE ON model_pricing BEGIN SELECT RAISE(ABORT,'isolated failure'); END").unwrap();
    database.transaction(|transaction| {
        assert!(Database::apply_portable_metadata_in_transaction(transaction,&local,&incoming,&list,&authorization(&list),&inventory).is_err());
        assert!(!transaction.query_row("PRAGMA defer_foreign_keys",[],|row| row.get::<_,bool>(0))?);
        transaction.execute("INSERT INTO settings(key,value_json,updated_at) VALUES('after-rejected-import','true',0)",[])?;
        Ok(())
    }).unwrap();
    assert_eq!(
        metadata_fingerprint(&capture(&database, &root)).unwrap(),
        metadata_fingerprint(&local).unwrap()
    );
    let temporary_count: i64 = database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM provider_models WHERE model_id LIKE 'agent-dock-import-stage-%'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(temporary_count, 0);
}

#[test]
fn portable_metadata_outer_commit_failure_does_not_retain_any_of_the_ten_kind_changes() {
    let root = TestRoot::new();
    let (database, _) = super::portable_export::fixture(&root);
    let local = capture(&database, &root);
    let incoming = changed_snapshot(&local);
    let list = choices(&incoming, &local);
    let inventory = fingerprint(&database.export_credential_inventory().unwrap()).unwrap();
    let error = database
        .transaction(|transaction| {
            Database::apply_portable_metadata_in_transaction(
                transaction,
                &local,
                &incoming,
                &list,
                &authorization(&list),
                &inventory,
            )?;
            transaction.pragma_update(None, "defer_foreign_keys", true)?;
            transaction.execute(
                "INSERT INTO mcp_bindings(mcp_id,tool_id,enabled) VALUES(?1,'codex',1)",
                [Uuid::new_v4().to_string()],
            )?;
            Ok(())
        })
        .unwrap_err();
    assert!(matches!(error.code, ErrorCode::DatabaseCommitFailed));
    assert_eq!(
        metadata_fingerprint(&capture(&database, &root)).unwrap(),
        metadata_fingerprint(&local).unwrap()
    );
}

#[test]
fn portable_metadata_model_uuid_replacement_preserves_unselected_route_aliases_without_cascade() {
    let root = TestRoot::new();
    let (database, _) = super::portable_export::fixture(&root);
    let local = capture(&database, &root);
    let mut incoming = local.clone();
    incoming.provider_list[0].model_list[0].id = Uuid::new_v4();
    let alias_before = fingerprint(&local.routing_list[0]).unwrap();
    apply(&database, &local, &incoming).unwrap();
    let actual = capture(&database, &root);
    assert_eq!(fingerprint(&actual.routing_list[0]).unwrap(), alias_before);
    assert_eq!(
        actual.provider_list[0].model_list[0].id,
        incoming.provider_list[0].model_list[0].id
    );
    assert_eq!(
        actual.project_list[0].snapshot.tool_list[0].provider_revision,
        local.project_list[0].snapshot.tool_list[0].provider_revision
    );
    assert_ne!(
        actual.project_list[0].snapshot.tool_list[0].provider_revision,
        Some(actual.provider_list[0].revision)
    );
}

#[test]
fn portable_metadata_model_names_can_swap_without_unique_conflicts_or_losing_aliases() {
    let root = TestRoot::new();
    let (database, _) = super::portable_export::fixture(&root);
    let provider_id = capture(&database, &root).provider_list[0].id;
    database.connection.lock().unwrap().execute("INSERT INTO provider_models(id,provider_id,model_id,revision) VALUES(?1,?2,'model-b',5)",rusqlite::params![Uuid::new_v4().to_string(),provider_id.to_string()]).unwrap();
    let local = capture(&database, &root);
    let mut incoming = local.clone();
    let first = incoming.provider_list[0].model_list[0].model_id.clone();
    incoming.provider_list[0].model_list[0].model_id =
        incoming.provider_list[0].model_list[1].model_id.clone();
    incoming.provider_list[0].model_list[1].model_id = first;
    apply(&database, &local, &incoming).unwrap();
    let actual = capture(&database, &root);
    assert_eq!(actual.routing_list[0].alias_list.len(), 1);
    for model in &incoming.provider_list[0].model_list {
        assert_eq!(
            actual.provider_list[0]
                .model_list
                .iter()
                .find(|item| item.id == model.id)
                .unwrap()
                .model_id,
            model.model_id
        );
    }
}

#[test]
fn portable_metadata_repository_sources_and_project_directories_can_swap_under_unique_constraints()
{
    let root = TestRoot::new();
    let (database, _) = super::portable_export::fixture(&root);
    database.connection.lock().unwrap().execute("INSERT INTO skill_repos(id,repository_url,branch,enabled,revision,created_at,updated_at) VALUES(?1,'https://github.com/example/second','main',1,2,0,0)",[Uuid::new_v4().to_string()]).unwrap();
    database.connection.lock().unwrap().execute("INSERT INTO projects(id,name,directory,revision,created_at,updated_at) VALUES(?1,'第二项目','workspace/second',2,0,0)",[Uuid::new_v4().to_string()]).unwrap();
    let local = capture(&database, &root);
    let mut incoming = local.clone();
    let url = incoming.skill_repo_list[0].repository_url.clone();
    incoming.skill_repo_list[0].repository_url = incoming.skill_repo_list[1].repository_url.clone();
    incoming.skill_repo_list[1].repository_url = url;
    let directory = incoming.project_list[0].directory_id.clone();
    incoming.project_list[0].directory_id = incoming.project_list[1].directory_id.clone();
    incoming.project_list[1].directory_id = directory;
    apply(&database, &local, &incoming).unwrap();
    let actual = capture(&database, &root);
    for item in &incoming.project_list {
        assert_eq!(
            actual
                .project_list
                .iter()
                .find(|saved| saved.id == item.id)
                .unwrap()
                .directory_id,
            item.directory_id
        );
    }
    for item in &incoming.skill_repo_list {
        assert_eq!(
            actual
                .skill_repo_list
                .iter()
                .find(|saved| saved.id == item.id)
                .unwrap()
                .repository_url,
            item.repository_url
        );
    }
}

#[test]
fn portable_metadata_credentials_require_explicit_compatible_authorization_and_are_never_deleted() {
    let root = TestRoot::new();
    let (database, _) = super::portable_export::fixture(&root);
    let local = capture(&database, &root);
    let mut incoming = changed_snapshot(&local);
    let inventory = fingerprint(&database.export_credential_inventory().unwrap()).unwrap();
    let list = choices(&incoming, &local);
    let error = database
        .transaction(|transaction| {
            Database::apply_portable_metadata_in_transaction(
                transaction,
                &local,
                &incoming,
                &list,
                &BTreeSet::new(),
                &inventory,
            )
        })
        .err()
        .unwrap();
    assert!(matches!(error.code, ErrorCode::CredentialConflict));
    incoming.provider_list[0].base_url = "https://different.invalid/v1".into();
    assert!(matches!(
        apply(&database, &local, &incoming).unwrap_err().code,
        ErrorCode::CredentialConflict
    ));
    incoming.provider_list[0].base_url = local.provider_list[0].base_url.clone();
    incoming.mcp_list[0]
        .config
        .argument_list
        .push("different.js".into());
    assert!(matches!(
        apply(&database, &local, &incoming).unwrap_err().code,
        ErrorCode::CredentialConflict
    ));
    assert_eq!(
        fingerprint(&database.export_credential_inventory().unwrap()).unwrap(),
        inventory
    );
    assert_eq!(
        metadata_fingerprint(&capture(&database, &root)).unwrap(),
        metadata_fingerprint(&local).unwrap()
    );
}

#[test]
fn portable_metadata_preserves_historical_versions_and_rejects_ambiguous_cross_device_version_numbers()
 {
    let root = TestRoot::new();
    let (database, _) = super::portable_export::fixture(&root);
    database
        .connection
        .lock()
        .unwrap()
        .execute("UPDATE providers SET revision=5", [])
        .unwrap();
    let local = capture(&database, &root);
    let mut incoming = local.clone();
    incoming.provider_list[0].revision = 10;
    incoming.provider_list[0].name = "远端版本".into();
    incoming.project_list[0].name = "远端历史项目".into();
    incoming.project_list[0].snapshot.tool_list[0].provider_revision = Some(9);
    let mut plan =
        PortableImportPlan::build(&incoming, &local, &choices(&incoming, &local)).unwrap();
    plan.rebase_versions(&local, &incoming).unwrap();
    assert_eq!(plan.snapshot.provider_list[0].revision, 11);
    assert_eq!(
        plan.snapshot.project_list[0].snapshot.tool_list[0].provider_revision,
        Some(9)
    );
    incoming.project_list[0].snapshot.tool_list[0].provider_revision = Some(5);
    let mut list = choices(&incoming, &local);
    list.iter_mut()
        .find(|item| item.kind == PortableObjectKind::Provider)
        .unwrap()
        .choice = PortableImportChoice::KeepLocal;
    let mut plan = PortableImportPlan::build(&incoming, &local, &list).unwrap();
    assert!(matches!(
        plan.rebase_versions(&local, &incoming).unwrap_err().code,
        ErrorCode::Conflict
    ));
}

#[test]
fn portable_metadata_version_overflow_and_unfinished_operations_stop_before_business_changes() {
    let root = TestRoot::new();
    let (database, _) = super::portable_export::fixture(&root);
    database
        .connection
        .lock()
        .unwrap()
        .execute("UPDATE providers SET revision=9223372036854775807", [])
        .unwrap();
    let local = capture(&database, &root);
    let incoming = changed_snapshot(&local);
    assert!(matches!(
        apply(&database, &local, &incoming).unwrap_err().code,
        ErrorCode::Conflict
    ));
    database.connection.lock().unwrap().execute("INSERT INTO operations(operation_id,operation_kind,owner_kind,phase,status,created_at,updated_at) VALUES(?1,'config_publish','project','preparing','running',0,0)",[Uuid::new_v4().to_string()]).unwrap();
    assert!(matches!(
        apply(&database, &local, &incoming).unwrap_err().code,
        ErrorCode::RecoveryRequired
    ));
    assert_eq!(
        metadata_fingerprint(&capture(&database, &root)).unwrap(),
        metadata_fingerprint(&local).unwrap()
    );
}

#[test]
fn portable_metadata_reference_rebasing_advances_project_snapshot_version_when_only_its_name_was_changed()
 {
    let root = TestRoot::new();
    let (database, _) = super::portable_export::fixture(&root);
    let local = capture(&database, &root);
    let mut incoming = local.clone();
    incoming.provider_list[0].name = "远端 Provider 名称".into();
    incoming.project_list[0].name = "远端项目名称".into();
    assert_eq!(
        fingerprint(&incoming.project_list[0].snapshot).unwrap(),
        fingerprint(&local.project_list[0].snapshot).unwrap()
    );
    apply(&database, &local, &incoming).unwrap();
    let actual = capture(&database, &root);
    assert_eq!(
        actual.project_list[0].snapshot.tool_list[0].provider_revision,
        Some(actual.provider_list[0].revision)
    );
    assert!(actual.project_list[0].snapshot_revision > local.project_list[0].snapshot_revision);
}

#[test]
fn portable_metadata_skill_target_swaps_preserve_both_entities_and_reset_projection_evidence() {
    let root = TestRoot::new();
    let (database, _) = super::portable_export::fixture(&root);
    let mut content = super::portable_snapshot::capture(&database, &root);
    let first_id = content.snapshot.skill_list[0].id;
    let second_id = Uuid::new_v4();
    let original_map = std::mem::take(&mut content.resource_map);
    for file in &content.snapshot.skill_list[0].file_list {
        content.resource_map.insert(
            file.archive_path(second_id),
            original_map[&file.archive_path(first_id)].clone(),
        );
    }
    materialize(&root, &content);
    let second_hash = skill_content_hash(second_id, &content.snapshot.skill_list[0].file_list);
    database.connection.lock().unwrap().execute("INSERT INTO skills(id,name,install_path,content_hash,enabled,revision,created_at,updated_at) VALUES(?1,'第二个 Skill',?2,?3,1,0,0,0)",rusqlite::params![second_id.to_string(),format!("skills/{second_id}"),second_hash]).unwrap();
    database.connection.lock().unwrap().execute("INSERT INTO skill_bindings(skill_id,tool_id,target_path,enabled,sync_status,last_synced_hash,revision) VALUES(?1,'codex','.codex/skills/second',1,'synced','old-evidence',0)",[second_id.to_string()]).unwrap();
    let local = capture(&database, &root);
    let mut incoming = local.clone();
    let first_path = incoming.skill_list[0].binding_list[0].target_path.clone();
    incoming.skill_list[0].binding_list[0].target_path =
        incoming.skill_list[1].binding_list[0].target_path.clone();
    incoming.skill_list[1].binding_list[0].target_path = first_path;
    let new_first_path = incoming
        .skill_list
        .iter()
        .find(|item| item.id == first_id)
        .unwrap()
        .binding_list[0]
        .target_path
        .clone();
    for resource in &mut incoming.project_list[0].snapshot.tool_list[0].resource_snapshot_list {
        if resource.resource_id == first_id {
            resource.target_path = Some(new_first_path.clone());
        }
    }
    apply(&database, &local, &incoming).unwrap();
    let actual = capture(&database, &root);
    for item in &incoming.skill_list {
        assert_eq!(
            actual
                .skill_list
                .iter()
                .find(|saved| saved.id == item.id)
                .unwrap()
                .binding_list[0]
                .target_path,
            item.binding_list[0].target_path
        );
    }
    let connection = database.connection.lock().unwrap();
    let count: i64 = connection.query_row("SELECT COUNT(*) FROM skill_bindings WHERE sync_status='pending' AND last_synced_hash IS NULL AND last_synced_at IS NULL",[],|row|row.get(0)).unwrap();
    assert_eq!(count, 2);
}

#[test]
fn portable_metadata_removed_bindings_mark_old_tools_pending_and_preserve_existing_drift_states() {
    let root = TestRoot::new();
    let (database, _) = super::portable_export::fixture(&root);
    database.connection.lock().unwrap().execute_batch("INSERT INTO tool_snapshots(tool_id,file_path,file_hash,desired_hash,projection_version,last_written_at,revision,sync_status) VALUES('codex','fixture-codex.json','old-file','old-desired','old-version',123,0,'synced'),('claude_code','fixture-claude.json','old-file','old-desired','old-version',123,0,'external_drift')").unwrap();
    let local = capture(&database, &root);
    let mut incoming = local.clone();
    incoming.prompt_list[0].binding_list[0].tool_id = ToolId::ClaudeCode;
    incoming.project_list[0].snapshot.tool_list[0]
        .resource_snapshot_list
        .retain(|resource| {
            resource.resource_kind != crate::domain::project::ProjectResourceKind::Prompt
        });
    apply(&database, &local, &incoming).unwrap();
    let connection = database.connection.lock().unwrap();
    for (tool, status) in [("codex", "pending"), ("claude_code", "external_drift")] {
        let state: (String,Option<String>,Option<String>,u64,i64,String) = connection.query_row("SELECT sync_status,desired_hash,projection_version,revision,last_written_at,file_hash FROM tool_snapshots WHERE tool_id=?1",[tool],|row|Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?,row.get(4)?,row.get(5)?))).unwrap();
        assert_eq!(
            state,
            (status.into(), None, None, 1, 123, "old-file".into())
        );
    }
}
