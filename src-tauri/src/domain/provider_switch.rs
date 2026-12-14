use super::{CommandError, ToolConfigFieldDiff, ToolId};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DirectProviderSelection {
    pub tool_id: ToolId,
    pub provider_id: Uuid,
    pub model_id: String,
    pub expected_provider_revision: u64,
    pub expected_binding_revision: Option<u64>,
    pub expected_config_hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_cli_revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub companion_hash_list: Vec<DirectCompanionHash>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DirectCompanionHash {
    pub path_id: String,
    pub sha256: String,
}

impl DirectProviderSelection {
    pub fn validate(&self) -> Result<(), CommandError> {
        super::cli_managed::validate_cli_revision(self.expected_cli_revision)?;
        if self.provider_id.is_nil()
            || self.model_id.is_empty()
            || self.model_id.len() > 800
            || self.model_id.trim() != self.model_id
            || self.model_id.chars().any(char::is_control)
            || self.expected_provider_revision > i64::MAX as u64
            || self
                .expected_binding_revision
                .is_some_and(|revision| revision >= i64::MAX as u64)
            || self.expected_config_hash.len() != 64
            || !self
                .expected_config_hash
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit())
        {
            return Err(CommandError::invalid("直连 Provider 选择或预期版本无效"));
        }
        if self.companion_hash_list.len() > 1
            || self.companion_hash_list.iter().any(|file| {
                file.path_id != "gemini_cli.auth_settings"
                    || file.sha256.len() != 64
                    || !file.sha256.bytes().all(|byte| byte.is_ascii_hexdigit())
            })
        {
            return Err(CommandError::invalid("伴随文件预期版本无效"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DirectProviderSwitchRequest {
    pub operation_id: Uuid,
    pub selection: DirectProviderSelection,
    pub confirm: bool,
}

impl DirectProviderSwitchRequest {
    pub fn validate(&self) -> Result<(), CommandError> {
        if self.operation_id.get_version_num() != 4 || !self.confirm {
            return Err(CommandError::invalid("直连切换需要 UUID v4 和明确确认"));
        }
        self.selection.validate()
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectProviderPreview {
    pub selection: DirectProviderSelection,
    pub contract_version: u32,
    pub observed_version: String,
    pub diff_list: Vec<ToolConfigFieldDiff>,
    pub companion_diff_list: Vec<DirectCompanionDiff>,
    pub restart_required: Option<bool>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectCompanionDiff {
    pub path_id: String,
    pub diff_list: Vec<ToolConfigFieldDiff>,
}
