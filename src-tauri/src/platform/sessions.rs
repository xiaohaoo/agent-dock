use super::{filesystem, tool_paths};
use crate::domain::{CommandError, ErrorCode};
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
};
use zeroize::Zeroizing;

pub(crate) const MAX_FILE_SIZE: u64 = 100 * 1024 * 1024;
const MAX_ENTRIES: usize = 10_000;
const MAX_FILES: usize = 2_000;

pub(crate) struct NativeSessionFile {
    pub tool_id: crate::domain::ToolId,
    pub source_id: String,
    pub source_session_id: String,
    pub path: PathBuf,
    pub file_size: u64,
    pub modified_at: Option<i64>,
}

#[derive(Default)]
pub(crate) struct NativeSessionDiscovery {
    pub file_list: Vec<NativeSessionFile>,
    pub failure_list: Vec<NativeSessionDiscoveryFailure>,
}

pub(crate) struct NativeSessionDiscoveryFailure {
    pub entry_id: Option<String>,
    pub error_code: ErrorCode,
}

impl NativeSessionDiscovery {
    fn inspect<T>(
        &mut self,
        outcome: std::io::Result<T>,
        tool: &str,
        path: &Path,
    ) -> Result<Option<T>, CommandError> {
        match outcome {
            Ok(value) => Ok(Some(value)),
            Err(_) => {
                self.reject(tool, path, ErrorCode::PermissionDenied)?;
                Ok(None)
            }
        }
    }

    fn reject(
        &mut self,
        tool: &str,
        path: &Path,
        error_code: ErrorCode,
    ) -> Result<(), CommandError> {
        if self.failure_list.len() >= 100 {
            return Err(limit());
        }
        self.failure_list.push(NativeSessionDiscoveryFailure {
            entry_id: source_id(tool, path).ok(),
            error_code,
        });
        Ok(())
    }

    fn require_complete(self) -> Result<Vec<NativeSessionFile>, CommandError> {
        if let Some(failure) = self.failure_list.into_iter().next() {
            return Err(CommandError::new(
                failure.error_code,
                "部分原生会话目录项无法核实，请重新发现",
            ));
        }
        Ok(self.file_list)
    }
}

pub(crate) fn claude_root() -> Result<PathBuf, CommandError> {
    let config = tool_paths::resolve(
        &crate::domain::ToolId::ClaudeCode,
        "{claude_config_dir}/settings.json",
    )?;
    Ok(config.with_file_name("projects"))
}

pub(crate) fn codex_root() -> Result<PathBuf, CommandError> {
    Ok(
        tool_paths::resolve(&crate::domain::ToolId::Codex, "{codex_home}/config.toml")?
            .with_file_name("sessions"),
    )
}

pub(crate) fn gemini_root() -> Result<PathBuf, CommandError> {
    Ok(tool_paths::resolve(
        &crate::domain::ToolId::GeminiCli,
        "{gemini_home}/.gemini/settings.json",
    )?
    .with_file_name("tmp"))
}

pub(crate) fn discover(
    tool: &crate::domain::ToolId,
) -> Result<Vec<NativeSessionFile>, CommandError> {
    discover_report(tool)?.require_complete()
}

pub(crate) fn discover_report(
    tool: &crate::domain::ToolId,
) -> Result<NativeSessionDiscovery, CommandError> {
    match tool {
        crate::domain::ToolId::ClaudeCode => discover_claude_report(&claude_root()?),
        crate::domain::ToolId::Codex => discover_codex_report(&codex_root()?),
        crate::domain::ToolId::GeminiCli => discover_gemini_report(&gemini_root()?),
        _ => Err(CommandError::new(
            ErrorCode::UnsupportedVersion,
            "原生会话来源尚未核实",
        )),
    }
}

pub(crate) fn discover_claude(root: &Path) -> Result<Vec<NativeSessionFile>, CommandError> {
    discover_claude_report(root)?.require_complete()
}
pub(crate) fn discover_codex(root: &Path) -> Result<Vec<NativeSessionFile>, CommandError> {
    discover_codex_report(root)?.require_complete()
}
pub(crate) fn discover_gemini(root: &Path) -> Result<Vec<NativeSessionFile>, CommandError> {
    discover_gemini_report(root)?.require_complete()
}

/// 仅枚举项目slug/chats两层；不读取正文、旧JSON、子Agent或其他临时文件。
pub(crate) fn discover_gemini_report(root: &Path) -> Result<NativeSessionDiscovery, CommandError> {
    if !check_directory(root, true)? {
        return Ok(NativeSessionDiscovery::default());
    }
    let root = root.canonicalize().map_err(|_| unavailable())?;
    let mut report = NativeSessionDiscovery::default();
    let mut entry_count = 0;
    for project in fs::read_dir(&root).map_err(|_| unavailable())? {
        entry_count += 1;
        if entry_count > MAX_ENTRIES {
            return Err(limit());
        }
        let Some(project) = report.inspect(project, "gemini_cli", &root)? else {
            continue;
        };
        let Some(metadata) = report.inspect(
            fs::symlink_metadata(project.path()),
            "gemini_cli",
            &project.path(),
        )?
        else {
            continue;
        };
        if filesystem::is_link(&metadata) || !metadata.is_dir() {
            continue;
        }
        let chats = project.path().join("chats");
        let chats_metadata = match fs::symlink_metadata(&chats) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => {
                report.reject("gemini_cli", &chats, ErrorCode::PermissionDenied)?;
                continue;
            }
        };
        if filesystem::is_link(&chats_metadata) || !chats_metadata.is_dir() {
            continue;
        }
        let Some(entry_list) = report.inspect(fs::read_dir(&chats), "gemini_cli", &chats)? else {
            continue;
        };
        for entry in entry_list {
            entry_count += 1;
            if entry_count > MAX_ENTRIES {
                return Err(limit());
            }
            let Some(entry) = report.inspect(entry, "gemini_cli", &chats)? else {
                continue;
            };
            let path = entry.path();
            let Some(metadata) =
                report.inspect(fs::symlink_metadata(&path), "gemini_cli", &path)?
            else {
                continue;
            };
            if filesystem::is_link(&metadata) || !metadata.is_file() {
                continue;
            }
            let Some(stem) = path
                .file_name()
                .and_then(|value| value.to_str())
                .and_then(|value| value.strip_prefix("session-"))
                .and_then(|value| value.strip_suffix(".jsonl"))
            else {
                continue;
            };
            let Some((date, suffix)) = stem
                .get(..16)
                .zip(stem.get(17..))
                .filter(|_| stem.get(16..17) == Some("-"))
            else {
                continue;
            };
            let Some((hour, minute)) = date.get(11..).and_then(|value| value.split_once('-'))
            else {
                continue;
            };
            let date_value = format!("{}T{hour}:{minute}:00Z", date.get(..10).unwrap_or(""));
            if date.get(10..11) != Some("T")
                || crate::domain::session_time::parse_rfc3339_millis(&date_value).is_none()
            {
                continue;
            }
            let short_id = match suffix.split_once('-') {
                Some((collision, short))
                    if !collision.is_empty()
                        && collision.bytes().all(|byte| byte.is_ascii_digit())
                        && collision.parse::<u64>().is_ok_and(|value| value > 0) =>
                {
                    short
                }
                None => suffix,
                _ => continue,
            };
            if short_id.len() != 8 || !short_id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                continue;
            }
            if metadata.len() > MAX_FILE_SIZE {
                report.reject("gemini_cli", &path, ErrorCode::BodyTooLarge)?;
                continue;
            }
            if report.file_list.len() >= MAX_FILES {
                return Err(limit());
            }
            report.file_list.push(NativeSessionFile {
                tool_id: crate::domain::ToolId::GeminiCli,
                source_id: source_id("gemini_cli", &path)?,
                source_session_id: short_id.into(),
                path,
                file_size: metadata.len(),
                modified_at: modified_millis(&metadata),
            });
        }
    }
    report
        .file_list
        .sort_by(|left, right| left.source_id.cmp(&right.source_id));
    Ok(report)
}

pub(crate) fn gemini_project_marker(
    source: &NativeSessionFile,
) -> Result<(String, String), CommandError> {
    let marker = source
        .path
        .parent()
        .and_then(Path::parent)
        .ok_or_else(unavailable)?
        .join(".project_root");
    let mut file = filesystem::open_checked_file(&marker, false, false)?;
    if file.metadata().map_err(|_| unavailable())?.len() > 32_768 {
        return Err(limit());
    }
    let mut bytes = zeroize::Zeroizing::new(Vec::new());
    (&mut file)
        .take(32_769)
        .read_to_end(&mut bytes)
        .map_err(|_| unavailable())?;
    if bytes.len() > 32_768 {
        return Err(limit());
    }
    let value = std::str::from_utf8(&bytes)
        .map_err(|_| unavailable())?
        .trim();
    let normalized = value.replace('\\', "/");
    if value.is_empty()
        || value.chars().any(char::is_control)
        || !Path::new(value).is_absolute()
        || normalized.starts_with("//")
    {
        return Err(unavailable());
    }
    Ok((value.into(), filesystem::sha256_bytes(&bytes)))
}

/// Gemini 文件名只带短ID；恢复预览必须重新核实完整首记录，不能仅比较前缀。
pub(crate) fn session_identity(source: &NativeSessionFile) -> Result<String, CommandError> {
    if source.tool_id != crate::domain::ToolId::GeminiCli {
        return Ok(source.source_session_id.clone());
    }
    let (directory, _) = gemini_project_marker(source)?;
    let (bytes, _) = read_log(&source.path)?;
    let header = bytes
        .split(|byte| *byte == b'\n')
        .next()
        .filter(|line| line.len() <= 1024 * 1024)
        .ok_or_else(unavailable)?;
    let mut parser = crate::domain::session::gemini::GeminiSessionParser::new(
        &source.source_session_id,
        &directory,
    );
    parser.parse_line(header)?;
    parser
        .session_id()
        .map(str::to_owned)
        .ok_or_else(unavailable)
}

/// 只枚举原生年/月/日层级，不遍历其他配置、归档或子 Agent 目录。
pub(crate) fn discover_codex_report(root: &Path) -> Result<NativeSessionDiscovery, CommandError> {
    if !check_directory(root, true)? {
        return Ok(NativeSessionDiscovery::default());
    }
    let root = root.canonicalize().map_err(|_| unavailable())?;
    let mut directory_list = vec![(root, 0_usize)];
    let mut entry_count = 0;
    let mut report = NativeSessionDiscovery::default();
    while let Some((directory, depth)) = directory_list.pop() {
        let entry_list = if depth == 0 {
            Some(fs::read_dir(&directory).map_err(|_| unavailable())?)
        } else {
            report.inspect(fs::read_dir(&directory), "codex", &directory)?
        };
        let Some(entry_list) = entry_list else {
            continue;
        };
        for entry in entry_list {
            entry_count += 1;
            if entry_count > MAX_ENTRIES {
                return Err(limit());
            }
            let Some(entry) = report.inspect(entry, "codex", &directory)? else {
                continue;
            };
            let path = entry.path();
            let Some(metadata) = report.inspect(fs::symlink_metadata(&path), "codex", &path)?
            else {
                continue;
            };
            if filesystem::is_link(&metadata) {
                continue;
            }
            let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            if depth < 3 {
                let expected_length = if depth == 0 { 4 } else { 2 };
                let valid = name.len() == expected_length
                    && name.bytes().all(|byte| byte.is_ascii_digit())
                    && name.parse::<u16>().is_ok_and(|number| match depth {
                        0 => number >= 1000,
                        1 => (1..=12).contains(&number),
                        _ => (1..=31).contains(&number),
                    });
                if metadata.is_dir() && valid {
                    directory_list.push((path, depth + 1));
                }
                continue;
            }
            if !metadata.is_file() || !name.starts_with("rollout-") || !name.ends_with(".jsonl") {
                continue;
            }
            let stem = &name[..name.len() - 6];
            let Some(id_start) = stem.len().checked_sub(36) else {
                continue;
            };
            let Some(session_id) = stem
                .get(id_start..)
                .and_then(|id| uuid::Uuid::parse_str(id).ok())
                .filter(|id| !id.is_nil())
            else {
                continue;
            };
            let Some(prefix) = stem.get(..id_start) else {
                continue;
            };
            let date = format!(
                "{}-{}-{}",
                path.ancestors()
                    .nth(3)
                    .and_then(|p| p.file_name())
                    .and_then(|p| p.to_str())
                    .unwrap_or(""),
                path.ancestors()
                    .nth(2)
                    .and_then(|p| p.file_name())
                    .and_then(|p| p.to_str())
                    .unwrap_or(""),
                path.ancestors()
                    .nth(1)
                    .and_then(|p| p.file_name())
                    .and_then(|p| p.to_str())
                    .unwrap_or("")
            );
            if prefix.len() != 28
                || prefix.get(8..18) != Some(date.as_str())
                || prefix.get(18..19) != Some("T")
                || prefix.get(21..22) != Some("-")
                || prefix.get(24..25) != Some("-")
                || prefix.get(27..) != Some("-")
                || ![(19..21, 23), (22..24, 59), (25..27, 59)]
                    .iter()
                    .all(|(range, maximum)| {
                        prefix.get(range.clone()).is_some_and(|value| {
                            value.bytes().all(|byte| byte.is_ascii_digit())
                                && value.parse::<u8>().is_ok_and(|value| value <= *maximum)
                        })
                    })
            {
                continue;
            }
            if metadata.len() > MAX_FILE_SIZE {
                report.reject("codex", &path, ErrorCode::BodyTooLarge)?;
                continue;
            }
            if report.file_list.len() >= MAX_FILES {
                return Err(limit());
            }
            report.file_list.push(NativeSessionFile {
                tool_id: crate::domain::ToolId::Codex,
                source_id: source_id("codex", &path)?,
                source_session_id: session_id.to_string(),
                path,
                file_size: metadata.len(),
                modified_at: modified_millis(&metadata),
            });
        }
    }
    report
        .file_list
        .sort_by(|left, right| left.source_id.cmp(&right.source_id));
    Ok(report)
}

fn source_id(tool: &str, path: &Path) -> Result<String, CommandError> {
    let identity = path.to_str().ok_or_else(unavailable)?;
    let identity = if cfg!(windows) {
        identity.to_lowercase()
    } else {
        identity.to_owned()
    };
    Ok(format!(
        "native:{tool}:{}",
        filesystem::sha256_bytes(identity.as_bytes())
    ))
}

/// 只枚举已观察到的两层主会话，不递归扫描子 Agent 或任意用户目录。
pub(crate) fn discover_claude_report(root: &Path) -> Result<NativeSessionDiscovery, CommandError> {
    if !check_directory(root, true)? {
        return Ok(NativeSessionDiscovery::default());
    }
    let root = root.canonicalize().map_err(|_| unavailable())?;
    let mut report = NativeSessionDiscovery::default();
    let mut entry_count = 0;
    for project in fs::read_dir(&root).map_err(|_| unavailable())? {
        entry_count += 1;
        if entry_count > MAX_ENTRIES {
            return Err(limit());
        }
        let Some(project) = report.inspect(project, "claude_code", &root)? else {
            continue;
        };
        let Some(metadata) = report.inspect(
            fs::symlink_metadata(project.path()),
            "claude_code",
            &project.path(),
        )?
        else {
            continue;
        };
        if filesystem::is_link(&metadata) || !metadata.is_dir() {
            continue;
        }
        let Some(entry_list) =
            report.inspect(fs::read_dir(project.path()), "claude_code", &project.path())?
        else {
            continue;
        };
        for entry in entry_list {
            entry_count += 1;
            if entry_count > MAX_ENTRIES {
                return Err(limit());
            }
            let Some(entry) = report.inspect(entry, "claude_code", &project.path())? else {
                continue;
            };
            let path = entry.path();
            let Some(metadata) =
                report.inspect(fs::symlink_metadata(&path), "claude_code", &path)?
            else {
                continue;
            };
            if filesystem::is_link(&metadata)
                || !metadata.is_file()
                || path.extension().and_then(|value| value.to_str()) != Some("jsonl")
            {
                continue;
            }
            let Some(session_id) = path
                .file_stem()
                .and_then(|value| value.to_str())
                .and_then(|value| uuid::Uuid::parse_str(value).ok())
            else {
                continue;
            };
            if session_id.is_nil() {
                continue;
            }
            if metadata.len() > MAX_FILE_SIZE {
                report.reject("claude_code", &path, ErrorCode::BodyTooLarge)?;
                continue;
            }
            if report.file_list.len() >= MAX_FILES {
                return Err(limit());
            }
            report.file_list.push(NativeSessionFile {
                tool_id: crate::domain::ToolId::ClaudeCode,
                source_id: source_id("claude_code", &path)?,
                source_session_id: session_id.to_string(),
                path,
                file_size: metadata.len(),
                modified_at: modified_millis(&metadata),
            });
        }
    }
    report
        .file_list
        .sort_by(|left, right| left.source_id.cmp(&right.source_id));
    Ok(report)
}

pub(crate) fn read_log(path: &Path) -> Result<(Zeroizing<Vec<u8>>, Option<i64>), CommandError> {
    let metadata = fs::symlink_metadata(path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            CommandError::not_found("会话日志不存在或不可访问")
        } else {
            unavailable()
        }
    })?;
    if filesystem::is_link(&metadata) || !metadata.is_file() {
        return Err(CommandError::new(
            ErrorCode::PathConflict,
            "会话日志必须是普通文件",
        ));
    }
    // 共用检查覆盖全部祖先、Windows reparse point、硬链接和有界句柄读取。
    let mut file = filesystem::open_checked_file(path, false, false)?;
    let before = file.metadata().map_err(|_| unavailable())?;
    if before.len() > MAX_FILE_SIZE {
        return Err(limit());
    }
    let mut bytes = Zeroizing::new(Vec::new());
    (&mut file)
        .take(MAX_FILE_SIZE + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| unavailable())?;
    let after = file.metadata().map_err(|_| unavailable())?;
    if bytes.len() as u64 > MAX_FILE_SIZE {
        return Err(limit());
    }
    if before.len() != after.len()
        || before.modified().ok() != after.modified().ok()
        || bytes.len() as u64 != after.len()
    {
        return Err(CommandError::conflict("会话日志读取期间发生变化，请重试"));
    }
    Ok((bytes, modified_millis(&after)))
}

fn check_directory(path: &Path, allow_missing: bool) -> Result<bool, CommandError> {
    if !path.is_absolute()
        || path.components().any(|part| {
            matches!(
                part,
                std::path::Component::ParentDir | std::path::Component::CurDir
            )
        })
    {
        return Err(CommandError::invalid(
            "原生会话根必须是没有相对分量的绝对目录",
        ));
    }
    #[cfg(windows)]
    if path.components().any(|part| matches!(part, std::path::Component::Prefix(prefix) if !matches!(prefix.kind(), std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)))) {
        return Err(CommandError::new(ErrorCode::PathConflict, "原生会话来源目前仅支持本机磁盘"));
    }
    for ancestor in path.ancestors() {
        match fs::symlink_metadata(ancestor) {
            Ok(metadata) if filesystem::is_link(&metadata) || !metadata.is_dir() => {
                return Err(CommandError::new(
                    ErrorCode::PathConflict,
                    "会话目录不能包含链接或非目录节点",
                ));
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound && allow_missing => {}
            Err(_) => return Err(unavailable()),
        }
    }
    Ok(path.exists())
}

fn modified_millis(metadata: &fs::Metadata) -> Option<i64> {
    metadata
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_millis()
        .try_into()
        .ok()
}
fn unavailable() -> CommandError {
    CommandError::new(ErrorCode::PermissionDenied, "无法安全读取原生会话来源")
}
fn limit() -> CommandError {
    CommandError::new(
        ErrorCode::BodyTooLarge,
        "会话来源超过文件大小或发现数量上限",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_discovery_entry_io_errors_are_bounded_and_exclude_raw_error_text() {
        let mut report = NativeSessionDiscovery::default();
        let path = Path::new("private-project/log.jsonl");
        for _ in 0..100 {
            assert!(
                report
                    .inspect::<()>(
                        Err(std::io::Error::new(
                            std::io::ErrorKind::PermissionDenied,
                            "secret-path-and-token"
                        )),
                        "codex",
                        path
                    )
                    .unwrap()
                    .is_none()
            );
        }
        assert_eq!(report.failure_list.len(), 100);
        assert!(
            report
                .failure_list
                .iter()
                .all(|item| matches!(item.error_code, ErrorCode::PermissionDenied))
        );
        assert!(report.failure_list.iter().all(
            |item| item.entry_id.as_deref() == Some(source_id("codex", path).unwrap().as_str())
        ));
        assert_eq!(report.inspect(Ok(42), "codex", path).unwrap(), Some(42));
        let failure = report
            .inspect::<()>(
                Err(std::io::Error::from(std::io::ErrorKind::NotFound)),
                "codex",
                path,
            )
            .unwrap_err();
        assert!(matches!(failure.code, ErrorCode::BodyTooLarge));
        assert!(!failure.message.contains("secret-path-and-token"));
    }
}
