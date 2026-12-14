use super::{AppPaths, filesystem};
use crate::domain::{CommandError, ErrorCode, portable_snapshot::*};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Read,
    path::Path,
};
use uuid::Uuid;

pub(crate) struct CapturedSkill {
    pub file_list: Vec<PortableSkillFile>,
    pub content_map: BTreeMap<String, Vec<u8>>,
}

/// 仅从固定 Skill 身份重建路径，不接受数据库提供的设备路径。
pub(crate) fn capture_skill(
    paths: &AppPaths,
    skill_id: Uuid,
    expected_hash: &str,
    remaining_files: usize,
    remaining_bytes: u64,
    mut checkpoint: impl FnMut() -> Result<(), CommandError>,
) -> Result<CapturedSkill, CommandError> {
    if skill_id.is_nil()
        || paths.skills_dir != paths.config_dir.join("skills")
        || paths.config_dir != paths.executable_dir.join("config")
    {
        return Err(CommandError::new(
            ErrorCode::PathConflict,
            "快照 Skills 根目录不符合固定布局",
        ));
    }
    checkpoint()?;
    for ancestor in paths.skills_dir.ancestors() {
        checkpoint()?;
        directory(ancestor)?;
    }
    let root = paths.skills_dir.join(skill_id.to_string());
    let mut pending_list = vec![root.clone()];
    let mut file_list = Vec::new();
    let mut content_map = BTreeMap::new();
    let mut total_bytes = 0_u64;
    let mut entry_count = 0_usize;
    while let Some(current) = pending_list.pop() {
        checkpoint()?;
        directory(&current)?;
        for entry in fs::read_dir(&current).map_err(|_| unreadable())? {
            checkpoint()?;
            entry_count += 1;
            if entry_count > 20_000 {
                return Err(limit());
            }
            let path = entry.map_err(|_| unreadable())?.path();
            let relative_path = path
                .strip_prefix(&root)
                .ok()
                .and_then(Path::to_str)
                .ok_or_else(unreadable)?
                .replace('\\', "/");
            validate_relative_path(&relative_path)?;
            let metadata = fs::symlink_metadata(&path).map_err(|_| unreadable())?;
            reject_link(&metadata)?;
            if metadata.is_dir() {
                pending_list.push(path);
                continue;
            }
            if !metadata.is_file() {
                return Err(CommandError::new(
                    ErrorCode::PathConflict,
                    "快照资源不是普通文件",
                ));
            }
            if file_list.len() >= remaining_files
                || metadata.len() > MAX_RESOURCE_FILE_BYTES
                || metadata.len() > remaining_bytes.saturating_sub(total_bytes)
            {
                return Err(limit());
            }
            // 同一已核实句柄读取、取执行位和计算哈希，避免在不同路径读取之间拼接内容。
            let mut file = filesystem::open_checked_file(&path, false, false)?;
            let before = file.metadata().map_err(|_| unreadable())?;
            if before.len() > MAX_RESOURCE_FILE_BYTES
                || before.len() > remaining_bytes.saturating_sub(total_bytes)
            {
                return Err(limit());
            }
            let mut content = Vec::new();
            (&mut file)
                .take(MAX_RESOURCE_FILE_BYTES + 1)
                .read_to_end(&mut content)
                .map_err(|_| unreadable())?;
            checkpoint()?;
            let after = file.metadata().map_err(|_| unreadable())?;
            if content.len() as u64 != before.len()
                || before.len() != after.len()
                || before.modified().ok() != after.modified().ok()
                || executable(&before) != executable(&after)
            {
                return Err(changed());
            }
            total_bytes += content.len() as u64;
            let descriptor = PortableSkillFile {
                relative_path,
                size: content.len() as u64,
                sha256: filesystem::sha256_bytes(&content),
                is_executable: executable(&after),
            };
            content_map.insert(descriptor.archive_path(skill_id), content);
            file_list.push(descriptor);
        }
    }
    file_list.sort_by(|left, right| left.relative_path.cmp(&right.relative_path));
    checkpoint()?;
    validate_file_list(&file_list)?;
    if !file_list
        .iter()
        .any(|file| file.relative_path == "SKILL.md")
        || skill_content_hash(skill_id, &file_list) != expected_hash
    {
        return Err(changed());
    }
    checkpoint()?;
    Ok(CapturedSkill {
        file_list,
        content_map,
    })
}

fn validate_file_list(file_list: &[PortableSkillFile]) -> Result<(), CommandError> {
    // Windows 和原生 Skills 同步按不区分大小写的文件身份处理；源目录即使在
    // 大小写敏感的文件系统上允许同名文件，也不能把歧义路径写入可移植快照。
    let mut folded_path_set = BTreeSet::new();
    if file_list
        .iter()
        .any(|file| !folded_path_set.insert(file.relative_path.to_lowercase()))
    {
        return Err(CommandError::new(
            ErrorCode::PathConflict,
            "快照资源存在大小写冲突路径",
        ));
    }
    Ok(())
}

fn directory(path: &Path) -> Result<(), CommandError> {
    let metadata = fs::symlink_metadata(path).map_err(|_| unreadable())?;
    reject_link(&metadata)?;
    if !metadata.is_dir() {
        return Err(CommandError::new(
            ErrorCode::PathConflict,
            "快照资源父路径不是目录",
        ));
    }
    Ok(())
}
fn reject_link(metadata: &fs::Metadata) -> Result<(), CommandError> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return Err(CommandError::new(
                ErrorCode::PathConflict,
                "快照资源拒绝重解析点",
            ));
        }
    }
    if metadata.file_type().is_symlink() {
        return Err(CommandError::new(
            ErrorCode::PathConflict,
            "快照资源拒绝符号链接",
        ));
    }
    Ok(())
}
pub(super) fn executable(metadata: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        false
    }
}
fn unreadable() -> CommandError {
    CommandError::new(
        ErrorCode::PermissionDenied,
        "无法核实或读取固定目录中的快照资源",
    )
}
fn limit() -> CommandError {
    CommandError::new(ErrorCode::BodyTooLarge, "快照资源数量或大小超限")
}
fn changed() -> CommandError {
    CommandError::new(
        ErrorCode::ExternalModified,
        "Skill 实体与数据库哈希不一致，快照未生成，请重新扫描",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str) -> PortableSkillFile {
        PortableSkillFile {
            relative_path: path.into(),
            size: 0,
            sha256: "0".repeat(64),
            is_executable: false,
        }
    }

    #[test]
    fn file_list_rejects_case_collisions() {
        let error =
            validate_file_list(&[file("scripts/Run.sh"), file("scripts/run.sh")]).unwrap_err();
        assert!(matches!(error.code, ErrorCode::PathConflict));
    }

    #[test]
    fn file_list_accepts_distinct_paths() {
        validate_file_list(&[file("SKILL.md"), file("scripts/run.sh")]).unwrap();
    }
}
