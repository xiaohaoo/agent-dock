use super::{CommandError, Page, ToolId, ToolMode};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub(crate) fn validate_skill_publication_path(path: &str) -> Result<(), CommandError> {
    super::portable_snapshot::validate_relative_path(path)?;
    // 父目录可保留中文等Unicode字节；文件名和大小写身份仍受目标锁的既有门禁约束。
    if !path.rsplit('/').next().is_some_and(str::is_ascii)
        || path.to_lowercase() != path.to_ascii_lowercase()
        || path.to_uppercase() != path.to_ascii_uppercase()
    {
        return Err(CommandError::new(
            super::ErrorCode::UnsupportedVersion,
            "项目 Skill 文件名须为 ASCII，父目录不能含未经核实的 Unicode 大小写映射",
        ));
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectToolSnapshot {
    pub tool_id: ToolId,
    pub mode: ToolMode,
    pub provider_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_binding: Option<ProjectProviderBindingSnapshot>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resource_snapshot_list: Vec<ProjectResourceSnapshot>,
    #[serde(default)]
    pub resource_id_list: Vec<Uuid>,
    pub source_revision: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectProviderBindingSnapshot {
    pub revision: Option<u64>,
    pub configuration: Option<ProjectProviderConfiguration>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectProviderConfiguration {
    pub enabled: bool,
    pub sort_order: i64,
    #[serde(deserialize_with = "super::portable_snapshot::unique_model_mapping")]
    pub model_mapping: std::collections::BTreeMap<String, String>,
}

impl ProjectProviderConfiguration {
    pub(crate) fn validate(&self) -> Result<(), CommandError> {
        if self.model_mapping.len() > 200
            || self.model_mapping.iter().any(|(alias, model)| {
                [alias, model].iter().any(|text| {
                    text.trim().is_empty()
                        || text.chars().count() > 200
                        || text.chars().any(char::is_control)
                })
            })
        {
            return Err(CommandError::invalid("项目模型映射无效或超过上限"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectResourceKind {
    Mcp,
    Prompt,
    Skill,
}

impl ProjectResourceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Mcp => "mcp",
            Self::Prompt => "prompt",
            Self::Skill => "skill",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectResourceSnapshot {
    pub resource_id: Uuid,
    pub resource_kind: ProjectResourceKind,
    pub revision: u64,
    pub binding_revision: u64,
    pub enabled: bool,
    pub target_path: Option<String>,
    pub sort_order: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectSnapshot {
    #[serde(default)]
    pub tool_list: Vec<ProjectToolSnapshot>,
}

impl ProjectSnapshot {
    pub fn validate(&self) -> Result<(), CommandError> {
        if self.tool_list.len() > 32 {
            return Err(CommandError::invalid("项目快照工具数量超限"));
        }
        let mut tool_set = std::collections::HashSet::new();
        for item in &self.tool_list {
            if !tool_set.insert(item.tool_id.as_str())
                || item.resource_id_list.len() + item.resource_snapshot_list.len() > 512
            {
                return Err(CommandError::invalid("项目快照包含重复工具或资源数量超限"));
            }
            match item.mode {
                ToolMode::Routing if !item.tool_id.supports_routing() => {
                    return Err(CommandError::new(
                        crate::domain::ErrorCode::UnsupportedFormat,
                        "项目快照包含不支持路由的工具模式",
                    ));
                }
                ToolMode::Aggregation
                    if !matches!(item.tool_id, ToolId::ClaudeCode | ToolId::Codex) =>
                {
                    return Err(CommandError::new(
                        crate::domain::ErrorCode::UnsupportedFormat,
                        "项目快照包含不支持聚合的工具模式",
                    ));
                }
                _ => {}
            }
            if item.source_revision > i64::MAX as u64
                || item
                    .provider_revision
                    .is_some_and(|revision| revision > i64::MAX as u64)
                || (item.provider_id.is_none() && item.provider_revision.is_some())
                || item.provider_id.is_some_and(|id| id.is_nil())
            {
                return Err(CommandError::invalid("项目快照版本无效"));
            }
            let mut resource_set = std::collections::HashSet::new();
            if let Some(binding) = &item.provider_binding {
                if item.provider_id.is_none()
                    || binding
                        .revision
                        .is_some_and(|revision| revision > i64::MAX as u64)
                {
                    return Err(CommandError::invalid("项目 Provider 绑定引用或版本无效"));
                }
                if let Some(configuration) = &binding.configuration {
                    configuration.validate()?;
                }
            }
            let mut legacy_id_set = std::collections::HashSet::new();
            for id in &item.resource_id_list {
                if id.is_nil() || !legacy_id_set.insert(*id) {
                    return Err(CommandError::invalid("项目快照包含无效或重复资源"));
                }
            }
            for resource in &item.resource_snapshot_list {
                if resource.resource_id.is_nil()
                    || legacy_id_set.contains(&resource.resource_id)
                    || resource.revision > i64::MAX as u64
                    || resource.binding_revision > i64::MAX as u64
                    || !resource_set.insert((
                        resource.resource_kind,
                        resource.resource_id,
                        &resource.target_path,
                    ))
                {
                    return Err(CommandError::invalid("项目资源快照包含无效版本或重复绑定"));
                }
                match (resource.resource_kind, resource.target_path.as_deref()) {
                    (ProjectResourceKind::Mcp, None) => {}
                    (ProjectResourceKind::Prompt | ProjectResourceKind::Skill, Some(path))
                        if !path.is_empty()
                            && path.len() <= 512
                            && !path.starts_with('/')
                            && !path.contains([':', '\\'])
                            && !path.chars().any(char::is_control)
                            && path
                                .split('/')
                                .all(|part| !part.is_empty() && part != "." && part != "..") => {}
                    _ => return Err(CommandError::invalid("项目资源绑定目标路径无效")),
                }
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectView {
    pub project_id: Uuid,
    pub name: String,
    pub directory_id: String,
    pub snapshot_id: Uuid,
    pub snapshot: ProjectSnapshot,
    pub revision: u64,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectExport {
    pub format: String,
    pub version: u32,
    pub project_list: Vec<ProjectExportItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectExportItem {
    pub name: String,
    pub directory_id: String,
    pub snapshot: ProjectSnapshot,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectImportRequest {
    pub operation_id: Uuid,
    pub snapshot: ProjectExport,
    pub confirm: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectImportResult {
    pub operation_id: Uuid,
    pub imported_list: Vec<ProjectView>,
    pub skipped_count: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectQuery {
    pub project_id: Option<Uuid>,
    pub query: Option<String>,
    pub cursor: Option<String>,
    pub limit: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectSaveRequest {
    pub operation_id: Uuid,
    pub project_id: Option<Uuid>,
    pub expected_revision: u64,
    pub name: String,
    pub directory_id: String,
    pub snapshot: ProjectSnapshot,
    pub confirm: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectConflictPolicy {
    PreviewOnly,
    KeepLocal,
    ReplaceLocal,
    AskEach,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectApplyRequest {
    pub operation_id: Uuid,
    pub project_id: Uuid,
    pub snapshot_id: Uuid,
    // 缺失时保持旧请求字节，避免改变历史操作收据的幂等摘要。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_project_revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_current_state_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resolution_list: Vec<ProjectConflictResolution>,
    pub conflict_policy: ProjectConflictPolicy,
    pub confirm: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectApplyRollbackRequest {
    pub operation_id: Uuid,
    pub confirm: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectRollbackConflict {
    pub target_id: String,
    pub resource_kind: String,
    pub target_path: Option<String>,
    pub expected_revision: Option<u64>,
    pub current_revision: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectApplyRollbackResult {
    pub operation_id: Uuid,
    pub status: String,
    pub restored_tool_count: u32,
    pub restored_resource_count: u32,
    pub conflict_list: Vec<ProjectRollbackConflict>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectPendingApplyView {
    pub project_id: Uuid,
    pub project_name: String,
    pub result: ProjectApplyResult,
    pub operation: crate::domain::operation::OperationStatusResponse,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectConflictState {
    Missing,
    RevisionMismatch,
    Ambiguous,
    VersionUnknown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectResourceConflict {
    pub resource_id: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_id: Option<ToolId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_path: Option<String>,
    pub resource_kind: String,
    pub source_revision: u64,
    pub current_revision: Option<u64>,
    pub state: ProjectConflictState,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectToolConflict {
    pub tool_id: ToolId,
    pub source_revision: u64,
    pub current_revision: Option<u64>,
    pub state: ProjectConflictState,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum ProjectConflictTarget {
    ToolBinding {
        tool_id: ToolId,
    },
    Resource {
        tool_id: ToolId,
        resource_id: Uuid,
        resource_kind: String,
        target_path: Option<String>,
    },
}

impl ProjectConflictTarget {
    pub(crate) fn tool_id(&self) -> &ToolId {
        match self {
            Self::ToolBinding { tool_id } | Self::Resource { tool_id, .. } => tool_id,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectConflictChoice {
    KeepLocal,
    UseCurrent,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectConflictResolution {
    pub target: ProjectConflictTarget,
    pub choice: ProjectConflictChoice,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectConflictOption {
    pub target: ProjectConflictTarget,
    pub source_revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_binding_exists: Option<bool>,
    pub current_revision: Option<u64>,
    pub state: ProjectConflictState,
    pub can_use_current: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectToolConfiguration {
    pub mode: ToolMode,
    pub provider_id: Option<Uuid>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectResourceConfiguration {
    pub enabled: bool,
    pub sort_order: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectResourceChange {
    pub resource_id: Uuid,
    pub resource_kind: ProjectResourceKind,
    pub target_path: Option<String>,
    pub current: Option<ProjectResourceConfiguration>,
    pub desired: ProjectResourceConfiguration,
    pub is_in_snapshot: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectToolDiff {
    pub tool_id: ToolId,
    pub current: Option<ProjectToolConfiguration>,
    pub desired: ProjectToolConfiguration,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_binding_change: Option<ProjectProviderBindingChange>,
    pub resource_change_list: Vec<ProjectResourceChange>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectProviderBindingChange {
    pub provider_id: Uuid,
    pub current: Option<ProjectProviderConfiguration>,
    pub desired: Option<ProjectProviderConfiguration>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectConfigurationDiff {
    pub current_state_hash: String,
    pub tool_list: Vec<ProjectToolDiff>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectApplyResult {
    pub operation_id: Uuid,
    pub project_id: Uuid,
    pub snapshot_id: Uuid,
    pub status: String,
    #[serde(default)]
    pub native_projection_pending: bool,
    #[serde(default)]
    pub native_projection_block_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub configuration_diff: Option<ProjectConfigurationDiff>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resolution_option_list: Vec<ProjectConflictOption>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resolution_list: Vec<ProjectConflictResolution>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub resolutions_reviewed: bool,
    pub conflict_list: Vec<ProjectResourceConflict>,
    pub tool_conflict_list: Vec<ProjectToolConflict>,
    pub validated_tool_list: Vec<ToolId>,
}

pub type ProjectPage = Page<ProjectView>;

/// 原生发布预检只返回逻辑身份和摘要，不传出物理路径、文件正文或凭据。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectNativeFilePreview {
    pub tool_id: ToolId,
    pub path_id: String,
    pub before_hash: String,
    #[serde(default = "default_after_exists")]
    pub after_exists: bool,
    pub after_hash: String,
    pub contract_version: u32,
    pub observed_version: String,
    pub cli_revision: Option<u64>,
    pub has_change: bool,
}

fn default_after_exists() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectNativePreview {
    pub intent_hash: String,
    pub review: ProjectApplyResult,
    pub file_list: Vec<ProjectNativeFilePreview>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectNativeApplyRequest {
    pub application: ProjectApplyRequest,
    pub expected_intent_hash: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectNativePendingView {
    pub project_id: Uuid,
    pub project_name: String,
    pub operation: crate::domain::operation::OperationStatusResponse,
    /// 只表示持久恢复方向允许尝试续交，实际来源和文件仍须重新核验。
    pub can_resume: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectNativeCancellationSource {
    Preparation,
    Operation,
}

/// 只确认取消请求的归属与来源，最终结果仍由原调用或持久操作给出。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectNativePreparationCancelResult {
    pub preparation_id: Uuid,
    pub operation_id: Uuid,
    pub project_id: Uuid,
    pub source: ProjectNativeCancellationSource,
}
