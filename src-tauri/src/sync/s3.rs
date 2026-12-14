mod http;
mod write;

use crate::{
    domain::{
        CommandError, ErrorCode,
        remote_index::{RemoteHead, RemoteIndex, WebdavEtag},
        sync_target::SyncTargetConfig,
    },
    platform::credential::SecretValue,
};
use aws_sdk_s3::config::{BehaviorVersion, Credentials, Region};
use aws_smithy_runtime_api::client::http::{SharedHttpConnector, http_client_fn};
use aws_smithy_types::retry::RetryConfig;
use std::{
    net::SocketAddr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU16, Ordering},
    },
    time::Duration,
};
use tokio_util::sync::CancellationToken;

pub(crate) struct S3Connection {
    endpoint: reqwest::Url,
    region: String,
    bucket: String,
    prefix: String,
    force_path_style: bool,
    credentials: Credentials,
}
impl S3Connection {
    pub fn matches_target(&self, config: &SyncTargetConfig) -> bool {
        matches!(config, SyncTargetConfig::S3 { endpoint_url, region, bucket, prefix, access_key_id, force_path_style }
            if self.endpoint.as_str() == endpoint_url && self.region == *region && self.bucket == *bucket
            && self.prefix == *prefix && self.credentials.access_key_id() == access_key_id && self.force_path_style == *force_path_style)
    }
    pub fn new(
        config: &SyncTargetConfig,
        secret: SecretValue,
        token: Option<SecretValue>,
    ) -> Result<Self, CommandError> {
        config.validate()?;
        let SyncTargetConfig::S3 {
            endpoint_url,
            region,
            bucket,
            prefix,
            access_key_id,
            force_path_style,
        } = config
        else {
            return Err(CommandError::invalid("S3 连接只支持 S3 目标"));
        };
        if bucket.ends_with("--x-s3") || bucket.ends_with("--ol-s3") || bucket.ends_with(".mrap") {
            return Err(CommandError::invalid("S3 连接仅支持普通存储桶"));
        }
        fn credential_text(secret: &SecretValue) -> Result<&str, CommandError> {
            if secret.bytes().is_empty()
                || secret.bytes().len() > 16 * 1024
                || secret.bytes().iter().any(|ch| !ch.is_ascii_graphic())
            {
                return Err(CommandError::new(
                    ErrorCode::CredentialConflict,
                    "S3 凭据格式无效，请重新设置",
                ));
            }
            std::str::from_utf8(secret.bytes()).map_err(|_| {
                CommandError::new(ErrorCode::CredentialConflict, "S3 凭据必须为 ASCII")
            })
        }
        let credentials = Credentials::new(
            access_key_id,
            credential_text(&secret)?,
            token
                .as_ref()
                .map(credential_text)
                .transpose()?
                .map(str::to_owned),
            None,
            "agent-dock-keychain",
        );
        Ok(Self {
            endpoint: reqwest::Url::parse(endpoint_url)
                .map_err(|_| CommandError::invalid("S3 端点无效"))?,
            region: region.clone(),
            bucket: bucket.clone(),
            prefix: prefix.clone(),
            force_path_style: *force_path_style,
            credentials,
        })
    }
}

pub(crate) struct S3ReadReport {
    pub head: Option<RemoteHead>,
    pub status_code: u16,
}
pub(crate) enum S3ObjectKey {
    Index,
    Snapshot {
        snapshot_id: uuid::Uuid,
        expected_size: u64,
    },
}
impl S3ObjectKey {
    fn file_name(&self) -> Result<String, CommandError> {
        match self {
            Self::Index => Ok("agent-dock.index.json".into()),
            Self::Snapshot {
                snapshot_id,
                expected_size,
            } if snapshot_id.get_version_num() == 4
                && *expected_size > 0
                && *expected_size <= crate::domain::remote_index::MAX_REMOTE_ARCHIVE_BYTES =>
            {
                Ok(format!("agent-dock.snapshot.{snapshot_id}.adsn.zip"))
            }
            _ => Err(CommandError::invalid("S3 归档身份或大小无效")),
        }
    }
    fn max_size(&self) -> usize {
        match self {
            Self::Index => 1024 * 1024,
            Self::Snapshot { expected_size, .. } => *expected_size as usize,
        }
    }
}
pub(crate) struct S3Download {
    pub byte_array: Vec<u8>,
    pub etag: WebdavEtag,
}
struct S3ObjectReport {
    object: Option<S3Download>,
    status_code: u16,
}
#[derive(Debug)]
pub(crate) struct S3Failure {
    pub error: CommandError,
    pub response_status: Option<u16>,
    pub remote_may_have_changed: bool,
}
impl From<CommandError> for S3Failure {
    fn from(error: CommandError) -> Self {
        Self {
            error,
            response_status: None,
            remote_may_have_changed: false,
        }
    }
}

pub(crate) struct S3Transport {
    client_map: Mutex<std::collections::HashMap<String, reqwest::Client>>,
    slots: Arc<tokio::sync::Semaphore>,
    timeout: Duration,
    #[cfg(test)]
    test_address: Option<SocketAddr>,
}
impl Default for S3Transport {
    fn default() -> Self {
        Self {
            client_map: Mutex::new(Default::default()),
            slots: Arc::new(tokio::sync::Semaphore::new(4)),
            timeout: Duration::from_secs(30),
            #[cfg(test)]
            test_address: None,
        }
    }
}
impl S3Transport {
    pub fn try_probe_slot(&self) -> Result<tokio::sync::OwnedSemaphorePermit, CommandError> {
        self.slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| CommandError::new(ErrorCode::LockBusy, "S3 同步任务已满"))
    }

    pub async fn read_index(
        self: &Arc<Self>,
        connection: &S3Connection,
        cancel: &CancellationToken,
    ) -> Result<S3ReadReport, S3Failure> {
        let report = self
            .read_object(connection, &S3ObjectKey::Index, None, cancel)
            .await?;
        let head = report
            .object
            .map(|object| {
                RemoteIndex::decode(&object.byte_array)
                    .map(|index| RemoteHead {
                        index,
                        etag: object.etag,
                    })
                    .map_err(|error| S3Failure {
                        error,
                        response_status: Some(report.status_code),
                        remote_may_have_changed: false,
                    })
            })
            .transpose()?;
        Ok(S3ReadReport {
            head,
            status_code: report.status_code,
        })
    }

    pub async fn get_object(
        self: &Arc<Self>,
        connection: &S3Connection,
        key: &S3ObjectKey,
        if_match: Option<&WebdavEtag>,
        cancel: &CancellationToken,
    ) -> Result<Option<S3Download>, S3Failure> {
        Ok(self
            .read_object(connection, key, if_match, cancel)
            .await?
            .object)
    }

    async fn read_object(
        self: &Arc<Self>,
        connection: &S3Connection,
        key: &S3ObjectKey,
        if_match: Option<&WebdavEtag>,
        cancel: &CancellationToken,
    ) -> Result<S3ObjectReport, S3Failure> {
        let file_name = key.file_name()?;
        if let Some(etag) = if_match {
            etag.require_strong()?;
        }
        let prefix = &connection.prefix;
        let object_key = if prefix.is_empty() {
            file_name
        } else {
            format!(
                "{prefix}{}{file_name}",
                if prefix.ends_with('/') { "" } else { "/" }
            )
        };
        let failure = Arc::new(Mutex::new(None));
        let response_status = Arc::new(AtomicU16::new(0));
        let connector = http::S3Connector {
            transport: self.clone(),
            endpoint: connection.endpoint.clone(),
            bucket: connection.bucket.clone(),
            key: object_key.clone(),
            max_success_bytes: key.max_size(),
            if_match: if_match.cloned(),
            put: None,
            delete: false,
            force_path_style: connection.force_path_style,
            failure: failure.clone(),
            response_status: response_status.clone(),
            called: Arc::new(AtomicBool::new(false)),
        };
        // 直接构建服务配置，避免读取 AWS 环境、profile 或实例元数据凭据。
        let config = aws_sdk_s3::Config::builder()
            .behavior_version(BehaviorVersion::latest())
            .credentials_provider(connection.credentials.clone())
            .region(Region::new(connection.region.clone()))
            .endpoint_url(connection.endpoint.as_str())
            .force_path_style(connection.force_path_style)
            .use_arn_region(false)
            .disable_s3_express_session_auth(true)
            .retry_config(RetryConfig::disabled())
            .http_client(http_client_fn(move |_, _| {
                SharedHttpConnector::new(connector.clone())
            }))
            .build();
        let client = aws_sdk_s3::Client::from_conf(config);
        let request = async {
            let output = client
                .get_object()
                .bucket(&connection.bucket)
                .key(&object_key)
                .set_if_match(if_match.map(|etag| etag.as_str().to_owned()))
                .send()
                .await;
            let status = response_status.load(Ordering::Acquire);
            let response_status = (status != 0).then_some(status);
            let fail = |error| S3Failure {
                error,
                response_status,
                remote_may_have_changed: false,
            };
            if let Some(error) = failure
                .lock()
                .map_err(|_| fail(CommandError::internal("S3 请求状态不可用")))?
                .take()
            {
                return Err(fail(error));
            }
            match output {
                Ok(output) if status == 200 => {
                    let invalid_etag = || {
                        fail(CommandError::new(
                            ErrorCode::UnsupportedFormat,
                            "S3 对象需要格式有效的强 ETag",
                        ))
                    };
                    let etag = WebdavEtag::parse(output.e_tag().ok_or_else(invalid_etag)?)
                        .map_err(|_| invalid_etag())?;
                    etag.require_strong().map_err(|_| invalid_etag())?;
                    // connector 已按对象类型完成有界读取，SDK 不再读取未受限的网络正文。
                    let bytes = output
                        .body
                        .collect()
                        .await
                        .map_err(|_| fail(unavailable()))?
                        .into_bytes();
                    Ok(S3ObjectReport {
                        object: Some(S3Download {
                            byte_array: bytes.to_vec(),
                            etag,
                        }),
                        status_code: status,
                    })
                }
                Err(error)
                    if status == 404
                        && error
                            .as_service_error()
                            .is_some_and(|error| error.is_no_such_key()) =>
                {
                    Ok(S3ObjectReport {
                        object: None,
                        status_code: status,
                    })
                }
                _ => Err(fail(if status == 412 {
                    CommandError::conflict("S3 索引已变化，请重新审查")
                } else if matches!(status, 401 | 403) {
                    CommandError::new(
                        ErrorCode::PermissionDenied,
                        "S3 对象读取被拒绝，请检查凭据与权限",
                    )
                } else {
                    unavailable()
                })),
            }
        };
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(CommandError::new(ErrorCode::Cancelled, "S3 索引检查已取消").into()),
            result = tokio::time::timeout(self.timeout, request) => result.unwrap_or_else(|_| Err(CommandError::new(ErrorCode::UpstreamTimeout, "S3 索引检查超时").into())),
        }
    }

    #[cfg(test)]
    pub fn for_http_test(address: SocketAddr, timeout: Duration) -> Arc<Self> {
        Arc::new(Self {
            test_address: Some(address),
            timeout,
            ..Self::default()
        })
    }
}

fn unavailable() -> CommandError {
    CommandError::new(
        ErrorCode::UpstreamUnavailable,
        "S3 对象请求失败，请检查目标与服务状态",
    )
}
