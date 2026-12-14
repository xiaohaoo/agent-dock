use super::{
    contract::ManagedField,
    reader,
    writer::{self, ProjectedField},
};
use crate::domain::strict_json::StrictJSON;
use crate::{
    domain::{CommandError, ErrorCode, ToolConfigFieldDiff},
    platform::credential::SecretValue,
};
use serde_json::Value;

pub(crate) fn managed_fields() -> Vec<ManagedField> {
    ["selectedType", "enforcedType", "useExternal"]
        .into_iter()
        .map(|key| ManagedField {
            mode: "direct".into(),
            key_path: vec!["security".into(), "auth".into(), key.into()],
            value_type: "string".into(),
            secret_slot: String::new(),
        })
        .collect()
}

/// 只覆盖已核实的认证选择；不清除强制认证或外部认证的用户约束。
pub(crate) fn merge(original: &[u8]) -> Result<SecretValue, CommandError> {
    let StrictJSON(document) = serde_json::from_slice::<StrictJSON>(original).map_err(|_| {
        CommandError::new(
            ErrorCode::UnsupportedFormat,
            "Gemini 认证设置需要无重复键、无注释的严格 JSON",
        )
    })?;
    if !document.is_object() {
        return Err(CommandError::new(
            ErrorCode::UnsupportedFormat,
            "Gemini 设置根节点必须是对象",
        ));
    }
    if let Some(security) = document.get("security") {
        let security = security.as_object().ok_or_else(|| {
            CommandError::new(ErrorCode::UnsupportedFormat, "Gemini security 必须是对象")
        })?;
        if let Some(auth) = security.get("auth") {
            let auth = auth.as_object().ok_or_else(|| {
                CommandError::new(ErrorCode::UnsupportedFormat, "Gemini auth 必须是对象")
            })?;
            if auth.get("selectedType").is_some_and(|value| {
                !value.as_str().is_some_and(|value| {
                    [
                        "oauth-personal",
                        "gemini-api-key",
                        "vertex-ai",
                        "cloud-shell",
                        "compute-default-credentials",
                        "gateway",
                    ]
                    .contains(&value)
                })
            }) || auth
                .get("enforcedType")
                .is_some_and(|value| value.as_str() != Some("gemini-api-key"))
                || auth
                    .get("useExternal")
                    .is_some_and(|value| value.as_bool() != Some(false))
            {
                return Err(CommandError::new(
                    ErrorCode::UnsupportedVersion,
                    "Gemini 存在未知或冲突的认证约束，请先在工具中处理",
                ));
            }
        }
    }
    let field_list = managed_fields();
    let projected = writer::merge_projected_fields(
        "json",
        original,
        &[ProjectedField {
            key_path: &field_list[0].key_path,
            value: Some("gemini-api-key"),
        }],
    )?;
    // 字段已相同时保留原始排版，避免将无变化误计为写入。
    Ok(SecretValue::new(
        if document
            .pointer("/security/auth/selectedType")
            .and_then(Value::as_str)
            == Some("gemini-api-key")
        {
            original.to_vec()
        } else {
            projected
        },
    ))
}

pub(crate) fn preview(original: &[u8]) -> Result<Vec<ToolConfigFieldDiff>, CommandError> {
    let merged = merge(original)?;
    let field_list = managed_fields();
    let before_list = reader::read_fields("json", original, &field_list)?;
    let after_list = reader::read_fields("json", merged.bytes(), &field_list)?;
    Ok(before_list
        .into_iter()
        .zip(after_list)
        .map(|(before, after)| ToolConfigFieldDiff {
            changed: before.value != after.value,
            key_path: before.key_path,
            before: before.value,
            after: after.value,
            redacted: false,
        })
        .collect())
}
