use crate::{
    domain::{CommandError, ErrorCode, skill::SkillInstallFile},
    platform::{AppPaths, filesystem},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DirectoryState {
    Absent,
    Partial,
    Complete,
}

pub(crate) fn inspect_target(
    paths: &AppPaths,
    skill_id: Uuid,
    file_list: &[SkillInstallFile],
) -> Result<DirectoryState, CommandError> {
    verify_directory(&paths.skills_dir)?;
    inspect_directory(&paths.skills_dir.join(skill_id.to_string()), file_list)
}

pub(crate) fn inspect_stage(
    paths: &AppPaths,
    operation_id: Uuid,
    skill_id: Uuid,
    file_list: &[SkillInstallFile],
) -> Result<DirectoryState, CommandError> {
    verify_directory(&paths.skills_dir)?;
    let stage_root = paths
        .skills_dir
        .join(format!(".agent-dock-install-{operation_id}"));
    if !exists(&stage_root)? {
        return Ok(DirectoryState::Absent);
    }
    verify_directory(&stage_root)?;
    for entry in fs::read_dir(&stage_root).map_err(|_| conflict("stage_unreadable"))? {
        let entry = entry.map_err(|_| conflict("stage_unreadable"))?;
        if entry.file_name() != skill_id.to_string().as_str() {
            return Err(conflict("stage_extra_entry"));
        }
    }
    inspect_directory(&stage_root.join(skill_id.to_string()), file_list)
}

pub(crate) fn path_exists(path: &Path) -> Result<bool, CommandError> {
    exists(path)
}

pub(crate) fn discard_stage(
    paths: &AppPaths,
    operation_id: Uuid,
    skill_id: Uuid,
    file_list: &[SkillInstallFile],
) -> Result<(), CommandError> {
    inspect_stage(paths, operation_id, skill_id, file_list)?;
    let stage_root = paths
        .skills_dir
        .join(format!(".agent-dock-install-{operation_id}"));
    if !exists(&stage_root)? {
        return Ok(());
    }
    // 删除前核实解析后的绝对目录仍是固定 Skills 根目录下的本次操作目录。
    let skills_root = paths
        .skills_dir
        .canonicalize()
        .map_err(|_| conflict("skills_root_unreadable"))?;
    let resolved_stage = stage_root
        .canonicalize()
        .map_err(|_| conflict("stage_unreadable"))?;
    if resolved_stage != skills_root.join(format!(".agent-dock-install-{operation_id}")) {
        return Err(conflict("stage_path_changed"));
    }
    inspect_stage(paths, operation_id, skill_id, file_list)?;
    fs::remove_dir_all(&resolved_stage).map_err(|_| conflict("stage_cleanup_failed"))?;
    filesystem::sync_directory(&paths.skills_dir)
}

pub(crate) fn publish_stage(
    paths: &AppPaths,
    operation_id: Uuid,
    skill_id: Uuid,
    file_list: &[SkillInstallFile],
) -> Result<(), CommandError> {
    if inspect_target(paths, skill_id, file_list)? != DirectoryState::Absent
        || inspect_stage(paths, operation_id, skill_id, file_list)? != DirectoryState::Complete
    {
        return Err(conflict("publish_state_changed"));
    }
    let stage_root = paths
        .skills_dir
        .join(format!(".agent-dock-install-{operation_id}"));
    fs::rename(
        stage_root.join(skill_id.to_string()),
        paths.skills_dir.join(skill_id.to_string()),
    )
    .map_err(|_| conflict("publish_uncertain"))?;
    filesystem::sync_directory(&paths.skills_dir)
}

fn inspect_directory(
    root: &Path,
    file_list: &[SkillInstallFile],
) -> Result<DirectoryState, CommandError> {
    if !exists(root)? {
        return Ok(DirectoryState::Absent);
    }
    verify_directory(root)?;
    let file_map = file_list
        .iter()
        .map(|file| (file.relative_path.as_str(), file))
        .collect::<BTreeMap<_, _>>();
    let mut directory_set = BTreeSet::new();
    for path in file_map.keys() {
        let mut parent = *path;
        while let Some((prefix, _)) = parent.rsplit_once('/') {
            directory_set.insert(prefix);
            parent = prefix;
        }
    }
    let mut pending_list = vec![root.to_path_buf()];
    let mut found_count = 0;
    let mut directory_count = 0;
    while let Some(directory) = pending_list.pop() {
        verify_directory(&directory)?;
        for entry in fs::read_dir(&directory).map_err(|_| conflict("directory_unreadable"))? {
            let path = entry.map_err(|_| conflict("entry_unreadable"))?.path();
            let metadata = fs::symlink_metadata(&path).map_err(|_| conflict("entry_unreadable"))?;
            reject_link(&metadata)?;
            let relative = path
                .strip_prefix(root)
                .map_err(|_| conflict("path_outside_root"))?
                .to_str()
                .ok_or_else(|| conflict("path_encoding"))?
                .replace('\\', "/");
            if metadata.is_dir() {
                if !directory_set.contains(relative.as_str()) {
                    return Err(conflict("extra_directory"));
                }
                directory_count += 1;
                if directory_count > 10_000 * 32 {
                    return Err(conflict("directory_limit"));
                }
                pending_list.push(path);
            } else {
                let expected = file_map
                    .get(relative.as_str())
                    .ok_or_else(|| conflict("extra_file"))?;
                if !metadata.is_file()
                    || metadata.len() != expected.size
                    || filesystem::sha256_file(&path)? != expected.content_hash
                {
                    return Err(conflict("file_changed"));
                }
                found_count += 1;
            }
        }
    }
    Ok(if found_count == file_list.len() {
        DirectoryState::Complete
    } else {
        DirectoryState::Partial
    })
}

fn exists(path: &Path) -> Result<bool, CommandError> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(conflict("path_unreadable")),
    }
}

fn verify_directory(path: &Path) -> Result<(), CommandError> {
    let metadata = fs::symlink_metadata(path).map_err(|_| conflict("directory_unreadable"))?;
    reject_link(&metadata)?;
    if !metadata.is_dir() {
        return Err(conflict("entry_not_directory"));
    }
    Ok(())
}

fn reject_link(metadata: &fs::Metadata) -> Result<(), CommandError> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return Err(conflict("reparse_point"));
        }
    }
    if metadata.file_type().is_symlink() {
        return Err(conflict("symlink"));
    }
    Ok(())
}

fn conflict(code: &str) -> CommandError {
    CommandError {
        code: ErrorCode::PathConflict,
        message: "Skill 安装恢复校验失败，文件保持原样".into(),
        retryable: false,
        operation_id: None,
        details: serde_json::json!({"issueCode": code}),
    }
}
