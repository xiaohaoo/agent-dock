use crate::domain::cli::{
    CliChannel, CliExecutable, CliInstallRequest, CliUpdateRequest, ValidatedArg,
};
use uuid::Uuid;

#[test]
fn cli_candidate_names_match_the_host_launcher_format() {
    for executable in [
        CliExecutable::ClaudeCode,
        CliExecutable::Codex,
        CliExecutable::GeminiCli,
    ] {
        let name_list = executable.command_name_list();
        if cfg!(windows) {
            assert_eq!(name_list.len(), 2);
            assert!(
                name_list
                    .iter()
                    .all(|name| name.ends_with(".exe") || name.ends_with(".cmd"))
            );
        } else {
            assert_eq!(name_list.len(), 1);
            assert!(!name_list[0].contains('.'));
        }
    }
}

#[test]
fn cli_install_and_update_requests_validate_fixed_execution_boundary() {
    let install = CliInstallRequest {
        operation_id: Uuid::new_v4(),
        executable: CliExecutable::Codex,
        channel: CliChannel::Stable,
        argument_list: vec![ValidatedArg {
            value: "--user".into(),
        }],
        timeout_seconds: 30,
        source_id: "verified-source".into(),
        confirm: true,
    };
    install.validate().unwrap();

    let update = CliUpdateRequest {
        operation_id: Uuid::new_v4(),
        executable: CliExecutable::Codex,
        channel: CliChannel::Stable,
        candidate_path_id: "cli/codex/abc".into(),
        argument_list: Vec::new(),
        timeout_seconds: 1,
        target_version: Some("1.2.3".into()),
        source_id: None,
        confirm: true,
    };
    update.validate().unwrap();

    let mut invalid = install;
    invalid.argument_list = vec![ValidatedArg {
        value: "--unsafe\nflag".into(),
    }];
    assert!(invalid.validate().is_err());

    let mut ambiguous = update;
    ambiguous.source_id = Some("source".into());
    assert!(ambiguous.validate().is_err());
}

#[test]
fn cli_request_schema_rejects_unknown_fields() {
    let value = serde_json::json!({
        "operationId": Uuid::new_v4(),
        "executable": "codex",
        "channel": "stable",
        "argumentList": [],
        "timeoutSeconds": 10,
        "sourceId": "verified-source",
        "confirm": true,
        "shell": "bash"
    });
    assert!(serde_json::from_value::<CliInstallRequest>(value).is_err());
}
