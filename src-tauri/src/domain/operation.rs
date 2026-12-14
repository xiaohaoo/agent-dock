use super::{ErrorCode, OperationFileStatus};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OperationKind {
    ConfigPublish,
    Credential,
    McpSync,
    PromptSync,
    SkillInstall,
    SkillSync,
    SessionDelete,
    SessionIndex,
    Backup,
    Sync,
    Cli,
    Quota,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OwnerKind {
    App,
    Tool,
    Provider,
    Mcp,
    Prompt,
    Skill,
    Session,
    Project,
    Sync,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OperationStatus {
    Accepted,
    Running,
    Committed,
    Completed,
    NotPublished,
    RolledBack,
    CancelRequested,
    Cancelled,
    RecoveryRequired,
    Failed,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OperationPhase {
    Queued,
    Preparing,
    Prepared,
    Running,
    Transferring,
    Indexing,
    Publishing,
    FilesPublished,
    Committing,
    Cleaning,
    WaitingUser,
    Cancelling,
    RollingBack,
    Completed,
    Failed,
    RecoveryRequired,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OperationResult {
    Committed,
    NotPublished,
    RolledBack,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryState {
    None,
    Pending,
    Required,
    Completed,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CleanupStatus {
    None,
    Pending,
    Completed,
    Failed,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeStatus {
    Unknown,
    Listening,
    NotListening,
    ToolNotConfirmed,
    RestartRequired,
    Error,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OperationStatusResponse {
    pub operation_id: Uuid,
    pub operation_kind: OperationKind,
    pub owner_kind: OwnerKind,
    pub owner_id: Option<Uuid>,
    pub status: OperationStatus,
    pub phase: Option<OperationPhase>,
    pub result: Option<OperationResult>,
    pub progress_current: u64,
    pub progress_total: Option<u64>,
    pub cancellable: bool,
    pub cancel_requested: bool,
    pub recovery_state: RecoveryState,
    pub error_code: Option<ErrorCode>,
    pub files: Vec<OperationFileStatus>,
    pub revision: Option<u64>,
    pub cleanup_status: CleanupStatus,
    pub remote_etag: Option<String>,
    pub remote_manifest_hash: Option<String>,
    pub runtime_status: RuntimeStatus,
}
