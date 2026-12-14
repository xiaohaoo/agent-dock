use super::{ProjectApplyPlan, read_project_apply_plan, request_hash, revalidate_prepared_plan};
use crate::{
    config::contract,
    domain::{
        CapabilityState, CommandError, ErrorCode, ToolId, operation::OperationStatusResponse,
        portable_snapshot, project::*, validate_operation_id,
    },
    platform::{filesystem::FilePublishPlan, lock},
    repository::{
        Database,
        config_operation_repository::{
            ConfigPendingFile, ConfigPendingOwner, ConfigPendingPlan, validate_config_file_owner,
        },
        project_source_repository::read_project_sources,
        read_operation_metadata,
    },
};
use rusqlite::{OptionalExtension, Transaction};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};
use uuid::Uuid;

const MAX_INTENT_BYTES: usize = 8 * 1024 * 1024;

mod completion;
mod recovery;
pub(crate) use completion::{ProjectNativeReceipts, ProjectSkillOwnership};

/// 后端文件计划，不含原文、目标正文或凭据引用。登记不代替实际路径/CLI 的发布授权。
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ProjectPublicationFile {
    pub tool_id: ToolId,
    pub path_id: String,
    pub file_path: String,
    #[serde(default = "default_before_exists")]
    pub before_exists: bool,
    pub before_hash: String,
    /// 发布完成后目标是否应继续存在；Skill 归属清理使用 false 表示安全删除。
    #[serde(default = "default_after_exists")]
    pub after_exists: bool,
    pub after_hash: String,
    pub contract_version: u32,
    pub observed_version: String,
    pub cli_revision: Option<u64>,
}

fn default_before_exists() -> bool {
    true
}

fn default_after_exists() -> bool {
    true
}

/// 仅供后端恢复编排读取；包含来源的 plan 不可 Debug/Serialize。
pub(crate) struct ProjectPublicationCheckpoint {
    pub plan: ProjectApplyPlan,
    pub file_list: Vec<ProjectPublicationFile>,
    pub operation: OperationStatusResponse,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PublicationIntent {
    version: u32,
    request: ProjectApplyRequest,
    project_revision: u64,
    source_snapshot_hash: String,
    effective_snapshot_hash: String,
    observed_state_hash: String,
    publication_source_hash: String,
    file_list: Vec<ProjectPublicationFile>,
}

impl PublicationIntent {
    fn from_plan(
        plan: &ProjectApplyPlan,
        file_list: &[ProjectPublicationFile],
    ) -> Result<Self, CommandError> {
        validate_operation_id(plan.request.operation_id, 0, plan.request.confirm)?;
        if matches!(
            plan.request.conflict_policy,
            ProjectConflictPolicy::PreviewOnly
        ) || plan.effective_snapshot.tool_list.is_empty()
        {
            return Err(CommandError::invalid(
                "项目预览或空有效计划不能登记原生发布",
            ));
        }
        let sources = plan.publication_sources.as_ref().ok_or_else(|| {
            CommandError::conflict("项目发布计划没有冻结真实资源来源，请重新准备")
        })?;
        validate_file_list(file_list)?;
        let tool_set: HashSet<_> = plan
            .effective_snapshot
            .tool_list
            .iter()
            .map(|tool| &tool.tool_id)
            .collect();
        let file_tool_set: HashSet<_> = file_list.iter().map(|file| &file.tool_id).collect();
        if tool_set != file_tool_set {
            return Err(CommandError::conflict(
                "项目发布文件必须覆盖全部有效工具且不能包含额外工具",
            ));
        }
        let mut file_list = file_list.to_vec();
        file_list.sort_by(|left, right| left.file_path.cmp(&right.file_path));
        Ok(Self {
            version: 1,
            request: plan.request.clone(),
            project_revision: plan.project_revision,
            source_snapshot_hash: plan.source_snapshot_hash.clone(),
            effective_snapshot_hash: plan.effective_snapshot_hash.clone(),
            observed_state_hash: plan.observed_state_hash.clone(),
            publication_source_hash: sources.source_sha256().into(),
            file_list,
        })
    }

    fn pending_plan(&self) -> Result<ConfigPendingPlan, CommandError> {
        let intent = serde_json::to_value(self)
            .map_err(|_| CommandError::internal("项目发布意图无法编码"))?;
        let target_state_json = serde_json::json!({"projectPublicationIntent":intent}).to_string();
        if target_state_json.len() > MAX_INTENT_BYTES {
            return Err(CommandError::invalid("项目发布意图超过 8 MiB 上限"));
        }
        let file_list = self
            .file_list
            .iter()
            .map(|file| {
                let temporary = FilePublishPlan::temporary_path_for(
                    Path::new(&file.file_path),
                    self.request.operation_id,
                )?;
                Ok(ConfigPendingFile {
                    tool_id: file.tool_id.clone(),
                    file_path: file.file_path.clone(),
                    before_hash: file.before_exists.then(|| file.before_hash.clone()),
                    after_hash: file.after_hash.clone(),
                    temp_path: Some(
                        temporary
                            .to_str()
                            .ok_or_else(|| CommandError::invalid("项目暂存路径编码无效"))?
                            .into(),
                    ),
                    rollback_temp_path: None,
                })
            })
            .collect::<Result<Vec<_>, CommandError>>()?;
        Ok(ConfigPendingPlan {
            operation_id: self.request.operation_id,
            owner: ConfigPendingOwner::Project(self.request.project_id),
            operation_type: "project_native_apply".into(),
            request_hash: request_hash(&self.request)?,
            target_provider_id: None,
            target_state_json,
            source_versions_json:
                serde_json::json!({"projectPublicationIntentHash":request_hash(self)?}).to_string(),
            expected_revision: self.project_revision,
            file_list,
        })
    }
}

fn validate_file_list(file_list: &[ProjectPublicationFile]) -> Result<(), CommandError> {
    if !(1..=crate::repository::config_operation_repository::MAX_PROJECT_FILES)
        .contains(&file_list.len())
    {
        return Err(CommandError::invalid("项目发布意图需要 1～10004 个文件"));
    }
    let contract_list = contract::catalog()?;
    let mut target_set = HashSet::new();
    let mut path_id_set = HashSet::new();
    let mut tool_version_map = HashMap::new();
    for file in file_list {
        let is_hash = |hash: &str| {
            hash.len() == 64
                && hash
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        };
        if !is_hash(&file.before_hash)
            || !is_hash(&file.after_hash)
            || !Path::new(&file.file_path).is_absolute()
            || file.file_path.len() > 32768
            || file.file_path.chars().any(char::is_control)
            || !path_id_set.insert((&file.tool_id, &file.path_id))
        {
            return Err(CommandError::invalid("项目文件身份、摘要或逻辑路径无效"));
        }
        crate::domain::cli_managed::validate_cli_revision(file.cli_revision)?;
        let normalized = lock::normalize_target_path(Path::new(&file.file_path))?;
        if normalized != file.file_path || !target_set.insert(normalized) {
            return Err(CommandError::new(
                ErrorCode::PathConflict,
                "项目文件必须使用唯一的规范化目标路径",
            ));
        }
        let contract = contract_list
            .iter()
            .find(|entry| entry.tool_id == file.tool_id)
            .ok_or_else(|| {
                CommandError::new(ErrorCode::UnsupportedVersion, "项目工具契约不存在")
            })?;
        contract.verify_observed_version(Some(&file.observed_version))?;
        if file.contract_version != contract.contract_version {
            return Err(CommandError::new(
                ErrorCode::UnsupportedVersion,
                "项目文件使用的契约版本已变化",
            ));
        }
        let declared = (file.path_id == format!("{}.config", file.tool_id.as_str())
            && contract.capabilities.direct == CapabilityState::Verified
            && !contract.direct_provider_profiles.is_empty())
            || (contract.capabilities.mcp == CapabilityState::Verified
                && contract
                    .mcp_user_projection
                    .as_ref()
                    .is_some_and(|profile| profile.path_id == file.path_id))
            || (file.path_id == format!("{}.prompt_user", file.tool_id.as_str())
                && contract.capabilities.prompt == CapabilityState::Verified
                && contract.prompt_user_projection.is_some())
            || (contract
                .direct_companion
                .as_ref()
                .is_some_and(|profile| profile.path_id == file.path_id)
                && contract.capabilities.direct == CapabilityState::Verified)
            || is_declared_skill_path(contract, file);
        if !declared {
            return Err(CommandError::new(
                ErrorCode::UnsupportedVersion,
                "项目文件标识没有已声明的单文件投影契约",
            ));
        }
        if !file.after_exists
            && (!is_declared_skill_path(contract, file)
                || file.after_hash != crate::platform::filesystem::sha256_bytes(&[])
                || (!file.before_exists
                    && file.before_hash != crate::platform::filesystem::sha256_bytes(&[])))
        {
            return Err(CommandError::invalid(
                "项目删除终态必须是有效 Skill 文件且不存在的正文摘要为空",
            ));
        }
        let version = (
            file.contract_version,
            &file.observed_version,
            file.cli_revision,
        );
        if tool_version_map
            .insert(&file.tool_id, version)
            .is_some_and(|previous| previous != version)
        {
            return Err(CommandError::conflict(
                "同工具的项目文件使用了不同契约或 CLI 身份",
            ));
        }
    }
    Ok(())
}

fn is_declared_skill_path(
    contract: &contract::ToolContract,
    file: &ProjectPublicationFile,
) -> bool {
    if contract.capabilities.skills != CapabilityState::Verified
        || contract.skills_user_projection.is_none()
    {
        return false;
    }
    let prefix = format!("{}.skill.", file.tool_id.as_str());
    let Some(rest) = file.path_id.strip_prefix(&prefix) else {
        return false;
    };
    let Some((skill_id, relative_path)) = rest.split_once('.') else {
        return false;
    };
    uuid::Uuid::parse_str(skill_id).is_ok_and(|skill_id| !skill_id.is_nil())
        && portable_snapshot::validate_relative_path(relative_path).is_ok()
        && relative_path.is_ascii()
}

impl Database {
    /// 同一事务决定取消的归属和持久边界；无操作行时才能退回运行令牌。
    pub(crate) fn cancel_project_preparation_if_registered(
        &self,
        operation_id: Uuid,
        project_id: Uuid,
    ) -> Result<bool, CommandError> {
        self.transaction(|transaction| {
            let existing: Option<(bool, bool, bool, String)> = transaction.query_row(
                "SELECT o.operation_kind='config_publish' AND o.owner_kind='project' AND o.owner_id=?2 AND EXISTS(SELECT 1 FROM pending_operations p WHERE p.operation_id=o.operation_id AND p.operation_type='project_native_apply'),o.cancellable,o.cancel_requested,o.status FROM operations o WHERE o.operation_id=?1",
                rusqlite::params![operation_id.to_string(), project_id.to_string()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            ).optional()?;
            let Some((is_owned, can_cancel, is_cancelled, status)) = existing else { return Ok(false); };
            if !is_owned { return Err(CommandError::new(ErrorCode::OperationIdConflict, "项目准备与持久操作归属不符或操作已终结")); }
            if !can_cancel || !matches!(status.as_str(), "accepted" | "running" | "recovery_required" | "cancel_requested") {
                return Err(CommandError::conflict("原操作当前不可取消，请等待发布结果"));
            }
            if !is_cancelled {
                transaction.execute(
                    "UPDATE operations SET status='cancel_requested',phase='cancelling',cancel_requested=1,revision=revision+1,updated_at=?2 WHERE operation_id=?1",
                    rusqlite::params![operation_id.to_string(), crate::domain::unix_millis()?],
                )?;
            }
            Ok(true)
        })
    }

    /// 准备阶段的轻量检查，不重新读取最多8MiB的完整发布意图。
    pub(crate) fn check_project_publication_cancel(
        &self,
        operation_id: Uuid,
    ) -> Result<(), CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let cancelled: Option<bool> = connection
            .query_row(
                "SELECT o.cancel_requested FROM operations o JOIN pending_operations p USING(operation_id) WHERE o.operation_id=?1 AND o.operation_kind='config_publish' AND o.owner_kind='project' AND p.operation_type='project_native_apply'",
                [operation_id.to_string()],
                |row| row.get(0),
            )
            .optional()?;
        match cancelled {
            Some(false) => Ok(()),
            Some(true) => Err(CommandError::new(
                ErrorCode::Cancelled,
                "项目发布已取消，原操作及恢复依据保留",
            )),
            None => Err(CommandError::new(
                ErrorCode::RecoveryRequired,
                "项目待完成操作已变化，请重新加载",
            )),
        }
    }

    pub(crate) fn pending_project_publications(
        &self,
    ) -> Result<Vec<ProjectNativePendingView>, CommandError> {
        self.transaction(|transaction| {
            let mut statement = transaction.prepare(
                "SELECT o.operation_id,o.owner_id,COALESCE(p.name,'项目已删除'),o.status='recovery_required' AND json_extract(o.cursor_json,'$.projectResumeContract') IS 1 AND json_extract(o.cursor_json,'$.configRecoveryDirection') IS 'publish' AND o.cancel_requested=0 FROM operations o JOIN pending_operations n USING(operation_id) LEFT JOIN projects p ON p.id=o.owner_id WHERE o.operation_kind='config_publish' AND o.owner_kind='project' AND n.operation_type='project_native_apply' AND o.status IN ('accepted','running','cancel_requested','recovery_required') ORDER BY o.created_at,o.operation_id LIMIT 200",
            )?;
            let row_list = statement.query_map([], |row| Ok((row.get::<_,String>(0)?, row.get::<_,String>(1)?, row.get::<_,String>(2)?, row.get::<_,bool>(3)?)))?
                .collect::<Result<Vec<_>,_>>()?;
            row_list.into_iter().map(|(id, project_id, project_name, can_resume)| {
                let operation_id = Uuid::parse_str(&id).map_err(|_| CommandError::internal("项目操作ID无效"))?;
                Ok(ProjectNativePendingView {
                    project_id: Uuid::parse_str(&project_id).map_err(|_| CommandError::internal("项目归属ID无效"))?,
                    project_name, operation: read_operation_metadata(transaction, operation_id)?, can_resume,
                })
            }).collect()
        })
    }

    pub(crate) fn check_project_publication_preparing(
        &self,
        operation_id: Uuid,
    ) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            let (_, operation) = read_intent(transaction, operation_id)?;
            if operation.cancel_requested {
                return Err(CommandError::new(
                    ErrorCode::Cancelled,
                    "项目发布已取消，原操作及恢复依据保留",
                ));
            }
            if !matches!(
                operation.status,
                crate::domain::operation::OperationStatus::Running
                    | crate::domain::operation::OperationStatus::Accepted
            ) {
                return Err(CommandError::new(
                    ErrorCode::RecoveryRequired,
                    "项目操作已离开预备阶段",
                ));
            }
            Ok(())
        })
    }

    /// 与取消登记串行：同一事务关闭取消并进入发布，之后不再中断原子阶段。
    pub(crate) fn begin_project_publication(
        &self,
        plan: &ProjectApplyPlan,
        file_list: &[ProjectPublicationFile],
        verify: impl Fn(&Transaction<'_>) -> Result<(), CommandError>,
    ) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            let (intent, operation) = read_intent(transaction, plan.operation_id())?;
            if operation.cancel_requested { return Err(CommandError::new(ErrorCode::Cancelled, "项目发布已取消，保留恢复现场")); }
            if request_hash(&intent)? != request_hash(&PublicationIntent::from_plan(plan, file_list)?)? {
                return Err(CommandError::conflict("项目发布意图发生变化"));
            }
            revalidate_prepared_plan(transaction, plan)?;
            for file in file_list {
                completion::indexed_file_restore_points(transaction, plan, file)?;
            }
            verify(transaction)?;
            let now = crate::domain::unix_millis()?;
            let changed = transaction.execute(
                "UPDATE operations SET phase='publishing',status='running',cancellable=0,updated_at=?2 WHERE operation_id=?1 AND cancel_requested=0 AND status IN ('accepted','running') AND phase='preparing'",
                rusqlite::params![plan.operation_id().to_string(), now],
            )?;
            if changed != 1 { return Err(CommandError::new(ErrorCode::RecoveryRequired, "项目操作不能进入原子发布")); }
            if transaction.execute("UPDATE pending_operations SET phase='publishing',updated_at=?2 WHERE operation_id=?1 AND phase='preparing'", rusqlite::params![plan.operation_id().to_string(),now])? != 1 {
                return Err(CommandError::conflict("项目预备阶段已变化"));
            }
            Ok(())
        })
    }

    pub(crate) fn project_publication_intent_hash(
        plan: &ProjectApplyPlan,
        file_list: &[ProjectPublicationFile],
    ) -> Result<String, CommandError> {
        request_hash(&PublicationIntent::from_plan(plan, file_list)?)
    }

    /// 只登记完整持久意图；调用方必须另行核实实际投影、锁、CLI 和恢复点，不能据此提交成功。
    pub(crate) fn register_project_publication(
        &self,
        plan: &ProjectApplyPlan,
        file_list: &[ProjectPublicationFile],
    ) -> Result<(), CommandError> {
        let intent = PublicationIntent::from_plan(plan, file_list)?;
        self.transaction(|transaction| {
            // 原生 pending 占用原 operation ID，不能走普通内部 apply 的收据重放入口。
            let existing: bool = transaction.query_row(
                "SELECT EXISTS(SELECT 1 FROM operations WHERE operation_id=?1)",
                [plan.request.operation_id.to_string()],
                |row| row.get(0),
            )?;
            if existing {
                let (stored, _) = read_intent(transaction, plan.request.operation_id)?;
                if request_hash(&stored)? != request_hash(&intent)? {
                    return Err(CommandError::new(
                        ErrorCode::OperationIdConflict,
                        "原项目操作已冻结不同的发布意图",
                    ));
                }
                // 同 ID 登记幂等不代表来源仍可用于发布；漂移也必须失败并保留原 pending。
                revalidate_prepared_plan(transaction, plan)?;
                return Ok(());
            }
            revalidate_prepared_plan(transaction, plan)?;
            Database::create_config_pending_in_transaction(transaction, &intent.pending_plan()?)?;
            transaction.execute(
                "UPDATE operations SET cancellable=1,cursor_json=json_set(cursor_json,'$.projectResumeContract',1,'$.configRecoveryDirection','publish') WHERE operation_id=?1",
                [plan.operation_id().to_string()],
            )?;
            Ok(())
        })
    }

    /// 重建的来源只用于后端核对，返回原操作状态；不会把中断状态复位为可发布。
    pub(crate) fn read_project_publication_checkpoint(
        &self,
        operation_id: Uuid,
    ) -> Result<ProjectPublicationCheckpoint, CommandError> {
        validate_operation_id(operation_id, 0, true)?;
        self.transaction(|transaction| {
            let (intent, operation) = read_intent(transaction, operation_id)?;
            let mut plan = read_project_apply_plan(transaction, &intent.request)?;
            plan.publication_sources = Some(read_project_sources(transaction, plan.snapshot())?);
            let current_intent = PublicationIntent::from_plan(&plan, &intent.file_list)?;
            if request_hash(&current_intent)? != request_hash(&intent)? {
                return Err(CommandError::conflict(
                    "项目原生发布的冻结来源已变化，请保留原操作并恢复",
                ));
            }
            Ok(ProjectPublicationCheckpoint {
                plan,
                file_list: intent.file_list,
                operation,
            })
        })
    }
}

/// 回滚只读取原发布意图及逐文件计划，不依赖可能已经变化的项目资源来源。
pub(in crate::repository) fn read_publication_rollback_files(
    transaction: &Transaction<'_>,
    operation_id: Uuid,
) -> Result<Vec<ProjectPublicationFile>, CommandError> {
    read_intent(transaction, operation_id).map(|(intent, _)| intent.file_list)
}

fn read_intent(
    transaction: &Transaction<'_>,
    operation_id: Uuid,
) -> Result<(PublicationIntent, OperationStatusResponse), CommandError> {
    // 在 SQL 边界限额，避免损坏记录先分配整份巨型 JSON 再检查大小。
    let row: Option<(Option<String>, Option<String>, Option<String>, i64, String)> = transaction.query_row(
        "SELECT CASE WHEN length(CAST(o.cursor_json AS BLOB))<=?2 THEN o.cursor_json END,CASE WHEN length(CAST(p.target_state_json AS BLOB))<=?3 THEN p.target_state_json END,CASE WHEN length(CAST(p.source_versions_json AS BLOB))<=4096 THEN p.source_versions_json END,p.expected_revision,o.owner_id FROM operations o JOIN pending_operations p USING(operation_id) WHERE o.operation_id=?1 AND o.operation_kind='config_publish' AND o.owner_kind='project' AND p.operation_type='project_native_apply' AND p.tool_id IS NULL AND p.target_provider_id IS NULL AND p.format_version=2 AND p.request_hash=json_extract(o.cursor_json,'$.requestHash') AND o.status IN ('accepted','running','recovery_required','cancel_requested') AND NOT EXISTS(SELECT 1 FROM config_operation_results WHERE operation_id=o.operation_id)",
        rusqlite::params![operation_id.to_string(),(MAX_INTENT_BYTES+512*1024) as u64,MAX_INTENT_BYTES as u64], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?,row.get(4)?)),
    ).optional()?;
    let (cursor, target_state, source_versions, revision, owner_id) = row.ok_or_else(|| {
        CommandError::new(
            ErrorCode::OperationIdConflict,
            "原操作不是带有业务发布意图的待完成项目",
        )
    })?;
    let (Some(cursor), Some(target_state), Some(source_versions)) =
        (cursor, target_state, source_versions)
    else {
        return Err(CommandError::conflict("项目发布意图超过大小上限"));
    };
    let parse = |json: &str| {
        serde_json::from_str::<serde_json::Value>(json)
            .map_err(|_| CommandError::conflict("项目发布意图记录无法读取"))
    };
    let cursor = parse(&cursor)?;
    let target_state = parse(&target_state)?;
    let source_versions = parse(&source_versions)?;
    let intent: PublicationIntent =
        serde_json::from_value(target_state["projectPublicationIntent"].clone())
            .map_err(|_| CommandError::conflict("项目发布意图缺失或格式无效"))?;
    if intent.version != 1 {
        return Err(CommandError::new(
            ErrorCode::UnsupportedVersion,
            "项目发布意图版本不受支持",
        ));
    }
    let hash = request_hash(&intent)?;
    if intent.request.operation_id != operation_id
        || intent.request.project_id.to_string() != owner_id
        || revision < 0
        || revision as u64 != intent.project_revision
        || cursor["targetState"] != target_state
        || cursor["sourceVersions"] != source_versions
        || source_versions["projectPublicationIntentHash"].as_str() != Some(hash.as_str())
        || cursor["requestHash"].as_str() != Some(request_hash(&intent.request)?.as_str())
        || cursor["publicationFormatVersion"] != 2
        || cursor["publicationAttempt"] != 1
    {
        return Err(CommandError::conflict(
            "项目发布意图与原操作归属或摘要不一致",
        ));
    }
    validate_file_list(&intent.file_list)?;
    let expected = intent.pending_plan()?;
    let expected_owner_list: Vec<_> = expected
        .file_list
        .iter()
        .map(|file| serde_json::json!({"filePath":file.file_path,"toolId":file.tool_id}))
        .collect();
    if cursor["fileOwnerList"] != serde_json::json!(expected_owner_list) {
        return Err(CommandError::conflict("项目逐文件归属集合与原意图不一致"));
    }
    let mut query = transaction.prepare(
        "SELECT file_path,tool_id,before_hash,after_hash,temp_path FROM pending_operation_files WHERE operation_id=?1 ORDER BY file_path LIMIT ?2",
    )?;
    let file_list = query
        .query_map(
            rusqlite::params![
                operation_id.to_string(),
                crate::repository::config_operation_repository::MAX_PROJECT_FILES + 1
            ],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, Option<String>>(4)?,
                ))
            },
        )?
        .collect::<Result<Vec<_>, _>>()?;
    if file_list.len() != expected.file_list.len() {
        return Err(CommandError::conflict("项目逐文件计划与原意图数量不一致"));
    }
    for (file, expected) in file_list.iter().zip(&expected.file_list) {
        validate_config_file_owner(transaction, operation_id, &file.0, &file.1)?;
        if file.0 != expected.file_path
            || file.1 != expected.tool_id.as_str()
            || file.2 != expected.before_hash
            || file.3 != expected.after_hash
            || file.4 != expected.temp_path
        {
            return Err(CommandError::conflict("项目逐文件计划与原意图身份不一致"));
        }
    }
    Ok((intent, read_operation_metadata(transaction, operation_id)?))
}
