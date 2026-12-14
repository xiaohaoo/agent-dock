//! 项目原生配置的组合投影与发布后的联合提交。
//!
//! 该模块只消费后端冻结的 `ProjectApplyPlan` 和后端读取的原文件字节。
//! 组合不会写文件或数据库；完成入口仅提交已有发布证据的数据库事务。
//! 中断续交核对生产路径、CLI、全部锁和密文恢复点，复用原意图继续发布。
//! 首次生产发布复用完整意图预检、I300登记与I302联合提交。

use super::{export_safety_service::ExportSafetyService, mcp_tool_projection};
use crate::{
    config::{
        contract::{self, ToolContract},
        gemini_auth, prompt_markdown,
        provider_projection::ProviderProjection,
        reader,
        writer::composition::{self, ConfigProjectionStep},
    },
    domain::{
        CapabilityState, CommandError, ErrorCode, ToolId, ToolMode,
        credential::CredentialKind,
        export_safety::ExportContentGuard,
        mcp::tool_sync::{McpToolOwnership, McpToolSyncSource},
        project::{ProjectResourceKind, ProjectToolSnapshot},
        prompt_sync::{PromptSyncItem, PromptSyncManifest, PromptSyncSelection},
        skill_sync::SkillSyncPlan,
    },
    platform::{
        AppPaths,
        credential::{CredentialStore, SecretValue},
        filesystem::{self, sha256_bytes},
        lock, native_skills, snapshot_resources,
    },
    repository::{
        Database, ProjectApplyPlan, ProjectPublicationFile, ProjectResourceContent,
        ProjectSkillOwnership, ProjectToolPublicationSource,
    },
};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};
use tokio_util::sync::CancellationToken;

const MAX_FILES: usize = 10_004;
const MAX_TOTAL_BYTES: usize = 64 * 1024 * 1024;
const MAX_PROMPTS: usize = 200;
const MAX_PROMPT_BYTES: usize = 8 * 1024 * 1024;

mod authorization;
mod publication;
mod recovery;

/// 后端读取的一个真实目标文件。`original` 不从 IPC 反序列化，也不接受前端正文。
pub(crate) struct ProjectProjectionInput {
    pub tool_id: ToolId,
    pub path_id: String,
    pub file_path: String,
    pub original: SecretValue,
    /// 目标文件在读取时是否存在；缺失文件允许首次创建。
    pub before_exists: bool,
    pub contract_version: u32,
    pub observed_version: String,
    pub cli_revision: Option<u64>,
}

/// 组合后的单文件正文和非敏感 I300 文件计划。
/// `ownership_list` 只供后端联合提交使用，不实现 Debug/Serialize。
pub(crate) struct ProjectProjectedFile {
    pub plan: ProjectPublicationFile,
    pub original: SecretValue,
    pub before_exists: bool,
    /// Skill 目标在读取原文件时的执行位；非 Skill 或缺失目标为 None。
    pub before_is_executable: Option<bool>,
    pub content: SecretValue,
    pub is_executable: bool,
    pub ownership_list: Vec<SecretValue>,
}

pub(crate) struct ProjectProjectionResult {
    pub file_list: Vec<ProjectProjectedFile>,
    /// 空目录禁用也需要提交归属，不依赖某个碰巧存在的输出文件承载收据。
    pub skill_ownership_list: Vec<ProjectSkillOwnership>,
}

pub(crate) struct ProjectProjectionService;

/// 只读准备可取消；原子发布后的联合提交不携带持久取消来源。
struct ProjectPreparation<'a> {
    cancel: &'a CancellationToken,
    pending: Option<(&'a Database, uuid::Uuid)>,
}

impl ProjectPreparation<'_> {
    fn check(&self) -> Result<(), CommandError> {
        if self.cancel.is_cancelled() {
            return Err(CommandError::new(
                ErrorCode::Cancelled,
                "项目准备已取消，恢复依据保留",
            ));
        }
        if let Some((database, operation_id)) = self.pending {
            database.check_project_publication_cancel(operation_id)?;
        }
        Ok(())
    }
}

impl ProjectProjectionService {
    /// 发布正文之后恢复工具精确发现名；数据库、锁及恢复点仍使用原规范化身份。
    pub(crate) fn restore_skill_file_name(
        tool_id: &ToolId,
        path_id: &str,
        file_path: &str,
        expected_hash: &str,
    ) -> Result<(), CommandError> {
        #[cfg(windows)]
        if let Some((_, _, relative_path)) = parse_skill_path_id(tool_id, path_id)?
            && relative_path.eq_ignore_ascii_case("SKILL.md")
        {
            return filesystem::set_file_name_case(Path::new(file_path), "SKILL.md", expected_hash);
        }
        #[cfg(not(windows))]
        let _ = (tool_id, path_id, file_path, expected_hash);
        Ok(())
    }

    /// 生成完整项目文件集；此函数只读数据库和密钥链，不产生任何持久副作用。
    pub(crate) fn compose(
        database: &Database,
        store: &dyn CredentialStore,
        plan: &ProjectApplyPlan,
        input_list: Vec<ProjectProjectionInput>,
        paths: Option<&AppPaths>,
    ) -> Result<ProjectProjectionResult, CommandError> {
        let credential_guard = database
            .credential_write_lock
            .lock()
            .map_err(|_| CommandError::internal("凭据锁不可用"))?;
        let cancel = CancellationToken::new();
        let safety = ExportSafetyService::new(database, store, &cancel, &credential_guard)?;
        Self::compose_with_safety(
            database,
            store,
            plan,
            input_list,
            &safety,
            paths,
            &ProjectPreparation {
                cancel: &cancel,
                pending: None,
            },
        )
    }

    fn compose_with_safety(
        database: &Database,
        store: &dyn CredentialStore,
        plan: &ProjectApplyPlan,
        input_list: Vec<ProjectProjectionInput>,
        safety: &ExportSafetyService<'_>,
        paths: Option<&AppPaths>,
        preparation: &ProjectPreparation<'_>,
    ) -> Result<ProjectProjectionResult, CommandError> {
        preparation.check()?;
        if plan.snapshot().tool_list.is_empty() {
            return Err(CommandError::new(
                ErrorCode::UnsupportedVersion,
                "项目没有可发布的有效工具",
            ));
        }
        let sources = plan
            .publication_sources()
            .ok_or_else(|| CommandError::conflict("项目没有冻结的真实发布来源，请重新准备"))?;
        validate_input_set(plan.snapshot().tool_list.as_slice(), &input_list)?;

        safety.guard.inspect_json(
            &serde_json::to_value(plan.snapshot()).map_err(|_| conflict("项目快照无法编码"))?,
        )?;
        database.revalidate_project_apply_plan(plan)?;

        let contract_list = contract::catalog()?;
        let mut file_list = Vec::new();
        let mut skill_ownership_list = Vec::new();
        let mut total_bytes = 0usize;
        for tool in &plan.snapshot().tool_list {
            preparation.check()?;
            let contract = contract_list
                .iter()
                .find(|item| item.tool_id == tool.tool_id)
                .ok_or_else(|| unsupported("工具契约不存在"))?;
            let source = sources
                .tool_list()
                .iter()
                .find(|item| item.tool.tool_id == tool.tool_id)
                .ok_or_else(|| conflict("项目工具来源缺失"))?;
            let tool_inputs = input_list
                .iter()
                .filter(|item| item.tool_id == tool.tool_id)
                .collect::<Vec<_>>();
            let mut projected = project_tool(
                &safety.guard,
                store,
                contract,
                tool,
                source,
                &tool_inputs,
                paths,
                plan.operation_id(),
                preparation,
            )?;
            for file in &mut projected.file_list {
                preparation.check()?;
                safety.guard.inspect_json(&serde_json::json!({"pathId": file.plan.path_id, "filePath": file.plan.file_path}))?;
                total_bytes = total_bytes
                    .checked_add(file.content.bytes().len())
                    .filter(|value| *value <= MAX_TOTAL_BYTES)
                    .ok_or_else(|| {
                        CommandError::new(ErrorCode::BodyTooLarge, "项目配置正文超过 64 MiB 总预算")
                    })?;
            }
            file_list.append(&mut projected.file_list);
            skill_ownership_list.append(&mut projected.skill_ownership_list);
        }
        if !(1..=MAX_FILES).contains(&file_list.len()) {
            return Err(CommandError::invalid(
                "项目发布需要 1～10004 个完整目标文件",
            ));
        }
        preparation.check()?;
        safety.verify(preparation.cancel)?;
        database.revalidate_project_apply_plan(plan)?;
        preparation.check()?;
        Ok(ProjectProjectionResult {
            file_list,
            skill_ownership_list,
        })
    }

    /// 仅完成已发布文件的数据库联合事务；实际发布及其路径/CLI 授权由发布编排承担。
    pub(crate) fn complete(
        database: &Database,
        store: &dyn CredentialStore,
        plan: &ProjectApplyPlan,
        projection: &ProjectProjectionResult,
        _backup_guard: &std::sync::MutexGuard<'_, ()>,
        credential_guard: &std::sync::MutexGuard<'_, ()>,
        lock_list: &[lock::TargetLock],
    ) -> Result<crate::domain::project::ProjectApplyResult, CommandError> {
        Self::complete_with_check(
            database,
            store,
            plan,
            projection,
            _backup_guard,
            credential_guard,
            lock_list,
            |_| Ok(()),
            None,
        )
    }

    fn complete_with_check(
        database: &Database,
        store: &dyn CredentialStore,
        plan: &ProjectApplyPlan,
        projection: &ProjectProjectionResult,
        _backup_guard: &std::sync::MutexGuard<'_, ()>,
        credential_guard: &std::sync::MutexGuard<'_, ()>,
        lock_list: &[lock::TargetLock],
        verify_authorization: impl Fn(&rusqlite::Transaction<'_>) -> Result<(), CommandError>,
        paths: Option<&AppPaths>,
    ) -> Result<crate::domain::project::ProjectApplyResult, CommandError> {
        let file_list: Vec<_> = projection
            .file_list
            .iter()
            .map(|file| file.plan.clone())
            .collect();
        if let Some(result) = database.completed_project_publication(plan, &file_list)? {
            return Ok(result);
        }
        if lock_list.len() != projection.file_list.len() {
            return Err(conflict("项目联合提交需要仍持有的全部目标锁"));
        }
        let cancel = CancellationToken::new();
        let safety = ExportSafetyService::new(database, store, &cancel, credential_guard)?;
        let input_list = projection
            .file_list
            .iter()
            .map(|file| ProjectProjectionInput {
                tool_id: file.plan.tool_id.clone(),
                path_id: file.plan.path_id.clone(),
                file_path: file.plan.file_path.clone(),
                original: SecretValue::new(file.original.bytes().to_vec()),
                before_exists: file.before_exists,
                contract_version: file.plan.contract_version,
                observed_version: file.plan.observed_version.clone(),
                cli_revision: file.plan.cli_revision,
            })
            .collect();
        // 同一凭据锁内重算可发现生成与发布之间的密钥轮换，也拒绝任意归属 JSON。
        let regenerated = Self::compose_with_safety(
            database,
            store,
            plan,
            input_list,
            &safety,
            paths,
            &ProjectPreparation {
                cancel: &cancel,
                pending: None,
            },
        )?;
        if serde_json::to_value(&regenerated.skill_ownership_list)
            .map_err(|_| conflict("项目 Skill 归属无法编码"))?
            != serde_json::to_value(&projection.skill_ownership_list)
                .map_err(|_| conflict("项目 Skill 归属无法编码"))?
        {
            return Err(conflict("项目 Skill 归属与原生成结果不一致"));
        }
        let mut receipts = crate::repository::ProjectNativeReceipts {
            mcp_ownership_list: Vec::new(),
            prompt_manifest_list: Vec::new(),
            skill_ownership_list: regenerated.skill_ownership_list,
        };
        if regenerated.file_list.len() != projection.file_list.len() {
            return Err(conflict("项目生成结果文件集合变化"));
        }
        for expected in &regenerated.file_list {
            let actual = projection
                .file_list
                .iter()
                .find(|file| file.plan.file_path == expected.plan.file_path)
                .ok_or_else(|| conflict("项目生成结果缺少原目标文件"))?;
            let receipt_hash_list = |file: &ProjectProjectedFile| {
                let mut hash_list: Vec<_> = file
                    .ownership_list
                    .iter()
                    .map(|value| sha256_bytes(value.bytes()))
                    .collect();
                hash_list.sort();
                hash_list
            };
            if serde_json::to_value(&expected.plan).map_err(|_| conflict("项目文件计划无法编码"))?
                != serde_json::to_value(&actual.plan)
                    .map_err(|_| conflict("项目文件计划无法编码"))?
                || expected.content.bytes() != actual.content.bytes()
                || receipt_hash_list(expected) != receipt_hash_list(actual)
            {
                return Err(conflict("项目正文、凭据或归属与原生成结果不一致"));
            }
            for receipt in &expected.ownership_list {
                if expected.plan.path_id.ends_with(".prompt_user") {
                    receipts.prompt_manifest_list.push(
                        serde_json::from_slice(receipt.bytes())
                            .map_err(|_| conflict("项目 Prompt 生成收据无效"))?,
                    );
                } else if is_skill_path_id(&expected.plan.tool_id, &expected.plan.path_id) {
                    receipts.skill_ownership_list.push(
                        serde_json::from_slice(receipt.bytes())
                            .map_err(|_| conflict("项目 Skill 生成收据无效"))?,
                    );
                } else {
                    receipts.mcp_ownership_list.push(
                        serde_json::from_slice(receipt.bytes())
                            .map_err(|_| conflict("项目 MCP 生成收据无效"))?,
                    );
                }
            }
        }
        // 持久化内容只含既有非秘密归属格式；注入了认证的文件正文不进入收据。
        safety.guard.inspect_json(
            &serde_json::to_value(&receipts).map_err(|_| conflict("项目归属无法编码"))?,
        )?;
        database.commit_project_publication(plan, &file_list, &receipts, |transaction| {
            verify_authorization(transaction)?;
            for (file, target_lock) in projection.file_list.iter().zip(lock_list) {
                let path = Path::new(&file.plan.file_path);
                target_lock.verify_target(path)?;
                if file.plan.after_exists {
                    let (bytes, hash) = reader::read_source(path)?;
                    let _original = SecretValue::new(bytes);
                    if hash != file.plan.after_hash {
                        return Err(CommandError::new(
                            ErrorCode::ExternalModified,
                            "项目已发布文件在联合提交前变化",
                        ));
                    }
                } else if filesystem::regular_file_exists(path)? {
                    return Err(CommandError::new(
                        ErrorCode::ExternalModified,
                        "项目待删除文件在联合提交前重新出现",
                    ));
                }
            }
            safety.verify_in_transaction(transaction, &cancel)
        })
    }

    /// 读取调用方已解析的目标文件并核对原哈希，再调用 `compose`。
    /// 此入口不承担路径授权或 CLI 探测，发布方仍须单独核实。
    pub(crate) fn compose_from_paths(
        database: &Database,
        store: &dyn CredentialStore,
        plan: &ProjectApplyPlan,
        input_list: Vec<ProjectProjectionPathInput>,
    ) -> Result<ProjectProjectionResult, CommandError> {
        if input_list.len() > MAX_FILES {
            return Err(invalid("项目目标文件超过 10004 项"));
        }
        let mut actual_list = Vec::with_capacity(input_list.len());
        let mut original_bytes = 0usize;
        for input in input_list {
            let target = Path::new(&input.file_path);
            let (bytes, hash) = reader::read_source(target)?;
            original_bytes = original_bytes
                .checked_add(bytes.len())
                .filter(|value| *value <= MAX_TOTAL_BYTES)
                .ok_or_else(|| {
                    CommandError::new(ErrorCode::BodyTooLarge, "项目原文件超过 64 MiB 总预算")
                })?;
            if let Some(expected) = input.expected_hash.as_deref() {
                if expected != hash {
                    return Err(CommandError::new(
                        ErrorCode::ExternalModified,
                        "项目目标文件在组合前发生变化",
                    ));
                }
            }
            actual_list.push(ProjectProjectionInput {
                tool_id: input.tool_id,
                path_id: input.path_id,
                file_path: input.file_path,
                original: SecretValue::new(bytes),
                before_exists: true,
                contract_version: input.contract_version,
                observed_version: input.observed_version,
                cli_revision: input.cli_revision,
            });
        }
        Self::compose(database, store, plan, actual_list, None)
    }
}

/// 路径入口的内部参数，不对外暴露任意路径解析能力。
pub(crate) struct ProjectProjectionPathInput {
    pub tool_id: ToolId,
    pub path_id: String,
    pub file_path: String,
    pub expected_hash: Option<String>,
    pub contract_version: u32,
    pub observed_version: String,
    pub cli_revision: Option<u64>,
}

fn project_tool(
    guard: &ExportContentGuard,
    store: &dyn CredentialStore,
    contract: &ToolContract,
    tool: &ProjectToolSnapshot,
    source: &ProjectToolPublicationSource,
    input_list: &[&ProjectProjectionInput],
    paths: Option<&AppPaths>,
    operation_id: uuid::Uuid,
    preparation: &ProjectPreparation<'_>,
) -> Result<ProjectProjectionResult, CommandError> {
    preparation.check()?;
    if tool.mode != ToolMode::Direct {
        return Err(unsupported("项目原生正文暂不接受路由或聚合模式"));
    }
    if contract.capabilities.direct != CapabilityState::Verified {
        return Err(unsupported("工具直连能力尚未核实"));
    }
    if contract.capabilities.mcp != CapabilityState::Verified
        || contract.mcp_user_projection.is_none()
        || contract.capabilities.prompt != CapabilityState::Verified
        || contract.prompt_user_projection.is_none()
    {
        return Err(unsupported("项目需要已核实的 MCP 和 Prompt 文件契约"));
    }
    // 只检查非秘密来源；完成注入的原生认证字段不能按导出规则扫描。
    // 原生正文保持后端私有，已有用户认证字段由保留式投影原样保留。
    for item in &source.resource_list {
        preparation.check()?;
        match &item.current {
            ProjectResourceContent::Mcp {
                resource: Some(resource),
                ..
            } => guard.inspect_json(
                &serde_json::json!({"name": resource.name, "config": resource.config}),
            )?,
            ProjectResourceContent::Prompt(Some(prompt)) => guard.inspect_json(
                &serde_json::json!({"name": prompt.name, "content": prompt.content}),
            )?,
            _ => {}
        }
    }
    if paths.is_none()
        && (source
            .resource_list
            .iter()
            .any(|item| item.desired.resource_kind == ProjectResourceKind::Skill)
            || source
                .ownership_list
                .iter()
                .any(|item| item.resource_kind == "skill"))
    {
        return Err(unsupported(
            "项目包含 Skill 原生目录归属，当前组合入口暂不支持",
        ));
    }
    if source
        .ownership_list
        .iter()
        .any(|item| !matches!(item.resource_kind, "mcp" | "prompt" | "skill"))
    {
        return Err(conflict("项目存在未知原生归属类型"));
    }
    contract.verify_observed_version(
        input_list
            .first()
            .map(|item| item.observed_version.as_str()),
    )?;
    let version = input_list
        .first()
        .map(|item| item.contract_version)
        .ok_or_else(|| invalid("工具目标文件缺失"))?;
    if version != contract.contract_version {
        return Err(unsupported("工具契约版本与输入不一致"));
    }
    if input_list.iter().any(|item| {
        item.contract_version != version
            || item.observed_version != input_list[0].observed_version
            || item.cli_revision != input_list[0].cli_revision
    }) {
        return Err(conflict("同工具的 CLI 或契约身份不一致"));
    }
    let provider_id = tool
        .provider_id
        .ok_or_else(|| unsupported("项目 Provider 未记录"))?;
    let binding = tool
        .provider_binding
        .as_ref()
        .and_then(|item| item.configuration.as_ref())
        .ok_or_else(|| unsupported("项目 Provider 模型绑定未记录"))?;
    if !binding.enabled || binding.model_mapping.len() != 1 {
        return Err(unsupported("项目 Provider 必须启用且只保留唯一模型映射"));
    }
    let model_id = binding
        .model_mapping
        .get("default")
        .ok_or_else(|| unsupported("项目 Provider 缺少 default 模型映射"))?;
    let provider_source = source
        .provider
        .as_ref()
        .filter(|item| item.provider.provider_id == provider_id)
        .ok_or_else(|| conflict("项目 Provider 来源缺失或身份不符"))?;
    guard.inspect_json(
        &serde_json::to_value(&provider_source.provider)
            .map_err(|_| conflict("Provider 来源无法编码"))?,
    )?;
    if provider_source.credential_list.len() != 1
        || provider_source.credential_list[0].kind != CredentialKind::ApiKey
        || !provider_source.credential_list[0].slot.is_empty()
    {
        return Err(unsupported("项目 Provider 必须使用唯一的 API Key 凭据"));
    }
    let binding_ref = &provider_source.credential_list[0];
    binding_ref.validate(provider_id)?;
    let key = store
        .get(&binding_ref.reference)
        .map_err(|_| keychain_error())?
        .ok_or_else(keychain_error)?;
    preparation.check()?;
    let provider = ProviderProjection::new(contract, &provider_source.provider, model_id, &key)?;

    let standard_input_list = input_list
        .iter()
        .copied()
        .filter(|item| !is_skill_path_id(&tool.tool_id, &item.path_id))
        .collect::<Vec<_>>();
    let mut map = standard_input_list
        .iter()
        .map(|item| (item.path_id.as_str(), *item))
        .collect::<HashMap<_, _>>();
    let config_path_id = format!("{}.config", tool.tool_id.as_str());
    let prompt_path_id = format!("{}.prompt_user", tool.tool_id.as_str());
    let mcp_path_id = contract
        .mcp_user_projection
        .as_ref()
        .map(|item| item.path_id.clone());
    let companion_path_id = contract
        .direct_companion
        .as_ref()
        .map(|item| item.path_id.clone());
    let mut expected = HashSet::new();
    expected.insert(config_path_id.clone());
    expected.insert(prompt_path_id.clone());
    if let Some(path_id) = mcp_path_id.as_ref() {
        expected.insert(path_id.to_owned());
    }
    if let Some(path_id) = companion_path_id.as_ref() {
        expected.insert(path_id.to_owned());
    }
    if map.len() != expected.len() || map.keys().any(|path_id| !expected.contains(*path_id)) {
        return Err(conflict("项目工具目标文件集合不完整或包含额外文件"));
    }

    let mut result = Vec::new();
    let config_input = map
        .remove(config_path_id.as_str())
        .ok_or_else(|| invalid("主配置文件缺失"))?;
    let mut config_steps = Vec::new();
    let mut merge_provider = |bytes: &[u8]| provider.merge(bytes);
    config_steps.push(ConfigProjectionStep {
        managed_fields: &contract.managed_fields,
        merge: &mut merge_provider,
    });
    let McpProjection {
        step_list: mut mcp_step_list,
        ownership_list,
        unchanged_owned_path,
    } = build_mcp_steps(
        guard,
        store,
        tool,
        source,
        mcp_path_id.as_deref(),
        config_input,
        &map,
    )?;
    validate_file_snapshots(source, input_list, unchanged_owned_path)?;
    if tool.tool_id == ToolId::Codex {
        for step in &mut mcp_step_list {
            config_steps.push(ConfigProjectionStep {
                managed_fields: &step.fields,
                merge: &mut *step.merge,
            });
        }
    }
    let config_content = if contract.config_format == "dotenv" {
        provider.merge(config_input.original.bytes())?
    } else {
        composition::merge_config_projections(
            contract.config_format.as_str(),
            config_input.original.bytes(),
            &mut config_steps,
        )?
    };
    result.push(ProjectProjectedFile {
        plan: file_plan(config_input, &config_content, contract),
        original: SecretValue::new(config_input.original.bytes().to_vec()),
        before_exists: config_input.before_exists,
        before_is_executable: None,
        content: config_content,
        is_executable: false,
        ownership_list: Vec::new(),
    });

    if let Some(path_id) = mcp_path_id.as_ref().filter(|path_id| {
        tool.tool_id != ToolId::Codex && companion_path_id.as_ref() != Some(*path_id)
    }) {
        let input = map
            .remove(path_id.as_str())
            .ok_or_else(|| invalid("MCP 配置文件缺失"))?;
        let mut merged = input.original.bytes().to_vec();
        for step in &mut mcp_step_list {
            let mut step_list = [ConfigProjectionStep {
                managed_fields: &step.fields,
                merge: &mut *step.merge,
            }];
            merged = composition::merge_config_projections("json", &merged, &mut step_list)?
                .bytes()
                .to_vec();
        }
        let content = SecretValue::new(merged);
        result.push(ProjectProjectedFile {
            plan: file_plan(input, &content, contract),
            original: SecretValue::new(input.original.bytes().to_vec()),
            before_exists: input.before_exists,
            before_is_executable: None,
            content,
            is_executable: false,
            ownership_list: Vec::new(),
        });
    }

    if let Some(path_id) = companion_path_id {
        let input = map
            .remove(path_id.as_str())
            .ok_or_else(|| invalid("伴随配置文件缺失"))?;
        let mut merge_auth = |bytes: &[u8]| gemini_auth::merge(bytes);
        let auth_fields = gemini_auth::managed_fields();
        let mut steps = vec![ConfigProjectionStep {
            managed_fields: &auth_fields,
            merge: &mut merge_auth,
        }];
        for step in &mut mcp_step_list {
            steps.push(ConfigProjectionStep {
                managed_fields: &step.fields,
                merge: &mut *step.merge,
            });
        }
        let content =
            composition::merge_config_projections("json", input.original.bytes(), &mut steps)?;
        result.push(ProjectProjectedFile {
            plan: file_plan(input, &content, contract),
            original: SecretValue::new(input.original.bytes().to_vec()),
            before_exists: input.before_exists,
            before_is_executable: None,
            content,
            is_executable: false,
            ownership_list: Vec::new(),
        });
    }

    if let Some(path_id) = mcp_path_id {
        let file = result
            .iter_mut()
            .find(|file| file.plan.path_id == path_id)
            .ok_or_else(|| conflict("MCP 归属没有对应输出文件"))?;
        file.ownership_list = ownership_list;
    }

    let prompt_input = map
        .remove(prompt_path_id.as_str())
        .ok_or_else(|| invalid("Prompt 文件缺失"))?;
    let prompt = build_prompt_projection(contract, tool, source, prompt_input)?;
    result.push(prompt);
    if !map.is_empty() {
        return Err(conflict("项目目标文件存在未消费的额外文件"));
    }
    let mut skill_ownership_list = Vec::new();
    if let Some(paths) = paths.filter(|_| {
        source
            .resource_list
            .iter()
            .any(|item| item.desired.resource_kind == ProjectResourceKind::Skill)
    }) {
        let profile = contract
            .skills_user_projection
            .as_ref()
            .ok_or_else(|| unsupported("项目 Skills 原生路径尚未核实"))?;
        let skills_root =
            crate::platform::tool_paths::resolve(&tool.tool_id, &profile.path_template)?;
        let mut skill_projection = build_skill_projections(
            guard,
            contract,
            tool,
            source,
            input_list,
            paths,
            &skills_root,
            operation_id,
            preparation,
        )?;
        result.append(&mut skill_projection.file_list);
        skill_ownership_list = skill_projection.skill_ownership_list;
    }
    Ok(ProjectProjectionResult {
        file_list: result,
        skill_ownership_list,
    })
}

fn build_skill_projections(
    guard: &ExportContentGuard,
    contract: &ToolContract,
    tool: &ProjectToolSnapshot,
    source: &ProjectToolPublicationSource,
    input_list: &[&ProjectProjectionInput],
    paths: &AppPaths,
    skills_root: &Path,
    operation_id: uuid::Uuid,
    preparation: &ProjectPreparation<'_>,
) -> Result<ProjectProjectionResult, CommandError> {
    preparation.check()?;
    let skill_item_list: Vec<_> = source
        .resource_list
        .iter()
        .filter(|item| item.desired.resource_kind == ProjectResourceKind::Skill)
        .collect();
    let skill_input_list: Vec<_> = input_list
        .iter()
        .copied()
        .filter(|item| is_skill_path_id(&tool.tool_id, &item.path_id))
        .collect();
    if skill_item_list.is_empty() {
        if !skill_input_list.is_empty() {
            return Err(conflict("项目目标包含未声明的 Skill 文件"));
        }
        return Ok(ProjectProjectionResult {
            file_list: Vec::new(),
            skill_ownership_list: Vec::new(),
        });
    }
    if contract.capabilities.skills != CapabilityState::Verified {
        return Err(unsupported("项目 Skills 原生能力尚未核实"));
    }
    contract
        .skills_user_projection
        .as_ref()
        .filter(|profile| profile.platform == crate::platform::tool_paths::current_platform())
        .ok_or_else(|| unsupported("项目 Skills 原生路径尚未核实"))?;
    let skills_parent = skills_root
        .parent()
        .ok_or_else(|| unsupported("项目 Skills 根路径无效"))?;
    let mut result = Vec::new();
    let mut skill_ownership_list = Vec::new();
    let mut input_map = HashMap::new();
    let path_key = |path: &str| {
        if cfg!(windows) {
            path.to_ascii_lowercase()
        } else {
            path.to_owned()
        }
    };
    for input in &skill_input_list {
        preparation.check()?;
        let (_, skill_id, relative_path) = parse_skill_path_id(&tool.tool_id, &input.path_id)?
            .ok_or_else(|| conflict("项目 Skill 文件逻辑身份无效"))?;
        if input_map
            .insert((skill_id, path_key(&relative_path)), *input)
            .is_some()
        {
            return Err(conflict("项目 Skill 文件逻辑身份重复"));
        }
    }
    for item in skill_item_list {
        preparation.check()?;
        let target_path = item
            .desired
            .target_path
            .as_deref()
            .ok_or_else(|| unsupported("项目 Skill 缺少固定目标目录"))?;
        if target_path != format!("skills/agent-dock-{}", item.desired.resource_id) {
            return Err(unsupported("项目原生 Skills 当前只支持固定目标目录的绑定"));
        }
        let target_root = skills_parent.join(target_path);
        let (desired_file_list, source_map, source_hash) = if item.desired.enabled {
            let skill = match &item.current {
                ProjectResourceContent::Skill(Some(skill)) => skill,
                _ => return Err(conflict("项目 Skill 来源不存在或类型不一致")),
            };
            let source_hash = skill
                .content_hash
                .as_deref()
                .ok_or_else(|| conflict("项目 Skill 尚未完成源文件扫描"))?;
            let captured = snapshot_resources::capture_skill(
                paths,
                item.desired.resource_id,
                source_hash,
                10_000,
                MAX_TOTAL_BYTES as u64,
                || preparation.check(),
            )?;
            let (desired_file_list, source_map) =
                native_skills::source_contents(item.desired.resource_id, captured);
            (desired_file_list, source_map, source_hash.to_owned())
        } else {
            (Vec::new(), std::collections::BTreeMap::new(), String::new())
        };
        let (captured_file_list, _) = native_skills::capture_with_staging(
            &target_root,
            operation_id,
            &desired_file_list,
            || preparation.check(),
        )?;
        let mut observed_file_list = Vec::new();
        for file in captured_file_list {
            preparation.check()?;
            if input_map.contains_key(&(item.desired.resource_id, path_key(&file.relative_path))) {
                observed_file_list.push(file);
                continue;
            }
            return Err(conflict(
                "项目 Skill 目录出现完整目标集外的文件，请重新预检",
            ));
        }
        let previous =
            skill_ownership(source, &tool.tool_id, item.desired.resource_id, target_path)?;
        if previous.is_none()
            && observed_file_list.iter().any(|observed| {
                // 联合提交和续交会重新扫描本次已发布的新文件；只允许冻结输入确认
                // 原先不存在、且真实内容/权限完全匹配本次目标的文件，不能接管已有文件。
                !input_map
                    .get(&(item.desired.resource_id, path_key(&observed.relative_path)))
                    .is_some_and(|input| !input.before_exists)
                    || !desired_file_list.iter().any(|desired| {
                        path_key(&desired.relative_path) == path_key(&observed.relative_path)
                            && desired.sha256 == observed.sha256
                            && desired.size == observed.size
                            && desired.is_executable == observed.is_executable
                    })
            })
        {
            return Err(unsupported(
                "项目 Skill 缺少已提交的原生归属清单，请先完成单 Skill 同步",
            ));
        }
        let previous_file_list = previous
            .as_ref()
            .map(|ownership| ownership.file_list.as_slice())
            .unwrap_or(&[]);
        let deleted_file_list: Vec<_> = previous_file_list
            .iter()
            .filter(|old| {
                !desired_file_list
                    .iter()
                    .any(|new| new.relative_path == old.relative_path)
            })
            .collect();
        let target_hash = sha256_bytes(
            &serde_json::to_vec(&desired_file_list)
                .map_err(|_| conflict("项目 Skill 目标摘要无法编码"))?,
        );
        let mut skill_result = Vec::new();
        for desired in &desired_file_list {
            preparation.check()?;
            crate::domain::project::validate_skill_publication_path(&desired.relative_path)?;
            let input = input_map
                .remove(&(item.desired.resource_id, path_key(&desired.relative_path)))
                .ok_or_else(|| {
                    unsupported("项目 Skill 目标文件清单不完整，请先完成单 Skill 同步")
                })?;
            let old = previous_file_list
                .iter()
                .find(|old| old.relative_path == desired.relative_path);
            let observed = observed_file_list
                .iter()
                .find(|observed| observed.relative_path == desired.relative_path)
                .or_else(|| old.map(|_| desired));
            let current_hash = sha256_bytes(input.original.bytes());
            if input.before_exists
                && old
                    .is_some_and(|old| current_hash != old.sha256 && current_hash != desired.sha256)
            {
                return Err(CommandError::new(
                    ErrorCode::ExternalModified,
                    "项目 Skill 目标文件已被外部修改",
                ));
            }
            if let (Some(observed), Some(old)) = (observed, old)
                && observed.is_executable != old.is_executable
                && observed.is_executable != desired.is_executable
            {
                return Err(CommandError::new(
                    ErrorCode::ExternalModified,
                    "项目 Skill 目标文件执行权限已被外部修改",
                ));
            }
            guard.inspect_bytes(desired.relative_path.as_bytes())?;
            let content = source_map
                .get(&desired.relative_path)
                .ok_or_else(|| conflict("项目 Skill 源文件正文缺失"))?;
            guard.inspect_bytes(content.bytes())?;
            skill_result.push(ProjectProjectedFile {
                plan: file_plan(input, content, contract),
                original: SecretValue::new(input.original.bytes().to_vec()),
                before_exists: input.before_exists,
                before_is_executable: input.before_exists.then(|| {
                    observed_file_list
                        .iter()
                        .find(|observed| observed.relative_path == desired.relative_path)
                        .map(|observed| observed.is_executable)
                        .unwrap_or_else(|| old.is_some_and(|old| old.is_executable))
                }),
                content: SecretValue::new(content.bytes().to_vec()),
                is_executable: desired.is_executable,
                ownership_list: Vec::new(),
            });
        }
        for old in deleted_file_list {
            preparation.check()?;
            crate::domain::project::validate_skill_publication_path(&old.relative_path)?;
            let input = input_map
                .remove(&(item.desired.resource_id, path_key(&old.relative_path)))
                .ok_or_else(|| conflict("项目 Skill 删除目标文件清单不完整"))?;
            if input.before_exists && sha256_bytes(input.original.bytes()) != old.sha256 {
                return Err(CommandError::new(
                    ErrorCode::ExternalModified,
                    "项目 Skill 待删除文件已被外部修改",
                ));
            }
            let empty_content = SecretValue::new(Vec::new());
            result.push(ProjectProjectedFile {
                plan: deletion_file_plan(&input, contract),
                original: SecretValue::new(input.original.bytes().to_vec()),
                before_exists: input.before_exists,
                before_is_executable: Some(
                    input.before_exists
                        && observed_file_list
                            .iter()
                            .find(|observed| observed.relative_path == old.relative_path)
                            .is_some_and(|observed| observed.is_executable),
                ),
                content: empty_content,
                is_executable: false,
                ownership_list: Vec::new(),
            });
        }
        if item.desired.enabled || previous.is_some() {
            skill_ownership_list.push(ProjectSkillOwnership {
                tool_id: tool.tool_id.clone(),
                skill_id: item.desired.resource_id,
                target_path: target_path.into(),
                file_list: desired_file_list,
                source_hash: if item.desired.enabled {
                    source_hash
                } else {
                    previous
                        .as_ref()
                        .ok_or_else(|| conflict("项目 Skill 旧归属缺失"))?
                        .source_hash
                        .clone()
                },
                target_hash,
            });
        }
        result.extend(skill_result);
    }
    if !input_map.is_empty() {
        return Err(conflict("项目目标包含 Skill 归属外的额外文件"));
    }
    Ok(ProjectProjectionResult {
        file_list: result,
        skill_ownership_list,
    })
}

fn skill_ownership(
    source: &ProjectToolPublicationSource,
    tool_id: &ToolId,
    skill_id: uuid::Uuid,
    target_path: &str,
) -> Result<Option<ProjectSkillOwnership>, CommandError> {
    // 项目收据使用相对目标目录；优先于历史单 Skill 计划，避免旧计划遮蔽项目最近一次归属。
    for receipt in source
        .ownership_list
        .iter()
        .filter(|item| item.resource_kind == "skill")
    {
        if let Ok(ownership) =
            serde_json::from_slice::<ProjectSkillOwnership>(receipt.receipt.bytes())
        {
            if ownership.tool_id == *tool_id
                && ownership.skill_id == skill_id
                && ownership.target_path == target_path
            {
                return Ok(Some(ownership));
            }
        }
    }
    for receipt in source
        .ownership_list
        .iter()
        .filter(|item| item.resource_kind == "skill")
    {
        if serde_json::from_slice::<ProjectSkillOwnership>(receipt.receipt.bytes()).is_ok() {
            continue;
        }
        let plan: SkillSyncPlan = serde_json::from_slice(receipt.receipt.bytes())
            .map_err(|_| conflict("Skill 原生归属记录损坏"))?;
        let selection = &plan.request.preview.selection;
        if selection.tool_id == *tool_id
            && selection.skill_id == skill_id
            && selection.target_path == target_path
        {
            return Ok(Some(ProjectSkillOwnership {
                tool_id: tool_id.clone(),
                skill_id,
                target_path: target_path.into(),
                file_list: plan.desired_file_list,
                source_hash: plan.request.preview.source_hash,
                target_hash: plan.request.preview.target_hash,
            }));
        }
    }
    Ok(None)
}

fn is_skill_path_id(tool_id: &ToolId, path_id: &str) -> bool {
    parse_skill_path_id(tool_id, path_id).is_ok_and(|value| value.is_some())
}

fn parse_skill_path_id(
    tool_id: &ToolId,
    path_id: &str,
) -> Result<Option<(ToolId, uuid::Uuid, String)>, CommandError> {
    let prefix = format!("{}.skill.", tool_id.as_str());
    let Some(rest) = path_id.strip_prefix(&prefix) else {
        return Ok(None);
    };
    let (skill_id, relative_path) = rest
        .split_once('.')
        .ok_or_else(|| invalid("项目 Skill 文件逻辑路径无效"))?;
    let skill_id = uuid::Uuid::parse_str(skill_id).map_err(|_| invalid("项目 Skill ID 无效"))?;
    if skill_id.is_nil() {
        return Err(invalid("项目 Skill ID 无效"));
    }
    crate::domain::project::validate_skill_publication_path(relative_path)?;
    Ok(Some((tool_id.clone(), skill_id, relative_path.into())))
}

// 闭包与受管字段保持到整文件组合结束，不跨调用缓存秘密。
struct OwnedMcpStep<'a> {
    fields: Vec<crate::config::contract::ManagedField>,
    merge: Box<dyn FnMut(&[u8]) -> Result<SecretValue, CommandError> + 'a>,
}

struct McpProjection<'a> {
    step_list: Vec<OwnedMcpStep<'a>>,
    ownership_list: Vec<SecretValue>,
    unchanged_owned_path: Option<&'a str>,
}

fn build_mcp_steps<'a>(
    guard: &ExportContentGuard,
    store: &'a dyn CredentialStore,
    tool: &'a ProjectToolSnapshot,
    source: &'a ProjectToolPublicationSource,
    path_id: Option<&str>,
    config_input: &'a ProjectProjectionInput,
    input_map: &HashMap<&str, &'a ProjectProjectionInput>,
) -> Result<McpProjection<'a>, CommandError> {
    let Some(path_id) = path_id else {
        return Ok(McpProjection {
            step_list: Vec::new(),
            ownership_list: Vec::new(),
            unchanged_owned_path: None,
        });
    };
    let input = if path_id == format!("{}.config", tool.tool_id.as_str()) {
        config_input
    } else {
        input_map
            .values()
            .find(|item| item.path_id == path_id)
            .copied()
            .ok_or_else(|| invalid("MCP 文件缺失"))?
    };
    let mut ownership_map: HashMap<uuid::Uuid, McpToolOwnership> = HashMap::new();
    for receipt in source
        .ownership_list
        .iter()
        .filter(|item| item.resource_kind == "mcp")
    {
        let ownership: McpToolOwnership = serde_json::from_slice(receipt.receipt.bytes())
            .map_err(|_| conflict("MCP 旧归属记录损坏"))?;
        guard.inspect_json(
            &serde_json::to_value(&ownership.source.config)
                .map_err(|_| conflict("MCP 旧配置无法编码"))?,
        )?;
        ownership.source.config.validate()?;
        let mut credential_slot_set = HashSet::new();
        for binding in &ownership.source.reference_list {
            binding.validate_mcp(ownership.source.mcp_id)?;
            if !credential_slot_set.insert(binding.slot.as_str()) {
                return Err(conflict("MCP 旧归属包含重复凭据槽位"));
            }
        }
        if ownership.source.mcp_id.get_version_num() != 4
            || ownership.source.mcp_revision > i64::MAX as u64
            || ownership.source.binding_revision > i64::MAX as u64
            || ownership.file_path != input.file_path
            || ownership.source.tool_id != tool.tool_id
            || ownership_map
                .insert(ownership.source.mcp_id, ownership)
                .is_some()
        {
            return Err(conflict("MCP 旧归属跨工具、跨路径或重复"));
        }
    }
    let root = mcp_tool_projection::read(&tool.tool_id, input.original.bytes())?;
    let root_nodes = root
        .get(mcp_tool_projection::root_key(&tool.tool_id))
        .and_then(serde_json::Value::as_object);
    let ownership_name_set = ownership_map
        .values()
        .map(|item| mcp_tool_projection::node_name(&item.source))
        .collect::<HashSet<_>>();
    if ownership_name_set.len() != ownership_map.len() {
        return Err(conflict("MCP 旧归属包含重复节点名称"));
    }
    if let Some(nodes) = root_nodes {
        for name in nodes.keys().filter(|name| name.starts_with("agent-dock-")) {
            if !ownership_name_set.contains(name) {
                return Err(conflict("MCP 存在未知同名受管节点"));
            }
        }
    }
    // Claude会向独立MCP文件写入运行字段。只有全部旧归属节点保持原投影，
    // 才允许以真实新正文保留这些非受管字段；删除节点也算外改，不能自动复活。
    let mut has_unchanged_ownership = tool.tool_id == ToolId::ClaudeCode
        && input.path_id == "claude_code.mcp_user"
        && !ownership_map.is_empty();
    if has_unchanged_ownership {
        for ownership in ownership_map.values() {
            let expected = if ownership.source.enabled {
                Some(
                    serde_json::from_slice::<serde_json::Value>(
                        mcp_tool_projection::node(&ownership.source, store)?.bytes(),
                    )
                    .map_err(|_| conflict("MCP 旧投影无法核对"))?,
                )
            } else {
                None
            };
            let name = mcp_tool_projection::node_name(&ownership.source);
            if root_nodes.and_then(|nodes| nodes.get(&name)) != expected.as_ref() {
                has_unchanged_ownership = false;
                break;
            }
        }
    }
    let unchanged_owned_path = has_unchanged_ownership.then_some(input.file_path.as_str());
    let target_list = source
        .resource_list
        .iter()
        .filter(|item| item.desired.resource_kind == ProjectResourceKind::Mcp)
        .collect::<Vec<_>>();
    let target_id_set = target_list
        .iter()
        .map(|item| item.desired.resource_id)
        .collect::<HashSet<_>>();
    let mut steps = Vec::new();
    let mut ownership_list = Vec::new();
    for ownership in ownership_map.values() {
        if !target_id_set.contains(&ownership.source.mcp_id) {
            let name = mcp_tool_projection::node_name(&ownership.source);
            let previous = (ownership.source.enabled
                && root_nodes.is_some_and(|nodes| nodes.contains_key(&name)))
            .then(|| mcp_tool_projection::node(&ownership.source, store))
            .transpose()?;
            let fields = vec![mcp_tool_projection::managed_field(&tool.tool_id, &name)];
            let previous_for_closure = previous;
            let merge = move |bytes: &[u8]| {
                mcp_tool_projection::merge(
                    &tool.tool_id,
                    bytes,
                    &name,
                    previous_for_closure.as_ref(),
                    None,
                )
                .map(|value| value.0)
            };
            steps.push(OwnedMcpStep {
                fields,
                merge: Box::new(merge),
            });
            // 明确覆盖旧启用收据，后续独立同步不能复活已经移除的节点。
            let mut removed = ownership.clone();
            removed.source.enabled = false;
            ownership_list.push(SecretValue::new(
                serde_json::to_vec(&removed).map_err(|_| conflict("MCP 移除归属无法编码"))?,
            ));
        }
    }
    for item in target_list {
        if item.desired.target_path.is_some() {
            return Err(conflict("MCP 目标路径必须与工具固定文件一致"));
        }
        let (current, credential_list) = match &item.current {
            ProjectResourceContent::Mcp {
                resource,
                credential_list,
            } => (resource.as_ref(), credential_list),
            _ => return Err(conflict("MCP 来源类型不一致")),
        };
        if current.is_none()
            && !item.desired.enabled
            && !ownership_map.contains_key(&item.desired.resource_id)
        {
            continue;
        }
        let previous = ownership_map
            .get(&item.desired.resource_id)
            .filter(|owner| {
                owner.source.enabled
                    && root_nodes.is_some_and(|nodes| {
                        nodes.contains_key(&mcp_tool_projection::node_name(&owner.source))
                    })
            })
            .map(|owner| mcp_tool_projection::node(&owner.source, store))
            .transpose()?;
        let desired = if item.desired.enabled {
            let resource = current.ok_or_else(|| conflict("启用的 MCP 实体已不存在"))?;
            let binding = McpToolSyncSource {
                mcp_id: resource.mcp_id,
                tool_id: tool.tool_id.clone(),
                config: resource.config.clone(),
                reference_list: credential_list.clone(),
                enabled: true,
                mcp_revision: resource.revision,
                binding_revision: item.desired.binding_revision,
            };
            Some(mcp_tool_projection::node(&binding, store)?)
        } else {
            None
        };
        let name = ownership_map
            .get(&item.desired.resource_id)
            .map(|owner| mcp_tool_projection::node_name(&owner.source))
            .unwrap_or_else(|| format!("agent-dock-{}", item.desired.resource_id));
        let fields = vec![mcp_tool_projection::managed_field(&tool.tool_id, &name)];
        let previous_for_closure = previous;
        let desired_for_closure = desired;
        let merge = move |bytes: &[u8]| {
            mcp_tool_projection::merge(
                &tool.tool_id,
                bytes,
                &name,
                previous_for_closure.as_ref(),
                desired_for_closure.as_ref(),
            )
            .map(|value| value.0)
        };
        steps.push(OwnedMcpStep {
            fields,
            merge: Box::new(merge),
        });
        if let Some(resource) = current {
            let receipt = serde_json::to_vec(&McpToolOwnership {
                source: McpToolSyncSource {
                    mcp_id: item.desired.resource_id,
                    tool_id: tool.tool_id.clone(),
                    config: resource.config.clone(),
                    reference_list: credential_list.clone(),
                    enabled: item.desired.enabled,
                    mcp_revision: resource.revision,
                    binding_revision: item.desired.binding_revision,
                },
                file_path: input.file_path.clone(),
            })
            .map_err(|_| conflict("MCP 归属无法编码"))?;
            ownership_list.push(SecretValue::new(receipt));
        } else if let Some(previous) = ownership_map.get(&item.desired.resource_id) {
            let mut removed = previous.clone();
            removed.source.enabled = false;
            ownership_list.push(SecretValue::new(
                serde_json::to_vec(&removed).map_err(|_| conflict("MCP 移除归属无法编码"))?,
            ));
        }
    }
    Ok(McpProjection {
        step_list: steps,
        ownership_list,
        unchanged_owned_path,
    })
}

fn build_prompt_projection(
    contract: &ToolContract,
    tool: &ProjectToolSnapshot,
    source: &ProjectToolPublicationSource,
    input: &ProjectProjectionInput,
) -> Result<ProjectProjectedFile, CommandError> {
    let target_path = match tool.tool_id {
        ToolId::ClaudeCode => "CLAUDE.md",
        ToolId::Codex => "AGENTS.md",
        ToolId::GeminiCli => "GEMINI.md",
        _ => return Err(unsupported("此工具没有已核实的 Prompt 目标")),
    };
    let selection = PromptSyncSelection {
        tool_id: tool.tool_id.clone(),
        target_path: target_path.into(),
    };
    selection.validate()?;
    let mut manifest_list = Vec::new();
    for receipt in source
        .ownership_list
        .iter()
        .filter(|item| item.resource_kind == "prompt")
    {
        let manifest: PromptSyncManifest = serde_json::from_slice(receipt.receipt.bytes())
            .map_err(|_| conflict("Prompt 旧归属记录损坏"))?;
        if manifest.tool_id != tool.tool_id
            || manifest.file_path != input.file_path
            || manifest.item_list.len() > MAX_PROMPTS
            || manifest_list
                .iter()
                .any(|old: &PromptSyncManifest| old.file_path == manifest.file_path)
            || manifest
                .item_list
                .iter()
                .map(|item| item.prompt_id)
                .collect::<HashSet<_>>()
                .len()
                != manifest.item_list.len()
            || manifest
                .item_list
                .iter()
                .any(|item| item.prompt_id.get_version_num() != 4 || !is_hash(&item.block_hash))
            || manifest
                .region_hash
                .as_ref()
                .is_some_and(|hash| !is_hash(hash))
            || manifest.region_hash.is_none() != manifest.item_list.is_empty()
        {
            return Err(conflict("Prompt 旧归属跨工具、跨路径、损坏或重复"));
        }
        manifest_list.push(manifest);
    }
    let previous = manifest_list.first();
    if let Some(manifest) = previous {
        let fingerprint = prompt_markdown::fingerprint(input.original.bytes())?;
        if fingerprint != "absent" {
            if manifest
                .region_hash
                .as_ref()
                .map(|hash| format!("present:{hash}"))
                != Some(fingerprint)
            {
                return Err(CommandError::new(
                    ErrorCode::ExternalModified,
                    "Prompt 受管区已被外部修改",
                ));
            }
            let (_, actual_manifest) = prompt_markdown::read_source_blocks(
                input.original.bytes(),
                &selection,
                &input.file_path,
                manifest,
            )?;
            if actual_manifest.item_list != manifest.item_list {
                return Err(conflict("Prompt 旧归属段落摘要与实际正文不一致"));
            }
        }
    }
    let mut item_list = Vec::new();
    let mut total = 0usize;
    for item in source
        .resource_list
        .iter()
        .filter(|item| item.desired.resource_kind == ProjectResourceKind::Prompt)
    {
        if item.desired.target_path.as_deref() != Some(selection.target_path.as_str()) {
            return Err(conflict("Prompt 目标路径与工具固定文件不一致"));
        }
        let current = match &item.current {
            ProjectResourceContent::Prompt(value) => value.as_ref(),
            _ => return Err(conflict("Prompt 来源类型不一致")),
        };
        if item.desired.enabled {
            let prompt = current.ok_or_else(|| conflict("启用的 Prompt 实体已不存在"))?;
            if !prompt.enabled {
                return Err(conflict("启用的 Prompt 绑定引用了已禁用实体"));
            }
            if prompt.content.is_empty() {
                return Err(invalid("启用的 Prompt 正文不能为空"));
            }
            if prompt.content.len() > 1024 * 1024 {
                return Err(CommandError::new(
                    ErrorCode::BodyTooLarge,
                    "单项 Prompt 正文超过 1 MiB",
                ));
            }
            total = total
                .checked_add(prompt.content.len())
                .filter(|value| *value <= MAX_PROMPT_BYTES)
                .ok_or_else(|| {
                    CommandError::new(ErrorCode::BodyTooLarge, "Prompt 正文超过 8 MiB 总预算")
                })?;
            item_list.push(PromptSyncItem {
                prompt_id: prompt.prompt_id,
                name: prompt.name.clone(),
                content: prompt.content.clone(),
                revision: prompt.revision,
                binding_revision: item.desired.binding_revision,
                enabled: true,
                sort_order: i32::try_from(item.desired.sort_order)
                    .map_err(|_| invalid("Prompt 顺序超出同步范围"))?,
            });
        }
    }
    if item_list.len() > MAX_PROMPTS {
        return Err(CommandError::invalid("Prompt 数量超过 200 项"));
    }
    item_list.sort_by_key(|item| (item.sort_order, item.prompt_id));
    let projection = prompt_markdown::merge(
        input.original.bytes(),
        &selection,
        &input.file_path,
        &item_list,
        previous,
    )?;
    let content = projection.content;
    Ok(ProjectProjectedFile {
        plan: file_plan(input, &content, contract),
        original: SecretValue::new(input.original.bytes().to_vec()),
        before_exists: input.before_exists,
        before_is_executable: None,
        content,
        is_executable: false,
        ownership_list: vec![SecretValue::new(
            serde_json::to_vec(&projection.manifest)
                .map_err(|_| conflict("Prompt 归属无法编码"))?,
        )],
    })
}

fn validate_input_set(
    tool_list: &[ProjectToolSnapshot],
    input_list: &[ProjectProjectionInput],
) -> Result<(), CommandError> {
    if input_list.len() > MAX_FILES
        || input_list.iter().any(|item| {
            item.file_path.len() > 32768
                || !Path::new(&item.file_path).is_absolute()
                || item.file_path.chars().any(char::is_control)
        })
    {
        return Err(invalid("项目目标文件身份或路径无效"));
    }
    let mut target_set = HashSet::new();
    let mut identity_set = HashSet::new();
    let mut original_bytes = 0usize;
    for item in input_list {
        original_bytes = original_bytes
            .checked_add(item.original.bytes().len())
            .filter(|value| *value <= MAX_TOTAL_BYTES)
            .ok_or_else(|| {
                CommandError::new(ErrorCode::BodyTooLarge, "项目原文件超过 64 MiB 总预算")
            })?;
        let normalized = lock::normalize_target_path(Path::new(&item.file_path))?;
        if normalized != item.file_path
            || !target_set.insert(normalized)
            || !identity_set.insert((&item.tool_id, item.path_id.as_str()))
        {
            return Err(CommandError::new(
                ErrorCode::PathConflict,
                "项目目标路径或逻辑身份重复、未规范化",
            ));
        }
        crate::domain::cli_managed::validate_cli_revision(item.cli_revision)?;
    }
    let tool_set = tool_list
        .iter()
        .map(|item| &item.tool_id)
        .collect::<HashSet<_>>();
    if input_list
        .iter()
        .any(|item| !tool_set.contains(&item.tool_id))
    {
        return Err(conflict("项目输入包含额外工具"));
    }
    Ok(())
}

fn validate_file_snapshots(
    source: &ProjectToolPublicationSource,
    input_list: &[&ProjectProjectionInput],
    unchanged_owned_path: Option<&str>,
) -> Result<(), CommandError> {
    let input_map = input_list
        .iter()
        .map(|item| (item.file_path.as_str(), *item))
        .collect::<HashMap<_, _>>();
    let mut snapshot_path_set = HashSet::new();
    for snapshot in &source.file_snapshot_list {
        let value: serde_json::Value = serde_json::from_slice(snapshot.bytes())
            .map_err(|_| conflict("工具文件快照记录损坏"))?;
        let object = value
            .as_object()
            .ok_or_else(|| conflict("工具文件快照记录格式无效"))?;
        let path = object
            .get("filePath")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| conflict("工具文件快照缺少目标路径"))?;
        // 直连快照保留原生拼写；以平台核实的身份匹配，不能只折叠字符串或忽略旧记录。
        let normalized_path = lock::normalize_target_path(Path::new(path))?;
        if !snapshot_path_set.insert(normalized_path.clone()) {
            return Err(conflict("工具文件快照包含重复目标身份"));
        }
        for key in ["fileHash", "desiredHash"] {
            let hash = object
                .get(key)
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| conflict("工具文件快照缺少摘要"))?;
            if !is_hash(hash) {
                return Err(conflict("工具文件快照摘要无效"));
            }
        }
        let input = input_map
            .get(normalized_path.as_str())
            .ok_or_else(|| conflict("工具文件快照不属于当前完整目标集"))?;
        let Some(stored_hash) = object.get("fileHash").and_then(serde_json::Value::as_str) else {
            return Err(conflict("工具文件快照缺少原文件摘要"));
        };
        if !input.before_exists
            && input.original.bytes().is_empty()
            && let Some((_, skill_id, relative_path)) =
                parse_skill_path_id(&input.tool_id, &input.path_id)?
            && let Some(item) = source.resource_list.iter().find(|item| {
                item.desired.resource_kind == ProjectResourceKind::Skill
                    && item.desired.resource_id == skill_id
                    && !item.desired.enabled
            })
            && let Some(target_path) = item.desired.target_path.as_deref()
            && let Some(previous) = skill_ownership(source, &input.tool_id, skill_id, target_path)?
            && previous.file_list.iter().any(|file| {
                (if cfg!(windows) {
                    file.relative_path.eq_ignore_ascii_case(&relative_path)
                } else {
                    file.relative_path == relative_path
                }) && file.sha256 == stored_hash
            })
        {
            // 已由原归属和文件快照共同确认的禁用目标本来就缺失，不伪造原文件正文或备份。
            continue;
        }
        if stored_hash != sha256_bytes(input.original.bytes()) {
            if unchanged_owned_path == Some(input.file_path.as_str())
                && input.before_exists
                && object.get("syncStatus").and_then(serde_json::Value::as_str) == Some("synced")
                && object
                    .get("desiredHash")
                    .and_then(serde_json::Value::as_str)
                    == Some(stored_hash)
                && object
                    .get("projectionVersion")
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|version| matches!(version, "project-native-v1" | "mcp-user-v1"))
            {
                continue;
            }
            return Err(CommandError::new(
                ErrorCode::ExternalModified,
                "工具文件快照与输入原文件不一致",
            ));
        }
    }
    Ok(())
}

fn is_hash(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn file_plan(
    input: &ProjectProjectionInput,
    content: &SecretValue,
    contract: &ToolContract,
) -> ProjectPublicationFile {
    ProjectPublicationFile {
        tool_id: input.tool_id.clone(),
        path_id: input.path_id.clone(),
        file_path: input.file_path.clone(),
        before_exists: input.before_exists,
        before_hash: sha256_bytes(input.original.bytes()),
        after_exists: true,
        after_hash: sha256_bytes(content.bytes()),
        contract_version: contract.contract_version,
        observed_version: input.observed_version.clone(),
        cli_revision: input.cli_revision,
    }
}

fn deletion_file_plan(
    input: &ProjectProjectionInput,
    contract: &ToolContract,
) -> ProjectPublicationFile {
    ProjectPublicationFile {
        tool_id: input.tool_id.clone(),
        path_id: input.path_id.clone(),
        file_path: input.file_path.clone(),
        before_exists: input.before_exists,
        before_hash: sha256_bytes(input.original.bytes()),
        after_exists: false,
        // 删除没有正文，使用空文件摘要作为稳定的 pending 哈希占位。
        after_hash: sha256_bytes(&[]),
        contract_version: contract.contract_version,
        observed_version: input.observed_version.clone(),
        cli_revision: input.cli_revision,
    }
}

fn invalid(message: &str) -> CommandError {
    CommandError::invalid(message)
}
fn conflict(message: &str) -> CommandError {
    CommandError::conflict(message)
}
fn unsupported(message: &str) -> CommandError {
    CommandError::new(ErrorCode::UnsupportedVersion, message)
}
fn keychain_error() -> CommandError {
    CommandError::new(ErrorCode::KeychainUnavailable, "系统密钥链无法读取")
}
