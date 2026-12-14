use super::{CommandError, validate_operation_id};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub(crate) const PROBE_MAX_AGE_MS: i64 = 24 * 60 * 60 * 1000;
pub(crate) const QUALIFICATION_LIFETIME_MS: i64 = 7 * PROBE_MAX_AGE_MS;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderAccountKind {
    #[default]
    Unknown,
    ApiService,
    OfficialSubscription,
    LocalService,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum ProviderQualificationAction {
    Declare { #[serde(rename = "accountKind")] account_kind: ProviderAccountKind },
    Grant { #[serde(rename = "probeOperationId")] probe_operation_id: Uuid },
    Revoke { #[serde(rename = "modelId")] model_id: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderQualificationRequest {
    pub operation_id: Uuid,
    pub provider_id: Uuid,
    pub expected_provider_revision: u64,
    pub expected_revision: u64,
    pub change: ProviderQualificationAction,
    pub confirm: bool,
}

impl ProviderQualificationRequest {
    pub fn validate(&self) -> Result<(), CommandError> {
        validate_operation_id(self.operation_id, self.expected_revision, self.confirm)?;
        if self.provider_id.is_nil() || self.expected_provider_revision >= i64::MAX as u64 {
            return Err(CommandError::invalid("Provider 或版本无效"));
        }
        match &self.change {
            ProviderQualificationAction::Grant { probe_operation_id } if probe_operation_id.get_version_num() != 4 => Err(CommandError::invalid("诊断操作 ID 无效")),
            ProviderQualificationAction::Revoke { model_id } if model_id.is_empty() || model_id.len() > 800 || model_id.trim() != model_id || model_id.chars().any(char::is_control) => Err(CommandError::invalid("模型 ID 无效")),
            _ => Ok(()),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderModelQualificationView {
    pub model_id: String,
    pub probe_operation_id: Uuid,
    pub checked_at: i64,
    pub expires_at: i64,
    pub is_effective: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderQualificationView {
    pub provider_id: Uuid,
    pub revision: u64,
    pub account_kind: ProviderAccountKind,
    pub model_list: Vec<ProviderModelQualificationView>,
    pub recent_probe_list: Vec<super::provider_probe::ProviderProbeOutcome>,
}
