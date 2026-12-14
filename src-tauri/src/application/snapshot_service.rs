use crate::{
    application::{
        mcp_service::McpService, project_service::ProjectService, prompt_service::PromptService,
        provider_service::ProviderService,
    },
    domain::{
        CommandError, ErrorCode, ProviderImportRequest, mcp::McpImportRequest,
        project::ProjectImportRequest, prompt::PromptImportRequest, snapshot::*, unix_millis,
    },
    platform::filesystem::sha256_bytes,
    repository::Database,
};
use serde::Serialize;
use sha2::Digest;
use std::collections::HashSet;
use std::io::{Cursor, Read, Write};
use uuid::Uuid;
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

pub struct SnapshotService;

impl SnapshotService {
    pub fn export(
        database: &Database,
        store: &dyn crate::platform::credential::CredentialStore,
    ) -> Result<SnapshotExportArtifact, CommandError> {
        let snapshot =
            super::export_safety_service::ExportSafetyService::json(database, store, || {
                Self::collect(database)
            })?;
        Self::encode(&snapshot)
    }

    fn collect(database: &Database) -> Result<ConfigSnapshot, CommandError> {
        database.collect_config_snapshot()
    }

    pub fn encode(snapshot: &ConfigSnapshot) -> Result<SnapshotExportArtifact, CommandError> {
        validate_snapshot(snapshot)?;
        let database_json = serde_json::to_vec(&snapshot)
            .map_err(|_| CommandError::internal("配置快照编码失败"))?;
        if database_json.len() > 8 * 1024 * 1024 {
            return Err(CommandError::invalid("配置快照数据库快照过大"));
        }
        let snapshot_id = Uuid::new_v4();
        let mut manifest = SnapshotManifest {
            format: SNAPSHOT_FORMAT.into(),
            snapshot_id,
            created_at: unix_millis()?,
            app_version: env!("CARGO_PKG_VERSION").into(),
            contains_device_paths: false,
            objects: vec![
                SnapshotManifestObject {
                    kind: "database".into(),
                    id: snapshot_id.to_string(),
                    relative_path: "database.json".into(),
                    size: database_json.len() as u64,
                    sha256: sha256_bytes(&database_json),
                    deleted: false,
                    revision: 1,
                },
                SnapshotManifestObject {
                    kind: "resources".into(),
                    id: snapshot_id.to_string(),
                    relative_path: "resources/".into(),
                    size: 0,
                    sha256: sha256_bytes(b""),
                    deleted: false,
                    revision: 1,
                },
            ],
            manifest_sha256: String::new(),
        };
        let manifest_without_hash = serde_json::to_vec(&manifest)
            .map_err(|_| CommandError::internal("配置快照清单编码失败"))?;
        manifest.manifest_sha256 = sha256_bytes(&manifest_without_hash);
        let manifest_json = serde_json::to_vec(&manifest)
            .map_err(|_| CommandError::internal("配置快照清单编码失败"))?;
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        let options = SimpleFileOptions::default();
        writer
            .start_file("manifest.json", options)
            .map_err(|_| CommandError::internal("配置快照归档失败"))?;
        writer
            .write_all(&manifest_json)
            .map_err(|_| CommandError::internal("配置快照归档失败"))?;
        writer
            .start_file("database.json", options)
            .map_err(|_| CommandError::internal("配置快照归档失败"))?;
        writer
            .write_all(&database_json)
            .map_err(|_| CommandError::internal("配置快照归档失败"))?;
        writer
            .add_directory("resources/", options)
            .map_err(|_| CommandError::internal("配置快照归档失败"))?;
        let archive = writer
            .finish()
            .map_err(|_| CommandError::internal("配置快照归档失败"))?
            .into_inner();
        Ok(SnapshotExportArtifact {
            format: SNAPSHOT_FORMAT.into(),
            version: 1,
            archive_sha256: sha256_bytes(&archive),
            file_size: archive.len() as u64,
            archive_base64: base64::Engine::encode(
                &base64::engine::general_purpose::STANDARD,
                archive,
            ),
        })
    }

    pub fn preview(
        database: &Database,
        operation_id: Uuid,
        snapshot: &ConfigSnapshot,
    ) -> Result<SnapshotPreview, CommandError> {
        validate_snapshot(snapshot)?;
        Self::preview_with_current(operation_id, snapshot, &Self::collect(database)?)
    }

    fn preview_with_current(
        operation_id: Uuid,
        snapshot: &ConfigSnapshot,
        current: &ConfigSnapshot,
    ) -> Result<SnapshotPreview, CommandError> {
        let mut conflict_list = Vec::new();
        compare_items(
            "provider",
            snapshot
                .provider_snapshot
                .providers
                .iter()
                .map(|item| (item.name.clone(), item)),
            current
                .provider_snapshot
                .providers
                .iter()
                .map(|item| (item.name.clone(), item)),
            &mut conflict_list,
        )?;
        compare_items(
            "mcp",
            snapshot
                .mcp_snapshot
                .mcp_list
                .iter()
                .map(|item| (item.name.clone(), item)),
            current
                .mcp_snapshot
                .mcp_list
                .iter()
                .map(|item| (item.name.clone(), item)),
            &mut conflict_list,
        )?;
        compare_items(
            "prompt",
            snapshot
                .prompt_snapshot
                .prompt_list
                .iter()
                .map(|item| (item.name.clone(), item)),
            current
                .prompt_snapshot
                .prompt_list
                .iter()
                .map(|item| (item.name.clone(), item)),
            &mut conflict_list,
        )?;
        compare_items(
            "project",
            snapshot
                .project_snapshot
                .project_list
                .iter()
                .map(|item| (item.directory_id.clone(), item)),
            current
                .project_snapshot
                .project_list
                .iter()
                .map(|item| (item.directory_id.clone(), item)),
            &mut conflict_list,
        )?;
        Ok(SnapshotPreview {
            operation_id,
            format: snapshot.format.clone(),
            version: snapshot.version,
            provider_count: snapshot.provider_snapshot.providers.len() as u32,
            mcp_count: snapshot.mcp_snapshot.mcp_list.len() as u32,
            prompt_count: snapshot.prompt_snapshot.prompt_list.len() as u32,
            skill_count: snapshot
                .project_snapshot
                .project_list
                .iter()
                .flat_map(|item| item.snapshot.tool_list.iter())
                .flat_map(|tool| tool.resource_snapshot_list.iter())
                .filter(|resource| {
                    matches!(
                        resource.resource_kind,
                        crate::domain::project::ProjectResourceKind::Skill
                    )
                })
                .count() as u32,
            project_count: snapshot.project_snapshot.project_list.len() as u32,
            status: if conflict_list.is_empty() {
                "ready"
            } else {
                "conflict"
            }
            .into(),
            conflict_list,
        })
    }

    pub fn import(
        database: &Database,
        store: &dyn crate::platform::credential::CredentialStore,
        request: &SnapshotImportRequest,
    ) -> Result<SnapshotImportResult, CommandError> {
        if request.operation_id.get_version_num() != 4
            || !request.confirm
            || request.resolution_list.len() > 800
        {
            return Err(CommandError::invalid("配置快照导入需要 UUID v4 和明确确认"));
        }
        let snapshot = decode_archive(&request.archive_base64, &request.archive_sha256)?;
        if request.preview_only
            || matches!(request.conflict_policy, SnapshotConflictPolicy::PreviewOnly)
        {
            let preview = Self::preview(database, request.operation_id, &snapshot)?;
            return Ok(SnapshotImportResult {
                operation_id: request.operation_id,
                status: "preview".into(),
                imported_provider_count: 0,
                imported_mcp_count: 0,
                imported_prompt_count: 0,
                imported_project_count: 0,
                skipped_conflict_count: preview.conflict_list.len() as u32,
                replaced_count: 0,
                preview,
            });
        }
        database.begin_snapshot_operation(request)?;
        let result = super::export_safety_service::ExportSafetyService::write_json(
            database,
            store,
            &snapshot,
            |transaction, guard| {
                // 同一 ID 并发重放必须先读权威结果，再在写事务内复核本地冲突。
                if let Some(result) =
                    Database::begin_snapshot_operation_in_transaction(transaction, request)?
                {
                    return Ok(result);
                }
                let current = Database::collect_config_snapshot_in_transaction(transaction)?;
                let preview =
                    Self::preview_with_current(request.operation_id, &snapshot, &current)?;
                let plan = Self::prepare_import_plan(request, &snapshot, &preview, &current)?;
                Database::apply_snapshot_plan(
                    transaction,
                    request.operation_id,
                    preview,
                    plan,
                    guard,
                )
            },
        );
        result.map_err(|mut error| {
            let _ = database.fail_snapshot_operation(request.operation_id, &error);
            error.operation_id = Some(request.operation_id);
            error
        })
    }

    fn prepare_import_plan(
        request: &SnapshotImportRequest,
        snapshot: &ConfigSnapshot,
        preview: &SnapshotPreview,
        current: &ConfigSnapshot,
    ) -> Result<SnapshotImportPlan, CommandError> {
        let operation_id = request.operation_id;
        let mut replacement_identity_set = HashSet::new();
        if matches!(request.conflict_policy, SnapshotConflictPolicy::AskEach) {
            if request.resolution_list.len() != preview.conflict_list.len() {
                return Err(CommandError::conflict(
                    "冲突集合已变化或选择不完整，请重新预览",
                ));
            }
            let mut resolution_identity_set = HashSet::new();
            for resolution in &request.resolution_list {
                if !resolution_identity_set
                    .insert((&resolution.resource_kind, &resolution.identity))
                {
                    return Err(CommandError::invalid("同一快照冲突不能重复选择"));
                }
                let conflict = preview
                    .conflict_list
                    .iter()
                    .find(|conflict| {
                        conflict.resource_kind == resolution.resource_kind
                            && conflict.identity == resolution.identity
                    })
                    .ok_or_else(|| CommandError::conflict("冲突对象已变化，请重新预览"))?;
                if conflict.incoming_hash != resolution.incoming_hash
                    || conflict.existing_hash != resolution.existing_hash
                {
                    return Err(CommandError::conflict("预览后对象内容已变化，请重新预览"));
                }
                if resolution.choice == SnapshotResolutionChoice::ReplaceLocal {
                    replacement_identity_set.insert((
                        resolution.resource_kind.clone(),
                        resolution.identity.clone(),
                    ));
                }
            }
        } else if !request.resolution_list.is_empty() {
            return Err(CommandError::invalid("逐项选择必须使用 ask_each 冲突策略"));
        }
        let conflict_identity_set: std::collections::HashSet<_> = preview
            .conflict_list
            .iter()
            .filter(|item| {
                !replacement_identity_set
                    .contains(&(item.resource_kind.clone(), item.identity.clone()))
            })
            .map(|item| (item.resource_kind.as_str(), item.identity.as_str()))
            .collect();
        let provider_list = snapshot
            .provider_snapshot
            .providers
            .iter()
            .filter(|item| !conflict_identity_set.contains(&("provider", item.name.as_str())))
            .cloned()
            .collect::<Vec<_>>();
        let mcp_list = snapshot
            .mcp_snapshot
            .mcp_list
            .iter()
            .filter(|item| !conflict_identity_set.contains(&("mcp", item.name.as_str())))
            .cloned()
            .collect::<Vec<_>>();
        let prompt_list = snapshot
            .prompt_snapshot
            .prompt_list
            .iter()
            .filter(|item| !conflict_identity_set.contains(&("prompt", item.name.as_str())))
            .filter(|item| {
                !current
                    .prompt_snapshot
                    .prompt_list
                    .iter()
                    .any(|saved| saved.name == item.name)
                    || replacement_identity_set.contains(&("prompt".into(), item.name.clone()))
            })
            .cloned()
            .collect::<Vec<_>>();
        let project_list = snapshot
            .project_snapshot
            .project_list
            .iter()
            .filter(|item| {
                !conflict_identity_set.contains(&("project", item.directory_id.as_str()))
            })
            .cloned()
            .collect::<Vec<_>>();
        // 预先执行所有资源的领域校验，再在同一个 SQLite 事务中提交四类资源。
        // 这样不会出现 Provider 已导入、后续 MCP 失败却向用户报告快照整体失败的半提交状态。
        let provider_request = ProviderImportRequest {
            operation_id: child_operation(operation_id, "provider"),
            snapshot: crate::domain::ProviderExport {
                format: "agent-dock-provider-snapshot".into(),
                version: 1,
                providers: provider_list,
            },
            confirm: true,
        };
        let mcp_request = McpImportRequest {
            operation_id: child_operation(operation_id, "mcp"),
            snapshot: crate::domain::mcp::McpExport {
                format: "agent-dock-mcp-snapshot".into(),
                version: 1,
                mcp_list,
            },
            confirm: true,
        };
        let prompt_request = PromptImportRequest {
            operation_id: child_operation(operation_id, "prompt"),
            snapshot: crate::domain::prompt::PromptExport {
                format: "agent-dock-prompt-snapshot".into(),
                version: 1,
                prompt_list,
            },
            confirm: true,
        };
        let project_request = ProjectImportRequest {
            operation_id: child_operation(operation_id, "project"),
            snapshot: crate::domain::project::ProjectExport {
                format: "agent-dock-project-snapshot".into(),
                version: 3,
                project_list,
            },
            confirm: true,
        };
        let provider_patch_list = ProviderService::prepare_import(&provider_request)?;
        McpService::validate_import(&mcp_request)?;
        let prompt_write_list = PromptService::prepare_import(&prompt_request)?;
        ProjectService::validate_import(&project_request)?;
        Ok(SnapshotImportPlan {
            skipped_conflict_count: preview.conflict_list.len() as u32
                - replacement_identity_set.len() as u32,
            replacement_identity_set,
            provider_operation_id: provider_request.operation_id,
            provider_patch_list,
            mcp_request,
            prompt_write_list,
            project_request,
        })
    }
}

fn validate_snapshot(snapshot: &ConfigSnapshot) -> Result<(), CommandError> {
    if snapshot.format != SNAPSHOT_FORMAT || snapshot.version != 1 {
        return Err(CommandError::new(
            ErrorCode::UnsupportedVersion,
            "配置快照格式或版本不受支持",
        ));
    }
    if snapshot.provider_snapshot.format != "agent-dock-provider-snapshot"
        || snapshot.provider_snapshot.version != 1
        || snapshot.mcp_snapshot.format != "agent-dock-mcp-snapshot"
        || snapshot.mcp_snapshot.version != 1
        || snapshot.prompt_snapshot.format != "agent-dock-prompt-snapshot"
        || snapshot.prompt_snapshot.version != 1
        || snapshot.project_snapshot.format != "agent-dock-project-snapshot"
        || !matches!(snapshot.project_snapshot.version, 1 | 2 | 3)
    {
        return Err(CommandError::new(
            ErrorCode::UnsupportedVersion,
            "配置快照内部资源版本不受支持",
        ));
    }
    if snapshot.provider_snapshot.providers.len() > 200
        || snapshot.mcp_snapshot.mcp_list.len() > 200
        || snapshot.prompt_snapshot.prompt_list.len() > 200
        || snapshot.project_snapshot.project_list.len() > 200
    {
        return Err(CommandError::invalid("配置快照单类资源最多 200 项"));
    }
    if snapshot.project_snapshot.version < 3
        && snapshot
            .project_snapshot
            .project_list
            .iter()
            .any(|project| {
                project
                    .snapshot
                    .tool_list
                    .iter()
                    .any(|tool| tool.provider_binding.is_some())
            })
    {
        return Err(CommandError::new(
            ErrorCode::UnsupportedVersion,
            "Provider 模型绑定快照需要项目格式 v3",
        ));
    }
    // 导入按这些稳定业务身份做冲突判断；同一归档内重复身份会被 HashMap
    // 静默覆盖，必须在边界拒绝，避免预览结果与实际写入不一致。
    let mut provider_name_set = HashSet::new();
    if snapshot
        .provider_snapshot
        .providers
        .iter()
        .any(|item| !provider_name_set.insert(item.name.as_str()))
    {
        return Err(CommandError::invalid("配置快照包含重复 Provider 名称"));
    }
    let mut mcp_name_set = HashSet::new();
    if snapshot
        .mcp_snapshot
        .mcp_list
        .iter()
        .any(|item| !mcp_name_set.insert(item.name.as_str()))
    {
        return Err(CommandError::invalid("配置快照包含重复 MCP 名称"));
    }
    let mut prompt_name_set = HashSet::new();
    if snapshot
        .prompt_snapshot
        .prompt_list
        .iter()
        .any(|item| !prompt_name_set.insert(item.name.as_str()))
    {
        return Err(CommandError::invalid("配置快照包含重复 Prompt 名称"));
    }
    let mut project_directory_set = HashSet::new();
    if snapshot
        .project_snapshot
        .project_list
        .iter()
        .any(|item| !project_directory_set.insert(item.directory_id.as_str()))
    {
        return Err(CommandError::invalid("配置快照包含重复项目目录"));
    }
    Ok(())
}

fn decode_archive(
    archive_base64: &str,
    expected_hash: &str,
) -> Result<ConfigSnapshot, CommandError> {
    if archive_base64.len() > 24 * 1024 * 1024 || expected_hash.len() != 64 {
        return Err(CommandError::invalid("配置快照归档大小或哈希无效"));
    }
    let archive =
        base64::Engine::decode(&base64::engine::general_purpose::STANDARD, archive_base64)
            .map_err(|_| CommandError::invalid("配置快照归档编码无效"))?;
    if sha256_bytes(&archive) != expected_hash {
        return Err(CommandError::conflict("配置快照哈希已变化，请重新选择文件"));
    }
    let mut zip = ZipArchive::new(Cursor::new(archive))
        .map_err(|_| CommandError::invalid("配置快照归档格式无效"))?;
    if zip.len() != 3 {
        return Err(CommandError::invalid("配置快照归档清单无效"));
    }
    for index in 0..zip.len() {
        let file = zip
            .by_index(index)
            .map_err(|_| CommandError::invalid("配置快照归档条目无效"))?;
        if !matches!(
            file.name(),
            "manifest.json" | "database.json" | "resources/"
        ) || (file.name() == "resources/" && !file.is_dir())
        {
            return Err(CommandError::invalid("配置快照包含未声明条目"));
        }
    }
    let mut manifest = String::new();
    {
        let mut manifest_file = zip
            .by_name("manifest.json")
            .map_err(|_| CommandError::invalid("配置快照缺少清单"))?;
        if manifest_file.size() > 64 * 1024 {
            return Err(CommandError::invalid("配置快照清单过大"));
        }
        manifest_file
            .read_to_string(&mut manifest)
            .map_err(|_| CommandError::invalid("配置快照清单不可读"))?;
    }
    let manifest_value: SnapshotManifest =
        serde_json::from_str(&manifest).map_err(|_| CommandError::invalid("配置快照清单无效"))?;
    if manifest_value.format != SNAPSHOT_FORMAT
        || manifest_value.snapshot_id.is_nil()
        || manifest_value.snapshot_id.get_version_num() != 4
        || manifest_value.created_at <= 0
        || manifest_value.app_version.is_empty()
        || manifest_value.contains_device_paths
        || manifest_value.manifest_sha256.len() != 64
        || manifest_value.objects.len() != 2
    {
        return Err(CommandError::new(
            ErrorCode::UnsupportedVersion,
            "配置快照清单版本不受支持",
        ));
    }
    let mut unsigned_manifest = manifest_value.clone();
    unsigned_manifest.manifest_sha256.clear();
    let unsigned_manifest_bytes = serde_json::to_vec(&unsigned_manifest)
        .map_err(|_| CommandError::invalid("配置快照清单无效"))?;
    if sha256_bytes(&unsigned_manifest_bytes) != manifest_value.manifest_sha256 {
        return Err(CommandError::conflict("配置快照清单哈希不匹配"));
    }
    let database_object = manifest_value
        .objects
        .iter()
        .find(|object| object.kind == "database")
        .ok_or_else(|| CommandError::invalid("配置快照缺少数据库对象"))?;
    let resources_object = manifest_value
        .objects
        .iter()
        .find(|object| object.kind == "resources")
        .ok_or_else(|| CommandError::invalid("配置快照缺少资源对象"))?;
    if database_object.id != manifest_value.snapshot_id.to_string()
        || database_object.relative_path != "database.json"
        || database_object.deleted
        || database_object.revision == 0
        || resources_object.id != manifest_value.snapshot_id.to_string()
        || resources_object.relative_path != "resources/"
        || resources_object.size != 0
        || resources_object.sha256 != sha256_bytes(b"")
        || resources_object.deleted
        || resources_object.revision == 0
    {
        return Err(CommandError::invalid("配置快照对象清单无效"));
    }
    let mut database_json = Vec::new();
    {
        let mut database_file = zip
            .by_name("database.json")
            .map_err(|_| CommandError::invalid("配置快照缺少数据库快照"))?;
        if database_file.size() > 8 * 1024 * 1024 {
            return Err(CommandError::invalid("配置快照数据库快照过大"));
        }
        database_file
            .read_to_end(&mut database_json)
            .map_err(|_| CommandError::invalid("配置快照数据库快照不可读"))?;
    }
    if database_object.size != database_json.len() as u64
        || sha256_bytes(&database_json) != database_object.sha256
    {
        return Err(CommandError::conflict("配置快照数据库内容哈希不匹配"));
    }
    let snapshot: ConfigSnapshot = serde_json::from_slice(&database_json)
        .map_err(|_| CommandError::invalid("配置快照数据库内容无效"))?;
    validate_snapshot(&snapshot)?;
    Ok(snapshot)
}

fn compare_items<'a, T, I, J>(
    resource_kind: &str,
    incoming: I,
    existing: J,
    conflict_list: &mut Vec<SnapshotConflict>,
) -> Result<(), CommandError>
where
    T: Serialize + 'a,
    I: IntoIterator<Item = (String, &'a T)>,
    J: IntoIterator<Item = (String, &'a T)>,
{
    let mut existing_map = std::collections::HashMap::new();
    for (identity, item) in existing {
        if existing_map.insert(identity, item).is_some() {
            return Err(CommandError::conflict(
                "本机快照资源身份不唯一，请先为同名资源改名",
            ));
        }
    }
    for (identity, item) in incoming {
        if let Some(existing_item) = existing_map.get(&identity) {
            let incoming_hash = hash_item(item)?;
            let existing_hash = hash_item(*existing_item)?;
            if incoming_hash != existing_hash {
                conflict_list.push(SnapshotConflict {
                    resource_kind: resource_kind.into(),
                    identity,
                    incoming_hash,
                    existing_hash,
                });
            }
        }
    }
    Ok(())
}

fn hash_item<T: Serialize>(item: &T) -> Result<String, CommandError> {
    serde_json::to_vec(item)
        .map(|bytes| sha256_bytes(&bytes))
        .map_err(|_| CommandError::internal("配置快照哈希计算失败"))
}

fn child_operation(parent: Uuid, category: &str) -> Uuid {
    let mut bytes = [0u8; 16];
    let digest = sha2::Sha256::digest([parent.as_bytes(), category.as_bytes()].concat());
    bytes.copy_from_slice(&digest[..16]);
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Uuid::from_bytes(bytes)
}
