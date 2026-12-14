use super::CommandError;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PricingView {
    pub provider_id: Option<uuid::Uuid>,
    pub model_record_id: Option<uuid::Uuid>,
    pub model_id: String,
    pub display_name: String,
    pub input_price_nano_usd: Option<u64>,
    pub output_price_nano_usd: Option<u64>,
    pub cache_read_price_nano_usd: Option<u64>,
    pub cache_write_price_nano_usd: Option<u64>,
    pub price_source: String,
    pub revision: u64,
    pub updated_at: Option<i64>,
    pub effective_input_price_nano_usd: Option<u64>,
    pub effective_output_price_nano_usd: Option<u64>,
    pub effective_cache_read_price_nano_usd: Option<u64>,
    pub effective_cache_write_price_nano_usd: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PricingQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<uuid::Uuid>,
    pub model_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PricingPatch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<uuid::Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_record_id: Option<uuid::Uuid>,
    pub model_id: String,
    pub display_name: String,
    pub input_price_nano_usd: Option<u64>,
    pub output_price_nano_usd: Option<u64>,
    pub cache_read_price_nano_usd: Option<u64>,
    pub cache_write_price_nano_usd: Option<u64>,
    pub expected_revision: u64,
    pub confirm: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PricingUpdateTaskView {
    pub operation: super::operation::OperationStatusResponse,
    pub request: Option<PricingPatch>,
    pub result: PricingView,
}

impl PricingPatch {
    pub fn validate(&self) -> Result<(), CommandError> {
        if self.model_id.is_empty()
            || self.model_id.trim() != self.model_id
            || self.model_id.chars().count() > 200
            || self.model_id.chars().any(char::is_control)
            || self.display_name.trim().is_empty()
            || self.display_name.chars().count() > 200
            || !self.confirm
            || self.expected_revision >= i64::MAX as u64
            || self.provider_id.is_some_and(|id| id.is_nil())
            || self.provider_id.is_some() != self.model_record_id.is_some()
            || self.model_record_id.is_some_and(|id| id.is_nil())
            || [
                self.input_price_nano_usd,
                self.output_price_nano_usd,
                self.cache_read_price_nano_usd,
                self.cache_write_price_nano_usd,
            ]
            .into_iter()
            .flatten()
            .any(|price| price > i64::MAX as u64)
        {
            return Err(CommandError::invalid("价格模型或确认参数无效"));
        }
        Ok(())
    }
}
