//! The step engine and the ladder.
//!
//! One engine serves both entry points: [`run_routine`] walks the ladder and
//! feeds the committed route's steps to [`execute`]; [`run_step`] feeds it
//! one streamed tier 3 step.
//!
//! The rule that ties the safety pieces together: the gate always judges
//! the state that receives the input. Before delivery the engine reads the
//! target again, and when the element, the focus or the frontmost state
//! changed it runs the gate again on the fresh state. The sink then gets a
//! selector pinned to the exact node the gate judged.

use crate::resolve::{
    action_for_record, bare_role, control_char_problem, drop_path, drop_selector, element_selector,
    gate_view, has_open_menu, landing_path, map_predicate_selectors, map_selectors, pinned_action,
    press_label, selector_of, target_kind, unnamed_for_gate, TargetKind,
};
use crate::results::{secrets_of, REDACTED};
use crate::scope;
use crate::{
    ExecError, Executor, RouteSkip, RouteUsed, RunContext, RunOutcome, RunStatus, SkipReason,
    StepOutcome, StepStatus,
};
use reflex_ax::{dialog_context, Truth};
use reflex_types::Selector;
use reflex_types::{
    ActError, ActionKind, ActionRecord, AppId, AxError, AxNode, AxTree, CancelToken, CheckKind,
    CheckOutcome, CheckRecord, Clocks, ConfirmAt, ConfirmationRecord, ExecMode, GateContext,
    GateDecision, GateInput, Predicate, RequestRecord, Routine, Rung, SlotType, SlotValue,
    SlotValues, Step, StepAction, TemplateError, Verdict,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

/// Where one step sits and what it inherits from its caller.
struct StepCtx<'a> {
    ctx: &'a RunContext,
    app: Option<&'a AppId>,
    routine: Option<reflex_types::RoutineId>,
    index: usize,
    rung: Rung,
    /// Clocks measured upstream, copied into this step's record.
    upstream: Clocks,
    /// Whether to pace after this step.
    pace_after: bool,
    /// No pace after this step when its own check passed: the check
    /// already waited for the app (a planner's step).
    no_pace_when_checked: bool,
    /// Whether a step whose postcondition already holds may be skipped:
    /// true in a routine run, false for a streamed plan step.
    may_skip: bool,
    /// Whether the target app was named (by the caller or the routine's
    /// `valid_for`), not guessed from the frontmost app. Only a named app
    /// receives a URL the step opens.
    named_app: bool,
    /// Names of the routine's secure slots (`SlotSpec::secure`).
    secure_slots: &'a [String],
    /// Names of the routine's slots that say what an action reaches (a
    /// contact, channel, app, file, folder, URL or setting), shown in the
    /// confirmation of a risky step.
    target_slots: &'a [String],
    /// What this run did that later steps must know.
    run: &'a RunState,
    /// The routine is marked reversible (false for a plan step).
    reversible: bool,
    /// The route's index within the routine's routes as written; `None`
    /// for a step that is not from a routine (a plan step).
    route: Option<usize>,
}

/// Run-wide state shared by the steps of one run.
#[derive(Debug, Default)]
struct RunState {
    /// The engine brought the target forward (a launch or open in drive
    /// mode, or an activation of its own) and no key has been delivered
    /// since: the next key step first waits for the app to take input.
    activated: std::cell::Cell<bool>,
    /// The read of the target app made before anything was delivered in
    /// this run, shared by the goal check and the steps until the first
    /// delivery (always, in a dry run): the state has not been changed by
    /// the run, and a large tree (Calendar's, near the node limit, ~0.75 s)
    /// is read once per request instead of once per step.
    tree_before_input: std::cell::RefCell<Option<(Option<AppId>, Option<AxTree>)>>,
    /// Something was delivered in this run: a tree read before is stale.
    delivered: std::cell::Cell<bool>,
    /// The actions of the route's steps after the one running, unrendered;
    /// `None` when they are not known (a streamed plan step). Decides
    /// whether a late copy of a re-sent input could undo a later step
    /// ([`resend_is_safe`]).
    later: std::cell::RefCell<Option<Vec<StepAction>>>,
    /// A step's first check timed out in this run: an input may have been
    /// applied late, so a goal that passed is read once more after a
    /// settle before the run reports success.
    timed_out: std::cell::Cell<bool>,
}

impl RunState {
    /// Called after a step that delivered something.
    fn delivered(&self) {
        self.delivered.set(true);
        self.tree_before_input.borrow_mut().take();
    }

    /// The tree read before any input, when one was read for `app` (dry
    /// runs only: see [`observe_in`]).
    fn read_before_input(&self, app: Option<&AppId>) -> Option<AxTree> {
        match &*self.tree_before_input.borrow() {
            Some((a, tree)) if a.as_ref() == app => tree.clone(),
            _ => None,
        }
    }
}

/// [`observe`] for a step or a goal check of a run: in a dry run the last
/// read of the same app is reused (nothing is delivered and nobody is
/// waited for). A live run reads fresh state every time: the user may act
/// during an idle wait, a confirmation or an activation.
fn observe_in(exec: &Executor, app: Option<&AppId>, run: &RunState) -> Option<AxTree> {
    if is_live(exec) {
        return observe(exec, app);
    }
    let mut cached = run.tree_before_input.borrow_mut();
    match &*cached {
        Some((a, tree)) if a.as_ref() == app => tree.clone(),
        _ => {
            let tree = observe(exec, app);
            *cached = Some((app.cloned(), tree.clone()));
            tree
        }
    }
}

/// A step with its placeholders filled.
struct Prepared {
    action: StepAction,
    predicate: Option<Predicate>,
}

fn prepare(step: &Step, slots: &SlotValues) -> Result<Prepared, ExecError> {
    let action = step.action.render(slots)?;
    let predicate = match step.predicate()? {
        Some(p) => Some(p.render(slots)?),
        None => None,
    };
    Ok(Prepared { action, predicate })
}

fn is_live(exec: &Executor) -> bool {
    exec.mode != ExecMode::DryRun
}

/// True when the action needs the target in front: in drive mode, keys
/// (posted to the target process, but meant for its focused window),
/// scroll and pixel input (at the HID level).
fn posts_to_frontmost(exec: &Executor, action: &StepAction) -> bool {
    exec.mode == ExecMode::Drive
        && matches!(
            action,
            StepAction::Press(_)
                | StepAction::Type(_)
                | StepAction::Scroll { .. }
                | StepAction::Click(_)
                | StepAction::PointerClick { .. }
                | StepAction::Drag { .. }
                | StepAction::Stroke { .. }
        )
}

/// True when the gate's judgement depends on the target's state, so the
/// state is read again just before delivery.
fn depends_on_state(exec: &Executor, action: &StepAction) -> bool {
    target_kind(action) != TargetKind::None || posts_to_frontmost(exec, action)
}

/// Live modes need the stop key and the accessibility permission.
fn preflight(exec: &Executor) -> Result<(), ExecError> {
    if !is_live(exec) {
        return Ok(());
    }
    if !exec.kill.can_monitor() {
        return Err(ActError::NoKillSwitch.into());
    }
    if !exec.source.trusted() {
        return Err(AxError::NotTrusted.into());
    }
    Ok(())
}

fn target_app(exec: &Executor, ctx: &RunContext, routine: Option<&Routine>) -> Option<AppId> {
    ctx.app
        .clone()
        .or_else(|| routine.and_then(|r| r.valid_for.as_ref().map(|v| v.app.clone())))
        .or_else(|| exec.source.frontmost().ok())
}

fn stop_requested(exec: &Executor, cancel: &CancelToken) -> bool {
    exec.kill.stop_requested() || cancel.is_cancelled()
}

/// In drive mode, waits while the user is active. Returns the time waited,
/// or `None` when a stop arrived while waiting.
fn wait_user_idle(exec: &Executor, cancel: &CancelToken) -> Option<Duration> {
    if exec.mode != ExecMode::Drive {
        return Some(Duration::ZERO);
    }
    let start = Instant::now();
    loop {
        if stop_requested(exec, cancel) {
            return None;
        }
        if !exec.kill.user_active_within(exec.config.user_idle_window) {
            return Some(start.elapsed());
        }
        thread::sleep(exec.config.poll);
    }
}

/// Sleeps up to `d`, waking early on a stop. Returns the time slept.
fn pause(exec: &Executor, cancel: &CancelToken, d: Duration) -> Duration {
    let start = Instant::now();
    loop {
        let elapsed = start.elapsed();
        if elapsed >= d {
            return d;
        }
        if stop_requested(exec, cancel) {
            return elapsed;
        }
        thread::sleep(exec.config.poll.min(d - elapsed));
    }
}

/// Reads the target app's tree. In dry run only when the source is trusted.
fn observe(exec: &Executor, app: Option<&AppId>) -> Option<AxTree> {
    let app = app?;
    if !is_live(exec) && !exec.source.trusted() {
        return None;
    }
    exec.source.snapshot(app).ok()
}

/// Role, title, identifier, secure and enabled state of a node.
type NodeIdentity = (String, Option<String>, Option<String>, bool, bool);

/// The identity of what an action lands on, compared between the gate and
/// delivery.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Identity {
    /// Whether the app was frontmost, when that decides where input goes.
    frontmost: Option<bool>,
    /// Path of the target node (the focused node for `press` and `type`).
    path: Option<Vec<usize>>,
    /// Role, title, identifier, secure and enabled state of that node.
    node: Option<NodeIdentity>,
    /// Text of the dialog around the node, as the gate saw it.
    context: Option<String>,
    /// The process the tree was read from: another instance of the app is
    /// another target.
    pid: Option<i32>,
    /// For a drag: the path and identity of the element it ends on.
    drop: Option<(Vec<usize>, NodeIdentity)>,
    /// The name the gate judged the target on when the selector matched it
    /// by its value ([`judged_label`]): a different file now in that row
    /// is another target, though its title (none) is the same.
    judged: Option<Judged>,
    /// The same for a drag's drop target.
    drop_judged: Option<Judged>,
}

/// A value-derived label kept only to be compared: its `Debug` form never
/// shows it, so a printed or logged identity carries no user content.
#[derive(Clone, PartialEq, Eq)]
struct Judged(String);

impl std::fmt::Debug for Judged {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(REDACTED)
    }
}

/// The value the selector matched the node at `path` by
/// (`Selector::by_value`, `AxNode::value_label`): what the gate read as
/// the node's name, or (for a node it left unlabeled) the content that
/// made it the target. `None` for a node matched by its title.
fn judged_label(root: &AxNode, path: &[usize], sel: Option<&Selector>) -> Option<Judged> {
    let node = root.at_path(path)?;
    sel.filter(|s| s.by_value(node))?;
    Some(Judged(node.value_label()?.to_owned()))
}

/// One gate decision and everything it was made on.
struct Gated {
    path: Option<Vec<usize>>,
    node: Option<AxNode>,
    /// For a drag: where it ends, and that element.
    drop: Option<(Vec<usize>, AxNode)>,
    /// The target as the gate read it (`resolve::gate_view`): its title is
    /// the label the gate judged.
    view: Option<AxNode>,
    /// The same for a drag's drop target.
    drop_view: Option<AxNode>,
    input: GateInput,
    decision: GateDecision,
    identity: Identity,
}

fn node_identity(n: &AxNode) -> NodeIdentity {
    (
        n.role.clone(),
        n.title.clone(),
        n.identifier.clone(),
        n.secure,
        n.enabled,
    )
}

/// The stricter of two gate decisions: a confirmation wins, with the
/// reasons of both and the longer countdown.
fn stricter(a: GateDecision, b: GateDecision) -> GateDecision {
    match (a.verdict, b.verdict) {
        (_, Verdict::Allow) => a,
        (Verdict::Allow, _) => b,
        _ => {
            let mut reasons = a.reasons;
            for r in b.reasons {
                if !reasons.contains(&r) {
                    reasons.push(r);
                }
            }
            GateDecision {
                verdict: Verdict::Confirm,
                reasons,
                countdown_ms: a.countdown_ms.max(b.countdown_ms),
            }
        }
    }
}

/// A pointer gesture needs the allowance a press of each element it acts
/// on would need: the gate also judges a click on the element (a left,
/// middle, double or held click, a drag's start) and on a drag's drop
/// target, each with its own label, role and dialog, and the stricter
/// decision stands. A right click and a stroke are judged as themselves:
/// the gate has its own rules for them (a right click opens a context menu
/// on a native surface and is judged as a press elsewhere; a stroke passes
/// only on a native drawing surface).
fn gesture_decision(
    exec: &Executor,
    step: &Step,
    action: &StepAction,
    tree: Option<&AxTree>,
    (path, node): (Option<&[usize]>, Option<&AxNode>),
    drop: Option<&(Vec<usize>, AxNode)>,
    decision: GateDecision,
) -> GateDecision {
    let as_click = |sel: &Selector, path: Option<&[usize]>, node: Option<&AxNode>| {
        let context = tree
            .filter(|t| crate::scope::read_whole_at(t, path))
            .and_then(|t| dialog_context(&t.root, path));
        let input = gate_input(step, &StepAction::Click(sel.clone()), node, context);
        exec.gate
            .assess_in(&input, &gate_context(tree, path, exec.apps.as_deref()))
    };
    let mut out = decision;
    let own_rule = matches!(
        action,
        StepAction::PointerClick {
            button: reflex_types::MouseButton::Right,
            ..
        } | StepAction::Stroke { .. }
    );
    if let (false, Some(sel)) = (own_rule, selector_of(action)) {
        out = stricter(out, as_click(sel, path, node));
    }
    if let Some(to) = drop_selector(action) {
        let (p, n) = match drop {
            Some((p, n)) => (Some(p.as_slice()), Some(n)),
            None => (None, None),
        };
        out = stricter(out, as_click(to, p, n));
    }
    out
}

/// The action as the gate reads it: a drag whose drop target was found
/// carries that element's whole title in place of the selector's title and
/// `title_contains` (its identifier is kept), so the gate judges the drop
/// on what it is ("Trash"), not on how it was found (`title_contains:
/// "Tr"`). A found element with no title leaves the drop with nothing to
/// read, and the gate asks. The caller also judges the action as written
/// (the selector's own text; a selector with no title at all is given the
/// found element's, so an identifier alone does not read as unknown) and
/// keeps the stricter verdict. The source and the target of any other
/// gesture need nothing here: their found element's title reaches the gate
/// as `target_label`, read for every action.
fn titled_drop(
    action: &StepAction,
    drop: Option<&(Vec<usize>, AxNode)>,
    whole: bool,
) -> StepAction {
    let mut action = action.clone();
    if let (StepAction::Drag { to, .. }, Some((_, n))) = (&mut action, drop) {
        if whole {
            to.title = n.title.clone();
            to.title_contains = None;
        } else if to.title.is_none() && to.title_contains.is_none() {
            to.title = n.title.clone();
        }
    }
    action
}

fn gate_input(
    step: &Step,
    action: &StepAction,
    node: Option<&AxNode>,
    context: Option<String>,
) -> GateInput {
    let label = match action {
        // Only when the press activates a known element is its title the
        // effect; otherwise the label stays unknown.
        StepAction::Press(chord) => press_label(chord, node),
        _ => node.and_then(|n| n.title.clone()),
    };
    GateInput {
        action: action.clone(),
        target_label: label,
        // No node (no focus, no snapshot) means unknown: never a guess.
        target_role: node.map(|n| n.role.clone()),
        target_secure: node.map(|n| n.secure),
        // A call that can lose work or cannot be undone carries its own
        // risk, whatever the step declares (`effective_risk`).
        declared_risk: effective_risk(step.risk.as_deref(), action),
        advisory_score: None,
        // The dialog around the target, so "OK" in "Delete everything?"
        // is judged with its question.
        context,
    }
}

/// Roles that hold web content, compared ignoring case and a leading `AX`
/// (the gate's `WEB_AREA_ROLES`).
const WEB_AREA_ROLE: &str = "WebArea";

fn is_web_area(role: &str) -> bool {
    let r = role.trim();
    let r = r.strip_prefix("AX").unwrap_or(r);
    r.eq_ignore_ascii_case(WEB_AREA_ROLE)
}

/// Where the gated target lives, for [`reflex_types::SafetyGate::assess_in`]: read from
/// the same path walk as the dialog text.
///
/// - `in_web_area`: `Some(true)` when the target or any ancestor on its
///   path has a web-area role; `Some(false)` only when the target was found
///   in a tree read whole (not partial, or partial only outside the
///   target's front window, [`crate::scope::read_whole_at`]) and no node
///   on its path is one;
///   `None` otherwise (no tree, no target, or a partial read).
/// - `bundle_id`: the tree's app when it reads as a bundle identifier
///   (reverse-DNS: a dot, no whitespace). The reader names an app it knows
///   by its short name (`textedit`, `notes`): such a name is turned into
///   its bundle identifier by the executor's app control
///   ([`crate::AppControl::bundle_id`]), and stays `None` when that does
///   not know it, or answers something that is not reverse-DNS: a short
///   name alone proves nothing about the app's kind. The tree was read
///   from the app's pinned process, so this is the target's app.
///
/// Anything `None` makes the gate judge the surface as unknown, which
/// clears nothing.
pub(crate) fn gate_context(
    tree: Option<&AxTree>,
    path: Option<&[usize]>,
    apps: Option<&dyn crate::AppControl>,
) -> GateContext {
    let Some(tree) = tree else {
        return GateContext::default();
    };
    let reverse_dns = |s: &str| s.contains('.') && !s.chars().any(char::is_whitespace);
    let app = tree.app.as_str().trim();
    let bundle_id = if reverse_dns(app) {
        Some(app.to_owned())
    } else {
        apps.and_then(|a| a.bundle_id(&tree.app))
            .map(|b| b.trim().to_owned())
            .filter(|b| reverse_dns(b))
    };
    let in_web_area = path.and_then(|path| {
        let mut node = &tree.root;
        let mut web = is_web_area(&node.role);
        for &i in path {
            node = node.children.get(i)?;
            web |= is_web_area(&node.role);
        }
        if web {
            Some(true)
        } else if !crate::scope::read_whole_at(tree, Some(path)) {
            None
        } else {
            Some(false)
        }
    });
    GateContext {
        bundle_id,
        in_web_area,
    }
}

fn describe_target(action: &StepAction) -> String {
    match (action, selector_of(action)) {
        (StepAction::Choose(label), _) => format!("the item titled {label:?}"),
        (StepAction::Call { name, args }, _) if name == crate::system::ELEMENT_SHOW_MENU => {
            crate::system::show_menu_selector(args)
                .map_or_else(|_| "the target".to_owned(), |s| s.to_string())
        }
        (_, Some(sel)) => sel.to_string(),
        _ => "the target".to_owned(),
    }
}

/// Resolves the action on `tree`, applies the refusals that come before the
/// gate, and asks the gate.
///
/// Refused before the gate, with nothing delivered: in a live mode an
/// element-targeting action whose element is not in the tree (or with no
/// tree); text with a control character; in drive mode a keyboard, scroll
/// or pixel action while the target app is not frontmost (or unknown).
fn assess(
    exec: &Executor,
    step: &Step,
    action: &StepAction,
    tree: Option<&AxTree>,
    app: Option<&AppId>,
    front_hint: Option<bool>,
    pid_hint: Option<i32>,
) -> Result<Gated, ExecError> {
    if (matches!(action, StepAction::Click(_)) || action.is_pointer_gesture())
        && !exec.config.allow_click
    {
        return Err(ExecError::ClickDisabled);
    }
    if let Some(problem) = crate::pixel::gesture_problem(action) {
        return Err(ActError::Invalid(problem).into());
    }
    let kind = target_kind(action);
    let path = tree.and_then(|t| landing_path(&t.root, action));
    let node = match (tree, &path) {
        (Some(t), Some(p)) => t.root.at_path(p).cloned(),
        _ => None,
    };
    if is_live(exec) && kind == TargetKind::Element && node.is_none() {
        // In a tree read only in part, a missing element may be unread.
        if tree.is_some_and(|t| t.partial) {
            return Err(ExecError::TargetUnknown(describe_target(action)));
        }
        return Err(ActError::NotFound(describe_target(action)).into());
    }
    // A drag's drop target is found in the same tree, as its start is.
    let drop = tree.and_then(|t| {
        let p = drop_path(&t.root, action)?;
        let n = t.root.at_path(&p)?.clone();
        Some((p, n))
    });
    if let (true, Some(to), None) = (is_live(exec), drop_selector(action), &drop) {
        if tree.is_some_and(|t| t.partial) {
            return Err(ExecError::TargetUnknown(to.to_string()));
        }
        return Err(ActError::NotFound(to.to_string()).into());
    }
    if let Some(problem) = control_char_problem(action, node.as_ref().map(|n| n.role.as_str())) {
        return Err(ActError::Invalid(problem).into());
    }
    let frontmost_matters = posts_to_frontmost(exec, action);
    // From the tree when one was read, else from facts read without one.
    let front = tree.map(|t| t.frontmost).or(front_hint).unwrap_or(false);
    if frontmost_matters && !front {
        let app = app.cloned().unwrap_or_else(|| AppId::from("unknown"));
        return Err(ExecError::NotFrontmost(app));
    }
    if is_live(exec) && needs_window(action) && !has_window(tree) {
        let app = app.cloned().unwrap_or_else(|| AppId::from("unknown"));
        return Err(ExecError::NoWindow(app));
    }
    // `None` when the window could not be read, or was read only in part
    // where the target is: the risk word may sit in the part that was not
    // read. Cuts outside the target's front window (the menu bar, another
    // window) leave its window and any dialog over it whole.
    let context = tree
        .filter(|t| crate::scope::read_whole_at(t, path.as_deref()))
        .and_then(|t| dialog_context(&t.root, path.as_deref()));
    // What the gate reads: a static name holder found by its value carries
    // it as its label, any other node found by its value has none
    // (`resolve::gate_view`); the identity below keeps the node as read.
    let gate_node = match (tree, path.as_deref()) {
        (Some(t), Some(p)) => gate_view(&t.root, p, element_selector(action).as_ref()),
        _ => node.clone(),
    };
    let gate_drop = match (tree, drop.as_ref()) {
        (Some(t), Some((p, n))) => Some((
            p.clone(),
            gate_view(&t.root, p, drop_selector(action)).unwrap_or_else(|| n.clone()),
        )),
        _ => None,
    };
    // A value-matched element left unlabeled above is judged twice: with
    // the selector's title taken out (so the value earns no allowance,
    // "Cancel" is no back-out) and as written (so a risk word in it,
    // "Delete", still asks); the stricter verdict stands.
    let judged = match tree {
        Some(t) => unnamed_for_gate(
            &t.root,
            action,
            path.as_deref(),
            drop.as_ref().map(|(p, _)| p.as_slice()),
        ),
        None => action.clone(),
    };
    let original = action;
    let surface = gate_context(tree, path.as_deref(), exec.apps.as_deref());
    let judge = |action: &StepAction, context: Option<String>| {
        let gated_action = titled_drop(action, gate_drop.as_ref(), true);
        let input = gate_input(step, &gated_action, gate_node.as_ref(), context);
        let mut decision = exec.gate.assess_in(&input, &surface);
        let as_written = titled_drop(action, gate_drop.as_ref(), false);
        if gated_action != as_written {
            // The drop as written is read too: the selector's own text.
            let written = gate_input(step, &as_written, gate_node.as_ref(), input.context.clone());
            decision = stricter(decision, exec.gate.assess_in(&written, &surface));
        }
        if action.is_pointer_gesture() {
            decision = gesture_decision(
                exec,
                step,
                action,
                tree,
                (path.as_deref(), gate_node.as_ref()),
                gate_drop.as_ref(),
                decision,
            );
        }
        (input, decision)
    };
    let (input, mut decision) = judge(&judged, context.clone());
    if judged != *original {
        decision = stricter(decision, judge(original, context).1);
    }
    let identity = Identity {
        frontmost: frontmost_matters.then_some(front),
        path: path.clone().filter(|_| kind != TargetKind::None),
        node: node.as_ref().map(node_identity),
        context: input.context.clone(),
        // From the tree, else the process read without it (a light step).
        pid: match tree {
            Some(t) => t.pid,
            None => pid_hint,
        },
        drop: drop.as_ref().map(|(p, n)| (p.clone(), node_identity(n))),
        judged: tree
            .zip(path.as_deref())
            .and_then(|(t, p)| judged_label(&t.root, p, element_selector(original).as_ref())),
        drop_judged: tree
            .zip(drop.as_ref())
            .and_then(|(t, (p, _))| judged_label(&t.root, p, drop_selector(original))),
    };
    Ok(Gated {
        path,
        node,
        drop,
        view: gate_node,
        drop_view: gate_drop.map(|(_, n)| n),
        input,
        decision,
        identity,
    })
}

/// A short plain sentence for a confirmation.
fn describe(
    action: &StepAction,
    node: Option<&AxNode>,
    redact: bool,
    app: Option<&AppId>,
) -> String {
    let name = |fallback: String| {
        node.and_then(|n| n.title.clone())
            .filter(|t| !t.trim().is_empty())
            .map(|t| format!("\"{t}\""))
            .unwrap_or(fallback)
    };
    let text = |t: &str| {
        if redact {
            REDACTED.to_owned()
        } else {
            format!("\"{t}\"")
        }
    };
    let mut s = match action {
        StepAction::Call { name: call, args } => {
            let args: Vec<String> = args.iter().map(|(k, v)| format!("{k}={v}")).collect();
            format!("Call {call}({})", args.join(", "))
        }
        StepAction::Open(url) => format!("Open {url}"),
        StepAction::Launch(a) => format!("Launch {a}"),
        StepAction::Quit(a) => format!("Quit {a}"),
        StepAction::AxPress(sel) => format!("Press {}", name(format!("[{sel}]"))),
        StepAction::AxFocus(sel) => format!("Focus {}", name(format!("[{sel}]"))),
        StepAction::AxSet { target, value } => {
            format!("Set {} to {}", name(format!("[{target}]")), text(value))
        }
        StepAction::Press(chord) => {
            let key = if redact {
                REDACTED.to_owned()
            } else {
                chord.clone()
            };
            match node.and_then(|n| n.title.clone()) {
                Some(t) => format!("Press {key} in \"{t}\""),
                None => format!("Press {key}"),
            }
        }
        StepAction::Type(t) => format!(
            "Type {} into {}",
            text(t),
            name("the focused field".to_owned())
        ),
        StepAction::Choose(item) => format!("Choose \"{item}\""),
        StepAction::Scroll { direction, amount } => {
            format!("Scroll {direction:?} by {amount} lines").to_lowercase()
        }
        StepAction::Click(sel) => format!("Click {}", name(format!("[{sel}]"))),
        StepAction::PointerClick {
            target,
            button,
            count,
            hold_ms,
        } => {
            let verb = match (button, count, hold_ms) {
                (reflex_types::MouseButton::Right, 1, _) => "Right-click".to_owned(),
                (reflex_types::MouseButton::Middle, 1, _) => "Middle-click".to_owned(),
                (reflex_types::MouseButton::Left, 1, 0) => "Click".to_owned(),
                (_, 1, ms) => format!("Hold for {ms} ms"),
                (reflex_types::MouseButton::Left, 2, _) => "Double-click".to_owned(),
                (reflex_types::MouseButton::Left, 3, _) => "Triple-click".to_owned(),
                (b, n, _) => format!("{b:?}-click {n} times"),
            };
            format!("{verb} {}", name(format!("[{target}]")))
        }
        StepAction::Drag { from, to, .. } => {
            format!("Drag {} to [{to}]", name(format!("[{from}]")))
        }
        StepAction::Stroke { target, .. } => {
            format!("Draw in {}", name(format!("[{target}]")))
        }
    };
    if let Some(app) = app {
        s.push_str(&format!(" in {app}"));
    }
    s
}

/// Equal trees, ignoring the capture time.
fn same_state(before: Option<&AxTree>, fresh: Option<&AxTree>) -> bool {
    match (before, fresh) {
        (Some(a), Some(b)) => {
            let mut b = b.clone();
            b.captured_unix_ms = a.captured_unix_ms;
            *a == b
        }
        _ => false,
    }
}

/// The check timeout of a step without `timeout_ms`: a `launch` or `open`
/// may start its app cold, so it gets [`crate::ExecConfig::launch_check_timeout`];
/// every other step [`crate::ExecConfig::check_timeout`].
fn default_check_timeout(exec: &Executor, action: &StepAction) -> Duration {
    match action {
        StepAction::Launch(_) | StepAction::Open(_) => exec
            .config
            .launch_check_timeout
            .max(exec.config.check_timeout),
        _ => exec.config.check_timeout,
    }
}

/// Waits for `predicate` until `timeout`, treating a source that does not
/// answer yet as unknown rather than as a failed check.
///
/// A cold-started app (an Electron app above all) can be in front before
/// its accessibility server answers: reads fail with "did not answer"
/// (`kAXErrorCannotComplete`), the app may not be registered yet, or it has
/// no window. Such an error ([`heals_by_waiting`]) is a state the app passes
/// through, so the check is tried again until the step's own timeout, and
/// only then fails with the last reason. An error waiting cannot heal
/// (no permission, several unpinned instances) and the stop key end the
/// wait at once.
///
/// A predicate built only from `frontmost` is judged first from facts that
/// need no tree ([`tree_free`]): the launch step passes as soon as the app
/// is proven in front, without waiting for its tree. One built only from
/// `frontmost` and `running`, with a `running`, never reads a tree
/// ([`wait_free`]). Every other predicate passes only through the checker,
/// on a tree, with `running` asked fresh at each read: unknown is never a
/// pass.
fn wait_check(
    exec: &Executor,
    app: &AppId,
    predicate: &Predicate,
    timeout: Duration,
    cancel: &CancelToken,
) -> CheckOutcome {
    // Only the process list (and the front) decide: no tree is read, so
    // an app that has quit (no tree to read) cannot fail the check.
    if free_only(predicate) && mentions_running(predicate) {
        return wait_free(exec, app, predicate, timeout, cancel);
    }
    let start = Instant::now();
    let deadline = start + timeout;
    let stopped = || exec.kill.stop_requested() || cancel.is_cancelled();
    let passed_free = |read: Instant| CheckOutcome::Passed {
        app_response: read.duration_since(start),
        feedback: read.elapsed(),
    };
    let read = Instant::now();
    if tree_free(exec, app, predicate) == Truth::True {
        return passed_free(read);
    }
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let error = match wait_once(exec, app, predicate, left, cancel) {
            CheckOutcome::Error(e) if heals_by_waiting(&e) => e,
            other => return other,
        };
        // Unread until the next try: the front, if that is all the check
        // needs, is still known without the tree.
        let pause_end = (Instant::now() + UNREAD_RETRY).min(deadline);
        loop {
            if stopped() {
                return CheckOutcome::Cancelled;
            }
            let read = Instant::now();
            if tree_free(exec, app, predicate) == Truth::True {
                return passed_free(read);
            }
            let now = Instant::now();
            if now >= pause_end {
                break;
            }
            thread::sleep(exec.config.poll.min(pause_end - now));
        }
        if Instant::now() >= deadline {
            return CheckOutcome::Error(error);
        }
    }
}

/// The pause between two tries of a check whose source did not answer.
const UNREAD_RETRY: Duration = Duration::from_millis(100);

/// True for a source error that can pass by waiting: the app does not
/// answer accessibility yet, is not registered yet, or has no window yet.
/// No permission and several unpinned instances do not pass by waiting.
pub(crate) fn heals_by_waiting(e: &AxError) -> bool {
    match e {
        AxError::NotTrusted | AxError::Ambiguous { .. } => false,
        AxError::AppNotFound(_) | AxError::Platform(_) => true,
        #[allow(unreachable_patterns)]
        _ => false,
    }
}

/// Judges `predicate` for `app` from facts that need no tree, when it is
/// built only from `frontmost` and `running` (with all/any/not); anything
/// else is [`Truth::Unknown`] here and is left to the checker.
///
/// `running(x)` is read from the process list, asked fresh at this call
/// ([`reflex_ax::RunningFacts::ask`]); no answer is unknown. `frontmost`:
/// with a [`reflex_ax::QuickCheck`] the system's front process compared
/// with the app's pinned process; without one, the source's front app name
/// is compared with the app: equal is true, a different name is unknown
/// (the same app may go by its short name or its bundle identifier), never
/// false. As on a tree, `frontmost(x)` is false when `x` is not the app
/// being checked. Unknown stays unknown under negation.
pub(crate) fn tree_free(exec: &Executor, app: &AppId, predicate: &Predicate) -> Truth {
    free_truth_for(exec, Some(app), predicate)
}

/// [`tree_free`] when the app may not be known (then `frontmost` is
/// unknown; `running` still answers).
fn free_truth_for(exec: &Executor, app: Option<&AppId>, predicate: &Predicate) -> Truth {
    if !free_only(predicate) {
        return Truth::Unknown;
    }
    let running = running_facts(exec, app, predicate);
    let front = std::cell::OnceCell::new();
    free_truth(exec, predicate, app, &running, &front)
}

/// Judges `predicate` now: on a fresh full read of `app` when it can be
/// read, else from tree-free facts only. Unknown stays unknown.
pub(crate) fn truth_now(exec: &Executor, app: Option<&AppId>, predicate: &Predicate) -> Truth {
    if let Some(app) = app {
        if let Ok(tree) = exec.source.snapshot(app) {
            return reflex_ax::judge_knowing(
                predicate,
                &tree,
                &running_facts(exec, Some(app), predicate),
            );
        }
    }
    free_truth_for(exec, app, predicate)
}

/// What is known outside the node tree for judging `predicate`, asked fresh
/// now: which apps run and are hidden ([`reflex_ax::RunningFacts::ask`])
/// and, when the app is known, its front window's minimized and full-screen
/// flags ([`reflex_ax::RunningFacts::ask_about`]). A flag the source cannot
/// read stays unknown, so a window predicate never skips a step or a
/// routine on a guess.
fn running_facts(
    exec: &Executor,
    app: Option<&AppId>,
    predicate: &Predicate,
) -> reflex_ax::RunningFacts {
    match app {
        Some(app) => reflex_ax::RunningFacts::ask_about(app, predicate, exec.source.as_ref()),
        None => reflex_ax::RunningFacts::ask(predicate, exec.source.as_ref()),
    }
}

/// True when `predicate` needs nothing but which app is in front and which
/// apps run: no tree.
pub(crate) fn free_only(predicate: &Predicate) -> bool {
    match predicate {
        Predicate::Frontmost(_) | Predicate::Running(_) => true,
        Predicate::Not(p) => free_only(p),
        Predicate::All(ps) | Predicate::Any(ps) => !ps.is_empty() && ps.iter().all(free_only),
        _ => false,
    }
}

/// True when `predicate` names a `running(..)` anywhere.
fn mentions_running(predicate: &Predicate) -> bool {
    match predicate {
        Predicate::Running(_) => true,
        Predicate::Not(p) => mentions_running(p),
        Predicate::All(ps) | Predicate::Any(ps) => ps.iter().any(mentions_running),
        _ => false,
    }
}

fn truth_of(b: bool) -> Truth {
    if b {
        Truth::True
    } else {
        Truth::False
    }
}

/// Three-valued logic over the tree-free leaves.
fn free_truth(
    exec: &Executor,
    predicate: &Predicate,
    app: Option<&AppId>,
    running: &reflex_ax::RunningFacts,
    front: &std::cell::OnceCell<Option<AppId>>,
) -> Truth {
    let same = |a: &AppId, b: &AppId| a.as_str().eq_ignore_ascii_case(b.as_str());
    match predicate {
        Predicate::Running(x) => running.get(x).map_or(Truth::Unknown, truth_of),
        Predicate::Frontmost(x) => {
            let Some(app) = app else {
                return Truth::Unknown;
            };
            if !same(x, app) {
                return Truth::False;
            }
            if let Some(quick) = &exec.quick {
                return match quick.quick_check(app, predicate) {
                    Some(Ok(b)) => truth_of(b),
                    _ => Truth::Unknown,
                };
            }
            match front.get_or_init(|| exec.source.frontmost().ok()) {
                Some(f) if same(f, app) => Truth::True,
                _ => Truth::Unknown,
            }
        }
        Predicate::Not(p) => !free_truth(exec, p, app, running, front),
        Predicate::All(ps) => ps.iter().fold(Truth::True, |acc, p| {
            match (acc, free_truth(exec, p, app, running, front)) {
                (Truth::False, _) | (_, Truth::False) => Truth::False,
                (Truth::Unknown, _) | (_, Truth::Unknown) => Truth::Unknown,
                _ => Truth::True,
            }
        }),
        Predicate::Any(ps) => ps.iter().fold(Truth::False, |acc, p| {
            match (acc, free_truth(exec, p, app, running, front)) {
                (Truth::True, _) | (_, Truth::True) => Truth::True,
                (Truth::Unknown, _) | (_, Truth::Unknown) => Truth::Unknown,
                _ => Truth::False,
            }
        }),
        _ => Truth::Unknown,
    }
}

/// Whether `predicate` is proven on the state as it is now: on `tree` with
/// `running(..)` asked fresh from the process list, or, with no tree, from
/// tree-free facts alone when the predicate needs no tree (an app that has
/// quit has no tree to read).
fn proven_now(
    exec: &Executor,
    app: Option<&AppId>,
    predicate: &Predicate,
    tree: Option<&AxTree>,
) -> bool {
    match tree {
        Some(t) => reflex_ax::proven_knowing(predicate, t, &running_facts(exec, app, predicate)),
        None => free_truth_for(exec, app, predicate) == Truth::True,
    }
}

/// Judges `predicate` without a full tree: from tree-free facts, else
/// from the executor's quick check (`reflex_ax::QuickCheck`: targeted reads
/// that skip the menu bar). `None` when neither can be asked (no quick
/// check, or a predicate it does not support): only a tree answers then.
/// `Some(Unknown)` when the quick check was asked and gave no verdict.
fn quick_truth(exec: &Executor, app: Option<&AppId>, predicate: &Predicate) -> Option<Truth> {
    let free = free_truth_for(exec, app, predicate);
    if free != Truth::Unknown {
        return Some(free);
    }
    let (Some(q), Some(app)) = (&exec.quick, app) else {
        return None;
    };
    match q.quick_check(app, predicate)? {
        Ok(b) => Some(truth_of(b)),
        Err(_) => Some(Truth::Unknown),
    }
}

/// Whether `app` is in front, judged without its tree; `None` unknown.
fn front_hint(exec: &Executor, app: &AppId) -> Option<bool> {
    match tree_free(exec, app, &Predicate::Frontmost(app.clone())) {
        Truth::True => Some(true),
        Truth::False => Some(false),
        Truth::Unknown => None,
    }
}

/// True when the step needs the target's tree to be carried out or gated.
/// Every key press does: the gate must know whether what has focus is a
/// secure field (`cmd+v` into a password field confirms), its role and the
/// enclosing dialog, and no read short of the tree gives the focused
/// element's role and secure state yet. A launch, an open, a quit or a call
/// lands on no element and needs none.
fn needs_tree(action: &StepAction) -> bool {
    !matches!(
        action,
        StepAction::Launch(_) | StepAction::Open(_) | StepAction::Quit(_) | StepAction::Call { .. }
    )
}

/// The process `app` names now, without its tree (`AppControl::pid`):
/// `Some(pid)` (inner `None`: not running), or `None` when it cannot be
/// told, and the tree must be read instead.
fn pid_now(exec: &Executor, app: &AppId) -> Option<Option<i32>> {
    exec.apps.as_ref()?.pid(app)?.ok()
}

/// The menu item a step presses through accessibility, when the step may
/// gate it on a targeted read of the menu bar instead of a full read: a
/// live run (a dry run keeps its shared full read), a routine step (a plan
/// step keeps its full trees for the trace), an executor with a
/// [`reflex_ax::QuickCheck`], and an `ax_press` whose selector has role
/// `MenuItem` and no index. Key presses, typing and every other action
/// keep the full read.
fn menu_press_target<'s>(
    exec: &Executor,
    sc: &StepCtx<'_>,
    action: &'s StepAction,
) -> Option<&'s Selector> {
    if !is_live(exec) || sc.route.is_none() || exec.quick.is_none() {
        return None;
    }
    let StepAction::AxPress(sel) = action else {
        return None;
    };
    let role = sel.role.as_deref()?;
    (bare_role(role).eq_ignore_ascii_case("MenuItem") && sel.index.is_none() && !sel.is_empty())
        .then_some(sel)
}

/// A targeted read of the menu item `action` presses
/// ([`reflex_ax::QuickCheck::target_tree`]: the menu bar only, ~28 ms on
/// Calendar instead of a full walk), kept only when the gate sees in it
/// everything a full read would give it for this step: the item itself
/// (role, title, identifier, secure and enabled state: the node a snapshot
/// holds), the process, and the same dialog context. The context is the
/// same only when the item's chain of ancestors (present in full in the
/// targeted tree) holds no window and no dialog: a full read then also
/// gives "unknown" ([`dialog_context`]). `None` otherwise, and the caller
/// reads the full tree.
fn read_menu_target(exec: &Executor, app: &AppId, action: &StepAction) -> Option<AxTree> {
    let StepAction::AxPress(sel) = action else {
        return None;
    };
    let tree = exec.quick.as_ref()?.target_tree(app, sel)?.ok()?;
    if &tree.app != app {
        return None;
    }
    let path = landing_path(&tree.root, action)?;
    let top = tree.root.children.get(*path.first()?)?;
    let in_menu_bar = bare_role(&top.role) == "MenuBar";
    (in_menu_bar && dialog_context(&tree.root, Some(&path)).is_none()).then_some(tree)
}

/// The tree kept as a step's "after" state: none for a routine step (it
/// is for records only, and a full read costs ~0.75 s on a large app),
/// a fresh read for a plan step (its trace keeps it).
/// True for a press or click whose selector names a menu item by role.
fn presses_menu_item(action: &StepAction) -> bool {
    matches!(action, StepAction::AxPress(_) | StepAction::Click(_))
        && selector_of(action)
            .and_then(|s| s.role.as_deref())
            .is_some_and(|r| bare_role(r).eq_ignore_ascii_case("MenuItem"))
}

/// True for an action that opens a context menu (`element.show_menu`).
fn opens_menu(action: &StepAction) -> bool {
    matches!(action, StepAction::Call { name, .. } if name == crate::system::ELEMENT_SHOW_MENU)
}

/// After a context menu opened: when the tree read after the step holds
/// no open menu (a menu is listed only while it shows, often as the app's
/// own child, which a read cut by its limits may leave out), the app is
/// read again, through the deeper reader when there is one, and that read
/// becomes the tree after the step when it holds the menu. Notes say which.
fn menu_after(exec: &Executor, app: &AppId, d: &mut Draft<'_>) {
    if d.after.as_ref().is_some_and(|t| has_open_menu(&t.root)) {
        return;
    }
    let t = Instant::now();
    let source = exec.deep.as_ref().unwrap_or(&exec.source);
    match source.snapshot(app) {
        Ok(tree) if has_open_menu(&tree.root) => {
            d.notes
                .push("the open context menu was read again after the step".to_owned());
            d.after = Some(tree);
        }
        _ => d
            .notes
            .push("no open context menu in the tree read after the step".to_owned()),
    }
    d.extra_observation += t.elapsed();
}

fn after_tree(exec: &Executor, app: &AppId, sc: &StepCtx<'_>) -> Option<AxTree> {
    if sc.route.is_some() {
        return None;
    }
    exec.source.snapshot(app).ok()
}

/// Polls a predicate that needs no tree and names a process (`running`):
/// the process list is asked fresh at every read until it is proven, the
/// timeout passes ([`CheckOutcome::TimedOut`], also when the source never
/// answered: unknown is never a pass) or a stop.
fn wait_free(
    exec: &Executor,
    app: &AppId,
    predicate: &Predicate,
    timeout: Duration,
    cancel: &CancelToken,
) -> CheckOutcome {
    let start = Instant::now();
    let deadline = start + timeout;
    loop {
        if exec.kill.stop_requested() || cancel.is_cancelled() {
            return CheckOutcome::Cancelled;
        }
        let read = Instant::now();
        if tree_free(exec, app, predicate) == Truth::True {
            return CheckOutcome::Passed {
                app_response: read.duration_since(start),
                feedback: read.elapsed(),
            };
        }
        let now = Instant::now();
        if now >= deadline {
            return CheckOutcome::TimedOut;
        }
        thread::sleep(exec.config.poll.min(deadline - now));
    }
}

/// Waits on the checker once, with a token that also fires on the stop key.
fn wait_once(
    exec: &Executor,
    app: &AppId,
    predicate: &Predicate,
    timeout: Duration,
    cancel: &CancelToken,
) -> CheckOutcome {
    let inner = CancelToken::new();
    let done = Arc::new(AtomicBool::new(false));
    let watcher = {
        let (kill, outer, inner, done) = (
            Arc::clone(&exec.kill),
            cancel.clone(),
            inner.clone(),
            Arc::clone(&done),
        );
        let poll = exec.config.poll;
        thread::spawn(move || {
            while !done.load(Ordering::SeqCst) {
                if kill.stop_requested() || outer.is_cancelled() {
                    inner.cancel();
                    return;
                }
                thread::park_timeout(poll);
            }
        })
    };
    let outcome = exec.checker.wait_for(app, predicate, timeout, &inner);
    done.store(true, Ordering::SeqCst);
    // Not joined: the watcher ends on its own at the unpark, and joining
    // would add its wake-up time to every step.
    watcher.thread().unpark();
    outcome
}

fn micros(d: Duration) -> u64 {
    u64::try_from(d.as_micros()).unwrap_or(u64::MAX)
}

/// The outcome of one step while it is being built.
struct Draft<'a> {
    sc: &'a StepCtx<'a>,
    started: Instant,
    ts_unix_ms: u64,
    action: StepAction,
    /// The action as written in the routine, before slots are filled.
    written: StepAction,
    /// The postcondition as written, before slots are filled.
    written_expect: Option<String>,
    redact: bool,
    gate: Option<GateDecision>,
    confirmation: Option<ConfirmationRecord>,
    clocks: Clocks,
    check: Option<CheckRecord>,
    /// The predicate behind `check`: its recorded text is written again in
    /// [`Draft::finish`], once the tree after delivery is known.
    checked: Option<Predicate>,
    retries: u32,
    deliveries: u32,
    before: Option<AxTree>,
    after: Option<AxTree>,
    passed_late: bool,
    unreadable: bool,
    unverified: bool,
    /// The tree the step was gated on came from the deeper reader.
    deep_read: bool,
    /// The step reads no tree: its action and its gate need none (see
    /// [`needs_tree`]); the front is judged without one.
    light: bool,
    /// The step is a menu item press gated on a targeted read of the menu
    /// bar ([`read_menu_target`]), not on a full read: `before` may be
    /// that partial tree. Its texts vouch for no identifier, so records
    /// and confirmations fail closed as for a step that read no tree.
    targeted: bool,
    /// This step's key delivery is the first since the engine brought the
    /// app forward in this run.
    first_after_activation: bool,
    check_timeout: Option<Duration>,
    user_pause: Duration,
    confirm_wait: Duration,
    /// Snapshots taken after the gate to re-check the target. Reported in
    /// `observation_us`, kept out of `dispatch_us`.
    extra_observation: Duration,
    pace: Duration,
    notes: Vec<String>,
    mode: ExecMode,
    unresolved: bool,
    regates: u32,
    /// Texts that may hold what the step writes, hidden from every printed
    /// predicate and error when `redact` is set.
    secrets: Vec<String>,
    /// When the first delivery returned.
    delivered_unix_ms: Option<u64>,
    /// True when the step's text uses a secure slot: treated like writing
    /// into a secure field wherever it lands.
    uses_secure_slot: bool,
    /// The action as shown and recorded when it uses a secure slot: the
    /// template rendered with every secure value masked.
    masked: Option<StepAction>,
    /// The non-secret slot values of a risky step, for its confirmation.
    slot_note: Option<String>,
    /// The step was delivered by a pixel click: never sent again (D51).
    pixel: bool,
}

impl<'a> Draft<'a> {
    fn new(exec: &Executor, step: &Step, sc: &'a StepCtx<'a>) -> Self {
        let up = sc.upstream;
        Draft {
            sc,
            started: Instant::now(),
            ts_unix_ms: reflex_types::now_unix_ms(),
            action: step.action.clone(),
            written_expect: step.expect.clone(),
            written: step.action.clone(),
            // Until the target is known its secure state is unknown.
            redact: step.action.reveals_text(),
            gate: None,
            confirmation: None,
            clocks: Clocks {
                connection_us: up.connection_us,
                observation_us: up.observation_us,
                transport_us: up.transport_us,
                inference_us: up.inference_us,
                ..Clocks::default()
            },
            check: None,
            checked: None,
            retries: 0,
            deliveries: 0,
            before: None,
            after: None,
            passed_late: false,
            unreadable: false,
            unverified: false,
            deep_read: false,
            light: false,
            targeted: false,
            first_after_activation: false,
            check_timeout: None,
            user_pause: Duration::ZERO,
            confirm_wait: Duration::ZERO,
            extra_observation: Duration::ZERO,
            pace: Duration::ZERO,
            notes: Vec::new(),
            mode: exec.mode,
            unresolved: false,
            regates: 0,
            secrets: Vec::new(),
            delivered_unix_ms: None,
            uses_secure_slot: false,
            masked: None,
            slot_note: None,
            pixel: false,
        }
    }

    /// Takes a gate decision: the decision itself and whether what the
    /// action reveals must be redacted (secure or unknown target).
    fn take_gate(&mut self, gated: &Gated) {
        self.gate = Some(gated.decision.clone());
        self.redact = self.uses_secure_slot
            || (self.action.reveals_text() && gated.input.target_secure != Some(false));
    }

    /// Time since the engine took the step, without waits for the user and
    /// without the re-observation reported in `observation_us`.
    fn dispatch(&self) -> u64 {
        micros(
            self.started
                .elapsed()
                .saturating_sub(self.user_pause)
                .saturating_sub(self.confirm_wait)
                .saturating_sub(self.extra_observation),
        )
    }

    /// A predicate as recorded. When the step may have written into a secure
    /// or unknown target, every element-value operand is hidden at the typed
    /// level ([`Predicate::redacted`]), so no escaped form of the text is
    /// printed.
    ///
    /// A selector identifier that may not be recorded (see
    /// [`reflex_ax::hide_unsafe_identifiers`], against the texts of the
    /// tree observed before delivery) is replaced by the marker.
    fn predicate_text(&self, p: &Predicate) -> String {
        let p = if self.redact {
            self.hidden(p)
        } else {
            p.clone()
        };
        map_predicate_selectors(&p, &self.record_hider()).to_string()
    }

    /// How a selector is recorded. With a tree read for this step (before
    /// delivery, else after; else, in a dry run, the run's), an identifier
    /// is hidden when [`reflex_ax::hide_unsafe_identifier`] says so against
    /// that tree's texts. A title is hidden when it finds its element only
    /// through the element's value in the tree before or after delivery,
    /// or finds it in neither, or no tree was read
    /// (`resolve::hide_value_title`). With no tree (a step that read none),
    /// it fails closed: an identifier is kept only when it is a literal of
    /// the step as written (no slot in it), and safe by its form; any other
    /// is hidden, as it may be slot or screen text.
    fn record_hider(&self) -> Box<dyn Fn(&Selector) -> Selector + '_> {
        // A targeted read holds the menu bar only: its texts vouch for no
        // identifier, so it counts as no tree here.
        let before = self.before.clone().filter(|_| !self.targeted);
        let after = self.after.clone();
        let run = || self.sc.run.read_before_input(self.sc.app);
        // Every tree read for the step: a title is kept only when it finds
        // its element by its title in one of them and by its value in none.
        let trees: Vec<AxTree> = match (before, after) {
            (None, None) => run().into_iter().collect(),
            (b, a) => b.into_iter().chain(a).collect(),
        };
        let values = move |sel: &Selector| {
            let roots: Vec<&AxNode> = trees.iter().map(|t| &t.root).collect();
            crate::resolve::hide_value_title(sel, &roots)
        };
        let tree = self
            .before
            .clone()
            .filter(|_| !self.targeted)
            .or_else(|| self.after.clone())
            .or_else(run);
        if let Some(tree) = tree {
            let shown = reflex_ax::ShownTexts::of(&tree);
            // A title that names its element only through the element's
            // value is the user's content (a file name): never recorded.
            return Box::new(move |sel| reflex_ax::hide_unsafe_identifier(&values(sel), &shown));
        }
        let found = std::cell::RefCell::new(Vec::<String>::new());
        let keep = |sel: &Selector| {
            if let Some(id) = sel.identifier.as_ref().filter(|i| !i.contains('{')) {
                found.borrow_mut().push(id.clone());
            }
            sel.clone()
        };
        let _ = map_selectors(&self.written, &keep);
        if let Some(p) = self
            .written_expect
            .as_deref()
            .and_then(|e| e.parse::<Predicate>().ok())
        {
            let _ = map_predicate_selectors(&p, &keep);
        }
        let literals = found.into_inner();
        let none = reflex_ax::ShownTexts::none();
        Box::new(move |sel| {
            // No tree: no title can be shown to be one (`values` hides it).
            let mut out = reflex_ax::hide_unsafe_identifier(&values(sel), &none);
            if out
                .identifier
                .as_ref()
                .is_some_and(|id| !literals.contains(id))
            {
                out.identifier = Some(reflex_ax::HIDDEN_IDENTIFIER.to_owned());
            }
            out
        })
    }

    /// Why the postcondition does not hold in `tree`. When the step may have
    /// written into a secure or unknown target, the values on screen are not
    /// described (one of them may hold the text), only the redacted
    /// predicate.
    fn explain(&self, p: &Predicate, tree: Result<&AxTree, String>) -> String {
        match tree {
            Ok(_) if self.redact => format!(
                "expected {}; values on screen are not shown after writing into a secure or \
                 unknown target",
                self.hidden(p)
            ),
            Ok(tree) => reflex_ax::explain(p, tree),
            Err(e) => format!(
                "expected {}; the tree could not be read{e}",
                self.predicate_text(p)
            ),
        }
    }

    /// `p` with every value operand hidden, and every other text that
    /// holds one of the step's secrets.
    fn hidden(&self, p: &Predicate) -> Predicate {
        let secrets: Vec<&str> = self.secrets.iter().map(String::as_str).collect();
        p.redacted_of(&secrets)
    }

    /// Second layer for error text: replaces every secret in `s`, as
    /// written and as `Debug` would escape it, when the target is secure or
    /// unknown. Printed predicates are redacted at the typed level first
    /// ([`Draft::predicate_text`]).
    fn scrub(&self, s: String) -> String {
        if !self.redact {
            return s;
        }
        self.secrets.iter().fold(s, |s, secret| {
            let quoted = format!("{secret:?}");
            let escaped = &quoted[1..quoted.len() - 1];
            s.replace(secret.as_str(), REDACTED)
                .replace(escaped, REDACTED)
        })
    }

    fn finish(mut self, status: StepStatus) -> StepOutcome {
        let ok = matches!(
            status,
            StepStatus::Done | StepStatus::DryRun | StepStatus::Skipped
        );
        let skipped = status == StepStatus::Skipped;
        // The record keeps the kind only: explanations and error messages
        // may quote text read from the screen. The full text stays in the
        // `StepOutcome` for the caller.
        let error = match &status {
            StepStatus::Done | StepStatus::DryRun | StepStatus::Skipped => None,
            StepStatus::Failed(e) => Some(format!("failed: {}", e.kind())),
            other => Some(other.kind().to_owned()),
        };
        let redacted = self.redact && (self.action.reveals_text() || self.uses_secure_slot);
        let shown = self.masked.clone().unwrap_or_else(|| self.action.clone());
        let action = if self.redact && shown.reveals_text() {
            shown.redacted()
        } else {
            shown
        };
        let action = map_selectors(&action, &self.record_hider());
        // The check's predicate as recorded, against every tree now read.
        let checked = self.checked.as_ref().map(|p| self.predicate_text(p));
        if let (Some(check), Some(text)) = (self.check.as_mut(), checked) {
            check.predicate = text;
        }
        // A targeted read is partial by design; it is noted as such below.
        let partial = (!self.targeted && self.before.as_ref().is_some_and(|t| t.partial))
            || self.after.as_ref().is_some_and(|t| t.partial);
        if self.targeted {
            self.notes.push(
                "the menu item was read from the menu bar alone (targeted read): no full \
                 window read for the gate"
                    .to_owned(),
            );
        }
        if partial {
            self.notes.push(
                "partial: a tree read for this step was incomplete (a node, depth or time \
                 limit, or an unreadable subtree)"
                    .to_owned(),
            );
        }
        if !self.extra_observation.is_zero() {
            let up = self.clocks.observation_us.unwrap_or(0);
            self.clocks.observation_us = Some(up.saturating_add(micros(self.extra_observation)));
        }
        let record = ActionRecord {
            request_id: self.sc.ctx.request_id.clone(),
            kind: ActionKind::Run,
            ts_unix_ms: self.ts_unix_ms,
            request: self.sc.ctx.request.clone(),
            tier: self.sc.ctx.tier,
            routine: self.sc.routine.clone(),
            step_index: self.sc.index,
            action,
            rung: self.sc.rung,
            mode: self.mode,
            clocks: self.clocks,
            check: self.check,
            gate: self.gate,
            confirmation: self.confirmation,
            retries: self.retries,
            usage: Default::default(),
            local_model_calls: 0,
            ok,
            error,
            skipped,
        };
        let unverified = self.unverified && matches!(status, StepStatus::CheckFailed { .. });
        StepOutcome {
            status,
            record,
            before: self.before,
            after: self.after,
            deliveries: self.deliveries,
            passed_late: self.passed_late,
            unreadable: self.unreadable,
            unverified,
            check_timeout: self.check_timeout,
            user_pause: self.user_pause,
            confirm_wait: self.confirm_wait,
            pace: self.pace,
            notes: self.notes,
            redacted,
            unresolved: self.unresolved,
            regates: self.regates,
            delivered_unix_ms: self.delivered_unix_ms,
        }
    }
}

/// The names of the slots any template of `action` uses; `None` when a
/// template does not parse (then every slot counts as used).
fn slots_in(action: &StepAction) -> Option<Vec<String>> {
    let mut names = Vec::new();
    for t in action.templates() {
        names.extend(reflex_types::placeholders(t).ok()?);
    }
    Some(names)
}

/// Fills what the draft needs from the slots: the secrets to hide, whether
/// a secure slot is used (and the action with it masked), and for a risky
/// step the non-secret slot values to show in its confirmation.
fn take_slots(
    d: &mut Draft<'_>,
    step: &Step,
    rendered: &StepAction,
    slots: &SlotValues,
    sc: &StepCtx<'_>,
) {
    let secure_slots = sc.secure_slots;
    d.secrets = secrets_of(&step.action, rendered, slots);
    let used = slots_in(&step.action);
    let is_used = |name: &String| used.as_ref().is_none_or(|u| u.contains(name));
    let secure_used: Vec<&String> = secure_slots
        .iter()
        .filter(|n| slots.contains_key(*n) && is_used(n))
        .collect();
    if !secure_used.is_empty() {
        d.uses_secure_slot = true;
        d.redact = true;
        for name in &secure_used {
            if let Some(v) = slots.get(*name) {
                d.secrets.push(v.display().to_owned());
            }
        }
        let mut masked = slots.clone();
        for name in &secure_used {
            masked.insert((*name).clone(), SlotValue::Text(REDACTED.to_owned()));
        }
        d.masked = Some(
            step.action
                .render(&masked)
                .unwrap_or_else(|_| step.action.clone()),
        );
    }
    if step.risk.is_some() {
        let shown: Vec<String> = slots
            .iter()
            .filter(|(n, v)| {
                sc.target_slots.contains(n)
                    && !secure_slots.contains(n)
                    && !d.secrets.iter().any(|s| s == v.display())
            })
            .map(|(n, v)| format!("{n}: \"{}\"", v.display()))
            .collect();
        if !shown.is_empty() {
            d.slot_note = Some(shown.join(", "));
        }
    }
}

/// Shows a confirmation for `gated` and records it. Returns the answer.
/// `tree` is the state the gate judged: a selector identifier it shows the
/// user only if [`reflex_ax::hide_unsafe_identifier`] allows it.
/// Start of the note [`newline_inputs`] writes.
pub const GATE_INPUTS_NOTE: &str = "gate inputs for return:";

/// For a `return` the gate asks about, the facts the gate's newline rule
/// reads, as field values with no text of the screen: the bundle id known
/// or not, `in_web_area`, the focused element's role (its role only),
/// whether it is known not secure, whether the window around it was read
/// (`context`), whether it has a label and whether a risk is declared. So
/// a run that was asked can say which condition did not hold. `None` for
/// any other step.
fn newline_inputs(exec: &Executor, gated: &Gated, tree: Option<&AxTree>) -> Option<String> {
    let StepAction::Press(chord) = &gated.input.action else {
        return None;
    };
    let k = chord.parse::<reflex_types::KeyChord>().ok()?;
    if k.key != "return" && k.key != "enter" {
        return None;
    }
    let surface = gate_context(tree, gated.path.as_deref(), exec.apps.as_deref());
    let opt = |b: Option<bool>| match b {
        Some(true) => "yes",
        Some(false) => "no",
        None => "unknown",
    };
    let input = &gated.input;
    Some(format!(
        "{GATE_INPUTS_NOTE} bundle_id {}, in_web_area {}, role {}, secure {}, context {}, \
         label {}, declared_risk {}, focused element {}, tree {}",
        if surface.bundle_id.is_some() {
            "known"
        } else {
            "unknown"
        },
        opt(surface.in_web_area),
        input
            .target_role
            .as_deref()
            .map(|r| bare_role(r)
                .chars()
                .filter(char::is_ascii_alphanumeric)
                .collect())
            .unwrap_or_else(|| "unknown".to_owned()),
        opt(input.target_secure),
        match input.context.as_deref() {
            Some(c) if c.trim().is_empty() => "no dialog",
            Some(_) => "in a dialog",
            None => "not read",
        },
        if input.target_label.is_some() {
            "present"
        } else {
            "none"
        },
        if input.declared_risk.is_some() {
            "yes"
        } else {
            "no"
        },
        if gated.path.is_some() {
            "found"
        } else {
            "not found"
        },
        match tree {
            None => "not read",
            Some(t) if !t.partial => "whole",
            Some(t) if crate::scope::read_whole_at(t, gated.path.as_deref()) => {
                "partial, front window whole"
            }
            Some(_) => "partial where it matters",
        },
    ))
}

fn ask(
    exec: &Executor,
    d: &mut Draft<'_>,
    gated: &Gated,
    app: Option<&AppId>,
    tree: Option<&AxTree>,
) -> bool {
    if let Some(note) = newline_inputs(exec, gated, tree) {
        d.notes.push(note);
    }
    if let Some(prior) =
        d.sc.ctx
            .confirmed
            .as_ref()
            .filter(|p| covers(p, d.sc.index, gated))
    {
        d.notes.push(format!(
            "confirmed beforehand by the caller: {}",
            d.scrub(prior.description.clone())
        ));
        d.confirmation = Some(ConfirmationRecord {
            approved: true,
            answered_after_ms: Some(0),
        });
        return true;
    }
    // Against the tree the gate judged; with none, fail closed as records do.
    let action = d.masked.as_ref().unwrap_or(&d.action);
    let shown = match tree.filter(|_| !d.targeted) {
        Some(t) => action_for_record(action, &reflex_ax::ShownTexts::of(t)),
        None => map_selectors(action, &d.record_hider()),
    };
    let mut text = describe(&shown, gated.node.as_ref(), d.redact, app);
    if let Some(note) = &d.slot_note {
        text.push_str(&format!(" ({note})"));
    }
    let asked = Instant::now();
    // A routine step is named by where it is written and what it says
    // before slots are filled, so a confirmer that remembers answers keys
    // them on the step, never on a count of calls or on a slot value.
    let approved = match d.sc.route {
        Some(route) => exec.confirmer.confirm_at(
            &text,
            &gated.decision,
            &ConfirmAt {
                route,
                step: d.sc.index,
                action: format!("{:?}", d.written),
            },
        ),
        None => exec.confirmer.confirm(&text, &gated.decision),
    };
    let waited = asked.elapsed();
    d.confirm_wait += waited;
    let ms = u64::try_from(waited.as_millis()).unwrap_or(u64::MAX);
    // A no that came at or after the countdown is the countdown running out.
    let timed_out =
        !approved && gated.decision.countdown_ms > 0 && ms >= gated.decision.countdown_ms;
    d.confirmation = Some(ConfirmationRecord {
        approved,
        answered_after_ms: (!timed_out).then_some(ms),
    });
    approved
}

/// Whether the caller's prior confirmation stands in for the gate's
/// confirmation of step `index` (see [`crate::PriorConfirmation`]): same
/// step, no declared risk, and the gated node is the confirmed target.
fn covers(prior: &crate::PriorConfirmation, index: usize, gated: &Gated) -> bool {
    prior.step == index
        && !prior.target.is_empty()
        && gated.input.declared_risk.is_none()
        && gated.node.as_ref().is_some_and(|n| prior.target.matches(n))
}

/// The last stop check and user-activity wait before input leaves.
fn before_delivery(exec: &Executor, cancel: &CancelToken, d: &mut Draft<'_>) -> Option<StepStatus> {
    if stop_requested(exec, cancel) {
        return Some(StepStatus::Stopped);
    }
    match wait_user_idle(exec, cancel) {
        Some(p) => {
            d.user_pause += p;
            None
        }
        None => Some(StepStatus::Stopped),
    }
}

/// True for keys: in drive mode they reach whichever app has the keyboard,
/// so they leave only while the target is proven in front.
fn sends_keys(exec: &Executor, action: &StepAction) -> bool {
    exec.mode == ExecMode::Drive && matches!(action, StepAction::Press(_) | StepAction::Type(_))
}

/// Whether `app` is the app in front now, read at this moment: with the
/// [`reflex_ax::QuickCheck`] the system's front process against the app's
/// pinned one; without it the source's front app name, then a fresh tree's
/// `frontmost` (the system's front process at capture). Anything not
/// proven, unread included, is "not in front".
fn front_now(exec: &Executor, app: &AppId) -> bool {
    let p = Predicate::Frontmost(app.clone());
    if exec.quick.is_some() {
        return tree_free(exec, app, &p) == Truth::True;
    }
    tree_free(exec, app, &p) == Truth::True || exec.source.snapshot(app).is_ok_and(|t| t.frontmost)
}

/// Right before keys leave (every delivery and every retry): the target
/// must be in front at this moment, whatever an earlier step or check
/// proved. If not, the existing activation is tried once (bounded by the
/// app control's own timeout) and the front read again; still not in
/// front, or unreadable, nothing is posted.
///
/// `Ok(true)` when it activated the app: what has focus may now differ
/// from what the gate judged, so the caller checks for a stop again and
/// re-observes before anything leaves.
fn keys_go_to_target(exec: &Executor, app: &AppId, d: &mut Draft<'_>) -> Result<bool, ExecError> {
    if front_now(exec, app) {
        return Ok(false);
    }
    let Some(apps) = exec.apps.as_ref() else {
        d.notes
            .push("the target was not in front right before the keys: nothing sent".to_owned());
        return Err(ExecError::WrongAppInFront(app.clone()));
    };
    let activated = apps.activate(app);
    if activated.is_ok() && front_now(exec, app) {
        d.notes.push(
            "the target was not in front right before the keys: activated it once more".to_owned(),
        );
        return Ok(true);
    }
    d.notes.push(match activated {
        Ok(()) => "the target was not in front right before the keys, nor after one \
                   activation: nothing sent"
            .to_owned(),
        Err(e) => format!(
            "the target was not in front right before the keys and could not be activated \
             ({}): nothing sent",
            ExecError::from(e).kind()
        ),
    });
    Err(ExecError::WrongAppInFront(app.clone()))
}

/// Longest wait for an app the engine brought forward to take input.
const READY_CAP: Duration = Duration::from_millis(1000);
/// Interval between two readiness reads.
const READY_POLL: Duration = Duration::from_millis(25);

/// True for the actions after which the engine has brought the app
/// forward itself: a launch or a URL open outside background mode.
fn brings_forward(exec: &Executor, action: &StepAction) -> bool {
    exec.mode == ExecMode::Drive && matches!(action, StepAction::Launch(_) | StepAction::Open(_))
}

/// True for key input (`press`, `type`).
fn is_keys(action: &StepAction) -> bool {
    matches!(action, StepAction::Press(_) | StepAction::Type(_))
}

/// Input in drive mode that an app just brought forward may drop before
/// it is ready: keys, and accessibility presses (a button, a menu item).
fn needs_ready(exec: &Executor, action: &StepAction) -> bool {
    exec.mode == ExecMode::Drive && (is_keys(action) || is_press(action))
}

/// An accessibility press: a button or a menu item.
fn is_press(action: &StepAction) -> bool {
    matches!(action, StepAction::AxPress(_) | StepAction::Choose(_))
}

/// Whether `app` has a main or key window to receive input: the app
/// control's `AXMainWindow` read when it can tell, else a fresh tree with
/// a focused window (its title) or a window listed.
fn window_ready(exec: &Executor, app: &AppId) -> bool {
    if let Some(apps) = &exec.apps {
        if let Ok(Some(b)) = apps.has_main_window(app) {
            return b;
        }
    }
    exec.source
        .snapshot(app)
        .is_ok_and(|t| t.window_title.is_some() || has_window(Some(&t)))
}

/// After the engine brought the app forward, waits until it can take
/// input: in front by the system's view and with a main or key window,
/// polled every [`READY_POLL`] up to [`READY_CAP`], then goes on as
/// before (the front proofs at delivery still apply). An app activated
/// right before a key may drop it while its window is not key yet. Time
/// goes to the observation clock.
fn wait_ready(exec: &Executor, app: &AppId, cancel: &CancelToken, d: &mut Draft<'_>) {
    let start = Instant::now();
    loop {
        if front_now(exec, app) && window_ready(exec, app) {
            if start.elapsed() >= READY_POLL {
                d.notes.push(
                    "waited for the app to take input after it was brought forward".to_owned(),
                );
            }
            break;
        }
        if stop_requested(exec, cancel) {
            break;
        }
        if start.elapsed() >= READY_CAP {
            d.notes.push(format!(
                "the app was not seen ready for input within {} ms after it was brought \
                 forward: went on",
                READY_CAP.as_millis()
            ));
            break;
        }
        thread::sleep(READY_POLL);
    }
    d.extra_observation += start.elapsed();
}

/// Polls a fresh tree until the element the press lands on is enabled,
/// every [`READY_POLL`] up to [`READY_CAP`], then goes on (the press is
/// then judged and sent as before). Time goes to the observation clock.
/// A menu item gated on a targeted read is polled with targeted reads.
fn wait_enabled(exec: &Executor, app: &AppId, cancel: &CancelToken, d: &mut Draft<'_>) -> bool {
    let start = Instant::now();
    let seen = loop {
        // A menu item gated on a targeted read is read the same way; a
        // targeted read that does not answer falls back to a full one.
        let read = d
            .targeted
            .then(|| read_menu_target(exec, app, &d.action))
            .flatten()
            .or_else(|| exec.source.snapshot(app).ok());
        let enabled = read.and_then(|t| {
            landing_path(&t.root, &d.action).and_then(|p| t.root.at_path(&p).map(|n| n.enabled))
        });
        if enabled == Some(true) {
            d.notes.push(format!(
                "waited {} ms for the target to be enabled",
                start.elapsed().as_millis()
            ));
            break true;
        }
        // A stop is answered by the delivery loop's own stop check.
        if stop_requested(exec, cancel) {
            break true;
        }
        if start.elapsed() >= READY_CAP {
            break false;
        }
        thread::sleep(READY_POLL);
    };
    d.extra_observation += start.elapsed();
    seen
}

/// True for keys that need a window to receive them: `type`, and a key
/// press without `cmd` or `ctrl` (with one it is a shortcut, which the
/// app's menus answer without a window).
fn needs_window(action: &StepAction) -> bool {
    match action {
        StepAction::Type(_) => true,
        StepAction::Press(chord) => chord
            .parse::<reflex_types::KeyChord>()
            .is_ok_and(|c| !(c.mods.cmd || c.mods.ctrl)),
        _ => false,
    }
}

/// True when the tree shows a window to receive keys. A window on another
/// Space, or minimised, is not listed. An unread tree shows none.
fn has_window(tree: Option<&AxTree>) -> bool {
    tree.is_some_and(|t| {
        t.root
            .children
            .iter()
            .any(|n| matches!(n.role.as_str(), "Window" | "Sheet"))
    })
}

/// Reads the target again and assesses it. Time goes to the observation
/// clock.
fn reobserve(
    exec: &Executor,
    step: &Step,
    app: &AppId,
    d: &mut Draft<'_>,
) -> (Option<AxTree>, Result<Gated, ExecError>) {
    let t = Instant::now();
    if d.light {
        let hint = front_hint(exec, app);
        // A process that can no longer be told is no process: the identity
        // then differs from the one gated, and nothing is sent.
        let pid = pid_now(exec, app).flatten();
        d.extra_observation += t.elapsed();
        return (
            None,
            assess(exec, step, &d.action, None, Some(app), hint, pid),
        );
    }
    // A menu item gated on a targeted read is read again the same way (the
    // same facts for the gate); one that does not answer is read in full.
    let fresh = d
        .targeted
        .then(|| read_menu_target(exec, app, &d.action))
        .flatten()
        .or_else(|| match (d.deep_read, exec.deep.as_ref()) {
            // Read the way the gated tree was.
            (true, Some(deep)) => deep.snapshot(app).ok(),
            _ => exec.source.snapshot(app).ok(),
        });
    d.extra_observation += t.elapsed();
    let gated = assess(exec, step, &d.action, fresh.as_ref(), Some(app), None, None);
    (fresh, gated)
}

/// `steps` with the risk of their calls (`system::call_risk`) declared on
/// every step that declares none: such a step is gated with that risk (the
/// gate always asks), never skipped as already done, never retried, and no
/// step before it in its route is skipped. The routine itself is not
/// changed.
fn with_call_risk(mut steps: Vec<Step>) -> Vec<Step> {
    for s in &mut steps {
        s.risk = effective_risk(s.risk.as_deref(), &s.action);
    }
    steps
}

/// The risk a step is judged with. A call's built-in risk is a floor: a
/// routine or plan step can add a risk label but never replace or blank
/// the one the call carries. A blank label counts as none.
fn effective_risk(declared: Option<&str>, action: &StepAction) -> Option<String> {
    crate::system::action_risk(action)
        .or_else(|| declared.map(str::trim).filter(|r| !r.is_empty()))
        .map(str::to_owned)
}

/// Runs one step through the whole engine. Does not record: the caller
/// decides whether the step counts (a route found not to exist does not).
fn execute(
    exec: &Executor,
    step: &Step,
    slots: &SlotValues,
    sc: &StepCtx<'_>,
    cancel: &CancelToken,
) -> StepOutcome {
    // A launch step wants the app: no earlier quit or unused preparation
    // may undo it.
    if is_live(exec) {
        if let Ok(StepAction::Launch(app)) = step.action.render(slots) {
            exec.life.wanted(&exec.app_key(&AppId::from(app)));
        }
    }
    let mut outcome = execute_step(exec, step, slots, sc, cancel);
    settle_quit(exec, step, slots, sc, cancel, &mut outcome);
    outcome
}

/// After a quit step that passed or was skipped ([`after_quit`]). When the
/// app is back and this run sent no gated quit, the step runs again
/// through the whole engine (gate, confirmation, check), once.
fn settle_quit(
    exec: &Executor,
    step: &Step,
    slots: &SlotValues,
    sc: &StepCtx<'_>,
    cancel: &CancelToken,
    outcome: &mut StepOutcome,
) {
    let StepAction::Quit(app) = outcome.record.action.clone() else {
        return;
    };
    if !is_live(exec) || !matches!(outcome.status, StepStatus::Done | StepStatus::Skipped) {
        return;
    }
    let app = AppId::from(app.as_str());
    if after_quit(exec, &app, sc, cancel, outcome) == Settled::Back {
        outcome.notes.push(format!(
            "{app} is running although the quit was skipped: the quit runs, gated"
        ));
        let notes = std::mem::take(&mut outcome.notes);
        let mut again = execute_step(exec, step, slots, sc, cancel);
        again.notes.splice(0..0, notes);
        if again.deliveries > 0 && again.status == StepStatus::Done {
            after_quit(exec, &app, sc, cancel, &mut again);
        }
        *outcome = again;
    }
}

/// The longest wait after a quit to see the app stay gone.
pub(crate) const QUIT_SETTLE_CAP: Duration = Duration::from_millis(1000);

/// How a quit settled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Settled {
    /// Gone, or handled here (the outcome says how).
    Done,
    /// Running, and this run sent no gated quit: the caller runs the quit
    /// step through the engine.
    Back,
}

/// After a quit step passed or was skipped: every launch of the app Reflex
/// itself has in flight is neutralized (quit when it lands, by the
/// watcher, [`crate::prepare::UNDO_WINDOW`]), and the app must stay gone
/// for a settle (the check timeout, at most [`QUIT_SETTLE_CAP`]).
///
/// The app is quit here directly only when this run delivered a gated quit
/// of it (`deliveries > 0`): once more, logged. A skipped quit never quits
/// anything directly: an app running then is handed back
/// ([`Settled::Back`]) to go through the gate. A stop (kill switch or
/// cancel) ends the settle at once: `Stopped`, nothing quit. An app still
/// running at the end of the settle after a delivered quit fails the step.
fn after_quit(
    exec: &Executor,
    app: &AppId,
    sc: &StepCtx<'_>,
    cancel: &CancelToken,
    outcome: &mut StepOutcome,
) -> Settled {
    let key = exec.app_key(app);
    let generation = exec.life.quit(&key);
    let Some(apps) = exec.apps.as_ref() else {
        return Settled::Done;
    };
    if let Some(generation) = generation {
        outcome.notes.push(format!(
            "a launch of {app} by Reflex was in flight: it is quit if it lands"
        ));
        crate::prepare::watch_and_undo(
            apps.clone(),
            exec.life.clone(),
            exec.kill.clone(),
            exec.recorder.clone(),
            sc.ctx.clone(),
            app.clone(),
            key,
            generation,
        );
    }
    let delivered = outcome.deliveries > 0;
    let settle = exec.config.check_timeout.min(QUIT_SETTLE_CAP);
    let started = Instant::now();
    let mut requit = false;
    loop {
        if stop_requested(exec, cancel) {
            outcome
                .notes
                .push("stopped during the quit's settle".to_owned());
            outcome.status = StepStatus::Stopped;
            return Settled::Done;
        }
        let running = apps.is_running(app).unwrap_or(false);
        let over = started.elapsed() >= settle;
        if running && delivered && !requit {
            requit = true;
            outcome.notes.push(format!(
                "{app} came back after the quit: quitting it once more"
            ));
            // Checked once more right before the quit.
            if stop_requested(exec, cancel) {
                outcome.status = StepStatus::Stopped;
                return Settled::Done;
            }
            let at = Instant::now();
            let result = apps.quit(app);
            crate::prepare::log_record(
                exec.recorder.as_deref(),
                sc.ctx,
                ActionKind::Run,
                StepAction::Quit(app.to_string()),
                at,
                &result,
            );
        } else if over {
            if !running {
                return Settled::Done;
            }
            if !delivered {
                return Settled::Back;
            }
            outcome.status = StepStatus::CheckFailed {
                explanation: format!(
                    "{app} was quit but is running again after {} ms",
                    settle.as_millis()
                ),
            };
            return Settled::Done;
        }
        std::thread::sleep(
            exec.config
                .poll
                .clamp(Duration::from_millis(5), Duration::from_millis(50)),
        );
    }
}

fn execute_step(
    exec: &Executor,
    step: &Step,
    slots: &SlotValues,
    sc: &StepCtx<'_>,
    cancel: &CancelToken,
) -> StepOutcome {
    let mut d = Draft::new(exec, step, sc);

    // a. Stop, and in drive mode wait for the user to be idle.
    if stop_requested(exec, cancel) {
        return d.finish(StepStatus::Stopped);
    }
    match wait_user_idle(exec, cancel) {
        Some(p) => d.user_pause += p,
        None => return d.finish(StepStatus::Stopped),
    }

    // b. Render.
    let prepared = match prepare(step, slots) {
        Ok(p) => p,
        Err(e) => return d.finish(StepStatus::Failed(e)),
    };
    d.action = prepared.action.clone();
    take_slots(&mut d, step, &prepared.action, slots, sc);

    // c. Observe. A step whose deterministic postcondition already holds
    // is skipped: nothing to gate, nothing delivered (amendment 2). A step
    // with a risk label always runs, gated: its effect may not be visible
    // in the predicate (a second message with the same text).
    // A routine step whose action and gate need no tree reads none: its
    // skip check and the front are judged from facts read without one
    // (Calendar's full tree costs ~0.75 s). Unknown there, the tree is
    // read as for any step. Plan steps keep their trees for the trace.
    d.light = sc.route.is_some() && !needs_tree(&d.action);
    // A light step is bound to the process read without the tree; one that
    // cannot be told is read in full.
    let mut pid = None;
    if d.light {
        match sc.app.and_then(|a| pid_now(exec, a)) {
            Some(p) => pid = p,
            None => d.light = false,
        }
    }
    let mut front = None;
    if d.light && posts_to_frontmost(exec, &d.action) {
        front = sc.app.and_then(|a| front_hint(exec, a));
        d.light = front.is_some();
    }
    // A menu item press in a live routine run is gated on a targeted read
    // of the menu bar (~28 ms on Calendar) when that read gives the gate
    // everything a full read would; otherwise the full tree is read.
    let mut state = if d.light {
        None
    } else {
        let menu = match (menu_press_target(exec, sc, &d.action), sc.app) {
            (Some(_), Some(app)) => read_menu_target(exec, app, &d.action),
            _ => None,
        };
        d.targeted = menu.is_some();
        menu.or_else(|| observe_in(exec, sc.app, sc.run))
    };
    if let (true, CheckKind::Predicate, Some(predicate), None) = (
        sc.may_skip,
        step.check_kind(),
        &prepared.predicate,
        &step.risk,
    ) {
        // Only a proven postcondition skips (`reflex_ax::proven`): on a
        // partial tree a fact that was read can be proven, but a negation,
        // a count or a value that was not read is unknown, and unknown
        // never skips. A step marked `always` runs even when its check
        // already holds (a "new note" step: "an empty note has focus" may
        // hold before).
        // `running(..)` is asked fresh; a check that needs no tree is judged
        // without one.
        // A light step whose check the quick path cannot answer uses a
        // tree this run already read before any input, if any; otherwise it
        // is not skipped (unknown never skips) and nothing is read for it.
        let quick = if d.light && !step.always {
            quick_truth(exec, sc.app, predicate)
        } else {
            None
        };
        if d.light && !step.always && quick.is_none() {
            // Only a tree answers this check: read it (shared until the
            // run delivers anything).
            d.light = false;
            front = None;
            state = observe_in(exec, sc.app, sc.run);
        }
        // A targeted read is fresh but holds only the menu bar: the check
        // is decided on it when it can be, else by the quick path; when
        // neither decides, the full tree is read now and decides as for any
        // step (unknown never skips, and a check a full read would prove
        // must still skip).
        let mut targeted_truth = None;
        if d.targeted && !step.always {
            let on_menu = state.as_ref().map(|t| {
                reflex_ax::judge_knowing(predicate, t, &running_facts(exec, sc.app, predicate))
            });
            targeted_truth = on_menu
                .filter(|t| *t != Truth::Unknown)
                .or_else(|| quick_truth(exec, sc.app, predicate).filter(|t| *t != Truth::Unknown));
            if targeted_truth.is_none() {
                d.targeted = false;
                state = observe_in(exec, sc.app, sc.run);
            }
        }
        let proven = !step.always
            && match (targeted_truth, quick) {
                (Some(t), _) => t == Truth::True,
                (None, Some(Truth::Unknown)) => sc
                    .run
                    .read_before_input(sc.app)
                    .is_some_and(|t| proven_now(exec, sc.app, predicate, Some(&t))),
                (None, Some(t)) if d.light => t == Truth::True,
                _ => proven_now(exec, sc.app, predicate, state.as_ref()),
            };
        if proven {
            d.before = state;
            d.checked = Some(predicate.clone());
            d.check = Some(CheckRecord {
                predicate: d.predicate_text(predicate),
                kind: CheckKind::Predicate,
                passed: true,
            });
            d.notes
                .push("already satisfied on fresh state: skipped, nothing delivered".to_owned());
            return d.finish(StepStatus::Skipped);
        }
    }

    // Resolve the target, refuse what must not reach the gate.
    let mut first = assess(exec, step, &d.action, state.as_ref(), sc.app, front, pid);
    // A targeted read the gate could not use (no node, a refusal) is not
    // trusted to decide: the full tree is read and decides as for any step.
    if d.targeted && !first.as_ref().is_ok_and(|g| g.node.is_some()) {
        d.targeted = false;
        state = observe_in(exec, sc.app, sc.run);
        first = assess(exec, step, &d.action, state.as_ref(), sc.app, front, pid);
    }
    // In drive mode a target that lost the front (another app took it back
    // after an earlier step brought it forward) is activated once more and
    // read again; only then is the step refused as not frontmost.
    if let (Err(ExecError::NotFrontmost(_)), Some(apps), Some(app)) =
        (&first, exec.apps.as_ref(), sc.app)
    {
        if is_live(exec) {
            match apps.activate(app) {
                Ok(()) => {
                    sc.run.activated.set(true);
                    d.notes
                        .push("the target had lost the front: activated it once more".to_owned());
                    let t = Instant::now();
                    if d.light {
                        front = front_hint(exec, app);
                    } else {
                        d.targeted = false;
                        state = observe(exec, sc.app);
                    }
                    d.extra_observation += t.elapsed();
                    first = assess(exec, step, &d.action, state.as_ref(), sc.app, front, pid);
                }
                Err(e) => d.notes.push(format!(
                    "the target had lost the front and could not be activated again: {}",
                    ExecError::from(e).kind()
                )),
            }
        }
    }
    // A menu item pressed on a partial read that shows no open menu: a
    // context menu just opened may be what the read left out, and the
    // menu bar's item of the same name acts on the selection instead.
    // Read once more through the deeper reader; when that read shows an
    // open menu, the step goes on with it (`resolve::find_target` then
    // takes the open menu's item first).
    if let (Ok(_), Some(deep), Some(app), true) =
        (&first, exec.deep.as_ref(), sc.app, is_live(exec))
    {
        let cut_menu = state
            .as_ref()
            .is_some_and(|t| t.partial && !has_open_menu(&t.root));
        if cut_menu && presses_menu_item(&d.action) {
            let t = Instant::now();
            if let Ok(tree) = deep.snapshot(app) {
                if has_open_menu(&tree.root) {
                    let again = assess(exec, step, &d.action, Some(&tree), sc.app, front, pid);
                    if again.is_ok() {
                        d.notes.push(
                            "a menu item on a read without the open menu: read again with \
                             raised limits"
                                .to_owned(),
                        );
                        d.deep_read = true;
                        d.targeted = false;
                        state = Some(tree);
                        first = again;
                    }
                }
            }
            d.extra_observation += t.elapsed();
        }
    }
    // A target missing from a tree read only in part may sit in the part
    // not read: read once more through the deeper reader, when there is
    // one. The step then goes on with that tree (gate, delivery and the
    // re-read before delivery all use it); a deeper read that proves the
    // target absent fails the step as not found.
    if let (Err(ExecError::TargetUnknown(_)), Some(deep), Some(app), true) =
        (&first, exec.deep.as_ref(), sc.app, is_live(exec))
    {
        let t = Instant::now();
        if let Ok(tree) = deep.snapshot(app) {
            let again = assess(exec, step, &d.action, Some(&tree), sc.app, front, pid);
            if !matches!(again, Err(ExecError::TargetUnknown(_))) {
                d.notes.push(
                    "the target was not in the partial read: read again with raised limits"
                        .to_owned(),
                );
                d.deep_read = true;
                d.targeted = false;
                state = Some(tree);
                first = again;
            }
        }
        d.extra_observation += t.elapsed();
    }
    let mut gated = match first {
        Ok(g) => g,
        Err(e) => {
            d.before = state;
            return d.finish(StepStatus::Failed(e));
        }
    };

    // d. Gate.
    d.take_gate(&gated);
    if !is_live(exec) {
        if target_kind(&d.action) == TargetKind::Element && gated.path.is_none() {
            d.unresolved = true;
            d.notes.push(format!(
                "unresolved: {} is not in the snapshot; a live run would fail as not found",
                describe_target(&d.action)
            ));
        }
        d.before = state;
        return d.finish(StepStatus::DryRun);
    }
    // A pointer gesture goes out only through the pixel route, and only when
    // the gate allowed it outright: refused here, before anyone is asked.
    if d.action.is_pointer_gesture() {
        let why = if !exec.pixel_route {
            Some("a pointer gesture needs the pixel route, which is off")
        } else if gated.decision.verdict != Verdict::Allow {
            Some("the gate did not allow the gesture without confirmation")
        } else {
            None
        };
        if let Some(why) = why {
            d.notes.push(format!("pixel route: {why}: nothing posted"));
            d.before = state;
            return d.finish(StepStatus::Failed(ActError::Unsupported(why.into()).into()));
        }
    }
    if gated.decision.verdict == Verdict::Confirm
        && !ask(exec, &mut d, &gated, sc.app, state.as_ref())
    {
        d.before = state;
        return d.finish(StepStatus::NotConfirmed);
    }

    // e. Deliver, after making sure the gate judged the state that receives
    // the input.
    let Some(app) = sc.app else {
        return d.finish(StepStatus::Failed(ExecError::NoTargetApp));
    };
    // The first key since the engine brought the app forward waits until
    // the app takes input; the state is then read again below before
    // anything leaves.
    let keys_now = needs_ready(exec, &d.action);
    if keys_now && sc.run.activated.get() {
        wait_ready(exec, app, cancel, &mut d);
        d.first_after_activation = true;
    }
    // A press on an element the app shows disabled does nothing. An app
    // just brought forward (by this run or the one before) keeps its menu
    // items disabled until it has updated its menus: wait for the target
    // to be enabled; the loop below then sees the change and gates again.
    // Still disabled at the cap: nothing is pressed, and the step fails as
    // unusable, so the routine's next route is tried.
    if needs_ready(exec, &d.action)
        && is_press(&d.action)
        && gated.node.as_ref().is_some_and(|n| !n.enabled)
        && !wait_enabled(exec, app, cancel, &mut d)
    {
        let why = format!(
            "{} stayed disabled for {} ms",
            describe_target(&d.action),
            READY_CAP.as_millis()
        );
        d.notes.push(format!("{why}: not pressed"));
        d.before = state;
        return d.finish(StepStatus::Failed(ActError::Unsupported(why).into()));
    }
    loop {
        if let Some(status) = before_delivery(exec, cancel, &mut d) {
            d.before = state;
            return d.finish(status);
        }
        // Keys leave only to the target in front, proven now. An
        // activation here may change what has focus: stop check again,
        // then the state is read and compared with what the gate judged
        // below, and the gate (and a confirmation) runs again if it moved.
        if sends_keys(exec, &d.action) {
            match keys_go_to_target(exec, app, &mut d) {
                Ok(false) => {}
                Ok(true) => {
                    // An activation may move focus: from here the state is
                    // read and compared in full, even for a light step.
                    d.light = false;
                    wait_ready(exec, app, cancel, &mut d);
                    d.first_after_activation = true;
                    if let Some(status) = before_delivery(exec, cancel, &mut d) {
                        d.before = state;
                        return d.finish(status);
                    }
                }
                Err(e) => {
                    d.before = state;
                    return d.finish(StepStatus::Failed(e));
                }
            }
        }
        // A light step's gate depends on nothing on screen, and the front
        // was proven just above: nothing to read again.
        if d.light {
            // The process gated is the one that receives it, read again now.
            if let Some(gated_pid) = gated.identity.pid {
                let now = pid_now(exec, app).flatten();
                if now != Some(gated_pid) {
                    d.notes.push(
                        "the target process changed between the gate and delivery: not sent"
                            .to_owned(),
                    );
                    d.before = state;
                    return d.finish(StepStatus::Failed(ExecError::Unlocated(
                        crate::error::Unlocated::ProcessChanged {
                            tree: Some(gated_pid),
                            now: now.unwrap_or(0),
                        },
                    )));
                }
            }
            break;
        }
        if !depends_on_state(exec, &d.action) {
            break;
        }
        let (fresh, next) = reobserve(exec, step, app, &mut d);
        let next = match next {
            Ok(g) => g,
            Err(e) => {
                d.before = fresh;
                return d.finish(StepStatus::Failed(e));
            }
        };
        if next.identity == gated.identity {
            state = fresh;
            break;
        }
        if d.regates >= exec.config.max_regates {
            d.notes.push(format!(
                "the target kept changing between the gate and delivery; gave up after {} re-gates",
                d.regates
            ));
            d.before = fresh;
            return d.finish(StepStatus::Stopped);
        }
        d.regates += 1;
        d.notes.push(
            "the target changed between the gate and delivery: the gate ran again".to_owned(),
        );
        gated = next;
        state = fresh;
        d.take_gate(&gated);
        if gated.decision.verdict == Verdict::Confirm
            && !ask(exec, &mut d, &gated, Some(app), state.as_ref())
        {
            d.before = state;
            return d.finish(StepStatus::NotConfirmed);
        }
    }
    let delivered = match (&state, &gated.path) {
        (Some(tree), Some(path)) if target_kind(&d.action) == TargetKind::Element => pinned_action(
            tree,
            &d.action,
            path,
            gated.drop.as_ref().map(|(p, _)| p.as_slice()),
        ),
        _ => d.action.clone(),
    };
    d.before = state;
    let background = exec.mode == ExecMode::Background;
    // The sink acts on the process the gate judged, and refuses another.
    let to = sink_app(&delivered, app, sc.named_app);
    // The gate allowed it (and any confirmation was given): tell the
    // observer, if any, where it lands. Never in a dry run (returned above).
    fire_target(exec, &delivered, &gated.identity, d.before.as_ref(), app);
    // A pointer gesture has no accessibility form: it goes to the pixel
    // route alone, never to the sink.
    let mut result = if delivered.is_pointer_gesture() {
        Err(ExecError::Act(ActError::Unsupported(
            "a pointer gesture has no accessibility form".into(),
        )))
    } else {
        let (result, precise) =
            crate::delivery::with_target(gated.identity.pid, d.before.as_ref(), || {
                exec.sink.perform(to, &delivered, background)
            });
        result.map_err(|e| precise.unwrap_or_else(|| e.into()))
    };
    if delivered.is_pointer_gesture() {
        match pixel_gesture(exec, &delivered, &gated, d.before.as_ref(), app, cancel) {
            Pixel::Off => {}
            Pixel::NotUsed(why) => {
                d.notes.push(format!("pixel route not used: {why}"));
                result = Err(ActError::Unsupported(why.into()).into());
            }
            Pixel::Clicked => {
                d.pixel = true;
                d.notes.push(format!(
                    "delivered by the pixel route: {}",
                    action_kind(&delivered)
                ));
                result = Ok(());
            }
            Pixel::Refused(why, e) => {
                d.notes.push(format!("pixel route: {why}: nothing posted"));
                result = Err(e);
            }
            Pixel::Broken(e) => {
                d.pixel = true;
                d.notes.push(
                    "pixel route: an event could not be posted part way: any button held was \
                     released"
                        .to_owned(),
                );
                result = Err(e);
            }
            Pixel::Stopped => {
                d.pixel = true;
                d.clocks.dispatch_us = Some(d.dispatch());
                d.notes.push(
                    "pixel route: stopped: no further event posted, any button held released"
                        .to_owned(),
                );
                return d.finish(StepStatus::Stopped);
            }
        }
    } else if let Err(ExecError::Act(ActError::Unsupported(_))) = &result {
        // The element has no accessibility press: the pixel route, when it
        // is switched on, is the last fallback.
        match pixel_click(exec, &delivered, &gated, d.before.as_ref(), app, cancel) {
            Pixel::Off => {}
            Pixel::NotUsed(why) => d.notes.push(format!("pixel route not used: {why}")),
            Pixel::Clicked => {
                d.pixel = true;
                d.notes.push(
                    "no accessibility press: delivered by one pixel click at the centre of its frame"
                        .to_owned(),
                );
                result = Ok(());
            }
            Pixel::Refused(why, e) => {
                d.notes.push(format!("pixel route: {why}: not clicked"));
                result = Err(e);
            }
            // A single click is posted whole or not at all.
            Pixel::Broken(e) => {
                d.pixel = true;
                d.notes
                    .push("pixel route: the click could not be posted".to_owned());
                result = Err(e);
            }
            Pixel::Stopped => {
                d.clocks.dispatch_us = Some(d.dispatch());
                d.notes
                    .push("pixel route: stopped before the click: not clicked".to_owned());
                return d.finish(StepStatus::Stopped);
            }
        }
    }
    d.clocks.dispatch_us = Some(d.dispatch());
    if let Err(e) = result {
        return d.finish(StepStatus::Failed(e));
    }
    d.deliveries += 1;
    d.delivered_unix_ms = Some(reflex_types::now_unix_ms());
    if keys_now {
        sc.run.activated.set(false);
    } else if brings_forward(exec, &delivered) {
        sc.run.activated.set(true);
    }

    // f. Check, and g. recover.
    let kind = step.check_kind();
    let status = match (kind, &prepared.predicate) {
        (CheckKind::Predicate, Some(predicate)) => {
            let target = Delivery {
                action: &delivered,
                identity: &gated.identity,
                allowed: gated.decision.verdict == Verdict::Allow,
            };
            check_and_recover(exec, step, &target, predicate, app, cancel, &mut d)
        }
        _ => {
            if kind == CheckKind::Model {
                d.notes.push(
                    "check: model declared; this executor runs no model, so the step was not \
                     checked (counted as debt)"
                        .to_owned(),
                );
            }
            d.checked = prepared.predicate.clone();
            d.check = Some(CheckRecord {
                predicate: prepared
                    .predicate
                    .as_ref()
                    .map(|p| d.predicate_text(p))
                    .unwrap_or_default(),
                kind,
                passed: false,
            });
            d.after = after_tree(exec, app, sc);
            StepStatus::Done
        }
    };

    // h. A context menu just opened: the tree after the step must show it,
    // so the next step (and the planner's next look) finds its items. A
    // read that left it out is read once more through the deeper reader.
    if status == StepStatus::Done && opens_menu(&delivered) {
        menu_after(exec, app, &mut d);
    }

    // i. Pace.
    let checked = d.check.as_ref().is_some_and(|c| c.passed);
    if status == StepStatus::Done && sc.pace_after && !(sc.no_pace_when_checked && checked) {
        let wanted = exec.config.pauses.for_speed(exec.speed);
        if !wanted.is_zero() {
            d.pace = pause(exec, cancel, wanted);
        }
    }
    d.finish(status)
}

/// Hands the observer set with `ExecutorBuilder::on_target` the element a
/// live, gated step is about to act on. No observer: returns at once, and
/// nothing is read. The frame is read within `TARGET_FRAME_BOUND`; the
/// callback runs on the observer's own thread. Only the node's role, its
/// own title (none when secure) and its secure state are passed on, never a
/// value or the text typed.
fn fire_target(
    exec: &Executor,
    action: &StepAction,
    identity: &Identity,
    tree: Option<&AxTree>,
    app: &AppId,
) {
    use crate::target::{FrameJob, TargetAction, TargetHint};
    let Some(observer) = exec.target.as_ref() else {
        return;
    };
    let node = identity.node.as_ref();
    let kind = match action {
        StepAction::AxPress(_) | StepAction::Choose(_) => TargetAction::Press,
        // A click of any button on a control on screen (D50). A drag or a
        // stroke is not a press of a control: no pointer is drawn.
        StepAction::Click(_) | StepAction::PointerClick { .. } => TargetAction::Click,
        StepAction::AxFocus(_) => TargetAction::Focus,
        StepAction::AxSet { .. } => TargetAction::Type,
        // Keys land on the focused element: only when there is one.
        StepAction::Type(_) | StepAction::Press(_) if node.is_some() => TargetAction::Type,
        _ => return,
    };
    let secure = node.is_some_and(|n| n.3);
    let job = exec.frames.as_ref().and_then(|_| match action {
        StepAction::Type(_) | StepAction::Press(_) => {
            Some(FrameJob::Focused(app.clone(), identity.pid))
        }
        _ => match (tree, &identity.path) {
            (Some(t), Some(p)) => Some(FrameJob::Path(Box::new(t.clone()), p.clone())),
            _ => None,
        },
    });
    let hint = TargetHint {
        frame: None,
        role: node.map(|n| n.0.clone()),
        title: node.filter(|_| !secure).and_then(|n| n.1.clone()),
        action: kind,
        secure,
    };
    crate::target::announce(
        observer,
        exec.frames.as_ref(),
        job,
        crate::TARGET_FRAME_BOUND,
        hint,
    );
}

/// What the pixel route did for a press or click whose element has no
/// accessibility press.
enum Pixel {
    /// The route is switched off: nothing changes, no note.
    Off,
    /// The route does not apply to this step; the step keeps its own
    /// failure. Nothing was read or clicked.
    NotUsed(&'static str),
    /// One click was posted.
    Clicked,
    /// The route applied but the click was refused; nothing was clicked.
    Refused(&'static str, ExecError),
    /// A stop arrived before the click; nothing was clicked. For a gesture:
    /// before its end, and any button held was released.
    Stopped,
    /// A gesture's event could not be posted part way; any button held was
    /// released.
    Broken(ExecError),
}

/// Roles that sit in the menu bar or an open menu.
const MENU_ROLES: [&str; 4] = ["MenuBar", "MenuBarItem", "Menu", "MenuItem"];

/// True when the node at `path`, or a node above it, is part of a menu.
fn in_menu(tree: &AxTree, path: &[usize]) -> bool {
    let is_menu = |n: &AxNode| {
        let role = bare_role(&n.role);
        MENU_ROLES.iter().any(|r| role.eq_ignore_ascii_case(r))
    };
    let mut node = &tree.root;
    if is_menu(node) {
        return true;
    }
    for &i in path {
        match node.children.get(i) {
            Some(n) => node = n,
            // A path that does not address a node is not known to be safe.
            None => return true,
        }
        if is_menu(node) {
            return true;
        }
    }
    false
}

/// What the pixel route may act on, once every refusal common to a click
/// and a gesture has passed.
struct Aim<'a> {
    pointer: &'a dyn crate::Pointer,
    /// `None` when the executor has no frame reader.
    reader: Option<&'a dyn reflex_ax::FrameReader>,
    tree: &'a AxTree,
    path: &'a [usize],
    pid: i32,
}

/// The refusals every pixel input shares: the route off, no pointer, not
/// drive mode, a step the gate did not allow outright, an unknown, secure
/// or menu target, an unknown process. Without a frame reader only the
/// frames the tree read are used, each point hit-tested ([`pixel_frame`]).
fn pixel_aim<'a>(
    exec: &'a Executor,
    gated: &'a Gated,
    tree: Option<&'a AxTree>,
) -> Result<Aim<'a>, Pixel> {
    if !exec.pixel_route {
        return Err(Pixel::Off);
    }
    let Some(pointer) = exec.pointer.as_deref() else {
        return Err(Pixel::NotUsed("no pointer is set"));
    };
    if exec.mode != ExecMode::Drive {
        return Err(Pixel::NotUsed(
            "a pixel click moves the pointer: drive mode only",
        ));
    }
    if gated.decision.verdict != Verdict::Allow {
        return Err(Pixel::NotUsed(
            "the gate did not allow the step without confirmation",
        ));
    }
    let (Some(node), Some(path), Some(tree)) = (gated.node.as_ref(), gated.path.as_deref(), tree)
    else {
        return Err(Pixel::NotUsed("the target element is not known"));
    };
    if node.secure {
        return Err(Pixel::NotUsed("never on a secure field"));
    }
    if in_menu(tree, path) {
        return Err(Pixel::NotUsed("never at the menu bar or in a menu"));
    }
    let Some(pid) = gated.identity.pid else {
        return Err(Pixel::NotUsed("the target's process is not known"));
    };
    Ok(Aim {
        pointer,
        reader: exec.frames.as_deref(),
        tree,
        path,
        pid,
    })
}

/// Where a pixel frame came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FrameFrom {
    /// Read live now by the frame reader.
    Live,
    /// The frame the gated tree read: every point taken from it is
    /// hit-tested before anything is posted ([`pixel_hit`]).
    Snapshot,
}

/// True when a frame reader's refusal is the one documented ambiguous
/// case: the live element was found again but look-alike siblings
/// (`reflex_ax::Refusal::Ambiguous`) stop the reader from telling which.
fn ambiguous_look_alike(e: &reflex_ax::FrameError) -> bool {
    match e {
        reflex_ax::FrameError::Unreachable(msg) => {
            let probe = reflex_ax::Refusal::Ambiguous {
                depth: 0,
                candidates: 0,
            }
            .to_string();
            // "<n> live elements at depth <d> cannot be told apart ...":
            // compare the fixed tail.
            let tail = probe.split_once(" at depth 0").map_or("", |(_, t)| t);
            !tail.is_empty() && msg.ends_with(tail) && msg.contains(" live elements at depth ")
        }
        reflex_ax::FrameError::Unreadable(_) => false,
    }
}

/// The frame of the element at `path`, finite and not empty, and where it
/// came from.
///
/// With a frame reader, its answer decides: a usable frame read now is
/// used; a missing, empty or unusable frame, a changed app, an unreadable
/// element or any other error refuses, with one exception: when the reader
/// finds the live element again but cannot tell it from look-alike siblings
/// ([`ambiguous_look_alike`]), the frame the gated tree read for that node
/// (`AxNode::frame`, read with the tree the gate judged and the re-read
/// before delivery confirmed) is used. Without a frame reader, only that
/// snapshot frame. A snapshot frame is never posted at blindly: every point
/// taken from it is hit-tested first ([`pixel_hit`]). Either way every
/// point is still checked against the window under it.
fn pixel_frame(
    aim: &Aim<'_>,
    path: &[usize],
    action: &StepAction,
) -> Result<(reflex_ax::Frame, FrameFrom), Pixel> {
    let usable = |f: &reflex_ax::Frame| {
        f.x.is_finite()
            && f.y.is_finite()
            && f.w.is_finite()
            && f.h.is_finite()
            && f.w > 0.0
            && f.h > 0.0
    };
    let refused = |why| {
        Err(Pixel::Refused(
            why,
            ActError::NotFound(format!("no frame for {}", describe_target(action))).into(),
        ))
    };
    if let Some(reader) = aim.reader {
        let target = reflex_ax::FrameTarget::Path {
            tree: aim.tree,
            path,
        };
        match reader.frame(&target) {
            Ok(Some(f)) if usable(&f) => return Ok((f, FrameFrom::Live)),
            Ok(Some(_)) => return refused("the target's frame read now is empty"),
            Ok(None) => return refused("the target has no frame now"),
            Err(e) if ambiguous_look_alike(&e) => {}
            Err(reflex_ax::FrameError::Unreachable(_)) => {
                return refused("the target could not be found again to read its frame")
            }
            Err(reflex_ax::FrameError::Unreadable(_)) => {
                return refused("the target's frame could not be read")
            }
        }
    }
    let read = aim
        .tree
        .root
        .at_path(path)
        .and_then(|n| n.frame)
        .map(|f| reflex_ax::Frame {
            x: f64::from(f.x),
            y: f64::from(f.y),
            w: f64::from(f.w),
            h: f64::from(f.h),
        });
    match read {
        Some(f) if usable(&f) => Ok((f, FrameFrom::Snapshot)),
        _ => refused("the target's frame could not be read or is empty"),
    }
}

/// The label of a node as the pixel route compares it: its title, else
/// nothing; blank is nothing.
fn plain_label(title: Option<&str>) -> Option<&str> {
    title.map(str::trim).filter(|t| !t.is_empty())
}

/// Most points a live frame may differ from the snapshot's, per edge (the
/// snapshot rounds to whole points).
const FRAME_SLACK: f64 = 2.0;

/// Roles a hit test may find over the gated element without refusing: a
/// passive part of it (its text, picture or cell). A `Group` counts only
/// with no title.
const PASSIVE_ROLES: [&str; 4] = ["StaticText", "Image", "Cell", "Group"];

fn same_role(a: &str, b: &str) -> bool {
    bare_role(a.trim()).eq_ignore_ascii_case(bare_role(b.trim()))
}

/// The hit element as a node, for `AxNode::value_label`.
fn hit_node(hit: &crate::HitElement) -> AxNode {
    let mut n = AxNode::new(&hit.role);
    n.title = hit.title.clone();
    n.value = hit.value.clone();
    n.secure = hit.secure;
    n
}

/// True when the live frame and the snapshot's agree within
/// [`FRAME_SLACK`] on every edge.
fn frames_agree(live: &reflex_ax::Frame, snap: &reflex_types::NodeFrame) -> bool {
    let near = |a: f64, b: i32| (a - f64::from(b)).abs() <= FRAME_SLACK;
    near(live.x, snap.x) && near(live.y, snap.y) && near(live.w, snap.w) && near(live.h, snap.h)
}

/// True when `hit` is the element the gate judged: `view` is the gate's
/// reading of it (its title is the judged label), `node` the gated node as
/// read. Never for a secure element or one whose title could not be read.
/// The role must match, and nothing read may contradict the gated node: an
/// identifier, the name held as a value (`AxNode::value_label`), the frame
/// (within [`FRAME_SLACK`]). With a judged label, the hit's title (or, with
/// no title, its value read as a name) must be that label. With none, the
/// hit must have no title either, and something must tell it apart: the
/// same identifier, the same value read as a name, or the same frame.
fn hit_is(hit: &crate::HitElement, view: &AxNode, node: &AxNode) -> bool {
    if hit.secure || hit.title_unread || !same_role(&hit.role, &view.role) {
        return false;
    }
    let ident = node.identifier.as_deref().filter(|i| !i.is_empty());
    if ident.is_some_and(|i| hit.identifier.as_deref() != Some(i)) {
        return false;
    }
    let frame_known = match (&hit.frame, &node.frame) {
        (Some(live), Some(snap)) if !frames_agree(live, snap) => return false,
        (Some(_), Some(_)) => true,
        _ => false,
    };
    let live_value = hit_node(hit);
    let live_value = plain_label(live_value.value_label());
    let raw_value = plain_label(node.value_label());
    if raw_value.is_some() && live_value != raw_value {
        return false;
    }
    let title = plain_label(hit.title.as_deref());
    match plain_label(view.title.as_deref()) {
        Some(judged) => title == Some(judged) || (title.is_none() && live_value == Some(judged)),
        None => title.is_none() && (ident.is_some() || raw_value.is_some() || frame_known),
    }
}

/// True when `hit` may sit over the gated element: a passive part of it
/// ([`PASSIVE_ROLES`], a `Group` only untitled), never secure or with an
/// unread title, and, when the snapshot read the gated node's children, a
/// role found among them.
fn passive_over(hit: &crate::HitElement, node: &AxNode) -> bool {
    if hit.secure || hit.title_unread || !PASSIVE_ROLES.iter().any(|r| same_role(&hit.role, r)) {
        return false;
    }
    if same_role(&hit.role, "Group") && plain_label(hit.title.as_deref()).is_some() {
        return false;
    }
    fn under(n: &AxNode, role: &str) -> bool {
        n.children
            .iter()
            .any(|c| same_role(&c.role, role) || under(c, role))
    }
    node.children.is_empty() || under(node, &hit.role)
}

/// Before posting at `point` taken from a snapshot's frame: the hit test
/// is judged innermost first. The innermost element must be the element
/// the gate judged ([`hit_is`]); one of its three nearest ancestors may be
/// instead, only when every element below it is a passive part of it
/// ([`passive_over`]). A secure, interactive or any other element on top
/// refuses, and so does no answer. `judged` is the gate's view of the
/// element and the element as read.
fn pixel_hit(
    aim: &Aim<'_>,
    point: crate::pixel::ScreenPoint,
    judged: Option<(&AxNode, &AxNode)>,
    app: &AppId,
) -> Result<(), Pixel> {
    let refused = |why| {
        Err(Pixel::Refused(
            why,
            ActError::NotFound(format!("the element under the point in {app}")).into(),
        ))
    };
    let Some((view, node)) = judged else {
        return refused("the element the gate judged is not known");
    };
    let Some(hits) = aim.pointer.elements_at(aim.pid, point) else {
        return refused("the element under the point could not be read");
    };
    for (i, hit) in hits.iter().take(4).enumerate() {
        if hit_is(hit, view, node) {
            return Ok(());
        }
        if !passive_over(hit, node) {
            return refused(if i == 0 {
                "the element under the point is not the one the gate judged"
            } else {
                "another element sits over the one the gate judged"
            });
        }
    }
    refused("the element under the point is not the one the gate judged")
}

/// The gate's view of the gated element and the element as read (`drop`:
/// a drag's drop target), for [`pixel_hit`].
fn judged_pair(gated: &Gated, drop: bool) -> Option<(&AxNode, &AxNode)> {
    if drop {
        gated
            .drop_view
            .as_ref()
            .zip(gated.drop.as_ref().map(|(_, n)| n))
    } else {
        gated.view.as_ref().zip(gated.node.as_ref())
    }
}

/// The target's app must be in front.
fn pixel_front(aim: &Aim<'_>, app: &AppId) -> Result<(), Pixel> {
    if aim.pointer.front_pid() != Some(aim.pid) {
        return Err(Pixel::Refused(
            "the target is not the app in front",
            ExecError::NotFrontmost(app.clone()),
        ));
    }
    Ok(())
}

/// The topmost window under `point` must be the target process's own,
/// below the menu bar.
fn pixel_window(aim: &Aim<'_>, point: crate::pixel::ScreenPoint, app: &AppId) -> Result<(), Pixel> {
    let refused = |why| Err(Pixel::Refused(why, ExecError::NotFrontmost(app.clone())));
    match aim.pointer.window_at(point) {
        Some(w) if w.pid == aim.pid && !w.menu_bar => Ok(()),
        Some(w) if w.menu_bar => refused("the point is at the menu bar"),
        Some(_) => refused("another window covers the target"),
        None => refused("the window under the target could not be read"),
    }
}

/// The pixel route (switched on with `ExecutorBuilder::pixel_route`): one
/// left click at the centre of the target's frame, read now, for an
/// `ax_press` or `click` whose element has no accessibility press.
///
/// Never in a dry run (the engine returned before delivery), in background
/// mode, for a step the gate did not allow outright (a confirmed step
/// included), for a secure or unknown element, for anything in a menu or at
/// the menu bar, or without a frame. The front process must be the target's
/// and the topmost window under the point must be the target's own, below
/// the menu bar; otherwise nothing is clicked. A stop is checked right
/// before the frame read and right before the click. The point goes to the
/// pointer and nowhere else: no note, record or trace holds it.
fn pixel_click(
    exec: &Executor,
    action: &StepAction,
    gated: &Gated,
    tree: Option<&AxTree>,
    app: &AppId,
    cancel: &CancelToken,
) -> Pixel {
    use crate::pixel::ScreenPoint;
    if !exec.pixel_route {
        return Pixel::Off;
    }
    if !matches!(action, StepAction::AxPress(_) | StepAction::Click(_)) {
        return Pixel::NotUsed("only a press or a click");
    }
    let aim = match pixel_aim(exec, gated, tree) {
        Ok(a) => a,
        Err(p) => return p,
    };
    if stop_requested(exec, cancel) {
        return Pixel::Stopped;
    }
    let (frame, from) = match pixel_frame(&aim, aim.path, action) {
        Ok(f) => f,
        Err(p) => return p,
    };
    let point = ScreenPoint {
        x: frame.x + frame.w / 2.0,
        y: frame.y + frame.h / 2.0,
    };
    if let Err(p) = pixel_front(&aim, app).and_then(|()| pixel_window(&aim, point, app)) {
        return p;
    }
    if from == FrameFrom::Snapshot {
        if let Err(p) = pixel_hit(&aim, point, judged_pair(gated, false), app) {
            return p;
        }
    }
    if stop_requested(exec, cancel) {
        return Pixel::Stopped;
    }
    match aim.pointer.click(point) {
        Ok(()) => Pixel::Clicked,
        Err(e) => Pixel::Refused("the click could not be posted", e.into()),
    }
}

/// The pixel route for a pointer gesture: a click of any button, count and
/// hold, a drag, or a free-hand stroke. The same refusals as a pixel click
/// ([`pixel_click`]), and for a drag the same again for the element it ends
/// on. Every point is computed from frames read now (a stroke's points are
/// fractions of its element's frame, so it never leaves it); before
/// anything is posted, the target must be in front and the topmost window
/// under every point of the gesture, the path included, must be the
/// target's own, below the menu bar. A stop is checked before the frame
/// read, before the first event and between every event and wait slice; a
/// stop or a failed post releases any button held. The points go to the
/// pointer and nowhere else.
fn pixel_gesture(
    exec: &Executor,
    action: &StepAction,
    gated: &Gated,
    tree: Option<&AxTree>,
    app: &AppId,
    cancel: &CancelToken,
) -> Pixel {
    use crate::pixel::{
        click_events, drag_events, frame_point, play, points_of, stroke_events, Played,
    };
    use reflex_types::FramePoint;
    let aim = match pixel_aim(exec, gated, tree) {
        Ok(a) => a,
        Err(p) => return p,
    };
    let drop = match (action, gated.drop.as_ref()) {
        (StepAction::Drag { .. }, None) => {
            return Pixel::NotUsed("the element the drag ends on is not known")
        }
        (StepAction::Drag { .. }, Some((path, node))) => {
            if node.secure {
                return Pixel::NotUsed("never on a secure field");
            }
            if in_menu(aim.tree, path) {
                return Pixel::NotUsed("never at the menu bar or in a menu");
            }
            Some(path.as_slice())
        }
        _ => None,
    };
    if stop_requested(exec, cancel) {
        return Pixel::Stopped;
    }
    let (frame, from) = match pixel_frame(&aim, aim.path, action) {
        Ok(f) => f,
        Err(p) => return p,
    };
    // Points taken from a snapshot's frame, each with the element the gate
    // judged there: hit-tested before anything is posted.
    let mut hits: Vec<(crate::pixel::ScreenPoint, Option<(&AxNode, &AxNode)>)> = Vec::new();
    let mut hit = |from: FrameFrom, point, view| {
        if from == FrameFrom::Snapshot {
            hits.push((point, view));
        }
        point
    };
    let ms = |n: u32| Duration::from_millis(u64::from(n));
    let events = match action {
        StepAction::PointerClick {
            button,
            count,
            hold_ms,
            ..
        } => click_events(
            *button,
            *count,
            ms(*hold_ms),
            hit(
                from,
                frame_point(&frame, FramePoint::CENTRE),
                judged_pair(gated, false),
            ),
        ),
        StepAction::Drag {
            from_at,
            to_at,
            hold_ms,
            ..
        } => {
            let Some(drop) = drop else {
                return Pixel::NotUsed("the element the drag ends on is not known");
            };
            let (end, end_from) = match pixel_frame(&aim, drop, action) {
                Ok(f) => f,
                Err(p) => return p,
            };
            drag_events(
                hit(
                    from,
                    frame_point(&frame, from_at.unwrap_or(FramePoint::CENTRE)),
                    judged_pair(gated, false),
                ),
                hit(
                    end_from,
                    frame_point(&end, to_at.unwrap_or(FramePoint::CENTRE)),
                    judged_pair(gated, true),
                ),
                ms(*hold_ms),
            )
        }
        StepAction::Stroke { points, .. } => {
            let points: Vec<_> = points
                .iter()
                .map(|p| hit(from, frame_point(&frame, *p), judged_pair(gated, false)))
                .collect();
            stroke_events(&points)
        }
        _ => return Pixel::NotUsed("not a pointer gesture"),
    };
    if events.is_empty() {
        return Pixel::NotUsed("the gesture has no point");
    }
    if let Err(p) = pixel_front(&aim, app) {
        return p;
    }
    for (point, view) in hits {
        if let Err(p) = pixel_hit(&aim, point, view, app) {
            return p;
        }
    }
    let mut last = None;
    for point in points_of(&events) {
        if last == Some(point) {
            continue;
        }
        last = Some(point);
        if let Err(p) = pixel_window(&aim, point, app) {
            return p;
        }
    }
    let stop = || stop_requested(exec, cancel);
    if stop() {
        return Pixel::Stopped;
    }
    match play(aim.pointer, &events, &stop) {
        Ok(Played::Done) => Pixel::Clicked,
        Ok(Played::Stopped) => Pixel::Stopped,
        Err(e) => Pixel::Broken(e.into()),
    }
}

/// The app handed to the sink with `action`: the target, except for a URL
/// open when the target was only guessed from the frontmost app; that URL
/// goes to its scheme's default handler instead.
fn sink_app<'a>(action: &StepAction, app: &'a AppId, named: bool) -> Option<&'a AppId> {
    (named || !matches!(action, StepAction::Open(_))).then_some(app)
}

/// What was delivered, for a retry.
struct Delivery<'a> {
    action: &'a StepAction,
    identity: &'a Identity,
    /// The gate allowed it without confirmation.
    allowed: bool,
}

/// Waits for the postcondition; on a timeout or error reads fresh state,
/// passes late, retries once when allowed (decision D17), or fails.
fn check_and_recover(
    exec: &Executor,
    step: &Step,
    delivery: &Delivery<'_>,
    predicate: &Predicate,
    app: &AppId,
    cancel: &CancelToken,
    d: &mut Draft<'_>,
) -> StepStatus {
    let timeout = step
        .timeout_ms
        .map(Duration::from_millis)
        .unwrap_or_else(|| default_check_timeout(exec, &step.action));
    d.check_timeout = Some(timeout);
    d.checked = Some(predicate.clone());
    let record = |d: &Draft<'_>, passed: bool| CheckRecord {
        predicate: d.predicate_text(predicate),
        kind: CheckKind::Predicate,
        passed,
    };
    // At most one deeper read that leaves the check unknown, per step.
    let mut deep_left = exec.deep.is_some();
    let mut outcome = if deep_left && !free_only(predicate) {
        // Halfway, a check the checker's partial read cannot answer is
        // read once more, scoped to the front window and with raised
        // limits, before the timeout.
        let half = timeout / 2;
        match wait_check(exec, app, predicate, half, cancel) {
            CheckOutcome::TimedOut => {
                if let Some(tree) = probe_partial(exec, app, predicate, &mut deep_left) {
                    d.passed_late = true;
                    d.notes.push(
                        "the check's own read was partial; a re-read of the front window \
                         satisfies it: passed"
                            .to_owned(),
                    );
                    d.check = Some(record(d, true));
                    d.after = Some(tree);
                    return StepStatus::Done;
                }
                wait_check(exec, app, predicate, timeout - half, cancel)
            }
            other => other,
        }
    } else {
        wait_check(exec, app, predicate, timeout, cancel)
    };
    if matches!(outcome, CheckOutcome::TimedOut) {
        d.sc.run.timed_out.set(true);
    }
    let mut late_rechecked = false;
    loop {
        d.unreadable = false;
        let timed_out = matches!(outcome, CheckOutcome::TimedOut);
        let failure = match outcome {
            CheckOutcome::Passed {
                app_response,
                feedback,
            } => {
                d.clocks.app_response_us = Some(micros(app_response));
                d.clocks.feedback_us = Some(micros(feedback));
                d.check = Some(record(d, true));
                d.after = after_tree(exec, app, d.sc);
                return StepStatus::Done;
            }
            CheckOutcome::Cancelled => {
                d.check = Some(record(d, false));
                d.after = after_tree(exec, app, d.sc);
                return StepStatus::Stopped;
            }
            CheckOutcome::TimedOut => format!("timed out after {} ms", timeout.as_millis()),
            CheckOutcome::Error(e) if heals_by_waiting(&e) => {
                d.unreadable = true;
                format!(
                    "the app's state could not be read within {} ms: {e}",
                    timeout.as_millis()
                )
            }
            CheckOutcome::Error(e) => format!("the check failed: {e}"),
        };

        // Re-read fresh state. Only a proven postcondition passes late: on
        // a partial tree a value that was never read must not look empty.
        // A partial read that cannot tell is judged on its front window,
        // then read once more with raised limits when that is possible.
        let fresh = exec.source.snapshot(app);
        let fresh_tree = fresh.as_ref().ok();
        let mut truth = fresh_tree
            .map(|t| scope::judge_scoped(predicate, t, &running_facts(exec, Some(app), predicate)));
        let mut deep_tree = None;
        if timed_out
            && deep_left
            && truth == Some(Truth::Unknown)
            && fresh_tree.is_some_and(|t| t.partial)
        {
            match deep_judge(exec, app, predicate) {
                Some((t, tree)) => {
                    deep_left = t != Truth::Unknown;
                    truth = Some(t);
                    deep_tree = Some(tree);
                }
                None => deep_left = false,
            }
        }
        // Unread, a front-only check is still judged without the tree.
        let free = fresh_tree.is_none() && tree_free(exec, app, predicate) == Truth::True;
        if truth == Some(Truth::True) || free {
            d.passed_late = true;
            d.notes.push(if deep_tree.is_some() {
                format!("{failure}, but a deeper read of fresh state satisfies it: passed late")
            } else {
                format!("{failure}, but fresh state satisfies it: passed late")
            });
            d.check = Some(record(d, true));
            d.after = deep_tree.or(fresh.ok());
            return StepStatus::Done;
        }

        let reversible =
            d.retries == 0 && delivery.allowed && d.confirmation.is_none() && step.risk.is_none();
        // An input sent again must not change anything when the first one
        // was only late (decision D17, amended): a state unchanged at the
        // timeout cannot tell a lost input from one the app has not applied
        // yet. Only an action whose second delivery equals the first is
        // sent again ([`resend_is_idempotent`]).
        // A pixel click is never sent again, whatever the step's action.
        let idempotent =
            !d.pixel && resend_is_safe(&step.action, d.sc.run.later.borrow().as_deref());
        // The first input right after the engine brought the app forward
        // may have been dropped while the app was not ready, even when
        // other parts of the screen moved: sent once more under the same
        // rule, for a reversible routine, never `always`.
        let first_key_lost =
            timed_out && d.first_after_activation && d.sc.reversible && !step.always && idempotent;
        let unchanged = same_state(d.before.as_ref(), fresh_tree);
        // Not sent again: the input may still land. One more wait for the
        // check, no longer than a retry's would have been, before failing.
        if timed_out && unchanged && !idempotent && !late_rechecked {
            late_rechecked = true;
            d.notes.push(format!(
                "{failure} and the state did not change; {} is not sent twice \
                 (a late input would apply twice): waiting once more",
                action_kind(delivery.action)
            ));
            outcome = wait_check(exec, app, predicate, timeout, cancel);
            continue;
        }
        if reversible && idempotent && (unchanged || first_key_lost) {
            d.retries = 1;
            d.notes.push(if unchanged {
                format!("{failure} and the state did not change: retrying once")
            } else {
                format!(
                    "{failure}; the first input after the app was brought forward may have been dropped: \
                     sending it once more"
                )
            });
            if let Some(status) = before_delivery(exec, cancel, d) {
                d.check = Some(record(d, false));
                d.after = fresh.ok();
                return status;
            }
            // The retry's keys go only to the target in front, proven now;
            // after an activation, a stop check again, and the state read
            // next must still be the one the gate judged.
            if sends_keys(exec, delivery.action) {
                let activated = match keys_go_to_target(exec, app, d) {
                    Ok(a) => a,
                    Err(e) => {
                        d.check = Some(record(d, false));
                        d.after = fresh.ok();
                        return StepStatus::Failed(e);
                    }
                };
                if activated {
                    d.light = false;
                    wait_ready(exec, app, cancel, d);
                    if let Some(status) = before_delivery(exec, cancel, d) {
                        d.check = Some(record(d, false));
                        d.after = fresh.ok();
                        return status;
                    }
                }
            }
            // The retry goes out only onto the state the gate judged.
            let (again, gated) = reobserve(exec, step, app, d);
            if !gated.is_ok_and(|g| &g.identity == delivery.identity) {
                d.notes
                    .push("the target changed before the retry: not retried".to_owned());
                d.check = Some(record(d, false));
                let seen = d.explain(predicate, again.as_ref().ok_or_else(String::new));
                d.after = again;
                return StepStatus::CheckFailed {
                    explanation: d.scrub(format!("{failure}: {seen}")),
                };
            }
            let background = exec.mode == ExecMode::Background;
            let to = sink_app(delivery.action, app, d.sc.named_app);
            fire_target(
                exec,
                delivery.action,
                delivery.identity,
                d.before.as_ref(),
                app,
            );
            let (sent, precise) =
                crate::delivery::with_target(delivery.identity.pid, d.before.as_ref(), || {
                    exec.sink.perform(to, delivery.action, background)
                });
            if let Err(e) = sent {
                d.check = Some(record(d, false));
                d.after = again;
                return StepStatus::Failed(precise.unwrap_or_else(|| e.into()));
            }
            d.deliveries += 1;
            outcome = wait_check(exec, app, predicate, timeout, cancel);
            continue;
        }

        if fresh_tree.is_some_and(|t| t.partial) {
            d.notes.push(
                "the fresh read was partial: the failure could not be confirmed on a full tree"
                    .to_owned(),
            );
        }
        // Sent, but no read could tell: delivered, not verified. Not the
        // same as a check that failed (the planner must not send it again
        // as if it had not worked); the status is unchanged for a routine.
        let judged = deep_tree.as_ref().or(fresh_tree);
        if timed_out
            && truth == Some(Truth::Unknown)
            && judged.is_some_and(scope::partial_where_it_matters)
        {
            d.unverified = true;
            d.notes.push(
                "delivered, not verified: every read was partial and the check could not be told"
                    .to_owned(),
            );
        }
        let seen = match deep_tree.as_ref() {
            Some(tree) => d.explain(predicate, Ok(tree)),
            None => d.explain(predicate, fresh.as_ref().map_err(|e| format!(": {e}"))),
        };
        let explanation = d.scrub(format!(
            "{failure}; fresh state: {}: {seen}",
            truth_word(truth)
        ));
        d.check = Some(record(d, false));
        d.after = deep_tree.or(fresh.ok());
        return StepStatus::CheckFailed { explanation };
    }
}

/// Halfway through a step's wait: when the checker's read is partial and
/// cannot tell, neither on the whole tree nor on its front window, reads
/// once more through the deeper reader. The tree that proves the
/// postcondition, if any. A deeper read that still cannot tell uses up
/// `deep_left`.
fn probe_partial(
    exec: &Executor,
    app: &AppId,
    predicate: &Predicate,
    deep_left: &mut bool,
) -> Option<AxTree> {
    let tree = exec.source.snapshot(app).ok()?;
    let facts = running_facts(exec, Some(app), predicate);
    match scope::judge_scoped(predicate, &tree, &facts) {
        Truth::True => return Some(tree),
        Truth::False => return None,
        Truth::Unknown if !tree.partial || !*deep_left => return None,
        Truth::Unknown => {}
    }
    match deep_judge(exec, app, predicate) {
        Some((Truth::True, deep)) => Some(deep),
        Some((Truth::False, _)) => None,
        _ => {
            *deep_left = false;
            None
        }
    }
}

/// How long a goal is waited for on the checker's own read before a
/// partial read that cannot tell sends the wait to the deeper reader.
pub(crate) const GOAL_PARTIAL_PROBE: Duration = Duration::from_millis(200);

/// The pause between two deeper reads while a goal is waited for on them.
const DEEP_GOAL_POLL: Duration = Duration::from_millis(100);

/// Waits for a run's goal. As [`wait_check`], except that with a deeper
/// reader, when the goal has not held after [`GOAL_PARTIAL_PROBE`] and the
/// checker's read is partial and cannot tell (whole tree, then front
/// window), the rest of the wait reads through the deeper reader at once
/// instead of polling the partial read to the timeout. Only a goal proven
/// on a read passes; the verdict rules are those of [`wait_check`].
fn wait_goal(
    exec: &Executor,
    app: &AppId,
    goal: &Predicate,
    timeout: Duration,
    cancel: &CancelToken,
) -> CheckOutcome {
    if exec.deep.is_none() || free_only(goal) || timeout <= GOAL_PARTIAL_PROBE {
        return wait_check(exec, app, goal, timeout, cancel);
    }
    let start = Instant::now();
    let deadline = start + timeout;
    match wait_check(exec, app, goal, GOAL_PARTIAL_PROBE, cancel) {
        CheckOutcome::TimedOut => {}
        other => return other,
    }
    let partial_unknown = exec.source.snapshot(app).ok().is_some_and(|tree| {
        tree.partial
            && scope::judge_scoped(goal, &tree, &running_facts(exec, Some(app), goal))
                == Truth::Unknown
    });
    let left = |now: Instant| deadline.saturating_duration_since(now);
    if !partial_unknown {
        return wait_check(exec, app, goal, left(Instant::now()), cancel);
    }
    loop {
        if stop_requested(exec, cancel) {
            return CheckOutcome::Cancelled;
        }
        let read = Instant::now();
        match deep_judge(exec, app, goal) {
            Some((Truth::True, _)) => {
                return CheckOutcome::Passed {
                    app_response: read.duration_since(start),
                    feedback: read.elapsed(),
                }
            }
            Some(_) => {}
            // The deeper reader failed: the checker's own wait goes on.
            None => return wait_check(exec, app, goal, left(Instant::now()), cancel),
        }
        let now = Instant::now();
        if now >= deadline {
            return CheckOutcome::TimedOut;
        }
        thread::sleep(DEEP_GOAL_POLL.min(left(now)));
    }
}

/// The app's tree through the deeper reader, and the check judged on it
/// (whole tree, then front window). `None` without a deeper reader or when
/// its read fails.
fn deep_judge(exec: &Executor, app: &AppId, predicate: &Predicate) -> Option<(Truth, AxTree)> {
    let tree = exec.deep.as_ref()?.snapshot(app).ok()?;
    let truth = scope::judge_scoped(predicate, &tree, &running_facts(exec, Some(app), predicate));
    Some((truth, tree))
}

/// True when `action` may be delivered a second time after its check
/// timed out on an unchanged state: a late copy of the first delivery,
/// landing at any later point of the run, cannot change the end state.
/// `later` holds the actions of the route's steps after this one (`None`:
/// not known, as for a streamed plan step).
///
/// - `launch`: a running app launched again stays as it is; only when no
///   later step quits an app (a late copy would start it again).
/// - `ax_focus`: only when every later step is typed text, which leaves
///   the focus where it is (a late focus then moves nothing).
/// - `ax_set`: only as the route's last step (a late copy sets the same
///   value; before a later step it could undo that step).
///
/// Never: `open` (a link can have effects of its own, and a late reset
/// undoes the steps after it), typed text, key presses, accessibility
/// presses, menu choices, scrolls, clicks, quits and calls.
pub(crate) fn resend_is_safe(action: &StepAction, later: Option<&[StepAction]>) -> bool {
    match action {
        // A later quit of the app would be undone by a late copy.
        StepAction::Launch(_) => {
            later.is_some_and(|l| !l.iter().any(|a| matches!(a, StepAction::Quit(_))))
        }
        StepAction::AxFocus(_) => {
            later.is_some_and(|l| l.iter().all(|a| matches!(a, StepAction::Type(_))))
        }
        StepAction::AxSet { .. } => later.is_some_and(<[StepAction]>::is_empty),
        _ => false,
    }
}

/// A short name of the action's kind, for a note. Holds no text.
fn action_kind(action: &StepAction) -> &'static str {
    match action {
        StepAction::Call { .. } => "a call",
        StepAction::Open(_) => "an open",
        StepAction::Launch(_) => "a launch",
        StepAction::Quit(_) => "a quit",
        StepAction::AxPress(_) => "a press",
        StepAction::AxFocus(_) => "a focus",
        StepAction::AxSet { .. } => "a set",
        StepAction::Press(_) => "a key press",
        StepAction::Type(_) => "typed text",
        StepAction::Choose(_) => "a menu choice",
        StepAction::Scroll { .. } => "a scroll",
        StepAction::Click(_) => "a click",
        StepAction::PointerClick { .. } => "a pointer click",
        StepAction::Drag { .. } => "a drag",
        StepAction::Stroke { .. } => "a stroke",
    }
}

/// The last [`Truth`] of a check or goal on fresh state, for an
/// explanation: `false`, `unknown` (the tree was read only in part and does
/// not decide it) or `unread` (no fresh tree).
fn truth_word(truth: Option<Truth>) -> &'static str {
    match truth {
        Some(Truth::True) => "true",
        Some(Truth::False) => "false",
        Some(Truth::Unknown) => "unknown (read only in part)",
        None => "unread",
    }
}

fn send(exec: &Executor, record: &ActionRecord) {
    if let Some(r) = &exec.recorder {
        r.record(record);
    }
}

/// Why a route does not exist because of its slot values, if it does not.
fn missing_slot(steps: &[Step], slots: &SlotValues) -> Option<String> {
    let missing = |e: TemplateError| match e {
        TemplateError::MissingSlot(_) | TemplateError::MissingField { .. } => Some(e.to_string()),
        _ => None,
    };
    for step in steps {
        if let Err(e) = step.action.render(slots) {
            if let Some(reason) = missing(e) {
                return Some(reason);
            }
        }
        if let Ok(Some(p)) = step.predicate() {
            if let Err(e) = p.render(slots) {
                if let Some(reason) = missing(e) {
                    return Some(reason);
                }
            }
        }
    }
    None
}

fn finish_run(mut out: RunOutcome, status: RunStatus, start: Instant) -> RunOutcome {
    let (escalate, demote) = match &status {
        RunStatus::Done | RunStatus::DryRun | RunStatus::NotConfirmed | RunStatus::Stopped => {
            (false, false)
        }
        RunStatus::CheckFailed { .. } | RunStatus::GoalNotReached { .. } => (true, true),
        // Never escalated: a fallback could repeat the risky action.
        RunStatus::DeliveredGoalUnverified { .. } => (false, true),
        RunStatus::NoRoute => (true, false),
        RunStatus::Failed(e) if e.is_refusal() => (false, false),
        // The app is in the background: a state of the world, not a fault
        // of the routine or the tier.
        // Never to another route or tier: keys due while another app is in
        // front, or with no window to receive them, would go elsewhere; an
        // unverified copy would be launched or reached again.
        RunStatus::Failed(
            ExecError::NotFrontmost(_)
            | ExecError::WrongAppInFront(_)
            | ExecError::NoWindow(_)
            | ExecError::UnverifiedApp(_),
        ) => (false, false),
        // The routine addresses an element that is not there: it is stale.
        RunStatus::Failed(ExecError::Act(ActError::NotFound(_))) => (true, true),
        RunStatus::Failed(_) => (true, false),
    };
    out.status = status;
    out.escalate = escalate;
    out.demote = demote;
    out.elapsed = start.elapsed();
    out.count_debt();
    out
}

/// What `run_routine_inner` found out besides the outcome.
struct RunFacts {
    app: Option<AppId>,
    /// When the goal (or, without a goal, the last step) was seen done.
    done_unix_ms: Option<u64>,
    /// A risk-labelled step was delivered: the run must not be handed to a
    /// fallback that could repeat it.
    risky_delivered: bool,
    /// The goal held before anything was sent.
    goal_already_true: bool,
    /// The goal could not be read until its timeout.
    goal_unreadable: bool,
}

pub(crate) fn run_routine(
    exec: &Executor,
    routine: &Routine,
    slots: &SlotValues,
    ctx: &RunContext,
    cancel: &CancelToken,
) -> RunOutcome {
    let request_end = ctx
        .request_end_unix_ms
        .unwrap_or_else(reflex_types::now_unix_ms);
    let (mut out, facts) = run_routine_inner(exec, routine, slots, ctx, cancel);
    if facts.risky_delivered && out.escalate {
        // A risky action was delivered: escalating would hand the request
        // to another tier, which could do it a second time.
        out.escalate = false;
        out.notes.push(
            "a risk-labelled step was delivered: not escalated, so it is not repeated".to_owned(),
        );
    }
    let ok = out.status == RunStatus::Done;
    let done = facts.done_unix_ms.filter(|_| ok);
    let route_key = out.route.and_then(|r| routine.route_key(r.index));
    if is_live(exec) {
        if let (Some(r), Some(key)) = (out.route, route_key.clone()) {
            out.route_result = Some(crate::RouteResult {
                key,
                index: r.index,
                ok,
                time_to_done_ms: done.map(|d| d.saturating_sub(request_end)),
            });
        }
    }
    let skipped_steps = out
        .steps
        .iter()
        .filter(|s| s.status == StepStatus::Skipped)
        .count();
    let confirmations = out
        .steps
        .iter()
        .filter(|s| s.record.confirmation.is_some())
        .count()
        + out
            .skipped
            .iter()
            .filter(|s| s.confirmation.is_some())
            .count();
    let request = RequestRecord {
        request_id: ctx.request_id.clone(),
        request: ctx.request.clone(),
        tier: ctx.tier,
        routine: Some(ctx.routine.clone().unwrap_or_else(|| routine.id.clone())),
        app: facts.app,
        route: route_key,
        request_end_unix_ms: request_end,
        first_action_unix_ms: out.steps.iter().filter_map(|s| s.delivered_unix_ms).min(),
        done_unix_ms: done,
        steps_run: count(out.steps.len() - skipped_steps),
        steps_skipped: count(skipped_steps),
        confirmations: count(confirmations),
        ok,
        source: None,
        dry_run: out.status == RunStatus::DryRun,
        outcome: Some(
            crate::outcome::of_run(&out, facts.goal_already_true, facts.goal_unreadable).to_owned(),
        ),
    };
    if let Some(r) = &exec.recorder {
        r.record_request(&request);
    }
    out.request = Some(request);
    out
}

/// The outcome kind of a plan: dry run, else the first step that did not
/// end done or skipped, else the goal's wait, else done.
fn plan_outcome(
    exec: &Executor,
    steps: &[StepOutcome],
    goal: Option<&'static str>,
) -> &'static str {
    if !is_live(exec) {
        return crate::outcome::DRY_RUN;
    }
    if let Some(s) = steps
        .iter()
        .find(|s| !matches!(s.status, StepStatus::Done | StepStatus::Skipped))
    {
        return crate::outcome::of_step(s);
    }
    if steps.is_empty() {
        return crate::outcome::ENGINE_ERROR;
    }
    goal.unwrap_or(crate::outcome::DONE)
}

fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// Every step of `steps` as skipped, nothing delivered: the routine's goal
/// already holds.
fn skip_all(
    exec: &Executor,
    steps: &[Step],
    slots: &SlotValues,
    sc: &StepCtx<'_>,
    state: Option<&AxTree>,
) -> Vec<StepOutcome> {
    steps
        .iter()
        .enumerate()
        .map(|(i, step)| {
            let sc = StepCtx {
                index: i,
                routine: sc.routine.clone(),
                upstream: if i == 0 {
                    sc.upstream
                } else {
                    Clocks::default()
                },
                ..*sc
            };
            let mut d = Draft::new(exec, step, &sc);
            if let Ok(p) = prepare(step, slots) {
                take_slots(&mut d, step, &p.action, slots, &sc);
                d.action = p.action;
            }
            d.notes
                .push("the routine's goal already holds: skipped, nothing delivered".to_owned());
            d.before = state.cloned();
            d.finish(StepStatus::Skipped)
        })
        .collect()
}

fn run_routine_inner(
    exec: &Executor,
    routine: &Routine,
    slots: &SlotValues,
    ctx: &RunContext,
    cancel: &CancelToken,
) -> (RunOutcome, RunFacts) {
    let start = Instant::now();
    let out = RunOutcome {
        status: RunStatus::Done,
        route: None,
        skipped: Vec::new(),
        steps: Vec::new(),
        elapsed: Duration::ZERO,
        escalate: false,
        demote: false,
        unchecked: 0,
        model_checked: 0,
        route_result: None,
        request: None,
        notes: Vec::new(),
    };
    let mut facts = RunFacts {
        app: None,
        done_unix_ms: None,
        risky_delivered: false,
        goal_already_true: false,
        goal_unreadable: false,
    };
    let fatal: Vec<String> = routine
        .validate()
        .into_iter()
        .filter(|i| i.fatal)
        .map(|i| i.message)
        .collect();
    if !fatal.is_empty() {
        let status = RunStatus::Failed(ExecError::InvalidRoutine(fatal));
        return (finish_run(out, status, start), facts);
    }
    if let Err(e) = preflight(exec) {
        return (finish_run(out, RunStatus::Failed(e), start), facts);
    }
    let app = target_app(exec, ctx, Some(routine));
    facts.app = app.clone();
    if is_live(exec) && app.is_none() {
        let status = RunStatus::Failed(ExecError::NoTargetApp);
        return (finish_run(out, status, start), facts);
    }
    let mut out = out;
    if is_live(exec) {
        if let Some(note) = wait_main_window(exec, app.as_ref(), cancel) {
            out.notes.push(note);
        }
    }
    // Validation refuses a goal that does not parse. The goal is rendered
    // with the slot values before it is evaluated; a goal that cannot be
    // rendered is refused before anything is delivered.
    let goal = match routine.goal_predicate().and_then(Result::ok) {
        Some(g) => match g.render(slots) {
            Ok(g) => Some(g),
            Err(e) => {
                let status = RunStatus::Failed(ExecError::Render(e));
                return (finish_run(out, status, start), facts);
            }
        },
        None => None,
    };
    let named_app = ctx.app.is_some() || routine.valid_for.is_some();
    // Judged before anything reads the app's tree.
    let background = in_background(exec, app.as_ref());
    let secure_slots: Vec<String> = routine
        .slots
        .iter()
        .filter(|(_, spec)| spec.secure)
        .map(|(n, _)| n.clone())
        .collect();
    // Slots that say where an action lands (a person, a channel, a file),
    // shown in a risky step's confirmation. Free text and numbers are not.
    let target_slots: Vec<String> = routine
        .slots
        .iter()
        .filter(|(_, spec)| !spec.secure && !matches!(spec.ty, SlotType::String | SlotType::Number))
        .map(|(n, _)| n.clone())
        .collect();
    let routine_id = ctx.routine.clone().or_else(|| Some(routine.id.clone()));
    let mut upstream = Some(ctx.upstream);
    let run_state = RunState::default();

    // The goal is evaluated before anything is done. When it already
    // holds, the first route that exists is reported with every step
    // skipped.
    // A route with an `always` step creates something each time: the goal
    // holding before it says nothing about the new thing, so it runs.
    let has_always = routine
        .routes
        .iter()
        .any(|r| r.steps().iter().any(|s| s.always));
    if let (Some(goal), false) = (&goal, has_always) {
        // Answered without a full tree when the quick path can; otherwise
        // read once (and, in a dry run, shared with the steps).
        let (proven, tree) = match quick_truth(exec, app.as_ref(), goal) {
            Some(Truth::True) => (true, None),
            Some(Truth::False) => (false, None),
            // A goal no fast read settles is read in full: a routine that
            // toggles must not run when its goal already holds.
            _ => {
                let tree = observe_in(exec, app.as_ref(), &run_state);
                (proven_now(exec, app.as_ref(), goal, tree.as_ref()), tree)
            }
        };
        // Only a proven goal skips the routine; unknown runs it. A goal
        // that needs no tree (`!running(x)`, the app not running) is judged
        // without one.
        if proven {
            let first = route_order(routine, ctx, background)
                .into_iter()
                .find(|&i| missing_slot(&routine.routes[i].steps(), slots).is_none());
            if let Some(index) = first {
                let route = &routine.routes[index];
                let sc = StepCtx {
                    ctx,
                    app: app.as_ref(),
                    routine: routine_id.clone(),
                    index: 0,
                    rung: route.rung(),
                    upstream: ctx.upstream,
                    pace_after: false,
                    no_pace_when_checked: false,
                    may_skip: true,
                    secure_slots: &secure_slots,
                    target_slots: &target_slots,
                    named_app,
                    run: &run_state,
                    reversible: routine.reversible,
                    route: Some(index),
                };
                out.steps = skip_all(
                    exec,
                    &with_call_risk(route.steps()),
                    slots,
                    &sc,
                    tree.as_ref(),
                );
                // A quit whose goal already holds (the app is not running)
                // may still have a launch of the app in flight: neutralized,
                // and the app must stay gone for the settle.
                let mut came_back = None;
                let steps = with_call_risk(route.steps());
                for (o, step) in out.steps.iter_mut().zip(&steps) {
                    settle_quit(exec, step, slots, &sc, cancel, o);
                    match &o.status {
                        StepStatus::CheckFailed { explanation } => {
                            came_back.get_or_insert_with(|| RunStatus::CheckFailed {
                                explanation: explanation.clone(),
                            });
                        }
                        StepStatus::Stopped => {
                            came_back.get_or_insert(RunStatus::Stopped);
                        }
                        StepStatus::NotConfirmed => {
                            came_back.get_or_insert(RunStatus::NotConfirmed);
                        }
                        StepStatus::Failed(e) => {
                            came_back.get_or_insert_with(|| RunStatus::Failed(e.clone()));
                        }
                        _ => {}
                    }
                }
                for o in &out.steps {
                    send(exec, &o.record);
                }
                if let Some(status) = came_back {
                    out.route = Some(RouteUsed {
                        index,
                        rung: route.rung(),
                    });
                    return (finish_run(out, status, start), facts);
                }
                out.route = Some(RouteUsed {
                    index,
                    rung: route.rung(),
                });
            }
            facts.done_unix_ms = Some(reflex_types::now_unix_ms());
            facts.goal_already_true = true;
            out.notes.push(GOAL_ALREADY_TRUE.to_owned());
            return (finish_run(out, RunStatus::Done, start), facts);
        }
    }

    // Text revealed into a secure or unknown target by this run, hidden
    // from the goal's explanation.
    let mut secrets: Vec<String> = Vec::new();
    let order = route_order(routine, ctx, background);
    // A launch or an open was sent in this run: the goal waits for a cold
    // app start ([`default_check_timeout`]).
    let mut launched = false;
    'routes: for (pos, &index) in order.iter().enumerate() {
        // A later route exists to fall back to.
        let more = pos + 1 < order.len();
        let route = &routine.routes[index];
        let rung = route.rung();
        let steps = with_call_risk(route.steps());
        if let Some(reason) = missing_slot(&steps, slots) {
            out.skipped.push(RouteSkip {
                index,
                rung,
                reason: SkipReason::MissingSlot(reason),
                confirmation: None,
            });
            continue;
        }
        let last = steps.len().saturating_sub(1);
        let route_start = out.steps.len();
        for (i, step) in steps.iter().enumerate() {
            // Before a risk-labelled step no step is skipped: a loose
            // postcondition (a title that `contains`, a window that exists)
            // can hold for another conversation, and the risky step would
            // then act there. Earlier steps are reversible navigation;
            // running them again is safe.
            let risky_later = steps[i + 1..].iter().any(|s| s.risk.is_some());
            let sc = StepCtx {
                ctx,
                app: app.as_ref(),
                routine: routine_id.clone(),
                index: i,
                rung,
                upstream: upstream.unwrap_or_default(),
                pace_after: i < last,
                no_pace_when_checked: false,
                may_skip: !risky_later,
                secure_slots: &secure_slots,
                target_slots: &target_slots,
                named_app,
                run: &run_state,
                reversible: routine.reversible,
                route: Some(index),
            };
            *run_state.later.borrow_mut() =
                Some(steps[i + 1..].iter().map(|s| s.action.clone()).collect());
            let outcome = execute(exec, step, slots, &sc, cancel);
            if outcome.deliveries > 0 {
                run_state.delivered();
                if matches!(step.action, StepAction::Launch(_) | StepAction::Open(_)) {
                    launched = true;
                }
            }
            if i == 0 {
                let unsupported = match &outcome.status {
                    StepStatus::Failed(ExecError::Act(ActError::Unsupported(why))) => {
                        Some(why.clone())
                    }
                    StepStatus::Failed(e @ ExecError::ClickDisabled) => Some(e.to_string()),
                    _ => None,
                };
                if let Some(why) = unsupported {
                    // The route's first action had no effect: the route does
                    // not exist. Nothing was delivered, so falling through
                    // repeats nothing. A confirmation given for it is not
                    // carried to the next route: that route's action is a
                    // different one and is confirmed on its own.
                    out.skipped.push(RouteSkip {
                        index,
                        rung,
                        reason: SkipReason::Unsupported(why),
                        confirmation: outcome.record.confirmation.clone(),
                    });
                    continue 'routes;
                }
            }
            if let Some(why) =
                unusable(&outcome, step, &steps[..i], facts.risky_delivered).filter(|_| more)
            {
                // A later step's element is missing or stayed disabled, and
                // nothing of it was sent: the earlier steps are reversible
                // navigation (no risk label), so the next route may run them
                // again. Their records stay sent; the run reports the route
                // that ran. The goal still decides success.
                out.steps.truncate(route_start);
                out.notes.push(format!(
                    "route {} gave up at step {i}: {why}; trying the next route",
                    routine
                        .route_key(index)
                        .unwrap_or_else(|| index.to_string())
                ));
                out.skipped.push(RouteSkip {
                    index,
                    rung,
                    reason: SkipReason::Unusable(why),
                    confirmation: outcome.record.confirmation.clone(),
                });
                out.route = None;
                continue 'routes;
            }
            out.route = Some(RouteUsed { index, rung });
            if step.risk.is_some() && outcome.deliveries > 0 {
                facts.risky_delivered = true;
            }
            if outcome.redacted {
                if let Ok(rendered) = step.action.render(slots) {
                    secrets.extend(secrets_of(&step.action, &rendered, slots));
                }
            }
            send(exec, &outcome.record);
            upstream = None;
            let status = outcome.status.clone();
            out.steps.push(outcome);
            let end = match status {
                StepStatus::Done | StepStatus::DryRun | StepStatus::Skipped => continue,
                StepStatus::NotConfirmed => RunStatus::NotConfirmed,
                StepStatus::CheckFailed { explanation } => RunStatus::CheckFailed { explanation },
                StepStatus::Failed(e) => RunStatus::Failed(e),
                StepStatus::Stopped => RunStatus::Stopped,
            };
            return (finish_run(out, end, start), facts);
        }
        if !is_live(exec) {
            return (finish_run(out, RunStatus::DryRun, start), facts);
        }
        // The goal, when declared, decides: its passing ends time-to-done.
        let end = match (&goal, &app) {
            (Some(goal), Some(app)) => {
                // After a launch or an open was sent, the app may still be
                // starting cold: the goal waits as long as such a step.
                let timeout = if launched {
                    exec.config
                        .launch_check_timeout
                        .max(exec.config.check_timeout)
                } else {
                    exec.config.check_timeout
                };
                match wait_goal(exec, app, goal, timeout, cancel) {
                    CheckOutcome::Passed { .. } if run_state.timed_out.get() => {
                        let done = reflex_types::now_unix_ms();
                        match settled_goal(exec, app, goal, cancel, &mut out.notes) {
                            Ok(()) => {
                                facts.done_unix_ms = Some(done);
                                RunStatus::Done
                            }
                            Err(explanation) if facts.risky_delivered => {
                                RunStatus::DeliveredGoalUnverified { explanation }
                            }
                            Err(explanation) => RunStatus::GoalNotReached { explanation },
                        }
                    }
                    CheckOutcome::Passed { .. } => {
                        facts.done_unix_ms = Some(reflex_types::now_unix_ms());
                        RunStatus::Done
                    }
                    CheckOutcome::Cancelled => RunStatus::Stopped,
                    other => 'goal: {
                        facts.goal_unreadable = matches!(
                            &other,
                            CheckOutcome::Error(e) if heals_by_waiting(e)
                        );
                        let fresh = exec.source.snapshot(app);
                        let truth = fresh.as_ref().ok().map(|t| {
                            reflex_ax::judge_knowing(goal, t, &running_facts(exec, Some(app), goal))
                        });
                        // Unread, a front-only goal is still judged
                        // without the tree.
                        if fresh.is_err() && tree_free(exec, app, goal) == Truth::True {
                            facts.done_unix_ms = Some(reflex_types::now_unix_ms());
                            break 'goal RunStatus::Done;
                        }
                        if let Ok(tree) = &fresh {
                            // One fresh read before the failure is final;
                            // only a proven goal holds.
                            if truth == Some(Truth::True) {
                                facts.done_unix_ms = Some(reflex_types::now_unix_ms());
                                break 'goal RunStatus::Done;
                            }
                            if tree.partial {
                                out.notes.push(
                                    "partial: the goal's fresh read was incomplete, so its \
                                     failure is not confirmed on a full tree"
                                        .to_owned(),
                                );
                            }
                        }
                        let seen = match &fresh {
                            Ok(tree) => goal_explanation(&out, &secrets, goal, tree),
                            Err(e) => format!("the tree could not be read: {e}"),
                        };
                        let explanation = format!(
                            "goal {}; fresh state: {}: {seen}",
                            describe_check(&other),
                            truth_word(truth)
                        );
                        if facts.risky_delivered {
                            // The risky action may have happened: the run
                            // is never handed to a fallback that could
                            // repeat it.
                            RunStatus::DeliveredGoalUnverified { explanation }
                        } else {
                            RunStatus::GoalNotReached { explanation }
                        }
                    }
                }
            }
            _ => {
                facts.done_unix_ms = Some(reflex_types::now_unix_ms());
                RunStatus::Done
            }
        };
        return (finish_run(out, end, start), facts);
    }
    (finish_run(out, RunStatus::NoRoute, start), facts)
}

/// The longest settle before a goal is read once more ([`settled_goal`]).
pub(crate) const SETTLE_CAP: Duration = Duration::from_millis(500);

/// After a run in which a step's first check timed out, the goal that
/// passed is read once more after a settle (the check timeout, at most
/// [`SETTLE_CAP`]): an input applied late may land after a later step and
/// undo it. `Err` with an explanation when the goal is not proven then.
fn settled_goal(
    exec: &Executor,
    app: &AppId,
    goal: &Predicate,
    cancel: &CancelToken,
    notes: &mut Vec<String>,
) -> Result<(), String> {
    let settle = exec.config.check_timeout.min(SETTLE_CAP);
    let started = Instant::now();
    while started.elapsed() < settle {
        if cancel.is_cancelled() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10).min(settle));
    }
    let mut truth = truth_now(exec, Some(app), goal);
    // A partial read that cannot tell is read again through the deeper
    // reader, as the goal's own wait does ([`wait_goal`]).
    if truth == Truth::Unknown
        && exec
            .source
            .snapshot(app)
            .is_ok_and(|t| scope::partial_where_it_matters(&t))
    {
        if let Some((t, _)) = deep_judge(exec, app, goal) {
            truth = t;
        }
    }
    notes.push(format!(
        "a check timed out in this run: the goal was read again after {} ms: {}",
        settle.as_millis(),
        truth_word(Some(truth))
    ));
    if truth == Truth::True {
        Ok(())
    } else {
        Err(format!(
            "the goal held, but after a settle of {} ms it is {}: an input may have been applied late",
            settle.as_millis(),
            truth_word(Some(truth))
        ))
    }
}

/// A running app that shows no main window yet (a hidden launch by
/// PREPARE may show only a splash window, or none, for seconds) is not
/// ready: wait for one, at most the check timeout. Returns a note when the
/// wait happened. Nothing is waited for when the app is not running (a
/// `launch` step starts it) or when the sink cannot tell.
fn wait_main_window(exec: &Executor, app: Option<&AppId>, cancel: &CancelToken) -> Option<String> {
    let (apps, app) = (exec.apps.as_ref()?, app?);
    if !apps.is_running(app).unwrap_or(false) {
        return None;
    }
    if apps.has_main_window(app).ok().flatten() != Some(false) {
        return None;
    }
    let started = Instant::now();
    while started.elapsed() < exec.config.check_timeout {
        if stop_requested(exec, cancel) {
            return Some("stopped while waiting for the app's main window".to_owned());
        }
        thread::sleep(exec.config.poll);
        if apps.has_main_window(app).ok().flatten() != Some(false) {
            return Some(format!(
                "waited {} ms for the app's main window",
                started.elapsed().as_millis()
            ));
        }
    }
    Some(format!(
        "the app showed no main window within {} ms; the steps ran anyway",
        exec.config.check_timeout.as_millis()
    ))
}

/// The routes to try, in order: the caller's order when given (indexes out
/// of range or repeated dropped), else by time-to-done.
///
/// When the target app is not in front, the cheapest route from there goes
/// first among the routes with no proven time-to-done: a route that only
/// sends keys after bringing the app forward before one that presses an
/// element. An app just brought forward keeps its menu items disabled for
/// about a second after they were read in the background, and ignores a
/// press on them; a shortcut is answered at once. Proven routes keep their
/// measured order ahead of the rest, and API and link routes stay ahead of
/// UI routes. In front, the order is unchanged.
fn route_order(routine: &Routine, ctx: &RunContext, background: bool) -> Vec<usize> {
    let mut order = given_order(routine, ctx);
    if background {
        let proven = |i: usize| {
            routine
                .route_key(i)
                .and_then(|k| routine.stats.routes.get(&k))
                .and_then(reflex_types::RouteStats::proven_ms)
                .is_some()
        };
        // Stable: equal keys keep the given order.
        order.sort_by_key(|&i| {
            let route = &routine.routes[i];
            if proven(i) {
                0
            } else if route.rung() <= Rung::Link {
                1
            } else if !route.steps().iter().any(|s| is_press(&s.action)) {
                2
            } else {
                3
            }
        });
    }
    order
}

/// True when the target app is known not to be in front, judged without
/// reading its tree (a background read of the menus is what leaves them
/// disabled once the app comes forward). Unknown keeps the given order.
fn in_background(exec: &Executor, app: Option<&AppId>) -> bool {
    app.is_some_and(|a| tree_free(exec, a, &Predicate::Frontmost(a.clone())) == Truth::False)
}

fn given_order(routine: &Routine, ctx: &RunContext) -> Vec<usize> {
    match &ctx.route_order {
        Some(order) => {
            let mut seen = Vec::new();
            for &i in order {
                if i < routine.routes.len() && !seen.contains(&i) {
                    seen.push(i);
                }
            }
            seen
        }
        None => routine.routes_by_time_to_done(),
    }
}

/// Why a step after the first leaves its route for the next one: it presses
/// an element that is not there or stayed disabled, nothing of it was sent,
/// and no earlier step of the route carries a risk label (nor was a risky
/// step delivered in this run).
fn unusable(
    outcome: &StepOutcome,
    step: &Step,
    before: &[Step],
    risky_delivered: bool,
) -> Option<String> {
    if !is_press(&step.action)
        || outcome.deliveries > 0
        || risky_delivered
        || step.risk.is_some()
        || before.iter().any(|s| s.risk.is_some())
    {
        return None;
    }
    match &outcome.status {
        StepStatus::Failed(ExecError::Act(ActError::NotFound(what))) => {
            Some(format!("{what} is not there"))
        }
        StepStatus::Failed(ExecError::Act(ActError::Unsupported(why))) => Some(why.clone()),
        _ => None,
    }
}

/// What a run reports when its goal held before anything was done.
pub(crate) const GOAL_ALREADY_TRUE: &str = "goal already true, nothing sent";

/// Why the goal does not hold. When a step of the run revealed text into a
/// secure or unknown target, the goal is printed with every operand holding
/// one of `secrets` hidden (and every value operand), and the values on
/// screen are not described.
fn goal_explanation(
    out: &RunOutcome,
    secrets: &[String],
    goal: &Predicate,
    tree: &AxTree,
) -> String {
    if !out.steps.iter().any(|s| s.redacted) {
        return reflex_ax::explain(goal, tree);
    }
    let secrets: Vec<&str> = secrets.iter().map(String::as_str).collect();
    format!(
        "expected {}; values on screen are not shown after writing into a secure or unknown \
         target",
        goal.redacted_of(&secrets)
    )
}

fn describe_check(outcome: &CheckOutcome) -> String {
    match outcome {
        CheckOutcome::Passed { .. } => "held".to_owned(),
        CheckOutcome::TimedOut => "did not hold in time".to_owned(),
        CheckOutcome::Cancelled => "check cancelled".to_owned(),
        CheckOutcome::Error(e) => format!("could not be checked ({e})"),
    }
}

pub(crate) fn run_step(
    exec: &Executor,
    step: &Step,
    slots: &SlotValues,
    ctx: &RunContext,
    index: usize,
    cancel: &CancelToken,
) -> StepOutcome {
    let app = target_app(exec, ctx, None);
    let run_state = RunState::default();
    let step = &with_call_risk(vec![step.clone()])[0];
    let sc = StepCtx {
        ctx,
        app: app.as_ref(),
        routine: ctx.routine.clone(),
        index,
        rung: step.action.rung(),
        upstream: ctx.upstream,
        pace_after: true,
        no_pace_when_checked: ctx.tier == reflex_types::Tier::Plan,
        may_skip: false,
        secure_slots: &[],
        target_slots: &[],
        named_app: ctx.app.is_some(),
        run: &run_state,
        reversible: false,
        route: None,
    };
    let refusal = preflight(exec)
        .err()
        .or_else(|| (is_live(exec) && app.is_none()).then_some(ExecError::NoTargetApp));
    if let Some(e) = refusal {
        // Nothing was attempted, so nothing is recorded.
        return Draft::new(exec, step, &sc).finish(StepStatus::Failed(e));
    }
    let outcome = execute(exec, step, slots, &sc, cancel);
    send(exec, &outcome.record);
    outcome
}

pub(crate) fn finish_plan(
    exec: &Executor,
    ctx: &RunContext,
    steps: &[StepOutcome],
    goal: Option<&Predicate>,
    cancel: &CancelToken,
) -> RequestRecord {
    let request_end = ctx
        .request_end_unix_ms
        .unwrap_or_else(reflex_types::now_unix_ms);
    let app = target_app(exec, ctx, None);
    let steps_ok = !steps.is_empty()
        && steps
            .iter()
            .all(|s| matches!(s.status, StepStatus::Done | StepStatus::Skipped));
    let mut goal_outcome = None;
    let done = match (is_live(exec) && steps_ok, goal, &app) {
        (false, _, _) => None,
        (true, Some(goal), Some(app)) => {
            let waited = wait_goal(exec, app, goal, exec.config.check_timeout, cancel);
            let done = waited.passed().then(reflex_types::now_unix_ms);
            goal_outcome = Some(match waited {
                CheckOutcome::Passed { .. } => crate::outcome::DONE,
                CheckOutcome::Cancelled => crate::outcome::STOPPED,
                CheckOutcome::Error(e) if heals_by_waiting(&e) => crate::outcome::APP_UNREACHABLE,
                CheckOutcome::Error(AxError::NotTrusted) => crate::outcome::PERMISSION,
                _ => crate::outcome::CHECK_FAILED,
            });
            done
        }
        // A goal with no app to read cannot be checked.
        (true, Some(_), None) => None,
        (true, None, _) => Some(reflex_types::now_unix_ms()),
    };
    let skipped = steps
        .iter()
        .filter(|s| s.status == StepStatus::Skipped)
        .count();
    let request = RequestRecord {
        request_id: ctx.request_id.clone(),
        request: ctx.request.clone(),
        tier: ctx.tier,
        routine: ctx.routine.clone(),
        app,
        route: None,
        request_end_unix_ms: request_end,
        first_action_unix_ms: steps.iter().filter_map(|s| s.delivered_unix_ms).min(),
        done_unix_ms: done,
        steps_run: count(steps.len() - skipped),
        steps_skipped: count(skipped),
        confirmations: count(
            steps
                .iter()
                .filter(|s| s.record.confirmation.is_some())
                .count(),
        ),
        ok: done.is_some(),
        source: None,
        dry_run: !is_live(exec),
        outcome: Some(plan_outcome(exec, steps, goal_outcome).to_owned()),
    };
    if let Some(r) = &exec.recorder {
        r.record_request(&request);
    }
    request
}

#[cfg(test)]
mod effective_risk_tests {
    use super::*;
    use std::collections::BTreeMap;

    fn call(name: &str) -> StepAction {
        StepAction::Call {
            name: name.to_owned(),
            args: BTreeMap::new(),
        }
    }

    #[test]
    fn a_blank_or_weaker_label_never_replaces_a_calls_own_risk() {
        for name in ["window.close", "system.sleep"] {
            let own = crate::system::action_risk(&call(name)).expect("risky call");
            for declared in [None, Some(""), Some("  "), Some("menu")] {
                assert_eq!(
                    effective_risk(declared, &call(name)).as_deref(),
                    Some(own),
                    "{name} {declared:?}"
                );
            }
        }
    }

    #[test]
    fn a_blank_label_on_a_plain_step_is_no_label() {
        let press = StepAction::Press("cmd+w".to_owned());
        assert_eq!(effective_risk(Some(" "), &press), None);
        assert_eq!(
            effective_risk(Some("send"), &press).as_deref(),
            Some("send")
        );
    }
}

#[cfg(test)]
mod judged_label_tests {
    use super::*;

    fn row_with(value: &str) -> AxNode {
        let mut field = AxNode::new("TextField");
        field.value = Some(value.into());
        let mut row = AxNode::new("Row");
        row.children.push(field);
        let mut root = AxNode::new("Application");
        root.children.push(row);
        root
    }

    #[test]
    fn a_name_matched_by_value_is_in_the_identity_and_never_printed() {
        let sel = Selector {
            title_contains: Some("Bench".into()),
            ..Selector::role("TextField")
        };
        let a = judged_label(&row_with("Bench box"), &[0, 0], Some(&sel));
        let b = judged_label(&row_with("Bench old box"), &[0, 0], Some(&sel));
        assert!(a.is_some() && b.is_some());
        assert_ne!(a, b, "another name is another target");
        let printed = format!("{a:?}");
        assert!(!printed.contains("Bench"), "{printed}");
        assert!(printed.contains(REDACTED), "{printed}");
    }

    #[test]
    fn a_node_matched_by_its_title_has_no_judged_label() {
        let mut root = row_with("Bench box");
        root.children[0].children[0].title = Some("Name".into());
        let sel = Selector::role("TextField").with_title("Name");
        assert_eq!(judged_label(&root, &[0, 0], Some(&sel)), None);
        assert_eq!(judged_label(&root, &[0, 0], None), None);
    }
}

#[cfg(test)]
mod hit_test_tests {
    use super::*;
    use crate::HitElement;

    const SNAP: reflex_types::NodeFrame = reflex_types::NodeFrame {
        x: 100,
        y: 200,
        w: 80,
        h: 20,
    };

    fn live(dx: f64) -> reflex_ax::Frame {
        reflex_ax::Frame {
            x: 100.0 + dx,
            y: 200.0,
            w: 80.0,
            h: 20.0,
        }
    }

    fn hit(role: &str, title: Option<&str>) -> HitElement {
        HitElement {
            role: format!("AX{role}"),
            title: title.map(str::to_owned),
            ..HitElement::default()
        }
    }

    fn button(title: Option<&str>) -> AxNode {
        let mut b = AxNode::new("Button");
        b.title = title.map(str::to_owned);
        b
    }

    #[test]
    fn a_labelled_node_matches_on_role_and_label() {
        let b = button(Some("Bench tab"));
        assert!(hit_is(&hit("Button", Some("Bench tab")), &b, &b));
        assert!(!hit_is(&hit("Button", Some("Other")), &b, &b));
        assert!(!hit_is(&hit("Link", Some("Bench tab")), &b, &b));
    }

    #[test]
    fn a_secure_element_or_an_unread_title_never_matches() {
        let b = button(Some("Bench tab"));
        let mut h = hit("Button", Some("Bench tab"));
        h.secure = true;
        assert!(!hit_is(&h, &b, &b));
        let mut h = hit("Button", None);
        h.title_unread = true;
        let unlabeled = button(None);
        assert!(!hit_is(&h, &unlabeled, &unlabeled));
    }

    #[test]
    fn an_unlabelled_node_is_never_matched_on_its_role_alone() {
        let b = button(None);
        assert!(!hit_is(&hit("Button", None), &b, &b));
    }

    #[test]
    fn an_unlabelled_node_matches_on_its_identifier() {
        let mut b = button(None);
        b.identifier = Some("bench-go".into());
        let mut h = hit("Button", None);
        h.identifier = Some("bench-go".into());
        assert!(hit_is(&h, &b, &b));
        h.identifier = Some("bench-stop".into());
        assert!(!hit_is(&h, &b, &b));
        h.identifier = None;
        assert!(!hit_is(&h, &b, &b), "an identifier the hit lacks");
    }

    #[test]
    fn an_unlabelled_node_matches_on_its_frame_and_not_on_a_moved_one() {
        let mut b = button(None);
        b.frame = Some(SNAP);
        let mut h = hit("Button", None);
        h.frame = Some(live(1.0));
        assert!(hit_is(&h, &b, &b));
        h.frame = Some(live(40.0));
        assert!(!hit_is(&h, &b, &b));
        // A labelled node whose frame moved is refused too.
        let mut t = button(Some("Bench tab"));
        t.frame = Some(SNAP);
        let mut h = hit("Button", Some("Bench tab"));
        h.frame = Some(live(40.0));
        assert!(!hit_is(&h, &t, &t));
    }

    #[test]
    fn an_unlabelled_node_matches_on_its_value_read_as_a_name() {
        let mut f = AxNode::new("TextField");
        f.value = Some("Bench box".into());
        let view = f.clone();
        let mut h = hit("TextField", None);
        h.value = Some("Bench box".into());
        assert!(hit_is(&h, &view, &f));
        h.value = Some("Bench other".into());
        assert!(!hit_is(&h, &view, &f));
    }

    #[test]
    fn only_passive_untitled_parts_may_sit_over_the_node() {
        let b = button(Some("Bench tab"));
        assert!(passive_over(&hit("StaticText", Some("Bench tab")), &b));
        assert!(passive_over(&hit("Image", None), &b));
        assert!(passive_over(&hit("Group", None), &b));
        assert!(!passive_over(&hit("Group", Some("Panel")), &b));
        for role in [
            "Button",
            "Link",
            "CheckBox",
            "RadioButton",
            "MenuButton",
            "PopUpButton",
            "MenuItem",
            "TextField",
            "TextArea",
            "ComboBox",
            "Slider",
        ] {
            assert!(!passive_over(&hit(role, None), &b), "{role}");
        }
        let mut secure = hit("StaticText", None);
        secure.secure = true;
        assert!(!passive_over(&secure, &b));
        let mut unread = hit("Image", None);
        unread.title_unread = true;
        assert!(!passive_over(&unread, &b));
    }

    #[test]
    fn a_passive_part_must_be_under_the_node_when_the_snapshot_read_its_children() {
        let mut b = button(Some("Bench tab"));
        b.children.push(AxNode::new("Image"));
        assert!(passive_over(&hit("Image", None), &b));
        assert!(!passive_over(&hit("StaticText", None), &b));
    }
}
