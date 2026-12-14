use crate::{
    domain::{
        CommandError, ErrorCode,
        export_safety::ExportContentGuard,
        mcp::{McpConfig, McpCredentialSlot, native::*},
        strict_json::StrictJSON,
    },
    platform::credential::SecretValue,
};
use serde_json::Value;
use zeroize::Zeroizing;

// 秘密不实现 Debug/Serialize，正文只在预览生命周期中保留。
pub(crate) struct NativeMcpCandidate {
    pub name: String,
    pub config: McpConfig,
    pub secret_list: Vec<(String, SecretValue)>,
}

pub(crate) fn parse(payload: &[u8]) -> Result<Vec<NativeMcpCandidate>, CommandError> {
    if payload.is_empty() || payload.len() > 2 * 1024 * 1024 {
        return Err(CommandError::new(
            ErrorCode::BodyTooLarge,
            "原生MCP输入不能为空且最多2MiB",
        ));
    }
    let StrictJSON(root) = serde_json::from_slice(payload).map_err(|_| invalid())?;
    let server_map = root
        .as_object()
        .and_then(|root| root.get("mcpServers"))
        .and_then(Value::as_object)
        .ok_or_else(invalid)?;
    if server_map.is_empty() || server_map.len() > 200 {
        return Err(invalid());
    }
    let mut candidate_list = Vec::with_capacity(server_map.len());
    for (name, value) in server_map {
        if name.trim().is_empty()
            || name.chars().count() > 120
            || name.chars().any(char::is_control)
        {
            return Err(invalid());
        }
        let definition = value.as_object().ok_or_else(invalid)?;
        if definition.keys().any(|key| {
            !["type", "command", "args", "url", "env", "headers"].contains(&key.as_str())
        }) {
            return Err(unsupported());
        }
        let transport = match definition.get("type").and_then(Value::as_str) {
            Some("stdio") => McpTransport::Stdio,
            Some("http") => McpTransport::Http,
            Some("sse") => McpTransport::Sse,
            None if !definition.contains_key("type") && definition.contains_key("command") => {
                McpTransport::Stdio
            }
            _ => return Err(unsupported()),
        };
        if (transport == McpTransport::Stdio
            && (definition.contains_key("url") || definition.contains_key("headers")))
            || (transport != McpTransport::Stdio
                && ["command", "args", "env"]
                    .iter()
                    .any(|key| definition.contains_key(*key)))
        {
            return Err(invalid());
        }
        let mut config = McpConfig {
            command: definition.get("command").map(text).transpose()?,
            argument_list: definition
                .get("args")
                .map(|value| {
                    value
                        .as_array()
                        .ok_or_else(invalid)?
                        .iter()
                        .map(text)
                        .collect()
                })
                .transpose()?
                .unwrap_or_default(),
            url: definition.get("url").map(text).transpose()?,
            credential_slot_list: Vec::new(),
            native_options: None,
        };
        let mut options = McpNativeOptions {
            transport,
            environment_list: Vec::new(),
            header_list: Vec::new(),
            argument_credential_list: Vec::new(),
        };
        let mut secret_list = Vec::new();
        for (field, kind, target) in [
            ("env", "api_key", &mut options.environment_list),
            ("headers", "custom_header", &mut options.header_list),
        ] {
            if let Some(value) = definition.get(field) {
                for (key, value) in value.as_object().ok_or_else(invalid)? {
                    let value = text(value)?;
                    let mapping = if value.is_empty() {
                        McpNativeValue::Empty
                    } else {
                        let slot = format!("native_{}", secret_list.len());
                        config.credential_slot_list.push(McpCredentialSlot {
                            slot: slot.clone(),
                            kind: kind.into(),
                        });
                        secret_list.push((slot.clone(), SecretValue::new(value.into_bytes())));
                        McpNativeValue::Credential { slot }
                    };
                    target.push(McpNativeField {
                        name: key.clone(),
                        value: mapping,
                    });
                }
            }
        }
        let mut index = 0;
        while index < config.argument_list.len() {
            let argument = &config.argument_list[index];
            let marked = if let Some((flag, value)) = argument.split_once('=') {
                credential_flag(flag).then(|| (index, format!("{flag}="), value.to_owned()))
            } else if credential_flag(argument) {
                let value = config.argument_list.get(index + 1).ok_or_else(invalid)?;
                Some((index + 1, String::new(), value.clone()))
            } else {
                None
            };
            if let Some((value_index, prefix, value)) = marked {
                if value.is_empty() {
                    return Err(invalid());
                }
                let slot = format!("native_{}", secret_list.len());
                config.credential_slot_list.push(McpCredentialSlot {
                    slot: slot.clone(),
                    kind: "api_key".into(),
                });
                secret_list.push((slot.clone(), SecretValue::new(value.into_bytes())));
                config.argument_list[value_index] = prefix.clone();
                options
                    .argument_credential_list
                    .push(McpArgumentCredential {
                        index: value_index,
                        slot,
                        prefix,
                    });
                index = value_index;
            }
            index += 1;
        }
        if secret_list
            .iter()
            .any(|(_, value)| value.bytes().len() > 64 * 1024)
        {
            return Err(invalid());
        }
        config.native_options = Some(options);
        config.validate()?;
        candidate_list.push(NativeMcpCandidate {
            name: name.clone(),
            config,
            secret_list,
        });
    }
    // 对全部已提取值建立检查，防止同一秘密又出现在其他节点的名称/命令/参数中。
    let mut pattern_list: Vec<Zeroizing<Vec<u8>>> = Vec::new();
    let mut pattern_bytes = 0;
    for (_, secret) in candidate_list.iter().flat_map(|entry| &entry.secret_list) {
        super::export_safety_service::append_secret_patterns(
            &mut pattern_list,
            &mut pattern_bytes,
            secret.bytes(),
        )?;
    }
    let pattern_slice_list = pattern_list
        .iter()
        .map(|pattern| pattern.as_slice())
        .collect::<Vec<_>>();
    let guard = ExportContentGuard::new(&pattern_slice_list)?;
    for entry in &candidate_list {
        guard.inspect_json(&serde_json::json!({"name":entry.name,"config":entry.config}))?;
    }
    Ok(candidate_list)
}

fn text(value: &Value) -> Result<String, CommandError> {
    let value = value.as_str().ok_or_else(invalid)?;
    if value.contains("${") || value.chars().any(char::is_control) {
        return Err(unsupported());
    }
    Ok(value.to_owned())
}
fn unsupported() -> CommandError {
    CommandError::new(
        ErrorCode::UnsupportedVersion,
        "原生MCP存在未核实字段、传输或动态展开，未导入任何节点",
    )
}
