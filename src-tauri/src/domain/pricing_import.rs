use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const MODELS_DEV_URL: &str = "https://models.dev/api.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PriceImportState {
    Ready,
    Conflict,
    Protected,
    Unchanged,
    Unsupported,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PriceImportCandidate {
    pub source_provider_id: String,
    pub model_id: String,
    pub display_name: String,
    #[serde(with = "decimal_price")]
    pub input_price_nano_usd: Option<u64>,
    #[serde(with = "decimal_price")]
    pub output_price_nano_usd: Option<u64>,
    #[serde(with = "decimal_price")]
    pub cache_read_price_nano_usd: Option<u64>,
    #[serde(with = "decimal_price")]
    pub cache_write_price_nano_usd: Option<u64>,
    pub state: PriceImportState,
    pub reason: Option<String>,
    pub local_revision: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PriceImportPreview {
    pub operation_id: Uuid,
    pub source_url: String,
    pub source_hash: String,
    pub fetched_at: i64,
    pub candidate_list: Vec<PriceImportCandidate>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PriceImportSelection {
    pub source_provider_id: String,
    pub model_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PriceImportRequest {
    pub operation_id: Uuid,
    pub preview_id: Uuid,
    pub source_hash: String,
    pub selection_list: Vec<PriceImportSelection>,
    pub confirm: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedPriceSource {
    pub source_provider_id: String,
    pub model_id: String,
    pub revision: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PriceImportSourceView {
    pub source_url: String,
    pub source_hash: String,
    pub source_provider_id: String,
    pub imported_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PriceImportResult {
    pub operation_id: Uuid,
    pub preview_id: Uuid,
    pub source_url: String,
    pub source_hash: String,
    pub imported_list: Vec<ImportedPriceSource>,
    pub skipped_count: usize,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PriceImportPreviewTaskView {
    pub operation: super::operation::OperationStatusResponse,
    pub result: PriceImportPreview,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PriceImportTaskView {
    pub operation: super::operation::OperationStatusResponse,
    pub request: Option<PriceImportRequest>,
    pub result: PriceImportResult,
}

// 纳美元使用十进制字符串穿过 IPC，避免大额价格经过 JavaScript Number 丢失精度。
mod decimal_price {
    use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error};
    pub fn serialize<S: Serializer>(value: &Option<u64>, serializer: S) -> Result<S::Ok, S::Error> {
        value.map(|value| value.to_string()).serialize(serializer)
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<u64>, D::Error> {
        Option::<String>::deserialize(deserializer)?
            .map(|value| value.parse::<u64>().map_err(D::Error::custom))
            .transpose()
    }
}
