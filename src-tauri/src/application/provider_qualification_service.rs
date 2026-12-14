use crate::{domain::{CommandError, provider_qualification::*}, repository::Database};
use uuid::Uuid;

pub struct ProviderQualificationService;

impl ProviderQualificationService {
    pub fn read(database: &Database, provider_id: Uuid) -> Result<ProviderQualificationView, CommandError> {
        database.provider_qualification(provider_id)
    }

    pub fn change(database: &Database, request: &ProviderQualificationRequest) -> Result<ProviderQualificationView, CommandError> {
        request.validate()?;
        database.change_provider_qualification(request)
    }
}
