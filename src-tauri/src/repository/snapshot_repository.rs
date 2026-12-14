use super::{
    Database, mcp_repository::read_mcp, project_repository::read_project,
    prompt_repository::read_prompt, provider_repository::find_provider,
};
use crate::domain::{
    CommandError, ErrorCode, ProviderExport, ProviderExportItem, ProviderWriteRequest, mcp::*,
    project::*, prompt::*, snapshot::*,
};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use uuid::Uuid;

impl Database {
    pub(crate) fn collect_config_snapshot(&self) -> Result<ConfigSnapshot, CommandError> {
        let mut connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Deferred)?;
        let snapshot = Self::collect_config_snapshot_in_transaction(&transaction)?;
        transaction.commit()?;
        Ok(snapshot)
    }

    pub(crate) fn collect_config_snapshot_in_transaction(
        connection: &Transaction<'_>,
    ) -> Result<ConfigSnapshot, CommandError> {
        // 所有查询共享同一 SQLite 快照，不能在资源分页之间释放事务。
        let provider_list = snapshot_id_list(
            connection,
            "SELECT id FROM providers ORDER BY sort_order,name,id LIMIT 10001",
        )?
        .into_iter()
        .map(|id| find_provider(connection, id))
        .collect::<Result<Vec<_>, _>>()?;
        let mcp_list = snapshot_id_list(
            connection,
            "SELECT id FROM mcp_servers ORDER BY name,id LIMIT 10001",
        )?
        .into_iter()
        .map(|id| read_mcp(connection, id))
        .collect::<Result<Vec<_>, _>>()?;
        let prompt_list = snapshot_id_list(
            connection,
            "SELECT id FROM prompts ORDER BY name,id LIMIT 10001",
        )?
        .into_iter()
        .map(|id| read_prompt(connection, id))
        .collect::<Result<Vec<_>, _>>()?;
        let project_list = snapshot_id_list(
            connection,
            "SELECT id FROM projects ORDER BY name,id LIMIT 10001",
        )?
        .into_iter()
        .map(|id| read_project(connection, id))
        .collect::<Result<Vec<_>, _>>()?;
        Ok(ConfigSnapshot {
            format: SNAPSHOT_FORMAT.into(),
            version: 1,
            provider_snapshot: ProviderExport {
                format: "agent-dock-provider-snapshot".into(),
                version: 1,
                providers: provider_list
                    .into_iter()
                    .map(|item| ProviderExportItem {
                        name: item.name,
                        name_zh: item.name_zh,
                        category: item.category,
                        protocol: item.protocol,
                        base_url: item.base_url,
                        auth_type: item.auth_type,
                        models: item.models,
                        enabled: item.enabled,
                    })
                    .collect(),
            },
            mcp_snapshot: McpExport {
                format: "agent-dock-mcp-snapshot".into(),
                version: 1,
                mcp_list: mcp_list
                    .into_iter()
                    .map(|item| McpExportItem {
                        name: item.name,
                        description: item.description,
                        config: item.config,
                        binding_list: item
                            .binding_list
                            .into_iter()
                            .map(|binding| McpExportBinding {
                                tool_id: binding.tool_id,
                                enabled: binding.enabled,
                            })
                            .collect(),
                    })
                    .collect(),
            },
            prompt_snapshot: PromptExport {
                format: "agent-dock-prompt-snapshot".into(),
                version: 1,
                prompt_list: prompt_list
                    .into_iter()
                    .map(|item| PromptExportItem {
                        name: item.name,
                        prompt_type: item.prompt_type,
                        content: item.content,
                        enabled: item.enabled,
                        binding_list: item
                            .binding_list
                            .into_iter()
                            .map(|binding| PromptBindingPatch {
                                tool_id: binding.tool_id,
                                target_path: binding.target_path,
                                enabled: binding.enabled,
                                sort_order: binding.sort_order,
                                expected_revision: 0,
                            })
                            .collect(),
                    })
                    .collect(),
            },
            project_snapshot: ProjectExport {
                format: "agent-dock-project-snapshot".into(),
                version: 3,
                project_list: project_list
                    .into_iter()
                    .map(|item| ProjectExportItem {
                        name: item.name,
                        directory_id: item.directory_id,
                        snapshot: item.snapshot,
                    })
                    .collect(),
            },
        })
    }

    pub(crate) fn begin_snapshot_operation(
        &self,
        request: &SnapshotImportRequest,
    ) -> Result<Option<SnapshotImportResult>, CommandError> {
        self.transaction(|transaction| {
            Self::begin_snapshot_operation_in_transaction(transaction, request)
        })
    }

    pub(crate) fn begin_snapshot_operation_in_transaction(
        transaction: &Transaction<'_>,
        request: &SnapshotImportRequest,
    ) -> Result<Option<SnapshotImportResult>, CommandError> {
        let request_hash = snapshot_request_hash(request)?;
        let existing: Option<(String, String, String, String)> = transaction.query_row(
            "SELECT status,cursor_json,operation_kind,owner_kind FROM operations WHERE operation_id=?1",
            [request.operation_id.to_string()],
            |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?)),
        ).optional()?;
        let now = crate::domain::unix_millis()?;
        if let Some((status, cursor_json, kind, owner)) = existing {
            let cursor: serde_json::Value = serde_json::from_str(&cursor_json)
                .map_err(|_| CommandError::internal("快照操作记录无法读取"))?;
            if kind != "sync"
                || owner != "app"
                || cursor
                    .get("requestHash")
                    .and_then(serde_json::Value::as_str)
                    != Some(&request_hash)
            {
                return Err(CommandError::new(
                    ErrorCode::OperationIdConflict,
                    "快照操作 ID 已用于其他请求",
                ));
            }
            if let Some(result) = cursor.get("result") {
                return serde_json::from_value(result.clone())
                    .map(Some)
                    .map_err(|_| CommandError::internal("快照操作结果无法读取"));
            }
            if status == "committed" {
                return Err(CommandError::new(
                    ErrorCode::RecoveryRequired,
                    "快照操作已提交但结果缺失，请保留当前数据库",
                ));
            }
            // 保留旧版逐阶段提交的进度和恢复依据，不将历史半提交误报为原子回滚。
            transaction.execute(
                "UPDATE operations SET phase='preparing',status='running',error_code=NULL,error_message=NULL,updated_at=?2 WHERE operation_id=?1",
                params![request.operation_id.to_string(), now],
            )?;
            return Ok(None);
        }
        let cursor = serde_json::json!({"requestHash":request_hash,"commitMode":"atomic"});
        transaction.execute(
            "INSERT INTO operations(operation_id,operation_kind,owner_kind,phase,status,progress_current,progress_total,cancellable,cursor_json,created_at,updated_at) VALUES(?1,'sync','app','preparing','running',0,4,0,?2,?3,?3)",
            params![request.operation_id.to_string(),cursor.to_string(),now],
        )?;
        Ok(None)
    }

    pub(crate) fn apply_snapshot_plan(
        transaction: &Transaction<'_>,
        operation_id: Uuid,
        preview: SnapshotPreview,
        mut plan: SnapshotImportPlan,
        guard: &crate::domain::export_safety::ExportContentGuard,
    ) -> Result<SnapshotImportResult, CommandError> {
        let mut replaced_provider_count = 0;
        let mut replaced_mcp_count = 0;
        let mut replaced_prompt_count = 0;
        let mut replaced_project_count = 0;
        // 替换复用正常保存规则，并保留本机身份及凭据；全部变更仍在父事务内。
        for patch in std::mem::take(&mut plan.provider_patch_list) {
            if !plan
                .replacement_identity_set
                .contains(&("provider".into(), patch.name.clone()))
            {
                plan.provider_patch_list.push(patch);
                continue;
            }
            let id: String = transaction.query_row(
                "SELECT id FROM providers WHERE name=?1",
                [&patch.name],
                |row| row.get(0),
            )?;
            let provider_id =
                Uuid::parse_str(&id).map_err(|_| CommandError::internal("Provider ID 无效"))?;
            let current = find_provider(transaction, provider_id)?;
            Self::save_provider_in_transaction(
                transaction,
                &ProviderWriteRequest {
                    operation_id: Uuid::new_v4(),
                    provider_id: Some(provider_id),
                    expected_revision: current.revision,
                    patch,
                    credential_changes: Vec::new(),
                    confirm: true,
                },
            )?;
            replaced_provider_count += 1;
        }
        for item in std::mem::take(&mut plan.mcp_request.snapshot.mcp_list) {
            if !plan
                .replacement_identity_set
                .contains(&("mcp".into(), item.name.clone()))
            {
                plan.mcp_request.snapshot.mcp_list.push(item);
                continue;
            }
            let id: String = transaction.query_row(
                "SELECT id FROM mcp_servers WHERE name=?1",
                [&item.name],
                |row| row.get(0),
            )?;
            let mcp_id = Uuid::parse_str(&id).map_err(|_| CommandError::internal("MCP ID 无效"))?;
            let current = read_mcp(transaction, mcp_id)?;
            let pending: bool = transaction.query_row("SELECT EXISTS(SELECT 1 FROM credential_pending_operations WHERE owner_kind='mcp' AND owner_id=?1)", [&id], |row| row.get(0))?;
            if pending {
                return Err(CommandError::conflict("MCP 凭据操作尚未完成，暂不能替换"));
            }
            let mut statement = transaction
                .prepare("SELECT slot,credential_kind FROM mcp_credentials WHERE mcp_id=?1")?;
            let credential_slot_list = statement
                .query_map([&id], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            for (slot, kind) in credential_slot_list {
                if !item
                    .config
                    .credential_slot_list
                    .iter()
                    .any(|entry| entry.slot == slot && entry.kind == kind)
                {
                    return Err(CommandError::conflict(
                        "MCP 快照槽位与已有凭据不兼容，请先处理凭据",
                    ));
                }
            }
            let binding_patch_list = item
                .binding_list
                .iter()
                .map(|binding| McpBindingPatch {
                    tool_id: binding.tool_id.clone(),
                    enabled: binding.enabled,
                    expected_revision: current
                        .binding_list
                        .iter()
                        .find(|saved| saved.tool_id == binding.tool_id)
                        .map_or(0, |saved| saved.revision),
                })
                .collect();
            Self::save_mcp_in_transaction(
                transaction,
                &McpWriteRequest {
                    operation_id: Uuid::new_v4(),
                    mcp_id: Some(mcp_id),
                    expected_revision: current.revision,
                    name: item.name,
                    description: item.description,
                    config: item.config,
                    binding_patch_list,
                    confirm: true,
                },
                guard,
            )?;
            for binding in &current.binding_list {
                if !item
                    .binding_list
                    .iter()
                    .any(|incoming| incoming.tool_id == binding.tool_id)
                {
                    transaction.execute(
                        "DELETE FROM mcp_bindings WHERE mcp_id=?1 AND tool_id=?2",
                        params![id, binding.tool_id.as_str()],
                    )?;
                }
            }
            replaced_mcp_count += 1;
        }
        for mut request in std::mem::take(&mut plan.prompt_write_list) {
            if !plan
                .replacement_identity_set
                .contains(&("prompt".into(), request.name.clone()))
            {
                plan.prompt_write_list.push(request);
                continue;
            }
            let id: String = transaction.query_row(
                "SELECT id FROM prompts WHERE name=?1",
                [&request.name],
                |row| row.get(0),
            )?;
            let prompt_id =
                Uuid::parse_str(&id).map_err(|_| CommandError::internal("Prompt ID 无效"))?;
            let current = read_prompt(transaction, prompt_id)?;
            request.prompt_id = Some(prompt_id);
            request.expected_revision = current.revision;
            for binding in &mut request.binding_patch_list {
                binding.expected_revision = current
                    .binding_list
                    .iter()
                    .find(|saved| {
                        saved.tool_id == binding.tool_id && saved.target_path == binding.target_path
                    })
                    .map_or(0, |saved| saved.revision);
            }
            Self::save_prompt_in_transaction(transaction, &request, guard)?;
            for binding in &current.binding_list {
                if !request.binding_patch_list.iter().any(|incoming| {
                    incoming.tool_id == binding.tool_id
                        && incoming.target_path == binding.target_path
                }) {
                    transaction.execute("DELETE FROM prompt_bindings WHERE prompt_id=?1 AND tool_id=?2 AND target_path=?3", params![id, binding.tool_id.as_str(), binding.target_path])?;
                }
            }
            replaced_prompt_count += 1;
        }
        for item in std::mem::take(&mut plan.project_request.snapshot.project_list) {
            if !plan
                .replacement_identity_set
                .contains(&("project".into(), item.directory_id.clone()))
            {
                plan.project_request.snapshot.project_list.push(item);
                continue;
            }
            let id: String = transaction.query_row(
                "SELECT id FROM projects WHERE directory=?1",
                [&item.directory_id],
                |row| row.get(0),
            )?;
            let project_id =
                Uuid::parse_str(&id).map_err(|_| CommandError::internal("项目 ID 无效"))?;
            let current = read_project(transaction, project_id)?;
            Self::save_project_in_transaction(
                transaction,
                &ProjectSaveRequest {
                    operation_id: Uuid::new_v4(),
                    project_id: Some(project_id),
                    expected_revision: current.revision,
                    name: item.name,
                    directory_id: item.directory_id,
                    snapshot: item.snapshot,
                    confirm: true,
                },
            )?;
            replaced_project_count += 1;
        }
        let provider_result = Self::import_providers_in_transaction(
            transaction,
            plan.provider_operation_id,
            &plan.provider_patch_list,
        )?;
        let mcp_result = Self::import_mcps_in_transaction(transaction, &plan.mcp_request, guard)?;
        let prompt_list =
            Self::import_prompts_in_transaction(transaction, &plan.prompt_write_list, guard)?;
        let project_result =
            Self::import_projects_in_transaction(transaction, &plan.project_request)?;
        let result = SnapshotImportResult {
            operation_id,
            status: "committed".into(),
            imported_provider_count: provider_result.imported_list.len() as u32
                + replaced_provider_count,
            imported_mcp_count: mcp_result.imported_list.len() as u32 + replaced_mcp_count,
            imported_prompt_count: prompt_list.len() as u32 + replaced_prompt_count,
            imported_project_count: project_result.imported_list.len() as u32
                + replaced_project_count,
            skipped_conflict_count: plan.skipped_conflict_count,
            replaced_count: replaced_provider_count
                + replaced_mcp_count
                + replaced_prompt_count
                + replaced_project_count,
            preview,
        };
        let cursor_json: String = transaction.query_row(
            "SELECT cursor_json FROM operations WHERE operation_id=?1",
            [operation_id.to_string()],
            |row| row.get(0),
        )?;
        let mut cursor: serde_json::Value = serde_json::from_str(&cursor_json)
            .map_err(|_| CommandError::internal("快照操作记录无法读取"))?;
        cursor["result"] = serde_json::to_value(&result)
            .map_err(|_| CommandError::internal("快照操作结果编码失败"))?;
        let now = crate::domain::unix_millis()?;
        transaction.execute(
            "UPDATE operations SET phase='completed',status='committed',recovery_state='none',progress_current=4,cursor_json=?2,completed_at=?3,updated_at=?3 WHERE operation_id=?1",
            params![operation_id.to_string(),cursor.to_string(),now],
        )?;
        Ok(result)
    }

    pub(crate) fn fail_snapshot_operation(
        &self,
        operation_id: Uuid,
        error: &CommandError,
    ) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            let error_code = serde_json::to_value(&error.code).ok().and_then(|value|value.as_str().map(str::to_owned));
            let now = crate::domain::unix_millis()?;
            // 仅标记未提交操作；同一 ID 的并发重放不能覆盖已经提交的权威结果。
            transaction.execute(
                "UPDATE operations SET phase='failed',status='failed',recovery_state=CASE WHEN progress_current>0 THEN 'required' ELSE 'none' END,error_code=?2,error_message=?3,completed_at=?4,updated_at=?4 WHERE operation_id=?1 AND status!='committed'",
                params![operation_id.to_string(),error_code,error.message,now],
            )?;
            Ok(())
        })
    }
}

fn snapshot_id_list(connection: &Connection, sql: &str) -> Result<Vec<Uuid>, CommandError> {
    let mut statement = connection.prepare(sql)?;
    let id_list = statement
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    if id_list.len() > 10000 {
        return Err(CommandError::invalid("配置快照资源数量超过导出上限"));
    }
    id_list
        .into_iter()
        .map(|id| Uuid::parse_str(&id).map_err(|_| CommandError::internal("快照资源 ID 无效")))
        .collect()
}

fn snapshot_request_hash(request: &SnapshotImportRequest) -> Result<String, CommandError> {
    let mut value = serde_json::json!({"archiveSha256":request.archive_sha256,"conflictPolicy":request.conflict_policy,"previewOnly":request.preview_only,"confirm":request.confirm});
    if !request.resolution_list.is_empty() {
        value["resolutionList"] = serde_json::to_value(&request.resolution_list)
            .map_err(|_| CommandError::invalid("冲突选择编码失败"))?;
    }
    serde_json::to_vec(&value)
        .map(|bytes| crate::platform::filesystem::sha256_bytes(&bytes))
        .map_err(|_| CommandError::internal("快照操作参数编码失败"))
}
