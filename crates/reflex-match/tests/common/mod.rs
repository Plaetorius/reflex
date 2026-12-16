//! Shared setup for the integration tests: the shipped catalog and entity
//! cache in an in-memory SqliteStore, and scriptable fakes.
#![allow(dead_code)]

use reflex_decide::{FakeDecider, HashEmbedder};
use reflex_match::bench;
use reflex_match::{
    Action, Decision, EscalateError, Escalation, EscalationRequest, Escalator, Frames, MatchConfig,
    Matcher,
};
use reflex_match::{CandidateItem, StaticCandidates};
use reflex_store::{InstalledApp, SqliteStore, Startup};
use reflex_types::{
    CancelToken, DecideAnswer, DecideError, DecideKind, DecideQuestion, DecisionModel, Store,
    TranscriptEvent, TranscriptUpdate,
};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Start of every simulated utterance.
pub const T0: u64 = 1_765_800_000_000;

/// The shipped catalog and entities in an in-memory store.
pub fn store() -> Arc<SqliteStore> {
    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    for r in bench::parse_routines(bench::ROUTINES).expect("routines") {
        store.put_routine(&r).expect("put routine");
    }
    for e in bench::parse_entities(bench::ENTITIES).expect("entities") {
        store.put_entity(&e).expect("put entity");
    }
    store
}

/// A matcher over the shipped data, tier 1 only.
pub fn tier1_only() -> Matcher {
    let store = store();
    let all = store.all_routines(None).expect("routines");
    let apps = bench::installed_apps();
    Matcher::build(
        all,
        Some(store),
        Some(&apps),
        Frames::default(),
        MatchConfig::default(),
    )
    .expect("matcher")
}

/// A matcher over the shipped data with the given decision model.
pub fn with_model(model: Arc<dyn DecisionModel>) -> Matcher {
    tier1_only()
        .with_decider(model, Arc::new(HashEmbedder::default()))
        .expect("decider")
}

/// A matcher with the keyword-heuristic FakeDecider.
pub fn with_fake() -> Matcher {
    with_model(Arc::new(FakeDecider::new()))
}

/// Feeds events and collects every decision.
pub fn feed(m: &mut Matcher, events: &[TranscriptEvent]) -> Vec<Decision> {
    let mut out = Vec::new();
    for e in events {
        out.extend(m.on_event(e).expect("event"));
    }
    out
}

/// A partial at `t`.
pub fn partial(text: &str, t: u64) -> TranscriptEvent {
    TranscriptEvent {
        at_unix_ms: t,
        update: TranscriptUpdate::Partial(text.to_owned()),
    }
}

/// The end-of-utterance signal at `t`.
pub fn eou(t: u64) -> TranscriptEvent {
    TranscriptEvent {
        at_unix_ms: t,
        update: TranscriptUpdate::EndOfUtterance,
    }
}

/// The final transcript at `t`.
pub fn fin(text: &str, t: u64) -> TranscriptEvent {
    TranscriptEvent {
        at_unix_ms: t,
        update: TranscriptUpdate::Final(text.to_owned()),
    }
}

/// Word-by-word partials, end of utterance, final: 40 ms apart from `T0`.
pub fn utterance(text: &str) -> Vec<TranscriptEvent> {
    bench::simulate(text, T0, 40)
}

/// Ids of the routines fired in `ds`.
pub fn fired(ds: &[Decision]) -> Vec<String> {
    ds.iter()
        .filter(|d| d.fires())
        .filter_map(|d| d.routine.as_ref().map(|r| r.to_string()))
        .collect()
}

/// A decision model that answers intent questions by putting `p` on the
/// option naming `routine` (rest on "none of these"), and confirm questions
/// with `yes` after `confirm_delay`, polling the cancel token. Records
/// whether a confirm question saw the cancel token set.
pub struct Scripted {
    pub routine: &'static str,
    pub p: f32,
    pub yes: f32,
    pub confirm_delay: Duration,
    pub confirm_cancelled: AtomicBool,
}

impl Scripted {
    pub fn new(routine: &'static str, p: f32) -> Self {
        Scripted {
            routine,
            p,
            yes: 0.95,
            confirm_delay: Duration::ZERO,
            confirm_cancelled: AtomicBool::new(false),
        }
    }
}

impl DecisionModel for Scripted {
    fn name(&self) -> &str {
        "scripted"
    }

    fn decide(
        &self,
        q: &DecideQuestion,
        cancel: &CancelToken,
    ) -> Result<DecideAnswer, DecideError> {
        let n = q.options.len();
        match q.kind {
            DecideKind::Intent => {
                let mut probs = vec![0.0; n];
                match q.options.iter().position(|o| o.contains(self.routine)) {
                    Some(i) => {
                        probs[i] = self.p;
                        probs[n - 1] += 1.0 - self.p;
                    }
                    None => probs[n - 1] = 1.0,
                }
                Ok(DecideAnswer { probs })
            }
            DecideKind::Confirm => {
                let start = Instant::now();
                while start.elapsed() < self.confirm_delay {
                    if cancel.is_cancelled() {
                        self.confirm_cancelled.store(true, Ordering::SeqCst);
                        return Err(DecideError::Cancelled);
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
                let mut probs = vec![(1.0 - self.yes) / (n - 1) as f32; n];
                probs[reflex_decide::CONFIRM_YES] = self.yes;
                Ok(DecideAnswer { probs })
            }
            // No confident pick among slot candidates: the user is asked.
            DecideKind::Slot => Ok(DecideAnswer {
                probs: vec![1.0 / n as f32; n],
            }),
        }
    }
}

/// An escalator that answers after `delay`, or never when `delay` is
/// `None`, and records whether it saw its cancel token set.
pub struct FakeEscalator {
    pub delay: Option<Duration>,
    pub cancelled: AtomicBool,
    pub calls: std::sync::Mutex<Vec<EscalationRequest>>,
}

impl FakeEscalator {
    pub fn new(delay: Option<Duration>) -> Self {
        FakeEscalator {
            delay,
            cancelled: AtomicBool::new(false),
            calls: std::sync::Mutex::new(Vec::new()),
        }
    }
}

impl Escalator for FakeEscalator {
    fn escalate(
        &self,
        req: &EscalationRequest,
        cancel: &CancelToken,
    ) -> Result<Escalation, EscalateError> {
        self.calls.lock().expect("lock").push(req.clone());
        let start = Instant::now();
        loop {
            if cancel.is_cancelled() {
                self.cancelled.store(true, Ordering::SeqCst);
                return Err(EscalateError::Cancelled);
            }
            if self.delay.is_some_and(|d| start.elapsed() >= d) {
                return Ok(Escalation {
                    id: "plan-1".into(),
                    note: "planned".into(),
                });
            }
            if start.elapsed() > Duration::from_secs(10) {
                return Err(EscalateError::Failed("test escalator timed out".into()));
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

/// True when `ds` contains an action matching `f`.
pub fn any(ds: &[Decision], f: impl Fn(&Action) -> bool) -> bool {
    ds.iter().any(|d| f(&d.action))
}

/// An installed app at `/Applications/<name>.app`.
pub fn app(name: &str, bundle: &str) -> InstalledApp {
    InstalledApp {
        name: name.to_owned(),
        bundle_id: bundle.to_owned(),
        path: PathBuf::from(format!("/Applications/{name}.app")),
    }
}

/// A store and matcher over the bundled maps with these installed apps.
pub fn with_apps(apps: &[(&str, &str)]) -> Matcher {
    with_apps_and(apps, Vec::new())
}

/// [`with_apps`] with extra routines.
pub fn with_apps_and(apps: &[(&str, &str)], extra: Vec<reflex_types::Routine>) -> Matcher {
    let list: Vec<InstalledApp> = apps.iter().map(|(n, b)| app(n, b)).collect();
    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    store
        .load_at_start(&Startup {
            user: None,
            installed_apps: list.clone(),
            verbose: false,
        })
        .expect("load");
    let mut routines = store.all_routines(None).expect("routines");
    routines.extend(extra);
    let cands = StaticCandidates(
        list.iter()
            .map(|a| CandidateItem::app(&a.name, &a.bundle_id))
            .collect(),
    );
    let store: Arc<dyn Store> = store;
    Matcher::build(
        routines,
        Some(store),
        Some(&cands),
        Frames::default(),
        MatchConfig::default(),
    )
    .expect("matcher")
}
