use super::{CommandError, ErrorCode, credential::*};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WebdavAuth {
    None,
    Basic,
    Bearer,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum SyncTargetConfig {
    Webdav {
        endpoint_url: String,
        auth: WebdavAuth,
        username: String,
    },
    S3 {
        endpoint_url: String,
        region: String,
        bucket: String,
        prefix: String,
        access_key_id: String,
        force_path_style: bool,
    },
}

impl SyncTargetConfig {
    pub fn validate(&self) -> Result<(), CommandError> {
        let endpoint = match self {
            Self::Webdav { endpoint_url, .. } | Self::S3 { endpoint_url, .. } => endpoint_url,
        };
        let url = reqwest::Url::parse(endpoint)
            .map_err(|_| CommandError::invalid("同步端点必须是有效 HTTPS 地址"))?;
        if endpoint.len() > 2048
            || endpoint.trim() != endpoint
            || url.scheme() != "https"
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || url.host_str().is_none()
        {
            return Err(CommandError::invalid(
                "同步端点仅支持无认证、查询串和片段的 HTTPS 地址",
            ));
        }
        let host = url
            .host_str()
            .unwrap_or_default()
            .trim_end_matches('.')
            .to_ascii_lowercase();
        if host == "localhost"
            || [".localhost", ".local", ".internal"]
                .iter()
                .any(|suffix| host.ends_with(suffix))
            || !host.contains('.') && !host.contains(':')
        {
            return Err(CommandError::invalid("同步端点不支持本机或内部域名"));
        }
        // 这里只验证地址字面量；网络能力开放时仍需校验 DNS 并固定连接地址。
        if let Ok(ip) = host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<std::net::IpAddr>()
        {
            if !is_public_sync_ip(ip) {
                return Err(CommandError::invalid(
                    "同步端点不支持本机、私网或保留 IP 地址",
                ));
            }
        } else if host.len() > 253
            || host.split('.').any(|label| {
                label.is_empty()
                    || label.len() > 63
                    || label.starts_with('-')
                    || label.ends_with('-')
                    || !label
                        .bytes()
                        .all(|ch| ch.is_ascii_alphanumeric() || ch == b'-')
            })
        {
            return Err(CommandError::invalid("同步端点主机名无效"));
        }
        match self {
            Self::Webdav { auth, username, .. } => {
                if !url.path().ends_with('/')
                    || username.len() > 256
                    || username.chars().any(|ch| ch.is_control() || ch == ':')
                    || (auth == &WebdavAuth::Basic && username.trim().is_empty())
                    || (auth != &WebdavAuth::Basic && !username.is_empty())
                {
                    return Err(CommandError::invalid(
                        "WebDAV 必须使用目录地址；Basic 需要用户名，其他模式不保存用户名",
                    ));
                }
            }
            Self::S3 {
                region,
                bucket,
                prefix,
                access_key_id,
                ..
            } => {
                if url.path() != "/"
                    || region.is_empty()
                    || region.len() > 64
                    || !region
                        .bytes()
                        .all(|ch| ch.is_ascii_alphanumeric() || ch == b'-')
                    || bucket.len() < 3
                    || bucket.len() > 63
                    || !bucket.bytes().all(|ch| {
                        ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == b'-' || ch == b'.'
                    })
                    || !bucket.as_bytes()[0].is_ascii_alphanumeric()
                    || !bucket.as_bytes()[bucket.len() - 1].is_ascii_alphanumeric()
                    || bucket.contains("..")
                    || bucket.parse::<std::net::Ipv4Addr>().is_ok()
                    || prefix.len() > 512
                    || prefix.starts_with('/')
                    || prefix.contains('\\')
                    || prefix.chars().any(char::is_control)
                    || prefix.split('/').any(|part| part == "." || part == "..")
                    || access_key_id.is_empty()
                    || access_key_id.len() > 256
                    || access_key_id.chars().any(char::is_whitespace)
                    || access_key_id.chars().any(char::is_control)
                {
                    return Err(CommandError::invalid(
                        "S3 端点须为根地址，区域、桶、相对前缀或账号标识无效",
                    ));
                }
            }
        }
        Ok(())
    }

    pub fn slot_kind(&self, slot: &str) -> Option<CredentialKind> {
        match (self, slot) {
            (
                Self::Webdav {
                    auth: WebdavAuth::Basic,
                    ..
                },
                "password",
            )
            | (Self::S3 { .. }, "secret_access_key") => Some(CredentialKind::ApiKey),
            (
                Self::Webdav {
                    auth: WebdavAuth::Bearer,
                    ..
                },
                "token",
            )
            | (Self::S3 { .. }, "session_token") => Some(CredentialKind::OauthAccessToken),
            _ => None,
        }
    }

    pub fn same_credential_owner(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Self::Webdav {
                    endpoint_url: a,
                    auth: b,
                    username: c,
                },
                Self::Webdav {
                    endpoint_url: x,
                    auth: y,
                    username: z,
                },
            ) => (a, b, c) == (x, y, z),
            (
                Self::S3 {
                    endpoint_url: a,
                    region: b,
                    access_key_id: c,
                    ..
                },
                Self::S3 {
                    endpoint_url: x,
                    region: y,
                    access_key_id: z,
                    ..
                },
            ) => (a, b, c) == (x, y, z),
            _ => false,
        }
    }
}

pub(crate) fn is_public_sync_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            !ip.is_private()
                && !ip.is_loopback()
                && !ip.is_link_local()
                && !ip.is_multicast()
                && !ip.is_broadcast()
                && a != 0
                && a < 240
                && !(a == 100 && (64..=127).contains(&b))
                && !(a == 192 && (b == 0 || b == 168 || (b == 88 && c == 99)))
                && !(a == 198 && (b == 18 || b == 19 || (b == 51 && c == 100)))
                && !(a == 203 && b == 0 && c == 113)
        }
        std::net::IpAddr::V6(ip) => {
            let segment = ip.segments();
            // 仅接受普通全球单播；保守拒绝转换、文档、基准及协议分配段。
            (segment[0] & 0xe000) == 0x2000
                && segment[0] != 0x2002
                && !(segment[0] == 0x2001 && segment[1] < 0x0200)
                && !(segment[0] == 0x2001 && segment[1] == 0x0db8)
                && !(segment[0] == 0x3fff && segment[1] < 0x1000)
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SyncTargetWriteRequest {
    pub operation_id: Uuid,
    pub target_id: Uuid,
    pub expected_revision: u64,
    pub name: String,
    pub config: SyncTargetConfig,
    pub confirm: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SyncTargetDeleteRequest {
    pub operation_id: Uuid,
    pub target_id: Uuid,
    pub expected_revision: u64,
    pub confirm: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncTargetView {
    pub target_id: Uuid,
    pub name: String,
    pub config: SyncTargetConfig,
    pub revision: u64,
    pub configured_slot_list: Vec<String>,
    pub pending: bool,
    #[serde(default)]
    pub last_probe: Option<super::webdav_probe::WebdavProbeOutcome>,
    pub last_s3_probe: Option<super::s3_probe::S3ProbeOutcome>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SyncTargetRecord {
    pub name: String,
    pub config: SyncTargetConfig,
    pub credential_ref_list: Vec<CredentialBinding>,
}

pub(crate) fn validate_sync_binding(
    binding: &CredentialBinding,
    target_id: Uuid,
) -> Result<(), CommandError> {
    let prefix = format!("sync/{target_id}/{}/", binding.slot);
    if binding.reference.service != "agent-dock"
        || !["password", "token", "secret_access_key", "session_token"]
            .contains(&binding.slot.as_str())
        || !binding
            .reference
            .account
            .strip_prefix(&prefix)
            .is_some_and(|value| Uuid::parse_str(value).is_ok_and(|id| id.get_version_num() == 4))
    {
        return Err(CommandError::new(
            ErrorCode::CredentialConflict,
            "同步凭据引用不属于当前目标或槽位",
        ));
    }
    let kind = if ["password", "secret_access_key"].contains(&binding.slot.as_str()) {
        CredentialKind::ApiKey
    } else {
        CredentialKind::OauthAccessToken
    };
    if binding.kind != kind {
        return Err(CommandError::invalid("同步凭据类型不匹配"));
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SyncCredentialInputRequest {
    pub target_id: Uuid,
    pub expected_revision: u64,
    pub slot: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SyncCredentialUpdateRequest {
    pub operation_id: Uuid,
    pub target_id: Uuid,
    pub expected_revision: u64,
    pub change_list: Vec<CredentialEdit>,
    pub confirm: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncCredentialUpdateView {
    pub operation_id: Uuid,
    pub target_id: Uuid,
    pub revision: u64,
    pub cleanup_required: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncCredentialStatusView {
    pub target_id: Uuid,
    pub revision: u64,
    pub pending: bool,
    pub slot_list: Vec<CredentialStatusView>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SyncCredentialPlan {
    pub operation_id: Uuid,
    pub target_id: Uuid,
    pub expected_revision: u64,
    pub delete_owner: bool,
    pub previous_ref_list: Vec<CredentialBinding>,
    pub target_ref_list: Vec<CredentialBinding>,
    pub request_hash: String,
}
