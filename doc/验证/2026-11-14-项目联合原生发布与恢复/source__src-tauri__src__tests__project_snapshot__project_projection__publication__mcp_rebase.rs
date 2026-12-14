use super::*;

fn published() -> ProjectionFixture {
    let fixture = ProjectionFixture::new(ToolId::ClaudeCode);
    let (_, file_list, request) = prepared(&fixture);
    publish(&fixture, &request, &file_list, &CancellationToken::new()).unwrap();
    fixture
}

#[test]
fn project_mcp_runtime_fields_rebase_preserves_unknown_nodes_and_requires_fresh_confirmation() {
    let fixture = published();
    let path = fixture.root.root.join(".claude.json");
    let mut native: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    native["skillUsage"] = serde_json::json!({"project-fixture":{"count":2}});
    native["mcpServers"]["user-added"] = serde_json::json!({"command":"user-command"});
    fs::write(&path, serde_json::to_vec(&native).unwrap()).unwrap();
    let original = fs::read(&path).unwrap();
    fixture.database.connection.lock().unwrap().execute("UPDATE mcp_servers SET config_json='{\"command\":\"node\",\"argumentList\":[\"updated-server\"],\"url\":null}',revision=revision+1 WHERE id=?1", [fixture.mcp_id.to_string()]).unwrap();
    let (_, file_list, request) = prepared(&fixture);
    assert_eq!(fs::read(&path).unwrap(), original);
    native["skillUsage"]["project-fixture"]["count"] = serde_json::json!(3);
    fs::write(&path, serde_json::to_vec(&native).unwrap()).unwrap();
    let external = fs::read(&path).unwrap();
    let error = publish(&fixture, &request, &file_list, &CancellationToken::new()).unwrap_err();
    // 隔离授权先核对冻结文件集，生产入口另由原生测试验证确认摘要拒绝。
    assert!(matches!(error.code, ErrorCode::Conflict), "{error:?}");
    assert_eq!(error.message, "隔离授权与冻结文件集不一致");
    assert_eq!(fs::read(&path).unwrap(), external);
    let (_, file_list, request) = prepared(&fixture);
    publish(&fixture, &request, &file_list, &CancellationToken::new()).unwrap();
    let updated: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(updated["skillUsage"], native["skillUsage"]);
    assert_eq!(updated["mcpServers"]["mine"], native["mcpServers"]["mine"]);
    assert_eq!(
        updated["mcpServers"]["user-added"],
        native["mcpServers"]["user-added"]
    );
    assert_eq!(
        updated["mcpServers"][format!("agent-dock-{}", fixture.mcp_id)]["command"],
        "node"
    );
    assert_eq!(
        publish(&fixture, &request, &file_list, &CancellationToken::new())
            .unwrap()
            .status,
        "committed"
    );
    // 独立MCP同步使用另一个已知快照格式，仍须以同一旧归属节点核对。
    fixture
        .database
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE tool_snapshots SET projection_version='mcp-user-v1' WHERE file_path=?1",
            [lock::normalize_target_path(&path).unwrap()],
        )
        .unwrap();
    let mut native = updated;
    native["runtimeAfterStandaloneSync"] = serde_json::json!(true);
    fs::write(&path, serde_json::to_vec(&native).unwrap()).unwrap();
    let (_, files, request) = prepared(&fixture);
    publish(&fixture, &request, &files, &CancellationToken::new()).unwrap();
    let final_native: serde_json::Value =
        serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(final_native["runtimeAfterStandaloneSync"], true);
}

#[test]
fn project_mcp_snapshot_rebase_rejects_changed_removed_and_unknown_managed_nodes() {
    for change in ["changed", "removed", "unknown", "missing-key"] {
        let fixture = published();
        let path = fixture.root.root.join(".claude.json");
        let mut native: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        let name = format!("agent-dock-{}", fixture.mcp_id);
        match change {
            "changed" => {
                native["mcpServers"][&name]["command"] = serde_json::json!("external-command")
            }
            "removed" => {
                native["mcpServers"].as_object_mut().unwrap().remove(&name);
            }
            "unknown" => {
                native["mcpServers"]["agent-dock-unknown"] =
                    serde_json::json!({"command":"external-command"})
            }
            "missing-key" => {
                let reference = fixture
                    .database
                    .credential_refs(fixture.snapshot().tool_list[0].provider_id.unwrap())
                    .unwrap()[0]
                    .reference
                    .clone();
                fixture.store.delete(&reference).unwrap();
                native["runtime"] = serde_json::json!(true);
            }
            _ => unreachable!(),
        }
        fs::write(&path, serde_json::to_vec(&native).unwrap()).unwrap();
        let before = fixture.state();
        let plan = fixture.prepare(fixture.snapshot());
        let mut inputs = fixture.inputs();
        for input in &mut inputs {
            input.original = SecretValue::new(fs::read(&input.file_path).unwrap());
        }
        let error = fixture.compose(&plan, inputs).err().unwrap();
        assert!(
            matches!(
                error.code,
                ErrorCode::ExternalModified | ErrorCode::Conflict | ErrorCode::KeychainUnavailable
            ),
            "{change}: {error:?}"
        );
        assert_eq!(
            fs::read(&path).unwrap(),
            serde_json::to_vec(&native).unwrap()
        );
        // 只比较文件和业务快照；prepare本身会创建项目记录。
        assert_eq!(before["files"], fixture.state()["files"]);
    }
}

#[test]
fn project_mcp_rebase_rejects_bad_snapshot_state_and_disabled_node_resurrection() {
    for state in [
        "unsynced",
        "different-desired",
        "different-version",
        "disabled-resurrected",
    ] {
        let fixture = published();
        let path = fixture.root.root.join(".claude.json");
        let original: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        if state == "disabled-resurrected" {
            fixture
                .database
                .connection
                .lock()
                .unwrap()
                .execute(
                    "UPDATE mcp_bindings SET enabled=0,revision=revision+1 WHERE mcp_id=?1",
                    [fixture.mcp_id.to_string()],
                )
                .unwrap();
            let (_, files, request) = prepared(&fixture);
            publish(&fixture, &request, &files, &CancellationToken::new()).unwrap();
            fs::write(&path, serde_json::to_vec(&original).unwrap()).unwrap();
        } else {
            let mut modified = original.clone();
            modified["runtime"] = serde_json::json!(true);
            fs::write(&path, serde_json::to_vec(&modified).unwrap()).unwrap();
            match state {
                "unsynced" => {
                    fixture
                        .database
                        .connection
                        .lock()
                        .unwrap()
                        .execute(
                            "UPDATE tool_snapshots SET sync_status='pending' WHERE file_path=?1",
                            [lock::normalize_target_path(&path).unwrap()],
                        )
                        .unwrap();
                }
                "different-desired" => {
                    fixture
                        .database
                        .connection
                        .lock()
                        .unwrap()
                        .execute(
                            "UPDATE tool_snapshots SET desired_hash=?2 WHERE file_path=?1",
                            params![lock::normalize_target_path(&path).unwrap(), "f".repeat(64)],
                        )
                        .unwrap();
                }
                "different-version" => {
                    fixture.database.connection.lock().unwrap().execute("UPDATE tool_snapshots SET projection_version=projection_version+1 WHERE file_path=?1", [lock::normalize_target_path(&path).unwrap()]).unwrap();
                }
                _ => unreachable!(),
            }
        }
        let before = fs::read(&path).unwrap();
        let plan = fixture.prepare(fixture.snapshot());
        let mut inputs = fixture.inputs();
        for input in &mut inputs {
            input.original = SecretValue::new(fs::read(&input.file_path).unwrap());
        }
        assert!(fixture.compose(&plan, inputs).is_err(), "{state}");
        assert_eq!(fs::read(&path).unwrap(), before);
    }
}
