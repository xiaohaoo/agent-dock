use serde::{Deserialize, Serialize};

/// WSL 发现结果只描述发行版存在性，不携带 Linux 绝对路径或凭据。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WslDistributionView {
    pub distribution_id: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WslDiscoveryView {
    pub platform: String,
    pub status: String,
    pub distribution_list: Vec<WslDistributionView>,
    pub config_path_status: String,
    pub read_only_reason: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WslPathPreviewRequest {
    pub distribution_id: String,
    pub linux_path: String,
}

impl WslPathPreviewRequest {
    pub fn validate(&self) -> Result<(), crate::domain::CommandError> {
        if self.distribution_id.is_empty()
            || self.distribution_id.len() > 128
            || self.distribution_id.starts_with('-')
            || self.distribution_id.chars().any(char::is_control)
            || self
                .distribution_id
                .chars()
                .any(|character| matches!(character, '/' | '\\' | ':'))
            || self.linux_path.is_empty()
            || self.linux_path.len() > 512
            || !self.linux_path.starts_with('/')
            || self.linux_path.contains('\0')
            || self.linux_path.split('/').any(|part| part == "..")
        {
            return Err(crate::domain::CommandError::invalid(
                "WSL 发行版或 Linux 路径无效",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WslPathPreviewView {
    pub status: String,
    pub distribution_id: String,
    pub linux_path: String,
    pub windows_path: Option<String>,
    pub read_only_reason: String,
}
