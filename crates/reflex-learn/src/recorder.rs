//! The trace recorder: collects one tier 3 run as a [`Trace`].
//!
//! Assembly and redaction are [`reflex_plan::TraceBuilder`]'s; this type
//! adds what the run itself has to supply: the accessibility state before
//! and after each step, read from an [`AxSource`], and each check outcome,
//! taken from the [`ActionRecord`] the executor writes to its [`Recorder`].
//!
//! The app wires it like this, for one request answered at tier 3:
//!
//! 1. `TraceRecorder::new(request_id, request, app, backend, ax)`.
//! 2. In the planner callback, for each `PlanEvent::Step`, call
//!    [`TraceRecorder::begin_step`] before handing the step to the executor.
//! 3. Give the executor a recorder that forwards to this one as well (it
//!    implements [`Recorder`]): the executor's record of the step closes it,
//!    with its check, retry count and clocks, and the state after is read.
//! 4. When the planner returns, [`TraceRecorder::finish`] with the usage.
//!
//! Typed text is always redacted in the finished trace: the recorder never
//! tells the builder that a target is not secure, so the builder treats
//! every target as possibly secure. Secure values are scrubbed from every
//! tree, and the trees never leave the machine (the lifter does not send
//! them).
//!
//! The real values (the steps as tier 3 produced them, typed text and slot
//! values included) are kept beside the trace in a [`TraceSecrets`], in
//! memory only: it cannot be serialised, its `Debug` prints no value, and
//! the lifter never sends it. The checks use it to prove that a lifted
//! routine types exactly what was typed and leaks none of it.

use reflex_plan::{Execution, TraceBuilder};
use reflex_types::{
    ActionRecord, AppId, AxSource, AxTree, CheckRecord, Clocks, Entity, GateDecision, LlmUsage,
    PlanBackend, PlanStep, PlanTiming, Recorder, Tier, Trace,
};
use std::sync::{Arc, Mutex, MutexGuard};

struct State {
    builder: Option<TraceBuilder>,
    /// The state before each step, by step index.
    before: Vec<Option<AxTree>>,
    /// The step handed to the executor whose record has not arrived yet.
    open: Option<usize>,
    /// The steps as produced, unredacted, by index.
    originals: Vec<PlanStep>,
}

/// The real values of a recorded run: each step as tier 3 produced it,
/// before redaction. In memory only: not serialisable, and its `Debug`
/// shows no value. Never logged, stored or sent to a model.
#[derive(Clone, Default, PartialEq)]
pub struct TraceSecrets {
    steps: Vec<PlanStep>,
}

impl TraceSecrets {
    /// The unredacted step at `index`.
    pub(crate) fn step(&self, index: usize) -> Option<&PlanStep> {
        self.steps.get(index)
    }

    /// The real slot values of each step.
    pub(crate) fn steps_values(
        &self,
    ) -> impl Iterator<Item = &std::collections::BTreeMap<String, String>> {
        self.steps.iter().map(|s| &s.slots)
    }

    /// The text each step really wrote (typed, set, or a key press that
    /// types a character), rendered with its
    /// slot values; the template as written when it does not render.
    pub(crate) fn written_texts(&self) -> impl Iterator<Item = String> + '_ {
        self.steps.iter().filter_map(|s| {
            let t = match &s.action {
                reflex_types::StepAction::Type(t) => t,
                reflex_types::StepAction::AxSet { value, .. } => value,
                // A chord that types a character is typed text.
                reflex_types::StepAction::Press(c) if s.action.reveals_text() => {
                    return Some(c.clone())
                }
                _ => return None,
            };
            Some(
                reflex_types::render(t, &reflex_plan::slot_values(s)).unwrap_or_else(|_| t.clone()),
            )
        })
    }

    /// Number of steps held.
    pub fn len(&self) -> usize {
        self.steps.len()
    }

    /// True when no step is held.
    pub fn is_empty(&self) -> bool {
        self.steps.is_empty()
    }

    #[cfg(test)]
    pub(crate) fn steps_mut(&mut self) -> &mut Vec<PlanStep> {
        &mut self.steps
    }
}

impl std::fmt::Debug for TraceSecrets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "TraceSecrets({} steps, values hidden)", self.steps.len())
    }
}

/// Collects one tier 3 run. See the module documentation for the wiring.
pub struct TraceRecorder {
    request_id: String,
    app: Option<AppId>,
    ax: Option<Arc<dyn AxSource>>,
    state: Mutex<State>,
}

impl std::fmt::Debug for TraceRecorder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TraceRecorder")
            .field("request_id", &self.request_id)
            .field("app", &self.app)
            .finish_non_exhaustive()
    }
}

impl TraceRecorder {
    /// Starts recording request `request_id`. `ax`, when given, is read for
    /// the state before and after each step; without it the trace has no
    /// trees (the learner still works, with less context for the gate).
    pub fn new(
        request_id: &str,
        request: &str,
        app: Option<AppId>,
        backend: PlanBackend,
        ax: Option<Arc<dyn AxSource>>,
    ) -> Self {
        TraceRecorder {
            request_id: request_id.to_owned(),
            app: app.clone(),
            ax,
            state: Mutex::new(State {
                builder: Some(TraceBuilder::new(request, app, backend)),
                before: Vec::new(),
                open: None,
                originals: Vec::new(),
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn snapshot(&self) -> Option<AxTree> {
        let (ax, app) = (self.ax.as_ref()?, self.app.as_ref()?);
        let mut tree = ax.snapshot(app).ok()?;
        tree.root.scrub_secure();
        Some(tree)
    }

    /// Adds a step as tier 3 produced it, reading the state before it.
    /// Returns its index, or `None` after [`TraceRecorder::finish`].
    pub fn begin_step(&self, step: PlanStep, timing: PlanTiming) -> Option<usize> {
        let before = self.snapshot();
        self.begin_step_with_tree(step, timing, before)
    }

    /// Like [`TraceRecorder::begin_step`], with the state before supplied
    /// by the caller (for example the tree the executor read anyway).
    pub fn begin_step_with_tree(
        &self,
        step: PlanStep,
        timing: PlanTiming,
        before: Option<AxTree>,
    ) -> Option<usize> {
        let mut st = self.lock();
        let builder = st.builder.as_mut()?;
        let original = step.clone();
        let index = builder.push_step(step, timing);
        st.originals.push(original);
        let mut before = before;
        if let Some(t) = before.as_mut() {
            t.root.scrub_secure();
        }
        st.before.resize(index + 1, None);
        st.before[index] = before;
        st.open = Some(index);
        Some(index)
    }

    /// Closes step `index` with its check outcome and the gate's decision
    /// as the executor recorded it (`None` when not seen: the learner then
    /// treats the step as risky), reading the state after.
    /// A second call for the same step replaces the first. Ignored after
    /// [`TraceRecorder::finish`] or for an unknown index.
    pub fn end_step(
        &self,
        index: usize,
        check: Option<CheckRecord>,
        retried: bool,
        clocks: Clocks,
        gate: Option<GateDecision>,
    ) {
        let after = self.snapshot();
        let mut st = self.lock();
        let before = st.before.get(index).cloned().flatten();
        if st.open == Some(index) {
            st.open = None;
        }
        if let Some(builder) = st.builder.as_mut() {
            // Unknown index: nothing to close. The builder says so; there is
            // nothing more to do about it here.
            let _ = builder.record(
                index,
                Execution {
                    before,
                    after,
                    check,
                    retried,
                    clocks,
                    // Never `Some(false)`: typed text is always redacted.
                    target_secure: None,
                    gate,
                },
            );
        }
    }

    /// Adds a name resolved to app identifiers during the run.
    pub fn add_entity(&self, entity: Entity) {
        if let Some(b) = self.lock().builder.as_mut() {
            b.add_entity(entity);
        }
    }

    /// The trace, with the run's usage, and the run's real values for the
    /// learner. `None` when already finished. A step that was never closed
    /// has no check, so the trace is not verified and cannot be learned.
    pub fn finish(&self, usage: LlmUsage) -> Option<(Trace, TraceSecrets)> {
        let mut st = self.lock();
        st.open = None;
        let trace = st.builder.take()?.finish(usage);
        let steps = std::mem::take(&mut st.originals);
        Some((trace, TraceSecrets { steps }))
    }
}

impl Recorder for TraceRecorder {
    /// Closes the open step with the executor's record of it. Records of
    /// other requests and of other tiers are ignored.
    fn record(&self, record: &ActionRecord) {
        if record.request_id != self.request_id || record.tier != Tier::Plan {
            return;
        }
        let open = self.lock().open;
        if let Some(index) = open {
            self.end_step(
                index,
                record.check.clone(),
                record.retries > 0,
                record.clocks,
                record.gate.clone(),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::*;
    use reflex_types::{CheckKind, ExecMode, Rung, StepAction};

    fn record(request_id: &str, tier: Tier, passed: bool, retries: u32) -> ActionRecord {
        ActionRecord {
            request_id: request_id.into(),
            kind: reflex_types::ActionKind::Run,
            ts_unix_ms: 0,
            request: String::new(),
            tier,
            routine: None,
            step_index: 0,
            action: StepAction::Press("cmd+k".into()),
            rung: Rung::Keyboard,
            mode: ExecMode::Background,
            clocks: Clocks {
                dispatch_us: Some(7),
                ..Clocks::default()
            },
            check: Some(CheckRecord {
                predicate: "focused(id=search)".into(),
                kind: CheckKind::Predicate,
                passed,
            }),
            gate: None,
            confirmation: None,
            retries,
            usage: LlmUsage::default(),
            local_model_calls: 0,
            skipped: false,
            ok: passed,
            error: None,
        }
    }

    #[test]
    fn records_state_before_and_after_and_the_check_of_each_step() {
        let ax = Arc::new(FakeAx::new(vec![
            tree_with_search(false),
            tree_with_search(true),
        ]));
        let rec = TraceRecorder::new(
            "r1",
            "find jack",
            Some(AppId::from("fixture")),
            PlanBackend::Text,
            Some(ax.clone()),
        );
        let i = rec
            .begin_step(
                plan_step(press("cmd+k"), "focused(id=search)"),
                PlanTiming::default(),
            )
            .unwrap();
        assert_eq!(i, 0);
        // A record of another request or tier does not close the step.
        rec.record(&record("other", Tier::Plan, true, 0));
        rec.record(&record("r1", Tier::Reflex, true, 0));
        let mut confirmed = record("r1", Tier::Plan, true, 1);
        confirmed.gate = Some(GateDecision {
            verdict: reflex_types::Verdict::Confirm,
            reasons: vec!["word:send".into()],
            countdown_ms: 3000,
        });
        rec.record(&confirmed);
        let (trace, secrets) = rec.finish(LlmUsage::default()).unwrap();
        assert!(trace.verified());
        assert_eq!(secrets.len(), 1);
        let s = &trace.steps[0];
        assert!(s.retried);
        // The executor's gate decision is carried into the trace.
        assert_eq!(s.gate.as_ref().unwrap().reasons, ["word:send"]);
        assert_eq!(s.clocks.dispatch_us, Some(7));
        assert!(!s.before.as_ref().unwrap().root.children[0].children[0].focused);
        assert!(s.after.as_ref().unwrap().root.children[0].children[0].focused);
        assert_eq!(ax.snapshots(), 2);
        assert!(rec.finish(LlmUsage::default()).is_none());
    }

    #[test]
    fn a_failed_or_missing_check_leaves_the_trace_unverified() {
        let rec = TraceRecorder::new("r", "x", None, PlanBackend::Text, None);
        rec.begin_step(
            plan_step(press("cmd+k"), "focused(id=search)"),
            PlanTiming::default(),
        );
        rec.record(&record("r", Tier::Plan, false, 0));
        assert!(!rec.finish(LlmUsage::default()).unwrap().0.verified());

        let rec = TraceRecorder::new("r", "x", None, PlanBackend::Text, None);
        rec.begin_step(
            plan_step(press("cmd+k"), "focused(id=search)"),
            PlanTiming::default(),
        );
        assert!(!rec.finish(LlmUsage::default()).unwrap().0.verified());
    }

    #[test]
    fn typed_text_and_secure_values_never_reach_the_trace() {
        let mut secret_tree = tree_with_search(true);
        secret_tree.root.children.push(password_node("hunter2"));
        let rec = TraceRecorder::new(
            "r",
            "log in",
            Some(AppId::from("fixture")),
            PlanBackend::Text,
            None,
        );
        let mut step = plan_step(
            StepAction::Type("hello there".into()),
            "focused.value == \"hello there\"",
        );
        step.slots.insert("text".into(), "hello there".into());
        let i = rec
            .begin_step_with_tree(step, PlanTiming::default(), Some(secret_tree))
            .unwrap();
        rec.end_step(
            i,
            Some(CheckRecord {
                predicate: "focused.value == \"hello there\"".into(),
                kind: CheckKind::Predicate,
                passed: true,
            }),
            false,
            Clocks::default(),
            None,
        );
        let (trace, secrets) = rec.finish(LlmUsage::default()).unwrap();
        let json = serde_json::to_string(&trace).unwrap();
        assert!(!json.contains("hello there"), "{json}");
        assert!(!json.contains("hunter2"), "{json}");
        // The real value is kept for the checks, and never printed.
        assert!(
            matches!(&secrets.step(0).unwrap().action, StepAction::Type(t) if t == "hello there")
        );
        assert!(!format!("{secrets:?}").contains("hello"));
    }
}
