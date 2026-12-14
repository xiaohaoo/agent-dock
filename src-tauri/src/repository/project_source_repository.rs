use super::{credential_repository::read_refs, provider_repository};
use crate::{
    domain::{
        CommandError, ErrorCode, ProviderView, ToolId, credential::CredentialBinding, mcp::McpView,
        project::*, prompt::PromptView, skill::SkillView,
    },
    platform::credential::SecretValue,
};
use rusqlite::{OptionalExtension, Transaction, params};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::io::Write;
use uuid::Uuid;

const MAX_SOURCE_BYTES: usize = 64 * 1024 * 1024;
const MAX_ENTITY_BYTES: usize = 8 * 1024 * 1024;

/// 只借给后端编排；不得把实际正文、设备路径或凭据引用复制进项目收据。
pub(crate) struct ProjectPublicationSources {
    tool_list: Vec<ProjectToolPublicationSource>,
    source_sha256: String,
}

impl ProjectPublicationSources {
    pub(crate) fn tool_list(&self) -> &[ProjectToolPublicationSource] {
        &self.tool_list
    }

    pub(crate) fn source_sha256(&self) -> &str {
        &self.source_sha256
    }
}

pub(crate) struct ProjectToolPublicationSource {
    pub tool: ProjectToolSnapshot,
    pub provider: Option<ProjectProviderPublicationSource>,
    pub resource_list: Vec<ProjectResourcePublicationSource>,
    // 已提交归属及原生快照仅是数据库观察，不能当作实际文件验证。
    pub ownership_list: Vec<ProjectOwnershipSource>,
    pub file_snapshot_list: Vec<SecretValue>,
}

pub(crate) struct ProjectProviderPublicationSource {
    pub provider: ProviderView,
    pub credential_list: Vec<CredentialBinding>,
}

pub(crate) struct ProjectResourcePublicationSource {
    pub desired: ProjectResourcePublicationTarget,
    pub current: ProjectResourceContent,
}

/// 发布输入必须表达悬空实体的未知版本，不能用 revision=0 代替缺失。
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProjectResourcePublicationTarget {
    pub resource_id: Uuid,
    pub resource_kind: ProjectResourceKind,
    pub revision: Option<u64>,
    pub binding_revision: u64,
    pub enabled: bool,
    pub target_path: Option<String>,
    pub sort_order: i64,
}

pub(crate) enum ProjectResourceContent {
    Mcp {
        resource: Option<McpView>,
        credential_list: Vec<CredentialBinding>,
    },
    Prompt(Option<PromptView>),
    Skill(Option<SkillView>),
}

pub(crate) struct ProjectOwnershipSource {
    pub resource_kind: &'static str,
    pub receipt: SecretValue,
}

// 使用有界 writer 直接计算摘要，不为 Prompt 正文或凭据引用再分配 JSON 缓冲。
struct SourceHasher {
    hasher: Sha256,
    byte_count: usize,
    limit: usize,
}

impl Write for SourceHasher {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let next = self.byte_count.saturating_add(bytes.len());
        if next > self.limit {
            return Err(std::io::Error::other("项目发布来源大小超限"));
        }
        self.hasher.update(bytes);
        self.byte_count = next;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[derive(Default)]
struct SourceBudget {
    byte_count: usize,
}

impl SourceBudget {
    fn hash(&mut self, value: &impl Serialize) -> Result<String, CommandError> {
        let mut writer = SourceHasher {
            hasher: Sha256::new(),
            byte_count: 0,
            limit: MAX_ENTITY_BYTES.min(MAX_SOURCE_BYTES.saturating_sub(self.byte_count)),
        };
        serde_json::to_writer(&mut writer, value)
            .map_err(|_| CommandError::invalid("项目发布来源损坏或超过大小上限"))?;
        self.byte_count += writer.byte_count;
        Ok(format!("{:x}", writer.hasher.finalize()))
    }
}

/// 缺失实体保留 None；不能拿空配置代替已经删除的资源。
fn optional_resource<T>(value: Result<T, CommandError>) -> Result<Option<T>, CommandError> {
    match value {
        Ok(value) => Ok(Some(value)),
        Err(error) if matches!(error.code, ErrorCode::NotFound) => Ok(None),
        Err(error) => Err(error),
    }
}

pub(super) fn read_project_sources(
    transaction: &Transaction<'_>,
    snapshot: &ProjectSnapshot,
) -> Result<ProjectPublicationSources, CommandError> {
    let mut budget = SourceBudget::default();
    let mut hash_list = Vec::new();
    let mut tool_list = Vec::with_capacity(snapshot.tool_list.len());
    for tool in &snapshot.tool_list {
        let provider = if let Some(id) = tool.provider_id {
            provider_repository::ensure_no_credential_pending(transaction, id)?;
            optional_resource(provider_repository::find_provider(transaction, id))?
                .map(|provider| {
                    let credential_list = read_refs(transaction, id)?;
                    for binding in &credential_list {
                        binding.validate(id)?;
                    }
                    hash_list.push(budget.hash(&(&tool.tool_id, &provider, &credential_list))?);
                    Ok::<_, CommandError>(ProjectProviderPublicationSource {
                        provider,
                        credential_list,
                    })
                })
                .transpose()?
        } else {
            None
        };
        hash_list.push(budget.hash(tool)?);
        let current_list = super::project_diff_repository::read_project_resource_bindings(
            transaction,
            &tool.tool_id,
        )?;
        let mut desired_list: Vec<_> = tool
            .resource_snapshot_list
            .iter()
            .map(|resource| ProjectResourcePublicationTarget {
                resource_id: resource.resource_id,
                resource_kind: resource.resource_kind,
                revision: Some(resource.revision),
                binding_revision: resource.binding_revision,
                enabled: resource.enabled,
                target_path: resource.target_path.clone(),
                sort_order: resource.sort_order,
            })
            .collect();
        for current in current_list {
            if !desired_list.iter().any(|desired| {
                desired.resource_id == current.resource_id
                    && desired.resource_kind == current.resource_kind
                    && desired.target_path == current.target_path
            }) {
                desired_list.push(ProjectResourcePublicationTarget {
                    resource_id: current.resource_id,
                    resource_kind: current.resource_kind,
                    revision: current.resource_revision,
                    binding_revision: current.binding_revision,
                    enabled: false,
                    target_path: current.target_path,
                    sort_order: 0,
                });
            }
        }
        if desired_list.len() > 1024 {
            return Err(CommandError::invalid("项目发布来源的联合绑定超过上限"));
        }
        desired_list.sort_by_key(|desired| {
            (
                desired.resource_kind.as_str(),
                desired.resource_id,
                desired.target_path.clone(),
            )
        });
        let mut resource_list = Vec::with_capacity(desired_list.len());
        for desired in desired_list {
            hash_list.push(budget.hash(&(&tool.tool_id, &desired))?);
            let current = match desired.resource_kind {
                ProjectResourceKind::Mcp => {
                    require_small_entity(
                        transaction,
                        desired.resource_id,
                        "SELECT length(CAST(config_json AS BLOB)) FROM mcp_servers WHERE id=?1",
                    )?;
                    let pending: bool = transaction.query_row(
                        "SELECT EXISTS(SELECT 1 FROM credential_pending_operations WHERE owner_kind='mcp' AND owner_id=?1)",
                        [desired.resource_id.to_string()], |row| row.get(0),
                    )?;
                    if pending {
                        return Err(CommandError::new(
                            ErrorCode::RecoveryRequired,
                            "项目 MCP 凭据存在待恢复操作",
                        ));
                    }
                    let mut resource = optional_resource(super::mcp_repository::read_mcp(
                        transaction,
                        desired.resource_id,
                    ))?;
                    if let Some(resource) = &mut resource {
                        resource
                            .binding_list
                            .retain(|binding| binding.tool_id == tool.tool_id);
                    }
                    let credential_list = super::mcp_repository::read_mcp_credential_refs(
                        transaction,
                        desired.resource_id,
                    )?;
                    for binding in &credential_list {
                        binding.validate_mcp(desired.resource_id)?;
                    }
                    hash_list.push(budget.hash(&(&resource, &credential_list))?);
                    ProjectResourceContent::Mcp {
                        resource,
                        credential_list,
                    }
                }
                ProjectResourceKind::Prompt => {
                    require_small_entity(
                        transaction,
                        desired.resource_id,
                        "SELECT length(CAST(content AS BLOB)) FROM prompts WHERE id=?1",
                    )?;
                    let mut resource = optional_resource(super::prompt_repository::read_prompt(
                        transaction,
                        desired.resource_id,
                    ))?;
                    if let Some(resource) = &mut resource {
                        resource
                            .binding_list
                            .retain(|binding| binding.tool_id == tool.tool_id);
                    }
                    hash_list.push(budget.hash(&resource)?);
                    ProjectResourceContent::Prompt(resource)
                }
                ProjectResourceKind::Skill => {
                    let mut resource = optional_resource(super::skill_repository::read_skill(
                        transaction,
                        desired.resource_id,
                    ))?;
                    if let Some(resource) = &mut resource {
                        resource
                            .binding_list
                            .retain(|binding| binding.tool_id == tool.tool_id);
                    }
                    // 文件字节必须由后续 Platform 读取并重新核对；此处只冻结元数据。
                    let stored: Option<(String, Option<String>)> = transaction
                        .query_row(
                            "SELECT install_path,source_url FROM skills WHERE id=?1",
                            [desired.resource_id.to_string()],
                            |row| Ok((row.get(0)?, row.get(1)?)),
                        )
                        .optional()?;
                    hash_list.push(budget.hash(&(&resource, stored))?);
                    ProjectResourceContent::Skill(resource)
                }
            };
            resource_list.push(ProjectResourcePublicationSource { desired, current });
        }
        let file_snapshot_list = read_records(
            transaction,
            &tool.tool_id,
            "SELECT json_object('filePath',file_path,'fileHash',file_hash,'desiredHash',desired_hash,'projectionVersion',projection_version,'restoreBackupID',restore_backup_id,'revision',revision,'syncStatus',sync_status) AS body FROM tool_snapshots WHERE tool_id=?1 ORDER BY file_path LIMIT 1025",
            &mut budget,
            &mut hash_list,
        )?;
        let mut ownership_list = Vec::new();
        for (kind, sql) in OWNERSHIP_QUERY_LIST {
            hash_list.push(budget.hash(&(&tool.tool_id, kind))?);
            for receipt in
                read_records(transaction, &tool.tool_id, sql, &mut budget, &mut hash_list)?
            {
                ownership_list.push(ProjectOwnershipSource {
                    resource_kind: kind,
                    receipt,
                });
            }
        }
        tool_list.push(ProjectToolPublicationSource {
            tool: tool.clone(),
            provider,
            resource_list,
            ownership_list,
            file_snapshot_list,
        });
    }
    Ok(ProjectPublicationSources {
        tool_list,
        source_sha256: provider_repository::request_hash(&hash_list)?,
    })
}

fn require_small_entity(
    transaction: &Transaction<'_>,
    id: Uuid,
    sql: &str,
) -> Result<(), CommandError> {
    let size: Option<u64> = transaction
        .query_row(sql, [id.to_string()], |row| row.get(0))
        .optional()?;
    if size.is_some_and(|size| size > MAX_ENTITY_BYTES as u64) {
        return Err(CommandError::invalid("项目发布单个资源超过大小上限"));
    }
    Ok(())
}

fn read_records(
    transaction: &Transaction<'_>,
    tool_id: &ToolId,
    sql: &str,
    budget: &mut SourceBudget,
    hash_list: &mut Vec<String>,
) -> Result<Vec<SecretValue>, CommandError> {
    // 限制在取出正文前执行；不把损坏 JSON 的 SQLite 原错误带出边界。
    let query = format!(
        "SELECT CASE WHEN length(CAST(body AS BLOB))<=8388608 THEN body ELSE NULL END FROM ({sql})"
    );
    let mut statement = transaction
        .prepare(&query)
        .map_err(|_| CommandError::conflict("项目原生来源记录无法读取"))?;
    let mut row_list = statement
        .query(params![tool_id.as_str()])
        .map_err(|_| CommandError::conflict("项目原生归属记录损坏"))?;
    let mut record_list = Vec::new();
    while let Some(row) = row_list
        .next()
        .map_err(|_| CommandError::conflict("项目原生归属记录损坏"))?
    {
        if record_list.len() >= 1024 {
            return Err(CommandError::invalid("项目原生归属记录超过上限"));
        }
        let body: String = row
            .get::<_, Option<String>>(0)?
            .ok_or_else(|| CommandError::invalid("项目原生来源记录超过大小上限"))?;
        hash_list.push(budget.hash(&body)?);
        record_list.push(SecretValue::new(body.into_bytes()));
    }
    Ok(record_list)
}

// 只取每个实际目标的最新已提交归属，避免历史任务数量使正常项目无限增长。
const OWNERSHIP_QUERY_LIST: [(&str, &str); 3] = [
    (
        "mcp",
        "WITH entry AS (SELECT o.rowid AS sequence,json(e.value) AS body,json_extract(e.value,'$.source.mcpId') AS resource_id,json_extract(e.value,'$.filePath') AS target FROM operations o,json_each(COALESCE(json_extract(o.cursor_json,'$.targetState.ownershipList'),json_extract(o.cursor_json,'$.projectNativeReceipts.mcpOwnershipList'),json_array(json_extract(o.cursor_json,'$.targetState.ownership')))) e WHERE ((o.operation_kind='mcp_sync' AND o.owner_kind IN ('mcp','tool')) OR (o.operation_kind='config_publish' AND o.owner_kind='project')) AND o.status='committed' AND json_extract(e.value,'$.source.toolId')=?1), ranked AS (SELECT body,resource_id,target,row_number() OVER (PARTITION BY resource_id,target ORDER BY sequence DESC) AS rank FROM entry) SELECT body FROM ranked WHERE rank=1 ORDER BY resource_id,target LIMIT 1025",
    ),
    (
        "prompt",
        "WITH entry AS (SELECT o.rowid AS sequence,json(e.value) AS body,json_extract(e.value,'$.filePath') AS target FROM operations o,json_each(COALESCE(json_extract(o.cursor_json,'$.projectNativeReceipts.promptManifestList'),json_array(json_extract(o.cursor_json,'$.targetState.manifest')))) e WHERE ((o.operation_kind='prompt_sync' AND o.owner_kind='tool') OR (o.operation_kind='config_publish' AND o.owner_kind='project')) AND o.status='committed' AND json_extract(e.value,'$.toolId')=?1), ranked AS (SELECT body,target,row_number() OVER (PARTITION BY target ORDER BY sequence DESC) AS rank FROM entry) SELECT body FROM ranked WHERE rank=1 ORDER BY target LIMIT 1025",
    ),
    (
        "skill",
        "WITH entry AS (SELECT completed_at,operation_id,json_extract(cursor_json,'$.plan') AS body,owner_id AS resource_id,json_extract(cursor_json,'$.plan.rootPath') AS target FROM operations WHERE operation_kind='skill_sync' AND owner_kind='skill' AND status='committed' AND json_extract(cursor_json,'$.action')='skill_native_sync' AND json_extract(cursor_json,'$.plan.request.preview.selection.toolId')=?1 UNION ALL SELECT o.completed_at,o.operation_id,json(e.value) AS body,json_extract(e.value,'$.skillId') AS resource_id,json_extract(e.value,'$.targetPath') AS target FROM operations o,json_each(COALESCE(json_extract(o.cursor_json,'$.projectNativeReceipts.skillOwnershipList'),json_array())) e WHERE o.operation_kind='config_publish' AND o.owner_kind='project' AND o.status='committed' AND json_extract(e.value,'$.toolId')=?1), ranked AS (SELECT body,resource_id,target,row_number() OVER (PARTITION BY resource_id,target ORDER BY completed_at DESC,operation_id DESC) AS rank FROM entry) SELECT body FROM ranked WHERE rank=1 ORDER BY resource_id,target LIMIT 1025",
    ),
];
