use super::{
    cli_service::CliToolResolution, export_safety_service::ExportSafetyService,
    prompt_sync_service::PromptSyncService,
};
use crate::{
    config::{contract::ToolContract, prompt_markdown, reader},
    domain::{CommandError, ErrorCode, prompt_sync::*},
    platform::{
        AppPaths,
        credential::{CredentialStore, SecretValue},
        filesystem,
        lock::{self, TargetLock},
    },
    repository::Database,
};
use std::path::Path;
use tokio_util::sync::CancellationToken;

pub(crate) struct PromptSourceService;
impl PromptSourceService {
    pub fn preview(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        selection: PromptSyncSelection,
    ) -> Result<PromptSourcePreview, CommandError> {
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
    ) -> Result<PromptSourceResult, CommandError> {
        request.validate()?;
        if let Some(receipt) = database.prompt_source_result(&request, &request_hash(&request)?)? {
            return Ok(receipt);
        }
        let (contract, target, cli) =
            PromptSyncService::production_contract(database, paths, &request.selection)?;
        cli.verify_revision(request.expected_cli_revision)?;
        Self::execute_at(
            database,
            paths,
            store,
            &request,
            &contract,
            &target,
            &cli.version,
            Some(&cli),
        )
    }

    pub(crate) fn preview_at(
        database: &Database,
        store: &dyn CredentialStore,
        selection: PromptSyncSelection,
        contract: &ToolContract,
        target: &Path,
        version: &str,
    ) -> Result<PromptSourcePreview, CommandError> {
        PromptSyncService::verify_contract(contract, &selection, version)?;
        crate::platform::tool_paths::verify_prompt_target(&selection.tool_id, target)?;
        let file_path = lock::normalize_target_path(target)?;
        ExportSafetyService::json(database, store, || {
            let (source_list, previous, source_hash) =
                database.prompt_source_state(&selection, &file_path)?;
            let (bytes, config_hash) = reader::read_source(Path::new(&file_path))?;
            let original = SecretValue::new(bytes);
            let (block_list, _) = prompt_markdown::read_source_blocks(
                original.bytes(),
                &selection,
                &file_path,
                &previous,
            )?;
            let mut item_list = Vec::with_capacity(block_list.len());
            for (index, block) in block_list.into_iter().enumerate() {
                let local = source_list
                    .iter()
                    .find(|item| item.prompt_id == block.prompt_id)
                    .ok_or_else(|| CommandError::conflict("受管资源或绑定已删除"))?;
                item_list.push(PromptSourceChange {
                    prompt_id: block.prompt_id,
                    name: local.name.clone(),
                    content_changed: local.content != block.content,
                    order_changed: local.sort_order != index as i32,
                    local_content: local.content.clone(),
                    source_content: block.content,
                });
            }
            crate::platform::tool_paths::verify_prompt_target(&selection.tool_id, target)?;
            Ok(PromptSourcePreview {
                selection,
                source_hash,
                config_hash,
                cli_revision: None,
                observed_version: version.into(),
                item_list,
            })
        })
    }

    pub(crate) fn execute_at(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        request: &PromptSyncRequest,
        contract: &ToolContract,
        target: &Path,
        version: &str,
        cli: Option<&CliToolResolution>,
    ) -> Result<PromptSourceResult, CommandError> {
        request.validate()?;
        let hash = request_hash(request)?;
        if let Some(receipt) = database.prompt_source_result(request, &hash)? {
            return Ok(receipt);
        }
        PromptSyncService::verify_contract(contract, &request.selection, version)?;
        crate::platform::tool_paths::verify_prompt_target(&request.selection.tool_id, target)?;
        let file_path = lock::normalize_target_path(target)?;
        let target = Path::new(&file_path);
        let credential_guard = database
            .credential_write_lock
            .lock()
            .map_err(|_| CommandError::internal("凭据锁不可用"))?;
        let cancel = CancellationToken::new();
        let safety = ExportSafetyService::new(database, store, &cancel, &credential_guard)?;
        let target_lock = TargetLock::acquire_for_path(&paths.lock_dir, target)?;
        for path in database.config_pending_target_paths()? {
            if lock::normalize_target_path(Path::new(&path))? == file_path {
                return Err(CommandError::new(
                    ErrorCode::RecoveryRequired,
                    "目标存在待恢复操作，不能重新认领",
                ));
            }
        }
        let (mut source_list, previous, source_hash) =
            database.prompt_source_state(&request.selection, &file_path)?;
        if source_hash != request.expected_source_hash {
            return Err(CommandError::conflict(
                "本机 Prompt 或归属已变化，请重新审查",
            ));
        }
        let (bytes, config_hash) = reader::read_source(target)?;
        let original = SecretValue::new(bytes);
        if config_hash != request.expected_config_hash {
            return Err(CommandError::new(
                ErrorCode::ExternalModified,
                "来源文件已变化，请重新审查",
            ));
        }
        let (block_list, manifest) = prompt_markdown::read_source_blocks(
            original.bytes(),
            &request.selection,
            &file_path,
            &previous,
        )?;
        for (index, block) in block_list.iter().enumerate() {
            let local = source_list
                .iter_mut()
                .find(|item| item.prompt_id == block.prompt_id)
                .ok_or_else(|| CommandError::conflict("受管资源或绑定已删除"))?;
            safety.guard.inspect_json(&serde_json::json!({"name":local.name,"local":local.content,"source":block.content}))?;
            local.content.clone_from(&block.content);
            local.sort_order = index as i32;
        }
        source_list.sort_by_key(|item| (item.sort_order, item.prompt_id));
        let desired = prompt_markdown::merge(
            original.bytes(),
            &request.selection,
            &file_path,
            &source_list,
            Some(&manifest),
        )?;
        let desired_hash = filesystem::sha256_bytes(desired.content.bytes());
        safety.verify(&cancel)?;
        if let Some(cli) = cli {
            cli.verify_current(database)?;
        }
        database.commit_prompt_source(
            request,
            &hash,
            &manifest,
            &block_list,
            &desired_hash,
            || {
                target_lock.verify_target(target)?;
                crate::platform::tool_paths::verify_prompt_target(
                    &request.selection.tool_id,
                    target,
                )?;
                if filesystem::sha256_file(target)? != request.expected_config_hash {
                    return Err(CommandError::new(
                        ErrorCode::ExternalModified,
                        "来源在提交期间变化，重新导入已撤回",
                    ));
                }
                safety.verify_values(&cancel)
            },
        )
    }
}

fn request_hash(request: &PromptSyncRequest) -> Result<String, CommandError> {
    Ok(filesystem::sha256_bytes(
        &serde_json::to_vec(
            &serde_json::json!({"command":"prompt_source_reimport","request":request}),
        )
        .map_err(|_| CommandError::internal("来源审查摘要无法编码"))?,
    ))
}
