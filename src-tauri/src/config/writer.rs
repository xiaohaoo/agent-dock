use crate::platform::credential::SecretValue;
use crate::{
    config::contract::ToolContract,
    domain::{CommandError, ErrorCode},
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::path::Path;
use toml_edit::{DocumentMut, Item, Table, value as toml_value};
use uuid::Uuid;

pub(crate) mod composition;
pub(crate) mod group;

/// 可信投影层的借用值不实现调试/序列化，凭据不得进入通用补丁 DTO。
pub(crate) struct ProjectedField<'a> {
    pub key_path: &'a [String],
    pub value: Option<&'a str>,
}

/// 受管字段的非敏感目标值。
///
/// 凭据字段必须由密钥链投影层提供，不能通过这个通用文本入口写入。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConfigFieldPatch {
    pub key_path: Vec<String>,
    pub value: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigFieldDiff {
    pub key_path: Vec<String>,
    pub before: Option<String>,
    pub after: Option<String>,
    pub changed: bool,
    pub redacted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ConfigPublishResult {
    pub after_hash: String,
    pub attempt_count: u8,
}

/// 在已登记恢复点之后发布配置字段。
///
/// 只有受管字段保持不变时才允许因为未知字段外部变化而重新合并，最多重算三次；
/// 受管字段发生变化或发布状态不确定时立即停止并保留现场。
pub(crate) fn publish_managed_fields(
    contract: &ToolContract,
    target_path: &Path,
    target_lock: &crate::platform::lock::TargetLock,
    operation_id: Uuid,
    expected_hash: Option<&str>,
    patch_list: &[ConfigFieldPatch],
    checkpoint: impl FnMut(u8, &str, &str) -> Result<(), CommandError>,
) -> Result<ConfigPublishResult, CommandError> {
    publish_config_projection(
        contract,
        target_path,
        target_lock,
        operation_id,
        expected_hash,
        |original| {
            Ok(SecretValue::new(merge_managed_fields(
                contract, original, patch_list,
            )?))
        },
        checkpoint,
    )
}

pub(crate) fn publish_config_projection(
    contract: &ToolContract,
    target_path: &Path,
    target_lock: &crate::platform::lock::TargetLock,
    operation_id: Uuid,
    expected_hash: Option<&str>,
    mut merge: impl FnMut(&[u8]) -> Result<SecretValue, CommandError>,
    mut checkpoint: impl FnMut(u8, &str, &str) -> Result<(), CommandError>,
) -> Result<ConfigPublishResult, CommandError> {
    let mut target_list = [group::ConfigProjectionTarget {
        path: target_path,
        config_format: &contract.config_format,
        managed_fields: &contract.managed_fields,
        target_lock,
        expected_hash,
        merge: &mut merge,
    }];
    let mut receipt = group::publish_config_projection_group(
        operation_id,
        &mut target_list,
        |attempt, generation_list| {
            let generation = &generation_list[0];
            // 保持原单文件无变化时不创建恢复点的合同。
            if generation.has_change() {
                checkpoint(attempt, &generation.before_hash, &generation.after_hash)
            } else {
                Ok(())
            }
        },
        |_, _| Ok(()),
    )
    .map_err(|failure| failure.error)?;
    let generation = receipt
        .file_list
        .pop()
        .ok_or_else(|| CommandError::internal("配置发布缺少文件收据"))?;
    Ok(ConfigPublishResult {
        after_hash: generation.after_hash,
        attempt_count: receipt.attempt_count,
    })
}

/// 只生成受管字段的差异，不发布文件，也不会返回未声明字段或凭据正文。
pub fn preview_managed_fields(
    contract: &ToolContract,
    original_bytes: &[u8],
    patch_list: &[ConfigFieldPatch],
) -> Result<Vec<ConfigFieldDiff>, CommandError> {
    let before_list = crate::config::reader::read_fields(
        &contract.config_format,
        original_bytes,
        &contract.managed_fields,
    )?;
    let patched_bytes = merge_managed_fields(contract, original_bytes, patch_list)?;
    let after_list = crate::config::reader::read_fields(
        &contract.config_format,
        &patched_bytes,
        &contract.managed_fields,
    )?;
    Ok(before_list
        .into_iter()
        .zip(after_list)
        .map(|(before, after)| {
            let changed = before.value != after.value;
            ConfigFieldDiff {
                key_path: before.key_path,
                before: before.value,
                after: after.value,
                changed,
                redacted: before.redacted || after.redacted,
            }
        })
        .collect())
}

/// 将受管字段合并到原始配置字节中。
///
/// 该函数只负责格式解析和字段级合并，不负责路径、恢复点、文件锁或原子发布。
/// 调用方必须先通过已核实的工具契约和凭据投影门禁，再交给发布管线。
pub fn merge_managed_fields(
    contract: &ToolContract,
    original_bytes: &[u8],
    patch_list: &[ConfigFieldPatch],
) -> Result<Vec<u8>, CommandError> {
    let field_list = validate_patch_list(contract, patch_list)?;
    merge_projected_fields(&contract.config_format, original_bytes, &field_list)
}

pub(crate) fn merge_projected_fields(
    config_format: &str,
    original_bytes: &[u8],
    field_list: &[ProjectedField<'_>],
) -> Result<Vec<u8>, CommandError> {
    if field_list.iter().any(|field| field.key_path.is_empty()) {
        return Err(CommandError::invalid("投影字段路径不能为空"));
    }
    match config_format {
        "json" => merge_json(original_bytes, &field_list),
        "toml" => merge_toml(original_bytes, &field_list),
        "yaml" => merge_yaml(original_bytes, &field_list),
        "dotenv" => super::dotenv::merge(original_bytes, field_list),
        _ => Err(CommandError::new(
            ErrorCode::UnsupportedVersion,
            "该配置格式尚未接入受管字段写入",
        )),
    }
}

fn validate_patch_list<'a>(
    contract: &'a ToolContract,
    patch_list: &'a [ConfigFieldPatch],
) -> Result<Vec<ProjectedField<'a>>, CommandError> {
    let mut validated_list = Vec::with_capacity(patch_list.len());
    let mut path_set = std::collections::HashSet::new();
    for patch in patch_list {
        if patch.key_path.is_empty()
            || patch
                .key_path
                .iter()
                .any(|key| key.is_empty() || key.chars().any(char::is_control))
            || !path_set.insert(patch.key_path.clone())
        {
            return Err(CommandError::invalid("配置字段路径为空或重复"));
        }
        let field = contract
            .managed_fields
            .iter()
            .find(|field| field.key_path == patch.key_path)
            .ok_or_else(|| CommandError::invalid("配置字段不在工具契约的受管范围内"))?;
        if field.value_type == "secret" {
            return Err(CommandError::new(
                ErrorCode::UnsupportedVersion,
                "凭据字段必须通过密钥链投影，不能使用通用配置写入",
            ));
        }
        if contract.direct_provider_profiles.iter().any(|profile| {
            profile.literal_field_list.iter().any(|literal| {
                literal.key_path == patch.key_path
                    && patch.value.as_deref() != Some(literal.value.as_str())
            })
        }) {
            return Err(CommandError::new(
                ErrorCode::UnsupportedVersion,
                "此原生连接字段仅允许契约声明的固定值",
            ));
        }
        if let Some(value) = &patch.value {
            if value.len() > 1024 * 1024 || value.chars().any(char::is_control) {
                return Err(CommandError::invalid("配置字段值为空间或字符限制"));
            }
            if field.value_type == "url"
                && !value.starts_with("http://")
                && !value.starts_with("https://")
            {
                return Err(CommandError::invalid("配置 URL 必须使用 HTTP 或 HTTPS"));
            }
        }
        validated_list.push(ProjectedField {
            key_path: &patch.key_path,
            value: patch.value.as_deref(),
        });
    }
    Ok(validated_list)
}

fn merge_json(
    original_bytes: &[u8],
    patch_list: &[ProjectedField<'_>],
) -> Result<Vec<u8>, CommandError> {
    let mut document: Value = serde_json::from_slice(original_bytes)
        .map_err(|_| CommandError::new(ErrorCode::ParseFailed, "JSON 配置无法解析"))?;
    if !document.is_object() {
        return Err(CommandError::new(
            ErrorCode::ParseFailed,
            "JSON 配置根节点必须是对象",
        ));
    }
    for patch in patch_list {
        apply_json_patch(&mut document, patch)?;
    }
    serde_json::to_vec_pretty(&document).map_err(|_| CommandError::internal("JSON 配置无法编码"))
}

fn apply_json_patch(document: &mut Value, patch: &ProjectedField<'_>) -> Result<(), CommandError> {
    let last_key = patch
        .key_path
        .last()
        .expect("validate_patch_list 已保证路径非空");
    let mut current = document;
    for key in &patch.key_path[..patch.key_path.len() - 1] {
        let object = current
            .as_object_mut()
            .ok_or_else(|| CommandError::conflict("JSON 受管字段的父节点不是对象"))?;
        if patch.value.is_none() && !object.contains_key(key) {
            return Ok(());
        }
        current = object
            .entry(key.clone())
            .or_insert_with(|| Value::Object(Map::new()));
    }
    let object = current
        .as_object_mut()
        .ok_or_else(|| CommandError::conflict("JSON 受管字段的父节点不是对象"))?;
    match &patch.value {
        Some(value) => {
            object.insert(last_key.clone(), Value::String((*value).to_owned()));
        }
        None => {
            object.remove(last_key);
        }
    }
    Ok(())
}

fn merge_toml(
    original_bytes: &[u8],
    patch_list: &[ProjectedField<'_>],
) -> Result<Vec<u8>, CommandError> {
    let source = std::str::from_utf8(original_bytes)
        .map_err(|_| CommandError::new(ErrorCode::ParseFailed, "TOML 不是有效 UTF-8"))?;
    let mut document = source
        .parse::<DocumentMut>()
        .map_err(|_| CommandError::new(ErrorCode::ParseFailed, "TOML 配置无法解析"))?;
    for patch in patch_list {
        apply_toml_patch(&mut document, patch)?;
    }
    Ok(document.to_string().into_bytes())
}

fn apply_toml_patch(
    document: &mut DocumentMut,
    patch: &ProjectedField<'_>,
) -> Result<(), CommandError> {
    let last_key = patch
        .key_path
        .last()
        .expect("validate_patch_list 已保证路径非空")
        .clone();
    let mut table = document.as_table_mut();
    for key in &patch.key_path[..patch.key_path.len() - 1] {
        if patch.value.is_none() && !table.contains_key(key) {
            return Ok(());
        }
        if !table.contains_key(key) {
            table.insert(key, Item::Table(Table::new()));
        }
        table = table
            .get_mut(key)
            .and_then(Item::as_table_mut)
            .ok_or_else(|| CommandError::conflict("TOML 受管字段的父节点不是表"))?;
    }
    match &patch.value {
        Some(value) => {
            if let Some(existing) = table.get_mut(&last_key) {
                let mut replacement = toml_edit::Value::from(*value);
                if let Some(existing_value) = existing.as_value() {
                    if existing_value.as_str() == Some(*value) {
                        return Ok(());
                    }
                    // 直接 insert 会重置键的格式并丢弃行尾注释；原位替换只改值。
                    *replacement.decor_mut() = existing_value.decor().clone();
                }
                *existing = Item::Value(replacement);
            } else {
                table.insert(&last_key, toml_value(*value));
            }
        }
        None => {
            table.remove(&last_key);
        }
    }
    Ok(())
}

fn merge_yaml(
    original_bytes: &[u8],
    patch_list: &[ProjectedField<'_>],
) -> Result<Vec<u8>, CommandError> {
    let mut document: serde_yaml::Value = serde_yaml::from_slice(original_bytes)
        .map_err(|_| CommandError::new(ErrorCode::ParseFailed, "YAML 配置无法解析"))?;
    if !document.is_mapping() {
        return Err(CommandError::new(
            ErrorCode::ParseFailed,
            "YAML 配置根节点必须是映射",
        ));
    }
    for patch in patch_list {
        apply_yaml_patch(&mut document, patch)?;
    }
    serde_yaml::to_string(&document)
        .map(|text| text.into_bytes())
        .map_err(|_| CommandError::internal("YAML 配置无法编码"))
}

fn apply_yaml_patch(
    document: &mut serde_yaml::Value,
    patch: &ProjectedField<'_>,
) -> Result<(), CommandError> {
    let last_key = patch
        .key_path
        .last()
        .expect("validate_patch_list 已保证路径非空")
        .clone();
    let mut current = document;
    for key in &patch.key_path[..patch.key_path.len() - 1] {
        let mapping = current
            .as_mapping_mut()
            .ok_or_else(|| CommandError::conflict("YAML 受管字段的父节点不是映射"))?;
        if patch.value.is_none() && !mapping.contains_key(serde_yaml::Value::String(key.clone())) {
            return Ok(());
        }
        current = mapping
            .entry(serde_yaml::Value::String(key.clone()))
            .or_insert_with(|| serde_yaml::Value::Mapping(serde_yaml::Mapping::new()));
    }
    let mapping = current
        .as_mapping_mut()
        .ok_or_else(|| CommandError::conflict("YAML 受管字段的父节点不是映射"))?;
    let key = serde_yaml::Value::String(last_key);
    match &patch.value {
        Some(value) => {
            mapping.insert(key, serde_yaml::Value::String((*value).to_owned()));
        }
        None => {
            mapping.remove(&key);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{config::contract::ManagedField, domain::ToolId};

    fn contract(format: &str, field_list: &[(&[&str], &str)]) -> ToolContract {
        ToolContract {
            direct_companion: None,
            mcp_user_projection: None,
            prompt_user_projection: None,
            tool_id: ToolId::Codex,
            contract_version: 1,
            verified_versions: vec!["fixture".into()],
            verification_date: "2026-10-16".into(),
            verification_sources: vec!["fixture".into()],
            config_format: format.into(),
            requires_restart: "unknown".into(),
            capabilities: crate::config::contract::Capabilities {
                direct: crate::domain::CapabilityState::Verified,
                routing: crate::domain::CapabilityState::Verified,
                aggregation: crate::domain::CapabilityState::Unsupported,
                mcp: crate::domain::CapabilityState::Unsupported,
                prompt: crate::domain::CapabilityState::Unsupported,
                skills: crate::domain::CapabilityState::Unsupported,
                sessions: crate::domain::CapabilityState::Unsupported,
            },
            session_restore_executable: None,
            session_restore_arguments: None,
            session_source: None,
            route_path_strategy: "contract_defined".into(),
            route_base_url_template: "http://127.0.0.1:{port}/agent-dock/codex".into(),
            route_suffix_strategy: "tool_declared".into(),
            route_suffix_template: "".into(),
            route_auth: "loopback_untrusted".into(),
            route_auth_header: "".into(),
            route_api_key_path: Vec::new(),
            route_token_slot: "route-token".into(),
            replay_policy: "never".into(),
            idempotency_header: "".into(),
            redirect_policy: "reject".into(),
            paths: Vec::new(),
            managed_fields: field_list
                .iter()
                .map(|(path, value_type)| ManagedField {
                    mode: "direct".into(),
                    key_path: path.iter().map(|value| (*value).into()).collect(),
                    value_type: (*value_type).into(),
                    secret_slot: String::new(),
                })
                .collect(),
            direct_provider_profiles: Vec::new(),
            skills_user_projection: None,
        }
    }

    #[test]
    fn json_merge_preserves_unknown_fields_and_removes_managed_value() {
        let contract = contract("json", &[(&["provider", "base_url"], "url")]);
        let patched = merge_managed_fields(
            &contract,
            br#"{"unknown":{"keep":true},"provider":{"base_url":"https://old.invalid","other":"x"}}"#,
            &[ConfigFieldPatch {
                key_path: vec!["provider".into(), "base_url".into()],
                value: None,
            }],
        )
        .expect("JSON 合并");
        let value: Value = serde_json::from_slice(&patched).expect("解析合并结果");
        assert_eq!(value["unknown"]["keep"], true);
        assert_eq!(value["provider"]["other"], "x");
        assert!(value["provider"].get("base_url").is_none());
    }

    #[test]
    fn toml_merge_preserves_comments_and_updates_nested_value() {
        let contract = contract(
            "toml",
            &[(&["model_providers", "proxy", "base_url"], "url")],
        );
        let original = b"# keep\nunknown = \"value\"\n[model_providers.proxy]\n# Provider endpoint\n'base_url'  = 'https://old.invalid' # endpoint\nother = \"keep\"\n";
        let unchanged = merge_managed_fields(
            &contract,
            original,
            &[ConfigFieldPatch {
                key_path: vec!["model_providers".into(), "proxy".into(), "base_url".into()],
                value: Some("https://old.invalid".into()),
            }],
        )
        .expect("相同值保留原字节");
        assert_eq!(unchanged, original);
        let patched = merge_managed_fields(
            &contract,
            original,
            &[ConfigFieldPatch {
                key_path: vec!["model_providers".into(), "proxy".into(), "base_url".into()],
                value: Some("https://new.invalid".into()),
            }],
        )
        .expect("TOML 合并");
        let text = String::from_utf8(patched).expect("TOML UTF-8");
        assert!(text.contains("# keep"));
        assert!(
            text.contains("# Provider endpoint\n'base_url'  = \"https://new.invalid\" # endpoint")
        );
        assert!(text.contains("other = \"keep\""));
    }

    #[test]
    fn yaml_merge_rejects_secret_and_undeclared_fields() {
        let secret_contract = contract("yaml", &[(&["api_key"], "secret")]);
        let error = merge_managed_fields(
            &secret_contract,
            b"other: keep\n",
            &[ConfigFieldPatch {
                key_path: vec!["api_key".into()],
                value: Some("secret".into()),
            }],
        )
        .expect_err("通用 writer 不得写入凭据");
        assert!(matches!(error.code, ErrorCode::UnsupportedVersion));

        let contract = contract("yaml", &[(&["model"], "model")]);
        let error = merge_managed_fields(
            &contract,
            b"model: old\n",
            &[ConfigFieldPatch {
                key_path: vec!["unknown".into()],
                value: Some("value".into()),
            }],
        )
        .expect_err("未声明字段不得写入");
        assert!(matches!(error.code, ErrorCode::InvalidInput));
    }

    #[test]
    fn preview_returns_only_declared_diff_and_redacts_secret_values() {
        let contract = contract(
            "json",
            &[
                (&["provider", "base_url"], "url"),
                (&["provider", "api_key"], "secret"),
            ],
        );
        let diff_list = preview_managed_fields(
            &contract,
            br#"{"provider":{"base_url":"https://old.invalid","api_key":"secret-value"},"unknown":true}"#,
            &[ConfigFieldPatch {
                key_path: vec!["provider".into(), "base_url".into()],
                value: Some("https://new.invalid".into()),
            }],
        )
        .expect("生成配置差异");
        assert_eq!(diff_list.len(), 2);
        assert_eq!(
            diff_list[0].before.as_deref(),
            Some("\"https://old.invalid\"")
        );
        assert_eq!(
            diff_list[0].after.as_deref(),
            Some("\"https://new.invalid\"")
        );
        assert!(diff_list[0].changed);
        assert_eq!(diff_list[1].before.as_deref(), Some("<secret>"));
        assert_eq!(diff_list[1].after.as_deref(), Some("<secret>"));
        assert!(!diff_list[1].changed);
        assert!(diff_list[1].redacted);
    }

    #[test]
    fn publish_managed_fields_uses_atomic_plan_and_reports_attempt_count() {
        let contract = contract("json", &[(&["provider", "base_url"], "url")]);
        let root =
            std::env::temp_dir().join(format!("agent-dock-config-publish-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&root).expect("创建配置夹具目录");
        let target = root.join("config.json");
        let lock_dir = root.join("locks");
        std::fs::create_dir_all(&lock_dir).expect("创建锁目录");
        let original = br#"{"provider":{"base_url":"https://old.invalid"},"unknown":true}"#;
        std::fs::write(&target, original).expect("写入配置夹具");
        let before_hash = crate::platform::filesystem::sha256_bytes(original);
        let target_lock = crate::platform::lock::TargetLock::acquire_for_path(&lock_dir, &target)
            .expect("取得发布目标锁");
        let result = publish_managed_fields(
            &contract,
            &target,
            &target_lock,
            Uuid::new_v4(),
            Some(&before_hash),
            &[ConfigFieldPatch {
                key_path: vec!["provider".into(), "base_url".into()],
                value: Some("https://new.invalid".into()),
            }],
            |_, _, _| Ok(()),
        )
        .expect("发布配置夹具");
        let published = std::fs::read(&target).expect("读取发布结果");
        let value: Value = serde_json::from_slice(&published).expect("解析发布结果");
        assert_eq!(value["provider"]["base_url"], "https://new.invalid");
        assert_eq!(value["unknown"], true);
        assert_eq!(result.attempt_count, 1);
        assert_eq!(
            result.after_hash,
            crate::platform::filesystem::sha256_bytes(&published)
        );
        drop(target_lock);
        std::fs::remove_dir_all(root).expect("清理配置夹具");
    }

    #[test]
    fn publish_managed_fields_rejects_wrong_target_lock_before_staging() {
        let root = std::env::temp_dir().join(format!("agent-dock-config-lock-{}", Uuid::new_v4()));
        std::fs::create_dir_all(root.join("locks")).unwrap();
        let target = root.join("config.json");
        let original = br#"{"provider":{"base_url":"https://old.invalid"}}"#;
        std::fs::write(&target, original).unwrap();
        let guard = crate::platform::lock::TargetLock::acquire_for_path(
            &root.join("locks"),
            &root.join("other.json"),
        )
        .unwrap();
        let operation_id = Uuid::new_v4();
        let error = publish_managed_fields(
            &contract("json", &[(&["provider", "base_url"], "url")]),
            &target,
            &guard,
            operation_id,
            Some(&crate::platform::filesystem::sha256_bytes(original)),
            &[ConfigFieldPatch {
                key_path: vec!["provider".into(), "base_url".into()],
                value: Some("https://new.invalid".into()),
            }],
            |_, _, _| Ok(()),
        )
        .unwrap_err();
        assert!(matches!(error.code, ErrorCode::PathConflict));
        assert_eq!(std::fs::read(&target).unwrap(), original);
        assert!(
            !crate::platform::filesystem::FilePublishPlan::temporary_path_for(
                &target,
                operation_id
            )
            .unwrap()
            .exists()
        );
        drop(guard);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn publish_managed_fields_keeps_caller_lock_during_external_remerge_and_after_publish() {
        use crate::platform::filesystem::{FILE_PUBLISH_HOOK, FilePublishBoundary};
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        struct HookReset;
        impl Drop for HookReset {
            fn drop(&mut self) {
                FILE_PUBLISH_HOOK.with_borrow_mut(|hook| *hook = None);
            }
        }
        let root = std::env::temp_dir().join(format!("agent-dock-config-lock-{}", Uuid::new_v4()));
        let lock_directory = root.join("locks");
        std::fs::create_dir_all(&lock_directory).unwrap();
        let target = root.join("config.json");
        let original = br#"{"provider":{"base_url":"https://old.invalid"},"unknown":1}"#;
        std::fs::write(&target, original).unwrap();
        let guard =
            crate::platform::lock::TargetLock::acquire_for_path(&lock_directory, &target).unwrap();
        let staged_count = Arc::new(AtomicUsize::new(0));
        let observed_count = staged_count.clone();
        let observed_target = target.clone();
        FILE_PUBLISH_HOOK.with_borrow_mut(|hook| {
            *hook = Some(Box::new(move |boundary| {
                assert!(matches!(
                    crate::platform::lock::TargetLock::acquire_for_path(
                        &lock_directory,
                        &observed_target
                    )
                    .err()
                    .unwrap()
                    .code,
                    ErrorCode::LockBusy
                ));
                if boundary == FilePublishBoundary::TemporarySynced
                    && observed_count.fetch_add(1, Ordering::SeqCst) == 0
                {
                    std::fs::write(
                        &observed_target,
                        br#"{"provider":{"base_url":"https://old.invalid"},"unknown":2}"#,
                    )
                    .unwrap();
                }
                Ok(())
            }))
        });
        let hook_reset = HookReset;
        let result = publish_managed_fields(
            &contract("json", &[(&["provider", "base_url"], "url")]),
            &target,
            &guard,
            Uuid::new_v4(),
            Some(&crate::platform::filesystem::sha256_bytes(original)),
            &[ConfigFieldPatch {
                key_path: vec!["provider".into(), "base_url".into()],
                value: Some("https://new.invalid".into()),
            }],
            |_, _, _| Ok(()),
        )
        .unwrap();
        drop(hook_reset);
        assert_eq!(result.attempt_count, 2);
        assert_eq!(staged_count.load(Ordering::SeqCst), 2);
        let value: Value = serde_json::from_slice(&std::fs::read(&target).unwrap()).unwrap();
        assert_eq!(value["unknown"], 2);
        assert_eq!(value["provider"]["base_url"], "https://new.invalid");
        guard.verify_target(&target).unwrap();
        assert!(
            crate::platform::lock::TargetLock::acquire_for_path(&root.join("locks"), &target)
                .is_err()
        );
        drop(guard);
        assert!(
            crate::platform::lock::TargetLock::acquire_for_path(&root.join("locks"), &target)
                .is_ok()
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}
