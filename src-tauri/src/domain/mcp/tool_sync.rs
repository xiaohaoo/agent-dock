use super::McpConfig;
use crate::domain::{CommandError, ToolId, credential::CredentialBinding};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// 同文件的 MCP、认证及 Provider 投影必须沿用同一份首写恢复点。
pub(crate) fn mcp_config_path_id(tool_id: &ToolId) -> Result<&'static str, CommandError> {
    match tool_id {
        ToolId::ClaudeCode => Ok("claude_code.mcp_user"),
        ToolId::GeminiCli => Ok("gemini_cli.auth_settings"),
        ToolId::Codex => Ok("codex.config"),
        _ => Err(CommandError::new(
            crate::domain::ErrorCode::UnsupportedVersion,
            "此工具的 MCP 原生目标尚未核实",
        )),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct McpToolSyncSelection {
    pub mcp_id: Uuid,
    pub tool_id: ToolId,
    pub expected_mcp_revision: u64,
    pub expected_binding_revision: u64,
}
impl McpToolSyncSelection {
    pub fn validate(&self) -> Result<(), CommandError> {
        if self.mcp_id.get_version_num() != 4
            || self.expected_mcp_revision > i64::MAX as u64
            || self.expected_binding_revision > i64::MAX as u64
        {
            return Err(CommandError::invalid("MCP 同步身份或版本无效"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct McpToolSyncRequest {
    pub operation_id: Uuid,
    pub selection: McpToolSyncSelection,
    pub expected_config_hash: String,
    pub expected_cli_revision: Option<u64>,
    pub confirm: bool,
}
impl McpToolSyncRequest {
    pub fn validate(&self) -> Result<(), CommandError> {
        self.selection.validate()?;
        if self.operation_id.get_version_num() != 4
            || !self.confirm
            || self.expected_config_hash.len() != 64
            || !self
                .expected_config_hash
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(CommandError::invalid("同步需要明确确认和已审查的文件版本"));
        }
        Ok(())
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct McpToolSyncPreview {
    pub selection: McpToolSyncSelection,
    pub path_id: String,
    pub node_name: String,
    pub config_hash: String,
    pub cli_revision: Option<u64>,
    pub observed_version: String,
    pub action: String,
    pub credential_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct McpToolBatchItem {
    pub mcp_id: Uuid,
    pub expected_mcp_revision: u64,
    pub expected_binding_revision: u64,
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct McpToolBatchSelection {
    pub tool_id: ToolId,
    pub item_list: Vec<McpToolBatchItem>,
}
impl McpToolBatchSelection {
    pub fn validate(&self) -> Result<(), CommandError> {
        let mut id_set = std::collections::HashSet::new();
        if !(1..=32).contains(&self.item_list.len()) {
            return Err(CommandError::invalid("批量同步须选择 1～32 个 MCP"));
        }
        for item in &self.item_list {
            self.selection(item).validate()?;
            if item.expected_binding_revision == i64::MAX as u64 || !id_set.insert(item.mcp_id) {
                return Err(CommandError::invalid("批量 MCP 不可重复或超出版本范围"));
            }
        }
        Ok(())
    }

    pub(crate) fn selection(&self, item: &McpToolBatchItem) -> McpToolSyncSelection {
        McpToolSyncSelection {
            mcp_id: item.mcp_id,
            tool_id: self.tool_id.clone(),
            expected_mcp_revision: item.expected_mcp_revision,
            expected_binding_revision: item.expected_binding_revision,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct McpToolBatchRequest {
    pub operation_id: Uuid,
    pub selection: McpToolBatchSelection,
    pub expected_config_hash: String,
    pub expected_cli_revision: Option<u64>,
    pub confirm: bool,
}
impl McpToolBatchRequest {
    pub fn validate(&self) -> Result<(), CommandError> {
        self.selection.validate()?;
        self.single_request().validate()
    }

    /// 仅复用文件发布请求边界；整批身份与请求哈希仍由完整批次决定。
    pub(crate) fn single_request(&self) -> McpToolSyncRequest {
        McpToolSyncRequest {
            operation_id: self.operation_id,
            selection: self.selection.selection(&self.selection.item_list[0]),
            expected_config_hash: self.expected_config_hash.clone(),
            expected_cli_revision: self.expected_cli_revision,
            confirm: self.confirm,
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct McpToolBatchPreview {
    pub selection: McpToolBatchSelection,
    pub item_list: Vec<McpToolSyncPreview>,
    pub config_hash: String,
    pub cli_revision: Option<u64>,
    pub observed_version: String,
}

/// 归属收据只保存非敏感配置及密钥链引用；不保存节点明文或凭据摘要。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct McpToolSyncSource {
    pub mcp_id: Uuid,
    pub tool_id: ToolId,
    pub config: McpConfig,
    pub reference_list: Vec<CredentialBinding>,
    pub enabled: bool,
    pub mcp_revision: u64,
    pub binding_revision: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct McpToolOwnership {
    pub source: McpToolSyncSource,
    pub file_path: String,
}
