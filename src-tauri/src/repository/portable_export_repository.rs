use super::{Database, sync_target_repository::read_record};
use crate::domain::{CommandError, ErrorCode, credential::*, portable_export::*, unix_millis};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Serialize;
use std::collections::BTreeSet;
use uuid::Uuid;

#[derive(Serialize)]
pub(crate) struct ExportCredentialInventory {
    pub reference_list: Vec<CredentialRef>,
    generation_list: Vec<(String, String, u64)>,
}

impl Database {
    pub(crate) fn export_credential_inventory(
        &self,
    ) -> Result<ExportCredentialInventory, CommandError> {
        let mut connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Deferred)?;
        let inventory = Self::export_credential_inventory_in_transaction(&transaction)?;
        transaction.commit()?;
        Ok(inventory)
    }

    pub(crate) fn export_credential_inventory_in_transaction(
        transaction: &Connection,
    ) -> Result<ExportCredentialInventory, CommandError> {
        let pending: bool = transaction.query_row(
            "SELECT EXISTS(SELECT 1 FROM credential_pending_operations)",
            [],
            |row| row.get(0),
        )?;
        if pending {
            return Err(CommandError::new(
                ErrorCode::RecoveryRequired,
                "存在待恢复的凭据操作，请先恢复再操作",
            ));
        }
        let mut reference_set = BTreeSet::new();
        let mut generation_list = Vec::new();
        for (owner, sql) in [
            (
                "provider",
                "SELECT provider_id,credential_kind,slot,keychain_service,keychain_account,revision FROM provider_credentials ORDER BY provider_id,credential_kind,slot LIMIT 4097",
            ),
            (
                "mcp",
                "SELECT mcp_id,credential_kind,slot,keychain_service,keychain_account,revision FROM mcp_credentials ORDER BY mcp_id,slot LIMIT 4097",
            ),
        ] {
            let mut statement = transaction.prepare(sql)?;
            let mut row_list = statement.query([])?;
            while let Some(row) = row_list.next()? {
                if generation_list.len() >= 4096 {
                    return Err(budget());
                }
                let owner_id: String = row.get(0)?;
                let id = Uuid::parse_str(&owner_id)
                    .map_err(|_| CommandError::internal("凭据所有者无效"))?;
                let binding = CredentialBinding {
                    kind: serde_json::from_value(serde_json::Value::String(row.get(1)?))
                        .map_err(|_| CommandError::internal("凭据类型无效"))?,
                    slot: row.get(2)?,
                    reference: CredentialRef {
                        service: row.get(3)?,
                        account: row.get(4)?,
                    },
                };
                if owner == "provider" {
                    binding.validate(id)?;
                } else {
                    binding.validate_mcp(id)?;
                }
                generation_list.push((
                    format!(
                        "{owner}/{owner_id}/{}/{}",
                        binding.kind.as_str(),
                        binding.slot
                    ),
                    binding.reference.account.clone(),
                    row.get(5)?,
                ));
                reference_set.insert((binding.reference.service, binding.reference.account));
            }
        }
        {
            let mut statement = transaction.prepare("SELECT tool_id,keychain_service,keychain_account,revision FROM route_credentials WHERE auth_mode IN ('header_token','api_key_token') ORDER BY tool_id LIMIT 33")?;
            let mut row_list = statement.query([])?;
            let mut count = 0;
            while let Some(row) = row_list.next()? {
                count += 1;
                if count > 32 {
                    return Err(budget());
                }
                let service: String = row.get(1)?;
                let account: String = row.get(2)?;
                if service != "agent-dock" || account.is_empty() || account.len() > 240 {
                    return Err(CommandError::new(
                        ErrorCode::CredentialConflict,
                        "路由凭据引用无效",
                    ));
                }
                generation_list.push((
                    format!("route/{}", row.get::<_, String>(0)?),
                    account.clone(),
                    row.get(3)?,
                ));
                reference_set.insert((service, account));
            }
        }
        {
            let mut statement = transaction.prepare(
                "SELECT key FROM settings WHERE key GLOB 'sync.target.*' ORDER BY key LIMIT 65",
            )?;
            let key_list = statement
                .query_map([], |row| row.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?;
            if key_list.len() > 64 {
                return Err(budget());
            }
            for key in key_list {
                let id = Uuid::parse_str(key.trim_start_matches("sync.target."))
                    .map_err(|_| CommandError::internal("同步目标 ID 无效"))?;
                let (record, revision) = read_record(&transaction, id)?
                    .ok_or_else(|| CommandError::internal("同步目标缺失"))?;
                for binding in record.credential_ref_list {
                    generation_list.push((
                        format!("sync/{id}/{}", binding.slot),
                        binding.reference.account.clone(),
                        revision,
                    ));
                    reference_set.insert((binding.reference.service, binding.reference.account));
                }
            }
        }
        if reference_set.len() > 4096 {
            return Err(budget());
        }
        Ok(ExportCredentialInventory {
            reference_list: reference_set
                .into_iter()
                .map(|(service, account)| CredentialRef { service, account })
                .collect(),
            generation_list,
        })
    }

    pub(crate) fn portable_export_prepare(
        &self,
        operation_id: Uuid,
        action: &str,
    ) -> Result<(), CommandError> {
        validate_id(operation_id)?;
        if !["portable_export_review", "portable_export_download"].contains(&action) {
            return Err(CommandError::invalid("导出动作无效"));
        }
        self.transaction(|transaction| {
            let exists: bool = transaction.query_row("SELECT EXISTS(SELECT 1 FROM operations WHERE operation_id=?1)", [operation_id.to_string()], |row| row.get(0))?;
            if exists { return Err(CommandError::new(ErrorCode::OperationIdConflict, "导出操作 ID 已存在，请查询状态并使用新 ID 重试")); }
            let now = unix_millis()?;
            transaction.execute("INSERT INTO operations(operation_id,operation_kind,owner_kind,phase,status,cancellable,progress_current,progress_total,cursor_json,created_at,updated_at) VALUES(?1,'sync','app','preparing','running',1,0,3,?2,?3,?3)", params![operation_id.to_string(), serde_json::json!({"action":action}).to_string(),now])?;
            Ok(())
        })
    }

    pub(crate) fn portable_export_progress(
        &self,
        operation_id: Uuid,
        current: u64,
    ) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            let changed = transaction.execute("UPDATE operations SET progress_current=?2,phase='running',updated_at=?3 WHERE operation_id=?1 AND operation_kind='sync' AND owner_kind='app' AND json_extract(cursor_json,'$.action') IN ('portable_export_review','portable_export_download') AND status='running' AND cancel_requested=0 AND ?2 BETWEEN progress_current AND 2", params![operation_id.to_string(),current,unix_millis()?])?;
            if changed != 1 { return Err(CommandError::new(ErrorCode::Cancelled, "导出已取消或结束")); }
            Ok(())
        })
    }

    pub(crate) fn portable_export_finish(
        &self,
        operation_id: Uuid,
        receipt: Option<&PortableExportReceipt>,
        error: Option<&CommandError>,
    ) -> Result<(), CommandError> {
        if receipt.is_some() == error.is_some() {
            return Err(CommandError::invalid("导出必须包含结果或错误"));
        }
        self.transaction(|transaction| {
            let cancelled: bool = transaction.query_row("SELECT cancel_requested FROM operations WHERE operation_id=?1 AND operation_kind='sync' AND owner_kind='app' AND json_extract(cursor_json,'$.action') IN ('portable_export_review','portable_export_download') AND status IN ('running','cancel_requested')", [operation_id.to_string()], |row| row.get(0)).optional()?.ok_or_else(|| CommandError::conflict("导出操作已结束"))?;
            let code = if cancelled { Some(ErrorCode::Cancelled) } else { error.map(|error| error.code.clone()) };
            let status = match &code { None => "completed", Some(ErrorCode::Cancelled) => "cancelled", _ => "failed" };
            let code = code.map(|code| serde_json::to_value(code).map_err(|_| CommandError::internal("错误编码失败"))).transpose()?;
            let receipt = receipt.filter(|_| code.is_none()).map(serde_json::to_string).transpose().map_err(|_| CommandError::internal("导出收据编码失败"))?;
            let now = unix_millis()?;
            transaction.execute("UPDATE operations SET status=?2,phase=CASE WHEN ?2='completed' THEN 'completed' ELSE 'failed' END,cancellable=0,error_code=?3,progress_current=CASE WHEN ?2='completed' THEN 3 ELSE progress_current END,cursor_json=json_set(cursor_json,'$.receipt',json(?4)),updated_at=?5,completed_at=?5 WHERE operation_id=?1",params![operation_id.to_string(),status,code.as_ref().and_then(serde_json::Value::as_str),receipt,now])?;
            Ok(cancelled)
        }).and_then(|cancelled| if cancelled { Err(CommandError::new(ErrorCode::Cancelled,"导出已取消")) } else { Ok(()) })
    }

    pub(crate) fn portable_export_review_receipt(
        &self,
        operation_id: Uuid,
    ) -> Result<PortableExportReview, CommandError> {
        validate_id(operation_id)?;
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        read_export_review(&connection, operation_id)
    }

    pub(crate) fn recover_portable_exports(&self) -> Result<usize, CommandError> {
        self.transaction(|transaction| Ok(transaction.execute("UPDATE operations SET status=CASE WHEN cancel_requested=1 THEN 'cancelled' ELSE 'failed' END,phase='failed',cancellable=0,error_code=CASE WHEN cancel_requested=1 THEN 'cancelled' ELSE 'runtime_unconfirmed' END,cursor_json=json_set(cursor_json,'$.interrupted',1),updated_at=?1,completed_at=?1 WHERE operation_kind='sync' AND owner_kind='app' AND json_extract(cursor_json,'$.action') IN ('portable_export_review','portable_export_download') AND status IN ('running','cancel_requested')",[unix_millis()?])?))
    }
}

fn budget() -> CommandError {
    CommandError::new(ErrorCode::BodyTooLarge, "内容凭据检查数量超过上限")
}

pub(super) fn read_export_review(
    connection: &Connection,
    operation_id: Uuid,
) -> Result<PortableExportReview, CommandError> {
    validate_id(operation_id)?;
    let json: String = connection.query_row("SELECT json_extract(cursor_json,'$.receipt') FROM operations WHERE operation_id=?1 AND status='completed' AND json_extract(cursor_json,'$.action')='portable_export_review'", [operation_id.to_string()], |row| row.get(0)).optional()?.ok_or_else(|| CommandError::not_found("导出审查不存在或尚未完成"))?;
    let PortableExportReceipt::Review(review) =
        serde_json::from_str(&json).map_err(|_| CommandError::internal("导出审查收据无效"))?
    else {
        return Err(CommandError::internal("导出收据类型无效"));
    };
    if review.operation_id != operation_id
        || review.content_sha256.len() != 64
        || !review
            .content_sha256
            .bytes()
            .all(|ch| ch.is_ascii_digit() || (b'a'..=b'f').contains(&ch))
        || review.created_at <= 0
        || review.expires_at.checked_sub(review.created_at) != Some(600_000)
        || review.object_count > 10_000
        || review.resource_count > 9_997
        || review.resource_bytes > 64 * 1024 * 1024
    {
        return Err(CommandError::internal("导出审查收据字段无效"));
    }
    if review.expires_at <= unix_millis()? {
        return Err(CommandError::new(
            ErrorCode::ExternalModified,
            "导出审查已过期，请重新生成清单",
        ));
    }
    Ok(review)
}
