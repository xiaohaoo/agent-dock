use super::{CommandError, Page, ToolId};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillView {
    pub skill_id: Uuid,
    pub name: String,
    pub repository_id: Option<Uuid>,
    pub repository_path: Option<String>,
    pub source_url: Option<String>,
    pub installed_version: Option<String>,
    pub content_hash: Option<String>,
    pub enabled: bool,
    pub revision: u64,
    pub created_at: i64,
    pub updated_at: i64,
    pub binding_list: Vec<SkillBindingView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillBindingView {
    pub tool_id: ToolId,
    pub target_path: String,
    pub enabled: bool,
    pub sync_status: String,
    pub last_synced_hash: Option<String>,
    pub last_synced_at: Option<i64>,
    pub revision: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SkillBindingWriteRequest {
    pub operation_id: Uuid,
    pub skill_id: Uuid,
    pub tool_id: ToolId,
    pub target_path: String,
    pub expected_revision: u64,
    // 缺省保留旧 upsert 哈希；独立编辑页显式区分新增与更新。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_binding_exists: Option<bool>,
    pub enabled: bool,
    pub confirm: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SkillBindingRevision {
    pub tool_id: ToolId,
    pub target_path: String,
    pub expected_revision: u64,
}

/// 一次事务内批量启用或禁用 Skill 工具绑定。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SkillSetBindingsEnabledRequest {
    pub operation_id: Uuid,
    pub skill_id: Uuid,
    pub binding_list: Vec<SkillBindingRevision>,
    pub enabled: bool,
    pub confirm: bool,
}

/// 发布 Skill 到工具原生目录的请求边界。
///
/// 工具版本、原生路径和受管字段尚未核实前，命令只能执行参数校验并返回稳定的
/// `unsupported_version`，不能把数据库绑定状态当作原生文件已经同步。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SkillSyncRequest {
    pub operation_id: Uuid,
    pub skill_id: Uuid,
    pub tool_id: ToolId,
    pub expected_revision: u64,
    pub confirm: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SkillScanRequest {
    pub operation_id: Uuid,
    pub confirm: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillScanIssue {
    pub relative_path: String,
    pub code: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillScanResult {
    pub operation_id: Uuid,
    pub discovered_count: u32,
    pub updated_count: u32,
    pub unchanged_count: u32,
    pub issue_list: Vec<SkillScanIssue>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillSearchSource {
    Github,
    SkillsSh,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SkillRemoteSearchRequest {
    pub operation_id: Uuid,
    pub source: SkillSearchSource,
    pub query: String,
    pub page: u32,
    pub per_page: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillRemoteCandidate {
    pub repository_id: String,
    pub full_name: String,
    pub repository_url: String,
    pub default_branch: String,
    pub description: Option<String>,
    pub stars: u64,
    pub install_count: Option<u64>,
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillRemoteSearchResult {
    pub operation_id: Uuid,
    pub source: SkillSearchSource,
    pub query: String,
    pub status: String,
    pub total_count: u64,
    pub incomplete_results: bool,
    pub candidate_list: Vec<SkillRemoteCandidate>,
    pub rate_limit_reset_at: Option<i64>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillInstallSource {
    GithubRepository,
    ZipArchive,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(
    tag = "source",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum SkillInstallOrigin {
    GithubRepository {
        repository_id: Uuid,
        repository_url: String,
        branch: String,
        repository_path: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_tree_sha: Option<String>,
    },
    ZipArchive {
        #[serde(skip_serializing)]
        archive_base64: String,
        archive_sha256: String,
        root_path: Option<String>,
    },
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillInstallRequest {
    pub operation_id: Uuid,
    pub skill_id: Uuid,
    #[serde(flatten)]
    pub origin: SkillInstallOrigin,
    pub confirm: bool,
}

impl Serialize for SkillInstallRequest {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        // GitHub 请求保留原字段顺序，保证旧 operations 的请求哈希仍可重放。
        let mut state = serializer.serialize_struct(
            "SkillInstallRequest",
            match self.origin {
                SkillInstallOrigin::GithubRepository {
                    ref expected_tree_sha,
                    ..
                } => 8 + usize::from(expected_tree_sha.is_some()),
                SkillInstallOrigin::ZipArchive { .. } => 6,
            },
        )?;
        state.serialize_field("operationId", &self.operation_id)?;
        state.serialize_field("skillId", &self.skill_id)?;
        match &self.origin {
            SkillInstallOrigin::GithubRepository {
                repository_id,
                repository_url,
                branch,
                repository_path,
                expected_tree_sha,
            } => {
                state.serialize_field("repositoryId", repository_id)?;
                state.serialize_field("source", &SkillInstallSource::GithubRepository)?;
                state.serialize_field("repositoryUrl", repository_url)?;
                state.serialize_field("branch", branch)?;
                state.serialize_field("repositoryPath", repository_path)?;
                if let Some(tree_sha) = expected_tree_sha {
                    state.serialize_field("expectedTreeSha", tree_sha)?;
                }
            }
            SkillInstallOrigin::ZipArchive {
                archive_sha256,
                root_path,
                ..
            } => {
                state.serialize_field("source", &SkillInstallSource::ZipArchive)?;
                state.serialize_field("archiveSha256", archive_sha256)?;
                state.serialize_field("rootPath", root_path)?;
            }
        }
        state.serialize_field("confirm", &self.confirm)?;
        state.end()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillInstallResult {
    pub operation_id: Uuid,
    pub skill_id: Uuid,
    pub repository_id: Option<Uuid>,
    pub source: SkillInstallSource,
    pub source_url: String,
    pub branch: Option<String>,
    pub repository_path: Option<String>,
    pub installed_version: String,
    pub content_hash: String,
    pub file_count: u32,
    pub status: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SkillGithubDirectoriesRequest {
    pub operation_id: Uuid,
    pub repository_url: String,
    pub branch: String,
}

impl SkillGithubDirectoriesRequest {
    pub fn validate(&self) -> Result<(), CommandError> {
        if self.operation_id.get_version_num() != 4
            || self.repository_url.is_empty()
            || self.repository_url.chars().count() > 512
            || self.branch.is_empty()
            || self.branch.chars().count() > 200
            || self.branch.contains("..")
            || self.branch.chars().any(char::is_control)
        {
            return Err(CommandError::invalid("GitHub Skill 目录检查参数无效"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillGithubDirectoriesView {
    pub operation_id: Uuid,
    pub repository_url: String,
    pub branch: String,
    pub tree_sha: String,
    pub directory_list: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SkillSourceResolveRequest {
    pub operation_id: Uuid,
    pub candidate_id: String,
}

impl SkillSourceResolveRequest {
    pub fn validate(&self) -> Result<(), CommandError> {
        let part_list = self.candidate_id.split('/').collect::<Vec<_>>();
        if self.operation_id.get_version_num() != 4
            || self.candidate_id.len() > 300
            || part_list.len() != 3
            || part_list.iter().enumerate().any(|(index, part)| {
                part.is_empty()
                    || *part == "."
                    || *part == ".."
                    || part.len() > if index == 2 { 120 } else { 100 }
                    || !part.bytes().all(|character| {
                        character.is_ascii_alphanumeric() || matches!(character, b'-' | b'_' | b'.')
                    })
            })
        {
            return Err(CommandError::invalid(
                "Skill 来源审查需要 UUID v4 和 owner/repo/skill 候选标识",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillSourceResolveView {
    pub candidate_id: String,
    #[serde(flatten)]
    pub directories: SkillGithubDirectoriesView,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SkillInstallFile {
    pub relative_path: String,
    pub size: u64,
    pub content_hash: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SkillInstallPlan {
    pub version: u32,
    pub result: SkillInstallResult,
    pub file_list: Vec<SkillInstallFile>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillRecoveryState {
    Published,
    Staged,
    Partial,
    Absent,
    Conflict,
    PlanMissing,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillRecoveryView {
    pub install_operation_id: Uuid,
    pub skill_id: Uuid,
    pub state: SkillRecoveryState,
    pub can_complete: bool,
    pub can_discard: bool,
    pub issue_code: Option<String>,
    pub updated_at: i64,
    pub pending_request: Option<SkillRecoveryRequest>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SkillRecoveryQuery {
    pub cursor: Option<String>,
    pub limit: u32,
}

impl SkillRecoveryQuery {
    pub fn offset(&self) -> Result<u32, CommandError> {
        if !(1..=200).contains(&self.limit) {
            return Err(CommandError::invalid("恢复列表每页须为 1～200 项"));
        }
        self.cursor
            .as_deref()
            .unwrap_or("0")
            .parse()
            .map_err(|_| CommandError::invalid("恢复列表游标无效"))
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillRecoveryAction {
    Complete,
    Discard,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SkillRecoveryRequest {
    pub operation_id: Uuid,
    pub install_operation_id: Uuid,
    pub action: SkillRecoveryAction,
    pub confirm: bool,
}

impl SkillRecoveryRequest {
    pub fn validate(&self) -> Result<(), CommandError> {
        if self.operation_id.get_version_num() != 4
            || self.install_operation_id.get_version_num() != 4
            || self.operation_id == self.install_operation_id
            || !self.confirm
        {
            return Err(CommandError::invalid("恢复须使用独立 UUID v4 并明确确认"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillRecoveryResult {
    pub operation_id: Uuid,
    pub install_operation_id: Uuid,
    pub outcome: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillUpdateAction {
    Check,
    Apply,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SkillUpdateTarget {
    pub skill_id: Uuid,
    pub expected_revision: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SkillUpdateRequest {
    pub operation_id: Uuid,
    pub action: SkillUpdateAction,
    pub target_list: Vec<SkillUpdateTarget>,
    pub confirm: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillUpdateItem {
    pub skill_id: Uuid,
    pub status: String,
    pub current_version: Option<String>,
    pub latest_version: Option<String>,
    pub error_code: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillUpdateResult {
    pub operation_id: Uuid,
    pub action: SkillUpdateAction,
    pub item_list: Vec<SkillUpdateItem>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillUpdateStatusView {
    pub operation: super::operation::OperationStatusResponse,
    pub action: SkillUpdateAction,
    pub target_list: Option<Vec<SkillUpdateTarget>>,
    pub item_list: Vec<SkillUpdateItem>,
    pub can_resume: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SkillUpdateListQuery {
    pub cursor: Option<Uuid>,
    pub limit: usize,
    pub pending_only: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillUpdateHistoryView {
    pub task: SkillUpdateStatusView,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillUpdateRecoveryView {
    pub operation_id: Uuid,
    pub request: SkillUpdateRequest,
    pub item_list: Vec<SkillUpdateItem>,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillCleanupRecoveryView {
    pub operation_id: Uuid,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SkillCleanupRequest {
    pub operation_id: Uuid,
    pub cleanup_operation_id: Uuid,
    pub confirm: bool,
}

impl SkillCleanupRequest {
    pub fn validate(&self) -> Result<(), CommandError> {
        if self.operation_id.get_version_num() != 4
            || self.cleanup_operation_id.get_version_num() != 4
            || self.operation_id == self.cleanup_operation_id
            || !self.confirm
        {
            return Err(CommandError::invalid(
                "Skill 备份清理须使用独立 UUID v4 并明确确认",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillCleanupResult {
    pub operation_id: Uuid,
    pub cleanup_operation_id: Uuid,
    pub removed_count: u32,
    pub failed_count: u32,
}

impl SkillRemoteSearchRequest {
    pub fn validate(&self) -> Result<(), CommandError> {
        if self.operation_id.get_version_num() != 4
            || (matches!(self.source, SkillSearchSource::SkillsSh) && self.page != 1)
            || self.query.trim().is_empty()
            || self.query.chars().count() > 120
            || !(1..=10).contains(&self.page)
            || !(1..=30).contains(&self.per_page)
            || self.query.chars().any(char::is_control)
        {
            return Err(CommandError::invalid("远程 Skill 搜索参数无效"));
        }
        Ok(())
    }
}

impl SkillInstallRequest {
    pub fn validate(&self) -> Result<(), CommandError> {
        if self.operation_id.get_version_num() != 4 || self.skill_id.is_nil() || !self.confirm {
            return Err(CommandError::invalid("Skill 安装参数无效"));
        }
        let root_path = match &self.origin {
            SkillInstallOrigin::GithubRepository {
                repository_id,
                repository_url,
                branch,
                repository_path,
                expected_tree_sha,
            } => {
                if repository_id.is_nil()
                    || repository_url.trim().is_empty()
                    || repository_url.chars().count() > 512
                    || branch.trim().is_empty()
                    || branch.chars().count() > 200
                    || branch.chars().any(char::is_control)
                    || branch.contains("..")
                    || expected_tree_sha.as_ref().is_some_and(|sha| {
                        sha.len() != 40
                            || !sha
                                .bytes()
                                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
                    })
                {
                    return Err(CommandError::invalid("GitHub Skill 安装参数无效"));
                }
                repository_path
            }
            SkillInstallOrigin::ZipArchive {
                archive_base64,
                archive_sha256,
                root_path,
            } => {
                if archive_base64.is_empty()
                    || root_path.as_ref().is_some_and(|path| path.contains(':'))
                    || archive_base64.len() > (16 * 1024 * 1024_usize).div_ceil(3) * 4
                    || archive_sha256.len() != 64
                    || !archive_sha256
                        .bytes()
                        .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
                {
                    return Err(CommandError::invalid(
                        "ZIP 文件须不超过 16 MiB，并提供小写 SHA-256",
                    ));
                }
                root_path
            }
        };
        if root_path.as_ref().is_some_and(|path| {
            path.is_empty()
                || path.chars().count() > 512
                || path.starts_with('/')
                || path.ends_with('/')
                || path.contains('\\')
                || path
                    .split('/')
                    .any(|part| part.is_empty() || part == "." || part == "..")
                || path.chars().any(char::is_control)
        }) {
            return Err(CommandError::invalid("Skill 安装参数无效"));
        }
        Ok(())
    }
}

impl SkillUpdateRequest {
    pub fn validate(&self) -> Result<(), CommandError> {
        if self.operation_id.get_version_num() != 4
            || !self.confirm
            || self.target_list.is_empty()
            || self.target_list.len() > 100
            || self.target_list.iter().any(|target| {
                target.skill_id.is_nil() || target.expected_revision > i64::MAX as u64
            })
        {
            return Err(CommandError::invalid("Skill 更新参数无效"));
        }
        let mut id_set = std::collections::HashSet::new();
        if self
            .target_list
            .iter()
            .any(|target| !id_set.insert(target.skill_id))
        {
            return Err(CommandError::invalid("Skill 更新列表不能重复"));
        }
        Ok(())
    }
}

impl SkillScanRequest {
    pub fn validate(&self) -> Result<(), CommandError> {
        if self.operation_id.get_version_num() != 4 || !self.confirm {
            return Err(CommandError::invalid("扫描 Skills 需要 UUID v4 和明确确认"));
        }
        Ok(())
    }
}

impl SkillBindingWriteRequest {
    pub fn validate(&self) -> Result<(), CommandError> {
        if self.operation_id.get_version_num() != 4
            || self.skill_id.is_nil()
            || self.expected_revision > i64::MAX as u64
            || (self.expected_binding_exists == Some(false) && self.expected_revision != 0)
            || !self.confirm
            || self.target_path.is_empty()
            || self.target_path.len() > 200
            || self.target_path.contains("..")
            || self.target_path.starts_with('/')
            || self.target_path.contains('\\')
            || self.target_path.chars().any(char::is_control)
        {
            return Err(CommandError::invalid("Skill 工具绑定或目标路径无效"));
        }
        Ok(())
    }
}

impl SkillSyncRequest {
    pub fn validate(&self) -> Result<(), CommandError> {
        if self.operation_id.get_version_num() != 4
            || self.skill_id.is_nil()
            || self.expected_revision > i64::MAX as u64
            || !self.confirm
        {
            return Err(CommandError::invalid("Skill 同步参数无效"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SkillSearchRequest {
    pub query: Option<String>,
    pub cursor: Option<String>,
    pub limit: u32,
}

impl SkillSearchRequest {
    pub fn validate(&self) -> Result<u32, CommandError> {
        if !(1..=200).contains(&self.limit)
            || self
                .query
                .as_ref()
                .is_some_and(|value| value.chars().count() > 200)
        {
            return Err(CommandError::invalid(
                "Skill 分页大小必须为 1～200，搜索最多 200 个字符",
            ));
        }
        self.cursor
            .as_deref()
            .unwrap_or("0")
            .parse::<u32>()
            .map_err(|_| CommandError::invalid("Skill 分页游标无效"))
    }
}

pub type SkillPage = Page<SkillView>;
