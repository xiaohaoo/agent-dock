use super::Database;
use crate::domain::{CommandError, billing::BillingPriceSnapshot, pricing::*, unix_millis};
use rusqlite::{OptionalExtension, params};

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PricingUpdateCursor {
    request_hash: String,
    result: PricingView,
    version: Option<u32>,
    pricing_request: Option<PricingPatch>,
}

fn read_pricing_update_task(
    connection: &rusqlite::Connection,
    operation_id: uuid::Uuid,
) -> Result<PricingUpdateTaskView, CommandError> {
    use crate::domain::operation::{OperationPhase, OperationStatus};
    let cursor_json: String = connection.query_row("SELECT cursor_json FROM operations WHERE operation_id=?1 AND operation_kind='config_publish' AND owner_kind IN ('app','provider')", [operation_id.to_string()], |row| row.get(0)).optional()?.ok_or_else(|| CommandError::not_found("价格保存收据不存在"))?;
    let cursor: PricingUpdateCursor = serde_json::from_str(&cursor_json)
        .map_err(|_| CommandError::internal("价格保存收据损坏"))?;
    let operation = super::operation_repository::read_operation_metadata(connection, operation_id)?;
    let view = &cursor.result;
    let price_list = [
        view.input_price_nano_usd,
        view.output_price_nano_usd,
        view.cache_read_price_nano_usd,
        view.cache_write_price_nano_usd,
    ];
    let effective_list = [
        view.effective_input_price_nano_usd,
        view.effective_output_price_nano_usd,
        view.effective_cache_read_price_nano_usd,
        view.effective_cache_write_price_nano_usd,
    ];
    if operation_id.get_version_num() != 4
        || !matches!(operation.status, OperationStatus::Committed)
        || !matches!(operation.phase, Some(OperationPhase::Completed))
        || operation.cancellable
        || operation.cancel_requested
        || operation.error_code.is_some()
        || !operation.files.is_empty()
        || operation.progress_current != 0
        || operation.progress_total.is_some()
        || cursor.request_hash.len() != 64
        || !cursor
            .request_hash
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        || view.model_id.is_empty()
        || view.model_id.trim() != view.model_id
        || view.model_id.chars().count() > 200
        || view.model_id.chars().any(char::is_control)
        || view.display_name.trim().is_empty()
        || view.display_name.chars().count() > 200
        || view.revision == 0
        || view.revision > i64::MAX as u64
        || price_list
            .into_iter()
            .chain(effective_list)
            .flatten()
            .any(|price| price > i64::MAX as u64)
        || match view.provider_id {
            Some(provider_id) => {
                provider_id.is_nil()
                    || !matches!(
                        operation.owner_kind,
                        crate::domain::operation::OwnerKind::Provider
                    )
                    || operation.owner_id != Some(provider_id)
                    || view.model_record_id.is_none_or(|id| id.is_nil())
                    || view.updated_at.is_some()
                    || if price_list.iter().any(Option::is_some) {
                        view.price_source != "provider_override"
                    } else {
                        !matches!(
                            view.price_source.as_str(),
                            "builtin" | "imported" | "user" | "unknown"
                        )
                    }
                    || price_list
                        .iter()
                        .zip(effective_list)
                        .any(|(price, effective)| price.is_some() && *price != effective)
            }
            None => {
                !matches!(
                    operation.owner_kind,
                    crate::domain::operation::OwnerKind::App
                ) || operation.owner_id.is_some()
                    || view.model_record_id.is_some()
                    || price_list != effective_list
                    || view.price_source != "user"
            }
        }
    {
        return Err(CommandError::internal("价格操作归属或结果不一致"));
    }
    match (&cursor.version, &cursor.pricing_request) {
        (Some(1), Some(patch)) => {
            patch.validate()?;
            if super::provider_repository::request_hash(patch)? != cursor.request_hash
                || patch.provider_id != view.provider_id
                || patch.model_record_id != view.model_record_id
                || patch.model_id != view.model_id
                || patch.expected_revision.checked_add(1) != Some(view.revision)
                || [
                    patch.input_price_nano_usd,
                    patch.output_price_nano_usd,
                    patch.cache_read_price_nano_usd,
                    patch.cache_write_price_nano_usd,
                ] != price_list
                || patch.provider_id.is_none() && patch.display_name != view.display_name
            {
                return Err(CommandError::internal("价格原请求与完成收据不一致"));
            }
        }
        (None, None) => {} // 旧记录只能查看，不能据缺失原请求重新授权保存。
        _ => return Err(CommandError::internal("价格收据版本或原请求缺失")),
    }
    Ok(PricingUpdateTaskView {
        operation,
        request: cursor.pricing_request,
        result: cursor.result,
    })
}

const PROVIDER_PRICING_SELECT: &str = "SELECT m.provider_id,m.id,m.model_id,COALESCE(m.display_name,m.model_id),m.input_price_per_million_nano_usd,m.output_price_per_million_nano_usd,m.cache_read_price_per_million_nano_usd,m.cache_write_price_per_million_nano_usd,m.revision,COALESCE(m.input_price_per_million_nano_usd,d.input_price_per_million_nano_usd),COALESCE(m.output_price_per_million_nano_usd,d.output_price_per_million_nano_usd),COALESCE(m.cache_read_price_per_million_nano_usd,d.cache_read_price_per_million_nano_usd),COALESCE(m.cache_write_price_per_million_nano_usd,d.cache_write_price_per_million_nano_usd),CASE WHEN m.input_price_per_million_nano_usd IS NOT NULL OR m.output_price_per_million_nano_usd IS NOT NULL OR m.cache_read_price_per_million_nano_usd IS NOT NULL OR m.cache_write_price_per_million_nano_usd IS NOT NULL THEN 'provider_override' ELSE COALESCE(d.price_source,'unknown') END FROM provider_models m LEFT JOIN model_pricing d ON d.model_id=m.model_id WHERE m.provider_id=?1 AND m.model_id=?2";

impl Database {
    pub fn pricing_update_status(
        &self,
        operation_id: uuid::Uuid,
    ) -> Result<PricingUpdateTaskView, CommandError> {
        if operation_id.get_version_num() != 4 {
            return Err(CommandError::invalid("价格保存任务需要UUID v4"));
        }
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let transaction = connection.unchecked_transaction()?;
        read_pricing_update_task(&transaction, operation_id)
    }
    pub fn billing_prices(
        &self,
        provider_id: uuid::Uuid,
        model_id: &str,
    ) -> Result<BillingPriceSnapshot, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        connection.query_row(
            "SELECT m.id,m.revision,d.revision,d.price_source,COALESCE(m.input_price_per_million_nano_usd,d.input_price_per_million_nano_usd),COALESCE(m.output_price_per_million_nano_usd,d.output_price_per_million_nano_usd),COALESCE(m.cache_read_price_per_million_nano_usd,d.cache_read_price_per_million_nano_usd),COALESCE(m.cache_write_price_per_million_nano_usd,d.cache_write_price_per_million_nano_usd),m.input_price_per_million_nano_usd IS NOT NULL,m.output_price_per_million_nano_usd IS NOT NULL,m.cache_read_price_per_million_nano_usd IS NOT NULL,m.cache_write_price_per_million_nano_usd IS NOT NULL FROM (SELECT ?2 AS model_id) target LEFT JOIN provider_models m ON m.provider_id=?1 AND m.model_id=target.model_id LEFT JOIN model_pricing d ON d.model_id=target.model_id",
            params![provider_id.to_string(), model_id], |row| {
                let record_id: Option<String> = row.get(0)?;
                let provider_model_record_id = record_id.map(|id|uuid::Uuid::parse_str(&id).map_err(|error|rusqlite::Error::FromSqlConversionFailure(0,rusqlite::types::Type::Text,Box::new(error)))).transpose()?;
                Ok(BillingPriceSnapshot { model_id:model_id.into(), provider_model_record_id,
                    provider_model_revision:row.get(1)?,default_revision:row.get(2)?,default_price_source:row.get(3)?,
                    input_price_nano_usd:row.get(4)?,output_price_nano_usd:row.get(5)?,cache_read_price_nano_usd:row.get(6)?,cache_write_price_nano_usd:row.get(7)?,
                    provider_override_array:[row.get(8)?,row.get(9)?,row.get(10)?,row.get(11)?] })
            }).map_err(Into::into)
    }
    pub fn get_pricing(&self, query: &PricingQuery) -> Result<PricingView, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        if let Some(provider_id) = query.provider_id {
            return connection
                .query_row(
                    PROVIDER_PRICING_SELECT,
                    params![provider_id.to_string(), query.model_id],
                    read_provider_pricing,
                )
                .optional()?
                .ok_or_else(|| CommandError::not_found("Provider 模型不存在，请重新加载"));
        }
        connection.query_row("SELECT model_id,display_name,input_price_per_million_nano_usd,output_price_per_million_nano_usd,cache_read_price_per_million_nano_usd,cache_write_price_per_million_nano_usd,price_source,revision,updated_at FROM model_pricing WHERE model_id=?1", [&query.model_id], read_pricing).optional()?.ok_or_else(|| CommandError::not_found("模型价格不存在"))
    }

    pub fn save_pricing(
        &self,
        operation_id: uuid::Uuid,
        patch: &PricingPatch,
    ) -> Result<PricingView, CommandError> {
        self.transaction(|transaction| {
            let request_hash = super::provider_repository::request_hash(patch)?;
            let exists: bool = transaction.query_row("SELECT EXISTS(SELECT 1 FROM operations WHERE operation_id=?1)", [operation_id.to_string()], |row| row.get(0))?;
            if exists {
                let task = read_pricing_update_task(transaction, operation_id)?;
                if task.request.as_ref() != Some(patch) { return Err(CommandError::new(crate::domain::ErrorCode::OperationIdConflict, "价格操作原请求不一致或旧记录不可重试")); }
                return Ok(task.result);
            }
            if let Some(provider_id) = patch.provider_id {
                super::provider_repository::ensure_no_credential_pending(transaction,provider_id)?;
                let changed = transaction.execute("UPDATE provider_models SET input_price_per_million_nano_usd=?1,output_price_per_million_nano_usd=?2,cache_read_price_per_million_nano_usd=?3,cache_write_price_per_million_nano_usd=?4,revision=revision+1 WHERE provider_id=?5 AND model_id=?6 AND id=?7 AND revision=?8",params![patch.input_price_nano_usd,patch.output_price_nano_usd,patch.cache_read_price_nano_usd,patch.cache_write_price_nano_usd,provider_id.to_string(),patch.model_id,patch.model_record_id.map(|id|id.to_string()),patch.expected_revision])?;
                if changed != 1 { return Err(CommandError::conflict("Provider 模型或价格已变化，请重新加载")); }
                let view = transaction.query_row(PROVIDER_PRICING_SELECT,params![provider_id.to_string(),patch.model_id],read_provider_pricing)?;
                super::provider_repository::store_operation(transaction,operation_id,"provider",Some(provider_id),&request_hash,&view,unix_millis()?)?;
                transaction.execute("UPDATE operations SET cursor_json=json_set(cursor_json,'$.version',1,'$.pricingRequest',json(?2)) WHERE operation_id=?1", params![operation_id.to_string(), serde_json::to_string(patch).map_err(|_| CommandError::internal("价格原请求编码失败"))?])?;
                return Ok(view);
            }
            let now = unix_millis()?; let existing: Option<i64> = transaction.query_row("SELECT revision FROM model_pricing WHERE model_id=?1", [&patch.model_id], |row| row.get(0)).optional()?;
            match existing {
                Some(_) => { if transaction.execute("UPDATE model_pricing SET display_name=?1,input_price_per_million_nano_usd=?2,output_price_per_million_nano_usd=?3,cache_read_price_per_million_nano_usd=?4,cache_write_price_per_million_nano_usd=?5,price_source='user',revision=revision+1,updated_at=?6 WHERE model_id=?7 AND revision=?8", params![patch.display_name, patch.input_price_nano_usd.map(|v| v as i64), patch.output_price_nano_usd.map(|v| v as i64), patch.cache_read_price_nano_usd.map(|v| v as i64), patch.cache_write_price_nano_usd.map(|v| v as i64), now, patch.model_id, patch.expected_revision as i64])? != 1 { return Err(CommandError::conflict("模型价格已变化，请重新加载")); } }
                None => { if patch.expected_revision != 0 { return Err(CommandError::conflict("模型价格不存在，请重新加载")); } transaction.execute("INSERT INTO model_pricing(model_id,display_name,input_price_per_million_nano_usd,output_price_per_million_nano_usd,cache_read_price_per_million_nano_usd,cache_write_price_per_million_nano_usd,price_source,revision,updated_at) VALUES(?1,?2,?3,?4,?5,?6,'user',1,?7)", params![patch.model_id, patch.display_name, patch.input_price_nano_usd.map(|v| v as i64), patch.output_price_nano_usd.map(|v| v as i64), patch.cache_read_price_nano_usd.map(|v| v as i64), patch.cache_write_price_nano_usd.map(|v| v as i64), now])?; }
            }
            let view = transaction.query_row("SELECT model_id,display_name,input_price_per_million_nano_usd,output_price_per_million_nano_usd,cache_read_price_per_million_nano_usd,cache_write_price_per_million_nano_usd,price_source,revision,updated_at FROM model_pricing WHERE model_id=?1", [&patch.model_id], read_pricing)?;
            super::provider_repository::store_operation(transaction, operation_id, "app", None, &request_hash, &view, now)?;
            transaction.execute("UPDATE operations SET cursor_json=json_set(cursor_json,'$.version',1,'$.pricingRequest',json(?2)) WHERE operation_id=?1", params![operation_id.to_string(), serde_json::to_string(patch).map_err(|_| CommandError::internal("价格原请求编码失败"))?])?;
            Ok(view)
        })
    }
}

fn read_pricing(row: &rusqlite::Row<'_>) -> rusqlite::Result<PricingView> {
    let input_price_nano_usd = row.get(2)?;
    let output_price_nano_usd = row.get(3)?;
    let cache_read_price_nano_usd = row.get(4)?;
    let cache_write_price_nano_usd = row.get(5)?;
    Ok(PricingView {
        provider_id: None,
        model_record_id: None,
        model_id: row.get(0)?,
        display_name: row.get(1)?,
        input_price_nano_usd,
        output_price_nano_usd,
        cache_read_price_nano_usd,
        cache_write_price_nano_usd,
        price_source: row.get(6)?,
        revision: u64::try_from(row.get::<_, i64>(7)?).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(
                7,
                rusqlite::types::Type::Integer,
                Box::new(error),
            )
        })?,
        updated_at: row.get(8)?,
        effective_input_price_nano_usd: input_price_nano_usd,
        effective_output_price_nano_usd: output_price_nano_usd,
        effective_cache_read_price_nano_usd: cache_read_price_nano_usd,
        effective_cache_write_price_nano_usd: cache_write_price_nano_usd,
    })
}

fn read_provider_pricing(row: &rusqlite::Row<'_>) -> rusqlite::Result<PricingView> {
    let provider_id = uuid::Uuid::parse_str(&row.get::<_, String>(0)?).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(error))
    })?;
    let model_record_id = uuid::Uuid::parse_str(&row.get::<_, String>(1)?).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(1, rusqlite::types::Type::Text, Box::new(error))
    })?;
    Ok(PricingView {
        provider_id: Some(provider_id),
        model_record_id: Some(model_record_id),
        model_id: row.get(2)?,
        display_name: row.get(3)?,
        input_price_nano_usd: row.get(4)?,
        output_price_nano_usd: row.get(5)?,
        cache_read_price_nano_usd: row.get(6)?,
        cache_write_price_nano_usd: row.get(7)?,
        revision: row.get(8)?,
        updated_at: None,
        effective_input_price_nano_usd: row.get(9)?,
        effective_output_price_nano_usd: row.get(10)?,
        effective_cache_read_price_nano_usd: row.get(11)?,
        effective_cache_write_price_nano_usd: row.get(12)?,
        price_source: row.get(13)?,
    })
}
