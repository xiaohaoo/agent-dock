use super::Database;
use crate::{
    domain::{CommandError, prompt_sync::*},
    platform::filesystem::sha256_bytes,
};
use rusqlite::{Connection, OptionalExtension, params};

fn read_source(
    connection: &Connection,
    selection: &PromptSyncSelection,
) -> Result<Vec<PromptSyncItem>, CommandError> {
    let mut query = connection.prepare("SELECT p.id,p.name,p.content,p.revision,b.revision,(p.enabled AND b.enabled),b.sort_order FROM prompts p JOIN prompt_bindings b ON b.prompt_id=p.id WHERE b.tool_id=?1 AND b.target_path=?2 ORDER BY b.sort_order,p.id LIMIT 201")?;
    let item_list = query
        .query_map(
            params![selection.tool_id.as_str(), selection.target_path],
            |row| {
                let id: String = row.get(0)?;
                let prompt_id = uuid::Uuid::parse_str(&id).map_err(|error| {
                    rusqlite::Error::FromSqlConversionFailure(
                        0,
                        rusqlite::types::Type::Text,
                        Box::new(error),
                    )
                })?;
                Ok(PromptSyncItem {
                    prompt_id,
                    name: row.get(1)?,
                    content: row.get(2)?,
                    revision: row.get(3)?,
                    binding_revision: row.get(4)?,
                    enabled: row.get(5)?,
                    sort_order: row.get(6)?,
                })
            },
        )?
        .collect::<Result<Vec<_>, _>>()?;
    if item_list.len() > 200
        || item_list
            .iter()
            .map(|item| item.content.len())
            .sum::<usize>()
            > 8 * 1024 * 1024
    {
        return Err(CommandError::invalid("单目标 Prompt 超过 200 项或 8 MiB"));
    }
    Ok(item_list)
}

pub(crate) fn source_hash(source_list: &[PromptSyncItem]) -> Result<String, CommandError> {
    Ok(sha256_bytes(&serde_json::to_vec(source_list).map_err(
        |_| CommandError::internal("Prompt 来源无法编码"),
    )?))
}

fn read_manifest(
    connection: &Connection,
    selection: &PromptSyncSelection,
    file_path: &str,
) -> Result<Option<PromptSyncManifest>, CommandError> {
    let json: Option<String> = connection.query_row(
        "SELECT entry.value FROM operations o,json_each(COALESCE(json_extract(o.cursor_json,'$.projectNativeReceipts.promptManifestList'),json_array(json_extract(o.cursor_json,'$.targetState.manifest')))) entry WHERE ((o.operation_kind='prompt_sync' AND o.owner_kind='tool') OR (o.operation_kind='config_publish' AND o.owner_kind='project')) AND o.status='committed' AND json_extract(entry.value,'$.toolId')=?1 AND json_extract(entry.value,'$.filePath')=?2 ORDER BY o.rowid DESC LIMIT 1",
        params![selection.tool_id.as_str(), file_path], |row| row.get(0),
    ).optional()?;
    json.map(|json| {
        serde_json::from_str(&json).map_err(|_| CommandError::internal("Prompt 归属收据无法读取"))
    })
    .transpose()
}

fn native_state(
    connection: &Connection,
    selection: &PromptSyncSelection,
    file_path: &str,
) -> Result<(Vec<PromptSyncItem>, Option<PromptSyncManifest>, String), CommandError> {
    let source_list = read_source(connection, selection)?;
    let previous = read_manifest(connection, selection, file_path)?;
    let imported: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM prompts WHERE source_path=?1)",
        [file_path],
        |row| row.get(0),
    )?;
    if imported
        || previous
            .as_ref()
            .is_some_and(|manifest| manifest.region_hash.is_some())
    {
        return Err(CommandError::conflict(
            "此文件已有导入来源或受管归属，请编辑现有资源或使用来源审查",
        ));
    }
    if source_list.len() >= 200 {
        return Err(CommandError::invalid(
            "目标已有 200 个 Prompt，不能继续导入",
        ));
    }
    let hash = sha256_bytes(
        &serde_json::to_vec(&(&source_list, &previous))
            .map_err(|_| CommandError::internal("初始导入来源无法编码"))?,
    );
    Ok((source_list, previous, hash))
}

fn source_state(
    connection: &Connection,
    selection: &PromptSyncSelection,
    file_path: &str,
) -> Result<(Vec<PromptSyncItem>, PromptSyncManifest, String), CommandError> {
    let source_list = read_source(connection, selection)?;
    let manifest = read_manifest(connection, selection, file_path)?
        .ok_or_else(|| CommandError::conflict("此文件没有已提交受管归属，请先完成工具同步"))?;
    let hash = sha256_bytes(
        &serde_json::to_vec(&(&source_list, &manifest))
            .map_err(|_| CommandError::internal("来源摘要无法编码"))?,
    );
    Ok((source_list, manifest, hash))
}

impl Database {
    pub(crate) fn prompt_operation_status(
        &self,
        operation_id: uuid::Uuid,
        selection: &PromptSyncSelection,
        operation_type: PromptOperationType,
    ) -> Result<crate::domain::operation::OperationStatusResponse, CommandError> {
        selection.validate()?;
        if operation_id.get_version_num() != 4 {
            return Err(CommandError::invalid("Prompt 操作 ID 无效"));
        }
        let native = if matches!(operation_type, PromptOperationType::NativeImport) {
            Some(self.prompt_native_status(operation_id)?)
        } else {
            None
        };
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let cursor: Option<String> = connection.query_row(
            "SELECT cursor_json FROM operations WHERE operation_id=?1 AND operation_kind='prompt_sync' AND owner_kind='tool' AND owner_id IS NULL",
            [operation_id.to_string()], |row| row.get(0),
        ).optional()?;
        let cursor: serde_json::Value = serde_json::from_str(
            &cursor.ok_or_else(|| CommandError::not_found("Prompt 操作不存在"))?,
        )
        .map_err(|_| CommandError::internal("Prompt 操作收据无法读取"))?;
        let is_source = cursor.get("command").and_then(|value| value.as_str())
            == Some("prompt_source_reimport");
        let is_native = cursor
            .pointer("/targetState/nativeImport")
            .is_some_and(|value| !value.is_null());
        if cursor
            .pointer("/targetState/manifest/toolId")
            .and_then(|value| value.as_str())
            != Some(selection.tool_id.as_str())
            || match operation_type {
                PromptOperationType::SourceReimport => !is_source || is_native,
                PromptOperationType::NativeImport => is_source || !is_native,
                // 恢复页同时处理普通发布与初始接管；来源重新导入没有文件发布，不能进入回滚。
                PromptOperationType::ToolSync => is_source,
            }
        {
            return Err(CommandError::conflict(
                "Prompt 操作的工具或类型不符，请保留原操作 ID 核实",
            ));
        }
        if let Some(status) = native {
            Ok(status)
        } else {
            super::read_operation_status(&connection, operation_id)
        }
    }

    pub(crate) fn prompt_native_status(
        &self,
        operation_id: uuid::Uuid,
    ) -> Result<crate::domain::operation::OperationStatusResponse, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let cursor: Option<String> = connection.query_row(
            "SELECT cursor_json FROM operations WHERE operation_id=?1 AND operation_kind='prompt_sync' AND owner_kind='tool' AND owner_id IS NULL",
            [operation_id.to_string()], |row| row.get(0),
        ).optional()?;
        let cursor: serde_json::Value = serde_json::from_str(
            &cursor.ok_or_else(|| CommandError::not_found("初始导入操作不存在"))?,
        )
        .map_err(|_| CommandError::internal("初始导入收据无法读取"))?;
        let proof = cursor.pointer("/targetState/nativeImport");
        if proof
            .and_then(|value| value.get("promptId"))
            .and_then(|value| value.as_str())
            != Some(operation_id.to_string().as_str())
            || ["contentHash", "sourceFileHash"].iter().any(|field| {
                !proof
                    .and_then(|value| value.get(field))
                    .and_then(|value| value.as_str())
                    .is_some_and(|hash| {
                        hash.len() == 64
                            && hash
                                .bytes()
                                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
                    })
            })
        {
            return Err(CommandError::conflict(
                "此操作不属于 Prompt 初始导入，请保留原操作 ID 核实",
            ));
        }
        let manifest: PromptSyncManifest = serde_json::from_value(
            cursor
                .pointer("/targetState/manifest")
                .cloned()
                .unwrap_or(serde_json::Value::Null),
        )
        .map_err(|_| CommandError::conflict("初始导入归属收据无效"))?;
        let mut status = super::read_operation_status(&connection, operation_id)?;
        let terminal = matches!(
            status.status,
            crate::domain::operation::OperationStatus::Committed
                | crate::domain::operation::OperationStatus::RolledBack
                | crate::domain::operation::OperationStatus::NotPublished
        );
        if !matches!(
            manifest.tool_id,
            crate::domain::ToolId::ClaudeCode
                | crate::domain::ToolId::Codex
                | crate::domain::ToolId::GeminiCli
        ) || manifest.region_hash.is_none()
            || manifest
                .item_list
                .iter()
                .filter(|item| item.prompt_id == operation_id)
                .count()
                != 1
            || if terminal {
                !status.files.is_empty()
            } else {
                status.files.len() != 1
                    || status.files[0].path_id
                        != format!("path-{}", sha256_bytes(manifest.file_path.as_bytes()))
            }
            || cursor.pointer("/targetState/filePathList")
                != Some(&serde_json::json!([{
                    "pathId": format!("{}.prompt_user", manifest.tool_id.as_str()), "filePath": manifest.file_path
                }]))
        {
            return Err(CommandError::conflict("初始导入的工具或文件归属不符"));
        }
        if terminal {
            let confirmed: bool = connection.query_row(
                "SELECT EXISTS(SELECT 1 FROM config_operation_results WHERE operation_id=?1 AND tool_id=?4 AND request_hash=?2 AND result=?3)",
                params![operation_id.to_string(), cursor.get("requestHash").and_then(|value| value.as_str()), cursor.pointer("/result/status").and_then(|value| value.as_str()), manifest.tool_id.as_str()], |row| row.get(0),
            )?;
            if !confirmed {
                return Err(CommandError::conflict("初始导入终态收据缺失"));
            }
        } else {
            status.files[0].path_id = format!("{}.prompt_user", manifest.tool_id.as_str());
        }
        Ok(status)
    }

    pub(crate) fn prompt_native_state(
        &self,
        selection: &PromptSyncSelection,
        file_path: &str,
    ) -> Result<(Vec<PromptSyncItem>, Option<PromptSyncManifest>, String), CommandError> {
        selection.validate()?;
        self.transaction(|transaction| native_state(transaction, selection, file_path))
    }

    pub(crate) fn prompt_sync_first_restore_point(
        &self,
        tool_id: &crate::domain::ToolId,
    ) -> Result<Option<crate::domain::backup::ToolRestorePointPlan>, CommandError> {
        self.transaction(|transaction| {
            super::provider_switch_repository::read_first_restore_point(
                transaction,
                tool_id,
                &format!("{}.prompt_user", tool_id.as_str()),
            )
        })
    }

    pub(crate) fn prompt_sync_source(
        &self,
        selection: &PromptSyncSelection,
    ) -> Result<Vec<PromptSyncItem>, CommandError> {
        selection.validate()?;
        self.transaction(|transaction| read_source(transaction, selection))
    }

    pub(crate) fn prompt_sync_manifest(
        &self,
        selection: &PromptSyncSelection,
        file_path: &str,
    ) -> Result<Option<PromptSyncManifest>, CommandError> {
        self.transaction(|transaction| read_manifest(transaction, selection, file_path))
    }

    pub(crate) fn prompt_source_state(
        &self,
        selection: &PromptSyncSelection,
        file_path: &str,
    ) -> Result<(Vec<PromptSyncItem>, PromptSyncManifest, String), CommandError> {
        selection.validate()?;
        self.transaction(|transaction| source_state(transaction, selection, file_path))
    }

    pub(crate) fn prompt_source_result(
        &self,
        request: &PromptSyncRequest,
        hash: &str,
    ) -> Result<Option<PromptSourceResult>, CommandError> {
        self.transaction(|transaction| {
            super::provider_repository::operation_result(transaction, request.operation_id, hash)
        })
    }

    pub(crate) fn commit_prompt_source(
        &self,
        request: &PromptSyncRequest,
        hash: &str,
        manifest: &PromptSyncManifest,
        block_list: &[PromptSourceBlock],
        desired_hash: &str,
        verify_file: impl Fn() -> Result<(), CommandError>,
    ) -> Result<PromptSourceResult, CommandError> {
        self.transaction(|transaction| {
            if let Some(receipt) = super::provider_repository::operation_result(transaction, request.operation_id, hash)? { return Ok(receipt); }
            let (_, _, current_hash) = source_state(transaction, &request.selection, &manifest.file_path)?;
            if current_hash != request.expected_source_hash { return Err(CommandError::conflict("本机 Prompt 或归属已变化，请重新审查")); }
            verify_file()?;
            let now = crate::domain::unix_millis()?;
            for (index, block) in block_list.iter().enumerate() {
                if transaction.execute(
                    "UPDATE prompts SET revision=revision+CASE WHEN content<>?2 THEN 1 ELSE 0 END,updated_at=CASE WHEN content<>?2 THEN ?3 ELSE updated_at END,content=?2,source_path=?4,source_hash=?5 WHERE id=?1",
                    params![block.prompt_id.to_string(), block.content, now, manifest.file_path, request.expected_config_hash],
                )? != 1 { return Err(CommandError::conflict("受管资源已被删除，不能重新导入")); }
                if transaction.execute(
                    "UPDATE prompt_bindings SET revision=revision+CASE WHEN sort_order<>?4 THEN 1 ELSE 0 END,sort_order=?4 WHERE prompt_id=?1 AND tool_id=?2 AND target_path=?3",
                    params![block.prompt_id.to_string(), request.selection.tool_id.as_str(), request.selection.target_path, index as i32],
                )? != 1 { return Err(CommandError::conflict("受管资源绑定已被移除")); }
            }
            let updated = transaction.execute("UPDATE tool_snapshots SET file_hash=?3,desired_hash=?5,last_imported_at=?4,last_verified_at=?4,sync_status=CASE WHEN ?3=?5 THEN 'synced' ELSE 'pending' END,revision=revision+1 WHERE tool_id=?1 AND file_path=?2 AND projection_version='prompt-markdown-v1'", params![request.selection.tool_id.as_str(), manifest.file_path, request.expected_config_hash, now, desired_hash])?;
            if updated != 1 { return Err(CommandError::conflict("Prompt 完整文件快照缺失")); }
            let receipt = PromptSourceResult { operation_id: request.operation_id, status: "committed".into(), imported_count: block_list.len() };
            let cursor = serde_json::json!({"command":"prompt_source_reimport","requestHash":hash,"result":receipt,"targetState":{"manifest":manifest},"sourceFileHash":request.expected_config_hash}).to_string();
            transaction.execute("INSERT INTO operations(operation_id,operation_kind,owner_kind,owner_id,phase,status,cursor_json,created_at,updated_at,completed_at) VALUES(?1,'prompt_sync','tool',NULL,'completed','committed',?2,?3,?3,?3)", params![request.operation_id.to_string(), cursor, now])?;
            verify_file()?;
            Ok(receipt)
        })
    }

    pub(crate) fn commit_prompt_sync(
        &self,
        request: &PromptSyncRequest,
        request_hash: &str,
        manifest: &PromptSyncManifest,
        after_hash: &str,
        native: Option<&PromptSyncItem>,
        verify: impl Fn(&rusqlite::Transaction<'_>) -> Result<(), CommandError>,
    ) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            let current_hash = if native.is_some() {
                native_state(transaction, &request.selection, &manifest.file_path)?.2
            } else {
                source_hash(&read_source(transaction, &request.selection)?)?
            };
            if current_hash != request.expected_source_hash {
                return Err(CommandError::conflict("Prompt 来源已变化，保留待恢复记录"));
            }
            verify(transaction)?;
            let operation_type = if native.is_some() { "prompt_native_import" } else { "prompt_tool_sync" };
            let native_proof = native.map(|item| serde_json::json!({
                "promptId": item.prompt_id,
                "contentHash": sha256_bytes(item.content.as_bytes()),
                "sourceFileHash": request.expected_config_hash,
            }));
            let ready: bool = transaction.query_row(
                "SELECT EXISTS(SELECT 1 FROM pending_operations p JOIN operations o USING(operation_id) JOIN pending_operation_files f USING(operation_id) WHERE p.operation_id=?1 AND p.operation_type=?7 AND p.request_hash=?2 AND p.phase='files_published' AND p.tool_id=?3 AND o.operation_kind='prompt_sync' AND o.owner_kind='tool' AND o.owner_id IS NULL AND o.status='running' AND f.file_path=?4 AND f.after_hash=?5 AND f.phase='published' AND (SELECT COUNT(*) FROM pending_operation_files WHERE operation_id=p.operation_id)=1 AND json_extract(p.target_state_json,'$.manifest')=json(?6) AND (?8 IS NULL OR (json_extract(p.target_state_json,'$.nativeImport')=json(?8) AND f.before_hash=?9)))",
                params![request.operation_id.to_string(), request_hash, request.selection.tool_id.as_str(), manifest.file_path, after_hash,
                    serde_json::to_value(manifest).map_err(|_| CommandError::internal("Prompt 归属无法编码"))?.to_string(),
                    operation_type, native_proof.map(|value| value.to_string()), request.expected_config_hash],
                |row| row.get(0),
            )?;
            if !ready {
                return Err(CommandError::conflict("Prompt 发布计划或收据不一致"));
            }
            let now = crate::domain::unix_millis()?;
            let has_change: bool = transaction.query_row(
                "SELECT before_hash<>after_hash FROM pending_operation_files WHERE operation_id=?1",
                [request.operation_id.to_string()], |row| row.get(0),
            )?;
            let first = super::provider_switch_repository::read_first_restore_point(transaction, &request.selection.tool_id, &request.selection.path_id())?;
            if has_change && first.is_none() {
                return Err(CommandError::new(crate::domain::ErrorCode::BackupUnavailable, "Prompt 原始恢复点缺失"));
            }
            if let Some(item) = native {
                if item.prompt_id != request.operation_id || item.revision != 0 || item.binding_revision != 0 || !item.enabled
                    || !manifest.item_list.iter().any(|block| block.prompt_id == item.prompt_id) {
                    return Err(CommandError::conflict("初始导入资源归属不一致"));
                }
                transaction.execute(
                    "INSERT INTO prompts(id,name,prompt_type,content,source_path,source_hash,enabled,revision,created_at,updated_at) VALUES(?1,?2,'system',?3,?4,?5,1,0,?6,?6)",
                    params![item.prompt_id.to_string(), item.name, item.content, manifest.file_path, request.expected_config_hash, now],
                )?;
                transaction.execute(
                    "INSERT INTO prompt_bindings(prompt_id,tool_id,target_path,enabled,sort_order,revision) VALUES(?1,?2,?3,1,?4,0)",
                    params![item.prompt_id.to_string(), request.selection.tool_id.as_str(), request.selection.target_path, item.sort_order],
                )?;
            }
            transaction.execute(
                "INSERT INTO tool_snapshots(tool_id,file_path,file_hash,desired_hash,projection_version,last_written_at,last_verified_at,revision,restore_backup_id,sync_status,last_imported_at) VALUES(?1,?2,?3,?3,'prompt-markdown-v1',?4,?5,1,?6,'synced',?7) ON CONFLICT(tool_id,file_path) DO UPDATE SET file_hash=?3,desired_hash=?3,projection_version='prompt-markdown-v1',last_written_at=COALESCE(?4,last_written_at),last_verified_at=?5,revision=revision+1,restore_backup_id=?6,sync_status='synced',last_imported_at=COALESCE(?7,last_imported_at)",
                params![request.selection.tool_id.as_str(), manifest.file_path, after_hash, has_change.then_some(now), now, first.map(|plan| plan.backup_id.to_string()), native.map(|_| now)],
            )?;
            Self::complete_config_pending_in_transaction(transaction, request.operation_id, request_hash, "committed", None)?;
            verify(transaction)
        })
    }
}
