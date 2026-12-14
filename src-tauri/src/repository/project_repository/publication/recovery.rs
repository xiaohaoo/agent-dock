use super::{PublicationIntent, completion::indexed_file_restore_points, read_intent};
use crate::{
    domain::{CommandError, ErrorCode, backup::ToolRestorePointPlan, unix_millis},
    repository::{Database, ProjectApplyPlan, ProjectPublicationFile},
};
use rusqlite::{Transaction, params};

impl Database {
    /// 续交只读核验期间允许通用API登记取消，不改变原恢复方向或授权发布。
    pub(crate) fn enable_project_publication_review_cancel(
        &self,
        plan: &ProjectApplyPlan,
        file_list: &[ProjectPublicationFile],
    ) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            verify_resume_intent(transaction, plan, file_list)?;
            transaction.execute(
                "UPDATE operations SET cancellable=1,updated_at=?2 WHERE operation_id=?1",
                params![plan.operation_id().to_string(), unix_millis()?],
            )?;
            Ok(())
        })
    }

    /// 只返回已封存、逐字段核对过索引的恢复点，不把分类阶段当成文件发布证据。
    pub(crate) fn project_publication_restore_points(
        &self,
        plan: &ProjectApplyPlan,
        file_list: &[ProjectPublicationFile],
    ) -> Result<Vec<Vec<ToolRestorePointPlan>>, CommandError> {
        self.transaction(|transaction| {
            let (stored, _) = read_intent(transaction, plan.operation_id())?;
            if super::request_hash(&stored)?
                != super::request_hash(&PublicationIntent::from_plan(plan, file_list)?)?
            {
                return Err(CommandError::conflict("项目恢复点与原发布意图不同"));
            }
            file_list
                .iter()
                .map(|file| {
                    let (first, mut point_list) =
                        indexed_file_restore_points(transaction, plan, file)?;
                    if let Some(first) = first.filter(|first| {
                        !point_list
                            .iter()
                            .any(|point| point.backup_id == first.backup_id)
                    }) {
                        point_list.push(first);
                    }
                    Ok(point_list)
                })
                .collect()
        })
    }

    /// 只有专用后端恢复核验可以重新授权；通用阶段切换仍拒绝直接离开待恢复状态。
    pub(crate) fn resume_project_publication(
        &self,
        plan: &ProjectApplyPlan,
        file_list: &[ProjectPublicationFile],
        actual_hash_list: &[String],
        actual_exists_list: &[bool],
        verify: impl Fn(&Transaction<'_>) -> Result<(), CommandError>,
    ) -> Result<(), CommandError> {
        if actual_hash_list.len() != file_list.len() || actual_exists_list.len() != file_list.len()
        {
            return Err(CommandError::conflict("项目恢复实际文件集合不完整"));
        }
        self.transaction(|transaction| {
            verify_resume_intent(transaction, plan, file_list)?;
            super::revalidate_prepared_plan(transaction, plan)?;
            verify(transaction)?;
            for ((file, actual_hash), actual_exists) in file_list
                .iter()
                .zip(actual_hash_list)
                .zip(actual_exists_list)
            {
                indexed_file_restore_points(transaction, plan, file)?;
                let phase = if (!file.after_exists && !*actual_exists)
                    || (*actual_exists && *actual_hash == file.after_hash)
                {
                    "published"
                } else if *actual_hash == file.before_hash {
                    "planned"
                } else {
                    return Err(CommandError::new(
                        ErrorCode::ExternalModified,
                        "项目恢复目标不是原文件或原发布结果",
                    ));
                };
                let changed = transaction.execute(
                    "UPDATE pending_operation_files SET phase=?3 WHERE operation_id=?1 AND file_path=?2 AND phase IN ('planned','staged','published','recovery_required')",
                    params![plan.operation_id().to_string(), file.file_path, phase],
                )?;
                if changed != 1 { return Err(CommandError::conflict("项目恢复逐文件阶段变化")); }
            }
            let now = unix_millis()?;
            transaction.execute(
                "UPDATE pending_operations SET phase='publishing',recovery_action='forward',updated_at=?2 WHERE operation_id=?1",
                params![plan.operation_id().to_string(),now],
            )?;
            transaction.execute(
                "UPDATE operations SET phase='publishing',status='running',recovery_state='pending',cancellable=0,error_code=NULL,error_message=NULL,completed_at=NULL,updated_at=?2 WHERE operation_id=?1",
                params![plan.operation_id().to_string(),now],
            )?;
            verify(transaction)
        })
    }
}

fn verify_resume_intent(
    transaction: &Transaction<'_>,
    plan: &ProjectApplyPlan,
    file_list: &[ProjectPublicationFile],
) -> Result<(), CommandError> {
    let (stored, operation) = read_intent(transaction, plan.operation_id())?;
    let expected = PublicationIntent::from_plan(plan, file_list)?;
    let allowed: bool = transaction.query_row(
        "SELECT json_extract(o.cursor_json,'$.projectResumeContract') IS 1 AND json_extract(o.cursor_json,'$.configRecoveryDirection') IS 'publish' AND o.cancel_requested=0 AND o.status='recovery_required' AND o.phase='recovery_required' AND p.phase='recovery_required' FROM operations o JOIN pending_operations p USING(operation_id) WHERE o.operation_id=?1",
        [plan.operation_id().to_string()], |row| row.get(0),
    )?;
    if !allowed
        || super::request_hash(&stored)? != super::request_hash(&expected)?
        || !matches!(
            operation.status,
            crate::domain::operation::OperationStatus::RecoveryRequired
        )
    {
        return Err(CommandError::new(
            ErrorCode::RecoveryRequired,
            "原项目操作不允许续交，请保留现场并明确回滚",
        ));
    }
    Ok(())
}
