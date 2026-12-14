from pathlib import Path

directory = Path('src-tauri/src/tests/project_snapshot/project_projection')
source = (directory / 'native_claude.rs').read_text(encoding='utf-8')
source = source.replace('I397', 'I398').replace('ToolId::ClaudeCode', 'ToolId::Codex')
source = source.replace('project-native-I398-', 'project-codex-I398-')
source = source.replace('project_native_claude_joint_publication_reopens_and_rolls_back_unicode_resources', 'project_native_codex_joint_publication_reopens_and_rolls_back_unicode_resources')
source = source.replace('Protocol::AnthropicMessages', 'Protocol::OpenaiResponses')
source = source.replace("'claude_code'", "'codex'").replace("'claude_code.config'", "'codex.config'")
source = source.replace('CLAUDE_CONFIG_DIR', 'CODEX_HOME').replace('Claude2.1.220', 'Codex0.162.1/不存在的系统共享Skills根')
source = source.replace('native/settings.json', 'native/config.toml').replace('native/CLAUDE.md', 'native/AGENTS.md').replace('"CLAUDE.md"', '"AGENTS.md"')
start = source.index('fn observe_cli(')
end = source.index('#[test]', start)
source = source[:start] + '''fn observe_cli(root: &Path, phase: &str) {
    fs::write(root.join("phase.txt"), phase).unwrap();
    let output = tauri::async_runtime::block_on(async {
        let mut child = tokio::process::Command::new(root.join("bin/codex.exe"));
        child.args([
            "exec", "--ephemeral", "--skip-git-repo-check", "--sandbox", "read-only",
            "--color", "never", "$project-native-fixture configuration fixture",
        ]).current_dir(root.join("project")).creation_flags(0x08000000).kill_on_drop(true);
        tokio::time::timeout(std::time::Duration::from_secs(90), child.output())
            .await.expect("原生Codex超时").unwrap()
    });
    // 不持久保存原生诊断或模型请求，断言只报告阶段和退出状态。
    assert!(output.status.success(), "原生Codex退出失败，阶段{phase}");
    assert!(String::from_utf8_lossy(&output.stdout).contains("agent-dock-project-fixture-ok"), "原生Codex未完成阶段{phase}");
}

''' + source[end:]
source = source.replace('    let base_url = std::env::var(', '''    let shared = crate::platform::native_skills::codex::shared_root().unwrap();
    assert!(!shared.exists(), "系统共享Skills目录须不存在，不读取用户资源");
    let original_auth = fs::read(root.join("native/auth.json")).unwrap();
    let base_url = std::env::var(''', 1)
start = source.index('    // 已确认后发生的非受管外改')
end = source.index('    let operation_id = updated.application.operation_id;', start)
source = source[:start] + source[end:]
start = source.index('    let settings: serde_json::Value =')
end = source.index('    assert!(\n        fs::read_to_string(root.join("native/AGENTS.md"))', start)
source = source[:start] + '''    let settings = fs::read_to_string(root.join("native/config.toml")).unwrap();
    assert!(settings.contains("# Preserve isolated original comment I398"));
    let config: toml_edit::DocumentMut = settings.parse().unwrap();
    assert_eq!(config["unknown"]["keep"].as_str(), Some("original-user-setting"));
    assert_eq!(config["skills"]["bundled"]["enabled"].as_bool(), Some(false));
    assert!(fs::read(root.join("native/auth.json")).unwrap() == original_auth);
    assert!(!shared.exists());
''' + source[end:]
source = source.replace('assert_eq!(restored.content.bytes(), original_config);', 'assert!(restored.content.bytes() == original_config);')
source = source.replace('"productionAuthorization":true', '"productionAuthorization":true,"authUnchanged":true,"nativeSharedRootAbsent":true')
target = directory / 'native_codex.rs'
assert not target.exists()
target.write_text(source, encoding='utf-8')
