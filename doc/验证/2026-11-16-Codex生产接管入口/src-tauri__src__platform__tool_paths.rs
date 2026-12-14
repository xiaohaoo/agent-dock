use crate::domain::{CommandError, ToolId};
use std::path::PathBuf;

pub fn current_platform() -> &'static str {
    if cfg!(windows) {
        "windows"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else {
        "linux"
    }
}

/// 原生路由目前仅取得显式覆盖目录的 Windows Codex 证据。
pub(crate) fn resolve_routing(tool: &ToolId, template: &str) -> Result<PathBuf, CommandError> {
    if current_platform() != "windows"
        || *tool != ToolId::Codex
        || template != "{codex_home}/config.toml"
        || std::env::var_os("CODEX_HOME").is_none_or(|value| value.is_empty())
    {
        return Err(CommandError::new(
            crate::domain::ErrorCode::UnsupportedVersion,
            "原生路由仅支持 Windows Codex 0.162.1 和显式绝对 CODEX_HOME",
        ));
    }
    resolve(tool, template)
}

/// 模板来自编译期契约，只解析已声明的占位符，不接受前端传入路径。
pub fn resolve(tool: &ToolId, template: &str) -> Result<PathBuf, CommandError> {
    let user_root = if cfg!(windows) {
        std::env::var_os("USERPROFILE")
    } else {
        std::env::var_os("HOME")
    };
    match (tool, template) {
        (
            ToolId::ClaudeCode,
            template @ ("{claude_config_dir}/.claude.json"
            | "{claude_config_dir}/CLAUDE.md"
            | "{claude_config_dir}/skills"),
        ) => {
            // 本轮只核实显式覆盖目录，不将用户默认文件位置推断为已验收写入范围。
            let root = std::env::var_os("CLAUDE_CONFIG_DIR")
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
                .ok_or_else(|| {
                    CommandError::new(
                        crate::domain::ErrorCode::UnsupportedVersion,
                        "资源同步当前需要显式配置 CLAUDE_CONFIG_DIR；默认用户路径尚未开放",
                    )
                })?;
            if !root.is_absolute() {
                return Err(CommandError::invalid("CLAUDE_CONFIG_DIR 必须使用绝对路径"));
            }
            Ok(root.join(if template.ends_with("/skills") {
                "skills"
            } else if template.ends_with("CLAUDE.md") {
                "CLAUDE.md"
            } else {
                ".claude.json"
            }))
        }
        (ToolId::ClaudeCode, "{claude_config_dir}/settings.json") => {
            let root = std::env::var_os("CLAUDE_CONFIG_DIR")
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
                .or_else(|| user_root.map(|value| PathBuf::from(value).join(".claude")))
                .ok_or_else(|| CommandError::not_found("无法确定 Claude Code 配置目录"))?;
            if !root.is_absolute() {
                return Err(CommandError::invalid("CLAUDE_CONFIG_DIR 必须使用绝对路径"));
            }
            Ok(root.join("settings.json"))
        }
        (
            ToolId::GeminiCli,
            template @ ("{gemini_home}/.gemini/GEMINI.md" | "{gemini_home}/.gemini/skills"),
        ) => {
            let root = std::env::var_os("GEMINI_CLI_HOME")
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
                .ok_or_else(|| {
                    CommandError::new(
                        crate::domain::ErrorCode::UnsupportedVersion,
                        "资源同步需要显式配置 GEMINI_CLI_HOME；默认路径尚未开放",
                    )
                })?;
            if !root.is_absolute() {
                return Err(CommandError::invalid("GEMINI_CLI_HOME 必须使用绝对路径"));
            }
            Ok(root.join(if template.ends_with("/skills") {
                ".gemini/skills"
            } else {
                ".gemini/GEMINI.md"
            }))
        }
        (ToolId::Codex, template @ ("{codex_home}/AGENTS.md" | "{codex_home}/skills")) => {
            let root = std::env::var_os("CODEX_HOME")
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
                .ok_or_else(|| {
                    CommandError::new(
                        crate::domain::ErrorCode::UnsupportedVersion,
                        "资源同步需要显式配置 CODEX_HOME；默认路径尚未开放",
                    )
                })?;
            if !root.is_absolute() {
                return Err(CommandError::invalid("CODEX_HOME 必须使用绝对路径"));
            }
            Ok(root.join(if template.ends_with("/skills") {
                "skills"
            } else {
                "AGENTS.md"
            }))
        }
        (ToolId::Codex, "{codex_home}/config.toml") => {
            let root = std::env::var_os("CODEX_HOME")
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
                .or_else(|| user_root.map(|value| PathBuf::from(value).join(".codex")))
                .ok_or_else(|| CommandError::not_found("无法确定 Codex 配置目录"))?;
            if !root.is_absolute() {
                return Err(CommandError::invalid("CODEX_HOME 必须使用绝对路径"));
            }
            Ok(root.join("config.toml"))
        }
        (ToolId::Hermes, "{user_profile}/.hermes/memories")
        | (ToolId::Hermes, "{hermes_home}/memories") => {
            let root = std::env::var_os("HERMES_HOME")
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
                .or_else(|| user_root.map(|value| PathBuf::from(value).join(".hermes")))
                .ok_or_else(|| CommandError::not_found("无法确定 Hermes 用户目录"))?;
            if !root.is_absolute() {
                return Err(CommandError::invalid("HERMES_HOME 必须使用绝对路径"));
            }
            Ok(root.join("memories"))
        }
        (
            ToolId::GeminiCli,
            "{gemini_home}/.gemini/.env" | "{gemini_home}/.gemini/settings.json",
        ) => {
            let root = std::env::var_os("GEMINI_CLI_HOME")
                .filter(|value| !value.is_empty())
                .or(user_root)
                .map(PathBuf::from)
                .ok_or_else(|| CommandError::not_found("无法确定 Gemini CLI 用户目录"))?;
            if !root.is_absolute() {
                return Err(CommandError::invalid("GEMINI_CLI_HOME 必须使用绝对路径"));
            }
            Ok(root.join(if template.ends_with("settings.json") {
                ".gemini/settings.json"
            } else {
                ".gemini/.env"
            }))
        }
        _ => Err(CommandError::new(
            crate::domain::ErrorCode::UnsupportedVersion,
            "配置路径尚未取得来源证据",
        )),
    }
}

/// 核对固定指令文件名；Codex 的覆盖文件存在时，即使为空或不可读也不能报同步成功。
pub(crate) fn verify_prompt_target(
    tool: &ToolId,
    target: &std::path::Path,
) -> Result<(), CommandError> {
    let expected_name = match tool {
        ToolId::Codex => "AGENTS.md",
        ToolId::GeminiCli => "GEMINI.md",
        _ => return Ok(()),
    };
    let file_name = target.file_name().and_then(|name| name.to_str());
    // Windows 的锁和归属统一为小写规范路径，文件名校验采用同一文件系统语义。
    #[cfg(windows)]
    let is_expected_name = file_name.is_some_and(|name| name.eq_ignore_ascii_case(expected_name));
    #[cfg(not(windows))]
    let is_expected_name = file_name == Some(expected_name);
    if !is_expected_name {
        return Err(CommandError::invalid("用户 Prompt 文件名与工具目标不符"));
    }
    if *tool != ToolId::Codex {
        return Ok(());
    }
    match std::fs::symlink_metadata(target.with_file_name("AGENTS.override.md")) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(CommandError::new(
            crate::domain::ErrorCode::PermissionDenied,
            "无法核实 Codex override 指令文件",
        )),
        Ok(_) => Err(CommandError::conflict(
            "存在 AGENTS.override.md，会替代 AGENTS.md；请先明确处理覆盖文件再同步",
        )),
    }
}
