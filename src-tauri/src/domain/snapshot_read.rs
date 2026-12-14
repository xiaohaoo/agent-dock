use super::{
    CommandError, portable_preview::fingerprint, remote_index::RemoteHead, validate_operation_id,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SnapshotRequest {
    pub operation_id: Uuid,
    pub target_id: Uuid,
    pub expected_revision: u64,
    pub confirm: bool,
}
impl SnapshotRequest {
    pub fn validate(&self) -> Result<(), CommandError> {
        validate_operation_id(self.operation_id, self.expected_revision, self.confirm)?;
        if self.target_id.get_version_num() != 4 || self.expected_revision == 0 {
            return Err(CommandError::invalid("快照拉取需要有效目标和已保存版本"));
        }
        Ok(())
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SnapshotDownloadRequest {
    pub source: SnapshotRequest,
    pub review_operation_id: Uuid,
    pub expected_head_sha256: String,
}
impl SnapshotDownloadRequest {
    pub fn validate(&self) -> Result<(), CommandError> {
        self.source.validate()?;
        if self.review_operation_id.get_version_num() != 4
            || self.review_operation_id == self.source.operation_id
            || self.expected_head_sha256.len() != 64
            || !self
                .expected_head_sha256
                .bytes()
                .all(|ch| ch.is_ascii_digit() || (b'a'..=b'f').contains(&ch))
        {
            return Err(CommandError::invalid(
                "快照下载需要有效且不同的审查 ID 与摘要",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SnapshotReview {
    pub operation_id: Uuid,
    pub target_id: Uuid,
    pub target_revision: u64,
    pub head_sha256: String,
    pub head: Option<RemoteHead>,
    pub created_at: i64,
    pub expires_at: i64,
}
impl SnapshotReview {
    pub fn validate(&self) -> Result<(), CommandError> {
        SnapshotRequest {
            operation_id: self.operation_id,
            target_id: self.target_id,
            expected_revision: self.target_revision,
            confirm: true,
        }
        .validate()?;
        if let Some(head) = &self.head {
            head.validate()?;
        }
        if self.created_at < 0
            || self.created_at.checked_add(600_000) != Some(self.expires_at)
            || self.head_sha256 != fingerprint(&self.head)?
        {
            return Err(CommandError::conflict("远端快照审查收据身份或摘要无效"));
        }
        Ok(())
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SnapshotDownloadReceipt {
    pub review_operation_id: Uuid,
    pub head_sha256: String,
    pub snapshot_id: Uuid,
    pub archive_sha256: String,
    pub manifest_sha256: String,
    pub file_size: u64,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum SnapshotReadKind {
    Webdav,
    S3,
}
impl SnapshotReadKind {
    pub fn upload_prepare_action(self) -> &'static str {
        match self {
            Self::Webdav => "webdav_upload_prepare",
            Self::S3 => "s3_upload_prepare",
        }
    }
    pub fn from_config(config: &super::sync_target::SyncTargetConfig) -> Self {
        match config {
            super::sync_target::SyncTargetConfig::Webdav { .. } => Self::Webdav,
            super::sync_target::SyncTargetConfig::S3 { .. } => Self::S3,
        }
    }
    pub fn publish_action(self) -> &'static str {
        match self {
            Self::Webdav => "webdav_publish",
            Self::S3 => "s3_publish",
        }
    }
    pub fn review_action(self) -> &'static str {
        match self {
            Self::Webdav => "webdav_snapshot_review",
            Self::S3 => "s3_snapshot_review",
        }
    }
    pub fn download_action(self) -> &'static str {
        match self {
            Self::Webdav => "webdav_snapshot_download",
            Self::S3 => "s3_snapshot_download",
        }
    }
    pub fn matches_config(self, config: &super::sync_target::SyncTargetConfig) -> bool {
        matches!(
            (self, config),
            (
                Self::Webdav,
                super::sync_target::SyncTargetConfig::Webdav { .. }
            ) | (Self::S3, super::sync_target::SyncTargetConfig::S3 { .. })
        )
    }
}
