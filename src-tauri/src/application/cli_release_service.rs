use crate::{
    domain::{CommandError, ErrorCode, cli::*, strict_json::StrictJSON, unix_millis},
    platform::{AppPaths, network},
    repository::Database,
};
use futures_util::{StreamExt, future::join_all};
use reqwest::{Client, StatusCode, header};
use semver::Version;
use std::{
    cmp::Ordering,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const REGISTRY_HOST: &str = "registry.npmjs.org";
const MAX_METADATA_BYTES: usize = 256 * 1024;

#[derive(Clone, Default)]
pub(crate) struct CliReleaseRuntime {
    active: Arc<Mutex<Option<(Uuid, CancellationToken)>>>,
}

struct CheckLease {
    runtime: CliReleaseRuntime,
    operation_id: Uuid,
    cancel: CancellationToken,
}

impl CheckLease {
    fn finish(&self) -> Result<(), CommandError> {
        let mut active = self.runtime.active.lock().map_err(|_| unavailable())?;
        checkpoint(&self.cancel)?;
        if !active
            .as_ref()
            .is_some_and(|(id, _)| *id == self.operation_id)
        {
            return Err(unavailable());
        }
        *active = None;
        Ok(())
    }
}

impl CliReleaseRuntime {
    fn reserve(&self, operation_id: Uuid) -> Result<CheckLease, CommandError> {
        if operation_id.get_version_num() != 4 {
            return Err(CommandError::invalid("CLI 版本检查需要 UUID v4"));
        }
        let mut active = self.active.lock().map_err(|_| unavailable())?;
        if active.is_some() {
            return Err(CommandError::new(
                ErrorCode::LockBusy,
                "已有 CLI 更新检查运行，请等待或取消",
            ));
        }
        let cancel = CancellationToken::new();
        *active = Some((operation_id, cancel.clone()));
        Ok(CheckLease {
            runtime: self.clone(),
            operation_id,
            cancel,
        })
    }

    pub fn cancel(&self, operation_id: Uuid) -> Result<bool, CommandError> {
        if operation_id.get_version_num() != 4 {
            return Err(CommandError::invalid("CLI 取消检查需要 UUID v4"));
        }
        let active = self.active.lock().map_err(|_| unavailable())?;
        if let Some((_, cancel)) = active.as_ref().filter(|(id, _)| *id == operation_id) {
            cancel.cancel();
            return Ok(true);
        }
        Ok(false)
    }
}

impl Drop for CheckLease {
    fn drop(&mut self) {
        // 即使 IPC future 被释放，也通知已启动的版本探测退出，随后回收 Windows Job。
        self.cancel.cancel();
        if let Ok(mut active) = self.runtime.active.lock() {
            if active
                .as_ref()
                .is_some_and(|(id, _)| *id == self.operation_id)
            {
                *active = None;
            }
        }
    }
}

pub(crate) struct CliReleaseService;
impl CliReleaseService {
    pub async fn check(
        runtime: &CliReleaseRuntime,
        database: Arc<Database>,
        paths: AppPaths,
        request: CliLatestRequest,
    ) -> Result<CliPage, CommandError> {
        request.query.validate()?;
        let lease = runtime.reserve(request.operation_id)?;
        let candidate_path_id = request.query.candidate_path_id.clone();
        let result = tokio::time::timeout(Duration::from_secs(120), async {
            let cancel = lease.cancel.clone();
            let worker_database = database.clone();
            let mut discovery = tokio::task::spawn_blocking(move || {
                super::cli_service::CliService::inspect(
                    &worker_database,
                    &paths,
                    &request.query,
                    true,
                    &cancel,
                )
            })
            .await
            .map_err(|_| unavailable())??;
            checkpoint(&lease.cancel)?;
            let checked_list = join_all(discovery.page.items.iter().map(|item| async {
                tokio::select! {
                    biased;
                    _ = lease.cancel.cancelled() => Err(cancelled()),
                    result = Self::fetch(item.executable) => result,
                }
            }))
            .await;
            checkpoint(&lease.cancel)?;
            for (item, checked) in discovery.page.items.iter_mut().zip(checked_list) {
                apply_release(item, checked, unix_millis()?, candidate_path_id.as_deref());
            }
            let cancel = lease.cancel.clone();
            tokio::task::spawn_blocking(move || discovery.finish(&database, &cancel))
                .await
                .map_err(|_| unavailable())?
        })
        .await
        .unwrap_or_else(|_| {
            Err(CommandError::new(
                ErrorCode::UpstreamTimeout,
                "CLI 版本检查超过总时间预算",
            ))
        });
        lease
            .finish()
            .and(result)
            .map_err(|mut error: CommandError| {
                error.operation_id = Some(request.operation_id);
                error
            })
    }

    async fn fetch(executable: CliExecutable) -> Result<String, CommandError> {
        let address_list = network::resolve_host(REGISTRY_HOST, 443).await?;
        if !address_list
            .iter()
            .all(|address| crate::domain::sync_target::is_public_sync_ip(address.ip()))
        {
            return Err(CommandError::new(
                ErrorCode::PermissionDenied,
                "CLI 版本来源未解析到公共地址",
            ));
        }
        let client = client_builder()
            .resolve_to_addrs(REGISTRY_HOST, &address_list)
            .build()
            .map_err(|_| unavailable())?;
        fetch_metadata(&client, executable, release_source(executable).1).await
    }
}

fn client_builder() -> reqwest::ClientBuilder {
    Client::builder()
        .no_proxy()
        .retry(reqwest::retry::never())
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(12))
}

fn release_source(executable: CliExecutable) -> (&'static str, &'static str) {
    match executable {
        CliExecutable::ClaudeCode => (
            "@anthropic-ai/claude-code",
            "https://registry.npmjs.org/@anthropic-ai%2fclaude-code/latest",
        ),
        CliExecutable::Codex => (
            "@openai/codex",
            "https://registry.npmjs.org/@openai%2fcodex/latest",
        ),
        CliExecutable::GeminiCli => (
            "@google/gemini-cli",
            "https://registry.npmjs.org/@google%2fgemini-cli/latest",
        ),
    }
}

async fn fetch_metadata(
    client: &Client,
    executable: CliExecutable,
    url: &str,
) -> Result<String, CommandError> {
    let response = client
        .get(url)
        .header(header::ACCEPT, "application/json")
        .header(header::ACCEPT_ENCODING, "identity")
        .header(header::USER_AGENT, "Agent-Dock/0.1")
        .send()
        .await
        .map_err(network_error)?;
    if response.status() != StatusCode::OK {
        return Err(CommandError::new(
            ErrorCode::UpstreamRejected,
            "CLI 版本来源返回失败或重定向",
        ));
    }
    let content_type = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok());
    if content_type
        .and_then(|value| value.split(';').next())
        .is_none_or(|value| !value.trim().eq_ignore_ascii_case("application/json"))
        || response
            .headers()
            .get_all(header::CONTENT_ENCODING)
            .iter()
            .any(|value| value.as_bytes() != b"identity")
    {
        return Err(invalid_metadata());
    }
    if response
        .content_length()
        .is_some_and(|size| size > MAX_METADATA_BYTES as u64)
    {
        return Err(too_large());
    }
    let mut byte_array = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(network_error)?;
        if byte_array.len().saturating_add(chunk.len()) > MAX_METADATA_BYTES {
            return Err(too_large());
        }
        byte_array.extend_from_slice(&chunk);
    }
    parse_metadata(executable, &byte_array)
}

fn parse_metadata(executable: CliExecutable, bytes: &[u8]) -> Result<String, CommandError> {
    let StrictJSON(payload) = serde_json::from_slice(bytes).map_err(|_| invalid_metadata())?;
    if payload.get("name").and_then(serde_json::Value::as_str) != Some(release_source(executable).0)
    {
        return Err(invalid_metadata());
    }
    let version = payload
        .get("version")
        .and_then(serde_json::Value::as_str)
        .filter(|version| stable_version(version).is_some())
        .ok_or_else(invalid_metadata)?;
    Ok(version.to_owned())
}

fn stable_version(version: &str) -> Option<Version> {
    if version.len() > 64 {
        return None;
    }
    let version = Version::parse(version).ok()?;
    version.pre.is_empty().then_some(version)
}

fn apply_release(
    item: &mut CliView,
    checked: Result<String, CommandError>,
    checked_at: i64,
    candidate_path_id: Option<&str>,
) {
    let outcome = match checked {
        Ok(version) => {
            let has_selected_candidate = candidate_path_id.is_some_and(|path_id| {
                item.install_path_id.as_deref() == Some(path_id)
                    && item
                        .candidate_list
                        .iter()
                        .any(|candidate| candidate.install_path_id == path_id)
            });
            item.update_status = if item.discovery_status == "duplicate" && !has_selected_candidate
            {
                "ambiguous_installation"
            } else if item.discovery_status == "not_found" {
                "not_installed"
            } else if let Some(current) = &item.version {
                match stable_version(current)
                    .zip(stable_version(&version))
                    .map(|(current, latest)| current.cmp_precedence(&latest))
                {
                    Some(Ordering::Less) => "update_available",
                    Some(Ordering::Equal) => "up_to_date",
                    Some(Ordering::Greater) => "installed_newer",
                    None => "unsupported_current_version",
                }
            } else {
                "current_unknown"
            }
            .into();
            CliLatestOutcome::Available { version }
        }
        Err(error) => {
            item.update_status = "latest_unavailable".into();
            CliLatestOutcome::Failed {
                error_code: error.code,
            }
        }
    };
    let (package_name, source_url) = release_source(item.executable);
    item.latest = Some(CliLatestView {
        package_name: package_name.into(),
        source_url: source_url.into(),
        checked_at,
        outcome,
    });
    if item.managed.as_ref().is_some_and(|managed| {
        matches!(
            managed.status,
            crate::domain::cli_managed::CliManagedStatus::VerificationFailed
        )
    }) {
        item.update_status = "managed_unavailable".into();
    }
}

fn checkpoint(cancel: &CancellationToken) -> Result<(), CommandError> {
    if cancel.is_cancelled() {
        Err(cancelled())
    } else {
        Ok(())
    }
}
fn cancelled() -> CommandError {
    CommandError::new(ErrorCode::Cancelled, "CLI 版本检查已取消，未更新结果")
}
fn unavailable() -> CommandError {
    CommandError::internal("CLI 版本检查状态不可用")
}
fn invalid_metadata() -> CommandError {
    CommandError::new(
        ErrorCode::UnsupportedFormat,
        "CLI 版本来源返回未支持的元数据",
    )
}
fn too_large() -> CommandError {
    CommandError::new(ErrorCode::BodyTooLarge, "CLI 版本元数据超过256KiB")
}
fn network_error(error: reqwest::Error) -> CommandError {
    CommandError::new(
        if error.is_timeout() {
            ErrorCode::UpstreamTimeout
        } else {
            ErrorCode::UpstreamUnavailable
        },
        "CLI 版本来源暂时不可用",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        Router,
        body::Body,
        http::{Request, Response},
        routing::any,
    };
    use serde_json::json;

    fn view(version: Option<&str>, status: &str) -> CliView {
        CliView {
            executable: CliExecutable::Codex,
            discovery_status: status.into(),
            install_path_id: None,
            version: version.map(str::to_owned),
            channel: None,
            permission_status: "unknown".into(),
            update_status: "unknown".into(),
            candidate_count: if status == "duplicate" { 2 } else { 1 },
            candidate_list: Vec::new(),
            last_error: None,
            latest: None,
            managed: None,
        }
    }

    #[test]
    fn cli_latest_managed_failure_keeps_remote_metadata_without_claiming_installed_or_latest() {
        for discovery_status in ["found", "duplicate", "managed_unavailable"] {
            for available in [true, false] {
                let mut item = view(Some("1.0.0"), discovery_status);
                item.managed = Some(crate::domain::cli_managed::CliManagedView {
                    artifact_operation_id: Uuid::new_v4(),
                    previous_artifact_operation_id: None,
                    revision: 1,
                    declared_version: Some("1.0.0".into()),
                    status: crate::domain::cli_managed::CliManagedStatus::VerificationFailed,
                    error_code: Some(ErrorCode::ExternalModified),
                });
                apply_release(
                    &mut item,
                    if available {
                        Ok("1.0.0".into())
                    } else {
                        Err(invalid_metadata())
                    },
                    123,
                    None,
                );
                assert_eq!(item.update_status, "managed_unavailable");
                assert_eq!(item.latest.as_ref().unwrap().checked_at, 123);
                assert_eq!(
                    matches!(
                        item.latest.unwrap().outcome,
                        CliLatestOutcome::Available { .. }
                    ),
                    available
                );
            }
        }
    }

    struct HttpFixture {
        url: String,
        header_list: Arc<Mutex<Vec<axum::http::HeaderMap>>>,
        task: tokio::task::JoinHandle<()>,
    }
    impl Drop for HttpFixture {
        fn drop(&mut self) {
            self.task.abort();
        }
    }
    impl HttpFixture {
        async fn start(response: Response<Body>) -> Self {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}/metadata", listener.local_addr().unwrap());
            let header_list = Arc::new(Mutex::new(Vec::new()));
            let captured = header_list.clone();
            let response = Arc::new(Mutex::new(Some(response)));
            let app = Router::new().route(
                "/metadata",
                any(move |request: Request<Body>| {
                    captured.lock().unwrap().push(request.headers().clone());
                    let next = response.lock().unwrap().take().unwrap_or_else(|| {
                        Response::builder().status(500).body(Body::empty()).unwrap()
                    });
                    async move { next }
                }),
            );
            let task = tokio::spawn(async move {
                axum::serve(listener, app).await.unwrap();
            });
            Self {
                url,
                header_list,
                task,
            }
        }
    }
    fn response(status: u16, content_type: &str, body: impl Into<Body>) -> Response<Body> {
        Response::builder()
            .status(status)
            .header(header::CONTENT_TYPE, content_type)
            .body(body.into())
            .unwrap()
    }

    #[test]
    fn npm_metadata_requires_exact_identity_stable_version_and_unambiguous_json() {
        assert_eq!(parse_metadata(CliExecutable::Codex, br#"{"name":"@openai/codex","version":"0.163.0","scripts":{"postinstall":"not-executed"}}"#).unwrap(), "0.163.0");
        assert_eq!(
            parse_metadata(
                CliExecutable::Codex,
                br#"{"name":"@openai/codex","version":"1.2.3+build.4"}"#
            )
            .unwrap(),
            "1.2.3+build.4"
        );
        for bytes in [
            br#"{"name":"@google/gemini-cli","version":"1.2.3"}"#.as_slice(),
            br#"{"name":"@openai/codex","version":"1.2.3-beta.1"}"#,
            br#"{"name":"@openai/codex","version":"1.2.3+"}"#,
            br#"{"name":"@openai/codex","version":"01.2.3"}"#,
            br#"{"name":"@openai/codex","version":"1.2.3","version":"9.9.9"}"#,
            br#"{"name":"@openai/codex","version":163}"#,
            br#"{"name":"@openai/codex"}"#,
            b"null",
            b"not json",
        ] {
            let error = parse_metadata(CliExecutable::Codex, bytes).unwrap_err();
            assert!(matches!(error.code, ErrorCode::UnsupportedFormat));
            assert!(!error.message.contains("9.9.9"));
        }
    }

    #[test]
    fn cli_comparison_is_numeric_and_never_suggests_downgrade_or_ambiguous_installation() {
        for (current, discovery, latest, expected) in [
            (Some("1.9.99"), "found", "1.10.0", "update_available"),
            (Some("1.10.0"), "found", "1.10.0", "up_to_date"),
            (
                Some("1.10.0+local.9"),
                "found",
                "1.10.0+registry.2",
                "up_to_date",
            ),
            (Some("2.0.0"), "found", "1.99.99", "installed_newer"),
            (
                Some("2.0.0-beta"),
                "found",
                "2.0.0",
                "unsupported_current_version",
            ),
            (
                Some("01.2.3"),
                "found",
                "2.0.0",
                "unsupported_current_version",
            ),
            (None, "found", "1.0.0", "current_unknown"),
            (None, "not_found", "1.0.0", "not_installed"),
            (
                Some("0.1.0"),
                "duplicate",
                "1.0.0",
                "ambiguous_installation",
            ),
        ] {
            let mut item = view(current, discovery);
            apply_release(&mut item, Ok(latest.into()), 42, None);
            assert_eq!(item.update_status, expected);
            assert_eq!(item.latest.as_ref().unwrap().checked_at, 42);
        }
        for invalid in [
            "1.2",
            "1.2.3.4",
            "-1.2.3",
            "1.2.18446744073709551616",
            "1.2.3\n",
            "v1.2.3",
        ] {
            assert!(stable_version(invalid).is_none());
        }
    }

    #[test]
    fn release_failure_preserves_local_facts_and_only_returns_fixed_source_and_error_code() {
        let mut item = view(Some("1.0.0"), "found");
        item.last_error = Some("local_version_failure".into());
        apply_release(
            &mut item,
            Err(CommandError::new(
                ErrorCode::UpstreamRejected,
                "untrusted-secret-body",
            )),
            42,
            None,
        );
        let value = serde_json::to_value(item).unwrap();
        assert_eq!(value["version"], "1.0.0");
        assert_eq!(value["lastError"], "local_version_failure");
        assert_eq!(value["latest"]["status"], "failed");
        assert_eq!(value["latest"]["errorCode"], "upstream_rejected");
        assert_eq!(
            value["latest"]["sourceUrl"],
            release_source(CliExecutable::Codex).1
        );
        assert!(!value.to_string().contains("untrusted-secret-body"));
    }

    #[test]
    fn cli_selected_candidate_compares_only_after_explicit_matching_discovery() {
        for (requested, actual, has_candidate, current, expected) in [
            (
                Some("selected"),
                Some("selected"),
                true,
                Some("1.0.0"),
                "update_available",
            ),
            (
                Some("selected"),
                Some("selected"),
                true,
                Some("2.0.0"),
                "up_to_date",
            ),
            (
                Some("selected"),
                Some("selected"),
                true,
                Some("3.0.0"),
                "installed_newer",
            ),
            (
                None,
                Some("selected"),
                true,
                Some("1.0.0"),
                "ambiguous_installation",
            ),
            (
                Some("other"),
                Some("selected"),
                true,
                Some("1.0.0"),
                "ambiguous_installation",
            ),
            (
                Some("selected"),
                None,
                true,
                Some("1.0.0"),
                "ambiguous_installation",
            ),
            (
                Some("selected"),
                Some("selected"),
                false,
                Some("1.0.0"),
                "ambiguous_installation",
            ),
            (
                Some("selected"),
                Some("selected"),
                true,
                None,
                "current_unknown",
            ),
            (
                Some("selected"),
                Some("selected"),
                true,
                Some("2.0.0-beta"),
                "unsupported_current_version",
            ),
        ] {
            let mut item = view(current, "duplicate");
            item.install_path_id = actual.map(str::to_owned);
            if has_candidate {
                item.candidate_list.push(CliCandidateView {
                    install_path_id: "selected".into(),
                    display_path: "fixture/codex".into(),
                    launcher_kind: "unix_entry",
                    permission_status: "unknown".into(),
                    source: "path",
                });
            }
            apply_release(&mut item, Ok("2.0.0".into()), 42, requested);
            assert_eq!(item.update_status, expected);
            assert_eq!(item.discovery_status, "duplicate");
            assert_eq!(item.install_path_id.as_deref(), actual);
            assert_eq!(item.latest.as_ref().unwrap().checked_at, 42);
        }
    }

    #[test]
    fn cli_selected_candidate_keeps_remote_and_managed_failure_priority() {
        let mut item = view(Some("1.0.0"), "duplicate");
        item.install_path_id = Some("selected".into());
        item.candidate_list.push(CliCandidateView {
            install_path_id: "selected".into(),
            display_path: "fixture/codex".into(),
            launcher_kind: "unix_entry",
            permission_status: "unknown".into(),
            source: "path",
        });
        apply_release(&mut item, Err(invalid_metadata()), 42, Some("selected"));
        assert_eq!(item.update_status, "latest_unavailable");
        assert_eq!(item.version.as_deref(), Some("1.0.0"));
        item.managed = Some(crate::domain::cli_managed::CliManagedView {
            artifact_operation_id: Uuid::new_v4(),
            previous_artifact_operation_id: None,
            revision: 1,
            declared_version: Some("1.0.0".into()),
            status: crate::domain::cli_managed::CliManagedStatus::VerificationFailed,
            error_code: Some(ErrorCode::ExternalModified),
        });
        apply_release(&mut item, Ok("2.0.0".into()), 43, Some("selected"));
        assert_eq!(item.update_status, "managed_unavailable");
    }

    #[test]
    fn cli_check_lease_cancellation_and_result_finalization_have_one_winner() {
        let runtime = CliReleaseRuntime::default();
        assert!(runtime.reserve(Uuid::nil()).is_err());
        assert!(!runtime.cancel(Uuid::new_v4()).unwrap());
        let id = Uuid::new_v4();
        let lease = runtime.reserve(id).unwrap();
        assert!(matches!(
            runtime.reserve(Uuid::new_v4()).err().unwrap().code,
            ErrorCode::LockBusy
        ));
        assert!(!runtime.cancel(Uuid::new_v4()).unwrap());
        assert!(runtime.cancel(id).unwrap());
        assert!(matches!(
            lease.finish().unwrap_err().code,
            ErrorCode::Cancelled
        ));
        drop(lease);
        let id = Uuid::new_v4();
        let finished = runtime.reserve(id).unwrap();
        finished.finish().unwrap();
        assert!(!runtime.cancel(id).unwrap());
        let replacement = runtime.reserve(Uuid::new_v4()).unwrap();
        drop(finished);
        assert!(!replacement.cancel.is_cancelled());
        assert!(runtime.reserve(Uuid::new_v4()).is_err());
        drop(replacement);
        assert!(runtime.reserve(Uuid::new_v4()).is_ok());
    }

    #[test]
    fn npm_http_get_is_bounded_unauthenticated_and_does_not_execute_metadata() {
        tauri::async_runtime::block_on(async {
            let fixture = HttpFixture::start(response(200, "application/json; charset=utf-8", r#"{"name":"@openai/codex","version":"1.10.0","scripts":{"postinstall":"never run"}}"#)).await;
            let version = fetch_metadata(
                &client_builder().build().unwrap(),
                CliExecutable::Codex,
                &fixture.url,
            )
            .await
            .unwrap();
            assert_eq!(version, "1.10.0");
            let request_list = fixture.header_list.lock().unwrap();
            assert_eq!(request_list.len(), 1);
            assert_eq!(request_list[0][header::ACCEPT_ENCODING], "identity");
            assert!(!request_list[0].contains_key(header::AUTHORIZATION));
            assert!(!request_list[0].contains_key(header::COOKIE));
            assert!(!request_list[0].contains_key("x-api-key"));
        });
    }

    #[test]
    fn npm_http_rejects_redirects_status_errors_compression_and_wrong_content_type_without_retry() {
        tauri::async_runtime::block_on(async {
            for status in [201, 301, 302, 307, 401, 403, 404, 429, 500, 503] {
                let mut reply = response(status, "application/json", "untrusted-secret-body");
                reply.headers_mut().insert(
                    header::LOCATION,
                    "http://127.0.0.1:1/forbidden".parse().unwrap(),
                );
                let fixture = HttpFixture::start(reply).await;
                let error = fetch_metadata(
                    &client_builder().build().unwrap(),
                    CliExecutable::Codex,
                    &fixture.url,
                )
                .await
                .unwrap_err();
                assert!(matches!(error.code, ErrorCode::UpstreamRejected));
                assert!(!error.message.contains("untrusted-secret-body"));
                assert_eq!(fixture.header_list.lock().unwrap().len(), 1);
            }
            for (content_type, encoding) in [
                ("text/html", None),
                ("application/json", Some("gzip")),
                ("application/json", Some("br")),
            ] {
                let mut reply = response(
                    200,
                    content_type,
                    r#"{"name":"@openai/codex","version":"1.0.0"}"#,
                );
                if let Some(encoding) = encoding {
                    reply
                        .headers_mut()
                        .insert(header::CONTENT_ENCODING, encoding.parse().unwrap());
                }
                let fixture = HttpFixture::start(reply).await;
                assert!(matches!(
                    fetch_metadata(
                        &client_builder().build().unwrap(),
                        CliExecutable::Codex,
                        &fixture.url
                    )
                    .await
                    .unwrap_err()
                    .code,
                    ErrorCode::UnsupportedFormat
                ));
            }
        });
    }

    #[test]
    fn npm_http_rejects_large_declared_or_chunked_response_and_stalled_body() {
        tauri::async_runtime::block_on(async {
            let oversized = vec![b'x'; MAX_METADATA_BYTES + 1];
            for body in [
                Body::from(oversized.clone()),
                Body::from_stream(futures_util::stream::iter(vec![Ok::<_, std::io::Error>(
                    oversized,
                )])),
            ] {
                let fixture = HttpFixture::start(response(200, "application/json", body)).await;
                assert!(matches!(
                    fetch_metadata(
                        &client_builder().build().unwrap(),
                        CliExecutable::Codex,
                        &fixture.url
                    )
                    .await
                    .unwrap_err()
                    .code,
                    ErrorCode::BodyTooLarge
                ));
            }
            let stalled = Body::from_stream(futures_util::stream::pending::<
                Result<Vec<u8>, std::io::Error>,
            >());
            let fixture = HttpFixture::start(response(200, "application/json", stalled)).await;
            let client = client_builder()
                .timeout(Duration::from_millis(80))
                .build()
                .unwrap();
            assert!(matches!(
                fetch_metadata(&client, CliExecutable::Codex, &fixture.url)
                    .await
                    .unwrap_err()
                    .code,
                ErrorCode::UpstreamTimeout
            ));
        });
    }

    #[test]
    fn cli_latest_request_rejects_frontend_urls_and_bad_queries() {
        assert!(serde_json::from_value::<CliLatestRequest>(json!({"operationId":Uuid::new_v4(),"query":{"limit":3},"sourceUrl":"http://127.0.0.1"})).is_err());
        let mut query = CliQuery::default();
        query.limit = 0;
        let request = CliLatestRequest {
            operation_id: Uuid::new_v4(),
            query,
        };
        let root = std::env::temp_dir().join(format!("agent-dock-cli-query-{}", Uuid::new_v4()));
        let paths = AppPaths::from_root(root.clone()).unwrap();
        let database = Arc::new(Database::open(&paths).unwrap());
        assert!(
            tauri::async_runtime::block_on(CliReleaseService::check(
                &CliReleaseRuntime::default(),
                database.clone(),
                paths,
                request
            ))
            .is_err()
        );
        drop(database);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    #[ignore = "需要公网npm TLS和隔离PATH/Gemini官方入口，由本轮验证显式执行"]
    fn npm_latest_sources_use_production_discovery_dns_tls_and_parser() {
        let root = std::path::PathBuf::from(
            std::env::var_os("AGENT_DOCK_CLI_RELEASE_FIXTURE_ROOT").expect("需要隔离目录"),
        );
        assert!(root.is_absolute());
        let paths = AppPaths::from_root(root.join("dock")).unwrap();
        let database = Arc::new(Database::open(&paths).unwrap());
        let page = tauri::async_runtime::block_on(CliReleaseService::check(
            &CliReleaseRuntime::default(),
            database,
            paths,
            CliLatestRequest {
                operation_id: Uuid::new_v4(),
                query: CliQuery::default(),
            },
        ))
        .unwrap();
        assert_eq!(page.items.len(), 3);
        for item in &page.items {
            assert!(matches!(
                item.latest.as_ref().unwrap().outcome,
                CliLatestOutcome::Available { .. }
            ));
            if item.executable == CliExecutable::GeminiCli {
                assert_eq!(item.version.as_deref(), Some("0.64.0"));
                assert_eq!(item.discovery_status, "found");
            } else {
                assert_eq!(item.discovery_status, "not_found");
            }
        }
        std::fs::write(
            root.join("cli-latest-report.json"),
            serde_json::to_vec_pretty(&page).unwrap(),
        )
        .unwrap();
    }
}
