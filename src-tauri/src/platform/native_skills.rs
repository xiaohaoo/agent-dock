use super::{credential::SecretValue, filesystem, snapshot_resources::CapturedSkill};
use crate::domain::{
    CommandError, ErrorCode, ToolId,
    portable_snapshot::{
        MAX_RESOURCE_BYTES, MAX_RESOURCE_FILE_BYTES, PortableSkillFile, validate_relative_path,
    },
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Read,
    path::Path,
};
use zeroize::Zeroizing;

pub(crate) mod codex;

/// 原生资源目录同样逐级拒绝符号链接和 Windows 重解析点。
pub(crate) fn directory(path: &Path, create: bool) -> Result<(), CommandError> {
    for ancestor in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
        if create && !ancestor.exists() {
            fs::create_dir(ancestor).map_err(|_| path_error())?;
        }
        let metadata = fs::symlink_metadata(ancestor).map_err(|_| path_error())?;
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if metadata.file_attributes() & 0x400 != 0 {
                return Err(path_error());
            }
        }
        if metadata.file_type().is_symlink() || !metadata.is_dir() {
            return Err(path_error());
        }
    }
    Ok(())
}

pub(crate) fn capture(
    root: &Path,
) -> Result<(Vec<PortableSkillFile>, BTreeMap<String, SecretValue>), CommandError> {
    capture_with_checkpoint(root, || Ok(()))
}

pub(crate) fn capture_with_checkpoint(
    root: &Path,
    mut checkpoint: impl FnMut() -> Result<(), CommandError>,
) -> Result<(Vec<PortableSkillFile>, BTreeMap<String, SecretValue>), CommandError> {
    capture_directory(root, &BTreeMap::new(), &mut checkpoint)
}

/// 暂存资格只能由原操作及目标描述推导；先核对真实正文，不能按名称前缀忽略文件。
pub(crate) fn capture_with_staging(
    root: &Path,
    operation_id: uuid::Uuid,
    desired_file_list: &[PortableSkillFile],
    mut checkpoint: impl FnMut() -> Result<(), CommandError>,
) -> Result<(Vec<PortableSkillFile>, BTreeMap<String, SecretValue>), CommandError> {
    checkpoint()?;
    if operation_id.get_version_num() != 4 {
        return Err(CommandError::invalid("Skill 暂存扫描需要原操作 UUID v4"));
    }
    if desired_file_list.len() > 10_000 {
        return Err(limit());
    }
    let mut staged_file_map = BTreeMap::new();
    let mut desired_path_set = BTreeSet::new();
    let mut total_bytes = 0_u64;
    for desired in desired_file_list {
        checkpoint()?;
        validate_relative_path(&desired.relative_path)?;
        total_bytes = total_bytes
            .checked_add(desired.size)
            .filter(|size| *size <= MAX_RESOURCE_BYTES)
            .ok_or_else(limit)?;
        if desired.size > MAX_RESOURCE_FILE_BYTES
            || desired.sha256.len() != 64
            || !desired
                .sha256
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(limit());
        }
        let target = root.join(&desired.relative_path);
        let temporary = filesystem::FilePublishPlan::temporary_path_for(&target, operation_id)?;
        let relative_temporary = temporary
            .strip_prefix(root)
            .ok()
            .and_then(Path::to_str)
            .ok_or_else(path_error)?
            .replace('\\', "/");
        let temporary_key = if cfg!(windows) {
            relative_temporary.to_lowercase()
        } else {
            relative_temporary
        };
        let desired_key = if cfg!(windows) {
            desired.relative_path.to_lowercase()
        } else {
            desired.relative_path.clone()
        };
        if !desired_path_set.insert(desired_key)
            || staged_file_map.insert(temporary_key, desired).is_some()
        {
            return Err(path_error());
        }
    }
    if staged_file_map
        .keys()
        .any(|path| desired_path_set.contains(path))
    {
        return Err(path_error());
    }
    capture_directory(root, &staged_file_map, &mut checkpoint)
}

fn capture_directory(
    root: &Path,
    staged_file_map: &BTreeMap<String, &PortableSkillFile>,
    checkpoint: &mut dyn FnMut() -> Result<(), CommandError>,
) -> Result<(Vec<PortableSkillFile>, BTreeMap<String, SecretValue>), CommandError> {
    checkpoint()?;
    let mut file_list = Vec::new();
    let mut content_map = BTreeMap::new();
    if fs::symlink_metadata(root).is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound) {
        checkpoint()?;
        return Ok((file_list, content_map));
    }
    directory(root, false)?;
    let mut pending_list = vec![root.to_owned()];
    let mut size = 0;
    let mut count = 0;
    let mut observed_staging_set = BTreeSet::new();
    while let Some(path) = pending_list.pop() {
        checkpoint()?;
        directory(&path, false)?;
        for entry in fs::read_dir(&path).map_err(|_| path_error())? {
            checkpoint()?;
            let path = entry.map_err(|_| path_error())?.path();
            let metadata = fs::symlink_metadata(&path).map_err(|_| path_error())?;
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                if metadata.file_attributes() & 0x400 != 0 {
                    return Err(path_error());
                }
            }
            if metadata.file_type().is_symlink() {
                return Err(path_error());
            }
            let relative_path = path
                .strip_prefix(root)
                .ok()
                .and_then(Path::to_str)
                .ok_or_else(path_error)?
                .replace('\\', "/");
            let staged_key = if cfg!(windows) {
                relative_path.to_lowercase()
            } else {
                relative_path.clone()
            };
            if let Some(desired) = staged_file_map.get(&staged_key) {
                if !observed_staging_set.insert(staged_key)
                    || !metadata.is_file()
                    || metadata.len() != desired.size
                {
                    return Err(path_error());
                }
                let (content, _) = read_file_with_metadata(&path)?;
                checkpoint()?;
                if content.bytes().len() as u64 != desired.size
                    || filesystem::sha256_bytes(content.bytes()) != desired.sha256
                {
                    return Err(CommandError::new(
                        ErrorCode::ExternalModified,
                        "Skill 暂存文件与原操作目标不一致",
                    ));
                }
                // 私有暂存不占用业务预算，也不把正文累计到返回集合；真实发布仍会再次核验。
                continue;
            }
            count += 1;
            if count > 20_000 {
                return Err(limit());
            }
            if metadata.is_dir() {
                pending_list.push(path);
                continue;
            }
            validate_relative_path(&relative_path)?;
            if !metadata.is_file()
                || metadata.len() > MAX_RESOURCE_FILE_BYTES
                || file_list.len() >= 10_000
            {
                return Err(limit());
            }
            let (content, metadata) = read_file_with_metadata(&path)?;
            checkpoint()?;
            size += content.bytes().len() as u64;
            if size > MAX_RESOURCE_BYTES {
                return Err(limit());
            }
            let is_executable = executable(&metadata);
            file_list.push(PortableSkillFile {
                relative_path: relative_path.clone(),
                size: content.bytes().len() as u64,
                sha256: filesystem::sha256_bytes(content.bytes()),
                is_executable,
            });
            content_map.insert(relative_path, content);
        }
    }
    file_list.sort_by(|left, right| left.relative_path.cmp(&right.relative_path));
    let mut folded_set = BTreeSet::new();
    if file_list
        .iter()
        .any(|file| !folded_set.insert(file.relative_path.to_lowercase()))
    {
        return Err(path_error());
    }
    checkpoint()?;
    Ok((file_list, content_map))
}

#[cfg(unix)]
fn executable(metadata: &fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    metadata.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn executable(_metadata: &fs::Metadata) -> bool {
    false
}

fn read_file_with_metadata(path: &Path) -> Result<(SecretValue, fs::Metadata), CommandError> {
    let mut file = filesystem::open_checked_file(path, false, false)?;
    let before = file
        .metadata()
        .map_err(|_| CommandError::new(ErrorCode::PermissionDenied, "无法核实 Skill 文件大小"))?;
    if !before.is_file() || before.len() > MAX_RESOURCE_FILE_BYTES {
        return Err(limit());
    }
    let mut content = Zeroizing::new(Vec::new());
    (&mut file)
        .take(MAX_RESOURCE_FILE_BYTES + 1)
        .read_to_end(&mut content)
        .map_err(|_| CommandError::new(ErrorCode::PermissionDenied, "无法读取 Skill 文件"))?;
    let after = file
        .metadata()
        .map_err(|_| CommandError::new(ErrorCode::PermissionDenied, "无法核实 Skill 文件状态"))?;
    if content.len() as u64 != before.len()
        || before.len() != after.len()
        || before.modified().ok() != after.modified().ok()
        || executable(&before) != executable(&after)
    {
        return Err(CommandError::new(
            ErrorCode::ExternalModified,
            "Skill 文件在读取期间发生变化",
        ));
    }
    Ok((SecretValue::new(std::mem::take(&mut *content)), after))
}

pub(crate) fn source_contents(
    skill_id: uuid::Uuid,
    captured: CapturedSkill,
) -> (Vec<PortableSkillFile>, BTreeMap<String, SecretValue>) {
    let prefix = format!("resources/skills/{skill_id}/");
    (
        captured.file_list,
        captured
            .content_map
            .into_iter()
            .map(|(path, body)| {
                (
                    path.trim_start_matches(&prefix).to_owned(),
                    SecretValue::new(body),
                )
            })
            .collect(),
    )
}

/// 初版仅开放经原生夹具核实的两个标量，不能静默丢弃其他 frontmatter。
pub(crate) fn skill_name(body: &[u8]) -> Result<String, CommandError> {
    let text = std::str::from_utf8(body).map_err(|_| format_error())?;
    let mut line_list = text.lines();
    if line_list.next() != Some("---") {
        return Err(format_error());
    }
    let mut name = None;
    let mut description = None;
    let mut closed = false;
    for line in line_list.by_ref() {
        if line == "---" {
            closed = true;
            break;
        }
        if line.trim().is_empty() {
            continue;
        }
        if line.starts_with(char::is_whitespace) {
            return Err(format_error());
        }
        let (key, value) = line.split_once(':').ok_or_else(format_error)?;
        let value = value.trim();
        let value = if value.starts_with('"') {
            serde_json::from_str::<String>(value).map_err(|_| format_error())?
        } else {
            if value.is_empty()
                || value
                    .chars()
                    .any(|value| value.is_control() || "{}[]&*!|>'\"#`".contains(value))
                || value.contains(": ")
            {
                return Err(format_error());
            }
            value.to_owned()
        };
        if value.trim().is_empty() || value.chars().any(char::is_control) {
            return Err(format_error());
        }
        match key {
            "name" if name.is_none() => name = Some(value),
            "description" if description.is_none() && value.len() <= 1024 => {
                description = Some(value)
            }
            _ => return Err(format_error()),
        }
    }
    let name = name.ok_or_else(format_error)?;
    if !closed
        || description.is_none()
        || name.len() > 64
        || name.starts_with('-')
        || name.ends_with('-')
        || name.contains("--")
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        || line_list.all(|line| line.trim().is_empty())
    {
        return Err(format_error());
    }
    Ok(name)
}

pub(crate) fn verify_unique_name(
    parent: &Path,
    own_root: &Path,
    name: &str,
) -> Result<(), CommandError> {
    if !parent.exists() {
        return Ok(());
    }
    directory(parent, false)?;
    let mut count = 0;
    for entry in fs::read_dir(parent).map_err(|_| path_error())? {
        count += 1;
        if count > 10_000 {
            return Err(limit());
        }
        let path = entry.map_err(|_| path_error())?.path();
        if path == own_root {
            continue;
        }
        let metadata = fs::symlink_metadata(&path).map_err(|_| path_error())?;
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if metadata.file_attributes() & 0x400 != 0 {
                return Err(path_error());
            }
        }
        if metadata.file_type().is_symlink() {
            return Err(path_error());
        }
        // 同级普通文件不是 Skill；只检查目录中的 SKILL.md，避免无关文件阻断同步。
        if !metadata.is_dir() {
            continue;
        }
        // 无法核实的同级目录不猜测可以覆盖。
        directory(&path, false)?;
        let skill = path.join("SKILL.md");
        if !filesystem::regular_file_exists(&skill)? {
            continue;
        }
        let (content, _) = read_file_with_metadata(&skill)?;
        if skill_name(content.bytes())? == name {
            return Err(CommandError::conflict(
                "工具中已存在同名 Skill，请先处理名称冲突",
            ));
        }
    }
    Ok(())
}

/// 只检查能确定的用户级覆盖；项目和管理员策略仍由原生 CLI 决定。
pub(crate) fn verify_user_discovery(
    tool: &ToolId,
    root: &Path,
    name: &str,
) -> Result<(), CommandError> {
    if *tool == ToolId::Codex {
        codex::verify_names_under(root.parent().ok_or_else(path_error)?, Some(root), name)?;
        return codex::verify_user_settings(root, name);
    }
    if *tool != ToolId::GeminiCli {
        return Ok(());
    }
    let config = root
        .parent()
        .and_then(Path::parent)
        .ok_or_else(path_error)?;
    let home = config.parent().ok_or_else(path_error)?;
    let alias = home.join(".agents/skills");
    // 同层 .agents 优先于 .gemini，不能把写入成功表示为有效替换。
    verify_unique_name(&alias, root, name)?;
    let settings = config.join("settings.json");
    if !filesystem::regular_file_exists(&settings)? {
        return Ok(());
    }
    let body = filesystem::read_sensitive_file(&settings, MAX_RESOURCE_FILE_BYTES as usize)?;
    let settings: serde_json::Value = serde_json::from_slice(body.bytes())
        .map_err(|_| CommandError::invalid("Gemini 用户设置无法解析，请先修复原生文件"))?;
    if !settings.is_object() {
        return Err(CommandError::invalid("Gemini 用户设置必须为 JSON 对象"));
    }
    if settings.pointer("/admin/skills/enabled") == Some(&serde_json::Value::Bool(false)) {
        return Err(CommandError::conflict(
            "Gemini 用户设置显式关闭 Skills；请先处理原生策略",
        ));
    }
    if let Some(disabled) = settings.pointer("/skills/disabled") {
        let list = disabled
            .as_array()
            .ok_or_else(|| CommandError::invalid("Gemini Skills 禁用列表格式无效"))?;
        if list.iter().any(|value| !value.is_string()) {
            return Err(CommandError::invalid("Gemini Skills 禁用列表格式无效"));
        }
        if list.iter().any(|value| value.as_str() == Some(name)) {
            return Err(CommandError::conflict(
                "Gemini 用户设置已禁用此 Skill；请先处理原生禁用记录",
            ));
        }
    }
    Ok(())
}

pub(crate) fn pack(
    file_list: &[PortableSkillFile],
    content_map: &BTreeMap<String, SecretValue>,
) -> Result<SecretValue, CommandError> {
    let mut body = Zeroizing::new(Vec::new());
    for file in file_list {
        let content = content_map
            .get(&file.relative_path)
            .ok_or_else(path_error)?;
        if filesystem::sha256_bytes(content.bytes()) != file.sha256
            || content.bytes().len() as u64 != file.size
        {
            return Err(path_error());
        }
        if body.len() as u64 + file.size > MAX_RESOURCE_BYTES {
            return Err(limit());
        }
        body.extend_from_slice(content.bytes());
    }
    Ok(SecretValue::new(std::mem::take(&mut *body)))
}
pub(crate) fn unpack(
    file_list: &[PortableSkillFile],
    body: &SecretValue,
) -> Result<BTreeMap<String, SecretValue>, CommandError> {
    let mut offset = 0_usize;
    let mut content_map = BTreeMap::new();
    for file in file_list {
        validate_relative_path(&file.relative_path)?;
        let end = offset.checked_add(file.size as usize).ok_or_else(limit)?;
        let content = body.bytes().get(offset..end).ok_or_else(path_error)?;
        if filesystem::sha256_bytes(content) != file.sha256 {
            return Err(path_error());
        }
        content_map.insert(
            file.relative_path.clone(),
            SecretValue::new(content.to_vec()),
        );
        offset = end;
    }
    if offset != body.bytes().len() {
        return Err(path_error());
    }
    Ok(content_map)
}
fn format_error() -> CommandError {
    CommandError::new(
        ErrorCode::UnsupportedVersion,
        "SKILL.md 目前须使用 name/description 单行 frontmatter；未知字段或格式不发布",
    )
}
fn path_error() -> CommandError {
    CommandError::new(
        ErrorCode::PathConflict,
        "Skill 路径、文件类型或内容无法安全核实",
    )
}
fn limit() -> CommandError {
    CommandError::new(
        ErrorCode::BodyTooLarge,
        "Skill 超过 10000 文件、单文件 8 MiB 或总量 64 MiB 限制",
    )
}
