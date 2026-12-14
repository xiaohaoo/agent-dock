use crate::domain::{CommandError, ToolId};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PromptSyncSelection {
    pub tool_id: ToolId,
    pub target_path: String,
}
impl PromptSyncSelection {
    pub fn validate(&self) -> Result<(), CommandError> {
        if !matches!(
            (&self.tool_id, self.target_path.as_str()),
            (ToolId::ClaudeCode, "CLAUDE.md")
                | (ToolId::Codex, "AGENTS.md")
                | (ToolId::GeminiCli, "GEMINI.md")
        ) {
            return Err(CommandError::new(
                crate::domain::ErrorCode::UnsupportedVersion,
                "此 Prompt 工具目标尚未核实",
            ));
        }
        Ok(())
    }
    pub(crate) fn path_id(&self) -> String {
        format!("{}.prompt_user", self.tool_id.as_str())
    }
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PromptOperationType {
    ToolSync,
    NativeImport,
    SourceReimport,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PromptSyncRequest {
    pub operation_id: Uuid,
    pub selection: PromptSyncSelection,
    pub expected_source_hash: String,
    pub expected_config_hash: String,
    pub expected_cli_revision: Option<u64>,
    pub confirm: bool,
}
impl PromptSyncRequest {
    pub fn validate(&self) -> Result<(), CommandError> {
        self.selection.validate()?;
        if !self.confirm
            || self.operation_id.get_version_num() != 4
            || [&self.expected_source_hash, &self.expected_config_hash]
                .iter()
                .any(|hash| {
                    hash.len() != 64
                        || !hash
                            .bytes()
                            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
                })
        {
            return Err(CommandError::invalid(
                "Prompt 同步需要有效 UUID、双摘要和明确确认",
            ));
        }
        crate::domain::cli_managed::validate_cli_revision(self.expected_cli_revision)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct PromptSyncItem {
    pub prompt_id: Uuid,
    pub name: String,
    pub content: String,
    pub revision: u64,
    pub binding_revision: u64,
    pub enabled: bool,
    pub sort_order: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct PromptBlockReceipt {
    pub prompt_id: Uuid,
    pub block_hash: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct PromptSyncManifest {
    pub tool_id: ToolId,
    pub file_path: String,
    pub region_hash: Option<String>,
    pub item_list: Vec<PromptBlockReceipt>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptSyncChange {
    pub prompt_id: Uuid,
    pub name: Option<String>,
    pub action: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptSyncPreview {
    pub selection: PromptSyncSelection,
    pub source_hash: String,
    pub config_hash: String,
    pub cli_revision: Option<u64>,
    pub observed_version: String,
    pub change_list: Vec<PromptSyncChange>,
    pub has_change: bool,
    pub order_changed: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptNativePreview {
    pub selection: PromptSyncSelection,
    pub source_hash: String,
    pub config_hash: String,
    pub cli_revision: Option<u64>,
    pub observed_version: String,
    pub content: String,
    pub existing_prompt_count: usize,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptSourcePreview {
    pub selection: PromptSyncSelection,
    pub source_hash: String,
    pub config_hash: String,
    pub cli_revision: Option<u64>,
    pub observed_version: String,
    pub item_list: Vec<PromptSourceChange>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptSourceChange {
    pub prompt_id: Uuid,
    pub name: String,
    pub local_content: String,
    pub source_content: String,
    pub content_changed: bool,
    pub order_changed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PromptSourceResult {
    pub operation_id: Uuid,
    pub status: String,
    pub imported_count: usize,
}

pub(crate) struct PromptSourceBlock {
    pub prompt_id: Uuid,
    pub content: String,
}
