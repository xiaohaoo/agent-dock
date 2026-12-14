use super::{CommandError, validate_operation_id};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "action",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub(crate) enum CliActivationAction {
    Activate { artifact_operation_id: Uuid },
    RestorePrevious,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct CliActivationRequest {
    pub operation_id: Uuid,
    pub expected_revision: u64,
    pub confirm: bool,
    pub action: CliActivationAction,
}

impl CliActivationRequest {
    pub fn validate(&self) -> Result<(), CommandError> {
        validate_operation_id(self.operation_id, self.expected_revision, self.confirm)?;
        if let CliActivationAction::Activate {
            artifact_operation_id,
        } = self.action
            && artifact_operation_id.get_version_num() != 4
        {
            return Err(CommandError::invalid("CLI候选准备操作需要UUID v4"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct CliSelection {
    pub artifact_operation_id: Uuid,
    pub previous_artifact_operation_id: Option<Uuid>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct CliSelectionView {
    pub selection: Option<CliSelection>,
    pub revision: u64,
}
