use super::routing_log_queue::RoutingLogQueue;
use crate::domain::routing_log::{RoutingAttempt, RoutingLogEvent};
use crate::{
    config::contract::{self, ToolContract},
    domain::routing::{DispatchState, RequestOutcome, RouteProvider, RoutingAttemptMetadata},
    domain::{AuthType, CapabilityState, CommandError, Protocol, RuntimeStatusView, ToolId},
    platform::credential::CredentialStore,
    repository::Database,
    router::protocols::{
        adapters,
        anthropic_messages::{self, MessagesObserver},
        gemini_bridge, gemini_native, messages_bridge,
        openai_chat::ChatUsageObserver,
        openai_responses::{self, ResponsesUsageObserver},
        responses_bridge::{self, ResponsesEncoder},
    },
};
use axum::{
    Json, Router,
    body::{Body, to_bytes},
    http::{HeaderMap, Request, StatusCode, header},
    response::{IntoResponse, Response},
    routing::any,
};
use serde_json::json;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use std::time::{Duration, Instant};
use tokio::{net::TcpListener, sync::watch};

pub(crate) struct CircuitProbeGuard {
    database: Arc<Database>,
    tool_id: ToolId,
    provider_id: uuid::Uuid,
    permit: crate::domain::routing::CircuitPermit,
    write_failures: Arc<AtomicU64>,
}

impl Drop for CircuitProbeGuard {
    fn drop(&mut self) {
        if self.permit.probe_token.is_none() {
            return;
        }
        let database = self.database.clone();
        let tool_id = self.tool_id.clone();
        let provider_id = self.provider_id;
        let permit = self.permit.clone();
        let write_failures = self.write_failures.clone();
        // 包含请求 future 被取消的路径；释放只匹配本次探测，不覆盖新代次。
        tokio::task::spawn_blocking(move || {
            if database
                .release_circuit_probe(&tool_id, provider_id, &permit)
                .is_err()
            {
                write_failures.fetch_add(1, Ordering::Relaxed);
            }
        });
    }
}

#[derive(Default)]
struct RuntimeState {
    listening: bool,
    port: Option<u16>,
    shutdown: Option<watch::Sender<bool>>,
    task: Option<tokio::task::JoinHandle<()>>,
    log_queue: Option<RoutingLogQueue>,
}

#[derive(Clone)]
pub struct RoutingRuntime {
    state: Arc<Mutex<RuntimeState>>,
    database: Option<Arc<Database>>,
    credential_store: Option<Arc<dyn CredentialStore>>,
    contract_list: Result<Arc<Vec<ToolContract>>, CommandError>,
    pub(crate) server_gate: Arc<tokio::sync::Mutex<()>>,
    pub(crate) control_gate: Arc<tokio::sync::Mutex<()>>,
    log_write_failures: Arc<AtomicU64>,
    log_queue_pending: Arc<AtomicU64>,
    log_collection_incomplete: Arc<AtomicBool>,
}

impl Default for RoutingRuntime {
    fn default() -> Self {
        Self {
            state: Arc::new(Mutex::new(RuntimeState::default())),
            database: None,
            credential_store: None,
            contract_list: contract::catalog().map(Arc::new),
            server_gate: Arc::new(tokio::sync::Mutex::new(())),
            control_gate: Arc::new(tokio::sync::Mutex::new(())),
            log_write_failures: Arc::new(AtomicU64::new(0)),
            log_queue_pending: Arc::new(AtomicU64::new(0)),
            log_collection_incomplete: Arc::new(AtomicBool::new(false)),
        }
    }
}

impl RoutingRuntime {
    pub(crate) fn verify_takeover_listener(
        &self,
        port: u16,
        contract: &ToolContract,
    ) -> Result<(), CommandError> {
        let status = self.status(port);
        if !status.listening || status.port != port {
            return Err(CommandError::new(
                crate::domain::ErrorCode::RuntimeUnconfirmed,
                "必须先在配置端口启动本地路由，再接管工具",
            ));
        }
        if !self.contract_list.as_ref().is_ok_and(|contract_list| {
            contract_list.iter().any(|active| {
                active.tool_id == ToolId::Codex
                    && active.verified_versions == contract.verified_versions
                    && matches!(active.capabilities.routing, CapabilityState::Verified)
                    && matches!(contract.capabilities.routing, CapabilityState::Verified)
                    && active.route_auth == contract.route_auth
                    && active.route_api_key_path == contract.route_api_key_path
            })
        }) || contract.tool_id != ToolId::Codex
            || contract.capabilities.routing != CapabilityState::Verified
            || contract.route_path_strategy != "contract_defined"
            || contract.route_suffix_template != "/v1/responses"
            || contract.route_auth != "api_key_token"
            || contract.route_auth_header != "authorization"
        {
            return Err(CommandError::new(
                crate::domain::ErrorCode::UnsupportedVersion,
                "当前路由运行时未加载与接管一致的已核实Codex契约",
            ));
        }
        Ok(())
    }

    fn restore_status(&self) -> (bool, Option<String>) {
        let Some(database) = &self.database else {
            return (false, None);
        };
        let persisted_error = database.routing_restore_error().ok().flatten();
        match database.has_routing_restore_intent() {
            Ok(pending) => (pending, persisted_error),
            Err(error) => (true, Some(error.message)),
        }
    }

    pub fn with_dependencies(
        database: Arc<Database>,
        credential_store: Arc<dyn CredentialStore>,
    ) -> Self {
        let has_gap = database
            .routing_log_integrity()
            .map(|integrity| integrity.has_gap)
            .unwrap_or(true);
        Self {
            log_collection_incomplete: Arc::new(AtomicBool::new(has_gap)),
            database: Some(database),
            credential_store: Some(credential_store),
            ..Self::default()
        }
    }

    #[cfg(test)]
    pub(crate) fn with_test_contracts(mut self, contract_list: Vec<ToolContract>) -> Self {
        self.contract_list = Ok(Arc::new(contract_list));
        self
    }
}

impl RoutingRuntime {
    fn active_tools(&self, listening: bool) -> Vec<String> {
        if !listening {
            return Vec::new();
        }
        self.database
            .as_ref()
            .and_then(|database| database.active_routing_tools().ok())
            .unwrap_or_default()
    }

    pub fn status(&self, configured_port: u16) -> RuntimeStatusView {
        let (restore_intent_pending, restore_error) = self.restore_status();
        let state = match self.state.lock() {
            Ok(state) => state,
            Err(_) => {
                return RuntimeStatusView {
                    listening: false,
                    address: "127.0.0.1".into(),
                    port: configured_port,
                    active_tools: self.active_tools(false),
                    status: "error".into(),
                    log_write_failures: self.log_write_failures.load(Ordering::Relaxed),
                    log_queue_pending: self.log_queue_pending.load(Ordering::Relaxed),
                    log_collection_incomplete: self
                        .log_collection_incomplete
                        .load(Ordering::Relaxed)
                        || self.log_write_failures.load(Ordering::Relaxed) > 0,
                    restore_intent_pending,
                    restore_error,
                };
            }
        };
        RuntimeStatusView {
            listening: state.listening,
            address: "127.0.0.1".into(),
            port: state.port.unwrap_or(configured_port),
            active_tools: self.active_tools(state.listening),
            status: if state.listening {
                "listening"
            } else {
                "not_listening"
            }
            .into(),
            log_write_failures: self.log_write_failures.load(Ordering::Relaxed),
            log_queue_pending: self.log_queue_pending.load(Ordering::Relaxed),
            log_collection_incomplete: self.log_collection_incomplete.load(Ordering::Relaxed)
                || self.log_write_failures.load(Ordering::Relaxed) > 0,
            restore_intent_pending,
            restore_error,
        }
    }

    pub async fn start(&self, port: u16) -> Result<RuntimeStatusView, CommandError> {
        let _guard = self.server_gate.lock().await;
        if !(1024..=65535).contains(&port) {
            return Err(CommandError::invalid("路由端口必须在 1024～65535 范围内"));
        }
        {
            let state = self
                .state
                .lock()
                .map_err(|_| CommandError::internal("路由运行状态锁不可用"))?;
            if state.listening {
                if state.port != Some(port) {
                    return Err(CommandError::conflict(
                        "路由仍在旧端口监听，请先停止监听再启动",
                    ));
                }
                return Ok(RuntimeStatusView {
                    listening: true,
                    address: "127.0.0.1".into(),
                    port: state.port.unwrap_or(port),
                    active_tools: self.active_tools(true),
                    status: "listening".into(),
                    log_write_failures: self.log_write_failures.load(Ordering::Relaxed),
                    log_queue_pending: self.log_queue_pending.load(Ordering::Relaxed),
                    log_collection_incomplete: self
                        .log_collection_incomplete
                        .load(Ordering::Relaxed)
                        || self.log_write_failures.load(Ordering::Relaxed) > 0,
                    restore_intent_pending: self.restore_status().0,
                    restore_error: self.restore_status().1,
                });
            }
        }
        let std_listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port))
            .map_err(|_| {
                CommandError::new(
                    crate::domain::ErrorCode::PortUnavailable,
                    "路由端口无法监听",
                )
            })?;
        std_listener
            .set_nonblocking(true)
            .map_err(|_| CommandError::internal("路由监听器初始化失败"))?;
        let listener = TcpListener::from_std(std_listener)
            .map_err(|_| CommandError::internal("路由监听器初始化失败"))?;
        let log_queue = if let Some(database) = &self.database {
            Some(
                RoutingLogQueue::start(
                    database.clone(),
                    self.log_write_failures.clone(),
                    self.log_queue_pending.clone(),
                    self.log_collection_incomplete.clone(),
                )
                .await?,
            )
        } else {
            None
        };
        let (shutdown_sender, mut shutdown_receiver) = watch::channel(false);
        let state = self.state.clone();
        {
            let mut runtime = state
                .lock()
                .map_err(|_| CommandError::internal("路由运行状态锁不可用"))?;
            runtime.listening = true;
            runtime.port = Some(port);
            runtime.shutdown = Some(shutdown_sender);
            runtime.log_queue = log_queue.clone();
        }
        let database = self.database.clone();
        let credential_store = self.credential_store.clone();
        let contract_list = self.contract_list.clone();
        let task = tokio::spawn(async move {
            let request_shutdown = shutdown_receiver.clone();
            let request_log_queue = log_queue.clone();
            let router = Router::new().fallback(any(move |request| {
                handle_request(
                    request,
                    database.clone(),
                    credential_store.clone(),
                    contract_list.clone(),
                    request_log_queue.clone(),
                    request_shutdown.clone(),
                )
            }));
            let result = axum::serve(listener, router)
                .with_graceful_shutdown(async move {
                    let _ = shutdown_receiver.changed().await;
                })
                .await;
            if let Some(log_queue) = log_queue {
                let _ = log_queue.close_and_drain().await;
            }
            if result.is_err() {
                if let Ok(mut runtime) = state.lock() {
                    runtime.listening = false;
                    runtime.shutdown = None;
                }
            } else if let Ok(mut runtime) = state.lock() {
                runtime.listening = false;
                runtime.shutdown = None;
            }
        });
        self.state
            .lock()
            .map_err(|_| CommandError::internal("路由运行状态锁不可用"))?
            .task = Some(task);
        Ok(RuntimeStatusView {
            listening: true,
            address: "127.0.0.1".into(),
            port,
            active_tools: self.active_tools(true),
            status: "listening".into(),
            log_write_failures: self.log_write_failures.load(Ordering::Relaxed),
            log_queue_pending: self.log_queue_pending.load(Ordering::Relaxed),
            log_collection_incomplete: self.log_collection_incomplete.load(Ordering::Relaxed)
                || self.log_write_failures.load(Ordering::Relaxed) > 0,
            restore_intent_pending: self.restore_status().0,
            restore_error: self.restore_status().1,
        })
    }

    pub async fn stop(&self, configured_port: u16) -> Result<RuntimeStatusView, CommandError> {
        let _guard = self.server_gate.lock().await;
        if let Some(database) = &self.database {
            database.ensure_native_routing_restored()?;
        }
        let (task, log_queue) = {
            let mut state = self
                .state
                .lock()
                .map_err(|_| CommandError::internal("路由运行状态锁不可用"))?;
            if let Some(sender) = state.shutdown.take() {
                let _ = sender.send(true);
            }
            (state.task.take(), state.log_queue.take())
        };
        // 提交和排空均不可用超时 abort；请求通过 shutdown 在安全边界结束。
        let server_result = if let Some(task) = task {
            task.await
                .map_err(|_| CommandError::internal("路由监听任务中断"))
        } else {
            Ok(())
        };
        self.state
            .lock()
            .map_err(|_| CommandError::internal("路由运行状态锁不可用"))?
            .listening = false;
        if let Some(log_queue) = log_queue {
            log_queue.close_and_drain().await?;
        }
        server_result?;
        Ok(self.status(configured_port))
    }
}

async fn handle_request(
    request: Request<Body>,
    database: Option<Arc<Database>>,
    credential_store: Option<Arc<dyn CredentialStore>>,
    contract_list: Result<Arc<Vec<ToolContract>>, CommandError>,
    log_queue: Option<RoutingLogQueue>,
    shutdown: watch::Receiver<bool>,
) -> Response {
    let is_messages_client = request.uri().path().ends_with("/v1/messages");
    let error_response = |status, code, message| {
        error_response_for_request(
            status,
            code,
            message,
            uuid::Uuid::new_v4(),
            is_messages_client,
        )
    };
    if request.headers().contains_key(header::ORIGIN) {
        return error_response(
            StatusCode::UNAUTHORIZED,
            "route_unauthorized",
            "路由不接受浏览器来源请求",
        );
    }
    if request.uri().path() == "/health" && request.method() == axum::http::Method::GET {
        return (
            StatusCode::OK,
            Json(json!({"status":"ok","routing":"listening"})),
        )
            .into_response();
    }
    let Some(database) = database else {
        return error_response(
            StatusCode::NOT_IMPLEMENTED,
            "unsupported_version",
            "路由未配置 Provider 数据源",
        );
    };
    let Some(credential_store) = credential_store else {
        return error_response(
            StatusCode::NOT_IMPLEMENTED,
            "unsupported_version",
            "路由未配置凭据存储",
        );
    };
    let Ok(contract_list) = contract_list else {
        return error_response(
            StatusCode::NOT_IMPLEMENTED,
            "unsupported_version",
            "路由工具契约不可用",
        );
    };
    let path = request.uri().path();
    let Some(contract) = contract_list.iter().find(|contract| {
        ["/v1/chat/completions", "/v1/responses", "/v1/messages"]
            .iter()
            .any(|suffix| path == format!("/agent-dock/{}{suffix}", contract.tool_id.as_str()))
            || gemini_native::path_model(path, contract.tool_id.as_str()).is_some()
    }) else {
        return error_response(StatusCode::NOT_FOUND, "route_not_found", "路由入口未登记");
    };
    let incoming_protocol = if path.ends_with("/v1/responses") {
        Protocol::OpenaiResponses
    } else if path.ends_with("/v1/messages") {
        Protocol::AnthropicMessages
    } else if gemini_native::path_model(path, contract.tool_id.as_str()).is_some() {
        Protocol::GeminiNative
    } else {
        Protocol::OpenaiChat
    };
    let expected_suffix = if incoming_protocol == Protocol::OpenaiResponses {
        "/v1/responses"
    } else if incoming_protocol == Protocol::AnthropicMessages {
        "/v1/messages"
    } else if incoming_protocol == Protocol::GeminiNative {
        if path.ends_with(":streamGenerateContent") {
            gemini_native::STREAM_ROUTE_SUFFIX
        } else {
            gemini_native::ROUTE_SUFFIX
        }
    } else {
        "/v1/chat/completions"
    };
    if contract.capabilities.routing != CapabilityState::Verified
        || contract.verified_versions.is_empty()
        || contract.route_path_strategy != "contract_defined"
        || contract.route_suffix_template != expected_suffix
        || contract.route_base_url_template
            != format!(
                "http://127.0.0.1:{{port}}/agent-dock/{}",
                contract.tool_id.as_str()
            )
    {
        return error_response(
            StatusCode::NOT_IMPLEMENTED,
            "unsupported_version",
            "工具入口路径和版本尚未核实",
        );
    }
    let database_for_credential = database.clone();
    let tool_for_credential = contract.tool_id.clone();
    let route_credential = match tokio::task::spawn_blocking(move || {
        database_for_credential.route_credential(&tool_for_credential)
    })
    .await
    {
        Ok(Ok(Some(credential))) if credential.auth_mode == contract.route_auth => credential,
        _ => {
            return error_response(
                StatusCode::UNAUTHORIZED,
                "route_unauthorized",
                "工具路由认证未配置",
            );
        }
    };
    if contract.route_auth != "header_token"
        && contract.route_auth != "loopback_untrusted"
        && !(contract.route_auth == "api_key_token"
            && contract
                .route_auth_header
                .eq_ignore_ascii_case("authorization")
            && !contract.route_api_key_path.is_empty())
    {
        return error_response(
            StatusCode::NOT_IMPLEMENTED,
            "unsupported_version",
            "该工具路由认证槽位尚未核实",
        );
    }
    if contract.route_auth != "loopback_untrusted" {
        let Some(reference) = route_credential.credential_ref else {
            return error_response(
                StatusCode::UNAUTHORIZED,
                "route_unauthorized",
                "工具路由认证不可用",
            );
        };
        let store_for_auth = credential_store.clone();
        let secret = match tokio::task::spawn_blocking(move || store_for_auth.get(&reference)).await
        {
            Ok(Ok(Some(secret))) => secret,
            _ => {
                return error_response(
                    StatusCode::UNAUTHORIZED,
                    "route_unauthorized",
                    "工具路由认证不可用",
                );
            }
        };
        let mut header_list = request
            .headers()
            .get_all(&contract.route_auth_header)
            .iter();
        let token = header_list
            .next()
            .filter(|_| header_list.next().is_none())
            .map(|value| value.as_bytes());
        let token = if contract.route_auth == "api_key_token" {
            token.and_then(|value| {
                value
                    .get(..7)
                    .filter(|prefix| prefix.eq_ignore_ascii_case(b"Bearer "))
                    .map(|_| &value[7..])
            })
        } else {
            token
        };
        let is_valid = token.is_some_and(|token| {
            token.len() == secret.bytes().len()
                && token
                    .iter()
                    .zip(secret.bytes())
                    .fold(0_u8, |difference, (left, right)| {
                        difference | (left ^ right)
                    })
                    == 0
        });
        if secret.bytes().is_empty() || !is_valid {
            return error_response(
                StatusCode::UNAUTHORIZED,
                "route_unauthorized",
                "工具路由认证失败",
            );
        }
    }
    let Some(log_queue) = log_queue else {
        return error_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "log_unavailable",
            "日志采集尚未就绪",
        );
    };
    proxy_request(
        request,
        database,
        credential_store,
        contract.tool_id.clone(),
        contract.replay_policy.clone(),
        contract.idempotency_header.clone(),
        log_queue,
        shutdown,
        incoming_protocol,
    )
    .await
}

async fn proxy_request(
    request: Request<Body>,
    database: Arc<Database>,
    credential_store: Arc<dyn CredentialStore>,
    tool_id: ToolId,
    replay_policy: String,
    idempotency_header: String,
    log_queue: RoutingLogQueue,
    mut shutdown: watch::Receiver<bool>,
    incoming_protocol: Protocol,
) -> Response {
    let request_id = uuid::Uuid::new_v4();
    let is_messages_client = incoming_protocol == Protocol::AnthropicMessages;
    let is_gemini_client = incoming_protocol == Protocol::GeminiNative;
    let is_gemini_stream =
        is_gemini_client && request.uri().path().ends_with(":streamGenerateContent");
    let path_model =
        gemini_native::path_model(request.uri().path(), tool_id.as_str()).map(str::to_owned);
    let error_response = move |status, code, message| {
        error_response_for_request(status, code, message, request_id, is_messages_client)
    };
    let log_producer = match log_queue.producer() {
        Ok(producer) => producer,
        Err(_) => {
            return error_response(
                StatusCode::SERVICE_UNAVAILABLE,
                "log_unavailable",
                "日志采集正在停止",
            );
        }
    };
    if request.method() != axum::http::Method::POST {
        return error_response(
            StatusCode::METHOD_NOT_ALLOWED,
            "invalid_input",
            "路由请求必须使用 POST",
        );
    }
    if (is_gemini_stream && request.uri().query() != Some("alt=sse"))
        || (!is_gemini_stream
            && incoming_protocol != Protocol::OpenaiChat
            && request.uri().query().is_some())
    {
        return error_response(
            StatusCode::BAD_REQUEST,
            "unsupported_format",
            "该协议入口尚不接受查询参数",
        );
    }
    if is_messages_client {
        let mut version_list = request.headers().get_all("anthropic-version").iter();
        let has_invalid_version = version_list
            .next()
            .is_some_and(|version| version.as_bytes() != b"2023-06-01")
            || version_list.next().is_some();
        if has_invalid_version || request.headers().contains_key("anthropic-beta") {
            return error_response(
                StatusCode::BAD_REQUEST,
                "unsupported_format",
                "Messages版本或beta能力尚未接入",
            );
        }
    }
    if request
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_none_or(|value| !value.trim().eq_ignore_ascii_case("application/json"))
    {
        return error_response(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "unsupported_format",
            "路由只接受 application/json",
        );
    }
    let started_at = Instant::now();
    let response_created_at = match crate::domain::unix_millis() {
        Ok(timestamp) => (timestamp / 1000) as u64,
        Err(_) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "响应时间不可用",
            );
        }
    };
    let database_for_config = database.clone();
    let tool_for_config = tool_id.clone();
    let config = match tokio::task::spawn_blocking(move || {
        database_for_config.get_routing_config(&tool_for_config)
    })
    .await
    {
        Ok(Ok(config)) => config,
        _ => {
            return error_response(
                StatusCode::SERVICE_UNAVAILABLE,
                "upstream_unavailable",
                "路由策略暂不可用",
            );
        }
    };
    let logical_timeout = Duration::from_secs(u64::from(config.logical_timeout_seconds));
    let body = match tokio::select! {
        _=shutdown.changed()=>return error_response(StatusCode::SERVICE_UNAVAILABLE,"cancelled","路由正在停止"),
        body=tokio::time::timeout(logical_timeout.saturating_sub(started_at.elapsed()),to_bytes(request.into_body(),10*1024*1024))=>body,
    } {
        Ok(Ok(body)) => body,
        Ok(Err(_)) => {
            return error_response(
                StatusCode::PAYLOAD_TOO_LARGE,
                "body_too_large",
                "请求体超过 10 MiB 限制",
            );
        }
        Err(_) => {
            return error_response(
                StatusCode::GATEWAY_TIMEOUT,
                "upstream_timeout",
                "读取请求体超时",
            );
        }
    };
    let mut payload: serde_json::Value = match serde_json::from_slice(&body) {
        Ok(value) => value,
        Err(_) => {
            return error_response(
                StatusCode::BAD_REQUEST,
                "invalid_input",
                "请求体必须是 JSON",
            );
        }
    };
    let model_id = match path_model
        .as_deref()
        .or_else(|| payload.get("model").and_then(serde_json::Value::as_str))
    {
        Some(model) if !model.is_empty() => model.to_owned(),
        _ => return error_response(StatusCode::BAD_REQUEST, "invalid_input", "请求缺少模型标识"),
    };
    if is_gemini_client {
        if let Err(code) = gemini_native::validate_request(&payload, &model_id) {
            return error_response(
                StatusCode::BAD_REQUEST,
                code,
                "Gemini原生请求无效或包含尚未接入的选项",
            );
        }
        // 请求模型用于选择与记账，上游原生正文不携带此内部字段。
        if let Some(field_map) = payload.as_object_mut() {
            field_map.insert("model".into(), serde_json::Value::String(model_id.clone()));
        }
    }
    let is_stream = match payload.get("stream") {
        None => is_gemini_stream,
        Some(serde_json::Value::Bool(value)) => *value,
        _ => {
            return error_response(
                StatusCode::BAD_REQUEST,
                "invalid_input",
                "stream 必须为布尔值",
            );
        }
    };
    let include_stream_usage = if incoming_protocol == Protocol::OpenaiChat {
        match crate::router::protocols::openai_chat::validate_stream_options(&payload) {
            Ok(include_usage) => include_usage,
            Err(code) => {
                return error_response(StatusCode::BAD_REQUEST, code, "Chat流式选项无效或不受支持");
            }
        }
    } else {
        false
    };
    if incoming_protocol == Protocol::OpenaiResponses {
        if let Err(code) = openai_responses::validate_request(&payload) {
            return error_response(
                StatusCode::BAD_REQUEST,
                code,
                "Responses请求无效或包含尚未接入的有状态选项",
            );
        }
    } else if is_messages_client {
        if let Err(code) = anthropic_messages::validate_request(&payload) {
            return error_response(
                StatusCode::BAD_REQUEST,
                code,
                "Messages请求无效或包含尚未接入的选项",
            );
        }
    } else if !is_gemini_client
        && payload
            .get("messages")
            .and_then(serde_json::Value::as_array)
            .is_none()
    {
        return error_response(StatusCode::BAD_REQUEST, "invalid_input", "请求缺少消息数组");
    }
    let (mut provider, mut probe_guard) = match select_attempt_provider(
        database.clone(),
        tool_id.clone(),
        model_id.clone(),
        Vec::new(),
        log_queue.clone(),
    )
    .await
    {
        Ok(route) => route,
        Err(error) => {
            return error_response(
                StatusCode::BAD_GATEWAY,
                error_code_name(&error),
                "没有可用的路由 Provider",
            );
        }
    };
    let mut attempted_provider_id_list = Vec::new();
    let mut attempt_number = 0;
    let mut previous_attempt_id = None;
    let (mut response, attempt_id, attempt_started_at) = loop {
        let remaining = logical_timeout.saturating_sub(started_at.elapsed());
        let prepared = tokio::select! {
            _=shutdown.changed()=>Err(CommandError::new(crate::domain::ErrorCode::Cancelled,"路由正在停止")),
            prepared=tokio::time::timeout(remaining,prepare_provider_upstream(database.clone(),&provider,credential_store.clone(),payload.clone(),is_stream,&replay_policy,&idempotency_header,request_id,&incoming_protocol))=>match prepared {
                Ok(prepared)=>prepared,
                Err(_)=>Err(CommandError::new(crate::domain::ErrorCode::UpstreamTimeout,"准备上游请求超时")),
            },
        };
        let upstream = match prepared {
            Ok(upstream) => upstream,
            Err(error) => {
                let code = error_code_name(&error);
                finish_previous_attempt(
                    log_queue.clone(),
                    request_id,
                    previous_attempt_id,
                    attempt_metadata(
                        attempt_number.max(1),
                        DispatchState::NotDispatched,
                        true,
                        started_at,
                        None,
                        Some(false),
                        Some(code),
                    ),
                )
                .await;
                return error_response(StatusCode::BAD_GATEWAY, code, "上游请求准备失败");
            }
        };
        if started_at.elapsed() >= logical_timeout || *shutdown.borrow() {
            let code = if *shutdown.borrow() {
                "cancelled"
            } else {
                "upstream_timeout"
            };
            finish_previous_attempt(
                log_queue.clone(),
                request_id,
                previous_attempt_id,
                attempt_metadata(
                    attempt_number.max(1),
                    DispatchState::NotDispatched,
                    true,
                    started_at,
                    None,
                    Some(false),
                    Some(code),
                ),
            )
            .await;
            return error_response(StatusCode::GATEWAY_TIMEOUT, code, "逻辑请求已结束");
        }
        attempt_number += 1;
        let attempt_id = uuid::Uuid::new_v4();
        let attempt_started_at = Instant::now();
        attempted_provider_id_list.push(provider.provider_id);
        let response = tokio::select! {
            _=shutdown.changed()=>{
                record_attempt(database.clone(),log_queue.clone(),attempt_id,request_id,tool_id.clone(),provider.provider_id,probe_guard,&model_id,None,attempt_started_at.elapsed().as_millis() as u64,None,None,Some("cancelled"),None,
                    Some(attempt_metadata(attempt_number,DispatchState::Dispatched,true,started_at,None,None,Some("cancelled")))).await;
                return error_response(StatusCode::SERVICE_UNAVAILABLE,"cancelled","路由正在停止，请求已取消");
            },
            response=tokio::time::timeout(
                Duration::from_secs(u64::from(config.first_byte_timeout_seconds)).min(logical_timeout.saturating_sub(started_at.elapsed())),
                upstream.timeout(logical_timeout.saturating_sub(started_at.elapsed())).send(),
            )=>response,
        };
        match response {
            Ok(Ok(response))
                if retryable_http_status(response.status())
                    && replay_safe(&replay_policy, &idempotency_header)
                    && config.failover_enabled
                    && provider.is_failover_member
                    && attempt_number < config.max_attempts =>
            {
                let status_code = response.status().as_u16();
                let retry_after = retry_after_delay(response.headers());
                let next = select_attempt_provider(
                    database.clone(),
                    tool_id.clone(),
                    model_id.clone(),
                    attempted_provider_id_list.clone(),
                    log_queue.clone(),
                )
                .await
                .ok();
                let has_next = next.is_some();
                let recorded = record_attempt(
                    database.clone(),
                    log_queue.clone(),
                    attempt_id,
                    request_id,
                    tool_id.clone(),
                    provider.provider_id,
                    probe_guard,
                    &model_id,
                    Some(status_code),
                    attempt_started_at.elapsed().as_millis() as u64,
                    Some(attempt_started_at.elapsed().as_millis() as u64),
                    Some(false),
                    Some("upstream_rejected"),
                    None,
                    Some(attempt_metadata(
                        attempt_number,
                        DispatchState::Responded,
                        !has_next,
                        started_at,
                        Some(started_at.elapsed().as_millis() as u64),
                        Some(false),
                        Some("upstream_rejected"),
                    )),
                )
                .await;
                let Some((next_provider, next_guard)) = next.filter(|_| recorded) else {
                    return error_response(
                        if status_code < 500 {
                            StatusCode::from_u16(status_code).unwrap_or(StatusCode::BAD_GATEWAY)
                        } else {
                            StatusCode::BAD_GATEWAY
                        },
                        "upstream_rejected",
                        "上游 Provider 拒绝请求",
                    );
                };
                previous_attempt_id = Some(attempt_id);
                let base_delay = if attempt_number == 1 {
                    Duration::from_millis(100)
                } else {
                    Duration::from_millis(500)
                };
                let jitter_percent = rand::Rng::gen_range(&mut rand::thread_rng(), 80_u64..=120);
                let jittered = base_delay.mul_f64(jitter_percent as f64 / 100.0);
                let delay = retry_after.map_or(jittered, |value| value.max(jittered));
                let remaining = logical_timeout.saturating_sub(started_at.elapsed());
                let wait_error = tokio::select! {
                    _=shutdown.changed()=>Some("cancelled"),
                    result=tokio::time::timeout(remaining,tokio::time::sleep(delay))=>result.err().map(|_|"upstream_timeout"),
                };
                if let Some(code) = wait_error {
                    finish_previous_attempt(
                        log_queue.clone(),
                        request_id,
                        previous_attempt_id,
                        attempt_metadata(
                            attempt_number,
                            DispatchState::Responded,
                            true,
                            started_at,
                            None,
                            Some(false),
                            Some(code),
                        ),
                    )
                    .await;
                    return error_response(
                        if code == "cancelled" {
                            StatusCode::SERVICE_UNAVAILABLE
                        } else {
                            StatusCode::GATEWAY_TIMEOUT
                        },
                        code,
                        "故障转移等待已结束",
                    );
                }
                provider = next_provider;
                probe_guard = next_guard;
            }
            Ok(Ok(response)) => break (response, attempt_id, attempt_started_at),
            error => {
                let not_dispatched = matches!(&error,Ok(Err(error)) if error.is_connect());
                let (code, status) = if not_dispatched {
                    ("upstream_unavailable", StatusCode::SERVICE_UNAVAILABLE)
                } else if matches!(&error, Err(_))
                    || matches!(&error,Ok(Err(error)) if error.is_timeout())
                {
                    ("upstream_result_unknown", StatusCode::GATEWAY_TIMEOUT)
                } else {
                    ("upstream_result_unknown", StatusCode::BAD_GATEWAY)
                };
                let attempt_latency_ms = attempt_started_at.elapsed().as_millis() as u64;
                let next = if not_dispatched
                    && replay_policy != "never"
                    && config.failover_enabled
                    && provider.is_failover_member
                    && attempt_number < config.max_attempts
                {
                    select_attempt_provider(
                        database.clone(),
                        tool_id.clone(),
                        model_id.clone(),
                        attempted_provider_id_list.clone(),
                        log_queue.clone(),
                    )
                    .await
                    .ok()
                } else {
                    None
                };
                let has_next = next.is_some();
                let recorded = record_attempt(
                    database.clone(),
                    log_queue.clone(),
                    attempt_id,
                    request_id,
                    tool_id.clone(),
                    provider.provider_id,
                    probe_guard,
                    &model_id,
                    None,
                    attempt_latency_ms,
                    None,
                    not_dispatched.then_some(false),
                    Some(code),
                    None,
                    Some(attempt_metadata(
                        attempt_number,
                        if not_dispatched {
                            DispatchState::NotDispatched
                        } else {
                            DispatchState::Dispatched
                        },
                        !has_next,
                        started_at,
                        None,
                        not_dispatched.then_some(false),
                        Some(code),
                    )),
                )
                .await;
                let Some((next_provider, next_guard)) = next.filter(|_| recorded) else {
                    return error_response(status, code, "上游 Provider 请求失败");
                };
                previous_attempt_id = Some(attempt_id);
                // 建立连接前失败才进入此处；等待可取消，且不重用已尝试的 Provider。
                let base_delay_ms = if attempt_number == 1 { 100 } else { 500 };
                let jitter_percent = rand::Rng::gen_range(&mut rand::thread_rng(), 80_u64..=120);
                let delay = Duration::from_millis(base_delay_ms * jitter_percent / 100);
                let remaining = logical_timeout.saturating_sub(started_at.elapsed());
                let wait_error = tokio::select! {
                    _=shutdown.changed()=>Some("cancelled"),
                    result=tokio::time::timeout(remaining,tokio::time::sleep(delay))=>result.err().map(|_|"upstream_timeout"),
                };
                if let Some(code) = wait_error {
                    finish_previous_attempt(
                        log_queue.clone(),
                        request_id,
                        previous_attempt_id,
                        attempt_metadata(
                            attempt_number,
                            DispatchState::NotDispatched,
                            true,
                            started_at,
                            None,
                            Some(false),
                            Some(code),
                        ),
                    )
                    .await;
                    return error_response(
                        if code == "cancelled" {
                            StatusCode::SERVICE_UNAVAILABLE
                        } else {
                            StatusCode::GATEWAY_TIMEOUT
                        },
                        code,
                        "故障转移等待已结束",
                    );
                }
                provider = next_provider;
                probe_guard = next_guard;
            }
        }
    };
    let status = response.status();
    let status_code = status.as_u16();
    let first_byte_ms = attempt_started_at.elapsed().as_millis() as u64;
    let request_first_byte_ms = started_at.elapsed().as_millis() as u64;
    if !status.is_success() {
        record_attempt(
            database.clone(),
            log_queue.clone(),
            attempt_id,
            request_id,
            tool_id.clone(),
            provider.provider_id,
            probe_guard,
            &model_id,
            Some(status_code),
            attempt_started_at.elapsed().as_millis() as u64,
            Some(first_byte_ms),
            Some(false),
            Some("upstream_rejected"),
            None,
            Some(attempt_metadata(
                attempt_number,
                DispatchState::Responded,
                true,
                started_at,
                Some(request_first_byte_ms),
                Some(false),
                Some("upstream_rejected"),
            )),
        )
        .await;
        return error_response(
            if status.is_client_error() {
                status
            } else {
                StatusCode::BAD_GATEWAY
            },
            "upstream_rejected",
            "上游 Provider 拒绝请求",
        );
    }
    let content_type = response.headers().get(header::CONTENT_TYPE).cloned();
    if !is_stream {
        let (mut output_sender, output_receiver) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            // 客户端断开后仍完成取消记账；停服排空必须等待此生产者。
            let _log_producer = log_producer;
            let output = async {
                let content_type_is_json = response
                    .headers()
                    .get(header::CONTENT_TYPE)
                    .and_then(|value| value.to_str().ok())
                    .and_then(|value| value.split(';').next())
                    .is_some_and(|value| value.trim().eq_ignore_ascii_case("application/json"));
                if !content_type_is_json {
                    record_attempt(
                        database,
                        log_queue,
                        attempt_id,
                        request_id,
                        tool_id,
                        provider.provider_id,
                        probe_guard,
                        &model_id,
                        Some(status_code),
                        attempt_started_at.elapsed().as_millis() as u64,
                        Some(first_byte_ms),
                        Some(false),
                        Some("unsupported_format"),
                        None,
                        Some(attempt_metadata(
                            attempt_number,
                            DispatchState::Responded,
                            true,
                            started_at,
                            Some(request_first_byte_ms),
                            Some(false),
                            Some("unsupported_format"),
                        )),
                    )
                    .await;
                    return error_response(
                        StatusCode::BAD_GATEWAY,
                        "unsupported_format",
                        "上游响应必须是 application/json",
                    );
                }
                let upstream_body = match async {
                    let mut byte_array = Vec::new();
                    let mut last_byte_at = Instant::now();
                    loop {
                        let remaining = logical_timeout.saturating_sub(started_at.elapsed());
                        let idle_remaining = Duration::from_secs(u64::from(config.idle_timeout_seconds))
                            .saturating_sub(last_byte_at.elapsed());
                        let chunk_timeout = remaining.min(idle_remaining);
                        if chunk_timeout.is_zero() {
                            return Err("upstream_result_unknown");
                        }
                        let chunk = tokio::select! {
                            biased;
                            _ = shutdown.changed() => return Err("cancelled"),
                            _ = output_sender.closed() => return Err("cancelled"),
                            read = tokio::time::timeout(chunk_timeout, response.chunk()) => read.map_err(|_|"upstream_result_unknown")?.map_err(|_|"upstream_result_unknown")?,
                        };
                        let Some(chunk) = chunk else {
                            break;
                        };
                        if byte_array.len().saturating_add(chunk.len()) > 10 * 1024 * 1024 {
                            return Err("body_too_large");
                        }
                        if !chunk.is_empty() {
                            last_byte_at = Instant::now();
                        }
                        byte_array.extend_from_slice(&chunk);
                    }
                    Ok(byte_array)
                }.await {
                        Ok(bytes) => bytes,
                        Err(code) => {
                            let is_success = (code == "body_too_large").then_some(false);
                            record_attempt(
                                database,
                                log_queue,
                                attempt_id,
                                request_id,
                                tool_id,
                                provider.provider_id,
                                probe_guard,
                                &model_id,
                                Some(status_code),
                                attempt_started_at.elapsed().as_millis() as u64,
                                Some(first_byte_ms),
                                is_success,
                                Some(code),
                                None,
                                Some(attempt_metadata(
                                    attempt_number,
                                    DispatchState::Responded,
                                    true,
                                    started_at,
                                    Some(request_first_byte_ms),
                                    is_success,
                                    Some(code),
                                )),
                            )
                            .await;
                            return error_response(
                                match code {
                                    "upstream_result_unknown" => StatusCode::GATEWAY_TIMEOUT,
                                    "cancelled" => StatusCode::SERVICE_UNAVAILABLE,
                                    _ => StatusCode::BAD_GATEWAY,
                                },
                                code,
                                "上游响应未完整读取",
                            );
                        }
                    };
                let upstream_value: serde_json::Value = match serde_json::from_slice(&upstream_body) {
                    Ok(value) => value,
                    Err(_) => {
                        record_attempt(
                            database,
                            log_queue,
                            attempt_id,
                            request_id,
                            tool_id,
                            provider.provider_id,
                            probe_guard,
                            &model_id,
                            Some(status_code),
                            attempt_started_at.elapsed().as_millis() as u64,
                            Some(first_byte_ms),
                            Some(false),
                            Some("parse_failed"),
                            None,
                            Some(attempt_metadata(
                                attempt_number,
                                DispatchState::Responded,
                                true,
                                started_at,
                                Some(request_first_byte_ms),
                                Some(false),
                                Some("parse_failed"),
                            )),
                        )
                        .await;
                        return error_response(
                            StatusCode::BAD_GATEWAY,
                            "parse_failed",
                            "上游响应不是有效 JSON",
                        );
                    }
                };
                let mut native_observer = ResponsesUsageObserver::default();
                let mut messages_observer = MessagesObserver::default();
                let mut observer = ChatUsageObserver::new(false);
                let mut bridge_measurement = None;
                let mut gemini_measurement = None;
                let mut gemini_bridge_measurement = None;
                let mut is_gemini_rejected = false;
                let is_native_gemini = incoming_protocol == Protocol::GeminiNative && provider.protocol == Protocol::GeminiNative;
                let is_native_chat = provider.protocol == Protocol::OpenaiChat;
                let is_native_responses = incoming_protocol == Protocol::OpenaiResponses && provider.protocol == Protocol::OpenaiResponses;
                let is_native_messages = is_messages_client && provider.protocol == Protocol::AnthropicMessages;
                let is_gemini_bridge = incoming_protocol == Protocol::GeminiNative && !is_native_gemini;
                let is_messages_upstream_bridge = provider.protocol == Protocol::AnthropicMessages
                    && matches!(incoming_protocol, Protocol::OpenaiChat | Protocol::OpenaiResponses);
                let is_responses_upstream_bridge = provider.protocol == Protocol::OpenaiResponses
                    && incoming_protocol == Protocol::OpenaiChat;
                let is_gemini_upstream_bridge = provider.protocol == Protocol::GeminiNative
                    && matches!(incoming_protocol, Protocol::OpenaiChat | Protocol::OpenaiResponses);
                let translated = match if is_native_gemini {
                    gemini_native::observe_json(&upstream_value).map(|observed| {
                        gemini_measurement = Some(observed.measurement);
                        is_gemini_rejected = observed.is_rejected;
                        upstream_value.clone()
                    })
                } else if is_gemini_bridge {
                    gemini_bridge::encode_json(&provider.protocol, &upstream_value).map(|(output, measurement)| {
                        gemini_bridge_measurement = Some(measurement);
                        output
                    })
                } else if is_native_messages {
                    messages_observer.observe_json(&upstream_value).map(|()| upstream_value.clone())
                } else if is_messages_client {
                    (|| {
                        let chat_value = match provider.protocol {
                            Protocol::OpenaiResponses | Protocol::GeminiNative => messages_bridge::decode_response(
                                &provider.protocol,
                                &upstream_value,
                                &model_id,
                            )?,
                            Protocol::OpenaiChat => upstream_value.clone(),
                            Protocol::AnthropicMessages => return Err("unsupported_format"),
                        };
                        let chat_body = serde_json::to_vec(&chat_value).map_err(|_| "parse_failed")?;
                        observer.feed(&chat_body)?;
                        observer.finish()?;
                        let measurement = if provider.protocol == Protocol::GeminiNative {
                            messages_bridge::gemini_measurement(&upstream_value, observer.measurement())?
                        } else {
                            observer.measurement()
                        };
                        let output = messages_bridge::encode_json(&chat_value, &measurement, request_id)?;
                        bridge_measurement = Some(measurement);
                        Ok(output)
                    })()
                } else if is_native_responses {
                    native_observer
                        .observe_json(&upstream_value)
                        .map(|()| upstream_value.clone())
                } else if is_gemini_upstream_bridge {
                    (|| {
                        let observed = gemini_native::observe_json(&upstream_value)?;
                        gemini_measurement = Some(observed.measurement);
                        if observed.is_rejected { return Err("upstream_rejected"); }
                        let mut chat = adapters::decode_response(&provider.protocol, &upstream_value, &model_id)
                            .map_err(|_| "unsupported_format")?;
                        chat["usage"] = gemini_native::chat_usage(upstream_value.get("usageMetadata"))?.unwrap_or(serde_json::Value::Null);
                        let body = serde_json::to_vec(&chat).map_err(|_| "parse_failed")?;
                        observer.feed(&body)?;
                        observer.finish()?;
                        if incoming_protocol == Protocol::OpenaiResponses {
                            ResponsesEncoder::new(request_id, response_created_at).encode_json(&chat)
                        } else { Ok(chat) }
                    })()
                } else if is_responses_upstream_bridge {
                    (|| {
                        native_observer.observe_json_for_conversion(&upstream_value)?;
                        let chat = adapters::decode_response(&provider.protocol, &upstream_value, &model_id)
                            .map_err(|_| "unsupported_format")?;
                        let body = serde_json::to_vec(&chat).map_err(|_| "parse_failed")?;
                        observer.feed(&body)?;
                        observer.finish()?;
                        Ok(chat)
                    })()
                } else if is_messages_upstream_bridge {
                    (|| {
                        messages_observer.observe_json(&upstream_value)?;
                        let mut chat = adapters::decode_response(&provider.protocol, &upstream_value, &model_id)
                            .map_err(|_| "unsupported_format")?;
                        chat["usage"] = adapters::messages_chat_usage(&messages_observer.measurement().usage)?;
                        let chat_body = serde_json::to_vec(&chat).map_err(|_| "parse_failed")?;
                        observer.feed(&chat_body)?;
                        observer.finish()?;
                        if incoming_protocol == Protocol::OpenaiResponses {
                            ResponsesEncoder::new(request_id, response_created_at).encode_json(&chat)
                        } else {
                            Ok(chat)
                        }
                    })()
                } else if incoming_protocol == Protocol::OpenaiResponses {
                    (|| {
                        let chat = adapters::decode_response(&provider.protocol, &upstream_value, &model_id).map_err(|_| "unsupported_format")?;
                        let chat_body = serde_json::to_vec(&chat).map_err(|_| "parse_failed")?;
                        observer.feed(&chat_body)?;
                        observer.finish()?;
                        ResponsesEncoder::new(request_id, response_created_at).encode_json(&chat)
                    })()
                } else if is_native_chat {
                    observer
                        .feed(&upstream_body)
                        .and_then(|_| observer.finish())
                        .map(|()| upstream_value)
                } else {
                    adapters::decode_response(&provider.protocol, &upstream_value, &model_id)
                        .map_err(|_| "unsupported_format")
                } {
                    Ok(value) => value,
                    Err(code) => {
                        record_attempt(
                            database,
                            log_queue,
                            attempt_id,
                            request_id,
                            tool_id,
                            provider.provider_id,
                            probe_guard,
                            &model_id,
                            Some(status_code),
                            attempt_started_at.elapsed().as_millis() as u64,
                            Some(first_byte_ms),
                            Some(false),
                            Some(code),
                            ((is_native_responses || is_responses_upstream_bridge) && code == "upstream_rejected")
                                .then(|| {
                                    (
                                        config.pricing_model_source.clone(),
                                        native_observer.measurement(),
                                    )
                                }),
                            Some(attempt_metadata(
                                attempt_number,
                                DispatchState::Responded,
                                true,
                                started_at,
                                Some(request_first_byte_ms),
                                Some(false),
                                Some(code),
                            )),
                        )
                        .await;
                        return error_response(
                            StatusCode::BAD_GATEWAY,
                            code,
                            "上游响应未通过协议或终态校验",
                        );
                    }
                };
                let output_body = if is_native_gemini || is_native_messages || (is_native_chat && incoming_protocol == Protocol::OpenaiChat) {
                    upstream_body
                } else {
                    match serde_json::to_vec(&translated) {
                        Ok(body) => body,
                        Err(_) => {
                            return error_response(
                                StatusCode::INTERNAL_SERVER_ERROR,
                                "internal_error",
                                "响应编码失败",
                            );
                        }
                    }
                };
                let measurement = if let Some(measurement) = gemini_measurement {
                    measurement
                } else if let Some(measurement) = gemini_bridge_measurement {
                    measurement
                } else if is_native_messages || is_messages_upstream_bridge {
                    messages_observer.measurement()
                } else if is_native_responses || is_responses_upstream_bridge {
                    native_observer.measurement()
                } else if is_native_chat || incoming_protocol == Protocol::OpenaiResponses {
                    observer.measurement()
                } else if is_messages_client {
                    bridge_measurement.unwrap_or_else(|| observer.measurement())
                } else if observer.feed(&output_body).is_ok() && observer.finish().is_ok() {
                    observer.measurement()
                } else {
                    crate::domain::billing::ResponseMeasurement {
                        unsupported_pricing: true,
                        ..Default::default()
                    }
                };
                record_attempt(
                    database,
                    log_queue,
                    attempt_id,
                    request_id,
                    tool_id,
                    provider.provider_id,
                    probe_guard,
                    &model_id,
                    Some(status_code),
                    attempt_started_at.elapsed().as_millis() as u64,
                    Some(first_byte_ms),
                    Some(!is_gemini_rejected),
                    is_gemini_rejected.then_some("upstream_rejected"),
                    Some((config.pricing_model_source, measurement)),
                    Some(attempt_metadata(
                        attempt_number,
                        DispatchState::Responded,
                        true,
                        started_at,
                        Some(request_first_byte_ms),
                        Some(!is_gemini_rejected),
                        is_gemini_rejected.then_some("upstream_rejected"),
                    )),
                )
                .await;
                let mut output = Response::new(Body::from(output_body));
                *output.status_mut() = StatusCode::OK;
                output.headers_mut().insert(
                    header::CONTENT_TYPE,
                    axum::http::HeaderValue::from_static("application/json"),
                );
                output
            }.await;
            let _ = output_sender.send(output);
        });
        return output_receiver.await.unwrap_or_else(|_| {
            error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "响应处理任务未完成",
            )
        });
    }
    let expected_type = if is_stream {
        "text/event-stream"
    } else {
        "application/json"
    };
    if content_type
        .as_ref()
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_none_or(|value| !value.trim().eq_ignore_ascii_case(expected_type))
    {
        record_attempt(
            database,
            log_queue,
            attempt_id,
            request_id,
            tool_id,
            provider.provider_id,
            probe_guard,
            &model_id,
            Some(status_code),
            attempt_started_at.elapsed().as_millis() as u64,
            Some(first_byte_ms),
            Some(false),
            Some("unsupported_format"),
            None,
            Some(attempt_metadata(
                attempt_number,
                DispatchState::Responded,
                true,
                started_at,
                Some(request_first_byte_ms),
                Some(false),
                Some("unsupported_format"),
            )),
        )
        .await;
        return error_response(
            StatusCode::BAD_GATEWAY,
            "unsupported_format",
            "上游响应类型与请求协议不一致",
        );
    }
    let stream_protocol = provider.protocol.clone();
    let (sender, receiver) = tokio::sync::mpsc::channel(8);
    tokio::spawn(async move {
        // HTTP 连接结束后本任务仍可能准备日志，排空必须等待生产者的完整生命周期。
        let _log_producer = log_producer;
        let mut response = response;
        let is_responses_client = incoming_protocol == Protocol::OpenaiResponses;
        let is_native_responses =
            is_responses_client && stream_protocol == Protocol::OpenaiResponses;
        let is_messages_upstream_bridge = stream_protocol == Protocol::AnthropicMessages
            && matches!(
                incoming_protocol,
                Protocol::OpenaiChat | Protocol::OpenaiResponses
            );
        let mut has_messages_bridge_eof = false;
        let is_responses_upstream_bridge = stream_protocol == Protocol::OpenaiResponses
            && incoming_protocol == Protocol::OpenaiChat;
        let mut has_responses_bridge_eof = false;
        let is_gemini_upstream_bridge = stream_protocol == Protocol::GeminiNative
            && matches!(
                incoming_protocol,
                Protocol::OpenaiChat | Protocol::OpenaiResponses
            );
        let mut responses_encoder = (is_responses_client && !is_native_responses)
            .then(|| ResponsesEncoder::new(request_id, response_created_at));
        let mut native_observer = ResponsesUsageObserver::default();
        let mut messages_observer = MessagesObserver::default();
        let mut gemini_observer = gemini_native::GeminiObserver::default();
        let mut gemini_chat_encoder = (is_gemini_client && stream_protocol == Protocol::OpenaiChat)
            .then(gemini_bridge::GeminiChatEncoder::default);
        let mut gemini_responses_encoder = (is_gemini_client
            && stream_protocol == Protocol::OpenaiResponses)
            .then(gemini_bridge::GeminiResponsesEncoder::default);
        let mut gemini_messages_encoder = (is_gemini_client
            && stream_protocol == Protocol::AnthropicMessages)
            .then(gemini_bridge::GeminiMessagesEncoder::default);
        let mut protocol_adapter = (!is_native_responses
            && !is_messages_client
            && !is_gemini_client
            && !matches!(&stream_protocol, Protocol::OpenaiChat))
        .then(|| adapters::ProtocolStreamAdapter::new(stream_protocol.clone(), model_id.clone()));
        let mut observer = ChatUsageObserver::new(is_stream);
        let mut last_event_at = Instant::now();
        let mut error_code = 'read: loop {
            let remaining = Duration::from_secs(u64::from(config.logical_timeout_seconds))
                .saturating_sub(started_at.elapsed());
            let idle_remaining = Duration::from_secs(u64::from(config.idle_timeout_seconds))
                .saturating_sub(last_event_at.elapsed());
            let chunk_timeout = remaining.min(idle_remaining);
            if chunk_timeout.is_zero() {
                break 'read Some("upstream_result_unknown");
            }
            let chunk = tokio::select! {
                _ = shutdown.changed() => {
                    break 'read Some("cancelled");
                },
                _ = sender.closed() => break 'read Some("cancelled"),
                chunk = tokio::time::timeout(chunk_timeout, response.chunk()) => match chunk {
                    Ok(chunk) => chunk,
                    Err(_) => {
                        break 'read Some("upstream_result_unknown");
                    }
                },
            };
            match chunk {
                Ok(Some(chunk)) => {
                    let output_list = if is_messages_client {
                        messages_observer.feed(&chunk)
                    } else if let Some(encoder) = gemini_chat_encoder.as_mut() {
                        match encoder.feed(&chunk) {
                            Ok((has_event, frame_list)) => {
                                if has_event {
                                    last_event_at = Instant::now();
                                }
                                Ok(frame_list)
                            }
                            Err(code) => Err(code),
                        }
                    } else if let Some(encoder) = gemini_responses_encoder.as_mut() {
                        match encoder.feed(&chunk) {
                            Ok((has_event, frame_list)) => {
                                if has_event {
                                    last_event_at = Instant::now();
                                }
                                Ok(frame_list)
                            }
                            Err(code) => Err(code),
                        }
                    } else if let Some(encoder) = gemini_messages_encoder.as_mut() {
                        match encoder.feed(&chunk) {
                            Ok((has_event, frame_list)) => {
                                if has_event {
                                    last_event_at = Instant::now();
                                }
                                Ok(frame_list)
                            }
                            Err(code) => Err(code),
                        }
                    } else if is_gemini_client {
                        let had_terminal = gemini_observer.has_pending_terminal();
                        let frame_list = gemini_observer.feed(&chunk);
                        // 终态帧延后发布，但本身是有效事件；只在首次观察时刷新期限。
                        if !had_terminal && gemini_observer.has_pending_terminal() {
                            last_event_at = Instant::now();
                        }
                        frame_list
                    } else if is_native_responses {
                        native_observer.feed(&chunk)
                    } else if is_responses_upstream_bridge {
                        (|| {
                            let frame_list = native_observer.feed_for_chat_conversion(&chunk)?;
                            let adapter = protocol_adapter.as_mut().ok_or("parse_failed")?;
                            let mut translated_list = Vec::new();
                            for frame in frame_list {
                                translated_list.extend(adapter.feed(&frame)?);
                            }
                            Ok(translated_list)
                        })()
                    } else if is_gemini_upstream_bridge {
                        (|| {
                            let frame_list = gemini_observer.feed_for_conversion(&chunk)?;
                            let adapter = protocol_adapter.as_mut().ok_or("parse_failed")?;
                            let mut translated_list = Vec::new();
                            for frame in frame_list {
                                translated_list.extend(adapter.feed(&frame)?);
                            }
                            Ok(translated_list)
                        })()
                    } else if is_messages_upstream_bridge {
                        (|| {
                            let native_frame_list =
                                messages_observer.feed_for_conversion(&chunk)?;
                            let adapter = protocol_adapter.as_mut().ok_or("parse_failed")?;
                            adapter.set_messages_usage(&messages_observer.measurement().usage)?;
                            let mut translated_frame_list = Vec::new();
                            for frame in native_frame_list {
                                translated_frame_list.extend(adapter.feed(&frame)?);
                            }
                            Ok(translated_frame_list)
                        })()
                    } else {
                        match protocol_adapter.as_mut() {
                            Some(adapter) => adapter.feed(&chunk),
                            None => Ok(vec![chunk.to_vec()]),
                        }
                    };
                    let output_list = match output_list {
                        Ok(output_list) => output_list,
                        Err(code) => break 'read Some(code),
                    };
                    for output in output_list {
                        let (has_event, client_output_list) = match if is_native_responses
                            || is_messages_client
                            || is_gemini_client
                        {
                            Ok((true, vec![output]))
                        } else if is_stream {
                            observer.feed_for_client(
                                &output,
                                include_stream_usage || is_responses_client,
                            )
                        } else {
                            observer
                                .feed(&output)
                                .map(|has_event| (has_event, vec![output]))
                        } {
                            Ok(events) => events,
                            Err(code) => break 'read Some(code),
                        };
                        if has_event {
                            last_event_at = Instant::now();
                        }
                        let client_output_list = if let Some(encoder) = responses_encoder.as_mut() {
                            let mut encoded_list = Vec::new();
                            for frame in client_output_list {
                                match encoder.feed_frame(&frame) {
                                    Ok(frame_list) => encoded_list.extend(frame_list),
                                    Err(code) => break 'read Some(code),
                                }
                            }
                            encoded_list
                        } else {
                            client_output_list
                        };
                        for output in client_output_list {
                            let remaining =
                                Duration::from_secs(u64::from(config.logical_timeout_seconds))
                                    .saturating_sub(started_at.elapsed());
                            if remaining.is_zero() {
                                break 'read Some("upstream_result_unknown");
                            }
                            tokio::select! {
                                _ = shutdown.changed() => break 'read Some("cancelled"),
                                result = tokio::time::timeout(remaining, sender.send(Ok::<_, std::io::Error>(axum::body::Bytes::from(output)))) => {
                                    match result {
                                        Ok(Ok(())) => {},
                                        Ok(Err(_)) => break 'read Some("cancelled"),
                                        Err(_) => break 'read Some("upstream_result_unknown"),
                                    }
                                }
                            }
                        }
                    }
                }
                Ok(None) => {
                    if is_gemini_upstream_bridge {
                        if let Err(code) = gemini_observer.finish() {
                            break 'read Some(code);
                        }
                    }
                    if is_responses_upstream_bridge {
                        if let Err(code) = native_observer.finish() {
                            break 'read Some(code);
                        }
                    }
                    if is_messages_upstream_bridge {
                        if let Err(code) = messages_observer.finish() {
                            break 'read Some(code);
                        }
                    }
                    if let Some(adapter) = protocol_adapter.as_mut() {
                        if let Err(code) = adapter.finish() {
                            break 'read Some(code);
                        }
                    }
                    let completion_error = if is_messages_client || is_gemini_client {
                        // 终态帧仍留在观察器中，只在所有读取和组帧校验完成后发布。
                        None
                    } else if is_native_responses {
                        native_observer.finish().err()
                    } else {
                        observer.finish().err()
                    };
                    has_messages_bridge_eof =
                        is_messages_upstream_bridge && completion_error.is_none();
                    has_responses_bridge_eof =
                        is_responses_upstream_bridge && completion_error.is_none();
                    break 'read completion_error;
                }
                Err(_) => {
                    break 'read Some("upstream_result_unknown");
                }
            }
        };
        if error_code.is_none() && is_stream && !is_native_responses {
            // 上游EOF及协议校验通过后才发布成功标记；内部用量已在过滤前观察。
            let final_list = if is_messages_client {
                messages_observer.finish()
            } else if let Some(encoder) = gemini_chat_encoder.as_mut() {
                encoder.finish()
            } else if let Some(encoder) = gemini_responses_encoder.as_mut() {
                encoder.finish()
            } else if let Some(encoder) = gemini_messages_encoder.as_mut() {
                encoder.finish()
            } else if is_gemini_client {
                gemini_observer.finish()
            } else {
                match responses_encoder.as_mut() {
                    Some(encoder) => encoder.finish(),
                    None => Ok(vec![b"data: [DONE]\n\n".to_vec()]),
                }
            };
            match final_list {
                Err(code) => error_code = Some(code),
                Ok(frame_list) => {
                    for frame in frame_list {
                        error_code = tokio::select! {
                            _ = shutdown.changed() => Some("cancelled"),
                            sent = tokio::time::timeout(Duration::from_secs(u64::from(config.logical_timeout_seconds)).saturating_sub(started_at.elapsed()).min(Duration::from_secs(1)), sender.send(Ok(axum::body::Bytes::from(frame)))) => match sent {
                                Ok(Ok(())) => None,
                                Ok(Err(_)) => Some("cancelled"),
                                Err(_) => Some("upstream_result_unknown"),
                            },
                        };
                        if error_code.is_some() {
                            break;
                        }
                    }
                }
            }
        }
        if let Some(code) = error_code {
            if is_messages_client {
                let event = format!(
                    "event: error\ndata: {}\n\n",
                    json!({"type":"error","error":{"type":"agent_dock_error","code":code,"message":"路由响应未完整完成"},"request_id":request_id})
                );
                let _ = tokio::time::timeout(
                    Duration::from_secs(1),
                    sender.send(Ok(axum::body::Bytes::from(event))),
                )
                .await;
            } else if is_responses_client {
                let event = format!(
                    "event: error\ndata: {}\n\n",
                    json!({"type":"error","code":code,"message":"路由响应未完整完成","param":null,"request_id":request_id,"sequence_number":responses_encoder.as_ref().map_or_else(|| native_observer.next_sequence(), ResponsesEncoder::next_sequence)})
                );
                let _ = tokio::time::timeout(
                    Duration::from_secs(1),
                    sender.send(Ok(axum::body::Bytes::from(event))),
                )
                .await;
            } else if is_stream {
                let event = format!(
                    "data: {}\n\n",
                    json!({"error":{"type":"agent_dock_error","code":code,"message":"路由响应未完整完成","param":null},"request_id":request_id})
                );
                let _ = tokio::time::timeout(
                    Duration::from_secs(1),
                    sender.send(Ok(axum::body::Bytes::from(event))),
                )
                .await;
            } else {
                let _ = tokio::time::timeout(
                    Duration::from_secs(1),
                    sender.send(Err(std::io::Error::other("上游响应未完整完成"))),
                )
                .await;
            }
        }
        let mut measurement = if is_messages_client || is_messages_upstream_bridge {
            let mut measurement = messages_observer.measurement();
            // message_stop 之后仍可能收到坏尾或中断，跨协议完整输出须等真实 EOF。
            if is_messages_upstream_bridge && !has_messages_bridge_eof {
                measurement.usage.output_tokens = None;
            }
            measurement
        } else if let Some(encoder) = gemini_chat_encoder.as_ref() {
            encoder.measurement()
        } else if let Some(encoder) = gemini_responses_encoder.as_ref() {
            encoder.measurement()
        } else if let Some(encoder) = gemini_messages_encoder.as_ref() {
            encoder.measurement()
        } else if is_gemini_client || is_gemini_upstream_bridge {
            gemini_observer.measurement()
        } else if is_native_responses || is_responses_upstream_bridge {
            let mut measurement = native_observer.measurement();
            // 终态事件之后仍可能有坏尾或连接中断，转换不能提前确认完整输出。
            if is_responses_upstream_bridge && !has_responses_bridge_eof {
                measurement.usage.output_tokens = None;
            }
            measurement
        } else {
            observer.measurement()
        };
        if matches!(
            error_code,
            Some("parse_failed" | "body_too_large" | "unsupported_format")
        ) {
            measurement.usage = Default::default();
            measurement.unsupported_pricing = true;
        }
        // 原生安全终态仍发布原帧，但与 JSON 路径一样在日志记作拒绝。
        if error_code.is_none() && is_gemini_client && gemini_observer.is_rejected() {
            error_code = Some("upstream_rejected");
        }
        let is_success = match error_code {
            None => Some(true),
            Some("upstream_result_unknown" | "cancelled") => None,
            _ => Some(false),
        };
        record_attempt(
            database,
            log_queue,
            attempt_id,
            request_id,
            tool_id,
            provider.provider_id,
            probe_guard,
            &model_id,
            Some(status_code),
            attempt_started_at.elapsed().as_millis() as u64,
            Some(first_byte_ms),
            is_success,
            error_code,
            Some((config.pricing_model_source, measurement)),
            Some(attempt_metadata(
                attempt_number,
                DispatchState::Responded,
                true,
                started_at,
                Some(request_first_byte_ms),
                is_success,
                error_code,
            )),
        )
        .await;
    });
    let stream = futures_util::stream::unfold(receiver, |mut receiver| async move {
        receiver.recv().await.map(|chunk| (chunk, receiver))
    });
    let mut output = Response::new(Body::from_stream(stream));
    *output.status_mut() = StatusCode::from_u16(status_code).unwrap_or(StatusCode::BAD_GATEWAY);
    if let Some(content_type) = content_type {
        output
            .headers_mut()
            .insert(header::CONTENT_TYPE, content_type);
    }
    output
}

pub(crate) async fn select_attempt_provider(
    database: Arc<Database>,
    tool_id: ToolId,
    model_id: String,
    excluded_provider_id_list: Vec<uuid::Uuid>,
    write_failures: RoutingLogQueue,
) -> Result<(RouteProvider, CircuitProbeGuard), CommandError> {
    tokio::task::spawn_blocking(move || {
        let provider =
            database.select_route_provider(&tool_id, &model_id, &excluded_provider_id_list)?;
        // 在阻塞任务内建立守卫，调用方取消等待同样会释放已租用的探测。
        let guard = CircuitProbeGuard {
            database,
            tool_id,
            provider_id: provider.provider_id,
            permit: provider.circuit_permit.clone(),
            write_failures: write_failures.failure_counter(),
        };
        Ok((provider, guard))
    })
    .await
    .map_err(|_| CommandError::internal("路由候选选择任务中断"))?
}

async fn prepare_provider_upstream(
    database: Arc<Database>,
    provider: &RouteProvider,
    credential_store: Arc<dyn CredentialStore>,
    payload: serde_json::Value,
    is_stream: bool,
    replay_policy: &str,
    idempotency_header: &str,
    request_id: uuid::Uuid,
    incoming_protocol: &Protocol,
) -> Result<reqwest::RequestBuilder, CommandError> {
    let mut payload = payload;
    if let Some(object) = payload.as_object_mut() {
        object.insert(
            "model".into(),
            serde_json::Value::String(provider.model_id.clone()),
        );
    }
    let upstream_payload = if *incoming_protocol == Protocol::GeminiNative {
        if provider.protocol == Protocol::GeminiNative {
            if !gemini_native::is_model_segment(&provider.model_id) {
                return Err(CommandError::invalid("Gemini Provider模型必须是合法路径段"));
            }
            let mut native_payload = payload.clone();
            if let Some(field_map) = native_payload.as_object_mut() {
                field_map.remove("model");
            }
            native_payload
        } else {
            gemini_bridge::decode_request(&payload, &provider.protocol, is_stream).map_err(
                |code| {
                    let error_code = match code {
                        "invalid_input" => crate::domain::ErrorCode::InvalidInput,
                        "body_too_large" => crate::domain::ErrorCode::BodyTooLarge,
                        _ => crate::domain::ErrorCode::UnsupportedFormat,
                    };
                    CommandError::new(error_code, "Gemini请求不满足跨协议转换边界")
                },
            )?
        }
    } else if *incoming_protocol == Protocol::AnthropicMessages {
        if provider.protocol == Protocol::AnthropicMessages {
            payload.clone()
        } else {
            messages_bridge::decode_request(&payload, &provider.protocol).map_err(|code| {
                let error_code = match code {
                    "invalid_input" => crate::domain::ErrorCode::InvalidInput,
                    "body_too_large" => crate::domain::ErrorCode::BodyTooLarge,
                    _ => crate::domain::ErrorCode::UnsupportedFormat,
                };
                CommandError::new(error_code, "Messages请求不满足跨协议转换边界")
            })?
        }
    } else if *incoming_protocol == Protocol::OpenaiResponses
        && provider.protocol == Protocol::OpenaiResponses
    {
        payload.clone()
    } else {
        let converted;
        let request_payload = if *incoming_protocol == Protocol::OpenaiResponses {
            converted =
                responses_bridge::decode_request(&payload, &provider.protocol).map_err(|code| {
                    if code == "invalid_input" {
                        CommandError::invalid("Responses转换输入无效")
                    } else {
                        CommandError::new(
                            crate::domain::ErrorCode::UnsupportedFormat,
                            "Responses请求包含无法等价转换的语义",
                        )
                    }
                })?;
            &converted
        } else {
            &payload
        };
        adapters::encode_request(&provider.protocol, request_payload).map_err(|_| {
            CommandError::new(
                crate::domain::ErrorCode::UnsupportedVersion,
                "请求不满足 Provider 协议适配边界",
            )
        })?
    };
    let model_id = payload
        .get("model")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| CommandError::invalid("请求缺少模型标识"))?;
    let base_target = crate::domain::provider_network::parse_url(&provider.base_url)?;
    let settings_database = database.clone();
    let allow_local_provider = tokio::task::spawn_blocking(move || settings_database.settings())
        .await
        .map_err(|_| CommandError::internal("Provider 网络设置读取中断"))??
        .allow_local_provider;
    let client = super::provider_http::client_for(
        &base_target,
        &provider.category,
        allow_local_provider,
        Duration::from_secs(600),
    )
    .await?;
    let settings_database = database.clone();
    if tokio::task::spawn_blocking(move || settings_database.settings())
        .await
        .map_err(|_| CommandError::internal("Provider 网络设置读取中断"))??
        .allow_local_provider
        != allow_local_provider
    {
        return Err(CommandError::conflict(
            "Provider 网络许可在连接准备期间变化",
        ));
    }
    // 网络许可约束用户配置的基址；查询参数只由协议适配器生成，例如 Gemini 的 alt=sse。
    let target = super::provider_http::target_url(
        base_target,
        &adapters::upstream_path_for_stream(&provider.protocol, model_id, is_stream),
    );
    let mut upstream = client
        .post(target)
        .header(header::CONTENT_TYPE, "application/json")
        .body(
            serde_json::to_vec(&upstream_payload)
                .map_err(|_| CommandError::invalid("请求编码失败"))?,
        );
    if replay_policy == "idempotency_key" {
        if idempotency_header.is_empty() {
            return Err(CommandError::new(
                crate::domain::ErrorCode::UnsupportedVersion,
                "契约声明幂等重放但未提供幂等 Header",
            ));
        }
        let header_name = axum::http::HeaderName::from_bytes(idempotency_header.as_bytes())
            .map_err(|_| CommandError::invalid("幂等 Header 名无效"))?;
        let header_value = axum::http::HeaderValue::from_str(&request_id.to_string())
            .map_err(|_| CommandError::internal("幂等键编码失败"))?;
        upstream = upstream.header(header_name, header_value);
    }
    match provider.auth_type {
        AuthType::None => {}
        AuthType::ApiKey => {
            let reference = provider.credential_ref.clone().ok_or_else(|| {
                CommandError::new(
                    crate::domain::ErrorCode::KeychainUnavailable,
                    "Provider 缺少 API Key 引用",
                )
            })?;
            let secret = tokio::task::spawn_blocking(move || credential_store.get(&reference))
                .await
                .map_err(|_| {
                    CommandError::new(
                        crate::domain::ErrorCode::KeychainUnavailable,
                        "Provider 凭据读取任务中断",
                    )
                })??
                .ok_or_else(|| {
                    CommandError::new(
                        crate::domain::ErrorCode::KeychainUnavailable,
                        "Provider API Key 不可用",
                    )
                })?;
            let token = std::str::from_utf8(secret.bytes())
                .ok()
                .filter(|token| !token.is_empty() && token.len() <= 8192)
                .ok_or_else(|| {
                    CommandError::new(
                        crate::domain::ErrorCode::KeychainUnavailable,
                        "Provider 凭据格式无效",
                    )
                })?;
            let (header_name, header_value) = match provider.protocol {
                Protocol::AnthropicMessages => (
                    header::HeaderName::from_static("x-api-key"),
                    axum::http::HeaderValue::from_str(token),
                ),
                Protocol::GeminiNative => (
                    header::HeaderName::from_static("x-goog-api-key"),
                    axum::http::HeaderValue::from_str(token),
                ),
                _ => (
                    header::AUTHORIZATION,
                    axum::http::HeaderValue::from_str(&format!("Bearer {token}")),
                ),
            };
            let header_value = header_value.map_err(|_| {
                CommandError::new(
                    crate::domain::ErrorCode::KeychainUnavailable,
                    "Provider 凭据不能构成认证 Header",
                )
            })?;
            upstream = upstream.header(header_name, header_value);
        }
        _ => {
            return Err(CommandError::new(
                crate::domain::ErrorCode::UnsupportedVersion,
                "Provider 认证方式尚未接入路由",
            ));
        }
    }
    if matches!(provider.protocol, Protocol::AnthropicMessages) {
        upstream = upstream.header("anthropic-version", "2023-06-01");
    }
    // 密钥链读取可能阻塞；交付请求前复核许可，避免撤销期间继续发出认证请求。
    if tokio::task::spawn_blocking(move || database.settings())
        .await
        .map_err(|_| CommandError::internal("Provider 网络设置读取中断"))??
        .allow_local_provider
        != allow_local_provider
    {
        return Err(CommandError::conflict(
            "Provider 网络许可在凭据读取期间变化",
        ));
    }
    Ok(upstream)
}

fn attempt_metadata(
    attempt_number: u32,
    dispatch_state: DispatchState,
    is_final_attempt: bool,
    started_at: Instant,
    request_first_byte_ms: Option<u64>,
    is_success: Option<bool>,
    error_code: Option<&str>,
) -> RoutingAttemptMetadata {
    RoutingAttemptMetadata {
        attempt_number,
        dispatch_state,
        is_final_attempt,
        request_latency_ms: is_final_attempt.then(|| started_at.elapsed().as_millis() as u64),
        request_first_byte_ms: if is_final_attempt {
            request_first_byte_ms
        } else {
            None
        },
        request_outcome: is_final_attempt.then(|| {
            if error_code == Some("cancelled") {
                RequestOutcome::Cancelled
            } else {
                match is_success {
                    Some(true) => RequestOutcome::Success,
                    Some(false) => RequestOutcome::Failure,
                    None => RequestOutcome::Unknown,
                }
            }
        }),
        request_error_code: if is_final_attempt {
            error_code.map(str::to_owned)
        } else {
            None
        },
    }
}

fn retryable_http_status(status: StatusCode) -> bool {
    matches!(
        status,
        StatusCode::TOO_MANY_REQUESTS
            | StatusCode::INTERNAL_SERVER_ERROR
            | StatusCode::BAD_GATEWAY
            | StatusCode::SERVICE_UNAVAILABLE
            | StatusCode::GATEWAY_TIMEOUT
    )
}

fn replay_safe(replay_policy: &str, idempotency_header: &str) -> bool {
    replay_policy == "idempotent_only"
        || (replay_policy == "idempotency_key" && !idempotency_header.is_empty())
}

fn retry_after_delay(headers: &HeaderMap) -> Option<Duration> {
    let value = headers.get(header::RETRY_AFTER)?.to_str().ok()?;
    let seconds = value.parse::<u64>().ok()?.min(30);
    Some(Duration::from_secs(seconds))
}

async fn finish_previous_attempt(
    log_queue: RoutingLogQueue,
    request_id: uuid::Uuid,
    attempt_id: Option<uuid::Uuid>,
    metadata: RoutingAttemptMetadata,
) {
    let Some(attempt_id) = attempt_id else {
        return;
    };
    let ticket = log_queue.ticket();
    log_queue
        .write(
            RoutingLogEvent::Finalize {
                request_id,
                attempt_id,
                metadata,
            },
            ticket,
        )
        .await;
}

fn error_response_for_request(
    status: StatusCode,
    code: &str,
    message: &str,
    request_id: uuid::Uuid,
    is_messages_client: bool,
) -> Response {
    if is_messages_client {
        return (status, Json(json!({"type":"error","error":{"type":"agent_dock_error","code":code,"message":message},"request_id":request_id}))).into_response();
    }
    (
        status,
        Json(json!({"error":{"code":code,"message":message,"request_id":request_id}})),
    )
        .into_response()
}

fn error_code_name(error: &CommandError) -> &'static str {
    match &error.code {
        crate::domain::ErrorCode::RouteNotFound => "route_not_found",
        crate::domain::ErrorCode::KeychainUnavailable => "keychain_unavailable",
        crate::domain::ErrorCode::InvalidInput => "invalid_input",
        crate::domain::ErrorCode::BodyTooLarge => "body_too_large",
        crate::domain::ErrorCode::PermissionDenied => "permission_denied",
        crate::domain::ErrorCode::Conflict => "conflict",
        crate::domain::ErrorCode::PathConflict => "path_conflict",
        crate::domain::ErrorCode::UnsupportedVersion => "unsupported_version",
        crate::domain::ErrorCode::UnsupportedFormat => "unsupported_format",
        crate::domain::ErrorCode::Cancelled => "cancelled",
        crate::domain::ErrorCode::UpstreamTimeout => "upstream_timeout",
        _ => "upstream_unavailable",
    }
}

async fn record_attempt(
    database: Arc<Database>,
    log_queue: RoutingLogQueue,
    attempt_id: uuid::Uuid,
    request_id: uuid::Uuid,
    tool_id: ToolId,
    provider_id: uuid::Uuid,
    probe_guard: CircuitProbeGuard,
    model_id: &str,
    status_code: Option<u16>,
    latency_ms: u64,
    first_byte_ms: Option<u64>,
    is_success: Option<bool>,
    error_code: Option<&str>,
    measurement: Option<(
        crate::domain::routing::PricingModelSource,
        crate::domain::billing::ResponseMeasurement,
    )>,
    metadata: Option<RoutingAttemptMetadata>,
) -> bool {
    let circuit_permit = probe_guard.permit.clone();
    let mut ticket = log_queue.ticket();
    ticket.hold_probe(probe_guard);
    let created_at = match crate::domain::unix_millis() {
        Ok(now) => now,
        Err(_) => return false,
    };
    let model_id = model_id.to_owned();
    let pricing_model_id = model_id.clone();
    let billing = tokio::task::spawn_blocking(move || {
        measurement
            .map(|(source, measurement)| {
                super::usage_service::UsageService::price_attempt(
                    &database,
                    provider_id,
                    &pricing_model_id,
                    &source,
                    measurement,
                )
            })
            .transpose()
    })
    .await;
    let billing = match billing {
        Ok(Ok(billing)) => billing,
        _ => return false,
    };
    log_queue
        .write(
            RoutingLogEvent::Attempt(RoutingAttempt {
                attempt_id,
                request_id,
                tool_id,
                provider_id,
                requested_model: model_id,
                status_code,
                latency_ms,
                first_byte_ms,
                is_success,
                error_code: error_code.map(str::to_owned),
                billing,
                circuit_permit: Some(circuit_permit),
                metadata,
                created_at,
            }),
            ticket,
        )
        .await
}
