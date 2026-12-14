use super::{CommandError, Page, ToolId};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UsageDataSource {
    Routing,
    ClaudeSession,
    CodexSession,
    GeminiSession,
}

impl UsageDataSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Routing => "routing",
            Self::ClaudeSession => "claude_session",
            Self::CodexSession => "codex_session",
            Self::GeminiSession => "gemini_session",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UsageQuery {
    pub cursor: Option<String>,
    pub limit: u32,
    pub from_utc: Option<i64>,
    pub to_utc: Option<i64>,
    pub tool: Option<ToolId>,
    pub provider_id: Option<Uuid>,
    pub model_id: Option<String>,
    #[serde(default)]
    pub data_source: Option<UsageDataSource>,
}

impl UsageQuery {
    pub fn validate(&self) -> Result<(), CommandError> {
        if !(1..=200).contains(&self.limit)
            || self
                .from_utc
                .zip(self.to_utc)
                .is_some_and(|(from, to)| from > to)
            || self
                .model_id
                .as_ref()
                .is_some_and(|value| value.chars().count() > 200)
        {
            return Err(CommandError::invalid("用量分页、时间或模型筛选无效"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageSummaryView {
    pub request_count: u64,
    pub attempt_count: u64,
    pub success_count: u64,
    pub failed_count: u64,
    pub outcome_sample_count: u64,
    pub failure_rate: Option<f64>,
    pub cache_hit_rate: Option<f64>,
    pub output_tokens_per_second: Option<f64>,
    pub output_rate_sample_count: u64,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    #[serde(serialize_with = "serialize_nano_usd")]
    pub cost_nano_usd: Option<u64>,
    pub unknown_usage_attempt_count: u64,
    pub unpriced_attempt_count: u64,
    pub latency_average_ms: Option<u64>,
    pub first_byte_average_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestLogView {
    pub attempt_id: Uuid,
    pub request_id: String,
    pub tool_id: ToolId,
    pub data_source: String,
    pub session_id: Option<Uuid>,
    pub provider_id: Option<Uuid>,
    pub requested_model: Option<String>,
    pub actual_model: Option<String>,
    pub pricing_model: Option<String>,
    pub is_final_attempt: bool,
    pub is_success: Option<bool>,
    pub request_outcome: Option<super::routing::RequestOutcome>,
    pub request_error_code: Option<String>,
    pub attempt_number: u32,
    pub dispatch_state: String,
    pub request_latency_ms: Option<u64>,
    pub request_first_byte_ms: Option<u64>,
    pub status_code: Option<u16>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    pub latency_ms: Option<u64>,
    pub first_byte_ms: Option<u64>,
    #[serde(serialize_with = "serialize_nano_usd")]
    pub cost_nano_usd: Option<u64>,
    pub pricing_status: String,
    pub pricing_reason: Option<String>,
    pub error_code: Option<String>,
    pub error_summary: Option<String>,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageTrendPoint {
    pub usage_date: String,
    pub request_count: u64,
    pub attempt_count: u64,
    pub success_count: u64,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    #[serde(serialize_with = "serialize_nano_usd")]
    pub cost_nano_usd: Option<u64>,
    pub unknown_usage_attempt_count: u64,
    pub unpriced_attempt_count: u64,
    pub latency_average_ms: Option<u64>,
    pub first_byte_average_ms: Option<u64>,
    pub output_tokens_per_second: Option<f64>,
    pub output_rate_sample_count: u64,
    pub outcome_sample_count: u64,
    pub cache_sample_count: u64,
    pub failure_rate: Option<f64>,
    pub cache_hit_rate: Option<f64>,
}

pub type RequestLogPage = Page<RequestLogView>;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageRequestDetailView {
    pub anchor_attempt_id: Uuid,
    pub request_id: String,
    pub attempt_list: Vec<RequestLogView>,
    pub has_final_attempt: bool,
    pub output_tokens_per_second: Option<f64>,
}

// 金额以十进制文本跨 IPC 传输，统计与明细均不经过 JavaScript 浮点整数。
fn serialize_nano_usd<S: serde::Serializer>(
    value: &Option<u64>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    value.map(|amount| amount.to_string()).serialize(serializer)
}
