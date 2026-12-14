use crate::{
    domain::{CommandError, ErrorCode, cli_artifact::*},
    platform::{AppPaths, cli_artifact::CliArtifactWorkspace, network},
    repository::Database,
};
use futures_util::StreamExt;
use reqwest::{Client, Response, StatusCode, Url, header};
use std::time::Duration;
use uuid::Uuid;

pub(crate) struct CliArtifactService;
impl CliArtifactService {
    pub async fn latest_release() -> Result<CodexWindowsRelease, CommandError> {
        let url = Url::parse("https://api.github.com/repos/openai/codex/releases/latest")
            .map_err(|_| unavailable())?;
        let response = public_client(&url)
            .await?
            .get(url)
            .header(header::ACCEPT, "application/vnd.github+json")
            .send()
            .await
            .map_err(network_error)?;
        if response.status() != StatusCode::OK
            || !is_identity(&response)
            || response
                .headers()
                .get(header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok())
                .is_none_or(|value| value.split(';').next() != Some("application/json"))
        {
            return Err(rejected());
        }
        if response
            .content_length()
            .is_some_and(|size| size > MAX_RELEASE_BYTES as u64)
        {
            return Err(too_large());
        }
        let mut byte_array = Vec::new();
        let mut stream = response.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(network_error)?;
            if chunk.len() > MAX_RELEASE_BYTES.saturating_sub(byte_array.len()) {
                return Err(too_large());
            }
            byte_array.extend_from_slice(&chunk);
        }
        CodexWindowsRelease::parse(&byte_array)
    }
    pub async fn prepare(
        database: &Database,
        paths: &AppPaths,
        id: Uuid,
        release: &CodexWindowsRelease,
    ) -> Result<(), CommandError> {
        if !cfg!(all(windows, target_arch = "x86_64")) {
            return Err(CommandError::new(
                ErrorCode::UnsupportedVersion,
                "CLI载荷准备当前仅核实Windows x86_64",
            ));
        }
        database.begin_cli_artifacts(id, release)?;
        Self::run(database, paths, id, release).await
    }
    pub async fn resume(
        database: &Database,
        paths: &AppPaths,
        id: Uuid,
    ) -> Result<(), CommandError> {
        if !cfg!(all(windows, target_arch = "x86_64")) {
            return Err(CommandError::new(
                ErrorCode::UnsupportedVersion,
                "CLI载荷恢复当前仅核实Windows x86_64",
            ));
        }
        let release = database.resume_cli_artifacts(id)?;
        Self::run(database, paths, id, &release).await
    }
    async fn run(
        database: &Database,
        paths: &AppPaths,
        id: Uuid,
        release: &CodexWindowsRelease,
    ) -> Result<(), CommandError> {
        let workspace = match CliArtifactWorkspace::open(paths, id, &release.artifact_list) {
            Ok(workspace) => workspace,
            Err(error) => {
                database.finish_cli_artifacts(id, &Err(error.clone()))?;
                return Err(error);
            }
        };
        let outcome = Self::transfer(database, &workspace, id, release).await;
        database.finish_cli_artifacts(id, &outcome)?;
        outcome
    }
    async fn transfer(
        database: &Database,
        workspace: &CliArtifactWorkspace,
        id: Uuid,
        release: &CodexWindowsRelease,
    ) -> Result<(), CommandError> {
        release.validate()?;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(600);
        let mut received = 0;
        for artifact in &release.artifact_list {
            checkpoint(database, id, received, deadline)?;
            if workspace.is_ready(artifact)? {
                received += artifact.size;
                continue;
            }
            let mut timer = tokio::time::interval(Duration::from_millis(100));
            let restore = workspace.resume(artifact, id);
            tokio::pin!(restore);
            let mut writer = loop {
                tokio::select! {biased; _=timer.tick()=>{checkpoint(database,id,received,deadline)?;}, writer=&mut restore=>break writer? }
            };
            let offset = writer.received();
            received += offset;
            checkpoint(database, id, received, deadline)?;
            if offset == artifact.size {
                database.cli_artifact_checkpoint(id, received, true)?;
                writer.finish().await?;
                database.cli_artifact_checkpoint(id, received, false)?;
                continue;
            }
            let request = fetch_artifact(release, artifact.kind, offset);
            tokio::pin!(request);
            // 取消与预算检查覆盖DNS和响应头；原子发布期间不丢弃future。
            let response = loop {
                tokio::select! {biased; _=timer.tick()=>{checkpoint(database,id,received,deadline)?;}, response=&mut request=>break response? }
            };
            validate_artifact_response(&response, artifact, offset)?;
            let mut stream = response.bytes_stream();
            loop {
                tokio::select! {biased;
                    _=timer.tick()=>{checkpoint(database,id,received,deadline)?;},
                    chunk=stream.next()=>{let Some(chunk)=chunk else {break};let chunk=chunk.map_err(network_error)?;writer.append(&chunk).await?;received+=chunk.len() as u64;}
                }
            }
            checkpoint(database, id, received, deadline)?;
            database.cli_artifact_checkpoint(id, received, true)?;
            writer.finish().await?;
            database.cli_artifact_checkpoint(id, received, false)?;
        }
        Ok(())
    }
}

fn checkpoint(
    database: &Database,
    id: Uuid,
    received: u64,
    deadline: tokio::time::Instant,
) -> Result<(), CommandError> {
    if tokio::time::Instant::now() >= deadline {
        return Err(CommandError::new(
            ErrorCode::UpstreamTimeout,
            "CLI载荷准备超过十分钟预算",
        ));
    }
    database.cli_artifact_checkpoint(id, received, false)
}

async fn public_client(url: &Url) -> Result<Client, CommandError> {
    let host = url.host_str().ok_or_else(rejected)?;
    let address_list = network::resolve_host(host, 443).await?;
    if !address_list
        .iter()
        .all(|address| crate::domain::sync_target::is_public_sync_ip(address.ip()))
    {
        return Err(CommandError::new(
            ErrorCode::PermissionDenied,
            "CLI官方来源未解析到公共地址",
        ));
    }
    client_builder()
        .resolve_to_addrs(host, &address_list)
        .build()
        .map_err(|_| unavailable())
}
fn client_builder() -> reqwest::ClientBuilder {
    Client::builder()
        .no_proxy()
        .retry(reqwest::retry::never())
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(180))
        .user_agent("Agent-Dock/0.1")
        .default_headers({
            let mut headers = header::HeaderMap::new();
            headers.insert(
                header::ACCEPT_ENCODING,
                header::HeaderValue::from_static("identity"),
            );
            headers
        })
}
async fn fetch_artifact(
    release: &CodexWindowsRelease,
    kind: CliArtifactKind,
    offset: u64,
) -> Result<Response, CommandError> {
    let mut url = Url::parse(&release.source_url(kind)).map_err(|_| rejected())?;
    for hop in 0..=3 {
        let request = public_client(&url)
            .await?
            .get(url.clone())
            .header(header::ACCEPT, "application/octet-stream");
        let response = artifact_request(request, offset)
            .send()
            .await
            .map_err(network_error)?;
        if !matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
            return Ok(response);
        }
        if hop == 3 {
            return Err(rejected());
        }
        let location = response
            .headers()
            .get(header::LOCATION)
            .and_then(|value| value.to_str().ok())
            .filter(|value| value.len() <= 16 * 1024)
            .ok_or_else(rejected)?;
        let next = url.join(location).map_err(|_| rejected())?;
        validate_redirect(&next)?;
        url = next;
    }
    Err(rejected())
}
fn artifact_request(request: reqwest::RequestBuilder, offset: u64) -> reqwest::RequestBuilder {
    if offset == 0 {
        request
    } else {
        request.header(header::RANGE, format!("bytes={offset}-"))
    }
}
fn validate_redirect(url: &Url) -> Result<(), CommandError> {
    if url.scheme() != "https"
        || url.host_str() != Some("release-assets.githubusercontent.com")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
        || url.fragment().is_some()
        || !url.path().starts_with("/github-production-release-asset/")
    {
        return Err(rejected());
    }
    Ok(())
}
fn validate_artifact_response(
    response: &Response,
    artifact: &CliArtifact,
    offset: u64,
) -> Result<(), CommandError> {
    if offset >= artifact.size {
        return Err(rejected());
    }
    let remaining = artifact.size - offset;
    if offset > 0 {
        let range_list: Vec<_> = response
            .headers()
            .get_all(header::CONTENT_RANGE)
            .iter()
            .collect();
        let length_count = response
            .headers()
            .get_all(header::CONTENT_LENGTH)
            .iter()
            .count();
        if range_list.len() != 1
            || range_list[0].as_bytes()
                != format!("bytes {offset}-{}/{}", artifact.size - 1, artifact.size).as_bytes()
            || length_count != 1
        {
            return Err(rejected());
        }
    }
    if response.status()
        != if offset == 0 {
            StatusCode::OK
        } else {
            StatusCode::PARTIAL_CONTENT
        }
        || !is_identity(response)
        || (offset == 0 && response.headers().contains_key(header::CONTENT_RANGE))
        || response
            .headers()
            .get_all(header::CONTENT_LENGTH)
            .iter()
            .any(|value| {
                value
                    .to_str()
                    .ok()
                    .and_then(|value| value.parse::<u64>().ok())
                    != Some(remaining)
            })
        || response
            .content_length()
            .is_some_and(|size| size != remaining)
    {
        return Err(rejected());
    }
    let content_type = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next());
    if !matches!(
        content_type,
        Some(
            "application/octet-stream"
                | "application/vnd.microsoft.portable-executable"
                | "application/x-msdownload"
        )
    ) {
        return Err(rejected());
    }
    Ok(())
}
fn is_identity(response: &Response) -> bool {
    response
        .headers()
        .get_all(header::CONTENT_ENCODING)
        .iter()
        .all(|value| value.as_bytes() == b"identity")
}
fn network_error(error: reqwest::Error) -> CommandError {
    CommandError::new(
        if error.is_timeout() {
            ErrorCode::UpstreamTimeout
        } else {
            ErrorCode::UpstreamUnavailable
        },
        "CLI官方载荷请求失败，未返回远端内容或地址",
    )
}
fn rejected() -> CommandError {
    CommandError::new(
        ErrorCode::UpstreamRejected,
        "CLI官方来源响应或跳转不符合载荷合同",
    )
}
fn too_large() -> CommandError {
    CommandError::new(ErrorCode::BodyTooLarge, "CLI官方发行元数据超过上限")
}
fn unavailable() -> CommandError {
    CommandError::new(ErrorCode::UpstreamUnavailable, "CLI官方来源暂不可用")
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Router, body::Body, http::Response as HttpResponse, routing::get};

    #[test]
    fn cli_artifact_redirects_only_allow_fixed_https_asset_host_without_credentials() {
        validate_redirect(&Url::parse("https://release-assets.githubusercontent.com/github-production-release-asset/one/two?signature=opaque").unwrap()).unwrap();
        for url in [
            "http://release-assets.githubusercontent.com/github-production-release-asset/x",
            "https://evil.example/github-production-release-asset/x",
            "https://release-assets.githubusercontent.com.evil.example/github-production-release-asset/x",
            "https://user:token@release-assets.githubusercontent.com/github-production-release-asset/x",
            "https://release-assets.githubusercontent.com:444/github-production-release-asset/x",
            "https://release-assets.githubusercontent.com/github-production-release-asset/x#fragment",
            "https://release-assets.githubusercontent.com/unowned/x",
            "https://127.0.0.1/github-production-release-asset/x",
        ] {
            let error = validate_redirect(&Url::parse(url).unwrap()).unwrap_err();
            assert!(!error.message.contains(url));
            assert!(!error.message.contains("token"));
        }
        tauri::async_runtime::block_on(async {
            assert!(matches!(
                public_client(&Url::parse("https://127.0.0.1/download").unwrap())
                    .await
                    .err()
                    .unwrap()
                    .code,
                ErrorCode::PermissionDenied
            ));
        });
    }

    #[test]
    fn cli_artifact_http_requires_whole_identity_binary_and_exact_declared_size() {
        let artifact = CliArtifact {
            kind: CliArtifactKind::Codex,
            size: 4,
            sha256: "a".repeat(64),
        };
        for (status, content_type, size, encoding, range, valid) in [
            (200, "application/octet-stream", 4, None, false, true),
            (200, "application/x-msdownload", 4, None, false, true),
            (200, "text/html", 4, None, false, false),
            (
                200,
                "application/octet-stream",
                4,
                Some("gzip"),
                false,
                false,
            ),
            (200, "application/octet-stream", 4, None, true, false),
            (200, "application/octet-stream", 5, None, false, false),
            (206, "application/octet-stream", 4, None, false, false),
            (302, "application/octet-stream", 4, None, false, false),
            (403, "application/octet-stream", 4, None, false, false),
            (500, "application/octet-stream", 4, None, false, false),
        ] {
            let mut response = HttpResponse::builder()
                .status(status)
                .header(header::CONTENT_TYPE, content_type)
                .header(header::CONTENT_LENGTH, size.to_string());
            if let Some(encoding) = encoding {
                response = response.header(header::CONTENT_ENCODING, encoding);
            }
            if range {
                response = response.header(header::CONTENT_RANGE, "bytes 0-3/4");
            }
            let response: Response = response.body("MZok").unwrap().into();
            assert_eq!(
                validate_artifact_response(&response, &artifact, 0).is_ok(),
                valid,
                "status={status}, content_type={content_type}, size={size}, encoding={encoding:?}, range={range}"
            );
        }
    }

    #[test]
    fn cli_artifact_resume_requires_exact_single_range_and_remaining_length() {
        let artifact = CliArtifact {
            kind: CliArtifactKind::Codex,
            size: 4,
            sha256: "a".repeat(64),
        };
        for (status, range, length, encoding, valid) in [
            (206, Some("bytes 2-3/4"), Some("2"), None, true),
            (200, Some("bytes 2-3/4"), Some("2"), None, false),
            (416, Some("bytes */4"), Some("2"), None, false),
            (206, None, Some("2"), None, false),
            (206, Some("bytes 0-1/4"), Some("2"), None, false),
            (206, Some("bytes 2-3/5"), Some("2"), None, false),
            (206, Some("bytes 2-4/4"), Some("2"), None, false),
            (206, Some("bytes 2-3/*"), Some("2"), None, false),
            (206, Some("bytes 2-3/4"), None, None, false),
            (206, Some("bytes 2-3/4"), Some("4"), None, false),
            (206, Some("bytes 2-3/4"), Some("2"), Some("gzip"), false),
        ] {
            let mut response = HttpResponse::builder()
                .status(status)
                .header(header::CONTENT_TYPE, "application/octet-stream");
            if let Some(range) = range {
                response = response.header(header::CONTENT_RANGE, range);
            }
            if let Some(length) = length {
                response = response.header(header::CONTENT_LENGTH, length);
            }
            if let Some(encoding) = encoding {
                response = response.header(header::CONTENT_ENCODING, encoding);
            }
            let response: Response = response.body("ok").unwrap().into();
            assert_eq!(
                validate_artifact_response(&response, &artifact, 2).is_ok(),
                valid,
                "status={status} range={range:?} length={length:?} encoding={encoding:?}"
            );
        }
        let response: Response = HttpResponse::builder()
            .status(206)
            .header(header::CONTENT_TYPE, "application/octet-stream")
            .header(header::CONTENT_RANGE, "bytes 2-3/4")
            .header(header::CONTENT_RANGE, "bytes 2-3/4")
            .header(header::CONTENT_LENGTH, "2")
            .body("ok")
            .unwrap()
            .into();
        assert!(validate_artifact_response(&response, &artifact, 2).is_err());
        assert!(validate_artifact_response(&response, &artifact, 4).is_err());
    }

    #[test]
    fn cli_artifact_loopback_resume_appends_only_the_requested_verified_range() {
        tauri::async_runtime::block_on(async {
            // 此HTTP夹具只验证协议与真实文件协作，不代表官方发布或原生安装。
            let root = std::env::temp_dir().join(format!("agent-dock-range-{}", Uuid::new_v4()));
            let paths = AppPaths::from_root(root.clone()).unwrap();
            let artifact = CliArtifact {
                kind: CliArtifactKind::Codex,
                size: 4,
                sha256: crate::platform::filesystem::sha256_bytes(b"MZok"),
            };
            let id = Uuid::new_v4();
            let workspace =
                CliArtifactWorkspace::open(&paths, id, std::slice::from_ref(&artifact)).unwrap();
            let mut writer = workspace.begin(&artifact, id).unwrap();
            writer.append(b"MZ").await.unwrap();
            drop(writer);
            drop(workspace);
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let app = Router::new().route(
                "/artifact",
                get(|headers: header::HeaderMap| async move {
                    assert_eq!(headers[header::RANGE], "bytes=2-");
                    assert!(!headers.contains_key(header::IF_RANGE));
                    HttpResponse::builder()
                        .status(206)
                        .header(header::CONTENT_TYPE, "application/octet-stream")
                        .header(header::CONTENT_RANGE, "bytes 2-3/4")
                        .header(header::CONTENT_LENGTH, "2")
                        .body(Body::from("ok"))
                        .unwrap()
                }),
            );
            let server = tokio::spawn(async move {
                axum::serve(listener, app).await.unwrap();
            });
            let workspace =
                CliArtifactWorkspace::open(&paths, id, std::slice::from_ref(&artifact)).unwrap();
            let mut writer = workspace.resume(&artifact, id).await.unwrap();
            let offset = writer.received();
            let response = artifact_request(
                client_builder()
                    .build()
                    .unwrap()
                    .get(format!("http://{address}/artifact")),
                offset,
            )
            .send()
            .await
            .unwrap();
            validate_artifact_response(&response, &artifact, offset).unwrap();
            let mut stream = response.bytes_stream();
            while let Some(chunk) = stream.next().await {
                writer.append(&chunk.unwrap()).await.unwrap();
            }
            writer.finish().await.unwrap();
            assert!(workspace.is_ready(&artifact).unwrap());
            assert_eq!(
                std::fs::read(
                    paths
                        .config_dir
                        .join("cli/staging")
                        .join(id.to_string())
                        .join("codex.exe")
                )
                .unwrap(),
                b"MZok"
            );
            drop(workspace);
            server.abort();
            std::fs::remove_dir_all(root).unwrap();
        });
    }

    #[test]
    fn cli_artifact_loopback_rejected_resume_preserves_original_prefix() {
        tauri::async_runtime::block_on(async {
            let root = std::env::temp_dir().join(format!("agent-dock-range-{}", Uuid::new_v4()));
            let paths = AppPaths::from_root(root.clone()).unwrap();
            let artifact = CliArtifact {
                kind: CliArtifactKind::Codex,
                size: 4,
                sha256: crate::platform::filesystem::sha256_bytes(b"MZok"),
            };
            let id = Uuid::new_v4();
            let workspace =
                CliArtifactWorkspace::open(&paths, id, std::slice::from_ref(&artifact)).unwrap();
            let mut writer = workspace.begin(&artifact, id).unwrap();
            writer.append(b"MZ").await.unwrap();
            drop(writer);
            let temporary = crate::platform::filesystem::FilePublishPlan::temporary_path_for(
                &paths
                    .config_dir
                    .join("cli/staging")
                    .join(id.to_string())
                    .join("codex.exe"),
                id,
            )
            .unwrap();
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let app = Router::new().route(
                "/artifact/{case}",
                get(
                    |axum::extract::Path(case): axum::extract::Path<String>,
                     headers: header::HeaderMap| async move {
                        assert_eq!(headers[header::RANGE], "bytes=2-");
                        let (status, range, encoding) = match case.as_str() {
                            "whole" => (200, "bytes 2-3/4", "identity"),
                            "wrong" => (206, "bytes 0-1/4", "identity"),
                            "unsatisfied" => (416, "bytes */4", "identity"),
                            _ => (206, "bytes 2-3/4", "gzip"),
                        };
                        HttpResponse::builder()
                            .status(status)
                            .header(header::CONTENT_TYPE, "application/octet-stream")
                            .header(header::CONTENT_RANGE, range)
                            .header(header::CONTENT_ENCODING, encoding)
                            .body(Body::from("ok"))
                            .unwrap()
                    },
                ),
            );
            let server = tokio::spawn(async move {
                axum::serve(listener, app).await.unwrap();
            });
            for case in ["whole", "wrong", "unsatisfied", "compressed"] {
                let writer = workspace.resume(&artifact, id).await.unwrap();
                let response = artifact_request(
                    client_builder()
                        .build()
                        .unwrap()
                        .get(format!("http://{address}/artifact/{case}")),
                    writer.received(),
                )
                .send()
                .await
                .unwrap();
                assert!(
                    validate_artifact_response(&response, &artifact, writer.received()).is_err()
                );
                drop(writer);
                assert_eq!(std::fs::read(&temporary).unwrap(), b"MZ");
                assert!(!workspace.is_ready(&artifact).unwrap());
            }
            drop(workspace);
            server.abort();
            std::fs::remove_dir_all(root).unwrap();
        });
    }

    #[test]
    fn cli_artifact_http_client_has_no_ambient_authentication_redirect_or_retry() {
        tauri::async_runtime::block_on(async {
            let count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let captured = count.clone();
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let app = Router::new().route(
                "/artifact",
                get(move |headers: header::HeaderMap| {
                    captured.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    assert!(!headers.contains_key(header::AUTHORIZATION));
                    assert!(!headers.contains_key(header::COOKIE));
                    assert_eq!(headers[header::ACCEPT_ENCODING], "identity");
                    async {
                        HttpResponse::builder()
                            .status(302)
                            .header(header::LOCATION, "http://127.0.0.1:1/forbidden")
                            .body(Body::from("untrusted-body"))
                            .unwrap()
                    }
                }),
            );
            let server = tokio::spawn(async move {
                axum::serve(listener, app).await.unwrap();
            });
            let response = client_builder()
                .build()
                .unwrap()
                .get(format!("http://{address}/artifact"))
                .send()
                .await
                .unwrap();
            assert_eq!(response.status().as_u16(), 302);
            assert_eq!(count.load(std::sync::atomic::Ordering::SeqCst), 1);
            server.abort();
        });
    }
}
