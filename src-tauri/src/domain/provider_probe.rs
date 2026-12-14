use super::{CommandError, ErrorCode, Protocol};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderProbeProfile {
    #[default]
    Text,
    TextAndTools,
    TextAndStreamingTools,
}

impl ProviderProbeProfile {
    pub fn is_text(&self) -> bool {
        *self == Self::Text
    }

    pub fn step_count(self) -> u8 {
        match self {
            Self::Text => 2,
            Self::TextAndTools => 4,
            Self::TextAndStreamingTools => 6,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderProbeRequest {
    pub operation_id: Uuid,
    pub provider_id: Uuid,
    pub expected_revision: u64,
    pub model_id: String,
    pub timeout_seconds: u32,
    #[serde(default, skip_serializing_if = "ProviderProbeProfile::is_text")]
    pub profile: ProviderProbeProfile,
    pub confirm: bool,
}
impl ProviderProbeRequest {
    pub fn validate(&self) -> Result<(), CommandError> {
        if !self.confirm
            || self.operation_id.get_version_num() != 4
            || self.provider_id.is_nil()
            || self.expected_revision >= i64::MAX as u64
            || !(5..=120).contains(&self.timeout_seconds)
            || self.model_id.is_empty()
            || self.model_id.len() > 800
            || self.model_id.trim() != self.model_id
            || self.model_id.chars().any(char::is_control)
        {
            return Err(CommandError::invalid(
                "协议检查需要确认、有效操作 ID、模型、版本及5～120秒预算",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ProviderProbeStatus {
    Passed,
    Failed,
    Cancelled,
    Interrupted,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderProbeOutcome {
    pub operation_id: Uuid,
    pub provider_id: Uuid,
    pub provider_revision: u64,
    pub model_id: String,
    pub protocol: Protocol,
    #[serde(default, skip_serializing_if = "ProviderProbeProfile::is_text")]
    pub profile: ProviderProbeProfile,
    pub status: ProviderProbeStatus,
    pub checked_at: i64,
    pub duration_ms: Option<u64>,
    pub completed_step_count: u8,
    pub response_status: Option<u16>,
    pub error_code: Option<ErrorCode>,
}
