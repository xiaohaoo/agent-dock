use serde::Serialize;
use uuid::Uuid;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageSnapshot {
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
}

#[derive(Debug, Clone, Default)]
pub struct ResponseMeasurement {
    pub actual_model: Option<String>,
    pub usage: UsageSnapshot,
    pub unsupported_pricing: bool,
}

#[derive(Debug, Clone, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BillingPriceSnapshot {
    pub model_id: String,
    pub provider_model_record_id: Option<Uuid>,
    pub provider_model_revision: Option<u64>,
    pub default_revision: Option<u64>,
    pub default_price_source: Option<String>,
    pub input_price_nano_usd: Option<u64>,
    pub output_price_nano_usd: Option<u64>,
    pub cache_read_price_nano_usd: Option<u64>,
    pub cache_write_price_nano_usd: Option<u64>,
    pub provider_override_array: [bool; 4],
}

#[derive(Debug, Clone)]
pub struct AttemptBilling {
    pub measurement: ResponseMeasurement,
    pub pricing_model_source: super::routing::PricingModelSource,
    pub pricing_model: Option<String>,
    pub snapshot: Option<BillingPriceSnapshot>,
    pub cost_nano_usd: Option<u64>,
    pub reason: Option<&'static str>,
}

// 返回稳定原因而非错误金额，确保超范围或未知价格不会伪装成免费。
pub fn calculate_cost(
    usage: &UsageSnapshot,
    price: &BillingPriceSnapshot,
) -> Result<u64, &'static str> {
    let mut numerator = 0i128;
    for (tokens, price) in [
        (usage.input_tokens, price.input_price_nano_usd),
        (usage.output_tokens, price.output_price_nano_usd),
        (usage.cache_read_tokens, price.cache_read_price_nano_usd),
        (usage.cache_write_tokens, price.cache_write_price_nano_usd),
    ] {
        let tokens = tokens.ok_or("unknown_usage")?;
        if tokens > i64::MAX as u64 {
            return Err("cost_overflow");
        }
        if tokens == 0 {
            continue;
        }
        let price = price.ok_or("missing_price")?;
        if price > i64::MAX as u64 {
            return Err("cost_overflow");
        }
        numerator = i128::from(tokens)
            .checked_mul(i128::from(price))
            .and_then(|value| numerator.checked_add(value))
            .ok_or("cost_overflow")?;
    }
    let rounded = numerator.checked_add(500_000).ok_or("cost_overflow")? / 1_000_000;
    i64::try_from(rounded)
        .map(|value| value as u64)
        .map_err(|_| "cost_overflow")
}
