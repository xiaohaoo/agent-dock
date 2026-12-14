use crate::{
    domain::{
        CommandError, ErrorCode, incoming_cleanup::*, operation::OperationStatus,
        portable_preview::fingerprint,
    },
    platform::{AppPaths, portable_resource_stage::IncomingCleanupGuard},
    repository::Database,
};
use uuid::Uuid;

pub(crate) struct IncomingCleanupService;
impl IncomingCleanupService {
    pub fn list(
        database: &Database,
        cursor: Option<String>,
        limit: u32,
    ) -> Result<IncomingPage, CommandError> {
        let cursor = cursor
            .map(|value| {
                if value.len() > 256 {
                    return Err(CommandError::invalid("暂存分页游标超出大小上限"));
                }
                let cursor: IncomingPageCursor = serde_json::from_str(&value)
                    .map_err(|_| CommandError::invalid("暂存分页游标无效"))?;
                if cursor.operation_id.get_version_num() != 4 || cursor.created_at < 0 {
                    return Err(CommandError::invalid("暂存分页游标身份无效"));
                }
                Ok(cursor)
            })
            .transpose()?;
        database.incoming_page(cursor.as_ref(), limit)
    }
    pub fn cleanup(
        database: &Database,
        paths: &AppPaths,
        request: &IncomingCleanupRequest,
    ) -> Result<IncomingCleanupView, CommandError> {
        request.validate()?;
        match database.incoming_cleanup_cursor(request.operation_id) {
            Ok(original) => {
                if original.request_sha256 != fingerprint(request)? {
                    return Err(CommandError::new(
                        ErrorCode::OperationIdConflict,
                        "同一清理操作 ID 的授权不同",
                    ));
                }
                return database.incoming_cleanup_view(request.operation_id);
            }
            Err(error) if matches!(error.code, ErrorCode::NotFound) => {}
            Err(error) => return Err(error),
        }
        let guard = IncomingCleanupGuard::acquire(paths, request.stage_id)?;
        if !database.incoming_cleanup_begin(request)? {
            return database.incoming_cleanup_view(request.operation_id);
        }
        Self::run(database, &guard, request.operation_id, false)
    }
    pub fn resume(
        database: &Database,
        paths: &AppPaths,
        id: Uuid,
        confirm: bool,
    ) -> Result<IncomingCleanupView, CommandError> {
        if !confirm {
            return Err(CommandError::invalid("恢复原暂存清理需要明确确认"));
        }
        let view = database.incoming_cleanup_view(id)?;
        if matches!(
            view.status.status,
            OperationStatus::Completed | OperationStatus::Failed | OperationStatus::Cancelled
        ) {
            return Ok(view);
        }
        let guard = IncomingCleanupGuard::acquire(paths, view.request.stage_id)?;
        database.incoming_cleanup_resume(id)?;
        Self::run(database, &guard, id, true)
    }
    fn run(
        database: &Database,
        guard: &IncomingCleanupGuard,
        id: Uuid,
        resuming: bool,
    ) -> Result<IncomingCleanupView, CommandError> {
        let outcome = (|| {
            let plan = database.incoming_cleanup_plan(id)?;
            let cursor = database.incoming_cleanup_cursor(id)?;
            // 删除前可取消；已持久化删除意图的恢复不能在部分删除阶段强制取消。
            let checkpoint = || database.incoming_cleanup_checkpoint(id);
            guard.verify(&plan, cursor.outcome_list.len(), checkpoint)?;
            if !resuming {
                database.incoming_cleanup_start_deletion(id)?;
            }
            for (index, file) in cleanup_file_list(&plan)?
                .iter()
                .enumerate()
                .skip(cursor.outcome_list.len())
            {
                let outcome = guard.remove(file)?;
                database.incoming_cleanup_record_file(id, index, outcome)?;
            }
            guard.verify(&plan, cleanup_file_list(&plan)?.len(), checkpoint)?;
            guard.finish_directory()?;
            database.incoming_cleanup_finish(id)
        })();
        if let Err(mut error) = outcome {
            database.incoming_cleanup_failed(id, &error)?;
            error.operation_id = Some(id);
            return Err(error);
        }
        outcome
    }
}
