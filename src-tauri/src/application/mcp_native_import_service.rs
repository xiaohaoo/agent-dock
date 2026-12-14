use super::mcp_native_parser::{NativeMcpCandidate, parse};
use crate::{
    application::cli_service::CliService,
    config::{contract, reader},
    domain::{CommandError, ErrorCode, credential::*, mcp::native::*, validate_operation_id},
    platform::credential::CredentialStore,
    repository::Database,
};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

struct PreviewEntry {
    expires_at: Instant,
    byte_size: usize,
    candidate_list: Vec<(Uuid, NativeMcpCandidate)>,
}
#[derive(Default)]
pub(crate) struct NativeMcpImporter {
    preview_map: Arc<Mutex<HashMap<Uuid, PreviewEntry>>>,
}

impl NativeMcpImporter {
    /// 从已登记且已核实版本的工具 MCP 文件创建同一导入预览。
    ///
    /// 读取范围完全由编译期契约决定；未核实版本、路径或格式只读失败，
    /// 不把数据库绑定状态当作工具文件已同步。
    pub fn discover(
        &self,
        database: &Database,
        paths: &crate::platform::AppPaths,
        store: &dyn CredentialStore,
        tool_id: crate::domain::ToolId,
    ) -> Result<NativeMcpDiscoveryPreview, CommandError> {
        let tool_contract = contract::catalog()?
            .into_iter()
            .find(|item| item.tool_id == tool_id)
            .ok_or_else(|| CommandError::not_found("工具契约不存在"))?;
        if tool_contract.capabilities.mcp != crate::domain::CapabilityState::Verified {
            return Err(CommandError::new(
                ErrorCode::UnsupportedVersion,
                "该工具的 MCP 原生格式尚未核实",
            ));
        }
        let projection = tool_contract.mcp_user_projection.as_ref().ok_or_else(|| {
            CommandError::new(
                ErrorCode::UnsupportedVersion,
                "该工具没有已核实的 MCP 原生配置路径",
            )
        })?;
        if projection.platform != crate::platform::tool_paths::current_platform()
            || !matches!(
                projection.format.as_str(),
                "claude_user_mcp_v1" | "gemini_user_mcp_v1" | "codex_user_mcp_v1"
            )
        {
            return Err(CommandError::new(
                ErrorCode::UnsupportedVersion,
                "该平台或 MCP 原生格式尚未核实",
            ));
        }
        let cli = CliService::resolve_for_tool(database, paths, &tool_id)?;
        tool_contract.verify_observed_version(Some(&cli.version))?;
        cli.verify_current(database)?;
        let target = crate::platform::tool_paths::resolve(&tool_id, &projection.path_template)?;
        let (payload, config_hash) = reader::read_source(&target)?;
        if payload.is_empty() || payload.len() > 2 * 1024 * 1024 {
            return Err(CommandError::new(
                ErrorCode::BodyTooLarge,
                "原生 MCP 配置不能为空且最多 2MiB",
            ));
        }
        let preview = if projection.format == "codex_user_mcp_v1" {
            self.preview_codex(database, store, &payload)?
        } else {
            self.preview(database, store, &payload)?
        };
        Ok(NativeMcpDiscoveryPreview {
            tool_id,
            path_id: projection.path_id.clone(),
            observed_version: cli.version,
            config_hash,
            preview,
        })
    }

    pub fn preview_codex(
        &self,
        database: &Database,
        store: &dyn CredentialStore,
        payload: &[u8],
    ) -> Result<NativeMcpPreview, CommandError> {
        let converted = crate::config::codex_mcp::import(payload)?;
        self.preview(database, store, converted.bytes())
    }

    pub fn preview(
        &self,
        database: &Database,
        store: &dyn CredentialStore,
        payload: &[u8],
    ) -> Result<NativeMcpPreview, CommandError> {
        let candidate_list = parse(payload)?
            .into_iter()
            .map(|candidate| (Uuid::new_v4(), candidate))
            .collect::<Vec<_>>();
        let preview =
            super::export_safety_service::ExportSafetyService::json(database, store, || {
                Ok(NativeMcpPreview {
                    preview_id: Uuid::new_v4(),
                    candidate_list: candidate_list
                        .iter()
                        .map(|(id, candidate)| NativeMcpPreviewItem {
                            candidate_id: *id,
                            name: candidate.name.clone(),
                            config: candidate.config.clone(),
                        })
                        .collect(),
                })
            })?;
        let mut preview_map = self
            .preview_map
            .lock()
            .map_err(|_| CommandError::internal("导入预览不可用"))?;
        preview_map.retain(|_, entry| entry.expires_at > Instant::now());
        if preview_map.len() >= 4
            || preview_map
                .values()
                .map(|entry| entry.byte_size)
                .sum::<usize>()
                + payload.len()
                > 8 * 1024 * 1024
        {
            return Err(CommandError::new(
                ErrorCode::LockBusy,
                "导入预览已满，请清除其他预览",
            ));
        }
        preview_map.insert(
            preview.preview_id,
            PreviewEntry {
                expires_at: Instant::now() + Duration::from_secs(600),
                byte_size: payload.len(),
                candidate_list,
            },
        );
        // 后台到期清理不依赖前端窗口或下一次导入；弱引用不延长应用状态的生命。
        let cache = Arc::downgrade(&self.preview_map);
        let preview_id = preview.preview_id;
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_secs(600)).await;
            if let Some(cache) = cache.upgrade() {
                if let Ok(mut preview_map) = cache.lock() {
                    if preview_map
                        .get(&preview_id)
                        .is_some_and(|entry| entry.expires_at <= Instant::now())
                    {
                        preview_map.remove(&preview_id);
                    }
                }
            }
        });
        Ok(preview)
    }

    pub fn discard(&self, preview_id: Uuid) -> Result<(), CommandError> {
        self.preview_map
            .lock()
            .map_err(|_| CommandError::internal("导入预览不可用"))?
            .remove(&preview_id);
        Ok(())
    }

    pub fn execute(
        &self,
        database: &Database,
        store: &dyn CredentialStore,
        request: &NativeMcpImportRequest,
    ) -> Result<NativeMcpImportResult, CommandError> {
        validate_operation_id(request.operation_id, 0, request.confirm)?;
        if request.preview_id.get_version_num() != 4
            || request.candidate_id_list.is_empty()
            || request.candidate_id_list.len() > 200
        {
            return Err(CommandError::invalid("需要有效预览并选择1至200个节点"));
        }
        let selected_id_set = request
            .candidate_id_list
            .iter()
            .copied()
            .collect::<HashSet<_>>();
        if selected_id_set.len() != request.candidate_id_list.len() {
            return Err(CommandError::invalid("导入选择不能重复"));
        }
        let request_hash = Database::credential_request_hash(request)?;
        let credential_guard = database
            .credential_write_lock
            .try_lock()
            .map_err(|_| CommandError::new(ErrorCode::LockBusy, "凭据正在变更，请稍后导入"))?;
        if let Some(result) =
            database.native_mcp_import_replay(request.operation_id, &request_hash)?
        {
            return Ok(result);
        }
        let entry = {
            let mut preview_map = self
                .preview_map
                .lock()
                .map_err(|_| CommandError::internal("导入预览不可用"))?;
            preview_map.retain(|_, entry| entry.expires_at > Instant::now());
            let entry = preview_map
                .get(&request.preview_id)
                .ok_or_else(|| CommandError::not_found("导入预览已过期或已消费，请重新选择文件"))?;
            if !selected_id_set.iter().all(|id| {
                entry
                    .candidate_list
                    .iter()
                    .any(|(candidate_id, _)| candidate_id == id)
            }) {
                return Err(CommandError::invalid("选择的节点不属于该预览"));
            }
            preview_map
                .remove(&request.preview_id)
                .ok_or_else(|| CommandError::not_found("导入预览已消费"))?
        };
        let mut item_list = Vec::new();
        let mut staged_list = Vec::new();
        for (candidate_id, candidate) in entry.candidate_list {
            if !selected_id_set.contains(&candidate_id) {
                continue;
            }
            let mcp_id = Uuid::new_v4();
            let mut reference_list = Vec::new();
            for (slot, secret) in candidate.secret_list {
                let declaration = candidate
                    .config
                    .credential_slot_list
                    .iter()
                    .find(|entry| entry.slot == slot)
                    .ok_or_else(|| CommandError::internal("导入槽位未声明"))?;
                let kind =
                    serde_json::from_value(serde_json::Value::String(declaration.kind.clone()))
                        .map_err(|_| CommandError::invalid("导入凭据类型无效"))?;
                let reference = CredentialRef {
                    service: "agent-dock".into(),
                    account: format!("mcp/{mcp_id}/{slot}/{}", Uuid::new_v4()),
                };
                reference_list.push(CredentialBinding {
                    kind,
                    slot,
                    reference: reference.clone(),
                });
                staged_list.push((reference, secret));
            }
            item_list.push(NativeMcpImportItem {
                mcp_id,
                name: candidate.name,
                config: candidate.config,
                reference_list,
            });
        }
        let plan = NativeMcpImportPlan {
            operation_id: request.operation_id,
            request_hash,
            item_list,
        };
        let cancel = CancellationToken::new();
        let safety = super::export_safety_service::ExportSafetyService::new(
            database,
            store,
            &cancel,
            &credential_guard,
        )?;
        // 新引用属于本次凭据计划；审查只扫描将持久化的非敏感对象配置。
        for item in &plan.item_list {
            safety
                .guard
                .inspect_json(&serde_json::json!({"name":item.name,"config":item.config}))?;
        }
        safety.verify(&cancel)?;
        database.prepare_native_mcp_import(&plan)?;
        let outcome = (|| {
            for (index, (reference, secret)) in staged_list.iter().enumerate() {
                database.native_mcp_import_progress(plan.operation_id, index as u64 + 1)?;
                let written = store.set(reference, secret);
                match store.get(reference) {
                    Ok(Some(value)) if value.bytes() == secret.bytes() => {}
                    _ => {
                        return Err(written.err().unwrap_or_else(|| {
                            CommandError::new(
                                ErrorCode::KeychainUnavailable,
                                "导入凭据写入后回读失败",
                            )
                        }));
                    }
                }
                database.native_mcp_import_progress(plan.operation_id, index as u64 + 2)?;
            }
            for (reference, secret) in &staged_list {
                if !store
                    .get(reference)?
                    .is_some_and(|value| value.bytes() == secret.bytes())
                {
                    return Err(CommandError::new(
                        ErrorCode::CredentialConflict,
                        "导入凭据在提交前变化",
                    ));
                }
            }
            safety.verify_values(&cancel)?;
            database.commit_native_mcp_import(&plan)
        })();
        if let Err(mut error) = outcome {
            let cleanup_failed = Self::rollback(database, store, &plan).is_err();
            if cleanup_failed {
                error = CommandError::new(
                    ErrorCode::RecoveryRequired,
                    "导入未提交且凭据清理未完成，请按原操作恢复",
                );
            }
            error.operation_id = Some(plan.operation_id);
            return Err(error);
        }
        outcome
    }

    fn rollback(
        database: &Database,
        store: &dyn CredentialStore,
        plan: &NativeMcpImportPlan,
    ) -> Result<(), CommandError> {
        database.native_mcp_import_can_rollback(plan)?;
        let mut failed = false;
        for binding in plan.item_list.iter().flat_map(|item| &item.reference_list) {
            let deleted = store.delete(&binding.reference);
            if deleted.is_err() || !matches!(store.get(&binding.reference), Ok(None)) {
                failed = true;
            }
        }
        database.finish_native_mcp_import_rollback(plan, failed)?;
        if failed {
            return Err(CommandError::new(
                ErrorCode::KeychainUnavailable,
                "导入凭据清理未完成",
            ));
        }
        Ok(())
    }

    pub fn recover(
        database: &Database,
        store: &dyn CredentialStore,
        operation_id: Option<Uuid>,
    ) -> Result<usize, CommandError> {
        let _guard = database
            .credential_write_lock
            .try_lock()
            .map_err(|_| CommandError::new(ErrorCode::LockBusy, "凭据正在变更，请稍后恢复"))?;
        let plan_list = database.pending_native_mcp_imports()?;
        if let Some(id) = operation_id {
            if !plan_list.iter().any(|plan| plan.operation_id == id) {
                database.verify_native_mcp_import_terminal(id)?;
                return Ok(0);
            }
        }
        let mut completed = 0;
        for plan in plan_list {
            if operation_id.is_some_and(|id| id != plan.operation_id) {
                continue;
            }
            match Self::rollback(database, store, &plan) {
                Ok(()) => completed += 1,
                Err(error) if operation_id.is_some() => return Err(error),
                Err(_) => database.finish_native_mcp_import_rollback(&plan, true)?,
            }
        }
        Ok(completed)
    }
}
