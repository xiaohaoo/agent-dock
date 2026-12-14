use super::*;

pub(super) fn stream_body(protocol: &Protocol, challenge: Option<Uuid>, marker: &str) -> String {
    let event = |value: Value| format!("data: {value}\n\n");
    let call = challenge.map(|challenge| call_response(protocol, challenge));
    match protocol {
        Protocol::OpenaiChat => {
            let chunk = |delta: Value, finish: Value| {
                event(
                    json!({"id":"c1","object":"chat.completion.chunk","model":"model-a","choices":[{"index":0,"delta":delta,"finish_reason":finish}]}),
                )
            };
            if let Some(challenge) = challenge {
                let arguments = json!({"challenge":challenge}).to_string();
                let (left, right) = arguments.split_at(12);
                chunk(
                    json!({"role":"assistant","tool_calls":[{"index":0,"id":"call-probe","type":"function","function":{"name":"agent_dock_probe","arguments":left}}]}),
                    Value::Null,
                ) + &chunk(
                    json!({"tool_calls":[{"index":0,"function":{"arguments":right}}]}),
                    Value::Null,
                ) + &chunk(json!({}), json!("tool_calls"))
                    + "data: [DONE]\n\n"
            } else {
                response_body(protocol, true).replace("diagnostic-answer", marker)
            }
        }
        Protocol::OpenaiResponses => {
            if let Some(call) = call {
                let item = &call["output"][0];
                let arguments = item["arguments"].as_str().unwrap();
                let (left, right) = arguments.split_at(12);
                event(
                    json!({"type":"response.created","response":{"id":"r1","object":"response","model":"model-a","status":"in_progress"}}),
                ) + &event(
                    json!({"type":"response.output_item.added","output_index":0,"item":{"type":"function_call","id":"fc1","call_id":"call-probe","name":"agent_dock_probe","arguments":"","status":"in_progress"}}),
                ) + &event(
                    json!({"type":"response.function_call_arguments.delta","output_index":0,"item_id":"fc1","delta":left}),
                ) + &event(
                    json!({"type":"response.function_call_arguments.delta","output_index":0,"item_id":"fc1","delta":right}),
                ) + &event(
                    json!({"type":"response.function_call_arguments.done","output_index":0,"item_id":"fc1","arguments":arguments}),
                ) + &event(json!({"type":"response.output_item.done","output_index":0,"item":item}))
                    + &event(json!({"type":"response.completed","response":call}))
            } else {
                let response: Value = serde_json::from_str(
                    &response_body(protocol, false).replace("diagnostic-answer", marker),
                )
                .unwrap();
                let item = &response["output"][0];
                event(
                    json!({"type":"response.created","response":{"id":"r1","object":"response","model":"model-a","status":"in_progress"}}),
                ) + &event(
                    json!({"type":"response.output_item.added","output_index":0,"item":{"type":"message","id":"msg1","role":"assistant","content":[],"status":"in_progress"}}),
                ) + &event(
                    json!({"type":"response.output_text.delta","output_index":0,"content_index":0,"item_id":"msg1","delta":&marker[..18]}),
                ) + &event(
                    json!({"type":"response.output_text.delta","output_index":0,"content_index":0,"item_id":"msg1","delta":&marker[18..]}),
                ) + &event(
                    json!({"type":"response.output_text.done","output_index":0,"content_index":0,"item_id":"msg1","text":marker}),
                ) + &event(json!({"type":"response.output_item.done","output_index":0,"item":item}))
                    + &event(json!({"type":"response.completed","response":response}))
            }
        }
        Protocol::AnthropicMessages => {
            let mut body = event(
                json!({"type":"message_start","message":{"id":"a1","type":"message","role":"assistant","model":"model-a","content":[],"stop_reason":null,"usage":{"input_tokens":4,"output_tokens":0}}}),
            );
            if let Some(challenge) = challenge {
                let arguments = json!({"challenge":challenge}).to_string();
                let (left, right) = arguments.split_at(12);
                body += &event(
                    json!({"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"call-probe","name":"agent_dock_probe","input":{}}}),
                );
                for fragment in [left, right] {
                    body += &event(
                        json!({"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":fragment}}),
                    );
                }
            } else {
                body += &event(
                    json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
                );
                for fragment in [&marker[..18], &marker[18..]] {
                    body += &event(
                        json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":fragment}}),
                    );
                }
            }
            body + &event(json!({"type":"content_block_stop","index":0}))
                + &event(
                    json!({"type":"message_delta","delta":{"stop_reason":if challenge.is_some(){"tool_use"}else{"end_turn"}},"usage":{"output_tokens":2}}),
                )
                + &event(json!({"type":"message_stop"}))
        }
        Protocol::GeminiNative => {
            if let Some(call) = call {
                event(call)
            } else {
                response_body(protocol, true).replace("diagnostic-answer", marker)
            }
        }
    }
}

#[test]
fn provider_stream_tool_probe_rejects_corrupt_arguments_terminals_snapshots_and_signatures() {
    use crate::application::provider_probe_service::tool_stream::message;
    for protocol in [
        Protocol::OpenaiChat,
        Protocol::OpenaiResponses,
        Protocol::AnthropicMessages,
        Protocol::GeminiNative,
    ] {
        let fixture = ProbeFixture::new(protocol.clone());
        let body = stream_body(&protocol, Some(fixture.request.operation_id), "");
        assert!(
            message(&protocol, "model-a", body.as_bytes()).is_ok(),
            "{protocol:?}"
        );
        assert!(
            message(&protocol, "model-a", &body.as_bytes()[..body.len() / 2]).is_err(),
            "{protocol:?}"
        );
        let model_field = if protocol == Protocol::GeminiNative {
            "modelVersion"
        } else {
            "model"
        };
        let duplicate = body.replacen(
            "\"model-a\"",
            &format!("\"model-a\",\"{model_field}\":\"other\""),
            1,
        );
        assert!(
            message(&protocol, "model-a", duplicate.as_bytes()).is_err(),
            "{protocol:?}"
        );
        let repeated = body.clone() + &body;
        assert!(
            message(&protocol, "model-a", repeated.as_bytes()).is_err(),
            "{protocol:?}"
        );
        let signed = body.replacen(
            "\"model-a\"",
            "\"model-a\",\"thoughtSignature\":\"opaque\"",
            1,
        );
        assert!(
            message(&protocol, "model-a", signed.as_bytes()).is_err(),
            "{protocol:?}"
        );
        if protocol == Protocol::OpenaiResponses {
            for corrupted in [
                body.replacen("\"item_id\":\"fc1\"", "\"item_id\":\"other\"", 1),
                body.replace(
                    "response.function_call_arguments.done",
                    "response.function_call_arguments.delta",
                ),
            ] {
                assert!(message(&protocol, "model-a", corrupted.as_bytes()).is_err());
            }
            for needle in [
                "call-probe",
                "agent_dock_probe",
                &fixture.request.operation_id.to_string(),
            ] {
                // 仅破坏最后一次出现的完成快照，前面的增量仍完全合法。
                let position = body.rfind(needle).unwrap();
                let mut mismatch = body.clone();
                mismatch.replace_range(position..position + needle.len(), "changed");
                assert!(
                    message(&protocol, "model-a", mismatch.as_bytes()).is_err(),
                    "{needle}"
                );
            }
        }
        let marker = "agent-dock-result-11111111-1111-4111-8111-111111111111";
        let answer = stream_body(&protocol, None, marker);
        assert!(
            message(&protocol, "model-a", answer.as_bytes()).is_ok(),
            "{protocol:?} result"
        );
        if protocol == Protocol::AnthropicMessages {
            let hidden = answer.replacen("\"text\":\"\"", "\"text\":\"hidden-content\"", 1);
            assert!(message(&protocol, "model-a", hidden.as_bytes()).is_err());
        }
        if protocol == Protocol::OpenaiResponses {
            for needle in [marker, "msg1"] {
                let position = answer.rfind(needle).unwrap();
                let mut mismatch = answer.clone();
                mismatch.replace_range(position..position + needle.len(), "changed");
                assert!(
                    message(&protocol, "model-a", mismatch.as_bytes()).is_err(),
                    "{needle}"
                );
            }
        }
    }
}
