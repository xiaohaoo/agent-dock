use crate::{
    domain::{provider_probe::*, strict_json::StrictJSON, *},
    platform::credential::CredentialStore,
    repository::{Database, provider_probe_repository::ProviderProbeSnapshot},
    router::protocols::{
        adapters, openai_chat::ChatUsageObserver, openai_responses::ResponsesUsageObserver,
    },
};
use futures_util::StreamExt;
use serde_json::{Value, json};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

mod tool_roundtrip;
pub(crate) mod tool_stream;

pub struct ProviderProbeService;
impl ProviderProbeService {
    pub fn start(
        database: Arc<Database>,
        store: Arc<dyn CredentialStore>,
        request: ProviderProbeRequest,
    ) -> Result<OperationAccepted, CommandError> {
        if let Some(snapshot) = database.prepare_provider_probe(&request)? {
            let task_database = database.clone();
            let task_request = request.clone();
            // 登记和派发在同一阻塞任务完成；IPC等待方取消不能留下未派发的计费任务。
            tauri::async_runtime::spawn(async move {
                let _ = Self::run(task_database, store, task_request, snapshot).await;
            });
        }
        let status = serde_json::to_value(database.operation_status(request.operation_id)?.status)
            .map_err(|_| CommandError::internal("操作状态编码失败"))?;
        Ok(OperationAccepted {
            operation_id: request.operation_id,
            status: status
                .as_str()
                .ok_or_else(|| CommandError::internal("操作状态无效"))?
                .to_owned(),
        })
    }

    pub(crate) async fn run(
        database: Arc<Database>,
        store: Arc<dyn CredentialStore>,
        request: ProviderProbeRequest,
        snapshot: ProviderProbeSnapshot,
    ) -> Result<ProviderProbeOutcome, CommandError> {
        let started = Instant::now();
        let cancellation = async {
            loop {
                let database = database.clone();
                let id = request.operation_id;
                match tokio::task::spawn_blocking(move || database.provider_probe_is_cancelled(id))
                    .await
                {
                    Ok(Ok(false)) => {}
                    Ok(Ok(true)) => return ErrorCode::Cancelled,
                    Ok(Err(error)) => return error.code,
                    Err(_) => return ErrorCode::Internal,
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        };
        let result = tokio::select! {
            result=tokio::time::timeout(Duration::from_secs(request.timeout_seconds.into()),Self::check(&database,store,&request,&snapshot))=>match result {Ok(result)=>result.map_err(|error|error.code),Err(_)=>Err(ErrorCode::UpstreamTimeout)},
            code=cancellation=>Err(code),
        };
        let duration_ms = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
        tokio::task::spawn_blocking(move || {
            database.finish_provider_probe(
                &request,
                &snapshot.provider.protocol,
                result,
                Some(duration_ms),
                false,
            )
        })
        .await
        .map_err(|_| CommandError::internal("协议检查结果保存任务中断"))?
    }

    async fn check(
        database: &Arc<Database>,
        store: Arc<dyn CredentialStore>,
        request: &ProviderProbeRequest,
        snapshot: &ProviderProbeSnapshot,
    ) -> Result<(), CommandError> {
        let mut tool_message = None;
        let mut tool_result = String::new();
        for step in 0..request.profile.step_count() {
            let is_stream = step == 1 || step >= 4;
            if step == 4 {
                // 流式轮次独立验证调用，不继承上一轮已成功的工具上下文。
                tool_message = None;
                tool_result.clear();
            }
            Self::check_current(database, snapshot, request).await?;
            let base = crate::domain::provider_network::parse_url(&snapshot.provider.base_url)?;
            let client = super::provider_http::client_for(
                &base,
                &snapshot.provider.category,
                snapshot.allow_local_provider,
                Duration::from_secs(request.timeout_seconds.into()),
            )
            .await?;
            Self::check_current(database, snapshot, request).await?;
            let target = super::provider_http::target_url(
                base,
                &adapters::upstream_path_for_stream(
                    &snapshot.provider.protocol,
                    &request.model_id,
                    is_stream,
                ),
            );
            let mut source = if step < 2 {
                json!({"model":request.model_id,"messages":[{"role":"user","content":"Reply with OK."}],"max_tokens":128,"stream":is_stream})
            } else {
                tool_roundtrip::request(request, tool_message.as_ref(), &tool_result)?
            };
            source["stream"] = json!(is_stream);
            let mut payload = adapters::encode_request(&snapshot.provider.protocol, &source)
                .map_err(|_| {
                    CommandError::new(ErrorCode::UnsupportedFormat, "协议检查请求无法编码")
                })?;
            if snapshot.provider.protocol == Protocol::OpenaiChat {
                payload
                    .as_object_mut()
                    .ok_or_else(|| CommandError::internal("协议请求不是对象"))?
                    .remove("max_tokens");
                payload["max_completion_tokens"] = json!(128);
                payload["store"] = json!(false);
            }
            if snapshot.provider.protocol == Protocol::OpenaiResponses {
                payload["store"] = json!(false);
            }
            let mut outgoing = client.post(target).json(&payload);
            if snapshot.provider.auth_type == AuthType::ApiKey {
                let binding = snapshot
                    .binding_list
                    .iter()
                    .find(|binding| {
                        binding.kind == crate::domain::credential::CredentialKind::ApiKey
                            && binding.slot.is_empty()
                    })
                    .ok_or_else(|| {
                        CommandError::new(ErrorCode::KeychainUnavailable, "Provider缺少API Key引用")
                    })?;
                binding.validate(snapshot.provider.provider_id)?;
                let reference = binding.reference.clone();
                let store = store.clone();
                let secret = tokio::task::spawn_blocking(move || store.get(&reference))
                    .await
                    .map_err(|_| {
                        CommandError::new(ErrorCode::KeychainUnavailable, "凭据读取任务中断")
                    })??
                    .ok_or_else(|| {
                        CommandError::new(ErrorCode::KeychainUnavailable, "API Key不可用")
                    })?;
                let token = std::str::from_utf8(secret.bytes())
                    .ok()
                    .filter(|token| !token.is_empty() && token.len() <= 8192)
                    .ok_or_else(|| {
                        CommandError::new(ErrorCode::KeychainUnavailable, "API Key格式无效")
                    })?;
                let (name, value) = match snapshot.provider.protocol {
                    Protocol::AnthropicMessages => ("x-api-key", token.to_owned()),
                    Protocol::GeminiNative => ("x-goog-api-key", token.to_owned()),
                    _ => ("authorization", format!("Bearer {token}")),
                };
                let mut value = reqwest::header::HeaderValue::from_str(&value).map_err(|_| {
                    CommandError::new(ErrorCode::KeychainUnavailable, "API Key不能构成认证Header")
                })?;
                value.set_sensitive(true);
                outgoing = outgoing.header(name, value);
            }
            if snapshot.provider.protocol == Protocol::AnthropicMessages {
                outgoing = outgoing.header("anthropic-version", "2023-06-01");
            }
            Self::check_current(database, snapshot, request).await?;
            if database.provider_probe_is_cancelled(request.operation_id)? {
                return Err(CommandError::new(ErrorCode::Cancelled, "协议检查已取消"));
            }
            let response = outgoing.send().await.map_err(|error| {
                CommandError::new(
                    if error.is_timeout() {
                        ErrorCode::UpstreamTimeout
                    } else {
                        ErrorCode::UpstreamUnavailable
                    },
                    "协议检查请求失败",
                )
            })?;
            let status = response.status();
            database.provider_probe_progress(request.operation_id, step, status.as_u16())?;
            if !status.is_success() {
                return Err(CommandError::new(
                    ErrorCode::UpstreamUnavailable,
                    "上游拒绝协议检查",
                ));
            }
            let expected_type = if is_stream {
                "text/event-stream"
            } else {
                "application/json"
            };
            if !response
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.split(';').next())
                .is_some_and(|value| value.trim().eq_ignore_ascii_case(expected_type))
            {
                return Err(CommandError::new(
                    ErrorCode::UnsupportedFormat,
                    "上游响应内容类型不符合协议",
                ));
            }
            let mut byte_array = Vec::new();
            let mut stream = response.bytes_stream();
            while let Some(chunk) = stream.next().await {
                let chunk = chunk.map_err(|_| {
                    CommandError::new(ErrorCode::UpstreamUnavailable, "上游响应读取失败")
                })?;
                if byte_array.len().saturating_add(chunk.len()) > 1024 * 1024 {
                    return Err(CommandError::new(
                        ErrorCode::ParseFailed,
                        "协议检查响应超过1MiB",
                    ));
                }
                byte_array.extend_from_slice(&chunk);
            }
            if step >= 2 {
                let normalized;
                let (protocol, bytes) = if is_stream {
                    normalized = tool_stream::message(
                        &snapshot.provider.protocol,
                        &request.model_id,
                        &byte_array,
                    )?;
                    (&Protocol::OpenaiChat, normalized.as_slice())
                } else {
                    (&snapshot.provider.protocol, byte_array.as_slice())
                };
                if step % 2 == 0 {
                    tool_message = Some(tool_roundtrip::validate_call(protocol, request, bytes)?);
                    tool_result = format!("agent-dock-result-{}", uuid::Uuid::new_v4());
                } else {
                    tool_roundtrip::validate_result(
                        protocol,
                        &request.model_id,
                        bytes,
                        &tool_result,
                    )?;
                }
            } else {
                validate_body(
                    &snapshot.provider.protocol,
                    &request.model_id,
                    is_stream,
                    &byte_array,
                )
                .map_err(|_| {
                    CommandError::new(ErrorCode::ParseFailed, "上游响应不满足基础文本协议检查")
                })?;
            }
            Self::check_current(database, snapshot, request).await?;
            database.provider_probe_progress(request.operation_id, step + 1, status.as_u16())?;
        }
        Ok(())
    }

    async fn check_current(
        database: &Arc<Database>,
        snapshot: &ProviderProbeSnapshot,
        request: &ProviderProbeRequest,
    ) -> Result<(), CommandError> {
        let database = database.clone();
        let provider_id = request.provider_id;
        let revision = request.expected_revision;
        let model_id = request.model_id.clone();
        let binding_list = snapshot.binding_list.clone();
        let allow = snapshot.allow_local_provider;
        tokio::task::spawn_blocking(move || {
            let current = database.get_provider(provider_id)?;
            if current.revision != revision
                || !current.enabled
                || !current.models.contains(&model_id)
                || database.settings()?.allow_local_provider != allow
                || database.credential_refs(provider_id)? != binding_list
            {
                return Err(CommandError::conflict(
                    "Provider、凭据或网络许可在检查期间变化",
                ));
            }
            if database.credential_pending(provider_id)? {
                return Err(CommandError::new(
                    ErrorCode::RecoveryRequired,
                    "Provider凭据需要恢复",
                ));
            }
            Ok(())
        })
        .await
        .map_err(|_| CommandError::internal("检查基线复核任务中断"))?
    }
}

pub(crate) fn validate_body(
    protocol: &Protocol,
    model: &str,
    is_stream: bool,
    byte_array: &[u8],
) -> Result<(), ()> {
    let text = |value: &Value| value.as_str().is_some_and(|text| !text.trim().is_empty());
    if !is_stream {
        let StrictJSON(value) = serde_json::from_slice(byte_array).map_err(|_| ())?;
        if value.get("error").is_some_and(|error| !error.is_null()) {
            return Err(());
        }
        if *protocol == Protocol::OpenaiResponses {
            ResponsesUsageObserver::default()
                .observe_json(&value)
                .map_err(|_| ())?;
            return if value["output"].as_array().is_some_and(|item_list| {
                item_list.iter().any(|item| {
                    item["type"] == "message"
                        && item["role"] == "assistant"
                        && item["content"].as_array().is_some_and(|content_list| {
                            content_list.iter().any(|content| {
                                content["type"] == "output_text" && text(&content["text"])
                            })
                        })
                })
            }) {
                Ok(())
            } else {
                Err(())
            };
        }
        if *protocol == Protocol::OpenaiChat {
            let mut observer = ChatUsageObserver::new(false);
            observer.feed(byte_array).map_err(|_| ())?;
            observer.finish().map_err(|_| ())?;
        }
        if *protocol == Protocol::AnthropicMessages
            && (value["type"] != "message"
                || value["role"] != "assistant"
                || !text(&value["id"])
                || !text(&value["model"])
                || !matches!(
                    value["stop_reason"].as_str(),
                    Some("end_turn" | "max_tokens")
                ))
        {
            return Err(());
        }
        if *protocol == Protocol::GeminiNative
            && !matches!(
                value["candidates"][0]["finishReason"].as_str(),
                Some("STOP" | "MAX_TOKENS")
            )
        {
            return Err(());
        }
        let value = adapters::decode_response(protocol, &value, model).map_err(|_| ())?;
        return if text(&value["choices"][0]["message"]["content"]) {
            Ok(())
        } else {
            Err(())
        };
    }
    match protocol {
        Protocol::OpenaiChat => {
            let mut observer = ChatUsageObserver::new(true);
            observer.feed(byte_array).map_err(|_| ())?;
            observer.finish().map_err(|_| ())?;
        }
        Protocol::OpenaiResponses => {
            let mut observer = ResponsesUsageObserver::default();
            observer.feed(byte_array).map_err(|_| ())?;
            observer.finish().map_err(|_| ())?;
        }
        _ => {
            let mut adapter =
                adapters::ProtocolStreamAdapter::new(protocol.clone(), model.to_owned());
            adapter.feed(byte_array).map_err(|_| ())?;
            adapter.finish().map_err(|_| ())?;
        }
    }
    let body = std::str::from_utf8(byte_array)
        .map_err(|_| ())?
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    let mut value_list = Vec::new();
    for frame in body.split("\n\n") {
        let json = frame
            .lines()
            .filter_map(|line| {
                line.strip_prefix("data:")
                    .map(|value| value.strip_prefix(' ').unwrap_or(value))
            })
            .collect::<Vec<_>>()
            .join("\n");
        if json.is_empty() || json == "[DONE]" {
            continue;
        }
        let StrictJSON(value) = serde_json::from_str(&json).map_err(|_| ())?;
        value_list.push(value);
    }
    let has_text = value_list.iter().any(|value| match protocol {
        Protocol::OpenaiChat => text(&value["choices"][0]["delta"]["content"]),
        Protocol::OpenaiResponses => {
            value["type"] == "response.output_text.delta" && text(&value["delta"])
        }
        Protocol::AnthropicMessages => {
            value["type"] == "content_block_delta"
                && value["delta"]["type"] == "text_delta"
                && text(&value["delta"]["text"])
        }
        Protocol::GeminiNative => value["candidates"][0]["content"]["parts"]
            .as_array()
            .is_some_and(|part_list| {
                part_list
                    .iter()
                    .any(|part| part["thought"] != true && text(&part["text"]))
            }),
    });
    if !has_text {
        return Err(());
    }
    if *protocol == Protocol::AnthropicMessages
        && (!value_list.iter().any(|value| {
            value["type"] == "message_start"
                && text(&value["message"]["id"])
                && text(&value["message"]["model"])
        }) || !value_list.iter().any(|value| {
            value["type"] == "message_delta"
                && matches!(
                    value["delta"]["stop_reason"].as_str(),
                    Some("end_turn" | "max_tokens")
                )
        }))
    {
        return Err(());
    }
    if *protocol == Protocol::GeminiNative
        && !value_list.iter().any(|value| {
            matches!(
                value["candidates"][0]["finishReason"].as_str(),
                Some("STOP" | "MAX_TOKENS")
            )
        })
    {
        return Err(());
    }
    Ok(())
}
