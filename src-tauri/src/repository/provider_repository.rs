use super::Database;
use crate::{domain::*, platform::filesystem::sha256_bytes};
use rusqlite::{Connection, OptionalExtension, Row, Transaction, params};
use serde::{Serialize, de::DeserializeOwned};
use std::collections::HashSet;
use uuid::Uuid;

const PROVIDER_SELECT: &str = "SELECT p.id,p.name,p.name_zh,p.category,p.protocol,p.base_url,p.auth_type,p.route_eligibility,p.verification_state,p.enabled,p.sort_order,p.revision, (SELECT json_group_array(model_id) FROM provider_models WHERE provider_id=p.id) FROM providers p";

impl Database {
    pub fn list_providers(
        &self,
        query: Option<&str>,
        cursor: Option<&str>,
        limit: u32,
    ) -> Result<Page<ProviderView>, CommandError> {
        if !(1..=200).contains(&limit) || query.is_some_and(|value| value.chars().count() > 200) {
            return Err(CommandError::invalid(
                "分页大小必须为 1～200，搜索最多 200 个字符",
            ));
        }
        let offset = cursor
            .map(|value| value.parse::<u32>())
            .transpose()
            .map_err(|_| CommandError::invalid("分页游标无效"))?
            .unwrap_or(0);
        let next_offset = offset
            .checked_add(limit)
            .ok_or_else(|| CommandError::invalid("分页游标超出范围"))?;
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let sql = format!(
            "{PROVIDER_SELECT} WHERE (?1 IS NULL OR instr(lower(p.name),lower(?1))>0 OR instr(lower(COALESCE(p.name_zh,'')),lower(?1))>0 OR instr(lower(p.base_url),lower(?1))>0 OR EXISTS(SELECT 1 FROM provider_models m WHERE m.provider_id=p.id AND instr(lower(m.model_id),lower(?1))>0)) ORDER BY p.sort_order,p.name,p.id LIMIT ?2 OFFSET ?3"
        );
        let mut statement = connection.prepare(&sql)?;
        let mut item_list = statement
            .query_map(params![query, limit + 1, offset], read_provider)?
            .collect::<Result<Vec<_>, _>>()?;
        let has_more = item_list.len() > limit as usize;
        item_list.truncate(limit as usize);
        for provider in &mut item_list {
            super::provider_qualification_repository::apply_summary(&connection, provider)?;
        }
        Ok(Page {
            items: item_list,
            has_more,
            next_cursor: has_more.then(|| next_offset.to_string()),
        })
    }

    pub fn get_provider(&self, id: Uuid) -> Result<ProviderView, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let mut provider = find_provider(&connection, id)?;
        super::provider_qualification_repository::apply_summary(&connection, &mut provider)?;
        Ok(provider)
    }

    pub fn save_provider(
        &self,
        request: &ProviderWriteRequest,
    ) -> Result<ProviderView, CommandError> {
        self.transaction(|transaction| Self::save_provider_in_transaction(transaction, request))
    }

    pub(crate) fn save_provider_in_transaction(
        transaction: &Transaction<'_>,
        request: &ProviderWriteRequest,
    ) -> Result<ProviderView, CommandError> {
        let request_hash = request_hash(request)?;
        if let Some(result) =
            operation_result::<ProviderView>(transaction, request.operation_id, &request_hash)?
        {
            return Ok(result);
        }
        let view = Self::write_provider_in_transaction(transaction, request)?;
        store_operation(
            transaction,
            request.operation_id,
            "provider",
            Some(view.provider_id),
            &request_hash,
            &view,
            unix_millis()?,
        )?;
        Ok(view)
    }

    pub(super) fn write_provider_in_transaction(
        transaction: &Transaction<'_>,
        request: &ProviderWriteRequest,
    ) -> Result<ProviderView, CommandError> {
        let now = unix_millis()?;
        let provider_id = request.provider_id.unwrap_or_else(Uuid::new_v4);
        let id = provider_id.to_string();
        if request.provider_id.is_some() {
            ensure_no_credential_pending(transaction, provider_id)?;
            let current = find_provider(transaction, provider_id)?;
            if current.revision != request.expected_revision || current.revision >= i64::MAX as u64
            {
                return Err(CommandError::conflict(
                    "Provider 版本已变化或达到上限，请重新加载",
                ));
            }
            super::provider_preset_repository::mark_user_fields(
                transaction,
                &current,
                &request.patch,
            )?;
            let connection_changed = sql_enum(&current.category)?
                != sql_enum(&request.patch.category)?
                || current.protocol != request.patch.protocol
                || current.base_url != request.patch.base_url
                || current.auth_type != request.patch.auth_type;
            if !request.patch.enabled {
                let active: bool = transaction.query_row("SELECT EXISTS(SELECT 1 FROM tool_bindings WHERE current_provider_id=?1 OR direct_provider_id=?1 OR route_provider_id=?1) OR EXISTS(SELECT 1 FROM routing_members WHERE provider_id=?1 AND enabled=1)",[&id],|row|row.get(0))?;
                if active {
                    return Err(CommandError::conflict(
                        "当前生效的 Provider 必须先切换或退出路由才能禁用",
                    ));
                }
            }
            let changed = transaction.execute("UPDATE providers SET name=?2,name_zh=?3,category=?4,protocol=?5,base_url=?6,auth_type=?7,enabled=?8,revision=revision+1,updated_at=?9 WHERE id=?1 AND revision=?10",
                    params![id, request.patch.name,request.patch.name_zh,sql_enum(&request.patch.category)?,sql_enum(&request.patch.protocol)?,request.patch.base_url,sql_enum(&request.patch.auth_type)?,request.patch.enabled,now,request.expected_revision])?;
            if changed != 1 {
                if transaction
                    .query_row("SELECT 1 FROM providers WHERE id=?1", [&id], |_| Ok(()))
                    .optional()?
                    .is_none()
                {
                    return Err(CommandError::not_found("Provider 不存在"));
                }
                return Err(CommandError::conflict(
                    "Provider 已被其他操作修改，请重新加载",
                ));
            }
            if connection_changed {
                invalidate_provider_verification(transaction, provider_id)?;
            }
            // 在模型变更事务内保留现有能力、价格和被绑定模型，不能先全删再重建。
            let model_set: HashSet<&str> =
                request.patch.models.iter().map(String::as_str).collect();
            let old_model_list = {
                let mut statement = transaction
                    .prepare("SELECT model_id FROM provider_models WHERE provider_id=?1")?;
                statement
                    .query_map([&id], |row| row.get::<_, String>(0))?
                    .collect::<Result<Vec<_>, _>>()?
            };
            for model in old_model_list {
                if model_set.contains(model.as_str()) {
                    continue;
                }
                let referenced: bool = transaction.query_row("SELECT EXISTS(SELECT 1 FROM routing_model_aliases WHERE provider_id=?1 AND model_id=?2) OR EXISTS(SELECT 1 FROM tool_provider_bindings b,json_tree(b.model_mapping_json) j WHERE b.provider_id=?1 AND j.type='text' AND j.atom=?2)", params![id,model], |row| row.get(0))?;
                if referenced {
                    return Err(CommandError::conflict(
                        "模型被工具映射或聚合别名引用，请先移除引用",
                    ));
                }
                transaction.execute(
                    "DELETE FROM provider_models WHERE provider_id=?1 AND model_id=?2",
                    params![id, model],
                )?;
            }
        } else {
            transaction.execute("INSERT INTO providers(id,name,name_zh,category,protocol,base_url,auth_type,enabled,sort_order,created_at,updated_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,(SELECT COALESCE(MAX(sort_order),-1)+1 FROM providers),?9,?9)",
                    params![id,request.patch.name,request.patch.name_zh,sql_enum(&request.patch.category)?,sql_enum(&request.patch.protocol)?,request.patch.base_url,sql_enum(&request.patch.auth_type)?,request.patch.enabled,now])?;
        }
        if request.provider_id.is_some() {
            let alias_conflict: bool = transaction.query_row(
                "SELECT EXISTS(SELECT 1 FROM routing_members r JOIN routing_model_aliases a ON a.tool_id=r.tool_id WHERE r.provider_id=?1 AND r.member_type='aggregation' AND r.enabled=1 AND r.is_default=1 AND a.alias IN (SELECT value FROM json_each(?2)))",
                params![id,serde_json::to_string(&request.patch.models).map_err(|_| CommandError::internal("Provider模型列表编码失败"))?], |row| row.get(0),
            )?;
            if alias_conflict {
                return Err(CommandError::new(
                    ErrorCode::PathConflict,
                    "默认Provider的原始模型与聚合别名重名，请先调整别名",
                ));
            }
        }
        for model in &request.patch.models {
            transaction.execute("INSERT INTO provider_models(id,provider_id,model_id) VALUES(?1,?2,?3) ON CONFLICT(provider_id,model_id) DO NOTHING",params![Uuid::new_v4().to_string(),id,model])?;
        }
        find_provider(transaction, provider_id)
    }

    pub fn import_providers(
        &self,
        operation_id: Uuid,
        patch_list: &[ProviderPatch],
    ) -> Result<ProviderImportResult, CommandError> {
        self.transaction(|transaction| {
            Self::import_providers_in_transaction(transaction, operation_id, patch_list)
        })
    }

    pub(crate) fn import_providers_in_transaction(
        transaction: &Transaction<'_>,
        operation_id: Uuid,
        patch_list: &[ProviderPatch],
    ) -> Result<ProviderImportResult, CommandError> {
        let request_hash = request_hash(&("provider_import", operation_id, patch_list))?;
        if let Some(result) =
            operation_result::<ProviderImportResult>(transaction, operation_id, &request_hash)?
        {
            return Ok(result);
        }
        let now = unix_millis()?;
        let mut imported_list = Vec::new();
        let mut skipped_count = 0_u32;
        for patch in patch_list {
            let category = sql_enum(&patch.category)?;
            let protocol = sql_enum(&patch.protocol)?;
            let auth_type = sql_enum(&patch.auth_type)?;
            let candidate_id_list = {
                let mut statement = transaction.prepare(
                    "SELECT id FROM providers WHERE name=?1 AND base_url=?2 AND category=?3 AND protocol=?4 AND auth_type=?5 AND enabled=?6",
                )?;
                statement
                    .query_map(
                        params![
                            patch.name,
                            patch.base_url,
                            category,
                            protocol,
                            auth_type,
                            patch.enabled
                        ],
                        |row| row.get::<_, String>(0),
                    )?
                    .collect::<Result<Vec<_>, _>>()?
            };
            let mut expected = patch.models.clone();
            expected.sort();
            let mut is_duplicate = false;
            for id in candidate_id_list {
                let mut statement = transaction.prepare(
                    "SELECT model_id FROM provider_models WHERE provider_id=?1 ORDER BY model_id",
                )?;
                let model_list = statement
                    .query_map([id], |row| row.get::<_, String>(0))?
                    .collect::<Result<Vec<_>, _>>()?;
                if model_list == expected {
                    is_duplicate = true;
                    break;
                }
            }
            if is_duplicate {
                skipped_count = skipped_count.saturating_add(1);
                continue;
            }
            let provider_id = Uuid::new_v4();
            let id = provider_id.to_string();
            transaction.execute(
                "INSERT INTO providers(id,name,name_zh,category,protocol,base_url,auth_type,enabled,sort_order,created_at,updated_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,(SELECT COALESCE(MAX(sort_order),-1)+1 FROM providers),?9,?9)",
                params![
                    id,
                    patch.name,
                    patch.name_zh,
                    category,
                    protocol,
                    patch.base_url,
                    auth_type,
                    patch.enabled,
                    now
                ],
            )?;
            for model in &patch.models {
                transaction.execute(
                    "INSERT INTO provider_models(id,provider_id,model_id) VALUES(?1,?2,?3)",
                    params![Uuid::new_v4().to_string(), id, model],
                )?;
            }
            imported_list.push(find_provider(transaction, provider_id)?);
        }
        let result = ProviderImportResult {
            operation_id,
            imported_list,
            skipped_count,
        };
        store_operation(
            transaction,
            operation_id,
            "app",
            None,
            &request_hash,
            &result,
            now,
        )?;
        Ok(result)
    }

    pub fn reorder_providers(
        &self,
        request: &ProviderReorderRequest,
    ) -> Result<Vec<ProviderView>, CommandError> {
        self.transaction(|transaction| {
            let request_hash = request_hash(request)?;
            if let Some(result) = operation_result::<Vec<ProviderView>>(transaction,request.operation_id,&request_hash)? { return Ok(result); }
            let count: usize = transaction.query_row("SELECT COUNT(*) FROM providers",[],|row|row.get(0))?;
            if count != request.item_list.len() { return Err(CommandError::conflict("排序必须包含当前所有 Provider，请重新加载")); }
            let now = unix_millis()?;
            let mut view_list = Vec::with_capacity(count);
            for (order,item) in request.item_list.iter().enumerate() {
                ensure_no_credential_pending(transaction, item.provider_id)?;
                let changed = transaction.execute("UPDATE providers SET sort_order=?1,revision=revision+1,updated_at=?2 WHERE id=?3 AND revision=?4",params![order as i64,now,item.provider_id.to_string(),item.expected_revision])?;
                if changed != 1 { return Err(CommandError::conflict("Provider 顺序或版本已变化，请重新加载")); }
                view_list.push(find_provider(transaction,item.provider_id)?);
            }
            store_operation(transaction,request.operation_id,"app",None,&request_hash,&view_list,now)?;
            Ok(view_list)
        })
    }
}

pub(super) fn invalidate_provider_verification(
    connection: &Connection,
    provider_id: Uuid,
) -> Result<(), CommandError> {
    // 核验依据绑定原连接和凭据代际，失效必须与业务修改一起提交或回滚。
    connection.execute(
        "UPDATE providers SET route_eligibility='unknown',verification_state='unverified',verified_at=NULL,verification_source=NULL WHERE id=?1 AND (route_eligibility<>'unknown' OR verification_state<>'unverified' OR verified_at IS NOT NULL OR verification_source IS NOT NULL)",
        [provider_id.to_string()],
    )?;
    super::provider_qualification_repository::invalidate_qualification(connection, provider_id)?;
    Ok(())
}

pub(super) fn ensure_no_credential_pending(
    connection: &Connection,
    provider_id: Uuid,
) -> Result<(), CommandError> {
    let pending: bool = connection.query_row("SELECT EXISTS(SELECT 1 FROM credential_pending_operations WHERE owner_kind='provider' AND owner_id=?1)", [provider_id.to_string()], |row| row.get(0))?;
    if pending {
        return Err(CommandError::new(
            ErrorCode::RecoveryRequired,
            "Provider 有未完成的凭据操作，请先恢复",
        ));
    }
    Ok(())
}

pub(super) fn ensure_provider_unreferenced(
    connection: &Connection,
    provider_id: Uuid,
) -> Result<(), CommandError> {
    let referenced: bool = connection.query_row("SELECT EXISTS(SELECT 1 FROM pending_operations WHERE target_provider_id=?1) OR EXISTS(SELECT 1 FROM tool_bindings WHERE current_provider_id=?1 OR direct_provider_id=?1 OR route_provider_id=?1) OR EXISTS(SELECT 1 FROM tool_provider_bindings WHERE provider_id=?1) OR EXISTS(SELECT 1 FROM routing_members WHERE provider_id=?1) OR EXISTS(SELECT 1 FROM routing_model_aliases WHERE provider_id=?1) OR EXISTS(SELECT 1 FROM project_snapshots p,json_tree(p.provider_snapshot_json) j WHERE j.type='text' AND j.atom=?1)", [provider_id.to_string()], |row| row.get(0))?;
    if referenced {
        return Err(CommandError::conflict(
            "Provider 正被工具、路由或项目引用，请先切换或移除引用",
        ));
    }
    Ok(())
}

pub(super) fn find_provider(
    connection: &Connection,
    id: Uuid,
) -> Result<ProviderView, CommandError> {
    connection
        .query_row(
            &format!("{PROVIDER_SELECT} WHERE p.id=?1"),
            [id.to_string()],
            read_provider,
        )
        .optional()?
        .ok_or_else(|| CommandError::not_found("Provider 不存在"))
}

fn read_provider(row: &Row<'_>) -> rusqlite::Result<ProviderView> {
    Ok(ProviderView {
        provider_id: decode(row, 0)?,
        name: row.get(1)?,
        name_zh: row.get(2)?,
        category: decode(row, 3)?,
        protocol: decode(row, 4)?,
        base_url: row.get(5)?,
        auth_type: decode(row, 6)?,
        route_eligibility: decode(row, 7)?,
        verification_state: decode(row, 8)?,
        enabled: row.get(9)?,
        sort_order: row.get(10)?,
        revision: row.get(11)?,
        models: serde_json::from_str(&row.get::<_, String>(12)?).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(
                12,
                rusqlite::types::Type::Text,
                Box::new(error),
            )
        })?,
    })
}

pub(super) fn decode<T: DeserializeOwned>(row: &Row<'_>, index: usize) -> rusqlite::Result<T> {
    serde_json::from_value(serde_json::Value::String(row.get(index)?)).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(
            index,
            rusqlite::types::Type::Text,
            Box::new(error),
        )
    })
}
pub(super) fn sql_enum(value: &impl Serialize) -> Result<String, CommandError> {
    serde_json::to_value(value)
        .map_err(|_| CommandError::internal("枚举编码失败"))?
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| CommandError::internal("枚举编码无效"))
}

pub(super) fn request_hash(request: &impl Serialize) -> Result<String, CommandError> {
    let bytes =
        serde_json::to_vec(request).map_err(|_| CommandError::invalid("操作参数编码失败"))?;
    Ok(sha256_bytes(&bytes))
}

pub(super) fn operation_result<T: DeserializeOwned>(
    transaction: &Transaction<'_>,
    id: Uuid,
    hash: &str,
) -> Result<Option<T>, CommandError> {
    let cursor: Option<String> = transaction
        .query_row(
            "SELECT cursor_json FROM operations WHERE operation_id=?1",
            [id.to_string()],
            |row| row.get(0),
        )
        .optional()?;
    let Some(cursor) = cursor else {
        return Ok(None);
    };
    let value: serde_json::Value =
        serde_json::from_str(&cursor).map_err(|_| CommandError::internal("操作结果无法读取"))?;
    if value.get("requestHash").and_then(serde_json::Value::as_str) != Some(hash) {
        return Err(CommandError::new(
            ErrorCode::OperationIdConflict,
            "同一 operation ID 已用于不同操作参数",
        ));
    }
    let result = value.get("result").ok_or_else(|| {
        CommandError::new(ErrorCode::OperationInProgress, "操作尚未形成持久化结果")
    })?;
    Ok(Some(serde_json::from_value(result.clone()).map_err(
        |_| CommandError::internal("操作结果类型不匹配"),
    )?))
}

pub(super) fn store_operation(
    transaction: &Transaction<'_>,
    id: Uuid,
    owner_kind: &str,
    owner_id: Option<Uuid>,
    hash: &str,
    result: &impl Serialize,
    now: i64,
) -> Result<(), CommandError> {
    let cursor = serde_json::json!({"requestHash":hash,"result":result}).to_string();
    transaction.execute("INSERT INTO operations(operation_id,operation_kind,owner_kind,owner_id,phase,status,cursor_json,created_at,updated_at,completed_at) VALUES(?1,'config_publish',?2,?3,'completed','committed',?4,?5,?5,?5)",params![id.to_string(),owner_kind,owner_id.map(|id|id.to_string()),cursor,now])?;
    Ok(())
}
