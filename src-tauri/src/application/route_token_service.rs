use crate::{
    config::contract,
    domain::{
        CommandError, ErrorCode, OperationAccepted, ToolId,
        credential::{CredentialRecoveryView, CredentialRef},
        route_token::*,
    },
    platform::{
        credential::{CredentialStore, SecretValue, generate_route_token},
        filesystem::sha256_bytes,
    },
    repository::Database,
};
use uuid::Uuid;

pub struct RouteTokenService;

fn auth_mode(tool_id: &ToolId) -> Result<String, CommandError> {
    validate_tool(tool_id)?;
    let contract = contract::catalog()?
        .into_iter()
        .find(|contract| contract.tool_id == *tool_id)
        .ok_or_else(|| CommandError::not_found("工具契约不存在"))?;
    if !matches!(
        contract.route_auth.as_str(),
        "header_token" | "api_key_token"
    ) {
        return Err(CommandError::new(
            ErrorCode::UnsupportedVersion,
            "此工具未声明可准备的路由令牌槽位",
        ));
    }
    Ok(contract.route_auth)
}

fn read_secret(
    store: &dyn CredentialStore,
    reference: &CredentialRef,
) -> Result<Option<SecretValue>, CommandError> {
    store.get(reference).map_err(|_| {
        CommandError::new(ErrorCode::KeychainUnavailable, "系统密钥链无法读取路由令牌")
    })
}

fn token_matches(secret: &SecretValue, hash: &str) -> bool {
    secret.bytes().len() == 64
        && secret.bytes().iter().all(|byte| byte.is_ascii_hexdigit())
        && sha256_bytes(secret.bytes()) == hash
}

impl RouteTokenService {
    pub fn status(
        database: &Database,
        store: &dyn CredentialStore,
        tool_id: &ToolId,
    ) -> Result<RouteTokenStatusView, CommandError> {
        let mode = auth_mode(tool_id)?;
        let _guard = database
            .credential_write_lock
            .lock()
            .map_err(|_| CommandError::internal("凭据操作锁不可用"))?;
        let current = database.route_token_current(tool_id)?;
        let pending_operation_id = database.route_token_pending_id(tool_id)?;
        let is_readable = if let Some(record) = &current {
            read_secret(store, &record.reference)?.is_some_and(|secret| !secret.bytes().is_empty())
        } else {
            false
        };
        Ok(RouteTokenStatusView {
            tool_id: tool_id.clone(),
            revision: current.as_ref().map(|record| record.revision),
            auth_mode: current
                .as_ref()
                .map_or(mode, |record| record.auth_mode.clone()),
            state: if pending_operation_id.is_some() {
                RouteTokenState::RecoveryRequired
            } else if current.is_none() {
                RouteTokenState::Absent
            } else if is_readable {
                RouteTokenState::Ready
            } else {
                RouteTokenState::Unreadable
            },
            pending_operation_id,
        })
    }

    pub fn prepare(
        database: &Database,
        store: &dyn CredentialStore,
        request: &RouteTokenWriteRequest,
    ) -> Result<RouteTokenWriteView, CommandError> {
        request.validate()?;
        let _guard = database
            .credential_write_lock
            .lock()
            .map_err(|_| CommandError::internal("凭据操作锁不可用"))?;
        if let Some(view) = database.route_token_replay(request)? {
            return Ok(view);
        }
        let mode = auth_mode(&request.tool_id)?;
        let previous = database.route_token_current(&request.tool_id)?;
        if previous.as_ref().map(|record| record.revision) != request.expected_revision {
            return Err(CommandError::conflict("路由令牌修订已变化，请重新加载"));
        }
        let secret = generate_route_token()?;
        let plan = RouteTokenPlan {
            request: request.clone(),
            request_hash: Database::credential_request_hash(request)?,
            previous,
            target: RouteTokenRecord {
                auth_mode: mode,
                reference: CredentialRef {
                    service: "agent-dock".into(),
                    account: format!("route/{}/{}", request.tool_id.as_str(), Uuid::new_v4()),
                },
                revision: request.expected_revision.unwrap_or(0) + 1,
            },
            target_sha256: sha256_bytes(secret.bytes()),
        };
        database.route_token_begin(&plan)?;
        let result = (|| {
            // 写入返回错误可能已落盘；只回读新引用，不重新设置或覆盖旧槽位。
            let _write_result = store.set(&plan.target.reference, &secret);
            let saved = read_secret(store, &plan.target.reference)?;
            if !saved
                .as_ref()
                .is_some_and(|saved| token_matches(saved, &plan.target_sha256))
            {
                return Err(CommandError::new(
                    ErrorCode::KeychainUnavailable,
                    "新路由令牌回读未通过，已保留恢复计划",
                ));
            }
            database.credential_mark_staged(request.operation_id)?;
            database.route_token_commit(&plan)?;
            Self::cleanup(database, store, &plan)
        })();
        result.map_err(|mut error| {
            let _ = database.route_token_recovery(request.operation_id);
            error.operation_id = Some(request.operation_id);
            error
        })
    }

    fn cleanup(
        database: &Database,
        store: &dyn CredentialStore,
        plan: &RouteTokenPlan,
    ) -> Result<RouteTokenWriteView, CommandError> {
        if database.route_token_current(&plan.request.tool_id)? != Some(plan.target.clone()) {
            return Err(CommandError::new(
                ErrorCode::RecoveryRequired,
                "当前路由令牌与清理计划不一致",
            ));
        }
        let mut cleanup_required = false;
        if let Some(previous) = &plan.previous {
            database.route_token_ensure_unused(&previous.reference)?;
            cleanup_required = store.delete(&previous.reference).is_err();
            if !cleanup_required {
                cleanup_required = !matches!(read_secret(store, &previous.reference), Ok(None));
            }
        }
        database.route_token_finish(plan, cleanup_required)
    }

    fn recover_one(
        database: &Database,
        store: &dyn CredentialStore,
        operation_id: Uuid,
    ) -> Result<String, CommandError> {
        let Some((plan, phase)) = database.route_token_plan(operation_id)? else {
            return database.route_token_outcome(operation_id);
        };
        let current = database.route_token_current(&plan.request.tool_id)?;
        let target = read_secret(store, &plan.target.reference)?;
        let is_complete = target
            .as_ref()
            .is_some_and(|secret| token_matches(secret, &plan.target_sha256));
        if current == Some(plan.target.clone()) {
            if !is_complete {
                return Err(CommandError::new(
                    ErrorCode::RecoveryRequired,
                    "已提交路由令牌不可读取，需要重新关联",
                ));
            }
            return Ok(if Self::cleanup(database, store, &plan)?.cleanup_required {
                "cleanup_required"
            } else {
                "completed"
            }
            .into());
        }
        if current != plan.previous
            || matches!(phase.as_str(), "database_committed" | "cleanup_required")
        {
            return Err(CommandError::new(
                ErrorCode::RecoveryRequired,
                "路由令牌状态与恢复计划不一致",
            ));
        }
        if is_complete {
            database.credential_mark_staged(operation_id)?;
            database.route_token_commit(&plan)?;
            return Ok(if Self::cleanup(database, store, &plan)?.cleanup_required {
                "cleanup_required"
            } else {
                "completed"
            }
            .into());
        }
        if let Some(previous) = &plan.previous {
            if !read_secret(store, &previous.reference)?
                .is_some_and(|secret| !secret.bytes().is_empty())
            {
                return Err(CommandError::new(
                    ErrorCode::RecoveryRequired,
                    "旧路由令牌不可读取，停止清理",
                ));
            }
        }
        database.route_token_ensure_unused(&plan.target.reference)?;
        store.delete(&plan.target.reference).map_err(|_| {
            CommandError::new(ErrorCode::KeychainUnavailable, "无法清理未提交的路由令牌")
        })?;
        if read_secret(store, &plan.target.reference)?.is_some() {
            return Err(CommandError::new(
                ErrorCode::RecoveryRequired,
                "新路由令牌清理未能核实",
            ));
        }
        database.route_token_rollback(&plan)?;
        Ok("rolled_back".into())
    }

    pub fn recover_operation(
        database: &Database,
        store: &dyn CredentialStore,
        request: &RouteTokenRecoveryRequest,
    ) -> Result<OperationAccepted, CommandError> {
        if request.operation_id.get_version_num() != 4 || !request.confirm {
            return Err(CommandError::invalid("令牌恢复需要有效操作ID及明确确认"));
        }
        let _guard = database
            .credential_write_lock
            .lock()
            .map_err(|_| CommandError::internal("凭据操作锁不可用"))?;
        match Self::recover_one(database, store, request.operation_id) {
            Ok(status) => Ok(OperationAccepted {
                operation_id: request.operation_id,
                status,
            }),
            Err(mut error) => {
                let _ = database.route_token_recovery(request.operation_id);
                error.operation_id = Some(request.operation_id);
                Err(error)
            }
        }
    }

    pub fn recover(
        database: &Database,
        store: &dyn CredentialStore,
    ) -> Result<CredentialRecoveryView, CommandError> {
        let _guard = database
            .credential_write_lock
            .lock()
            .map_err(|_| CommandError::internal("凭据操作锁不可用"))?;
        let operation_id_list = database.route_token_pending_ids()?;
        for operation_id in &operation_id_list {
            if Self::recover_one(database, store, *operation_id).is_err() {
                database.route_token_recovery(*operation_id)?;
            }
        }
        let pending_count = database.route_token_pending_ids()?.len();
        Ok(CredentialRecoveryView {
            completed_count: operation_id_list.len().saturating_sub(pending_count),
            pending_count,
        })
    }
}
