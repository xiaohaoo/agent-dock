use super::*;
use crate::{domain::sync_target::is_public_sync_ip, platform::network};
use aws_smithy_runtime_api::client::{
    http::{HttpConnector, HttpConnectorFuture},
    orchestrator::{HttpRequest, HttpResponse},
    result::ConnectorError,
};
use aws_smithy_types::body::SdkBody;
use futures_util::StreamExt;
use reqwest::{Url, header};
use sha2::{Digest, Sha256};
use std::fmt;

const MAX_INDEX_BYTES: usize = 1024 * 1024;

#[derive(Clone)]
pub(super) struct S3Connector {
    pub transport: Arc<S3Transport>,
    pub endpoint: Url,
    pub bucket: String,
    pub key: String,
    pub max_success_bytes: usize,
    pub if_match: Option<WebdavEtag>,
    pub put: Option<super::write::S3PutScope>,
    pub delete: bool,
    pub force_path_style: bool,
    pub failure: Arc<Mutex<Option<CommandError>>>,
    pub response_status: Arc<AtomicU16>,
    pub called: Arc<AtomicBool>,
}
impl fmt::Debug for S3Connector {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("S3Connector")
    }
}
impl HttpConnector for S3Connector {
    fn call(&self, request: HttpRequest) -> HttpConnectorFuture {
        let connector = self.clone();
        HttpConnectorFuture::new(async move {
            match connector.send(request).await {
                Ok(response) => Ok(response),
                Err(error) => {
                    if let Ok(mut failure) = connector.failure.lock() {
                        *failure = Some(error);
                    }
                    // SDK 错误链中只放固定文本，不携带 URL、Header 或远端正文。
                    Err(ConnectorError::user(Box::new(std::io::Error::other(
                        "S3 transport rejected",
                    ))))
                }
            }
        })
    }
}
impl S3Connector {
    fn validate_url(&self, url: &Url) -> Result<(), CommandError> {
        let encode = |text: &str| -> String {
            let mut encoded = String::new();
            for byte in text.bytes() {
                if byte.is_ascii_alphanumeric() || b"-._~/".contains(&byte) {
                    encoded.push(byte as char);
                } else {
                    encoded.push_str(&format!("%{byte:02X}"));
                }
            }
            encoded
        };
        let is_path_style = url.host_str() == self.endpoint.host_str()
            && url.path() == format!("/{}/{}", self.bucket, encode(&self.key));
        let is_virtual_style = !self.force_path_style
            && self.endpoint.host_str().is_some_and(|host| {
                url.host_str() == Some(format!("{}.{host}", self.bucket).as_str())
            })
            && url.path() == format!("/{}", encode(&self.key));
        if url.scheme() != self.endpoint.scheme()
            || url.port_or_known_default() != self.endpoint.port_or_known_default()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
            || !matches!(url.query(), None)
                && url.query()
                    != Some(if self.put.is_some() {
                        "x-id=PutObject"
                    } else if self.delete {
                        "x-id=DeleteObject"
                    } else {
                        "x-id=GetObject"
                    })
            || !(is_path_style || is_virtual_style)
        {
            return Err(CommandError::new(
                ErrorCode::PermissionDenied,
                "S3 签名请求超出已确认的对象范围",
            ));
        }
        Ok(())
    }

    async fn send(&self, request: HttpRequest) -> Result<HttpResponse, CommandError> {
        if self.called.swap(true, Ordering::AcqRel) {
            return Err(CommandError::new(
                ErrorCode::PermissionDenied,
                "S3 请求禁止隐式重试",
            ));
        }
        let mut request = request.try_into_http1x().map_err(|_| unavailable())?;
        let url = Url::parse(&request.uri().to_string()).map_err(|_| unavailable())?;
        self.validate_url(&url)?;
        let body = request.body().bytes().ok_or_else(|| {
            CommandError::new(ErrorCode::PermissionDenied, "S3 只支持有界内存请求正文")
        })?;
        if let Some(put) = &self.put {
            if request.method() != ::http::Method::PUT
                || body.len() != put.length
                || format!("{:x}", Sha256::digest(body)) != put.sha256
                || request
                    .headers()
                    .get("x-amz-checksum-sha256")
                    .map(|value| value.as_bytes())
                    != Some(put.checksum.as_bytes())
                || request
                    .headers()
                    .get(header::CONTENT_LENGTH)
                    .and_then(|value| value.to_str().ok())
                    .and_then(|value| value.parse::<usize>().ok())
                    != Some(put.length)
                || request
                    .headers()
                    .get(header::CONTENT_TYPE)
                    .map(|value| value.as_bytes())
                    != Some(put.content_type.as_bytes())
                || request.headers().contains_key(header::CONTENT_ENCODING)
                || request.headers().contains_key(header::TRANSFER_ENCODING)
            {
                return Err(CommandError::new(
                    ErrorCode::PermissionDenied,
                    "S3 上传正文或校验字段超出已确认范围",
                ));
            }
        } else if self.delete {
            if request.method() != ::http::Method::DELETE || !body.is_empty() {
                return Err(CommandError::new(
                    ErrorCode::PermissionDenied,
                    "S3 删除请求必须是无正文 DELETE",
                ));
            }
        } else if request.method() != ::http::Method::GET || !body.is_empty() {
            return Err(CommandError::new(
                ErrorCode::PermissionDenied,
                "S3 索引检查仅允许空正文 GET",
            ));
        }
        let none_header_list = request.headers().get_all(header::IF_NONE_MATCH);
        let is_create = self.put.as_ref().is_some_and(|put| put.create);
        if none_header_list.iter().count() != usize::from(is_create)
            || none_header_list.iter().next().map(|value| value.as_bytes())
                != is_create.then_some(b"*".as_slice())
        {
            return Err(CommandError::new(
                ErrorCode::PermissionDenied,
                "S3 创建条件与已确认范围不符",
            ));
        }
        let match_header_list = request.headers().get_all(header::IF_MATCH);
        if match_header_list.iter().count() != usize::from(self.if_match.is_some())
            || match_header_list
                .iter()
                .next()
                .map(|header| header.as_bytes())
                != self.if_match.as_ref().map(|etag| etag.as_str().as_bytes())
        {
            return Err(CommandError::new(
                ErrorCode::PermissionDenied,
                "S3 条件请求与已审查版本不符",
            ));
        }
        for name in [header::AUTHORIZATION.as_str(), "x-amz-security-token"] {
            if let Some(value) = request.headers_mut().get_mut(name) {
                value.set_sensitive(true);
            }
        }
        let client = self.transport.client_for(&url).await?;
        #[allow(unused_mut)]
        let mut network_url = url;
        #[cfg(test)]
        if let Some(address) = self.transport.test_address {
            network_url.set_scheme("http").map_err(|_| unavailable())?;
            network_url
                .set_port(Some(address.port()))
                .map_err(|_| unavailable())?;
        }
        let body = request.body().bytes().ok_or_else(unavailable)?.to_vec();
        let response = client
            .request(request.method().clone(), network_url)
            .headers(request.headers().clone())
            .body(body)
            .send()
            .await
            .map_err(http_error)?;
        let status = response.status();
        let max_bytes = if status.is_success() {
            self.max_success_bytes
        } else {
            MAX_INDEX_BYTES
        };
        self.response_status
            .store(status.as_u16(), Ordering::Release);
        if response
            .headers()
            .get_all(header::CONTENT_ENCODING)
            .iter()
            .any(|value| value.as_bytes() != b"identity")
        {
            return Err(CommandError::new(
                ErrorCode::UnsupportedFormat,
                "S3 响应不支持压缩编码",
            ));
        }
        if response.headers().get_all(header::ETAG).iter().count() > 1 {
            return Err(CommandError::new(
                ErrorCode::UnsupportedFormat,
                "S3 响应含多个 ETag",
            ));
        }
        if response
            .content_length()
            .is_some_and(|length| length > max_bytes as u64)
        {
            return Err(CommandError::new(
                ErrorCode::BodyTooLarge,
                "S3 对象响应超过大小上限",
            ));
        }
        let header_map = response.headers().clone();
        let mut stream = response.bytes_stream();
        let mut byte_array = Vec::new();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(http_error)?;
            if byte_array.len().saturating_add(chunk.len()) > max_bytes {
                return Err(CommandError::new(
                    ErrorCode::BodyTooLarge,
                    "S3 对象响应超过大小上限",
                ));
            }
            byte_array.extend_from_slice(&chunk);
        }
        if !status.is_success() {
            let mut reader = quick_xml::Reader::from_reader(byte_array.as_slice());
            loop {
                match reader.read_event() {
                    Ok(quick_xml::events::Event::DocType(_)) | Err(_) => {
                        return Err(CommandError::new(
                            ErrorCode::UnsupportedFormat,
                            "S3 错误响应 XML 无效或包含 DTD",
                        ));
                    }
                    Ok(quick_xml::events::Event::Eof) => break,
                    _ => {}
                }
            }
        }
        let mut response = ::http::Response::builder()
            .status(status)
            .body(SdkBody::from(byte_array))
            .map_err(|_| unavailable())?;
        *response.headers_mut() = header_map;
        HttpResponse::try_from(response).map_err(|_| unavailable())
    }
}
impl S3Transport {
    async fn client_for(&self, url: &Url) -> Result<reqwest::Client, CommandError> {
        let host = url
            .host_str()
            .ok_or_else(unavailable)?
            .trim_start_matches('[')
            .trim_end_matches(']');
        let port = url.port_or_known_default().ok_or_else(unavailable)?;
        let address_list;
        #[cfg(test)]
        if let Some(address) = self.test_address {
            address_list = vec![address];
        } else {
            address_list = network::resolve_host(host, port).await?;
            validate_address_list(&address_list)?;
        }
        #[cfg(not(test))]
        {
            address_list = network::resolve_host(host, port).await?;
            validate_address_list(&address_list)?;
        }
        let key = format!("{host}|{port}|{address_list:?}");
        let mut client_map = self
            .client_map
            .lock()
            .map_err(|_| CommandError::internal("S3 HTTP 客户端状态不可用"))?;
        if let Some(client) = client_map.get(&key) {
            return Ok(client.clone());
        }
        #[allow(unused_mut)]
        let mut builder = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .connect_timeout(Duration::from_secs(10))
            .timeout(self.timeout)
            .https_only(true)
            .resolve_to_addrs(host, &address_list);
        #[cfg(test)]
        if self.test_address.is_some() {
            builder = builder.https_only(false);
        }
        let client = builder.build().map_err(|_| unavailable())?;
        if client_map.len() >= 8 {
            client_map.clear();
        }
        client_map.insert(key, client.clone());
        Ok(client)
    }
}

pub(super) fn validate_address_list(address_list: &[SocketAddr]) -> Result<(), CommandError> {
    if address_list.is_empty()
        || address_list
            .iter()
            .any(|address| !is_public_sync_ip(address.ip()))
    {
        return Err(CommandError::new(
            ErrorCode::PermissionDenied,
            "S3 DNS 结果包含非公网地址，已拒绝连接",
        ));
    }
    Ok(())
}

fn http_error(error: reqwest::Error) -> CommandError {
    if error.is_timeout() {
        CommandError::new(ErrorCode::UpstreamTimeout, "S3 请求超时")
    } else {
        unavailable()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn s3_dns_rejects_empty_private_mixed_and_mapped_loopback_addresses() {
        for address_list in [
            vec![],
            vec!["127.0.0.1:443".parse().unwrap()],
            vec![
                "8.8.8.8:443".parse().unwrap(),
                "10.1.2.3:443".parse().unwrap(),
            ],
            vec!["[::ffff:127.0.0.1]:443".parse().unwrap()],
        ] {
            assert!(matches!(
                validate_address_list(&address_list).err().unwrap().code,
                ErrorCode::PermissionDenied
            ));
        }
        validate_address_list(&["8.8.8.8:443".parse().unwrap()]).unwrap();
    }

    #[test]
    fn s3_signed_request_scope_rejects_other_hosts_paths_ports_and_query_options() {
        let connector = S3Connector {
            transport: Arc::new(S3Transport::default()),
            endpoint: Url::parse("https://s3.example.test:9443/").unwrap(),
            bucket: "fixture-bucket".into(),
            key: "dock/agent-dock.index.json".into(),
            max_success_bytes: MAX_INDEX_BYTES,
            if_match: None,
            put: None,
            delete: false,
            force_path_style: false,
            failure: Arc::new(Mutex::new(None)),
            response_status: Arc::new(AtomicU16::new(0)),
            called: Arc::new(AtomicBool::new(false)),
        };
        connector.validate_url(&Url::parse("https://s3.example.test:9443/fixture-bucket/dock/agent-dock.index.json?x-id=GetObject").unwrap()).unwrap();
        connector.validate_url(&Url::parse("https://fixture-bucket.s3.example.test:9443/dock/agent-dock.index.json?x-id=GetObject").unwrap()).unwrap();
        for url in [
            "https://evil.example.test:9443/fixture-bucket/dock/agent-dock.index.json",
            "https://s3.example.test/fixture-bucket/dock/agent-dock.index.json",
            "https://s3.example.test:9443/fixture-bucket/dock/other.json",
            "https://s3.example.test:9443/fixture-bucket/dock/agent-dock.index.json?versionId=other",
            "http://s3.example.test:9443/fixture-bucket/dock/agent-dock.index.json",
        ] {
            assert!(connector.validate_url(&Url::parse(url).unwrap()).is_err());
        }
    }
}
