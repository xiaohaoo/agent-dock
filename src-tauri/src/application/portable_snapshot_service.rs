use crate::{
    domain::{
        CommandError, ErrorCode,
        portable_snapshot::*,
        snapshot::{SnapshotManifest, SnapshotManifestObject},
    },
    platform::{AppPaths, filesystem::sha256_bytes, snapshot_resources::capture_skill},
    repository::Database,
};
use std::{
    collections::BTreeMap,
    io::{Cursor, Read, Write},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use zip::{CompressionMethod, ZipArchive, ZipWriter, write::SimpleFileOptions};

const MAX_ARCHIVE_BYTES: usize = 64 * 1024 * 1024;
const MAX_MANIFEST_BYTES: usize = 4 * 1024 * 1024;

pub(crate) struct PortableSnapshotContent {
    pub snapshot: PortableSnapshot,
    pub resource_map: BTreeMap<String, Vec<u8>>,
}

pub(crate) struct PortableSnapshotArchive {
    pub snapshot_id: Uuid,
    pub manifest_sha256: String,
    pub archive_sha256: String,
    pub archive: Vec<u8>,
}

pub(crate) struct PortableSnapshotService;

impl PortableSnapshotService {
    /// 采集后的归档只使用内存正文；最终核对不声称能锁住不协作的外部写入者。
    pub fn capture(
        database: &Database,
        paths: &AppPaths,
        cancel: &CancellationToken,
        mut report: impl FnMut(u64, u64),
    ) -> Result<PortableSnapshotContent, CommandError> {
        checkpoint(cancel)?;
        let mut snapshot = database.collect_portable_metadata()?;
        let initial = serialize(&snapshot)?;
        let total = snapshot.skill_list.len() as u64 * 2 + 2;
        let mut current = 1;
        report(current, total);
        let mut resource_map = BTreeMap::new();
        let mut total_bytes = 0_u64;
        for skill in &mut snapshot.skill_list {
            let captured = capture_skill(
                paths,
                skill.id,
                &skill.content_hash,
                MAX_RESOURCE_FILES - resource_map.len(),
                MAX_RESOURCE_BYTES - total_bytes,
                || checkpoint(cancel),
            )?;
            total_bytes += captured.file_list.iter().map(|file| file.size).sum::<u64>();
            skill.file_list = captured.file_list;
            resource_map.extend(captured.content_map);
            current += 1;
            report(current, total);
        }
        snapshot.validate()?;
        checkpoint(cancel)?;
        // 比较完整白名单内容及 revision，不用各表 MAX(revision) 代替内容一致性。
        if initial != serialize(&database.collect_portable_metadata()?)? {
            return Err(changed());
        }
        for skill in &snapshot.skill_list {
            let verified = capture_skill(
                paths,
                skill.id,
                &skill.content_hash,
                MAX_RESOURCE_FILES,
                MAX_RESOURCE_BYTES,
                || checkpoint(cancel),
            )?;
            if verified.file_list != skill.file_list {
                return Err(changed());
            }
            current += 1;
            report(current, total);
        }
        checkpoint(cancel)?;
        if initial != serialize(&database.collect_portable_metadata()?)? {
            return Err(changed());
        }
        report(total, total);
        checkpoint(cancel)?;
        Ok(PortableSnapshotContent {
            snapshot,
            resource_map,
        })
    }

    pub fn encode(
        content: &PortableSnapshotContent,
        cancel: &CancellationToken,
    ) -> Result<PortableSnapshotArchive, CommandError> {
        checkpoint(cancel)?;
        content.snapshot.validate()?;
        validate_resources(content)?;
        let database_json = serialize(&content.snapshot)?;
        let snapshot_id = Uuid::new_v4();
        let mut manifest = SnapshotManifest {
            format: "ADSN/1".into(),
            snapshot_id,
            created_at: crate::domain::unix_millis()?,
            app_version: env!("CARGO_PKG_VERSION").into(),
            contains_device_paths: false,
            objects: vec![
                SnapshotManifestObject {
                    kind: "database".into(),
                    id: snapshot_id.to_string(),
                    relative_path: "database.json".into(),
                    size: database_json.len() as u64,
                    sha256: sha256_bytes(&database_json),
                    deleted: false,
                    revision: 1,
                },
                SnapshotManifestObject {
                    kind: "resources".into(),
                    id: snapshot_id.to_string(),
                    relative_path: "resources/".into(),
                    size: 0,
                    sha256: sha256_bytes(b""),
                    deleted: false,
                    revision: 1,
                },
            ],
            manifest_sha256: String::new(),
        };
        for skill in &content.snapshot.skill_list {
            for file in &skill.file_list {
                manifest.objects.push(SnapshotManifestObject {
                    kind: "skill_file".into(),
                    id: skill.id.to_string(),
                    relative_path: file.archive_path(skill.id),
                    size: file.size,
                    sha256: file.sha256.clone(),
                    deleted: false,
                    revision: skill.revision,
                });
            }
        }
        manifest.manifest_sha256 = sha256_bytes(&serialize(&manifest)?);
        let manifest_json = serialize(&manifest)?;
        if manifest_json.len() > MAX_MANIFEST_BYTES {
            return Err(too_large());
        }
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        let options = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Deflated)
            .unix_permissions(0o600);
        write_entry(&mut writer, "manifest.json", &manifest_json, options)?;
        write_entry(&mut writer, "database.json", &database_json, options)?;
        writer
            .add_directory(
                "resources/",
                SimpleFileOptions::default().unix_permissions(0o700),
            )
            .map_err(|_| archive_error())?;
        for skill in &content.snapshot.skill_list {
            for file in &skill.file_list {
                checkpoint(cancel)?;
                let path = file.archive_path(skill.id);
                let bytes = content.resource_map.get(&path).ok_or_else(archive_error)?;
                write_entry(
                    &mut writer,
                    &path,
                    bytes,
                    options.unix_permissions(if file.is_executable { 0o700 } else { 0o600 }),
                )?;
            }
        }
        let archive = writer.finish().map_err(|_| archive_error())?.into_inner();
        if archive.len() > MAX_ARCHIVE_BYTES {
            return Err(too_large());
        }
        checkpoint(cancel)?;
        Ok(PortableSnapshotArchive {
            snapshot_id,
            manifest_sha256: manifest.manifest_sha256,
            archive_sha256: sha256_bytes(&archive),
            archive,
        })
    }

    /// 在解析 DTO、引用和每个资源哈希全部成功后才返回；不在文件系统中解压。
    pub fn decode(
        archive: &[u8],
        expected_hash: &str,
        cancel: &CancellationToken,
    ) -> Result<(SnapshotManifest, PortableSnapshotContent), CommandError> {
        checkpoint(cancel)?;
        if archive.len() > MAX_ARCHIVE_BYTES {
            return Err(too_large());
        }
        if sha256_bytes(archive) != expected_hash {
            return Err(changed());
        }
        let entry_count = crate::platform::skill_archive::validate_zip_footer(archive)?;
        let mut zip = ZipArchive::new(Cursor::new(archive)).map_err(|_| archive_error())?;
        if zip.len() != entry_count
            || zip.len() < 3
            || zip.has_overlapping_files().map_err(|_| archive_error())?
        {
            return Err(archive_error());
        }
        let mut content_map = BTreeMap::new();
        let mut mode_map = BTreeMap::new();
        let mut path_set = std::collections::HashSet::new();
        let mut total_resources = 0_u64;
        // 完整目录预检完成前不解压任一正文。
        for index in 0..zip.len() {
            checkpoint(cancel)?;
            let entry = zip.by_index_raw(index).map_err(|_| archive_error())?;
            let name = entry.name();
            let mode = entry.unix_mode().unwrap_or(0);
            let kind = mode & 0o170000;
            if entry.encrypted()
                || !matches!(
                    entry.compression(),
                    CompressionMethod::Stored | CompressionMethod::Deflated
                )
                || !matches!(kind, 0 | 0o100000 | 0o040000)
                || (kind == 0o040000 && !entry.is_dir())
                || (kind == 0o100000 && entry.is_dir())
                || !path_set.insert(name.to_lowercase())
            {
                return Err(archive_error());
            }
            match name {
                "manifest.json" if !entry.is_dir() && entry.size() <= MAX_MANIFEST_BYTES as u64 => {
                }
                "database.json" if !entry.is_dir() && entry.size() <= MAX_DATABASE_BYTES as u64 => {
                }
                "resources/" if entry.is_dir() && entry.size() == 0 => {}
                path if path.starts_with("resources/skills/") && !entry.is_dir() => {
                    validate_relative_path(path)?;
                    if entry.size() > MAX_RESOURCE_FILE_BYTES {
                        return Err(too_large());
                    }
                    total_resources = total_resources
                        .checked_add(entry.size())
                        .ok_or_else(too_large)?;
                    if total_resources > MAX_RESOURCE_BYTES {
                        return Err(too_large());
                    }
                }
                _ => return Err(archive_error()),
            }
        }
        for index in 0..zip.len() {
            checkpoint(cancel)?;
            let mut entry = zip.by_index(index).map_err(|_| archive_error())?;
            let name = entry.name().to_owned();
            let size = entry.size();
            mode_map.insert(name.clone(), entry.unix_mode().unwrap_or(0) & 0o111 != 0);
            let mut bytes = Vec::new();
            (&mut entry)
                .take(size + 1)
                .read_to_end(&mut bytes)
                .map_err(|_| archive_error())?;
            if bytes.len() as u64 != size {
                return Err(archive_error());
            }
            content_map.insert(name, bytes);
        }
        let mut manifest: SnapshotManifest =
            serde_json::from_slice(content_map.get("manifest.json").ok_or_else(archive_error)?)
                .map_err(|_| archive_error())?;
        if manifest.format != "ADSN/1"
            || manifest.snapshot_id.get_version_num() != 4
            || manifest.created_at < 0
            || manifest.app_version.is_empty()
            || manifest.app_version.len() > 128
            || manifest.app_version.chars().any(char::is_control)
            || manifest.contains_device_paths
            || manifest.objects.len() != zip.len() - 1
        {
            return Err(archive_error());
        }
        let manifest_hash = std::mem::take(&mut manifest.manifest_sha256);
        if sha256_bytes(&serialize(&manifest)?) != manifest_hash {
            return Err(changed());
        }
        manifest.manifest_sha256 = manifest_hash;
        let mut manifest_path_set = std::collections::HashSet::new();
        for object in &manifest.objects {
            if object.deleted || !manifest_path_set.insert(object.relative_path.as_str()) {
                return Err(archive_error());
            }
            let bytes = content_map
                .get(&object.relative_path)
                .ok_or_else(archive_error)?;
            if bytes.len() as u64 != object.size || sha256_bytes(bytes) != object.sha256 {
                return Err(changed());
            }
            match object.relative_path.as_str() {
                "database.json"
                    if object.kind == "database"
                        && object.id == manifest.snapshot_id.to_string()
                        && object.revision == 1 => {}
                "resources/"
                    if object.kind == "resources"
                        && object.id == manifest.snapshot_id.to_string()
                        && object.revision == 1 => {}
                path if path.starts_with("resources/skills/") && object.kind == "skill_file" => {}
                _ => return Err(archive_error()),
            }
        }
        let snapshot: PortableSnapshot =
            serde_json::from_slice(content_map.get("database.json").ok_or_else(archive_error)?)
                .map_err(|_| archive_error())?;
        snapshot.validate()?;
        content_map.remove("manifest.json");
        content_map.remove("database.json");
        content_map.remove("resources/");
        let content = PortableSnapshotContent {
            snapshot,
            resource_map: content_map,
        };
        validate_resources(&content)?;
        let object_map = manifest
            .objects
            .iter()
            .map(|object| (object.relative_path.as_str(), object))
            .collect::<BTreeMap<_, _>>();
        for skill in &content.snapshot.skill_list {
            for file in &skill.file_list {
                let path = file.archive_path(skill.id);
                let object = object_map.get(path.as_str()).ok_or_else(archive_error)?;
                if object.id != skill.id.to_string()
                    || object.revision != skill.revision
                    || mode_map.get(&path).copied() != Some(file.is_executable)
                {
                    return Err(archive_error());
                }
            }
        }
        checkpoint(cancel)?;
        Ok((manifest, content))
    }
}

fn validate_resources(content: &PortableSnapshotContent) -> Result<(), CommandError> {
    let mut expected_count = 0;
    for skill in &content.snapshot.skill_list {
        for file in &skill.file_list {
            expected_count += 1;
            let bytes = content
                .resource_map
                .get(&file.archive_path(skill.id))
                .ok_or_else(archive_error)?;
            if bytes.len() as u64 != file.size || sha256_bytes(bytes) != file.sha256 {
                return Err(changed());
            }
        }
    }
    if expected_count != content.resource_map.len() {
        return Err(archive_error());
    }
    Ok(())
}
fn serialize(value: &impl serde::Serialize) -> Result<Vec<u8>, CommandError> {
    serde_json::to_vec(value).map_err(|_| CommandError::internal("完整快照编码失败"))
}
fn write_entry(
    writer: &mut ZipWriter<Cursor<Vec<u8>>>,
    path: &str,
    bytes: &[u8],
    options: SimpleFileOptions,
) -> Result<(), CommandError> {
    writer
        .start_file(path, options)
        .map_err(|_| archive_error())?;
    writer.write_all(bytes).map_err(|_| archive_error())
}
fn checkpoint(cancel: &CancellationToken) -> Result<(), CommandError> {
    if cancel.is_cancelled() {
        return Err(CommandError::new(
            ErrorCode::Cancelled,
            "快照采集或编码已取消",
        ));
    }
    Ok(())
}
fn changed() -> CommandError {
    CommandError::new(
        ErrorCode::ExternalModified,
        "快照内容发生变化或哈希不匹配，请重新采集",
    )
}
fn archive_error() -> CommandError {
    CommandError::new(
        ErrorCode::UnsupportedFormat,
        "完整快照归档结构、条目或资源声明无效",
    )
}
fn too_large() -> CommandError {
    CommandError::new(ErrorCode::BodyTooLarge, "完整快照超过归档、清单或资源限额")
}
