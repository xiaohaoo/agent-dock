use super::{
    Database,
    sync_target_repository::{ensure_idle, read_record},
};
use crate::domain::{CommandError, ErrorCode, snapshot_read::*, unix_millis};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SnapshotReadCursor {
    action: String,
    request: SnapshotRequest,
    download: Option<SnapshotDownloadRequest>,
    review: Option<SnapshotReview>,
    receipt: Option<SnapshotDownloadReceipt>,
}

impl Database {
    pub(crate) fn snapshot_read_prepare(
        &self,
        request: &SnapshotRequest,
        download: Option<&SnapshotDownloadRequest>,
        kind: SnapshotReadKind,
    ) -> Result<Option<SnapshotReview>, CommandError> {
        request.validate()?;
        if let Some(download) = download {
            download.validate()?;
            if crate::domain::portable_preview::fingerprint(request)?
                != crate::domain::portable_preview::fingerprint(&download.source)?
            {
                return Err(CommandError::invalid("下载请求与目标参数不一致"));
            }
        }
        self.transaction(|transaction| {
            let exists: bool = transaction.query_row("SELECT EXISTS(SELECT 1 FROM operations WHERE operation_id=?1)", [request.operation_id.to_string()], |row| row.get(0))?;
            if exists { return Err(CommandError::new(ErrorCode::OperationIdConflict, "快照读取操作 ID 已存在，请使用新 ID 重新审查")); }
            ensure_idle(transaction, request.target_id)?;
            let (record, revision) = read_record(transaction, request.target_id)?.ok_or_else(|| CommandError::not_found("同步目标不存在"))?;
            if revision != request.expected_revision { return Err(CommandError::conflict("同步目标已变化，请重新加载")); }
            if !kind.matches_config(&record.config) { return Err(CommandError::invalid("快照读取协议与登记目标不符")); }
            let now = unix_millis()?;
            let review = if let Some(download) = download {
                let review = read_snapshot_review(transaction, download, true, kind)?;
                Some(review)
            } else { None };
            let cursor = SnapshotReadCursor { action: if download.is_some() { kind.download_action() } else { kind.review_action() }.into(), request: request.clone(), download: download.cloned(), review: None, receipt: None };
            transaction.execute("INSERT INTO operations(operation_id,operation_kind,owner_kind,owner_id,phase,status,progress_current,progress_total,cancellable,cursor_json,created_at,updated_at) VALUES(?1,'sync','sync',?2,'transferring','running',0,4,1,?3,?4,?4)", params![request.operation_id.to_string(), request.target_id.to_string(), serde_json::to_string(&cursor).map_err(|_| CommandError::internal("快照读取记录编码失败"))?, now])?;
            Ok(review)
        })
    }

    pub(crate) fn snapshot_read_checkpoint(
        &self,
        operation_id: Uuid,
        progress: u64,
    ) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            let cancelled: Option<bool> = transaction.query_row("SELECT cancel_requested FROM operations WHERE operation_id=?1 AND operation_kind='sync' AND owner_kind='sync' AND json_extract(cursor_json,'$.action') IN ('webdav_snapshot_review','webdav_snapshot_download','s3_snapshot_review','s3_snapshot_download') AND status IN ('running','cancel_requested')", [operation_id.to_string()], |row| row.get(0)).optional()?;
            match cancelled {
                Some(false) => { transaction.execute("UPDATE operations SET progress_current=MAX(progress_current,?2),updated_at=?3 WHERE operation_id=?1", params![operation_id.to_string(), progress.min(3), unix_millis()?])?; Ok(()) }
                Some(true) => Err(CommandError::new(ErrorCode::Cancelled, "远端快照读取已取消")),
                None => Err(CommandError::conflict("远端快照读取已结束或不存在")),
            }
        })
    }

    /// 终态落库之前再次检查取消；只有成功提交后调用方才能释放已验证字节。
    pub(crate) fn snapshot_read_finish(
        &self,
        request: &SnapshotRequest,
        outcome: Result<(Option<SnapshotReview>, Option<SnapshotDownloadReceipt>), CommandError>,
    ) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            let row: Option<(bool, String)> = transaction.query_row("SELECT cancel_requested,cursor_json FROM operations WHERE operation_id=?1 AND operation_kind='sync' AND owner_kind='sync' AND owner_id=?2 AND status IN ('running','cancel_requested') AND json_extract(cursor_json,'$.action') IN ('webdav_snapshot_review','webdav_snapshot_download','s3_snapshot_review','s3_snapshot_download')", params![request.operation_id.to_string(),request.target_id.to_string()], |row| Ok((row.get(0)?,row.get(1)?))).optional()?;
            let (cancelled,json) = row.ok_or_else(|| CommandError::conflict("快照读取结果已保存或记录不可用"))?;
            if json.len() > 32 * 1024 { return Err(CommandError::conflict("快照读取记录超过大小上限")); }
            let mut cursor: SnapshotReadCursor = serde_json::from_str(&json).map_err(|_| CommandError::internal("快照读取记录无法读取"))?;
            if serde_json::to_value(&cursor.request).ok() != serde_json::to_value(request).ok() { return Err(CommandError::conflict("快照读取参数已变化")); }
            let outcome = if cancelled { Err(CommandError::new(ErrorCode::Cancelled,"远端快照读取已取消")) } else { outcome };
            if let Ok((review, receipt)) = &outcome {
                match (cursor.action.as_str(), review, receipt, &cursor.download) {
                    ("webdav_snapshot_review" | "s3_snapshot_review",Some(review),None,None) => {
                        review.validate()?;
                        if review.operation_id != request.operation_id || review.target_id != request.target_id || review.target_revision != request.expected_revision { return Err(CommandError::conflict("快照审查结果身份无效")); }
                    }
                    ("webdav_snapshot_download" | "s3_snapshot_download",None,Some(receipt),Some(download)) => {
                        if receipt.review_operation_id != download.review_operation_id || receipt.head_sha256 != download.expected_head_sha256 { return Err(CommandError::conflict("快照下载结果身份无效")); }
                        let review_json: String = transaction.query_row("SELECT cursor_json FROM operations WHERE operation_id=?1 AND status='completed' AND json_extract(cursor_json,'$.action')=?2", params![download.review_operation_id.to_string(), if cursor.action == "s3_snapshot_download" { SnapshotReadKind::S3.review_action() } else { SnapshotReadKind::Webdav.review_action() }], |row| row.get(0))?;
                        if review_json.len() > 32 * 1024 { return Err(CommandError::conflict("快照审查记录超过大小上限")); }
                        let original: SnapshotReadCursor = serde_json::from_str(&review_json).map_err(|_| CommandError::conflict("快照审查收据损坏"))?;
                        let review = original.review.ok_or_else(|| CommandError::conflict("快照审查收据缺失"))?;
                        review.validate()?;
                        let head = review.head.ok_or_else(|| CommandError::conflict("远端审查没有快照"))?;
                        if review.target_id != request.target_id || review.target_revision != request.expected_revision || review.operation_id != receipt.review_operation_id || review.head_sha256 != receipt.head_sha256 || receipt.snapshot_id != head.index.snapshot_id || receipt.archive_sha256 != head.index.archive_sha256 || receipt.manifest_sha256 != head.index.manifest_sha256 || receipt.file_size != head.index.archive_size { return Err(CommandError::conflict("下载收据与原审查内容不一致")); }
                    }
                    _ => return Err(CommandError::internal("快照读取结果类型无效")),
                }
                cursor.review = review.clone(); cursor.receipt = receipt.clone();
            }
            let mut cursor_json = serde_json::to_value(cursor).map_err(|_| CommandError::internal("快照结果编码失败"))?;
            let (status, error_code) = match &outcome {
                Ok(_) => ("completed",None),
                Err(error) => { cursor_json["error"] = serde_json::to_value(error).map_err(|_| CommandError::internal("快照错误编码失败"))?; (if matches!(error.code,ErrorCode::Cancelled) {"cancelled"} else {"failed"}, Some(serde_json::to_string(&error.code).map_err(|_| CommandError::internal("错误码编码失败"))?.trim_matches('"').to_owned())) }
            };
            transaction.execute("UPDATE operations SET status=?2,phase='completed',progress_current=4,cancellable=0,recovery_state='none',error_code=?3,cursor_json=?4,completed_at=?5,updated_at=?5 WHERE operation_id=?1",params![request.operation_id.to_string(),status,error_code,cursor_json.to_string(),unix_millis()?])?;
            // 在事务外传播业务失败，避免把已经保存的失败终态回滚。
            Ok(outcome.map(|_| ()))
        })?
    }

    pub(crate) fn recover_snapshot_reads(&self) -> Result<usize, CommandError> {
        self.transaction(|transaction| {
            Ok(transaction.execute("UPDATE operations SET status='failed',phase='completed',cancellable=0,recovery_state='none',error_code='upstream_unavailable',completed_at=?1,updated_at=?1 WHERE operation_kind='sync' AND owner_kind='sync' AND json_extract(cursor_json,'$.action') IN ('webdav_snapshot_review','webdav_snapshot_download','s3_snapshot_review','s3_snapshot_download') AND status IN ('accepted','running','cancel_requested')", [unix_millis()?])?)
        })
    }
}

pub(super) fn read_snapshot_review(
    connection: &rusqlite::Connection,
    download: &SnapshotDownloadRequest,
    require_head: bool,
    kind: SnapshotReadKind,
) -> Result<SnapshotReview, CommandError> {
    read_review_receipt(connection, download, require_head, kind, true)
}

fn read_review_receipt(
    connection: &rusqlite::Connection,
    download: &SnapshotDownloadRequest,
    require_head: bool,
    kind: SnapshotReadKind,
    require_current: bool,
) -> Result<SnapshotReview, CommandError> {
    download.validate()?;
    let json: Option<String> = connection.query_row("SELECT cursor_json FROM operations WHERE operation_id=?1 AND operation_kind='sync' AND owner_kind='sync' AND owner_id=?2 AND status='completed' AND json_extract(cursor_json,'$.action')=?3", params![download.review_operation_id.to_string(), download.source.target_id.to_string(), kind.review_action()], |row| row.get(0)).optional()?;
    let json = json.ok_or_else(|| CommandError::conflict("远端快照审查不存在或未成功"))?;
    if json.len() > 32 * 1024 {
        return Err(CommandError::conflict("快照审查收据超过大小上限"));
    }
    let cursor: SnapshotReadCursor =
        serde_json::from_str(&json).map_err(|_| CommandError::conflict("快照审查收据无法读取"))?;
    cursor.request.validate()?;
    if cursor.action != kind.review_action()
        || cursor.download.is_some()
        || cursor.receipt.is_some()
        || cursor.request.operation_id != download.review_operation_id
        || cursor.request.target_id != download.source.target_id
        || cursor.request.expected_revision != download.source.expected_revision
    {
        return Err(CommandError::conflict("快照审查记录身份不匹配"));
    }
    let review = cursor
        .review
        .ok_or_else(|| CommandError::conflict("快照审查收据缺失"))?;
    review.validate()?;
    if review.operation_id != download.review_operation_id
        || review.target_id != download.source.target_id
        || review.target_revision != download.source.expected_revision
        || review.head_sha256 != download.expected_head_sha256
        || review.created_at > unix_millis()?
        || require_current && review.expires_at <= unix_millis()?
        || require_head && review.head.is_none()
    {
        return Err(CommandError::conflict(
            "远端快照审查已过期或与下载请求不匹配，请重新审查",
        ));
    }

    Ok(review)
}

/// 只认成功持久化的下载；历史来源不重新联网，也不因原审查过期丢失恢复资格。
pub(super) fn verify_import_source(
    connection: &rusqlite::Connection,
    source: &crate::domain::portable_execution::RemoteImportSource,
    archive_sha256: &str,
) -> Result<crate::domain::remote_index::RemoteHead, CommandError> {
    use crate::domain::portable_preview::fingerprint;
    source.validate()?;
    let download = &source.download;
    let json: Option<String> = connection.query_row(
        "SELECT cursor_json FROM operations WHERE operation_id=?1 AND operation_kind='sync' AND owner_kind='sync' AND owner_id=?2 AND status='completed' AND cancel_requested=0 AND json_extract(cursor_json,'$.action')=?3",
        params![download.source.operation_id.to_string(), download.source.target_id.to_string(), source.protocol.download_action()], |row| row.get(0),
    ).optional()?;
    let json = json.ok_or_else(|| CommandError::conflict("云端导入需要原目标的成功下载收据"))?;
    if json.len() > 32 * 1024 {
        return Err(CommandError::conflict("云端下载收据超过大小上限"));
    }
    let cursor: SnapshotReadCursor =
        serde_json::from_str(&json).map_err(|_| CommandError::conflict("云端下载收据无法读取"))?;
    let receipt = cursor
        .receipt
        .ok_or_else(|| CommandError::conflict("云端下载结果缺失"))?;
    let review = read_review_receipt(connection, download, true, source.protocol, false)?;
    let head = review
        .head
        .ok_or_else(|| CommandError::conflict("云端下载没有快照基线"))?;
    if cursor.action != source.protocol.download_action()
        || cursor.review.is_some()
        || fingerprint(&cursor.request)? != fingerprint(&download.source)?
        || cursor.download.as_ref().map(fingerprint).transpose()? != Some(fingerprint(download)?)
        || receipt.review_operation_id != download.review_operation_id
        || receipt.head_sha256 != download.expected_head_sha256
        || receipt.snapshot_id != source.snapshot_id
        || receipt.snapshot_id != head.index.snapshot_id
        || receipt.manifest_sha256 != source.manifest_sha256
        || receipt.manifest_sha256 != head.index.manifest_sha256
        || receipt.archive_sha256 != archive_sha256
        || receipt.archive_sha256 != head.index.archive_sha256
        || receipt.file_size != head.index.archive_size
        || receipt.file_size == 0
        || receipt.file_size > 64 * 1024 * 1024
    {
        return Err(CommandError::conflict("云端来源、下载收据与导入归档不一致"));
    }
    Ok(head)
}
