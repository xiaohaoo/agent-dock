use super::CommandError;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "snake_case")]
pub enum BackupPolicy {
    #[default]
    OnChange,
    Daily,
    Manual,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SettingsView {
    pub theme: Theme,
    pub language: String,
    #[serde(default = "default_listen_port")]
    pub listen_port: u16,
    pub backup_policy: BackupPolicy,
    #[serde(default)]
    pub allow_local_provider: bool,
    #[serde(default)]
    pub revision: u64,
}

fn default_listen_port() -> u16 {
    15721
}

impl Default for SettingsView {
    fn default() -> Self {
        Self {
            theme: Theme::System,
            language: "zh-CN".into(),
            listen_port: 15721,
            backup_policy: BackupPolicy::OnChange,
            allow_local_provider: false,
            revision: 0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SettingsPatch {
    pub theme: Theme,
    pub language: String,
    pub listen_port: u16,
    pub backup_policy: BackupPolicy,
    #[serde(default, skip_serializing_if = "is_false")]
    pub allow_local_provider: bool,
}

fn is_false(value: &bool) -> bool {
    !value
}

impl SettingsPatch {
    pub fn validate(&self) -> Result<(), CommandError> {
        if self.listen_port < 1024 || !["zh-CN", "en"].contains(&self.language.as_str()) {
            return Err(CommandError::invalid(
                "监听端口必须为 1024～65535，语言必须为 zh-CN 或 en",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SettingsWriteRequest {
    pub operation_id: Uuid,
    pub expected_revision: u64,
    pub patch: SettingsPatch,
    pub confirm: bool,
}
