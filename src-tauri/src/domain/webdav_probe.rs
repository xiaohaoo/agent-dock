use super::{CommandError, ErrorCode, validate_operation_id};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WebdavProbeRequest {
    pub operation_id: Uuid,
    pub target_id: Uuid,
    pub expected_revision: u64,
    pub confirm: bool,
}
impl WebdavProbeRequest {
    pub fn validate(&self) -> Result<(), CommandError> {
        validate_operation_id(self.operation_id, self.expected_revision, self.confirm)?;
        if self.target_id.get_version_num() != 4 {
            return Err(CommandError::invalid("WebDAV 目标 ID 必须为 UUID v4"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WebdavProbeStatus {
    Available,
    Failed,
    Cancelled,
    Interrupted,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebdavProbeOutcome {
    pub target_id: Uuid,
    pub target_revision: u64,
    pub status: WebdavProbeStatus,
    pub checked_at: i64,
    pub duration_ms: Option<u64>,
    pub response_status: Option<u16>,
    pub error_code: Option<ErrorCode>,
}
