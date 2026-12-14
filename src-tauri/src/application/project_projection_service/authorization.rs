use super::*;
use crate::{
    application::{cli_service::CliToolResolution, provider_switch_service::ProviderSwitchService},
    domain::project::ProjectSnapshot,
    platform::{AppPaths, tool_paths},
};
use rusqlite::Transaction;

pub(super) struct ProjectPublicationAuthorization {
    pub(super) tool_list: Vec<(ToolContract, CliToolResolution)>,
    #[cfg(test)]
    pub(super) isolated_file_list: Option<Vec<ProjectPublicationFile>>,
}

impl ProjectPublicationAuthorization {
    pub(super) fn for_tools(
        database: &Database,
        paths: &AppPaths,
        tool_id_list: &[ToolId],
    ) -> Result<Self, CommandError> {
        let mut tool_list = Vec::new();
        for tool_id in tool_id_list {
            if tool_list
                .iter()
                .any(|(contract, _): &(ToolContract, CliToolResolution)| {
                    &contract.tool_id == tool_id
                })
            {
                continue;
            }
            let (contract, _, cli) =
                ProviderSwitchService::production_contract(database, paths, tool_id)?;
            tool_list.push((contract, cli));
        }
        Ok(Self {
            tool_list,
            #[cfg(test)]
            isolated_file_list: None,
        })
    }

    /// 从同一份CLI授权构造完整逻辑目标集；共享config/MCP/伴随文件只读取一次。
    pub(super) fn targets(
        &self,
        database: &Database,
        paths: &AppPaths,
        snapshot: &ProjectSnapshot,
        preparation: &ProjectPreparation<'_>,
    ) -> Result<Vec<ProjectProjectionPathInput>, CommandError> {
        preparation.check()?;
        #[cfg(test)]
        if let Some(file_list) = &self.isolated_file_list {
            return Ok(file_list
                .iter()
                .map(|file| ProjectProjectionPathInput {
                    tool_id: file.tool_id.clone(),
                    path_id: file.path_id.clone(),
                    file_path: file.file_path.clone(),
                    expected_hash: None,
                    contract_version: file.contract_version,
                    observed_version: file.observed_version.clone(),
                    cli_revision: file.cli_revision,
                })
                .collect());
        }
        let mut target_list = Vec::new();
        for (contract, cli) in &self.tool_list {
            preparation.check()?;
            let main = contract
                .paths
                .iter()
                .filter(|path| path.platform == tool_paths::current_platform())
                .min_by_key(|path| path.priority)
                .ok_or_else(|| unsupported("项目主配置没有当前平台路径"))?;
            let mcp = contract
                .mcp_user_projection
                .as_ref()
                .filter(|profile| {
                    profile.platform == tool_paths::current_platform()
                        && contract.capabilities.mcp == CapabilityState::Verified
                })
                .ok_or_else(|| unsupported("项目MCP路径尚未核实"))?;
            let prompt = contract
                .prompt_user_projection
                .as_ref()
                .filter(|profile| {
                    profile.platform == tool_paths::current_platform()
                        && contract.capabilities.prompt == CapabilityState::Verified
                })
                .ok_or_else(|| unsupported("项目Prompt路径尚未核实"))?;
            let mut path_list = vec![
                (
                    format!("{}.config", contract.tool_id.as_str()),
                    &main.path_template,
                ),
                (mcp.path_id.clone(), &mcp.path_template),
                (
                    format!("{}.prompt_user", contract.tool_id.as_str()),
                    &prompt.path_template,
                ),
            ];
            if let Some(companion) = &contract.direct_companion {
                path_list.push((companion.path_id.clone(), &companion.path_template));
            }
            for (path_id, template) in path_list {
                let path = tool_paths::resolve(&contract.tool_id, template)?;
                if path_id.ends_with(".prompt_user") {
                    tool_paths::verify_prompt_target(&contract.tool_id, &path)?;
                }
                let file_path = lock::normalize_target_path(&path)?;
                if let Some(existing) =
                    target_list
                        .iter()
                        .find(|entry: &&ProjectProjectionPathInput| {
                            entry.tool_id == contract.tool_id && entry.path_id == path_id
                        })
                {
                    if existing.file_path != file_path {
                        return Err(conflict("项目同一逻辑文件指向不同物理路径"));
                    }
                    continue;
                }
                target_list.push(ProjectProjectionPathInput {
                    tool_id: contract.tool_id.clone(),
                    path_id,
                    file_path,
                    expected_hash: None,
                    contract_version: contract.contract_version,
                    observed_version: cli.version.clone(),
                    cli_revision: cli.managed_revision,
                });
            }
            let tool_snapshot = snapshot
                .tool_list
                .iter()
                .find(|item| item.tool_id == contract.tool_id)
                .ok_or_else(|| conflict("项目工具快照缺失"))?;
            let skill_list: Vec<_> = tool_snapshot
                .resource_snapshot_list
                .iter()
                .filter(|resource| resource.resource_kind == ProjectResourceKind::Skill)
                .collect();
            if !skill_list.is_empty() {
                if contract.capabilities.skills != CapabilityState::Verified {
                    return Err(unsupported("项目 Skills 原生能力尚未核实"));
                }
                let profile = contract
                    .skills_user_projection
                    .as_ref()
                    .filter(|profile| profile.platform == tool_paths::current_platform())
                    .ok_or_else(|| unsupported("项目 Skills 原生路径尚未核实"))?;
                let skills_root = tool_paths::resolve(&contract.tool_id, &profile.path_template)?;
                let parent = skills_root
                    .parent()
                    .ok_or_else(|| unsupported("项目 Skills 根路径无效"))?;
                for resource in skill_list {
                    preparation.check()?;
                    let expected_target = format!("skills/agent-dock-{}", resource.resource_id);
                    let target_path = resource
                        .target_path
                        .as_deref()
                        .filter(|path| *path == expected_target)
                        .ok_or_else(|| unsupported("项目 Skill 当前只支持固定目标目录"))?;
                    let root = parent.join(target_path);
                    let (file_list, _) =
                        crate::platform::native_skills::capture_with_checkpoint(&root, || {
                            preparation.check()
                        })?;
                    let target_missing = file_list.is_empty();
                    let (target_file_list, existing_path_set) = if resource.enabled {
                        // 固定源目录和工具目录都在授权阶段读取。目标已有时保留目标清单，
                        // 让组合阶段能够安全识别归属文件的删除。
                        let skill = database.skill(resource.resource_id)?;
                        let source_hash = skill
                            .content_hash
                            .as_deref()
                            .ok_or_else(|| conflict("项目 Skill 尚未完成源文件扫描"))?;
                        let captured = crate::platform::snapshot_resources::capture_skill(
                            paths,
                            resource.resource_id,
                            source_hash,
                            10_000,
                            64 * 1024 * 1024,
                            || preparation.check(),
                        )?;
                        let (source_file_list, _) = crate::platform::native_skills::source_contents(
                            resource.resource_id,
                            captured,
                        );
                        if source_file_list.is_empty() {
                            return Err(conflict("项目 Skill 源文件为空"));
                        }
                        merge_skill_file_list(file_list, source_file_list)?
                    } else {
                        // 目标目录被外部删空时，capture 无法再提供旧文件名；从已提交的
                        // 文件快照补回固定 Skill 根下的相对路径，组合阶段才能安全核对并
                        // 清理旧归属。只接受当前工具和固定目标根的快照路径。
                        let snapshot_path_list =
                            skill_snapshot_paths(database, &contract.tool_id, &root)?;
                        merge_skill_snapshot_file_list(file_list, snapshot_path_list)
                    };
                    for file in target_file_list {
                        preparation.check()?;
                        crate::domain::project::validate_skill_publication_path(
                            &file.relative_path,
                        )?;
                        let file_path =
                            lock::normalize_target_path(&root.join(&file.relative_path))?;
                        let relative_path = if cfg!(windows) {
                            file.relative_path.to_ascii_lowercase()
                        } else {
                            file.relative_path.clone()
                        };
                        target_list.push(ProjectProjectionPathInput {
                            tool_id: contract.tool_id.clone(),
                            path_id: format!(
                                "{}.skill.{}.{}",
                                contract.tool_id.as_str(),
                                resource.resource_id,
                                relative_path
                            ),
                            file_path,
                            expected_hash: if target_missing
                                || !existing_path_set.contains(&file.relative_path)
                            {
                                None
                            } else {
                                Some(file.sha256)
                            },
                            contract_version: contract.contract_version,
                            observed_version: cli.version.clone(),
                            cli_revision: cli.managed_revision,
                        });
                    }
                }
            }
        }
        target_list.sort_by(|left, right| left.file_path.cmp(&right.file_path));
        if target_list
            .windows(2)
            .any(|pair| pair[0].file_path == pair[1].file_path)
        {
            return Err(CommandError::new(
                ErrorCode::PathConflict,
                "项目不同逻辑文件不能共享物理目标",
            ));
        }
        preparation.check()?;
        Ok(target_list)
    }

    pub(super) fn resolve(
        database: &Database,
        paths: &AppPaths,
        file_list: &[ProjectPublicationFile],
    ) -> Result<Self, CommandError> {
        let tool_id_list: Vec<_> = file_list.iter().map(|file| file.tool_id.clone()).collect();
        // 同工具仅持有一份CLI授权，避免Codex选用锁自锁。
        let authorization = Self::for_tools(database, paths, &tool_id_list)?;
        authorization.verify(file_list, None)?;
        Ok(authorization)
    }

    pub(super) fn verify(
        &self,
        file_list: &[ProjectPublicationFile],
        transaction: Option<&Transaction<'_>>,
    ) -> Result<(), CommandError> {
        #[cfg(test)]
        if let Some(expected) = &self.isolated_file_list {
            if serde_json::to_value(expected).map_err(|_| conflict("隔离授权无法编码"))?
                != serde_json::to_value(file_list).map_err(|_| conflict("恢复文件无法编码"))?
            {
                return Err(conflict("隔离授权与冻结文件集不一致"));
            }
            return Ok(());
        }
        for file in file_list {
            let (contract, cli) = self
                .tool_list
                .iter()
                .find(|(contract, _)| contract.tool_id == file.tool_id)
                .ok_or_else(|| unsupported("项目恢复缺少工具生产授权"))?;
            contract.verify_observed_version(Some(&cli.version))?;
            cli.verify_revision(file.cli_revision)?;
            if contract.contract_version != file.contract_version
                || cli.version != file.observed_version
            {
                return Err(unsupported("项目恢复的CLI或契约身份与原操作不同"));
            }
            if let Some(transaction) = transaction {
                cli.verify_in_transaction(transaction)?;
            }
            let main = contract
                .paths
                .iter()
                .filter(|path| path.platform == tool_paths::current_platform())
                .min_by_key(|path| path.priority)
                .ok_or_else(|| unsupported("项目恢复主路径没有当前平台契约"))?;
            let mcp = contract
                .mcp_user_projection
                .as_ref()
                .filter(|profile| {
                    profile.platform == tool_paths::current_platform()
                        && contract.capabilities.mcp == CapabilityState::Verified
                })
                .ok_or_else(|| unsupported("项目恢复的MCP生产路径尚未核实"))?;
            let prompt = contract
                .prompt_user_projection
                .as_ref()
                .filter(|profile| {
                    profile.platform == tool_paths::current_platform()
                        && contract.capabilities.prompt == CapabilityState::Verified
                })
                .ok_or_else(|| unsupported("项目恢复的Prompt生产路径尚未核实"))?;
            let template = if file.path_id == format!("{}.config", file.tool_id.as_str()) {
                Some(&main.path_template)
            } else if file.path_id == format!("{}.prompt_user", file.tool_id.as_str()) {
                Some(&prompt.path_template)
            } else if file.path_id == mcp.path_id {
                Some(&mcp.path_template)
            } else if let Some(companion) = contract
                .direct_companion
                .as_ref()
                .filter(|profile| profile.path_id == file.path_id)
            {
                Some(&companion.path_template)
            } else {
                None
            };
            let target = if let Some(template) = template {
                tool_paths::resolve(&file.tool_id, template)?
            } else {
                skill_target(&file.tool_id, contract, &file.path_id)?
            };
            if lock::normalize_target_path(&target)? != file.file_path {
                return Err(CommandError::new(
                    ErrorCode::PathConflict,
                    "项目原目标不再是当前契约授权路径",
                ));
            }
            if file.path_id.ends_with(".prompt_user") {
                tool_paths::verify_prompt_target(&file.tool_id, &target)?;
            }
        }
        Ok(())
    }
}

fn skill_snapshot_paths(
    database: &Database,
    tool_id: &ToolId,
    root: &std::path::Path,
) -> Result<Vec<String>, CommandError> {
    let parent = root
        .parent()
        .ok_or_else(|| unsupported("项目 Skills 根路径无效"))?;
    let canonical_parent = parent
        .canonicalize()
        .map_err(|_| conflict("项目 Skills 根目录无法核验"))?;
    let canonical_root = canonical_parent.join(
        root.file_name()
            .ok_or_else(|| unsupported("项目 Skill 目标目录无效"))?,
    );
    let root_text = canonical_root
        .to_str()
        .ok_or_else(|| invalid("项目 Skill 目标路径编码无效"))?;
    #[cfg(windows)]
    let root_text = root_text.to_lowercase();
    #[cfg(not(windows))]
    let root_text = root_text.to_owned();
    let prefix = format!("{}{}", root_text, std::path::MAIN_SEPARATOR);
    let connection = database
        .connection
        .lock()
        .map_err(|_| CommandError::internal("数据库锁不可用"))?;
    let mut statement =
        connection.prepare("SELECT file_path FROM tool_snapshots WHERE tool_id=?1")?;
    let mut relative_path_list = Vec::new();
    let row_list = statement.query_map([tool_id.as_str()], |row| row.get::<_, String>(0))?;
    for row in row_list {
        let file_path = row?;
        #[cfg(windows)]
        let comparable = file_path.to_lowercase();
        #[cfg(not(windows))]
        let comparable = file_path.clone();
        let Some(relative_path) = comparable.strip_prefix(&prefix) else {
            continue;
        };
        #[cfg(windows)]
        let relative_path = relative_path.replace('\\', "/");
        #[cfg(not(windows))]
        let relative_path = relative_path.to_owned();
        if relative_path.is_empty() {
            continue;
        }
        crate::domain::portable_snapshot::validate_relative_path(&relative_path)?;
        if !relative_path_list.iter().any(|item| item == &relative_path) {
            relative_path_list.push(relative_path);
        }
    }
    relative_path_list.sort();
    Ok(relative_path_list)
}

fn merge_skill_snapshot_file_list(
    mut target_file_list: Vec<crate::domain::portable_snapshot::PortableSkillFile>,
    snapshot_path_list: Vec<String>,
) -> (
    Vec<crate::domain::portable_snapshot::PortableSkillFile>,
    std::collections::BTreeSet<String>,
) {
    let path_key = |path: &str| {
        if cfg!(windows) {
            path.to_ascii_lowercase()
        } else {
            path.to_owned()
        }
    };
    let mut path_set: std::collections::BTreeSet<_> = target_file_list
        .iter()
        .map(|file| file.relative_path.clone())
        .collect();
    let mut key_set: std::collections::BTreeSet<_> =
        path_set.iter().map(|path| path_key(path)).collect();
    for relative_path in snapshot_path_list {
        // 快照保存的是规范化身份，不能将真实SKILL.md再次补偿为skill.md；
        // 保留真实目标的名称与摘要，缺失文件仍沿旧合同补入删除计划。
        if key_set.insert(path_key(&relative_path)) {
            path_set.insert(relative_path.clone());
            target_file_list.push(crate::domain::portable_snapshot::PortableSkillFile {
                relative_path,
                size: 0,
                sha256: crate::platform::filesystem::sha256_bytes(&[]),
                is_executable: false,
            });
        }
    }
    target_file_list.sort_by(|left, right| left.relative_path.cmp(&right.relative_path));
    (target_file_list, path_set)
}

fn merge_skill_file_list(
    mut target_file_list: Vec<crate::domain::portable_snapshot::PortableSkillFile>,
    source_file_list: Vec<crate::domain::portable_snapshot::PortableSkillFile>,
) -> Result<
    (
        Vec<crate::domain::portable_snapshot::PortableSkillFile>,
        std::collections::BTreeSet<String>,
    ),
    CommandError,
> {
    let existing_path_set: std::collections::BTreeSet<_> = target_file_list
        .iter()
        .map(|file| file.relative_path.clone())
        .collect();
    let existing_key_set: std::collections::BTreeSet<_> = existing_path_set
        .iter()
        .map(|path| {
            if cfg!(windows) {
                path.to_ascii_lowercase()
            } else {
                path.to_owned()
            }
        })
        .collect();
    let mut folded_source_set = std::collections::BTreeSet::new();
    if source_file_list
        .iter()
        .any(|file| !folded_source_set.insert(file.relative_path.to_lowercase()))
    {
        return Err(CommandError::new(
            ErrorCode::PathConflict,
            "项目 Skill 源文件存在大小写冲突路径",
        ));
    }
    target_file_list.extend(source_file_list.into_iter().filter(|file| {
        // Windows 发布路径本来就会规范化为小写，不能把自己生成的
        // skill.md 与源 SKILL.md 当成两个目标；保留真实目标的摘要。
        let key = if cfg!(windows) {
            file.relative_path.to_ascii_lowercase()
        } else {
            file.relative_path.clone()
        };
        !existing_key_set.contains(&key)
    }));
    target_file_list.sort_by(|left, right| left.relative_path.cmp(&right.relative_path));
    let mut folded_path_set = std::collections::BTreeSet::new();
    if target_file_list
        .iter()
        .any(|file| !folded_path_set.insert(file.relative_path.to_lowercase()))
    {
        return Err(CommandError::new(
            ErrorCode::PathConflict,
            "项目 Skill 目标与源文件存在大小写冲突路径",
        ));
    }
    Ok((target_file_list, existing_path_set))
}

fn skill_target(
    tool_id: &ToolId,
    contract: &ToolContract,
    path_id: &str,
) -> Result<std::path::PathBuf, CommandError> {
    let prefix = format!("{}.skill.", tool_id.as_str());
    let rest = path_id
        .strip_prefix(&prefix)
        .ok_or_else(|| unsupported("项目恢复文件不属于当前生产契约"))?;
    let (skill_id, relative_path) = rest
        .split_once('.')
        .ok_or_else(|| unsupported("项目 Skill 文件逻辑路径无效"))?;
    let skill_id =
        uuid::Uuid::parse_str(skill_id).map_err(|_| unsupported("项目 Skill 文件逻辑路径无效"))?;
    if skill_id.is_nil() {
        return Err(unsupported("项目 Skill 文件逻辑路径无效"));
    }
    crate::domain::project::validate_skill_publication_path(relative_path)?;
    if contract.capabilities.skills != CapabilityState::Verified {
        return Err(unsupported("项目 Skills 原生能力尚未核实"));
    }
    let profile = contract
        .skills_user_projection
        .as_ref()
        .filter(|profile| profile.platform == tool_paths::current_platform())
        .ok_or_else(|| unsupported("项目 Skills 原生路径尚未核实"))?;
    let root = tool_paths::resolve(tool_id, &profile.path_template)?
        .parent()
        .ok_or_else(|| unsupported("项目 Skills 根路径无效"))?
        .join(format!("skills/agent-dock-{skill_id}"));
    Ok(root.join(relative_path))
}

#[cfg(test)]
mod tests {
    use super::{merge_skill_file_list, merge_skill_snapshot_file_list, skill_snapshot_paths};
    use crate::{
        domain::{ErrorCode, ToolId, portable_snapshot::PortableSkillFile},
        platform::AppPaths,
        repository::Database,
    };
    use rusqlite::params;
    use std::fs;
    use uuid::Uuid;

    fn file(path: &str) -> PortableSkillFile {
        PortableSkillFile {
            relative_path: path.into(),
            size: 0,
            sha256: "0".repeat(64),
            is_executable: false,
        }
    }

    #[test]
    fn snapshot_file_merge_preserves_actual_hash_and_recovers_missing_files_idempotently() {
        let actual = file("SKILL.md");
        let (merged, paths) = merge_skill_snapshot_file_list(
            vec![actual.clone()],
            vec!["SKILL.md".into(), "参考资料/empty.txt".into()],
        );
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0], actual);
        assert!(paths.contains("SKILL.md"));
        let missing = merged
            .iter()
            .find(|file| file.relative_path.ends_with("empty.txt"))
            .unwrap();
        assert_eq!(
            missing.sha256,
            crate::platform::filesystem::sha256_bytes(&[])
        );
        assert_eq!(missing.size, 0);
        let (repeated, repeated_paths) =
            merge_skill_snapshot_file_list(merged.clone(), paths.iter().cloned().collect());
        assert_eq!(repeated, merged);
        assert_eq!(repeated_paths, paths);
        assert!(
            merge_skill_snapshot_file_list(Vec::new(), Vec::new())
                .0
                .is_empty()
        );
    }

    #[cfg(windows)]
    #[test]
    fn snapshot_file_merge_deduplicates_folded_identity_without_replacing_native_name_or_hash() {
        let actual = file("SKILL.md");
        let (merged, paths) = merge_skill_snapshot_file_list(
            vec![actual.clone()],
            vec!["skill.md".into(), "SKILL.md".into()],
        );
        assert_eq!(merged, vec![actual]);
        assert_eq!(paths.into_iter().collect::<Vec<_>>(), ["SKILL.md"]);
    }

    #[cfg(not(windows))]
    #[test]
    fn snapshot_file_merge_keeps_distinct_case_sensitive_paths() {
        let (merged, paths) =
            merge_skill_snapshot_file_list(vec![file("SKILL.md")], vec!["skill.md".into()]);
        assert_eq!(merged.len(), 2);
        assert_eq!(paths.len(), 2);
    }

    #[test]
    fn merge_skill_file_list_keeps_existing_paths_and_adds_new_source_paths() {
        let (merged, existing) = merge_skill_file_list(
            vec![file("SKILL.md")],
            vec![file("SKILL.md"), file("new.md")],
        )
        .unwrap();
        assert_eq!(
            merged
                .iter()
                .map(|item| item.relative_path.as_str())
                .collect::<Vec<_>>(),
            ["SKILL.md", "new.md"]
        );
        assert!(existing.contains("SKILL.md"));
        assert!(!existing.contains("new.md"));
    }

    #[test]
    fn merge_skill_file_list_preserves_uncased_unicode_directories_and_existing_hashes() {
        let mut original = file("参考资料/run.sh");
        original.sha256 = "1".repeat(64);
        let (merged, existing) = merge_skill_file_list(
            vec![original.clone()],
            vec![file("参考资料/run.sh"), file("新目录/empty.txt")],
        )
        .unwrap();
        assert_eq!(merged.len(), 2);
        assert_eq!(
            merged
                .iter()
                .find(|file| file.relative_path == original.relative_path),
            Some(&original)
        );
        assert!(existing.contains("参考资料/run.sh"));
        let error = merge_skill_file_list(
            vec![],
            vec![file("参考资料/Run.sh"), file("参考资料/run.sh")],
        )
        .unwrap_err();
        assert!(matches!(error.code, ErrorCode::PathConflict));
    }

    #[test]
    #[cfg(not(windows))]
    fn merge_skill_file_list_rejects_case_collisions_between_target_and_source() {
        let error =
            merge_skill_file_list(vec![file("scripts/run.sh")], vec![file("scripts/Run.sh")])
                .unwrap_err();
        assert!(matches!(error.code, ErrorCode::PathConflict));
    }

    #[test]
    #[cfg(windows)]
    fn merge_skill_file_list_preserves_windows_target_identity_across_source_case() {
        let mut target = file("skill.md");
        target.sha256 = "1".repeat(64);
        let (file_list, existing) =
            merge_skill_file_list(vec![target.clone()], vec![file("SKILL.md")]).unwrap();
        assert_eq!(file_list, vec![target]);
        assert!(existing.contains("skill.md"));
        assert!(!existing.contains("SKILL.md"));
    }

    #[test]
    fn merge_skill_file_list_rejects_source_case_collisions_even_with_existing_target() {
        let error = merge_skill_file_list(
            vec![file("skill.md")],
            vec![file("SKILL.md"), file("skill.md")],
        )
        .unwrap_err();
        assert!(matches!(error.code, ErrorCode::PathConflict));
    }

    #[test]
    fn skill_snapshot_paths_recovers_files_under_missing_skill_directory() {
        let root =
            std::env::temp_dir().join(format!("agent-dock-skill-snapshot-{}", Uuid::new_v4()));
        let paths = AppPaths::from_root(root.clone()).unwrap();
        let database = Database::open(&paths).unwrap();
        let skill_root = paths
            .skills_dir
            .join("agent-dock-00000000-0000-4000-8000-000000000001");
        fs::create_dir_all(skill_root.join("scripts")).unwrap();
        let file_path = skill_root.join("scripts").join("run.sh");
        let normalized = crate::platform::lock::normalize_target_path(&file_path).unwrap();
        database
            .connection
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO tool_snapshots(tool_id,file_path,file_hash,desired_hash,projection_version,revision,sync_status) VALUES(?1,?2,NULL,NULL,'project-native-v1',1,'synced')",
                params![ToolId::Codex.as_str(), normalized],
            )
            .unwrap();
        let recovered = skill_snapshot_paths(&database, &ToolId::Codex, &skill_root).unwrap();
        assert_eq!(recovered, vec!["scripts/run.sh"]);
        drop(database);
        let _ = fs::remove_dir_all(root);
    }
}
