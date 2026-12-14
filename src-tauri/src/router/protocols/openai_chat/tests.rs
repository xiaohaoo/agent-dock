use super::*;
use serde_json::json;

fn chunk() -> Value {
    json!({"id":"chat-padding","object":"chat.completion.chunk","model":"actual","choices":[{"index":0,"delta":{"role":"assistant","content":"中文"},"finish_reason":"stop"}]})
}

fn frame(value: &Value) -> Vec<u8> {
    format!("data: {value}\n\n").into_bytes()
}

#[test]
fn chat_obfuscation_is_preserved_across_utf8_fragments_without_changing_usage() {
    for padding in [json!("opaque-填充"), json!(""), Value::Null] {
        let mut source = chunk();
        source["obfuscation"] = padding;
        let mut observer = ChatUsageObserver::new(true);
        let mut output_list = Vec::new();
        for byte in frame(&source) {
            output_list.extend(observer.feed_for_client(&[byte], true).unwrap().1);
        }
        let output: Value =
            serde_json::from_slice(output_list[0].strip_prefix(b"data: ").unwrap()).unwrap();
        assert_eq!(output["obfuscation"], source["obfuscation"]);
        assert_eq!(output["choices"], source["choices"]);
        assert_eq!(observer.measurement().usage, UsageSnapshot::default());
        observer.feed(b"data: [DONE]\n\n").unwrap();
        observer.finish().unwrap();
    }
}

#[test]
fn chat_obfuscation_rejects_nonstring_padding_and_does_not_accept_padding_only_events() {
    for padding in [
        json!(false),
        json!(1),
        json!([]),
        json!({"private":"hidden"}),
    ] {
        let mut source = chunk();
        source["obfuscation"] = padding;
        assert_eq!(
            ChatUsageObserver::new(true).feed(&frame(&source)),
            Err("parse_failed")
        );
    }
    assert_eq!(
        ChatUsageObserver::new(true).feed(&frame(&json!({"obfuscation":"padding"}))),
        Err("parse_failed")
    );
}

#[test]
fn chat_obfuscation_counts_against_the_original_event_budget() {
    let mut source = chunk();
    source["obfuscation"] = json!("x".repeat(MAX_EVENT_BYTES));
    assert_eq!(
        ChatUsageObserver::new(true).feed(&frame(&source)),
        Err("body_too_large")
    );
}

#[test]
fn chat_obfuscation_is_not_enabled_for_nonstream_json() {
    let mut source = chunk();
    source["object"] = json!("chat.completion");
    source["choices"][0]["message"] = source["choices"][0]["delta"].take();
    for padding in [json!(""), json!("padding"), Value::Null] {
        source["obfuscation"] = padding.clone();
        let mut observer = ChatUsageObserver::new(false);
        observer
            .feed(&serde_json::to_vec(&source).unwrap())
            .unwrap();
        assert_eq!(
            observer.finish(),
            if padding.is_null() {
                Ok(())
            } else {
                Err("unsupported_format")
            }
        );
    }
}
