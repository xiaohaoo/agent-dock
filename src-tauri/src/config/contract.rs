use crate::domain::{AuthType, CapabilityState, CommandError, ErrorCode, Protocol, ToolId};
use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolContract {
    pub tool_id: ToolId,
    pub contract_version: u32,
    pub verified_versions: Vec<String>,
    pub verification_date: String,
    pub verification_sources: Vec<String>,
    pub config_format: String,
    pub requires_restart: String,
    pub capabilities: Capabilities,
    #[serde(default)]
    pub session_restore_executable: Option<String>,
    #[serde(default)]
    pub session_restore_arguments: Option<Vec<String>>,
    #[serde(default)]
    pub session_source: Option<SessionSourceContract>,
    pub route_path_strategy: String,
    pub route_base_url_template: String,
    pub route_suffix_strategy: String,
    pub route_suffix_template: String,
    pub route_auth: String,
    pub route_auth_header: String,
    pub route_api_key_path: Vec<String>,
    pub route_token_slot: String,
    pub replay_policy: String,
    pub idempotency_header: String,
    pub redirect_policy: String,
    pub paths: Vec<PathContract>,
    pub managed_fields: Vec<ManagedField>,
    #[serde(default)]
    pub direct_provider_profiles: Vec<DirectProviderProfile>,
    #[serde(default)]
    pub direct_companion: Option<DirectCompanionContract>,
    #[serde(default)]
    pub mcp_user_projection: Option<McpUserProjectionContract>,
    #[serde(default)]
    pub prompt_user_projection: Option<PromptUserProjectionContract>,
    #[serde(default)]
    pub skills_user_projection: Option<SkillsUserProjectionContract>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillsUserProjectionContract {
    pub platform: String,
    pub path_template: String,
    pub format: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PromptUserProjectionContract {
    pub platform: String,
    pub path_template: String,
    pub target_path: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct McpUserProjectionContract {
    pub platform: String,
    pub path_template: String,
    pub path_id: String,
    pub format: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionSourceContract {
    pub format: String,
    pub platform: String,
    pub path_template: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DirectCompanionContract {
    pub kind: String,
    pub path_id: String,
    pub path_template: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DirectProviderProfile {
    pub protocol: Protocol,
    pub auth_type: AuthType,
    pub base_url_path: Vec<String>,
    pub model_path: Vec<String>,
    pub credential_path: Vec<String>,
    #[serde(default)]
    pub clear_secret_path_list: Vec<Vec<String>>,
    #[serde(default)]
    pub empty_secret_path_list: Vec<Vec<String>>,
    #[serde(default)]
    pub blocked_field_path_list: Vec<Vec<String>>,
    #[serde(default)]
    pub literal_field_list: Vec<DirectLiteralField>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DirectLiteralField {
    pub key_path: Vec<String>,
    pub value: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Capabilities {
    pub direct: CapabilityState,
    pub routing: CapabilityState,
    pub aggregation: CapabilityState,
    pub mcp: CapabilityState,
    pub prompt: CapabilityState,
    pub skills: CapabilityState,
    pub sessions: CapabilityState,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PathContract {
    pub platform: String,
    pub kind: String,
    pub path_template: String,
    pub priority: u32,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManagedField {
    pub mode: String,
    pub key_path: Vec<String>,
    pub value_type: String,
    pub secret_slot: String,
}

impl ToolContract {
    pub(crate) fn verify_observed_version(
        &self,
        version: Option<&str>,
    ) -> Result<(), CommandError> {
        if !version.is_some_and(|version| {
            self.verified_versions
                .iter()
                .any(|verified| verified == version)
        }) || self.verification_date.is_empty()
            || self.verification_sources.is_empty()
        {
            return Err(CommandError::new(
                ErrorCode::UnsupportedVersion,
                "工具版本未知、安装不唯一或不在精确核实范围内",
            ));
        }
        Ok(())
    }

    pub fn parse(source: &str) -> Result<Self, CommandError> {
        let contract: Self = toml_edit::de::from_str(source)
            .map_err(|_| CommandError::new(ErrorCode::ParseFailed, "编译期工具契约格式无效"))?;
        if contract.contract_version == 0
            || !["json", "toml", "yaml", "markdown", "dotenv"]
                .contains(&contract.config_format.as_str())
            || !["unknown", "yes", "no"].contains(&contract.requires_restart.as_str())
            || ![
                "contract_defined",
                "native_suffix",
                "dedicated_port",
                "unverified",
            ]
            .contains(&contract.route_path_strategy.as_str())
            || !["header_token", "api_key_token", "loopback_untrusted"]
                .contains(&contract.route_auth.as_str())
            || !["never", "idempotent_only", "idempotency_key"]
                .contains(&contract.replay_policy.as_str())
            || contract.redirect_policy != "reject"
        {
            return Err(CommandError::new(
                ErrorCode::InvalidInput,
                "工具契约边界无效",
            ));
        }
        if let Some(mcp) = &contract.mcp_user_projection {
            if !matches!(
                (
                    &contract.tool_id,
                    mcp.path_template.as_str(),
                    mcp.path_id.as_str(),
                    mcp.format.as_str()
                ),
                (
                    ToolId::ClaudeCode,
                    "{claude_config_dir}/.claude.json",
                    "claude_code.mcp_user",
                    "claude_user_mcp_v1"
                ) | (
                    ToolId::GeminiCli,
                    "{gemini_home}/.gemini/settings.json",
                    "gemini_cli.auth_settings",
                    "gemini_user_mcp_v1"
                ) | (
                    ToolId::Codex,
                    "{codex_home}/config.toml",
                    "codex.config",
                    "codex_user_mcp_v1"
                )
            ) || mcp.platform != "windows"
                || contract.capabilities.mcp != CapabilityState::Verified
            {
                return Err(CommandError::invalid("MCP 原生投影契约尚未核实"));
            }
        }
        if let Some(prompt) = &contract.prompt_user_projection {
            if !matches!(
                (
                    &contract.tool_id,
                    prompt.path_template.as_str(),
                    prompt.target_path.as_str()
                ),
                (
                    ToolId::ClaudeCode,
                    "{claude_config_dir}/CLAUDE.md",
                    "CLAUDE.md"
                ) | (ToolId::Codex, "{codex_home}/AGENTS.md", "AGENTS.md")
                    | (
                        ToolId::GeminiCli,
                        "{gemini_home}/.gemini/GEMINI.md",
                        "GEMINI.md"
                    )
            ) || prompt.platform != "windows"
                || contract.capabilities.prompt != CapabilityState::Verified
            {
                return Err(CommandError::invalid("Prompt 原生投影契约尚未核实"));
            }
        }
        if let Some(skills) = &contract.skills_user_projection {
            if skills.platform != "windows"
                || !matches!(
                    (
                        &contract.tool_id,
                        skills.path_template.as_str(),
                        skills.format.as_str()
                    ),
                    (
                        ToolId::ClaudeCode,
                        "{claude_config_dir}/skills",
                        "claude_skill_markdown_v1"
                    ) | (
                        ToolId::GeminiCli,
                        "{gemini_home}/.gemini/skills",
                        "gemini_skill_markdown_v1"
                    ) | (
                        ToolId::Codex,
                        "{codex_home}/skills",
                        "codex_skill_markdown_v1"
                    )
                )
                || contract.capabilities.skills != CapabilityState::Verified
            {
                return Err(CommandError::invalid("Skills 原生投影契约尚未核实"));
            }
        }
        let has_verified_capability = [
            &contract.capabilities.direct,
            &contract.capabilities.routing,
            &contract.capabilities.aggregation,
            &contract.capabilities.mcp,
            &contract.capabilities.prompt,
            &contract.capabilities.skills,
            &contract.capabilities.sessions,
        ]
        .into_iter()
        .any(|state| *state == CapabilityState::Verified);
        if has_verified_capability
            && (contract.verified_versions.is_empty()
                || contract.verification_date.is_empty()
                || contract.verification_sources.is_empty())
        {
            return Err(CommandError::new(
                ErrorCode::InvalidInput,
                "缺少版本证据的契约不能声明可写能力",
            ));
        }
        let expected_base = format!(
            "http://127.0.0.1:{{port}}/agent-dock/{}",
            contract.tool_id.as_str()
        );
        if contract.route_base_url_template != expected_base
            || contract.route_suffix_strategy != "tool_declared"
            || contract.route_suffix_template.contains("..")
            || contract.route_suffix_template.contains('?')
            || contract.route_suffix_template.contains('#')
            || contract.route_token_slot.is_empty()
        {
            return Err(CommandError::invalid(
                "路由模板必须使用固定回环归属和已声明后缀",
            ));
        }
        match contract.route_auth.as_str() {
            "header_token"
                if contract.route_auth_header.is_empty()
                    || !contract
                        .route_auth_header
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-') =>
            {
                return Err(CommandError::invalid("路由认证 Header 名无效"));
            }
            "api_key_token" if contract.route_api_key_path.is_empty() => {
                return Err(CommandError::invalid("路由认证 API Key 槽位缺失"));
            }
            _ => {}
        }
        if contract.replay_policy == "idempotency_key" && contract.idempotency_header.is_empty() {
            return Err(CommandError::invalid(
                "缺少幂等 Header 的契约不能声明可重放",
            ));
        }
        for path in &contract.paths {
            if !["windows", "macos", "linux"].contains(&path.platform.as_str())
                || path.kind != "user"
                || path.priority == 0
                || path.path_template.is_empty()
            {
                return Err(CommandError::invalid("工具配置路径合同无效"));
            }
        }
        for field in &contract.managed_fields {
            if !["direct", "routing", "aggregation"].contains(&field.mode.as_str())
                || field.key_path.is_empty()
                || (contract.config_format == "dotenv"
                    && (field.key_path.len() != 1
                        || field.key_path[0].is_empty()
                        || !field.key_path[0]
                            .bytes()
                            .all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte))))
                || !["url", "string", "model", "secret"].contains(&field.value_type.as_str())
                || (field.value_type == "secret" && field.secret_slot.is_empty())
            {
                return Err(CommandError::invalid("工具受管字段合同无效"));
            }
        }
        for (index, profile) in contract.direct_provider_profiles.iter().enumerate() {
            profile.validate(&contract)?;
            if contract.direct_provider_profiles[..index]
                .iter()
                .any(|other| {
                    other.protocol == profile.protocol && other.auth_type == profile.auth_type
                })
            {
                return Err(CommandError::invalid("直连协议及认证类型投影声明重复"));
            }
        }
        if let Some(companion) = &contract.direct_companion {
            if contract.tool_id != ToolId::GeminiCli
                || companion.kind != "gemini_api_key"
                || companion.path_id != "gemini_cli.auth_settings"
                || companion.path_template != "{gemini_home}/.gemini/settings.json"
            {
                return Err(CommandError::invalid("尚未核实的直连伴随文件契约"));
            }
        }
        if contract
            .session_restore_executable
            .as_ref()
            .is_some_and(|value| value.is_empty() || value.chars().any(char::is_control))
            || contract
                .session_restore_arguments
                .as_ref()
                .is_some_and(|argument_list| {
                    argument_list.is_empty()
                        || argument_list
                            .iter()
                            .map(|value| value.matches("{session_id}").count())
                            .sum::<usize>()
                            != 1
                        || argument_list.iter().any(|value| {
                            value.is_empty()
                                || value.chars().any(char::is_control)
                                || value.matches("{session_id}").count() > 1
                        })
                })
            || contract.session_restore_executable.is_some()
                != contract.session_restore_arguments.is_some()
        {
            return Err(CommandError::invalid("会话恢复命令契约无效"));
        }
        if let Some(source) = &contract.session_source {
            let known_source = match contract.tool_id {
                ToolId::ClaudeCode => {
                    source.format == "claude_code_jsonl_v1"
                        && source.path_template == "{claude_config_dir}/projects"
                        && contract.verified_versions == ["2.1.220"]
                }
                ToolId::Codex => {
                    source.format == "codex_rollout_jsonl_v1"
                        && source.path_template == "{codex_home}/sessions"
                        && contract.verified_versions == ["0.162.1"]
                }
                ToolId::GeminiCli => {
                    source.format == "gemini_chat_jsonl_v1"
                        && source.path_template == "{gemini_home}/.gemini/tmp"
                        && contract.verified_versions == ["0.64.0"]
                }
                _ => false,
            };
            if !known_source || source.platform != "windows" {
                return Err(CommandError::invalid("尚未核实的原生会话来源契约"));
            }
        }
        Ok(contract)
    }
}

impl DirectProviderProfile {
    pub(crate) fn validate(&self, contract: &ToolContract) -> Result<(), CommandError> {
        if self.auth_type != AuthType::ApiKey {
            return Err(CommandError::new(
                ErrorCode::UnsupportedVersion,
                "直连投影尚未核实此认证类型",
            ));
        }
        let mut path_list = vec![
            (&self.base_url_path, "url"),
            (&self.model_path, "model"),
            (&self.credential_path, "secret"),
        ];
        path_list.extend(
            self.clear_secret_path_list
                .iter()
                .map(|path| (path, "secret")),
        );
        path_list.extend(
            self.empty_secret_path_list
                .iter()
                .map(|path| (path, "secret")),
        );
        path_list.extend(
            self.literal_field_list
                .iter()
                .map(|field| (&field.key_path, "string")),
        );
        for (index, (path, kind)) in path_list.iter().enumerate() {
            if path.is_empty()
                || path
                    .iter()
                    .any(|key| key.is_empty() || key.chars().any(char::is_control))
                || !contract.managed_fields.iter().any(|field| {
                    field.mode == "direct"
                        && &field.key_path == *path
                        && field.value_type == *kind
                        && (*kind != "secret" || field.secret_slot == "api_key")
                })
                || path_list[..index]
                    .iter()
                    .any(|(other, _)| path.starts_with(other) || other.starts_with(path))
            {
                return Err(CommandError::invalid("直连投影路径越界、重复或互相包含"));
            }
        }
        if self
            .literal_field_list
            .iter()
            .any(|field| field.value.len() > 4096 || field.value.chars().any(char::is_control))
        {
            return Err(CommandError::invalid("直连投影固定字段无效"));
        }
        if self.blocked_field_path_list.len() > 32
            || self
                .blocked_field_path_list
                .iter()
                .enumerate()
                .any(|(index, path)| {
                    path.is_empty()
                        || path
                            .iter()
                            .any(|key| key.is_empty() || key.chars().any(char::is_control))
                        || self.blocked_field_path_list[..index].contains(path)
                        || path_list.iter().any(|(managed, _)| {
                            path.starts_with(managed) || managed.starts_with(path)
                        })
                })
        {
            return Err(CommandError::invalid("直连互斥字段声明无效"));
        }
        Ok(())
    }
}

pub fn catalog() -> Result<Vec<ToolContract>, CommandError> {
    [
        include_str!("../../contracts/tools/claude_code.toml"),
        include_str!("../../contracts/tools/claude_desktop.toml"),
        include_str!("../../contracts/tools/codex.toml"),
        include_str!("../../contracts/tools/gemini_cli.toml"),
        include_str!("../../contracts/tools/grok_build.toml"),
        include_str!("../../contracts/tools/open_code.toml"),
        include_str!("../../contracts/tools/open_claw.toml"),
        include_str!("../../contracts/tools/hermes.toml"),
        include_str!("../../contracts/tools/pi.toml"),
        include_str!("../../contracts/tools/minimax_code.toml"),
    ]
    .into_iter()
    .map(ToolContract::parse)
    .collect()
}
