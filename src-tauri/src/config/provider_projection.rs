use crate::{
    config::{
        contract::{DirectProviderProfile, ToolContract},
        reader,
        writer::{self, ProjectedField},
    },
    domain::{
        AuthType, CapabilityState, CommandError, ErrorCode, ProviderView, ToolConfigFieldDiff,
    },
    platform::{credential::SecretValue, filesystem::sha256_bytes},
};

/// 仅在持有当前 Provider 凭据锁时使用；秘密只借用，不提供调试或序列化入口。
pub(crate) struct ProviderProjection<'a> {
    contract: &'a ToolContract,
    profile: &'a DirectProviderProfile,
    provider: &'a ProviderView,
    model_id: &'a str,
    api_key: &'a SecretValue,
}

impl<'a> ProviderProjection<'a> {
    pub(crate) fn new(
        contract: &'a ToolContract,
        provider: &'a ProviderView,
        model_id: &'a str,
        api_key: &'a SecretValue,
    ) -> Result<Self, CommandError> {
        let profile = Self::profile(contract, provider, model_id)?;
        let key = std::str::from_utf8(api_key.bytes()).map_err(|_| {
            CommandError::new(ErrorCode::CredentialConflict, "原生配置凭据必须为 UTF-8")
        })?;
        if key.is_empty()
            || key.len() > 64 * 1024
            || key.trim() != key
            || key.chars().any(char::is_control)
        {
            return Err(CommandError::new(
                ErrorCode::CredentialConflict,
                "原生配置凭据格式无效",
            ));
        }
        Ok(Self {
            contract,
            profile,
            provider,
            model_id,
            api_key,
        })
    }

    pub(crate) fn profile(
        contract: &'a ToolContract,
        provider: &ProviderView,
        model_id: &str,
    ) -> Result<&'a DirectProviderProfile, CommandError> {
        if contract.capabilities.direct != CapabilityState::Verified {
            return Err(CommandError::new(
                ErrorCode::UnsupportedVersion,
                "工具直连契约尚未核实",
            ));
        }
        if !provider.enabled || !provider.models.iter().any(|model| model == model_id) {
            return Err(CommandError::conflict(
                "Provider 已禁用或所选模型不属于该 Provider",
            ));
        }
        let url = reqwest::Url::parse(&provider.base_url)
            .map_err(|_| CommandError::invalid("Provider 地址无效"))?;
        if !["http", "https"].contains(&url.scheme())
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err(CommandError::invalid(
                "Provider 地址不能包含凭据、查询参数或片段",
            ));
        }
        if provider.auth_type != AuthType::ApiKey {
            return Err(CommandError::new(
                ErrorCode::UnsupportedVersion,
                "此认证类型尚未接入原生直连投影",
            ));
        }
        let mut profile_list = contract.direct_provider_profiles.iter().filter(|profile| {
            profile.protocol == provider.protocol && profile.auth_type == provider.auth_type
        });
        let profile = profile_list.next().ok_or_else(|| {
            CommandError::new(
                ErrorCode::UnsupportedVersion,
                "工具没有此协议及认证类型的已声明直连投影",
            )
        })?;
        if profile_list.next().is_some() {
            return Err(CommandError::invalid("直连协议投影声明不唯一"));
        }
        profile.validate(contract)?;
        Ok(profile)
    }

    fn field_list(&self) -> Result<Vec<ProjectedField<'_>>, CommandError> {
        let key = std::str::from_utf8(self.api_key.bytes()).map_err(|_| {
            CommandError::new(ErrorCode::CredentialConflict, "原生配置凭据必须为 UTF-8")
        })?;
        let mut field_list = vec![
            ProjectedField {
                key_path: &self.profile.base_url_path,
                value: Some(&self.provider.base_url),
            },
            ProjectedField {
                key_path: &self.profile.model_path,
                value: Some(self.model_id),
            },
            ProjectedField {
                key_path: &self.profile.credential_path,
                value: Some(key),
            },
        ];
        field_list.extend(
            self.profile
                .clear_secret_path_list
                .iter()
                .map(|path| ProjectedField {
                    key_path: path,
                    value: None,
                }),
        );
        field_list.extend(
            self.profile
                .empty_secret_path_list
                .iter()
                .map(|path| ProjectedField {
                    key_path: path,
                    value: Some(""),
                }),
        );
        field_list.extend(
            self.profile
                .literal_field_list
                .iter()
                .map(|field| ProjectedField {
                    key_path: &field.key_path,
                    value: Some(&field.value),
                }),
        );
        Ok(field_list)
    }

    pub(crate) fn merge(&self, original: &[u8]) -> Result<SecretValue, CommandError> {
        if !self.profile.blocked_field_path_list.is_empty() {
            let guard_field_list = self
                .profile
                .blocked_field_path_list
                .iter()
                .map(|path| crate::config::contract::ManagedField {
                    mode: "direct".into(),
                    key_path: path.clone(),
                    value_type: "secret".into(),
                    secret_slot: "guard".into(),
                })
                .collect::<Vec<_>>();
            if reader::read_fields(&self.contract.config_format, original, &guard_field_list)?
                .iter()
                .any(|field| field.present)
            {
                return Err(CommandError::new(
                    ErrorCode::UnsupportedVersion,
                    "原生配置包含其他认证、后端或模型覆盖，请先在工具中处理后重新读取",
                ));
            }
        }
        let field_list = self.field_list()?;
        let mut merge_fields = |bytes: &[u8]| {
            Ok(SecretValue::new(writer::merge_projected_fields(
                &self.contract.config_format,
                bytes,
                &field_list,
            )?))
        };
        let merged = if matches!(self.contract.config_format.as_str(), "json" | "toml") {
            writer::composition::merge_config_projections(
                &self.contract.config_format,
                original,
                &mut [writer::composition::ConfigProjectionStep {
                    managed_fields: &self.contract.managed_fields,
                    merge: &mut merge_fields,
                }],
            )?
        } else {
            // Gemini dotenv 仍使用原有独立严格解析管线，不由 JSON/TOML 组合能力推导支持。
            merge_fields(original)?
        };
        let actual_list = reader::read_field_fingerprints(
            &self.contract.config_format,
            merged.bytes(),
            &self.contract.managed_fields,
        )?;
        for field in field_list {
            let index = self
                .contract
                .managed_fields
                .iter()
                .position(|managed| managed.key_path == field.key_path)
                .ok_or_else(|| CommandError::invalid("投影字段不属于工具契约"))?;
            let encoded = zeroize::Zeroizing::new(
                serde_json::to_vec(&(field.value.is_some(), field.value))
                    .map_err(|_| CommandError::internal("投影校验无法编码"))?,
            );
            if actual_list[index] != sha256_bytes(&encoded) {
                return Err(CommandError::new(
                    ErrorCode::UnsupportedFormat,
                    "原生配置投影读回不一致",
                ));
            }
        }
        Ok(merged)
    }

    pub(crate) fn preview(
        &self,
        original: &[u8],
    ) -> Result<Vec<ToolConfigFieldDiff>, CommandError> {
        let merged = self.merge(original)?;
        let before_list = reader::read_fields(
            &self.contract.config_format,
            original,
            &self.contract.managed_fields,
        )?;
        let after_list = reader::read_fields(
            &self.contract.config_format,
            merged.bytes(),
            &self.contract.managed_fields,
        )?;
        let before_fingerprint_list = reader::read_field_fingerprints(
            &self.contract.config_format,
            original,
            &self.contract.managed_fields,
        )?;
        let after_fingerprint_list = reader::read_field_fingerprints(
            &self.contract.config_format,
            merged.bytes(),
            &self.contract.managed_fields,
        )?;
        let projected_list = self.field_list()?;
        Ok(before_list
            .into_iter()
            .zip(after_list)
            .enumerate()
            .filter(|(_, (before, _))| {
                projected_list
                    .iter()
                    .any(|field| field.key_path == before.key_path)
            })
            .map(|(index, (before, after))| ToolConfigFieldDiff {
                key_path: before.key_path,
                before: before.value,
                after: after.value,
                changed: before_fingerprint_list[index] != after_fingerprint_list[index],
                redacted: before.redacted || after.redacted,
            })
            .collect())
    }
}
