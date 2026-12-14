use super::{
    Database,
    provider_repository::{request_hash, store_operation},
};
use crate::domain::{
    CommandError, ErrorCode, pricing_import::*, unix_millis, validate_operation_id,
};
use rusqlite::{OptionalExtension, params};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PriceImportCursor<T> {
    request_hash: String,
    command: String,
    result: T,
    version: Option<u32>,
    import_request: Option<PriceImportRequest>,
    result_hash: Option<String>,
}

fn valid_text(value: &str) -> bool {
    !value.is_empty()
        && value.trim() == value
        && value.chars().count() <= 200
        && !value.chars().any(char::is_control)
}
fn valid_hash(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

fn read_import_cursor<T: serde::de::DeserializeOwned>(
    connection: &rusqlite::Connection,
    operation_id: Uuid,
    command: &str,
) -> Result<
    (
        crate::domain::operation::OperationStatusResponse,
        PriceImportCursor<T>,
    ),
    CommandError,
> {
    use crate::domain::operation::{OperationKind, OperationPhase, OperationStatus, OwnerKind};
    let cursor_json: String = connection
        .query_row(
            "SELECT cursor_json FROM operations WHERE operation_id=?1",
            [operation_id.to_string()],
            |row| row.get(0),
        )
        .optional()?
        .ok_or_else(|| CommandError::not_found("价格导入收据不存在"))?;
    let cursor: PriceImportCursor<T> = serde_json::from_str(&cursor_json)
        .map_err(|_| CommandError::internal("价格导入收据损坏"))?;
    let operation = super::operation_repository::read_operation_metadata(connection, operation_id)?;
    if operation_id.get_version_num() != 4
        || !matches!(operation.operation_kind, OperationKind::ConfigPublish)
        || !matches!(operation.owner_kind, OwnerKind::App)
        || operation.owner_id.is_some()
        || !matches!(operation.status, OperationStatus::Committed)
        || !matches!(operation.phase, Some(OperationPhase::Completed))
        || operation.cancellable
        || operation.cancel_requested
        || operation.error_code.is_some()
        || !operation.files.is_empty()
        || operation.progress_current != 0
        || operation.progress_total.is_some()
        || cursor.command != command
        || !valid_hash(&cursor.request_hash)
    {
        return Err(CommandError::internal("价格导入操作归属或终态不一致"));
    }
    Ok((operation, cursor))
}

fn read_preview_task(
    connection: &rusqlite::Connection,
    operation_id: Uuid,
) -> Result<PriceImportPreviewTaskView, CommandError> {
    let (operation, cursor) =
        read_import_cursor::<PriceImportPreview>(connection, operation_id, "models_dev_preview")?;
    let preview = &cursor.result;
    if preview.operation_id != operation_id
        || preview.source_url != MODELS_DEV_URL
        || !valid_hash(&preview.source_hash)
        || preview.fetched_at < 0
        || preview.candidate_list.is_empty()
        || preview.candidate_list.len() > 20_000
        || cursor.request_hash != request_hash(&("models_dev_preview", operation_id))?
        || cursor.import_request.is_some()
    {
        return Err(CommandError::internal("价格预览来源或身份无效"));
    }
    match (&cursor.version, &cursor.result_hash) {
        (Some(1), Some(hash)) if *hash == request_hash(preview)? => {}
        (None, None) => {}
        _ => return Err(CommandError::internal("价格预览版本或摘要不一致")),
    }
    let mut candidate_set = HashSet::new();
    for candidate in &preview.candidate_list {
        if !valid_text(&candidate.source_provider_id)
            || !valid_text(&candidate.model_id)
            || !valid_text(&candidate.display_name)
            || !candidate_set.insert((&candidate.source_provider_id, &candidate.model_id))
            || candidate
                .local_revision
                .is_some_and(|revision| revision == 0 || revision > i64::MAX as u64)
            || [
                candidate.input_price_nano_usd,
                candidate.output_price_nano_usd,
                candidate.cache_read_price_nano_usd,
                candidate.cache_write_price_nano_usd,
            ]
            .into_iter()
            .flatten()
            .any(|price| price > i64::MAX as u64)
            || match candidate.state {
                PriceImportState::Ready => candidate.local_revision.is_some(),
                PriceImportState::Protected
                | PriceImportState::Conflict
                | PriceImportState::Unchanged => candidate.local_revision.is_none(),
                PriceImportState::Unsupported => false,
            }
            || candidate.state != PriceImportState::Unsupported
                && [
                    candidate.input_price_nano_usd,
                    candidate.output_price_nano_usd,
                    candidate.cache_read_price_nano_usd,
                    candidate.cache_write_price_nano_usd,
                ]
                .iter()
                .all(Option::is_none)
        {
            return Err(CommandError::internal("价格预览候选内容无效"));
        }
    }
    Ok(PriceImportPreviewTaskView {
        operation,
        result: cursor.result,
    })
}

fn validate_import_request(request: &PriceImportRequest) -> Result<(), CommandError> {
    validate_operation_id(request.operation_id, 0, request.confirm)?;
    let mut model_set = HashSet::new();
    if request.preview_id.get_version_num() != 4
        || request.operation_id == request.preview_id
        || !valid_hash(&request.source_hash)
        || request.selection_list.is_empty()
        || request.selection_list.len() > 1000
        || request.selection_list.iter().any(|selection| {
            !valid_text(&selection.source_provider_id)
                || !valid_text(&selection.model_id)
                || !model_set.insert(&selection.model_id)
        })
    {
        return Err(CommandError::invalid("价格导入预览、哈希或选择无效"));
    }
    Ok(())
}

fn read_import_task(
    connection: &rusqlite::Connection,
    operation_id: Uuid,
) -> Result<PriceImportTaskView, CommandError> {
    let (operation, cursor) =
        read_import_cursor::<PriceImportResult>(connection, operation_id, "models_dev_import")?;
    let result = &cursor.result;
    let preview = read_preview_task(connection, result.preview_id)
        .map_err(|_| CommandError::internal("导入收据依赖的原预览缺失或损坏"))?
        .result;
    if result.operation_id != operation_id
        || result.source_url != preview.source_url
        || result.source_hash != preview.source_hash
        || result
            .imported_list
            .len()
            .saturating_add(result.skipped_count)
            == 0
        || result
            .imported_list
            .len()
            .saturating_add(result.skipped_count)
            > 1000
    {
        return Err(CommandError::internal("价格导入结果身份或数量无效"));
    }
    let mut model_set = HashSet::new();
    for item in &result.imported_list {
        let candidate = preview
            .candidate_list
            .iter()
            .find(|candidate| {
                candidate.model_id == item.model_id
                    && candidate.source_provider_id == item.source_provider_id
            })
            .ok_or_else(|| CommandError::internal("导入结果不属于原预览"))?;
        if !model_set.insert(&item.model_id)
            || matches!(
                candidate.state,
                PriceImportState::Protected | PriceImportState::Unsupported
            )
            || candidate.local_revision.unwrap_or(0).checked_add(1) != Some(item.revision)
            || item.revision > i64::MAX as u64
        {
            return Err(CommandError::internal("导入结果来源或修订无效"));
        }
    }
    match (&cursor.version, &cursor.import_request, &cursor.result_hash) {
        (Some(1), Some(request), Some(hash)) => {
            validate_import_request(request)?;
            if request.operation_id != operation_id
                || request.preview_id != preview.operation_id
                || request.source_hash != preview.source_hash
                || cursor.request_hash != request_hash(request)?
                || *hash != request_hash(result)?
                || request.selection_list.len() != result.imported_list.len() + result.skipped_count
                || request.selection_list.iter().any(|selection| {
                    !preview.candidate_list.iter().any(|candidate| {
                        candidate.model_id == selection.model_id
                            && candidate.source_provider_id == selection.source_provider_id
                            && !matches!(
                                candidate.state,
                                PriceImportState::Protected | PriceImportState::Unsupported
                            )
                    })
                })
                || result.imported_list.iter().any(|item| {
                    !request.selection_list.iter().any(|selection| {
                        selection.model_id == item.model_id
                            && selection.source_provider_id == item.source_provider_id
                    })
                })
            {
                return Err(CommandError::internal("价格导入原请求与结果不一致"));
            }
        }
        (None, None, None) => {} // 旧收据只展示历史，不能重新授权导入。
        _ => return Err(CommandError::internal("价格导入版本或原请求缺失")),
    }
    Ok(PriceImportTaskView {
        operation,
        request: cursor.import_request,
        result: cursor.result,
    })
}

type LocalPrice = (
    String,
    Option<u64>,
    Option<u64>,
    Option<u64>,
    Option<u64>,
    String,
    u64,
);

fn same_price(candidate: &PriceImportCandidate, local: &LocalPrice) -> bool {
    candidate.display_name == local.0
        && candidate.input_price_nano_usd == local.1
        && candidate.output_price_nano_usd == local.2
        && candidate.cache_read_price_nano_usd == local.3
        && candidate.cache_write_price_nano_usd == local.4
}

impl Database {
    pub fn pricing_import_preview_status(
        &self,
        operation_id: Uuid,
    ) -> Result<PriceImportPreviewTaskView, CommandError> {
        validate_operation_id(operation_id, 0, true)?;
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let transaction = connection.unchecked_transaction()?;
        read_preview_task(&transaction, operation_id)
    }

    pub fn pricing_import_status(
        &self,
        operation_id: Uuid,
    ) -> Result<PriceImportTaskView, CommandError> {
        validate_operation_id(operation_id, 0, true)?;
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let transaction = connection.unchecked_transaction()?;
        read_import_task(&transaction, operation_id)
    }
    pub fn pricing_import_source(
        &self,
        model_id: &str,
    ) -> Result<Option<PriceImportSourceView>, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        connection.query_row("SELECT json_extract(o.cursor_json,'$.result.sourceUrl'),json_extract(o.cursor_json,'$.result.sourceHash'),json_extract(s.value,'$.sourceProviderId'),o.created_at FROM operations o,json_each(o.cursor_json,'$.result.importedList') s JOIN model_pricing p ON p.model_id=json_extract(s.value,'$.modelId') AND p.revision=json_extract(s.value,'$.revision') WHERE p.model_id=?1 AND p.price_source='imported' AND json_extract(o.cursor_json,'$.command')='models_dev_import' ORDER BY o.created_at DESC,o.operation_id DESC LIMIT 1",[model_id],|row|Ok(PriceImportSourceView{source_url:row.get(0)?,source_hash:row.get(1)?,source_provider_id:row.get(2)?,imported_at:row.get(3)?})).optional().map_err(Into::into)
    }

    pub fn pricing_preview_replay(
        &self,
        operation_id: Uuid,
    ) -> Result<Option<PriceImportPreview>, CommandError> {
        validate_operation_id(operation_id, 0, true)?;
        match self.pricing_import_preview_status(operation_id) {
            Ok(task) => Ok(Some(task.result)),
            Err(error) if matches!(error.code, ErrorCode::NotFound) => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub fn prepare_pricing_preview(
        &self,
        mut preview: PriceImportPreview,
    ) -> Result<PriceImportPreview, CommandError> {
        validate_operation_id(preview.operation_id, 0, true)?;
        self.transaction(|transaction| {
            let hash=request_hash(&("models_dev_preview",preview.operation_id))?;
            let exists:bool=transaction.query_row("SELECT EXISTS(SELECT 1 FROM operations WHERE operation_id=?1)",[preview.operation_id.to_string()],|row|row.get(0))?;
            if exists { return Ok(read_preview_task(transaction,preview.operation_id)?.result); }
            let mut statement=transaction.prepare("SELECT model_id,display_name,input_price_per_million_nano_usd,output_price_per_million_nano_usd,cache_read_price_per_million_nano_usd,cache_write_price_per_million_nano_usd,price_source,revision FROM model_pricing")?;
            let local_map:HashMap<String,LocalPrice>=statement.query_map([],|row|Ok((row.get(0)?,(row.get(1)?,row.get(2)?,row.get(3)?,row.get(4)?,row.get(5)?,row.get(6)?,row.get(7)?))))?.collect::<Result<_,_>>()?;
            for candidate in &mut preview.candidate_list {
                if let Some(local)=local_map.get(&candidate.model_id) {
                    candidate.local_revision=Some(local.6);
                    if candidate.state==PriceImportState::Unsupported { continue; }
                    if local.5=="user" { candidate.state=PriceImportState::Protected;candidate.reason=Some("保留用户自定义价格".into()); }
                    else if same_price(candidate,local) { candidate.state=PriceImportState::Unchanged;candidate.reason=Some("与本地价格相同".into()); }
                    else { candidate.state=PriceImportState::Conflict;candidate.reason=Some("勾选后替换现有默认价".into()); }
                }
            }
            store_operation(transaction,preview.operation_id,"app",None,&hash,&preview,unix_millis()?)?;
            transaction.execute("UPDATE operations SET cursor_json=json_set(cursor_json,'$.command','models_dev_preview','$.version',1,'$.resultHash',?2) WHERE operation_id=?1",params![preview.operation_id.to_string(),request_hash(&preview)?])?;
            Ok(read_preview_task(transaction,preview.operation_id)?.result)
        })
    }

    pub fn import_pricing(
        &self,
        request: &PriceImportRequest,
    ) -> Result<PriceImportResult, CommandError> {
        validate_import_request(request)?;
        self.transaction(|transaction| {
            let hash=request_hash(request)?;
            let exists:bool=transaction.query_row("SELECT EXISTS(SELECT 1 FROM operations WHERE operation_id=?1)",[request.operation_id.to_string()],|row|row.get(0))?;
            if exists {
                let task=read_import_task(transaction,request.operation_id)?;
                if task.request.as_ref()!=Some(request) { return Err(CommandError::new(ErrorCode::OperationIdConflict,"导入原请求不一致或旧收据不可重试")); }
                return Ok(task.result);
            }
            let preview=read_preview_task(transaction,request.preview_id)?.result;
            if preview.source_hash!=request.source_hash { return Err(CommandError::conflict("价格预览哈希不匹配")); }
            let candidate_map:HashMap<_,_>=preview.candidate_list.iter().map(|candidate|((candidate.source_provider_id.as_str(),candidate.model_id.as_str()),candidate)).collect();
            let mut model_id_set=HashSet::new();
            let mut result=PriceImportResult{operation_id:request.operation_id,preview_id:request.preview_id,source_url:preview.source_url,source_hash:preview.source_hash,imported_list:Vec::new(),skipped_count:0};
            for selection in &request.selection_list {
                if !model_id_set.insert(&selection.model_id) { return Err(CommandError::invalid("同一模型只能选择一个来源")); }
                let candidate=candidate_map.get(&(selection.source_provider_id.as_str(),selection.model_id.as_str())).ok_or_else(||CommandError::invalid("选择项不属于已确认预览"))?;
                if matches!(candidate.state,PriceImportState::Protected|PriceImportState::Unsupported) { return Err(CommandError::new(ErrorCode::UnsupportedFormat,"所选条目受保护或计价规则不兼容")); }
                let local:Option<LocalPrice>=transaction.query_row("SELECT display_name,input_price_per_million_nano_usd,output_price_per_million_nano_usd,cache_read_price_per_million_nano_usd,cache_write_price_per_million_nano_usd,price_source,revision FROM model_pricing WHERE model_id=?1",[&selection.model_id],|row|Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?,row.get(4)?,row.get(5)?,row.get(6)?))).optional()?;
                if let Some(local)=&local {
                    if local.5=="user" { return Err(CommandError::conflict("模型已改为用户自定义价格，请重新预览")); }
                    if same_price(candidate,local) { result.skipped_count+=1;continue; }
                }
                if local.as_ref().map(|value|value.6)!=candidate.local_revision { return Err(CommandError::conflict("价格已在预览后改变，请重新预览")); }
                let revision=match &local {Some(local)=>local.6.checked_add(1).filter(|value|*value<=i64::MAX as u64).ok_or_else(||CommandError::invalid("价格版本溢出"))?,None=>1};
                if local.is_some() {
                    let changed = transaction.execute("UPDATE model_pricing SET display_name=?1,input_price_per_million_nano_usd=?2,output_price_per_million_nano_usd=?3,cache_read_price_per_million_nano_usd=?4,cache_write_price_per_million_nano_usd=?5,price_source='imported',revision=?6,updated_at=?7 WHERE model_id=?8 AND revision=?9 AND price_source<>'user'",params![candidate.display_name,candidate.input_price_nano_usd,candidate.output_price_nano_usd,candidate.cache_read_price_nano_usd,candidate.cache_write_price_nano_usd,revision,unix_millis()?,candidate.model_id,candidate.local_revision])?;
                    if changed != 1 { return Err(CommandError::conflict("价格提交时发生版本冲突")); }
                } else {
                    transaction.execute("INSERT INTO model_pricing(model_id,display_name,input_price_per_million_nano_usd,output_price_per_million_nano_usd,cache_read_price_per_million_nano_usd,cache_write_price_per_million_nano_usd,price_source,revision,updated_at) VALUES(?1,?2,?3,?4,?5,?6,'imported',1,?7)",params![candidate.model_id,candidate.display_name,candidate.input_price_nano_usd,candidate.output_price_nano_usd,candidate.cache_read_price_nano_usd,candidate.cache_write_price_nano_usd,unix_millis()?])?;
                }
                result.imported_list.push(ImportedPriceSource{source_provider_id:candidate.source_provider_id.clone(),model_id:candidate.model_id.clone(),revision});
            }
            store_operation(transaction,request.operation_id,"app",None,&hash,&result,unix_millis()?)?;
            transaction.execute("UPDATE operations SET cursor_json=json_set(cursor_json,'$.command','models_dev_import','$.version',1,'$.importRequest',json(?2),'$.resultHash',?3) WHERE operation_id=?1",params![request.operation_id.to_string(),serde_json::to_string(request).map_err(|_|CommandError::internal("导入原请求编码失败"))?,request_hash(&result)?])?;
            Ok(read_import_task(transaction,request.operation_id)?.result)
        })
    }
}
