use super::{CommandError, ErrorCode, ToolId, portable_snapshot::*};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PortableObjectKind {
    Provider,
    ToolBinding,
    ToolProviderBinding,
    Mcp,
    Prompt,
    SkillRepo,
    Skill,
    Project,
    Pricing,
    Routing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PortableObjectState {
    Added,
    Identical,
    Conflict,
    IdentityCollision,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReassociationReason {
    MissingLocal,
    ConnectionChanged,
    MissingSlot,
    Pending,
    ReferenceUnverified,
    ProjectDirectory,
    NativeToolConfiguration,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PortableReassociation {
    pub reason: ReassociationReason,
    pub slot: Option<String>,
    pub tool_id: Option<ToolId>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PortableIdentityCollision {
    pub kind: PortableObjectKind,
    pub identity: String,
    pub existing_hash: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PortablePreviewItem {
    pub kind: PortableObjectKind,
    pub identity: String,
    pub label: String,
    pub state: PortableObjectState,
    pub incoming_hash: String,
    pub existing_hash: Option<String>,
    // 版本使用十进制文本，避免 JavaScript 对 i64 范围的整数丢失精度。
    pub incoming_revision: String,
    pub existing_revision: Option<String>,
    pub collision_list: Vec<PortableIdentityCollision>,
    pub reassociation_list: Vec<PortableReassociation>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PortablePreviewCounts {
    pub total: u32,
    pub added: u32,
    pub identical: u32,
    pub conflict: u32,
    pub identity_collision: u32,
    pub reassociation: u32,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PortablePreviewPage {
    pub operation_id: Uuid,
    pub snapshot_id: Uuid,
    pub archive_sha256: String,
    pub manifest_sha256: String,
    pub local_snapshot_sha256: String,
    pub preview_sha256: String,
    pub created_at: i64,
    pub expires_at: i64,
    pub counts: PortablePreviewCounts,
    pub items: Vec<PortablePreviewItem>,
    pub next_cursor: Option<String>,
    pub has_more: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PortablePreviewQuery {
    pub operation_id: Uuid,
    pub cursor: Option<String>,
    pub limit: u32,
    pub kind: Option<PortableObjectKind>,
    pub state: Option<PortableObjectState>,
}

impl PortablePreviewQuery {
    pub fn validate(&self) -> Result<(), CommandError> {
        if self.operation_id.get_version_num() != 4
            || !(1..=200).contains(&self.limit)
            || self.cursor.as_ref().is_some_and(|value| value.len() > 90)
        {
            return Err(CommandError::invalid("快照预览分页参数无效"));
        }
        Ok(())
    }
}

#[derive(Clone)]
pub(crate) struct PortablePreviewInput {
    pub operation_id: Uuid,
    pub archive_sha256: String,
}
impl PortablePreviewInput {
    pub fn validate(&self) -> Result<(), CommandError> {
        if self.operation_id.get_version_num() != 4
            || self.archive_sha256.len() != 64
            || !self
                .archive_sha256
                .bytes()
                .all(|ch| ch.is_ascii_digit() || (b'a'..=b'f').contains(&ch))
        {
            return Err(CommandError::invalid("快照预览需要 UUID v4 和 SHA-256"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct LocalCredentialSlot {
    pub owner_kind: String,
    pub owner_id: Uuid,
    pub kind: String,
    pub slot: String,
    pub revision: u64,
}
#[derive(Debug, Clone, Serialize)]
pub(crate) struct LocalCredentialInventory {
    pub slot_list: Vec<LocalCredentialSlot>,
    pub pending_set: BTreeSet<(String, Uuid)>,
}

pub(crate) fn compare_snapshots(
    incoming: &PortableSnapshot,
    local: &PortableSnapshot,
) -> Result<Vec<PortablePreviewItem>, CommandError> {
    incoming.validate()?;
    local.validate()?;
    let incoming_map = index_snapshot(incoming)?;
    let local_map = index_snapshot(local)?;
    let mut logical_map = BTreeMap::new();
    let mut owned_id_map = BTreeMap::new();
    for (key, item) in &local_map {
        if let Some(logical) = &item.logical_identity {
            logical_map.insert((item.kind, logical.as_str()), key);
        }
        for id in &item.owned_id_list {
            owned_id_map.insert(*id, key);
        }
    }
    let mut item_list = Vec::with_capacity(incoming_map.len());
    for (key, item) in &incoming_map {
        let existing = local_map.get(key);
        let mut collision_set = BTreeSet::new();
        if let Some(logical) = &item.logical_identity {
            if let Some(local_key) = logical_map.get(&(item.kind, logical.as_str())) {
                if *local_key != key {
                    collision_set.insert((*local_key).clone());
                }
            }
        }
        for id in &item.owned_id_list {
            if let Some(local_key) = owned_id_map.get(id) {
                if *local_key != key {
                    collision_set.insert((*local_key).clone());
                }
            }
        }
        let state = if !collision_set.is_empty() {
            PortableObjectState::IdentityCollision
        } else if let Some(existing) = existing {
            if existing.hash == item.hash {
                PortableObjectState::Identical
            } else {
                PortableObjectState::Conflict
            }
        } else {
            PortableObjectState::Added
        };
        let collision_list = collision_set
            .into_iter()
            .map(|key| {
                let existing = &local_map[&key];
                PortableIdentityCollision {
                    kind: key.0,
                    identity: key.1,
                    existing_hash: existing.hash.clone(),
                }
            })
            .collect();
        item_list.push(PortablePreviewItem {
            kind: item.kind,
            identity: item.identity.clone(),
            label: item.label.clone(),
            state,
            incoming_hash: item.hash.clone(),
            existing_hash: existing.map(|value| value.hash.clone()),
            incoming_revision: item.revision.to_string(),
            existing_revision: existing.map(|value| value.revision.to_string()),
            collision_list,
            reassociation_list: Vec::new(),
        });
    }
    Ok(item_list)
}

pub(super) struct ObjectFingerprint {
    kind: PortableObjectKind,
    identity: String,
    label: String,
    pub(super) hash: String,
    pub(super) revision: u64,
    logical_identity: Option<String>,
    owned_id_list: Vec<Uuid>,
}

pub(super) fn index_snapshot(
    snapshot: &PortableSnapshot,
) -> Result<BTreeMap<(PortableObjectKind, String), ObjectFingerprint>, CommandError> {
    // 克隆只用于规范化输入集合顺序；原始快照及其历史版本不会被修改。
    let mut canonical = snapshot.clone();
    let mut object_map = BTreeMap::new();
    for item in &mut canonical.provider_list {
        item.model_list.sort_by_key(|model| model.id);
        let mut owned_id_list = vec![item.id];
        owned_id_list.extend(item.model_list.iter().map(|model| model.id));
        insert(
            &mut object_map,
            PortableObjectKind::Provider,
            item.id.to_string(),
            &item.name,
            item.revision,
            Some(item.name.clone()),
            owned_id_list,
            item,
        )?;
    }
    for item in &canonical.tool_binding_list {
        insert(
            &mut object_map,
            PortableObjectKind::ToolBinding,
            item.tool_id.as_str().into(),
            item.tool_id.as_str(),
            item.revision,
            None,
            Vec::new(),
            item,
        )?;
    }
    for item in &canonical.tool_provider_binding_list {
        insert(
            &mut object_map,
            PortableObjectKind::ToolProviderBinding,
            format!("{}:{}", item.tool_id.as_str(), item.provider_id),
            item.tool_id.as_str(),
            item.revision,
            None,
            Vec::new(),
            item,
        )?;
    }
    for item in &mut canonical.mcp_list {
        item.binding_list
            .sort_by(|a, b| a.tool_id.as_str().cmp(b.tool_id.as_str()));
        item.config
            .credential_slot_list
            .sort_by(|a, b| a.slot.cmp(&b.slot));
        insert(
            &mut object_map,
            PortableObjectKind::Mcp,
            item.id.to_string(),
            &item.name,
            item.revision,
            Some(item.name.clone()),
            vec![item.id],
            item,
        )?;
    }
    for item in &mut canonical.prompt_list {
        item.binding_list.sort_by(|a, b| {
            (a.tool_id.as_str(), &a.target_path).cmp(&(b.tool_id.as_str(), &b.target_path))
        });
        insert(
            &mut object_map,
            PortableObjectKind::Prompt,
            item.id.to_string(),
            &item.name,
            item.revision,
            Some(item.name.clone()),
            vec![item.id],
            item,
        )?;
    }
    for item in &canonical.skill_repo_list {
        let logical = serde_json::to_string(&(&item.repository_url, &item.branch))
            .map_err(|_| encoding_error())?;
        insert(
            &mut object_map,
            PortableObjectKind::SkillRepo,
            item.id.to_string(),
            &item.repository_url,
            item.revision,
            Some(logical),
            vec![item.id],
            item,
        )?;
    }
    for item in &mut canonical.skill_list {
        item.binding_list.sort_by(|a, b| {
            (a.tool_id.as_str(), &a.target_path).cmp(&(b.tool_id.as_str(), &b.target_path))
        });
        item.file_list
            .sort_by(|a, b| a.relative_path.cmp(&b.relative_path));
        insert(
            &mut object_map,
            PortableObjectKind::Skill,
            item.id.to_string(),
            &item.name,
            item.revision,
            None,
            vec![item.id],
            item,
        )?;
    }
    for item in &mut canonical.project_list {
        item.snapshot
            .tool_list
            .sort_by(|a, b| a.tool_id.as_str().cmp(b.tool_id.as_str()));
        for tool in &mut item.snapshot.tool_list {
            tool.resource_snapshot_list.sort_by(|a, b| {
                (a.resource_kind.as_str(), a.resource_id, &a.target_path).cmp(&(
                    b.resource_kind.as_str(),
                    b.resource_id,
                    &b.target_path,
                ))
            });
        }
        insert(
            &mut object_map,
            PortableObjectKind::Project,
            item.id.to_string(),
            &item.name,
            item.revision,
            Some(item.directory_id.to_lowercase()),
            vec![item.id],
            item,
        )?;
    }
    for item in &canonical.pricing_list {
        insert(
            &mut object_map,
            PortableObjectKind::Pricing,
            item.model_id.clone(),
            &item.display_name,
            item.revision,
            None,
            Vec::new(),
            item,
        )?;
    }
    for item in &mut canonical.routing_list {
        item.member_list.sort_by(|a, b| {
            (
                matches!(a.member_type, PortableMemberType::Aggregation),
                a.provider_id,
            )
                .cmp(&(
                    matches!(b.member_type, PortableMemberType::Aggregation),
                    b.provider_id,
                ))
        });
        item.alias_list.sort_by(|a, b| a.alias.cmp(&b.alias));
        insert(
            &mut object_map,
            PortableObjectKind::Routing,
            item.tool_id.as_str().into(),
            item.tool_id.as_str(),
            item.revision,
            None,
            Vec::new(),
            item,
        )?;
    }
    Ok(object_map)
}

fn insert<T: Serialize>(
    map: &mut BTreeMap<(PortableObjectKind, String), ObjectFingerprint>,
    kind: PortableObjectKind,
    identity: String,
    label: &str,
    revision: u64,
    logical_identity: Option<String>,
    owned_id_list: Vec<Uuid>,
    value: &T,
) -> Result<(), CommandError> {
    let hash = fingerprint(value)?;
    let key = (kind, identity.clone());
    if map
        .insert(
            key,
            ObjectFingerprint {
                kind,
                identity,
                label: label.into(),
                hash,
                revision,
                logical_identity,
                owned_id_list,
            },
        )
        .is_some()
    {
        return Err(CommandError::invalid("快照预览包含重复对象身份"));
    }
    Ok(())
}

pub(crate) fn fingerprint(value: &impl Serialize) -> Result<String, CommandError> {
    Ok(format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(value).map_err(|_| encoding_error())?)
    ))
}

pub(crate) fn metadata_fingerprint(snapshot: &PortableSnapshot) -> Result<String, CommandError> {
    let mut metadata = snapshot.clone();
    for skill in &mut metadata.skill_list {
        skill.file_list.clear();
    }
    let index = index_snapshot(&metadata)?;
    fingerprint(
        &index
            .iter()
            .map(|(key, item)| (key, &item.hash))
            .collect::<Vec<_>>(),
    )
}
fn encoding_error() -> CommandError {
    CommandError::new(ErrorCode::Internal, "快照预览摘要编码失败")
}
