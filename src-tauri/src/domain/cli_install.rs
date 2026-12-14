use super::{
    CommandError, cli_activation::CliSelectionView, cli_artifact::CodexWindowsRelease,
    operation::OperationStatusResponse, validate_operation_id,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum CliInstallIntent {
    #[default]
    Install,
    Upgrade,
    RestorePrevious,
}

impl CliInstallIntent {
    pub fn is_install(&self) -> bool {
        matches!(self, Self::Install)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct CliManagedInstallRequest {
    pub operation_id: Uuid,
    pub expected_revision: u64,
    pub confirm: bool,
}

impl CliManagedInstallRequest {
    pub fn validate(&self) -> Result<(), CommandError> {
        validate_operation_id(self.operation_id, self.expected_revision, self.confirm)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct CliInstallPlan {
    pub action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch_operation_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "CliInstallIntent::is_install")]
    pub intent: CliInstallIntent,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_release: Option<CodexWindowsRelease>,
    pub release: CodexWindowsRelease,
    pub before: CliSelectionView,
    pub artifact_operation_id: Uuid,
    pub activation_operation_id: Uuid,
    pub review_expires_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt: Option<CliSelectionView>,
}

impl CliInstallPlan {
    pub fn validate_intent(&self) -> Result<(), CommandError> {
        self.release.validate()?;
        if let Some(release) = &self.before_release {
            release.validate()?;
        }
        match self.intent {
            CliInstallIntent::Upgrade => {
                let current = self.before_release.as_ref().ok_or_else(|| {
                    CommandError::conflict("当前受管发行清单不可用，不能审查升级")
                })?;
                let current_version = semver::Version::parse(&current.version)
                    .map_err(|_| CommandError::conflict("当前受管版本无效"))?;
                let target_version = semver::Version::parse(&self.release.version)
                    .map_err(|_| CommandError::conflict("升级目标版本无效"))?;
                if self.before.selection.is_none() || target_version <= current_version {
                    return Err(CommandError::conflict(
                        "官方目标没有高于当前受管版本，无需升级",
                    ));
                }
            }
            CliInstallIntent::RestorePrevious => {
                if self
                    .before
                    .selection
                    .as_ref()
                    .and_then(|selection| selection.previous_artifact_operation_id)
                    != Some(self.artifact_operation_id)
                {
                    return Err(CommandError::conflict("没有可恢复的原前次受管版本"));
                }
            }
            CliInstallIntent::Install => {}
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CliManagedInstallView {
    pub intent: CliInstallIntent,
    pub current_declared_version: Option<String>,
    pub operation: OperationStatusResponse,
    pub release: CodexWindowsRelease,
    pub expected_revision: u64,
    pub review_expires_at: i64,
    pub selection: Option<CliSelectionView>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CliInstallPage {
    pub items: Vec<CliManagedInstallView>,
    pub next_cursor: Option<Uuid>,
    pub has_more: bool,
}
