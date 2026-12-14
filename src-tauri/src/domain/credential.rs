use super::{CommandError, ErrorCode};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CredentialKind {
    ApiKey,
    OauthAccessToken,
    OauthRefreshToken,
    CustomHeader,
}

impl CredentialKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::ApiKey => "api_key",
            Self::OauthAccessToken => "oauth_access_token",
            Self::OauthRefreshToken => "oauth_refresh_token",
            Self::CustomHeader => "custom_header",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CredentialRef {
    pub service: String,
    pub account: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CredentialBinding {
    pub kind: CredentialKind,
    pub slot: String,
    pub reference: CredentialRef,
}

impl CredentialBinding {
    pub fn validate(&self, provider_id: Uuid) -> Result<(), CommandError> {
        let prefix = format!("provider/{provider_id}/{}/", self.kind.as_str());
        let generation = self.reference.account.strip_prefix(&prefix);
        if self.reference.service != "agent-dock"
            || (self.kind != CredentialKind::CustomHeader && !self.slot.is_empty())
            || (self.kind == CredentialKind::CustomHeader
                && (self.slot.is_empty() || self.slot.len() > 80))
            || !generation.is_some_and(|value| {
                Uuid::parse_str(value).is_ok_and(|id| id.get_version_num() == 4)
            })
        {
            return Err(CommandError::new(
                ErrorCode::CredentialConflict,
                "凭据引用不属于当前 Provider 或未声明槽位",
            ));
        }
        Ok(())
    }

    /// MCP 凭据引用使用独立的密钥链账户前缀，并且所有槽位都必须有稳定名称。
    pub fn validate_mcp(&self, mcp_id: Uuid) -> Result<(), CommandError> {
        let prefix = format!("mcp/{mcp_id}/{}/", self.slot);
        let generation = self.reference.account.strip_prefix(&prefix);
        if self.reference.service != "agent-dock"
            || self.slot.is_empty()
            || self.slot.len() > 80
            || self
                .slot
                .chars()
                .any(|value| !value.is_ascii_alphanumeric() && value != '_' && value != '-')
            || !generation.is_some_and(|value| {
                Uuid::parse_str(value).is_ok_and(|id| id.get_version_num() == 4)
            })
        {
            return Err(CommandError::new(
                ErrorCode::CredentialConflict,
                "MCP 凭据引用不属于当前 MCP 或槽位无效",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CredentialInputRequest {
    pub provider_id: Uuid,
    pub expected_revision: u64,
    pub kind: CredentialKind,
    pub slot: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "intent", rename_all = "snake_case", deny_unknown_fields)]
pub enum CredentialEdit {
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

impl CredentialEdit {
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
pub struct CredentialUpdateRequest {
    pub operation_id: Uuid,
    pub provider_id: Uuid,
    pub expected_revision: u64,
    pub change_list: Vec<CredentialEdit>,
    pub confirm: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CredentialUpdateView {
    pub operation_id: Uuid,
    pub provider_id: Uuid,
    pub revision: u64,
    pub cleanup_required: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CredentialStatusView {
    pub kind: CredentialKind,
    pub slot: String,
    pub readable: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CredentialProviderStatusView {
    pub provider_id: Uuid,
    pub revision: u64,
    pub pending: bool,
    pub slot_list: Vec<CredentialStatusView>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CredentialRecoveryView {
    pub completed_count: usize,
    pub pending_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CredentialPlan {
    pub operation_id: Uuid,
    pub provider_id: Uuid,
    pub expected_revision: u64,
    pub delete_owner: bool,
    pub previous_ref_list: Vec<CredentialBinding>,
    pub target_ref_list: Vec<CredentialBinding>,
    pub request_hash: String,
}
