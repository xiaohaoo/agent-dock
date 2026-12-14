use crate::{
    config::contract,
    domain::{CapabilityState, CommandError, ErrorCode, Page, session::*},
    platform::filesystem::sha256_bytes,
    repository::Database,
};
use uuid::Uuid;
pub struct SessionService;
impl SessionService {
    pub fn delete_status(
        database: &Database,
        operation_id: Uuid,
    ) -> Result<SessionDeleteTaskView, CommandError> {
        database.session_delete_status(operation_id)
    }

    pub fn preview_delete(
        database: &Database,
        request: &SessionDeletePreviewRequest,
    ) -> Result<SessionDeletePreview, CommandError> {
        database.preview_session_delete(request)
    }

    pub fn delete(
        database: &Database,
        request: &SessionDeleteRequest,
    ) -> Result<crate::domain::OperationAccepted, CommandError> {
        request.validate()?;
        database.delete_sessions(request)
    }

    pub fn search(
        database: &Database,
        query: &SessionQuery,
    ) -> Result<Page<SessionView>, CommandError> {
        database.list_sessions(query)
    }

    pub fn directories(
        database: &Database,
        query: &SessionDirectoryQuery,
    ) -> Result<Page<SessionDirectoryView>, CommandError> {
        database.list_session_directories(query)
    }

    pub fn outline(
        database: &Database,
        query: &SessionOutlineQuery,
    ) -> Result<Page<SessionOutlineEntry>, CommandError> {
        database.session_outline(query)
    }

    pub fn message_window(
        database: &Database,
        request: &SessionMessageWindowRequest,
    ) -> Result<SessionMessageWindow, CommandError> {
        database.session_message_window(request)
    }

    pub fn get(database: &Database, session_id: Uuid) -> Result<SessionView, CommandError> {
        if session_id.is_nil() {
            return Err(CommandError::invalid("会话 ID 无效"));
        }
        database.get_session(session_id)
    }

    pub fn messages(
        database: &Database,
        query: &SessionMessageQuery,
    ) -> Result<Page<SessionMessageView>, CommandError> {
        query.validate()?;
        database.list_session_messages(query)
    }

    pub fn export_markdown(
        database: &Database,
        store: &dyn crate::platform::credential::CredentialStore,
        request: &SessionExportRequest,
    ) -> Result<SessionExportArtifact, CommandError> {
        if request.session_id.is_nil() {
            return Err(CommandError::invalid("会话 ID 无效"));
        }
        super::export_safety_service::ExportSafetyService::json(database, store, || {
            database.stream_session_complete(
                request.session_id,
                |_| Ok(()),
                |session, messages| {
                    Self::render_markdown_messages(
                        &session,
                        None,
                        session.message_count,
                        messages,
                        |_, _| Ok(()),
                    )
                },
            )
        })
    }

    pub fn export_task(
        database: &Database,
        store: &dyn crate::platform::credential::CredentialStore,
        request: &SessionExportTaskRequest,
    ) -> Result<SessionExportTaskResult, CommandError> {
        database.begin_session_export(request)?;
        let credential_guard = database.credential_write_lock.try_lock();
        let outcome = (|| {
            database.check_session_export_cancel(request)?;
            let credential_guard = credential_guard
                .as_ref()
                .map_err(|_| CommandError::new(ErrorCode::LockBusy, "凭据正在变更，请稍后导出"))?;
            let cancel = tokio_util::sync::CancellationToken::new();
            let safety = super::export_safety_service::ExportSafetyService::new(
                database,
                store,
                &cancel,
                credential_guard,
            )?;
            database.session_export_progress(request.operation_id, 0, None)?;
            let artifact = database.stream_session_complete(
                request.session_id,
                |_| database.check_session_export_cancel(request),
                |session, messages| {
                    Self::render_markdown_messages(
                        &session,
                        None,
                        session.message_count,
                        messages,
                        |current, total| {
                            if current % 32 == 0 || current == total {
                                database.session_export_progress(
                                    request.operation_id,
                                    current + 1,
                                    Some(total + 2),
                                )?;
                            }
                            Ok(())
                        },
                    )
                },
            )?;
            safety.guard.inspect_json(
                &serde_json::to_value(&artifact)
                    .map_err(|_| CommandError::internal("导出产物编码失败"))?,
            )?;
            safety.verify(&cancel)?;
            Ok(artifact)
        })();
        // 取消与成功在同一收据事务仲裁，取消获胜时不能返回已生成的内存正文。
        database.finish_session_export(request.operation_id, outcome.as_ref().err())?;
        outcome.map(|artifact| SessionExportTaskResult {
            operation_id: request.operation_id,
            artifact,
        })
    }

    pub fn copy_event(
        database: &Database,
        store: &dyn crate::platform::credential::CredentialStore,
        request: &SessionEventCopyRequest,
    ) -> Result<SessionExportArtifact, CommandError> {
        if request.session_id.is_nil() || request.message_id.is_nil() {
            return Err(CommandError::invalid("会话或事件 ID 无效"));
        }
        super::export_safety_service::ExportSafetyService::json(database, store, || {
            let message = database.get_session_message(request.session_id, request.message_id)?;
            let content = match message.content {
                Some(content) => content,
                None => serde_json::to_string_pretty(&message.metadata_json)
                    .map_err(|_| CommandError::internal("会话元数据编码失败"))?,
            };
            if content.len() > 16 * 1024 * 1024 {
                return Err(CommandError::new(
                    ErrorCode::BodyTooLarge,
                    "事件复制内容超过 16 MiB，请使用 Markdown 导出",
                ));
            }
            Ok(SessionExportArtifact {
                file_name: "agent-dock-event.txt".into(),
                byte_size: content.len() as u64,
                content_hash: sha256_bytes(content.as_bytes()),
                content,
            })
        })
    }

    pub fn copy_markdown(
        database: &Database,
        store: &dyn crate::platform::credential::CredentialStore,
        request: &SessionCopyRequest,
    ) -> Result<SessionExportArtifact, CommandError> {
        if request.session_id.is_nil()
            || request.turn_anchor_message_id.is_some_and(|id| id.is_nil())
        {
            return Err(CommandError::invalid("会话或轮次锚点 ID 无效"));
        }
        super::export_safety_service::ExportSafetyService::json(database, store, || {
            let artifact = match request.turn_anchor_message_id {
                Some(anchor) => {
                    let session = database.get_session_complete(request.session_id)?;
                    Self::render_markdown(session, Some(anchor), |_, _| Ok(()))?
                }
                None => database.stream_session_complete(
                    request.session_id,
                    |_| Ok(()),
                    |session, messages| {
                        Self::render_markdown_messages(
                            &session,
                            None,
                            session.message_count,
                            messages,
                            |_, _| Ok(()),
                        )
                    },
                )?,
            };
            if artifact.byte_size > 16 * 1024 * 1024 {
                return Err(CommandError::new(
                    ErrorCode::BodyTooLarge,
                    "复制内容超过 16 MiB，请使用 Markdown 导出",
                ));
            }
            Ok(artifact)
        })
    }

    fn render_markdown(
        session: SessionView,
        turn_anchor_message_id: Option<Uuid>,
        progress: impl FnMut(u64, u64) -> Result<(), CommandError>,
    ) -> Result<SessionExportArtifact, CommandError> {
        let (turn_id, message_list) = match turn_anchor_message_id {
            Some(anchor) => {
                let (turn_id, message_list) = turn::select_codex_turn(&session, anchor)?;
                (Some(turn_id), message_list)
            }
            None => (None, session.message_list.as_slice()),
        };
        Self::render_markdown_messages(
            &session,
            turn_id,
            message_list.len() as u64,
            message_list.iter().map(Ok),
            progress,
        )
    }

    fn render_markdown_messages<Message: std::borrow::Borrow<SessionMessageView>>(
        session: &SessionView,
        turn_id: Option<&str>,
        total: u64,
        messages: impl IntoIterator<Item = Result<Message, CommandError>>,
        mut progress: impl FnMut(u64, u64) -> Result<(), CommandError>,
    ) -> Result<SessionExportArtifact, CommandError> {
        let mut output = format!(
            "# {}\n\n- 工具：`{}`\n- 会话 ID：`{}`\n\n",
            session.title.as_deref().unwrap_or("未命名会话"),
            session.tool_id.as_str(),
            session.source_session_id
        );
        if let Some(turn_id) = turn_id {
            output.push_str(&format!(
                "- 复制范围：完整已索引轮次 `{turn_id}`（{} 个事件，含原生起止事件）\n\n",
                total
            ));
        } else {
            output.push_str("- 复制范围：完整已索引会话\n\n");
        }
        progress(0, total)?;
        for (index, message) in messages.into_iter().enumerate() {
            let message = message?;
            let message = message.borrow();
            output.push_str(&format!(
                "## 事件 {} · {}\n\n",
                message.sequence, message.message_type
            ));
            if let Some(content) = &message.content {
                output.push_str(&content);
                output.push_str("\n\n");
            } else {
                output.push_str("（该事件没有可直接显示的正文。）\n\n");
            }
            if message.message_type == "image" {
                output.push_str("图片引用保留在脱敏元数据中；导出不会读取本地文件或外部 URL。\n\n");
            }
            if message.metadata_json != serde_json::Value::Object(Default::default()) {
                output.push_str("### 原始事件元数据（已脱敏）\n\n```json\n");
                let sanitized = redact_metadata(message.metadata_json.clone());
                output.push_str(
                    &serde_json::to_string_pretty(&sanitized)
                        .map_err(|_| CommandError::internal("会话元数据编码失败"))?,
                );
                output.push_str("\n```\n\n");
            }
            progress(index as u64 + 1, total)?;
        }
        let byte_size = u64::try_from(output.len())
            .map_err(|_| CommandError::invalid("会话导出内容超出大小限制"))?;
        Ok(SessionExportArtifact {
            file_name: if turn_id.is_some() {
                "agent-dock-turn.md"
            } else {
                "agent-dock-session.md"
            }
            .into(),
            content_hash: sha256_bytes(output.as_bytes()),
            content: output,
            byte_size,
        })
    }

    pub fn restore_command(
        database: &Database,
        paths: &crate::platform::AppPaths,
        session_id: Uuid,
    ) -> Result<SessionRestoreCommandView, CommandError> {
        let session = Self::get(database, session_id)?;
        let contract = contract::catalog()?
            .into_iter()
            .find(|item| item.tool_id == session.tool_id)
            .ok_or_else(|| CommandError::not_found("工具契约不存在"))?;
        if contract.capabilities.sessions != CapabilityState::Verified
            || contract.verified_versions.is_empty()
        {
            return Err(CommandError {
                code: ErrorCode::UnsupportedVersion,
                message: "该工具的会话恢复命令需要先核实版本契约".into(),
                retryable: false,
                operation_id: None,
                details: serde_json::json!({"toolId": session.tool_id}),
            });
        }
        if !contract.session_source.as_ref().is_some_and(|source| {
            source.platform == crate::platform::tool_paths::current_platform()
        }) {
            return Err(CommandError::new(
                ErrorCode::UnsupportedVersion,
                "该平台的会话恢复尚未核实",
            ));
        }
        let cli =
            super::cli_service::CliService::resolve_for_tool(database, paths, &session.tool_id)?;
        contract.verify_observed_version(Some(&cli.version))?;
        let current_source_list =
            crate::platform::sessions::discover_report(&session.tool_id)?.file_list;
        let mut source_matches = false;
        for source in current_source_list {
            if database.session_matches_native_source(
                session_id,
                &[(
                    source.source_id.as_str(),
                    session.source_session_id.as_str(),
                )],
            )? {
                source_matches = crate::platform::sessions::session_identity(&source)?
                    == session.source_session_id;
                if source_matches
                    && session.tool_id == crate::domain::ToolId::GeminiCli
                    && crate::platform::sessions::gemini_project_marker(&source)?
                        .0
                        .as_str()
                        != session.directory.as_deref().unwrap_or("")
                {
                    return Err(CommandError::conflict(
                        "Gemini 项目归属已变化，请重新索引后生成恢复命令",
                    ));
                }
                break;
            }
        }
        if !source_matches {
            return Err(CommandError::not_found(
                "原生会话来源已变化或不存在，请重新发现",
            ));
        }
        let (contract_executable, argument_list) = restore_arguments(
            contract.session_restore_executable.as_deref(),
            contract.session_restore_arguments.as_deref(),
            &session.source_session_id,
        )?;
        let executable = if cli.managed_artifact_operation_id.is_some() {
            cli.executable.clone()
        } else {
            contract_executable
        };
        let command_line =
            render_command_line(&executable, &argument_list, session.directory.as_deref())?;
        cli.verify_current(database)?;
        Ok(SessionRestoreCommandView {
            session_id,
            tool_id: session.tool_id,
            tool_version: cli.version.clone(),
            executable_source: if cli.managed_artifact_operation_id.is_some() {
                "agent_dock"
            } else {
                "path"
            }
            .into(),
            managed_revision: cli.managed_revision,
            managed_artifact_operation_id: cli.managed_artifact_operation_id,
            executable,
            argument_list,
            working_directory: session.directory,
            command_line,
        })
    }
}

fn redact_metadata(value: serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::Object(object) => serde_json::Value::Object(
            object
                .into_iter()
                .map(|(key, value)| {
                    let normalized = key.to_ascii_lowercase();
                    let is_sensitive = normalized.contains("token")
                        || normalized.contains("api_key")
                        || normalized.contains("apikey")
                        || normalized.contains("authorization")
                        || normalized.contains("password")
                        || normalized.contains("secret");
                    (
                        key,
                        if is_sensitive {
                            serde_json::Value::String("<redacted>".into())
                        } else {
                            redact_metadata(value)
                        },
                    )
                })
                .collect(),
        ),
        serde_json::Value::Array(list) => {
            serde_json::Value::Array(list.into_iter().map(redact_metadata).collect())
        }
        other => other,
    }
}

fn restore_arguments(
    executable: Option<&str>,
    argument_template_list: Option<&[String]>,
    source_session_id: &str,
) -> Result<(String, Vec<String>), CommandError> {
    validate_command_value(source_session_id, "会话标识")?;
    let executable = executable.ok_or_else(unsupported_restore_command)?;
    let argument_template_list = argument_template_list.ok_or_else(unsupported_restore_command)?;
    validate_command_value(executable, "可执行文件")?;
    let argument_list = argument_template_list
        .iter()
        .map(|template| template.replace("{session_id}", source_session_id))
        .collect();
    Ok((executable.to_owned(), argument_list))
}

fn unsupported_restore_command() -> CommandError {
    CommandError::new(
        ErrorCode::UnsupportedVersion,
        "该工具版本尚未定义可执行的会话恢复命令",
    )
}

fn render_command_line(
    executable: &str,
    argument_list: &[String],
    working_directory: Option<&str>,
) -> Result<String, CommandError> {
    validate_command_value(executable, "可执行文件")?;
    if let Some(directory) = working_directory {
        validate_command_value(directory, "工作目录")?;
    }
    let mut token_list = Vec::with_capacity(argument_list.len() + 1);
    token_list.push(executable.to_owned());
    token_list.extend(argument_list.iter().cloned());
    let rendered = token_list
        .iter()
        .map(|value| shell_quote(value))
        .collect::<Vec<_>>()
        .join(" ");
    #[cfg(windows)]
    {
        return Ok(match working_directory {
            Some(directory) => format!(
                "Set-Location -LiteralPath {}; & {}",
                shell_quote(directory),
                rendered
            ),
            None => format!("& {rendered}"),
        });
    }
    #[cfg(not(windows))]
    {
        Ok(match working_directory {
            Some(directory) => format!("cd -- {} && {}", shell_quote(directory), rendered),
            None => rendered,
        })
    }
}

fn validate_command_value(value: &str, label: &str) -> Result<(), CommandError> {
    if value.is_empty() || value.chars().count() > 4096 || value.chars().any(char::is_control) {
        return Err(CommandError::invalid(format!(
            "{label}包含无效字符或长度超限"
        )));
    }
    Ok(())
}

#[cfg(windows)]
fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

#[cfg(not(windows))]
fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restore_arguments_are_tool_specific_and_shell_safe() {
        let template_list = vec!["--resume".to_owned(), "{session_id}".to_owned()];
        let (executable, argument_list) =
            restore_arguments(Some("claude"), Some(&template_list), "session 'quoted'").unwrap();
        assert_eq!(executable, "claude");
        assert_eq!(argument_list[0], "--resume");
        assert_eq!(argument_list[1], "session 'quoted'");
        let command =
            render_command_line(&executable, &argument_list, Some("C:\\work folder")).unwrap();
        assert!(command.contains("'session"));
        assert!(command.contains("quoted"));
    }

    #[test]
    fn restore_arguments_reject_control_characters() {
        assert!(
            restore_arguments(Some("codex"), Some(&["resume".into()]), "session\nnext").is_err()
        );
        assert!(restore_arguments(None, None, "valid-session").is_err());
    }

    #[cfg(windows)]
    #[test]
    fn restore_command_without_directory_invokes_quoted_absolute_executable() {
        let command = render_command_line(
            "C:\\Agent Dock's tools\\codex.exe",
            &["resume".into(), "session 'quoted'".into()],
            None,
        )
        .unwrap();
        assert_eq!(
            command,
            "& 'C:\\Agent Dock''s tools\\codex.exe' 'resume' 'session ''quoted'''"
        );
        let with_directory =
            render_command_line("codex", &["resume".into()], Some("C:\\work's folder")).unwrap();
        assert_eq!(
            with_directory,
            "Set-Location -LiteralPath 'C:\\work''s folder'; & 'codex' 'resume'"
        );
    }
}
