use super::{
    Database,
    provider_repository::{
        ensure_no_credential_pending, ensure_provider_unreferenced,
        invalidate_provider_verification, request_hash,
    },
};
use crate::domain::{CommandError, ErrorCode, credential::*, unix_millis};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Serialize, de::DeserializeOwned};
use uuid::Uuid;

pub(super) fn read_refs(
    connection: &Connection,
    provider_id: Uuid,
) -> Result<Vec<CredentialBinding>, CommandError> {
    let mut statement = connection.prepare("SELECT credential_kind,slot,keychain_service,keychain_account FROM provider_credentials WHERE provider_id=?1 ORDER BY credential_kind,slot")?;
    let row_list = statement
        .query_map([provider_id.to_string()], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    row_list
        .into_iter()
        .map(|(kind, slot, service, account)| {
            Ok(CredentialBinding {
                kind: serde_json::from_value(serde_json::Value::String(kind))
                    .map_err(|_| CommandError::internal("凭据类型无效"))?,
                slot,
                reference: CredentialRef { service, account },
            })
        })
        .collect()
}

impl Database {
    pub fn credential_refs(
        &self,
        provider_id: Uuid,
    ) -> Result<Vec<CredentialBinding>, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        read_refs(&connection, provider_id)
    }

    pub fn credential_revision(&self, provider_id: Uuid) -> Result<u64, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        connection
            .query_row(
                "SELECT revision FROM providers WHERE id=?1",
                [provider_id.to_string()],
                |row| row.get(0),
            )
            .optional()?
            .ok_or_else(|| CommandError::not_found("Provider 不存在"))
    }

    pub fn credential_pending(&self, provider_id: Uuid) -> Result<bool, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        Ok(connection.query_row("SELECT EXISTS(SELECT 1 FROM credential_pending_operations WHERE owner_kind='provider' AND owner_id=?1)", [provider_id.to_string()], |row| row.get(0))?)
    }

    pub fn credential_request_hash(request: &impl Serialize) -> Result<String, CommandError> {
        request_hash(request)
    }

    pub fn credential_replay<T: DeserializeOwned>(
        &self,
        operation_id: Uuid,
        hash: &str,
    ) -> Result<Option<T>, CommandError> {
        self.transaction(|transaction| {
            let cursor: Option<String> = transaction
                .query_row(
                    "SELECT cursor_json FROM operations WHERE operation_id=?1",
                    [operation_id.to_string()],
                    |row| row.get(0),
                )
                .optional()?;
            let Some(cursor) = cursor else {
                return Ok(None);
            };
            let cursor: serde_json::Value = serde_json::from_str(&cursor)
                .map_err(|_| CommandError::internal("凭据操作结果无法读取"))?;
            if cursor
                .get("requestHash")
                .and_then(serde_json::Value::as_str)
                != Some(hash)
            {
                return Err(CommandError::new(
                    ErrorCode::OperationIdConflict,
                    "同一 operation ID 已用于不同操作参数",
                ));
            }
            if let Some(error) = cursor.get("error") {
                return Err(serde_json::from_value(error.clone())
                    .map_err(|_| CommandError::internal("凭据操作错误无法读取"))?);
            }
            match cursor.get("result") {
                Some(value) => Ok(Some(
                    serde_json::from_value(value.clone())
                        .map_err(|_| CommandError::internal("凭据操作结果类型不匹配"))?,
                )),
                None => Err(CommandError::new(
                    ErrorCode::OperationInProgress,
                    "凭据操作尚未完成，请查询状态或恢复",
                )),
            }
        })
    }

    pub fn credential_prepare(&self, plan: &CredentialPlan) -> Result<(), CommandError> {
        for binding in plan.previous_ref_list.iter().chain(&plan.target_ref_list) {
            binding.validate(plan.provider_id)?;
        }
        if plan.expected_revision >= i64::MAX as u64
            || (plan.delete_owner && !plan.target_ref_list.is_empty())
        {
            return Err(CommandError::invalid("凭据计划版本或删除目标无效"));
        }
        self.transaction(|transaction| {
            let now = unix_millis()?;
            let exists: bool = transaction.query_row("SELECT EXISTS(SELECT 1 FROM operations WHERE operation_id=?1)", [plan.operation_id.to_string()], |row| row.get(0))?;
            if exists { return Err(CommandError::new(ErrorCode::OperationIdConflict, "凭据操作 ID 已存在")); }
            ensure_no_credential_pending(transaction, plan.provider_id)?;
            let revision: Option<u64> = transaction.query_row("SELECT revision FROM providers WHERE id=?1", [plan.provider_id.to_string()], |row| row.get(0)).optional()?;
            if revision != Some(plan.expected_revision) { return Err(CommandError::conflict("Provider 已变化，请重新加载")); }
            if read_refs(transaction, plan.provider_id)? != plan.previous_ref_list { return Err(CommandError::conflict("凭据引用已变化")); }
            if plan.delete_owner { ensure_provider_unreferenced(transaction, plan.provider_id)?; }
            let cursor = serde_json::json!({"requestHash":plan.request_hash,"credentialPlan":plan}).to_string();
            transaction.execute("INSERT INTO operations(operation_id,operation_kind,owner_kind,owner_id,phase,status,recovery_state,cursor_json,created_at,updated_at) VALUES(?1,'credential','provider',?2,'preparing','accepted','pending',?3,?4,?4)", params![plan.operation_id.to_string(),plan.provider_id.to_string(),cursor,now])?;
            transaction.execute("INSERT INTO credential_pending_operations(operation_id,owner_kind,owner_id,operation_type,previous_refs_json,target_refs_json,phase,created_at,updated_at) VALUES(?1,'provider',?2,?3,?4,?5,'prepared',?6,?6)", params![plan.operation_id.to_string(),plan.provider_id.to_string(),if plan.delete_owner {"delete"} else {"update"},serde_json::to_string(&plan.previous_ref_list).map_err(|_| CommandError::internal("引用编码失败"))?,serde_json::to_string(&plan.target_ref_list).map_err(|_| CommandError::internal("引用编码失败"))?,now])?;
            Ok(())
        })
    }

    pub fn credential_mark_staged(&self, operation_id: Uuid) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            let changed = transaction.execute("UPDATE credential_pending_operations SET phase='secrets_staged',updated_at=?2 WHERE operation_id=?1 AND phase IN ('prepared','recovery_required','secrets_staged')", params![operation_id.to_string(),unix_millis()?])?;
            if changed != 1 { return Err(CommandError::conflict("凭据操作阶段已变化")); }
            transaction.execute("UPDATE operations SET phase='transferring',status='running',updated_at=?2 WHERE operation_id=?1",params![operation_id.to_string(),unix_millis()?])?;
            Ok(())
        })
    }

    pub fn credential_commit_refs(&self, plan: &CredentialPlan) -> Result<u64, CommandError> {
        self.transaction(|transaction| {
            let valid: bool = transaction.query_row("SELECT EXISTS(SELECT 1 FROM credential_pending_operations p JOIN operations o USING(operation_id) WHERE p.operation_id=?1 AND p.owner_kind='provider' AND p.owner_id=?2 AND p.operation_type=?3 AND p.phase='secrets_staged' AND json_extract(o.cursor_json,'$.abortRequired') IS NOT 1 AND json_extract(o.cursor_json,'$.credentialPlan')=json(?4) AND p.previous_refs_json=?5 AND p.target_refs_json=?6)",params![plan.operation_id.to_string(),plan.provider_id.to_string(),if plan.delete_owner {"delete"} else {"update"},serde_json::json!(plan).to_string(),serde_json::to_string(&plan.previous_ref_list).map_err(|_|CommandError::internal("旧引用编码失败"))?,serde_json::to_string(&plan.target_ref_list).map_err(|_|CommandError::internal("新引用编码失败"))?],|row|row.get(0))?;
            if !valid { return Err(CommandError::conflict("凭据提交计划或阶段不匹配")); }
            let revision: Option<u64> = transaction.query_row("SELECT revision FROM providers WHERE id=?1", [plan.provider_id.to_string()], |row| row.get(0)).optional()?;
            if revision != Some(plan.expected_revision) || read_refs(transaction,plan.provider_id)? != plan.previous_ref_list { return Err(CommandError::conflict("Provider 版本或凭据已变化")); }
            let next = plan.expected_revision.checked_add(1).filter(|value| *value <= i64::MAX as u64).ok_or_else(|| CommandError::invalid("Provider 版本溢出"))?;
            if plan.delete_owner { ensure_provider_unreferenced(transaction,plan.provider_id)?; }
            let now = unix_millis()?;
            transaction.execute("DELETE FROM provider_credentials WHERE provider_id=?1",[plan.provider_id.to_string()])?;
            if plan.delete_owner {
                transaction.execute("DELETE FROM providers WHERE id=?1",[plan.provider_id.to_string()])?;
                transaction.execute("DELETE FROM settings WHERE key=?1", [super::provider_qualification_repository::qualification_key(plan.provider_id)])?;
            } else {
                for binding in &plan.target_ref_list {
                    transaction.execute("INSERT INTO provider_credentials(provider_id,credential_kind,slot,keychain_service,keychain_account,revision,updated_at) VALUES(?1,?2,?3,?4,?5,0,?6)",params![plan.provider_id.to_string(),binding.kind.as_str(),binding.slot,binding.reference.service,binding.reference.account,now])?;
                }
                transaction.execute("UPDATE providers SET revision=?2,updated_at=?3 WHERE id=?1",params![plan.provider_id.to_string(),next,now])?;
                if plan.previous_ref_list != plan.target_ref_list {
                    invalidate_provider_verification(transaction, plan.provider_id)?;
                }
            }
            transaction.execute("UPDATE credential_pending_operations SET phase='database_committed',updated_at=?2 WHERE operation_id=?1",params![plan.operation_id.to_string(),now])?;
            transaction.execute("UPDATE operations SET phase='committing',status='committed',revision=?2,recovery_state='pending',updated_at=?3 WHERE operation_id=?1",params![plan.operation_id.to_string(),next,now])?;
            Ok(next)
        })
    }

    pub fn credential_finish(
        &self,
        plan: &CredentialPlan,
        cleanup_failed: bool,
    ) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            // 兼容升级前已提交引用、尚未完成清理的计划，恢复不能保留旧代际核验。
            if !plan.delete_owner && plan.previous_ref_list != plan.target_ref_list {
                invalidate_provider_verification(transaction, plan.provider_id)?;
            }
            let now = unix_millis()?;
            let result = if plan.delete_owner { serde_json::Value::Null } else { serde_json::to_value(CredentialUpdateView {operation_id:plan.operation_id,provider_id:plan.provider_id,revision:plan.expected_revision+1,cleanup_required:cleanup_failed}).map_err(|_|CommandError::internal("凭据结果编码失败"))? };
            transaction.execute("UPDATE operations SET cursor_json=json_insert(cursor_json,'$.result',json(?2)),phase=?3,status=?4,cleanup_status=?5,recovery_state=?6,completed_at=?7,updated_at=?7 WHERE operation_id=?1",params![plan.operation_id.to_string(),result.to_string(),if cleanup_failed {"cleaning"} else {"completed"},if cleanup_failed {"committed"} else {"completed"},if cleanup_failed {"failed"} else {"completed"},if cleanup_failed {"pending"} else {"completed"},now])?;
            if cleanup_failed {
                transaction.execute("UPDATE credential_pending_operations SET phase='cleanup_required',updated_at=?2 WHERE operation_id=?1",params![plan.operation_id.to_string(),now])?;
            } else {
                transaction.execute("DELETE FROM credential_pending_operations WHERE operation_id=?1",[plan.operation_id.to_string()])?;
            }
            Ok(())
        })
    }

    pub fn credential_rollback(&self, plan: &CredentialPlan) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            if read_refs(transaction,plan.provider_id)? != plan.previous_ref_list { return Err(CommandError::conflict("无法证明旧凭据仍生效")); }
            let error = CommandError::new(ErrorCode::CredentialConflict,"凭据上传未完整保存，已保留旧凭据，请重新输入");
            transaction.execute("UPDATE operations SET phase='completed',status='rolled_back',cleanup_status='completed',recovery_state='completed',cursor_json=json_set(cursor_json,'$.error',json(?2)),updated_at=?3,completed_at=?3 WHERE operation_id=?1",params![plan.operation_id.to_string(),serde_json::to_string(&error).map_err(|_|CommandError::internal("错误编码失败"))?,unix_millis()?])?;
            transaction.execute("DELETE FROM credential_pending_operations WHERE operation_id=?1",[plan.operation_id.to_string()])?;
            Ok(())
        })
    }

    pub fn credential_recovery(&self, operation_id: Uuid) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            transaction.execute("UPDATE credential_pending_operations SET phase='recovery_required',updated_at=?2 WHERE operation_id=?1",params![operation_id.to_string(),unix_millis()?])?;
            transaction.execute("UPDATE operations SET phase='recovery_required',status='recovery_required',recovery_state='required',updated_at=?2 WHERE operation_id=?1",params![operation_id.to_string(),unix_millis()?])?;
            Ok(())
        })
    }

    pub fn credential_abort(&self, operation_id: Uuid) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            transaction.execute("UPDATE operations SET cursor_json=json_set(cursor_json,'$.abortRequired',json('true')) WHERE operation_id=?1",[operation_id.to_string()])?;
            Ok(())
        })?;
        self.credential_recovery(operation_id)
    }

    pub fn credential_pending_ids(&self) -> Result<Vec<Uuid>, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let mut statement = connection.prepare("SELECT operation_id FROM credential_pending_operations WHERE owner_kind='provider' ORDER BY created_at,operation_id")?;
        let id_list = statement
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        id_list
            .into_iter()
            .map(|id| Uuid::parse_str(&id).map_err(|_| CommandError::internal("凭据操作 ID 无效")))
            .collect()
    }

    pub fn credential_pending_plan(
        &self,
        operation_id: Uuid,
    ) -> Result<Option<(CredentialPlan, String, bool)>, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let row: Option<(String,String,String,String,String,String)> = connection.query_row("SELECT p.owner_id,p.operation_type,p.previous_refs_json,p.target_refs_json,p.phase,o.cursor_json FROM credential_pending_operations p JOIN operations o USING(operation_id) WHERE p.operation_id=?1 AND p.owner_kind='provider'",[operation_id.to_string()],|row|Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?,row.get(4)?,row.get(5)?))).optional()?;
        let Some((owner, kind, previous, target, phase, cursor)) = row else {
            return Ok(None);
        };
        let cursor: serde_json::Value = serde_json::from_str(&cursor)
            .map_err(|_| CommandError::internal("凭据计划无法读取"))?;
        let plan: CredentialPlan =
            serde_json::from_value(cursor.get("credentialPlan").cloned().unwrap_or_default())
                .map_err(|_| {
                    CommandError::new(
                        ErrorCode::RecoveryRequired,
                        "旧凭据计划缺少恢复元数据，请重新认证",
                    )
                })?;
        let previous: Vec<CredentialBinding> = serde_json::from_str(&previous)
            .map_err(|_| CommandError::internal("旧引用无法读取"))?;
        let target: Vec<CredentialBinding> =
            serde_json::from_str(&target).map_err(|_| CommandError::internal("新引用无法读取"))?;
        if plan.operation_id != operation_id
            || plan.provider_id.to_string() != owner
            || plan.delete_owner != (kind == "delete")
            || plan.previous_ref_list != previous
            || plan.target_ref_list != target
            || plan.expected_revision >= i64::MAX as u64
            || cursor
                .get("requestHash")
                .and_then(serde_json::Value::as_str)
                != Some(plan.request_hash.as_str())
        {
            return Err(CommandError::new(
                ErrorCode::RecoveryRequired,
                "凭据恢复元数据不一致",
            ));
        }
        for binding in previous.iter().chain(&target) {
            binding.validate(plan.provider_id)?;
        }
        Ok(Some((
            plan,
            phase,
            cursor
                .get("abortRequired")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false),
        )))
    }
}
