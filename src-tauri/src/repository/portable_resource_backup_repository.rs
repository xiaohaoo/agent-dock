use super::Database;
use crate::domain::{
    CommandError, ErrorCode,
    portable_preview::metadata_fingerprint,
    portable_resource_backup::{PortableResourceBackupFile, PortableResourceBackupPlan},
    unix_millis,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Cursor {
    action: String,
    request_sha256: String,
    identity_sha256: String,
    plan: PortableResourceBackupPlan,
}

impl Database {
    pub(crate) fn begin_portable_resource_backups(
        &self,
        candidate: &PortableResourceBackupPlan,
    ) -> Result<PortableResourceBackupPlan, CommandError> {
        candidate.validate()?;
        self.transaction(|transaction| {
            let exists: bool = transaction.query_row("SELECT EXISTS(SELECT 1 FROM operations WHERE operation_id=?1)", [candidate.operation_id.to_string()], |row| row.get(0))?;
            if exists {
                let plan = read(transaction, candidate.operation_id)?;
                if plan.request_sha256()? != candidate.request_sha256()? { return Err(CommandError::new(ErrorCode::OperationIdConflict, "资源恢复点操作 ID 已绑定其他输入")); }
                return Ok(plan);
            }
            require_baseline(transaction, candidate)?;
            let cursor = encode(candidate)?;
            let now = unix_millis()?;
            transaction.execute("INSERT INTO operations(operation_id,operation_kind,owner_kind,phase,status,cancellable,progress_current,progress_total,recovery_state,cursor_json,created_at,updated_at) VALUES(?1,'sync','app','preparing','running',1,0,?2,'pending',?3,?4,?4)", params![candidate.operation_id.to_string(),candidate.file_list.len(),cursor,now])?;
            Ok(candidate.clone())
        })
    }

    pub(crate) fn portable_resource_backup_plan(
        &self,
        operation_id: Uuid,
    ) -> Result<PortableResourceBackupPlan, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        read(&connection, operation_id)
    }

    pub(crate) fn portable_resource_backup_checkpoint(
        &self,
        operation_id: Uuid,
    ) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            let plan = read(transaction, operation_id)?;
            let (cancelled, status): (bool, String) = transaction.query_row(
                "SELECT cancel_requested,status FROM operations WHERE operation_id=?1",
                [operation_id.to_string()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            if cancelled || status == "cancelled" {
                return Err(CommandError::new(
                    ErrorCode::Cancelled,
                    "资源恢复点准备已取消",
                ));
            }
            require_baseline(transaction, &plan)
        })
    }

    pub(crate) fn seal_portable_resource_backup(
        &self,
        operation_id: Uuid,
        file: &PortableResourceBackupFile,
    ) -> Result<(), CommandError> {
        if file.envelope_sha256.is_none() {
            return Err(CommandError::invalid("资源恢复点封存需要密文摘要"));
        }
        self.transaction(|transaction| {
            let mut plan = read(transaction, operation_id)?;
            let previous = plan
                .file_list
                .iter_mut()
                .find(|entry| entry.backup_id == file.backup_id)
                .ok_or_else(|| CommandError::conflict("恢复点文件不属于操作"))?;
            let mut expected = file.clone();
            expected.envelope_sha256 = previous.envelope_sha256.clone();
            expected.envelope_size = previous.envelope_size;
            expected.is_ready = previous.is_ready;
            if *previous != expected || previous.envelope_sha256.is_some() || file.is_ready {
                return Err(CommandError::conflict(
                    "恢复点密文已封存或身份变化，不能重建",
                ));
            }
            *previous = file.clone();
            plan.validate()?;
            transaction.execute(
                "UPDATE operations SET cursor_json=?2,updated_at=?3 WHERE operation_id=?1",
                params![operation_id.to_string(), encode(&plan)?, unix_millis()?],
            )?;
            Ok(())
        })
    }

    pub(crate) fn commit_portable_resource_backup(
        &self,
        operation_id: Uuid,
        file: &PortableResourceBackupFile,
    ) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            let mut plan = read(transaction, operation_id)?;
            let previous = plan.file_list.iter_mut().find(|entry| entry.backup_id == file.backup_id).ok_or_else(|| CommandError::conflict("恢复点文件不属于操作"))?;
            if previous != file { return Err(CommandError::conflict("恢复点登记基线变化")); }
            let hash = file.envelope_sha256.as_ref().ok_or_else(|| CommandError::conflict("恢复点密文尚未封存"))?;
            let size = file.envelope_size.ok_or_else(|| CommandError::conflict("恢复点大小尚未封存"))?;
            let reference = serde_json::to_string(&file.keychain_ref).map_err(|_| CommandError::internal("恢复点引用编码失败"))?;
            let relative_path = format!("backups/encrypted/{}.adbk",file.backup_id);
            let now = unix_millis()?;
            transaction.execute("INSERT INTO backup_records(id,backup_type,operation_id,source_path_id,backup_path,content_hash,file_size,storage_format,envelope_version,key_wrap_mode,keychain_ref_json,verified_at,created_at) VALUES(?1,'operation_rollback',?2,?3,?4,?5,?6,'encrypted',1,'keychain',?7,?8,?8) ON CONFLICT(id) DO NOTHING",params![file.backup_id.to_string(),operation_id.to_string(),file.path_id()?,relative_path,hash,size,reference,now])?;
            let matches: bool = transaction.query_row("SELECT backup_type='operation_rollback' AND operation_id=?2 AND tool_id IS NULL AND source_path_id=?3 AND backup_path=?4 AND content_hash=?5 AND file_size=?6 AND storage_format='encrypted' AND envelope_version=1 AND key_wrap_mode='keychain' AND keychain_ref_json=?7 AND verified_at IS NOT NULL FROM backup_records WHERE id=?1",params![file.backup_id.to_string(),operation_id.to_string(),file.path_id()?,relative_path,hash,size,reference],|row|row.get(0))?;
            if !matches { return Err(CommandError::new(ErrorCode::BackupUnavailable,"资源恢复点索引与密文不一致")); }
            previous.is_ready = true;
            transaction.execute("UPDATE operations SET cursor_json=?2,progress_current=?3,updated_at=?4 WHERE operation_id=?1",params![operation_id.to_string(),encode(&plan)?,plan.file_list.iter().filter(|file|file.is_ready).count(),now])?;
            Ok(())
        })
    }

    pub(crate) fn finish_portable_resource_backups(
        &self,
        operation_id: Uuid,
        error: Option<&CommandError>,
    ) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            let plan = read(transaction, operation_id)?;
            let cancelled: bool = transaction.query_row("SELECT cancel_requested FROM operations WHERE operation_id=?1", [operation_id.to_string()], |row| row.get(0))?;
            let is_cancelled = cancelled || error.is_some_and(|error| matches!(error.code,ErrorCode::Cancelled));
            if error.is_none() && !is_cancelled && plan.file_list.iter().any(|file|!file.is_ready) { return Err(CommandError::conflict("资源恢复点尚未全部核验")); }
            let (status,phase,recovery) = if is_cancelled { ("cancelled","completed","completed") } else if error.is_some() { ("recovery_required","recovery_required","required") } else { ("running","waiting_user","pending") };
            let code = if is_cancelled { Some("cancelled".into()) } else { error.map(|error|serde_json::to_value(&error.code)).transpose().map_err(|_|CommandError::internal("错误编码失败"))?.and_then(|code|code.as_str().map(str::to_owned)) };
            transaction.execute("UPDATE operations SET status=?2,phase=?3,recovery_state=?4,cancellable=CASE WHEN ?2='cancelled' THEN 0 ELSE 1 END,error_code=?5,error_message=NULL,updated_at=?6,completed_at=CASE WHEN ?2='cancelled' THEN ?6 ELSE NULL END WHERE operation_id=?1",params![operation_id.to_string(),status,phase,recovery,code,unix_millis()?])?;
            Ok(is_cancelled)
        })
        .and_then(|cancelled| if cancelled { Err(CommandError::new(ErrorCode::Cancelled,"资源恢复点准备已取消")) } else { Ok(()) })
    }

    pub(crate) fn recover_portable_resource_backups(&self) -> Result<usize, CommandError> {
        self.transaction(|transaction| Ok(transaction.execute("UPDATE operations SET status='recovery_required',phase='recovery_required',recovery_state='required',error_code='backup_unavailable',error_message=NULL,updated_at=?1 WHERE operation_kind='sync' AND owner_kind='app' AND json_extract(cursor_json,'$.action')='portable_resource_backups' AND status IN ('accepted','running','cancel_requested')", [unix_millis()?])?))
    }
}

pub(super) fn read(
    connection: &Connection,
    operation_id: Uuid,
) -> Result<PortableResourceBackupPlan, CommandError> {
    let encoded: String = connection.query_row("SELECT cursor_json FROM operations WHERE operation_id=?1 AND operation_kind='sync' AND owner_kind='app' AND json_extract(cursor_json,'$.action')='portable_resource_backups'",[operation_id.to_string()],|row|row.get(0)).optional()?.ok_or_else(||CommandError::new(ErrorCode::OperationIdConflict,"资源恢复点操作不存在或 ID 已被占用"))?;
    if encoded.len() > 16 * 1024 * 1024 {
        return Err(CommandError::invalid("资源恢复点计划超出预算"));
    }
    let cursor: Cursor = serde_json::from_str(&encoded)
        .map_err(|_| CommandError::invalid("资源恢复点持久计划无效"))?;
    cursor.plan.validate()?;
    if cursor.action != "portable_resource_backups"
        || cursor.plan.operation_id != operation_id
        || cursor.plan.request_sha256()? != cursor.request_sha256
        || cursor.plan.identity_sha256()? != cursor.identity_sha256
    {
        return Err(CommandError::conflict("资源恢复点计划身份或摘要变化"));
    }
    Ok(cursor.plan)
}
fn encode(plan: &PortableResourceBackupPlan) -> Result<String, CommandError> {
    let encoded = serde_json::to_string(&Cursor {
        action: "portable_resource_backups".into(),
        request_sha256: plan.request_sha256()?,
        identity_sha256: plan.identity_sha256()?,
        plan: plan.clone(),
    })
    .map_err(|_| CommandError::internal("资源恢复点计划编码失败"))?;
    if encoded.len() > 16 * 1024 * 1024 {
        return Err(CommandError::invalid("资源恢复点计划超出预算"));
    }
    Ok(encoded)
}
fn require_baseline(
    connection: &Connection,
    plan: &PortableResourceBackupPlan,
) -> Result<(), CommandError> {
    if metadata_fingerprint(&Database::collect_portable_metadata_in_transaction(
        connection,
    )?)? != plan.source_metadata_sha256
    {
        return Err(CommandError::new(
            ErrorCode::ExternalModified,
            "资源恢复点源元数据已变化",
        ));
    }
    Ok(())
}
