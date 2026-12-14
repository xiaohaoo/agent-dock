use super::*;
use crate::{
    application::cli_artifact_service::CliArtifactService, domain::cli_artifact::*,
    platform::cli_artifact::CliArtifactWorkspace,
};
use serde_json::json;

fn release_fixture() -> CodexWindowsRelease {
    CodexWindowsRelease {
        version: "0.163.0".into(),
        artifact_list: CliArtifactKind::ALL
            .into_iter()
            .map(|kind| CliArtifact {
                kind,
                size: 4,
                sha256: crate::platform::filesystem::sha256_bytes(b"MZok"),
            })
            .collect(),
    }
}
fn release_json() -> serde_json::Value {
    let release = release_fixture();
    json!({"name":release.version,"tag_name":"rust-v0.163.0","draft":false,"prerelease":false,"assets":release.artifact_list.iter().map(|artifact|json!({"name":artifact.kind.source_name(),"size":artifact.size,"digest":format!("sha256:{}",artifact.sha256),"browser_download_url":release.source_url(artifact.kind)})).collect::<Vec<_>>()})
}

#[test]
fn cli_artifact_manifest_requires_complete_unique_bounded_stable_official_release() {
    let metadata = release_json();
    assert_eq!(
        CodexWindowsRelease::parse(&serde_json::to_vec(&metadata).unwrap())
            .unwrap()
            .artifact_list
            .len(),
        3
    );
    for field in ["draft", "prerelease"] {
        let mut altered = metadata.clone();
        altered[field] = json!(true);
        assert!(CodexWindowsRelease::parse(&serde_json::to_vec(&altered).unwrap()).is_err());
    }
    for version in [
        "0.163.0-beta.1",
        "0.163.0+build",
        "00.163.0",
        "../exe",
        "0.163",
    ] {
        let mut altered = metadata.clone();
        altered["name"] = json!(version);
        altered["tag_name"] = json!(format!("rust-v{version}"));
        assert!(CodexWindowsRelease::parse(&serde_json::to_vec(&altered).unwrap()).is_err());
    }
    for (field, value) in [
        ("digest", json!(null)),
        ("digest", json!("sha512:abc")),
        ("size", json!(0)),
        ("size", json!(MAX_ARTIFACT_BYTES + 1)),
        (
            "browser_download_url",
            json!("https://evil.example/codex.exe"),
        ),
    ] {
        let mut altered = metadata.clone();
        altered["assets"][0][field] = value;
        assert!(CodexWindowsRelease::parse(&serde_json::to_vec(&altered).unwrap()).is_err());
    }
    let mut missing = metadata.clone();
    missing["assets"].as_array_mut().unwrap().pop();
    assert!(CodexWindowsRelease::parse(&serde_json::to_vec(&missing).unwrap()).is_err());
    let mut duplicate = metadata.clone();
    duplicate["assets"]
        .as_array_mut()
        .unwrap()
        .push(metadata["assets"][0].clone());
    assert!(CodexWindowsRelease::parse(&serde_json::to_vec(&duplicate).unwrap()).is_err());
    assert!(CodexWindowsRelease::parse(br#"{"name":"0.163.0","name":"0.1.0"}"#).is_err());
    assert!(CodexWindowsRelease::parse(&vec![b' '; MAX_RELEASE_BYTES + 1]).is_err());
    let mut oversized = release_fixture();
    for asset in &mut oversized.artifact_list {
        asset.size = MAX_ARTIFACT_BYTES;
    }
    assert!(oversized.validate().is_err());
}

#[test]
fn cli_artifact_streaming_verifies_private_bytes_and_reuses_only_complete_content() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let release = release_fixture();
        let id = Uuid::new_v4();
        let workspace =
            CliArtifactWorkspace::open(&root.paths, id, &release.artifact_list).unwrap();
        assert!(
            CliArtifactWorkspace::open(&root.paths, Uuid::new_v4(), &release.artifact_list)
                .is_err()
        );
        let asset = &release.artifact_list[0];
        let mut writer = workspace.begin(asset, id).unwrap();
        writer.append(b"MZ").await.unwrap();
        writer.append(b"ok").await.unwrap();
        writer.finish().await.unwrap();
        assert!(workspace.is_ready(asset).unwrap());
        assert!(workspace.begin(asset, id).is_err());
        let path = root
            .paths
            .config_dir
            .join("cli/staging")
            .join(id.to_string())
            .join(asset.kind.file_name());
        assert_eq!(fs::read(&path).unwrap(), b"MZok");
        fs::write(&path, b"evil").unwrap();
        assert!(workspace.is_ready(asset).is_err());
        assert_eq!(fs::read(path).unwrap(), b"evil");
    });
}

#[test]
fn cli_artifact_truncation_overflow_and_digest_mismatch_preserve_unpublished_stage() {
    tauri::async_runtime::block_on(async {
        for bytes in [b"MZ".as_slice(), b"MZevil", b"evil"] {
            let root = TestRoot::new();
            let release = release_fixture();
            let id = Uuid::new_v4();
            let asset = &release.artifact_list[0];
            let workspace =
                CliArtifactWorkspace::open(&root.paths, id, &release.artifact_list).unwrap();
            let mut writer = workspace.begin(asset, id).unwrap();
            let appended = writer.append(bytes).await;
            if appended.is_ok() {
                assert!(writer.finish().await.is_err());
            } else {
                drop(writer);
            }
            assert!(!workspace.is_ready(asset).unwrap());
            assert!(workspace.begin(asset, id).is_err());
            let stage = root
                .paths
                .config_dir
                .join("cli/staging")
                .join(id.to_string());
            assert_eq!(fs::read_dir(stage).unwrap().count(), 1);
        }
    });
}

#[test]
fn cli_artifact_storage_budget_counts_unknown_files_and_does_not_add_empty_operations() {
    let root = TestRoot::new();
    let release = release_fixture();
    let id = Uuid::new_v4();
    drop(CliArtifactWorkspace::open(&root.paths, id, &release.artifact_list).unwrap());
    let stage = root.paths.config_dir.join("cli/staging");
    let large = fs::File::create(stage.join("unknown.bin")).unwrap();
    large.set_len(2 * 1024 * 1024 * 1024).unwrap();
    drop(large);
    let rejected_id = Uuid::new_v4();
    assert!(CliArtifactWorkspace::open(&root.paths, rejected_id, &release.artifact_list).is_err());
    assert!(!stage.join(rejected_id.to_string()).exists());
    fs::remove_file(stage.join("unknown.bin")).unwrap();
    for index in 0..252 {
        fs::write(stage.join(format!("unknown-{index}")), b"").unwrap();
    }
    assert!(CliArtifactWorkspace::open(&root.paths, rejected_id, &release.artifact_list).is_err());
    assert!(!stage.join(rejected_id.to_string()).exists());
}

#[test]
fn cli_artifact_resume_rehashes_partial_bytes_and_recovers_complete_unpublished_file() {
    tauri::async_runtime::block_on(async {
        for prefix in [b"".as_slice(), b"MZ", b"MZok"] {
            let root = TestRoot::new();
            let release = release_fixture();
            let id = Uuid::new_v4();
            let asset = &release.artifact_list[0];
            let workspace =
                CliArtifactWorkspace::open(&root.paths, id, &release.artifact_list).unwrap();
            let mut writer = workspace.begin(asset, id).unwrap();
            writer.append(prefix).await.unwrap();
            // 将异步写入落盘后模拟进程中断，保留未发布的确定性临时文件。
            drop(writer);
            drop(workspace);
            let workspace =
                CliArtifactWorkspace::open(&root.paths, id, &release.artifact_list).unwrap();
            assert!(workspace.resume(asset, Uuid::new_v4()).await.is_err());
            let mut writer = workspace.resume(asset, id).await.unwrap();
            assert_eq!(writer.received(), prefix.len() as u64);
            writer.append(&b"MZok"[prefix.len()..]).await.unwrap();
            writer.finish().await.unwrap();
            assert!(workspace.is_ready(asset).unwrap());
        }
    });
}

#[test]
fn cli_artifact_resume_never_publishes_a_corrupted_prefix_or_truncates_oversized_stage() {
    tauri::async_runtime::block_on(async {
        for prefix in [b"XX".as_slice(), b"MZokEXTRA"] {
            let root = TestRoot::new();
            let release = release_fixture();
            let id = Uuid::new_v4();
            let asset = &release.artifact_list[0];
            let workspace =
                CliArtifactWorkspace::open(&root.paths, id, &release.artifact_list).unwrap();
            drop(workspace.begin(asset, id).unwrap());
            drop(workspace);
            let directory = root
                .paths
                .config_dir
                .join("cli/staging")
                .join(id.to_string());
            let temporary = fs::read_dir(&directory)
                .unwrap()
                .next()
                .unwrap()
                .unwrap()
                .path();
            fs::write(&temporary, prefix).unwrap();
            if prefix.len() > asset.size as usize {
                assert!(
                    CliArtifactWorkspace::open(&root.paths, id, &release.artifact_list).is_err()
                );
                assert_eq!(fs::read(temporary).unwrap(), prefix);
            } else {
                let workspace =
                    CliArtifactWorkspace::open(&root.paths, id, &release.artifact_list).unwrap();
                let mut writer = workspace.resume(asset, id).await.unwrap();
                writer.append(b"ok").await.unwrap();
                assert!(matches!(
                    writer.finish().await.unwrap_err().code,
                    ErrorCode::ExternalModified
                ));
                assert!(!workspace.is_ready(asset).unwrap());
                assert_eq!(fs::read(temporary).unwrap(), b"XXok");
            }
            assert!(!directory.join(asset.kind.file_name()).exists());
        }
    });
}

#[cfg(windows)]
#[test]
fn cli_artifact_resume_holds_private_single_link_file_against_writers_and_deletion() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let release = release_fixture();
        let id = Uuid::new_v4();
        let asset = &release.artifact_list[0];
        let workspace =
            CliArtifactWorkspace::open(&root.paths, id, &release.artifact_list).unwrap();
        drop(workspace.begin(asset, id).unwrap());
        let directory = root
            .paths
            .config_dir
            .join("cli/staging")
            .join(id.to_string());
        let temporary = fs::read_dir(&directory)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let writer = workspace.resume(asset, id).await.unwrap();
        assert!(fs::OpenOptions::new().write(true).open(&temporary).is_err());
        assert!(fs::remove_file(&temporary).is_err());
        drop(writer);
        fs::hard_link(&temporary, directory.join("alias")).unwrap();
        assert!(workspace.resume(asset, id).await.is_err());
        assert!(temporary.exists());
    });
}

#[test]
fn cli_artifact_resume_budget_counts_existing_temporary_entry_only_once() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let release = release_fixture();
        let id = Uuid::new_v4();
        let workspace =
            CliArtifactWorkspace::open(&root.paths, id, &release.artifact_list).unwrap();
        let mut writer = workspace.begin(&release.artifact_list[0], id).unwrap();
        writer.append(b"MZ").await.unwrap();
        drop(writer);
        drop(workspace);
        let stage = root.paths.config_dir.join("cli/staging");
        for index in 0..252 {
            fs::write(stage.join(format!("unknown-{index}")), b"").unwrap();
        }
        // 操作目录+已有半文件+252残留+两个待建文件，恰为256条目。
        let workspace =
            CliArtifactWorkspace::open(&root.paths, id, &release.artifact_list).unwrap();
        assert_eq!(
            workspace
                .resume(&release.artifact_list[0], id)
                .await
                .unwrap()
                .received(),
            2
        );
        drop(workspace);
        fs::write(stage.join("one-more"), b"").unwrap();
        assert!(CliArtifactWorkspace::open(&root.paths, id, &release.artifact_list).is_err());
    });
}

#[test]
fn cli_artifact_resume_resets_stale_database_progress_before_reading_disk() {
    let root = TestRoot::new();
    let db = Database::open(&root.paths).unwrap();
    let release = release_fixture();
    let id = Uuid::new_v4();
    db.begin_cli_artifacts(id, &release).unwrap();
    db.cli_artifact_checkpoint(id, 10, false).unwrap();
    db.recover_cli_artifacts().unwrap();
    db.resume_cli_artifacts(id).unwrap();
    assert_eq!(db.operation_status(id).unwrap().progress_current, 0);
    db.cli_artifact_checkpoint(id, 2, false).unwrap();
    assert_eq!(db.operation_status(id).unwrap().progress_current, 2);
}

#[test]
fn cli_artifact_cancel_finish_and_atomic_publish_boundaries_are_persisted() {
    let root = TestRoot::new();
    let db = Database::open(&root.paths).unwrap();
    let release = release_fixture();
    let id = Uuid::new_v4();
    db.begin_cli_artifacts(id, &release).unwrap();
    assert!(matches!(
        db.begin_cli_artifacts(id, &release).unwrap_err().code,
        ErrorCode::OperationIdConflict
    ));
    db.cli_artifact_checkpoint(id, 4, true).unwrap();
    assert!(!db.operation_status(id).unwrap().cancellable);
    assert!(db.request_operation_cancel(id).is_err());
    db.cli_artifact_checkpoint(id, 4, false).unwrap();
    db.request_operation_cancel(id).unwrap();
    assert!(matches!(
        db.cli_artifact_checkpoint(id, 8, false).unwrap_err().code,
        ErrorCode::Cancelled
    ));
    assert!(matches!(
        db.finish_cli_artifacts(id, &Ok(())).unwrap_err().code,
        ErrorCode::Cancelled
    ));
    assert!(matches!(
        db.operation_status(id).unwrap().status,
        crate::domain::operation::OperationStatus::Cancelled
    ));
    let connection = db.connection.lock().unwrap();
    let ready:bool=connection.query_row("SELECT json_extract(cursor_json,'$.artifactsReady') FROM operations WHERE operation_id=?1",[id.to_string()],|row|row.get(0)).unwrap();
    assert!(!ready);
}

#[test]
fn cli_artifact_interrupted_complete_files_resume_without_network_or_execution() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let db = Database::open(&root.paths).unwrap();
        let release = release_fixture();
        let id = Uuid::new_v4();
        db.begin_cli_artifacts(id, &release).unwrap();
        let workspace =
            CliArtifactWorkspace::open(&root.paths, id, &release.artifact_list).unwrap();
        for asset in &release.artifact_list {
            let mut writer = workspace.begin(asset, id).unwrap();
            writer.append(b"MZok").await.unwrap();
            writer.finish().await.unwrap();
        }
        drop(workspace);
        drop(db);
        let db = Database::open(&root.paths).unwrap();
        assert_eq!(db.recover_cli_artifacts().unwrap(), 1);
        assert_eq!(db.recover_cli_artifacts().unwrap(), 0);
        CliArtifactService::resume(&db, &root.paths, id)
            .await
            .unwrap();
        let status = db.operation_status(id).unwrap();
        assert_eq!(status.progress_current, 12);
        assert!(matches!(
            status.status,
            crate::domain::operation::OperationStatus::Completed
        ));
        assert!(
            CliArtifactService::resume(&db, &root.paths, id)
                .await
                .is_err()
        );
        // 合成MZ正文并非可执行文件；恢复只能核对字节，绝不运行它来伪造安装成功。
        assert!(!root.paths.config_dir.join("cli/current").exists());
    });
}

#[test]
fn cli_artifact_commit_failure_preserves_stage_and_requires_rechecking_original_manifest() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let db = Database::open(&root.paths).unwrap();
        let release = release_fixture();
        let id = Uuid::new_v4();
        db.begin_cli_artifacts(id, &release).unwrap();
        let workspace =
            CliArtifactWorkspace::open(&root.paths, id, &release.artifact_list).unwrap();
        for asset in &release.artifact_list {
            let mut writer = workspace.begin(asset, id).unwrap();
            writer.append(b"MZok").await.unwrap();
            writer.finish().await.unwrap();
        }
        drop(workspace);
        db.connection.lock().unwrap().execute_batch("CREATE TRIGGER fail_cli_ready BEFORE UPDATE ON operations WHEN NEW.status='completed' AND NEW.operation_kind='cli' BEGIN SELECT RAISE(ABORT,'fixture'); END;").unwrap();
        assert!(db.finish_cli_artifacts(id, &Ok(())).is_err());
        assert!(
            root.paths
                .config_dir
                .join("cli/staging")
                .join(id.to_string())
                .join("codex.exe")
                .exists()
        );
        db.connection
            .lock()
            .unwrap()
            .execute_batch("DROP TRIGGER fail_cli_ready;")
            .unwrap();
        db.recover_cli_artifacts().unwrap();
        CliArtifactService::resume(&db, &root.paths, id)
            .await
            .unwrap();
    });
}

#[test]
#[ignore = "显式下载真实官方Windows三件套约367MB，不执行载荷；需公网与隔离目录"]
fn cli_artifact_real_official_release_is_downloaded_hashed_and_journaled_without_installing() {
    tauri::async_runtime::block_on(async {
        let root =
            PathBuf::from(std::env::var_os("AGENT_DOCK_CLI_ARTIFACT_ROOT").expect("需要隔离目录"));
        assert!(root.is_absolute());
        let paths = AppPaths::from_root(root.clone()).unwrap();
        let db = Database::open(&paths).unwrap();
        let resume_id = std::env::var("AGENT_DOCK_CLI_ARTIFACT_RESUME_ID").ok();
        let (release, id) = if let Some(resume_id) = &resume_id {
            let id = Uuid::parse_str(resume_id).unwrap();
            let cursor: String = db.connection.lock().unwrap().query_row(
                "SELECT cursor_json FROM operations WHERE operation_id=?1 AND operation_kind='cli' AND owner_kind='app' AND json_extract(cursor_json,'$.action')='codex_windows_artifacts_v1'",
                [id.to_string()], |row| row.get(0)).unwrap();
            let cursor: serde_json::Value = serde_json::from_str(&cursor).unwrap();
            let release: CodexWindowsRelease =
                serde_json::from_value(cursor["release"].clone()).unwrap();
            (release, id)
        } else {
            (
                CliArtifactService::latest_release().await.unwrap(),
                Uuid::new_v4(),
            )
        };
        let stage = paths.config_dir.join("cli/staging").join(id.to_string());
        let temporary = crate::platform::filesystem::FilePublishPlan::temporary_path_for(
            &stage.join("codex.exe"),
            id,
        )
        .unwrap();
        let prefix_size = fs::metadata(&temporary)
            .map(|metadata| metadata.len())
            .unwrap_or(0);
        let prefix_hash = |path: &std::path::Path, size: u64| {
            use sha2::{Digest, Sha256};
            use std::io::Read;
            let mut file = fs::File::open(path).unwrap().take(size);
            let mut digest = Sha256::new();
            let mut byte_array = [0_u8; 64 * 1024];
            loop {
                let count = file.read(&mut byte_array).unwrap();
                if count == 0 {
                    break;
                }
                digest.update(&byte_array[..count]);
            }
            format!("{:x}", digest.finalize())
        };
        let before_hash = (prefix_size > 0).then(|| prefix_hash(&temporary, prefix_size));
        let outcome = if resume_id.is_some() {
            db.recover_cli_artifacts().unwrap();
            CliArtifactService::resume(&db, &paths, id).await
        } else {
            CliArtifactService::prepare(&db, &paths, id, &release).await
        };
        let final_path = stage.join("codex.exe");
        let after_path = if final_path.exists() {
            &final_path
        } else {
            &temporary
        };
        let after_hash = (prefix_size > 0).then(|| prefix_hash(after_path, prefix_size));
        let status = db.operation_status(id).unwrap();
        let report = json!({"operationId":id,"release":release,"status":status,"resumed":resume_id.is_some(),"prefixBytes":prefix_size,"prefixSHA256Before":before_hash,"prefixSHA256After":after_hash,"codexBytesAfter":fs::metadata(after_path).map(|metadata|metadata.len()).unwrap_or(0),"outcome":outcome,"installed":false,"executed":false});
        fs::write(
            root.join("cli-artifact-report.json"),
            serde_json::to_vec_pretty(&report).unwrap(),
        )
        .unwrap();
        assert_eq!(before_hash, after_hash, "恢复不得重写原前缀");
        outcome.unwrap();
        let workspace = CliArtifactWorkspace::open(&paths, id, &release.artifact_list).unwrap();
        for asset in &release.artifact_list {
            assert!(workspace.is_ready(asset).unwrap());
        }
        let status = db.operation_status(id).unwrap();
        assert!(matches!(
            status.status,
            crate::domain::operation::OperationStatus::Completed
        ));
        assert!(!paths.config_dir.join("cli/current").exists());
    });
}
