use serde_json::Value;

mod request;
mod response;
mod stream;
#[cfg(test)]
mod tests;

pub(crate) use request::validate_request;
pub(crate) use response::{chat_usage, observe_json};
pub(crate) use stream::GeminiObserver;

pub(crate) const ROUTE_SUFFIX: &str = "/v1beta/models/{model}:generateContent";
pub(crate) const STREAM_ROUTE_SUFFIX: &str = "/v1beta/models/{model}:streamGenerateContent";

pub(crate) fn is_model_segment(model: &str) -> bool {
    !model.is_empty()
        && model.len() <= 200
        && model != "."
        && model != ".."
        && model
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

pub(crate) fn path_model<'a>(path: &'a str, tool: &str) -> Option<&'a str> {
    let prefix = format!("/agent-dock/{tool}/v1beta/models/");
    path.strip_prefix(&prefix)
        .and_then(|suffix| {
            suffix
                .strip_suffix(":generateContent")
                .or_else(|| suffix.strip_suffix(":streamGenerateContent"))
        })
        .filter(|model| is_model_segment(model))
}

fn object_fields<'a>(
    value: &'a Value,
    field_list: &[&str],
) -> Result<&'a serde_json::Map<String, Value>, &'static str> {
    let field_map = value.as_object().ok_or("invalid_input")?;
    if field_map
        .keys()
        .any(|key| !field_list.contains(&key.as_str()))
    {
        return Err("unsupported_format");
    }
    Ok(field_map)
}
