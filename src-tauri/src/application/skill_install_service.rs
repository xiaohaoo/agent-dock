use crate::{
    application::skill_search_service::github_repository_parts,
    domain::{CommandError, ErrorCode, skill::*, strict_json::StrictJSON},
    platform::{
        AppPaths,
        filesystem::{self, sha256_bytes},
        skills::scan_skill_directory,
    },
    repository::{self, Database},
};
use futures_util::StreamExt;
use reqwest::{StatusCode, Url, header};
use serde::Deserialize;
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;
const MAX_SKILL_FILES: usize = 10_000;
const MAX_SKILL_TOTAL_BYTES: usize = 64 * 1024 * 1024;

#[derive(Debug, Deserialize)]
struct GitTreeResponse {
    sha: String,
    truncated: bool,
    tree: Vec<GitTreeEntry>,
}

#[derive(Debug, Deserialize)]
struct GitTreeEntry {
    sha: String,
    path: String,
    mode: String,
    #[serde(rename = "type")]
    entry_type: String,
    size: Option<u64>,
}

#[derive(Deserialize)]
struct GithubSourceRepository {
    id: u64,
    full_name: String,
    html_url: String,
    default_branch: String,
    private: bool,
    disabled: bool,
}

pub struct SkillInstallService;

#[derive(Clone, Default)]
pub(crate) struct SkillDirectoryRuntime {
    active_map: Arc<Mutex<std::collections::HashMap<Uuid, CancellationToken>>>,
}

struct SkillDirectoryLease {
    runtime: SkillDirectoryRuntime,
    operation_id: Uuid,
    cancel: CancellationToken,
    released: bool,
}

impl SkillDirectoryLease {
    fn finish(mut self) -> Result<(), CommandError> {
        let mut active_map = self
            .runtime
            .active_map
            .lock()
            .map_err(|_| CommandError::internal("Skill 目录检查状态不可用"))?;
        if self.cancel.is_cancelled() {
            return Err(CommandError::new(
                ErrorCode::Cancelled,
                "Skill 目录检查已取消",
            ));
        }
        active_map.remove(&self.operation_id);
        self.released = true;
        Ok(())
    }
}

impl Drop for SkillDirectoryLease {
    fn drop(&mut self) {
        self.cancel.cancel();
        if !self.released
            && let Ok(mut active_map) = self.runtime.active_map.lock()
        {
            active_map.remove(&self.operation_id);
        }
    }
}

impl SkillDirectoryRuntime {
    fn reserve(&self, operation_id: Uuid) -> Result<SkillDirectoryLease, CommandError> {
        if operation_id.get_version_num() != 4 {
            return Err(CommandError::invalid("Skill 目录检查需要 UUID v4"));
        }
        let mut active_map = self
            .active_map
            .lock()
            .map_err(|_| CommandError::internal("Skill 目录检查状态不可用"))?;
        if active_map.contains_key(&operation_id) || active_map.len() >= 4 {
            return Err(CommandError::new(
                ErrorCode::LockBusy,
                "Skill 目录检查正在运行，请等待或取消原任务",
            ));
        }
        let cancel = CancellationToken::new();
        active_map.insert(operation_id, cancel.clone());
        Ok(SkillDirectoryLease {
            runtime: self.clone(),
            operation_id,
            cancel,
            released: false,
        })
    }

    pub(crate) fn cancel(&self, operation_id: Uuid) -> Result<bool, CommandError> {
        if operation_id.get_version_num() != 4 {
            return Err(CommandError::invalid("Skill 目录取消需要 UUID v4"));
        }
        let active_map = self
            .active_map
            .lock()
            .map_err(|_| CommandError::internal("Skill 目录检查状态不可用"))?;
        if let Some(cancel) = active_map.get(&operation_id) {
            cancel.cancel();
            return Ok(true);
        }
        Ok(false)
    }
}

impl SkillInstallService {
    pub(crate) async fn directories(
        runtime: &SkillDirectoryRuntime,
        request: SkillGithubDirectoriesRequest,
    ) -> Result<SkillGithubDirectoriesView, CommandError> {
        request.validate()?;
        github_repository_parts(&request.repository_url)?;
        let lease = runtime.reserve(request.operation_id)?;
        let client = github_directory_client()?;
        let api_root = Url::parse("https://api.github.com")
            .map_err(|_| CommandError::internal("GitHub API 地址无效"))?;
        let result = tokio::select! {
            biased;
            _ = lease.cancel.cancelled() => Err(CommandError::new(ErrorCode::Cancelled, "Skill 目录检查已取消")),
            result = tokio::time::timeout(Duration::from_secs(30), discover_directories_from_api(&request, &client, &api_root)) => {
                result.unwrap_or_else(|_| Err(CommandError::new(ErrorCode::UpstreamTimeout, "Skill 目录检查超过时间预算")))
            }
        };
        lease.finish()?;
        result
    }

    pub(crate) async fn resolve_source(
        runtime: &SkillDirectoryRuntime,
        request: SkillSourceResolveRequest,
    ) -> Result<SkillSourceResolveView, CommandError> {
        request.validate()?;
        let lease = runtime.reserve(request.operation_id)?;
        let client = github_directory_client()?;
        let api_root = Url::parse("https://api.github.com")
            .map_err(|_| CommandError::internal("GitHub API 地址无效"))?;
        let result = tokio::select! {
            biased;
            _ = lease.cancel.cancelled() => Err(CommandError::new(ErrorCode::Cancelled, "Skill 来源审查已取消")),
            result = tokio::time::timeout(Duration::from_secs(30), resolve_source_from_api(&request, &client, &api_root)) => {
                result.unwrap_or_else(|_| Err(CommandError::new(ErrorCode::UpstreamTimeout, "Skill 来源审查超过时间预算")))
            }
        };
        lease.finish()?;
        result
    }

    pub async fn install(
        database: &Database,
        paths: &AppPaths,
        request: SkillInstallRequest,
    ) -> Result<SkillInstallResult, CommandError> {
        request.validate()?;
        if let SkillInstallOrigin::GithubRepository { repository_url, .. } = &request.origin {
            github_repository_parts(repository_url)?;
        }
        let request_hash = repository::skill_request_hash(&request)?;
        if let Some(result) = database.begin_skill_install(&request, &request_hash)? {
            return Ok(result);
        }

        let target_path = paths.skills_dir.join(request.skill_id.to_string());
        if target_path.symlink_metadata().is_ok() {
            let error = CommandError::conflict("该 Skill ID 已存在或目标路径已被占用");
            database.fail_skill_install(request.operation_id, &error)?;
            return Err(error);
        }

        let result = match &request.origin {
            SkillInstallOrigin::GithubRepository { .. } => {
                download_skill(&request, |current, total| {
                    database.skill_install_checkpoint(request.operation_id, current, total)
                })
                .await
            }
            SkillInstallOrigin::ZipArchive {
                archive_base64,
                archive_sha256,
                root_path,
            } => crate::platform::skill_archive::read_skill_archive(
                archive_base64,
                archive_sha256,
                root_path.as_deref(),
                |current, total| {
                    database.skill_install_checkpoint(request.operation_id, current, total)
                },
            )
            .map(|archive| {
                let content_hash = skill_manifest_hash(&archive.file_list, request.skill_id);
                DownloadedSkill {
                    content_hash: content_hash.clone(),
                    installed_version: content_hash,
                    file_count: archive.file_list.len() as u32,
                    file_list: archive.file_list,
                    executable_path_list: archive.executable_path_list,
                    repository_path: archive.root_path,
                }
            }),
        };
        let result = match result {
            Ok(download) => download,
            Err(error) => {
                database.fail_skill_install(request.operation_id, &error)?;
                return Err(error);
            }
        };
        let (source, repository_id, source_url, branch, repository_path) = match &request.origin {
            SkillInstallOrigin::GithubRepository {
                repository_id,
                repository_url,
                branch,
                ..
            } => (
                SkillInstallSource::GithubRepository,
                Some(*repository_id),
                repository_url.clone(),
                Some(branch.clone()),
                Some(result.repository_path.clone()),
            ),
            SkillInstallOrigin::ZipArchive { archive_sha256, .. } => (
                SkillInstallSource::ZipArchive,
                None,
                format!("urn:sha256:{archive_sha256}"),
                None,
                None,
            ),
        };
        let final_result = SkillInstallResult {
            operation_id: request.operation_id,
            skill_id: request.skill_id,
            repository_id,
            source,
            source_url,
            branch,
            repository_path,
            installed_version: result.installed_version.clone(),
            content_hash: result.content_hash.clone(),
            file_count: result.file_count,
            status: "completed".into(),
        };
        let plan = SkillInstallPlan {
            version: 1,
            result: final_result.clone(),
            file_list: result
                .file_list
                .iter()
                .map(|(path, bytes)| SkillInstallFile {
                    relative_path: path.clone(),
                    size: bytes.len() as u64,
                    content_hash: sha256_bytes(bytes),
                })
                .collect(),
        };
        if let Err(error) = super::skill_recovery_service::validate_plan(&plan)
            .and_then(|()| database.prepare_skill_install_stage(request.operation_id, &plan))
        {
            database.fail_skill_install(request.operation_id, &error)?;
            return Err(error);
        }
        let stage_root = paths
            .skills_dir
            .join(format!(".agent-dock-install-{}", request.operation_id));
        let stage_skill = stage_root.join(request.skill_id.to_string());
        if let Err(error) = stage_skill_files(
            &stage_root,
            &stage_skill,
            &result.file_list,
            &result.executable_path_list,
            |current, total| {
                database.skill_install_checkpoint(
                    request.operation_id,
                    current as u64,
                    total as u64,
                )
            },
        ) {
            record_staging_failure(database, request.operation_id, &stage_root, &error, "")?;
            return Err(error);
        }
        let scanned = match scan_skill_directory(&stage_root, &stage_skill, request.skill_id) {
            Ok(value) => value,
            Err(issue) => {
                let error = CommandError::new(
                    ErrorCode::UnsupportedFormat,
                    "下载内容不是有效的 Skill 结构",
                );
                let _ = cleanup_stage(&stage_root);
                record_staging_failure(
                    database,
                    request.operation_id,
                    &stage_root,
                    &error,
                    &issue.code,
                )?;
                return Err(error);
            }
        };
        if scanned.content_hash != result.content_hash {
            let error = CommandError::new(ErrorCode::ExternalModified, "暂存 Skill 内容校验失败");
            let _ = cleanup_stage(&stage_root);
            record_staging_failure(database, request.operation_id, &stage_root, &error, "")?;
            return Err(error);
        }
        if let Err(error) =
            database.prepare_skill_install_publish(request.operation_id, &scanned.content_hash)
        {
            let _ = cleanup_stage(&stage_root);
            record_staging_failure(database, request.operation_id, &stage_root, &error, "")?;
            return Err(error);
        }
        if target_path.symlink_metadata().is_ok() {
            let error = CommandError::conflict("Skill 目标目录在安装期间已被占用");
            let _ = cleanup_stage(&stage_root);
            record_staging_failure(database, request.operation_id, &stage_root, &error, "")?;
            return Err(error);
        }
        if let Err(error) = fs::rename(&stage_skill, &target_path)
            .map_err(|_| CommandError::new(ErrorCode::PermissionDenied, "无法发布 Skill 实体目录"))
        {
            let _ = cleanup_stage(&stage_root);
            record_staging_failure(database, request.operation_id, &stage_root, &error, "")?;
            return Err(error);
        }
        if let Err(error) = filesystem::sync_directory(&paths.skills_dir) {
            let _ = database.mark_skill_install_recovery(request.operation_id, &error);
            return Err(CommandError {
                code: ErrorCode::RecoveryRequired,
                message: "Skill 已发布但目录同步失败，请保留目录并查看操作状态".into(),
                retryable: true,
                operation_id: Some(request.operation_id),
                details: serde_json::json!({"skillId": request.skill_id}),
            });
        }
        let _ = fs::remove_dir(&stage_root);

        match database.commit_skill_install(&request, &request_hash, &final_result, &scanned) {
            Ok(()) => Ok(final_result),
            Err(error) => {
                let recovery = CommandError {
                    code: ErrorCode::RecoveryRequired,
                    message: "Skill 已发布但数据库提交失败，请按操作状态恢复".into(),
                    retryable: true,
                    operation_id: Some(request.operation_id),
                    details: serde_json::json!({"skillId": request.skill_id, "pathId": format!("skills/{}", request.skill_id)}),
                };
                let _ = database.mark_skill_install_recovery(request.operation_id, &error);
                Err(recovery)
            }
        }
    }

    pub async fn update(
        database: &Database,
        paths: &AppPaths,
        request: SkillUpdateRequest,
    ) -> Result<SkillUpdateResult, CommandError> {
        request.validate()?;
        let request_hash = repository::skill_request_hash(&request)?;
        if let Some(result) = database.begin_skill_update(&request, &request_hash)? {
            return Ok(result);
        }
        let mut item_list = database
            .read_skill_update_progress(request.operation_id)?
            .item_list;
        let completed_skill_id_set = item_list
            .iter()
            .map(|item| item.skill_id)
            .collect::<std::collections::HashSet<_>>();
        let pending_target_list = request
            .target_list
            .iter()
            .filter(|target| !completed_skill_id_set.contains(&target.skill_id))
            .cloned()
            .collect::<Vec<_>>();
        let mut source_list = match database.read_skill_update_sources(&pending_target_list) {
            Ok(value) => value,
            Err(error) => {
                database.fail_skill_install(request.operation_id, &error)?;
                return Err(error);
            }
        };
        if let Some(plan_value) = database.read_skill_update_plan(request.operation_id)? {
            let plan: SkillDirectoryUpdatePlan = serde_json::from_value(plan_value)
                .map_err(|_| CommandError::internal("Skill 更新恢复计划无效"))?;
            source_list.sort_by_key(|source| source.skill_id != plan.skill_id);
        }
        for source in &source_list {
            let target = pending_target_list
                .iter()
                .find(|target| target.skill_id == source.skill_id)
                .ok_or_else(|| CommandError::internal("Skill 更新目标丢失"))?;
            if let Some(plan_value) = database.read_skill_update_plan(request.operation_id)? {
                let plan: SkillDirectoryUpdatePlan = serde_json::from_value(plan_value)
                    .map_err(|_| CommandError::internal("Skill 更新恢复计划无效"))?;
                if plan.skill_id != source.skill_id {
                    return Err(CommandError::conflict(
                        "批量更新恢复计划与当前目标不一致，文件保持原样",
                    ));
                }
                let item = match finish_skill_update_plan(
                    database,
                    paths,
                    request.operation_id,
                    source,
                    target.expected_revision,
                    &plan,
                ) {
                    Ok(item) => item,
                    Err(error) => {
                        if matches!(error.code, ErrorCode::RecoveryRequired) {
                            return Err(error);
                        }
                        database.mark_skill_install_recovery(request.operation_id, &error)?;
                        return Err(CommandError {
                            code: ErrorCode::RecoveryRequired,
                            message: "批量 Skill 更新需要恢复，文件现场已保留".into(),
                            retryable: true,
                            operation_id: Some(request.operation_id),
                            details: serde_json::json!({"skillId": source.skill_id}),
                        });
                    }
                };
                item_list.push(item);
                continue;
            }
            if database.skill_update_cancel_requested(request.operation_id)? {
                break;
            }
            let install_request = SkillInstallRequest {
                operation_id: request.operation_id,
                skill_id: source.skill_id,
                origin: SkillInstallOrigin::GithubRepository {
                    repository_id: source.repository_id,
                    repository_url: source.repository_url.clone(),
                    branch: source.branch.clone(),
                    repository_path: source.repository_path.clone(),
                    expected_tree_sha: None,
                },
                confirm: true,
            };
            let downloaded = match download_skill(&install_request, |_, _| {
                if database.skill_update_cancel_requested(request.operation_id)? {
                    return Err(CommandError::new(
                        ErrorCode::Cancelled,
                        "Skill 批量更新已请求取消",
                    ));
                }
                Ok(())
            })
            .await
            {
                Ok(value) => value,
                Err(error) if matches!(error.code, ErrorCode::Cancelled) => break,
                Err(error) => {
                    let item = SkillUpdateItem {
                        skill_id: source.skill_id,
                        status: "failed".into(),
                        current_version: source.installed_version.clone(),
                        latest_version: None,
                        error_code: Some(error_code_name(&error)),
                    };
                    record_update_item(database, request.operation_id, &mut item_list, item)?;
                    continue;
                }
            };
            if database.skill_update_cancel_requested(request.operation_id)? {
                break;
            }
            let current_version = source.installed_version.clone();
            if current_version.as_deref() == Some(downloaded.installed_version.as_str()) {
                let item = SkillUpdateItem {
                    skill_id: source.skill_id,
                    status: "up_to_date".into(),
                    current_version,
                    latest_version: Some(downloaded.installed_version),
                    error_code: None,
                };
                record_update_item(database, request.operation_id, &mut item_list, item)?;
                continue;
            }
            if matches!(request.action, SkillUpdateAction::Check) {
                let item = SkillUpdateItem {
                    skill_id: source.skill_id,
                    status: "update_available".into(),
                    current_version,
                    latest_version: Some(downloaded.installed_version),
                    error_code: None,
                };
                record_update_item(database, request.operation_id, &mut item_list, item)?;
                continue;
            }
            let stage_root = paths.skills_dir.join(format!(
                ".agent-dock-update-{}-{}",
                request.operation_id, source.skill_id
            ));
            let stage_skill = stage_root.join(source.skill_id.to_string());
            if let Err(error) = stage_skill_files(
                &stage_root,
                &stage_skill,
                &downloaded.file_list,
                &downloaded.executable_path_list,
                |_, _| {
                    if database.skill_update_cancel_requested(request.operation_id)? {
                        return Err(CommandError::new(
                            ErrorCode::Cancelled,
                            "Skill 批量更新已请求取消",
                        ));
                    }
                    Ok(())
                },
            ) {
                if stage_root.symlink_metadata().is_ok() {
                    database.mark_skill_install_recovery(request.operation_id, &error)?;
                    return Err(CommandError {
                        code: ErrorCode::RecoveryRequired,
                        message: "Skill 更新暂存目录已存在或清理未完成，现场已保留".into(),
                        retryable: true,
                        operation_id: Some(request.operation_id),
                        details: serde_json::json!({"skillId": source.skill_id}),
                    });
                }
                if matches!(error.code, ErrorCode::Cancelled) {
                    break;
                }
                let item = SkillUpdateItem {
                    skill_id: source.skill_id,
                    status: "failed".into(),
                    current_version,
                    latest_version: Some(downloaded.installed_version),
                    error_code: Some(error_code_name(&error)),
                };
                record_update_item(database, request.operation_id, &mut item_list, item)?;
                continue;
            }
            let scanned = match scan_skill_directory(&stage_root, &stage_skill, source.skill_id) {
                Ok(value) => value,
                Err(issue) => {
                    let _ = cleanup_stage(&stage_root);
                    let item = SkillUpdateItem {
                        skill_id: source.skill_id,
                        status: "failed".into(),
                        current_version,
                        latest_version: Some(downloaded.installed_version),
                        error_code: Some(issue.code),
                    };
                    record_update_item(database, request.operation_id, &mut item_list, item)?;
                    continue;
                }
            };
            if scanned.content_hash != downloaded.content_hash {
                let _ = cleanup_stage(&stage_root);
                let error = CommandError::new(ErrorCode::ExternalModified, "更新暂存内容校验失败");
                let item = SkillUpdateItem {
                    skill_id: source.skill_id,
                    status: "failed".into(),
                    current_version,
                    latest_version: Some(downloaded.installed_version),
                    error_code: Some(error_code_name(&error)),
                };
                record_update_item(database, request.operation_id, &mut item_list, item)?;
                continue;
            }
            let old_content_hash = source
                .content_hash
                .clone()
                .ok_or_else(|| CommandError::conflict("Skill 缺少更新前内容哈希，已停止发布"))?;
            let old_path = paths.skills_dir.join(source.skill_id.to_string());
            let old_scanned = scan_skill_directory(&paths.skills_dir, &old_path, source.skill_id)
                .map_err(|_| {
                CommandError::conflict("Skill 更新前目录无法安全核验，已停止发布")
            })?;
            if old_scanned.content_hash != old_content_hash {
                return Err(CommandError::conflict("Skill 更新前内容已变化，请重新扫描"));
            }
            let plan = SkillDirectoryUpdatePlan {
                version: 1,
                skill_id: source.skill_id,
                old_content_hash,
                latest_version: downloaded.installed_version,
                repository_path: downloaded.repository_path,
                new_name: scanned.name,
                new_install_path: scanned.install_path,
                new_content_hash: scanned.content_hash,
                phase: "staged".into(),
            };
            if let Err(error) = database.checkpoint_skill_update_plan(
                request.operation_id,
                &serde_json::to_value(&plan)
                    .map_err(|_| CommandError::internal("Skill 更新计划编码失败"))?,
            ) {
                // 取消和发布在同一事务边界互斥；尚未取得发布资格时只清理本次暂存。
                if matches!(error.code, ErrorCode::Cancelled)
                    && database.skill_update_cancel_requested(request.operation_id)?
                {
                    if let Err(cleanup_error) = cleanup_stage(&stage_root) {
                        database
                            .mark_skill_install_recovery(request.operation_id, &cleanup_error)?;
                        return Err(cleanup_error);
                    }
                    break;
                }
                database.mark_skill_install_recovery(request.operation_id, &error)?;
                return Err(error);
            }
            let item = match finish_skill_update_plan(
                database,
                paths,
                request.operation_id,
                source,
                target.expected_revision,
                &plan,
            ) {
                Ok(item) => item,
                Err(error) => {
                    if matches!(error.code, ErrorCode::RecoveryRequired) {
                        return Err(error);
                    }
                    database.mark_skill_install_recovery(request.operation_id, &error)?;
                    return Err(CommandError {
                        code: ErrorCode::RecoveryRequired,
                        message: "批量 Skill 更新需要恢复，文件现场已保留".into(),
                        retryable: true,
                        operation_id: Some(request.operation_id),
                        details: serde_json::json!({"skillId": source.skill_id}),
                    });
                }
            };
            item_list.push(item);
        }
        if database.skill_update_cancel_requested(request.operation_id)? {
            // 已提交项保持原结果；尚未开始或未发布的项明确标为取消，不回滚先前更新。
            for target in &request.target_list {
                if item_list
                    .iter()
                    .any(|item| item.skill_id == target.skill_id)
                {
                    continue;
                }
                item_list.push(SkillUpdateItem {
                    skill_id: target.skill_id,
                    status: "cancelled".into(),
                    current_version: source_list
                        .iter()
                        .find(|source| source.skill_id == target.skill_id)
                        .and_then(|source| source.installed_version.clone()),
                    latest_version: None,
                    error_code: Some("cancelled".into()),
                });
            }
        }
        let result = SkillUpdateResult {
            operation_id: request.operation_id,
            action: request.action,
            item_list,
        };
        let mut result = result;
        result.item_list.sort_by_key(|item| {
            request
                .target_list
                .iter()
                .position(|target| target.skill_id == item.skill_id)
                .unwrap_or(usize::MAX)
        });
        database.finish_skill_update(&request, &request_hash, &result)?;
        let cleanup_candidate_list = database.read_skill_update_backups(request.operation_id)?;
        let mut cleanup_failed = false;
        for (skill_id, old_hash) in cleanup_candidate_list {
            if cleanup_skill_update_backup(paths, request.operation_id, skill_id, &old_hash)
                .is_err()
            {
                cleanup_failed = true;
            }
        }
        database.mark_skill_update_cleanup(request.operation_id, cleanup_failed)?;
        Ok(result)
    }
}

struct DownloadedSkill {
    file_list: Vec<(String, Vec<u8>)>,
    executable_path_list: Vec<String>,
    repository_path: String,
    installed_version: String,
    content_hash: String,
    file_count: u32,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SkillDirectoryUpdatePlan {
    version: u32,
    skill_id: uuid::Uuid,
    old_content_hash: String,
    latest_version: String,
    repository_path: String,
    new_name: String,
    new_install_path: String,
    new_content_hash: String,
    phase: String,
}

fn record_update_item(
    database: &Database,
    operation_id: uuid::Uuid,
    item_list: &mut Vec<SkillUpdateItem>,
    item: SkillUpdateItem,
) -> Result<(), CommandError> {
    database.record_skill_update_item(operation_id, &item)?;
    item_list.push(item);
    Ok(())
}

fn finish_skill_update_plan(
    database: &Database,
    paths: &AppPaths,
    operation_id: uuid::Uuid,
    source: &repository::SkillUpdateSource,
    expected_revision: u64,
    plan: &SkillDirectoryUpdatePlan,
) -> Result<SkillUpdateItem, CommandError> {
    if plan.version != 1
        || plan.skill_id != source.skill_id
        || source.content_hash.as_deref() != Some(plan.old_content_hash.as_str())
    {
        return Err(CommandError::conflict(
            "Skill 更新恢复计划与原始版本不匹配，文件保持原样",
        ));
    }
    let target_path = paths.skills_dir.join(source.skill_id.to_string());
    let stage_root = paths.skills_dir.join(format!(
        ".agent-dock-update-{operation_id}-{}",
        source.skill_id
    ));
    let stage_path = stage_root.join(source.skill_id.to_string());
    let backup_path = paths.skills_dir.join(format!(
        ".agent-dock-backup-{operation_id}-{}",
        source.skill_id
    ));
    let target_hash = skill_directory_hash(&paths.skills_dir, &target_path, source.skill_id)?;
    let stage_hash = skill_directory_hash(&stage_root, &stage_path, source.skill_id)?;
    let backup_hash = skill_directory_hash(&paths.skills_dir, &backup_path, source.skill_id)?;
    let target_is_new = target_hash.as_deref() == Some(plan.new_content_hash.as_str());
    let target_is_old = target_hash.as_deref() == Some(plan.old_content_hash.as_str());
    let stage_is_new = stage_hash.as_deref() == Some(plan.new_content_hash.as_str());
    let backup_is_old = backup_hash.as_deref() == Some(plan.old_content_hash.as_str());

    if target_is_new && backup_is_old && stage_hash.is_none() {
        // 目录已经发布，下一步只补交数据库检查点。
    } else if target_is_old && backup_hash.is_none() && stage_is_new {
        replace_skill_directory(&stage_path, &target_path, operation_id)?;
    } else if target_hash.is_none() && backup_is_old && stage_is_new {
        fs::rename(&stage_path, &target_path)
            .map_err(|_| CommandError::conflict("更新目录继续发布失败，文件保持原样"))?;
        filesystem::sync_directory(&paths.skills_dir)?;
    } else {
        return Err(CommandError::conflict(
            "Skill 更新目标、暂存或旧版本备份与恢复计划不一致，文件保持原样",
        ));
    }

    let scanned = scan_skill_directory(&paths.skills_dir, &target_path, source.skill_id)
        .map_err(|_| CommandError::conflict("已发布 Skill 无法通过恢复扫描，文件保持原样"))?;
    if scanned.content_hash != plan.new_content_hash {
        return Err(CommandError::conflict(
            "已发布 Skill 内容哈希不匹配，文件保持原样",
        ));
    }
    let item = SkillUpdateItem {
        skill_id: source.skill_id,
        status: "updated".into(),
        current_version: source.installed_version.clone(),
        latest_version: Some(plan.latest_version.clone()),
        error_code: None,
    };
    if let Err(error) = database.commit_skill_update_item(
        operation_id,
        source,
        expected_revision,
        &plan.repository_path,
        &plan.latest_version,
        &scanned,
        &item,
    ) {
        let recovery = CommandError {
            code: ErrorCode::RecoveryRequired,
            message: "Skill 更新目录已发布，数据库检查点待恢复".into(),
            retryable: true,
            operation_id: Some(operation_id),
            details: serde_json::json!({"skillId": source.skill_id}),
        };
        let _ = database.mark_skill_install_recovery(operation_id, &error);
        return Err(recovery);
    }
    let _ = cleanup_stage(&stage_root);
    Ok(item)
}

fn skill_directory_hash(
    skills_root: &std::path::Path,
    skill_path: &std::path::Path,
    skill_id: uuid::Uuid,
) -> Result<Option<String>, CommandError> {
    match fs::symlink_metadata(skill_path) {
        Ok(_) => scan_skill_directory(skills_root, skill_path, skill_id)
            .map(|scanned| Some(scanned.content_hash))
            .map_err(|_| CommandError::conflict("Skill 更新目录无法安全核验，文件保持原样")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(CommandError::conflict(
            "Skill 更新目录无法读取，文件保持原样",
        )),
    }
}

async fn download_skill(
    request: &SkillInstallRequest,
    checkpoint: impl FnMut(u64, u64) -> Result<(), CommandError>,
) -> Result<DownloadedSkill, CommandError> {
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .retry(reqwest::retry::never())
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(60))
        .build()
        .map_err(|_| CommandError::internal("无法初始化 GitHub Skill 下载"))?;
    let api_root = Url::parse("https://api.github.com")
        .map_err(|_| CommandError::internal("GitHub 地址初始化失败"))?;
    download_skill_from_api(request, &client, &api_root, checkpoint).await
}

async fn download_skill_from_api(
    request: &SkillInstallRequest,
    client: &reqwest::Client,
    api_root: &Url,
    mut checkpoint: impl FnMut(u64, u64) -> Result<(), CommandError>,
) -> Result<DownloadedSkill, CommandError> {
    let SkillInstallOrigin::GithubRepository {
        repository_url,
        branch,
        repository_path,
        expected_tree_sha,
        ..
    } = &request.origin
    else {
        return Err(CommandError::invalid("下载仅支持 GitHub 来源"));
    };
    let (owner, repository) = github_repository_parts(repository_url)?;
    checkpoint(0, 0)?;
    let tree = read_github_tree(
        client,
        api_root,
        &owner,
        &repository,
        expected_tree_sha.as_deref().unwrap_or(branch),
        &mut checkpoint,
    )
    .await?;
    if expected_tree_sha
        .as_ref()
        .is_some_and(|expected| *expected != tree.sha)
    {
        return Err(CommandError::new(
            ErrorCode::ExternalModified,
            "GitHub 目录树与确认快照不一致",
        ));
    }
    let repository_path = select_repository_path(&tree.tree, repository_path.as_deref())?;
    if tree.tree.iter().any(|entry| {
        path_in_root(&entry.path, &repository_path)
            && !matches!(entry.entry_type.as_str(), "blob" | "tree")
    }) {
        return Err(CommandError::new(
            ErrorCode::UnsupportedFormat,
            "Skill 不支持 Git 子模块或未知目录项",
        ));
    }
    let selected = tree
        .tree
        .iter()
        .filter(|entry| path_in_root(&entry.path, &repository_path))
        .filter(|entry| entry.entry_type == "blob")
        .collect::<Vec<_>>();
    if selected.is_empty() || selected.len() > MAX_SKILL_FILES {
        return Err(CommandError::new(
            ErrorCode::UnsupportedFormat,
            "GitHub 仓库中的 Skill 文件数量无效",
        ));
    }
    let file_count = selected.len() as u64;
    let mut path_set = std::collections::HashSet::new();
    let mut declared_bytes = 0_u64;
    // 先核对全部所选对象，非法清单不触发逐文件下载。
    for entry in &selected {
        validate_tree_path(&entry.path)?;
        let size = entry.size.ok_or_else(|| {
            CommandError::new(ErrorCode::UnsupportedFormat, "GitHub 文件缺少大小")
        })?;
        if !matches!(entry.mode.as_str(), "100644" | "100755")
            || !is_git_object_id(&entry.sha)
            || !path_set.insert(&entry.path)
        {
            return Err(CommandError::new(
                ErrorCode::UnsupportedFormat,
                "GitHub 文件对象、模式或路径无效",
            ));
        }
        declared_bytes = declared_bytes.saturating_add(size);
        if size > MAX_RESPONSE_BYTES as u64 || declared_bytes > MAX_SKILL_TOTAL_BYTES as u64 {
            return Err(CommandError::new(
                ErrorCode::BodyTooLarge,
                "GitHub Skill 文件或总大小超过安全限制",
            ));
        }
    }
    checkpoint(0, file_count)?;
    let mut total_bytes = 0_usize;
    let mut file_list = Vec::with_capacity(selected.len());
    let mut executable_path_list = Vec::new();
    for (index, entry) in selected.into_iter().enumerate() {
        checkpoint(index as u64, file_count)?;
        let relative_path = strip_root(&entry.path, &repository_path)?;
        if relative_path.is_empty() {
            return Err(CommandError::new(
                ErrorCode::UnsupportedFormat,
                "Skill 文件路径无效",
            ));
        }
        let blob_url = github_blob_url(api_root, &owner, &repository, &entry.sha)?;
        let response = await_github_response(
            client
                .get(blob_url)
                .header(header::ACCEPT, "application/vnd.github.raw+json")
                .header(header::USER_AGENT, "Agent-Dock/0.1")
                .header("X-GitHub-Api-Version", "2022-11-28"),
            || checkpoint(index as u64, file_count),
        )
        .await?;
        if !response.status().is_success() {
            return Err(CommandError::new(
                ErrorCode::UpstreamRejected,
                "GitHub Skill 文件下载失败",
            ));
        }
        let bytes = read_response(response, || checkpoint(index as u64, file_count)).await?;
        if entry.size.is_some_and(|size| size != bytes.len() as u64) {
            return Err(CommandError::new(
                ErrorCode::ExternalModified,
                "GitHub Skill 文件大小在下载期间发生变化",
            ));
        }
        total_bytes = total_bytes.saturating_add(bytes.len());
        if total_bytes > MAX_SKILL_TOTAL_BYTES {
            return Err(CommandError::new(
                ErrorCode::BodyTooLarge,
                "Skill 总大小超过 64 MiB",
            ));
        }
        if entry.mode == "100755" {
            executable_path_list.push(relative_path.clone());
        }
        file_list.push((relative_path, bytes));
        checkpoint(index as u64 + 1, file_count)?;
    }
    file_list.sort_by(|left, right| left.0.cmp(&right.0));
    Ok(DownloadedSkill {
        repository_path,
        installed_version: tree.sha,
        content_hash: skill_manifest_hash(&file_list, request.skill_id),
        file_count: u32::try_from(file_list.len()).unwrap_or(u32::MAX),
        file_list,
        executable_path_list,
    })
}

fn github_directory_client() -> Result<reqwest::Client, CommandError> {
    reqwest::Client::builder()
        .no_proxy()
        .retry(reqwest::retry::never())
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|_| CommandError::internal("无法初始化 GitHub 目录检查"))
}

async fn resolve_source_from_api(
    request: &SkillSourceResolveRequest,
    client: &reqwest::Client,
    api_root: &Url,
) -> Result<SkillSourceResolveView, CommandError> {
    request.validate()?;
    let part_list = request.candidate_id.split('/').collect::<Vec<_>>();
    let repository_name = format!("{}/{}", part_list[0], part_list[1]);
    let repository_url = format!("https://github.com/{repository_name}");
    let mut metadata_url = api_root.clone();
    metadata_url
        .path_segments_mut()
        .map_err(|_| CommandError::internal("GitHub API 地址无效"))?
        .pop_if_empty()
        .push("repos")
        .push(part_list[0])
        .push(part_list[1]);
    let response = await_github_response(
        client
            .get(metadata_url)
            .header(header::ACCEPT, "application/vnd.github+json")
            .header(header::USER_AGENT, "Agent-Dock/0.1")
            .header("X-GitHub-Api-Version", "2022-11-28"),
        || Ok(()),
    )
    .await?;
    if !response.status().is_success() {
        return Err(CommandError::new(
            ErrorCode::UpstreamRejected,
            "GitHub 来源不可读取、已迁移或受到限流",
        ));
    }
    let metadata: GithubSourceRepository = serde_json::from_value(
        serde_json::from_slice::<StrictJSON>(&read_response(response, || Ok(())).await?)
            .map_err(|_| {
                CommandError::new(ErrorCode::UnsupportedFormat, "GitHub 来源不是严格 JSON")
            })?
            .0,
    )
    .map_err(|_| CommandError::new(ErrorCode::UnsupportedFormat, "GitHub 来源元数据无效"))?;
    if metadata.id == 0
        || metadata.full_name != repository_name
        || metadata.html_url != repository_url
        || metadata.private
        || metadata.disabled
    {
        return Err(CommandError::new(
            ErrorCode::UnsupportedFormat,
            "GitHub 来源归属、地址或公开状态不符合审查要求",
        ));
    }
    let selection = SkillGithubDirectoriesRequest {
        operation_id: request.operation_id,
        repository_url,
        branch: metadata.default_branch,
    };
    selection.validate()?;
    let directories = discover_directories_from_api(&selection, client, api_root).await?;
    Ok(SkillSourceResolveView {
        candidate_id: request.candidate_id.clone(),
        directories,
    })
}

async fn read_github_tree(
    client: &reqwest::Client,
    api_root: &Url,
    owner: &str,
    repository: &str,
    reference: &str,
    mut checkpoint: impl FnMut(u64, u64) -> Result<(), CommandError>,
) -> Result<GitTreeResponse, CommandError> {
    let tree_url = github_tree_url(api_root, owner, repository, reference)?;
    let response = await_github_response(
        client
            .get(tree_url)
            .header(header::ACCEPT, "application/vnd.github+json")
            .header(header::USER_AGENT, "Agent-Dock/0.1")
            .header("X-GitHub-Api-Version", "2022-11-28"),
        || checkpoint(0, 0),
    )
    .await?;
    if response.status() == StatusCode::FORBIDDEN
        || response.status() == StatusCode::TOO_MANY_REQUESTS
    {
        return Err(CommandError::new(
            ErrorCode::UpstreamRejected,
            "GitHub Skill 下载受到限流，请稍后重试",
        ));
    }
    if !response.status().is_success() {
        return Err(CommandError::new(
            ErrorCode::UpstreamRejected,
            "GitHub 仓库读取失败",
        ));
    }
    let tree: GitTreeResponse = serde_json::from_value(
        serde_json::from_slice::<StrictJSON>(&read_response(response, || checkpoint(0, 0)).await?)
            .map_err(|_| {
                CommandError::new(ErrorCode::UnsupportedFormat, "GitHub 仓库目录不是严格 JSON")
            })?
            .0,
    )
    .map_err(|_| CommandError::new(ErrorCode::UnsupportedFormat, "GitHub 仓库目录格式无效"))?;
    if tree.truncated || tree.tree.len() > 100_000 {
        return Err(CommandError::new(
            ErrorCode::BodyTooLarge,
            "GitHub 仓库目录超过安全限制",
        ));
    }
    if !is_git_object_id(&tree.sha) {
        return Err(CommandError::new(
            ErrorCode::UnsupportedFormat,
            "GitHub 目录树对象标识无效",
        ));
    }
    Ok(tree)
}

async fn discover_directories_from_api(
    request: &SkillGithubDirectoriesRequest,
    client: &reqwest::Client,
    api_root: &Url,
) -> Result<SkillGithubDirectoriesView, CommandError> {
    let (owner, repository) = github_repository_parts(&request.repository_url)?;
    let tree = read_github_tree(
        client,
        api_root,
        &owner,
        &repository,
        &request.branch,
        |_, _| Ok(()),
    )
    .await?;
    let mut directory_list = Vec::new();
    let mut path_set = std::collections::HashSet::new();
    for entry in tree.tree {
        let directory = if entry.path == "SKILL.md" {
            ""
        } else if let Some(directory) = entry.path.strip_suffix("/SKILL.md") {
            directory
        } else {
            continue;
        };
        validate_tree_path(&entry.path)?;
        if directory.chars().count() > 512
            || entry.entry_type != "blob"
            || !matches!(entry.mode.as_str(), "100644" | "100755")
            || !is_git_object_id(&entry.sha)
            || !entry
                .size
                .is_some_and(|size| size > 0 && size <= MAX_RESPONSE_BYTES as u64)
            || !path_set.insert(directory.to_owned())
        {
            return Err(CommandError::new(
                ErrorCode::UnsupportedFormat,
                "GitHub Skill 目录候选不安全或重复",
            ));
        }
        directory_list.push(directory.to_owned());
        if directory_list.len() > 256 {
            return Err(CommandError::new(
                ErrorCode::BodyTooLarge,
                "GitHub Skill 目录超过 256 个，请使用更小的仓库",
            ));
        }
    }
    directory_list.sort();
    Ok(SkillGithubDirectoriesView {
        operation_id: request.operation_id,
        repository_url: request.repository_url.clone(),
        branch: request.branch.clone(),
        tree_sha: tree.sha,
        directory_list,
    })
}

fn skill_manifest_hash(file_list: &[(String, Vec<u8>)], skill_id: uuid::Uuid) -> String {
    // 与实体扫描采用相同的 skills 根目录相对路径，避免发布前必然出现哈希误报。
    let manifest = file_list
        .iter()
        .map(|(path, bytes)| {
            format!(
                "{skill_id}/{path}\0{}\0{}\n",
                bytes.len(),
                sha256_bytes(bytes)
            )
        })
        .collect::<String>();
    sha256_bytes(manifest.as_bytes())
}

async fn await_github_response(
    request: reqwest::RequestBuilder,
    mut checkpoint: impl FnMut() -> Result<(), CommandError>,
) -> Result<reqwest::Response, CommandError> {
    checkpoint()?;
    let response = request.send();
    tokio::pin!(response);
    loop {
        tokio::select! {
            value = &mut response => { checkpoint()?; return value.map_err(|error| upstream_error(error.is_timeout())); }
            _ = tokio::time::sleep(Duration::from_millis(200)) => checkpoint()?,
        }
    }
}

fn is_git_object_id(value: &str) -> bool {
    value.len() == 40
        && value
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

async fn read_response(
    response: reqwest::Response,
    mut checkpoint: impl FnMut() -> Result<(), CommandError>,
) -> Result<Vec<u8>, CommandError> {
    checkpoint()?;
    if response
        .content_length()
        .is_some_and(|size| size > MAX_RESPONSE_BYTES as u64)
    {
        return Err(CommandError::new(
            ErrorCode::BodyTooLarge,
            "GitHub 响应超过安全大小",
        ));
    }
    let mut stream = response.bytes_stream();
    let mut byte_array = Vec::new();
    loop {
        let chunk = tokio::select! {
            value = stream.next() => value,
            _ = tokio::time::sleep(Duration::from_millis(200)) => { checkpoint()?; continue; }
        };
        checkpoint()?;
        let Some(chunk) = chunk else {
            break;
        };
        let chunk = chunk.map_err(|error| upstream_error(error.is_timeout()))?;
        if byte_array.len().saturating_add(chunk.len()) > MAX_RESPONSE_BYTES {
            return Err(CommandError::new(
                ErrorCode::BodyTooLarge,
                "GitHub 响应超过安全大小",
            ));
        }
        byte_array.extend_from_slice(&chunk);
    }
    Ok(byte_array)
}

fn github_tree_url(
    api_root: &Url,
    owner: &str,
    repository: &str,
    branch: &str,
) -> Result<Url, CommandError> {
    let mut url = api_root.clone();
    {
        let mut segments = url
            .path_segments_mut()
            .map_err(|_| CommandError::internal("GitHub 地址初始化失败"))?;
        segments
            .pop_if_empty()
            .push("repos")
            .push(owner)
            .push(repository)
            .push("git")
            .push("trees")
            .push(branch);
    }
    url.query_pairs_mut().append_pair("recursive", "1");
    Ok(url)
}

fn github_blob_url(
    api_root: &Url,
    owner: &str,
    repository: &str,
    object_id: &str,
) -> Result<Url, CommandError> {
    if !is_git_object_id(object_id) {
        return Err(CommandError::new(
            ErrorCode::UnsupportedFormat,
            "GitHub 文件对象标识无效",
        ));
    }
    let mut url = api_root.clone();
    {
        let mut segments = url
            .path_segments_mut()
            .map_err(|_| CommandError::internal("GitHub 地址初始化失败"))?;
        segments
            .pop_if_empty()
            .push("repos")
            .push(owner)
            .push(repository)
            .push("git")
            .push("blobs")
            .push(object_id);
    }
    Ok(url)
}

fn select_repository_path(
    entry_list: &[GitTreeEntry],
    requested: Option<&str>,
) -> Result<String, CommandError> {
    if let Some(path) = requested {
        if !entry_list.iter().any(|entry| {
            entry.path == format!("{path}/SKILL.md")
                || (path.is_empty() && entry.path == "SKILL.md")
        }) {
            return Err(CommandError::new(
                ErrorCode::UnsupportedFormat,
                "指定目录缺少 SKILL.md",
            ));
        }
        return Ok(path.to_owned());
    }
    if entry_list.iter().any(|entry| entry.path == "SKILL.md") {
        return Ok(String::new());
    }
    let mut candidate_list = entry_list
        .iter()
        .filter_map(|entry| entry.path.strip_suffix("/SKILL.md").map(str::to_owned))
        .collect::<Vec<_>>();
    candidate_list.sort();
    candidate_list.dedup();
    match candidate_list.as_slice() {
        [path] => Ok(path.clone()),
        [] => Err(CommandError::new(
            ErrorCode::UnsupportedFormat,
            "仓库中没有 SKILL.md",
        )),
        _ => Err(CommandError::new(
            ErrorCode::UnsupportedFormat,
            "仓库包含多个 Skill，请指定目录",
        )),
    }
}

fn path_in_root(path: &str, root: &str) -> bool {
    root.is_empty() || path == root || path.starts_with(&format!("{root}/"))
}

fn strip_root(path: &str, root: &str) -> Result<String, CommandError> {
    let value = if root.is_empty() {
        path
    } else {
        path.strip_prefix(&format!("{root}/")).unwrap_or("")
    };
    validate_relative_path(value)?;
    Ok(value.to_owned())
}

fn validate_tree_path(path: &str) -> Result<(), CommandError> {
    validate_relative_path(path)
}

pub(crate) fn validate_relative_path(path: &str) -> Result<(), CommandError> {
    if path.is_empty()
        || path.starts_with('/')
        || path.contains('\\')
        || path.contains(':')
        || path.chars().any(char::is_control)
        || path
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..")
    {
        return Err(CommandError::new(
            ErrorCode::PathConflict,
            "Skill 文件路径越界或无效",
        ));
    }
    Ok(())
}

fn stage_skill_files(
    root: &Path,
    skill_path: &Path,
    file_list: &[(String, Vec<u8>)],
    executable_path_list: &[String],
    mut checkpoint: impl FnMut(usize, usize) -> Result<(), CommandError>,
) -> Result<(), CommandError> {
    if root.symlink_metadata().is_ok() {
        return Err(CommandError::new(
            ErrorCode::PathConflict,
            "Skill 暂存目录已存在",
        ));
    }
    fs::create_dir(root)
        .map_err(|_| CommandError::new(ErrorCode::PermissionDenied, "无法创建 Skill 暂存目录"))?;
    let staged = (|| {
        fs::create_dir(skill_path).map_err(|_| {
            CommandError::new(ErrorCode::PermissionDenied, "无法创建 Skill 实体暂存目录")
        })?;
        let mut directory_set = std::collections::BTreeSet::new();
        for (index, (relative_path, bytes)) in file_list.iter().enumerate() {
            checkpoint(index, file_list.len())?;
            validate_relative_path(relative_path)?;
            let target = skill_path.join(relative_path);
            let parent = target
                .parent()
                .ok_or_else(|| CommandError::invalid("Skill 文件父目录无效"))?;
            fs::create_dir_all(parent).map_err(|_| {
                CommandError::new(ErrorCode::PermissionDenied, "无法创建 Skill 文件目录")
            })?;
            let mut directory = parent;
            while directory.starts_with(skill_path) {
                directory_set.insert(directory.to_path_buf());
                let Some(ancestor) = directory.parent() else {
                    break;
                };
                directory = ancestor;
            }
            filesystem::write_private_file(&target, bytes)?;
            if executable_path_list
                .iter()
                .any(|path| path == relative_path)
            {
                filesystem::mark_executable(&target)?;
            }
        }
        for directory in directory_set.iter().rev() {
            filesystem::sync_directory(directory)?;
        }
        filesystem::sync_directory(root)?;
        checkpoint(file_list.len(), file_list.len())?;
        Ok(())
    })();
    if staged.is_err() {
        let _ = cleanup_stage(root);
    }
    staged
}

fn record_staging_failure(
    database: &Database,
    operation_id: uuid::Uuid,
    stage_root: &Path,
    error: &CommandError,
    issue_code: &str,
) -> Result<(), CommandError> {
    if !matches!(stage_root.symlink_metadata(), Err(error) if error.kind() == std::io::ErrorKind::NotFound)
    {
        database.mark_skill_install_recovery(operation_id, error)
    } else {
        database.fail_skill_install_with_issue(operation_id, error, issue_code)
    }
}

fn cleanup_stage(root: &Path) -> Result<(), CommandError> {
    match root.symlink_metadata() {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(CommandError::new(
            ErrorCode::PermissionDenied,
            "无法核实 Skill 暂存目录",
        )),
        Ok(metadata) if metadata.file_type().is_symlink() => Err(CommandError::new(
            ErrorCode::PathConflict,
            "Skill 暂存目录不能是符号链接",
        )),
        Ok(_) => fs::remove_dir_all(root)
            .map_err(|_| CommandError::new(ErrorCode::PermissionDenied, "无法清理 Skill 暂存目录")),
    }
}

fn replace_skill_directory(
    stage_skill: &Path,
    target_path: &Path,
    operation_id: uuid::Uuid,
) -> Result<PathBuf, CommandError> {
    let target_metadata = fs::symlink_metadata(target_path)
        .map_err(|_| CommandError::new(ErrorCode::NotFound, "待更新 Skill 目录不存在"))?;
    if target_metadata.file_type().is_symlink() || !target_metadata.is_dir() {
        return Err(CommandError::new(
            ErrorCode::PathConflict,
            "待更新 Skill 目录无效",
        ));
    }
    let parent = target_path
        .parent()
        .ok_or_else(|| CommandError::invalid("Skill 目标目录无效"))?;
    let skill_id = target_path
        .file_name()
        .and_then(|value| value.to_str())
        .ok_or_else(|| CommandError::invalid("Skill 目标 ID 无效"))?;
    let backup_path = parent.join(format!(".agent-dock-backup-{operation_id}-{skill_id}"));
    if backup_path.symlink_metadata().is_ok() {
        return Err(CommandError::new(
            ErrorCode::PathConflict,
            "Skill 更新恢复目录已存在",
        ));
    }
    fs::rename(target_path, &backup_path)
        .map_err(|_| CommandError::new(ErrorCode::PermissionDenied, "无法保留 Skill 更新前版本"))?;
    if let Err(error) = fs::rename(stage_skill, target_path) {
        let _ = fs::rename(&backup_path, target_path);
        return Err(CommandError::new(
            if error.kind() == std::io::ErrorKind::AlreadyExists {
                ErrorCode::ExternalModified
            } else {
                ErrorCode::PermissionDenied
            },
            "无法发布 Skill 更新目录",
        ));
    }
    filesystem::sync_directory(parent)?;
    Ok(backup_path)
}

pub(crate) fn cleanup_skill_update_backup(
    paths: &AppPaths,
    operation_id: uuid::Uuid,
    skill_id: uuid::Uuid,
    old_content_hash: &str,
) -> Result<(), CommandError> {
    let backup_path = paths
        .skills_dir
        .join(format!(".agent-dock-backup-{operation_id}-{skill_id}"));
    let metadata = match fs::symlink_metadata(&backup_path) {
        Ok(value) => value,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(_) => {
            return Err(CommandError::new(
                ErrorCode::PermissionDenied,
                "无法核实 Skill 旧版本备份",
            ));
        }
    };
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(CommandError::new(
            ErrorCode::PathConflict,
            "Skill 旧版本备份不是受控目录",
        ));
    }
    let backup_hash = skill_directory_hash(&paths.skills_dir, &backup_path, skill_id)?;
    if backup_hash.as_deref() != Some(old_content_hash) {
        return Err(CommandError::new(
            ErrorCode::ExternalModified,
            "Skill 旧版本备份内容已变化，保留现场",
        ));
    }
    fs::remove_dir_all(&backup_path).map_err(|_| {
        CommandError::new(
            ErrorCode::PermissionDenied,
            "无法清理 Skill 旧版本备份，保留现场",
        )
    })?;
    filesystem::sync_directory(&paths.skills_dir)
}

fn error_code_name(error: &CommandError) -> String {
    serde_json::to_value(&error.code)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_else(|| "internal".into())
}

fn upstream_error(timeout: bool) -> CommandError {
    CommandError::new(
        if timeout {
            ErrorCode::UpstreamTimeout
        } else {
            ErrorCode::UpstreamUnavailable
        },
        "GitHub Skill 下载暂时不可用",
    )
}

#[cfg(test)]
mod github_download_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::application::skill_search_service::github_repository_parts;
    use crate::{
        domain::skill::{SkillUpdateAction, SkillUpdateTarget},
        platform::AppPaths,
        repository::Database,
    };
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    use uuid::Uuid;

    fn entry(path: &str, entry_type: &str) -> GitTreeEntry {
        GitTreeEntry {
            sha: "a".repeat(40),
            path: path.into(),
            mode: "100644".into(),
            entry_type: entry_type.into(),
            size: Some(12),
        }
    }

    #[test]
    fn github_repository_url_is_strictly_scoped() {
        assert_eq!(
            github_repository_parts("https://github.com/example/skill").unwrap(),
            ("example".into(), "skill".into())
        );
        for value in [
            "https://github.com/example/skill?token=x",
            "https://user:secret@github.com/example/skill",
            "https://github.com/example/skill/tree/main",
            "https://evil.example/example/skill",
        ] {
            assert!(github_repository_parts(value).is_err());
        }
    }

    #[test]
    fn repository_path_requires_one_skill_root() {
        assert_eq!(
            select_repository_path(&[entry("SKILL.md", "blob")], None).unwrap(),
            ""
        );
        assert_eq!(
            select_repository_path(
                &[
                    entry("skills/demo/SKILL.md", "blob"),
                    entry("skills/demo/a.txt", "blob")
                ],
                None,
            )
            .unwrap(),
            "skills/demo"
        );
        assert!(
            select_repository_path(
                &[entry("one/SKILL.md", "blob"), entry("two/SKILL.md", "blob")],
                None,
            )
            .is_err()
        );
        assert!(select_repository_path(&[entry("one/SKILL.md", "blob")], Some("two")).is_err());
    }

    #[test]
    fn staging_validates_skill_manifest_before_publish() {
        let skill_id = Uuid::new_v4();
        let root = std::env::temp_dir().join(format!("agent-dock-skill-stage-{}", Uuid::new_v4()));
        let skill_path = root.join(skill_id.to_string());
        stage_skill_files(
            &root,
            &skill_path,
            &[
                ("SKILL.md".into(), b"# Demo\n\nbody".to_vec()),
                ("src/main.txt".into(), b"ok".to_vec()),
            ],
            &["src/main.txt".into()],
            |_, _| Ok(()),
        )
        .unwrap();
        #[cfg(unix)]
        assert_eq!(
            fs::metadata(skill_path.join("src/main.txt"))
                .unwrap()
                .permissions()
                .mode()
                & 0o111,
            0o111
        );
        let scanned = scan_skill_directory(&root, &skill_path, skill_id).unwrap();
        assert_eq!(scanned.name, "Demo");
        assert_eq!(scanned.install_path, format!("skills/{skill_id}"));
        cleanup_stage(&root).unwrap();
        assert!(!root.exists());
    }

    #[test]
    fn relative_skill_paths_reject_traversal_and_links() {
        for path in [
            "../SKILL.md",
            "/SKILL.md",
            "a\\b",
            "a//b",
            "a/./b",
            "C:/escape",
            "C:escape",
            "file:stream",
        ] {
            assert!(validate_relative_path(path).is_err());
        }
    }

    #[test]
    fn update_directory_swap_keeps_previous_version_until_cleanup() {
        let skill_id = Uuid::new_v4();
        let root = std::env::temp_dir().join(format!("agent-dock-skill-update-{}", Uuid::new_v4()));
        let paths = AppPaths::from_root(root).unwrap();
        let target = paths.skills_dir.join(skill_id.to_string());
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("SKILL.md"), b"# Old").unwrap();
        let old_scan = scan_skill_directory(&paths.skills_dir, &target, skill_id).unwrap();
        let stage_root = paths.skills_dir.join("stage");
        let stage = stage_root.join(skill_id.to_string());
        stage_skill_files(
            &stage_root,
            &stage,
            &[("SKILL.md".into(), b"# New".to_vec())],
            &[],
            |_, _| Ok(()),
        )
        .unwrap();
        let operation_id = Uuid::new_v4();
        let backup = replace_skill_directory(&stage, &target, operation_id).unwrap();
        assert_eq!(
            fs::read_to_string(target.join("SKILL.md")).unwrap(),
            "# New"
        );
        assert_eq!(
            fs::read_to_string(backup.join("SKILL.md")).unwrap(),
            "# Old"
        );
        fs::write(backup.join("SKILL.md"), b"# Tampered").unwrap();
        assert!(
            cleanup_skill_update_backup(&paths, operation_id, skill_id, &old_scan.content_hash)
                .is_err()
        );
        assert!(backup.exists());
        fs::write(backup.join("SKILL.md"), b"# Old").unwrap();
        cleanup_skill_update_backup(&paths, operation_id, skill_id, &old_scan.content_hash)
            .expect("清理已核验的旧版本备份");
        assert!(!backup.exists());
        cleanup_stage(&stage_root).unwrap();
        fs::remove_dir_all(paths.executable_dir).unwrap();
    }

    #[test]
    fn batch_update_recovers_published_directory_after_database_restart() {
        let root = std::env::temp_dir().join(format!(
            "agent-dock-skill-update-recovery-{}",
            Uuid::new_v4()
        ));
        let paths = AppPaths::from_root(root.clone()).expect("准备固定目录");
        let database = Database::open(&paths).expect("打开隔离数据库");
        let skill_id = Uuid::new_v4();
        let operation_id = Uuid::new_v4();
        let target_path = paths.skills_dir.join(skill_id.to_string());
        fs::create_dir_all(&target_path).expect("创建旧 Skill 目录");
        fs::write(target_path.join("SKILL.md"), "# Old version\n").expect("写入旧 Skill");
        let old_scan =
            scan_skill_directory(&paths.skills_dir, &target_path, skill_id).expect("扫描旧 Skill");
        let repository_id = Uuid::new_v4();
        database.transaction(|transaction| {
            transaction.execute("INSERT INTO skill_repos(id,repository_url,branch,created_at,updated_at) VALUES(?1,'https://github.com/example/skill','main',1,1)", [repository_id.to_string()])?;
            transaction.execute("INSERT INTO skills(id,name,repository_id,repository_path,source_url,installed_version,install_path,content_hash,enabled,revision,created_at,updated_at) VALUES(?1,'Old version',?2,'','https://github.com/example/skill','old','skills/'||?1,?3,1,0,1,1)", rusqlite::params![skill_id.to_string(), repository_id.to_string(), old_scan.content_hash])?;
            Ok(())
        }).expect("登记已有 Skill");
        let request = SkillUpdateRequest {
            operation_id,
            action: SkillUpdateAction::Apply,
            target_list: vec![SkillUpdateTarget {
                skill_id,
                expected_revision: 0,
            }],
            confirm: true,
        };
        let request_hash = repository::skill_request_hash(&request).expect("计算请求哈希");
        database
            .begin_skill_update(&request, &request_hash)
            .expect("登记批量更新");

        let stage_root = paths
            .skills_dir
            .join(format!(".agent-dock-update-{operation_id}-{skill_id}"));
        let stage_path = stage_root.join(skill_id.to_string());
        stage_skill_files(
            &stage_root,
            &stage_path,
            &[("SKILL.md".into(), b"# New version\n".to_vec())],
            &[],
            |_, _| Ok(()),
        )
        .expect("准备新版本暂存");
        let new_scan =
            scan_skill_directory(&stage_root, &stage_path, skill_id).expect("扫描新版本");
        let update_plan = SkillDirectoryUpdatePlan {
            version: 1,
            skill_id,
            old_content_hash: old_scan.content_hash,
            latest_version: "new".into(),
            repository_path: "".into(),
            new_name: new_scan.name.clone(),
            new_install_path: new_scan.install_path.clone(),
            new_content_hash: new_scan.content_hash.clone(),
            phase: "staged".into(),
        };
        database
            .checkpoint_skill_update_plan(
                operation_id,
                &serde_json::to_value(&update_plan).expect("编码更新计划"),
            )
            .expect("持久化发布计划");
        replace_skill_directory(&stage_path, &target_path, operation_id)
            .expect("发布新目录并保留旧目录");
        drop(database);

        let database = Database::open(&paths).expect("重启并分类批量更新");
        let pending = database
            .list_skill_update_recoveries()
            .expect("查询待恢复批量更新");
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].operation_id, operation_id);
        database
            .begin_skill_update(&request, &request_hash)
            .expect("沿用原操作恢复");
        let source = database
            .read_skill_update_sources(&request.target_list)
            .expect("读取原 Skill 来源")
            .remove(0);
        let recovered =
            finish_skill_update_plan(&database, &paths, operation_id, &source, 0, &update_plan)
                .expect("补交已发布目录的数据库记录");
        assert_eq!(recovered.status, "updated");
        let (revision, content_hash, version): (i64, String, String) = database
            .connection
            .lock()
            .unwrap()
            .query_row(
                "SELECT revision,content_hash,installed_version FROM skills WHERE id=?1",
                [skill_id.to_string()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .expect("读取已恢复元数据");
        assert_eq!(revision, 1);
        assert_eq!(content_hash, new_scan.content_hash);
        assert_eq!(version, "new");
        assert!(
            paths
                .skills_dir
                .join(format!(".agent-dock-backup-{operation_id}-{skill_id}"))
                .is_dir()
        );
        drop(database);
        fs::remove_dir_all(root).expect("清理隔离目录");
    }

    #[test]
    fn staging_cancellation_cleans_created_files_and_preserves_existing_stage() {
        let skill_id = Uuid::new_v4();
        let root = std::env::temp_dir().join(format!("agent-dock-skill-cancel-{}", Uuid::new_v4()));
        let skill_path = root.join(skill_id.to_string());
        let file_list = vec![
            ("SKILL.md".into(), b"# Cancel".to_vec()),
            ("a.txt".into(), b"x".to_vec()),
        ];
        let error = stage_skill_files(&root, &skill_path, &file_list, &[], |index, _| {
            if index == 1 {
                return Err(CommandError::new(ErrorCode::Cancelled, "取消暂存"));
            }
            Ok(())
        })
        .unwrap_err();
        assert!(matches!(error.code, ErrorCode::Cancelled));
        assert!(!root.exists());
        fs::create_dir(&root).unwrap();
        fs::write(root.join("existing.txt"), b"keep").unwrap();
        assert!(stage_skill_files(&root, &skill_path, &file_list, &[], |_, _| Ok(())).is_err());
        assert_eq!(fs::read(root.join("existing.txt")).unwrap(), b"keep");
        fs::remove_dir_all(root).unwrap();
    }
}
