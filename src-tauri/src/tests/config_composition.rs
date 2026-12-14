use super::{TestRoot, create_request};
use crate::{
    application::{mcp_tool_projection as mcp_projection, provider_service::ProviderService},
    config::{
        contract::{ManagedField, ToolContract},
        provider_projection::ProviderProjection,
        writer::{
            ProjectedField,
            composition::{ConfigProjectionStep, merge_config_projections},
            merge_projected_fields,
        },
    },
    domain::{AuthType, CommandError, ErrorCode, Protocol, ToolId},
    platform::credential::SecretValue,
    repository::Database,
};
use serde_json::{Value, json};
use std::cell::Cell;

fn field(path: &[&str]) -> ManagedField {
    ManagedField {
        mode: "fixture".into(),
        key_path: path.iter().map(|key| (*key).into()).collect(),
        value_type: "secret".into(),
        secret_slot: "fixture".into(),
    }
}

fn document(format: &str, bytes: &[u8]) -> Value {
    match format {
        "json" => serde_json::from_slice(bytes).unwrap(),
        "toml" => toml_edit::de::from_str(std::str::from_utf8(bytes).unwrap()).unwrap(),
        _ => unreachable!(),
    }
}

fn compose_native_provider_and_mcp(tool_id: ToolId) {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let mut request = create_request("组合投影固定夹具");
    request.patch.auth_type = AuthType::ApiKey;
    let (format, contract_text, original) = if tool_id == ToolId::Codex {
        (
            "toml",
            include_str!("../../contracts/tools/codex.toml"),
            "# native comment\nmodel = 'old' # model comment\n[permissions]\nnetwork = false # permission comment\n[mcp_servers.user_owned]\ncommand = 'keep-me' # user comment\nargs = ['keep']\n",
        )
    } else {
        request.patch.protocol = Protocol::AnthropicMessages;
        (
            "json",
            include_str!("../../contracts/tools/claude_code.toml"),
            r#"{"env":{"KEEP":"user-value"},"unknown":[true,null,1],"mcpServers":{"user_owned":{"command":"keep-me","headers":{"X-User":"user-secret-retained"}}}}"#,
        )
    };
    let provider = ProviderService::save(&database, &request).unwrap();
    let contract = ToolContract::parse(contract_text).unwrap();
    let key = SecretValue::new(b"provider-synthetic-key".to_vec());
    let provider_projection =
        ProviderProjection::new(&contract, &provider, "model-a", &key).unwrap();
    let node_list = if tool_id == ToolId::Codex {
        [
            SecretValue::new(br#"{"command":"first-mcp","args":["--test"]}"#.to_vec()),
            SecretValue::new(br#"{"url":"https://example.invalid/mcp","http_headers":{"X-Test":"mcp-synthetic-key"}}"#.to_vec()),
        ]
    } else {
        [
            SecretValue::new(br#"{"type":"stdio","command":"first-mcp","args":["--test"]}"#.to_vec()),
            SecretValue::new(br#"{"type":"http","url":"https://example.invalid/mcp","headers":{"X-Test":"mcp-synthetic-key"}}"#.to_vec()),
        ]
    };
    let root_key = mcp_projection::root_key(&tool_id);
    let first_field = field(&[root_key, "agent-dock-first"]);
    let second_field = field(&[root_key, "agent-dock-second"]);
    let mut first_previous = None;
    let mut second_previous = None;
    let compose = |bytes: &[u8], reverse: bool| {
        let mut merge_provider = |bytes: &[u8]| provider_projection.merge(bytes);
        let mut merge_first = |bytes: &[u8]| {
            mcp_projection::merge(
                &tool_id,
                bytes,
                "agent-dock-first",
                first_previous,
                Some(&node_list[0]),
            )
            .map(|(content, _)| content)
        };
        let mut merge_second = |bytes: &[u8]| {
            mcp_projection::merge(
                &tool_id,
                bytes,
                "agent-dock-second",
                second_previous,
                Some(&node_list[1]),
            )
            .map(|(content, _)| content)
        };
        let mut step_list = [
            ConfigProjectionStep {
                managed_fields: &contract.managed_fields,
                merge: &mut merge_provider,
            },
            ConfigProjectionStep {
                managed_fields: std::slice::from_ref(&first_field),
                merge: &mut merge_first,
            },
            ConfigProjectionStep {
                managed_fields: std::slice::from_ref(&second_field),
                merge: &mut merge_second,
            },
        ];
        if reverse {
            step_list.reverse();
        }
        merge_config_projections(format, bytes, &mut step_list).unwrap()
    };
    let combined = compose(original.as_bytes(), false);
    let reversed = compose(original.as_bytes(), true);
    assert_eq!(
        document(format, combined.bytes()),
        document(format, reversed.bytes())
    );
    let native = document(format, combined.bytes());
    assert_eq!(native[root_key]["user_owned"]["command"], "keep-me");
    assert_eq!(native[root_key]["agent-dock-first"]["command"], "first-mcp");
    assert_eq!(
        native[root_key]["agent-dock-second"][if tool_id == ToolId::Codex {
            "http_headers"
        } else {
            "headers"
        }]["X-Test"],
        "mcp-synthetic-key"
    );
    if tool_id == ToolId::Codex {
        assert_eq!(native["model"], "model-a");
        assert_eq!(
            native["model_providers"]["agent_dock"]["experimental_bearer_token"],
            "provider-synthetic-key"
        );
        let text = std::str::from_utf8(combined.bytes()).unwrap();
        for comment in [
            "# native comment",
            "# model comment",
            "# permission comment",
            "# user comment",
        ] {
            assert!(text.contains(comment));
        }
    } else {
        assert_eq!(native["env"]["ANTHROPIC_API_KEY"], "provider-synthetic-key");
        assert_eq!(native["env"]["KEEP"], "user-value");
        assert_eq!(native["unknown"], json!([true, null, 1]));
        assert_eq!(
            native[root_key]["user_owned"]["headers"]["X-User"],
            "user-secret-retained"
        );
    }
    // 重放目标时归属来源已等于目标，不能再改写正文或丢失注释。
    first_previous = Some(&node_list[0]);
    second_previous = Some(&node_list[1]);
    let mut merge_provider = |bytes: &[u8]| provider_projection.merge(bytes);
    let mut merge_first = |bytes: &[u8]| {
        mcp_projection::merge(
            &tool_id,
            bytes,
            "agent-dock-first",
            first_previous,
            Some(&node_list[0]),
        )
        .map(|(content, _)| content)
    };
    let mut merge_second = |bytes: &[u8]| {
        mcp_projection::merge(
            &tool_id,
            bytes,
            "agent-dock-second",
            second_previous,
            Some(&node_list[1]),
        )
        .map(|(content, _)| content)
    };
    let repeated = merge_config_projections(
        format,
        combined.bytes(),
        &mut [
            ConfigProjectionStep {
                managed_fields: &contract.managed_fields,
                merge: &mut merge_provider,
            },
            ConfigProjectionStep {
                managed_fields: std::slice::from_ref(&first_field),
                merge: &mut merge_first,
            },
            ConfigProjectionStep {
                managed_fields: std::slice::from_ref(&second_field),
                merge: &mut merge_second,
            },
        ],
    )
    .unwrap();
    assert_eq!(repeated.bytes(), combined.bytes());
    assert!(
        database
            .list_pending_config_operations()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn config_composition_codex_provider_and_mcp_preserve_comments_and_repeat_exactly() {
    compose_native_provider_and_mcp(ToolId::Codex);
}

#[test]
fn config_composition_json_native_projections_preserve_unmanaged_and_secret_fields() {
    // 仅验证两个真实投影函数的组合，不声称 Claude 的 Provider 与 MCP 原生路径相同。
    compose_native_provider_and_mcp(ToolId::ClaudeCode);
}

#[test]
fn config_composition_rejects_duplicate_and_ancestor_ownership_before_any_step() {
    for second_path in [vec!["a", "b"], vec!["a"], vec!["a", "b", "c"]] {
        let first_field = field(&["a", "b"]);
        let second_field = field(&second_path);
        for reverse in [false, true] {
            let called = Cell::new(0);
            let mut first = |bytes: &[u8]| {
                called.set(called.get() + 1);
                Ok(SecretValue::new(bytes.to_vec()))
            };
            let mut second = |bytes: &[u8]| {
                called.set(called.get() + 1);
                Ok(SecretValue::new(bytes.to_vec()))
            };
            let mut step_list = [
                ConfigProjectionStep {
                    managed_fields: std::slice::from_ref(&first_field),
                    merge: &mut first,
                },
                ConfigProjectionStep {
                    managed_fields: std::slice::from_ref(&second_field),
                    merge: &mut second,
                },
            ];
            if reverse {
                step_list.reverse();
            }
            assert!(matches!(
                merge_config_projections("json", b"{}", &mut step_list)
                    .err()
                    .unwrap()
                    .code,
                ErrorCode::PathConflict
            ));
            assert_eq!(called.get(), 0);
        }
    }
}

#[test]
fn config_composition_later_step_cannot_overwrite_prior_or_future_or_user_field() {
    for attack in ["prior", "future", "user", "secret"] {
        let first_field = field(&["prior"]);
        let second_field = field(&["own"]);
        let third_field = field(&["future"]);
        let third_called = Cell::new(false);
        let mut first = |_: &[u8]| {
            Ok(SecretValue::new(
                br#"{"prior":"kept","user":true,"secret":"private"}"#.to_vec(),
            ))
        };
        let mut second = |bytes: &[u8]| {
            let mut value: Value = serde_json::from_slice(bytes).unwrap();
            value[attack] = json!("overwritten-private-key");
            Ok(SecretValue::new(serde_json::to_vec(&value).unwrap()))
        };
        let mut third = |bytes: &[u8]| {
            third_called.set(true);
            Ok(SecretValue::new(bytes.to_vec()))
        };
        let error = merge_config_projections(
            "json",
            br#"{"user":true,"secret":"private"}"#,
            &mut [
                ConfigProjectionStep {
                    managed_fields: std::slice::from_ref(&first_field),
                    merge: &mut first,
                },
                ConfigProjectionStep {
                    managed_fields: std::slice::from_ref(&second_field),
                    merge: &mut second,
                },
                ConfigProjectionStep {
                    managed_fields: std::slice::from_ref(&third_field),
                    merge: &mut third,
                },
            ],
        )
        .err()
        .unwrap();
        assert!(matches!(error.code, ErrorCode::Conflict));
        assert!(!format!("{error:?}").contains("private"));
        assert!(!third_called.get());
    }
}

#[test]
fn config_composition_allows_managed_parent_creation_and_removal_but_preserves_other_children() {
    let scope = field(&["parent", "managed"]);
    for (before, after, allowed) in [
        ("{}", r#"{"parent":{"managed":[true,null,1]}}"#, true),
        (r#"{"parent":{"managed":null}}"#, "{}", true),
        ("{}", r#"{"parent":{}}"#, true),
        (r#"{"parent":{}}"#, "{}", true),
        ("{}", r#"{"parent":{"unmanaged":{}}}"#, false),
        (r#"{"parent":{"managed":1,"other":2}}"#, "{}", false),
        (r#"{"parent":null}"#, r#"{"parent":{"managed":1}}"#, false),
        (r#"{"parent":[]}"#, r#"{"parent":{"managed":1}}"#, false),
        (r#"{"parent":1}"#, r#"{"parent":{"managed":1}}"#, false),
        (
            r#"{"parent":{"other":null}}"#,
            r#"{"parent":{"managed":1}}"#,
            false,
        ),
    ] {
        let mut merge = |_: &[u8]| Ok(SecretValue::new(after.as_bytes().to_vec()));
        let result = merge_config_projections(
            "json",
            before.as_bytes(),
            &mut [ConfigProjectionStep {
                managed_fields: std::slice::from_ref(&scope),
                merge: &mut merge,
            }],
        );
        assert_eq!(result.is_ok(), allowed, "{before} -> {after}");
    }
}

#[test]
fn config_composition_rejects_invalid_fields_without_running_projection() {
    let long_key = "a".repeat(513);
    for path in [
        vec![],
        vec![""],
        vec!["a\n"],
        vec!["a"; 65],
        vec![long_key.as_str()],
    ] {
        let invalid = field(&path);
        let called = Cell::new(false);
        let mut merge = |bytes: &[u8]| {
            called.set(true);
            Ok(SecretValue::new(bytes.to_vec()))
        };
        assert!(matches!(
            merge_config_projections(
                "json",
                b"{}",
                &mut [ConfigProjectionStep {
                    managed_fields: std::slice::from_ref(&invalid),
                    merge: &mut merge,
                }]
            )
            .err()
            .unwrap()
            .code,
            ErrorCode::InvalidInput
        ));
        assert!(!called.get());
    }
    let mut merge = |bytes: &[u8]| Ok(SecretValue::new(bytes.to_vec()));
    assert!(merge_config_projections("json", b"{}", &mut []).is_err());
    assert!(
        merge_config_projections(
            "json",
            b"{}",
            &mut [ConfigProjectionStep {
                managed_fields: &[],
                merge: &mut merge,
            }]
        )
        .is_err()
    );
    let duplicate_list = [field(&["a"]), field(&["a"])];
    assert!(matches!(
        merge_config_projections(
            "json",
            b"{}",
            &mut [ConfigProjectionStep {
                managed_fields: &duplicate_list,
                merge: &mut merge,
            }]
        )
        .err()
        .unwrap()
        .code,
        ErrorCode::PathConflict
    ));
}

#[test]
fn config_composition_rejects_ambiguous_input_and_unsupported_formats_before_step() {
    let scope = field(&["a"]);
    for (format, original, code) in [
        ("json", r#"{"a":1,"a":2}"#, ErrorCode::ParseFailed),
        (
            "json",
            r#"{"nested":{"a":1,"a":2}}"#,
            ErrorCode::ParseFailed,
        ),
        ("json", "[]", ErrorCode::ParseFailed),
        ("json", "null", ErrorCode::ParseFailed),
        ("toml", "a = 1\na = 2\n", ErrorCode::ParseFailed),
        ("toml", "a = [", ErrorCode::ParseFailed),
        ("yaml", "a: 1", ErrorCode::UnsupportedFormat),
        ("dotenv", "a=1", ErrorCode::UnsupportedFormat),
        ("prompt_markdown", "fixture", ErrorCode::UnsupportedFormat),
    ] {
        let called = Cell::new(false);
        let mut merge = |bytes: &[u8]| {
            called.set(true);
            Ok(SecretValue::new(bytes.to_vec()))
        };
        let error = merge_config_projections(
            format,
            original.as_bytes(),
            &mut [ConfigProjectionStep {
                managed_fields: std::slice::from_ref(&scope),
                merge: &mut merge,
            }],
        )
        .err()
        .unwrap();
        assert_eq!(
            std::mem::discriminant(&error.code),
            std::mem::discriminant(&code)
        );
        assert!(!called.get());
    }
}

#[test]
fn config_composition_rejects_invalid_or_oversized_projection_and_sanitizes_error() {
    let scope = field(&["a"]);
    for output in [
        br#"{"a":1,"a":2}"#.to_vec(),
        b"[]".to_vec(),
        vec![b' '; 64 * 1024 * 1024 + 1],
    ] {
        let mut merge = |_: &[u8]| Ok(SecretValue::new(output.clone()));
        assert!(
            merge_config_projections(
                "json",
                b"{}",
                &mut [ConfigProjectionStep {
                    managed_fields: std::slice::from_ref(&scope),
                    merge: &mut merge,
                }]
            )
            .is_err()
        );
    }
    let mut merge = |_: &[u8]| {
        let mut error = CommandError::new(
            ErrorCode::CredentialConflict,
            "private-credential-from-upstream",
        );
        error.details = json!({"token":"private-credential-from-upstream"});
        Err(error)
    };
    let error = merge_config_projections(
        "json",
        b"{}",
        &mut [ConfigProjectionStep {
            managed_fields: std::slice::from_ref(&scope),
            merge: &mut merge,
        }],
    )
    .err()
    .unwrap();
    assert!(matches!(error.code, ErrorCode::CredentialConflict));
    assert!(!format!("{error:?}").contains("private-credential"));
}

#[test]
fn config_composition_limits_steps_and_fields_before_running_any_projection() {
    for (step_count, fields_per_step) in [(512, 1), (513, 1), (1, 4096), (1, 4097)] {
        let called = Cell::new(0);
        let field_list: Vec<_> = (0..step_count)
            .map(|step| {
                (0..fields_per_step)
                    .map(|index| field(&[&format!("step-{step}-field-{index}")]))
                    .collect::<Vec<_>>()
            })
            .collect();
        let mut merge_list: Vec<_> = (0..step_count)
            .map(|_| {
                let called = &called;
                move |bytes: &[u8]| {
                    called.set(called.get() + 1);
                    Ok(SecretValue::new(bytes.to_vec()))
                }
            })
            .collect();
        let mut step_list: Vec<_> = field_list
            .iter()
            .zip(&mut merge_list)
            .map(|(fields, merge)| ConfigProjectionStep {
                managed_fields: fields,
                merge,
            })
            .collect();
        let result = merge_config_projections("json", b"{}", &mut step_list);
        let valid = step_count <= 512 && fields_per_step <= 4096;
        assert_eq!(result.is_ok(), valid);
        assert_eq!(called.get(), if valid { step_count } else { 0 });
    }
}

#[test]
fn config_composition_semantic_noop_retains_original_whitespace_and_toml_comments() {
    for (format, original, rewritten) in [
        (
            "json",
            "{\"a\": 1, \"user\": null}\n",
            "{\"user\":null,\"a\":1}",
        ),
        (
            "toml",
            "# user comment\na = 1 # inline comment\n",
            "a = 1\n",
        ),
    ] {
        let scope = field(&["a"]);
        let mut merge = |_: &[u8]| Ok(SecretValue::new(rewritten.as_bytes().to_vec()));
        let projected = merge_config_projections(
            format,
            original.as_bytes(),
            &mut [ConfigProjectionStep {
                managed_fields: std::slice::from_ref(&scope),
                merge: &mut merge,
            }],
        )
        .unwrap();
        assert_eq!(projected.bytes(), original.as_bytes());
    }
}

#[test]
fn config_composition_source_size_and_maximum_path_depth_are_checked_before_execution() {
    let called = Cell::new(false);
    let scope = field(&["a"; 64]);
    let mut merge = |bytes: &[u8]| {
        called.set(true);
        Ok(SecretValue::new(bytes.to_vec()))
    };
    assert!(
        merge_config_projections(
            "json",
            b"{}",
            &mut [ConfigProjectionStep {
                managed_fields: std::slice::from_ref(&scope),
                merge: &mut merge,
            }]
        )
        .is_ok()
    );
    assert!(called.get());
    called.set(false);
    let too_large = vec![b' '; 64 * 1024 * 1024 + 1];
    let error = merge_config_projections(
        "json",
        &too_large,
        &mut [ConfigProjectionStep {
            managed_fields: std::slice::from_ref(&scope),
            merge: &mut merge,
        }],
    )
    .err()
    .unwrap();
    assert!(matches!(error.code, ErrorCode::BodyTooLarge));
    assert!(!called.get());
}

#[test]
fn config_composition_path_segments_are_literal_and_prefix_siblings_do_not_conflict() {
    let scope_list = [field(&["a.b"]), field(&["a", "b"]), field(&["ab", "b"])];
    let mut merge_list: Vec<_> = scope_list
        .iter()
        .map(|scope| {
            move |bytes: &[u8]| {
                Ok(SecretValue::new(merge_projected_fields(
                    "json",
                    bytes,
                    &[ProjectedField {
                        key_path: &scope.key_path,
                        value: Some("literal-value"),
                    }],
                )?))
            }
        })
        .collect();
    let mut step_list: Vec<_> = scope_list
        .iter()
        .zip(&mut merge_list)
        .map(|(scope, merge)| ConfigProjectionStep {
            managed_fields: std::slice::from_ref(scope),
            merge,
        })
        .collect();
    let projected = merge_config_projections("json", b"{}", &mut step_list).unwrap();
    assert_eq!(
        document("json", projected.bytes()),
        json!({"a.b":"literal-value","a":{"b":"literal-value"},"ab":{"b":"literal-value"}})
    );
}
