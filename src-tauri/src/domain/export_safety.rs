use super::{CommandError, ErrorCode};
use aho_corasick::{AhoCorasick, AhoCorasickBuilder, AhoCorasickKind};
use regex::bytes::{Regex, RegexSet};
use serde_json::Value;

/// 仅识别明确的认证语法；不能把未命中视为任意自由内容均不含秘密。
pub(crate) struct ExportContentGuard {
    known: AhoCorasick,
    marker: RegexSet,
    redacted_placeholder: Regex,
}

impl ExportContentGuard {
    pub fn new(pattern_list: &[impl AsRef<[u8]>]) -> Result<Self, CommandError> {
        let known = AhoCorasickBuilder::new()
            .kind(Some(AhoCorasickKind::NoncontiguousNFA))
            .build(pattern_list)
            .map_err(|_| failed())?;
        if known.memory_usage() > 64 * 1024 * 1024 {
            return Err(CommandError::new(
                ErrorCode::BodyTooLarge,
                "内容凭据匹配器超过内存预算",
            ));
        }
        let marker = RegexSet::new([
                r"(?i)-----BEGIN (?:[A-Z0-9]+ )*PRIVATE KEY-----",
                r#"(?i)(?:authorization|proxy-authorization|x-api-key)["']?\s*[:=]\s*["']?[^\s"',}\]]+"#,
                // 非锚定搜索已能匹配字段后缀；可选长前缀只会增加长字母串的扫描开销。
                r#"(?i)(?:api[_-]?key|access[_-]?token|refresh[_-]?token|auth[_-]?token|client[_-]?secret|secret[_-]?access[_-]?key|session[_-]?token|password)["']?\s*[:=]\s*["']?[^\s"',}\]]+"#,
                r"\bsk-[A-Za-z0-9_-]{20,}",
                r"\b(?:ghp_|github_pat_|glpat-|xoxb-|xoxp-)[A-Za-z0-9_-]{20,}",
                r"\bAIza[0-9A-Za-z_-]{35}",
                r"\b(?:AKIA|ASIA)[A-Z0-9]{16}\b",
                r"\beyJ[A-Za-z0-9_-]{5,}\.[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}",
            ])
            .map_err(|_| failed())?;
        let redacted_placeholder =
            Regex::new(r#""<redacted>"([ \t\r\n,}\]]|$)"#).map_err(|_| failed())?;
        Ok(Self {
            known,
            marker,
            redacted_placeholder,
        })
    }

    pub fn inspect_bytes(&self, byte_array: &[u8]) -> Result<(), CommandError> {
        if self.known.is_match(byte_array) {
            return Err(blocked());
        }
        // 只忽略完整的 JSON 脱敏占位值；真实凭据仍先对原始字节匹配。
        let marker_content = self
            .redacted_placeholder
            .replace_all(byte_array, &b"\"\"$1"[..]);
        if self.marker.is_match(&marker_content) {
            return Err(blocked());
        }
        Ok(())
    }

    pub fn inspect_json(&self, value: &Value) -> Result<(), CommandError> {
        match value {
            Value::String(value) => self.inspect_bytes(value.as_bytes()),
            Value::Array(list) => {
                for (index, item) in list.iter().enumerate() {
                    if let Some(argument) = item.as_str() {
                        let (flag, inline_value) = argument
                            .split_once('=')
                            .map_or((argument, None), |(flag, value)| (flag, Some(value)));
                        let normalized = flag
                            .trim_start_matches('-')
                            .replace(['-', '_'], "")
                            .to_ascii_lowercase();
                        if flag.starts_with('-')
                            && [
                                "apikey",
                                "accesstoken",
                                "refreshtoken",
                                "authtoken",
                                "token",
                                "password",
                                "clientsecret",
                                "secretaccesskey",
                                "sessiontoken",
                            ]
                            .contains(&normalized.as_str())
                            && inline_value
                                .or_else(|| list.get(index + 1).and_then(Value::as_str))
                                .is_some_and(|value| !value.is_empty())
                        {
                            return Err(blocked());
                        }
                    }
                    self.inspect_json(item)?;
                }
                Ok(())
            }
            Value::Object(map) => {
                for (key, value) in map {
                    self.inspect_bytes(key.as_bytes())?;
                    let normalized = key
                        .chars()
                        .filter(|ch| ch.is_ascii_alphanumeric())
                        .flat_map(char::to_lowercase)
                        .collect::<String>();
                    if [
                        "authorization",
                        "proxyauthorization",
                        "apikey",
                        "accesstoken",
                        "refreshtoken",
                        "clientsecret",
                        "secretaccesskey",
                        "sessiontoken",
                        "password",
                        "privatekey",
                    ]
                    .contains(&normalized.as_str())
                        && !value.is_null()
                        && value.as_str() != Some("")
                        && value.as_str() != Some("<redacted>")
                    {
                        return Err(blocked());
                    }
                    self.inspect_json(value)?;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }
}

fn blocked() -> CommandError {
    CommandError::new(
        ErrorCode::CredentialConflict,
        "内容包含凭据或疑似认证材料，请移入系统密钥链槽位并清理自由内容后重试",
    )
}
fn failed() -> CommandError {
    CommandError::internal("无法建立内容检查器")
}
