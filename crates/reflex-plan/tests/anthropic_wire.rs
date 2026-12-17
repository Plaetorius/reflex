//! The Anthropic provider's offline parts on hand-written fixtures in the
//! documented format: SSE decoding, stream folding, the request body, the
//! history and the error messages. No network, no key.

use reflex_plan::anthropic::{
    http_error, stream_error, AnthropicConfig, Conversation, PriceCard, SseDecoder, SseEvent,
    StreamFold, StreamItem, Thinking, TurnUsage,
};
use reflex_types::{LlmError, SessionConfig};
use serde_json::json;

/// A stream in the documented shape: a thinking block with an empty text
/// and a signature, a ping, then a text block carrying two plan lines.
const STREAM: &str = concat!(
    "event: message_start\n",
    "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"type\":\"message\",\"role\":\"assistant\",\"content\":[],\"model\":\"claude-haiku-5-5\",\"stop_reason\":null,\"stop_sequence\":null,\"usage\":{\"input_tokens\":40,\"cache_creation_input_tokens\":1200,\"cache_read_input_tokens\":0,\"output_tokens\":1}}}\n",
    "\n",
    "event: content_block_start\n",
    "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"thinking\",\"thinking\":\"\",\"signature\":\"\"}}\n",
    "\n",
    "event: content_block_delta\n",
    "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"\"}}\n",
    "\n",
    "event: content_block_delta\n",
    "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"signature_delta\",\"signature\":\"c2ln\"}}\n",
    "\n",
    "event: content_block_stop\n",
    "data: {\"type\":\"content_block_stop\",\"index\":0}\n",
    "\n",
    "event: ping\n",
    "data: {\"type\": \"ping\"}\n",
    "\n",
    "event: content_block_start\n",
    "data: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"text\",\"text\":\"\",\"citations\":null}}\n",
    "\n",
    "event: content_block_delta\n",
    "data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"text_delta\",\"text\":\"{\\\"action\\\":{\\\"press\\\":\\\"cmd+f\\\"}}\\n{\\\"do\"}}\n",
    "\n",
    "event: content_block_delta\n",
    "data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"text_delta\",\"text\":\"ne\\\":true}\\n\"}}\n",
    "\n",
    "event: some_future_event\n",
    "data: {\"type\":\"some_future_event\",\"x\":1}\n",
    "\n",
    "event: content_block_stop\n",
    "data: {\"type\":\"content_block_stop\",\"index\":1}\n",
    "\n",
    "event: message_delta\n",
    "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\",\"stop_sequence\":null},\"usage\":{\"output_tokens\":31}}\n",
    "\n",
    "event: message_stop\n",
    "data: {\"type\":\"message_stop\"}\n",
    "\n",
);

fn run(chunks: &[&[u8]]) -> (StreamFold, String, bool) {
    let mut dec = SseDecoder::new();
    let mut fold = StreamFold::new();
    let mut text = String::new();
    let mut done = false;
    for c in chunks {
        for ev in dec.push(c).unwrap() {
            match fold.apply(&ev).unwrap() {
                Some(StreamItem::Text(t)) => text.push_str(&t),
                Some(StreamItem::Done) => done = true,
                None => {}
            }
        }
    }
    (fold, text, done)
}

#[test]
fn a_documented_stream_folds_to_text_usage_and_the_assistant_message() {
    let (fold, text, done) = run(&[STREAM.as_bytes()]);
    assert!(done);
    assert_eq!(
        text,
        "{\"action\":{\"press\":\"cmd+f\"}}\n{\"done\":true}\n"
    );
    assert_eq!(fold.stop_reason(), Some("end_turn"));
    assert_eq!(
        fold.usage(),
        TurnUsage {
            input_tokens: 40,
            cache_creation_input_tokens: 1200,
            cache_read_input_tokens: 0,
            output_tokens: 31,
        }
    );
    // Thinking is kept with its (empty) text and signature, to be sent back
    // unchanged; null fields are dropped.
    assert_eq!(
        fold.assistant_blocks(),
        vec![
            json!({"type": "thinking", "thinking": "", "signature": "c2ln"}),
            json!({"type": "text", "text": text}),
        ]
    );
}

#[test]
fn chunk_boundaries_anywhere_give_the_same_result_even_inside_a_character() {
    let mut s = STREAM.replace("cmd+f", "cmd+é");
    s = s.replace("\n", "\r\n");
    let bytes = s.as_bytes();
    let (_, whole, _) = run(&[bytes]);
    assert!(whole.contains("cmd+é"));
    for size in [1, 2, 3, 7, 64] {
        let chunks: Vec<&[u8]> = bytes.chunks(size).collect();
        let (fold, text, done) = run(&chunks);
        assert_eq!(text, whole, "chunk size {size}");
        assert!(done && fold.is_done());
    }
}

#[test]
fn a_cut_off_turn_keeps_only_its_text() {
    let cut = STREAM.split("event: message_delta").next().unwrap();
    let (fold, _, done) = run(&[cut.as_bytes()]);
    assert!(!done);
    let blocks = fold.assistant_blocks();
    assert_eq!(blocks.len(), 1);
    assert_eq!(blocks[0]["type"], "text");
}

#[test]
fn an_error_event_fails_with_its_type_only() {
    let ev = SseEvent {
        event: "error".into(),
        data: r#"{"type":"error","error":{"type":"overloaded_error","message":"Overloaded: secret request text"}}"#.into(),
    };
    let err = StreamFold::new().apply(&ev).unwrap_err();
    let LlmError::Provider(msg) = err else {
        panic!("{err:?}")
    };
    assert!(msg.contains("overloaded_error"));
    assert!(!msg.contains("secret"));
    assert_eq!(
        stream_error(&json!({"error": {"type": "a\nb"}})),
        LlmError::Provider("anthropic: stream error ab".into())
    );
}

#[test]
fn http_errors_name_status_type_request_and_retry_but_never_the_message() {
    let body = br#"{"type":"error","error":{"type":"rate_limit_error","message":"quoting your request: hunter2"},"request_id":"req_011CSHoEeqs5C35K2UUqR7Fy"}"#;
    let LlmError::Provider(msg) = http_error(429, body, Some("7")) else {
        panic!()
    };
    assert!(msg.contains("HTTP 429 rate_limit_error"), "{msg}");
    assert!(msg.contains("req_011CSHoEeqs5C35K2UUqR7Fy"));
    assert!(msg.contains("retry after 7 s"));
    assert!(!msg.contains("hunter2"));
    let LlmError::Provider(msg) = http_error(401, b"not json", None) else {
        panic!()
    };
    assert!(
        msg.contains("key was refused") && msg.contains("HTTP 401 unknown"),
        "{msg}"
    );
}

fn session() -> SessionConfig {
    SessionConfig {
        system: "SYSTEM PROMPT".into(),
        max_tokens: 2048,
        json_schema: None,
    }
}

#[test]
fn the_request_body_streams_caches_and_caps_output() {
    let cfg = AnthropicConfig::default();
    let mut c = Conversation::new();
    c.push_text("MODE: act\nREQUEST: hello".into());
    assert!(c.commit_user());
    let body = c.request_body(&cfg, &session());
    assert_eq!(body["model"], "claude-haiku-5-5");
    assert_eq!(body["stream"], true);
    assert_eq!(body["max_tokens"], 1024, "lowered to max_output_tokens");
    assert_eq!(
        body["system"],
        json!([{"type": "text", "text": "SYSTEM PROMPT", "cache_control": {"type": "ephemeral"}}])
    );
    assert_eq!(body["cache_control"], json!({"type": "ephemeral"}));
    assert_eq!(body["output_config"], json!({"effort": "low"}));
    // Thinking is off unless asked for: a plan is a few short lines.
    assert_eq!(body["thinking"], json!({"type": "disabled"}));
    for banned in ["temperature", "top_p", "top_k"] {
        assert!(
            body.get(banned).is_none(),
            "{banned} is rejected by the API version"
        );
    }
    assert_eq!(
        body["messages"],
        json!([{"role": "user", "content": [{"type": "text", "text": "MODE: act\nREQUEST: hello"}]}])
    );

    let cfg = AnthropicConfig {
        thinking: Thinking::Default,
        effort: None,
        cache_system: false,
        cache_conversation: false,
        ..AnthropicConfig::default()
    };
    let body = c.request_body(&cfg, &session());
    assert!(body.get("thinking").is_none(), "the model's default");
    assert!(body.get("output_config").is_none() && body.get("cache_control").is_none());
    assert!(body["system"][0].get("cache_control").is_none());
}

#[test]
fn history_alternates_roles_and_a_cut_drops_thinking() {
    let mut c = Conversation::new();
    assert!(!c.commit_user(), "nothing to answer");
    c.push_text("first".into());
    c.commit_user();
    c.push_assistant(vec![]);
    // The turn produced nothing: the next text joins the same user message.
    c.push_text("feedback".into());
    c.commit_user();
    assert_eq!(c.len(), 1);
    c.push_assistant(vec![
        json!({"type": "thinking", "thinking": "", "signature": "s"}),
        json!({"type": "text", "text": "x".repeat(500)}),
    ]);
    c.push_text("second".into());
    c.commit_user();
    assert_eq!(c.len(), 3);
    let body = c.request_body(&AnthropicConfig::default(), &session());
    let roles: Vec<&str> = body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["role"].as_str().unwrap())
        .collect();
    assert_eq!(roles, ["user", "assistant", "user"]);

    // Cutting keeps the last user message and starts on a user message.
    assert!(c.trim(200));
    let body = c.request_body(&AnthropicConfig::default(), &session());
    let msgs = body["messages"].as_array().unwrap();
    assert_eq!(msgs[0]["role"], "user");
    assert!(!body["messages"].to_string().contains("\"thinking\""));

    // A failed request leaves no user message behind.
    c.drop_last_user();
    assert_eq!(msgs.len(), 1);
    assert!(c.is_empty());
}

#[test]
fn only_https_or_loopback_http_is_accepted_and_model_ids_are_plain() {
    let with = |url: &str| AnthropicConfig {
        base_url: url.into(),
        ..AnthropicConfig::default()
    };
    assert!(with("https://api.anthropic.com").check().is_ok());
    assert!(with("https://api.anthropic.com/").check().is_ok());
    assert!(with("http://127.0.0.1:4321").check().is_ok());
    for bad in [
        "http://api.anthropic.com",
        "http://example.com:80",
        "https://api.anthropic.com/v1",
        "https://user@host",
        "ftp://x",
        "",
    ] {
        assert!(with(bad).check().is_err(), "{bad}");
    }
    let cfg = AnthropicConfig {
        model: "claude-haiku-5-5/../x".into(),
        ..AnthropicConfig::default()
    };
    assert!(cfg.check().is_err());
}

#[test]
fn listed_prices_give_the_cost_and_the_long_prompt_card() {
    let p = PriceCard::listed("claude-haiku-5-5").unwrap();
    let u = TurnUsage {
        input_tokens: 1_000_000,
        cache_creation_input_tokens: 0,
        cache_read_input_tokens: 0,
        output_tokens: 0,
    };
    // Over 100,000 prompt tokens: the long-prompt input price.
    assert!((p.cost(&u) - 0.50).abs() < 1e-9);
    let u = TurnUsage {
        input_tokens: 2_000,
        cache_creation_input_tokens: 1_000,
        cache_read_input_tokens: 10_000,
        output_tokens: 300,
    };
    let want = (2_000.0 * 0.10 + 1_000.0 * 0.125 + 10_000.0 * 0.01 + 300.0 * 0.50) / 1e6;
    assert!((p.cost(&u) - want).abs() < 1e-12);
    assert!(PriceCard::listed("unknown-model").is_none());
}

#[test]
fn only_message_delta_reports_the_output_count() {
    use reflex_plan::anthropic::{SseEvent, StreamFold};
    let ev = |event: &str, data: &str| SseEvent {
        event: event.into(),
        data: data.into(),
    };
    let mut f = StreamFold::new();
    f.apply(&ev(
        "message_start",
        r#"{"type":"message_start","message":{"usage":{"input_tokens":900,"output_tokens":1}}}"#,
    ))
    .unwrap();
    // Cut here: the input is known, the output is not, so the session
    // counts max_tokens for it.
    assert_eq!(f.usage_reported(), (true, false));
    f.apply(&ev(
        "message_delta",
        r#"{"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":20}}"#,
    ))
    .unwrap();
    assert_eq!(f.usage_reported(), (true, true));
    assert_eq!(f.usage().output_tokens, 20);
}
