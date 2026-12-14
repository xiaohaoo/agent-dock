use crate::domain::{CommandError, ErrorCode, ToolId, project::*};
use rusqlite::{OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ProjectProviderRollback {
    tool_id: ToolId,
    provider_id: Uuid,
    before: ProjectProviderBindingSnapshot,
    after_revision: Option<u64>,
}

pub(super) fn read_binding(
    transaction: &Transaction<'_>,
    tool_id: &ToolId,
    provider_id: Uuid,
) -> Result<ProjectProviderBindingSnapshot, CommandError> {
    let row: Option<(bool, i64, String, String, u64)> = transaction.query_row(
        "SELECT enabled,sort_order,config_patch_json,model_mapping_json,revision FROM tool_provider_bindings WHERE tool_id=?1 AND provider_id=?2",
        params![tool_id.as_str(), provider_id.to_string()],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
    ).optional()?;
    let Some((enabled, sort_order, patch_json, mapping_json, revision)) = row else {
        return Ok(ProjectProviderBindingSnapshot {
            revision: None,
            configuration: None,
        });
    };
    // 不将未知专属字段投影至项目快照、差异或恢复点。
    let unsupported = || {
        CommandError::new(
            ErrorCode::UnsupportedFormat,
            "项目 Provider 绑定含不受支持的配置，请先修复绑定",
        )
    };
    if patch_json.len() > 64 * 1024 || mapping_json.len() > 512 * 1024 {
        return Err(unsupported());
    }
    if !serde_json::from_str::<serde_json::Value>(&patch_json)
        .map_err(|_| unsupported())?
        .as_object()
        .is_some_and(serde_json::Map::is_empty)
    {
        return Err(unsupported());
    }
    #[derive(Deserialize)]
    struct Mapping(
        #[serde(deserialize_with = "crate::domain::portable_snapshot::unique_model_mapping")]
        std::collections::BTreeMap<String, String>,
    );
    let configuration = ProjectProviderConfiguration {
        enabled,
        sort_order,
        model_mapping: serde_json::from_str::<Mapping>(&mapping_json)
            .map_err(|_| unsupported())?
            .0,
    };
    configuration.validate().map_err(|_| unsupported())?;
    Ok(ProjectProviderBindingSnapshot {
        revision: Some(revision),
        configuration: Some(configuration),
    })
}

pub(super) fn collect_conflict(
    transaction: &Transaction<'_>,
    tool: &ProjectToolSnapshot,
    conflict_list: &mut Vec<ProjectResourceConflict>,
) -> Result<(), CommandError> {
    let (Some(provider_id), Some(desired)) = (tool.provider_id, &tool.provider_binding) else {
        return Ok(());
    };
    let current = read_binding(transaction, &tool.tool_id, provider_id)?;
    if current.revision != desired.revision {
        conflict_list.push(ProjectResourceConflict {
            resource_id: provider_id,
            tool_id: Some(tool.tool_id.clone()),
            target_path: None,
            resource_kind: "provider_binding".into(),
            source_revision: desired.revision.unwrap_or(0),
            current_revision: current.revision,
            state: if current.revision.is_none() {
                ProjectConflictState::Missing
            } else {
                ProjectConflictState::RevisionMismatch
            },
        });
    }
    Ok(())
}

pub(super) fn validate_models(
    transaction: &Transaction<'_>,
    tool: &ProjectToolSnapshot,
) -> Result<(), CommandError> {
    let (Some(provider_id), Some(binding)) = (tool.provider_id, &tool.provider_binding) else {
        return Ok(());
    };
    if let Some(configuration) = &binding.configuration {
        let mut statement =
            transaction.prepare("SELECT model_id FROM provider_models WHERE provider_id=?1")?;
        let model_set = statement
            .query_map([provider_id.to_string()], |row| row.get::<_, String>(0))?
            .collect::<Result<std::collections::HashSet<_>, _>>()?;
        for model in configuration.model_mapping.values() {
            if !model_set.contains(model) {
                return Err(CommandError::conflict(
                    "项目模型不在当前 Provider 模型列表中，请重新采集快照",
                ));
            }
        }
    }
    Ok(())
}

pub(super) fn capture_rollback(
    transaction: &Transaction<'_>,
    snapshot: &ProjectSnapshot,
) -> Result<Vec<ProjectProviderRollback>, CommandError> {
    let mut rollback_list = Vec::new();
    for tool in &snapshot.tool_list {
        let (Some(provider_id), Some(desired)) = (tool.provider_id, &tool.provider_binding) else {
            continue;
        };
        let before = read_binding(transaction, &tool.tool_id, provider_id)?;
        if before.revision != desired.revision {
            return Err(CommandError::conflict(
                "项目 Provider 绑定在应用期间发生变化",
            ));
        }
        if before.configuration.is_none() && desired.configuration.is_none() {
            continue;
        }
        let after_revision = desired
            .configuration
            .as_ref()
            .map(|_| next_revision(before.revision.unwrap_or(0)))
            .transpose()?;
        if before.configuration.is_some() {
            // 发布前确认存在可用的回滚版本，删除后恢复也需越过原版本。
            let published_revision = match after_revision {
                Some(revision) => revision,
                None => next_revision(before.revision.unwrap_or(0))?,
            };
            next_revision(published_revision)?;
        }
        rollback_list.push(ProjectProviderRollback {
            tool_id: tool.tool_id.clone(),
            provider_id,
            before,
            after_revision,
        });
    }
    Ok(rollback_list)
}

pub(super) fn apply_binding(
    transaction: &Transaction<'_>,
    tool: &ProjectToolSnapshot,
    now: i64,
) -> Result<(), CommandError> {
    let (Some(provider_id), Some(desired)) = (tool.provider_id, &tool.provider_binding) else {
        return Ok(());
    };
    write_binding(transaction, &tool.tool_id, provider_id, desired, None, now)
}

fn next_revision(revision: u64) -> Result<u64, CommandError> {
    if revision >= i64::MAX as u64 {
        return Err(CommandError::conflict("Provider 绑定版本已达到上限"));
    }
    Ok(revision + 1)
}

fn write_binding(
    transaction: &Transaction<'_>,
    tool_id: &ToolId,
    provider_id: Uuid,
    desired: &ProjectProviderBindingSnapshot,
    restored_revision: Option<u64>,
    now: i64,
) -> Result<(), CommandError> {
    let current = read_binding(transaction, tool_id, provider_id)?;
    if current.revision != desired.revision {
        return Err(CommandError::conflict(
            "项目 Provider 绑定在提交期间发生变化",
        ));
    }
    let changed = if let Some(configuration) = &desired.configuration {
        let revision = match restored_revision {
            Some(revision) => revision,
            None => next_revision(desired.revision.unwrap_or(0))?,
        };
        let mapping_json = serde_json::to_string(&configuration.model_mapping)
            .map_err(|_| CommandError::internal("项目模型映射编码失败"))?;
        if let Some(expected) = desired.revision {
            transaction.execute(
                "UPDATE tool_provider_bindings SET enabled=?1,sort_order=?2,config_patch_json='{}',model_mapping_json=?3,revision=?4,updated_at=?5 WHERE tool_id=?6 AND provider_id=?7 AND revision=?8",
                params![configuration.enabled, configuration.sort_order, mapping_json, revision, now, tool_id.as_str(), provider_id.to_string(), expected],
            )?
        } else {
            transaction.execute(
                "INSERT INTO tool_provider_bindings(tool_id,provider_id,enabled,sort_order,config_patch_json,model_mapping_json,revision,updated_at) VALUES(?1,?2,?3,?4,'{}',?5,?6,?7)",
                params![tool_id.as_str(), provider_id.to_string(), configuration.enabled, configuration.sort_order, mapping_json, revision, now],
            )?
        }
    } else if let Some(expected) = desired.revision {
        transaction.execute("DELETE FROM tool_provider_bindings WHERE tool_id=?1 AND provider_id=?2 AND revision=?3", params![tool_id.as_str(), provider_id.to_string(), expected])?
    } else {
        return Ok(());
    };
    if changed != 1 {
        return Err(CommandError::conflict("项目 Provider 绑定未能完整提交"));
    }
    Ok(())
}

pub(super) fn collect_rollback_conflicts(
    transaction: &Transaction<'_>,
    rollback_list: &[ProjectProviderRollback],
    conflict_list: &mut Vec<ProjectRollbackConflict>,
) -> Result<(), CommandError> {
    for item in rollback_list {
        let current_revision = read_binding(transaction, &item.tool_id, item.provider_id)?.revision;
        if current_revision != item.after_revision {
            conflict_list.push(ProjectRollbackConflict {
                target_id: format!("{}:{}", item.tool_id.as_str(), item.provider_id),
                resource_kind: "provider_binding".into(),
                target_path: None,
                expected_revision: item.after_revision,
                current_revision,
            });
        }
    }
    Ok(())
}

pub(super) fn rollback_bindings(
    transaction: &Transaction<'_>,
    rollback_list: &[ProjectProviderRollback],
    now: i64,
) -> Result<u32, CommandError> {
    for item in rollback_list {
        let desired = ProjectProviderBindingSnapshot {
            revision: item.after_revision,
            configuration: item.before.configuration.clone(),
        };
        let restored_revision = if item.before.configuration.is_some() {
            // 删除后恢复也越过删除前版本，避免旧快照误认为未发生过切换。
            Some(next_revision(item.after_revision.unwrap_or(
                next_revision(item.before.revision.unwrap_or(0))?,
            ))?)
        } else {
            None
        };
        write_binding(
            transaction,
            &item.tool_id,
            item.provider_id,
            &desired,
            restored_revision,
            now,
        )?;
    }
    u32::try_from(rollback_list.len())
        .map_err(|_| CommandError::internal("回滚 Provider 绑定数量溢出"))
}
