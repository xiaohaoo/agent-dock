//! Gemini 明确转换子范围；身份、内容与原生计量分别校验。

mod messages_stream;
#[cfg(test)]
pub(crate) mod messages_stream_tests;
mod request;
mod response;
mod responses_stream;
#[cfg(test)]
pub(crate) mod responses_stream_tests;
mod stream;
#[cfg(test)]
mod stream_tests;
#[cfg(test)]
mod tests;

pub(crate) use messages_stream::GeminiMessagesEncoder;
pub(crate) use request::decode_request;
pub(crate) use response::encode_json;
pub(crate) use responses_stream::GeminiResponsesEncoder;
pub(crate) use stream::GeminiChatEncoder;

use serde_json::Value;

const MAX_BODY_BYTES: usize = 10 * 1024 * 1024;
const MAX_CONTENT_BLOCKS: usize = 1024;

fn fields(value: &Value, allowed: &[&str]) -> Result<(), &'static str> {
    if value
        .as_object()
        .ok_or("parse_failed")?
        .iter()
        .any(|(key, value)| {
            !allowed.contains(&key.as_str())
                && !value.is_null()
                && !value.as_array().is_some_and(Vec::is_empty)
        })
    {
        return Err("unsupported_format");
    }
    Ok(())
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

fn valid_id(id: &str) -> bool {
    valid_name(id)
}

fn check_size(value: &Value) -> Result<(), &'static str> {
    if serde_json::to_vec(value).map_err(|_| "parse_failed")?.len() > MAX_BODY_BYTES {
        return Err("body_too_large");
    }
    Ok(())
}
