use super::credential_input::CredentialInputStore;
use crate::{
    domain::{credential::*, *},
    platform::credential::{CredentialStore, SecretValue},
    repository::Database,
};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

pub struct CredentialService;

impl CredentialService {
    pub fn update(
        database: &Database,
        store: &dyn CredentialStore,
        input_store: &CredentialInputStore,
        request: CredentialUpdateRequest,
    ) -> Result<CredentialUpdateView, CommandError> {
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
        if request.provider_id.is_nil()
            || request.change_list.is_empty()
            || request.change_list.len() > 8
        {
            return Err(CommandError::invalid("凭据变更不能为空且最多包含 8 个槽位"));
        }
        let mut changed_key_set = HashSet::new();
        for edit in &request.change_list {
            if edit.kind() == &CredentialKind::CustomHeader || !edit.slot().is_empty() {
                return Err(CommandError::invalid("禁止修改未声明的凭据槽位"));
            }
            if !changed_key_set.insert(edit.kind().as_str()) {
                return Err(CommandError::invalid("同一凭据槽位不能重复修改"));
            }
        }
        let access = request
            .change_list
            .iter()
            .find(|edit| edit.kind() == &CredentialKind::OauthAccessToken);
        let refresh = request
            .change_list
            .iter()
            .find(|edit| edit.kind() == &CredentialKind::OauthRefreshToken);
        if !matches!(
            (access, refresh),
            (None, None)
                | (
                    Some(CredentialEdit::Set { .. }),
                    Some(CredentialEdit::Set { .. })
                )
                | (
                    Some(CredentialEdit::Clear { .. }),
                    Some(CredentialEdit::Clear { .. })
                )
        ) {
            return Err(CommandError::invalid(
                "OAuth Access/Refresh Token 必须同组设置或清除",
            ));
        }
        if database.credential_revision(request.provider_id)? != request.expected_revision {
            return Err(CommandError::conflict("Provider 已变化，请重新加载"));
        }
        let previous_ref_list = database.credential_refs(request.provider_id)?;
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
                CredentialEdit::Set { input_handle, .. } => {
                    let secret = input_store.take(
                        *input_handle,
                        &CredentialInputRequest {
                            provider_id: request.provider_id,
                            expected_revision: request.expected_revision,
                            kind: edit.kind().clone(),
                            slot: edit.slot().into(),
                        },
                    )?;
                    let reference = CredentialRef {
                        service: "agent-dock".into(),
                        account: format!(
                            "provider/{}/{}/{}",
                            request.provider_id,
                            edit.kind().as_str(),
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
                CredentialEdit::Clear { .. } => {
                    target_map.remove(&key);
                }
            }
        }
        let mut target_ref_list: Vec<_> = target_map.into_values().collect();
        target_ref_list.sort_by(|left, right| {
            (left.kind.as_str(), &left.slot).cmp(&(right.kind.as_str(), &right.slot))
        });
        let plan = CredentialPlan {
            operation_id: request.operation_id,
            provider_id: request.provider_id,
            expected_revision: request.expected_revision,
            delete_owner: false,
            previous_ref_list,
            target_ref_list,
            request_hash,
        };
        database.credential_prepare(&plan)?;
        for (reference, secret) in &staged_list {
            // 写入返回失败也要回读：系统密钥链可能已经保存条目，但响应在返回前中断。
            let write_result = store.set(reference, secret);
            let read_result = store.get(reference);
            match read_result {
                Ok(Some(value)) if value.bytes() == secret.bytes() => {}
                _ => {
                    database.credential_abort(plan.operation_id)?;
                    return Err(write_result.err().unwrap_or_else(|| {
                        CommandError::new(
                            ErrorCode::KeychainUnavailable,
                            "新凭据写入后回读不一致，请恢复后重新输入",
                        )
                    }));
                }
            }
        }
        let result = (|| {
            database.credential_mark_staged(plan.operation_id)?;
            let revision = database.credential_commit_refs(&plan)?;
            let cleanup_required = Self::cleanup(database, store, &plan)?;
            Ok(CredentialUpdateView {
                operation_id: plan.operation_id,
                provider_id: plan.provider_id,
                revision,
                cleanup_required,
            })
        })();
        if result.is_err() {
            database.credential_recovery(plan.operation_id)?;
        }
        result
    }

    pub fn delete_provider(
        database: &Database,
        store: &dyn CredentialStore,
        request: &ProviderDeleteRequest,
    ) -> Result<(), CommandError> {
        let _guard = database
            .credential_write_lock
            .lock()
            .map_err(|_| CommandError::internal("凭据操作锁不可用"))?;
        validate_operation_id(
            request.operation_id,
            request.expected_revision,
            request.confirm,
        )?;
        let request_hash = Database::credential_request_hash(request)?;
        if database
            .credential_replay::<()>(request.operation_id, &request_hash)?
            .is_some()
        {
            return Ok(());
        }
        let plan = CredentialPlan {
            operation_id: request.operation_id,
            provider_id: request.provider_id,
            expected_revision: request.expected_revision,
            delete_owner: true,
            previous_ref_list: database.credential_refs(request.provider_id)?,
            target_ref_list: Vec::new(),
            request_hash,
        };
        database.credential_prepare(&plan)?;
        let result = (|| {
            database.credential_mark_staged(plan.operation_id)?;
            database.credential_commit_refs(&plan)?;
            Self::cleanup(database, store, &plan)?;
            Ok(())
        })();
        if result.is_err() {
            database.credential_recovery(plan.operation_id)?;
        }
        result
    }

    fn cleanup(
        database: &Database,
        store: &dyn CredentialStore,
        plan: &CredentialPlan,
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
        database.credential_finish(plan, cleanup_required)?;
        Ok(cleanup_required)
    }

    pub fn recover(
        database: &Database,
        store: &dyn CredentialStore,
    ) -> Result<CredentialRecoveryView, CommandError> {
        let _guard = database
            .credential_write_lock
            .lock()
            .map_err(|_| CommandError::internal("凭据操作锁不可用"))?;
        let operation_id_list = database.credential_pending_ids()?;
        for operation_id in &operation_id_list {
            if Self::recover_one(database, store, *operation_id).is_err() {
                database.credential_recovery(*operation_id)?;
            }
        }
        let pending_count = database.credential_pending_ids()?.len();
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
        let Some((plan, phase, abort_required)) = database.credential_pending_plan(operation_id)?
        else {
            return Ok(());
        };
        let revision = match database.credential_revision(plan.provider_id) {
            Ok(value) => Some(value),
            Err(error) if matches!(error.code, ErrorCode::NotFound) => None,
            Err(error) => return Err(error),
        };
        let current_ref_list = database.credential_refs(plan.provider_id)?;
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
                        "当前凭据不可读取，请重新认证",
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
                "Provider 状态与凭据恢复计划不一致",
            ));
        }
        // 新引用完整时前滚；需要回滚时必须先证明旧凭据仍有效。
        let mut complete = true;
        for binding in &plan.target_ref_list {
            if store.get(&binding.reference)?.is_none() {
                complete = false;
            }
        }
        if complete && !abort_required {
            database.credential_mark_staged(operation_id)?;
            database.credential_commit_refs(&plan)?;
            Self::cleanup(database, store, &plan)?;
        } else {
            for binding in &plan.previous_ref_list {
                if store.get(&binding.reference)?.is_none() {
                    return Err(CommandError::new(
                        ErrorCode::RecoveryRequired,
                        "旧凭据不可读取",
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
            database.credential_rollback(&plan)?;
        }
        Ok(())
    }

    pub fn status(
        database: &Database,
        store: &dyn CredentialStore,
        provider_id: Uuid,
    ) -> Result<CredentialProviderStatusView, CommandError> {
        let _guard = database
            .credential_write_lock
            .lock()
            .map_err(|_| CommandError::internal("凭据操作锁不可用"))?;
        let revision = database.credential_revision(provider_id)?;
        let mut slot_list = Vec::new();
        for binding in database.credential_refs(provider_id)? {
            binding.validate(provider_id)?;
            slot_list.push(CredentialStatusView {
                kind: binding.kind,
                slot: binding.slot,
                readable: store.get(&binding.reference)?.is_some(),
            });
        }
        Ok(CredentialProviderStatusView {
            provider_id,
            revision,
            pending: database.credential_pending(provider_id)?,
            slot_list,
        })
    }
}
