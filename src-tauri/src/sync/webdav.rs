use crate::{
    domain::{
        CommandError, ErrorCode,
        sync_target::{SyncTargetConfig, WebdavAuth, is_public_sync_ip},
    },
    platform::{credential::SecretValue, network},
};
use base64::Engine;
use futures_util::StreamExt;
use reqwest::{
    Client, Method, StatusCode, Url,
    header::{self, HeaderMap, HeaderValue},
};
use std::{
    collections::HashMap,
    net::SocketAddr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use zeroize::Zeroizing;

const MAX_XML_BYTES: usize = 1024 * 1024;
const MAX_SNAPSHOT_BYTES: usize = 64 * 1024 * 1024;
const PROPFIND_BODY: &str = r#"<?xml version="1.0" encoding="utf-8"?><d:propfind xmlns:d="DAV:"><d:prop><d:resourcetype/><d:getetag/></d:prop></d:propfind>"#;

pub(crate) use crate::domain::remote_index::WebdavEtag;

pub(crate) enum WebdavObjectKey {
    Snapshot(Uuid),
    Index,
}
impl WebdavObjectKey {
    fn file_name(&self) -> Result<String, CommandError> {
        match self {
            Self::Snapshot(id) if id.get_version_num() == 4 => {
                Ok(format!("agent-dock.snapshot.{id}.adsn.zip"))
            }
            Self::Index => Ok("agent-dock.index.json".into()),
            _ => Err(CommandError::invalid("远端快照 ID 必须为 UUID v4")),
        }
    }
    fn max_size(&self) -> usize {
        match self {
            Self::Snapshot(_) => MAX_SNAPSHOT_BYTES,
            Self::Index => MAX_XML_BYTES,
        }
    }
}
pub(crate) enum PublishCondition {
    Create,
    Replace(WebdavEtag),
}

pub(crate) struct WebdavConnection {
    directory_url: Url,
    auth: WebdavAuth,
    username: String,
    secret: Option<SecretValue>,
}
impl WebdavConnection {
    pub fn new(
        config: &SyncTargetConfig,
        secret: Option<SecretValue>,
    ) -> Result<Self, CommandError> {
        config.validate()?;
        let SyncTargetConfig::Webdav {
            endpoint_url,
            auth,
            username,
        } = config
        else {
            return Err(CommandError::invalid("连接检查只支持 WebDAV 目标"));
        };
        if (auth != &WebdavAuth::None) != secret.is_some() {
            return Err(CommandError::new(
                ErrorCode::CredentialConflict,
                "WebDAV 认证凭据缺失或与模式不符",
            ));
        }
        Ok(Self {
            directory_url: Url::parse(endpoint_url)
                .map_err(|_| CommandError::invalid("WebDAV 地址无效"))?,
            auth: auth.clone(),
            username: username.clone(),
            secret,
        })
    }

    fn authorization(&self) -> Result<Option<HeaderValue>, CommandError> {
        let Some(secret) = &self.secret else {
            return Ok(None);
        };
        if secret.bytes().is_empty()
            || secret.bytes().len() > 16 * 1024
            || secret
                .bytes()
                .iter()
                .any(|ch| *ch == 0 || *ch == b'\r' || *ch == b'\n')
        {
            return Err(CommandError::new(
                ErrorCode::CredentialConflict,
                "WebDAV 凭据格式无效，请重新设置",
            ));
        }
        let value = match self.auth {
            WebdavAuth::None => return Ok(None),
            WebdavAuth::Basic => {
                let mut byte_array = Zeroizing::new(Vec::with_capacity(
                    self.username.len() + 1 + secret.bytes().len(),
                ));
                byte_array.extend_from_slice(self.username.as_bytes());
                byte_array.push(b':');
                byte_array.extend_from_slice(secret.bytes());
                let encoded =
                    Zeroizing::new(base64::engine::general_purpose::STANDARD.encode(&*byte_array));
                Zeroizing::new(format!("Basic {}", encoded.as_str()))
            }
            WebdavAuth::Bearer => {
                if !secret
                    .bytes()
                    .iter()
                    .all(|ch| ch.is_ascii_alphanumeric() || b"-._~+/=".contains(ch))
                {
                    return Err(CommandError::new(
                        ErrorCode::CredentialConflict,
                        "WebDAV Bearer Token 格式无效",
                    ));
                }
                let token = std::str::from_utf8(secret.bytes()).map_err(|_| {
                    CommandError::new(ErrorCode::CredentialConflict, "WebDAV Token 必须为 ASCII")
                })?;
                Zeroizing::new(format!("Bearer {token}"))
            }
        };
        let mut header = HeaderValue::from_str(&value).map_err(|_| {
            CommandError::new(ErrorCode::CredentialConflict, "WebDAV 认证 Header 无效")
        })?;
        header.set_sensitive(true);
        Ok(Some(header))
    }

    pub(crate) fn matches_target(&self, config: &SyncTargetConfig) -> bool {
        matches!(config, SyncTargetConfig::Webdav { endpoint_url, auth, username }
            if Url::parse(endpoint_url).ok().as_ref() == Some(&self.directory_url)
                && auth == &self.auth && username == &self.username)
    }

    fn object_url(&self, key: &WebdavObjectKey) -> Result<Url, CommandError> {
        let mut url = self.directory_url.clone();
        url.path_segments_mut()
            .map_err(|_| CommandError::invalid("WebDAV 目录地址无效"))?
            .pop_if_empty()
            .push(&key.file_name()?);
        Ok(url)
    }

    #[cfg(test)]
    pub fn for_http_test(
        url: &str,
        auth: WebdavAuth,
        username: &str,
        secret: Option<SecretValue>,
    ) -> Self {
        Self {
            directory_url: Url::parse(url).unwrap(),
            auth,
            username: username.into(),
            secret,
        }
    }
}

#[derive(Debug)]
pub(crate) struct WebdavFailure {
    pub error: CommandError,
    pub remote_may_have_changed: bool,
}
impl From<CommandError> for WebdavFailure {
    fn from(error: CommandError) -> Self {
        Self {
            error,
            remote_may_have_changed: false,
        }
    }
}
pub(crate) struct WebdavDownload {
    pub byte_array: Vec<u8>,
    pub etag: WebdavEtag,
}
pub(crate) struct WebdavProbeReport {
    pub status_code: u16,
}
struct HttpReply {
    status: StatusCode,
    header_map: HeaderMap,
    byte_array: Vec<u8>,
}

pub(crate) struct WebdavTransport {
    client_map: Mutex<HashMap<String, Client>>,
    probe_slots: Arc<tokio::sync::Semaphore>,
    timeout: Duration,
    #[cfg(test)]
    test_address: Option<SocketAddr>,
}
impl Default for WebdavTransport {
    fn default() -> Self {
        Self {
            client_map: Mutex::new(HashMap::new()),
            probe_slots: Arc::new(tokio::sync::Semaphore::new(4)),
            timeout: Duration::from_secs(30),
            #[cfg(test)]
            test_address: None,
        }
    }
}

impl WebdavTransport {
    pub fn try_probe_slot(&self) -> Result<tokio::sync::OwnedSemaphorePermit, CommandError> {
        self.probe_slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| CommandError::new(ErrorCode::LockBusy, "WebDAV 连接检查任务已满"))
    }

    async fn client_for(&self, url: &Url) -> Result<Client, CommandError> {
        let host = url
            .host_str()
            .ok_or_else(|| CommandError::invalid("WebDAV 主机无效"))?
            .trim_start_matches('[')
            .trim_end_matches(']');
        let port = url
            .port_or_known_default()
            .ok_or_else(|| CommandError::invalid("WebDAV 端口无效"))?;
        let address_list;
        #[cfg(test)]
        if let Some(address) = self.test_address {
            address_list = vec![address];
        } else {
            address_list = network::resolve_host(host, port).await?;
            Self::validate_address_list(&address_list)?;
        }
        #[cfg(not(test))]
        {
            address_list = network::resolve_host(host, port).await?;
            Self::validate_address_list(&address_list)?;
        }
        let key = format!("{}|{host}|{port}|{address_list:?}", url.scheme());
        let mut client_map = self
            .client_map
            .lock()
            .map_err(|_| CommandError::internal("WebDAV 客户端缓存不可用"))?;
        if let Some(client) = client_map.get(&key) {
            return Ok(client.clone());
        }
        let builder = Client::builder()
            .no_proxy()
            .retry(reqwest::retry::never())
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .timeout(self.timeout)
            .resolve_to_addrs(host, &address_list);
        #[cfg(test)]
        let builder = if self.test_address.is_some() {
            builder
        } else {
            builder.https_only(true)
        };
        #[cfg(not(test))]
        let builder = builder.https_only(true);
        let client = builder
            .build()
            .map_err(|_| CommandError::internal("WebDAV 客户端初始化失败"))?;
        if client_map.len() >= 8 {
            client_map.clear();
        }
        client_map.insert(key, client.clone());
        Ok(client)
    }

    pub fn validate_address_list(address_list: &[SocketAddr]) -> Result<(), CommandError> {
        if address_list.is_empty()
            || address_list.len() > 16
            || address_list
                .iter()
                .any(|address| !is_public_sync_ip(address.ip()))
        {
            return Err(CommandError::new(
                ErrorCode::PermissionDenied,
                "WebDAV DNS 包含本机、私网或保留地址，拒绝连接",
            ));
        }
        Ok(())
    }

    async fn request(
        &self,
        connection: &WebdavConnection,
        url: Url,
        method: Method,
        header_map: HeaderMap,
        body: Option<Vec<u8>>,
        max_size: usize,
        cancel: &CancellationToken,
    ) -> Result<HttpReply, WebdavFailure> {
        #[cfg(test)]
        let url = if self.test_address.is_some() {
            let mut url = url;
            url.set_scheme("http")
                .map_err(|_| CommandError::invalid("隔离 HTTP 夹具地址无效"))?;
            url
        } else {
            url
        };
        let mutation = method == Method::PUT || method == Method::DELETE;
        let attempted = AtomicBool::new(false);
        let action = async {
            let authorization = connection.authorization()?;
            let client = self.client_for(&url).await?;
            let mut builder = client
                .request(method, url)
                .headers(header_map)
                .header(header::ACCEPT_ENCODING, "identity");
            if let Some(authorization) = authorization {
                builder = builder.header(header::AUTHORIZATION, authorization);
            }
            if let Some(body) = body {
                builder = builder.body(body);
            }
            let request = builder
                .build()
                .map_err(|_| CommandError::invalid("WebDAV 请求参数无效"))?;
            if cancel.is_cancelled() {
                return Err(WebdavFailure::from(CommandError::new(
                    ErrorCode::Cancelled,
                    "WebDAV 请求已取消",
                )));
            }
            attempted.store(mutation, Ordering::SeqCst);
            let response = client.execute(request).await.map_err(|_| WebdavFailure {
                error: CommandError::new(ErrorCode::UpstreamUnavailable, "WebDAV 连接失败或超时"),
                remote_may_have_changed: mutation,
            })?;
            let status = response.status();
            if status == StatusCode::UNAUTHORIZED
                || status == StatusCode::FORBIDDEN
                || status == StatusCode::PRECONDITION_FAILED
            {
                return Err(WebdavFailure::from(
                    if status == StatusCode::PRECONDITION_FAILED {
                        CommandError::conflict("WebDAV 远端版本已变化，请重新预览")
                    } else {
                        CommandError::new(
                            ErrorCode::PermissionDenied,
                            "WebDAV 认证或目录权限被拒绝",
                        )
                    },
                ));
            }
            if status == StatusCode::NOT_FOUND && !mutation {
                return Ok(HttpReply {
                    status,
                    header_map: response.headers().clone(),
                    byte_array: Vec::new(),
                });
            }
            if !status.is_success() {
                return Err(WebdavFailure {
                    error: CommandError::new(
                        ErrorCode::UpstreamUnavailable,
                        "WebDAV 返回失败状态或重定向，未跟随新地址",
                    ),
                    remote_may_have_changed: mutation,
                });
            }
            if response
                .headers()
                .get(header::CONTENT_ENCODING)
                .is_some_and(|value| value.as_bytes() != b"identity")
            {
                return Err(WebdavFailure {
                    error: CommandError::new(
                        ErrorCode::UnsupportedFormat,
                        "WebDAV 不支持压缩传输编码",
                    ),
                    remote_may_have_changed: mutation,
                });
            }
            if response
                .content_length()
                .is_some_and(|size| size > max_size as u64)
            {
                return Err(WebdavFailure {
                    error: CommandError::new(ErrorCode::BodyTooLarge, "WebDAV 响应超过大小上限"),
                    remote_may_have_changed: mutation,
                });
            }
            let header_map = response.headers().clone();
            let mut stream = response.bytes_stream();
            let mut byte_array = Vec::new();
            while let Some(chunk) = stream.next().await {
                let chunk = chunk.map_err(|_| WebdavFailure {
                    error: CommandError::new(ErrorCode::UpstreamUnavailable, "WebDAV 响应读取中断"),
                    remote_may_have_changed: mutation,
                })?;
                if byte_array.len().saturating_add(chunk.len()) > max_size {
                    return Err(WebdavFailure {
                        error: CommandError::new(
                            ErrorCode::BodyTooLarge,
                            "WebDAV 响应超过大小上限",
                        ),
                        remote_may_have_changed: mutation,
                    });
                }
                byte_array.extend_from_slice(&chunk);
            }
            Ok(HttpReply {
                status,
                header_map,
                byte_array,
            })
        };
        tokio::select! {
            biased;
            _=cancel.cancelled()=>Err(WebdavFailure { error: CommandError::new(ErrorCode::Cancelled,"WebDAV 请求已取消"), remote_may_have_changed: attempted.load(Ordering::SeqCst) }),
            result=tokio::time::timeout(self.timeout,action)=>result.unwrap_or_else(|_| Err(WebdavFailure { error:CommandError::new(ErrorCode::UpstreamUnavailable,"WebDAV 请求超过 30 秒或连接超时"), remote_may_have_changed:attempted.load(Ordering::SeqCst) })),
        }
    }

    pub async fn probe(
        &self,
        connection: &WebdavConnection,
        cancel: &CancellationToken,
    ) -> Result<WebdavProbeReport, CommandError> {
        let mut header_map = HeaderMap::new();
        header_map.insert("depth", HeaderValue::from_static("0"));
        header_map.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/xml; charset=utf-8"),
        );
        let method = Method::from_bytes(b"PROPFIND")
            .map_err(|_| CommandError::internal("PROPFIND 方法不可用"))?;
        let response = self
            .request(
                connection,
                connection.directory_url.clone(),
                method,
                header_map,
                Some(PROPFIND_BODY.as_bytes().to_vec()),
                MAX_XML_BYTES,
                cancel,
            )
            .await
            .map_err(|failure| failure.error)?;
        if response.status != StatusCode::MULTI_STATUS {
            return Err(CommandError::new(
                ErrorCode::UpstreamUnavailable,
                "WebDAV 目录检查需要 207 Multi-Status 响应",
            ));
        }
        let properties =
            super::webdav_xml::parse_properties(&response.byte_array, &connection.directory_url)?;
        if !properties.is_collection {
            return Err(CommandError::new(
                ErrorCode::UnsupportedFormat,
                "WebDAV 目标不是目录",
            ));
        }
        // 目录 ETag 不能当作目录内对象的版本或 manifest 哈希。
        let _directory_etag = properties.etag;
        Ok(WebdavProbeReport {
            status_code: response.status.as_u16(),
        })
    }

    pub async fn get_object(
        &self,
        connection: &WebdavConnection,
        key: &WebdavObjectKey,
        expected: Option<&WebdavEtag>,
        cancel: &CancellationToken,
    ) -> Result<Option<WebdavDownload>, WebdavFailure> {
        let mut header_map = HeaderMap::new();
        if let Some(expected) = expected {
            expected.require_strong()?;
            header_map.insert(
                header::IF_MATCH,
                HeaderValue::from_str(expected.as_str())
                    .map_err(|_| CommandError::invalid("ETag 无效"))?,
            );
        }
        let response = self
            .request(
                connection,
                connection.object_url(key)?,
                Method::GET,
                header_map,
                None,
                key.max_size(),
                cancel,
            )
            .await?;
        if response.status == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if response.status != StatusCode::OK {
            return Err(CommandError::new(
                ErrorCode::UpstreamUnavailable,
                "WebDAV 对象读取状态无效",
            )
            .into());
        }
        Ok(Some(WebdavDownload {
            etag: response_etag(&response.header_map)?,
            byte_array: response.byte_array,
        }))
    }

    pub async fn put_object(
        &self,
        connection: &WebdavConnection,
        key: &WebdavObjectKey,
        body: Vec<u8>,
        condition: PublishCondition,
        cancel: &CancellationToken,
    ) -> Result<WebdavEtag, WebdavFailure> {
        if body.len() > key.max_size() {
            return Err(
                CommandError::new(ErrorCode::BodyTooLarge, "WebDAV 上传对象超过大小上限").into(),
            );
        }
        let mut header_map = HeaderMap::new();
        header_map.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/octet-stream"),
        );
        match condition {
            PublishCondition::Create => {
                header_map.insert(header::IF_NONE_MATCH, HeaderValue::from_static("*"));
            }
            PublishCondition::Replace(etag) => {
                etag.require_strong()?;
                header_map.insert(
                    header::IF_MATCH,
                    HeaderValue::from_str(etag.as_str())
                        .map_err(|_| CommandError::invalid("ETag 无效"))?,
                );
            }
        }
        let response = self
            .request(
                connection,
                connection.object_url(key)?,
                Method::PUT,
                header_map,
                Some(body),
                MAX_XML_BYTES,
                cancel,
            )
            .await?;
        if !matches!(
            response.status,
            StatusCode::OK | StatusCode::CREATED | StatusCode::NO_CONTENT
        ) {
            return Err(WebdavFailure {
                error: CommandError::new(ErrorCode::UpstreamUnavailable, "WebDAV 上传结果尚未确认"),
                remote_may_have_changed: true,
            });
        }
        let etag = response_etag(&response.header_map)
            .and_then(|etag| {
                etag.require_strong()?;
                Ok(etag)
            })
            .map_err(|error| WebdavFailure {
                error,
                remote_may_have_changed: true,
            })?;
        Ok(etag)
    }

    pub async fn delete_object(
        &self,
        connection: &WebdavConnection,
        key: &WebdavObjectKey,
        expected: &WebdavEtag,
        cancel: &CancellationToken,
    ) -> Result<(), WebdavFailure> {
        expected.require_strong()?;
        let mut header_map = HeaderMap::new();
        header_map.insert(
            header::IF_MATCH,
            HeaderValue::from_str(expected.as_str())
                .map_err(|_| CommandError::invalid("ETag 无效"))?,
        );
        let response = self
            .request(
                connection,
                connection.object_url(key)?,
                Method::DELETE,
                header_map,
                None,
                MAX_XML_BYTES,
                cancel,
            )
            .await?;
        if response.status != StatusCode::NO_CONTENT {
            return Err(WebdavFailure {
                error: CommandError::new(ErrorCode::UpstreamUnavailable, "WebDAV 删除结果尚未确认"),
                remote_may_have_changed: true,
            });
        }
        Ok(())
    }

    #[cfg(test)]
    pub fn for_http_test(address: SocketAddr, timeout: Duration) -> Self {
        Self {
            test_address: Some(address),
            timeout,
            ..Self::default()
        }
    }
}

fn response_etag(header_map: &HeaderMap) -> Result<WebdavEtag, CommandError> {
    if header_map.get_all(header::ETAG).iter().count() != 1 {
        return Err(CommandError::new(
            ErrorCode::UnsupportedFormat,
            "WebDAV 对象缺少唯一 ETag",
        ));
    }
    WebdavEtag::parse(
        header_map
            .get(header::ETAG)
            .and_then(|value| value.to_str().ok())
            .ok_or_else(|| CommandError::new(ErrorCode::UnsupportedFormat, "WebDAV ETag 无效"))?,
    )
}
