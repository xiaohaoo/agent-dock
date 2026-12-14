use super::export_safety_service::ExportSafetyService;
use crate::platform::credential::CredentialStore;
use crate::{
    domain::{CommandError, Page, prompt::*, validate_operation_id},
    repository::Database,
};
use uuid::Uuid;

pub struct PromptService;
impl PromptService {
    pub fn export(
        database: &Database,
        store: &dyn CredentialStore,
    ) -> Result<PromptExport, CommandError> {
        ExportSafetyService::json(database, store, || {
            let mut cursor = None;
            let mut prompt_list = Vec::new();
            loop {
                let page = database.list_prompts(&PromptListRequest {
                    query: None,
                    cursor: cursor.clone(),
                    limit: 200,
                })?;
                prompt_list.extend(page.items.into_iter().map(|item| {
                    PromptExportItem {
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
                    }
                }));
                cursor = page.next_cursor;
                if cursor.is_none() {
                    break;
                }
            }
            Ok(PromptExport {
                format: "agent-dock-prompt-snapshot".into(),
                version: 1,
                prompt_list,
            })
        })
    }

    pub fn import(
        database: &Database,
        store: &dyn CredentialStore,
        request: &PromptImportRequest,
    ) -> Result<PromptImportResult, CommandError> {
        let write_list = Self::prepare_import(request)?;
        ExportSafetyService::write_json(database, store, request, |transaction, guard| {
            let imported_list =
                Database::import_prompts_in_transaction(transaction, &write_list, guard)?;
            Ok(PromptImportResult {
                operation_id: request.operation_id,
                imported_list,
                skipped_count: 0,
            })
        })
    }

    pub(crate) fn prepare_import(
        request: &PromptImportRequest,
    ) -> Result<Vec<PromptWriteRequest>, CommandError> {
        if !request.confirm {
            return Err(CommandError::invalid("Prompt 快照导入需要明确确认"));
        }
        if request.snapshot.format != "agent-dock-prompt-snapshot" || request.snapshot.version != 1
        {
            return Err(CommandError::new(
                crate::domain::ErrorCode::UnsupportedVersion,
                "Prompt 快照格式或版本不受支持",
            ));
        }
        if request.snapshot.prompt_list.len() > 200 {
            return Err(CommandError::invalid("一次最多导入 200 个 Prompt"));
        }
        if request.operation_id.get_version_num() != 4 {
            return Err(CommandError::invalid("Prompt 快照操作需要 UUID v4"));
        }
        let mut write_list = Vec::with_capacity(request.snapshot.prompt_list.len());
        for (index, item) in request.snapshot.prompt_list.iter().enumerate() {
            let mut hasher = sha2::Sha256::new();
            use sha2::Digest;
            hasher.update(request.operation_id.as_bytes());
            hasher.update(index.to_be_bytes());
            let mut operation_id_bytes: [u8; 16] = hasher.finalize()[..16]
                .try_into()
                .map_err(|_| CommandError::internal("Prompt 导入操作 ID 生成失败"))?;
            operation_id_bytes[6] = (operation_id_bytes[6] & 0x0f) | 0x40;
            let operation_id = Uuid::from_bytes(operation_id_bytes);
            let write_request = PromptWriteRequest {
                operation_id,
                prompt_id: None,
                expected_revision: 0,
                name: item.name.clone(),
                prompt_type: item.prompt_type.clone(),
                content: item.content.clone(),
                enabled: item.enabled,
                binding_patch_list: item.binding_list.clone(),
                confirm: true,
            };
            write_request.validate()?;
            write_list.push(write_request);
        }
        Ok(write_list)
    }
    pub fn list(
        database: &Database,
        request: &PromptListRequest,
    ) -> Result<Page<PromptView>, CommandError> {
        database.list_prompts(request)
    }
    pub fn get(database: &Database, prompt_id: Uuid) -> Result<PromptView, CommandError> {
        database.get_prompt(prompt_id)
    }
    pub fn save(
        database: &Database,
        store: &dyn CredentialStore,
        request: &PromptWriteRequest,
    ) -> Result<PromptView, CommandError> {
        request.validate()?;
        ExportSafetyService::write_json(database, store, request, |transaction, guard| {
            Database::save_prompt_in_transaction(transaction, request, guard)
        })
    }
    pub fn set_enabled(
        database: &Database,
        store: &dyn CredentialStore,
        request: &PromptSetEnabledRequest,
    ) -> Result<PromptView, CommandError> {
        validate_operation_id(
            request.operation_id,
            request.expected_revision,
            request.confirm,
        )?;
        if request.prompt_id.is_nil()
            || request.target_path.is_empty()
            || request.target_path.len() > 200
            || request.target_path.contains("..")
            || request.target_path.starts_with('/')
            || request.target_path.contains('\\')
        {
            return Err(CommandError::invalid("Prompt 绑定目标路径无效"));
        }
        ExportSafetyService::write_json(database, store, request, |transaction, guard| {
            Database::set_prompt_enabled_in_transaction(transaction, request, guard)
        })
    }
    pub fn set_bindings_enabled(
        database: &Database,
        store: &dyn CredentialStore,
        request: &PromptSetBindingsEnabledRequest,
    ) -> Result<PromptView, CommandError> {
        validate_operation_id(request.operation_id, 0, request.confirm)?;
        if request.prompt_id.is_nil()
            || request.binding_list.is_empty()
            || request.binding_list.len() > 20
        {
            return Err(CommandError::invalid("Prompt 批量绑定参数无效"));
        }
        let mut key_set = std::collections::HashSet::new();
        for binding in &request.binding_list {
            if binding.expected_revision > i64::MAX as u64
                || binding.target_path.is_empty()
                || binding.target_path.len() > 200
                || binding.target_path.contains("..")
                || binding.target_path.starts_with('/')
                || binding.target_path.contains('\\')
                || !key_set.insert((binding.tool_id.as_str(), binding.target_path.as_str()))
            {
                return Err(CommandError::invalid("Prompt 批量绑定或目标路径无效"));
            }
        }
        ExportSafetyService::write_json(database, store, request, |transaction, guard| {
            Database::set_prompt_bindings_enabled_in_transaction(transaction, request, guard)
        })
    }
    pub fn delete(
        database: &Database,
        operation_id: Uuid,
        prompt_id: Uuid,
        expected_revision: u64,
        confirm: bool,
    ) -> Result<(), CommandError> {
        if operation_id.get_version_num() != 4
            || prompt_id.is_nil()
            || expected_revision > i64::MAX as u64
        {
            return Err(CommandError::invalid("Prompt 删除参数无效"));
        }
        database.delete_prompt(operation_id, prompt_id, expected_revision, confirm)
    }
}
