use super::{
    CommandError, ErrorCode, cli_activation::CliSelectionView, cli_artifact::CodexWindowsRelease,
};
use serde::Serialize;
use uuid::Uuid;

pub(crate) fn validate_cli_revision(revision: Option<u64>) -> Result<(), CommandError> {
    if revision.is_some_and(|revision| revision == 0 || revision > i64::MAX as u64) {
        return Err(CommandError::invalid("受管CLI修订号无效"));
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct CliSelectedRelease {
    pub selection: CliSelectionView,
    pub release: Option<CodexWindowsRelease>,
    pub error_code: Option<ErrorCode>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CliManagedStatus {
    FilesVerified,
    RuntimeVerified,
    VerificationFailed,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CliManagedView {
    pub artifact_operation_id: Uuid,
    pub previous_artifact_operation_id: Option<Uuid>,
    pub revision: u64,
    pub declared_version: Option<String>,
    pub status: CliManagedStatus,
    pub error_code: Option<ErrorCode>,
}
