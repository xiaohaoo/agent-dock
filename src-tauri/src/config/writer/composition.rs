use crate::{
    config::contract::ManagedField,
    domain::{CommandError, ErrorCode, strict_json::StrictJSON},
    platform::credential::SecretValue,
};
use serde_json::Value;
use std::collections::BTreeMap;
use zeroize::Zeroize;

const MAX_DOCUMENT_BYTES: usize = 64 * 1024 * 1024;

/// 同一文件中的独立投影；秘密只通过借用闭包进入，不提供调试或序列化入口。
pub(crate) struct ConfigProjectionStep<'a> {
    pub managed_fields: &'a [ManagedField],
    pub merge: &'a mut dyn FnMut(&[u8]) -> Result<SecretValue, CommandError>,
}

#[derive(Default)]
struct FieldScope {
    owner_index: Option<usize>,
    child_map: BTreeMap<String, Self>,
}

impl FieldScope {
    fn insert(&mut self, path: &[String], owner_index: usize) -> Result<(), CommandError> {
        let mut scope = self;
        for key in path {
            if scope.owner_index.is_some() {
                return Err(overlapping_scope());
            }
            scope = scope.child_map.entry(key.clone()).or_default();
        }
        if scope.owner_index.is_some() || !scope.child_map.is_empty() {
            return Err(overlapping_scope());
        }
        scope.owner_index = Some(owner_index);
        Ok(())
    }

    fn contains_owner(&self, owner_index: usize) -> bool {
        self.owner_index == Some(owner_index)
            || self
                .child_map
                .values()
                .any(|child| child.contains_owner(owner_index))
    }

    fn permits(&self, before: Option<&Value>, after: Option<&Value>, owner_index: usize) -> bool {
        if self.owner_index == Some(owner_index) || before == after {
            return true;
        }
        if !self.contains_owner(owner_index) {
            return false;
        }
        // 只容许新增/移除对象父容器；已有标量、null 或数组不能被隐式改成对象。
        let object_pair = match (before, after) {
            (Some(Value::Object(before)), Some(Value::Object(after))) => {
                (Some(before), Some(after))
            }
            (None, Some(Value::Object(after))) => (None, Some(after)),
            (Some(Value::Object(before)), None) => (Some(before), None),
            _ => return false,
        };
        let (before_map, after_map) = object_pair;
        for key in before_map
            .into_iter()
            .flat_map(|map| map.keys())
            .chain(after_map.into_iter().flat_map(|map| map.keys()))
        {
            let before = before_map.and_then(|map| map.get(key));
            let after = after_map.and_then(|map| map.get(key));
            if before != after
                && !self
                    .child_map
                    .get(key)
                    .is_some_and(|scope| scope.permits(before, after, owner_index))
            {
                return false;
            }
        }
        true
    }
}

/// 解析树也可能含 API Key；仅在本次语义校验中存活，释放前清理字符串与对象键。
struct SecretDocument(Value);

impl Drop for SecretDocument {
    fn drop(&mut self) {
        fn clear(value: &mut Value) {
            match value {
                Value::String(text) => text.zeroize(),
                Value::Array(value_list) => value_list.iter_mut().for_each(clear),
                Value::Object(value_map) => {
                    for (mut key, mut value) in std::mem::take(value_map) {
                        key.zeroize();
                        clear(&mut value);
                    }
                }
                _ => {}
            }
        }
        clear(&mut self.0);
    }
}

fn parse(format: &str, bytes: &[u8]) -> Result<SecretDocument, CommandError> {
    if bytes.len() > MAX_DOCUMENT_BYTES {
        return Err(CommandError::new(
            ErrorCode::BodyTooLarge,
            "组合配置正文超过 64 MiB",
        ));
    }
    let value = match format {
        "json" => serde_json::from_slice::<StrictJSON>(bytes)
            .map(|document| document.0)
            .map_err(|_| CommandError::new(ErrorCode::ParseFailed, "组合配置不是无歧义的 JSON"))?,
        "toml" => toml_edit::de::from_str(
            std::str::from_utf8(bytes)
                .map_err(|_| CommandError::new(ErrorCode::ParseFailed, "组合配置不是 UTF-8"))?,
        )
        .map_err(|_| CommandError::new(ErrorCode::ParseFailed, "组合配置不是有效 TOML"))?,
        _ => {
            return Err(CommandError::new(
                ErrorCode::UnsupportedFormat,
                "此格式尚未核实同文件多资源投影",
            ));
        }
    };
    let document = SecretDocument(value);
    if !document.0.is_object() {
        return Err(CommandError::new(
            ErrorCode::ParseFailed,
            "组合配置根节点必须是对象",
        ));
    }
    Ok(document)
}

fn overlapping_scope() -> CommandError {
    CommandError::new(
        ErrorCode::PathConflict,
        "同文件投影的受管字段重复或祖先重叠",
    )
}

/// 组合只生成正文；调用方仍须持有目标锁，先登记完整恢复计划，再一次发布整文件。
pub(crate) fn merge_config_projections(
    format: &str,
    original: &[u8],
    step_list: &mut [ConfigProjectionStep<'_>],
) -> Result<SecretValue, CommandError> {
    if !(1..=512).contains(&step_list.len()) {
        return Err(CommandError::invalid("同文件组合需要 1～512 项投影"));
    }
    let mut scope = FieldScope::default();
    let mut field_count = 0usize;
    // 先核实全部归属，后执行闭包；不能先执行前项再发现后项范围歧义。
    for (index, step) in step_list.iter().enumerate() {
        field_count = field_count.saturating_add(step.managed_fields.len());
        if step.managed_fields.is_empty() || field_count > 4096 {
            return Err(CommandError::invalid("组合投影的字段为空或超过 4096 项"));
        }
        for field in step.managed_fields {
            if !(1..=64).contains(&field.key_path.len())
                || field.key_path.iter().any(|key| {
                    key.is_empty() || key.len() > 512 || key.chars().any(char::is_control)
                })
            {
                return Err(CommandError::invalid("组合投影字段路径无效"));
            }
            scope.insert(&field.key_path, index)?;
        }
    }
    let mut before = parse(format, original)?;
    let mut content = SecretValue::new(original.to_vec());
    for (index, step) in step_list.iter_mut().enumerate() {
        let projected = (step.merge)(content.bytes()).map_err(|error| {
            // 闭包只负责投影，不能把解析器或凭据中的原文附到公开错误。
            CommandError::new(
                error.code,
                &format!("第 {} 项受管配置投影失败，请重新预览并核对来源", index + 1),
            )
        })?;
        let after = parse(format, projected.bytes())?;
        if !scope.permits(Some(&before.0), Some(&after.0), index) {
            return Err(CommandError::conflict(format!(
                "第 {} 项配置投影修改了本项受管范围之外的字段",
                index + 1,
            )));
        }
        // 不同投影可能采用不同缩进或末尾换行；无语义变化时保留当前代字节，避免反复重写。
        if before.0 == after.0 {
            continue;
        }
        before = after;
        content = projected;
    }
    Ok(content)
}
