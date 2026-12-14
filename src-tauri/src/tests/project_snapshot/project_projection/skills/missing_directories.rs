use super::*;
use crate::platform::filesystem::{self, FilePublishPlan};

#[test]
fn missing_skills_root_preview_has_no_side_effects_then_publishes_nested_files() {
    isolated(
        "missing_directories::missing_skills_root_preview_has_no_side_effects_then_publishes_nested_files",
        || {
            let fixture = ProjectionFixture::new(ToolId::Codex);
            let id = install(&fixture);
            let skills_root = target(id).parent().unwrap().to_owned();
            fs::remove_dir(&skills_root).unwrap();
            let source = fixture.root.paths.skills_dir.join(id.to_string());
            fs::create_dir(source.join("scripts")).unwrap();
            fs::write(source.join("scripts/run.sh"), b"#!/bin/sh\necho isolated\n").unwrap();
            let (file_list, _) = native_skills::capture(&source).unwrap();
            fixture
                .database
                .transaction(|transaction| {
                    transaction.execute(
                        "UPDATE skills SET content_hash=?2,revision=revision+1 WHERE id=?1",
                        params![id.to_string(), skill_content_hash(id, &file_list)],
                    )?;
                    Ok(())
                })
                .unwrap();
            let (plan, projection, request) = prepare(&fixture, &[]);
            assert!(!skills_root.exists());
            let before_state = fixture.state();
            let preview = ProjectProjectionService::preview_publication_in_isolation(
                &fixture.database,
                &fixture.root.paths,
                &fixture.store,
                &plan,
                files(&projection),
                &CancellationToken::new(),
            )
            .unwrap();
            assert_eq!(preview.intent_hash, request.expected_intent_hash);
            assert_eq!(fixture.state(), before_state);
            assert!(!skills_root.exists());
            assert!(
                fixture
                    .database
                    .pending_project_publications()
                    .unwrap()
                    .is_empty()
            );
            publish(&fixture, &projection, &request).unwrap();
            assert_eq!(
                fs::read(target(id).join("scripts/run.sh")).unwrap(),
                b"#!/bin/sh\necho isolated\n"
            );
            assert!(target(id).join("zero.txt").is_file());
            assert_eq!(
                receipt(&fixture, request.application.operation_id)[0]["fileList"]
                    .as_array()
                    .unwrap()
                    .len(),
                4
            );
            let (_, projection, request) = prepare(&fixture, &[id]);
            publish(&fixture, &projection, &request).unwrap();
            fs::remove_dir(target(id).join("scripts")).unwrap();
            fs::remove_dir(target(id)).unwrap();
            fs::remove_dir(&skills_root).unwrap();
            let (_, projection, request) = prepare(&fixture, &[id]);
            assert!(!skills_root.exists());
            publish(&fixture, &projection, &request).unwrap();
            assert!(!skills_root.exists());
            assert_eq!(
                receipt(&fixture, request.application.operation_id)[0]["fileList"],
                serde_json::json!([])
            );
        },
    );
}

#[test]
fn missing_skills_root_after_staging_reopens_and_resumes_original_intent() {
    isolated(
        "missing_directories::missing_skills_root_after_staging_reopens_and_resumes_original_intent",
        || {
            let fixture = ProjectionFixture::new(ToolId::Codex);
            let id = install(&fixture);
            let (_, projection, request) = prepare(&fixture, &[]);
            let operation_id = request.application.operation_id;
            fixture.database.connection.lock().unwrap().execute_batch(&format!("CREATE TRIGGER reject_missing_begin BEFORE UPDATE ON operations WHEN NEW.operation_id='{operation_id}' AND NEW.phase='publishing' BEGIN SELECT RAISE(ABORT,'isolated publication boundary');END;")).unwrap();
            assert!(publish(&fixture, &projection, &request).is_err());
            fixture
                .database
                .connection
                .lock()
                .unwrap()
                .execute_batch("DROP TRIGGER reject_missing_begin")
                .unwrap();
            for file in files(&projection)
                .into_iter()
                .filter(|file| file.path_id.contains(".skill."))
            {
                assert!(!Path::new(&file.file_path).exists());
                let temporary =
                    FilePublishPlan::temporary_path_for(Path::new(&file.file_path), operation_id)
                        .unwrap();
                assert_eq!(
                    filesystem::sha256_file(&temporary).unwrap(),
                    file.after_hash
                );
                fs::remove_file(temporary).unwrap();
            }
            let skills_root = target(id).parent().unwrap().to_owned();
            fs::remove_dir(target(id)).unwrap();
            fs::remove_dir(&skills_root).unwrap();
            let fixture = super::super::recovery::reopen(fixture);
            let resumed = ProjectProjectionService::resume_in_isolation(
                &fixture.database,
                &fixture.root.paths,
                &fixture.store,
                &ConfigRecoveryRequest {
                    operation_id,
                    confirm: true,
                },
                &CancellationToken::new(),
                files(&projection),
            )
            .unwrap();
            assert_eq!(resumed.status, "committed");
            assert_eq!(native_skills::capture(&target(id)).unwrap().0.len(), 3);
            assert!(target(id).join("zero.txt").is_file());
            assert!(
                fixture
                    .database
                    .pending_project_publications()
                    .unwrap()
                    .is_empty()
            );
        },
    );
}

#[test]
fn missing_skills_directory_replaced_by_junction_rejects_before_publication() {
    isolated(
        "missing_directories::missing_skills_directory_replaced_by_junction_rejects_before_publication",
        || {
            use std::os::windows::process::CommandExt;
            let fixture = ProjectionFixture::new(ToolId::Codex);
            let id = install(&fixture);
            let (_, projection, request) = prepare(&fixture, &[]);
            let foreign = fixture.root.root.join("foreign-skill");
            fs::create_dir(&foreign).unwrap();
            fs::write(foreign.join("sentinel.txt"), b"keep foreign").unwrap();
            let link = target(id);
            let output = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", "$ErrorActionPreference='Stop'; New-Item -ItemType Junction -Path $env:AGENT_DOCK_PROJECT_MISSING_LINK -Target $env:AGENT_DOCK_PROJECT_MISSING_FOREIGN | Out-Null"])
            .env("AGENT_DOCK_PROJECT_MISSING_LINK", &link)
            .env("AGENT_DOCK_PROJECT_MISSING_FOREIGN", &foreign)
            .creation_flags(0x08000000).output().unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(matches!(
                publish(&fixture, &projection, &request).unwrap_err().code,
                ErrorCode::PathConflict
            ));
            assert_eq!(
                fs::read(foreign.join("sentinel.txt")).unwrap(),
                b"keep foreign"
            );
            assert!(!foreign.join("SKILL.md").exists());
            assert_eq!(fs::read_dir(&foreign).unwrap().count(), 1);
            assert!(
                fixture
                    .database
                    .pending_project_publications()
                    .unwrap()
                    .is_empty()
            );
            fs::remove_dir(link).unwrap();
        },
    );
}
