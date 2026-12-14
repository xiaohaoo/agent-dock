use super::{CommandError, operation::OperationStatusResponse, remote_index::WebdavEtag};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct RemoteArchiveCleanupRequest {
    pub operation_id: Uuid,
    pub publication_operation_id: Uuid,
    pub expected_revision: u64,
    pub archive_sha256: String,
    pub archive_size: u64,
    pub expected_archive_etag: WebdavEtag,
    pub confirm: bool,
}

impl RemoteArchiveCleanupRequest {
    pub fn validate(&self) -> Result<(), CommandError> {
        if self.operation_id.get_version_num() != 4
            || self.publication_operation_id.get_version_num() != 4
            || self.operation_id == self.publication_operation_id
            || self.expected_revision == 0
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
                "远端归档清理需要有效身份、版本、哈希、大小及明确确认",
            ));
        }
        self.expected_archive_etag.require_strong()
    }
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum RemoteArchiveCleanupOutcome {
    Removed,
    AlreadyAbsent,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct RemoteArchiveCleanupCursor {
    pub action: String,
    pub request: RemoteArchiveCleanupRequest,
    pub request_sha256: String,
    pub deletion_started: bool,
    pub outcome: Option<RemoteArchiveCleanupOutcome>,
    pub error_code: Option<super::ErrorCode>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RemoteArchiveCleanupView {
    pub request: RemoteArchiveCleanupRequest,
    pub status: OperationStatusResponse,
    pub outcome: Option<RemoteArchiveCleanupOutcome>,
}
