use crate::{
    domain::{CommandError, pricing::*, pricing_import::*},
    repository::Database,
};
use uuid::Uuid;
pub struct PricingService;
impl PricingService {
    pub fn import_preview_status(
        database: &Database,
        operation_id: Uuid,
    ) -> Result<PriceImportPreviewTaskView, CommandError> {
        database.pricing_import_preview_status(operation_id)
    }
    pub fn import_status(
        database: &Database,
        operation_id: Uuid,
    ) -> Result<PriceImportTaskView, CommandError> {
        database.pricing_import_status(operation_id)
    }
    pub fn update_status(
        database: &Database,
        operation_id: Uuid,
    ) -> Result<PricingUpdateTaskView, CommandError> {
        database.pricing_update_status(operation_id)
    }
    pub fn replay_import_preview(
        database: &Database,
        operation_id: Uuid,
    ) -> Result<Option<PriceImportPreview>, CommandError> {
        database.pricing_preview_replay(operation_id)
    }
    pub fn prepare_import_preview(
        database: &Database,
        operation_id: Uuid,
        byte_array: &[u8],
    ) -> Result<PriceImportPreview, CommandError> {
        database.prepare_pricing_preview(super::pricing_import_service::parse_catalog(
            operation_id,
            byte_array,
        )?)
    }
    pub fn apply_import(
        database: &Database,
        request: &PriceImportRequest,
    ) -> Result<PriceImportResult, CommandError> {
        database.import_pricing(request)
    }
    pub fn import_source(
        database: &Database,
        query: &PricingQuery,
    ) -> Result<Option<crate::domain::pricing_import::PriceImportSourceView>, CommandError> {
        Self::get(database, query)?;
        database.pricing_import_source(&query.model_id)
    }
    pub fn get(database: &Database, query: &PricingQuery) -> Result<PricingView, CommandError> {
        if query.model_id.is_empty()
            || query.model_id.chars().count() > 200
            || query.model_id.trim() != query.model_id
            || query.model_id.chars().any(char::is_control)
            || query.provider_id.is_some_and(|id| id.is_nil())
        {
            return Err(CommandError::invalid("模型 ID 无效"));
        }
        database.get_pricing(query)
    }
    pub fn save(
        database: &Database,
        operation_id: Uuid,
        patch: &PricingPatch,
    ) -> Result<PricingView, CommandError> {
        patch.validate()?;
        if operation_id.get_version_num() != 4 {
            return Err(CommandError::invalid("价格操作 ID 无效"));
        }
        database.save_pricing(operation_id, patch)
    }
}
