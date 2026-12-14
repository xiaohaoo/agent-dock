use super::*;
use crate::domain::Protocol;
use serde_json::json;

fn request() -> Value {
    json!({"model":"model-a","systemInstruction":{"parts":[{"text":"系统"}]},
        "contents":[{"role":"user","parts":[{"text":"问题"},{"inlineData":{"mimeType":"image/png","data":"aW1hZ2U="}}]},
            {"role":"model","parts":[{"text":"读取"},{"functionCall":{"id":"call-1","name":"read","args":{"path":"一"}}},{"functionCall":{"id":"call-2","name":"read","args":{"path":"二"}}}]},
            {"role":"user","parts":[{"functionResponse":{"id":"call-2","name":"read","response":{"output":"二"}}},{"functionResponse":{"id":"call-1","name":"read","response":{"output":"一"}}},{"text":"继续"}]}],
        "tools":[{"functionDeclarations":[{"name":"read","parameters":{"type":"OBJECT","properties":{"path":{"type":"STRING"}},"required":["path"]}}]}],
        "toolConfig":{"functionCallingConfig":{"mode":"ANY","allowedFunctionNames":["read"]}},
        "generationConfig":{"maxOutputTokens":64,"temperature":0,"topP":1}})
}

fn response(protocol: &Protocol) -> Value {
    match protocol {
        Protocol::OpenaiChat => {
            json!({"id":"chat-1","object":"chat.completion","model":"actual","choices":[{"index":0,"message":{"role":"assistant","content":"回答","tool_calls":[{"id":"call-3","type":"function","function":{"name":"read","arguments":"{\"path\":\"三\"}"}}]},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":12,"completion_tokens":4,"total_tokens":16,"prompt_tokens_details":{"cached_tokens":2,"cache_write_tokens":0},"completion_tokens_details":{"reasoning_tokens":0}}})
        }
        Protocol::OpenaiResponses => {
            json!({"id":"resp-1","object":"response","model":"actual","status":"completed","output":[{"id":"msg-1","type":"message","status":"completed","role":"assistant","content":[{"type":"output_text","text":"回答","annotations":[]}]},{"id":"fc-1","type":"function_call","status":"completed","call_id":"call-3","name":"read","arguments":"{\"path\":\"三\"}"}],"usage":{"input_tokens":12,"output_tokens":4,"total_tokens":16,"input_tokens_details":{"cached_tokens":2},"output_tokens_details":{"reasoning_tokens":0}}})
        }
        Protocol::AnthropicMessages => {
            json!({"id":"msg-1","type":"message","role":"assistant","model":"actual","stop_reason":"tool_use","stop_sequence":null,"content":[{"type":"text","text":"回答"},{"type":"tool_use","id":"call-3","name":"read","input":{"path":"三"}}],"usage":{"input_tokens":10,"output_tokens":4,"cache_read_input_tokens":2,"cache_creation_input_tokens":0}})
        }
        _ => unreachable!(),
    }
}

fn protocol_list() -> [Protocol; 3] {
    [
        Protocol::OpenaiChat,
        Protocol::OpenaiResponses,
        Protocol::AnthropicMessages,
    ]
}

#[test]
fn requests_preserve_parallel_identity_images_schema_and_explicit_options() {
    for protocol in protocol_list() {
        let output = decode_request(&request(), &protocol, false).unwrap();
        assert_eq!(output["model"], "model-a");
        match protocol {
            Protocol::OpenaiChat => {
                assert_eq!(output["messages"][2]["tool_calls"][1]["id"], "call-2");
                assert_eq!(output["messages"][3]["tool_call_id"], "call-2");
                assert_eq!(
                    output["tools"][0]["function"]["parameters"]["properties"]["path"]["type"],
                    "string"
                );
                assert_eq!(output["tools"][0]["function"]["strict"], false);
                assert_eq!(
                    output["messages"][1]["content"][1]["image_url"]["url"],
                    "data:image/png;base64,aW1hZ2U="
                );
            }
            Protocol::OpenaiResponses => {
                assert_eq!(output["store"], false);
                assert_eq!(output["tools"][0]["strict"], false);
                assert!(
                    output["input"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|item| item["type"] == "function_call_output"
                            && item["call_id"] == "call-2")
                );
            }
            Protocol::AnthropicMessages => {
                assert_eq!(output["max_tokens"], 64);
                assert_eq!(output["messages"].as_array().unwrap().len(), 3);
                assert_eq!(output["messages"][2]["content"][0]["tool_use_id"], "call-2");
                assert_eq!(output["messages"][2]["content"][1]["tool_use_id"], "call-1");
                assert_eq!(output["messages"][2]["content"][2]["text"], "继续");
            }
            _ => unreachable!(),
        }
    }
}

#[test]
fn requests_reject_ambiguous_or_incomplete_tool_history_and_semantic_loss() {
    let mut case_list = Vec::new();
    let original = request();
    let mut value = original.clone();
    value["contents"][1]["parts"][1]["functionCall"]
        .as_object_mut()
        .unwrap()
        .remove("id");
    case_list.push(value);
    let mut value = original.clone();
    value["contents"][2]["parts"][0]["functionResponse"]["name"] = json!("other");
    case_list.push(value);
    let mut value = original.clone();
    value["contents"][2]["parts"][1]["functionResponse"]["id"] = json!("call-2");
    case_list.push(value);
    let mut value = original.clone();
    value["contents"][2]["parts"]
        .as_array_mut()
        .unwrap()
        .remove(0);
    case_list.push(value);
    let mut value = original.clone();
    value["contents"][1]["parts"]
        .as_array_mut()
        .unwrap()
        .swap(0, 1);
    case_list.push(value);
    let mut value = original.clone();
    value["contents"][2]["parts"]
        .as_array_mut()
        .unwrap()
        .swap(0, 2);
    case_list.push(value);
    let mut value = original.clone();
    value["contents"][1]["parts"][0]["thought"] = json!(false);
    case_list.push(value);
    let mut value = original.clone();
    value["contents"][0]["parts"][0]["text"] = json!("");
    case_list.push(value);
    let mut value = original.clone();
    value["generationConfig"]["topK"] = json!(1);
    case_list.push(value);
    let mut value = original.clone();
    value["toolConfig"]["functionCallingConfig"]["mode"] = json!("VALIDATED");
    case_list.push(value);
    let mut value = original.clone();
    value["tools"][0]["functionDeclarations"][0]["parameters"]["additionalProperties"] =
        json!(false);
    case_list.push(value);
    let mut value = original.clone();
    value["contents"].as_array_mut().unwrap().pop();
    case_list.push(value);
    for (index, value) in case_list.iter().enumerate() {
        for protocol in protocol_list() {
            assert!(
                decode_request(value, &protocol, false).is_err(),
                "{index} {protocol:?}"
            );
        }
    }
    assert_eq!(
        decode_request(&original, &Protocol::AnthropicMessages, true).unwrap()["stream"],
        true
    );
}

#[test]
fn messages_requires_explicit_limit_and_none_choice_stays_native() {
    let mut value = request();
    value["toolConfig"]["functionCallingConfig"] = json!({"mode":"NONE"});
    assert_eq!(
        decode_request(&value, &Protocol::AnthropicMessages, false).unwrap()["tool_choice"],
        json!({"type":"none"})
    );
    value["generationConfig"]
        .as_object_mut()
        .unwrap()
        .remove("maxOutputTokens");
    assert_eq!(
        decode_request(&value, &Protocol::AnthropicMessages, false),
        Err("unsupported_format")
    );
    value["generationConfig"]["maxOutputTokens"] = json!(64);
    value["generationConfig"]["temperature"] = json!(1.5);
    assert_eq!(
        decode_request(&value, &Protocol::AnthropicMessages, false),
        Err("unsupported_format")
    );
}

#[test]
fn tool_modes_and_raw_schema_preserve_constraints_without_strict_normalization() {
    let mut value = request();
    let raw_schema = json!({"type":"object","properties":{"count":{"type":"integer","minimum":1}},"additionalProperties":false});
    value["tools"][0]["functionDeclarations"][0]
        .as_object_mut()
        .unwrap()
        .remove("parameters");
    value["tools"][0]["functionDeclarations"][0]["parametersJsonSchema"] = raw_schema.clone();
    for (mode, chat_choice, messages_choice) in [
        ("AUTO", "auto", "auto"),
        ("ANY", "required", "any"),
        ("NONE", "none", "none"),
    ] {
        value["toolConfig"]["functionCallingConfig"] = json!({"mode":mode});
        for protocol in protocol_list() {
            let output = decode_request(&value, &protocol, false).unwrap();
            match protocol {
                Protocol::OpenaiChat => {
                    assert_eq!(output["tools"][0]["function"]["parameters"], raw_schema);
                    assert_eq!(output["tool_choice"], chat_choice);
                }
                Protocol::OpenaiResponses => {
                    assert_eq!(output["tools"][0]["parameters"], raw_schema);
                    assert_eq!(output["tools"][0]["strict"], false);
                    assert_eq!(output["tool_choice"], chat_choice);
                }
                Protocol::AnthropicMessages => {
                    assert_eq!(output["tools"][0]["input_schema"], raw_schema);
                    assert_eq!(output["tool_choice"]["type"], messages_choice);
                }
                _ => unreachable!(),
            }
        }
    }
    value["toolConfig"]["functionCallingConfig"] =
        json!({"mode":"ANY","allowedFunctionNames":["read","other"]});
    assert_eq!(
        decode_request(&value, &Protocol::OpenaiChat, false),
        Err("unsupported_format")
    );
    let mut nested = json!({"type":"STRING"});
    for _ in 0..34 {
        nested = json!({"type":"ARRAY","items":nested});
    }
    value["tools"][0]["functionDeclarations"][0]
        .as_object_mut()
        .unwrap()
        .remove("parametersJsonSchema");
    value["tools"][0]["functionDeclarations"][0]["parameters"] = nested;
    assert_eq!(
        decode_request(&value, &Protocol::OpenaiChat, false),
        Err("unsupported_format")
    );
}

#[test]
fn responses_preserve_native_usage_and_ordered_text_and_calls() {
    for protocol in protocol_list() {
        let (output, measurement) = encode_json(&protocol, &response(&protocol)).unwrap();
        assert_eq!(output["modelVersion"], "actual");
        assert_eq!(output["candidates"][0]["finishReason"], "STOP");
        assert_eq!(
            output["candidates"][0]["content"]["parts"],
            json!([{"text":"回答"},{"functionCall":{"id":"call-3","name":"read","args":{"path":"三"}}}])
        );
        assert_eq!(
            output["usageMetadata"],
            json!({"promptTokenCount":12,"candidatesTokenCount":4,"totalTokenCount":16,"cachedContentTokenCount":2})
        );
        assert_eq!(measurement.usage.input_tokens, Some(10));
        assert_eq!(measurement.usage.cache_read_tokens, Some(2));
        assert_eq!(measurement.usage.cache_write_tokens, Some(0));
        assert_eq!(measurement.usage.output_tokens, Some(4));
        assert_eq!(measurement.actual_model.as_deref(), Some("actual"));
    }
}

#[test]
fn missing_usage_is_unknown_and_output_detail_absence_does_not_invent_candidates() {
    for protocol in protocol_list() {
        let mut value = response(&protocol);
        value.as_object_mut().unwrap().remove("usage");
        let (output, measurement) = encode_json(&protocol, &value).unwrap();
        assert!(output.get("usageMetadata").is_none());
        assert_eq!(measurement.usage.input_tokens, None);
        assert_eq!(measurement.usage.output_tokens, None);
    }
    for (protocol, key) in [
        (Protocol::OpenaiChat, "completion_tokens_details"),
        (Protocol::OpenaiResponses, "output_tokens_details"),
    ] {
        let mut value = response(&protocol);
        value["usage"].as_object_mut().unwrap().remove(key);
        let (output, measurement) = encode_json(&protocol, &value).unwrap();
        assert!(
            output["usageMetadata"]
                .get("candidatesTokenCount")
                .is_none()
        );
        assert_eq!(measurement.usage.output_tokens, Some(4));
    }
    let mut value = response(&Protocol::AnthropicMessages);
    value["usage"]
        .as_object_mut()
        .unwrap()
        .remove("cache_creation_input_tokens");
    let (output, measurement) = encode_json(&Protocol::AnthropicMessages, &value).unwrap();
    assert!(output["usageMetadata"].get("promptTokenCount").is_none());
    assert!(output["usageMetadata"].get("totalTokenCount").is_none());
    assert_eq!(measurement.usage.input_tokens, Some(10));
}

#[test]
fn responses_reject_hidden_reasoning_bad_arguments_annotations_and_order_loss() {
    for protocol in protocol_list() {
        let mut value = response(&protocol);
        match protocol {
            Protocol::OpenaiChat => {
                value["usage"]["completion_tokens_details"]["reasoning_tokens"] = json!(1)
            }
            Protocol::OpenaiResponses => {
                value["usage"]["output_tokens_details"]["reasoning_tokens"] = json!(1)
            }
            Protocol::AnthropicMessages => {
                value["content"][0] =
                    json!({"type":"thinking","thinking":"secret","signature":"sig"})
            }
            _ => unreachable!(),
        }
        assert_eq!(
            encode_json(&protocol, &value).err(),
            Some("unsupported_format")
        );
        let mut value = response(&protocol);
        match protocol {
            Protocol::OpenaiChat => {
                value["choices"][0]["message"]["tool_calls"][0]["function"]["arguments"] =
                    json!("[]")
            }
            Protocol::OpenaiResponses => value["output"][1]["arguments"] = json!("[]"),
            Protocol::AnthropicMessages => value["content"][1]["input"] = json!([]),
            _ => unreachable!(),
        }
        assert!(encode_json(&protocol, &value).is_err());
    }
    let mut value = response(&Protocol::OpenaiResponses);
    value["output"][0]["content"][0]["annotations"] = json!([{"type":"citation"}]);
    assert_eq!(
        encode_json(&Protocol::OpenaiResponses, &value).err(),
        Some("unsupported_format")
    );
    let mut value = response(&Protocol::OpenaiResponses);
    value["output"].as_array_mut().unwrap().swap(0, 1);
    assert_eq!(
        encode_json(&Protocol::OpenaiResponses, &value).err(),
        Some("unsupported_format")
    );
    let mut value = response(&Protocol::AnthropicMessages);
    value["content"].as_array_mut().unwrap().swap(0, 1);
    assert_eq!(
        encode_json(&Protocol::AnthropicMessages, &value).err(),
        Some("unsupported_format")
    );
}

#[test]
fn length_only_accepts_explicit_native_termination_and_valid_measurement() {
    for protocol in protocol_list() {
        let mut value = response(&protocol);
        match protocol {
            Protocol::OpenaiChat => value["choices"][0]["finish_reason"] = json!("length"),
            Protocol::OpenaiResponses => {
                value["status"] = json!("incomplete");
                value["incomplete_details"] = json!({"reason":"max_output_tokens"});
            }
            Protocol::AnthropicMessages => value["stop_reason"] = json!("max_tokens"),
            _ => unreachable!(),
        }
        assert_eq!(
            encode_json(&protocol, &value).unwrap().0["candidates"][0]["finishReason"],
            "MAX_TOKENS"
        );
        value["usage"] = json!({"input_tokens":-1,"output_tokens":4,"prompt_tokens":-1});
        assert!(encode_json(&protocol, &value).is_err());
    }
}

#[test]
fn content_and_body_budgets_reject_without_truncation() {
    let mut value = request();
    value["contents"] = json!([{"role":"user","parts":vec![json!({"text":"x"});1025]}]);
    assert_eq!(
        decode_request(&value, &Protocol::OpenaiChat, false),
        Err("body_too_large")
    );
    value["contents"] = json!([{"role":"user","parts":[{"text":"x".repeat(MAX_BODY_BYTES)}]}]);
    assert_eq!(
        decode_request(&value, &Protocol::OpenaiChat, false),
        Err("body_too_large")
    );
    let mut value = response(&Protocol::AnthropicMessages);
    value["content"] = json!(vec![json!({"type":"text","text":"x"}); 1025]);
    assert_eq!(
        encode_json(&Protocol::AnthropicMessages, &value).err(),
        Some("body_too_large")
    );
}
