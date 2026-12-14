use crate::{
    domain::{CommandError, ErrorCode},
    platform::credential::SecretValue,
};
use serde_json::{Map, Value};
use toml_edit::{DocumentMut, Item, Table};

pub(crate) fn read(bytes: &[u8]) -> Result<Value, CommandError> {
    toml_edit::de::from_str(std::str::from_utf8(bytes).map_err(|_| parse_error())?)
        .map_err(|_| parse_error())
}

/// 只导入已核实的服务字段；顶层 Provider 等配置不进入资源库。
pub(crate) fn import(bytes: &[u8]) -> Result<SecretValue, CommandError> {
    if bytes.is_empty() || bytes.len() > 2 * 1024 * 1024 {
        return Err(CommandError::new(
            ErrorCode::BodyTooLarge,
            "原生MCP输入不能为空且最多2MiB",
        ));
    }
    let root = read(bytes)?;
    let server_map = root
        .get("mcp_servers")
        .and_then(Value::as_object)
        .filter(|map| !map.is_empty() && map.len() <= 200)
        .ok_or_else(|| CommandError::invalid("Codex mcp_servers 必须包含 1 至 200 个服务"))?;
    let mut converted_map = Map::new();
    for (name, value) in server_map {
        let mut definition = value.as_object().cloned().ok_or_else(unsupported)?;
        if definition
            .keys()
            .any(|key| !["command", "args", "env", "url", "http_headers"].contains(&key.as_str()))
        {
            return Err(unsupported());
        }
        let transport = if definition.contains_key("command") {
            "stdio"
        } else {
            "http"
        };
        definition.insert("type".into(), Value::String(transport.into()));
        if let Some(header_map) = definition.remove("http_headers") {
            definition.insert("headers".into(), header_map);
        }
        converted_map.insert(name.clone(), Value::Object(definition));
    }
    Ok(SecretValue::new(
        serde_json::to_vec(&serde_json::json!({"mcpServers":converted_map}))
            .map_err(|_| CommandError::internal("Codex MCP 无法转换"))?,
    ))
}

/// 内部共同节点只在可信边界转换为 Codex 原生字段，绝不把 SSE 当成 HTTP。
pub(crate) fn native_node(mut node: Value) -> Result<Value, CommandError> {
    let definition = node.as_object_mut().ok_or_else(unsupported)?;
    match definition.remove("type").as_ref().and_then(Value::as_str) {
        Some("stdio" | "http") => (),
        _ => return Err(unsupported()),
    }
    if let Some(header_map) = definition.remove("headers") {
        definition.insert("http_headers".into(), header_map);
    }
    Ok(node)
}

/// 仅改受管服务；保留其他表和注释，不把整个 TOML 反序列化后重写。
pub(crate) fn replace(
    bytes: &[u8],
    name: &str,
    desired: Option<Value>,
) -> Result<SecretValue, CommandError> {
    let mut document = std::str::from_utf8(bytes)
        .map_err(|_| parse_error())?
        .parse::<DocumentMut>()
        .map_err(|_| parse_error())?;
    if document
        .get("mcp_servers")
        .is_some_and(|item| !item.is_table())
    {
        return Err(unsupported());
    }
    if document.get("mcp_servers").is_none() {
        document.insert("mcp_servers", Item::Table(Table::new()));
    }
    let table = document
        .get_mut("mcp_servers")
        .and_then(Item::as_table_mut)
        .ok_or_else(unsupported)?;
    if let Some(desired) = desired {
        let node = toml_edit::ser::to_document(&desired)
            .map_err(|_| CommandError::internal("Codex MCP 无法编码"))?;
        table.insert(name, Item::Table(node.into_table()));
    } else {
        table.remove(name);
    }
    Ok(SecretValue::new(document.to_string().into_bytes()))
}

pub(crate) fn verify_writable(bytes: &[u8]) -> Result<(), CommandError> {
    let document = std::str::from_utf8(bytes)
        .map_err(|_| parse_error())?
        .parse::<DocumentMut>()
        .map_err(|_| parse_error())?;
    if document
        .get("mcp_servers")
        .is_some_and(|item| !item.is_table())
    {
        return Err(unsupported());
    }
    Ok(())
}

fn parse_error() -> CommandError {
    CommandError::new(ErrorCode::ParseFailed, "Codex MCP 文件不是有效 UTF-8 TOML")
}
fn unsupported() -> CommandError {
    CommandError::new(
        ErrorCode::UnsupportedVersion,
        "Codex MCP 存在未核实字段、传输或表格式，未执行写入",
    )
}
