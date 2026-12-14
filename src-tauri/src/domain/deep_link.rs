use super::{CommandError, ErrorCode};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeepLinkAction {
    Import(DeepLinkKind),
    Open { resource: String, id: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeepLinkKind {
    Provider,
    Mcp,
    Prompt,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    version: u32,
    nonce: String,
    expires_at: i64,
    payload: serde_json::Value,
}

#[derive(Debug, Clone)]
pub struct ParsedDeepLink {
    pub action: DeepLinkAction,
    pub nonce: String,
    pub expires_at: i64,
    pub payload: serde_json::Value,
    pub payload_hash: String,
}

impl ParsedDeepLink {
    pub fn parse(input: &str) -> Result<Self, CommandError> {
        if input.len() > 8192 {
            return Err(CommandError::invalid("深度链接长度超过 8 KiB"));
        }
        let url = reqwest::Url::parse(input)
            .map_err(|_| CommandError::new(ErrorCode::ParseFailed, "深度链接格式无效"))?;
        if url.scheme() != "agent-dock"
            || url.username() != ""
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || url.host_str().is_none()
        {
            return Err(CommandError::new(
                ErrorCode::ParseFailed,
                "深度链接 scheme 或路径无效",
            ));
        }
        let segments = url
            .path_segments()
            .ok_or_else(|| CommandError::new(ErrorCode::ParseFailed, "深度链接路径无效"))?
            .collect::<Vec<_>>();
        let action = match (url.host_str(), segments.as_slice()) {
            (Some("import"), [kind, payload]) => {
                let kind = match *kind {
                    "provider" => DeepLinkKind::Provider,
                    "mcp" => DeepLinkKind::Mcp,
                    "prompt" => DeepLinkKind::Prompt,
                    _ => {
                        return Err(CommandError::new(
                            ErrorCode::UnsupportedFormat,
                            "深度链接导入类型不受支持",
                        ));
                    }
                };
                let bytes = URL_SAFE_NO_PAD.decode(payload.as_bytes()).map_err(|_| {
                    CommandError::new(ErrorCode::ParseFailed, "深度链接载荷编码无效")
                })?;
                let envelope: Envelope = serde_json::from_slice(&bytes).map_err(|_| {
                    CommandError::new(ErrorCode::ParseFailed, "深度链接载荷 JSON 无效")
                })?;
                if envelope.version != 1
                    || envelope.nonce.len() < 8
                    || envelope.nonce.len() > 128
                    || envelope.nonce.chars().any(char::is_control)
                {
                    return Err(CommandError::new(
                        ErrorCode::UnsupportedVersion,
                        "深度链接版本或 nonce 无效",
                    ));
                }
                if envelope.expires_at <= crate::domain::unix_millis()? {
                    return Err(CommandError::new(ErrorCode::Conflict, "深度链接已过期"));
                }
                let payload_hash = hash_payload(&envelope.payload)?;
                return Ok(Self {
                    action: DeepLinkAction::Import(kind),
                    nonce: envelope.nonce,
                    expires_at: envelope.expires_at,
                    payload: envelope.payload,
                    payload_hash,
                });
            }
            (Some("open"), [resource, id]) if valid_resource(resource) && valid_segment(id) => {
                DeepLinkAction::Open {
                    resource: (*resource).into(),
                    id: (*id).into(),
                }
            }
            _ => {
                return Err(CommandError::new(
                    ErrorCode::ParseFailed,
                    "深度链接动作或参数无效",
                ));
            }
        };
        Ok(Self {
            action,
            nonce: String::new(),
            expires_at: 0,
            payload: serde_json::Value::Null,
            payload_hash: String::new(),
        })
    }
}

fn valid_segment(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}
fn valid_resource(value: &str) -> bool {
    matches!(
        value,
        "provider" | "mcp" | "prompt" | "project" | "session" | "settings"
    )
}
pub fn hash_payload(payload: &serde_json::Value) -> Result<String, CommandError> {
    let bytes =
        serde_json::to_vec(payload).map_err(|_| CommandError::internal("深度链接载荷编码失败"))?;
    Ok(format!("{:x}", Sha256::digest(bytes)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn provider_link(expires_at: i64) -> String {
        let envelope = serde_json::json!({
            "version": 1,
            "nonce": "nonce-12345678",
            "expires_at": expires_at,
            "payload": {
                "format": "agent-dock-provider-snapshot",
                "version": 1,
                "providers": []
            }
        });
        let encoded = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&envelope).expect("编码测试载荷"));
        format!("agent-dock://import/provider/{encoded}")
    }

    #[test]
    fn parses_versioned_provider_import_without_executing_payload() {
        let parsed = ParsedDeepLink::parse(&provider_link(
            crate::domain::unix_millis().unwrap() + 60_000,
        ))
        .expect("解析深度链接");
        assert!(matches!(
            parsed.action,
            DeepLinkAction::Import(DeepLinkKind::Provider)
        ));
        assert_eq!(parsed.nonce, "nonce-12345678");
        assert_eq!(parsed.payload["providers"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn rejects_expired_unknown_resource_and_query() {
        let expired = provider_link(crate::domain::unix_millis().unwrap() - 1);
        assert!(matches!(
            ParsedDeepLink::parse(&expired).unwrap_err().code,
            ErrorCode::Conflict
        ));
        assert!(matches!(
            ParsedDeepLink::parse("agent-dock://unknown/id")
                .unwrap_err()
                .code,
            ErrorCode::ParseFailed
        ));
        assert!(matches!(
            ParsedDeepLink::parse("agent-dock://open/provider/id?x=1")
                .unwrap_err()
                .code,
            ErrorCode::ParseFailed
        ));
    }
}
