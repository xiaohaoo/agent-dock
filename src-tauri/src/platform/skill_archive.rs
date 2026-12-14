use crate::{
    domain::{CommandError, ErrorCode},
    platform::filesystem::sha256_bytes,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use std::{
    collections::BTreeMap,
    io::{Cursor, Read},
};
use unicode_normalization::UnicodeNormalization;
use zip::{CompressionMethod, ZipArchive};

const MAX_ARCHIVE_BYTES: usize = 16 * 1024 * 1024;
const MAX_ENTRIES: usize = 10_000;
const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;
const MAX_TOTAL_BYTES: u64 = 64 * 1024 * 1024;

pub(crate) struct SkillArchive {
    pub file_list: Vec<(String, Vec<u8>)>,
    pub executable_path_list: Vec<String>,
    pub root_path: String,
}

pub(crate) fn read_skill_archive(
    archive_base64: &str,
    expected_hash: &str,
    requested_root: Option<&str>,
    mut checkpoint: impl FnMut(u64, u64) -> Result<(), CommandError>,
) -> Result<SkillArchive, CommandError> {
    if archive_base64.len() > MAX_ARCHIVE_BYTES.div_ceil(3) * 4 {
        return Err(CommandError::new(
            ErrorCode::BodyTooLarge,
            "ZIP 文件超过 16 MiB",
        ));
    }
    let byte_array = STANDARD
        .decode(archive_base64)
        .map_err(|_| CommandError::invalid("ZIP 上传编码无效"))?;
    if byte_array.len() > MAX_ARCHIVE_BYTES {
        return Err(CommandError::new(
            ErrorCode::BodyTooLarge,
            "ZIP 文件超过 16 MiB",
        ));
    }
    if sha256_bytes(&byte_array) != expected_hash {
        return Err(CommandError::new(
            ErrorCode::ExternalModified,
            "ZIP 文件 SHA-256 不匹配，请重新选择文件",
        ));
    }
    let entry_count = validate_zip_footer(&byte_array)?;
    let mut archive = ZipArchive::new(Cursor::new(byte_array))
        .map_err(|_| unsupported("无法读取 ZIP 目录，文件可能损坏或格式不受支持"))?;
    if archive.len() == 0 || archive.len() > MAX_ENTRIES {
        return Err(CommandError::new(
            ErrorCode::BodyTooLarge,
            "ZIP 条目数量须为 1～10,000",
        ));
    }
    // zip 库按文件名建立索引，会折叠同名条目，因此必须与原始目录计数核对。
    if archive.len() != entry_count {
        return Err(CommandError::new(
            ErrorCode::PathConflict,
            "ZIP 包含重复条目或目录计数不一致",
        ));
    }
    if archive
        .has_overlapping_files()
        .map_err(|_| unsupported("无法核实 ZIP 条目边界"))?
    {
        return Err(unsupported("ZIP 包含重叠条目"));
    }
    let progress_total = (archive.len() * 2) as u64;
    let mut path_map = BTreeMap::new();
    let mut directory_case_map = BTreeMap::new();
    let mut file_index_list = Vec::new();
    let mut executable_path_set = std::collections::BTreeSet::new();
    let mut total_bytes = 0_u64;
    // 先检查整个目录，连未选中的条目也不能包含越界路径或链接。
    for index in 0..archive.len() {
        checkpoint(index as u64, progress_total)?;
        let entry = archive
            .by_index_raw(index)
            .map_err(|_| unsupported("无法读取 ZIP 条目"))?;
        // zip crate 已按 ZIP 的 UTF-8 标记或传统编码解码文件名；后续仍会执行完整的相对路径校验。
        let name = entry.name();
        let is_directory = entry.is_dir();
        let path = if is_directory {
            name.strip_suffix('/').unwrap_or(name)
        } else {
            name
        };
        validate_archive_path(path)?;
        let unix_mode = entry.unix_mode().unwrap_or(0);
        let mode = unix_mode & 0o170000;
        if entry.encrypted()
            || !matches!(
                entry.compression(),
                CompressionMethod::Stored | CompressionMethod::Deflated
            )
            || !matches!(mode, 0 | 0o100000 | 0o040000)
            || (mode == 0o040000 && !is_directory)
            || (mode == 0o100000 && is_directory)
            || (is_directory && entry.size() != 0)
        {
            return Err(unsupported("ZIP 含加密、链接、特殊文件或不支持的压缩方法"));
        }
        let normalized_path = path.nfc().flat_map(char::to_lowercase).collect::<String>();
        if path_map.insert(normalized_path, is_directory).is_some() {
            return Err(CommandError::new(
                ErrorCode::PathConflict,
                "ZIP 包含重复或大小写冲突路径",
            ));
        }
        let mut directory = if is_directory {
            Some(path)
        } else {
            path.rsplit_once('/').map(|(prefix, _)| prefix)
        };
        while let Some(prefix) = directory {
            if directory_case_map
                .insert(
                    prefix
                        .nfc()
                        .flat_map(char::to_lowercase)
                        .collect::<String>(),
                    prefix.to_owned(),
                )
                .is_some_and(|previous| previous != prefix)
            {
                return Err(CommandError::new(
                    ErrorCode::PathConflict,
                    "ZIP 包含大小写冲突目录",
                ));
            }
            directory = prefix.rsplit_once('/').map(|(parent, _)| parent);
        }
        if !is_directory {
            if unix_mode & 0o111 != 0 {
                executable_path_set.insert(path.to_owned());
            }
            total_bytes = total_bytes.saturating_add(entry.size());
            if entry.size() > MAX_FILE_BYTES || total_bytes > MAX_TOTAL_BYTES {
                return Err(CommandError::new(
                    ErrorCode::BodyTooLarge,
                    "ZIP 解压内容超过单文件 8 MiB 或总计 64 MiB",
                ));
            }
            file_index_list.push((index, path.to_owned(), entry.size()));
        }
    }
    for path in path_map.keys() {
        let mut parent = path.as_str();
        while let Some((prefix, _)) = parent.rsplit_once('/') {
            if path_map.get(prefix) == Some(&false) {
                return Err(CommandError::new(
                    ErrorCode::PathConflict,
                    "ZIP 文件与目录路径冲突",
                ));
            }
            parent = prefix;
        }
    }
    let candidate_list = file_index_list
        .iter()
        .filter_map(|(_, path, _)| {
            if path == "SKILL.md" {
                Some("")
            } else {
                path.strip_suffix("/SKILL.md")
            }
        })
        .collect::<Vec<_>>();
    let root_path = if let Some(root) = requested_root {
        validate_archive_path(root)?;
        if !candidate_list.contains(&root) {
            return Err(unsupported("指定 ZIP 目录缺少 SKILL.md"));
        }
        root.to_owned()
    } else if candidate_list.contains(&"") {
        String::new()
    } else if let [root] = candidate_list.as_slice() {
        (*root).to_owned()
    } else {
        return Err(unsupported(
            "ZIP 中没有唯一 Skill，请填写包含 SKILL.md 的相对目录",
        ));
    };
    let mut file_list = Vec::new();
    let mut executable_path_list = Vec::new();
    let mut actual_total = 0_u64;
    // 所有文件均解码并验证 CRC；只有选中的根目录进入实体暂存。
    for (offset, (index, path, expected_size)) in file_index_list.iter().enumerate() {
        checkpoint((archive.len() + offset) as u64, progress_total)?;
        let mut entry = archive
            .by_index(*index)
            .map_err(|_| unsupported("ZIP 文件内容不受支持"))?;
        let mut bytes = Vec::new();
        (&mut entry)
            .take(MAX_FILE_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| unsupported("ZIP 解压或 CRC 校验失败"))?;
        actual_total = actual_total.saturating_add(bytes.len() as u64);
        if bytes.len() as u64 > MAX_FILE_BYTES || actual_total > MAX_TOTAL_BYTES {
            return Err(CommandError::new(
                ErrorCode::BodyTooLarge,
                "ZIP 实际解压大小超限",
            ));
        }
        if bytes.len() as u64 != *expected_size {
            return Err(unsupported("ZIP 声明大小与实际内容不一致"));
        }
        let relative_path = if root_path.is_empty() {
            Some(path.as_str())
        } else {
            path.strip_prefix(&format!("{root_path}/"))
        };
        if let Some(relative_path) = relative_path {
            if executable_path_set.contains(path) {
                executable_path_list.push(relative_path.to_owned());
            }
            file_list.push((relative_path.to_owned(), bytes));
        }
    }
    checkpoint(progress_total, progress_total)?;
    file_list.sort_by(|left, right| left.0.cmp(&right.0));
    executable_path_list.sort();
    Ok(SkillArchive {
        file_list,
        executable_path_list,
        root_path,
    })
}

fn validate_archive_path(path: &str) -> Result<(), CommandError> {
    if path.is_empty()
        || path.len() > 512
        || path.split('/').count() > 32
        || path.chars().any(char::is_control)
        || path.contains(['\\', ':', '<', '>', '"', '|', '?', '*'])
        || path.split('/').any(|part| {
            let stem = part
                .split('.')
                .next()
                .unwrap_or("")
                .trim_end_matches(' ')
                .to_ascii_uppercase();
            part.is_empty()
                || part == "."
                || part == ".."
                || part.chars().count() > 240
                || part.ends_with(['.', ' '])
                || matches!(
                    stem.as_str(),
                    "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" | "CLOCK$"
                )
                || ((stem.starts_with("COM") || stem.starts_with("LPT"))
                    && stem.len() == 4
                    && matches!(stem.as_bytes()[3], b'1'..=b'9'))
        })
    {
        return Err(CommandError::new(
            ErrorCode::PathConflict,
            "ZIP 路径不符合跨平台相对路径规则",
        ));
    }
    Ok(())
}

fn unsupported(message: &str) -> CommandError {
    CommandError::new(ErrorCode::UnsupportedFormat, message)
}

pub(crate) fn validate_zip_footer(byte_array: &[u8]) -> Result<usize, CommandError> {
    let start = byte_array.len().saturating_sub(65_557);
    let footer_offset = byte_array[start..]
        .windows(4)
        .enumerate()
        .rev()
        .find_map(|(offset, part)| {
            let absolute_offset = start + offset;
            let footer = byte_array.get(absolute_offset..absolute_offset + 22)?;
            let comment_size = u16::from_le_bytes([footer[20], footer[21]]) as usize;
            (part == b"PK\x05\x06" && absolute_offset + 22 + comment_size == byte_array.len())
                .then_some(absolute_offset)
        })
        .ok_or_else(|| unsupported("ZIP 缺少完整目录尾记录"))?;
    let footer = byte_array
        .get(footer_offset..footer_offset + 22)
        .ok_or_else(|| unsupported("ZIP 尾记录不完整"))?;
    let read_u16 = |offset| u16::from_le_bytes([footer[offset], footer[offset + 1]]) as usize;
    let read_u32 = |offset| {
        u32::from_le_bytes([
            footer[offset],
            footer[offset + 1],
            footer[offset + 2],
            footer[offset + 3],
        ]) as u64
    };
    let count = read_u16(10);
    if read_u16(4) != 0
        || read_u16(6) != 0
        || read_u16(8) != count
        || count == 0xffff
        || footer_offset + 22 + read_u16(20) != byte_array.len()
        || read_u32(12).checked_add(read_u32(16)) != Some(footer_offset as u64)
        || !byte_array.starts_with(b"PK\x03\x04")
    {
        return Err(unsupported(
            "仅支持完整的单卷标准 ZIP，不支持 ZIP64、自解压包或额外尾部内容",
        ));
    }
    if count == 0 || count > MAX_ENTRIES {
        return Err(CommandError::new(
            ErrorCode::BodyTooLarge,
            "ZIP 条目数量须为 1～10,000",
        ));
    }
    Ok(count)
}
