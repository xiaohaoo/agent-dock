use super::Database;
use crate::domain::{CommandError, ErrorCode, unix_millis};
use rusqlite::{OptionalExtension, Transaction, params};
use uuid::Uuid;

impl Database {
    pub(crate) fn reserve_deep_link_nonce_in_transaction(
        transaction: &Transaction<'_>,
        operation_id: Uuid,
        nonce: &str,
        kind: &str,
        payload_hash: &str,
        expires_at: i64,
    ) -> Result<Uuid, CommandError> {
        let existing: Option<(String, String, String)> = transaction
            .query_row(
                "SELECT operation_id,kind,payload_hash FROM deep_link_nonces WHERE nonce=?1",
                [nonce],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        if let Some((existing_operation, existing_kind, existing_hash)) = existing {
            if existing_operation == operation_id.to_string()
                && existing_kind == kind
                && existing_hash == payload_hash
            {
                return Ok(Uuid::parse_str(&existing_operation)
                    .map_err(|_| CommandError::internal("深度链接操作记录无效"))?);
            }
            return Err(CommandError::new(
                ErrorCode::OperationIdConflict,
                "深度链接 nonce 已使用",
            ));
        }
        let now = unix_millis()?;
        transaction.execute(
                "INSERT INTO operations(operation_id,operation_kind,owner_kind,phase,status,progress_current,progress_total,cancellable,cursor_json,created_at,updated_at) VALUES(?1,'sync','sync','waiting_user','accepted',0,1,0,?2,?3,?3)",
                params![operation_id.to_string(), serde_json::json!({"kind":"deep_link_import","nonce":nonce,"payloadHash":payload_hash,"expiresAt":expires_at}).to_string(), now],
            )?;
        transaction.execute(
                "INSERT INTO deep_link_nonces(nonce,operation_id,kind,payload_hash,expires_at,created_at) VALUES(?1,?2,?3,?4,?5,?6)",
                params![nonce, operation_id.to_string(), kind, payload_hash, expires_at, now],
            )?;
        Ok(operation_id)
    }

    pub fn deep_link_operation(
        &self,
        operation_id: Uuid,
    ) -> Result<Option<(String, String, String, String)>, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        Ok(connection.query_row(
            "SELECT n.nonce,n.kind,n.payload_hash,o.status FROM deep_link_nonces n JOIN operations o ON o.operation_id=n.operation_id WHERE n.operation_id=?1",
            [operation_id.to_string()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        ).optional()?)
    }

    pub fn complete_deep_link_nonce(&self, operation_id: Uuid) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            let changed = transaction.execute(
                "UPDATE operations SET phase='completed',status='completed',progress_current=1,completed_at=?2,updated_at=?2 WHERE operation_id=?1 AND operation_kind='sync' AND json_extract(cursor_json,'$.kind')='deep_link_import' AND status='accepted'",
                params![operation_id.to_string(), unix_millis()?],
            )?;
            if changed == 0 {
                let status: Option<String> = transaction
                    .query_row("SELECT status FROM operations WHERE operation_id=?1", [operation_id.to_string()], |row| row.get(0))
                    .optional()?;
                if status.as_deref() == Some("completed") {
                    return Ok(());
                }
                return Err(CommandError::not_found("深度链接预览操作不存在或已失效"));
            }
            Ok(())
        })
    }
}
