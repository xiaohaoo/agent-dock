use super::{AuthType, CommandError, ErrorCode, ProviderView, operation::OperationStatusResponse};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub(crate) const DEEPSEEK_BALANCE_URL: &str = "https://api.deepseek.com/user/balance";
pub(crate) const OPENROUTER_KEY_URL: &str = "https://openrouter.ai/api/v1/key";

#[derive(Clone, Copy)]
pub(crate) enum QuotaSource {
    DeepseekBalance,
    OpenrouterKey,
}

impl QuotaSource {
    pub(crate) fn for_provider(provider: &ProviderView) -> Option<Self> {
        if !provider.enabled || provider.auth_type != AuthType::ApiKey {
            return None;
        }
        match provider.base_url.as_str() {
            "https://api.deepseek.com"
            | "https://api.deepseek.com/"
            | "https://api.deepseek.com/v1"
            | "https://api.deepseek.com/v1/" => Some(Self::DeepseekBalance),
            "https://openrouter.ai"
            | "https://openrouter.ai/"
            | "https://openrouter.ai/api/v1"
            | "https://openrouter.ai/api/v1/" => Some(Self::OpenrouterKey),
            _ => None,
        }
    }
    pub(crate) fn url(self) -> &'static str {
        match self {
            Self::DeepseekBalance => DEEPSEEK_BALANCE_URL,
            Self::OpenrouterKey => OPENROUTER_KEY_URL,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum QuotaStatus {
    Unknown,
    Available,
    Unavailable,
    AuthenticationRequired,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuotaView {
    pub provider_id: Uuid,
    pub account_id: Option<String>,
    pub quota_kind: String,
    pub remaining: Option<String>,
    pub reset_at: Option<i64>,
    pub collected_at: Option<i64>,
    pub source: Option<String>,
    pub status: QuotaStatus,
    pub provider_revision: Option<u64>,
    pub can_refresh: bool,
    pub is_stale: bool,
    pub is_balance_sufficient: Option<bool>,
    pub balance_list: Vec<QuotaBalance>,
    #[serde(default)]
    pub allowance_list: Vec<QuotaAllowance>,
    pub error_code: Option<ErrorCode>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QuotaBalance {
    pub currency: String,
    pub total_balance: String,
    pub granted_balance: String,
    pub topped_up_balance: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QuotaAllowance {
    pub scope: String,
    pub currency: String,
    pub limit: Option<String>,
    pub remaining: Option<String>,
    pub spent: Option<String>,
    pub reset_interval: Option<String>,
    pub reset_at: Option<i64>,
    pub includes_byok: Option<bool>,
    pub is_effective: bool,
}

impl QuotaView {
    pub(crate) fn unknown(provider: &ProviderView) -> Self {
        let source = QuotaSource::for_provider(provider);
        Self {
            provider_id: provider.provider_id,
            account_id: None,
            quota_kind: match source {
                Some(QuotaSource::DeepseekBalance) => "account_balance",
                Some(QuotaSource::OpenrouterKey) => "api_key_allowance",
                None => "provider_balance_and_subscription",
            }
            .into(),
            remaining: None,
            reset_at: None,
            collected_at: None,
            source: source.map(|source| source.url().into()),
            status: QuotaStatus::Unknown,
            provider_revision: Some(provider.revision),
            can_refresh: source.is_some(),
            is_stale: false,
            is_balance_sufficient: None,
            balance_list: Vec::new(),
            allowance_list: Vec::new(),
            error_code: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QuotaRefreshRequest {
    pub operation_id: Uuid,
    pub provider_id: Uuid,
    pub expected_revision: u64,
    pub confirm: bool,
}

impl QuotaRefreshRequest {
    pub fn validate(&self) -> Result<(), CommandError> {
        if self.operation_id.get_version_num() != 4
            || self.provider_id.get_version_num() != 4
            || !self.confirm
        {
            return Err(CommandError::invalid("余额刷新需要有效身份及明确确认"));
        }
        Ok(())
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QuotaRefreshView {
    pub request: QuotaRefreshRequest,
    pub status: OperationStatusResponse,
    pub quota: Option<QuotaView>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct QuotaCursor {
    pub action: String,
    pub request: QuotaRefreshRequest,
    pub request_hash: String,
    pub credential_hash: String,
    pub quota: Option<QuotaView>,
}
