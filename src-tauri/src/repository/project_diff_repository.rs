use crate::domain::{CommandError, ToolId, ToolMode, project::*};
use rusqlite::{OptionalExtension, Transaction};
use serde::Serialize;
use uuid::Uuid;

#[derive(Serialize)]
struct ObservedToolBinding {
    mode: String,
    current_provider_id: Option<String>,
    direct_provider_id: Option<String>,
    route_provider_id: Option<String>,
    revision: u64,
}

#[derive(Serialize)]
pub(super) struct ObservedResourceBinding {
    pub(super) resource_id: Uuid,
    pub(super) resource_kind: ProjectResourceKind,
    pub(super) target_path: Option<String>,
    pub(super) configuration: ProjectResourceConfiguration,
    pub(super) binding_revision: u64,
    pub(super) resource_revision: Option<u64>,
}

#[derive(Serialize)]
struct ObservedToolState {
    tool_id: ToolId,
    binding: Option<ObservedToolBinding>,
    resource_list: Vec<ObservedResourceBinding>,
    provider_binding_list: Vec<(String, String)>,
}

pub(super) fn collect_project_diff(
    transaction: &Transaction<'_>,
    snapshot: &ProjectSnapshot,
    conflict_list: &[ProjectResourceConflict],
    tool_conflict_list: &[ProjectToolConflict],
) -> Result<ProjectConfigurationDiff, CommandError> {
    let mut observation_list = Vec::with_capacity(snapshot.tool_list.len());
    let mut tool_list = Vec::with_capacity(snapshot.tool_list.len());
    for tool in &snapshot.tool_list {
        let binding = transaction.query_row(
            "SELECT mode,current_provider_id,direct_provider_id,route_provider_id,revision FROM tool_bindings WHERE tool_id=?1",
            [tool.tool_id.as_str()],
            |row| Ok(ObservedToolBinding {
                mode: row.get(0)?, current_provider_id: row.get(1)?,
                direct_provider_id: row.get(2)?, route_provider_id: row.get(3)?, revision: row.get(4)?,
            }),
        ).optional()?;
        let current = binding
            .as_ref()
            .map(|binding| {
                let mode = match binding.mode.as_str() {
                    "direct" => ToolMode::Direct,
                    "routing" => ToolMode::Routing,
                    "aggregation" => ToolMode::Aggregation,
                    _ => return Err(CommandError::internal("工具绑定模式无效")),
                };
                let provider_id = binding
                    .current_provider_id
                    .as_deref()
                    .map(Uuid::parse_str)
                    .transpose()
                    .map_err(|_| CommandError::internal("工具 Provider ID 无效"))?;
                Ok(ProjectToolConfiguration { mode, provider_id })
            })
            .transpose()?;
        let resource_list = read_project_resource_bindings(transaction, &tool.tool_id)?;
        let mut resource_change_list = Vec::new();
        for resource in &resource_list {
            let desired = tool.resource_snapshot_list.iter().find(|desired| {
                desired.resource_id == resource.resource_id
                    && desired.resource_kind == resource.resource_kind
                    && desired.target_path == resource.target_path
            });
            // 应用不会删除绑定；快照外的绑定会禁用，Prompt 顺序按既有规则归零。
            let is_in_snapshot = desired.is_some();
            let desired = ProjectResourceConfiguration {
                enabled: desired.is_some_and(|resource| resource.enabled),
                sort_order: (resource.resource_kind == ProjectResourceKind::Prompt)
                    .then(|| desired.map_or(0, |resource| resource.sort_order)),
            };
            if desired != resource.configuration {
                resource_change_list.push(ProjectResourceChange {
                    resource_id: resource.resource_id,
                    resource_kind: resource.resource_kind,
                    target_path: resource.target_path.clone(),
                    current: Some(resource.configuration.clone()),
                    desired,
                    is_in_snapshot,
                });
            }
        }
        for desired in &tool.resource_snapshot_list {
            if !resource_list.iter().any(|resource| {
                desired.resource_id == resource.resource_id
                    && desired.resource_kind == resource.resource_kind
                    && desired.target_path == resource.target_path
            }) {
                resource_change_list.push(ProjectResourceChange {
                    resource_id: desired.resource_id,
                    resource_kind: desired.resource_kind,
                    target_path: desired.target_path.clone(),
                    current: None,
                    is_in_snapshot: true,
                    desired: ProjectResourceConfiguration {
                        enabled: desired.enabled,
                        sort_order: (desired.resource_kind == ProjectResourceKind::Prompt)
                            .then_some(desired.sort_order),
                    },
                });
            }
        }
        tool_list.push(ProjectToolDiff {
            tool_id: tool.tool_id.clone(),
            current,
            desired: ProjectToolConfiguration {
                mode: tool.mode.clone(),
                provider_id: tool.provider_id,
            },
            provider_binding_change: if let (Some(provider_id), Some(desired)) =
                (tool.provider_id, &tool.provider_binding)
            {
                Some(ProjectProviderBindingChange {
                    provider_id,
                    current: super::project_provider_repository::read_binding(
                        transaction,
                        &tool.tool_id,
                        provider_id,
                    )?
                    .configuration,
                    desired: desired.configuration.clone(),
                })
            } else {
                None
            },
            resource_change_list,
        });
        let mut provider_binding_list = Vec::new();
        let mut statement = transaction.prepare("SELECT provider_id,enabled,sort_order,config_patch_json,model_mapping_json,revision FROM tool_provider_bindings WHERE tool_id=?1 ORDER BY provider_id")?;
        let mut row_list = statement.query([tool.tool_id.as_str()])?;
        while let Some(row) = row_list.next()? {
            if provider_binding_list.len() >= 512 {
                return Err(CommandError::invalid("当前工具 Provider 绑定超过预检上限"));
            }
            let provider_id: String = row.get(0)?;
            // 完整观察未选中的绑定，但仅把摘要参与确认，不把未知专属配置返回前端。
            let hash = super::provider_repository::request_hash(&(
                row.get::<_, bool>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, u64>(5)?,
            ))?;
            provider_binding_list.push((provider_id, hash));
        }
        observation_list.push(ObservedToolState {
            tool_id: tool.tool_id.clone(),
            binding,
            resource_list,
            provider_binding_list,
        });
    }
    // 包括快照外的完整绑定，避免预检后新绑定被静默禁用；冲突集合覆盖快照引用的缺失资源。
    let current_state_hash = super::provider_repository::request_hash(&(
        observation_list,
        conflict_list,
        tool_conflict_list,
    ))?;
    Ok(ProjectConfigurationDiff {
        current_state_hash,
        tool_list,
    })
}

pub(super) fn read_project_resource_bindings(
    transaction: &Transaction<'_>,
    tool_id: &ToolId,
) -> Result<Vec<ObservedResourceBinding>, CommandError> {
    let mut resource_list = Vec::new();
    for (kind, sql) in [
        (
            ProjectResourceKind::Mcp,
            "SELECT b.mcp_id,NULL,b.enabled,NULL,b.revision,r.revision FROM mcp_bindings b LEFT JOIN mcp_servers r ON r.id=b.mcp_id WHERE b.tool_id=?1 ORDER BY b.mcp_id",
        ),
        (
            ProjectResourceKind::Prompt,
            "SELECT b.prompt_id,b.target_path,b.enabled,b.sort_order,b.revision,r.revision FROM prompt_bindings b LEFT JOIN prompts r ON r.id=b.prompt_id WHERE b.tool_id=?1 ORDER BY b.prompt_id,b.target_path",
        ),
        (
            ProjectResourceKind::Skill,
            "SELECT b.skill_id,b.target_path,b.enabled,NULL,b.revision,r.revision FROM skill_bindings b LEFT JOIN skills r ON r.id=b.skill_id WHERE b.tool_id=?1 ORDER BY b.skill_id,b.target_path",
        ),
    ] {
        let mut statement = transaction.prepare(sql)?;
        let mut row_list = statement.query([tool_id.as_str()])?;
        while let Some(row) = row_list.next()? {
            if resource_list.len() >= 512 {
                return Err(CommandError::invalid("当前工具资源绑定超过预检上限"));
            }
            resource_list.push(ObservedResourceBinding {
                resource_id: Uuid::parse_str(&row.get::<_, String>(0)?)
                    .map_err(|_| CommandError::internal("工具资源 ID 无效"))?,
                resource_kind: kind,
                target_path: row.get(1)?,
                configuration: ProjectResourceConfiguration {
                    enabled: row.get(2)?,
                    sort_order: row.get(3)?,
                },
                binding_revision: row.get(4)?,
                resource_revision: row.get(5)?,
            });
        }
    }
    Ok(resource_list)
}
