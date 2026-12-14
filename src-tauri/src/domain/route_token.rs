use super::{CommandError, ErrorCode, ToolId, credential::CredentialRef};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RouteTokenWriteRequest {
    pub operation_id: Uuid,
    pub tool_id: ToolId,
    pub expected_revision: Option<u64>,
    pub confirm: bool,
}

impl RouteTokenWriteRequest {
    pub fn validate(&self) -> Result<(), CommandError> {
        if self.operation_id.get_version_num() != 4
            || !self.confirm
            || self
                .expected_revision
                .is_some_and(|revision| revision >= i64::MAX as u64)
        {
            return Err(CommandError::invalid(
                "令牌准备需要有效操作ID、可递增修订及明确确认",
            ));
        }
        validate_tool(&self.tool_id)
    }
}

pub(crate) fn validate_tool(tool_id: &ToolId) -> Result<(), CommandError> {
    if !matches!(
        tool_id,
        ToolId::Codex | ToolId::ClaudeCode | ToolId::GeminiCli | ToolId::GrokBuild
    ) {
        return Err(CommandError::new(
            ErrorCode::UnsupportedVersion,
            "此工具的路由令牌入口尚未声明",
        ));
    }
    Ok(())
}

pub(crate) fn validate_reference(
    tool_id: &ToolId,
    reference: &CredentialRef,
) -> Result<(), CommandError> {
    let prefix = format!("route/{}/", tool_id.as_str());
    if reference.service != "agent-dock"
        || !reference
            .account
            .strip_prefix(&prefix)
            .is_some_and(|generation| {
                Uuid::parse_str(generation)
                    .is_ok_and(|id| id.get_version_num() == 4 && id.to_string() == generation)
            })
    {
        return Err(CommandError::new(
            ErrorCode::RecoveryRequired,
            "路由令牌引用不属于目标工具",
        ));
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct RouteTokenRecord {
    pub auth_mode: String,
    pub reference: CredentialRef,
    pub revision: u64,
}

impl RouteTokenRecord {
    pub fn validate(&self, tool_id: &ToolId) -> Result<(), CommandError> {
        if !matches!(self.auth_mode.as_str(), "header_token" | "api_key_token")
            || self.revision > i64::MAX as u64
        {
            return Err(CommandError::new(
                ErrorCode::UnsupportedVersion,
                "路由认证模式未接入令牌准备流程",
            ));
        }
        validate_reference(tool_id, &self.reference)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct RouteTokenPlan {
    pub request: RouteTokenWriteRequest,
    pub request_hash: String,
    pub previous: Option<RouteTokenRecord>,
    pub target: RouteTokenRecord,
    pub target_sha256: String,
}

impl RouteTokenPlan {
    pub fn validate(&self) -> Result<(), CommandError> {
        self.request.validate()?;
        if self.previous.as_ref().map(|record| record.revision) != self.request.expected_revision
            || self.target.revision != self.request.expected_revision.unwrap_or(0) + 1
            || self
                .previous
                .as_ref()
                .is_some_and(|record| record.reference == self.target.reference)
            || [&self.request_hash, &self.target_sha256]
                .iter()
                .any(|hash| hash.len() != 64 || !hash.bytes().all(|byte| byte.is_ascii_hexdigit()))
        {
            return Err(CommandError::new(
                ErrorCode::RecoveryRequired,
                "路由令牌计划修订或引用无效",
            ));
        }
        for record in self.previous.iter().chain(std::iter::once(&self.target)) {
            record.validate(&self.request.tool_id)?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RouteTokenWriteView {
    pub operation_id: Uuid,
    pub tool_id: ToolId,
    pub revision: u64,
    pub cleanup_required: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RouteTokenStatusView {
    pub tool_id: ToolId,
    pub revision: Option<u64>,
    pub auth_mode: String,
    pub state: RouteTokenState,
    pub pending_operation_id: Option<Uuid>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RouteTokenState {
    Absent,
    Ready,
    Unreadable,
    RecoveryRequired,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RouteTokenRecoveryRequest {
    pub operation_id: Uuid,
    pub confirm: bool,
}
