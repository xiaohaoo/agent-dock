//! 无状态 Responses 与既有 Chat 中间格式的显式转换边界。

mod output;
mod request;

pub(crate) use output::ResponsesEncoder;
pub(crate) use request::decode_request;

#[cfg(test)]
mod tests;
