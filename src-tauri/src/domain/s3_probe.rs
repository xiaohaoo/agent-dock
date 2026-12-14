use super::{CommandError, ErrorCode, validate_operation_id};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct S3ProbeRequest {
    pub operation_id: Uuid,
    pub target_id: Uuid,
    pub expected_revision: u64,
    pub confirm: bool,
}
impl S3ProbeRequest {
    pub fn validate(&self) -> Result<(), CommandError> {
        validate_operation_id(self.operation_id, self.expected_revision, self.confirm)?;
        if self.target_id.get_version_num() != 4 {
            return Err(CommandError::invalid("S3 目标 ID 必须为 UUID v4"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum S3ProbeStatus {
    IndexAvailable,
    IndexAbsent,
    Failed,
    Cancelled,
    Interrupted,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct S3ProbeOutcome {
    pub target_id: Uuid,
    pub target_revision: u64,
    pub status: S3ProbeStatus,
    pub checked_at: i64,
    pub duration_ms: Option<u64>,
    pub response_status: Option<u16>,
    pub error_code: Option<ErrorCode>,
    pub index_revision: Option<u64>,
    pub index_sha256: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct S3ProbeSummary {
    pub response_status: u16,
    pub index_revision: Option<u64>,
    pub index_sha256: Option<String>,
}
pub(crate) struct S3ProbeFailure {
    pub error: CommandError,
    pub response_status: Option<u16>,
}
impl From<CommandError> for S3ProbeFailure {
    fn from(error: CommandError) -> Self {
        Self {
            error,
            response_status: None,
        }
    }
}
