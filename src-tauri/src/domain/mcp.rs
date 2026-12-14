use super::{CommandError, ToolId, credential::*};
use serde::{Deserialize, Serialize};
use uuid::Uuid;
pub(crate) mod native;
pub(crate) mod tool_sync;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct McpCredentialSlot {
    pub slot: String,
    pub kind: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct McpConfig {
    pub command: Option<String>,
    #[serde(default)]
    pub argument_list: Vec<String>,
    pub url: Option<String>,
    #[serde(default)]
    pub credential_slot_list: Vec<McpCredentialSlot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_options: Option<native::McpNativeOptions>,
}

impl McpConfig {
    pub fn validate(&self) -> Result<(), CommandError> {
        if self.command.is_none() == self.url.is_none() {
            return Err(CommandError::invalid("MCP 必须且只能配置 command 或 URL"));
        }
        if let Some(command) = &self.command {
            if command.is_empty()
                || command.len() > 512
                || command.chars().any(char::is_control)
                || (command.chars().any(char::is_whitespace)
                    && !std::path::Path::new(command).is_absolute())
            {
                return Err(CommandError::invalid(
                    "MCP command 必须是可执行文件名或绝对路径",
                ));
            }
        }
        if self.argument_list.len() > 128
            || self
                .argument_list
                .iter()
                .any(|value| value.len() > 2048 || value.chars().any(char::is_control))
        {
            return Err(CommandError::invalid("MCP 参数数量或长度超限"));
        }
        if let Some(url) = &self.url {
            let parsed =
                reqwest::Url::parse(url).map_err(|_| CommandError::invalid("MCP URL 无效"))?;
            if !["http", "https"].contains(&parsed.scheme())
                || parsed.host_str().is_none()
                || !parsed.username().is_empty()
                || parsed.password().is_some()
                || parsed.query().is_some()
                || parsed.fragment().is_some()
            {
                return Err(CommandError::invalid("MCP URL 只能是无凭据的 HTTP(S) 地址"));
            }
        }
        if self.credential_slot_list.len() > 16 {
            return Err(CommandError::invalid("MCP 凭据槽位过多"));
        }
        let mut slot_set = std::collections::HashSet::new();
        for slot in &self.credential_slot_list {
            if slot.slot.is_empty()
                || slot.slot.len() > 80
                || slot
                    .slot
                    .chars()
                    .any(|value| !value.is_ascii_alphanumeric() && value != '_' && value != '-')
                || !slot_set.insert(&slot.slot)
                || !matches!(
                    slot.kind.as_str(),
                    "api_key" | "oauth_access_token" | "oauth_refresh_token" | "custom_header"
                )
            {
                return Err(CommandError::invalid("MCP 凭据槽位或类型无效"));
            }
        }
        if let Some(options) = &self.native_options {
            options.validate(self)?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpBindingView {
    pub tool_id: ToolId,
    pub enabled: bool,
    pub revision: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpView {
    pub mcp_id: Uuid,
    pub name: String,
    pub description: Option<String>,
    pub config: McpConfig,
    pub binding_list: Vec<McpBindingView>,
    pub revision: u64,
    pub created_at: i64,
    pub updated_at: i64,
}

/// MCP 快照只保存结构化配置和凭据槽位引用，不保存槽位对应的密钥值。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct McpExport {
    pub format: String,
    pub version: u32,
    pub mcp_list: Vec<McpExportItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct McpExportItem {
    pub name: String,
    pub description: Option<String>,
    pub config: McpConfig,
    pub binding_list: Vec<McpExportBinding>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct McpExportBinding {
    pub tool_id: ToolId,
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct McpImportRequest {
    pub operation_id: Uuid,
    pub snapshot: McpExport,
    pub confirm: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpImportResult {
    pub operation_id: Uuid,
    pub imported_list: Vec<McpView>,
    pub skipped_count: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct McpBindingPatch {
    pub tool_id: ToolId,
    pub enabled: bool,
    pub expected_revision: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct McpWriteRequest {
    pub operation_id: Uuid,
    pub mcp_id: Option<Uuid>,
    pub expected_revision: u64,
    pub name: String,
    pub description: Option<String>,
    pub config: McpConfig,
    #[serde(default)]
    pub binding_patch_list: Vec<McpBindingPatch>,
    pub confirm: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct McpSetEnabledRequest {
    pub operation_id: Uuid,
    pub mcp_id: Uuid,
    pub tool_id: ToolId,
    pub expected_revision: u64,
    pub enabled: bool,
    pub confirm: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct McpBindingRevision {
    pub tool_id: ToolId,
    pub expected_revision: u64,
}

/// 一次事务内批量启用或禁用 MCP 工具绑定。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct McpSetBindingsEnabledRequest {
    pub operation_id: Uuid,
    pub mcp_id: Uuid,
    pub binding_list: Vec<McpBindingRevision>,
    pub enabled: bool,
    pub confirm: bool,
}

/// 发布 MCP 到工具原生配置的请求边界。
///
/// 兼容旧调用方；缺少文件预览与双版本 CAS，不授予原生写入权限。
/// 新流程使用 tool_sync 模块的预览选择和执行请求。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct McpSyncRequest {
    pub operation_id: Uuid,
    pub mcp_id: Uuid,
    pub tool_id: ToolId,
    pub expected_revision: u64,
    pub confirm: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct McpCredentialInputRequest {
    pub mcp_id: Uuid,
    pub expected_revision: u64,
    pub kind: CredentialKind,
    pub slot: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "intent", rename_all = "snake_case", deny_unknown_fields)]
pub enum McpCredentialEdit {
    Set {
        kind: CredentialKind,
        slot: String,
        #[serde(rename = "inputHandle")]
        input_handle: Uuid,
    },
    Clear {
        kind: CredentialKind,
        slot: String,
    },
}

impl McpCredentialEdit {
    pub fn kind(&self) -> &CredentialKind {
        match self {
            Self::Set { kind, .. } | Self::Clear { kind, .. } => kind,
        }
    }

    pub fn slot(&self) -> &str {
        match self {
            Self::Set { slot, .. } | Self::Clear { slot, .. } => slot,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct McpCredentialUpdateRequest {
    pub operation_id: Uuid,
    pub mcp_id: Uuid,
    pub expected_revision: u64,
    pub change_list: Vec<McpCredentialEdit>,
    pub confirm: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpCredentialUpdateView {
    pub operation_id: Uuid,
    pub mcp_id: Uuid,
    pub revision: u64,
    pub cleanup_required: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct McpCredentialStatusView {
    pub mcp_id: Uuid,
    pub revision: u64,
    pub pending: bool,
    pub slot_list: Vec<CredentialStatusView>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpCredentialPlan {
    pub operation_id: Uuid,
    pub mcp_id: Uuid,
    pub expected_revision: u64,
    pub delete_owner: bool,
    pub previous_ref_list: Vec<CredentialBinding>,
    pub target_ref_list: Vec<CredentialBinding>,
    pub request_hash: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct McpListRequest {
    pub query: Option<String>,
    pub cursor: Option<String>,
    pub limit: u32,
}
