use super::{CommandError, ErrorCode, sync_target::is_public_sync_ip};
use reqwest::Url;
use std::net::{IpAddr, SocketAddr};

pub(crate) fn parse_url(value: &str) -> Result<Url, CommandError> {
    let url = Url::parse(value).map_err(|_| CommandError::invalid("Provider 地址无效"))?;
    if value.len() > 2048
        || value.trim() != value
        || value.chars().any(char::is_control)
        || !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.port_or_known_default() == Some(0)
    {
        return Err(CommandError::invalid(
            "Provider 地址必须为无凭据、查询串和片段的 HTTP(S) 地址",
        ));
    }
    Ok(url)
}

pub(crate) fn validate_addresses(
    address_list: &[SocketAddr],
    allow_private: bool,
) -> Result<(), CommandError> {
    if address_list.is_empty()
        || address_list.len() > 16
        || address_list
            .iter()
            .any(|address| !is_allowed_ip(address.ip(), allow_private))
    {
        return Err(CommandError::new(
            ErrorCode::PermissionDenied,
            "Provider 地址包含未获许可的本机、私网或保留地址",
        ));
    }
    Ok(())
}

fn is_allowed_ip(ip: IpAddr, allow_private: bool) -> bool {
    // 映射地址必须先还原，否则可能绕过 IPv4 的元数据和保留段限制。
    let ip = match ip {
        IpAddr::V6(ip) => ip
            .to_ipv4_mapped()
            .map(IpAddr::V4)
            .unwrap_or(IpAddr::V6(ip)),
        ip => ip,
    };
    if is_public_sync_ip(ip) {
        return true;
    }
    if !allow_private {
        return false;
    }
    match ip {
        IpAddr::V4(ip) => ip.is_loopback() || ip.is_private(),
        IpAddr::V6(ip) => {
            ip.is_loopback()
                || (ip.is_unique_local()
                    && ip != std::net::Ipv6Addr::new(0xfd00, 0xec2, 0, 0, 0, 0, 0, 0x254))
        }
    }
}
