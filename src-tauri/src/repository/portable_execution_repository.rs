use super::{Database, portable_resource_publish_repository};
use crate::domain::{
    CommandError, ErrorCode,
    portable_execution::*,
    portable_import::PortableImportPlan,
    portable_preview::{fingerprint, metadata_fingerprint},
    portable_snapshot::PortableSnapshot,
    unix_millis,
};
use rusqlite::{Connection, OptionalExtension, params};
use uuid::Uuid;

impl Database {
    pub(crate) fn import_execution(
        &self,
        id: Uuid,
    ) -> Result<Option<PortableImportExecution>, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        read(&connection, id)
    }

    pub(crate) fn begin_import_execution(
        &self,
        record: &PortableImportExecution,
        local: &PortableSnapshot,
    ) -> Result<(), CommandError> {
        self.transaction(|transaction| begin_in_transaction(transaction, record, local))
    }

    pub(crate) fn verify_import_execution_baseline(
        &self,
        record: &PortableImportExecution,
        local: &PortableSnapshot,
    ) -> Result<(), CommandError> {
        self.transaction(|transaction| check_baseline(transaction, record, local))
    }

    pub(crate) fn import_execution_checkpoint(
        &self,
        id: Uuid,
        progress: usize,
    ) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            let record=read(transaction,id)?.ok_or_else(||CommandError::not_found("导入操作不存在"))?;
            check_parent(transaction,record.publication_id)?;
            transaction.execute("UPDATE operations SET status='running',phase=?2,progress_current=?3,error_code=NULL,updated_at=?4 WHERE operation_id=?1",params![id.to_string(),if progress==2 {"publishing"}else{"preparing"},progress,unix_millis()?])?;
            Ok(())
        })
    }

    pub(crate) fn finish_import_execution(
        &self,
        id: Uuid,
        status: &str,
        error: Option<&CommandError>,
    ) -> Result<(), CommandError> {
        if !matches!(
            status,
            "committed" | "cancelled" | "rolled_back" | "recovery_required"
        ) {
            return Err(CommandError::invalid("导入终态无效"));
        }
        self.transaction(|transaction| {
            let record=read(transaction,id)?.ok_or_else(||CommandError::not_found("导入操作不存在"))?;
            let publication=read_publication(transaction,&record)?;
            if status=="committed" && publication.as_ref().and_then(|value|value.metadata_receipt.as_ref()).is_none() {return Err(CommandError::conflict("导入尚无联合提交收据"));}
            if status!="committed" && publication.as_ref().is_some_and(|value|value.metadata_receipt.is_some()) {return Err(CommandError::conflict("导入已经提交"));}
            if matches!(status,"cancelled"|"rolled_back") && publication.as_ref().is_some_and(|value|!value.is_terminal) {return Err(CommandError::new(ErrorCode::RecoveryRequired,"导入文件仍需恢复"));}
            let code=error.map(|error|serde_json::to_value(&error.code)).transpose().map_err(|_|CommandError::internal("导入错误编码失败"))?.and_then(|value|value.as_str().map(str::to_owned));
            let terminal=status!="recovery_required";
            let now=unix_millis()?;
            transaction.execute("UPDATE operations SET status=?2,phase=?3,cancellable=?4,recovery_state=?5,error_code=?6,error_message=NULL,progress_current=CASE WHEN ?2='committed' THEN 3 ELSE progress_current END,updated_at=?7,completed_at=CASE WHEN ?8 THEN ?7 ELSE NULL END WHERE operation_id=?1",params![id.to_string(),status,if terminal{"completed"}else{"recovery_required"},!terminal,if terminal{"completed"}else{"required"},code,now,terminal])?;
            Ok(())
        })
    }

    pub(crate) fn import_execution_view(
        &self,
        id: Uuid,
    ) -> Result<PortableImportExecutionView, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let record =
            read(&connection, id)?.ok_or_else(|| CommandError::not_found("导入操作不存在"))?;
        let publication = read_publication(&connection, &record)?;
        let status = super::read_operation_status(&connection, id)?;
        Ok(PortableImportExecutionView {
            operation_id: id,
            remote_source: record.request.remote_source.clone(),
            archive_sha256: record.request.plan.archive_sha256.clone(),
            backup_id: record.backup_id,
            stage_id: record.stage_id,
            publication_id: record.publication_id,
            publication_started: publication.is_some(),
            needs_archive: publication.is_none()
                && !matches!(
                    status.status,
                    crate::domain::operation::OperationStatus::Cancelled
                        | crate::domain::operation::OperationStatus::RolledBack
                ),
            status,
            receipt: publication.and_then(|value| value.metadata_receipt),
        })
    }

    pub(crate) fn pending_import_executions(
        &self,
    ) -> Result<Vec<PortableImportExecutionView>, CommandError> {
        let id_list = {
            let connection = self
                .connection
                .lock()
                .map_err(|_| CommandError::internal("数据库锁不可用"))?;
            let mut statement=connection.prepare("SELECT operation_id FROM operations WHERE operation_kind='sync' AND owner_kind='app' AND json_extract(cursor_json,'$.action')='portable_import_execute' AND status IN ('accepted','running','cancel_requested','recovery_required') AND NOT EXISTS(SELECT 1 FROM operations parent WHERE parent.operation_kind='sync' AND parent.owner_kind='app' AND json_extract(parent.cursor_json,'$.action')='sync_bidirectional_execute' AND json_extract(parent.cursor_json,'$.plan.importExecution.request.operationId')=operations.operation_id) ORDER BY created_at,operation_id LIMIT 50")?;
            statement
                .query_map([], |row| row.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?
        };
        id_list
            .into_iter()
            .map(|id| {
                self.import_execution_view(
                    Uuid::parse_str(&id).map_err(|_| CommandError::internal("导入操作 ID 无效"))?,
                )
            })
            .collect()
    }

    pub(crate) fn recover_import_executions(&self) -> Result<usize, CommandError> {
        self.transaction(|transaction|Ok(transaction.execute("UPDATE operations SET status='recovery_required',phase='recovery_required',recovery_state='required',error_code='recovery_required',error_message=NULL,updated_at=?1 WHERE operation_kind='sync' AND owner_kind='app' AND json_extract(cursor_json,'$.action')='portable_import_execute' AND status IN ('accepted','running','cancel_requested')",[unix_millis()?])?))
    }
}

fn check_baseline(
    connection: &rusqlite::Transaction<'_>,
    record: &PortableImportExecution,
    local: &PortableSnapshot,
) -> Result<(), CommandError> {
    if fingerprint(local)? != record.request.plan.expected_local_snapshot_sha256
        || metadata_fingerprint(&Database::collect_portable_metadata_in_transaction(
            connection,
        )?)? != metadata_fingerprint(local)?
        || fingerprint(&Database::export_credential_inventory_in_transaction(
            connection,
        )?)? != record.credential_inventory_sha256
    {
        return Err(CommandError::new(
            ErrorCode::ExternalModified,
            "导入的本机配置或凭据基线已变化，请重新预览",
        ));
    }
    let plan = PortableImportPlan::build(
        &record.commit_request.incoming,
        local,
        &record.commit_request.selection_list,
    )?;
    super::portable_import_repository::check_credentials(
        connection,
        local,
        &plan,
        &record.commit_request.credential_owner_set,
    )
}

pub(super) fn check_parent(
    connection: &Connection,
    publication_id: Uuid,
) -> Result<(), CommandError> {
    let parent:Option<String>=connection.query_row("SELECT operation_id FROM operations WHERE operation_kind='sync' AND owner_kind='app' AND json_extract(cursor_json,'$.action')='portable_import_execute' AND json_extract(cursor_json,'$.publicationId')=?1",[publication_id.to_string()],|row|row.get(0)).optional()?;
    if let Some(id) = parent {
        let id = Uuid::parse_str(&id).map_err(|_| CommandError::internal("导入父操作身份无效"))?;
        read(connection, id)?.ok_or_else(|| CommandError::conflict("导入父操作丢失"))?;
        let cancelled:bool=connection.query_row("SELECT cancel_requested OR status IN ('cancelled','rolled_back') FROM operations WHERE operation_id=?1",[id.to_string()],|row|row.get(0))?;
        if cancelled {
            return Err(CommandError::new(
                ErrorCode::Cancelled,
                "完整导入已请求取消",
            ));
        }
    }
    Ok(())
}

pub(super) fn read(
    connection: &Connection,
    id: Uuid,
) -> Result<Option<PortableImportExecution>, CommandError> {
    let encoded: Option<(String, String, String)> = connection
        .query_row(
            "SELECT operation_kind,owner_kind,cursor_json FROM operations WHERE operation_id=?1",
            [id.to_string()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    let Some((kind, owner, encoded)) = encoded else {
        return Ok(None);
    };
    if kind != "sync" || owner != "app" {
        return Err(conflict());
    }
    if encoded.len() > 16 * 1024 * 1024 {
        return Err(CommandError::new(
            ErrorCode::BodyTooLarge,
            "导入持久计划超过预算",
        ));
    }
    let record: PortableImportExecution = serde_json::from_str(&encoded).map_err(|_| conflict())?;
    record.validate()?;
    if record.request.operation_id != id {
        return Err(conflict());
    }
    Ok(Some(record))
}

pub(super) fn read_publication(
    connection: &Connection,
    record: &PortableImportExecution,
) -> Result<Option<super::ResourcePublishRecord>, CommandError> {
    let exists: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM operations WHERE operation_id=?1)",
        [record.publication_id.to_string()],
        |row| row.get(0),
    )?;
    if !exists {
        return Ok(None);
    }
    let publication =
        portable_resource_publish_repository::read(connection, record.publication_id)?;
    if publication.plan.backup.operation_id != record.backup_id
        || publication.plan.stage.operation_id != record.stage_id
        || publication
            .metadata_intent
            .as_ref()
            .map(|intent| intent.request_sha256.as_str())
            != Some(record.commit_request.identity_sha256()?.as_str())
    {
        return Err(conflict());
    }
    Ok(Some(publication))
}
fn conflict() -> CommandError {
    CommandError::new(
        ErrorCode::OperationIdConflict,
        "导入操作 ID 已绑定其他输入或记录无效",
    )
}

/// 同一外层事务可同时登记双向父与本机导入子，避免留下未关联的执行任务。
pub(super) fn begin_in_transaction(
    transaction: &rusqlite::Transaction<'_>,
    record: &PortableImportExecution,
    local: &PortableSnapshot,
) -> Result<(), CommandError> {
    record.validate()?;
    let encoded = serde_json::to_string(record)
        .map_err(|_| CommandError::internal("导入执行计划编码失败"))?;
    if encoded.len() > 16 * 1024 * 1024 {
        return Err(CommandError::new(
            ErrorCode::BodyTooLarge,
            "导入执行计划超过 16 MiB",
        ));
    }

    if let Some(existing) = read(transaction, record.request.operation_id)? {
        if existing.identity_sha256 != record.identity_sha256 {
            return Err(conflict());
        }
        return Ok(());
    }
    let pending: bool = transaction.query_row("SELECT EXISTS(SELECT 1 FROM operations WHERE operation_kind='sync' AND owner_kind='app' AND json_extract(cursor_json,'$.action')='portable_import_execute' AND status IN ('accepted','running','cancel_requested','recovery_required'))", [], |row|row.get(0))?;
    if pending {
        return Err(CommandError::new(
            ErrorCode::RecoveryRequired,
            "请先继续或放弃已有完整导入",
        ));
    }
    if let Some(source) = &record.request.remote_source {
        super::sync_target_repository::ensure_idle_for_operation(
            transaction,
            source.download.source.target_id,
            record.request.operation_id,
        )?;
        let (target, revision) = super::sync_target_repository::read_record(
            transaction,
            source.download.source.target_id,
        )?
        .ok_or_else(|| CommandError::not_found("云端导入目标不存在"))?;
        if revision != source.download.source.expected_revision
            || !source.protocol.matches_config(&target.config)
        {
            return Err(CommandError::conflict(
                "云端导入目标已变化，请重新下载并预览",
            ));
        }
        super::snapshot_read_repository::verify_import_source(
            transaction,
            source,
            &record.request.plan.archive_sha256,
        )?;
    }
    check_baseline(transaction, record, local)?;
    let now = unix_millis()?;
    transaction.execute("INSERT INTO operations(operation_id,operation_kind,owner_kind,status,phase,cancellable,progress_current,progress_total,recovery_state,cursor_json,created_at,updated_at) VALUES(?1,'sync','app','running','preparing',1,0,3,'pending',?2,?3,?3)", params![record.request.operation_id.to_string(),encoded,now])?;
    Ok(())
}
