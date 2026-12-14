//! Messages 同协议保留原生内容，独立验证状态和计量，避免经 Chat 重建丢失签名。

mod request;
mod response;

pub(crate) use request::validate_request;
pub(crate) use response::MessagesObserver;

#[cfg(test)]
mod tests;
