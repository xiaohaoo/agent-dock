use super::Database;
use crate::domain::{CommandError, ErrorCode, portable_preview::*, unix_millis};
use rusqlite::{OptionalExtension, TransactionBehavior, params};
use std::collections::BTreeSet;
use uuid::Uuid;

impl Database {
    pub(crate) fn portable_preview_prepare(
        &self,
        input: &PortablePreviewInput,
    ) -> Result<(), CommandError> {
        input.validate()?;
        self.transaction(|transaction| {
            let exists: bool = transaction.query_row("SELECT EXISTS(SELECT 1 FROM operations WHERE operation_id=?1)",
                [input.operation_id.to_string()], |row| row.get(0))?;
            if exists { return Err(CommandError::new(ErrorCode::OperationIdConflict, "预览操作 ID 已存在，请重新选择文件或读取已有预览")); }
            let now = unix_millis()?;
            let cursor = serde_json::json!({"action":"portable_snapshot_preview","archiveSha256":input.archive_sha256});
            transaction.execute("INSERT INTO operations(operation_id,operation_kind,owner_kind,phase,status,progress_current,progress_total,cancellable,cursor_json,created_at,updated_at) VALUES(?1,'sync','app','preparing','running',0,3,1,?2,?3,?3)",
                params![input.operation_id.to_string(), cursor.to_string(), now])?;
            Ok(())
        })
    }

    pub(crate) fn portable_preview_progress(
        &self,
        operation_id: Uuid,
        progress: u64,
    ) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            let changed = transaction.execute("UPDATE operations SET progress_current=?2,phase='running',updated_at=?3 WHERE operation_id=?1 AND operation_kind='sync' AND owner_kind='app' AND json_extract(cursor_json,'$.action')='portable_snapshot_preview' AND status='running' AND cancel_requested=0 AND progress_current<=?2 AND ?2 BETWEEN 0 AND 2",
                params![operation_id.to_string(), progress, unix_millis()?])?;
            if changed != 1 { return Err(CommandError::new(ErrorCode::Cancelled, "快照预览已取消或不在运行状态")); }
            Ok(())
        })
    }

    /// 只保存摘要和计数，正文及对象名称不写入操作记录。
    pub(crate) fn portable_preview_finish(
        &self,
        input: &PortablePreviewInput,
        success: Option<(&str, &str, &PortablePreviewCounts)>,
        error: Option<&CommandError>,
    ) -> Result<(), CommandError> {
        if success.is_some() == error.is_some() {
            return Err(CommandError::invalid("预览完成必须包含结果或错误"));
        }
        self.transaction(|transaction| {
            let cancelled: bool = transaction.query_row("SELECT cancel_requested FROM operations WHERE operation_id=?1 AND operation_kind='sync' AND owner_kind='app' AND json_extract(cursor_json,'$.action')='portable_snapshot_preview' AND json_extract(cursor_json,'$.archiveSha256')=?2 AND status IN ('running','cancel_requested')",
                params![input.operation_id.to_string(), input.archive_sha256], |row| row.get(0)).optional()?
                .ok_or_else(|| CommandError::conflict("快照预览记录已结束或身份不匹配"))?;
            let code = if cancelled { Some(ErrorCode::Cancelled) } else { error.map(|error| error.code.clone()) };
            let status = match &code { Some(ErrorCode::Cancelled) => "cancelled", Some(_) => "failed", None => "completed" };
            let now = unix_millis()?;
            let code = code.as_ref().map(|code| serde_json::to_value(code).map_err(|_| CommandError::internal("错误编码失败"))).transpose()?;
            let receipt = success.filter(|_| code.is_none()).map(|(preview_hash, local_hash, counts)|
                serde_json::json!({"previewSha256":preview_hash,"localSnapshotSha256":local_hash,"counts":counts}));
            transaction.execute("UPDATE operations SET status=?2,phase=CASE WHEN ?2='completed' THEN 'completed' ELSE 'failed' END,progress_current=CASE WHEN ?2='completed' THEN 3 ELSE progress_current END,cancellable=0,error_code=?3,completed_at=?4,updated_at=?4,cursor_json=json_set(cursor_json,'$.receipt',json(?5)) WHERE operation_id=?1",
                params![input.operation_id.to_string(), status, code.as_ref().and_then(serde_json::Value::as_str), now, receipt.map(|value| value.to_string())])?;
            Ok(cancelled)
        }).and_then(|cancelled| {
            if cancelled { Err(CommandError::new(ErrorCode::Cancelled, "快照预览已取消")) } else { Ok(()) }
        })
    }

    pub(crate) fn portable_preview_credentials(
        &self,
    ) -> Result<LocalCredentialInventory, CommandError> {
        let mut connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Deferred)?;
        let mut slot_list = Vec::new();
        for (owner, sql) in [
            (
                "provider",
                "SELECT provider_id,credential_kind,slot,revision FROM provider_credentials ORDER BY provider_id,credential_kind,slot LIMIT 10001",
            ),
            (
                "mcp",
                "SELECT mcp_id,credential_kind,slot,revision FROM mcp_credentials ORDER BY mcp_id,slot LIMIT 10001",
            ),
        ] {
            let mut statement = transaction.prepare(sql)?;
            let mut row_list = statement.query([])?;
            while let Some(row) = row_list.next()? {
                if slot_list.len() >= 10_000 {
                    return Err(CommandError::new(
                        ErrorCode::BodyTooLarge,
                        "本机凭据槽位数量超限",
                    ));
                }
                slot_list.push(LocalCredentialSlot {
                    owner_kind: owner.into(),
                    owner_id: Uuid::parse_str(&row.get::<_, String>(0)?)
                        .map_err(|_| CommandError::internal("本机凭据资源 ID 无效"))?,
                    kind: row.get(1)?,
                    slot: row.get(2)?,
                    revision: row.get(3)?,
                });
            }
        }
        let mut pending_set = BTreeSet::new();
        {
            let mut statement = transaction.prepare("SELECT owner_kind,owner_id FROM credential_pending_operations WHERE owner_kind IN ('provider','mcp') ORDER BY owner_kind,owner_id LIMIT 10001")?;
            let mut row_list = statement.query([])?;
            let mut count = 0;
            while let Some(row) = row_list.next()? {
                count += 1;
                if count > 10_000 {
                    return Err(CommandError::new(
                        ErrorCode::BodyTooLarge,
                        "本机待处理凭据数量超限",
                    ));
                }
                pending_set.insert((
                    row.get(0)?,
                    Uuid::parse_str(&row.get::<_, String>(1)?)
                        .map_err(|_| CommandError::internal("凭据待处理资源 ID 无效"))?,
                ));
            }
        }
        transaction.commit()?;
        Ok(LocalCredentialInventory {
            slot_list,
            pending_set,
        })
    }

    pub(crate) fn recover_portable_previews(&self) -> Result<usize, CommandError> {
        self.transaction(|transaction| {
            Ok(transaction.execute("UPDATE operations SET status=CASE WHEN cancel_requested=1 THEN 'cancelled' ELSE 'failed' END,phase='failed',cancellable=0,error_code=CASE WHEN cancel_requested=1 THEN 'cancelled' ELSE 'runtime_unconfirmed' END,completed_at=?1,updated_at=?1,cursor_json=json_set(cursor_json,'$.phase','interrupted') WHERE operation_kind='sync' AND owner_kind='app' AND json_extract(cursor_json,'$.action')='portable_snapshot_preview' AND status IN ('running','cancel_requested','accepted')", [unix_millis()?])?)
        })
    }
}
