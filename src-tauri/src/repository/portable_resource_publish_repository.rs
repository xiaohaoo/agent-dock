use super::Database;
use crate::domain::{
    CommandError, ErrorCode,
    portable_commit::{
        PortableMetadataCommitIntent, PortableMetadataCommitReceipt, PortableMetadataCommitRequest,
    },
    portable_import::PortableImportPlan,
    portable_preview::{fingerprint, metadata_fingerprint},
    portable_resource_publish::{PortableResourcePublishPlan, ResourcePublishDirection},
    portable_snapshot::PortableSnapshot,
    unix_millis,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ResourcePublishRecord {
    action: String,
    identity_sha256: String,
    pub plan: PortableResourcePublishPlan,
    pub direction: ResourcePublishDirection,
    pub was_cancelled: bool,
    pub is_terminal: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata_intent: Option<PortableMetadataCommitIntent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata_receipt: Option<PortableMetadataCommitReceipt>,
}

impl Database {
    pub(crate) fn begin_portable_resource_publish(
        &self,
        candidate: &PortableResourcePublishPlan,
    ) -> Result<ResourcePublishRecord, CommandError> {
        self.begin_resource_publication(candidate, None)
    }

    pub(crate) fn begin_portable_metadata_import(
        &self,
        candidate: &PortableResourcePublishPlan,
        intent: &PortableMetadataCommitIntent,
        local: &PortableSnapshot,
    ) -> Result<ResourcePublishRecord, CommandError> {
        intent.verify_source(local, candidate)?;
        self.begin_resource_publication(candidate, Some((intent, local)))
    }

    fn begin_resource_publication(
        &self,
        candidate: &PortableResourcePublishPlan,
        metadata: Option<(&PortableMetadataCommitIntent, &PortableSnapshot)>,
    ) -> Result<ResourcePublishRecord, CommandError> {
        candidate.validate()?;
        self.transaction(|transaction| {
            let exists:bool=transaction.query_row("SELECT EXISTS(SELECT 1 FROM operations WHERE operation_id=?1)",[candidate.operation_id.to_string()],|row|row.get(0))?;
            if exists { return Err(CommandError::new(ErrorCode::OperationIdConflict,"资源发布操作已存在，请使用恢复入口")); }
            require_no_resource_publication(transaction)?;
            super::portable_execution_repository::check_parent(transaction, candidate.operation_id)?;
            require_forward_baseline(transaction,candidate)?;
            if let Some((intent,local))=metadata {
                intent.verify_source(local,candidate)?;
                let plan=PortableImportPlan::build(&intent.request.incoming,local,&intent.request.selection_list)?;
                super::portable_import_repository::check_credentials(transaction,local,&plan,&intent.request.credential_owner_set)?;
            }
            let backup = super::portable_resource_backup_repository::read(transaction, candidate.backup.operation_id)?;
            let stage = super::portable_resource_stage_repository::read(transaction, candidate.stage.operation_id)?;
            if fingerprint(&backup)? != fingerprint(&candidate.backup)? || fingerprint(&stage)? != fingerprint(&candidate.stage)? {
                return Err(CommandError::conflict("发布来源与持久化准备计划不一致"));
            }
            let pending:bool=transaction.query_row("SELECT EXISTS(SELECT 1 FROM operations WHERE operation_kind IN ('skill_install','skill_sync','config_publish') AND status IN ('accepted','running','cancel_requested','recovery_required')) OR EXISTS(SELECT 1 FROM pending_operations) OR EXISTS(SELECT 1 FROM credential_pending_operations)",[],|row|row.get(0))?;
            if pending { return Err(CommandError::new(ErrorCode::RecoveryRequired,"存在其他待完成配置操作，请先恢复")); }
            for id in [candidate.backup.operation_id,candidate.stage.operation_id] {
                let cancelled:bool=transaction.query_row("SELECT cancel_requested OR status='cancelled' FROM operations WHERE operation_id=?1",[id.to_string()],|row|row.get(0))?;
                if cancelled { return Err(CommandError::new(ErrorCode::Cancelled,"资源准备已取消，不能发布")); }
                transaction.execute("UPDATE operations SET cancellable=0,updated_at=?2 WHERE operation_id=?1",params![id.to_string(),unix_millis()?])?;
            }
            let identity_sha256=if let Some((intent,_))=metadata {fingerprint(&(candidate,intent))?}else{candidate.identity_sha256()?};
            let record=ResourcePublishRecord {action:"portable_resource_publish".into(),identity_sha256,plan:candidate.clone(),direction:ResourcePublishDirection::Forward,was_cancelled:false,is_terminal:false,metadata_intent:metadata.map(|(intent,_)|intent.clone()),metadata_receipt:None};
            let encoded=encode(&record)?;
            // 收据只有固定长度 UUID/摘要、计数和 UTC 整数，预留 1 KiB，避免资源发布后才超限。
            if metadata.is_some() && encoded.len()>16*1024*1024-1024 {return Err(CommandError::new(ErrorCode::BodyTooLarge,"导入计划未留出最终收据空间"));}
            let now=unix_millis()?;
            transaction.execute("INSERT INTO operations(operation_id,operation_kind,owner_kind,phase,status,cancellable,progress_current,progress_total,recovery_state,cursor_json,created_at,updated_at) VALUES(?1,'sync','app','publishing','running',1,0,?2,'pending',?3,?4,?4)",params![candidate.operation_id.to_string(),candidate.step_count(),encoded,now])?;
            Ok(record)
        })
    }

    pub(crate) fn portable_resource_publish_record(
        &self,
        operation_id: Uuid,
    ) -> Result<ResourcePublishRecord, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        read(&connection, operation_id)
    }

    pub(crate) fn portable_metadata_import_replay(
        &self,
        operation_id: Uuid,
        backup_id: Uuid,
        stage_id: Uuid,
        request: &PortableMetadataCommitRequest,
    ) -> Result<bool, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let exists: bool = connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM operations WHERE operation_id=?1)",
            [operation_id.to_string()],
            |row| row.get(0),
        )?;
        if !exists {
            return Ok(false);
        }
        let record = read(&connection, operation_id)?;
        if record.plan.backup.operation_id != backup_id
            || record.plan.stage.operation_id != stage_id
            || record
                .metadata_intent
                .as_ref()
                .map(|intent| intent.request_sha256.as_str())
                != Some(request.identity_sha256()?.as_str())
        {
            return Err(CommandError::new(
                ErrorCode::OperationIdConflict,
                "同一导入操作 ID 已绑定不同资源、选择或授权",
            ));
        }
        Ok(true)
    }

    /// 资源已在全部目标锁内完成核验；业务行和收据只在同一外层事务提交。
    pub(crate) fn commit_portable_resource_import(
        &self,
        operation_id: Uuid,
        local: &PortableSnapshot,
    ) -> Result<PortableMetadataCommitReceipt, CommandError> {
        self.transaction(|transaction| {
            let mut record=read(transaction,operation_id)?;
            if let Some(receipt)=&record.metadata_receipt {return Ok(receipt.clone());}
            if record.is_terminal || record.direction!=ResourcePublishDirection::Forward {
                return Err(CommandError::conflict("导入已回滚或正在回滚，不能提交元数据"));
            }
            let cancelled:bool=transaction.query_row("SELECT cancel_requested FROM operations WHERE operation_id=?1",[operation_id.to_string()],|row|row.get(0))?;
            if cancelled {return Err(CommandError::new(ErrorCode::Cancelled,"联合提交前收到取消"));}
            super::portable_execution_repository::check_parent(transaction, operation_id)?;
            require_forward_baseline(transaction,&record.plan)?;
            let intent=record.metadata_intent.as_ref().ok_or_else(||CommandError::conflict("资源操作没有事先登记元数据提交意图"))?;
            intent.verify_source(local,&record.plan)?;
            let applied=Self::apply_portable_metadata_in_transaction(transaction,local,&intent.request.incoming,&intent.request.selection_list,&intent.request.credential_owner_set,&record.plan.stage.credential_inventory_sha256)?;
            if applied.target_metadata_sha256!=intent.target_metadata_sha256 || applied.object_count!=intent.object_count {
                return Err(CommandError::new(ErrorCode::DatabaseCommitFailed,"联合提交结果与冻结意图不一致"));
            }
            let now=unix_millis()?;
            let receipt=PortableMetadataCommitReceipt{operation_id,request_sha256:intent.request_sha256.clone(),target_metadata_sha256:applied.target_metadata_sha256,object_count:applied.object_count,committed_at:now};
            record.metadata_receipt=Some(receipt.clone());
            record.is_terminal=true;
            transaction.execute("UPDATE operations SET cursor_json=?2,status='committed',phase='completed',recovery_state='completed',cancellable=0,error_code=NULL,error_message=NULL,completed_at=?3,updated_at=?3 WHERE operation_id=?1",params![operation_id.to_string(),encode(&record)?,now])?;
            for child in [record.plan.backup.operation_id,record.plan.stage.operation_id] {
                transaction.execute("UPDATE operations SET status='completed',phase='completed',recovery_state='completed',cancellable=0,error_code=NULL,error_message=NULL,completed_at=?2,updated_at=?2 WHERE operation_id=?1",params![child.to_string(),now])?;
            }
            Ok(receipt)
        })
    }

    pub(crate) fn resource_publish_checkpoint(
        &self,
        operation_id: Uuid,
    ) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            let record = read(transaction, operation_id)?;
            if record.is_terminal {
                return Err(CommandError::conflict("资源发布操作已结束"));
            }
            if record.direction == ResourcePublishDirection::Forward {
                super::portable_execution_repository::check_parent(transaction, operation_id)?;
                let cancelled: bool = transaction.query_row(
                    "SELECT cancel_requested FROM operations WHERE operation_id=?1",
                    [operation_id.to_string()],
                    |row| row.get(0),
                )?;
                if cancelled {
                    return Err(CommandError::new(
                        ErrorCode::Cancelled,
                        "资源发布已请求取消",
                    ));
                }
                require_forward_baseline(transaction, &record.plan)?;
            }
            Ok(())
        })
    }

    pub(crate) fn mark_resource_publish_progress(
        &self,
        operation_id: Uuid,
        progress: usize,
    ) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            let record = read(transaction, operation_id)?;
            if record.is_terminal || progress > record.plan.step_count() {
                return Err(CommandError::conflict("资源发布进度无效"));
            }
            transaction.execute(
                "UPDATE operations SET progress_current=?2,updated_at=?3 WHERE operation_id=?1",
                params![operation_id.to_string(), progress, unix_millis()?],
            )?;
            Ok(())
        })
    }

    pub(crate) fn request_resource_rollback(
        &self,
        operation_id: Uuid,
        was_cancelled: bool,
    ) -> Result<ResourcePublishRecord, CommandError> {
        self.transaction(|transaction| {
            let mut record=read(transaction,operation_id)?;
            if record.metadata_receipt.is_some() {return Err(CommandError::conflict("导入元数据已提交，不能只回滚资源文件"));}
            if record.is_terminal {return Ok(record);}
            record.direction=ResourcePublishDirection::Rollback;
            record.was_cancelled|=was_cancelled;
            transaction.execute("UPDATE operations SET cursor_json=?2,status='running',phase='rolling_back',cancellable=0,progress_current=0,recovery_state='pending',updated_at=?3 WHERE operation_id=?1",params![operation_id.to_string(),encode(&record)?,unix_millis()?])?;
            Ok(record)
        })
    }

    pub(crate) fn finish_resource_publication(
        &self,
        operation_id: Uuid,
        error: Option<&CommandError>,
    ) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            let mut record=read(transaction,operation_id)?;
            if record.is_terminal {return Ok(());}
            if error.is_none() && record.direction==ResourcePublishDirection::Forward && record.metadata_intent.is_some() {return Err(CommandError::conflict("此导入必须联合提交元数据和收据"));}
            let (status,phase,recovery,cancellable)=if error.is_some(){("recovery_required","recovery_required","required",record.direction==ResourcePublishDirection::Forward)}else if record.direction==ResourcePublishDirection::Forward {
                let cancelled:bool=transaction.query_row("SELECT cancel_requested FROM operations WHERE operation_id=?1",[operation_id.to_string()],|row|row.get(0))?;
                if cancelled { return Err(CommandError::new(ErrorCode::Cancelled,"资源发布最终确认前收到取消")); }
                require_forward_baseline(transaction,&record.plan)?;
                ("running","files_published","pending",true)
            }else{
                record.is_terminal=true;
                (if record.was_cancelled{"cancelled"}else{"rolled_back"},"completed","completed",false)
            };
            let code=error.map(|error|serde_json::to_value(&error.code)).transpose().map_err(|_|CommandError::internal("发布错误编码失败"))?.and_then(|code|code.as_str().map(str::to_owned));
            transaction.execute("UPDATE operations SET cursor_json=?2,status=?3,phase=?4,recovery_state=?5,cancellable=?6,error_code=?7,error_message=NULL,updated_at=?8,completed_at=CASE WHEN ?9 THEN ?8 ELSE NULL END WHERE operation_id=?1",params![operation_id.to_string(),encode(&record)?,status,phase,recovery,cancellable,code,unix_millis()?,record.is_terminal])?;
            Ok(())
        })
    }

    pub(crate) fn recover_portable_resource_publications(&self) -> Result<usize, CommandError> {
        self.transaction(|transaction|Ok(transaction.execute("UPDATE operations SET status='recovery_required',phase='recovery_required',recovery_state='required',error_code='recovery_required',error_message=NULL,updated_at=?1 WHERE operation_kind='sync' AND owner_kind='app' AND json_extract(cursor_json,'$.action')='portable_resource_publish' AND status IN ('accepted','running','cancel_requested')",[unix_millis()?])?))
    }
}

pub(super) fn require_no_resource_publication(connection: &Connection) -> Result<(), CommandError> {
    let pending:bool=connection.query_row("SELECT EXISTS(SELECT 1 FROM operations WHERE ((operation_kind='sync' AND owner_kind='app' AND json_extract(cursor_json,'$.action')='portable_resource_publish') OR (operation_kind='skill_sync' AND json_extract(cursor_json,'$.action')='skill_native_sync')) AND status IN ('accepted','running','cancel_requested','recovery_required'))",[],|row|row.get(0))?;
    if pending {
        Err(CommandError::new(
            ErrorCode::RecoveryRequired,
            "资源导入或 Skills 原生同步尚未提交或回滚，请先恢复，不能修改或扫描 Skills",
        ))
    } else {
        Ok(())
    }
}

fn require_forward_baseline(
    connection: &Connection,
    plan: &PortableResourcePublishPlan,
) -> Result<(), CommandError> {
    require_backup_index(connection, plan)?;
    if metadata_fingerprint(&Database::collect_portable_metadata_in_transaction(
        connection,
    )?)? != plan.stage.source_metadata_sha256
        || fingerprint(&Database::export_credential_inventory_in_transaction(
            connection,
        )?)? != plan.stage.credential_inventory_sha256
    {
        return Err(CommandError::new(
            ErrorCode::ExternalModified,
            "资源发布的本机元数据或凭据关联已变化",
        ));
    }
    Ok(())
}
fn require_backup_index(
    connection: &Connection,
    plan: &PortableResourcePublishPlan,
) -> Result<(), CommandError> {
    for file in &plan.backup.file_list {
        let reference = serde_json::to_string(&file.keychain_ref)
            .map_err(|_| CommandError::internal("恢复点引用编码失败"))?;
        let matches:bool=connection.query_row("SELECT backup_type='operation_rollback' AND operation_id=?2 AND tool_id IS NULL AND source_path_id=?3 AND backup_path=?4 AND content_hash=?5 AND file_size=?6 AND storage_format='encrypted' AND envelope_version=1 AND key_wrap_mode='keychain' AND keychain_ref_json=?7 AND verified_at IS NOT NULL FROM backup_records WHERE id=?1",params![file.backup_id.to_string(),plan.backup.operation_id.to_string(),file.path_id()?,format!("backups/encrypted/{}.adbk",file.backup_id),file.envelope_sha256,file.envelope_size,reference],|row|row.get(0)).optional()?.unwrap_or(false);
        if !matches {
            return Err(CommandError::new(
                ErrorCode::BackupUnavailable,
                "资源恢复点登记缺失或身份不一致",
            ));
        }
    }
    Ok(())
}
pub(super) fn read(
    connection: &Connection,
    id: Uuid,
) -> Result<ResourcePublishRecord, CommandError> {
    let (encoded,status):(String,String)=connection.query_row("SELECT cursor_json,status FROM operations WHERE operation_id=?1 AND operation_kind='sync' AND owner_kind='app' AND json_extract(cursor_json,'$.action')='portable_resource_publish'",[id.to_string()],|row|Ok((row.get(0)?,row.get(1)?))).optional()?.ok_or_else(||CommandError::new(ErrorCode::OperationIdConflict,"资源发布操作不存在或 ID 已被占用"))?;
    if encoded.len() > 16 * 1024 * 1024 {
        return Err(CommandError::invalid("资源发布计划超出预算"));
    }
    let record: ResourcePublishRecord = serde_json::from_str(&encoded)
        .map_err(|_| CommandError::invalid("资源发布持久化计划无效"))?;
    record.plan.validate()?;
    let identity = if let Some(intent) = &record.metadata_intent {
        intent.validate()?;
        fingerprint(&(&record.plan, intent))?
    } else {
        record.plan.identity_sha256()?
    };
    if let Some(receipt) = &record.metadata_receipt {
        let intent = record
            .metadata_intent
            .as_ref()
            .ok_or_else(|| CommandError::conflict("导入收据缺少提交意图"))?;
        if !record.is_terminal
            || record.direction != ResourcePublishDirection::Forward
            || record.was_cancelled
            || status != "committed"
            || receipt.operation_id != id
            || receipt.request_sha256 != intent.request_sha256
            || receipt.target_metadata_sha256 != intent.target_metadata_sha256
            || receipt.object_count != intent.object_count
            || receipt.committed_at < 0
        {
            return Err(CommandError::conflict("导入收据与持久状态不一致"));
        }
    } else if (record.is_terminal && record.direction != ResourcePublishDirection::Rollback)
        || status == "committed"
    {
        return Err(CommandError::conflict("导入终态缺少联合提交收据"));
    }
    if record.action != "portable_resource_publish"
        || record.plan.operation_id != id
        || identity != record.identity_sha256
    {
        return Err(CommandError::conflict("资源发布计划身份或状态变化"));
    }
    Ok(record)
}
fn encode(record: &ResourcePublishRecord) -> Result<String, CommandError> {
    let encoded = serde_json::to_string(record)
        .map_err(|_| CommandError::internal("资源发布计划编码失败"))?;
    if encoded.len() > 16 * 1024 * 1024 {
        return Err(CommandError::invalid("资源发布计划超出预算"));
    }
    Ok(encoded)
}
