use crate::StepAction;
use serde::{Deserialize, Serialize};

/// What the safety gate decided for one action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// Run it.
    Allow,
    /// Show a confirmation with a countdown first.
    Confirm,
}

/// Everything the gate may look at for one action.
///
/// The action is already rendered: placeholders are filled. All text in here
/// is untrusted and is normalized by the gate before matching.
#[derive(Debug, Clone, PartialEq)]
pub struct GateInput {
    /// The action about to run.
    pub action: StepAction,
    /// Label of the element the action lands on, when it is known: the title
    /// of the button to press, or of the default button when the action is a
    /// `return` key press.
    pub target_label: Option<String>,
    /// Normalized role of the element the action lands on, when it is known,
    /// for example `Button` or `TextField`. Deterministic context: a text
    /// field named "Reply to" is not a send.
    pub target_role: Option<String>,
    /// Text of the dialog, sheet or alert that encloses the target: its
    /// title and static text. Deterministic context that can only raise
    /// risk: "OK" in a dialog that says "Delete permanently?" is a delete.
    ///
    /// `None` means unknown: the window could not be read. `Some("")` means
    /// the window was read and the target sits in no dialog. The gate
    /// treats unknown as risky for a bare "OK", so the two must not be
    /// mixed up.
    pub context: Option<String>,
    /// Whether the element that receives the input is a secure field.
    /// `None` means it is not known, for example because the tree could not
    /// be read. The gate treats unknown as secure for actions that write
    /// text (`type` and `ax_set`), so a failed read cannot open the gate.
    pub target_secure: Option<bool>,
    /// Risk label from the routine, plan or app map. Can only raise risk.
    pub declared_risk: Option<String>,
    /// Risk score from a model, from 0 to 1. Advisory: it can raise risk and
    /// never lower it.
    pub advisory_score: Option<f32>,
}

impl GateInput {
    /// Input for an action with nothing else known about it. The secure
    /// state starts unknown.
    pub fn new(action: StepAction) -> Self {
        GateInput {
            action,
            target_label: None,
            target_role: None,
            context: None,
            target_secure: None,
            declared_risk: None,
            advisory_score: None,
        }
    }
}

/// The gate's answer for one action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateDecision {
    /// Allow or confirm.
    pub verdict: Verdict,
    /// Why, one entry per rule that fired. Empty when allowed with no match.
    pub reasons: Vec<String>,
    /// Length of the confirmation countdown in milliseconds. Zero when allowed.
    pub countdown_ms: u64,
}

impl GateDecision {
    /// An allow decision with no reasons.
    pub fn allow() -> Self {
        GateDecision {
            verdict: Verdict::Allow,
            reasons: Vec::new(),
            countdown_ms: 0,
        }
    }
}

/// The deterministic safety gate. No model is behind this trait.
pub trait SafetyGate: Send + Sync {
    /// Decides whether one action needs a confirmation.
    fn assess(&self, input: &GateInput) -> GateDecision;

    /// [`SafetyGate::assess`] with where the target lives. A gate may use
    /// `context` to apply rules that hold only on native controls; it must
    /// never be more lenient than `assess` when a context field is `None`.
    /// The default ignores `context`, so a gate (or a wrapper) that does not
    /// implement this judges as if nothing were known: the strict answer.
    fn assess_in(&self, input: &GateInput, context: &GateContext) -> GateDecision {
        let _ = context;
        self.assess(input)
    }
}

/// Facts about where the gated target lives, read by the executor from the
/// accessibility tree. `None` is not known; unknown never relaxes a verdict.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GateContext {
    /// Bundle identifier of the app the target belongs to, when proven.
    pub bundle_id: Option<String>,
    /// Whether the target has a web-area ancestor: `Some(true)` when one
    /// was seen, `Some(false)` only when the whole path to the target was
    /// read and none is a web area, `None` otherwise.
    pub in_web_area: Option<bool>,
}

/// Asks the user to confirm a risky action.
pub trait Confirmer: Send + Sync {
    /// Shows the confirmation and blocks until the user answers or the
    /// countdown ends. Returns true only on an explicit yes: a countdown that
    /// runs out is a no.
    fn confirm(&self, description: &str, decision: &GateDecision) -> bool;

    /// The same question, with where it comes from: the executor calls this
    /// for a routine step. A confirmer that remembers answers must key them
    /// on `at`, never on its own count of the calls it has seen. The default
    /// ignores `at`.
    fn confirm_at(&self, description: &str, decision: &GateDecision, at: &ConfirmAt) -> bool {
        let _ = at;
        self.confirm(description, decision)
    }
}

/// Which routine step a confirmation is for. Holds no slot value and no
/// request text.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ConfirmAt {
    /// Index of the route within the routine's routes, as written.
    pub route: usize,
    /// Index of the step within that route.
    pub step: usize,
    /// The step's action as written in the routine, before slots are
    /// filled (placeholders kept), so an edited routine no longer matches.
    pub action: String,
}
