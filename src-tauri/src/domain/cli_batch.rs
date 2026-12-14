use super::{
    CommandError, ErrorCode, cli::CliExecutable, cli_install::CliManagedInstallView,
    operation::OperationStatusResponse,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub(crate) const CLI_BATCH_ACTION: &str = "cli_batch_upgrade_v1";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct CliBatchReviewRequest {
    pub operation_id: Uuid,
    pub executable_list: Vec<CliExecutable>,
}
impl CliBatchReviewRequest {
    pub fn validate(&self) -> Result<(), CommandError> {
        if self.operation_id.get_version_num() != 4
            || self.executable_list.is_empty()
            || self.executable_list.len() > 3
            || self
                .executable_list
                .iter()
                .enumerate()
                .any(|(index, tool)| self.executable_list[..index].contains(tool))
        {
            return Err(CommandError::invalid(
                "CLI 批次需要 UUID v4 和 1～3 个不重复的工具",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum CliBatchItemStatus {
    PendingReview,
    Ready,
    Running,
    Completed,
    UpToDate,
    Unsupported,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct CliBatchItem {
    pub executable: CliExecutable,
    pub operation_id: Uuid,
    pub status: CliBatchItemStatus,
    pub error_code: Option<ErrorCode>,
    #[serde(default)]
    pub no_update: Option<CliBatchNoUpdate>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct CliBatchNoUpdate {
    pub selection: super::cli_activation::CliSelectionView,
    pub current_version: String,
    pub latest_version: String,
    pub checked_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct CliBatchPlan {
    pub action: String,
    pub stage: CliBatchStage,
    pub item_list: Vec<CliBatchItem>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum CliBatchStage {
    Review,
    Apply,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CliBatchItemView {
    #[serde(flatten)]
    pub item: CliBatchItem,
    pub task: Option<CliManagedInstallView>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CliBatchView {
    pub operation: OperationStatusResponse,
    pub revision: u64,
    pub stage: CliBatchStage,
    pub item_list: Vec<CliBatchItemView>,
}
