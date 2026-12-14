use super::export_safety_service::ExportSafetyService;
use crate::platform::credential::CredentialStore;
use crate::{
    domain::{CommandError, ErrorCode, project::*, validate_operation_id},
    repository::Database,
};

pub struct ProjectService;

impl ProjectService {
    pub fn get(database: &Database, project_id: uuid::Uuid) -> Result<ProjectView, CommandError> {
        if project_id.is_nil() {
            return Err(CommandError::invalid("项目 ID 无效"));
        }
        database.get_project(project_id)
    }

    pub fn capture(
        database: &Database,
        tool_id_list: &[crate::domain::ToolId],
    ) -> Result<ProjectSnapshot, CommandError> {
        let tool_set: std::collections::HashSet<_> =
            tool_id_list.iter().map(|tool| tool.as_str()).collect();
        if tool_id_list.is_empty()
            || tool_id_list.len() > 32
            || tool_set.len() != tool_id_list.len()
        {
            return Err(CommandError::invalid("请选择不重复的工具，最多 32 个"));
        }
        database.capture_project_snapshot(tool_id_list)
    }
    pub fn list(database: &Database, request: &ProjectQuery) -> Result<ProjectPage, CommandError> {
        database.list_projects(request)
    }

    pub fn export(
        database: &Database,
        store: &dyn CredentialStore,
    ) -> Result<ProjectExport, CommandError> {
        ExportSafetyService::json(database, store, || database.export_projects())
    }

    pub fn import(
        database: &Database,
        request: &ProjectImportRequest,
    ) -> Result<ProjectImportResult, CommandError> {
        Self::validate_import(request)?;
        database.import_projects(request)
    }

    pub(crate) fn validate_import(request: &ProjectImportRequest) -> Result<(), CommandError> {
        validate_operation_id(request.operation_id, 0, request.confirm)?;
        if request.snapshot.format != "agent-dock-project-snapshot"
            || !matches!(request.snapshot.version, 1 | 2 | 3)
        {
            return Err(CommandError::new(
                ErrorCode::UnsupportedVersion,
                "项目快照格式或版本不受支持",
            ));
        }
        if request.snapshot.project_list.len() > 200 {
            return Err(CommandError::invalid("一次最多导入 200 个项目"));
        }
        for item in &request.snapshot.project_list {
            if request.snapshot.version < 3
                && item
                    .snapshot
                    .tool_list
                    .iter()
                    .any(|tool| tool.provider_binding.is_some())
            {
                return Err(CommandError::new(
                    ErrorCode::UnsupportedVersion,
                    "Provider 模型绑定快照需要项目格式 v3",
                ));
            }
            validate_fields(&item.name, &item.directory_id, &item.snapshot)?;
        }
        Ok(())
    }

    pub fn save(
        database: &Database,
        request: &ProjectSaveRequest,
    ) -> Result<ProjectView, CommandError> {
        validate_operation_id(
            request.operation_id,
            request.expected_revision,
            request.confirm,
        )?;
        if request.project_id.is_some_and(|id| id.is_nil()) {
            return Err(CommandError::invalid("项目 ID 无效"));
        }
        validate_fields(&request.name, &request.directory_id, &request.snapshot)?;
        if request.expected_revision > i64::MAX as u64 {
            return Err(CommandError::invalid("项目版本无效"));
        }
        database.save_project(request)
    }

    pub fn apply(
        database: &Database,
        request: &ProjectApplyRequest,
    ) -> Result<ProjectApplyResult, CommandError> {
        validate_apply_request(request)?;
        database.apply_project(request)
    }

    pub(crate) fn prepare_apply(
        database: &Database,
        request: &ProjectApplyRequest,
    ) -> Result<crate::repository::ProjectApplyPlan, CommandError> {
        validate_apply_request(request)?;
        database.prepare_project_apply_plan(request)
    }

    pub(crate) fn apply_prepared(
        database: &Database,
        plan: &crate::repository::ProjectApplyPlan,
    ) -> Result<ProjectApplyResult, CommandError> {
        database.apply_prepared_project_plan(plan)
    }

    pub(crate) fn register_publication(
        database: &Database,
        plan: &crate::repository::ProjectApplyPlan,
        file_list: &[crate::repository::ProjectPublicationFile],
    ) -> Result<(), CommandError> {
        database.register_project_publication(plan, file_list)
    }

    /// 生成项目原生文件正文；仅供后端发布编排消费，不写文件或登记 pending。
    pub(crate) fn compose_projection(
        database: &Database,
        store: &dyn CredentialStore,
        plan: &crate::repository::ProjectApplyPlan,
        input_list: Vec<crate::application::project_projection_service::ProjectProjectionInput>,
    ) -> Result<crate::application::project_projection_service::ProjectProjectionResult, CommandError>
    {
        crate::application::project_projection_service::ProjectProjectionService::compose(
            database, store, plan, input_list, None,
        )
    }

    pub(crate) fn publication_checkpoint(
        database: &Database,
        operation_id: uuid::Uuid,
    ) -> Result<crate::repository::ProjectPublicationCheckpoint, CommandError> {
        database.read_project_publication_checkpoint(operation_id)
    }

    pub(crate) fn complete_publication(
        database: &Database,
        store: &dyn CredentialStore,
        plan: &crate::repository::ProjectApplyPlan,
        projection: &crate::application::project_projection_service::ProjectProjectionResult,
        backup_guard: &std::sync::MutexGuard<'_, ()>,
        credential_guard: &std::sync::MutexGuard<'_, ()>,
        lock_list: &[crate::platform::lock::TargetLock],
    ) -> Result<ProjectApplyResult, CommandError> {
        crate::application::project_projection_service::ProjectProjectionService::complete(
            database,
            store,
            plan,
            projection,
            backup_guard,
            credential_guard,
            lock_list,
        )
    }

    pub(crate) fn resume_publication(
        database: &Database,
        paths: &crate::platform::AppPaths,
        store: &dyn CredentialStore,
        request: &crate::domain::ConfigRecoveryRequest,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Result<ProjectApplyResult, CommandError> {
        super::project_projection_service::ProjectProjectionService::resume(
            database, paths, store, request, cancel,
        )
    }

    pub(crate) fn preview_native(
        database: &Database,
        paths: &crate::platform::AppPaths,
        store: &dyn CredentialStore,
        request: &ProjectApplyRequest,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Result<ProjectNativePreview, CommandError> {
        super::project_projection_service::ProjectProjectionService::preview_publication(
            database, paths, store, request, cancel,
        )
    }

    pub(crate) fn apply_native(
        database: &Database,
        paths: &crate::platform::AppPaths,
        store: &dyn CredentialStore,
        request: &ProjectNativeApplyRequest,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Result<ProjectApplyResult, CommandError> {
        super::project_projection_service::ProjectProjectionService::publish(
            database, paths, store, request, cancel,
        )
    }

    pub(crate) fn pending_native(
        database: &Database,
    ) -> Result<Vec<ProjectNativePendingView>, CommandError> {
        database.pending_project_publications()
    }

    pub fn rollback_apply(
        database: &Database,
        request: &ProjectApplyRollbackRequest,
    ) -> Result<ProjectApplyRollbackResult, CommandError> {
        validate_operation_id(request.operation_id, 0, request.confirm)?;
        database.rollback_project_apply(request)
    }

    pub fn pending_applies(
        database: &Database,
    ) -> Result<Vec<ProjectPendingApplyView>, CommandError> {
        database.list_pending_project_applies()
    }
}

fn validate_apply_request(request: &ProjectApplyRequest) -> Result<(), CommandError> {
    validate_operation_id(request.operation_id, 0, request.confirm)?;
    if request.project_id.is_nil() || request.snapshot_id.is_nil() {
        return Err(CommandError::invalid("项目或快照 ID 无效"));
    }
    if request
        .expected_project_revision
        .is_some_and(|revision| revision > i64::MAX as u64)
    {
        return Err(CommandError::invalid("项目预检版本无效"));
    }
    if request
        .expected_current_state_hash
        .as_ref()
        .is_some_and(|hash| {
            request.expected_project_revision.is_none()
                || hash.len() != 64
                || !hash
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        })
    {
        return Err(CommandError::invalid("项目预检摘要无效或缺少项目版本"));
    }
    if request.resolution_list.len() > 32_832
        || (!request.resolution_list.is_empty()
            && (request.expected_current_state_hash.is_none()
                || !matches!(
                    request.conflict_policy,
                    ProjectConflictPolicy::PreviewOnly | ProjectConflictPolicy::AskEach
                )))
    {
        return Err(CommandError::invalid(
            "冲突决议需使用完整预检摘要和逐项处理策略，最多 32832 项",
        ));
    }
    Ok(())
}

fn validate_fields(
    name: &str,
    directory_id: &str,
    snapshot: &ProjectSnapshot,
) -> Result<(), CommandError> {
    if name.trim().is_empty() || name.chars().count() > 160 || name.chars().any(char::is_control) {
        return Err(CommandError::invalid("项目名称必填且最多 160 个字符"));
    }
    if directory_id.is_empty()
        || directory_id.chars().count() > 512
        || directory_id.chars().any(char::is_control)
        || directory_id.contains("..")
        || directory_id.starts_with('/')
        || directory_id.contains(':')
        || directory_id.contains('\\')
    {
        return Err(CommandError::invalid("项目目录必须是受控的相对目录标识"));
    }
    snapshot.validate()
}
