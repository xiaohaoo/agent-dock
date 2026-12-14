use super::{
    CommandError, ErrorCode,
    operation::OperationStatusResponse,
    remote_index::{LocalArchiveState, PublicationStage},
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ArchivePageCursor {
    pub created_at: i64,
    pub operation_id: Uuid,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ArchiveCleanupRequest {
    pub operation_id: Uuid,
    pub publication_operation_id: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_operation_id: Option<Uuid>,
    pub expected_revision: u64,
    pub archive_sha256: String,
    pub archive_size: u64,
    pub confirm: bool,
}
impl ArchiveCleanupRequest {
    pub fn validate(&self) -> Result<(), CommandError> {
        if self.operation_id.get_version_num() != 4
            || self.publication_operation_id.get_version_num() != 4
            || self.operation_id == self.publication_operation_id
            || self.sync_operation_id.is_some_and(|id| {
                id.get_version_num() != 4
                    || id == self.operation_id
                    || id == self.publication_operation_id
            })
            || self.expected_revision == 0 && self.sync_operation_id.is_none()
            || !self.confirm
            || self.archive_sha256.len() != 64
            || !self
                .archive_sha256
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            || self.archive_size == 0
            || self.archive_size > 64 * 1024 * 1024
        {
            return Err(CommandError::invalid(
                "清理需要有效归档身份、版本、新操作 ID 及明确确认",
            ));
        }
        Ok(())
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SyncArchiveEntry {
    pub publication_operation_id: Uuid,
    pub sync_operation_id: Option<Uuid>,
    pub target_id: Uuid,
    pub revision: u64,
    pub created_at: i64,
    pub archive_sha256: String,
    pub archive_size: u64,
    pub archive_etag: Option<String>,
    pub publication_stage: Option<PublicationStage>,
    pub local_archive_state: LocalArchiveState,
    pub can_cleanup: bool,
    pub can_remote_cleanup: bool,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SyncArchivePage {
    pub item_list: Vec<SyncArchiveEntry>,
    pub next_cursor: Option<String>,
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ArchiveCleanupOutcome {
    Removed,
    AlreadyAbsent,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ArchiveCleanupCursor {
    pub action: String,
    pub request: ArchiveCleanupRequest,
    pub request_sha256: String,
    pub deletion_started: bool,
    pub outcome: Option<ArchiveCleanupOutcome>,
    pub error_code: Option<ErrorCode>,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ArchiveCleanupView {
    pub request: ArchiveCleanupRequest,
    pub status: OperationStatusResponse,
    pub outcome: Option<ArchiveCleanupOutcome>,
}
