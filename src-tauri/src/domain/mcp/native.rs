use super::McpConfig;
use crate::domain::CommandError;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeMcpPreview {
    pub preview_id: Uuid,
    pub candidate_list: Vec<NativeMcpPreviewItem>,
}

/// 从已核实工具配置读取的原生 MCP 预览。
///
/// 只返回契约路径 ID、文件摘要和脱敏预览，不返回物理路径或原始正文。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeMcpDiscoveryPreview {
    pub tool_id: crate::domain::ToolId,
    pub path_id: String,
    pub observed_version: String,
    pub config_hash: String,
    pub preview: NativeMcpPreview,
}
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeMcpPreviewItem {
    pub candidate_id: Uuid,
    pub name: String,
    pub config: McpConfig,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NativeMcpImportRequest {
    pub operation_id: Uuid,
    pub preview_id: Uuid,
    pub candidate_id_list: Vec<Uuid>,
    pub confirm: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeMcpImportResult {
    pub operation_id: Uuid,
    pub imported_id_list: Vec<Uuid>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct NativeMcpImportItem {
    pub mcp_id: Uuid,
    pub name: String,
    pub config: McpConfig,
    pub reference_list: Vec<crate::domain::credential::CredentialBinding>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct NativeMcpImportPlan {
    pub operation_id: Uuid,
    pub request_hash: String,
    pub item_list: Vec<NativeMcpImportItem>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpTransport {
    Stdio,
    Http,
    Sse,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "source", rename_all = "snake_case", deny_unknown_fields)]
pub enum McpNativeValue {
    Empty,
    Credential { slot: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct McpNativeField {
    pub name: String,
    pub value: McpNativeValue,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct McpArgumentCredential {
    pub index: usize,
    pub slot: String,
    pub prefix: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct McpNativeOptions {
    pub transport: McpTransport,
    #[serde(default)]
    pub environment_list: Vec<McpNativeField>,
    #[serde(default)]
    pub header_list: Vec<McpNativeField>,
    #[serde(default)]
    pub argument_credential_list: Vec<McpArgumentCredential>,
}

impl McpNativeOptions {
    pub fn validate(&self, config: &McpConfig) -> Result<(), CommandError> {
        if (self.transport == McpTransport::Stdio) != config.command.is_some()
            || (self.transport == McpTransport::Stdio && !self.header_list.is_empty())
            || (self.transport != McpTransport::Stdio
                && (!self.environment_list.is_empty()
                    || !config.argument_list.is_empty()
                    || !self.argument_credential_list.is_empty()))
            || self.environment_list.len() + self.header_list.len() > 128
        {
            return Err(invalid());
        }
        let mut used_slot_set = HashSet::new();
        let mut check_slot = |slot: &str, kind: &str| {
            if !used_slot_set.insert(slot.to_owned())
                || !config
                    .credential_slot_list
                    .iter()
                    .any(|entry| entry.slot == slot && entry.kind == kind)
            {
                Err(invalid())
            } else {
                Ok(())
            }
        };
        let mut environment_name_set = HashSet::new();
        for McpNativeField { name, value } in &self.environment_list {
            if !environment_name(name) || !environment_name_set.insert(name) {
                return Err(invalid());
            }
            if let McpNativeValue::Credential { slot } = value {
                check_slot(slot, "api_key")?;
            }
        }
        let mut header_name_set = HashSet::new();
        for McpNativeField { name, value } in &self.header_list {
            if !header_name(name) || !header_name_set.insert(name.to_ascii_lowercase()) {
                return Err(invalid());
            }
            if let McpNativeValue::Credential { slot } = value {
                check_slot(slot, "custom_header")?;
            }
        }
        let mut index_set = HashSet::new();
        for entry in &self.argument_credential_list {
            if !index_set.insert(entry.index)
                || config.argument_list.get(entry.index) != Some(&entry.prefix)
                || (entry.prefix.is_empty()
                    && !entry
                        .index
                        .checked_sub(1)
                        .and_then(|index| config.argument_list.get(index))
                        .is_some_and(|flag| credential_flag(flag)))
                || (!entry.prefix.is_empty()
                    && (!entry.prefix.ends_with('=')
                        || !credential_flag(entry.prefix.trim_end_matches('='))))
            {
                return Err(invalid());
            }
            check_slot(&entry.slot, "api_key")?;
        }
        Ok(())
    }
}

fn environment_name(name: &str) -> bool {
    name.len() <= 128
        && !name.is_empty()
        && name.bytes().enumerate().all(|(index, byte)| {
            byte == b'_' || byte.is_ascii_alphabetic() || (index > 0 && byte.is_ascii_digit())
        })
}
fn header_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte))
}
pub(crate) fn credential_flag(value: &str) -> bool {
    value.starts_with('-')
        && [
            "apikey",
            "accesstoken",
            "refreshtoken",
            "authtoken",
            "token",
            "password",
            "clientsecret",
            "secretaccesskey",
            "sessiontoken",
        ]
        .contains(
            &value
                .trim_start_matches('-')
                .replace(['-', '_'], "")
                .to_ascii_lowercase()
                .as_str(),
        )
}
pub(crate) fn invalid() -> CommandError {
    CommandError::invalid("原生MCP结构、映射或输入边界无效")
}
