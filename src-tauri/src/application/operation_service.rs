use crate::{
    domain::{CommandError, operation::OperationStatusResponse, sync::SyncStatusView},
    repository::Database,
};
use uuid::Uuid;

pub struct OperationService;
impl OperationService {
    pub fn status(database: &Database, id: Uuid) -> Result<OperationStatusResponse, CommandError> {
        if id.get_version_num() != 4 {
            return Err(CommandError::invalid("operation ID 必须为 UUID v4"));
        }
        database.operation_status(id)
    }

    pub fn cancel(database: &Database, id: Uuid) -> Result<OperationStatusResponse, CommandError> {
        if id.get_version_num() != 4 {
            return Err(CommandError::invalid("operation ID 必须为 UUID v4"));
        }
        database.request_operation_cancel(id)
    }

    pub fn sync_status(database: &Database, id: Uuid) -> Result<SyncStatusView, CommandError> {
        if id.get_version_num() != 4 {
            return Err(CommandError::invalid("operation ID 必须为 UUID v4"));
        }
        database.sync_status(id)
    }
}
