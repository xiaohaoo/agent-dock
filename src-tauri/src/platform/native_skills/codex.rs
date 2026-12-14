use super::*;
use std::path::PathBuf;

/// Codex 使用 Win32 Known Folder，不能用 USERPROFILE 推断共享资源根。
pub(crate) fn shared_root() -> Result<PathBuf, CommandError> {
    #[cfg(windows)]
    {
        use std::{ffi::OsString, os::windows::ffi::OsStringExt};
        use windows_sys::Win32::{
            System::Com::CoTaskMemFree,
            UI::Shell::{FOLDERID_Profile, SHGetKnownFolderPath},
        };
        let mut pointer = std::ptr::null_mut();
        // 成功时由 Shell 分配以零结尾的 UTF-16 字符串，复制后按接口约定释放。
        let status = unsafe {
            SHGetKnownFolderPath(&FOLDERID_Profile, 0, std::ptr::null_mut(), &mut pointer)
        };
        if status < 0 || pointer.is_null() {
            if !pointer.is_null() {
                unsafe { CoTaskMemFree(pointer.cast()) };
            }
            return Err(path_error());
        }
        let mut length = 0;
        unsafe {
            while *pointer.add(length) != 0 {
                length += 1;
            }
        }
        let profile = OsString::from_wide(unsafe { std::slice::from_raw_parts(pointer, length) });
        unsafe { CoTaskMemFree(pointer.cast()) };
        let profile = PathBuf::from(profile);
        if !profile.is_absolute() {
            return Err(path_error());
        }
        Ok(profile.join(".agents/skills"))
    }
    #[cfg(not(windows))]
    Err(CommandError::new(
        ErrorCode::UnsupportedVersion,
        "Codex Skills 共享目录尚未核实此平台",
    ))
}

pub(crate) fn verify_shared_name(own_root: &Path, name: &str) -> Result<(), CommandError> {
    verify_names_under(&shared_root()?, Some(own_root), name)
}

/// Codex 递归发现共享目录；只读 SKILL.md，链接或无法核实的格式停止。
pub(crate) fn verify_names_under(
    root: &Path,
    own_root: Option<&Path>,
    name: &str,
) -> Result<(), CommandError> {
    match fs::symlink_metadata(root) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(_) => return Err(path_error()),
        Ok(_) => {}
    }
    let mut pending = vec![root.to_owned()];
    let mut count = 0;
    let own_canonical = own_root.and_then(|path| path.canonicalize().ok());
    while let Some(path) = pending.pop() {
        directory(&path, false)?;
        if own_root == Some(path.as_path())
            || own_canonical
                .as_ref()
                .is_some_and(|own| path.canonicalize().is_ok_and(|current| current == *own))
        {
            continue;
        }
        let document = path.join("SKILL.md");
        if filesystem::regular_file_exists(&document)? {
            let content =
                filesystem::read_sensitive_file(&document, MAX_RESOURCE_FILE_BYTES as usize)?;
            if skill_name(content.bytes())? == name {
                return Err(CommandError::conflict(
                    "Codex 共享目录存在同名 Skill，请先处理名称归属",
                ));
            }
        }
        for entry in fs::read_dir(&path).map_err(|_| path_error())? {
            count += 1;
            if count > 10_000 {
                return Err(limit());
            }
            let entry = entry.map_err(|_| path_error())?;
            let kind = entry.file_type().map_err(|_| path_error())?;
            if kind.is_symlink() {
                return Err(path_error());
            }
            if kind.is_dir() && !entry.file_name().to_string_lossy().starts_with('.') {
                pending.push(entry.path());
            }
        }
    }
    Ok(())
}

pub(crate) fn verify_user_settings(root: &Path, name: &str) -> Result<(), CommandError> {
    let config = root
        .parent()
        .and_then(Path::parent)
        .ok_or_else(path_error)?
        .join("config.toml");
    if !filesystem::regular_file_exists(&config)? {
        return Ok(());
    }
    let body = filesystem::read_sensitive_file(&config, MAX_RESOURCE_FILE_BYTES as usize)?;
    let settings: serde_json::Value =
        toml_edit::de::from_str(std::str::from_utf8(body.bytes()).map_err(|_| policy_error())?)
            .map_err(|_| policy_error())?;
    let Some(skills) = settings.get("skills") else {
        return Ok(());
    };
    let skills = skills.as_object().ok_or_else(policy_error)?;
    if let Some(include) = skills.get("include_instructions") {
        if !include.as_bool().ok_or_else(policy_error)? {
            return Err(CommandError::conflict(
                "Codex 用户设置已关闭 Skills 指令，请先处理原生策略",
            ));
        }
    }
    let Some(entries) = skills.get("config") else {
        return Ok(());
    };
    let entries = entries.as_array().ok_or_else(policy_error)?;
    if entries.len() > 10_000 {
        return Err(limit());
    }
    // 首次发布时 UUID 目录尚不存在，身份从已存在配置根的固定 anchor 构造。
    let config_root = config.parent().ok_or_else(path_error)?;
    let anchor = crate::platform::lock::normalize_target_path(
        &config_root.join("agent-dock-skills-publication"),
    )?;
    let document = Path::new(&anchor)
        .parent()
        .ok_or_else(path_error)?
        .join("skills")
        .join(root.file_name().ok_or_else(path_error)?)
        .join("SKILL.md");
    let document = document.to_str().ok_or_else(path_error)?;
    let document = if cfg!(windows) {
        document
            .trim_start_matches(r"\\?\")
            .replace('/', "\\")
            .to_lowercase()
    } else {
        document.to_owned()
    };
    let mut enabled = true;
    for entry in entries {
        let entry = entry.as_object().ok_or_else(policy_error)?;
        if entry
            .keys()
            .any(|key| !["name", "path", "enabled"].contains(&key.as_str()))
        {
            return Err(policy_error());
        }
        let state = entry
            .get("enabled")
            .and_then(serde_json::Value::as_bool)
            .ok_or_else(policy_error)?;
        let matches = match (entry.get("name"), entry.get("path")) {
            (Some(value), None) => {
                value
                    .as_str()
                    .filter(|value| !value.trim().is_empty())
                    .ok_or_else(policy_error)?
                    .trim()
                    == name
            }
            (None, Some(value)) => {
                let path = Path::new(value.as_str().ok_or_else(policy_error)?);
                if !path.is_absolute() {
                    return Err(policy_error());
                }
                // 新目标的完整字面路径可先匹配；其他既有别名仍须由公共路径门禁核实。
                let literal = path.to_str().ok_or_else(policy_error)?;
                let literal = if cfg!(windows) {
                    literal
                        .trim_start_matches(r"\\?\")
                        .replace('/', "\\")
                        .to_lowercase()
                } else {
                    literal.to_owned()
                };
                literal == document || {
                    let normalized = crate::platform::lock::normalize_target_path(path)?;
                    let normalized = if cfg!(windows) {
                        normalized.trim_start_matches(r"\\?\").to_owned()
                    } else {
                        normalized
                    };
                    normalized == document
                }
            }
            _ => return Err(policy_error()),
        };
        // 按原生规则按顺序处理，后续匹配规则覆盖前项，不把任一 false 当成最终禁用。
        if matches {
            enabled = state;
        }
    }
    if !enabled {
        return Err(CommandError::conflict(
            "Codex 用户设置已禁用此 Skill，请先处理原生禁用记录",
        ));
    }
    Ok(())
}

fn policy_error() -> CommandError {
    CommandError::invalid("Codex Skills 用户设置格式或路径无法核实，请先检查原生 TOML")
}
