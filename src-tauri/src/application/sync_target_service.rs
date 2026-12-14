use super::credential_input::CredentialInputStore;
use crate::{
    domain::{CommandError, ErrorCode, credential::*, sync_target::*, validate_operation_id},
    platform::credential::{CredentialStore, SecretValue},
    repository::Database,
};
use std::collections::{BTreeMap, HashSet};
use uuid::Uuid;

pub struct SyncTargetService;
impl SyncTargetService {
    pub fn validate_sync_request(
        database: &Database,
        request: &crate::domain::sync::SyncRequest,
    ) -> Result<(), CommandError> {
        use crate::domain::sync::SyncTarget;
        request.validate()?;
        let (record, revision) = database
            .sync_target_record(request.target.target_id())
            .map_err(|error| {
                if matches!(error.code, ErrorCode::NotFound) {
                    CommandError::invalid("同步目标尚未登记")
                } else {
                    error
                }
            })?;
        if !matches!(
            (&request.target, &record.config),
            (SyncTarget::Webdav { .. }, SyncTargetConfig::Webdav { .. })
                | (SyncTarget::S3 { .. }, SyncTargetConfig::S3 { .. })
        ) {
            return Err(CommandError::invalid("同步目标类型不匹配"));
        }
        if revision != request.expected_revision {
            return Err(CommandError::conflict("同步目标已变化，请重新加载"));
        }
        if database.sync_target_pending(request.target.target_id())? {
            return Err(CommandError::new(
                ErrorCode::RecoveryRequired,
                "同步目标凭据需要先恢复",
            ));
        }
        Ok(())
    }

    pub fn list(database: &Database) -> Result<Vec<SyncTargetView>, CommandError> {
        database.sync_target_list()
    }

    pub fn save(
        database: &Database,
        request: &SyncTargetWriteRequest,
    ) -> Result<SyncTargetView, CommandError> {
        validate_operation_id(
            request.operation_id,
            request.expected_revision,
            request.confirm,
        )?;
        if request.target_id.get_version_num() != 4
            || request.expected_revision >= i64::MAX as u64
            || request.name.trim().is_empty()
            || request.name.len() > 128
            || request.name.chars().any(char::is_control)
        {
            return Err(CommandError::invalid("同步目标 ID、名称或版本无效"));
        }
        request.config.validate()?;
        database.save_sync_target(request)
    }

    pub fn status(
        database: &Database,
        store: &dyn CredentialStore,
        target_id: Uuid,
    ) -> Result<SyncCredentialStatusView, CommandError> {
        let _guard = database
            .credential_write_lock
            .lock()
            .map_err(|_| CommandError::internal("凭据操作锁不可用"))?;
        let (record, revision) = database.sync_target_record(target_id)?;
        let mut slot_list = Vec::new();
        for binding in record.credential_ref_list {
            slot_list.push(CredentialStatusView {
                kind: binding.kind,
                slot: binding.slot,
                readable: store.get(&binding.reference)?.is_some(),
            });
        }
        Ok(SyncCredentialStatusView {
            target_id,
            revision,
            pending: database.sync_target_pending(target_id)?,
            slot_list,
        })
    }

    pub fn update_credential(
        database: &Database,
        store: &dyn CredentialStore,
        input_store: &CredentialInputStore,
        request: SyncCredentialUpdateRequest,
    ) -> Result<SyncCredentialUpdateView, CommandError> {
        let _guard = database
            .credential_write_lock
            .lock()
            .map_err(|_| CommandError::internal("凭据操作锁不可用"))?;
        validate_operation_id(
            request.operation_id,
            request.expected_revision,
            request.confirm,
        )?;
        let hash = Database::credential_request_hash(&request)?;
        if let Some(view) = database.credential_replay(request.operation_id, &hash)? {
            return Ok(view);
        }
        if request.change_list.is_empty() || request.change_list.len() > 2 {
            return Err(CommandError::invalid("同步凭据变更须包含 1～2 个槽位"));
        }
        let (record, revision) = database.sync_target_record(request.target_id)?;
        if revision != request.expected_revision {
            return Err(CommandError::conflict("同步目标已变化，请重新加载"));
        }
        let mut slot_set = HashSet::new();
        for edit in &request.change_list {
            if record.config.slot_kind(edit.slot()).as_ref() != Some(edit.kind())
                || !slot_set.insert(edit.slot())
            {
                return Err(CommandError::invalid("同步凭据槽位未声明、类型不符或重复"));
            }
        }
        let mut target_map: BTreeMap<_, _> = record
            .credential_ref_list
            .iter()
            .cloned()
            .map(|binding| (binding.slot.clone(), binding))
            .collect();
        let mut staged_list: Vec<(CredentialRef, SecretValue)> = Vec::new();
        for edit in &request.change_list {
            match edit {
                CredentialEdit::Set { input_handle, .. } => {
                    let secret = input_store.take_sync(
                        *input_handle,
                        &SyncCredentialInputRequest {
                            target_id: request.target_id,
                            expected_revision: request.expected_revision,
                            slot: edit.slot().into(),
                        },
                    )?;
                    let reference = CredentialRef {
                        service: "agent-dock".into(),
                        account: format!(
                            "sync/{}/{}/{}",
                            request.target_id,
                            edit.slot(),
                            Uuid::new_v4()
                        ),
                    };
                    target_map.insert(
                        edit.slot().into(),
                        CredentialBinding {
                            kind: edit.kind().clone(),
                            slot: edit.slot().into(),
                            reference: reference.clone(),
                        },
                    );
                    staged_list.push((reference, secret));
                }
                CredentialEdit::Clear { .. } => {
                    target_map.remove(edit.slot());
                }
            }
        }
        let plan = SyncCredentialPlan {
            operation_id: request.operation_id,
            target_id: request.target_id,
            expected_revision: request.expected_revision,
            delete_owner: false,
            previous_ref_list: record.credential_ref_list,
            target_ref_list: target_map.into_values().collect(),
            request_hash: hash,
        };
        database.sync_credential_prepare(&plan)?;
        for (reference, secret) in &staged_list {
            let write_result = store.set(reference, secret);
            if !matches!(store.get(reference), Ok(Some(value)) if value.bytes() == secret.bytes()) {
                database.credential_abort(plan.operation_id)?;
                return Err(write_result.err().unwrap_or_else(|| {
                    CommandError::new(
                        ErrorCode::KeychainUnavailable,
                        "同步凭据回读不一致，请先恢复再重新输入",
                    )
                }));
            }
        }
        let result = (|| {
            database.credential_mark_staged(plan.operation_id)?;
            database.sync_credential_commit(&plan)?;
            Self::cleanup(database, store, &plan)
        })();
        if result.is_err() {
            database.credential_recovery(plan.operation_id)?;
        }
        result
    }

    pub fn delete(
        database: &Database,
        store: &dyn CredentialStore,
        request: &SyncTargetDeleteRequest,
    ) -> Result<SyncCredentialUpdateView, CommandError> {
        let _guard = database
            .credential_write_lock
            .lock()
            .map_err(|_| CommandError::internal("凭据操作锁不可用"))?;
        validate_operation_id(
            request.operation_id,
            request.expected_revision,
            request.confirm,
        )?;
        let hash = Database::credential_request_hash(request)?;
        if let Some(view) = database.credential_replay(request.operation_id, &hash)? {
            return Ok(view);
        }
        let (record, _) = database.sync_target_record(request.target_id)?;
        let plan = SyncCredentialPlan {
            operation_id: request.operation_id,
            target_id: request.target_id,
            expected_revision: request.expected_revision,
            delete_owner: true,
            previous_ref_list: record.credential_ref_list,
            target_ref_list: Vec::new(),
            request_hash: hash,
        };
        database.sync_credential_prepare(&plan)?;
        let result = (|| {
            database.credential_mark_staged(plan.operation_id)?;
            database.sync_credential_commit(&plan)?;
            Self::cleanup(database, store, &plan)
        })();
        if result.is_err() {
            database.credential_recovery(plan.operation_id)?;
        }
        result
    }

    pub fn recover(
        database: &Database,
        store: &dyn CredentialStore,
    ) -> Result<CredentialRecoveryView, CommandError> {
        let _guard = database
            .credential_write_lock
            .lock()
            .map_err(|_| CommandError::internal("凭据操作锁不可用"))?;
        let plan_list = database.sync_credential_pending_plans()?;
        for (plan, phase, abort_required) in &plan_list {
            if Self::recover_one(database, store, plan, phase, *abort_required).is_err() {
                database.credential_recovery(plan.operation_id)?;
            }
        }
        let pending_count = database.sync_credential_pending_plans()?.len();
        Ok(CredentialRecoveryView {
            completed_count: plan_list.len().saturating_sub(pending_count),
            pending_count,
        })
    }

    fn recover_one(
        database: &Database,
        store: &dyn CredentialStore,
        plan: &SyncCredentialPlan,
        phase: &str,
        abort_required: bool,
    ) -> Result<(), CommandError> {
        let current = match database.sync_target_record(plan.target_id) {
            Ok(value) => Some(value),
            Err(error) if matches!(error.code, ErrorCode::NotFound) => None,
            Err(error) => return Err(error),
        };
        let committed = if plan.delete_owner {
            current.is_none()
        } else {
            current.as_ref().is_some_and(|(record, revision)| {
                *revision == plan.expected_revision + 1
                    && record.credential_ref_list == plan.target_ref_list
            })
        };
        if committed {
            for binding in &plan.target_ref_list {
                if store.get(&binding.reference)?.is_none() {
                    return Err(CommandError::new(
                        ErrorCode::RecoveryRequired,
                        "当前同步凭据不可读，请重新认证",
                    ));
                }
            }
            Self::cleanup(database, store, plan)?;
            return Ok(());
        }
        if phase == "database_committed"
            || phase == "cleanup_required"
            || !current.as_ref().is_some_and(|(record, revision)| {
                *revision == plan.expected_revision
                    && record.credential_ref_list == plan.previous_ref_list
            })
        {
            return Err(CommandError::new(
                ErrorCode::RecoveryRequired,
                "同步目标与恢复计划不一致",
            ));
        }
        let mut complete = true;
        for binding in &plan.target_ref_list {
            if store.get(&binding.reference)?.is_none() {
                complete = false;
            }
        }
        if complete && !abort_required {
            database.credential_mark_staged(plan.operation_id)?;
            database.sync_credential_commit(plan)?;
            Self::cleanup(database, store, plan)?;
        } else {
            for binding in &plan.previous_ref_list {
                if store.get(&binding.reference)?.is_none() {
                    return Err(CommandError::new(
                        ErrorCode::RecoveryRequired,
                        "旧同步凭据不可读，保留现场",
                    ));
                }
            }
            for binding in &plan.target_ref_list {
                if !plan
                    .previous_ref_list
                    .iter()
                    .any(|old| old.reference == binding.reference)
                {
                    store.delete(&binding.reference)?;
                }
            }
            database.sync_credential_rollback(plan)?;
        }
        Ok(())
    }

    fn cleanup(
        database: &Database,
        store: &dyn CredentialStore,
        plan: &SyncCredentialPlan,
    ) -> Result<SyncCredentialUpdateView, CommandError> {
        let mut cleanup_failed = false;
        for binding in &plan.previous_ref_list {
            if !plan
                .target_ref_list
                .iter()
                .any(|target| target.reference == binding.reference)
                && store.delete(&binding.reference).is_err()
            {
                cleanup_failed = true;
            }
        }
        database.sync_credential_finish(plan, cleanup_failed)
    }
}
