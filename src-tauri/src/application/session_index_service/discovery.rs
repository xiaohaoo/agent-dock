use super::*;
use crate::domain::session::{
    SessionDiscoveryFailure, SessionDiscoveryReport, SessionDiscoverySource,
};

impl SessionIndexService {
    pub fn discover(
        database: &Database,
        sessions_dir: &Path,
    ) -> Result<Vec<SessionFileView>, CommandError> {
        let report = Self::discover_report(database, sessions_dir)?;
        require_complete(report)
    }

    pub fn discover_report(
        database: &Database,
        sessions_dir: &Path,
    ) -> Result<SessionDiscoveryReport, CommandError> {
        let root_list = if cfg!(windows) {
            [
                sessions::claude_root().map(Some),
                sessions::codex_root().map(Some),
                sessions::gemini_root().map(Some),
            ]
        } else {
            [Ok(None), Ok(None), Ok(None)]
        };
        Self::discover_report_in_roots(database, sessions_dir, root_list)
    }

    #[cfg(test)]
    pub(crate) fn discover_in_roots(
        database: &Database,
        sessions_dir: &Path,
        native_root: Option<&Path>,
        codex_root: Option<&Path>,
        gemini_root: Option<&Path>,
    ) -> Result<Vec<SessionFileView>, CommandError> {
        require_complete(Self::discover_report_in_roots(
            database,
            sessions_dir,
            [
                Ok(native_root.map(Path::to_path_buf)),
                Ok(codex_root.map(Path::to_path_buf)),
                Ok(gemini_root.map(Path::to_path_buf)),
            ],
        )?)
    }

    pub(crate) fn discover_report_in_roots(
        database: &Database,
        sessions_dir: &Path,
        root_list: [Result<Option<std::path::PathBuf>, CommandError>; 3],
    ) -> Result<SessionDiscoveryReport, CommandError> {
        let mut discovered_map = BTreeMap::new();
        let mut failure_list = Vec::new();
        let mut successful_source_list = Vec::new();
        let internal = (|| {
            let mut candidate_map = BTreeMap::new();
            if validate_sessions_root(sessions_dir, true)? {
                collect_session_files(sessions_dir, sessions_dir, 0, &mut candidate_map)?;
            }
            Ok((candidate_map, Vec::new()))
        })();
        let native_source_list = [
            SessionDiscoverySource::ClaudeCode,
            SessionDiscoverySource::Codex,
            SessionDiscoverySource::GeminiCli,
        ];
        let mut source_result_list = vec![(SessionDiscoverySource::InternalSessions, internal)];
        for (source, root) in native_source_list.into_iter().zip(root_list) {
            let candidate = root.and_then(|root| {
                let Some(root) = root else {
                    return Ok((BTreeMap::new(), Vec::new()));
                };
                let report = match source {
                    SessionDiscoverySource::ClaudeCode => sessions::discover_claude_report(&root)?,
                    SessionDiscoverySource::Codex => sessions::discover_codex_report(&root)?,
                    SessionDiscoverySource::GeminiCli => sessions::discover_gemini_report(&root)?,
                    SessionDiscoverySource::InternalSessions => {
                        return Err(CommandError::internal("会话来源无效"));
                    }
                };
                Ok((
                    report
                        .file_list
                        .into_iter()
                        .map(|file| (file.source_id, (file.file_size, file.modified_at)))
                        .collect(),
                    report
                        .failure_list
                        .into_iter()
                        .map(|item| SessionDiscoveryFailure {
                            source,
                            error_code: item.error_code,
                            entry_id: item.entry_id,
                        })
                        .collect(),
                ))
            });
            source_result_list.push((source, candidate));
        }
        for (source, candidate) in source_result_list {
            match candidate {
                Ok((candidate, entry_failure_list))
                    if discovered_map.len() + candidate.len() <= MAX_DISCOVERY_FILES =>
                {
                    discovered_map.extend(candidate);
                    if entry_failure_list.is_empty() {
                        successful_source_list.push(source);
                    }
                    failure_list.extend(entry_failure_list);
                }
                Ok(_) => failure_list.push(SessionDiscoveryFailure {
                    source,
                    entry_id: None,
                    error_code: ErrorCode::InvalidInput,
                }),
                Err(error) => failure_list.push(SessionDiscoveryFailure {
                    source,
                    entry_id: None,
                    error_code: error.code,
                }),
            }
        }
        // 局部失败只保留已确认候选的历史状态；未确认项不能被解释为文件已删除。
        let mut record_list = database.list_session_file_records()?;
        record_list.retain(|item| {
            successful_source_list.contains(&source_for_path(&item.file_path))
                || discovered_map.contains_key(&item.file_path)
        });
        let mut file_list = Vec::with_capacity(discovered_map.len() + record_list.len());
        for (file_path, (file_size, modified_at)) in discovered_map {
            if let Some(record) = record_list
                .iter_mut()
                .find(|item| item.file_path == file_path)
            {
                record.file_size = file_size;
                record.modified_at = modified_at;
                record.exists = true;
                file_list.push(record.clone());
            } else {
                let tool_id = match source_for_path(&file_path) {
                    SessionDiscoverySource::ClaudeCode => Some(ToolId::ClaudeCode),
                    SessionDiscoverySource::Codex => Some(ToolId::Codex),
                    SessionDiscoverySource::GeminiCli => Some(ToolId::GeminiCli),
                    SessionDiscoverySource::InternalSessions => None,
                };
                file_list.push(SessionFileView {
                    file_path,
                    tool_id,
                    file_size,
                    modified_at,
                    byte_offset: 0,
                    index_status: "unindexed".into(),
                    last_error: None,
                    exists: true,
                });
            }
        }
        file_list.extend(record_list.into_iter().filter(|item| !item.exists));
        file_list.sort_by(|left, right| left.file_path.cmp(&right.file_path));
        Ok(SessionDiscoveryReport {
            file_list,
            failure_list,
        })
    }
}

fn source_for_path(path: &str) -> SessionDiscoverySource {
    if path.starts_with("native:claude_code:") {
        SessionDiscoverySource::ClaudeCode
    } else if path.starts_with("native:codex:") {
        SessionDiscoverySource::Codex
    } else if path.starts_with("native:gemini_cli:") {
        SessionDiscoverySource::GeminiCli
    } else {
        SessionDiscoverySource::InternalSessions
    }
}

fn require_complete(report: SessionDiscoveryReport) -> Result<Vec<SessionFileView>, CommandError> {
    if let Some(failure) = report.failure_list.into_iter().next() {
        return Err(CommandError::new(
            failure.error_code,
            "部分会话来源发现失败，请使用发现报告核对",
        ));
    }
    Ok(report.file_list)
}
