use super::*;
use crate::domain::{portable_preview::index_snapshot, project::ProjectResourceKind};

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum VersionKey {
    Object(PortableObjectKind, String),
    Model(Uuid),
    Binding(&'static str, Uuid, String, Option<String>),
    ProjectSnapshot(Uuid),
    Member(String, Uuid, bool),
    Alias(String, String),
}

struct VersionStamp {
    revision: u64,
    hash: String,
}

pub(super) fn rebase(
    plan: &mut PortableImportPlan,
    local: &PortableSnapshot,
    incoming: &PortableSnapshot,
) -> Result<(), CommandError> {
    let local_map = version_index(local)?;
    let source_map = version_index(incoming)?;
    let desired_map = version_index(&plan.snapshot)?;
    let selected = &plan.applied_key_set;
    for item in &mut plan.snapshot.provider_list {
        let key = VersionKey::Object(PortableObjectKind::Provider, item.id.to_string());
        if selected.contains(&(PortableObjectKind::Provider, item.id.to_string())) {
            assign(&key, &mut item.revision, &local_map, &desired_map)?;
            for model in &mut item.model_list {
                assign(
                    &VersionKey::Model(model.id),
                    &mut model.revision,
                    &local_map,
                    &desired_map,
                )?;
            }
        }
    }
    for item in &mut plan.snapshot.tool_binding_list {
        if selected.contains(&(
            PortableObjectKind::ToolBinding,
            item.tool_id.as_str().into(),
        )) {
            assign(
                &VersionKey::Object(
                    PortableObjectKind::ToolBinding,
                    item.tool_id.as_str().into(),
                ),
                &mut item.revision,
                &local_map,
                &desired_map,
            )?;
        }
    }
    for item in &mut plan.snapshot.tool_provider_binding_list {
        let identity = format!("{}:{}", item.tool_id.as_str(), item.provider_id);
        if selected.contains(&(PortableObjectKind::ToolProviderBinding, identity.clone())) {
            assign(
                &VersionKey::Object(PortableObjectKind::ToolProviderBinding, identity),
                &mut item.revision,
                &local_map,
                &desired_map,
            )?;
        }
    }
    for item in &mut plan.snapshot.mcp_list {
        if selected.contains(&(PortableObjectKind::Mcp, item.id.to_string())) {
            assign(
                &VersionKey::Object(PortableObjectKind::Mcp, item.id.to_string()),
                &mut item.revision,
                &local_map,
                &desired_map,
            )?;
            for binding in &mut item.binding_list {
                assign(
                    &VersionKey::Binding("mcp", item.id, binding.tool_id.as_str().into(), None),
                    &mut binding.revision,
                    &local_map,
                    &desired_map,
                )?;
            }
        }
    }
    for item in &mut plan.snapshot.prompt_list {
        if selected.contains(&(PortableObjectKind::Prompt, item.id.to_string())) {
            assign(
                &VersionKey::Object(PortableObjectKind::Prompt, item.id.to_string()),
                &mut item.revision,
                &local_map,
                &desired_map,
            )?;
            for binding in &mut item.binding_list {
                assign(
                    &VersionKey::Binding(
                        "prompt",
                        item.id,
                        binding.tool_id.as_str().into(),
                        Some(binding.target_path.clone()),
                    ),
                    &mut binding.revision,
                    &local_map,
                    &desired_map,
                )?;
            }
        }
    }
    for item in &mut plan.snapshot.skill_repo_list {
        if selected.contains(&(PortableObjectKind::SkillRepo, item.id.to_string())) {
            assign(
                &VersionKey::Object(PortableObjectKind::SkillRepo, item.id.to_string()),
                &mut item.revision,
                &local_map,
                &desired_map,
            )?;
        }
    }
    for item in &mut plan.snapshot.skill_list {
        if selected.contains(&(PortableObjectKind::Skill, item.id.to_string())) {
            assign(
                &VersionKey::Object(PortableObjectKind::Skill, item.id.to_string()),
                &mut item.revision,
                &local_map,
                &desired_map,
            )?;
            for binding in &mut item.binding_list {
                assign(
                    &VersionKey::Binding(
                        "skill",
                        item.id,
                        binding.tool_id.as_str().into(),
                        Some(binding.target_path.clone()),
                    ),
                    &mut binding.revision,
                    &local_map,
                    &desired_map,
                )?;
            }
        }
    }
    for item in &mut plan.snapshot.project_list {
        if selected.contains(&(PortableObjectKind::Project, item.id.to_string())) {
            assign(
                &VersionKey::Object(PortableObjectKind::Project, item.id.to_string()),
                &mut item.revision,
                &local_map,
                &desired_map,
            )?;
        }
    }
    for item in &mut plan.snapshot.pricing_list {
        if selected.contains(&(PortableObjectKind::Pricing, item.model_id.clone())) {
            assign(
                &VersionKey::Object(PortableObjectKind::Pricing, item.model_id.clone()),
                &mut item.revision,
                &local_map,
                &desired_map,
            )?;
        }
    }
    for item in &mut plan.snapshot.routing_list {
        if selected.contains(&(PortableObjectKind::Routing, item.tool_id.as_str().into())) {
            assign(
                &VersionKey::Object(PortableObjectKind::Routing, item.tool_id.as_str().into()),
                &mut item.revision,
                &local_map,
                &desired_map,
            )?;
            for member in &mut item.member_list {
                assign(
                    &VersionKey::Member(
                        item.tool_id.as_str().into(),
                        member.provider_id,
                        matches!(member.member_type, PortableMemberType::Aggregation),
                    ),
                    &mut member.revision,
                    &local_map,
                    &desired_map,
                )?;
            }
            for alias in &mut item.alias_list {
                assign(
                    &VersionKey::Alias(item.tool_id.as_str().into(), alias.alias.clone()),
                    &mut alias.revision,
                    &local_map,
                    &desired_map,
                )?;
            }
        }
    }
    let target_map = version_index(&plan.snapshot)?;
    for project in &mut plan.snapshot.project_list {
        if !selected.contains(&(PortableObjectKind::Project, project.id.to_string())) {
            continue;
        }
        for tool in &mut project.snapshot.tool_list {
            tool.source_revision = remap(
                tool.source_revision,
                &VersionKey::Object(
                    PortableObjectKind::ToolBinding,
                    tool.tool_id.as_str().into(),
                ),
                &source_map,
                &desired_map,
                &target_map,
            )?;
            if let (Some(id), Some(revision)) = (tool.provider_id, tool.provider_revision) {
                tool.provider_revision = Some(remap(
                    revision,
                    &VersionKey::Object(PortableObjectKind::Provider, id.to_string()),
                    &source_map,
                    &desired_map,
                    &target_map,
                )?);
            }
            if let (Some(id), Some(binding)) = (tool.provider_id, &mut tool.provider_binding) {
                if let Some(revision) = binding.revision {
                    binding.revision = Some(remap(
                        revision,
                        &VersionKey::Object(
                            PortableObjectKind::ToolProviderBinding,
                            format!("{}:{}", tool.tool_id.as_str(), id),
                        ),
                        &source_map,
                        &desired_map,
                        &target_map,
                    )?);
                }
            }
            for resource in &mut tool.resource_snapshot_list {
                let (kind, binding_kind) = match resource.resource_kind {
                    ProjectResourceKind::Mcp => (PortableObjectKind::Mcp, "mcp"),
                    ProjectResourceKind::Prompt => (PortableObjectKind::Prompt, "prompt"),
                    ProjectResourceKind::Skill => (PortableObjectKind::Skill, "skill"),
                };
                resource.revision = remap(
                    resource.revision,
                    &VersionKey::Object(kind, resource.resource_id.to_string()),
                    &source_map,
                    &desired_map,
                    &target_map,
                )?;
                resource.binding_revision = remap(
                    resource.binding_revision,
                    &VersionKey::Binding(
                        binding_kind,
                        resource.resource_id,
                        tool.tool_id.as_str().into(),
                        resource.target_path.clone(),
                    ),
                    &source_map,
                    &desired_map,
                    &target_map,
                )?;
            }
        }
    }
    // 引用映射本身也会改变项目快照正文，因此快照版本必须在映射之后比较。
    let mut project_map = BTreeMap::new();
    for project in &plan.snapshot.project_list {
        insert(
            &mut project_map,
            VersionKey::ProjectSnapshot(project.id),
            project.snapshot_revision,
            &(project.snapshot_revision, &project.snapshot),
        )?;
    }
    for project in &mut plan.snapshot.project_list {
        if selected.contains(&(PortableObjectKind::Project, project.id.to_string())) {
            assign(
                &VersionKey::ProjectSnapshot(project.id),
                &mut project.snapshot_revision,
                &local_map,
                &project_map,
            )?;
        }
    }
    plan.snapshot.validate()?;
    let final_item_list = compare_snapshots(&plan.snapshot, &plan.snapshot)?;
    plan.plan_sha256 = fingerprint(&(&plan.selection_sha256, &final_item_list))?;
    Ok(())
}

fn assign(
    key: &VersionKey,
    revision: &mut u64,
    local: &BTreeMap<VersionKey, VersionStamp>,
    desired: &BTreeMap<VersionKey, VersionStamp>,
) -> Result<(), CommandError> {
    if let Some(old) = local.get(key) {
        if desired.get(key).is_some_and(|row| row.hash == old.hash) {
            *revision = old.revision;
        } else {
            *revision = (*revision)
                .max(old.revision)
                .checked_add(1)
                .filter(|value| *value <= i64::MAX as u64)
                .ok_or_else(|| CommandError::conflict("本机版本已达上限，无法导入"))?;
        }
    }
    Ok(())
}

fn remap(
    expected: u64,
    key: &VersionKey,
    source: &BTreeMap<VersionKey, VersionStamp>,
    desired: &BTreeMap<VersionKey, VersionStamp>,
    target: &BTreeMap<VersionKey, VersionStamp>,
) -> Result<u64, CommandError> {
    let Some(current) = target.get(key) else {
        return Ok(expected);
    };
    if let Some(original) = source.get(key) {
        if expected == original.revision
            && desired
                .get(key)
                .is_some_and(|row| row.hash == original.hash)
        {
            return Ok(current.revision);
        }
    }
    if expected == current.revision {
        return Err(CommandError::conflict(
            "项目来源版本与保留的本机内容无法对应，请重新采集项目快照",
        ));
    }
    Ok(expected)
}

fn version_index(
    snapshot: &PortableSnapshot,
) -> Result<BTreeMap<VersionKey, VersionStamp>, CommandError> {
    let mut map = BTreeMap::new();
    for ((kind, identity), row) in index_snapshot(snapshot)? {
        map.insert(
            VersionKey::Object(kind, identity),
            VersionStamp {
                revision: row.revision,
                hash: row.hash,
            },
        );
    }
    for provider in &snapshot.provider_list {
        for model in &provider.model_list {
            insert(
                &mut map,
                VersionKey::Model(model.id),
                model.revision,
                &(provider.id, model),
            )?;
        }
    }
    for item in &snapshot.mcp_list {
        for binding in &item.binding_list {
            insert(
                &mut map,
                VersionKey::Binding("mcp", item.id, binding.tool_id.as_str().into(), None),
                binding.revision,
                binding,
            )?;
        }
    }
    for item in &snapshot.prompt_list {
        for binding in &item.binding_list {
            insert(
                &mut map,
                VersionKey::Binding(
                    "prompt",
                    item.id,
                    binding.tool_id.as_str().into(),
                    Some(binding.target_path.clone()),
                ),
                binding.revision,
                binding,
            )?;
        }
    }
    for item in &snapshot.skill_list {
        for binding in &item.binding_list {
            insert(
                &mut map,
                VersionKey::Binding(
                    "skill",
                    item.id,
                    binding.tool_id.as_str().into(),
                    Some(binding.target_path.clone()),
                ),
                binding.revision,
                binding,
            )?;
        }
    }
    for item in &snapshot.project_list {
        insert(
            &mut map,
            VersionKey::ProjectSnapshot(item.id),
            item.snapshot_revision,
            &(item.snapshot_revision, &item.snapshot),
        )?;
    }
    for item in &snapshot.routing_list {
        for member in &item.member_list {
            insert(
                &mut map,
                VersionKey::Member(
                    item.tool_id.as_str().into(),
                    member.provider_id,
                    matches!(member.member_type, PortableMemberType::Aggregation),
                ),
                member.revision,
                member,
            )?;
        }
        for alias in &item.alias_list {
            insert(
                &mut map,
                VersionKey::Alias(item.tool_id.as_str().into(), alias.alias.clone()),
                alias.revision,
                alias,
            )?;
        }
    }
    Ok(map)
}

fn insert(
    map: &mut BTreeMap<VersionKey, VersionStamp>,
    key: VersionKey,
    revision: u64,
    value: &impl Serialize,
) -> Result<(), CommandError> {
    map.insert(
        key,
        VersionStamp {
            revision,
            hash: fingerprint(value)?,
        },
    );
    Ok(())
}
