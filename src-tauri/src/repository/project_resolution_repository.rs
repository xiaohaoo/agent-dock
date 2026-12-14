use crate::domain::{CommandError, ToolId, project::*};
use rusqlite::{OptionalExtension, Transaction};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

pub(super) fn collect_resolution_options(
    snapshot: &ProjectSnapshot,
    tool_conflict_list: &[ProjectToolConflict],
    conflict_list: &[ProjectResourceConflict],
) -> Result<Vec<ProjectConflictOption>, CommandError> {
    let mut option_list = Vec::new();
    let mut target_set = HashSet::new();
    let missing_entity_set: HashSet<_> = conflict_list
        .iter()
        .filter(|conflict| conflict.current_revision.is_none())
        .filter_map(|conflict| {
            conflict.tool_id.as_ref().map(|tool_id| {
                (
                    tool_id,
                    conflict.resource_id,
                    conflict.resource_kind.as_str(),
                )
            })
        })
        .collect();
    for conflict in tool_conflict_list {
        let target = ProjectConflictTarget::ToolBinding {
            tool_id: conflict.tool_id.clone(),
        };
        target_set.insert(target.clone());
        option_list.push(ProjectConflictOption {
            target,
            source_revision: conflict.source_revision,
            source_binding_exists: None,
            current_revision: conflict.current_revision,
            state: conflict.state.clone(),
            can_use_current: conflict.current_revision.is_some(),
        });
    }
    for conflict in conflict_list {
        let tool_id = conflict
            .tool_id
            .as_ref()
            .ok_or_else(|| CommandError::internal("项目冲突缺少工具归属"))?;
        let target = ProjectConflictTarget::Resource {
            tool_id: tool_id.clone(),
            resource_id: conflict.resource_id,
            resource_kind: conflict.resource_kind.clone(),
            target_path: conflict.target_path.clone(),
        };
        if !target_set.insert(target.clone()) {
            continue;
        }
        let tool = snapshot
            .tool_list
            .iter()
            .find(|tool| &tool.tool_id == tool_id)
            .ok_or_else(|| CommandError::internal("项目冲突工具不在快照内"))?;
        let kind = conflict
            .resource_kind
            .strip_suffix("_binding")
            .unwrap_or(&conflict.resource_kind);
        let has_snapshot = if kind == "provider" {
            tool.provider_id == Some(conflict.resource_id)
        } else {
            tool.resource_snapshot_list.iter().any(|resource| {
                resource.resource_id == conflict.resource_id
                    && resource.resource_kind.as_str() == kind
                    && (!conflict.resource_kind.ends_with("_binding")
                        || resource.target_path == conflict.target_path)
            })
        };
        let entity_missing = missing_entity_set.contains(&(tool_id, conflict.resource_id, kind));
        option_list.push(ProjectConflictOption {
            target,
            source_revision: conflict.source_revision,
            source_binding_exists: (conflict.resource_kind == "provider_binding").then(|| {
                tool.provider_binding
                    .as_ref()
                    .is_some_and(|binding| binding.revision.is_some())
            }),
            current_revision: conflict.current_revision,
            state: conflict.state.clone(),
            can_use_current: has_snapshot
                && !entity_missing
                && (conflict.current_revision.is_some()
                    || (conflict.resource_kind == "provider_binding"
                        && tool.provider_binding.is_some())),
        });
    }
    Ok(option_list)
}

pub(super) fn prepare_resolved_snapshot(
    transaction: &Transaction<'_>,
    snapshot: &ProjectSnapshot,
    option_list: &[ProjectConflictOption],
    resolution_list: &[ProjectConflictResolution],
) -> Result<ProjectSnapshot, CommandError> {
    if resolution_list.len() != option_list.len() {
        return Err(CommandError::conflict(
            "请为全部项目冲突选择处理方式后重新预览",
        ));
    }
    let option_map: HashMap<_, _> = option_list
        .iter()
        .map(|option| (&option.target, option))
        .collect();
    let mut resolution_map = HashMap::new();
    for resolution in resolution_list {
        let option = option_map
            .get(&resolution.target)
            .ok_or_else(|| CommandError::invalid("项目决议包含预检之外的目标"))?;
        if resolution_map
            .insert(
                resolution.target.clone(),
                (resolution.choice, option.current_revision),
            )
            .is_some()
            || (resolution.choice == ProjectConflictChoice::UseCurrent && !option.can_use_current)
        {
            return Err(CommandError::invalid("项目决议重复或目标不能使用当前版本"));
        }
    }
    for (target, (choice, _)) in &resolution_map {
        if *choice == ProjectConflictChoice::KeepLocal {
            continue;
        }
        let tool_target = ProjectConflictTarget::ToolBinding {
            tool_id: target.tool_id().clone(),
        };
        if resolution_map
            .get(&tool_target)
            .is_some_and(|(parent, _)| *parent == ProjectConflictChoice::KeepLocal)
        {
            return Err(CommandError::invalid(
                "保留整个工具时，其资源决议也必须保留本地",
            ));
        }
        if let ProjectConflictTarget::Resource {
            tool_id,
            resource_id,
            resource_kind,
            ..
        } = target
        {
            if let Some(kind) = resource_kind.strip_suffix("_binding") {
                let parent = ProjectConflictTarget::Resource {
                    tool_id: tool_id.clone(),
                    resource_id: *resource_id,
                    resource_kind: kind.into(),
                    target_path: None,
                };
                if resolution_map
                    .get(&parent)
                    .is_some_and(|(choice, _)| *choice == ProjectConflictChoice::KeepLocal)
                {
                    return Err(CommandError::invalid(
                        "保留资源时，其绑定决议也必须保留本地",
                    ));
                }
            }
        }
    }
    let mut tool_list = Vec::new();
    for tool in &snapshot.tool_list {
        let mut effective = tool.clone();
        if let Some((choice, revision)) = resolution_map.get(&ProjectConflictTarget::ToolBinding {
            tool_id: tool.tool_id.clone(),
        }) {
            if *choice == ProjectConflictChoice::KeepLocal {
                continue;
            }
            effective.source_revision =
                revision.ok_or_else(|| CommandError::conflict("工具绑定已不存在"))?;
        }
        if let Some(provider_id) = tool.provider_id {
            if let Some((choice, revision)) = resolution_map.get(&resource_target(
                &tool.tool_id,
                provider_id,
                "provider",
                None,
            )) {
                if *choice == ProjectConflictChoice::UseCurrent {
                    effective.provider_revision = *revision;
                } else {
                    let current: Option<(Option<String>, Option<u64>)> = transaction.query_row(
                        "SELECT b.current_provider_id,p.revision FROM tool_bindings b LEFT JOIN providers p ON p.id=b.current_provider_id WHERE b.tool_id=?1",
                        [tool.tool_id.as_str()], |row| Ok((row.get(0)?, row.get(1)?)),
                    ).optional()?;
                    let (provider_id, revision) =
                        current.ok_or_else(|| CommandError::conflict("当前工具绑定已不存在"))?;
                    if provider_id.is_some() && revision.is_none() {
                        return Err(CommandError::conflict(
                            "当前 Provider 已不存在，请先修复工具配置",
                        ));
                    }
                    effective.provider_id = provider_id
                        .as_deref()
                        .map(Uuid::parse_str)
                        .transpose()
                        .map_err(|_| CommandError::internal("当前 Provider ID 无效"))?;
                    effective.provider_revision = revision;
                    effective.provider_binding = None;
                }
            }
            if let Some((choice, revision)) = resolution_map.get(&resource_target(
                &tool.tool_id,
                provider_id,
                "provider_binding",
                None,
            )) {
                if *choice == ProjectConflictChoice::KeepLocal {
                    effective.provider_binding = None;
                } else if let Some(binding) = &mut effective.provider_binding {
                    binding.revision = *revision;
                }
            }
        }
        let current_list = super::project_diff_repository::read_project_resource_bindings(
            transaction,
            &tool.tool_id,
        )?;
        let mut resource_list = Vec::new();
        for resource in &tool.resource_snapshot_list {
            let kind = resource.resource_kind.as_str();
            let entity = resolution_map.get(&resource_target(
                &tool.tool_id,
                resource.resource_id,
                kind,
                None,
            ));
            let binding = resolution_map.get(&resource_target(
                &tool.tool_id,
                resource.resource_id,
                &format!("{kind}_binding"),
                resource.target_path.clone(),
            ));
            // 保留绑定只复用实际存在的配置；缺失目标不创建占位绑定。
            if entity.is_some_and(|(choice, _)| *choice == ProjectConflictChoice::KeepLocal)
                || binding.is_some_and(|(choice, _)| *choice == ProjectConflictChoice::KeepLocal)
            {
                if let Some(current) = current_list.iter().find(|current| {
                    current.resource_id == resource.resource_id
                        && current.resource_kind == resource.resource_kind
                        && current.target_path == resource.target_path
                }) {
                    resource_list.push(current_snapshot(current, Some(resource.revision))?);
                }
            } else {
                let mut desired = resource.clone();
                if let Some((_, Some(revision))) = entity {
                    desired.revision = *revision;
                }
                if let Some((_, Some(revision))) = binding {
                    desired.binding_revision = *revision;
                }
                resource_list.push(desired);
            }
        }
        for current in &current_list {
            let keep_entity = resolution_map
                .get(&resource_target(
                    &tool.tool_id,
                    current.resource_id,
                    current.resource_kind.as_str(),
                    None,
                ))
                .is_some_and(|(choice, _)| *choice == ProjectConflictChoice::KeepLocal);
            if (keep_entity || tool.resource_id_list.contains(&current.resource_id))
                && !resource_list.iter().any(|resource| {
                    resource.resource_id == current.resource_id
                        && resource.resource_kind == current.resource_kind
                        && resource.target_path == current.target_path
                })
            {
                let historical_revision = tool
                    .resource_snapshot_list
                    .iter()
                    .find(|resource| {
                        resource.resource_id == current.resource_id
                            && resource.resource_kind == current.resource_kind
                    })
                    .map(|resource| resource.revision);
                resource_list.push(current_snapshot(current, historical_revision)?);
            }
        }
        effective.resource_snapshot_list = resource_list;
        effective.resource_id_list.clear();
        tool_list.push(effective);
    }
    let effective = ProjectSnapshot { tool_list };
    effective.validate()?;
    Ok(effective)
}

fn resource_target(
    tool_id: &ToolId,
    resource_id: Uuid,
    resource_kind: &str,
    target_path: Option<String>,
) -> ProjectConflictTarget {
    ProjectConflictTarget::Resource {
        tool_id: tool_id.clone(),
        resource_id,
        resource_kind: resource_kind.into(),
        target_path,
    }
}

fn current_snapshot(
    current: &super::project_diff_repository::ObservedResourceBinding,
    historical_revision: Option<u64>,
) -> Result<ProjectResourceSnapshot, CommandError> {
    Ok(ProjectResourceSnapshot {
        resource_id: current.resource_id,
        resource_kind: current.resource_kind,
        // 缺失实体只能保留已知历史引用；旧引用没有任何已知版本时要求先修复悬空绑定。
        revision: current
            .resource_revision
            .or(historical_revision)
            .ok_or_else(|| {
                CommandError::conflict("旧资源存在悬空绑定且版本未知，请先修复后重新预检")
            })?,
        binding_revision: current.binding_revision,
        enabled: current.configuration.enabled,
        target_path: current.target_path.clone(),
        sort_order: current.configuration.sort_order.unwrap_or(0),
    })
}
