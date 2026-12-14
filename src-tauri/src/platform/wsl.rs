use crate::domain::wsl::{
    WslDiscoveryView, WslDistributionView, WslPathPreviewRequest, WslPathPreviewView,
};
use std::{
    io::Read,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const WSL_DISCOVERY_TIMEOUT: Duration = Duration::from_secs(5);
const WSL_OUTPUT_LIMIT: u64 = 1024 * 1024;

/// 仅执行固定的发行版列表命令；不会启动发行版、读取 Linux 文件或写入配置。
pub fn discover() -> WslDiscoveryView {
    #[cfg(not(windows))]
    {
        return WslDiscoveryView {
            platform: "unsupported".into(),
            status: "unsupported_platform".into(),
            distribution_list: Vec::new(),
            config_path_status: "unverified".into(),
            read_only_reason: "WSL 仅适用于 Windows；当前平台不会执行 WSL 命令".into(),
        };
    }

    #[cfg(windows)]
    {
        let mut child = match Command::new("wsl.exe")
            .args(["--list", "--quiet"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
        {
            Ok(child) => child,
            Err(_) => {
                return unavailable("无法启动 WSL 发现命令");
            }
        };
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let stdout_handle = stdout.map(|reader| thread::spawn(move || read_limited(reader)));
        let stderr_handle = stderr.map(|reader| thread::spawn(move || read_limited(reader)));
        let deadline = Instant::now() + WSL_DISCOVERY_TIMEOUT;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Some(status),
                Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(20)),
                Ok(None) | Err(_) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
            }
        };
        let stdout = stdout_handle
            .and_then(|handle| handle.join().ok())
            .and_then(Result::ok);
        let stderr = stderr_handle
            .and_then(|handle| handle.join().ok())
            .and_then(Result::ok);
        if status.is_none() {
            return unavailable("WSL 发行版发现超时");
        }
        if stdout
            .as_ref()
            .is_some_and(|bytes| bytes.len() > WSL_OUTPUT_LIMIT as usize)
            || stderr
                .as_ref()
                .is_some_and(|bytes| bytes.len() > WSL_OUTPUT_LIMIT as usize)
        {
            return unavailable("WSL 发现输出超过大小限制");
        }
        if !status.is_some_and(|status| status.success()) {
            return unavailable("WSL 发行版列表不可用");
        }
        let Some(stdout) = stdout else {
            return unavailable("WSL 发行版列表为空");
        };
        let distribution_list = parse_distribution_list(&stdout);
        let status = if distribution_list.is_empty() {
            "no_distribution"
        } else {
            "discovered"
        };
        return WslDiscoveryView {
            platform: "windows".into(),
            status: status.into(),
            distribution_list,
            config_path_status: "unverified".into(),
            read_only_reason: "仅发现发行版；Linux 工具路径、配置路径、路径转换和执行归属尚未核实，当前不会读取或写入 WSL 文件".into(),
        };
    }
}

/// 只预览用户明确提供的 Linux 路径转换，不检查工具配置，也不发布文件。
pub fn preview_path(request: &WslPathPreviewRequest) -> WslPathPreviewView {
    #[cfg(not(windows))]
    {
        return WslPathPreviewView {
            status: "unsupported_platform".into(),
            distribution_id: request.distribution_id.clone(),
            linux_path: request.linux_path.clone(),
            windows_path: None,
            read_only_reason: "WSL 仅适用于 Windows；当前平台不会执行路径转换".into(),
        };
    }

    #[cfg(windows)]
    {
        let discovery = discover();
        if !discovery
            .distribution_list
            .iter()
            .any(|item| item.distribution_id == request.distribution_id)
        {
            return WslPathPreviewView {
                status: "distribution_not_found".into(),
                distribution_id: request.distribution_id.clone(),
                linux_path: request.linux_path.clone(),
                windows_path: None,
                read_only_reason: "所选 WSL 发行版不在本次只读发现结果中".into(),
            };
        }
        let mut child = match Command::new("wsl.exe")
            .args([
                "-d",
                request.distribution_id.as_str(),
                "--",
                "wslpath",
                "-w",
                request.linux_path.as_str(),
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
        {
            Ok(child) => child,
            Err(_) => return path_unavailable(request, "无法启动 WSL 路径转换命令"),
        };
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let stdout_handle = stdout.map(|reader| thread::spawn(move || read_limited(reader)));
        let stderr_handle = stderr.map(|reader| thread::spawn(move || read_limited(reader)));
        let deadline = Instant::now() + WSL_DISCOVERY_TIMEOUT;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Some(status),
                Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(20)),
                Ok(None) | Err(_) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
            }
        };
        let stdout = stdout_handle
            .and_then(|handle| handle.join().ok())
            .and_then(Result::ok);
        let _stderr = stderr_handle
            .and_then(|handle| handle.join().ok())
            .and_then(Result::ok);
        if status.is_none() {
            return path_unavailable(request, "WSL 路径转换超时");
        }
        if stdout
            .as_ref()
            .is_some_and(|bytes| bytes.len() > WSL_OUTPUT_LIMIT as usize)
            || !status.is_some_and(|status| status.success())
        {
            return path_unavailable(request, "WSL 路径转换失败，未返回可核实路径");
        }
        let Some(stdout) = stdout else {
            return path_unavailable(request, "WSL 路径转换没有输出");
        };
        let windows_path = parse_windows_path(&stdout);
        let Some(windows_path) = windows_path else {
            return path_unavailable(request, "WSL 路径转换输出无效");
        };
        WslPathPreviewView {
            status: "resolved".into(),
            distribution_id: request.distribution_id.clone(),
            linux_path: request.linux_path.clone(),
            windows_path: Some(windows_path),
            read_only_reason: "仅用于预览路径转换；尚未核实工具配置归属、权限和 WSL 内执行语义"
                .into(),
        }
    }
}

fn parse_windows_path(bytes: &[u8]) -> Option<String> {
    let decoded = decode_output(bytes);
    let mut line_list = decoded
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty());
    let path = line_list.next()?;
    // wslpath 应只返回一个绝对 Windows 路径；多行输出或相对/越界路径不能被当作可用目录。
    if line_list.next().is_some()
        || path.len() > 32_767
        || path.chars().any(char::is_control)
        || path.split(['\\', '/']).any(|part| part == "..")
    {
        return None;
    }
    let bytes = path.as_bytes();
    let is_drive_path = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/');
    let is_unc_path = path.starts_with("\\\\");
    (is_drive_path || is_unc_path).then(|| path.to_owned())
}

#[cfg(windows)]
fn path_unavailable(request: &WslPathPreviewRequest, reason: &str) -> WslPathPreviewView {
    WslPathPreviewView {
        status: "unavailable".into(),
        distribution_id: request.distribution_id.clone(),
        linux_path: request.linux_path.clone(),
        windows_path: None,
        read_only_reason: reason.into(),
    }
}

fn decode_output(bytes: &[u8]) -> String {
    if bytes.len() >= 2 && bytes[0] == 0xff && bytes[1] == 0xfe {
        let units = bytes[2..]
            .chunks_exact(2)
            .map(|chunk| u16::from_le_bytes([chunk[0], chunk[1]]));
        String::from_utf16_lossy(&units.collect::<Vec<_>>())
    } else if bytes.iter().take(64).any(|byte| *byte == 0) {
        let units = bytes
            .chunks_exact(2)
            .map(|chunk| u16::from_le_bytes([chunk[0], chunk[1]]));
        String::from_utf16_lossy(&units.collect::<Vec<_>>())
    } else {
        String::from_utf8_lossy(bytes).into_owned()
    }
}

#[cfg(windows)]
fn unavailable(reason: &str) -> WslDiscoveryView {
    WslDiscoveryView {
        platform: "windows".into(),
        status: "unavailable".into(),
        distribution_list: Vec::new(),
        config_path_status: "unverified".into(),
        read_only_reason: reason.into(),
    }
}

#[cfg(windows)]
fn read_limited<R: Read>(reader: R) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader.take(WSL_OUTPUT_LIMIT + 1).read_to_end(&mut bytes)?;
    Ok(bytes)
}

pub(crate) fn parse_distribution_list(bytes: &[u8]) -> Vec<WslDistributionView> {
    let text = decode_output(bytes);
    let mut seen = std::collections::HashSet::new();
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.chars().any(char::is_control))
        .filter(|line| line.len() <= 128)
        .filter_map(|line| {
            let key = line.to_ascii_lowercase();
            seen.insert(key).then(|| WslDistributionView {
                distribution_id: line.to_owned(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{parse_distribution_list, parse_windows_path};

    #[test]
    fn parses_utf8_distribution_names_and_deduplicates_case_insensitively() {
        let result = parse_distribution_list(b"Ubuntu\r\nubuntu\nDebian\n");
        assert_eq!(
            result
                .into_iter()
                .map(|item| item.distribution_id)
                .collect::<Vec<_>>(),
            vec!["Ubuntu", "Debian"]
        );
    }

    #[test]
    fn parses_utf16le_output_and_rejects_control_lines() {
        let mut bytes = vec![0xff, 0xfe];
        for unit in "Ubuntu\r\nBad\u{0001}\n".encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        let result = parse_distribution_list(&bytes);
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].distribution_id, "Ubuntu");
    }

    #[test]
    fn accepts_only_single_absolute_windows_path_from_wslpath() {
        assert_eq!(
            parse_windows_path(b"C:\\Users\\agent\\.codex\r\n"),
            Some("C:\\Users\\agent\\.codex".into())
        );
        assert_eq!(
            parse_windows_path(br#"\\wsl$\Ubuntu\home\agent"#),
            Some(r#"\\wsl$\Ubuntu\home\agent"#.into())
        );
        for output in [
            b"relative\\path".as_slice(),
            b"C:\\a\\..\\b".as_slice(),
            b"C:\\a\nC:\\b".as_slice(),
            b"not-a-path\0".as_slice(),
        ] {
            assert!(parse_windows_path(output).is_none());
        }
    }
}
