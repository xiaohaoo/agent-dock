//! 云快照的白名单内容模型；不复用含本机运行状态或凭据引用的 View。
use super::{AuthType, CommandError, Protocol, ProviderCategory, ToolId, ToolMode};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use uuid::Uuid;

mod validation;

pub(crate) const MAX_DATABASE_BYTES: usize = 8 * 1024 * 1024;
pub(crate) const MAX_RESOURCE_BYTES: u64 = 64 * 1024 * 1024;
pub(crate) const MAX_RESOURCE_FILE_BYTES: u64 = 8 * 1024 * 1024;
pub(crate) const MAX_RESOURCE_FILES: usize = 9_997;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PortableSnapshot {
    pub format: String,
    pub profile: String,
    pub version: u32,
    pub provider_list: Vec<PortableProvider>,
    pub tool_binding_list: Vec<PortableToolBinding>,
    pub tool_provider_binding_list: Vec<PortableToolProviderBinding>,
    pub mcp_list: Vec<PortableMcp>,
    pub prompt_list: Vec<PortablePrompt>,
    pub skill_repo_list: Vec<PortableSkillRepo>,
    pub skill_list: Vec<PortableSkill>,
    pub project_list: Vec<PortableProject>,
    pub pricing_list: Vec<PortablePricing>,
    pub routing_list: Vec<PortableRouting>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PortableProvider {
    pub id: Uuid,
    pub name: String,
    pub name_zh: Option<String>,
    pub category: ProviderCategory,
    pub protocol: Protocol,
    pub base_url: String,
    pub auth_type: AuthType,
    pub enabled: bool,
    pub sort_order: i64,
    pub revision: u64,
    pub model_list: Vec<PortableModel>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PortableModel {
    pub id: Uuid,
    pub model_id: String,
    pub display_name: Option<String>,
    pub context_window: Option<u64>,
    pub supports_tools: bool,
    pub supports_thinking: bool,
    pub supports_vision: bool,
    pub price: PortablePrice,
    pub revision: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PortablePrice {
    pub input_per_million_nano_usd: Option<u64>,
    pub output_per_million_nano_usd: Option<u64>,
    pub cache_read_per_million_nano_usd: Option<u64>,
    pub cache_write_per_million_nano_usd: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PortableToolBinding {
    pub tool_id: ToolId,
    pub mode: ToolMode,
    pub current_provider_id: Option<Uuid>,
    pub direct_provider_id: Option<Uuid>,
    pub route_provider_id: Option<Uuid>,
    pub revision: u64,
}

/// 尚无可移植字段契约时只接受空 patch，拒绝未知字段而非静默丢弃。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PortableConfigPatch {}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PortableToolProviderBinding {
    pub tool_id: ToolId,
    pub provider_id: Uuid,
    pub enabled: bool,
    pub sort_order: i64,
    pub config_patch: PortableConfigPatch,
    #[serde(deserialize_with = "unique_model_mapping")]
    pub model_mapping: BTreeMap<String, String>,
    pub revision: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PortableMcp {
    pub id: Uuid,
    pub name: String,
    pub description: Option<String>,
    pub config: super::mcp::McpConfig,
    pub revision: u64,
    pub binding_list: Vec<PortableMcpBinding>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PortableMcpBinding {
    pub tool_id: ToolId,
    pub enabled: bool,
    pub revision: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PortablePrompt {
    pub id: Uuid,
    pub name: String,
    pub prompt_type: String,
    pub content: String,
    pub content_hash: String,
    pub enabled: bool,
    pub revision: u64,
    pub binding_list: Vec<super::prompt::PromptBindingView>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PortableSkillRepo {
    pub id: Uuid,
    pub repository_url: String,
    pub branch: String,
    pub enabled: bool,
    pub revision: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PortableSkill {
    pub id: Uuid,
    pub name: String,
    pub repository_id: Option<Uuid>,
    pub repository_path: Option<String>,
    pub source_url: Option<String>,
    pub installed_version: Option<String>,
    pub content_hash: String,
    pub enabled: bool,
    pub revision: u64,
    pub file_list: Vec<PortableSkillFile>,
    pub binding_list: Vec<PortableSkillBinding>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct PortableSkillFile {
    pub relative_path: String,
    pub size: u64,
    pub sha256: String,
    pub is_executable: bool,
}

impl PortableSkillFile {
    pub fn archive_path(&self, skill_id: Uuid) -> String {
        format!("resources/skills/{skill_id}/{}", self.relative_path)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PortableSkillBinding {
    pub tool_id: ToolId,
    pub target_path: String,
    pub enabled: bool,
    pub revision: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PortableProject {
    pub id: Uuid,
    pub name: String,
    pub directory_id: String,
    pub revision: u64,
    pub snapshot_revision: u64,
    pub snapshot: super::project::ProjectSnapshot,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PortablePriceSource {
    Builtin,
    Imported,
    User,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PortablePricing {
    pub model_id: String,
    pub display_name: String,
    pub price: PortablePrice,
    pub source: PortablePriceSource,
    pub revision: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PortableRouting {
    pub tool_id: ToolId,
    pub policy: super::routing::RoutingConfigPatch,
    pub revision: u64,
    pub member_list: Vec<PortableRoutingMember>,
    pub alias_list: Vec<PortableRoutingAlias>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PortableMemberType {
    Failover,
    Aggregation,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PortableRoutingMember {
    pub provider_id: Uuid,
    pub member_type: PortableMemberType,
    pub sort_order: i64,
    pub enabled: bool,
    pub is_default: bool,
    pub revision: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PortableRoutingAlias {
    pub alias: String,
    pub provider_id: Uuid,
    pub model_id: String,
    pub revision: u64,
}

pub(crate) fn validate_relative_path(path: &str) -> Result<(), CommandError> {
    validation::validate_relative_path(path)
}

pub(crate) fn skill_content_hash(skill_id: Uuid, file_list: &[PortableSkillFile]) -> String {
    validation::skill_content_hash(skill_id, file_list)
}

pub(crate) fn unique_model_mapping<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<String, String>, D::Error> {
    struct MappingVisitor;
    impl<'de> serde::de::Visitor<'de> for MappingVisitor {
        type Value = BTreeMap<String, String>;
        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("不含重复模型 ID 的映射")
        }
        fn visit_map<A: serde::de::MapAccess<'de>>(
            self,
            mut access: A,
        ) -> Result<Self::Value, A::Error> {
            let mut model_map = BTreeMap::new();
            while let Some((alias, model)) = access.next_entry::<String, String>()? {
                if model_map.insert(alias, model).is_some() {
                    return Err(serde::de::Error::custom("重复模型 ID"));
                }
            }
            Ok(model_map)
        }
    }
    deserializer.deserialize_map(MappingVisitor)
}
