use super::credential_input::CredentialInputStore;
use crate::{
    domain::{CommandError, ErrorCode, credential::*, mcp::*, *},
    platform::credential::{CredentialStore, SecretValue},
    repository::Database,
};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

pub struct McpCredentialService;

impl McpCredentialService {
    pub fn update(
        database: &Database,
        store: &dyn CredentialStore,
        input_store: &CredentialInputStore,
        request: McpCredentialUpdateRequest,
    ) -> Result<McpCredentialUpdateView, CommandError> {
        let _guard = database
            .credential_write_lock
            .lock()
            .map_err(|_| CommandError::internal("凭据操作锁不可用"))?;
        validate_operation_id(
            request.operation_id,
            request.expected_revision,
            request.confirm,
        )?;
        let request_hash = Database::credential_request_hash(&request)?;
        if let Some(view) = database.credential_replay(request.operation_id, &request_hash)? {
            return Ok(view);
        }
        if request.mcp_id.is_nil()
            || request.change_list.is_empty()
            || request.change_list.len() > 16
        {
            return Err(CommandError::invalid(
                "MCP 凭据变更不能为空且最多包含 16 个槽位",
            ));
        }
        let mcp = database.get_mcp(request.mcp_id)?;
        if mcp.revision != request.expected_revision {
            return Err(CommandError::conflict("MCP 已变化，请重新加载"));
        }
        let declared_map: HashMap<String, CredentialKind> = mcp
            .config
            .credential_slot_list
            .into_iter()
            .map(|slot| {
                let kind = serde_json::from_value(serde_json::Value::String(slot.kind))
                    .map_err(|_| CommandError::invalid("MCP 凭据槽位类型无效"))?;
                Ok((slot.slot, kind))
            })
            .collect::<Result<HashMap<_, _>, CommandError>>()?;
        let mut changed_key_set = HashSet::new();
        for edit in &request.change_list {
            let declared_kind = declared_map
                .get(edit.slot())
                .ok_or_else(|| CommandError::invalid("MCP 凭据槽位未声明"))?;
            if declared_kind != edit.kind()
                || edit.slot().is_empty()
                || edit.slot().len() > 80
                || edit
                    .slot()
                    .chars()
                    .any(|value| !value.is_ascii_alphanumeric() && value != '_' && value != '-')
                || !changed_key_set.insert((edit.kind().as_str(), edit.slot()))
            {
                return Err(CommandError::invalid("MCP 凭据槽位或类型无效"));
            }
        }
        let previous_ref_list = database.mcp_credential_refs(request.mcp_id)?;
        let mut target_map: HashMap<(String, String), CredentialBinding> = previous_ref_list
            .iter()
            .cloned()
            .map(|binding| {
                (
                    (binding.kind.as_str().into(), binding.slot.clone()),
                    binding,
                )
            })
            .collect();
        let mut staged_list: Vec<(CredentialRef, SecretValue)> = Vec::new();
        for edit in &request.change_list {
            let key = (edit.kind().as_str().to_owned(), edit.slot().to_owned());
            match edit {
                McpCredentialEdit::Set { input_handle, .. } => {
                    let secret = input_store.take_mcp(
                        *input_handle,
                        &McpCredentialInputRequest {
                            mcp_id: request.mcp_id,
                            expected_revision: request.expected_revision,
                            kind: edit.kind().clone(),
                            slot: edit.slot().into(),
                        },
                    )?;
                    let reference = CredentialRef {
                        service: "agent-dock".into(),
                        account: format!(
                            "mcp/{}/{}/{}",
                            request.mcp_id,
                            edit.slot(),
                            Uuid::new_v4()
                        ),
                    };
                    target_map.insert(
                        key,
                        CredentialBinding {
                            kind: edit.kind().clone(),
                            slot: edit.slot().into(),
                            reference: reference.clone(),
                        },
                    );
                    staged_list.push((reference, secret));
                }
                McpCredentialEdit::Clear { .. } => {
                    target_map.remove(&key);
                }
            }
        }
        let mut target_ref_list: Vec<_> = target_map.into_values().collect();
        target_ref_list.sort_by(|left, right| left.slot.cmp(&right.slot));
        let plan = McpCredentialPlan {
            operation_id: request.operation_id,
            mcp_id: request.mcp_id,
            expected_revision: request.expected_revision,
            delete_owner: false,
            previous_ref_list,
            target_ref_list,
            request_hash,
        };
        database.mcp_credential_prepare(&plan)?;
        for (reference, secret) in &staged_list {
            let write_result = store.set(reference, secret);
            let read_result = store.get(reference);
            match read_result {
                Ok(Some(value)) if value.bytes() == secret.bytes() => {}
                _ => {
                    database.credential_abort(plan.operation_id)?;
                    return Err(write_result.err().unwrap_or_else(|| {
                        CommandError::new(
                            ErrorCode::KeychainUnavailable,
                            "新 MCP 凭据写入后回读不一致，请恢复后重新输入",
                        )
                    }));
                }
            }
        }
        let result = (|| {
            database.credential_mark_staged(plan.operation_id)?;
            let revision = database.mcp_credential_commit_refs(&plan)?;
            let cleanup_required = Self::cleanup(database, store, &plan)?;
            Ok(McpCredentialUpdateView {
                operation_id: plan.operation_id,
                mcp_id: plan.mcp_id,
                revision,
                cleanup_required,
            })
        })();
        if result.is_err() {
            database.credential_recovery(plan.operation_id)?;
        }
        result
    }

    pub fn delete(
        database: &Database,
        store: &dyn CredentialStore,
        operation_id: Uuid,
        mcp_id: Uuid,
        expected_revision: u64,
        confirm: bool,
    ) -> Result<(), CommandError> {
        let _guard = database
            .credential_write_lock
            .lock()
            .map_err(|_| CommandError::internal("凭据操作锁不可用"))?;
        validate_operation_id(operation_id, expected_revision, confirm)?;
        let request_hash = Database::credential_request_hash(&serde_json::json!({
            "operationId": operation_id,
            "mcpId": mcp_id,
            "expectedRevision": expected_revision,
            "confirm": confirm
        }))?;
        if database
            .credential_replay::<()>(operation_id, &request_hash)?
            .is_some()
        {
            return Ok(());
        }
        let plan = McpCredentialPlan {
            operation_id,
            mcp_id,
            expected_revision,
            delete_owner: true,
            previous_ref_list: database.mcp_credential_refs(mcp_id)?,
            target_ref_list: Vec::new(),
            request_hash,
        };
        database.mcp_credential_prepare(&plan)?;
        let result = (|| {
            database.credential_mark_staged(plan.operation_id)?;
            database.mcp_credential_commit_refs(&plan)?;
            Self::cleanup(database, store, &plan)?;
            Ok(())
        })();
        if result.is_err() {
            database.credential_recovery(plan.operation_id)?;
        }
        result
    }

    pub fn status(
        database: &Database,
        store: &dyn CredentialStore,
        mcp_id: Uuid,
    ) -> Result<McpCredentialStatusView, CommandError> {
        let _guard = database
            .credential_write_lock
            .lock()
            .map_err(|_| CommandError::internal("凭据操作锁不可用"))?;
        let revision = database.mcp_credential_revision(mcp_id)?;
        let mut slot_list = Vec::new();
        for binding in database.mcp_credential_refs(mcp_id)? {
            binding.validate_mcp(mcp_id)?;
            slot_list.push(CredentialStatusView {
                kind: binding.kind,
                slot: binding.slot,
                readable: store.get(&binding.reference)?.is_some(),
            });
        }
        Ok(McpCredentialStatusView {
            mcp_id,
            revision,
            pending: database.mcp_credential_pending(mcp_id)?,
            slot_list,
        })
    }

    pub fn recover(
        database: &Database,
        store: &dyn CredentialStore,
    ) -> Result<CredentialRecoveryView, CommandError> {
        let _guard = database
            .credential_write_lock
            .lock()
            .map_err(|_| CommandError::internal("凭据操作锁不可用"))?;
        let operation_id_list = database.mcp_credential_pending_ids()?;
        for operation_id in &operation_id_list {
            if Self::recover_one(database, store, *operation_id).is_err() {
                database.credential_recovery(*operation_id)?;
            }
        }
        let pending_count = database.mcp_credential_pending_ids()?.len();
        Ok(CredentialRecoveryView {
            completed_count: operation_id_list.len().saturating_sub(pending_count),
            pending_count,
        })
    }

    fn recover_one(
        database: &Database,
        store: &dyn CredentialStore,
        operation_id: Uuid,
    ) -> Result<(), CommandError> {
        let Some((plan, phase, abort_required)) =
            database.mcp_credential_pending_plan(operation_id)?
        else {
            return Ok(());
        };
        let revision = match database.mcp_credential_revision(plan.mcp_id) {
            Ok(value) => Some(value),
            Err(error) if matches!(error.code, ErrorCode::NotFound) => None,
            Err(error) => return Err(error),
        };
        let current_ref_list = if revision.is_some() {
            database.mcp_credential_refs(plan.mcp_id)?
        } else {
            Vec::new()
        };
        let committed = if plan.delete_owner {
            revision.is_none() && current_ref_list.is_empty()
        } else {
            revision == Some(plan.expected_revision + 1) && current_ref_list == plan.target_ref_list
        };
        if committed {
            for binding in &plan.target_ref_list {
                if store.get(&binding.reference)?.is_none() {
                    return Err(CommandError::new(
                        ErrorCode::RecoveryRequired,
                        "当前 MCP 凭据不可读取，请重新认证",
                    ));
                }
            }
            Self::cleanup(database, store, &plan)?;
            return Ok(());
        }
        if phase == "database_committed"
            || phase == "cleanup_required"
            || revision != Some(plan.expected_revision)
            || current_ref_list != plan.previous_ref_list
        {
            return Err(CommandError::new(
                ErrorCode::RecoveryRequired,
                "MCP 状态与凭据恢复计划不一致",
            ));
        }
        let mut complete = true;
        for binding in &plan.target_ref_list {
            if store.get(&binding.reference)?.is_none() {
                complete = false;
            }
        }
        if complete && !abort_required {
            database.credential_mark_staged(operation_id)?;
            database.mcp_credential_commit_refs(&plan)?;
            Self::cleanup(database, store, &plan)?;
        } else {
            for binding in &plan.previous_ref_list {
                if store.get(&binding.reference)?.is_none() {
                    return Err(CommandError::new(
                        ErrorCode::RecoveryRequired,
                        "旧 MCP 凭据不可读取",
                    ));
                }
            }
            for binding in &plan.target_ref_list {
                if !plan
                    .previous_ref_list
                    .iter()
                    .any(|previous| previous.reference == binding.reference)
                {
                    store.delete(&binding.reference)?;
                }
            }
            database.mcp_credential_rollback(&plan)?;
        }
        Ok(())
    }

    fn cleanup(
        database: &Database,
        store: &dyn CredentialStore,
        plan: &McpCredentialPlan,
    ) -> Result<bool, CommandError> {
        let mut cleanup_required = false;
        for binding in &plan.previous_ref_list {
            if !plan
                .target_ref_list
                .iter()
                .any(|target| target.reference == binding.reference)
                && store.delete(&binding.reference).is_err()
            {
                cleanup_required = true;
            }
        }
        database.mcp_credential_finish(plan, cleanup_required)?;
        Ok(cleanup_required)
    }
}
