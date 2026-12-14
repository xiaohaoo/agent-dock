use super::{
    Database,
    credential_repository::read_refs,
    provider_repository::{ensure_no_credential_pending, find_provider},
};
use crate::domain::{
    CommandError, ErrorCode, ProviderView,
    backup::{ToolRestorePointKind, ToolRestorePointPlan},
    credential::{CredentialBinding, CredentialRef},
    provider_switch::{DirectProviderSelection, DirectProviderSwitchRequest},
    unix_millis,
};
use crate::platform::filesystem::sha256_bytes;
use rusqlite::{Connection, OptionalExtension, params};
use uuid::Uuid;

pub(crate) struct DirectProviderFileReceipt<'a> {
    pub path_id: &'a str,
    pub file_path: &'a str,
    pub after_hash: &'a str,
    pub first_backup_id: Option<Uuid>,
    pub has_change: bool,
}

pub(crate) struct DirectProviderSource {
    pub provider: ProviderView,
    pub credential_list: Vec<CredentialBinding>,
    pub source_sha256: String,
    pub first_restore_point: Option<ToolRestorePointPlan>,
    pub companion_restore_point: Option<ToolRestorePointPlan>,
}

fn read_source(
    connection: &Connection,
    selection: &DirectProviderSelection,
) -> Result<DirectProviderSource, CommandError> {
    selection.validate()?;
    super::routing_takeover_repository::ensure_no_native_takeover(
        connection,
        Some(&selection.tool_id),
    )?;
    let provider = find_provider(connection, selection.provider_id)?;
    if provider.revision != selection.expected_provider_revision || !provider.enabled {
        return Err(CommandError::conflict(
            "Provider 已变化或已禁用，请重新审查",
        ));
    }
    ensure_no_credential_pending(connection, selection.provider_id)?;
    let binding: Option<(String, u64)> = connection
        .query_row(
            "SELECT mode,revision FROM tool_bindings WHERE tool_id=?1",
            [selection.tool_id.as_str()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    if binding.as_ref().map(|(_, revision)| *revision) != selection.expected_binding_revision {
        return Err(CommandError::conflict("工具绑定已变化，请重新审查"));
    }
    if binding.as_ref().is_some_and(|(mode, _)| mode != "direct") {
        return Err(CommandError::new(
            ErrorCode::UnsupportedVersion,
            "请先完成原路由恢复，再切换原生直连 Provider",
        ));
    }
    let tool_provider: Option<(bool, u64, String, String)> = connection.query_row(
        "SELECT enabled,revision,config_patch_json,model_mapping_json FROM tool_provider_bindings WHERE tool_id=?1 AND provider_id=?2",
        params![selection.tool_id.as_str(), selection.provider_id.to_string()],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))).optional()?;
    if let Some((enabled, revision, config_patch, model_mapping)) = &tool_provider {
        if !enabled || *revision >= i64::MAX as u64 {
            return Err(CommandError::conflict(
                "工具 Provider 绑定已禁用或版本达到上限",
            ));
        }
        let config_patch: serde_json::Value = serde_json::from_str(config_patch)
            .map_err(|_| CommandError::new(ErrorCode::UnsupportedFormat, "工具专属配置无法解析"))?;
        let model_mapping: serde_json::Value = serde_json::from_str(model_mapping)
            .map_err(|_| CommandError::new(ErrorCode::UnsupportedFormat, "工具模型映射无法解析"))?;
        if !config_patch
            .as_object()
            .is_some_and(|object| object.is_empty())
            || !model_mapping.is_object()
        {
            return Err(CommandError::new(
                ErrorCode::UnsupportedFormat,
                "工具专属覆盖尚未接入此直连投影，已停止以免忽略配置",
            ));
        }
    }
    let snapshot: Vec<(String, u64)> = {
        let mut statement = connection.prepare(
            "SELECT file_path,revision FROM tool_snapshots WHERE tool_id=?1 ORDER BY file_path",
        )?;
        statement
            .query_map([selection.tool_id.as_str()], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })?
            .collect::<Result<Vec<_>, _>>()?
    };
    let credential_list = read_refs(connection, selection.provider_id)?;
    if snapshot
        .iter()
        .any(|(_, revision)| *revision >= i64::MAX as u64)
    {
        return Err(CommandError::conflict("工具文件快照版本已达到上限"));
    }
    for binding in &credential_list {
        binding.validate(selection.provider_id)?;
    }
    let source_sha256 = sha256_bytes(
        &serde_json::to_vec(&(
            &provider,
            &binding,
            &tool_provider,
            &snapshot,
            &credential_list,
        ))
        .map_err(|_| CommandError::internal("直连来源摘要无法编码"))?,
    );
    let path_id = format!("{}.config", selection.tool_id.as_str());
    let first_restore_point = read_first_restore_point(connection, &selection.tool_id, &path_id)?;
    let companion_restore_point = if selection.tool_id == crate::domain::ToolId::GeminiCli {
        read_first_restore_point(connection, &selection.tool_id, "gemini_cli.auth_settings")?
    } else {
        None
    };
    Ok(DirectProviderSource {
        provider,
        credential_list,
        source_sha256,
        first_restore_point,
        companion_restore_point,
    })
}

pub(super) fn read_first_restore_point(
    connection: &Connection,
    tool_id: &crate::domain::ToolId,
    path_id: &str,
) -> Result<Option<ToolRestorePointPlan>, CommandError> {
    let stored: Option<(String, String, String, String, u64)> = connection.query_row(
        "SELECT id,operation_id,keychain_ref_json,content_hash,file_size FROM backup_records WHERE tool_id=?1 AND source_path_id=?2 AND backup_type='tool_first_write' AND storage_format='encrypted' AND key_wrap_mode='keychain' AND verified_at IS NOT NULL ORDER BY created_at,id LIMIT 1",
        params![tool_id.as_str(), path_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?))).optional()?;
    let first_restore_point = stored
        .map(
            |(backup_id, operation_id, reference, hash, size)| -> Result<_, CommandError> {
                let plan = ToolRestorePointPlan {
                    backup_id: Uuid::parse_str(&backup_id).map_err(|_| {
                        CommandError::new(ErrorCode::BackupUnavailable, "原始恢复点身份无效")
                    })?,
                    operation_id: Uuid::parse_str(&operation_id).map_err(|_| {
                        CommandError::new(ErrorCode::BackupUnavailable, "原始恢复点来源无效")
                    })?,
                    tool_id: tool_id.clone(),
                    path_id: path_id.to_owned(),
                    backup_type: ToolRestorePointKind::ToolFirstWrite,
                    keychain_ref: serde_json::from_str::<CredentialRef>(&reference).map_err(
                        |_| CommandError::new(ErrorCode::BackupUnavailable, "原始恢复点引用无效"),
                    )?,
                    envelope_hash: Some(hash),
                    file_size: Some(size),
                };
                plan.validate()?;
                Ok(plan)
            },
        )
        .transpose()?;
    Ok(first_restore_point)
}

impl Database {
    pub(crate) fn direct_provider_source(
        &self,
        selection: &DirectProviderSelection,
    ) -> Result<DirectProviderSource, CommandError> {
        self.transaction(|transaction| read_source(transaction, selection))
    }

    pub(crate) fn commit_direct_provider_switch(
        &self,
        request: &DirectProviderSwitchRequest,
        source_sha256: &str,
        file_list: &[DirectProviderFileReceipt<'_>],
        restart_required: Option<bool>,
    ) -> Result<u64, CommandError> {
        request.validate()?;
        let mut path_id_list = vec![format!("{}.config", request.selection.tool_id.as_str())];
        path_id_list.extend(
            request
                .selection
                .companion_hash_list
                .iter()
                .map(|file| file.path_id.clone()),
        );
        if file_list.len() != path_id_list.len()
            || file_list
                .iter()
                .zip(&path_id_list)
                .any(|(file, path_id)| file.path_id != path_id)
            || file_list.iter().enumerate().any(|(index, file)| {
                file_list[..index]
                    .iter()
                    .any(|other| other.file_path == file.file_path)
            })
        {
            return Err(CommandError::conflict(
                "直连发布必须包含完整且唯一的文件收据",
            ));
        }
        let request_hash = super::provider_repository::request_hash(request)?;
        self.transaction(|transaction| {
            let source = read_source(transaction, &request.selection)?;
            if source.source_sha256 != source_sha256 {
                return Err(CommandError::conflict("直连来源已变化，文件保留为待恢复"));
            }
            for file in file_list {
                let matches: bool = transaction.query_row(
                    "SELECT EXISTS(SELECT 1 FROM pending_operations p JOIN pending_operation_files f ON f.operation_id=p.operation_id JOIN operations o ON o.operation_id=p.operation_id WHERE p.operation_id=?1 AND p.tool_id=?2 AND p.operation_type='provider_direct_switch' AND p.target_provider_id=?3 AND p.request_hash=?4 AND p.phase='files_published' AND o.status='running' AND f.file_path=?5 AND f.after_hash=?6 AND f.phase='published' AND json_extract(p.source_versions_json,'$.sourceSha256')=?7 AND (SELECT COUNT(*) FROM pending_operation_files WHERE operation_id=p.operation_id)=?8 AND (f.before_hash<>f.after_hash)=?9 AND EXISTS(SELECT 1 FROM json_each(p.target_state_json,'$.filePathList') j WHERE json_extract(j.value,'$.pathId')=?10 AND json_extract(j.value,'$.filePath')=f.file_path))",
                    params![request.operation_id.to_string(), request.selection.tool_id.as_str(), request.selection.provider_id.to_string(), request_hash, file.file_path, file.after_hash, source_sha256, file_list.len() as u64, file.has_change, file.path_id],
                    |row| row.get(0))?;
                if !matches { return Err(CommandError::conflict("直连发布收据与原计划不一致")); }
                let first = read_first_restore_point(transaction, &request.selection.tool_id, file.path_id)?;
                if file.first_backup_id != first.map(|plan| plan.backup_id)
                    || (file.has_change && file.first_backup_id.is_none())
                {
                    return Err(CommandError::new(ErrorCode::BackupUnavailable, "原始恢复点索引不可用"));
                }
            }
            let now = unix_millis()?;
            let revision = request.selection.expected_binding_revision.map_or(1, |revision| revision + 1);
            if let Some(before_revision) = request.selection.expected_binding_revision {
                let changed = transaction.execute(
                    "UPDATE tool_bindings SET mode='direct',current_provider_id=?2,direct_provider_id=?2,revision=?3,updated_at=?4 WHERE tool_id=?1 AND revision=?5 AND mode='direct'",
                    params![request.selection.tool_id.as_str(), request.selection.provider_id.to_string(), revision, now, before_revision])?;
                if changed != 1 { return Err(CommandError::conflict("工具绑定已变化")); }
            } else {
                transaction.execute("INSERT INTO tool_bindings(tool_id,mode,current_provider_id,direct_provider_id,revision,updated_at) VALUES(?1,'direct',?2,?2,?3,?4)",
                    params![request.selection.tool_id.as_str(), request.selection.provider_id.to_string(), revision, now])?;
            }
            transaction.execute(
                "INSERT INTO tool_provider_bindings(tool_id,provider_id,enabled,model_mapping_json,revision,updated_at) VALUES(?1,?2,1,json_object('default',?3),1,?4) ON CONFLICT(tool_id,provider_id) DO UPDATE SET model_mapping_json=json_set(model_mapping_json,'$.default',?3),revision=revision+1,updated_at=?4",
                params![request.selection.tool_id.as_str(), request.selection.provider_id.to_string(), request.selection.model_id, now])?;
            for file in file_list {
                transaction.execute(
                    "INSERT INTO tool_snapshots(tool_id,file_path,file_hash,desired_hash,projection_version,last_written_at,last_verified_at,restart_required,revision,restore_backup_id,sync_status) VALUES(?1,?2,?3,?3,?4,?8,?5,?6,1,?7,'synced') ON CONFLICT(tool_id,file_path) DO UPDATE SET file_hash=?3,desired_hash=?3,projection_version=?4,last_written_at=COALESCE(?8,last_written_at),last_verified_at=?5,restart_required=?6,revision=revision+1,restore_backup_id=?7,sync_status='synced'",
                    params![request.selection.tool_id.as_str(), file.file_path, file.after_hash, format!("provider-direct-v1:{revision}"), now, restart_required, file.first_backup_id.map(|id| id.to_string()), file.has_change.then_some(now)])?;
            }
            Self::complete_config_pending_in_transaction(transaction, request.operation_id, &request_hash, "committed", Some(revision))?;
            Ok(revision)
        })
    }
}
