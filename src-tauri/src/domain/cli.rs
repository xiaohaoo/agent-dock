use serde::{Deserialize, Serialize};

use super::{CommandError, Page, validate_operation_id};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CliExecutable {
    ClaudeCode,
    Codex,
    GeminiCli,
}

impl CliExecutable {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude_code",
            Self::Codex => "codex",
            Self::GeminiCli => "gemini_cli",
        }
    }

    pub fn command_name_list(self) -> &'static [&'static str] {
        match (self, cfg!(windows)) {
            (Self::ClaudeCode, true) => &["claude.exe", "claude.cmd"],
            (Self::Codex, true) => &["codex.exe", "codex.cmd"],
            (Self::GeminiCli, true) => &["gemini.exe", "gemini.cmd"],
            (Self::ClaudeCode, false) => &["claude"],
            (Self::Codex, false) => &["codex"],
            (Self::GeminiCli, false) => &["gemini"],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CliChannel {
    Stable,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ValidatedArg {
    pub value: String,
}

impl ValidatedArg {
    fn validate_list(argument_list: &[Self]) -> Result<(), CommandError> {
        if argument_list.len() > 32
            || argument_list.iter().any(|argument| {
                argument.value.is_empty()
                    || argument.value.len() > 256
                    || argument.value.chars().any(char::is_control)
            })
        {
            return Err(CommandError::invalid("CLI 参数数量或内容无效"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CliInstallRequest {
    pub operation_id: Uuid,
    pub executable: CliExecutable,
    pub channel: CliChannel,
    #[serde(default)]
    pub argument_list: Vec<ValidatedArg>,
    pub timeout_seconds: u32,
    pub source_id: String,
    pub confirm: bool,
}

impl CliInstallRequest {
    pub fn validate(&self) -> Result<(), CommandError> {
        validate_operation_id(self.operation_id, 0, self.confirm)?;
        ValidatedArg::validate_list(&self.argument_list)?;
        if !(1..=30).contains(&self.timeout_seconds)
            || self.source_id.is_empty()
            || self.source_id.len() > 200
            || self.source_id.chars().any(char::is_control)
        {
            return Err(CommandError::invalid("CLI 安装来源或超时无效"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CliUpdateRequest {
    pub operation_id: Uuid,
    pub executable: CliExecutable,
    pub channel: CliChannel,
    pub candidate_path_id: String,
    #[serde(default)]
    pub argument_list: Vec<ValidatedArg>,
    pub timeout_seconds: u32,
    pub target_version: Option<String>,
    pub source_id: Option<String>,
    pub confirm: bool,
}

impl CliUpdateRequest {
    pub fn validate(&self) -> Result<(), CommandError> {
        validate_operation_id(self.operation_id, 0, self.confirm)?;
        ValidatedArg::validate_list(&self.argument_list)?;
        if !(1..=30).contains(&self.timeout_seconds)
            || self.candidate_path_id.is_empty()
            || self.candidate_path_id.len() > 160
            || !self.candidate_path_id.is_ascii()
            || self.target_version.is_none() == self.source_id.is_none()
            || self.target_version.as_ref().is_some_and(|version| {
                version.is_empty() || version.len() > 64 || version.chars().any(char::is_control)
            })
            || self.source_id.as_ref().is_some_and(|source| {
                source.is_empty() || source.len() > 200 || source.chars().any(char::is_control)
            })
        {
            return Err(CommandError::invalid("CLI 更新目标、来源或超时无效"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CliOperationResult {
    pub operation_id: Uuid,
    pub status: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CliQuery {
    pub executable: Option<CliExecutable>,
    pub candidate_path_id: Option<String>,
    pub cursor: Option<String>,
    pub limit: u32,
}

impl Default for CliQuery {
    fn default() -> Self {
        Self {
            executable: None,
            candidate_path_id: None,
            cursor: None,
            limit: 50,
        }
    }
}

impl CliQuery {
    pub fn validate(&self) -> Result<(), CommandError> {
        if !(1..=50).contains(&self.limit)
            || (self.candidate_path_id.is_some() && self.executable.is_none())
            || self.candidate_path_id.as_deref().is_some_and(|path_id| {
                path_id.is_empty() || path_id.len() > 160 || !path_id.is_ascii()
            })
            || self.cursor.as_deref().is_some_and(|cursor| {
                cursor.is_empty()
                    || cursor.len() > 32
                    || cursor.chars().any(|character| !character.is_ascii_digit())
            })
        {
            return Err(CommandError::invalid("CLI 查询参数无效"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CliCandidateView {
    pub install_path_id: String,
    pub display_path: String,
    pub launcher_kind: &'static str,
    pub permission_status: String,
    pub source: &'static str,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CliView {
    pub executable: CliExecutable,
    pub discovery_status: String,
    pub install_path_id: Option<String>,
    pub version: Option<String>,
    pub channel: Option<CliChannel>,
    pub permission_status: String,
    pub update_status: String,
    pub candidate_count: u32,
    pub candidate_list: Vec<CliCandidateView>,
    pub last_error: Option<String>,
    pub latest: Option<CliLatestView>,
    pub managed: Option<super::cli_managed::CliManagedView>,
}

pub type CliPage = Page<CliView>;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CliLatestRequest {
    pub operation_id: Uuid,
    pub query: CliQuery,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CliLatestView {
    pub package_name: String,
    pub source_url: String,
    pub checked_at: i64,
    #[serde(flatten)]
    pub outcome: CliLatestOutcome,
}

#[derive(Debug, Clone, Serialize)]
#[serde(
    tag = "status",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum CliLatestOutcome {
    Available { version: String },
    Failed { error_code: super::ErrorCode },
}
