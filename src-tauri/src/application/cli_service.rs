use crate::{
    domain::{
        CommandError, ErrorCode,
        cli::{CliExecutable, CliPage, CliQuery},
        cli_managed::{CliManagedStatus, CliManagedView, CliSelectedRelease},
    },
    platform::{
        AppPaths, cli,
        cli_artifact::{CliArtifactWorkspace, CliReleaseLease},
        lock::TargetLock,
    },
    repository::Database,
};
use tokio_util::sync::CancellationToken;

pub struct CliService;

/// 调用方持有入口归属和文件租约，避免检查后安装任务切换选用。
pub(crate) struct CliToolResolution {
    pub version: String,
    pub executable: String,
    pub managed_revision: Option<u64>,
    pub managed_artifact_operation_id: Option<uuid::Uuid>,
    snapshot: Option<CliSelectedRelease>,
    _file_lease: Option<CliReleaseLease>,
    _target_lock: Option<(TargetLock, TargetLock)>,
}

impl CliToolResolution {
    pub(crate) fn verify_in_transaction(
        &self,
        transaction: &rusqlite::Transaction<'_>,
    ) -> Result<(), CommandError> {
        if let Some(snapshot) = self.snapshot.as_ref() {
            let current = Database::cli_selected_release_in_transaction(transaction)?;
            if snapshot.selection != current.selection || snapshot.release != current.release {
                return Err(CommandError::conflict(
                    "操作的受管CLI选用或清单已变化，请重试",
                ));
            }
        }
        Ok(())
    }

    pub fn verify_revision(&self, expected: Option<u64>) -> Result<(), CommandError> {
        crate::domain::cli_managed::validate_cli_revision(expected)?;
        if self.managed_revision != expected {
            return Err(CommandError::conflict(
                "CLI选用已变化，请重新读取配置并审查",
            ));
        }
        Ok(())
    }
    pub fn verify_current(&self, database: &Database) -> Result<(), CommandError> {
        if let Some(snapshot) = self.snapshot.as_ref() {
            let current = database.cli_selected_release()?;
            if snapshot.selection != current.selection || snapshot.release != current.release {
                return Err(CommandError::conflict(
                    "操作的受管CLI选用或清单已变化，请重试",
                ));
            }
        }
        Ok(())
    }
}

// 更新查询还要等待远端元数据，文件租约与初次快照必须跨过这段等待。
pub(crate) struct CliDiscovery {
    pub page: CliPage,
    snapshot: Option<CliSelectedRelease>,
    _file_lease: Option<CliReleaseLease>,
}

impl CliDiscovery {
    pub fn finish(
        self,
        database: &Database,
        cancel: &CancellationToken,
    ) -> Result<CliPage, CommandError> {
        if let Some(snapshot) = self.snapshot.as_ref() {
            let current = database.cli_selected_release()?;
            if snapshot.selection != current.selection || snapshot.release != current.release {
                return Err(CommandError::conflict(
                    "受管CLI选用或准备清单已变化，请重新检查",
                ));
            }
        }
        if cancel.is_cancelled() {
            return Err(CommandError::new(ErrorCode::Cancelled, "CLI检查已取消"));
        }
        Ok(self.page)
    }
}

impl CliService {
    pub(crate) fn resolve_for_tool(
        database: &Database,
        paths: &AppPaths,
        tool_id: &crate::domain::ToolId,
    ) -> Result<CliToolResolution, CommandError> {
        use crate::domain::ToolId;
        let executable = match tool_id {
            ToolId::ClaudeCode => "claude",
            ToolId::Codex => "codex",
            ToolId::GeminiCli => "gemini",
            _ => {
                return Err(CommandError::new(
                    ErrorCode::UnsupportedVersion,
                    "该工具的CLI入口尚未核实",
                ));
            }
        };
        let target_lock = if *tool_id == ToolId::Codex {
            Some((
                TargetLock::acquire_for_path(
                    &paths.lock_dir,
                    &paths.config_dir.join("cli-codex-install"),
                )?,
                TargetLock::acquire_for_path(
                    &paths.lock_dir,
                    &paths.config_dir.join("cli-codex-selection"),
                )?,
            ))
        } else {
            None
        };
        let snapshot = if *tool_id == ToolId::Codex {
            Some(database.cli_selected_release()?)
        } else {
            None
        };
        if let Some(snapshot) = snapshot
            .as_ref()
            .filter(|snapshot| snapshot.selection.selection.is_some())
        {
            if !cfg!(all(windows, target_arch = "x86_64")) {
                return Err(CommandError::new(
                    ErrorCode::UnsupportedVersion,
                    "受管CLI当前仅核实Windows x86_64",
                ));
            }
            let selection = snapshot
                .selection
                .selection
                .as_ref()
                .ok_or_else(|| CommandError::conflict("受管CLI选用缺失"))?;
            let release = snapshot.release.as_ref().ok_or_else(|| {
                CommandError::new(
                    snapshot.error_code.clone().unwrap_or(ErrorCode::Conflict),
                    "受管CLI准备清单不可用，请先恢复完整版本",
                )
            })?;
            let workspace =
                CliArtifactWorkspace::open_existing(paths, selection.artifact_operation_id)?;
            let cancel = CancellationToken::new();
            let file_lease = workspace.protect_release(release, &cancel)?;
            workspace.verify_codex_version(release, &cancel)?;
            let path = paths
                .config_dir
                .join("cli/staging")
                .join(selection.artifact_operation_id.to_string())
                .join("codex.exe");
            let resolution = CliToolResolution {
                version: release.version.clone(),
                executable: path
                    .to_str()
                    .ok_or_else(|| CommandError::invalid("受管CLI路径编码无效"))?
                    .to_owned(),
                managed_revision: Some(snapshot.selection.revision),
                managed_artifact_operation_id: Some(selection.artifact_operation_id),
                snapshot: Some(snapshot.clone()),
                _file_lease: Some(file_lease),
                _target_lock: target_lock,
            };
            resolution.verify_current(database)?;
            return Ok(resolution);
        }
        let version = cli::version_for_tool(tool_id).ok_or_else(|| {
            CommandError::new(
                ErrorCode::UnsupportedVersion,
                "CLI入口缺失、重复或实际版本不可用，请先检查安装",
            )
        })?;
        let resolution = CliToolResolution {
            version,
            executable: executable.into(),
            managed_revision: None,
            managed_artifact_operation_id: None,
            snapshot,
            _file_lease: None,
            _target_lock: target_lock,
        };
        resolution.verify_current(database)?;
        Ok(resolution)
    }

    pub fn list(
        database: &Database,
        paths: &AppPaths,
        query: &CliQuery,
    ) -> Result<CliPage, CommandError> {
        Self::discover(database, paths, query, false, &CancellationToken::new())
    }

    pub fn check_update(
        database: &Database,
        paths: &AppPaths,
        query: &CliQuery,
    ) -> Result<CliPage, CommandError> {
        Self::discover(database, paths, query, true, &CancellationToken::new())
    }

    pub(crate) fn discover(
        database: &Database,
        paths: &AppPaths,
        query: &CliQuery,
        check_version: bool,
        cancel: &CancellationToken,
    ) -> Result<CliPage, CommandError> {
        Self::inspect(database, paths, query, check_version, cancel)?.finish(database, cancel)
    }

    pub(crate) fn inspect(
        database: &Database,
        paths: &AppPaths,
        query: &CliQuery,
        check_version: bool,
        cancel: &CancellationToken,
    ) -> Result<CliDiscovery, CommandError> {
        query.validate()?;
        if query
            .executable
            .is_some_and(|executable| executable != CliExecutable::Codex)
        {
            return Ok(CliDiscovery {
                page: cli::discover_page(query, check_version, Some(cancel), None)?,
                snapshot: None,
                _file_lease: None,
            });
        }
        let snapshot = database.cli_selected_release()?;
        let mut file_lease = None;
        let managed = if let Some(selection) = snapshot.selection.selection.as_ref() {
            let mut view = CliManagedView {
                artifact_operation_id: selection.artifact_operation_id,
                previous_artifact_operation_id: selection.previous_artifact_operation_id,
                revision: snapshot.selection.revision,
                declared_version: snapshot
                    .release
                    .as_ref()
                    .map(|release| release.version.clone()),
                status: CliManagedStatus::VerificationFailed,
                error_code: snapshot.error_code.clone(),
            };
            let verified = (|| {
                if !cfg!(all(windows, target_arch = "x86_64")) {
                    return Err(CommandError::new(
                        ErrorCode::UnsupportedVersion,
                        "受管CLI当前仅核实Windows x86_64",
                    ));
                }
                let release = snapshot
                    .release
                    .as_ref()
                    .ok_or_else(|| CommandError::conflict("受管CLI原准备清单不可用"))?;
                let workspace =
                    CliArtifactWorkspace::open_existing(paths, selection.artifact_operation_id)?;
                file_lease = Some(workspace.protect_release(release, cancel)?);
                Ok::<_, CommandError>(())
            })();
            match verified {
                Ok(()) => {
                    view.status = CliManagedStatus::FilesVerified;
                    view.error_code = None;
                }
                Err(error) if matches!(error.code, ErrorCode::Cancelled) => return Err(error),
                Err(error) => {
                    if view.error_code.is_none() {
                        view.error_code = Some(error.code);
                    }
                }
            }
            let path = paths
                .config_dir
                .join("cli/staging")
                .join(selection.artifact_operation_id.to_string())
                .join("codex.exe");
            Some(cli::ManagedCliCandidate { path, view })
        } else {
            None
        };
        let page = cli::discover_page(query, check_version, Some(cancel), managed.as_ref())?;
        Ok(CliDiscovery {
            page,
            snapshot: Some(snapshot),
            _file_lease: file_lease,
        })
    }
}
