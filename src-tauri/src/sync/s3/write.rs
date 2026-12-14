use super::*;
use crate::sync::webdav::PublishCondition;
use aws_sdk_s3::primitives::ByteStream;
use base64::Engine;
use sha2::{Digest, Sha256};

#[derive(Clone)]
pub(super) struct S3PutScope {
    pub length: usize,
    pub sha256: String,
    pub checksum: String,
    pub content_type: &'static str,
    pub create: bool,
}

impl S3Transport {
    pub async fn put_object(
        self: &Arc<Self>,
        connection: &S3Connection,
        key: &S3ObjectKey,
        bytes: Vec<u8>,
        condition: PublishCondition,
        cancel: &CancellationToken,
    ) -> Result<WebdavEtag, S3Failure> {
        let file_name = key.file_name()?;
        if bytes.is_empty()
            || bytes.len() > key.max_size()
            || matches!(key, S3ObjectKey::Snapshot { expected_size, .. } if bytes.len() as u64 != *expected_size)
        {
            return Err(CommandError::invalid("S3 上传大小与对象授权不符").into());
        }
        if matches!(key, S3ObjectKey::Index) {
            RemoteIndex::decode(&bytes)?;
        }
        let (if_match, create) = match condition {
            PublishCondition::Create => (None, true),
            PublishCondition::Replace(etag) => {
                if !matches!(key, S3ObjectKey::Index) {
                    return Err(CommandError::invalid("S3 快照归档只允许条件创建").into());
                }
                etag.require_strong()?;
                (Some(etag), false)
            }
        };
        if cancel.is_cancelled() {
            return Err(CommandError::new(ErrorCode::Cancelled, "S3 上传已在发送前取消").into());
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
        let digest = Sha256::digest(&bytes);
        let scope = S3PutScope {
            length: bytes.len(),
            sha256: format!("{digest:x}"),
            checksum: base64::engine::general_purpose::STANDARD.encode(digest),
            content_type: if matches!(key, S3ObjectKey::Index) {
                "application/json"
            } else {
                "application/zip"
            },
            create,
        };
        let failure = Arc::new(Mutex::new(None));
        let response_status = Arc::new(AtomicU16::new(0));
        let called = Arc::new(AtomicBool::new(false));
        let connector = http::S3Connector {
            transport: self.clone(),
            endpoint: connection.endpoint.clone(),
            bucket: connection.bucket.clone(),
            key: object_key.clone(),
            max_success_bytes: 1024 * 1024,
            if_match: if_match.clone(),
            put: Some(scope.clone()),
            delete: false,
            force_path_style: connection.force_path_style,
            failure: failure.clone(),
            response_status: response_status.clone(),
            called: called.clone(),
        };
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
        let request = aws_sdk_s3::Client::from_conf(config)
            .put_object()
            .bucket(&connection.bucket)
            .key(object_key)
            .content_length(scope.length as i64)
            .content_type(scope.content_type)
            .checksum_sha256(scope.checksum)
            .set_if_match(if_match.map(|etag| etag.as_str().to_owned()))
            .set_if_none_match(create.then(|| "*".to_owned()))
            .body(ByteStream::from(bytes))
            .send();
        // 写入一旦开始就不强行取消；任何未知结果都交由持久状态机按原计划读取核验。
        let output = tokio::time::timeout(self.timeout, request).await;
        let status = response_status.load(Ordering::Acquire);
        let fail = |error| S3Failure {
            error,
            response_status: (status != 0).then_some(status),
            remote_may_have_changed: called.load(Ordering::Acquire),
        };
        if let Some(error) = failure
            .lock()
            .map_err(|_| fail(CommandError::internal("S3 写请求状态不可用")))?
            .take()
        {
            return Err(fail(error));
        }
        match output {
            Ok(Ok(output)) if status == 200 => {
                let invalid = || {
                    fail(CommandError::new(
                        ErrorCode::RecoveryRequired,
                        "S3 写响应缺少有效强版本，需要核验原操作",
                    ))
                };
                let etag = WebdavEtag::parse(output.e_tag().ok_or_else(invalid)?)
                    .map_err(|_| invalid())?;
                etag.require_strong().map_err(|_| invalid())?;
                Ok(etag)
            }
            Err(_) => Err(fail(CommandError::new(
                ErrorCode::UpstreamTimeout,
                "S3 写请求超时，结果需要核验",
            ))),
            _ => Err(fail(if matches!(status, 409 | 412) {
                CommandError::conflict("S3 条件写入冲突，请核验原操作后重新审查")
            } else if matches!(status, 401 | 403) {
                CommandError::new(ErrorCode::PermissionDenied, "S3 对象写入被拒绝，请检查权限")
            } else {
                unavailable()
            })),
        }
    }

    /// 只允许按已核验强 ETag 删除快照归档，不支持索引或无条件删除。
    pub async fn delete_object(
        self: &Arc<Self>,
        connection: &S3Connection,
        key: &S3ObjectKey,
        expected: &WebdavEtag,
        cancel: &CancellationToken,
    ) -> Result<(), S3Failure> {
        if !matches!(key, S3ObjectKey::Snapshot { .. }) {
            return Err(CommandError::invalid("S3 只允许删除快照归档").into());
        }
        expected.require_strong()?;
        if cancel.is_cancelled() {
            return Err(CommandError::new(ErrorCode::Cancelled, "S3 删除已在发送前取消").into());
        }
        let file_name = key.file_name()?;
        let object_key = if connection.prefix.is_empty() {
            file_name
        } else {
            format!(
                "{}{file_name}",
                if connection.prefix.ends_with('/') {
                    connection.prefix.clone()
                } else {
                    format!("{}/", connection.prefix)
                }
            )
        };
        let failure = Arc::new(Mutex::new(None));
        let response_status = Arc::new(AtomicU16::new(0));
        let called = Arc::new(AtomicBool::new(false));
        let connector = http::S3Connector {
            transport: self.clone(),
            endpoint: connection.endpoint.clone(),
            bucket: connection.bucket.clone(),
            key: object_key.clone(),
            max_success_bytes: 1024 * 1024,
            if_match: Some(expected.clone()),
            put: None,
            delete: true,
            force_path_style: connection.force_path_style,
            failure: failure.clone(),
            response_status: response_status.clone(),
            called: called.clone(),
        };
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
        let request = aws_sdk_s3::Client::from_conf(config)
            .delete_object()
            .bucket(&connection.bucket)
            .key(object_key)
            .if_match(expected.as_str())
            .send();
        let output = tokio::time::timeout(self.timeout, request).await;
        let status = response_status.load(Ordering::Acquire);
        let fail = |error| S3Failure {
            error,
            response_status: (status != 0).then_some(status),
            remote_may_have_changed: called.load(Ordering::Acquire),
        };
        if let Some(error) = failure
            .lock()
            .map_err(|_| fail(CommandError::internal("S3 删除状态不可用")))?
            .take()
        {
            return Err(fail(error));
        }
        match output {
            Ok(Ok(_)) if status == 204 => Ok(()),
            Err(_) => Err(fail(CommandError::new(
                ErrorCode::UpstreamTimeout,
                "S3 删除请求超时，结果需要核验",
            ))),
            _ => Err(fail(if status == 412 {
                CommandError::conflict("S3 归档 ETag 已变化，拒绝删除")
            } else if matches!(status, 401 | 403) {
                CommandError::new(ErrorCode::PermissionDenied, "S3 归档删除被拒绝，请检查权限")
            } else {
                unavailable()
            })),
        }
    }
}
