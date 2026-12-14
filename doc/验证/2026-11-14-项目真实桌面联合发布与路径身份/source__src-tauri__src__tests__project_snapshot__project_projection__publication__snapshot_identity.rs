use super::*;

fn record_native_snapshot(fixture: &ProjectionFixture, path: &str, hash: &str) {
    fixture.database.connection.lock().unwrap().execute(
        "INSERT INTO tool_snapshots(tool_id,file_path,file_hash,desired_hash,projection_version,revision,sync_status) VALUES('codex',?1,?2,?2,'provider-direct-v1:1',7,'synced')",
        params![path, hash],
    ).unwrap();
}

fn legacy_snapshot(fixture: &ProjectionFixture) -> (String, String) {
    let path = fixture.root.root.join("config.toml");
    let native_path = path.to_str().unwrap().to_owned();
    assert_ne!(native_path, lock::normalize_target_path(&path).unwrap());
    let hash = filesystem::sha256_file(&path).unwrap();
    record_native_snapshot(fixture, &native_path, &hash);
    (native_path, hash)
}

#[test]
fn project_native_spelling_snapshot_updates_original_row_and_repreviews_after_commit_or_resume() {
    for fails_completion in [false, true] {
        let fixture = ProjectionFixture::new(ToolId::Codex);
        let (native_path, original_hash) = legacy_snapshot(&fixture);
        let (_, file_list, request) = prepared(&fixture);
        let operation_id = request.application.operation_id;
        if fails_completion {
            fixture.database.connection.lock().unwrap().execute_batch(&format!(
                "CREATE TRIGGER reject_identity_completion BEFORE UPDATE ON operations WHEN NEW.operation_id='{operation_id}' AND NEW.phase='completed' BEGIN SELECT RAISE(ABORT,'isolated identity completion'); END;"
            )).unwrap();
        }
        let attempt = publish(&fixture, &request, &file_list, &CancellationToken::new());
        let fixture = if fails_completion {
            assert!(attempt.is_err());
            let connection = fixture.database.connection.lock().unwrap();
            assert_eq!(
                connection
                    .query_row(
                        "SELECT file_hash,revision FROM tool_snapshots WHERE file_path=?1",
                        [&native_path],
                        |row| Ok((row.get::<_, String>(0)?, row.get::<_, u64>(1)?))
                    )
                    .unwrap(),
                (original_hash, 7)
            );
            assert_eq!(
                connection
                    .query_row(
                        "SELECT COUNT(*) FROM pending_operations WHERE operation_id=?1",
                        [operation_id.to_string()],
                        |row| row.get::<_, u64>(0)
                    )
                    .unwrap(),
                1
            );
            connection
                .execute_batch("DROP TRIGGER reject_identity_completion")
                .unwrap();
            drop(connection);
            let fixture = super::super::recovery::reopen(fixture);
            assert_eq!(
                ProjectProjectionService::resume_in_isolation(
                    &fixture.database,
                    &fixture.root.paths,
                    &fixture.store,
                    &ConfigRecoveryRequest {
                        operation_id,
                        confirm: true
                    },
                    &CancellationToken::new(),
                    file_list.clone(),
                )
                .unwrap()
                .status,
                "committed"
            );
            fixture
        } else {
            assert_eq!(attempt.unwrap().status, "committed");
            fixture
        };
        assert_eq!(
            publish(&fixture, &request, &file_list, &CancellationToken::new())
                .unwrap()
                .status,
            "committed"
        );
        let expected_hash = filesystem::sha256_file(std::path::Path::new(&native_path)).unwrap();
        let connection = fixture.database.connection.lock().unwrap();
        assert_eq!(
            connection
                .query_row(
                    "SELECT file_hash,revision FROM tool_snapshots WHERE file_path=?1",
                    [&native_path],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, u64>(1)?))
                )
                .unwrap(),
            (expected_hash, 8)
        );
        assert_eq!(
            connection
                .query_row(
                    "SELECT COUNT(*) FROM tool_snapshots WHERE tool_id='codex'",
                    [],
                    |row| row.get::<_, u64>(0)
                )
                .unwrap(),
            2
        );
        drop(connection);
        let (_, files, next) = prepared(&fixture);
        publish(&fixture, &next, &files, &CancellationToken::new()).unwrap();
        assert_eq!(
            fixture
                .database
                .connection
                .lock()
                .unwrap()
                .query_row(
                    "SELECT revision FROM tool_snapshots WHERE file_path=?1",
                    [&native_path],
                    |row| row.get::<_, u64>(0)
                )
                .unwrap(),
            9
        );
    }
}

#[test]
fn project_native_spelling_snapshot_still_rejects_hash_drift_duplicate_identity_and_other_targets()
{
    for change in ["hash", "duplicate", "other"] {
        let fixture = ProjectionFixture::new(ToolId::Codex);
        let (native_path, hash) = legacy_snapshot(&fixture);
        let code = match change {
            "hash" => {
                fixture
                    .database
                    .connection
                    .lock()
                    .unwrap()
                    .execute("UPDATE tool_snapshots SET file_hash=?1", ["0".repeat(64)])
                    .unwrap();
                ErrorCode::ExternalModified
            }
            "duplicate" => {
                let normalized =
                    lock::normalize_target_path(std::path::Path::new(&native_path)).unwrap();
                record_native_snapshot(&fixture, &normalized, &hash);
                ErrorCode::Conflict
            }
            _ => {
                let other = fixture.root.root.join("other.toml");
                fs::write(&other, CODEX_CONFIG).unwrap();
                fixture
                    .database
                    .connection
                    .lock()
                    .unwrap()
                    .execute(
                        "UPDATE tool_snapshots SET file_path=?1",
                        [other.to_str().unwrap()],
                    )
                    .unwrap();
                ErrorCode::Conflict
            }
        };
        fixture.assert_rejected(&fixture.prepare(fixture.snapshot()), fixture.inputs(), code);
    }
}
