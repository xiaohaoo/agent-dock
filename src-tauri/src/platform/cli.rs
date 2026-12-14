use crate::{
    domain::{CommandError, Page, ToolId, cli::*},
    platform::filesystem::sha256_bytes,
};
use std::{
    collections::HashSet,
    env, fs,
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const CLI_VERSION_TIMEOUT: Duration = Duration::from_secs(30);
const CLI_OUTPUT_LIMIT: u64 = 1024 * 1024;

pub fn list(query: &CliQuery) -> Result<Page<CliView>, CommandError> {
    discover_page(query, false, None, None)
}

pub(crate) fn check_update_cancellable(
    query: &CliQuery,
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<Page<CliView>, CommandError> {
    discover_page(query, true, Some(cancel), None)
}

pub(crate) struct ManagedCliCandidate {
    pub path: PathBuf,
    pub view: crate::domain::cli_managed::CliManagedView,
}

/// 为工具配置发现提供只读版本摘要。
///
/// 只有 PATH 中存在唯一候选时才执行固定的 `--version`；重复候选、启动失败
/// 或输出无法解析都返回未知，避免把不明确的可执行文件归属写进工具契约。
pub fn version_for_tool(tool_id: &ToolId) -> Option<String> {
    let executable = match tool_id {
        ToolId::ClaudeCode => CliExecutable::ClaudeCode,
        ToolId::Codex => CliExecutable::Codex,
        ToolId::GeminiCli => CliExecutable::GeminiCli,
        _ => return None,
    };
    let candidate_list = path_candidate_list(executable).ok()?;
    if candidate_list.len() != 1 {
        return None;
    }
    match read_version(&candidate_list[0], CLI_VERSION_TIMEOUT, None) {
        VersionCheck::Version(version) => Some(version),
        VersionCheck::Error(_) => None,
    }
}

pub(crate) fn discover_page(
    query: &CliQuery,
    check_version: bool,
    cancel: Option<&tokio_util::sync::CancellationToken>,
    managed: Option<&ManagedCliCandidate>,
) -> Result<Page<CliView>, CommandError> {
    query.validate()?;
    let executable_list = query
        .executable
        .map(|executable| vec![executable])
        .unwrap_or_else(|| {
            vec![
                CliExecutable::ClaudeCode,
                CliExecutable::Codex,
                CliExecutable::GeminiCli,
            ]
        });
    let start = query
        .cursor
        .as_deref()
        .map(|cursor| {
            cursor
                .parse::<usize>()
                .map_err(|_| CommandError::invalid("CLI 查询游标无效"))
        })
        .transpose()?
        .unwrap_or(0);
    if start > executable_list.len() {
        return Err(CommandError::invalid("CLI 查询游标超出范围"));
    }
    let end = (start + query.limit as usize).min(executable_list.len());
    let items = executable_list[start..end]
        .iter()
        .copied()
        .map(|executable| {
            discover(
                executable,
                check_version,
                query.candidate_path_id.as_deref(),
                cancel,
                managed.filter(|_| executable == CliExecutable::Codex),
            )
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Page {
        items,
        next_cursor: (end < executable_list.len()).then(|| end.to_string()),
        has_more: end < executable_list.len(),
    })
}

fn discover(
    executable: CliExecutable,
    check_version: bool,
    candidate_path_id: Option<&str>,
    cancel: Option<&tokio_util::sync::CancellationToken>,
    managed: Option<&ManagedCliCandidate>,
) -> Result<CliView, CommandError> {
    if cancel.is_some_and(|cancel| cancel.is_cancelled()) {
        return Err(CommandError::new(
            crate::domain::ErrorCode::Cancelled,
            "CLI 版本检查已取消",
        ));
    }
    let mut candidate_list = path_candidate_list(executable)?;
    let managed_path = managed
        .filter(|candidate| {
            !matches!(
                candidate.view.status,
                crate::domain::cli_managed::CliManagedStatus::VerificationFailed
            )
        })
        .map(|candidate| &candidate.path);
    if let Some(managed_candidate) = managed {
        let identity = fs::canonicalize(&managed_candidate.path).ok();
        // 损坏的受管文件及其PATH别名不能通过显式“外部候选”绕过完整核实。
        candidate_list.retain(|candidate| {
            path_key(candidate) != path_key(&managed_candidate.path)
                && !identity.as_ref().is_some_and(|identity| {
                    fs::canonicalize(candidate)
                        .is_ok_and(|candidate| path_key(&candidate) == path_key(identity))
                })
        });
        if let Some(path) = managed_path {
            candidate_list.insert(0, path.clone());
        }
    }
    let selected_path = candidate_path_id
        .map(|path_id| {
            candidate_list
                .iter()
                .find(|path| path_id_for(executable, path) == path_id)
                .ok_or_else(|| CommandError::invalid("CLI 候选路径无效或已发生变化"))
        })
        .transpose()?;
    let mut managed_view = managed.map(|candidate| candidate.view.clone());
    let version_check = if check_version {
        selected_path
            .or_else(|| {
                (candidate_list.len() == 1 && (managed.is_none() || managed_path.is_some()))
                    .then(|| &candidate_list[0])
            })
            .map(|path| {
                if let Some(candidate) = managed.filter(|candidate| managed_path == Some(path) && candidate.path == *path) {
                    let token = cancel.cloned().unwrap_or_default();
                    let version = candidate.view.declared_version.as_deref().unwrap_or_default();
                    match verify_codex_release_version(path, version, &token) {
                        Ok(()) => {
                            if let Some(view) = managed_view.as_mut() {
                                view.status = crate::domain::cli_managed::CliManagedStatus::RuntimeVerified;
                            }
                            VersionCheck::Version(version.to_owned())
                        }
                        Err(error) => {
                            if let Some(view) = managed_view.as_mut() {
                                view.status = crate::domain::cli_managed::CliManagedStatus::VerificationFailed;
                                view.error_code = Some(error.code);
                            }
                            VersionCheck::Error("managed_runtime_unconfirmed")
                        }
                    }
                } else {
                    read_version(path, CLI_VERSION_TIMEOUT, cancel)
                }
            })
    } else {
        None
    };
    if cancel.is_some_and(|cancel| cancel.is_cancelled()) {
        return Err(CommandError::new(
            crate::domain::ErrorCode::Cancelled,
            "CLI 版本检查已取消",
        ));
    }
    let mut view = build_view(executable, &candidate_list, selected_path, version_check)?;
    if let Some(path) = managed_path {
        for candidate in &mut view.candidate_list {
            if candidate.install_path_id == path_id_for(executable, path) {
                candidate.source = "agent_dock";
            }
        }
    }
    if managed_view.as_ref().is_some_and(|managed| {
        matches!(
            managed.status,
            crate::domain::cli_managed::CliManagedStatus::VerificationFailed
        )
    }) {
        view.update_status = "managed_unavailable".into();
        if selected_path.is_none() {
            view.install_path_id = None;
        }
        if view.candidate_count == 0 {
            view.discovery_status = "managed_unavailable".into();
        }
    }
    view.managed = managed_view;
    Ok(view)
}

fn path_candidate_list(executable: CliExecutable) -> Result<Vec<PathBuf>, CommandError> {
    let path_value = env::var_os("PATH").unwrap_or_default();
    let mut candidate_list = Vec::new();
    let mut identity_set = HashSet::new();
    for directory in env::split_paths(&path_value) {
        // 不从工作目录隐式发现 CLI；相同入口的目录/符号链接别名按真实目标去重。
        if !directory.is_absolute() {
            continue;
        }
        for name in executable.command_name_list() {
            let candidate = directory.join(name);
            let identity = match fs::canonicalize(&candidate) {
                Ok(identity) => identity,
                Err(_) => continue,
            };
            let metadata = match fs::metadata(&identity) {
                Ok(metadata) => metadata,
                Err(_) => continue,
            };
            if !metadata.file_type().is_file() {
                continue;
            }
            if identity_set.insert(path_key(&identity)) {
                candidate_list.push(candidate);
            }
        }
    }
    candidate_list.sort_by_key(|path| path_key(path));
    Ok(candidate_list)
}

fn path_key(path: &Path) -> String {
    let value = path.to_string_lossy().into_owned();
    if cfg!(windows) {
        value.to_ascii_lowercase()
    } else {
        value
    }
}

enum VersionCheck {
    Version(String),
    Error(&'static str),
}

fn path_id_for(executable: CliExecutable, path: &Path) -> String {
    format!(
        "cli/{}/{}",
        executable.as_str(),
        sha256_bytes(path_key(path).as_bytes())
    )
}

fn candidate_permission_status(path: &Path) -> String {
    fs::metadata(path)
        .map(|metadata| {
            if metadata.permissions().readonly() {
                "read_only"
            } else {
                "unknown"
            }
        })
        .unwrap_or("unknown")
        .to_owned()
}

fn build_view(
    executable: CliExecutable,
    candidate_list: &[PathBuf],
    selected_path: Option<&PathBuf>,
    version_check: Option<VersionCheck>,
) -> Result<CliView, CommandError> {
    let first_candidate = candidate_list.first();
    let discovery_status = match candidate_list.len() {
        0 => "not_found",
        1 => "found",
        _ => "duplicate",
    };
    let active_candidate = selected_path.or(first_candidate);
    let permission_status = active_candidate
        .map(|path| candidate_permission_status(path))
        .unwrap_or_else(|| "unknown".into());
    let install_path_id = active_candidate.map(|path| path_id_for(executable, path));
    let candidate_view_list = candidate_list
        .iter()
        .map(|path| CliCandidateView {
            install_path_id: path_id_for(executable, path),
            display_path: path.to_string_lossy().into_owned(),
            launcher_kind: if cfg!(windows) {
                if path
                    .extension()
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("cmd"))
                {
                    "command_script"
                } else {
                    "native_executable"
                }
            } else {
                "unix_entry"
            },
            permission_status: candidate_permission_status(path),
            source: "path",
        })
        .collect();
    let (version, update_status, version_error) = match version_check {
        Some(VersionCheck::Version(version)) => (Some(version), "latest_unknown", None),
        Some(VersionCheck::Error(error)) => (None, "unknown", Some(error.into())),
        None => (None, "unknown", None),
    };
    Ok(CliView {
        executable,
        discovery_status: discovery_status.into(),
        install_path_id,
        version,
        channel: None,
        permission_status,
        update_status: update_status.into(),
        candidate_count: candidate_list.len().min(u32::MAX as usize) as u32,
        candidate_list: candidate_view_list,
        last_error: version_error,
        latest: None,
        managed: None,
    })
}

#[cfg(windows)]
struct VersionJob(windows_sys::Win32::Foundation::HANDLE);

#[cfg(windows)]
impl VersionJob {
    fn new() -> std::io::Result<Self> {
        use windows_sys::Win32::System::JobObjects::*;
        // 私有匿名 Job，不接受调用方传入句柄或命名对象，关闭时回收本次探测进程树。
        let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if handle.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        let job = Self(handle);
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let configured = unsafe {
            SetInformationJobObject(
                job.0,
                JobObjectExtendedLimitInformation,
                (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of_val(&limits) as u32,
            )
        };
        if configured == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(job)
    }

    fn assign_and_resume(&self, child: &std::process::Child) -> std::io::Result<()> {
        use std::os::windows::io::AsRawHandle;
        use std::os::windows::io::{FromRawHandle, OwnedHandle};
        use windows_sys::Win32::{
            Foundation::INVALID_HANDLE_VALUE,
            System::{Diagnostics::ToolHelp::*, Threading::*},
        };
        let assigned = unsafe {
            windows_sys::Win32::System::JobObjects::AssignProcessToJobObject(
                self.0,
                child.as_raw_handle(),
            )
        };
        if assigned == 0 {
            return Err(std::io::Error::last_os_error());
        }
        // 标准库尚未稳定暴露初始线程句柄；进程仍挂起，只接受该进程唯一的初始线程。
        // 绑定 Job 前不执行任何 CLI 代码，避免快速 wrapper 先派生未受控后代。
        let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
        if snapshot == INVALID_HANDLE_VALUE {
            return Err(std::io::Error::last_os_error());
        }
        let snapshot = unsafe { OwnedHandle::from_raw_handle(snapshot) };
        let mut entry: THREADENTRY32 = unsafe { std::mem::zeroed() };
        entry.dwSize = std::mem::size_of_val(&entry) as u32;
        let mut found = unsafe { Thread32First(snapshot.as_raw_handle(), &mut entry) };
        let mut initial_thread_id = None;
        while found != 0 {
            if entry.th32OwnerProcessID == child.id() {
                if initial_thread_id.is_some() {
                    return Err(std::io::Error::other("挂起进程包含多个线程"));
                }
                initial_thread_id = Some(entry.th32ThreadID);
            }
            found = unsafe { Thread32Next(snapshot.as_raw_handle(), &mut entry) };
        }
        if std::io::Error::last_os_error().raw_os_error()
            != Some(windows_sys::Win32::Foundation::ERROR_NO_MORE_FILES as i32)
        {
            return Err(std::io::Error::last_os_error());
        }
        let initial_thread_id =
            initial_thread_id.ok_or_else(|| std::io::Error::other("挂起进程缺少初始线程"))?;
        let thread_handle = unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, initial_thread_id) };
        if thread_handle.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        let thread_handle = unsafe { OwnedHandle::from_raw_handle(thread_handle) };
        if unsafe { ResumeThread(thread_handle.as_raw_handle()) } != 1 {
            return Err(std::io::Error::other("初始线程恢复状态无效"));
        }
        Ok(())
    }
}

#[cfg(windows)]
impl Drop for VersionJob {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

fn read_version(
    path: &Path,
    timeout: Duration,
    cancel: Option<&tokio_util::sync::CancellationToken>,
) -> VersionCheck {
    read_version_command(&mut Command::new(path), timeout, cancel, None)
}

pub(crate) fn verify_codex_release_version(
    path: &Path,
    version: &str,
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<(), CommandError> {
    let directory = path
        .parent()
        .ok_or_else(|| CommandError::invalid("CLI候选缺少目录"))?;
    let mut command = Command::new(path);
    command.current_dir(directory).env_clear();
    // 受管载荷版本探测不继承认证、工具目录、PATH或项目相关环境。
    for name in ["SystemRoot", "WINDIR", "TEMP", "TMP"] {
        if let Some(value) = env::var_os(name) {
            command.env(name, value);
        }
    }
    match read_version_command(
        &mut command,
        CLI_VERSION_TIMEOUT,
        Some(cancel),
        Some(version),
    ) {
        VersionCheck::Version(_) => Ok(()),
        VersionCheck::Error(reason) => Err(CommandError::new(
            match reason {
                "cancelled" => crate::domain::ErrorCode::Cancelled,
                "timeout" => crate::domain::ErrorCode::UpstreamTimeout,
                "output_too_large" => crate::domain::ErrorCode::BodyTooLarge,
                "permission_denied" => crate::domain::ErrorCode::PermissionDenied,
                _ => crate::domain::ErrorCode::RuntimeUnconfirmed,
            },
            "CLI候选原生版本探测未通过，保留原选用版本",
        )),
    }
}

fn read_version_command(
    command: &mut Command,
    timeout: Duration,
    cancel: Option<&tokio_util::sync::CancellationToken>,
    codex_version: Option<&str>,
) -> VersionCheck {
    if cancel.is_some_and(|cancel| cancel.is_cancelled()) {
        return VersionCheck::Error("cancelled");
    }
    command
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    let job = {
        use std::os::windows::process::CommandExt;
        command.creation_flags(
            windows_sys::Win32::System::Threading::CREATE_NO_WINDOW
                | windows_sys::Win32::System::Threading::CREATE_SUSPENDED,
        );
        match VersionJob::new() {
            Ok(job) => job,
            Err(_) => return VersionCheck::Error("process_control_failed"),
        }
    };
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
            return VersionCheck::Error("permission_denied");
        }
        Err(_) => return VersionCheck::Error("spawn_failed"),
    };
    #[cfg(windows)]
    if job.assign_and_resume(&child).is_err() {
        let _ = child.kill();
        let _ = child.wait();
        return VersionCheck::Error("process_control_failed");
    }
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let stdout_handle = stdout.map(|reader| thread::spawn(move || read_output(reader)));
    let stderr_handle = stderr.map(|reader| thread::spawn(move || read_output(reader)));
    let deadline = Instant::now() + timeout;
    let status = loop {
        if cancel.is_some_and(|cancel| cancel.is_cancelled()) {
            break None;
        }
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(20)),
            Ok(None) | Err(_) => break None,
        }
    };
    // .cmd 的 Node 后代可能仍持有 stdout/stderr；必须先关闭进程组，再等待读取线程。
    #[cfg(windows)]
    drop(job);
    if status.is_none() {
        let _ = child.kill();
        let _ = child.wait();
    }
    let stdout = stdout_handle
        .and_then(|handle| handle.join().ok())
        .and_then(Result::ok);
    let stderr = stderr_handle
        .and_then(|handle| handle.join().ok())
        .and_then(Result::ok);
    if status.is_none() {
        return VersionCheck::Error(if cancel.is_some_and(|cancel| cancel.is_cancelled()) {
            "cancelled"
        } else {
            "timeout"
        });
    }
    if stdout
        .as_ref()
        .is_some_and(|bytes| bytes.len() > CLI_OUTPUT_LIMIT as usize)
        || stderr
            .as_ref()
            .is_some_and(|bytes| bytes.len() > CLI_OUTPUT_LIMIT as usize)
    {
        return VersionCheck::Error("output_too_large");
    }
    if !status.is_some_and(|status| status.success()) {
        return VersionCheck::Error("exit_status");
    }
    let Some(stdout) = stdout else {
        return VersionCheck::Error("version_unknown");
    };
    if let Some(version) = codex_version {
        return if std::str::from_utf8(&stdout)
            .ok()
            .is_some_and(|text| text.trim() == format!("codex-cli {version}"))
        {
            VersionCheck::Version(version.into())
        } else {
            VersionCheck::Error("version_mismatch")
        };
    }
    parse_version(&stdout).map_or(
        VersionCheck::Error("version_unknown"),
        VersionCheck::Version,
    )
}

fn read_output<R: Read>(reader: R) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader.take(CLI_OUTPUT_LIMIT + 1).read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn parse_version(bytes: &[u8]) -> Option<String> {
    let text = String::from_utf8(bytes.to_vec()).ok()?;
    text.split_whitespace()
        .map(|token| {
            token.trim_matches(|character: char| {
                !character.is_ascii_alphanumeric() && !".-+_".contains(character)
            })
        })
        .find(|token| {
            token.len() <= 64
                && token.contains('.')
                && token
                    .chars()
                    .next()
                    .is_some_and(|character| character.is_ascii_digit())
                && token.chars().all(|character| {
                    character.is_ascii_alphanumeric() || ".-+_".contains(character)
                })
        })
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn discovery_view_reports_review_paths_with_opaque_ids_and_marks_duplicates() {
        let candidate_list = vec![
            PathBuf::from("C:/tools/claude.exe"),
            PathBuf::from("D:/tools/claude.exe"),
        ];
        let view = build_view(CliExecutable::ClaudeCode, &candidate_list, None, None)
            .expect("构造 CLI 视图");
        assert_eq!(view.discovery_status, "duplicate");
        assert_eq!(view.candidate_count, 2);
        assert!(view.install_path_id.is_some());
        assert!(!view.install_path_id.unwrap().contains("C:/tools"));
        assert_eq!(view.candidate_list.len(), 2);
        assert_eq!(view.candidate_list[0].display_path, "C:/tools/claude.exe");
        assert_eq!(view.candidate_list[1].display_path, "D:/tools/claude.exe");
        let selected_view = build_view(
            CliExecutable::ClaudeCode,
            &candidate_list,
            Some(&candidate_list[1]),
            None,
        )
        .expect("选择候选 CLI 视图");
        assert_eq!(
            selected_view.install_path_id,
            Some(view.candidate_list[1].install_path_id.clone())
        );
        assert!(view.version.is_none());
        assert_eq!(view.update_status, "unknown");
    }

    #[test]
    fn version_parser_accepts_cli_prefix_and_rejects_unbounded_text() {
        assert_eq!(
            parse_version(b"Claude Code 1.2.3 (stable)"),
            Some("1.2.3".into())
        );
        assert!(parse_version(b"version unavailable").is_none());
    }

    #[test]
    fn version_output_reader_keeps_one_byte_overflow_marker_only() {
        let input = vec![b'x'; CLI_OUTPUT_LIMIT as usize + 128];
        let output = read_output(Cursor::new(input)).expect("读取受限版本输出");
        assert_eq!(output.len(), CLI_OUTPUT_LIMIT as usize + 1);
    }

    #[test]
    fn version_for_tool_does_not_probe_tools_without_cli_contract() {
        assert!(version_for_tool(&ToolId::Hermes).is_none());
    }

    #[test]
    fn cancelled_version_check_does_not_start_a_process() {
        let cancel = tokio_util::sync::CancellationToken::new();
        cancel.cancel();
        assert!(matches!(
            read_version(
                Path::new("missing-version-probe"),
                Duration::from_secs(30),
                Some(&cancel)
            ),
            VersionCheck::Error("cancelled")
        ));
        assert!(matches!(
            check_update_cancellable(&CliQuery::default(), &cancel)
                .unwrap_err()
                .code,
            crate::domain::ErrorCode::Cancelled
        ));
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "显式用本机已核实SHA256的官方Codex 0.162.1验证清空环境的受控探测，不安装或修改该CLI"]
    fn windows_managed_codex_probe_matches_official_binary_and_rejects_wrong_version() {
        let path = PathBuf::from(
            env::var_os("AGENT_DOCK_CLI_VERSION_PROBE_PATH").expect("需要已核实原生CLI绝对路径"),
        );
        assert!(path.is_absolute());
        let root = PathBuf::from(
            env::var_os("AGENT_DOCK_CLI_VERSION_PROBE_ROOT").expect("需要隔离验证目录"),
        );
        assert!(root.is_absolute());
        let directory = root.join("native-version-probe");
        fs::create_dir(&directory).unwrap();
        let copied_path = directory.join("codex.exe");
        // 已安装入口可能是更新器链接；只复制其正文，完整摘要通过前绝不执行。
        let source = fs::File::open(&path).unwrap();
        assert_eq!(source.metadata().unwrap().len(), 333_479_728);
        let mut copied = crate::platform::private_file::create(&copied_path).unwrap();
        assert_eq!(
            std::io::copy(&mut source.take(333_479_729), &mut copied).unwrap(),
            333_479_728
        );
        copied.sync_all().unwrap();
        drop(copied);
        let path = copied_path;
        let _file = crate::platform::filesystem::open_checked_file(&path, false, false).unwrap();
        assert_eq!(
            crate::platform::filesystem::sha256_file(&path).unwrap(),
            "dd13bdb162a184fa04039488b234a8258ef9b76f84e926c505d5742b19249a6a"
        );
        let cancel = tokio_util::sync::CancellationToken::new();
        verify_codex_release_version(&path, "0.162.1", &cancel).unwrap();
        assert!(matches!(
            verify_codex_release_version(&path, "0.162.2", &cancel)
                .unwrap_err()
                .code,
            crate::domain::ErrorCode::RuntimeUnconfirmed
        ));
        cancel.cancel();
        assert!(matches!(
            verify_codex_release_version(&path, "0.162.1", &cancel)
                .unwrap_err()
                .code,
            crate::domain::ErrorCode::Cancelled
        ));
        fs::write(root.join("native-probe-report.json"), serde_json::to_vec_pretty(&serde_json::json!({
            "version":"0.162.1", "sha256":"dd13bdb162a184fa04039488b234a8258ef9b76f84e926c505d5742b19249a6a",
            "matchingVersionPassed":true,"wrongVersionRejected":true,"cancelBeforeSpawnRejected":true,
            "probeOnly":true,"installed":false,"selected":false
        })).unwrap()).unwrap();
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "由 verify-gemini-native.mjs 提供隔离目录和真实 Node 后显式执行"]
    fn windows_version_probe_reaps_node_descendants_on_timeout_and_parent_exit() {
        use std::os::windows::{io::AsRawHandle, process::CommandExt};
        use windows_sys::Win32::{
            Foundation::{CloseHandle, ERROR_INVALID_PARAMETER, STILL_ACTIVE},
            System::Threading::{
                GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
            },
        };
        let root =
            PathBuf::from(env::var_os("AGENT_DOCK_GEMINI_FIXTURE_ROOT").expect("需要隔离观察目录"));
        assert!(root.is_absolute());
        assert!(env::var_os("AGENT_DOCK_NODE_PATH").is_some());
        let startup_marker = root.join("startup-after-job.txt");
        let job = VersionJob::new().unwrap();
        let mut suspended = Command::new(env::var_os("AGENT_DOCK_NODE_PATH").unwrap());
        suspended
            .args([
                "-e",
                "require('node:fs').writeFileSync(process.argv[1], 'started')",
            ])
            .arg(&startup_marker)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(
                windows_sys::Win32::System::Threading::CREATE_SUSPENDED
                    | windows_sys::Win32::System::Threading::CREATE_NO_WINDOW,
            );
        let mut child = suspended.spawn().unwrap();
        thread::sleep(Duration::from_millis(100));
        assert!(!startup_marker.exists(), "Job 绑定前不应执行启动代码");
        job.assign_and_resume(&child).unwrap();
        let mut belongs_to_job = 0;
        assert_ne!(
            unsafe {
                windows_sys::Win32::System::JobObjects::IsProcessInJob(
                    child.as_raw_handle(),
                    job.0,
                    &mut belongs_to_job,
                )
            },
            0
        );
        assert_ne!(belongs_to_job, 0);
        let startup_deadline = Instant::now() + Duration::from_secs(3);
        let startup_status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if Instant::now() >= startup_deadline {
                drop(job);
                let _ = child.wait();
                panic!("挂起启动观察超过预算");
            }
            thread::sleep(Duration::from_millis(10));
        };
        assert!(startup_status.success());
        assert_eq!(fs::read(&startup_marker).unwrap(), b"started");
        drop(job);
        let slow_launcher = root.join("slow-version.cmd");
        fs::write(&slow_launcher, "@echo off\r\n\"%AGENT_DOCK_NODE_PATH%\" \"%~dp0slow-version.cjs\" \"%~dp0slow-child.pid\"\r\n").unwrap();
        fs::write(root.join("slow-version.cjs"), "require('node:fs').writeFileSync(process.argv[2], String(process.pid)); setInterval(() => {}, 1000);").unwrap();
        let started_at = Instant::now();
        assert!(matches!(
            read_version(&slow_launcher, Duration::from_secs(1), None),
            VersionCheck::Error("timeout")
        ));
        assert!(started_at.elapsed() < Duration::from_secs(5));
        let slow_pid: u32 = fs::read_to_string(root.join("slow-child.pid"))
            .unwrap()
            .parse()
            .unwrap();

        fs::remove_file(root.join("slow-child.pid")).unwrap();
        let cancel = tokio_util::sync::CancellationToken::new();
        let cancellation = cancel.clone();
        let marker = root.join("slow-child.pid");
        let cancel_thread = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(3);
            while !marker.exists() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(10));
            }
            let started = marker.exists();
            cancellation.cancel();
            started
        });
        let started_at = Instant::now();
        assert!(matches!(
            read_version(&slow_launcher, Duration::from_secs(30), Some(&cancel)),
            VersionCheck::Error("cancelled")
        ));
        assert!(
            cancel_thread.join().unwrap(),
            "取消观察前必须已启动真实Node后代"
        );
        assert!(started_at.elapsed() < Duration::from_secs(5));
        let cancelled_pid: u32 = fs::read_to_string(root.join("slow-child.pid"))
            .unwrap()
            .parse()
            .unwrap();

        let detached_launcher = root.join("parent-exit.cmd");
        fs::write(&detached_launcher, "@echo off\r\n\"%AGENT_DOCK_NODE_PATH%\" \"%~dp0parent-exit.cjs\" \"%~dp0descendant.pid\"\r\n").unwrap();
        fs::write(root.join("parent-exit.cjs"), "const child = require('node:child_process').spawn(process.execPath, ['-e', 'setInterval(() => {}, 1000)'], {stdio: 'inherit', windowsHide: true}); require('node:fs').writeFileSync(process.argv[2], String(child.pid)); child.unref(); console.log('0.64.0');").unwrap();
        let started_at = Instant::now();
        assert!(
            matches!(read_version(&detached_launcher, Duration::from_secs(3), None), VersionCheck::Version(version) if version == "0.64.0")
        );
        assert!(started_at.elapsed() < Duration::from_secs(5));
        let descendant_pid: u32 = fs::read_to_string(root.join("descendant.pid"))
            .unwrap()
            .parse()
            .unwrap();
        for pid in [slow_pid, cancelled_pid, descendant_pid] {
            let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
            if handle.is_null() {
                assert_eq!(
                    std::io::Error::last_os_error().raw_os_error(),
                    Some(ERROR_INVALID_PARAMETER as i32),
                    "只允许把已不存在的 PID 视为已回收"
                );
                continue;
            }
            let deadline = Instant::now() + Duration::from_secs(1);
            let has_exited = loop {
                let mut exit_code = STILL_ACTIVE as u32;
                let queried = unsafe { GetExitCodeProcess(handle, &mut exit_code) };
                if queried == 0 {
                    break false;
                }
                if exit_code != STILL_ACTIVE as u32 {
                    break true;
                }
                if Instant::now() >= deadline {
                    break false;
                }
                thread::sleep(Duration::from_millis(10));
            };
            unsafe {
                CloseHandle(handle);
            }
            assert!(has_exited, "版本探测结束后 Node 后代仍在运行");
        }
        fs::write(root.join("cli-process-report.json"), br#"{"suspendedUntilJobAssigned":true,"timeoutEnforced":true,"timeoutNodeReaped":true,"cancelledNodeReaped":true,"parentExitDescendantReaped":true,"pipesClosedWithinBudget":true}"#).unwrap();
    }

    #[test]
    fn query_rejects_unbounded_limit_and_malformed_cursor() {
        assert!(
            CliQuery {
                executable: None,
                candidate_path_id: None,
                cursor: None,
                limit: 0
            }
            .validate()
            .is_err()
        );
        assert!(
            CliQuery {
                executable: None,
                candidate_path_id: Some("cli/claude_code/abc".into()),
                cursor: None,
                limit: 10,
            }
            .validate()
            .is_err()
        );
        assert!(
            CliQuery {
                executable: None,
                candidate_path_id: None,
                cursor: Some("../".into()),
                limit: 10
            }
            .validate()
            .is_err()
        );
    }
}
