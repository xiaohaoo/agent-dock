use super::*;
use crate::{
    application::skill_install_service::SkillInstallService,
    platform::{filesystem::sha256_bytes, skill_archive::read_skill_archive},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use std::io::{Cursor, Write};
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

fn archive_bytes(file_list: &[(&str, &[u8])], compression: CompressionMethod) -> Vec<u8> {
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    for (path, bytes) in file_list {
        writer
            .start_file(
                *path,
                SimpleFileOptions::default().compression_method(compression),
            )
            .unwrap();
        writer.write_all(bytes).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

fn request_for(byte_array: &[u8]) -> SkillInstallRequest {
    SkillInstallRequest {
        operation_id: Uuid::new_v4(),
        skill_id: Uuid::new_v4(),
        confirm: true,
        origin: SkillInstallOrigin::ZipArchive {
            archive_base64: STANDARD.encode(byte_array),
            archive_sha256: sha256_bytes(byte_array),
            root_path: None,
        },
    }
}

#[test]
fn skill_zip_installs_real_files_without_repository_and_replays_committed_result() {
    for compression in [CompressionMethod::Stored, CompressionMethod::Deflated] {
        let root = TestRoot::new();
        let database = Database::open(&root.paths).unwrap();
        let byte_array = archive_bytes(
            &[
                ("bundle/SKILL.md", b"# ZIP Skill\n"),
                ("bundle/scripts/demo.txt", b"hello"),
            ],
            compression,
        );
        let request = request_for(&byte_array);
        let installed = tauri::async_runtime::block_on(SkillInstallService::install(
            &database,
            &root.paths,
            request.clone(),
        ))
        .unwrap();
        assert!(installed.repository_id.is_none());
        assert!(installed.repository_path.is_none());
        assert_eq!(
            installed.source_url,
            format!("urn:sha256:{}", sha256_bytes(&byte_array))
        );
        assert_eq!(installed.file_count, 2);
        let target_path = root.paths.skills_dir.join(request.skill_id.to_string());
        assert_eq!(
            fs::read(target_path.join("scripts/demo.txt")).unwrap(),
            b"hello"
        );
        let scanned = crate::platform::skills::scan_skill_directory(
            &root.paths.skills_dir,
            &target_path,
            request.skill_id,
        )
        .unwrap();
        assert_eq!(installed.content_hash, scanned.content_hash);
        let replay = tauri::async_runtime::block_on(SkillInstallService::install(
            &database,
            &root.paths,
            request.clone(),
        ))
        .unwrap();
        assert_eq!(replay.content_hash, installed.content_hash);
        let page = database
            .search_skills(&SkillSearchRequest {
                query: None,
                cursor: None,
                limit: 20,
            })
            .unwrap();
        assert_eq!(page.items.len(), 1);
        assert_eq!(
            page.items[0].source_url.as_deref(),
            Some(installed.source_url.as_str())
        );
        assert!(
            database
                .request_operation_cancel(request.operation_id)
                .is_err()
        );
        let connection = database.connection.lock().unwrap();
        assert_eq!(
            connection
                .query_row("SELECT COUNT(*) FROM skill_repos", [], |row| row
                    .get::<_, i64>(0))
                .unwrap(),
            0
        );
        let cursor: String = connection
            .query_row(
                "SELECT cursor_json FROM operations WHERE operation_id=?1",
                [request.operation_id.to_string()],
                |row| row.get(0),
            )
            .unwrap();
        assert!(!cursor.contains("archiveBase64"));
        assert!(!cursor.contains(&STANDARD.encode(&byte_array)));
    }
}

#[test]
fn skill_zip_accepts_utf8_paths_and_keeps_case_conflict_checks() {
    let byte_array = archive_bytes(
        &[
            ("技能包/SKILL.md", "# Unicode Skill\n".as_bytes()),
            ("技能包/文档/说明.txt", "说明".as_bytes()),
        ],
        CompressionMethod::Deflated,
    );
    let archive = read_skill_archive(
        &STANDARD.encode(&byte_array),
        &sha256_bytes(&byte_array),
        None,
        |_, _| Ok(()),
    )
    .expect("UTF-8 路径应可读取");
    assert_eq!(archive.root_path, "技能包");
    assert_eq!(
        archive.file_list,
        vec![
            ("SKILL.md".into(), b"# Unicode Skill\n".to_vec()),
            ("文档/说明.txt".into(), "说明".as_bytes().to_vec()),
        ]
    );
    let mut request = request_for(&byte_array);
    request.origin = SkillInstallOrigin::ZipArchive {
        archive_base64: STANDARD.encode(&byte_array),
        archive_sha256: sha256_bytes(&byte_array),
        root_path: Some("技能包".into()),
    };
    request
        .validate()
        .expect("显式选择 UTF-8 根目录应通过请求校验");
    let selected = read_skill_archive(
        &STANDARD.encode(&byte_array),
        &sha256_bytes(&byte_array),
        Some("技能包"),
        |_, _| Ok(()),
    )
    .expect("显式选择 UTF-8 根目录应通过解包校验");
    assert_eq!(selected.root_path, "技能包");
}

#[test]
fn skill_zip_records_executable_file_metadata_for_publish() {
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    writer
        .start_file(
            "SKILL.md",
            SimpleFileOptions::default()
                .compression_method(CompressionMethod::Stored)
                .unix_permissions(0o100755),
        )
        .unwrap();
    writer.write_all(b"# Executable metadata\n").unwrap();
    let byte_array = writer.finish().unwrap().into_inner();
    let archive = read_skill_archive(
        &STANDARD.encode(&byte_array),
        &sha256_bytes(&byte_array),
        None,
        |_, _| Ok(()),
    )
    .expect("可执行位应被读取");
    assert_eq!(archive.executable_path_list, vec!["SKILL.md"]);
}

#[test]
fn skill_zip_rejects_unsafe_paths_before_creating_any_directory() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    for path in [
        "../escape",
        "/absolute",
        "C:/drive",
        "a\\file",
        "a//file",
        "a/./file",
        "NUL.txt",
        "com1",
        "a. /file",
        "a/file.",
        "a/\u{0001}file",
        "folder/../bad",
    ] {
        let byte_array = archive_bytes(
            &[("SKILL.md", b"# Safe"), (path, b"bad")],
            CompressionMethod::Stored,
        );
        let request = request_for(&byte_array);
        let error = tauri::async_runtime::block_on(SkillInstallService::install(
            &database,
            &root.paths,
            request.clone(),
        ))
        .unwrap_err();
        assert!(matches!(error.code, ErrorCode::PathConflict), "{path}");
        assert!(
            !root
                .paths
                .skills_dir
                .join(request.skill_id.to_string())
                .exists()
        );
        assert!(matches!(
            database
                .operation_status(request.operation_id)
                .unwrap()
                .status,
            crate::domain::operation::OperationStatus::Failed
        ));
    }
    assert_eq!(fs::read_dir(&root.paths.skills_dir).unwrap().count(), 0);
}

#[test]
fn skill_zip_validates_whole_archive_and_rejects_case_aliases_and_file_directory_collisions() {
    for file_list in [
        vec![("SKILL.md", b"# Safe".as_slice()), ("skill.md", b"x")],
        vec![
            ("SKILL.md", b"# Safe".as_slice()),
            ("a", b"x"),
            ("A/file.txt", b"x"),
        ],
        vec![
            ("SKILL.md", b"# Safe".as_slice()),
            ("a/x", b"x"),
            ("A/y", b"x"),
        ],
        vec![
            ("chosen/SKILL.md", b"# Safe".as_slice()),
            ("outside/../bad", b"x"),
        ],
    ] {
        let bytes = archive_bytes(&file_list, CompressionMethod::Stored);
        assert!(
            read_skill_archive(
                &STANDARD.encode(&bytes),
                &sha256_bytes(&bytes),
                None,
                |_, _| Ok(())
            )
            .is_err()
        );
    }
}

#[test]
fn skill_zip_rejects_unicode_normalization_aliases() {
    let file_alias_bytes = archive_bytes(
        &[
            ("SKILL.md", b"# Safe"),
            ("caf\u{00e9}.txt", b"one"),
            ("cafe\u{0301}.txt", b"two"),
        ],
        CompressionMethod::Stored,
    );
    assert!(matches!(
        read_skill_archive(
            &STANDARD.encode(&file_alias_bytes),
            &sha256_bytes(&file_alias_bytes),
            None,
            |_, _| Ok(()),
        ),
        Err(error) if matches!(error.code, ErrorCode::PathConflict)
    ));
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let request = request_for(&file_alias_bytes);
    let target_path = root.paths.skills_dir.join(request.skill_id.to_string());
    let install_error = tauri::async_runtime::block_on(SkillInstallService::install(
        &database,
        &root.paths,
        request.clone(),
    ))
    .unwrap_err();
    assert!(matches!(install_error.code, ErrorCode::PathConflict));
    assert!(!target_path.exists());
    assert_eq!(fs::read_dir(&root.paths.skills_dir).unwrap().count(), 0);

    let directory_alias_bytes = archive_bytes(
        &[
            ("SKILL.md", b"# Safe"),
            ("caf\u{00e9}/one.txt", b"one"),
            ("cafe\u{0301}/two.txt", b"two"),
        ],
        CompressionMethod::Stored,
    );
    assert!(matches!(
        read_skill_archive(
            &STANDARD.encode(&directory_alias_bytes),
            &sha256_bytes(&directory_alias_bytes),
            None,
            |_, _| Ok(()),
        ),
        Err(error) if matches!(error.code, ErrorCode::PathConflict)
    ));
}

#[test]
fn skill_zip_requires_unique_root_or_explicit_selection_and_preserves_root_precedence() {
    let bytes = archive_bytes(
        &[
            ("one/SKILL.md", b"# One"),
            ("two/SKILL.md", b"# Two"),
            ("two/x", b"x"),
        ],
        CompressionMethod::Deflated,
    );
    let encoded = STANDARD.encode(&bytes);
    let hash = sha256_bytes(&bytes);
    assert!(read_skill_archive(&encoded, &hash, None, |_, _| Ok(())).is_err());
    assert!(read_skill_archive(&encoded, &hash, Some("missing"), |_, _| Ok(())).is_err());
    let selected = read_skill_archive(&encoded, &hash, Some("two"), |_, _| Ok(())).unwrap();
    assert_eq!(selected.file_list.len(), 2);
    assert_eq!(selected.file_list[0].0, "SKILL.md");
    let bytes = archive_bytes(
        &[("SKILL.md", b"# Root"), ("nested/SKILL.md", b"# Nested")],
        CompressionMethod::Stored,
    );
    assert_eq!(
        read_skill_archive(
            &STANDARD.encode(&bytes),
            &sha256_bytes(&bytes),
            None,
            |_, _| Ok(())
        )
        .unwrap()
        .root_path,
        ""
    );
}

#[test]
fn skill_zip_rejects_symlinks_encryption_corruption_and_oversized_content() {
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    writer
        .add_symlink("link", "../outside", SimpleFileOptions::default())
        .unwrap();
    let linked = writer.finish().unwrap().into_inner();
    assert!(
        read_skill_archive(
            &STANDARD.encode(&linked),
            &sha256_bytes(&linked),
            None,
            |_, _| Ok(())
        )
        .is_err()
    );
    let bytes = archive_bytes(&[("SKILL.md", b"# CRC unique")], CompressionMethod::Stored);
    let mut corrupted = bytes.clone();
    let offset = corrupted
        .windows(12)
        .position(|part| part == b"# CRC unique")
        .unwrap();
    corrupted[offset] ^= 1;
    assert!(
        read_skill_archive(
            &STANDARD.encode(&corrupted),
            &sha256_bytes(&corrupted),
            None,
            |_, _| Ok(())
        )
        .is_err()
    );
    let mut encrypted = bytes;
    encrypted[6] |= 1;
    let central = encrypted
        .windows(4)
        .position(|part| part == b"PK\x01\x02")
        .unwrap();
    encrypted[central + 8] |= 1;
    assert!(
        read_skill_archive(
            &STANDARD.encode(&encrypted),
            &sha256_bytes(&encrypted),
            None,
            |_, _| Ok(())
        )
        .is_err()
    );
    let large = vec![b'x'; 8 * 1024 * 1024 + 1];
    let bytes = archive_bytes(
        &[("SKILL.md", b"# Limit"), ("huge.txt", &large)],
        CompressionMethod::Deflated,
    );
    assert!(matches!(
        read_skill_archive(
            &STANDARD.encode(&bytes),
            &sha256_bytes(&bytes),
            None,
            |_, _| Ok(())
        )
        .err()
        .unwrap()
        .code,
        ErrorCode::BodyTooLarge
    ));
    assert!(read_skill_archive("not-base64", &"0".repeat(64), None, |_, _| Ok(())).is_err());
}

#[test]
fn skill_zip_cancellation_is_checked_between_entries_and_before_publish() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let bytes = archive_bytes(
        &[("SKILL.md", b"# Cancel"), ("file", b"x")],
        CompressionMethod::Stored,
    );
    let request = request_for(&bytes);
    let hash = crate::repository::skill_request_hash(&request).unwrap();
    database.begin_skill_install(&request, &hash).unwrap();
    let error = read_skill_archive(
        &STANDARD.encode(&bytes),
        &sha256_bytes(&bytes),
        None,
        |current, total| {
            if current == 1 {
                database.request_operation_cancel(request.operation_id)?;
            }
            database.skill_install_checkpoint(request.operation_id, current, total)
        },
    )
    .err()
    .unwrap();
    assert!(matches!(error.code, ErrorCode::Cancelled));
    assert!(
        database
            .prepare_skill_install_publish(request.operation_id, &hash)
            .is_err()
    );
    database
        .fail_skill_install(request.operation_id, &error)
        .unwrap();
    assert!(matches!(
        database
            .operation_status(request.operation_id)
            .unwrap()
            .status,
        crate::domain::operation::OperationStatus::Cancelled
    ));
    assert_eq!(fs::read_dir(&root.paths.skills_dir).unwrap().count(), 0);
}

#[test]
fn skill_zip_request_accepts_ipc_shape_and_rejects_wrong_source_fields() {
    let bytes = archive_bytes(&[("SKILL.md", b"# DTO")], CompressionMethod::Stored);
    let mut value = serde_json::json!({"operationId": Uuid::new_v4(), "skillId": Uuid::new_v4(), "source": "zip_archive", "archiveBase64": STANDARD.encode(&bytes), "archiveSha256": sha256_bytes(&bytes), "rootPath": null, "confirm": true});
    let request: SkillInstallRequest = serde_json::from_value(value.clone()).unwrap();
    request.validate().unwrap();
    value["repositoryId"] = serde_json::json!(Uuid::new_v4());
    assert!(serde_json::from_value::<SkillInstallRequest>(value).is_err());
    let mut request = request_for(&bytes);
    request.origin = SkillInstallOrigin::GithubRepository {
        repository_id: Uuid::new_v4(),
        repository_url: "https://user:secret@github.com/example/skill".into(),
        branch: "main".into(),
        repository_path: None,
        expected_tree_sha: None,
    };
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    assert!(
        tauri::async_runtime::block_on(SkillInstallService::install(
            &database,
            &root.paths,
            request.clone()
        ))
        .is_err()
    );
    assert!(database.operation_status(request.operation_id).is_err());
}

#[test]
fn skill_zip_rejects_exact_duplicates_hash_mismatch_and_total_size_limit() {
    let mut bytes = archive_bytes(
        &[("SKILL.md", b"# First"), ("OTHER.md", b"# Second")],
        CompressionMethod::Stored,
    );
    for index in 0..bytes.len().saturating_sub(7) {
        if &bytes[index..index + 8] == b"OTHER.md" {
            bytes[index..index + 8].copy_from_slice(b"SKILL.md");
        }
    }
    assert!(matches!(
        read_skill_archive(
            &STANDARD.encode(&bytes),
            &sha256_bytes(&bytes),
            None,
            |_, _| Ok(())
        )
        .err()
        .unwrap()
        .code,
        ErrorCode::PathConflict
    ));
    assert!(matches!(
        read_skill_archive(&STANDARD.encode(&bytes), &"0".repeat(64), None, |_, _| Ok(
            ()
        ))
        .err()
        .unwrap()
        .code,
        ErrorCode::ExternalModified
    ));
    let payload = vec![b'x'; 8 * 1024 * 1024];
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    for index in 0..9 {
        writer
            .start_file(
                format!("{index}.txt"),
                SimpleFileOptions::default().compression_method(CompressionMethod::Deflated),
            )
            .unwrap();
        writer.write_all(&payload).unwrap();
    }
    let bytes = writer.finish().unwrap().into_inner();
    assert!(matches!(
        read_skill_archive(
            &STANDARD.encode(&bytes),
            &sha256_bytes(&bytes),
            None,
            |_, _| Ok(())
        )
        .err()
        .unwrap()
        .code,
        ErrorCode::BodyTooLarge
    ));
    let encoded = "A".repeat((16 * 1024 * 1024_usize).div_ceil(3) * 4 + 1);
    assert!(matches!(
        read_skill_archive(&encoded, &"0".repeat(64), None, |_, _| Ok(()))
            .err()
            .unwrap()
            .code,
        ErrorCode::BodyTooLarge
    ));
    let mut excessive_count = archive_bytes(&[("SKILL.md", b"# Count")], CompressionMethod::Stored);
    let footer = excessive_count.len() - 22;
    excessive_count[footer + 8..footer + 10].copy_from_slice(&10_001_u16.to_le_bytes());
    excessive_count[footer + 10..footer + 12].copy_from_slice(&10_001_u16.to_le_bytes());
    assert!(matches!(
        read_skill_archive(
            &STANDARD.encode(&excessive_count),
            &sha256_bytes(&excessive_count),
            None,
            |_, _| Ok(())
        )
        .err()
        .unwrap()
        .code,
        ErrorCode::BodyTooLarge
    ));
}

#[test]
fn skill_zip_keeps_published_files_and_recovery_record_when_metadata_commit_fails() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    database.connection.lock().unwrap().execute_batch("CREATE TRIGGER fail_skill_install BEFORE INSERT ON skills BEGIN SELECT RAISE(FAIL, 'injected metadata failure'); END;").unwrap();
    let request = request_for(&archive_bytes(
        &[("SKILL.md", b"# Recovery")],
        CompressionMethod::Stored,
    ));
    let error = tauri::async_runtime::block_on(SkillInstallService::install(
        &database,
        &root.paths,
        request.clone(),
    ))
    .unwrap_err();
    assert!(matches!(error.code, ErrorCode::RecoveryRequired));
    assert_eq!(error.operation_id, Some(request.operation_id));
    assert_eq!(
        fs::read(
            root.paths
                .skills_dir
                .join(request.skill_id.to_string())
                .join("SKILL.md")
        )
        .unwrap(),
        b"# Recovery"
    );
    let status = database.operation_status(request.operation_id).unwrap();
    assert!(matches!(
        status.status,
        crate::domain::operation::OperationStatus::RecoveryRequired
    ));
    assert!(!status.cancellable);
    let connection = database.connection.lock().unwrap();
    let cursor: String = connection
        .query_row(
            "SELECT cursor_json FROM operations WHERE operation_id=?1",
            [request.operation_id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    assert!(cursor.contains("contentHash"));
    assert!(cursor.contains("archiveSha256"));
    assert!(!cursor.contains("archiveBase64"));
    assert_eq!(
        connection
            .query_row("SELECT COUNT(*) FROM skills", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[test]
fn skill_zip_invalid_skill_content_is_cleaned_before_publish() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let request = request_for(&archive_bytes(
        &[("SKILL.md", &[0xff, 0xfe])],
        CompressionMethod::Stored,
    ));
    assert!(
        tauri::async_runtime::block_on(SkillInstallService::install(
            &database,
            &root.paths,
            request.clone()
        ))
        .is_err()
    );
    assert_eq!(fs::read_dir(&root.paths.skills_dir).unwrap().count(), 0);
    assert!(matches!(
        database
            .operation_status(request.operation_id)
            .unwrap()
            .status,
        crate::domain::operation::OperationStatus::Failed
    ));
}

#[test]
fn skill_github_install_preserves_legacy_request_hash_and_result_shape() {
    let operation_id = Uuid::new_v4();
    let skill_id = Uuid::new_v4();
    let repository_id = Uuid::new_v4();
    let legacy_json = format!(
        r#"{{"operationId":"{operation_id}","skillId":"{skill_id}","repositoryId":"{repository_id}","source":"github_repository","repositoryUrl":"https://github.com/example/skill","branch":"main","repositoryPath":null,"confirm":true}}"#
    );
    let request: SkillInstallRequest = serde_json::from_str(&legacy_json).unwrap();
    assert_eq!(
        crate::repository::skill_request_hash(&request).unwrap(),
        sha256_bytes(legacy_json.as_bytes())
    );
    let legacy_result = serde_json::json!({"operationId":operation_id,"skillId":skill_id,"repositoryId":repository_id,"source":"github_repository","sourceUrl":"https://github.com/example/skill","branch":"main","repositoryPath":"","installedVersion":"tree-sha","contentHash":"a".repeat(64),"fileCount":1,"status":"completed"});
    let result: SkillInstallResult = serde_json::from_value(legacy_result).unwrap();
    assert_eq!(result.repository_id, Some(repository_id));
    assert_eq!(result.repository_path.as_deref(), Some(""));
}
