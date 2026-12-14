#[test]
fn wsl_discovery_parser_keeps_safe_utf8_names() {
    let distribution_list = crate::platform::wsl::parse_distribution_list(b"Ubuntu\r\nDebian\n");
    assert_eq!(distribution_list.len(), 2);
    assert_eq!(distribution_list[0].distribution_id, "Ubuntu");
    assert_eq!(distribution_list[1].distribution_id, "Debian");
}

#[test]
fn wsl_path_preview_rejects_relative_and_parent_paths() {
    let relative = crate::domain::wsl::WslPathPreviewRequest {
        distribution_id: "Ubuntu".into(),
        linux_path: "home/user/.codex/config.toml".into(),
    };
    assert!(relative.validate().is_err());
    let parent = crate::domain::wsl::WslPathPreviewRequest {
        distribution_id: "Ubuntu".into(),
        linux_path: "/home/../etc/config".into(),
    };
    assert!(parent.validate().is_err());
}

#[test]
fn wsl_path_preview_rejects_path_like_distribution_ids() {
    for distribution_id in ["Ubuntu/22.04", r#"\\wsl$\Ubuntu"#, "C:Ubuntu"] {
        let request = crate::domain::wsl::WslPathPreviewRequest {
            distribution_id: distribution_id.into(),
            linux_path: "/home/user/.codex/config.toml".into(),
        };
        assert!(
            request.validate().is_err(),
            "非法发行版标识: {distribution_id}"
        );
    }
}
