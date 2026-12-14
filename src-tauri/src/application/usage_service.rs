use crate::{
    domain::{CommandError, billing::*, routing::PricingModelSource, usage::*},
    repository::Database,
};
pub struct UsageService;
impl UsageService {
    pub fn price_attempt(
        database: &Database,
        provider_id: uuid::Uuid,
        requested_model: &str,
        model_source: &PricingModelSource,
        measurement: ResponseMeasurement,
    ) -> Result<AttemptBilling, CommandError> {
        let pricing_model = match model_source {
            PricingModelSource::Request => Some(requested_model.to_owned()),
            PricingModelSource::Response => measurement.actual_model.clone(),
        };
        let snapshot = pricing_model
            .as_deref()
            .map(|model| database.billing_prices(provider_id, model))
            .transpose()?;
        let cost = if measurement.unsupported_pricing {
            Err("unsupported_pricing")
        } else {
            snapshot
                .as_ref()
                .ok_or("missing_pricing_model")
                .and_then(|price| calculate_cost(&measurement.usage, price))
        };
        Ok(AttemptBilling {
            measurement,
            pricing_model_source: model_source.clone(),
            pricing_model,
            snapshot,
            cost_nano_usd: cost.as_ref().ok().copied(),
            reason: cost.err(),
        })
    }
    pub fn trend(
        database: &Database,
        query: &UsageQuery,
    ) -> Result<Vec<UsageTrendPoint>, CommandError> {
        database.usage_trend(query)
    }
    pub fn summary(
        database: &Database,
        query: &UsageQuery,
    ) -> Result<UsageSummaryView, CommandError> {
        database.usage_summary(query)
    }
    pub fn details(
        database: &Database,
        query: &UsageQuery,
    ) -> Result<RequestLogPage, CommandError> {
        database.usage_details(query)
    }

    pub fn request_detail(
        database: &Database,
        attempt_id: uuid::Uuid,
    ) -> Result<UsageRequestDetailView, CommandError> {
        database.usage_request_detail(attempt_id)
    }
}
