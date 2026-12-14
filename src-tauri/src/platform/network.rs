use crate::domain::{CommandError, ErrorCode};
use std::{net::SocketAddr, time::Duration};

pub(crate) async fn resolve_host(host: &str, port: u16) -> Result<Vec<SocketAddr>, CommandError> {
    let address_list = tokio::time::timeout(
        Duration::from_secs(5),
        tokio::net::lookup_host((host, port)),
    )
    .await
    .map_err(|_| CommandError::new(ErrorCode::UpstreamUnavailable, "DNS 解析超时"))?
    .map_err(|_| CommandError::new(ErrorCode::UpstreamUnavailable, "DNS 解析失败"))?;
    let mut resolved_list = Vec::new();
    for address in address_list {
        if resolved_list.len() >= 16 {
            return Err(CommandError::new(
                ErrorCode::PermissionDenied,
                "DNS 地址过多，拒绝连接",
            ));
        }
        resolved_list.push(address);
    }
    resolved_list.sort_unstable();
    resolved_list.dedup();
    if resolved_list.is_empty() {
        return Err(CommandError::new(
            ErrorCode::UpstreamUnavailable,
            "DNS 未返回地址",
        ));
    }
    Ok(resolved_list)
}
