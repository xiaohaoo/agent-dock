use super::{CommandError, ErrorCode, credential::CredentialKind, validate_operation_id};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AccountCredentialSlot {
    pub kind: CredentialKind,
    pub slot: String,
}

impl AccountCredentialSlot {
    fn validate(&self) -> Result<(), CommandError> {
        if self.slot.len() > 80
            || self
                .slot
                .chars()
                .any(|value| !value.is_ascii_alphanumeric() && value != '_' && value != '-')
            || (self.kind != CredentialKind::CustomHeader && !self.slot.is_empty())
            || (self.kind == CredentialKind::CustomHeader && self.slot.is_empty())
        {
            return Err(CommandError::invalid("账号凭据槽位无效"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AccountAuthenticateRequest {
    pub operation_id: Uuid,
    pub provider_id: Uuid,
    pub credential_slot: AccountCredentialSlot,
    pub timeout_seconds: u32,
    pub confirm: bool,
}

impl AccountAuthenticateRequest {
    pub fn validate(&self) -> Result<(), CommandError> {
        validate_operation_id(self.operation_id, 0, self.confirm)?;
        validate_provider_and_timeout(self.provider_id, self.timeout_seconds)?;
        self.credential_slot.validate()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AccountRefreshRequest {
    pub operation_id: Uuid,
    pub provider_id: Uuid,
    pub credential_slot: AccountCredentialSlot,
    pub timeout_seconds: u32,
    pub confirm: bool,
}

impl AccountRefreshRequest {
    pub fn validate(&self) -> Result<(), CommandError> {
        validate_operation_id(self.operation_id, 0, self.confirm)?;
        validate_provider_and_timeout(self.provider_id, self.timeout_seconds)?;
        self.credential_slot.validate()
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountOperationResult {
    pub operation_id: Uuid,
    pub status: String,
}

fn validate_provider_and_timeout(
    provider_id: Uuid,
    timeout_seconds: u32,
) -> Result<(), CommandError> {
    if provider_id.is_nil() || !(1..=60).contains(&timeout_seconds) {
        return Err(CommandError::new(
            ErrorCode::InvalidInput,
            "账号 Provider 或超时时间无效",
        ));
    }
    Ok(())
}
