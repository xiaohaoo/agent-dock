use super::{CommandError, ToolId, backup::ToolRestorePointPlan, route_token::RouteTokenRecord};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub(crate) enum RoutingNativePreviewRequest {
    Takeover { provider_id: Uuid, model_id: String },
    Restore,
}

impl RoutingNativePreviewRequest {
    pub(crate) fn validate(&self) -> Result<(), CommandError> {
        if let Self::Takeover {
            provider_id,
            model_id,
        } = self
        {
            if provider_id.is_nil()
                || model_id.is_empty()
                || model_id.len() > 200
                || model_id.trim() != model_id
                || model_id.chars().any(char::is_control)
            {
                return Err(CommandError::invalid("原生接管 Provider 或模型无效"));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub(crate) enum RoutingNativeSelection {
    Takeover {
        request: RoutingTakeoverRequest,
        source_sha256: String,
    },
    Restore {
        request: RoutingRestoreRequest,
    },
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct RoutingNativePublishRequest {
    pub selection: RoutingNativeSelection,
    pub cli_revision: Option<u64>,
    pub confirm: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RoutingNativePreviewView {
    pub selection: RoutingNativeSelection,
    pub cli_revision: Option<u64>,
    pub contract_version: u32,
    pub observed_version: String,
    pub diff_list: Vec<super::ToolConfigFieldDiff>,
}

/// 仅保存审查依据；原生配置与令牌字节不进入持久化计划。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct RoutingTakeoverRequest {
    pub operation_id: Uuid,
    pub tool_id: ToolId,
    pub provider_id: Uuid,
    pub model_id: String,
    pub expected_binding_revision: u64,
    pub expected_token_revision: u64,
    pub expected_config_hash: String,
    pub listen_port: u16,
    pub confirm: bool,
}

impl RoutingTakeoverRequest {
    pub fn validate(&self) -> Result<(), CommandError> {
        if self.operation_id.get_version_num() != 4
            || self.tool_id != ToolId::Codex
            || self.provider_id.is_nil()
            || self.model_id.is_empty()
            || self.model_id.len() > 200
            || self.model_id.trim() != self.model_id
            || self.model_id.chars().any(char::is_control)
            || self.expected_binding_revision >= i64::MAX as u64
            || self.expected_token_revision >= i64::MAX as u64
            || self.listen_port < 1024
            || !self.confirm
            || !is_sha256(&self.expected_config_hash)
        {
            return Err(CommandError::invalid("路由接管参数或预期修订无效"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct RoutingTakeoverRecord {
    pub format_version: u32,
    pub request: RoutingTakeoverRequest,
    pub source_sha256: String,
    pub file_path: String,
    pub before_hash: String,
    pub after_hash: String,
    pub binding_revision: u64,
    pub token: RouteTokenRecord,
    pub restore_point: ToolRestorePointPlan,
}

/// 直连恢复提交时冻结下一次接管；原生文件和凭据正文不进入计划。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct RoutingResumePlan {
    pub format_version: u32,
    pub previous_takeover_operation_id: Uuid,
    pub restore_operation_id: Uuid,
    pub file_path: String,
    pub request: RoutingTakeoverRequest,
}

impl RoutingResumePlan {
    pub fn validate(&self) -> Result<(), CommandError> {
        self.request.validate()?;
        if self.format_version != 1
            || self.previous_takeover_operation_id.get_version_num() != 4
            || self.restore_operation_id.get_version_num() != 4
            || self.previous_takeover_operation_id == self.restore_operation_id
            || self.request.operation_id == self.previous_takeover_operation_id
            || self.request.operation_id == self.restore_operation_id
            || self.request.expected_binding_revision > i64::MAX as u64 - 2
            || self.file_path.is_empty()
            || self.file_path.chars().any(char::is_control)
        {
            return Err(CommandError::conflict("原生路由重接管计划身份无效"));
        }
        Ok(())
    }
}

pub(crate) fn is_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct RoutingRestoreRequest {
    pub operation_id: Uuid,
    pub takeover_operation_id: Uuid,
    pub expected_binding_revision: u64,
    pub expected_config_hash: String,
    pub confirm: bool,
}

impl RoutingRestoreRequest {
    pub fn validate(&self) -> Result<(), CommandError> {
        if self.operation_id.get_version_num() != 4
            || self.takeover_operation_id.get_version_num() != 4
            || self.operation_id == self.takeover_operation_id
            || self.expected_binding_revision >= i64::MAX as u64
            || !is_sha256(&self.expected_config_hash)
            || !self.confirm
        {
            return Err(CommandError::invalid("直连恢复参数或预期修订无效"));
        }
        Ok(())
    }
}
