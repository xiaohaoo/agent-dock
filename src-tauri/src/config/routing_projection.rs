use super::{
    contract::{ManagedField, ToolContract},
    reader,
    writer::{self, ProjectedField},
};
use crate::{
    domain::{CapabilityState, CommandError, ErrorCode, ToolConfigFieldDiff, ToolId},
    platform::{credential::SecretValue, filesystem::sha256_bytes},
};
use zeroize::Zeroizing;

const FIELD_PATH_LIST: [&[&str]; 6] = [
    &["model"],
    &["model_provider"],
    &["model_providers", "agent_dock", "name"],
    &["model_providers", "agent_dock", "base_url"],
    &["model_providers", "agent_dock", "wire_api"],
    &["model_providers", "agent_dock", "experimental_bearer_token"],
];

/// 只生成配置字节；调用方必须持有令牌/目标锁并登记加密接管恢复点后才能发布。
pub(crate) struct CodexRoutingProjection<'a> {
    contract: &'a ToolContract,
    field_list: Vec<ManagedField>,
    endpoint: String,
    model: &'a str,
    token: &'a SecretValue,
}

impl<'a> CodexRoutingProjection<'a> {
    pub(crate) fn new(
        contract: &'a ToolContract,
        observed_version: &str,
        port: u16,
        model: &'a str,
        token: &'a SecretValue,
    ) -> Result<Self, CommandError> {
        contract.verify_observed_version(Some(observed_version))?;
        if contract.tool_id != ToolId::Codex
            || observed_version != "0.162.1"
            || contract.config_format != "toml"
            || contract.capabilities.routing != CapabilityState::Verified
            || contract.route_path_strategy != "contract_defined"
            || contract.route_base_url_template != "http://127.0.0.1:{port}/agent-dock/codex"
            || contract.route_suffix_strategy != "tool_declared"
            || contract.route_suffix_template != "/v1/responses"
            || contract.route_auth != "api_key_token"
            || !contract
                .route_auth_header
                .eq_ignore_ascii_case("authorization")
            || contract
                .route_api_key_path
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>()
                != FIELD_PATH_LIST[5]
            || contract.direct_companion.is_some()
        {
            return Err(CommandError::new(
                ErrorCode::UnsupportedVersion,
                "Codex路由原生投影契约尚未核实",
            ));
        }
        if !(1024..=65535).contains(&port)
            || model.is_empty()
            || model.len() > 256
            || model.trim() != model
            || model.chars().any(char::is_control)
        {
            return Err(CommandError::invalid("路由模型或端口无效"));
        }
        if token.bytes().len() != 64
            || !token
                .bytes()
                .iter()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(byte))
        {
            return Err(CommandError::new(
                ErrorCode::CredentialConflict,
                "路由令牌格式不符合独立随机令牌合同",
            ));
        }
        let mut field_list = Vec::new();
        for (index, path) in FIELD_PATH_LIST.iter().enumerate() {
            let kind = match index {
                0 => "model",
                3 => "url",
                5 => "secret",
                _ => "string",
            };
            let mut candidate_list = contract.managed_fields.iter().filter(|field| {
                field
                    .key_path
                    .iter()
                    .map(String::as_str)
                    .collect::<Vec<_>>()
                    == *path
            });
            let field = candidate_list
                .next()
                .ok_or_else(|| CommandError::invalid("路由投影缺少受管字段"))?;
            if candidate_list.next().is_some()
                || field.value_type != kind
                || (index == 5 && field.secret_slot != "api_key")
            {
                return Err(CommandError::invalid("路由投影字段合同重复或类型不符"));
            }
            field_list.push(ManagedField {
                mode: "routing".into(),
                key_path: field.key_path.clone(),
                value_type: field.value_type.clone(),
                secret_slot: field.secret_slot.clone(),
            });
        }
        Ok(Self {
            contract,
            field_list,
            endpoint: format!("http://127.0.0.1:{port}/agent-dock/codex/v1"),
            model,
            token,
        })
    }

    fn validate_source(&self, source: &[u8]) -> Result<(), CommandError> {
        let document = parse(source)?;
        for path in FIELD_PATH_LIST {
            let mut parent = &document;
            for key in &path[..path.len() - 1] {
                let Some(next) = parent.get(*key) else {
                    break;
                };
                if !next.is_object() {
                    return Err(CommandError::new(
                        ErrorCode::UnsupportedFormat,
                        "原生受管字段父节点必须为表",
                    ));
                }
                parent = next;
            }
            let item = path
                .iter()
                .try_fold(&document, |current, key| current.get(*key));
            if item.is_some_and(|item| !item.is_string()) {
                return Err(CommandError::new(
                    ErrorCode::UnsupportedFormat,
                    "原生受管字段必须为字符串或缺失",
                ));
            }
        }
        // 这些字段能改变认证、模型选择或传输方式，出现后不能按旧接管意图覆盖。
        let blocked_path_list: [&[&str]; 9] = [
            &["profile"],
            &["model_providers", "agent_dock", "env_key"],
            &["model_providers", "agent_dock", "requires_openai_auth"],
            &["model_providers", "agent_dock", "auth"],
            &["model_providers", "agent_dock", "http_headers"],
            &["model_providers", "agent_dock", "env_http_headers"],
            &["model_providers", "agent_dock", "query_params"],
            &["model_providers", "agent_dock", "supports_websockets"],
            &["model_providers", "agent_dock", "websocket_base_url"],
        ];
        if blocked_path_list.iter().any(|path| {
            path.iter()
                .try_fold(&document, |current, key| current.get(*key))
                .is_some()
        }) {
            return Err(CommandError::new(
                ErrorCode::UnsupportedVersion,
                "原生配置包含未接入路由的认证或传输覆盖",
            ));
        }
        Ok(())
    }

    pub(crate) fn merge(&self, source: &[u8]) -> Result<SecretValue, CommandError> {
        self.validate_source(source)?;
        let token = std::str::from_utf8(self.token.bytes())
            .map_err(|_| CommandError::invalid("路由令牌编码无效"))?;
        let value_list = [
            self.model,
            "agent_dock",
            "Agent Dock",
            &self.endpoint,
            "responses",
            token,
        ];
        let patch_list = self
            .field_list
            .iter()
            .zip(value_list)
            .map(|(field, value)| ProjectedField {
                key_path: &field.key_path,
                value: Some(value),
            })
            .collect::<Vec<_>>();
        let output = SecretValue::new(writer::merge_projected_fields(
            &self.contract.config_format,
            source,
            &patch_list,
        )?);
        let fingerprint_list =
            reader::read_field_fingerprints("toml", output.bytes(), &self.field_list)?;
        for (fingerprint, value) in fingerprint_list.iter().zip(value_list) {
            let encoded = Zeroizing::new(
                serde_json::to_vec(&(true, Some(value)))
                    .map_err(|_| CommandError::internal("投影指纹无法编码"))?,
            );
            if fingerprint != &sha256_bytes(&encoded) {
                return Err(CommandError::conflict("路由原生字段读回不一致"));
            }
        }
        Ok(output)
    }

    pub(crate) fn preview(&self, source: &[u8]) -> Result<Vec<ToolConfigFieldDiff>, CommandError> {
        let output = self.merge(source)?;
        self.diff(source, output.bytes())
    }

    pub(crate) fn preview_restore(
        &self,
        baseline: &[u8],
        source: &[u8],
    ) -> Result<Vec<ToolConfigFieldDiff>, CommandError> {
        let output = self.restore(baseline, source)?;
        self.diff(source, output.bytes())
    }

    fn diff(&self, source: &[u8], output: &[u8]) -> Result<Vec<ToolConfigFieldDiff>, CommandError> {
        let before_list = reader::read_fields("toml", source, &self.field_list)?;
        let after_list = reader::read_fields("toml", output, &self.field_list)?;
        let before_fingerprint_list =
            reader::read_field_fingerprints("toml", source, &self.field_list)?;
        let after_fingerprint_list =
            reader::read_field_fingerprints("toml", output, &self.field_list)?;
        Ok(before_list
            .into_iter()
            .zip(after_list)
            .enumerate()
            .map(|(index, (before, after))| ToolConfigFieldDiff {
                key_path: before.key_path,
                before: before.value,
                after: after.value,
                changed: before_fingerprint_list[index] != after_fingerprint_list[index],
                redacted: before.redacted || after.redacted,
            })
            .collect())
    }

    pub(crate) fn restore(
        &self,
        baseline: &[u8],
        current: &[u8],
    ) -> Result<SecretValue, CommandError> {
        self.validate_source(baseline)?;
        self.validate_source(current)?;
        let before_fingerprint_list =
            reader::read_field_fingerprints("toml", baseline, &self.field_list)?;
        let current_fingerprint_list =
            reader::read_field_fingerprints("toml", current, &self.field_list)?;
        if before_fingerprint_list == current_fingerprint_list {
            return Ok(SecretValue::new(current.to_vec()));
        }
        let projected = self.merge(baseline)?;
        if current_fingerprint_list
            != reader::read_field_fingerprints("toml", projected.bytes(), &self.field_list)?
        {
            return Err(CommandError::new(
                ErrorCode::ExternalModified,
                "路由受管字段已变化，停止恢复并保留当前文件",
            ));
        }
        let document = parse(baseline)?;
        let patch_list = self
            .field_list
            .iter()
            .map(|field| ProjectedField {
                key_path: &field.key_path,
                value: field
                    .key_path
                    .iter()
                    .try_fold(&document, |current, key| current.get(key))
                    .and_then(serde_json::Value::as_str),
            })
            .collect::<Vec<_>>();
        let restored = SecretValue::new(writer::merge_projected_fields(
            "toml",
            current,
            &patch_list,
        )?);
        if reader::read_field_fingerprints("toml", restored.bytes(), &self.field_list)?
            != before_fingerprint_list
        {
            return Err(CommandError::new(
                ErrorCode::ExternalModified,
                "直连恢复字段读回不一致",
            ));
        }
        Ok(restored)
    }
}

fn parse(source: &[u8]) -> Result<serde_json::Value, CommandError> {
    toml_edit::de::from_str(
        std::str::from_utf8(source)
            .map_err(|_| CommandError::new(ErrorCode::ParseFailed, "原生配置不是UTF-8"))?,
    )
    .map_err(|_| CommandError::new(ErrorCode::ParseFailed, "原生配置无法解析"))
}
