//! Smoke test of the Claude text planner against the headless fixture
//! world. Makes real API calls: it needs a key in the Keychain (service
//! `dev.reflex.tier3`, account `anthropic`) or in `ANTHROPIC_API_KEY`, and
//! every call is counted by the spend guard.
//!
//! ```text
//! cargo run -p reflex-plan --features anthropic --example ask -- "open the conversation with Maria"
//! cargo run -p reflex-plan --features anthropic --example ask -- --vocab 100 "type hello"
//! ```
//!
//! `--vocab N` adds a vocabulary block of N public software names (at most
//! 100), to measure what it adds to the input tokens.
//!
//! Steps are validated and printed, never run: the executor is not a
//! dependency of this crate, so each step is answered `not_run`.

use fixture_app::FixtureWorld;
use reflex_plan::anthropic::{default_key_source, AnthropicConfig, AnthropicProvider};
use reflex_plan::{PlannerConfig, TextPlanner, Vocabulary};
use reflex_types::{
    now_unix_ms, AxSource, AxTree, CancelToken, Feedback, Frame, LlmProvider, Observer,
    PlanBackend, PlanEvent, PlanRequest, Planner, Term, TermSource,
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

/// 100 public software names, for `--vocab`.
const NAMES: &str = "Slack Xcode Safari Finder Notes Obsidian Figma Notion Spotify Zoom \
    VSCode iTerm2 Docker Postman TablePlus Raycast Alfred Arc Chrome Firefox \
    NextJS React Vue Svelte Angular Tailwind Vite Webpack esbuild Rollup \
    TypeScript Deno Bun NodeJS npm pnpm Yarn Prettier ESLint Jest \
    Vitest Playwright Cypress Storybook Prisma Drizzle tRPC GraphQL Apollo Redux \
    Zustand Tokio serde_json reqwest ureq rustls clap anyhow thiserror tracing \
    Axum Actix Rocket Diesel SQLx Rayon crossbeam parking_lot once_cell regex \
    NumPy pandas PyTorch TensorFlow scikit-learn FastAPI Django Flask Pydantic Poetry \
    Kubernetes Terraform Ansible Grafana Prometheus PostgreSQL SQLite Redis MongoDB Kafka \
    GitHub GitLab Bitbucket Jira Linear Sentry Datadog Vercel Netlify Cloudflare";

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut vocab = 0usize;
    if args.first().map(String::as_str) == Some("--vocab") && args.len() >= 2 {
        vocab = args[1].parse().unwrap_or(0);
        args.drain(..2);
    }
    let request: String = args.join(" ");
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
    let result = if vocab > 0 {
        let terms = NAMES
            .split_whitespace()
            .take(vocab)
            .map(|n| Term::new(n, TermSource::Project))
            .collect();
        let v = Vocabulary::new(terms);
        println!("vocabulary: {} terms", v.lines(None).len());
        planner.plan_with_vocabulary(&req, &v, &world, &cancel, &mut on_event)
    } else {
        planner.plan(&req, &world, &cancel, &mut on_event)
    };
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
