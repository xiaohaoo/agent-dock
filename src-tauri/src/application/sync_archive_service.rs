use crate::{
    domain::{
        CommandError, ErrorCode, operation::OperationStatus, portable_preview::fingerprint,
        sync_archive::*,
    },
    platform::{AppPaths, sync_archive::ArchiveCleanupGuard},
    repository::Database,
};
use uuid::Uuid;

pub(crate) struct SyncArchiveService;
impl SyncArchiveService {
    pub fn list(
        database: &Database,
        cursor: Option<String>,
        limit: u32,
    ) -> Result<SyncArchivePage, CommandError> {
        let cursor = cursor
            .map(|value| {
                if value.len() > 256 {
                    return Err(CommandError::invalid("归档游标超过大小上限"));
                }
                serde_json::from_str::<ArchivePageCursor>(&value)
                    .map_err(|_| CommandError::invalid("归档游标无法读取"))
            })
            .transpose()?;
        database.sync_archive_page(cursor.as_ref(), limit)
    }
    pub fn status(database: &Database, id: Uuid) -> Result<ArchiveCleanupView, CommandError> {
        database.archive_cleanup_view(id)
    }
    pub fn pending(database: &Database) -> Result<Vec<ArchiveCleanupView>, CommandError> {
        database.archive_cleanup_pending()
    }
    pub fn cleanup(
        database: &Database,
        paths: &AppPaths,
        request: &ArchiveCleanupRequest,
    ) -> Result<ArchiveCleanupView, CommandError> {
        request.validate()?;
        match database.archive_cleanup_cursor(request.operation_id) {
            Ok(original) => {
                if original.request_sha256 != fingerprint(request)? {
                    return Err(CommandError::new(
                        ErrorCode::OperationIdConflict,
                        "同一清理操作 ID 的授权不同",
                    ));
                }
                return database.archive_cleanup_view(request.operation_id);
            }
            Err(error) if matches!(error.code, ErrorCode::NotFound) => {}
            Err(error) => return Err(error),
        }
        let guard = ArchiveCleanupGuard::acquire(paths, request.publication_operation_id)?;
        if !database.archive_cleanup_begin(request)? {
            return database.archive_cleanup_view(request.operation_id);
        }
        Self::run(database, &guard, request, false)
    }
    pub fn resume(
        database: &Database,
        paths: &AppPaths,
        id: Uuid,
        confirm: bool,
    ) -> Result<ArchiveCleanupView, CommandError> {
        if !confirm {
            return Err(CommandError::invalid("恢复原清理操作需要明确确认"));
        }
        let view = database.archive_cleanup_view(id)?;
        if matches!(
            view.status.status,
            OperationStatus::Completed | OperationStatus::Failed | OperationStatus::Cancelled
        ) {
            return Ok(view);
        }
        let guard = ArchiveCleanupGuard::acquire(paths, view.request.publication_operation_id)?;
        let request = database.archive_cleanup_resume(id)?;
        Self::run(database, &guard, &request, true)
    }
    fn run(
        database: &Database,
        guard: &ArchiveCleanupGuard,
        request: &ArchiveCleanupRequest,
        resuming: bool,
    ) -> Result<ArchiveCleanupView, CommandError> {
        let outcome = (|| {
            if !resuming {
                guard.verify(request)?;
                database.archive_cleanup_start_deletion(request.operation_id)?;
            }
            let removed = guard.remove(request)?;
            database.archive_cleanup_finish(request.operation_id, removed)
        })();
        if let Err(mut error) = outcome {
            database.archive_cleanup_failed(request.operation_id, &error)?;
            error.operation_id = Some(request.operation_id);
            return Err(error);
        }
        outcome
    }
}
