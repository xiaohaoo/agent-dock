use super::{
    export_safety_service::ExportSafetyService,
    prompt_sync_service::{PromptSyncService, request_hash},
};
use crate::{
    config::{contract::ToolContract, prompt_markdown, reader},
    domain::{CommandError, ErrorCode, OperationAccepted, prompt_sync::*},
    platform::{
        AppPaths,
        credential::{CredentialStore, SecretValue},
        lock,
    },
    repository::Database,
};
use std::path::Path;
use tokio_util::sync::CancellationToken;

pub(crate) struct PromptNativeImportService;
impl PromptNativeImportService {
    pub fn preview(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        selection: PromptSyncSelection,
    ) -> Result<PromptNativePreview, CommandError> {
        let (contract, target, cli) =
            PromptSyncService::production_contract(database, paths, &selection)?;
        let mut preview =
            Self::preview_at(database, store, selection, &contract, &target, &cli.version)?;
        cli.verify_current(database)?;
        preview.cli_revision = cli.managed_revision;
        Ok(preview)
    }

    pub fn execute(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        request: PromptSyncRequest,
    ) -> Result<OperationAccepted, CommandError> {
        request.validate()?;
        if let Some(status) = database.completed_config_operation_result(
            request.operation_id,
            &request_hash(&request, true)?,
        )? {
            return Ok(OperationAccepted {
                operation_id: request.operation_id,
                status,
            });
        }
        let (contract, target, cli) =
            PromptSyncService::production_contract(database, paths, &request.selection)?;
        cli.verify_revision(request.expected_cli_revision)?;
        PromptSyncService::execute_at(
            database,
            paths,
            store,
            &request,
            &contract,
            &target,
            &cli.version,
            Some(&cli),
            true,
        )
    }

    pub(crate) fn preview_at(
        database: &Database,
        store: &dyn CredentialStore,
        selection: PromptSyncSelection,
        contract: &ToolContract,
        target: &Path,
        version: &str,
    ) -> Result<PromptNativePreview, CommandError> {
        PromptSyncService::verify_contract(contract, &selection, version)?;
        crate::platform::tool_paths::verify_prompt_target(&selection.tool_id, target)?;
        let file_path = lock::normalize_target_path(target)?;
        for path in database.config_pending_target_paths()? {
            if lock::normalize_target_path(Path::new(&path))? == file_path {
                return Err(CommandError::new(
                    ErrorCode::RecoveryRequired,
                    "目标有待恢复发布，请先按原操作 ID 恢复",
                ));
            }
        }
        let credential_guard = database
            .credential_write_lock
            .lock()
            .map_err(|_| CommandError::internal("凭据锁不可用"))?;
        let cancel = CancellationToken::new();
        let safety = ExportSafetyService::new(database, store, &cancel, &credential_guard)?;
        let (source_list, _, source_hash) = database.prompt_native_state(&selection, &file_path)?;
        let (bytes, config_hash) = reader::read_source(Path::new(&file_path))?;
        let original = SecretValue::new(bytes);
        let content = prompt_markdown::read_native_source(original.bytes())?;
        if source_list
            .iter()
            .map(|item| item.content.len())
            .sum::<usize>()
            + content.len()
            > 8 * 1024 * 1024
        {
            return Err(CommandError::invalid("目标 Prompt 正文总计超过 8 MiB"));
        }
        if source_list
            .last()
            .is_some_and(|item| item.sort_order == i32::MAX)
        {
            return Err(CommandError::invalid("Prompt 排序已达上限"));
        }
        // 标记和其他已启用正文也占原生加载预算；预览必须采用与发布相同的完整投影。
        let mut projected_list = source_list.clone();
        projected_list.push(PromptSyncItem {
            prompt_id: uuid::Uuid::new_v4(),
            name: String::new(),
            content: content.clone(),
            revision: 0,
            binding_revision: 0,
            enabled: true,
            sort_order: source_list.last().map_or(0, |item| item.sort_order + 1),
        });
        prompt_markdown::merge_native(original.bytes(), &selection, &file_path, &projected_list)?;
        safety.guard.inspect_json(
            &serde_json::to_value(&source_list)
                .map_err(|_| CommandError::internal("Prompt 来源无法编码"))?,
        )?;
        let preview = PromptNativePreview {
            selection,
            source_hash,
            config_hash,
            cli_revision: None,
            observed_version: version.into(),
            content,
            existing_prompt_count: source_list.len(),
        };
        safety.guard.inspect_json(
            &serde_json::to_value(&preview)
                .map_err(|_| CommandError::internal("Prompt 导入预览无法编码"))?,
        )?;
        safety.verify(&cancel)?;
        crate::platform::tool_paths::verify_prompt_target(&preview.selection.tool_id, target)?;
        Ok(preview)
    }
}
