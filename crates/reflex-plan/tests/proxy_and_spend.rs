//! Transport safety on a fake server on the loopback interface: an
//! environment proxy never carries a loopback request elsewhere, and a
//! paid turn whose stream reports no usage is still recorded, at the worst
//! case. Built with `--features openai` and/or `--features anthropic`.
//! Nothing leaves the machine.
#![cfg(any(feature = "openai", feature = "anthropic"))]

use reflex_plan::anthropic::{BudgetLimits, SpendGuard};
use reflex_plan::{PlannerConfig, TextPlanner};
use reflex_types::{
    AppId, AxNode, AxTree, CancelToken, Feedback, Observer, PlanBackend, PlanRequest, Planner,
};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex, Once};

/// Points every environment proxy variable at a dead loopback port, once
/// for the whole binary. A request routed through it fails to connect.
fn dead_proxy() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        for v in [
            "ALL_PROXY",
            "all_proxy",
            "HTTPS_PROXY",
            "https_proxy",
            "HTTP_PROXY",
            "http_proxy",
        ] {
            std::env::set_var(v, "http://127.0.0.1:9");
        }
        std::env::remove_var("NO_PROXY");
        std::env::remove_var("no_proxy");
    });
}

fn serve(conn: TcpStream, seen: Arc<Mutex<Vec<String>>>, answer: String) {
    let mut r = BufReader::new(conn.try_clone().unwrap());
    let mut w = conn;
    loop {
        let mut start = String::new();
        if r.read_line(&mut start).unwrap_or(0) == 0 {
            return;
        }
        let method = start.split_whitespace().next().unwrap_or("").to_owned();
        let mut len = 0usize;
        loop {
            let mut h = String::new();
            r.read_line(&mut h).unwrap();
            let h = h.trim_end();
            if h.is_empty() {
                break;
            }
            if let Some((n, v)) = h.split_once(':') {
                if n.eq_ignore_ascii_case("content-length") {
                    len = v.trim().parse().unwrap();
                }
            }
        }
        let mut body = vec![0; len];
        r.read_exact(&mut body).unwrap();
        seen.lock().unwrap().push(method.clone());
        let payload = if method == "GET" {
            r#"{"data":[]}"#.to_owned()
        } else {
            answer.clone()
        };
        write!(
            w,
            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\n\r\n{payload}",
            payload.len()
        )
        .unwrap();
        w.flush().unwrap();
    }
}

/// A fake server answering every POST with `answer`. Returns its address
/// (`127.0.0.1:port`) and the methods it saw.
fn fake(answer: &str) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let seen: Arc<Mutex<Vec<String>>> = Arc::default();
    let (s2, answer) = (Arc::clone(&seen), answer.to_owned());
    std::thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            let (s3, a) = (Arc::clone(&s2), answer.clone());
            std::thread::spawn(move || serve(conn, s3, a));
        }
    });
    (addr, seen)
}

struct Fixture;
impl Observer for Fixture {
    fn tree(&self) -> Option<AxTree> {
        Some(AxTree {
            app: AppId::from("fixture"),
            captured_unix_ms: 1,
            partial: false,
            pid: None,
            frontmost: true,
            window_title: None,
            cuts: Vec::new(),
            root: AxNode::new("Application"),
        })
    }
    fn changed_frame(&self) -> Option<reflex_types::Frame> {
        None
    }
}

fn run(p: Arc<dyn reflex_types::LlmProvider>) {
    let planner = TextPlanner::new(p, PlannerConfig::default());
    planner
        .connect(&CancelToken::new())
        .expect("direct connection");
    let req = PlanRequest {
        request: "press cmd k".into(),
        now_unix_ms: 1,
        app: Some(AppId::from("fixture")),
        backend: PlanBackend::Text,
        audio: None,
        app_map: None,
        show_only: false,
    };
    // The cost cap is not under test here.
    let _ = planner.plan(&req, &Fixture, &CancelToken::new(), &mut |_| Feedback::Ok);
}

fn guard() -> Arc<SpendGuard> {
    let limits = BudgetLimits {
        per_request_usd: 1.0,
        ..BudgetLimits::default()
    };
    Arc::new(SpendGuard::new(limits, None))
}

#[cfg(feature = "openai")]
mod openai {
    use super::*;
    use reflex_plan::anthropic::PriceCard;
    use reflex_plan::openai::{OpenAiConfig, OpenAiProvider};

    /// A complete answer with no usage chunk.
    const NO_USAGE: &str = "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"{\\\"done\\\":true}\\n\"}}]}\n\n\
         data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n\
         data: [DONE]\n\n";

    fn provider(addr: &str, forwards: bool, g: Arc<SpendGuard>) -> OpenAiProvider {
        let mut cfg = OpenAiConfig::new("t", &format!("http://{addr}/v1"), "m");
        cfg.forwards_off_machine = forwards;
        cfg.prices = PriceCard::listed("claude-haiku-5-5");
        OpenAiProvider::new(cfg, None).unwrap().with_guard(g)
    }

    #[test]
    fn a_loopback_request_ignores_the_environment_proxy() {
        dead_proxy();
        for forwards in [false, true] {
            let (addr, seen) = fake(NO_USAGE);
            let p = Arc::new(provider(&addr, forwards, guard()));
            // The warm-up probe and the turn both stay off the proxy.
            p.warm(&CancelToken::new()).unwrap();
            run(p);
            assert_eq!(
                *seen.lock().unwrap(),
                ["GET", "POST"],
                "forwards={forwards}"
            );
        }
    }

    #[test]
    fn a_paid_turn_without_usage_is_recorded_at_the_worst_case() {
        dead_proxy();
        let (addr, _) = fake(NO_USAGE);
        let g = guard();
        run(Arc::new(provider(&addr, true, g.clone())));
        let report = g.report().unwrap();
        assert_eq!(report.calls_month, 1);
        // At least max_tokens (1024) of output at the listed price.
        assert!(report.month_usd >= 1024.0 * 0.50 / 1e6, "{report:?}");

        // A local server still records nothing.
        let (addr, _) = fake(NO_USAGE);
        let g = guard();
        let mut cfg = OpenAiConfig::new("t", &format!("http://{addr}/v1"), "m");
        cfg.prices = None;
        run(Arc::new(
            OpenAiProvider::new(cfg, None)
                .unwrap()
                .with_guard(g.clone()),
        ));
        assert_eq!(g.report().unwrap().calls_month, 0);
    }
}

#[cfg(feature = "anthropic")]
mod anthropic {
    use super::*;
    use reflex_plan::anthropic::{AnthropicConfig, AnthropicProvider, PROVIDER_NAME};
    use reflex_plan::EnvKeySource;

    /// A complete message whose events carry no usage at all.
    const NO_USAGE: &str = "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{}}\n\n\
         event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n\
         event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"{\\\"done\\\":true}\\n\"}}\n\n\
         event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"}}\n\n\
         event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n";

    /// A complete message whose only usage is the placeholder in
    /// `message_start`; `message_delta` reports none.
    const PLACEHOLDER_ONLY: &str = "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":900,\"output_tokens\":1}}}\n\n\
         event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"}}\n\n\
         event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n";

    /// The same start, then the connection drops.
    const CUT_AFTER_START: &str = "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":900,\"output_tokens\":1}}}\n\n";

    #[test]
    fn a_placeholder_output_count_is_counted_at_max_tokens() {
        dead_proxy();
        for answer in [PLACEHOLDER_ONLY, CUT_AFTER_START] {
            let (addr, _) = fake(answer);
            let g = guard();
            let p = Arc::new(provider(&addr, g.clone()));
            run(p.clone());
            // A turn with no line is asked again: every turn counts.
            let t = p.turn_timings();
            assert!(!t.is_empty());
            for turn in &t {
                assert_eq!(turn.usage.input_tokens, 900);
                assert_eq!(turn.usage.output_tokens, 1024, "{answer}");
            }
            assert_eq!(g.report().unwrap().calls_month, t.len() as u64);
        }
    }

    fn provider(addr: &str, g: Arc<SpendGuard>) -> AnthropicProvider {
        let keys = EnvKeySource::with_lookup(|v| (v == "FAKE").then(|| "fake-key".to_owned()))
            .var(PROVIDER_NAME, "FAKE");
        let cfg = AnthropicConfig {
            base_url: format!("http://{addr}"),
            ..AnthropicConfig::default()
        };
        AnthropicProvider::new(cfg, Arc::new(keys))
            .unwrap()
            .with_guard(g)
    }

    #[test]
    fn a_loopback_request_ignores_the_environment_proxy() {
        dead_proxy();
        let (addr, seen) = fake(NO_USAGE);
        let p = Arc::new(provider(&addr, guard()));
        // The warm-up probe and the turn both stay off the proxy.
        p.warm(&CancelToken::new()).unwrap();
        run(p);
        assert_eq!(*seen.lock().unwrap(), ["GET", "POST"]);
    }

    #[test]
    fn a_model_with_no_listed_price_is_refused_before_anything_is_sent() {
        dead_proxy();
        let (addr, seen) = fake(NO_USAGE);
        let keys = EnvKeySource::with_lookup(|v| (v == "FAKE").then(|| "fake-key".to_owned()))
            .var(PROVIDER_NAME, "FAKE");
        let cfg = AnthropicConfig {
            base_url: format!("http://{addr}"),
            ..AnthropicConfig::for_model("claude-unlisted-1")
        };
        assert_eq!(cfg.prices, None);
        let g = guard();
        let p = AnthropicProvider::new(cfg, Arc::new(keys))
            .unwrap()
            .with_guard(g.clone());
        let planner = TextPlanner::new(Arc::new(p), PlannerConfig::default());
        planner.connect(&CancelToken::new()).unwrap();
        let req = PlanRequest {
            request: "press cmd k".into(),
            now_unix_ms: 1,
            app: Some(AppId::from("fixture")),
            backend: PlanBackend::Text,
            audio: None,
            app_map: None,
            show_only: false,
        };
        let err = planner
            .plan(&req, &Fixture, &CancelToken::new(), &mut |_| Feedback::Ok)
            .unwrap_err();
        assert!(err.to_string().contains("no listed price"), "{err}");
        // Nothing reached the server: connecting sends no probe, and the
        // planning request was refused first.
        assert!(seen.lock().unwrap().is_empty());
        assert_eq!(g.report().unwrap().calls_month, 0);
    }

    #[test]
    fn a_turn_without_usage_is_recorded_at_the_worst_case() {
        dead_proxy();
        let (addr, _) = fake(NO_USAGE);
        let g = guard();
        run(Arc::new(provider(&addr, g.clone())));
        let report = g.report().unwrap();
        assert_eq!(report.calls_month, 1);
        assert!(report.month_usd >= 1024.0 * 0.50 / 1e6, "{report:?}");
    }
}
