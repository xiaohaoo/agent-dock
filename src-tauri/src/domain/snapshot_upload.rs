use super::{
    CommandError, operation::OperationStatusResponse, portable_export::PortableExportRequest,
    remote_index::PublicationJournal, snapshot_read::SnapshotDownloadRequest,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SnapshotUploadRequest {
    pub remote: SnapshotDownloadRequest,
    pub export_review_operation_id: Uuid,
    pub expected_content_sha256: String,
    pub confirm_no_embedded_credentials: bool,
    pub confirm_replace_remote: bool,
}
impl SnapshotUploadRequest {
    pub fn validate(&self) -> Result<(), CommandError> {
        self.remote.validate()?;
        PortableExportRequest {
            operation_id: self.remote.source.operation_id,
            review_operation_id: self.export_review_operation_id,
            expected_content_sha256: self.expected_content_sha256.clone(),
            confirm: self.remote.source.confirm,
            confirm_no_embedded_credentials: self.confirm_no_embedded_credentials,
        }
        .validate()?;
        if !self.confirm_replace_remote
            || self.export_review_operation_id == self.remote.review_operation_id
        {
            return Err(CommandError::invalid(
                "上传需要不同的本机/远端审查及替换确认",
            ));
        }
        Ok(())
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SnapshotUploadView {
    pub protocol: super::snapshot_read::SnapshotReadKind,
    pub operation_id: Uuid,
    pub target_id: Uuid,
    pub target_revision: u64,
    pub status: OperationStatusResponse,
    pub publication: Option<PublicationJournal>,
}
