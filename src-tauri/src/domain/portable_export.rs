use super::{CommandError, ErrorCode};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct PortableExportReview {
    pub operation_id: Uuid,
    pub content_sha256: String,
    pub object_count: u32,
    pub resource_count: u32,
    pub resource_bytes: u64,
    pub created_at: i64,
    pub expires_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct PortableExportRequest {
    pub operation_id: Uuid,
    pub review_operation_id: Uuid,
    pub expected_content_sha256: String,
    pub confirm: bool,
    pub confirm_no_embedded_credentials: bool,
}

impl PortableExportRequest {
    pub fn validate(&self) -> Result<(), CommandError> {
        validate_id(self.operation_id)?;
        validate_id(self.review_operation_id)?;
        if !self.confirm
            || !self.confirm_no_embedded_credentials
            || self.operation_id == self.review_operation_id
            || self.expected_content_sha256.len() != 64
            || !self
                .expected_content_sha256
                .bytes()
                .all(|ch| ch.is_ascii_digit() || (b'a'..=b'f').contains(&ch))
        {
            return Err(CommandError::invalid(
                "完整导出需要独立操作 ID、审查摘要及自由内容确认",
            ));
        }
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "summary",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub(crate) enum PortableExportReceipt {
    Review(PortableExportReview),
    Download {
        review_operation_id: Uuid,
        archive_sha256: String,
        manifest_sha256: String,
        snapshot_id: Uuid,
        file_size: u64,
    },
}

pub(crate) fn validate_id(operation_id: Uuid) -> Result<(), CommandError> {
    if operation_id.get_version_num() != 4 {
        return Err(CommandError::new(
            ErrorCode::InvalidInput,
            "导出操作 ID 必须是 UUID v4",
        ));
    }
    Ok(())
}
