//! Smoke test of the Claude text planner against the headless fixture
//! world. Makes real API calls: it needs a key in the Keychain (service
//! `dev.reflex.tier3`, account `anthropic`) or in `ANTHROPIC_API_KEY`, and
//! every call is counted by the spend guard.
//!
//! ```text
//! cargo run -p reflex-plan --features anthropic --example ask -- "open the conversation with Maria"
//! ```
//!
//! Steps are validated and printed, never run: the executor is not a
//! dependency of this crate, so each step is answered `not_run`.

use fixture_app::FixtureWorld;
use reflex_plan::anthropic::{default_key_source, AnthropicConfig, AnthropicProvider};
use reflex_plan::{PlannerConfig, TextPlanner};
use reflex_types::{
    now_unix_ms, AxSource, AxTree, CancelToken, Feedback, Frame, LlmProvider, Observer,
    PlanBackend, PlanEvent, PlanRequest, Planner,
};
use std::sync::Arc;
use std::time::Instant;

struct Fixture(FixtureWorld);

impl Observer for Fixture {
    fn tree(&self) -> Option<AxTree> {
        self.0.snapshot(&fixture_app::app_id()).ok()
    }

    fn changed_frame(&self) -> Option<Frame> {
        None
    }
}

fn main() {
    let request: String = std::env::args().skip(1).collect::<Vec<_>>().join(" ");
    if request.trim().is_empty() {
        eprintln!("usage: ask <request>");
        std::process::exit(2);
    }
    let provider = match AnthropicProvider::new(AnthropicConfig::default(), default_key_source()) {
        Ok(p) => Arc::new(p),
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    };
    let guard = Arc::clone(provider.guard());
    let model = provider.config().model.clone();
    let dyn_provider: Arc<dyn LlmProvider> = provider.clone();
    let planner = TextPlanner::new(dyn_provider, PlannerConfig::default());
    let cancel = CancelToken::new();

    let connected = match planner.connect(&cancel) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("connect failed: {e}");
            std::process::exit(1);
        }
    };
    println!("model {model}; connect (TLS + key and model check) {connected:?}");

    let world = Fixture(FixtureWorld::new());
    let req = PlanRequest {
        request,
        now_unix_ms: now_unix_ms(),
        app: Some(fixture_app::app_id()),
        backend: PlanBackend::Text,
        audio: None,
        app_map: None,
        show_only: false,
    };
    let t0 = Instant::now();
    let mut first_step = None;
    let mut on_event = |ev: PlanEvent| {
        match &ev {
            PlanEvent::Step { step, .. } => {
                first_step.get_or_insert_with(|| t0.elapsed());
                println!(
                    "step  {}",
                    serde_json::to_string(step).unwrap_or_else(|_| "?".into())
                );
            }
            PlanEvent::Reply(r) => println!("reply {r}"),
            PlanEvent::Annotate(a) => println!("annotate {a:?}"),
        }
        Feedback::NotRun
    };
    let result = planner.plan(&req, &world, &cancel, &mut on_event);
    let total = t0.elapsed();
    match &result {
        Ok(u) => println!(
            "usage: {} call(s), {} tokens in, {} tokens out, estimated ${:.6}",
            u.calls,
            u.tokens_in,
            u.tokens_out,
            u.cost_usd.unwrap_or(0.0)
        ),
        Err(e) => println!("plan failed: {e}"),
    }
    println!("time to first step {first_step:?}; total {total:?} (measured here, {model})");
    for (i, t) in provider.turn_timings().iter().enumerate() {
        println!(
            "turn {i}: headers {:?}, first text {:?}, done {:?}, tokens in {} + cache write {} + cache read {}, out {}, estimated ${:.6}{}",
            t.headers,
            t.first_text,
            t.done,
            t.usage.input_tokens,
            t.usage.cache_creation_input_tokens,
            t.usage.cache_read_input_tokens,
            t.usage.output_tokens,
            t.cost_usd.unwrap_or(0.0),
            if t.cancelled { " (cancelled)" } else { "" }
        );
    }
    let stats = planner.last_stats();
    println!(
        "stats: steps {}, invalid lines {}, re-plans {}, turns {}",
        stats.steps, stats.invalid_lines, stats.replans, stats.turns
    );
    match guard.report() {
        Ok(r) => println!(
            "spend guard: today ${:.4} of ${:.2}, month ${:.4} of ${:.2}, {} call(s) this month",
            r.today_usd, r.limits.per_day_usd, r.month_usd, r.limits.per_month_usd, r.calls_month
        ),
        Err(e) => println!("spend guard: {e}"),
    }
    planner.disconnect();
}
