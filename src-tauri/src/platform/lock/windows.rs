use crate::domain::{CommandError, ErrorCode};
use std::{
    os::windows::io::OwnedHandle,
    path::{Component, Path, Prefix},
};
use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;

// GetDriveTypeW 文档将本地固定磁盘定义为返回值 3。
const DRIVE_FIXED: u32 = 3;

/// 命名对象只协调本机；网络卷不能退回本副本的锁文件假装跨机器互斥。
pub(super) fn require_local_fixed_volume(path: &Path) -> Result<(), CommandError> {
    let drive = match path.components().next() {
        Some(Component::Prefix(prefix)) => match prefix.kind() {
            Prefix::Disk(drive) | Prefix::VerbatimDisk(drive) => drive,
            _ => return Err(unsupported_volume()),
        },
        _ => return Err(unsupported_volume()),
    };
    let root = [
        drive.to_ascii_uppercase() as u16,
        b':' as u16,
        b'\\' as u16,
        0,
    ];
    if unsafe { GetDriveTypeW(root.as_ptr()) } != DRIVE_FIXED {
        return Err(unsupported_volume());
    }
    Ok(())
}

pub(super) fn acquire_shared(normalized_target_path: &str) -> Result<OwnedHandle, CommandError> {
    let name = format!(
        "Global\\AgentDock.Target.v1.{}",
        crate::platform::filesystem::sha256_bytes(normalized_target_path.as_bytes())
    );
    let name_array: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
    super::super::private_file::create_target_mutex(&name_array).map_err(|error| {
        if error.kind() == std::io::ErrorKind::WouldBlock {
            CommandError::new(
                ErrorCode::LockBusy,
                "目标文件正在由其他 Agent Dock 实例发布",
            )
        } else {
            CommandError::new(ErrorCode::PermissionDenied, "无法取得或核实跨副本目标锁")
        }
    })
}

fn unsupported_volume() -> CommandError {
    CommandError::new(
        ErrorCode::UnsupportedVersion,
        "当前目标卷不具备已核实的本机跨副本锁能力",
    )
}
