use super::{Database, provider_repository::invalidate_provider_verification};
use crate::domain::{
    CommandError, ErrorCode,
    portable_import::{PortableImportPlan, PortableImportSelection},
    portable_preview::{PortableObjectKind, fingerprint, metadata_fingerprint},
    portable_snapshot::*,
    unix_millis,
};
use rusqlite::{Transaction, params};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

pub(crate) struct PortableMetadataApplyResult {
    pub target_metadata_sha256: String,
    pub object_count: u32,
}

impl Database {
    /// 由上层发布/恢复事务调用；这里不证明资源已发布，也不登记产品导入完成。
    pub(crate) fn apply_portable_metadata_in_transaction(
        transaction: &Transaction<'_>,
        local: &PortableSnapshot,
        incoming: &PortableSnapshot,
        selection_list: &[PortableImportSelection],
        credential_owner_set: &BTreeSet<(PortableObjectKind, Uuid)>,
        expected_credential_inventory_sha256: &str,
    ) -> Result<PortableMetadataApplyResult, CommandError> {
        let current = Self::collect_portable_metadata_in_transaction(transaction)?;
        if metadata_fingerprint(&current)? != metadata_fingerprint(local)? {
            return Err(CommandError::new(
                ErrorCode::ExternalModified,
                "本机元数据已变化，请重新预览导入",
            ));
        }
        let pending: bool = transaction.query_row(
            "SELECT EXISTS(SELECT 1 FROM pending_operations) OR EXISTS(SELECT 1 FROM credential_pending_operations) OR EXISTS(SELECT 1 FROM operations WHERE operation_kind='config_publish' AND status IN ('accepted','running','cancel_requested','recovery_required'))",
            [], |row| row.get(0))?;
        if pending {
            return Err(CommandError::new(
                ErrorCode::RecoveryRequired,
                "存在未完成配置操作，请先恢复后再导入",
            ));
        }
        if fingerprint(&Self::export_credential_inventory_in_transaction(
            transaction,
        )?)? != expected_credential_inventory_sha256
        {
            return Err(CommandError::new(
                ErrorCode::ExternalModified,
                "凭据关联或版本已变化，请重新确认导入",
            ));
        }
        let mut plan = PortableImportPlan::build(incoming, local, selection_list)?;
        check_credentials(transaction, local, &plan, credential_owner_set)?;
        plan.rebase_versions(local, incoming)?;
        let foreign_keys: bool =
            transaction.query_row("PRAGMA foreign_keys", [], |row| row.get(0))?;
        if !foreign_keys {
            return Err(CommandError::new(
                ErrorCode::UnsupportedVersion,
                "导入事务必须启用外键检查",
            ));
        }
        let previous_deferred: bool =
            transaction.query_row("PRAGMA defer_foreign_keys", [], |row| row.get(0))?;
        transaction.pragma_update(None, "defer_foreign_keys", true)?;
        transaction.execute_batch("SAVEPOINT agent_dock_portable_metadata")?;
        let attempted = write_metadata(transaction, local, &plan).and_then(|()| {
            let has_violation = transaction
                .prepare("PRAGMA foreign_key_check")?
                .query([])?
                .next()?
                .is_some();
            if has_violation {
                return Err(CommandError::conflict("导入后存在无效引用，已停止提交"));
            }
            let actual = Self::collect_portable_metadata_in_transaction(transaction)?;
            let target_hash = metadata_fingerprint(&plan.snapshot)?;
            if metadata_fingerprint(&actual)? != target_hash {
                return Err(CommandError::new(
                    ErrorCode::DatabaseCommitFailed,
                    "导入元数据读回不匹配",
                ));
            }
            Ok(PortableMetadataApplyResult {
                target_metadata_sha256: target_hash,
                object_count: plan.applied_key_set.len() as u32,
            })
        });
        if attempted.is_err() {
            transaction.execute_batch("ROLLBACK TO agent_dock_portable_metadata")?;
        }
        transaction.execute_batch("RELEASE agent_dock_portable_metadata")?;
        transaction.pragma_update(None, "defer_foreign_keys", previous_deferred)?;
        attempted
    }
}

pub(super) fn check_credentials(
    transaction: &Transaction<'_>,
    local: &PortableSnapshot,
    plan: &PortableImportPlan,
    authorized: &BTreeSet<(PortableObjectKind, Uuid)>,
) -> Result<(), CommandError> {
    for (kind, id) in authorized {
        if !matches!(kind, PortableObjectKind::Provider | PortableObjectKind::Mcp)
            || !plan.applied_key_set.contains(&(*kind, id.to_string()))
        {
            return Err(CommandError::invalid("凭据保留授权包含未选入的资源"));
        }
    }
    for item in &plan.snapshot.provider_list {
        if !plan
            .applied_key_set
            .contains(&(PortableObjectKind::Provider, item.id.to_string()))
        {
            continue;
        }
        let has_refs: bool = transaction.query_row(
            "SELECT EXISTS(SELECT 1 FROM provider_credentials WHERE provider_id=?1)",
            [item.id.to_string()],
            |row| row.get(0),
        )?;
        if !has_refs {
            continue;
        }
        let old = local
            .provider_list
            .iter()
            .find(|old| old.id == item.id)
            .ok_or_else(credential_conflict)?;
        if !authorized.contains(&(PortableObjectKind::Provider, item.id))
            || fingerprint(&(&old.protocol, &old.base_url, old.auth_type))?
                != fingerprint(&(&item.protocol, &item.base_url, item.auth_type))?
        {
            return Err(credential_conflict());
        }
    }
    for item in &plan.snapshot.mcp_list {
        if !plan
            .applied_key_set
            .contains(&(PortableObjectKind::Mcp, item.id.to_string()))
        {
            continue;
        }
        let has_refs: bool = transaction.query_row(
            "SELECT EXISTS(SELECT 1 FROM mcp_credentials WHERE mcp_id=?1)",
            [item.id.to_string()],
            |row| row.get(0),
        )?;
        if !has_refs {
            continue;
        }
        let old = local
            .mcp_list
            .iter()
            .find(|old| old.id == item.id)
            .ok_or_else(credential_conflict)?;
        if !authorized.contains(&(PortableObjectKind::Mcp, item.id))
            || fingerprint(&(
                &old.config.command,
                &old.config.argument_list,
                &old.config.url,
            ))? != fingerprint(&(
                &item.config.command,
                &item.config.argument_list,
                &item.config.url,
            ))?
        {
            return Err(credential_conflict());
        }
        let slot_set = item
            .config
            .credential_slot_list
            .iter()
            .map(|slot| (slot.slot.as_str(), slot.kind.as_str()))
            .collect::<BTreeSet<_>>();
        let mut statement = transaction
            .prepare("SELECT slot,credential_kind FROM mcp_credentials WHERE mcp_id=?1")?;
        let mut row_list = statement.query([item.id.to_string()])?;
        while let Some(row) = row_list.next()? {
            let slot: String = row.get(0)?;
            let kind: String = row.get(1)?;
            if !slot_set.contains(&(slot.as_str(), kind.as_str())) {
                return Err(credential_conflict());
            }
        }
    }
    Ok(())
}

fn write_metadata(
    transaction: &Transaction<'_>,
    local: &PortableSnapshot,
    plan: &PortableImportPlan,
) -> Result<(), CommandError> {
    let target = &plan.snapshot;
    let selected = &plan.applied_key_set;
    let now = unix_millis()?;
    let local_provider_map = local
        .provider_list
        .iter()
        .map(|item| (item.id, item))
        .collect::<BTreeMap<_, _>>();
    // 必须在模型临时改名前记录用户来源，避免把导入暂存名称当作用户编辑。
    for provider in &target.provider_list {
        if selected.contains(&(PortableObjectKind::Provider, provider.id.to_string()))
            && local_provider_map.contains_key(&provider.id)
        {
            let current = super::provider_repository::find_provider(transaction, provider.id)?;
            super::provider_preset_repository::mark_user_fields(
                transaction,
                &current,
                &crate::domain::ProviderPatch {
                    name: provider.name.clone(),
                    name_zh: provider.name_zh.clone(),
                    category: provider.category.clone(),
                    protocol: provider.protocol.clone(),
                    base_url: provider.base_url.clone(),
                    auth_type: provider.auth_type,
                    models: provider
                        .model_list
                        .iter()
                        .map(|model| model.model_id.clone())
                        .collect(),
                    enabled: provider.enabled,
                },
            )?;
        }
    }
    let mut model_name_set = local
        .provider_list
        .iter()
        .chain(&target.provider_list)
        .flat_map(|provider| {
            provider
                .model_list
                .iter()
                .map(|model| model.model_id.clone())
        })
        .collect::<BTreeSet<_>>();
    // 延迟外键期间只改逻辑名称，不能删除父行触发未选择别名的 ON DELETE CASCADE。
    for provider in &local.provider_list {
        if selected.contains(&(PortableObjectKind::Provider, provider.id.to_string())) {
            for model in &provider.model_list {
                transaction.execute(
                    "UPDATE provider_models SET model_id=?2 WHERE id=?1",
                    params![
                        model.id.to_string(),
                        temporary_label(&mut model_name_set, "agent-dock-import-stage-")
                    ],
                )?;
            }
        }
    }
    let mut repository_url_set = local
        .skill_repo_list
        .iter()
        .chain(&target.skill_repo_list)
        .map(|item| item.repository_url.clone())
        .collect::<BTreeSet<_>>();
    for item in &local.skill_repo_list {
        if selected.contains(&(PortableObjectKind::SkillRepo, item.id.to_string())) {
            transaction.execute(
                "UPDATE skill_repos SET repository_url=?2 WHERE id=?1",
                params![
                    item.id.to_string(),
                    temporary_label(
                        &mut repository_url_set,
                        "https://agent-dock-import.invalid/"
                    )
                ],
            )?;
        }
    }
    let mut directory_set = local
        .project_list
        .iter()
        .chain(&target.project_list)
        .map(|item| item.directory_id.clone())
        .collect::<BTreeSet<_>>();
    for item in &local.project_list {
        if selected.contains(&(PortableObjectKind::Project, item.id.to_string())) {
            transaction.execute(
                "UPDATE projects SET directory=?2 WHERE id=?1",
                params![
                    item.id.to_string(),
                    temporary_label(&mut directory_set, "agent-dock-import-stage/")
                ],
            )?;
        }
    }
    for item in &target.provider_list {
        if !selected.contains(&(PortableObjectKind::Provider, item.id.to_string())) {
            continue;
        }
        let changed_connection = local_provider_map
            .get(&item.id)
            .map(|old| {
                Ok::<_, CommandError>(
                    fingerprint(&(&old.category, &old.protocol, &old.base_url, old.auth_type))?
                        != fingerprint(&(
                            &item.category,
                            &item.protocol,
                            &item.base_url,
                            item.auth_type,
                        ))?,
                )
            })
            .transpose()?
            .unwrap_or(true);
        transaction.execute("INSERT INTO providers(id,name,name_zh,category,protocol,base_url,auth_type,enabled,sort_order,revision,created_at,updated_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?11) ON CONFLICT(id) DO UPDATE SET name=excluded.name,name_zh=excluded.name_zh,category=excluded.category,protocol=excluded.protocol,base_url=excluded.base_url,auth_type=excluded.auth_type,enabled=excluded.enabled,sort_order=excluded.sort_order,revision=excluded.revision,updated_at=excluded.updated_at",
            params![item.id.to_string(),item.name,item.name_zh,enum_text(&item.category)?,enum_text(&item.protocol)?,item.base_url,enum_text(&item.auth_type)?,item.enabled,item.sort_order,item.revision,now])?;
        if changed_connection {
            invalidate_provider_verification(transaction, item.id)?;
        }
    }
    let final_model_set = target
        .provider_list
        .iter()
        .flat_map(|provider| provider.model_list.iter().map(|model| model.id))
        .collect::<BTreeSet<_>>();
    for provider in &target.provider_list {
        if !selected.contains(&(PortableObjectKind::Provider, provider.id.to_string())) {
            continue;
        }
        for item in &provider.model_list {
            let price = &item.price;
            transaction.execute("INSERT INTO provider_models(id,provider_id,model_id,display_name,context_window,supports_tools,supports_thinking,supports_vision,input_price_per_million_nano_usd,output_price_per_million_nano_usd,cache_read_price_per_million_nano_usd,cache_write_price_per_million_nano_usd,revision) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13) ON CONFLICT(id) DO UPDATE SET provider_id=excluded.provider_id,model_id=excluded.model_id,display_name=excluded.display_name,context_window=excluded.context_window,supports_tools=excluded.supports_tools,supports_thinking=excluded.supports_thinking,supports_vision=excluded.supports_vision,input_price_per_million_nano_usd=excluded.input_price_per_million_nano_usd,output_price_per_million_nano_usd=excluded.output_price_per_million_nano_usd,cache_read_price_per_million_nano_usd=excluded.cache_read_price_per_million_nano_usd,cache_write_price_per_million_nano_usd=excluded.cache_write_price_per_million_nano_usd,revision=excluded.revision",
                params![item.id.to_string(),provider.id.to_string(),item.model_id,item.display_name,item.context_window,item.supports_tools,item.supports_thinking,item.supports_vision,price.input_per_million_nano_usd,price.output_per_million_nano_usd,price.cache_read_per_million_nano_usd,price.cache_write_per_million_nano_usd,item.revision])?;
        }
    }
    for provider in &local.provider_list {
        if selected.contains(&(PortableObjectKind::Provider, provider.id.to_string())) {
            for model in &provider.model_list {
                if !final_model_set.contains(&model.id) {
                    transaction.execute(
                        "DELETE FROM provider_models WHERE id=?1",
                        [model.id.to_string()],
                    )?;
                }
            }
        }
    }
    for item in &target.tool_binding_list {
        if !selected.contains(&(
            PortableObjectKind::ToolBinding,
            item.tool_id.as_str().into(),
        )) {
            continue;
        }
        super::routing_takeover_repository::ensure_no_native_takeover(
            transaction,
            Some(&item.tool_id),
        )?;
        transaction.execute("INSERT INTO tool_bindings(tool_id,mode,current_provider_id,direct_provider_id,route_provider_id,revision,updated_at) VALUES(?1,?2,?3,?4,?5,?6,?7) ON CONFLICT(tool_id) DO UPDATE SET mode=excluded.mode,current_provider_id=excluded.current_provider_id,direct_provider_id=excluded.direct_provider_id,route_provider_id=excluded.route_provider_id,revision=excluded.revision,updated_at=excluded.updated_at",
            params![item.tool_id.as_str(),enum_text(&item.mode)?,item.current_provider_id.map(|id| id.to_string()),item.direct_provider_id.map(|id| id.to_string()),item.route_provider_id.map(|id| id.to_string()),item.revision,now])?;
    }
    for item in &target.tool_provider_binding_list {
        if !selected.contains(&(
            PortableObjectKind::ToolProviderBinding,
            format!("{}:{}", item.tool_id.as_str(), item.provider_id),
        )) {
            continue;
        }
        transaction.execute("INSERT INTO tool_provider_bindings(tool_id,provider_id,enabled,sort_order,config_patch_json,model_mapping_json,revision,updated_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8) ON CONFLICT(tool_id,provider_id) DO UPDATE SET enabled=excluded.enabled,sort_order=excluded.sort_order,config_patch_json=excluded.config_patch_json,model_mapping_json=excluded.model_mapping_json,revision=excluded.revision,updated_at=excluded.updated_at",
            params![item.tool_id.as_str(),item.provider_id.to_string(),item.enabled,item.sort_order,json_text(&item.config_patch)?,json_text(&item.model_mapping)?,item.revision,now])?;
    }
    for item in &target.mcp_list {
        if !selected.contains(&(PortableObjectKind::Mcp, item.id.to_string())) {
            continue;
        }
        transaction.execute("INSERT INTO mcp_servers(id,name,description,config_json,revision,created_at,updated_at) VALUES(?1,?2,?3,?4,?5,?6,?6) ON CONFLICT(id) DO UPDATE SET name=excluded.name,description=excluded.description,config_json=excluded.config_json,revision=excluded.revision,updated_at=excluded.updated_at",
            params![item.id.to_string(),item.name,item.description,json_text(&item.config)?,item.revision,now])?;
        transaction.execute(
            "DELETE FROM mcp_bindings WHERE mcp_id=?1",
            [item.id.to_string()],
        )?;
        for binding in &item.binding_list {
            transaction.execute(
                "INSERT INTO mcp_bindings(mcp_id,tool_id,enabled,revision) VALUES(?1,?2,?3,?4)",
                params![
                    item.id.to_string(),
                    binding.tool_id.as_str(),
                    binding.enabled,
                    binding.revision
                ],
            )?;
        }
    }
    for item in &target.prompt_list {
        if !selected.contains(&(PortableObjectKind::Prompt, item.id.to_string())) {
            continue;
        }
        transaction.execute("INSERT INTO prompts(id,name,prompt_type,content,enabled,revision,created_at,updated_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?7) ON CONFLICT(id) DO UPDATE SET name=excluded.name,prompt_type=excluded.prompt_type,source_path=CASE WHEN prompts.content=excluded.content THEN prompts.source_path ELSE NULL END,source_hash=CASE WHEN prompts.content=excluded.content THEN prompts.source_hash ELSE NULL END,content=excluded.content,enabled=excluded.enabled,revision=excluded.revision,updated_at=excluded.updated_at",
            params![item.id.to_string(),item.name,item.prompt_type,item.content,item.enabled,item.revision,now])?;
        transaction.execute(
            "DELETE FROM prompt_bindings WHERE prompt_id=?1",
            [item.id.to_string()],
        )?;
        for binding in &item.binding_list {
            transaction.execute("INSERT INTO prompt_bindings(prompt_id,tool_id,target_path,enabled,sort_order,revision) VALUES(?1,?2,?3,?4,?5,?6)", params![item.id.to_string(),binding.tool_id.as_str(),binding.target_path,binding.enabled,binding.sort_order,binding.revision])?;
        }
    }
    for item in &target.skill_repo_list {
        if !selected.contains(&(PortableObjectKind::SkillRepo, item.id.to_string())) {
            continue;
        }
        transaction.execute("INSERT INTO skill_repos(id,repository_url,branch,enabled,revision,created_at,updated_at) VALUES(?1,?2,?3,?4,?5,?6,?6) ON CONFLICT(id) DO UPDATE SET repository_url=excluded.repository_url,branch=excluded.branch,enabled=excluded.enabled,revision=excluded.revision,updated_at=excluded.updated_at",
            params![item.id.to_string(),item.repository_url,item.branch,item.enabled,item.revision,now])?;
    }
    for item in &target.skill_list {
        if selected.contains(&(PortableObjectKind::Skill, item.id.to_string())) {
            transaction.execute(
                "DELETE FROM skill_bindings WHERE skill_id=?1",
                [item.id.to_string()],
            )?;
        }
    }
    for item in &target.skill_list {
        if !selected.contains(&(PortableObjectKind::Skill, item.id.to_string())) {
            continue;
        }
        transaction.execute("INSERT INTO skills(id,name,repository_id,repository_path,source_url,installed_version,install_path,content_hash,enabled,revision,created_at,updated_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?11) ON CONFLICT(id) DO UPDATE SET name=excluded.name,repository_id=excluded.repository_id,repository_path=excluded.repository_path,source_url=excluded.source_url,installed_version=excluded.installed_version,content_hash=excluded.content_hash,enabled=excluded.enabled,revision=excluded.revision,updated_at=excluded.updated_at",
            params![item.id.to_string(),item.name,item.repository_id.map(|id| id.to_string()),item.repository_path,item.source_url,item.installed_version,format!("skills/{}",item.id),item.content_hash,item.enabled,item.revision,now])?;
        for binding in &item.binding_list {
            transaction.execute("INSERT INTO skill_bindings(skill_id,tool_id,target_path,enabled,sync_status,revision) VALUES(?1,?2,?3,?4,'pending',?5)", params![item.id.to_string(),binding.tool_id.as_str(),binding.target_path,binding.enabled,binding.revision])?;
        }
    }
    for item in &target.project_list {
        if !selected.contains(&(PortableObjectKind::Project, item.id.to_string())) {
            continue;
        }
        transaction.execute("INSERT INTO projects(id,name,directory,revision,created_at,updated_at) VALUES(?1,?2,?3,?4,?5,?5) ON CONFLICT(id) DO UPDATE SET name=excluded.name,directory=excluded.directory,revision=excluded.revision,updated_at=excluded.updated_at",
            params![item.id.to_string(),item.name,item.directory_id,item.revision,now])?;
        transaction.execute("INSERT INTO project_snapshots(project_id,provider_snapshot_json,mcp_snapshot_json,skill_snapshot_json,prompt_snapshot_json,revision,updated_at) VALUES(?1,?2,'{}','{}','{}',?3,?4) ON CONFLICT(project_id) DO UPDATE SET provider_snapshot_json=excluded.provider_snapshot_json,mcp_snapshot_json=excluded.mcp_snapshot_json,skill_snapshot_json=excluded.skill_snapshot_json,prompt_snapshot_json=excluded.prompt_snapshot_json,revision=excluded.revision,updated_at=excluded.updated_at",
            params![item.id.to_string(),json_text(&item.snapshot)?,item.snapshot_revision,now])?;
    }
    for item in &target.pricing_list {
        if !selected.contains(&(PortableObjectKind::Pricing, item.model_id.clone())) {
            continue;
        }
        let price = &item.price;
        transaction.execute("INSERT INTO model_pricing(model_id,display_name,input_price_per_million_nano_usd,output_price_per_million_nano_usd,cache_read_price_per_million_nano_usd,cache_write_price_per_million_nano_usd,price_source,revision,updated_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9) ON CONFLICT(model_id) DO UPDATE SET display_name=excluded.display_name,input_price_per_million_nano_usd=excluded.input_price_per_million_nano_usd,output_price_per_million_nano_usd=excluded.output_price_per_million_nano_usd,cache_read_price_per_million_nano_usd=excluded.cache_read_price_per_million_nano_usd,cache_write_price_per_million_nano_usd=excluded.cache_write_price_per_million_nano_usd,price_source=excluded.price_source,revision=excluded.revision,updated_at=excluded.updated_at",
            params![item.model_id,item.display_name,price.input_per_million_nano_usd,price.output_per_million_nano_usd,price.cache_read_per_million_nano_usd,price.cache_write_per_million_nano_usd,enum_text(&item.source)?,item.revision,now])?;
    }
    for item in &target.routing_list {
        if !selected.contains(&(PortableObjectKind::Routing, item.tool_id.as_str().into())) {
            continue;
        }
        let policy = &item.policy;
        transaction.execute("INSERT INTO routing_configs(tool_id,max_attempts,first_byte_timeout_seconds,idle_timeout_seconds,request_timeout_seconds,failover_enabled,circuit_failure_threshold,circuit_success_threshold,circuit_cooldown_seconds,half_open_max_probes,pricing_model_source,revision,updated_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13) ON CONFLICT(tool_id) DO UPDATE SET max_attempts=excluded.max_attempts,first_byte_timeout_seconds=excluded.first_byte_timeout_seconds,idle_timeout_seconds=excluded.idle_timeout_seconds,request_timeout_seconds=excluded.request_timeout_seconds,failover_enabled=excluded.failover_enabled,circuit_failure_threshold=excluded.circuit_failure_threshold,circuit_success_threshold=excluded.circuit_success_threshold,circuit_cooldown_seconds=excluded.circuit_cooldown_seconds,half_open_max_probes=excluded.half_open_max_probes,pricing_model_source=excluded.pricing_model_source,revision=excluded.revision,updated_at=excluded.updated_at",
            params![item.tool_id.as_str(),policy.max_attempts,policy.first_byte_timeout_seconds,policy.idle_timeout_seconds,policy.logical_timeout_seconds,policy.failover_enabled,policy.circuit_failure_threshold,policy.circuit_success_threshold,policy.circuit_open_seconds,policy.half_open_max_probes,enum_text(&policy.pricing_model_source)?,item.revision,now])?;
        transaction.execute(
            "DELETE FROM routing_model_aliases WHERE tool_id=?1",
            [item.tool_id.as_str()],
        )?;
        transaction.execute(
            "DELETE FROM routing_members WHERE tool_id=?1",
            [item.tool_id.as_str()],
        )?;
        for member in &item.member_list {
            transaction.execute("INSERT INTO routing_members(tool_id,provider_id,member_type,sort_order,enabled,is_default,revision) VALUES(?1,?2,?3,?4,?5,?6,?7)",params![item.tool_id.as_str(),member.provider_id.to_string(),enum_text(&member.member_type)?,member.sort_order,member.enabled,member.is_default,member.revision])?;
        }
        for alias in &item.alias_list {
            transaction.execute("INSERT INTO routing_model_aliases(tool_id,alias,provider_id,model_id,revision,updated_at) VALUES(?1,?2,?3,?4,?5,?6)",params![item.tool_id.as_str(),alias.alias,alias.provider_id.to_string(),alias.model_id,alias.revision,now])?;
        }
    }
    // 只标记数据库期望尚待投影；不得宣称导入已修改原生工具文件或运行态。
    let mut affected_tool_set = BTreeSet::new();
    for item in &target.tool_binding_list {
        if selected.contains(&(
            PortableObjectKind::ToolBinding,
            item.tool_id.as_str().into(),
        )) || [
            item.current_provider_id,
            item.direct_provider_id,
            item.route_provider_id,
        ]
        .into_iter()
        .flatten()
        .any(|id| selected.contains(&(PortableObjectKind::Provider, id.to_string())))
        {
            affected_tool_set.insert(item.tool_id.as_str());
        }
    }
    for item in &target.tool_provider_binding_list {
        if selected.contains(&(
            PortableObjectKind::ToolProviderBinding,
            format!("{}:{}", item.tool_id.as_str(), item.provider_id),
        )) || selected.contains(&(PortableObjectKind::Provider, item.provider_id.to_string()))
        {
            affected_tool_set.insert(item.tool_id.as_str());
        }
    }
    for item in target.mcp_list.iter().chain(&local.mcp_list) {
        if selected.contains(&(PortableObjectKind::Mcp, item.id.to_string())) {
            affected_tool_set.extend(
                item.binding_list
                    .iter()
                    .map(|binding| binding.tool_id.as_str()),
            );
        }
    }
    for item in target.prompt_list.iter().chain(&local.prompt_list) {
        if selected.contains(&(PortableObjectKind::Prompt, item.id.to_string())) {
            affected_tool_set.extend(
                item.binding_list
                    .iter()
                    .map(|binding| binding.tool_id.as_str()),
            );
        }
    }
    for item in target.skill_list.iter().chain(&local.skill_list) {
        if selected.contains(&(PortableObjectKind::Skill, item.id.to_string())) {
            affected_tool_set.extend(
                item.binding_list
                    .iter()
                    .map(|binding| binding.tool_id.as_str()),
            );
        }
    }
    for tool in affected_tool_set {
        let exhausted: bool = transaction.query_row("SELECT EXISTS(SELECT 1 FROM tool_snapshots WHERE tool_id=?1 AND (typeof(revision)<>'integer' OR revision>=9223372036854775807))", [tool], |row| row.get(0))?;
        if exhausted {
            return Err(CommandError::conflict(
                "工具快照版本已达上限，无法登记待投影状态",
            ));
        }
        transaction.execute("UPDATE tool_snapshots SET sync_status=CASE WHEN sync_status IN ('external_drift','conflict','recovery_required') THEN sync_status ELSE 'pending' END,desired_hash=NULL,projection_version=NULL,revision=revision+1 WHERE tool_id=?1", [tool])?;
    }
    Ok(())
}

fn temporary_label(used: &mut BTreeSet<String>, prefix: &str) -> String {
    loop {
        let label = format!("{prefix}{}", Uuid::new_v4());
        if used.insert(label.clone()) {
            return label;
        }
    }
}
fn json_text(value: &impl Serialize) -> Result<String, CommandError> {
    serde_json::to_string(value).map_err(|_| CommandError::internal("导入元数据编码失败"))
}
fn enum_text(value: &impl Serialize) -> Result<String, CommandError> {
    serde_json::to_value(value)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .ok_or_else(|| CommandError::internal("导入枚举编码失败"))
}
fn credential_conflict() -> CommandError {
    CommandError::new(
        ErrorCode::CredentialConflict,
        "本机凭据尚未授权保留或连接/槽位不兼容，请先处理凭据关联",
    )
}
