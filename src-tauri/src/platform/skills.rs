use crate::{
    domain::{CommandError, ErrorCode},
    platform::{AppPaths, filesystem::sha256_bytes},
};
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
};
use uuid::Uuid;

const MAX_SKILL_FILES: usize = 10_000;
const MAX_SKILL_FILE_BYTES: u64 = 8 * 1024 * 1024;
const MAX_SKILL_TOTAL_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct ScannedSkill {
    pub skill_id: Uuid,
    pub name: String,
    pub install_path: String,
    pub content_hash: String,
}

#[derive(Debug, Clone)]
pub struct SkillScanIssue {
    pub relative_path: String,
    pub code: String,
}

#[derive(Debug, Clone)]
pub struct SkillScanReport {
    pub skill_list: Vec<ScannedSkill>,
    pub issue_list: Vec<SkillScanIssue>,
}

pub fn scan_local_skills(paths: &AppPaths) -> Result<SkillScanReport, CommandError> {
    let mut skill_list = Vec::new();
    let mut issue_list = Vec::new();
    let entry_list = fs::read_dir(&paths.skills_dir)
        .map_err(|_| CommandError::new(ErrorCode::PermissionDenied, "无法读取固定 Skills 目录"))?;
    for entry in entry_list {
        let entry = entry.map_err(|_| {
            CommandError::new(ErrorCode::PermissionDenied, "无法读取 Skills 目录项")
        })?;
        let path = entry.path();
        let relative_path = relative_path(&paths.skills_dir, &path)?;
        let metadata = fs::symlink_metadata(&path)
            .map_err(|_| CommandError::new(ErrorCode::PermissionDenied, "无法核实 Skill 目录项"))?;
        if metadata.file_type().is_symlink() {
            issue_list.push(SkillScanIssue {
                relative_path,
                code: "symlink_rejected".into(),
            });
            continue;
        }
        if !metadata.is_dir() {
            issue_list.push(SkillScanIssue {
                relative_path,
                code: "entry_not_directory".into(),
            });
            continue;
        }
        let Some(skill_id) = path
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| Uuid::parse_str(name).ok())
        else {
            issue_list.push(SkillScanIssue {
                relative_path,
                code: "skill_id_invalid".into(),
            });
            continue;
        };
        match scan_skill_directory(&paths.skills_dir, &path, skill_id) {
            Ok(skill) => skill_list.push(skill),
            Err(issue) => issue_list.push(issue),
        }
    }
    skill_list.sort_by_key(|skill| skill.skill_id);
    issue_list.sort_by(|left, right| left.relative_path.cmp(&right.relative_path));
    Ok(SkillScanReport {
        skill_list,
        issue_list,
    })
}

pub(crate) fn scan_skill_directory(
    skills_root: &Path,
    skill_path: &Path,
    skill_id: Uuid,
) -> Result<ScannedSkill, SkillScanIssue> {
    let mut file_list = Vec::new();
    let mut total_bytes = 0_u64;
    collect_files(
        skills_root,
        skill_path,
        &mut file_list,
        &mut total_bytes,
        skill_path,
        skill_id,
    )?;
    let skill_markdown = file_list
        .iter()
        .find(|file| file.relative_path == format!("{skill_id}/SKILL.md"))
        .ok_or_else(|| SkillScanIssue {
            relative_path: relative_path(skills_root, skill_path).unwrap_or_default(),
            code: "skill_md_missing".into(),
        })?;
    let mut markdown = Vec::new();
    fs::File::open(&skill_markdown.absolute_path)
        .map_err(|_| SkillScanIssue {
            relative_path: skill_markdown.relative_path.clone(),
            code: "skill_md_unreadable".into(),
        })?
        .take(MAX_SKILL_FILE_BYTES + 1)
        .read_to_end(&mut markdown)
        .map_err(|_| SkillScanIssue {
            relative_path: skill_markdown.relative_path.clone(),
            code: "skill_md_unreadable".into(),
        })?;
    if markdown.len() as u64 > MAX_SKILL_FILE_BYTES {
        return Err(SkillScanIssue {
            relative_path: skill_markdown.relative_path.clone(),
            code: "size_limit_exceeded".into(),
        });
    }
    let name = skill_name(&markdown, skill_id, &skill_markdown.relative_path)?;
    file_list.sort_by(|left, right| left.relative_path.cmp(&right.relative_path));
    let manifest = file_list
        .iter()
        .map(|file| format!("{}\0{}\0{}\n", file.relative_path, file.size, file.hash))
        .collect::<String>();
    Ok(ScannedSkill {
        skill_id,
        name,
        install_path: format!("skills/{skill_id}"),
        content_hash: sha256_bytes(manifest.as_bytes()),
    })
}

#[derive(Debug)]
struct ScannedFile {
    absolute_path: PathBuf,
    relative_path: String,
    size: u64,
    hash: String,
}

fn collect_files(
    skills_root: &Path,
    current_path: &Path,
    file_list: &mut Vec<ScannedFile>,
    total_bytes: &mut u64,
    skill_path: &Path,
    skill_id: Uuid,
) -> Result<(), SkillScanIssue> {
    let entry_list = fs::read_dir(current_path).map_err(|_| SkillScanIssue {
        relative_path: relative_path(skills_root, current_path).unwrap_or_default(),
        code: "directory_unreadable".into(),
    })?;
    for entry in entry_list {
        let entry = entry.map_err(|_| SkillScanIssue {
            relative_path: relative_path(skills_root, current_path).unwrap_or_default(),
            code: "directory_unreadable".into(),
        })?;
        let path = entry.path();
        let skill_relative = path
            .strip_prefix(skill_path)
            .ok()
            .and_then(Path::to_str)
            .ok_or_else(|| SkillScanIssue {
                relative_path: relative_path(skills_root, skill_path).unwrap_or_default(),
                code: "path_invalid".into(),
            })?;
        let relative = format!("{skill_id}/{}", skill_relative.replace('\\', "/"));
        let metadata = fs::symlink_metadata(&path).map_err(|_| SkillScanIssue {
            relative_path: relative.clone(),
            code: "entry_unreadable".into(),
        })?;
        if metadata.file_type().is_symlink() {
            return Err(SkillScanIssue {
                relative_path: relative,
                code: "symlink_rejected".into(),
            });
        }
        if metadata.is_dir() {
            collect_files(
                skills_root,
                &path,
                file_list,
                total_bytes,
                skill_path,
                skill_id,
            )?;
            continue;
        }
        if !metadata.is_file() {
            return Err(SkillScanIssue {
                relative_path: relative,
                code: "file_type_unsupported".into(),
            });
        }
        if file_list.len() >= MAX_SKILL_FILES || metadata.len() > MAX_SKILL_FILE_BYTES {
            return Err(SkillScanIssue {
                relative_path: relative,
                code: "size_limit_exceeded".into(),
            });
        }
        *total_bytes = total_bytes.saturating_add(metadata.len());
        if *total_bytes > MAX_SKILL_TOTAL_BYTES {
            return Err(SkillScanIssue {
                relative_path: relative,
                code: "size_limit_exceeded".into(),
            });
        }
        let file = fs::File::open(&path).map_err(|_| SkillScanIssue {
            relative_path: relative.clone(),
            code: "file_unreadable".into(),
        })?;
        let mut bytes = Vec::with_capacity(metadata.len() as usize);
        file.take(MAX_SKILL_FILE_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| SkillScanIssue {
                relative_path: relative.clone(),
                code: "file_unreadable".into(),
            })?;
        if bytes.len() as u64 > MAX_SKILL_FILE_BYTES {
            return Err(SkillScanIssue {
                relative_path: relative,
                code: "size_limit_exceeded".into(),
            });
        }
        if bytes.len() as u64 != metadata.len() {
            return Err(SkillScanIssue {
                relative_path: relative,
                code: "file_changed_during_scan".into(),
            });
        }
        file_list.push(ScannedFile {
            absolute_path: path,
            relative_path: relative,
            size: metadata.len(),
            hash: sha256_bytes(&bytes),
        });
    }
    Ok(())
}

fn skill_name(
    markdown: &[u8],
    skill_id: Uuid,
    relative_path: &str,
) -> Result<String, SkillScanIssue> {
    let text = std::str::from_utf8(markdown).map_err(|_| SkillScanIssue {
        relative_path: relative_path.into(),
        code: "skill_md_not_utf8".into(),
    })?;
    let name = text
        .lines()
        .map(str::trim)
        .find_map(|line| line.strip_prefix("# ").map(str::trim))
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| skill_id.hyphenated().to_string());
    if name.chars().count() > 160 || name.chars().any(char::is_control) {
        return Err(SkillScanIssue {
            relative_path: relative_path.into(),
            code: "skill_name_invalid".into(),
        });
    }
    Ok(name)
}

fn relative_path(root: &Path, path: &Path) -> Result<String, CommandError> {
    path.strip_prefix(root)
        .map_err(|_| CommandError::new(ErrorCode::PathConflict, "Skill 路径超出固定目录"))
        .and_then(|relative| {
            let mut part_list = Vec::new();
            for component in relative.components() {
                let value = component
                    .as_os_str()
                    .to_str()
                    .ok_or_else(|| CommandError::invalid("Skill 路径必须为有效 Unicode"))?;
                if value.is_empty() || value == "." || value == ".." {
                    return Err(CommandError::new(
                        ErrorCode::PathConflict,
                        "Skill 路径包含非法片段",
                    ));
                }
                part_list.push(value);
            }
            Ok(part_list.join("/"))
        })
}
