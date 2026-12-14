use super::*;
use crate::domain::{ErrorCode, project::ProjectResourceKind};
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap, HashSet};

impl PortableSnapshot {
    pub fn validate(&self) -> Result<(), CommandError> {
        if self.format != "ADSN/1" || self.profile != "portable" || self.version != 1 {
            return Err(CommandError::new(
                ErrorCode::UnsupportedVersion,
                "完整快照格式不受支持",
            ));
        }
        let size_list = [
            self.provider_list.len(),
            self.tool_binding_list.len(),
            self.tool_provider_binding_list.len(),
            self.mcp_list.len(),
            self.prompt_list.len(),
            self.skill_repo_list.len(),
            self.skill_list.len(),
            self.project_list.len(),
            self.pricing_list.len(),
            self.routing_list.len(),
        ];
        if size_list.iter().sum::<usize>() > 10_000 {
            return Err(CommandError::new(
                ErrorCode::BodyTooLarge,
                "完整快照对象数量超限",
            ));
        }
        let mut id_set = HashSet::new();
        let mut provider_map = HashMap::new();
        let mut model_set = HashSet::new();
        let mut provider_name_set = HashSet::new();
        for item in &self.provider_list {
            identity(item.id, item.revision, &mut id_set)?;
            text(&item.name, 120)?;
            optional_text(item.name_zh.as_deref(), 120)?;
            http_url(&item.base_url)?;
            unique(&mut provider_name_set, item.name.as_str())?;
            if item.model_list.is_empty() || item.model_list.len() > 200 {
                return Err(invalid());
            }
            let mut name_set = HashSet::new();
            for model in &item.model_list {
                identity(model.id, model.revision, &mut id_set)?;
                text(&model.model_id, 200)?;
                optional_text(model.display_name.as_deref(), 200)?;
                if model.context_window.is_some_and(|v| v > i64::MAX as u64) {
                    return Err(invalid());
                }
                unique(&mut name_set, model.model_id.as_str())?;
                model.price.validate()?;
                model_set.insert((item.id, model.model_id.as_str()));
            }
            provider_map.insert(item.id, item);
        }
        let check_provider = |id: Uuid| {
            if provider_map.contains_key(&id) {
                Ok(())
            } else {
                Err(invalid())
            }
        };
        let mut tool_set = HashSet::new();
        for item in &self.tool_binding_list {
            unique(&mut tool_set, item.tool_id.as_str())?;
            revision(item.revision)?;
            match item.mode {
                ToolMode::Routing if !item.tool_id.supports_routing() => {
                    return Err(CommandError::new(
                        ErrorCode::UnsupportedFormat,
                        "完整快照包含不支持路由的工具模式",
                    ));
                }
                ToolMode::Aggregation
                    if !matches!(item.tool_id, ToolId::ClaudeCode | ToolId::Codex) =>
                {
                    return Err(CommandError::new(
                        ErrorCode::UnsupportedFormat,
                        "完整快照包含不支持聚合的工具模式",
                    ));
                }
                _ => {}
            }
            for id in [
                item.current_provider_id,
                item.direct_provider_id,
                item.route_provider_id,
            ]
            .into_iter()
            .flatten()
            {
                check_provider(id)?;
            }
        }
        let mut binding_set = HashSet::new();
        for item in &self.tool_provider_binding_list {
            unique(&mut binding_set, (item.tool_id.as_str(), item.provider_id))?;
            revision(item.revision)?;
            check_provider(item.provider_id)?;
            if item.model_mapping.len() > 200 {
                return Err(invalid());
            }
            for (alias, model) in &item.model_mapping {
                text(alias, 200)?;
                if !model_set.contains(&(item.provider_id, model.as_str())) {
                    return Err(invalid());
                }
            }
        }
        let mut resource_map = HashMap::new();
        let mut resource_binding_set = HashSet::new();
        let mut mcp_name_set = HashSet::new();
        for item in &self.mcp_list {
            identity(item.id, item.revision, &mut id_set)?;
            text(&item.name, 160)?;
            optional_text(item.description.as_deref(), 2_000)?;
            unique(&mut mcp_name_set, item.name.as_str())?;
            item.config.validate()?;
            if item
                .config
                .command
                .as_ref()
                .is_some_and(|command| command.contains(['/', '\\', ':']))
            {
                return Err(CommandError::new(
                    ErrorCode::UnsupportedVersion,
                    "MCP 可执行路径需要设备重关联",
                ));
            }
            for argument in &item.config.argument_list {
                let value = argument
                    .split_once('=')
                    .map_or(argument.as_str(), |(_, value)| value);
                if value.starts_with(['/', '~'])
                    || value.contains('\\')
                    || value.starts_with("file:")
                    || value.as_bytes().get(1) == Some(&b':')
                {
                    return Err(CommandError::new(
                        ErrorCode::UnsupportedVersion,
                        "MCP 参数中的设备路径需要重关联",
                    ));
                }
            }
            resource_map.insert((ProjectResourceKind::Mcp, item.id), item.revision);
            let mut binding_set = HashSet::new();
            for binding in &item.binding_list {
                revision(binding.revision)?;
                unique(&mut binding_set, binding.tool_id.as_str())?;
                resource_binding_set.insert((
                    ProjectResourceKind::Mcp,
                    item.id,
                    binding.tool_id.as_str(),
                    None,
                ));
            }
        }
        let mut prompt_name_set = HashSet::new();
        for item in &self.prompt_list {
            identity(item.id, item.revision, &mut id_set)?;
            text(&item.name, 160)?;
            unique(&mut prompt_name_set, item.name.as_str())?;
            if !matches!(
                item.prompt_type.as_str(),
                "system" | "project" | "custom" | "memory" | "user"
            ) || item.content.is_empty()
                || item.content.len() > 1024 * 1024
                || item.content.contains('\0')
                || hash(item.content.as_bytes()) != item.content_hash
            {
                return Err(invalid());
            }
            resource_map.insert((ProjectResourceKind::Prompt, item.id), item.revision);
            let mut binding_set = HashSet::new();
            for binding in &item.binding_list {
                revision(binding.revision)?;
                validate_relative_path(&binding.target_path)?;
                unique(
                    &mut binding_set,
                    (binding.tool_id.as_str(), binding.target_path.as_str()),
                )?;
                resource_binding_set.insert((
                    ProjectResourceKind::Prompt,
                    item.id,
                    binding.tool_id.as_str(),
                    Some(binding.target_path.as_str()),
                ));
            }
        }
        let mut repo_set = HashSet::new();
        let mut repo_identity_set = HashSet::new();
        for item in &self.skill_repo_list {
            identity(item.id, item.revision, &mut id_set)?;
            http_url(&item.repository_url)?;
            text(&item.branch, 200)?;
            unique(
                &mut repo_identity_set,
                (item.repository_url.as_str(), item.branch.as_str()),
            )?;
            repo_set.insert(item.id);
        }
        let mut total_bytes = 0_u64;
        let mut total_files = 0_usize;
        let mut skill_target_set = HashSet::new();
        for item in &self.skill_list {
            identity(item.id, item.revision, &mut id_set)?;
            text(&item.name, 200)?;
            optional_text(item.installed_version.as_deref(), 200)?;
            if item.repository_id.is_some_and(|id| !repo_set.contains(&id)) {
                return Err(invalid());
            }
            if let Some(path) = &item.repository_path {
                validate_relative_path(path)?;
            }
            if let Some(url) = &item.source_url {
                if let Some(sha256) = url.strip_prefix("urn:sha256:") {
                    if !is_hash(sha256) {
                        return Err(invalid());
                    }
                } else {
                    http_url(url)?;
                }
            }
            let mut path_set = BTreeSet::new();
            let mut prefix_map = HashMap::new();
            for file in &item.file_list {
                validate_relative_path(&file.relative_path)?;
                // 包含 ZIP 前缀后的路径同样必须符合长度与深度约束。
                validate_relative_path(&file.archive_path(item.id))?;
                let folded = file.relative_path.to_lowercase();
                if !path_set.insert(folded)
                    || !is_hash(&file.sha256)
                    || file.size > MAX_RESOURCE_FILE_BYTES
                {
                    return Err(invalid());
                }
                let mut prefix = file.relative_path.as_str();
                while let Some((parent, _)) = prefix.rsplit_once('/') {
                    if prefix_map
                        .insert(parent.to_lowercase(), parent)
                        .is_some_and(|old| old != parent)
                    {
                        return Err(invalid());
                    }
                    prefix = parent;
                }
                total_bytes = total_bytes.checked_add(file.size).ok_or_else(invalid)?;
                total_files += 1;
            }
            if total_bytes > MAX_RESOURCE_BYTES
                || total_files > MAX_RESOURCE_FILES
                || !item
                    .file_list
                    .iter()
                    .any(|file| file.relative_path == "SKILL.md")
                || item.content_hash != skill_content_hash(item.id, &item.file_list)
            {
                return Err(invalid());
            }
            for path in &path_set {
                let mut prefix = path.as_str();
                while let Some((parent, _)) = prefix.rsplit_once('/') {
                    if path_set.contains(parent) {
                        return Err(invalid());
                    }
                    prefix = parent;
                }
            }
            resource_map.insert((ProjectResourceKind::Skill, item.id), item.revision);
            let mut binding_set = HashSet::new();
            for binding in &item.binding_list {
                revision(binding.revision)?;
                validate_relative_path(&binding.target_path)?;
                if !skill_target_set
                    .insert((binding.tool_id.as_str(), binding.target_path.to_lowercase()))
                {
                    return Err(CommandError::conflict(
                        "同一工具的多个 Skill 不能占用相同目标目录",
                    ));
                }
                unique(
                    &mut binding_set,
                    (binding.tool_id.as_str(), binding.target_path.as_str()),
                )?;
                resource_binding_set.insert((
                    ProjectResourceKind::Skill,
                    item.id,
                    binding.tool_id.as_str(),
                    Some(binding.target_path.as_str()),
                ));
            }
        }
        let mut directory_set = HashSet::new();
        for item in &self.project_list {
            identity(item.id, item.revision, &mut id_set)?;
            revision(item.snapshot_revision)?;
            text(&item.name, 160)?;
            validate_relative_path(&item.directory_id)?;
            unique(&mut directory_set, item.directory_id.to_lowercase())?;
            item.snapshot.validate()?;
            for tool in &item.snapshot.tool_list {
                if !tool.resource_id_list.is_empty() {
                    return Err(CommandError::new(
                        ErrorCode::UnsupportedVersion,
                        "旧项目资源引用须先补齐类型",
                    ));
                }
                if let Some(id) = tool.provider_id {
                    check_provider(id)?;
                    if let Some(configuration) = tool
                        .provider_binding
                        .as_ref()
                        .and_then(|binding| binding.configuration.as_ref())
                    {
                        for model in configuration.model_mapping.values() {
                            if !model_set.contains(&(id, model.as_str())) {
                                return Err(CommandError::conflict(
                                    "项目模型不在快照 Provider 模型列表中",
                                ));
                            }
                        }
                    }
                }
                for resource in &tool.resource_snapshot_list {
                    if !resource_map.contains_key(&(resource.resource_kind, resource.resource_id))
                        || !resource_binding_set.contains(&(
                            resource.resource_kind,
                            resource.resource_id,
                            tool.tool_id.as_str(),
                            resource.target_path.as_deref(),
                        ))
                    {
                        return Err(CommandError::conflict(
                            "项目引用的资源或绑定缺失，请先修复本地配置",
                        ));
                    }
                }
            }
        }
        let mut pricing_set = HashSet::new();
        for item in &self.pricing_list {
            text(&item.model_id, 200)?;
            text(&item.display_name, 200)?;
            revision(item.revision)?;
            item.price.validate()?;
            unique(&mut pricing_set, item.model_id.as_str())?;
        }
        let mut routing_set = HashSet::new();
        for item in &self.routing_list {
            if !item.tool_id.supports_routing() {
                return Err(CommandError::new(
                    ErrorCode::UnsupportedFormat,
                    "完整快照包含不支持路由的工具",
                ));
            }
            unique(&mut routing_set, item.tool_id.as_str())?;
            revision(item.revision)?;
            item.policy.validate()?;
            let mut member_set = HashSet::new();
            let mut aggregation_set = HashSet::new();
            let mut default_count = 0;
            for member in &item.member_list {
                check_provider(member.provider_id)?;
                revision(member.revision)?;
                let aggregation = matches!(member.member_type, PortableMemberType::Aggregation);
                if aggregation && !matches!(item.tool_id, ToolId::ClaudeCode | ToolId::Codex) {
                    return Err(CommandError::new(
                        ErrorCode::UnsupportedFormat,
                        "完整快照包含不支持聚合成员的工具",
                    ));
                }
                unique(&mut member_set, (member.provider_id, aggregation))?;
                if aggregation {
                    aggregation_set.insert(member.provider_id);
                }
                if member.is_default {
                    if !aggregation {
                        return Err(invalid());
                    }
                    if member.enabled {
                        default_count += 1;
                    }
                }
            }
            if default_count > 1 {
                return Err(invalid());
            }
            let mut alias_set = HashSet::new();
            for alias in &item.alias_list {
                text(&alias.alias, 200)?;
                revision(alias.revision)?;
                unique(&mut alias_set, alias.alias.as_str())?;
                if !model_set.contains(&(alias.provider_id, alias.model_id.as_str()))
                    || !aggregation_set.contains(&alias.provider_id)
                {
                    return Err(invalid());
                }
            }
        }
        if serde_json::to_vec(self).map_err(|_| invalid())?.len() > MAX_DATABASE_BYTES {
            return Err(CommandError::new(
                ErrorCode::BodyTooLarge,
                "完整快照元数据超过 8 MiB",
            ));
        }
        Ok(())
    }
}

impl PortablePrice {
    fn validate(&self) -> Result<(), CommandError> {
        if [
            self.input_per_million_nano_usd,
            self.output_per_million_nano_usd,
            self.cache_read_per_million_nano_usd,
            self.cache_write_per_million_nano_usd,
        ]
        .into_iter()
        .flatten()
        .any(|value| value > i64::MAX as u64)
        {
            return Err(invalid());
        }
        Ok(())
    }
}

pub(super) fn validate_relative_path(path: &str) -> Result<(), CommandError> {
    if path.is_empty()
        || path.len() > 512
        || path.split('/').count() > 32
        || path.chars().any(char::is_control)
        || path.contains(['\\', ':', '<', '>', '"', '|', '?', '*'])
        || path.split('/').any(|part| {
            let stem = part
                .split('.')
                .next()
                .unwrap_or("")
                .trim_end_matches(' ')
                .to_ascii_uppercase();
            part.is_empty()
                || part == "."
                || part == ".."
                || part.chars().count() > 240
                || part.ends_with(['.', ' '])
                || matches!(
                    stem.as_str(),
                    "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" | "CLOCK$"
                )
                || stem
                    .strip_prefix("COM")
                    .or_else(|| stem.strip_prefix("LPT"))
                    .is_some_and(|suffix| {
                        matches!(
                            suffix,
                            "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                        )
                    })
        })
    {
        return Err(CommandError::new(
            ErrorCode::PathConflict,
            "快照路径不符合跨平台相对路径规则",
        ));
    }
    Ok(())
}

pub(super) fn skill_content_hash(skill_id: Uuid, file_list: &[PortableSkillFile]) -> String {
    let mut file_list = file_list.iter().collect::<Vec<_>>();
    file_list.sort_by(|left, right| left.relative_path.cmp(&right.relative_path));
    let manifest = file_list
        .iter()
        .map(|file| {
            format!(
                "{skill_id}/{}\0{}\0{}\n",
                file.relative_path, file.size, file.sha256
            )
        })
        .collect::<String>();
    hash(manifest.as_bytes())
}

fn http_url(value: &str) -> Result<(), CommandError> {
    if value.len() > 2048 {
        return Err(invalid());
    }
    let url = reqwest::Url::parse(value).map_err(|_| invalid())?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(invalid());
    }
    Ok(())
}
fn identity(id: Uuid, value: u64, id_set: &mut HashSet<Uuid>) -> Result<(), CommandError> {
    if id.is_nil() || !id_set.insert(id) {
        return Err(invalid());
    }
    revision(value)
}
fn revision(value: u64) -> Result<(), CommandError> {
    if value > i64::MAX as u64 {
        return Err(invalid());
    }
    Ok(())
}
fn text(value: &str, max: usize) -> Result<(), CommandError> {
    if value.trim().is_empty() || value.chars().count() > max || value.chars().any(char::is_control)
    {
        return Err(invalid());
    }
    Ok(())
}
fn optional_text(value: Option<&str>, max: usize) -> Result<(), CommandError> {
    if let Some(value) = value {
        text(value, max)?;
    }
    Ok(())
}
fn unique<T: std::hash::Hash + Eq>(set: &mut HashSet<T>, value: T) -> Result<(), CommandError> {
    if !set.insert(value) {
        return Err(invalid());
    }
    Ok(())
}
fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn is_hash(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|ch| ch.is_ascii_digit() || (b'a'..=b'f').contains(&ch))
}
fn invalid() -> CommandError {
    CommandError::invalid("完整快照字段、身份、哈希或关联无效")
}
