use super::{
    CommandError, ToolId,
    billing::AttemptBilling,
    routing::{CircuitPermit, RoutingAttemptMetadata},
};
use uuid::Uuid;

#[derive(Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RoutingLogIntegrity {
    pub run_id: Option<Uuid>,
    pub active: bool,
    pub has_gap: bool,
}

pub struct RoutingAttempt {
    pub attempt_id: Uuid,
    pub request_id: Uuid,
    pub tool_id: ToolId,
    pub provider_id: Uuid,
    pub requested_model: String,
    pub status_code: Option<u16>,
    pub latency_ms: u64,
    pub first_byte_ms: Option<u64>,
    pub is_success: Option<bool>,
    pub error_code: Option<String>,
    pub billing: Option<AttemptBilling>,
    pub circuit_permit: Option<CircuitPermit>,
    pub metadata: Option<RoutingAttemptMetadata>,
    pub created_at: i64,
}

pub enum RoutingLogEvent {
    Attempt(RoutingAttempt),
    Finalize {
        request_id: Uuid,
        attempt_id: Uuid,
        metadata: RoutingAttemptMetadata,
    },
}

impl RoutingLogEvent {
    pub fn validate(&self) -> Result<(), CommandError> {
        match self {
            Self::Attempt(attempt) => {
                if attempt.attempt_id.is_nil()
                    || attempt.request_id.is_nil()
                    || attempt.provider_id.is_nil()
                    || attempt.requested_model.is_empty()
                    || attempt.requested_model.chars().count() > 200
                    || attempt.requested_model.chars().any(char::is_control)
                    || attempt.created_at < 0
                    || attempt.latency_ms > i64::MAX as u64
                    || attempt
                        .first_byte_ms
                        .is_some_and(|value| value > i64::MAX as u64)
                {
                    return Err(CommandError::invalid("路由日志标识或模型无效"));
                }
                if let Some(metadata) = &attempt.metadata {
                    metadata.validate()?;
                }
            }
            Self::Finalize {
                request_id,
                attempt_id,
                metadata,
            } => {
                metadata.validate()?;
                if request_id.is_nil() || attempt_id.is_nil() || !metadata.is_final_attempt {
                    return Err(CommandError::invalid("请求结束需要实际尝试和明确终态"));
                }
            }
        }
        Ok(())
    }
}
