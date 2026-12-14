use super::{CommandError, ToolId};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PromptBindingPatch {
    pub tool_id: ToolId,
    pub target_path: String,
    pub enabled: bool,
    pub sort_order: i32,
    pub expected_revision: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PromptBindingView {
    pub tool_id: ToolId,
    pub target_path: String,
    pub enabled: bool,
    pub sort_order: i32,
    pub revision: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptView {
    pub prompt_id: Uuid,
    pub name: String,
    pub prompt_type: String,
    pub content: String,
    pub enabled: bool,
    pub binding_list: Vec<PromptBindingView>,
    pub revision: u64,
    pub content_hash: String,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PromptExport {
    pub format: String,
    pub version: u32,
    pub prompt_list: Vec<PromptExportItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PromptExportItem {
    pub name: String,
    pub prompt_type: String,
    pub content: String,
    pub enabled: bool,
    #[serde(default)]
    pub binding_list: Vec<PromptBindingPatch>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PromptImportRequest {
    pub operation_id: Uuid,
    pub snapshot: PromptExport,
    pub confirm: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptImportResult {
    pub operation_id: Uuid,
    pub imported_list: Vec<PromptView>,
    pub skipped_count: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PromptWriteRequest {
    pub operation_id: Uuid,
    pub prompt_id: Option<Uuid>,
    pub expected_revision: u64,
    pub name: String,
    pub prompt_type: String,
    pub content: String,
    pub enabled: bool,
    #[serde(default)]
    pub binding_patch_list: Vec<PromptBindingPatch>,
    pub confirm: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PromptSetEnabledRequest {
    pub operation_id: Uuid,
    pub prompt_id: Uuid,
    pub tool_id: ToolId,
    pub target_path: String,
    pub expected_revision: u64,
    pub enabled: bool,
    pub confirm: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PromptBindingRevision {
    pub tool_id: ToolId,
    pub target_path: String,
    pub expected_revision: u64,
}

/// 一次事务内批量启用或禁用 Prompt 工具绑定。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PromptSetBindingsEnabledRequest {
    pub operation_id: Uuid,
    pub prompt_id: Uuid,
    pub binding_list: Vec<PromptBindingRevision>,
    pub enabled: bool,
    pub confirm: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PromptListRequest {
    pub query: Option<String>,
    pub cursor: Option<String>,
    pub limit: u32,
}

impl PromptWriteRequest {
    pub fn validate(&self) -> Result<(), CommandError> {
        if self.operation_id.get_version_num() != 4
            || !self.confirm
            || self.expected_revision > i64::MAX as u64
        {
            return Err(CommandError::invalid(
                "Prompt 操作需要 UUID v4、有效版本和明确确认",
            ));
        }
        if self.prompt_id.is_some_and(|id| id.is_nil())
            || self.name.trim().is_empty()
            || self.name.chars().count() > 160
            || self.name.chars().any(char::is_control)
        {
            return Err(CommandError::invalid("Prompt 名称必填且长度有效"));
        }
        if !matches!(
            self.prompt_type.as_str(),
            "system" | "project" | "custom" | "memory" | "user"
        ) {
            return Err(CommandError::invalid("Prompt 类型无效"));
        }
        if self.content.is_empty()
            || self.content.len() > 1024 * 1024
            || self.content.chars().any(|value| value == '\0')
        {
            return Err(CommandError::invalid("Prompt 正文为空或超过 1 MiB"));
        }
        if self.binding_patch_list.len() > 20 {
            return Err(CommandError::invalid("Prompt 工具绑定过多"));
        }
        let mut key_set = std::collections::HashSet::new();
        for binding in &self.binding_patch_list {
            if binding.target_path.is_empty()
                || binding.target_path.len() > 200
                || binding.target_path.contains("..")
                || binding.target_path.starts_with('/')
                || binding.target_path.contains('\\')
                || !key_set.insert((binding.tool_id.as_str(), binding.target_path.as_str()))
                || binding.expected_revision > i64::MAX as u64
            {
                return Err(CommandError::invalid("Prompt 目标路径或绑定版本无效"));
            }
        }
        Ok(())
    }
}
