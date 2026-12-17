//! The OpenAI-compatible transport against a fake server on the loopback
//! interface. Built only with `--features openai`. Nothing leaves the
//! machine.
//!
//! The fake speaks just enough HTTP/1.1: keep-alive, Content-Length
//! bodies, `GET /v1/models` and a streamed `POST /v1/chat/completions` in
//! the chat-completions chunk format.
#![cfg(feature = "openai")]

use reflex_plan::anthropic::{BudgetLimits, BudgetRefusal, PriceCard, SpendGuard};
use reflex_plan::openai::{OpenAiConfig, OpenAiProvider, OutputMode, LINE_TOOL};
use reflex_plan::{ApiKey, PlannerConfig, TextPlanner};
use reflex_types::{
    AppId, AxNode, AxTree, CancelToken, Feedback, LlmError, Observer, PlanBackend, PlanError,
    PlanEvent, PlanRequest, Planner, StepAction,
};
use serde_json::json;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

const FAKE_KEY: &str = "fake-key-for-loopback-test";

#[derive(Debug, Clone)]
struct Seen {
    method: String,
    path: String,
    auth: Option<String>,
    body: String,
}

#[derive(Default)]
struct Log {
    requests: Vec<Seen>,
    connections: usize,
}

fn chunk(v: serde_json::Value) -> String {
    format!("data: {v}\n\n")
}

/// A streamed answer whose content is `text`, cut in two chunks.
fn text_stream(text: &str) -> String {
    let (a, b) = text.split_at(text.len() / 2);
    let mut s = String::new();
    for part in [a, b] {
        s.push_str(&chunk(
            json!({"choices": [{"index": 0, "delta": {"content": part}}]}),
        ));
    }
    s.push_str(&chunk(
        json!({"choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]}),
    ));
    s.push_str(&chunk(
        json!({"choices": [], "usage": {"prompt_tokens": 900, "completion_tokens": 20}}),
    ));
    s.push_str("data: [DONE]\n\n");
    s
}

/// A streamed answer of tool calls, one per line, arguments in pieces.
fn tool_stream(lines: &[serde_json::Value]) -> String {
    let mut s = String::new();
    for (i, line) in lines.iter().enumerate() {
        let args = json!({ "line": line }).to_string();
        let (a, b) = args.split_at(args.len() / 2);
        s.push_str(&chunk(
            json!({"choices": [{"index": 0, "delta": {"tool_calls": [
            {"index": i, "id": format!("call_{i}"), "type": "function",
             "function": {"name": LINE_TOOL, "arguments": a}}]}}]}),
        ));
        s.push_str(&chunk(
            json!({"choices": [{"index": 0, "delta": {"tool_calls": [
            {"index": i, "function": {"arguments": b}}]}}]}),
        ));
    }
    s.push_str(&chunk(
        json!({"choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}]}),
    ));
    s.push_str(&chunk(
        json!({"choices": [], "usage": {"prompt_tokens": 500, "completion_tokens": 30}}),
    ));
    s.push_str("data: [DONE]\n\n");
    s
}

fn serve(conn: TcpStream, log: Arc<Mutex<Log>>, answer: String) {
    let mut r = BufReader::new(conn.try_clone().unwrap());
    let mut w = conn;
    loop {
        let mut start = String::new();
        if r.read_line(&mut start).unwrap_or(0) == 0 {
            return;
        }
        let mut parts = start.split_whitespace();
        let method = parts.next().unwrap_or("").to_owned();
        let path = parts.next().unwrap_or("").to_owned();
        let (mut len, mut auth) = (0usize, None);
        loop {
            let mut h = String::new();
            r.read_line(&mut h).unwrap();
            let h = h.trim_end();
            if h.is_empty() {
                break;
            }
            let (name, value) = h.split_once(':').unwrap();
            let value = value.trim().to_owned();
            match name.to_ascii_lowercase().as_str() {
                "content-length" => len = value.parse().unwrap(),
                "authorization" => auth = Some(value),
                _ => {}
            }
        }
        let mut body = vec![0; len];
        r.read_exact(&mut body).unwrap();
        log.lock().unwrap().requests.push(Seen {
            method: method.clone(),
            path,
            auth,
            body: String::from_utf8(body).unwrap(),
        });
        let (status, ctype, payload) = if method == "GET" {
            (
                "200 OK",
                "application/json",
                r#"{"object":"list","data":[{"id":"local-model","object":"model"}]}"#.to_owned(),
            )
        } else if answer == "REFUSE" {
            (
                "401 Unauthorized",
                "application/json",
                r#"{"error":{"message":"the request said: secret words","type":"invalid_request_error"}}"#
                    .to_owned(),
            )
        } else {
            ("200 OK", "text/event-stream", answer.clone())
        };
        write!(
            w,
            "HTTP/1.1 {status}\r\ncontent-type: {ctype}\r\ncontent-length: {}\r\n\r\n{payload}",
            payload.len()
        )
        .unwrap();
        w.flush().unwrap();
    }
}

fn fake_server(answer: String) -> (String, Arc<Mutex<Log>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let log: Arc<Mutex<Log>> = Arc::default();
    let l2 = Arc::clone(&log);
    std::thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            l2.lock().unwrap().connections += 1;
            let (l3, a) = (Arc::clone(&l2), answer.clone());
            std::thread::spawn(move || serve(conn, l3, a));
        }
    });
    (base, log)
}

struct Fixture;
impl Observer for Fixture {
    fn tree(&self) -> Option<AxTree> {
        let mut root = AxNode::new("Application");
        root.title = Some("Fixture".into());
        Some(AxTree {
            app: AppId::from("fixture"),
            captured_unix_ms: 1,
            partial: false,
            pid: None,
            frontmost: true,
            window_title: None,
            cuts: Vec::new(),
            root,
        })
    }
    fn changed_frame(&self) -> Option<reflex_types::Frame> {
        None
    }
}

fn request() -> PlanRequest {
    PlanRequest {
        request: "press cmd k".into(),
        now_unix_ms: 1,
        app: Some(AppId::from("fixture")),
        backend: PlanBackend::Text,
        audio: None,
        app_map: None,
        show_only: false,
    }
}

fn plan(planner: &TextPlanner) -> (Result<reflex_types::LlmUsage, PlanError>, Vec<StepAction>) {
    let mut steps = Vec::new();
    let r = planner.plan(&request(), &Fixture, &CancelToken::new(), &mut |ev| {
        if let PlanEvent::Step { step, .. } = ev {
            steps.push(step.action);
        }
        Feedback::Ok
    });
    (r, steps)
}

fn guard() -> Arc<SpendGuard> {
    Arc::new(SpendGuard::new(BudgetLimits::default(), None))
}

const PLAN: &str = "{\"action\":{\"press\":\"cmd+k\"}}\n{\"done\":true}\n";

#[test]
fn a_local_server_plans_in_lines_mode_without_a_key_and_spends_nothing() {
    let (base, log) = fake_server(text_stream(PLAN));
    let cfg = OpenAiConfig::new("lm-studio", &base, "local-model");
    assert!(cfg.is_local());
    let g = guard();
    let p = Arc::new(
        OpenAiProvider::new(cfg, None)
            .unwrap()
            .with_guard(g.clone()),
    );
    let planner = TextPlanner::new(p.clone(), PlannerConfig::default());
    // Warmed ahead; connecting the session sends nothing.
    p.warm(&CancelToken::new()).unwrap();
    planner.connect(&CancelToken::new()).unwrap();
    assert_eq!(log.lock().unwrap().requests.len(), 1);
    for _ in 0..2 {
        let (r, steps) = plan(&planner);
        let usage = r.unwrap();
        assert_eq!(steps, vec![StepAction::Press("cmd+k".into())]);
        assert_eq!(
            (usage.calls, usage.tokens_in, usage.tokens_out),
            (1, 900, 20)
        );
        assert_eq!(usage.cost_usd, Some(0.0));
    }
    let log = log.lock().unwrap();
    let paths: Vec<&str> = log.requests.iter().map(|s| s.path.as_str()).collect();
    assert_eq!(
        paths,
        ["/v1/models", "/v1/chat/completions", "/v1/chat/completions"]
    );
    assert_eq!(log.connections, 1, "keep-alive: one connection");
    assert!(log.requests.iter().all(|s| s.auth.is_none()));
    let body: serde_json::Value = serde_json::from_str(&log.requests[2].body).unwrap();
    assert_eq!(body["model"], "local-model");
    assert_eq!(body["stream"], true);
    // No thinking or reasoning setting goes to an OpenAI-compatible server.
    for field in ["thinking", "reasoning_effort", "reasoning"] {
        assert!(body.get(field).is_none(), "{field}");
    }
    // system, then the first exchange, then the second request.
    let roles: Vec<&str> = body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["role"].as_str().unwrap())
        .collect();
    assert_eq!(roles, ["system", "user", "assistant", "user"]);
    // A local server is never recorded as spend.
    assert_eq!(g.report().unwrap().calls_month, 0);
}

#[test]
fn tool_calls_map_to_the_same_plan_and_the_key_goes_only_in_the_header() {
    let lines = [json!({"action": {"press": "cmd+k"}}), json!({"done": true})];
    let (base, log) = fake_server(tool_stream(&lines));
    let mut cfg = OpenAiConfig::new("ollama", &base, "local-model");
    cfg.output = OutputMode::Tools;
    let p = Arc::new(
        OpenAiProvider::new(cfg, Some(ApiKey::new(FAKE_KEY.into())))
            .unwrap()
            .with_guard(guard()),
    );
    assert!(!format!("{p:?}").contains(FAKE_KEY));
    let planner = TextPlanner::new(p.clone(), PlannerConfig::default());
    p.warm(&CancelToken::new()).unwrap();
    planner.connect(&CancelToken::new()).unwrap();
    let (r, steps) = plan(&planner);
    r.unwrap();
    assert_eq!(steps, vec![StepAction::Press("cmd+k".into())]);
    let log = log.lock().unwrap();
    let bearer = format!("Bearer {FAKE_KEY}");
    for s in &log.requests {
        assert_eq!(s.auth.as_deref(), Some(bearer.as_str()));
        assert!(!s.body.contains(FAKE_KEY));
    }
    let body: serde_json::Value = serde_json::from_str(&log.requests[1].body).unwrap();
    assert_eq!(body["tools"][0]["function"]["name"], LINE_TOOL);
}

fn cloud_like(base: &str, g: Arc<SpendGuard>) -> OpenAiProvider {
    // A loopback proxy that forwards to a cloud: treated as cloud.
    let mut cfg = OpenAiConfig::new("gateway", base, "local-model");
    cfg.forwards_off_machine = true;
    assert!(!cfg.is_local());
    assert!(cfg.check().is_err(), "a cloud server needs prices");
    cfg.prices = PriceCard::listed("claude-haiku-5-5");
    OpenAiProvider::new(cfg, None).unwrap().with_guard(g)
}

#[test]
fn a_cloud_server_is_recorded_in_the_shared_spend_guard() {
    let (base, _log) = fake_server(text_stream(PLAN));
    let g = guard();
    let p = Arc::new(cloud_like(&base, g.clone()));
    let planner = TextPlanner::new(p.clone(), PlannerConfig::default());
    planner.connect(&CancelToken::new()).unwrap();
    let usage = plan(&planner).0.unwrap();
    assert!(usage.cost_usd.unwrap() > 0.0);
    assert_eq!(g.report().unwrap().calls_month, 1);
    assert_eq!(p.last_budget_refusal(), None);
}

#[test]
fn an_exhausted_budget_refuses_before_anything_is_sent() {
    let (base, log) = fake_server(text_stream(PLAN));
    let limits = BudgetLimits {
        per_request_usd: 0.000_001,
        ..BudgetLimits::default()
    };
    let p = Arc::new(cloud_like(&base, Arc::new(SpendGuard::new(limits, None))));
    let planner = TextPlanner::new(p.clone(), PlannerConfig::default());
    planner.connect(&CancelToken::new()).unwrap();
    let err = plan(&planner).0.unwrap_err();
    assert!(matches!(err, PlanError::Llm(LlmError::Provider(ref m)) if m.contains("per-request")));
    assert!(matches!(
        p.last_budget_refusal(),
        Some(BudgetRefusal::PerRequest { .. })
    ));
    let log = log.lock().unwrap();
    assert!(log.requests.iter().all(|s| s.method == "GET"), "no POST");
}

#[test]
fn a_refused_request_says_why_without_the_servers_message() {
    let (base, _log) = fake_server("REFUSE".into());
    let p = Arc::new(
        OpenAiProvider::new(OpenAiConfig::new("lm-studio", &base, "m"), None)
            .unwrap()
            .with_guard(guard()),
    );
    let planner = TextPlanner::new(p, PlannerConfig::default());
    planner.connect(&CancelToken::new()).unwrap();
    let err = plan(&planner).0.unwrap_err().to_string();
    assert!(err.contains("401"), "{err}");
    assert!(!err.contains("secret words"), "{err}");
}
