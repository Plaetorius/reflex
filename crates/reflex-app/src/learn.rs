//! Learning routines from step-planned requests (`learn.enabled`, off by
//! default), with `reflex-learn`.
//!
//! What happens, when learning is on:
//!
//! 1. A request answered by the step planner (tier 3) in an app on
//!    `fallback.plan_apps` is traced: each step as the planner gave it,
//!    the state before and after it, and the executor's record of it
//!    (check, retries, clocks, gate decision), through
//!    [`reflex_learn::TraceRecorder`]. Not traced: a request with a
//!    restart correction or a word corrected from the screen, own or
//!    inherited.
//! 2. When the request ended well and every step passed a deterministic
//!    check (`Trace::verified`), learning runs off the request path, on
//!    its own thread: one call to the fallback's provider (the same spend
//!    guard counts it; over a cap, nothing is learned) lifts the trace
//!    into a routine, which `reflex-learn` checks against the run and
//!    stores in `shadow`. The run's real values
//!    ([`reflex_learn::TraceSecrets`]) stay in memory: never logged,
//!    stored or sent.
//! 3. A shadow or demoted learned routine runs only after the user says
//!    yes to [`question`] ("I learned this from last time: ... Run it?");
//!    one with a risky step always asks, active or not, and the gate still
//!    confirms that step.
//! 4. After each run of a learned routine, its promotion is updated
//!    ([`reflex_learn::record_run`]): a clean run counts, a failed check
//!    demotes it.
//!
//! The fingerprint of the values a routine was learned with
//! ([`reflex_learn::SlotFingerprint`]) is kept in memory only
//! ([`Fingerprints`]): the stored promotion has no field for it. A learned
//! routine whose fingerprint is unknown (learned before a restart) can be
//! demoted but not promoted.

use reflex_act::{RunOutcome, RunStatus, StepStatus};
use reflex_learn::{Learner, LiftConfig, Lifter, RunResult, SlotFingerprint, TraceSecrets};
use reflex_types::{
    CancelToken, CheckKind, Correction, LlmProvider, Routine, RoutineId, Source, Store, TermSource,
    Trace,
};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// Says whether a learning call may be made now: `Err` with a short line
/// when a spend cap is already reached. The provider's own guard still
/// checks the call itself.
pub type LearnBudget = Arc<dyn Fn() -> Result<(), String> + Send + Sync>;

/// The provider learning calls, and its budget: the fallback's own, so the
/// same spend guard counts the call (D31).
#[derive(Clone)]
pub struct LearnSource {
    /// The provider, behind the fallback's spend guard.
    pub provider: Arc<dyn LlmProvider>,
    /// Checked before learning starts. `None`: only the provider's checks.
    pub budget: Option<LearnBudget>,
}

impl std::fmt::Debug for LearnSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LearnSource")
            .field("provider", &self.provider.name())
            .field("budget", &self.budget.is_some())
            .finish()
    }
}

/// What the session learns with.
#[derive(Clone, Debug, Default)]
pub struct LearnParts {
    /// The setting `learn.enabled`. Off: nothing is traced or learned, and
    /// a shadow learned routine is never offered.
    pub enabled: bool,
    /// The fallback's provider. `None` (fallback off): nothing is learned.
    pub source: Option<LearnSource>,
    /// Limits of the learning call.
    pub lift: LiftConfig,
}

impl LearnParts {
    /// True when a step-planned request may be traced and learned from.
    pub fn active(&self) -> bool {
        self.enabled && self.source.is_some()
    }
}

/// The question asked before a learned routine that has not proven itself
/// (or has a risky step) runs.
pub fn question(sentence: &str) -> String {
    format!("I learned this from last time: {sentence}. Run it?")
}

/// True for a routine the learner wrote.
pub fn is_learned(r: &Routine) -> bool {
    r.source == Source::Learned
}

/// True when a step of the routine carries a risk label.
pub fn risky(r: &Routine) -> bool {
    r.routes
        .iter()
        .flat_map(|route| route.steps())
        .any(|s| s.risk.is_some())
}

/// True when a learned routine asks [`question`] before it runs: not
/// active yet (shadow or demoted), or a risky step.
pub fn asks_first(r: &Routine) -> bool {
    is_learned(r) && (r.status != reflex_types::Status::Active || risky(r))
}

/// True when these corrections keep a request from being learned: a
/// restart (words dropped) or a word taken from the screen.
pub fn corrections_block<'a>(corrections: impl IntoIterator<Item = &'a Correction>) -> bool {
    corrections
        .into_iter()
        .any(|c| c.canonical.trim().is_empty() || c.source == TermSource::OnScreen)
}

/// What a run of a learned routine proves. Clean: every step of the
/// route passed a deterministic check (delivered, or skipped because the
/// check already held, at least one delivered), and the goal held. A failed check or goal demotes it. Anything else proves nothing:
/// dry run, declined, stopped, unreachable, or a goal that already held
/// (nothing was sent).
pub fn run_result(out: &RunOutcome) -> RunResult {
    match &out.status {
        RunStatus::Done => {
            // A step skipped because its check already held counts; at
            // least one step must have been delivered and checked.
            let checked = |s: &reflex_act::StepOutcome| {
                s.status == StepStatus::Done
                    && s.record
                        .check
                        .as_ref()
                        .is_some_and(|c| c.passed && c.kind == CheckKind::Predicate)
            };
            let all_checked = out.steps.iter().any(checked)
                && out
                    .steps
                    .iter()
                    .all(|s| checked(s) || s.status == StepStatus::Skipped);
            if all_checked {
                RunResult::Clean
            } else {
                RunResult::NotRun
            }
        }
        RunStatus::CheckFailed { .. } | RunStatus::GoalNotReached { .. } => RunResult::CheckFailed,
        _ => RunResult::NotRun,
    }
}

/// The fingerprints of the values each routine was learned with, in
/// memory, shared with the learning thread.
#[derive(Clone, Debug, Default)]
pub struct Fingerprints(Arc<Mutex<HashMap<RoutineId, SlotFingerprint>>>);

impl Fingerprints {
    /// Keeps `fp` for `id`.
    pub fn insert(&self, id: RoutineId, fp: SlotFingerprint) {
        if let Ok(mut m) = self.0.lock() {
            m.insert(id, fp);
        }
    }

    /// The fingerprint `id` was learned with; an empty one (it never
    /// proves a different value) when unknown.
    pub fn get(&self, id: &RoutineId) -> SlotFingerprint {
        self.0
            .lock()
            .ok()
            .and_then(|m| m.get(id).cloned())
            .unwrap_or_default()
    }

    /// True when the fingerprint of `id` is known.
    pub fn contains(&self, id: &RoutineId) -> bool {
        self.0.lock().is_ok_and(|m| m.contains_key(id))
    }
}

/// How one learning job ended.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    /// A routine was stored in shadow.
    Learned(RoutineId),
    /// Nothing was asked: a spend cap is reached.
    OverBudget(String),
    /// The call failed or its answer was refused. Nothing but the run's
    /// entities was stored.
    Failed(String),
}

impl Outcome {
    /// A line for the user. Names no request text: a rejection names
    /// steps and fields by position only.
    pub fn line(&self) -> String {
        match self {
            Outcome::Learned(_) => {
                "Learned a routine from this request: it asks before it runs".into()
            }
            Outcome::OverBudget(why) => format!("Not learned: {why}"),
            Outcome::Failed(why) => format!("Not learned: {why}"),
        }
    }
}

/// Learns from one finished, verified trace: checks the budget, lifts the
/// trace with one call, stores the routine in shadow and keeps its
/// fingerprint. `secrets` is dropped at the end, unread by anything else.
pub fn learn(
    trace: &Trace,
    secrets: TraceSecrets,
    source: &LearnSource,
    lift: LiftConfig,
    store: Arc<dyn Store>,
    fingerprints: &Fingerprints,
    cancel: &CancelToken,
) -> Outcome {
    if let Some(budget) = &source.budget {
        if let Err(why) = budget() {
            return Outcome::OverBudget(why);
        }
    }
    let gate = Arc::new(reflex_gate::WordGate::new());
    let learner = Learner::new(Lifter::new(source.provider.clone(), gate, lift), store);
    let result = learner.learn(trace, &secrets, cancel);
    drop(secrets);
    match result {
        Ok(l) => {
            fingerprints.insert(l.routine.clone(), l.learned_from);
            Outcome::Learned(l.routine)
        }
        // The provider's guard refusing the call itself (per request, day
        // or month) comes back as a provider error.
        Err(e) => Outcome::Failed(e.to_string()),
    }
}
