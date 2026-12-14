use crate::{
    domain::{
        CommandError, ErrorCode, ToolId,
        mcp::{native::*, tool_sync::McpToolSyncSource},
        strict_json::StrictJSON,
    },
    platform::credential::{CredentialStore, SecretValue},
};
use serde_json::{Map, Value};

pub(crate) fn node_name(source: &McpToolSyncSource) -> String {
    format!("agent-dock-{}", source.mcp_id)
}

pub(crate) fn managed_field(tool_id: &ToolId, name: &str) -> crate::config::contract::ManagedField {
    crate::config::contract::ManagedField {
        mode: "mcp".into(),
        key_path: vec![root_key(tool_id).into(), name.into()],
        value_type: "secret".into(),
        secret_slot: "mcp".into(),
    }
}

/// 仅在可信投影边界恢复秘密；结果不实现 Debug/Serialize，不经 IPC 返回。
pub(crate) fn node(
    source: &McpToolSyncSource,
    store: &dyn CredentialStore,
) -> Result<SecretValue, CommandError> {
    source.config.validate()?;
    let config = &source.config;
    let options = config.native_options.as_ref();
    if options.is_none() && !config.credential_slot_list.is_empty() {
        return Err(CommandError::new(
            ErrorCode::UnsupportedVersion,
            "手工 MCP 的凭据槽位没有原生字段映射，请重新导入原生配置",
        ));
    }
    let transport = options
        .map(|item| item.transport)
        .unwrap_or(if config.command.is_some() {
            McpTransport::Stdio
        } else {
            McpTransport::Http
        });
    let mut object = Map::new();
    object.insert(
        "type".into(),
        Value::String(
            match transport {
                McpTransport::Stdio => "stdio",
                McpTransport::Http => "http",
                McpTransport::Sse => "sse",
            }
            .into(),
        ),
    );
    let resolve = |slot: &str| -> Result<String, CommandError> {
        let binding = source
            .reference_list
            .iter()
            .find(|entry| entry.slot == slot)
            .ok_or_else(|| {
                CommandError::new(
                    ErrorCode::CredentialConflict,
                    "同步所需凭据引用已失效，请重新关联或手动移除旧受管节点",
                )
            })?;
        binding.validate_mcp(source.mcp_id)?;
        if !config
            .credential_slot_list
            .iter()
            .any(|entry| entry.slot == slot && entry.kind == binding.kind.as_str())
        {
            return Err(CommandError::new(
                ErrorCode::CredentialConflict,
                "MCP 凭据类型与原生映射不一致",
            ));
        }
        let secret = store
            .get(&binding.reference)
            .map_err(|_| CommandError::new(ErrorCode::KeychainUnavailable, "系统密钥链无法读取"))?
            .ok_or_else(|| {
                CommandError::new(
                    ErrorCode::CredentialConflict,
                    "受管节点的凭据已不可读，停止同步",
                )
            })?;
        let text = std::str::from_utf8(secret.bytes())
            .map_err(|_| CommandError::invalid("原生 MCP 凭据必须为 UTF-8 文本"))?;
        if text.is_empty()
            || text.len() > 64 * 1024
            || text.chars().any(char::is_control)
            || text.contains("${")
        {
            return Err(CommandError::invalid("原生 MCP 凭据内容不符合投影边界"));
        }
        Ok(text.to_owned())
    };
    let fields = |field_list: &[McpNativeField]| -> Result<Value, CommandError> {
        let mut object = Map::new();
        for field in field_list {
            object.insert(
                field.name.clone(),
                Value::String(match &field.value {
                    McpNativeValue::Empty => String::new(),
                    McpNativeValue::Credential { slot } => resolve(slot)?,
                }),
            );
        }
        Ok(Value::Object(object))
    };
    if let Some(command) = &config.command {
        object.insert("command".into(), Value::String(command.clone()));
        let mut argument_list = config.argument_list.clone();
        if let Some(options) = options {
            for entry in &options.argument_credential_list {
                argument_list[entry.index] = format!("{}{}", entry.prefix, resolve(&entry.slot)?);
            }
            object.insert("env".into(), fields(&options.environment_list)?);
        } else {
            object.insert("env".into(), Value::Object(Map::new()));
        }
        object.insert("args".into(), serde_json::json!(argument_list));
    } else {
        object.insert(
            "url".into(),
            Value::String(
                config
                    .url
                    .clone()
                    .ok_or_else(|| CommandError::invalid("MCP URL 缺失"))?,
            ),
        );
        if let Some(options) = options {
            if !options.header_list.is_empty() {
                object.insert("headers".into(), fields(&options.header_list)?);
            }
        }
    }
    if object
        .values()
        .any(|value| value.to_string().contains("${"))
    {
        return Err(CommandError::invalid("动态变量尚未纳入 MCP 同步合同"));
    }
    let native = if source.tool_id == ToolId::Codex {
        crate::config::codex_mcp::native_node(Value::Object(object))?
    } else {
        Value::Object(object)
    };
    Ok(SecretValue::new(
        serde_json::to_vec(&native).map_err(|_| CommandError::internal("MCP 投影无法编码"))?,
    ))
}

/// 逐节点核对原发布内容；前缀相同或正文相同都不能代替归属收据。
pub(crate) fn merge(
    tool_id: &ToolId,
    original: &[u8],
    name: &str,
    previous: Option<&SecretValue>,
    desired: Option<&SecretValue>,
) -> Result<(SecretValue, &'static str), CommandError> {
    let mut root = read(tool_id, original)?;
    let root_key = root_key(tool_id);
    let object = root
        .as_object_mut()
        .ok_or_else(|| CommandError::invalid("原生配置根节点必须为对象"))?;
    if object.get(root_key).is_some_and(|value| !value.is_object()) {
        return Err(CommandError::invalid("mcpServers 必须为对象"));
    }
    let current = object
        .get(root_key)
        .and_then(Value::as_object)
        .and_then(|map| map.get(name));
    let previous: Option<Value> = previous
        .map(|bytes| serde_json::from_slice(bytes.bytes()))
        .transpose()
        .map_err(|_| CommandError::internal("归属投影无法读取"))?;
    let desired: Option<Value> = desired
        .map(|bytes| serde_json::from_slice(bytes.bytes()))
        .transpose()
        .map_err(|_| CommandError::internal("目标投影无法读取"))?;
    if let Some(current) = current {
        if previous.as_ref() != Some(current) {
            return Err(CommandError::new(
                ErrorCode::ExternalModified,
                "同名 MCP 节点归属不明或已被外部修改，请重新加载并人工核对",
            ));
        }
    }
    let action = match (current, desired.as_ref()) {
        (None, None) => "unchanged",
        (Some(current), Some(desired)) if current == desired => "unchanged",
        (None, Some(_)) => "add",
        (Some(_), None) => "remove",
        _ => "update",
    };
    if action == "unchanged" {
        return Ok((SecretValue::new(original.to_vec()), action));
    }
    if *tool_id == ToolId::Codex {
        return Ok((
            crate::config::codex_mcp::replace(original, name, desired)?,
            action,
        ));
    }
    if let Some(desired) = desired {
        object
            .entry(root_key)
            .or_insert_with(|| Value::Object(Map::new()))
            .as_object_mut()
            .ok_or_else(|| CommandError::invalid("mcpServers 必须为对象"))?
            .insert(name.into(), desired);
    } else if let Some(map) = object.get_mut(root_key).and_then(Value::as_object_mut) {
        map.remove(name);
    }
    let mut bytes =
        serde_json::to_vec_pretty(&root).map_err(|_| CommandError::internal("MCP 配置无法编码"))?;
    bytes.push(b'\n');
    Ok((SecretValue::new(bytes), action))
}

pub(crate) fn root_key(tool_id: &ToolId) -> &'static str {
    if *tool_id == ToolId::Codex {
        "mcp_servers"
    } else {
        "mcpServers"
    }
}

pub(crate) fn read(tool_id: &ToolId, original: &[u8]) -> Result<Value, CommandError> {
    if *tool_id == ToolId::Codex {
        crate::config::codex_mcp::verify_writable(original)?;
        return crate::config::codex_mcp::read(original);
    }
    let StrictJSON(root) = serde_json::from_slice(original).map_err(|_| {
        CommandError::new(ErrorCode::ParseFailed, "原生 MCP 配置不是无重复键的 JSON")
    })?;
    Ok(root)
}
