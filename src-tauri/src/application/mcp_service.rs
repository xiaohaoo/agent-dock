use super::export_safety_service::ExportSafetyService;
use crate::platform::credential::CredentialStore;
use crate::{
    domain::{mcp::*, *},
    repository::Database,
};
use std::collections::HashSet;

pub struct McpService;

impl McpService {
    pub fn list(
        database: &Database,
        request: &McpListRequest,
    ) -> Result<Page<McpView>, CommandError> {
        database.list_mcps(request)
    }
    pub fn export(
        database: &Database,
        store: &dyn CredentialStore,
    ) -> Result<McpExport, CommandError> {
        ExportSafetyService::json(database, store, || database.export_mcps())
    }

    pub fn import(
        database: &Database,
        store: &dyn CredentialStore,
        request: &McpImportRequest,
    ) -> Result<McpImportResult, CommandError> {
        Self::validate_import(request)?;
        ExportSafetyService::write_json(database, store, request, |transaction, guard| {
            Database::import_mcps_in_transaction(transaction, request, guard)
        })
    }

    pub(crate) fn validate_import(request: &McpImportRequest) -> Result<(), CommandError> {
        validate_operation_id(request.operation_id, 0, request.confirm)?;
        if request.snapshot.format != "agent-dock-mcp-snapshot" || request.snapshot.version != 1 {
            return Err(CommandError::new(
                ErrorCode::UnsupportedVersion,
                "MCP 快照格式或版本不受支持",
            ));
        }
        if request.snapshot.mcp_list.len() > 200 {
            return Err(CommandError::invalid("一次最多导入 200 个 MCP"));
        }
        for item in &request.snapshot.mcp_list {
            let write = McpWriteRequest {
                operation_id: request.operation_id,
                mcp_id: None,
                expected_revision: 0,
                name: item.name.clone(),
                description: item.description.clone(),
                config: item.config.clone(),
                binding_patch_list: item
                    .binding_list
                    .iter()
                    .map(|binding| McpBindingPatch {
                        tool_id: binding.tool_id.clone(),
                        enabled: binding.enabled,
                        expected_revision: 0,
                    })
                    .collect(),
                confirm: true,
            };
            validate_write(&write)?;
        }
        Ok(())
    }
    pub fn get(database: &Database, mcp_id: uuid::Uuid) -> Result<McpView, CommandError> {
        database.get_mcp(mcp_id)
    }
    pub fn save(
        database: &Database,
        store: &dyn CredentialStore,
        request: &McpWriteRequest,
    ) -> Result<McpView, CommandError> {
        validate_write(request)?;
        ExportSafetyService::write_json(database, store, request, |transaction, guard| {
            Database::save_mcp_in_transaction(transaction, request, guard)
        })
    }
    pub fn set_enabled(
        database: &Database,
        request: &McpSetEnabledRequest,
    ) -> Result<McpView, CommandError> {
        validate_operation_id(
            request.operation_id,
            request.expected_revision,
            request.confirm,
        )?;
        if request.mcp_id.is_nil() {
            return Err(CommandError::invalid("MCP ID 无效"));
        }
        database.set_mcp_enabled(request)
    }
    pub fn set_bindings_enabled(
        database: &Database,
        request: &McpSetBindingsEnabledRequest,
    ) -> Result<McpView, CommandError> {
        validate_operation_id(request.operation_id, 0, request.confirm)?;
        if request.mcp_id.is_nil() {
            return Err(CommandError::invalid("MCP ID 无效"));
        }
        if request.binding_list.is_empty() || request.binding_list.len() > 10 {
            return Err(CommandError::invalid("MCP 批量绑定数量无效"));
        }
        let mut tool_set = HashSet::new();
        for binding in &request.binding_list {
            if binding.expected_revision > i64::MAX as u64
                || !tool_set.insert(binding.tool_id.as_str())
            {
                return Err(CommandError::invalid("MCP 批量绑定或版本无效"));
            }
        }
        database.set_mcp_bindings_enabled(request)
    }
    pub fn delete(
        database: &Database,
        operation_id: uuid::Uuid,
        mcp_id: uuid::Uuid,
        expected_revision: u64,
        confirm: bool,
    ) -> Result<(), CommandError> {
        validate_operation_id(operation_id, expected_revision, confirm)?;
        if mcp_id.is_nil() {
            return Err(CommandError::invalid("MCP ID 无效"));
        }
        database.delete_mcp(operation_id, mcp_id, expected_revision, confirm)
    }
}

pub(crate) fn validate_write(request: &McpWriteRequest) -> Result<(), CommandError> {
    validate_operation_id(
        request.operation_id,
        request.expected_revision,
        request.confirm,
    )?;
    if request.mcp_id.is_some_and(|id| id.is_nil()) {
        return Err(CommandError::invalid("MCP ID 无效"));
    }
    if request.name.trim().is_empty()
        || request.name.chars().count() > 120
        || request.name.chars().any(char::is_control)
    {
        return Err(CommandError::invalid("MCP 名称必填且最多 120 个字符"));
    }
    if request
        .description
        .as_ref()
        .is_some_and(|value| value.chars().count() > 1000 || value.chars().any(char::is_control))
    {
        return Err(CommandError::invalid("MCP 描述过长或包含控制字符"));
    }
    request.config.validate()?;
    let mut tool_set = HashSet::new();
    if request.binding_patch_list.len() > 10 {
        return Err(CommandError::invalid("MCP 工具绑定过多"));
    }
    for patch in &request.binding_patch_list {
        if !tool_set.insert(patch.tool_id.as_str()) || patch.expected_revision > i64::MAX as u64 {
            return Err(CommandError::invalid("MCP 工具绑定或版本无效"));
        }
    }
    Ok(())
}
