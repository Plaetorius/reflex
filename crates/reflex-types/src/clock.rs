use crate::{
    AppId, ExecMode, GateDecision, LlmUsage, RoutineId, Rung, SlotSpec, SlotType, SlotValue,
    StepAction, Tier,
};
use serde::{Deserialize, Serialize};

/// The seven clocks of one action, in microseconds. A clock that did not run
/// is `None`, which is different from zero.
///
/// For a tier 3 action the clocks split the time three ways: client
/// (`observation_us` and `dispatch_us`), network (`transport_us`) and model
/// (`inference_us`), so a slow run can be attributed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Clocks {
    /// Time to an open, ready tier 3 session. Paid once per session, and set
    /// only on the first action after the session opened.
    #[serde(default)]
    pub connection_us: Option<u64>,
    /// Client: reading the state the decision needs, up to the moment it is
    /// sent. Transcript, tree, or a screen frame from capture to sent.
    #[serde(default)]
    pub observation_us: Option<u64>,
    /// Network: moving the request to the model and the answer back.
    #[serde(default)]
    pub transport_us: Option<u64>,
    /// Model: deciding. Matcher, local model or cloud model.
    #[serde(default)]
    pub inference_us: Option<u64>,
    /// Client: from the decision, or the action arriving from tier 3, to the
    /// input leaving this process, gate included.
    #[serde(default)]
    pub dispatch_us: Option<u64>,
    /// From the input leaving to the app reporting the change. Outside our
    /// control and always reported on its own.
    #[serde(default)]
    pub app_response_us: Option<u64>,
    /// From the app's event to the check verdict.
    #[serde(default)]
    pub feedback_us: Option<u64>,
}

impl Clocks {
    /// Time before the app starts responding: observation, transport,
    /// inference and dispatch. Connection is paid once per session and is
    /// reported on its own, as are app response and feedback. `None` when no
    /// clock ran.
    pub fn before_app_us(&self) -> Option<u64> {
        let parts = [
            self.observation_us,
            self.transport_us,
            self.inference_us,
            self.dispatch_us,
        ];
        parts
            .iter()
            .any(Option::is_some)
            .then(|| parts.iter().flatten().sum())
    }
}

/// How one step's postcondition was checked and what came of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckRecord {
    /// The rendered predicate text, or empty when there was none.
    pub predicate: String,
    /// `predicate`, `model` or `unchecked`.
    pub kind: crate::CheckKind,
    /// True when the check passed.
    pub passed: bool,
}

/// What happened when a confirmation was shown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfirmationRecord {
    /// True when the user said yes.
    pub approved: bool,
    /// Time from the confirmation appearing to the answer, in milliseconds.
    /// `None` when the countdown ran out.
    #[serde(default)]
    pub answered_after_ms: Option<u64>,
}

/// Why an action ran.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionKind {
    /// A step of what the user asked for.
    #[default]
    Run,
    /// Done ahead while the user still speaks (a hidden launch): not part
    /// of what was asked, invisible unless used.
    Prepare,
    /// Takes back a preparation that went unused (quits the app it
    /// launched).
    Undo,
}

impl ActionKind {
    /// True for [`ActionKind::Run`].
    pub fn is_run(&self) -> bool {
        *self == ActionKind::Run
    }
}

/// The routine id older versions put on the records of a preparation
/// (launches and their undo) before [`ActionRecord::kind`] existed.
pub const LEGACY_PREPARE_ROUTINE: &str = "prepare";

/// One line of the benchmark log: one action of one request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActionRecord {
    /// Identifier shared by every action of the same request.
    pub request_id: String,
    /// Why the action ran. A preparation and its undo share the request's
    /// id but are not steps of it. Absent in older lines (read as `run`,
    /// see [`ActionRecord::effective_kind`]) and not written for `run`.
    #[serde(default, skip_serializing_if = "ActionKind::is_run")]
    pub kind: ActionKind,
    /// Wall clock at the start of the action, Unix milliseconds.
    pub ts_unix_ms: u64,
    /// The request text. Stays on the machine.
    pub request: String,
    /// The understanding tier that produced the action.
    pub tier: Tier,
    /// The routine it belongs to, when it came from one.
    #[serde(default)]
    pub routine: Option<RoutineId>,
    /// Position of the step in its route or plan, from zero.
    pub step_index: usize,
    /// The rendered action. Whoever builds the record passes
    /// [`StepAction::redacted`] when the target is a secure field or its
    /// state is unknown, so a typed password is never recorded. Other typed
    /// text is included, which is one reason these logs stay on the machine.
    pub action: StepAction,
    /// The ladder rung used.
    pub rung: Rung,
    /// The execution mode.
    pub mode: ExecMode,
    /// The six clocks.
    pub clocks: Clocks,
    /// The check, when the step ran.
    #[serde(default)]
    pub check: Option<CheckRecord>,
    /// The gate's decision.
    #[serde(default)]
    pub gate: Option<GateDecision>,
    /// The confirmation, when one was shown. A confirmation is latency: the
    /// benchmark counts them per task and per app.
    #[serde(default)]
    pub confirmation: Option<ConfirmationRecord>,
    /// Times the step was retried on fresh state after a failed check. Zero
    /// or one.
    #[serde(default)]
    pub retries: u32,
    /// Model usage attributed to this action.
    #[serde(default)]
    pub usage: LlmUsage,
    /// Local decision model calls attributed to this action.
    #[serde(default)]
    pub local_model_calls: u32,
    /// True when the step's postcondition already held, so nothing was
    /// done (amendment 2).
    #[serde(default)]
    pub skipped: bool,
    /// True when the action ran and its check passed, or was logged in dry run.
    pub ok: bool,
    /// The error, when it failed.
    #[serde(default)]
    pub error: Option<String>,
}

impl ActionRecord {
    /// The record's kind, reading older lines too: a record with no kind
    /// that carries the routine id [`LEGACY_PREPARE_ROUTINE`] is a
    /// preparation's launch ([`ActionKind::Prepare`]) or, for a quit, its
    /// undo ([`ActionKind::Undo`]).
    pub fn effective_kind(&self) -> ActionKind {
        let legacy = self
            .routine
            .as_ref()
            .is_some_and(|r| r.as_str() == LEGACY_PREPARE_ROUTINE);
        match (self.kind, legacy, &self.action) {
            (ActionKind::Run, true, StepAction::Quit(_)) => ActionKind::Undo,
            (ActionKind::Run, true, _) => ActionKind::Prepare,
            (k, _, _) => k,
        }
    }
}

/// Receives one record per action. Implemented by the benchmark logger.
pub trait Recorder: Send + Sync {
    /// Stores the record. Must not block the caller for long.
    fn record(&self, record: &ActionRecord);

    /// Stores the summary of one request. Does nothing by default.
    fn record_request(&self, _record: &RequestRecord) {}

    /// Stores how one request sounded: vectors only. Does nothing by
    /// default.
    fn record_sound(&self, _record: &crate::SoundRecord) {}

    /// Stores what was corrected in one request's transcript. Does nothing
    /// by default.
    fn record_correction(&self, _record: &crate::CorrectionRecord) {}

    /// Stores what one request resolved into and how often its steps were
    /// retried. Does nothing by default.
    fn record_resolution(&self, _record: &ResolutionRecord) {}
}

/// What one request resolved into (v2 section 12: "resolved intents with
/// slots", "retries"), joined to its [`RequestRecord`] by `request_id`.
///
/// A companion record rather than fields of [`RequestRecord`], so every
/// existing builder of a request record keeps compiling. Local only; never
/// part of a tier 3 request.
///
/// Redaction: slot names and types are always kept. A value is kept only
/// where [`RequestRecord::request`] may hold text: never for a secure slot,
/// never for a slot whose declaration is unknown, and none at all when the
/// log holds no request text ([`ResolutionRecord::without_values`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolutionRecord {
    /// Joins this record to the request record.
    pub request_id: String,
    /// The resolved intents, in the order they were to run. Intents skipped
    /// because their goal held, or dropped as redundant, are kept with
    /// [`IntentRecord::skipped`] set.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub intents: Vec<IntentRecord>,
    /// Times a step of the request was retried on fresh state after a
    /// failed check: the sum of [`ActionRecord::retries`] over the
    /// request's actions. Re-plans of tier 3 are not counted.
    #[serde(default)]
    pub retries: u32,
}

impl ResolutionRecord {
    /// The record with every slot value removed, names and types kept: for
    /// a log that stores no request text.
    pub fn without_values(&self) -> ResolutionRecord {
        let mut out = self.clone();
        for slot in out.intents.iter_mut().flat_map(|i| i.slots.iter_mut()) {
            slot.value = None;
        }
        out
    }
}

/// One resolved intent: what it runs and with which slots.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IntentRecord {
    /// The routine it resolved to, when it resolved to one. `None` for an
    /// intent tier 3 handled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routine: Option<RoutineId>,
    /// The leading verb of its frame, lowercase, when one was found.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verb: Option<String>,
    /// The app it acts on, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<AppId>,
    /// Its slots, in name order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub slots: Vec<SlotRecord>,
    /// True when it did not run: its goal already held, or a later
    /// intent's route made it redundant.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub skipped: bool,
}

/// One slot of a resolved intent, as the log keeps it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlotRecord {
    /// The slot's name.
    pub name: String,
    /// What the slot holds, when its declaration is known.
    #[serde(default, rename = "type", skip_serializing_if = "Option::is_none")]
    pub ty: Option<SlotType>,
    /// The value as text (an entity's name), only where the record may hold
    /// text; see [`ResolutionRecord`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
}

impl SlotRecord {
    /// A slot declared by `spec`. The value is kept as its display text
    /// ([`SlotValue::display`]) unless the slot is secure.
    pub fn declared(name: &str, spec: &SlotSpec, value: Option<&SlotValue>) -> SlotRecord {
        SlotRecord {
            name: name.to_owned(),
            ty: Some(spec.ty),
            value: value
                .filter(|_| !spec.secure)
                .map(|v| v.display().to_owned()),
        }
    }

    /// A slot with no declaration (a tier 3 plan's slots): its name only,
    /// since nothing says whether its value is a secret.
    pub fn undeclared(name: &str) -> SlotRecord {
        SlotRecord {
            name: name.to_owned(),
            ty: None,
            value: None,
        }
    }
}

/// One request from end to end, for the north-star metric (amendment 2).
///
/// Time-to-done runs from the end of the user's request to the goal's
/// postcondition being true. Time-to-first-action is kept as a secondary
/// number.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RequestRecord {
    /// Joins this record to the action records of the request.
    pub request_id: String,
    /// The request as understood. Never holds text typed into a secure
    /// field.
    pub request: String,
    /// The tier that answered.
    pub tier: Tier,
    /// The routine that ran, when one did.
    #[serde(default)]
    pub routine: Option<RoutineId>,
    /// The app acted on.
    #[serde(default)]
    pub app: Option<AppId>,
    /// The route that reached the goal, by [`crate::Routine::route_key`].
    #[serde(default)]
    pub route: Option<String>,
    /// When the user's request ended: the end-of-utterance signal, or the
    /// submission of typed text. Unix milliseconds.
    pub request_end_unix_ms: u64,
    /// When the first visible action was delivered. `None` when nothing
    /// was done, for example because the goal already held.
    #[serde(default)]
    pub first_action_unix_ms: Option<u64>,
    /// When the goal was observed true. `None` when it never was.
    #[serde(default)]
    pub done_unix_ms: Option<u64>,
    /// Steps that ran.
    #[serde(default)]
    pub steps_run: u32,
    /// Steps skipped because they were already satisfied or made redundant.
    #[serde(default)]
    pub steps_skipped: u32,
    /// Confirmations shown.
    #[serde(default)]
    pub confirmations: u32,
    /// Whether the request reached its goal.
    pub ok: bool,
    /// How the request arrived, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<RequestSource>,
    /// True when the run was a dry run: nothing was delivered, so `ok` is
    /// false by construction and says nothing about the routine.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dry_run: bool,
    /// Why the request ended as it did, as a short fixed kind such as
    /// `no_match`, `not_confirmed`, `check_failed`, `permission` or
    /// `stopped`. Never free text: no request text, no screen text, no
    /// path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<String>,
}

/// How a request arrived.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestSource {
    /// Typed into the command field or the command line.
    Typed,
    /// Spoken and transcribed on this machine.
    Spoken,
}

impl RequestRecord {
    /// Time-to-done in milliseconds, when the goal was reached.
    pub fn time_to_done_ms(&self) -> Option<u64> {
        self.done_unix_ms
            .map(|t| t.saturating_sub(self.request_end_unix_ms))
    }

    /// Time-to-first-action in milliseconds, when something was done.
    pub fn time_to_first_action_ms(&self) -> Option<u64> {
        self.first_action_unix_ms
            .map(|t| t.saturating_sub(self.request_end_unix_ms))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn before_app_sums_only_our_own_clocks() {
        let c = Clocks {
            observation_us: Some(100),
            inference_us: Some(40),
            dispatch_us: Some(10),
            connection_us: Some(700_000),
            app_response_us: Some(90_000),
            feedback_us: Some(500),
            ..Default::default()
        };
        assert_eq!(c.before_app_us(), Some(150));
        assert_eq!(Clocks::default().before_app_us(), None);
    }

    #[test]
    fn a_resolution_keeps_names_and_types_and_never_a_secret() {
        let mut secret = SlotSpec::new(SlotType::String);
        secret.secure = true;
        let text = |t: &str| SlotValue::Text(t.to_owned());
        let rec = ResolutionRecord {
            request_id: "r1".into(),
            intents: vec![IntentRecord {
                routine: Some(RoutineId::from("fixture.send")),
                verb: Some("send".into()),
                slots: vec![
                    SlotRecord::declared(
                        "person",
                        &SlotSpec::new(SlotType::Contact),
                        Some(&text("Maria")),
                    ),
                    SlotRecord::declared("code", &secret, Some(&text("hunter2"))),
                    SlotRecord::undeclared("text"),
                ],
                ..Default::default()
            }],
            retries: 1,
        };
        let json = serde_json::to_string(&rec).unwrap();
        assert!(!json.contains("hunter2"), "{json}");
        assert!(
            json.contains("\"type\":\"Contact\"") && json.contains("Maria"),
            "{json}"
        );
        assert_eq!(
            serde_json::from_str::<ResolutionRecord>(&json).unwrap(),
            rec
        );
        let bare = rec.without_values();
        assert!(bare.intents[0].slots.iter().all(|s| s.value.is_none()));
        assert_eq!(bare.intents[0].slots[0].ty, Some(SlotType::Contact));
        // Older lines without the new fields still read.
        let old: ResolutionRecord = serde_json::from_str(r#"{"request_id":"r"}"#).unwrap();
        assert_eq!(old.retries, 0);
    }

    fn action(kind: ActionKind, routine: Option<&str>, action: StepAction) -> ActionRecord {
        ActionRecord {
            request_id: "r1".into(),
            kind,
            ts_unix_ms: 1,
            request: String::new(),
            tier: Tier::Reflex,
            routine: routine.map(RoutineId::from),
            step_index: 0,
            rung: action.rung(),
            action,
            mode: ExecMode::Background,
            clocks: Clocks::default(),
            check: None,
            gate: None,
            confirmation: None,
            retries: 0,
            usage: LlmUsage::default(),
            local_model_calls: 0,
            skipped: false,
            ok: true,
            error: None,
        }
    }

    #[test]
    fn an_action_kind_is_written_only_when_not_run_and_old_lines_still_read() {
        let launch = || StepAction::Launch("com.example.app".into());
        let run = action(ActionKind::Run, Some("app.open"), launch());
        let json = serde_json::to_string(&run).unwrap();
        assert!(!json.contains("\"kind\""), "{json}");
        assert_eq!(serde_json::from_str::<ActionRecord>(&json).unwrap(), run);
        let prep = action(ActionKind::Prepare, None, launch());
        let json = serde_json::to_string(&prep).unwrap();
        assert!(json.contains(r#""kind":"prepare""#), "{json}");
        assert_eq!(serde_json::from_str::<ActionRecord>(&json).unwrap(), prep);
        // A line written before `kind`, under the interim routine id: its
        // launch is a preparation, its quit the undo; other lines are runs.
        let old = |a| {
            let line = serde_json::to_string(&action(ActionKind::Run, Some("prepare"), a)).unwrap();
            serde_json::from_str::<ActionRecord>(&line).unwrap()
        };
        let old_launch = old(launch());
        assert_eq!(old_launch.kind, ActionKind::Run);
        assert_eq!(old_launch.effective_kind(), ActionKind::Prepare);
        assert_eq!(
            old(StepAction::Quit("com.example.app".into())).effective_kind(),
            ActionKind::Undo
        );
        assert_eq!(run.effective_kind(), ActionKind::Run);
        assert_eq!(prep.effective_kind(), ActionKind::Prepare);
    }
}
