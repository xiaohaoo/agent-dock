use crate::{
    config::contract::{ManagedField, ToolContract},
    domain::{
        CapabilityState, CommandError, ErrorCode, ToolConfigReadView, ToolId, ToolManagedValue,
    },
    platform::{
        filesystem::{sha256_bytes, sha256_file},
        tool_paths,
    },
};
use std::{path::Path, str::FromStr};
use toml_edit::{DocumentMut, Item};

pub fn read(tool_id: ToolId, contract: &ToolContract) -> Result<ToolConfigReadView, CommandError> {
    let path_contract = contract
        .paths
        .iter()
        .filter(|path| path.platform == tool_paths::current_platform())
        .min_by_key(|path| path.priority)
        .ok_or_else(|| {
            CommandError::new(ErrorCode::UnsupportedVersion, "此平台没有已核实的配置路径")
        })?;
    let path = tool_paths::resolve(&tool_id, &path_contract.path_template)?;
    read_file(tool_id, contract, &path)
}

pub fn read_file(
    tool_id: ToolId,
    contract: &ToolContract,
    path: &Path,
) -> Result<ToolConfigReadView, CommandError> {
    let (bytes, config_hash) = read_source(path)?;
    let managed_value_list =
        read_fields(&contract.config_format, &bytes, &contract.managed_fields)?;
    let can_publish = has_writable_fields(contract);
    Ok(ToolConfigReadView {
        tool_id,
        path_id: format!("{}.config", contract.tool_id.as_str()),
        config_hash,
        cli_revision: None,
        format: contract.config_format.clone(),
        managed_value_list,
        read_only: !can_publish,
        read_only_reason: (!can_publish).then(|| {
            if contract.direct_companion.is_some() {
                "此工具需要双文件认证协调，请使用 Provider 直连切换页面".into()
            } else {
                "工具版本和写入字段尚未核实；快照仅供查看".into()
            }
        }),
    })
}

pub fn has_writable_fields(contract: &ToolContract) -> bool {
    if contract.direct_companion.is_some() {
        return false;
    }
    contract.managed_fields.iter().any(|field| {
        field.value_type != "secret"
            && match field.mode.as_str() {
                "direct" => contract.capabilities.direct == CapabilityState::Verified,
                "routing" => contract.capabilities.routing == CapabilityState::Verified,
                "aggregation" => contract.capabilities.aggregation == CapabilityState::Verified,
                _ => false,
            }
    })
}

/// 读取受保护的配置源并确认读取前后仍是同一代文件。
pub fn read_source(path: &Path) -> Result<(Vec<u8>, String), CommandError> {
    let metadata = path
        .symlink_metadata()
        .map_err(|_| CommandError::new(ErrorCode::NotFound, "配置文件不存在或不可访问"))?;
    if metadata.file_type().is_symlink() || !metadata.is_file() || metadata.len() > 64 * 1024 * 1024
    {
        return Err(CommandError::new(
            ErrorCode::PathConflict,
            "配置文件类型或大小不符合只读边界",
        ));
    }
    let bytes = std::fs::read(path)
        .map_err(|_| CommandError::new(ErrorCode::PermissionDenied, "无法读取配置文件"))?;
    // 解析内容与返回哈希必须属于同一代文件；不能读取旧字节后返回
    // 外部修改后的新哈希，否则调用方会把不对应的快照当成可比较基线。
    let initial_hash = sha256_bytes(&bytes);
    let config_hash = sha256_file(path)?;
    let after_metadata = path.symlink_metadata().map_err(|_| {
        CommandError::new(ErrorCode::ExternalModified, "配置文件在读取期间发生变化")
    })?;
    if config_hash != initial_hash
        || after_metadata.file_type().is_symlink()
        || !after_metadata.is_file()
        || after_metadata.len() != bytes.len() as u64
    {
        return Err(CommandError::new(
            ErrorCode::ExternalModified,
            "配置文件在读取期间发生变化",
        ));
    }
    Ok((bytes, config_hash))
}

/// 按契约格式读取受管字段。该入口供只读预览复用，返回值始终对 secret 脱敏。
pub fn read_fields(
    format: &str,
    bytes: &[u8],
    field_list: &[ManagedField],
) -> Result<Vec<ToolManagedValue>, CommandError> {
    match format {
        "json" => read_json_fields(bytes, field_list),
        "toml" => read_toml_fields(bytes, field_list),
        "yaml" => read_yaml_fields(bytes, field_list),
        "dotenv" => super::dotenv::read_fields(bytes, field_list),
        _ => Err(CommandError::new(
            ErrorCode::UnsupportedVersion,
            "该配置格式尚未接入只读字段解析",
        )),
    }
}

/// 发布重算使用完整字段语义（包括秘密）比较；仅返回进程内指纹，不复用脱敏视图。
pub(crate) fn read_field_fingerprints(
    format: &str,
    bytes: &[u8],
    field_list: &[ManagedField],
) -> Result<Vec<String>, CommandError> {
    if format == "prompt_markdown" {
        if field_list.len() != 1 || field_list[0].key_path != ["agent-dock-prompts"] {
            return Err(CommandError::invalid("Prompt 受管区指纹契约无效"));
        }
        return Ok(vec![super::prompt_markdown::fingerprint(bytes)?]);
    }
    if format == "dotenv" {
        return super::dotenv::fingerprints(bytes, field_list);
    }
    let value: serde_json::Value = match format {
        "json" => serde_json::from_slice(bytes)
            .map_err(|_| CommandError::new(ErrorCode::ParseFailed, "JSON 配置无法解析"))?,
        "yaml" => serde_json::to_value(
            serde_yaml::from_slice::<serde_yaml::Value>(bytes)
                .map_err(|_| CommandError::new(ErrorCode::ParseFailed, "YAML 配置无法解析"))?,
        )
        .map_err(|_| CommandError::new(ErrorCode::ParseFailed, "YAML 字段无法转换"))?,
        "toml" => toml_edit::de::from_str(
            std::str::from_utf8(bytes)
                .map_err(|_| CommandError::new(ErrorCode::ParseFailed, "TOML 不是有效 UTF-8"))?,
        )
        .map_err(|_| CommandError::new(ErrorCode::ParseFailed, "TOML 配置无法解析"))?,
        _ => {
            return Err(CommandError::new(
                ErrorCode::UnsupportedFormat,
                "该配置格式尚未支持受管字段冲突检查",
            ));
        }
    };
    field_list
        .iter()
        .map(|field| {
            let item = field
                .key_path
                .iter()
                .try_fold(&value, |current, key| current.get(key));
            // 额外记录存在性，避免缺失与 JSON null 得到相同指纹。
            let encoded = zeroize::Zeroizing::new(
                serde_json::to_vec(&(item.is_some(), item))
                    .map_err(|_| CommandError::internal("配置字段指纹无法编码"))?,
            );
            Ok(sha256_bytes(&encoded))
        })
        .collect()
}

fn read_json_fields(
    bytes: &[u8],
    field_list: &[ManagedField],
) -> Result<Vec<ToolManagedValue>, CommandError> {
    let value: serde_json::Value = serde_json::from_slice(bytes)
        .map_err(|_| CommandError::new(ErrorCode::ParseFailed, "JSON 配置无法解析"))?;
    field_list
        .iter()
        .map(|field| {
            let item = field
                .key_path
                .iter()
                .try_fold(&value, |current, key| current.get(key));
            let present = item.is_some();
            let redacted = field.value_type == "secret";
            let value = match (item, present, redacted) {
                (_, false, _) => None,
                (Some(_), true, true) => Some("<secret>".into()),
                (Some(item), true, false) => {
                    Some(serde_json::to_string(item).map_err(|_| {
                        CommandError::new(ErrorCode::ParseFailed, "JSON 字段无法编码")
                    })?)
                }
                (None, true, _) => {
                    return Err(CommandError::new(
                        ErrorCode::ParseFailed,
                        "配置字段存在性无法稳定读取",
                    ));
                }
            };
            Ok(ToolManagedValue {
                key_path: field.key_path.clone(),
                value,
                present,
                redacted,
            })
        })
        .collect()
}

fn read_toml_fields(
    bytes: &[u8],
    field_list: &[ManagedField],
) -> Result<Vec<ToolManagedValue>, CommandError> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| CommandError::new(ErrorCode::ParseFailed, "TOML 不是有效 UTF-8"))?;
    let document = DocumentMut::from_str(text)
        .map_err(|_| CommandError::new(ErrorCode::ParseFailed, "TOML 配置无法解析"))?;
    field_list
        .iter()
        .map(|field| {
            let item = get_item(&document, &field.key_path);
            let present = item.is_some_and(|item| !item.is_none());
            let redacted = field.value_type == "secret";
            let value = match (item, present, redacted) {
                (_, false, _) => None,
                (Some(_), true, true) => Some("<secret>".into()),
                (Some(item), true, false) => Some(item.to_string().trim().to_owned()),
                (None, true, _) => {
                    return Err(CommandError::new(
                        ErrorCode::ParseFailed,
                        "配置字段存在性无法稳定读取",
                    ));
                }
            };
            Ok(ToolManagedValue {
                key_path: field.key_path.clone(),
                value,
                present,
                redacted,
            })
        })
        .collect()
}

fn read_yaml_fields(
    bytes: &[u8],
    field_list: &[ManagedField],
) -> Result<Vec<ToolManagedValue>, CommandError> {
    let yaml: serde_yaml::Value = serde_yaml::from_slice(bytes)
        .map_err(|_| CommandError::new(ErrorCode::ParseFailed, "YAML 配置无法解析"))?;
    let value = serde_json::to_value(yaml)
        .map_err(|_| CommandError::new(ErrorCode::ParseFailed, "YAML 字段无法转换"))?;
    read_json_fields_value(&value, field_list)
}

fn read_json_fields_value(
    value: &serde_json::Value,
    field_list: &[ManagedField],
) -> Result<Vec<ToolManagedValue>, CommandError> {
    field_list
        .iter()
        .map(|field| {
            let item = field
                .key_path
                .iter()
                .try_fold(value, |current, key| current.get(key));
            let present = item.is_some();
            let redacted = field.value_type == "secret";
            let field_value = match (item, present, redacted) {
                (_, false, _) => None,
                (Some(_), true, true) => Some("<secret>".into()),
                (Some(item), true, false) => {
                    Some(serde_json::to_string(item).map_err(|_| {
                        CommandError::new(ErrorCode::ParseFailed, "YAML 字段无法编码")
                    })?)
                }
                (None, true, _) => {
                    return Err(CommandError::new(
                        ErrorCode::ParseFailed,
                        "YAML 字段存在性无法稳定读取",
                    ));
                }
            };
            Ok(ToolManagedValue {
                key_path: field.key_path.clone(),
                value: field_value,
                present,
                redacted,
            })
        })
        .collect()
}

fn get_item<'a>(document: &'a DocumentMut, key_path: &[String]) -> Option<&'a Item> {
    let mut current = document.as_item();
    for key in key_path {
        current = current.get(key)?;
    }
    Some(current)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn field(key_path: &[&str], value_type: &str, secret_slot: &str) -> ManagedField {
        ManagedField {
            mode: "direct".into(),
            key_path: key_path.iter().map(|value| (*value).into()).collect(),
            value_type: value_type.into(),
            secret_slot: secret_slot.into(),
        }
    }

    #[test]
    fn json_conflict_fingerprints_distinguish_absent_null_empty_and_changed_secrets() {
        let field_list = [field(&["secret"], "secret", "api_key")];
        let source_list: [&[u8]; 5] = [
            br#"{}"#,
            br#"{"secret":null}"#,
            br#"{"secret":""}"#,
            br#"{"secret":"first"}"#,
            br#"{"secret":"second"}"#,
        ];
        let fingerprint_set = source_list
            .iter()
            .map(|source| read_field_fingerprints("json", source, &field_list).unwrap()[0].clone())
            .collect::<std::collections::HashSet<_>>();
        assert_eq!(fingerprint_set.len(), source_list.len());
        assert_eq!(
            read_field_fingerprints(
                "json",
                br#"{"secret":{"b":2,"a":1},"unknown":1}"#,
                &field_list
            )
            .unwrap(),
            read_field_fingerprints(
                "json",
                br#"{"unknown":2,"secret":{"a":1,"b":2}}"#,
                &field_list
            )
            .unwrap(),
        );
    }

    #[test]
    fn toml_conflict_fingerprints_compare_secret_values_and_preserve_scalar_types() {
        let field_list = [field(&["provider", "token"], "secret", "api_key")];
        let first =
            read_field_fingerprints("toml", b"[provider]\ntoken = 'one'\n", &field_list).unwrap();
        assert_eq!(
            first,
            read_field_fingerprints(
                "toml",
                b"# comment\n[provider]\n token=\"one\" # same\nunknown = true\n",
                &field_list
            )
            .unwrap()
        );
        assert_ne!(
            first,
            read_field_fingerprints("toml", b"[provider]\ntoken = 'two'\n", &field_list).unwrap()
        );
        assert_ne!(
            read_field_fingerprints("toml", b"[provider]\ntoken = 1\n", &field_list).unwrap(),
            read_field_fingerprints("toml", b"[provider]\ntoken = '1'\n", &field_list).unwrap()
        );
    }

    #[test]
    fn yaml_conflict_fingerprints_compare_secrets_without_using_redacted_ui_values() {
        let field_list = [field(&["provider", "token"], "secret", "api_key")];
        let first =
            read_field_fingerprints("yaml", b"provider:\n  token: one\n", &field_list).unwrap();
        assert_eq!(
            first,
            read_field_fingerprints(
                "yaml",
                b"unknown: 2\nprovider: {token: 'one'}\n",
                &field_list
            )
            .unwrap()
        );
        assert_ne!(
            first,
            read_field_fingerprints("yaml", b"provider:\n  token: two\n", &field_list).unwrap()
        );
        assert_ne!(
            read_field_fingerprints("yaml", b"provider: {}\n", &field_list).unwrap(),
            read_field_fingerprints("yaml", b"provider: {token: null}\n", &field_list).unwrap()
        );
    }

    #[test]
    fn toml_reader_returns_declared_values_and_redacts_secret_fields() {
        let field_list = vec![
            field(&["model"], "model", ""),
            field(&["model_providers", "proxy", "base_url"], "url", ""),
            field(
                &["model_providers", "proxy", "env_key"],
                "secret",
                "api_key",
            ),
        ];
        let result = read_toml_fields(b"model = \"gpt-test\"\nunknown = \"keep\"\n[model_providers.proxy]\nbase_url = \"https://example.invalid/v1\"\nenv_key = \"SECRET-MUST-NOT-LEAK\"\n", &field_list).unwrap();
        assert_eq!(result[0].value.as_deref(), Some("\"gpt-test\""));
        assert_eq!(
            result[1].value.as_deref(),
            Some("\"https://example.invalid/v1\"")
        );
        assert_eq!(result[2].value.as_deref(), Some("<secret>"));
        assert!(
            !result
                .iter()
                .any(|value| value.value.as_deref() == Some("\"SECRET-MUST-NOT-LEAK\""))
        );
    }

    #[test]
    fn malformed_or_non_utf8_toml_fails_without_partial_values() {
        let field_list = vec![field(&["model"], "model", "")];
        assert!(read_toml_fields(b"model = [", &field_list).is_err());
        assert!(read_toml_fields(&[0xff], &field_list).is_err());
    }

    #[test]
    fn json_reader_returns_declared_values_and_redacts_secret_fields() {
        let field_list = vec![
            field(&["model"], "model", ""),
            field(&["provider", "base_url"], "url", ""),
            field(&["provider", "api_key"], "secret", "api_key"),
        ];
        let result = read_json_fields(
            br#"{"model":"gpt-test","provider":{"base_url":"https://example.invalid/v1","api_key":"SECRET-MUST-NOT-LEAK"}}"#,
            &field_list,
        )
        .unwrap();
        assert_eq!(result[0].value.as_deref(), Some("\"gpt-test\""));
        assert_eq!(
            result[1].value.as_deref(),
            Some("\"https://example.invalid/v1\"")
        );
        assert_eq!(result[2].value.as_deref(), Some("<secret>"));
        assert!(
            !result
                .iter()
                .any(|value| value.value.as_deref() == Some("\"SECRET-MUST-NOT-LEAK\""))
        );
    }

    #[test]
    fn malformed_json_fails_without_partial_values() {
        let field_list = vec![field(&["model"], "model", "")];
        assert!(read_json_fields(br#"{"model":"#, &field_list).is_err());
    }

    #[test]
    fn yaml_reader_returns_declared_values_and_redacts_secret_fields() {
        let field_list = vec![
            field(&["model"], "model", ""),
            field(&["provider", "base_url"], "url", ""),
            field(&["provider", "api_key"], "secret", "api_key"),
        ];
        let result = read_yaml_fields(
            b"model: gpt-test\nprovider:\n  base_url: https://example.invalid/v1\n  api_key: SECRET-MUST-NOT-LEAK\n",
            &field_list,
        )
        .unwrap();
        assert_eq!(result[0].value.as_deref(), Some("\"gpt-test\""));
        assert_eq!(
            result[1].value.as_deref(),
            Some("\"https://example.invalid/v1\"")
        );
        assert_eq!(result[2].value.as_deref(), Some("<secret>"));
        assert!(
            !result
                .iter()
                .any(|value| value.value.as_deref() == Some("\"SECRET-MUST-NOT-LEAK\""))
        );
    }

    #[test]
    fn malformed_yaml_fails_without_partial_values() {
        let field_list = vec![field(&["model"], "model", "")];
        assert!(read_yaml_fields(b"model: [", &field_list).is_err());
    }
}
