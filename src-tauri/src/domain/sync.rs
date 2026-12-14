use crate::domain::CommandError;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// 同步请求允许的方向。状态查询只在记录中明确保存时返回该枚举。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncDirection {
    Pull,
    Push,
    Bidirectional,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConflictPolicy {
    PreviewOnly,
    KeepLocal,
    ReplaceLocal,
    AskEach,
}

/// 已登记的云端目标，只传配置 ID，不接受裸 URL 或凭据字段。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum SyncTarget {
    Webdav { target_id: Uuid },
    S3 { target_id: Uuid },
}

impl SyncTarget {
    pub fn target_id(&self) -> Uuid {
        match self {
            Self::Webdav { target_id } | Self::S3 { target_id } => *target_id,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SyncRequest {
    pub operation_id: Uuid,
    pub expected_revision: u64,
    pub direction: SyncDirection,
    pub conflict_policy: ConflictPolicy,
    pub target: SyncTarget,
    /// 只读预览中预期的远端快照身份；不代表本机当前内容或导出授权。
    pub snapshot_id: Uuid,
    pub confirm: bool,
}

impl SyncRequest {
    pub fn validate(&self) -> Result<(), CommandError> {
        if self.operation_id.get_version_num() != 4
            || self.expected_revision > i64::MAX as u64
            || self.snapshot_id.get_version_num() != 4
            || self.target.target_id().is_nil()
            || !self.confirm
        {
            return Err(CommandError::invalid("云同步请求参数无效"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncPreviewStatus {
    RemoteEmpty,
    RemoteIdentityMatches,
    ConflictsDetected,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncPreview {
    pub operation_id: Uuid,
    pub direction: SyncDirection,
    pub conflict_policy: ConflictPolicy,
    pub target_id: Uuid,
    pub snapshot_id: Uuid,
    pub status: SyncPreviewStatus,
    pub conflict_count: u32,
    pub manifest_hash: Option<String>,
    pub remote_snapshot_id: Option<Uuid>,
    pub local_content_sha256: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncCursorSummary {
    pub phase: Option<String>,
    pub progress_current: u64,
    pub progress_total: Option<u64>,
    pub resumable: bool,
}

/// 云同步状态的只读视图，不携带同步凭据或原始游标内容。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncStatusView {
    pub sync_id: Uuid,
    pub direction: Option<SyncDirection>,
    pub target_id: Option<String>,
    pub status: String,
    pub remote_etag: Option<String>,
    pub manifest_hash: Option<String>,
    pub cursor_summary: SyncCursorSummary,
    pub conflict_count: u32,
    pub last_error: Option<String>,
}
