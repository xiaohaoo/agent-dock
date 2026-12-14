use super::{
    Database,
    portable_export_repository::read_export_review,
    remote_publication_repository::{new_publication_cursor, read_journal},
    snapshot_read_repository::read_snapshot_review,
    sync_target_repository::{ensure_idle, read_record},
};
use crate::domain::{
    CommandError, ErrorCode,
    portable_preview::fingerprint,
    remote_index::{PublicationJournal, RemoteHead, RemotePublicationPlan},
    snapshot_read::SnapshotReadKind,
    snapshot_upload::*,
    unix_millis,
};
use rusqlite::{OptionalExtension, params};
use uuid::Uuid;

impl Database {
    pub(crate) fn snapshot_upload_begin(
        &self,
        request: &SnapshotUploadRequest,
        kind: SnapshotReadKind,
    ) -> Result<Option<RemoteHead>, CommandError> {
        request.validate()?;
        self.transaction(|transaction| {
            let id=request.remote.source.operation_id;
            let exists:bool=transaction.query_row("SELECT EXISTS(SELECT 1 FROM operations WHERE operation_id=?1)",[id.to_string()],|row|row.get(0))?;
            if exists {return Err(CommandError::new(ErrorCode::OperationIdConflict,"上传操作 ID 已存在，请查询原操作状态"));}
            ensure_idle(transaction,request.remote.source.target_id)?;
            let (record,revision)=read_record(transaction,request.remote.source.target_id)?.ok_or_else(||CommandError::not_found("上传目标不存在"))?;
            if revision!=request.remote.source.expected_revision || !kind.matches_config(&record.config) {return Err(CommandError::conflict("上传目标或协议已变化"));}
            let remote=read_snapshot_review(transaction,&request.remote,false,kind)?;
            let export=read_export_review(transaction,request.export_review_operation_id)?;
            if export.content_sha256!=request.expected_content_sha256 {return Err(CommandError::conflict("本机导出审查摘要不匹配"));}
            let cursor=serde_json::json!({"action":kind.upload_prepare_action(),"uploadRequest":request,"uploadRequestSha256":fingerprint(request)?});
            let now=unix_millis()?;
            transaction.execute("INSERT INTO operations(operation_id,operation_kind,owner_kind,owner_id,phase,status,progress_current,progress_total,cancellable,cursor_json,created_at,updated_at) VALUES(?1,'sync','sync',?2,'preparing','running',0,3,1,?3,?4,?4)",params![id.to_string(),request.remote.source.target_id.to_string(),cursor.to_string(),now])?;
            Ok(remote.head)
        })
    }

    pub(crate) fn snapshot_upload_promote(
        &self,
        request: &SnapshotUploadRequest,
        kind: SnapshotReadKind,
        plan: &RemotePublicationPlan,
    ) -> Result<PublicationJournal, CommandError> {
        request.validate()?;
        plan.validate()?;
        self.transaction(|transaction| {
            let row:Option<(String,bool)>=transaction.query_row("SELECT cursor_json,cancel_requested FROM operations WHERE operation_id=?1 AND owner_kind='sync' AND owner_id=?2 AND status IN ('running','cancel_requested') AND json_extract(cursor_json,'$.action')=?3",params![request.remote.source.operation_id.to_string(),request.remote.source.target_id.to_string(),kind.upload_prepare_action()],|row|Ok((row.get(0)?,row.get(1)?))).optional()?;
            let (json,cancelled)=row.ok_or_else(||CommandError::conflict("上传准备已结束或不匹配"))?;
            if cancelled {return Err(CommandError::new(ErrorCode::Cancelled,"上传已在发布计划登记前取消"));}
            let stored:serde_json::Value=serde_json::from_str(&json).map_err(|_|CommandError::internal("上传准备记录无法读取"))?;
            if stored["uploadRequestSha256"].as_str()!=Some(fingerprint(request)?.as_str()) || stored["uploadRequest"]!=serde_json::to_value(request).map_err(|_|CommandError::internal("上传参数编码失败"))? {return Err(CommandError::conflict("上传授权已变化"));}
            let remote=read_snapshot_review(transaction,&request.remote,false,kind)?;
            let export=read_export_review(transaction,request.export_review_operation_id)?;
            let (_,revision)=read_record(transaction,request.remote.source.target_id)?.ok_or_else(||CommandError::not_found("上传目标不存在"))?;
            if plan.operation_id!=request.remote.source.operation_id || plan.target_id!=request.remote.source.target_id || plan.target_revision!=request.remote.source.expected_revision || revision!=plan.target_revision || plan.base!=remote.head || export.content_sha256!=request.expected_content_sha256 {return Err(CommandError::conflict("上传计划与审查、目标或内容不一致"));}
            let (journal,mut cursor)=new_publication_cursor(plan, kind)?;
            cursor["uploadRequest"]=stored["uploadRequest"].clone();cursor["uploadRequestSha256"]=stored["uploadRequestSha256"].clone();
            transaction.execute("UPDATE operations SET status='accepted',phase='preparing',remote_manifest_hash=?2,cursor_json=?3,revision=revision+1,updated_at=?4 WHERE operation_id=?1",params![plan.operation_id.to_string(),plan.next.manifest_sha256,cursor.to_string(),unix_millis()?])?;
            Ok(journal)
        })
    }

    pub(crate) fn snapshot_upload_prepare_failed(
        &self,
        id: Uuid,
        error: &CommandError,
    ) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            transaction.execute("UPDATE operations SET status=CASE WHEN cancel_requested=1 OR ?2='cancelled' THEN 'cancelled' ELSE 'failed' END,phase='failed',cancellable=0,recovery_state='none',error_code=CASE WHEN cancel_requested=1 THEN 'cancelled' ELSE ?2 END,completed_at=?3,updated_at=?3 WHERE operation_id=?1 AND json_extract(cursor_json,'$.action') IN ('webdav_upload_prepare','s3_upload_prepare') AND status IN ('running','cancel_requested')",params![id.to_string(),serde_json::to_value(&error.code).map_err(|_|CommandError::internal("上传错误编码失败"))?.as_str(),unix_millis()?])?;Ok(())
        })
    }

    pub(crate) fn snapshot_upload_request(
        &self,
        id: Uuid,
        kind: SnapshotReadKind,
    ) -> Result<SnapshotUploadRequest, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let row:Option<(String,String,String)>=connection.query_row("SELECT json_extract(cursor_json,'$.uploadRequest'),json_extract(cursor_json,'$.uploadRequestSha256'),owner_id FROM operations WHERE operation_id=?1 AND operation_kind='sync' AND owner_kind='sync' AND json_extract(cursor_json,'$.action') IN (?2,?3) AND json_type(cursor_json,'$.uploadRequest')='object'",params![id.to_string(),kind.upload_prepare_action(),kind.publish_action()],|row|Ok((row.get(0)?,row.get(1)?,row.get(2)?))).optional()?;
        let (json, hash, owner) =
            row.ok_or_else(|| CommandError::not_found("产品上传操作不存在"))?;
        if json.len() > 16 * 1024 {
            return Err(CommandError::conflict("上传请求记录超过大小上限"));
        }
        let request: SnapshotUploadRequest = serde_json::from_str(&json)
            .map_err(|_| CommandError::conflict("上传请求记录无法读取"))?;
        request.validate()?;
        if fingerprint(&request)? != hash
            || request.remote.source.operation_id != id
            || owner != request.remote.source.target_id.to_string()
        {
            return Err(CommandError::conflict("上传请求记录身份或摘要不匹配"));
        }
        Ok(request)
    }

    pub(crate) fn snapshot_upload_view(
        &self,
        id: Uuid,
        kind: SnapshotReadKind,
    ) -> Result<SnapshotUploadView, CommandError> {
        let request = self.snapshot_upload_request(id, kind)?;
        let publication = {
            let connection = self
                .connection
                .lock()
                .map_err(|_| CommandError::internal("数据库锁不可用"))?;
            let action: String = connection.query_row(
                "SELECT json_extract(cursor_json,'$.action') FROM operations WHERE operation_id=?1",
                [id.to_string()],
                |row| row.get(0),
            )?;
            if action == kind.publish_action() {
                Some(read_journal(&connection, id)?)
            } else {
                None
            }
        };
        if let Some(journal) = &publication {
            if journal.plan.target_id != request.remote.source.target_id
                || journal.plan.target_revision != request.remote.source.expected_revision
                || fingerprint(&journal.plan.base)? != request.remote.expected_head_sha256
            {
                return Err(CommandError::conflict("上传发布计划与原授权不匹配"));
            }
        }
        Ok(SnapshotUploadView {
            protocol: kind,
            operation_id: id,
            target_id: request.remote.source.target_id,
            target_revision: request.remote.source.expected_revision,
            status: self.operation_status(id)?,
            publication,
        })
    }

    pub(crate) fn pending_snapshot_uploads(
        &self,
        kind: SnapshotReadKind,
    ) -> Result<Vec<SnapshotUploadView>, CommandError> {
        let id_list = {
            let connection = self
                .connection
                .lock()
                .map_err(|_| CommandError::internal("数据库锁不可用"))?;
            let mut statement=connection.prepare("SELECT operation_id FROM operations WHERE operation_kind='sync' AND owner_kind='sync' AND json_extract(cursor_json,'$.action') IN (?1,?2) AND json_type(cursor_json,'$.uploadRequest')='object' AND (status NOT IN ('completed','failed','cancelled') OR recovery_state IN ('pending','required')) ORDER BY created_at LIMIT 65")?;
            statement
                .query_map(
                    params![kind.upload_prepare_action(), kind.publish_action()],
                    |row| row.get::<_, String>(0),
                )?
                .collect::<Result<Vec<_>, _>>()?
        };
        if id_list.len() > 64 {
            return Err(CommandError::new(
                ErrorCode::BodyTooLarge,
                "上传恢复任务超过单页上限，请按操作 ID 查询",
            ));
        }
        id_list
            .iter()
            .map(|id| {
                self.snapshot_upload_view(
                    Uuid::parse_str(id).map_err(|_| CommandError::internal("上传操作 ID 无效"))?,
                    kind,
                )
            })
            .collect()
    }

    pub(crate) fn recover_snapshot_upload_preparations(&self) -> Result<usize, CommandError> {
        self.transaction(|transaction|Ok(transaction.execute("UPDATE operations SET status=CASE WHEN cancel_requested=1 THEN 'cancelled' ELSE 'failed' END,phase='failed',cancellable=0,recovery_state='none',error_code=CASE WHEN cancel_requested=1 THEN 'cancelled' ELSE 'runtime_unconfirmed' END,updated_at=?1,completed_at=?1 WHERE operation_kind='sync' AND owner_kind='sync' AND json_extract(cursor_json,'$.action') IN ('webdav_upload_prepare','s3_upload_prepare') AND status IN ('running','cancel_requested')",[unix_millis()?])?))
    }
}
