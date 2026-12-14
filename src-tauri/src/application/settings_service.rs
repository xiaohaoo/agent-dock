use crate::{
    domain::{CommandError, settings::*, validate_operation_id},
    repository::Database,
};
pub struct SettingsService;
impl SettingsService {
    pub fn read(database: &Database) -> Result<SettingsView, CommandError> {
        database.settings()
    }
    pub fn save(
        database: &Database,
        request: &SettingsWriteRequest,
    ) -> Result<SettingsView, CommandError> {
        validate_operation_id(
            request.operation_id,
            request.expected_revision,
            request.confirm,
        )?;
        request.patch.validate()?;
        database.update_settings(request)
    }
}
