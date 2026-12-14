//! 完整快照确认导入前的选择与引用闭包；这里不执行数据库或文件写入。
use super::{
    CommandError, ErrorCode,
    portable_preview::{PortableObjectKind, PortableObjectState, compare_snapshots, fingerprint},
    portable_snapshot::*,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

mod versioning;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct PortableImportPlanRequest {
    pub preview_operation_id: Uuid,
    pub archive_sha256: String,
    pub expected_preview_sha256: String,
    pub expected_local_snapshot_sha256: String,
    pub selection_list: Vec<PortableImportSelection>,
}

impl PortableImportPlanRequest {
    pub fn validate(&self) -> Result<(), CommandError> {
        if self.preview_operation_id.get_version_num() != 4
            || self.selection_list.len() > 10_000
            || [
                &self.archive_sha256,
                &self.expected_preview_sha256,
                &self.expected_local_snapshot_sha256,
            ]
            .into_iter()
            .any(|hash| {
                hash.len() != 64
                    || !hash
                        .bytes()
                        .all(|ch| ch.is_ascii_digit() || (b'a'..=b'f').contains(&ch))
            })
        {
            return Err(CommandError::invalid(
                "导入计划需要有效预览 ID、内容摘要及有界选择",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PortableImportChoice {
    KeepLocal,
    UseIncoming,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct PortableImportSelection {
    pub kind: PortableObjectKind,
    pub identity: String,
    pub incoming_hash: String,
    pub existing_hash: Option<String>,
    pub choice: PortableImportChoice,
}

pub(crate) struct PortableImportPlan {
    pub snapshot: PortableSnapshot,
    pub applied_key_set: BTreeSet<(PortableObjectKind, String)>,
    pub selection_sha256: String,
    pub plan_sha256: String,
}

impl PortableImportPlan {
    pub fn rebase_versions(
        &mut self,
        local: &PortableSnapshot,
        incoming: &PortableSnapshot,
    ) -> Result<(), CommandError> {
        versioning::rebase(self, local, incoming)
    }

    pub fn build(
        incoming: &PortableSnapshot,
        local: &PortableSnapshot,
        selection_list: &[PortableImportSelection],
    ) -> Result<Self, CommandError> {
        if selection_list.len() > 10_000 {
            return Err(CommandError::invalid("快照导入选择数量超限"));
        }
        let comparison_list = compare_snapshots(incoming, local)?;
        let required_map = comparison_list
            .iter()
            .filter(|item| item.state != PortableObjectState::Identical)
            .map(|item| ((item.kind, item.identity.as_str()), item))
            .collect::<BTreeMap<_, _>>();
        let mut selection_map = BTreeMap::new();
        let mut applied_key_set = BTreeSet::new();
        for selection in selection_list {
            let key = (selection.kind, selection.identity.as_str());
            let item = required_map
                .get(&key)
                .ok_or_else(|| CommandError::invalid("导入选择包含未知或无需选择的对象"))?;
            if selection_map.insert(key, selection).is_some() {
                return Err(CommandError::invalid("导入选择包含重复对象"));
            }
            if selection.incoming_hash != item.incoming_hash
                || selection.existing_hash != item.existing_hash
            {
                return Err(CommandError::new(
                    ErrorCode::ExternalModified,
                    "快照对象已变化，请重新预览并选择",
                ));
            }
            if selection.choice == PortableImportChoice::UseIncoming {
                applied_key_set.insert((selection.kind, selection.identity.clone()));
            }
        }
        if selection_map.len() != required_map.len() {
            return Err(CommandError::invalid(
                "请明确选择全部新增、冲突和身份碰撞对象",
            ));
        }
        // 只替换相同类型/稳定身份；未出现在归档中的本机对象永远不解释为删除。
        let snapshot = PortableSnapshot {
            format: local.format.clone(),
            profile: local.profile.clone(),
            version: local.version,
            provider_list: select_objects(
                &local.provider_list,
                &incoming.provider_list,
                PortableObjectKind::Provider,
                &applied_key_set,
                |item| item.id.to_string(),
            ),
            tool_binding_list: select_objects(
                &local.tool_binding_list,
                &incoming.tool_binding_list,
                PortableObjectKind::ToolBinding,
                &applied_key_set,
                |item| item.tool_id.as_str().into(),
            ),
            tool_provider_binding_list: select_objects(
                &local.tool_provider_binding_list,
                &incoming.tool_provider_binding_list,
                PortableObjectKind::ToolProviderBinding,
                &applied_key_set,
                |item| format!("{}:{}", item.tool_id.as_str(), item.provider_id),
            ),
            mcp_list: select_objects(
                &local.mcp_list,
                &incoming.mcp_list,
                PortableObjectKind::Mcp,
                &applied_key_set,
                |item| item.id.to_string(),
            ),
            prompt_list: select_objects(
                &local.prompt_list,
                &incoming.prompt_list,
                PortableObjectKind::Prompt,
                &applied_key_set,
                |item| item.id.to_string(),
            ),
            skill_repo_list: select_objects(
                &local.skill_repo_list,
                &incoming.skill_repo_list,
                PortableObjectKind::SkillRepo,
                &applied_key_set,
                |item| item.id.to_string(),
            ),
            skill_list: select_objects(
                &local.skill_list,
                &incoming.skill_list,
                PortableObjectKind::Skill,
                &applied_key_set,
                |item| item.id.to_string(),
            ),
            project_list: select_objects(
                &local.project_list,
                &incoming.project_list,
                PortableObjectKind::Project,
                &applied_key_set,
                |item| item.id.to_string(),
            ),
            pricing_list: select_objects(
                &local.pricing_list,
                &incoming.pricing_list,
                PortableObjectKind::Pricing,
                &applied_key_set,
                |item| item.model_id.clone(),
            ),
            routing_list: select_objects(
                &local.routing_list,
                &incoming.routing_list,
                PortableObjectKind::Routing,
                &applied_key_set,
                |item| item.tool_id.as_str().into(),
            ),
        };
        // 两份各自有效的快照，混合选择后可能产生悬空模型、项目资源或名称/身份冲突。
        snapshot.validate().map_err(|_| {
            CommandError::conflict("选择后的快照存在身份、资源目标或引用冲突，请调整关联对象的选择")
        })?;
        let selection_sha256 = fingerprint(&selection_map.values().collect::<Vec<_>>())?;
        let final_item_list = compare_snapshots(&snapshot, &snapshot)?;
        let plan_sha256 = fingerprint(&(&selection_sha256, &final_item_list))?;
        Ok(Self {
            snapshot,
            applied_key_set,
            selection_sha256,
            plan_sha256,
        })
    }
}

fn select_objects<T: Clone>(
    local_list: &[T],
    incoming_list: &[T],
    kind: PortableObjectKind,
    applied_key_set: &BTreeSet<(PortableObjectKind, String)>,
    identity: impl Fn(&T) -> String,
) -> Vec<T> {
    let mut object_map = local_list
        .iter()
        .map(|item| (identity(item), item))
        .collect::<BTreeMap<_, _>>();
    for item in incoming_list {
        let key = identity(item);
        if applied_key_set.contains(&(kind, key.clone())) {
            object_map.insert(key, item);
        }
    }
    object_map.into_values().cloned().collect()
}
