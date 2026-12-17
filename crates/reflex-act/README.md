# reflex-act

The Reflex executor. It carries out a routine, or a stream of tier 3 plan
steps, and owns the policy around every action: the actuation ladder, the
execution mode, the safety gate and confirmations, the kill switch, the
deterministic check, recovery, records and pacing. An `InputSink` only
delivers input.

The core (`Executor`) is platform-neutral and is built from trait objects
(`InputSink`, `AxSource`, `Checker`, `SafetyGate`, `Confirmer`, `KillSwitch`,
optional `Recorder`). It is `Send + Sync`. The macOS parts (`mac::MacInput`,
`mac::MacKillSwitch`) compile only on macOS.

## Entry points

- `Executor::run_routine(routine, slots, ctx, cancel) -> RunOutcome`. Tries
  the routes in `Routine::routes_by_time_to_done` order (routes proven
  fastest first, then the ladder) and uses the first that exists. A route does not exist when a slot value it needs is missing
  (for example `{person.user_id}` when the slot is plain text), checked for
  every step before anything runs, or when the sink answers `Unsupported` to
  its first action. Once the first action has been delivered the run is
  committed to that route: a later failure never switches routes. A routine
  with a fatal `validate()` issue is refused. `Routine::status` is not looked
  at; the caller decides about shadow routines.
- `Executor::run_step(step, slots, ctx, index, cancel) -> StepOutcome` for a
  streamed step, and `run_plan_step(plan_step, ctx, index, cancel)`, which
  also returns the `Feedback` for the planner.
- `Executor::finish_plan(ctx, steps, goal, cancel) -> RequestRecord` ends a
  streamed plan: waits for the goal (when given, live modes only) and sends
  the request record.
- `Executor::prepare(&mut Preparation, PrepareFor)` and
  `Executor::release(Preparation)`: PREPARE, see below.
- `StepOutcome::to_trace_step(&PlanStep)` builds the learner's `TraceStep`
  (trees before and after, check record, clocks). When the step was
  redacted, its slot values and its expectation are redacted too.

## The step engine, in order

1. **Stop.** The stop key or the cancel token ends the step (`Stopped`). In
   drive mode the engine waits while the user was active within 500 ms
   (configurable), re-checking stop and cancel, and reports that wait
   separately (`user_pause`) so it stays out of `dispatch_us`.
2. **Render** the action and the postcondition with the slot values. A
   render error fails the step and is not retried.
3. **Observe and resolve.** Snapshot the target app (in dry run too, when
   the source is trusted). One resolver (`src/resolve.rs`, the semantics of
   `AxNode::find_path`) finds where the action lands: the addressed node
   for `ax_press`, `ax_focus`, `ax_set` and `click`, the focused node for
   `type` and `press`, the row with that title for `choose`. The gate is
   given what is true: the node's role and secure state, and no label
   unless it is known. A `press` with no snapshot or no focused node reaches
   the gate with role `None`, never a guess. `space` carries the focused
   control's title as label only on a button-like role. `return` and
   `enter` press the window's default button (`AXDefaultButton`), which the
   tree does not hold yet, so their label is always `None` and the gate's
   `submit:unknown-effect` applies.
4. **Refuse before the gate**, nothing delivered, in this order:
   - In a live mode, an element action (`ax_press`, `ax_focus`, `ax_set`,
     `click`, `choose`) whose target is not in the snapshot, or with no
     snapshot, fails as `NotFound`. When the tree is partial
     (`AxTree::partial`: a node, depth or time limit, or an unreadable
     subtree) it fails as `ExecError::TargetUnknown` instead: unknown, not
     absent, so the routine is not demoted. Dry run reports it with
     `StepOutcome::unresolved` and a note.
   - Text with a control character (`char::is_control`), after rendering,
     fails as `Invalid`: always for `type`; for `ax_set` except `\n` into a
     multi-line text area (role `TextArea`, from the platform's
     `AXTextArea`; an unknown role counts as single-line). The error names
     the code point, never the text.
   - In drive mode, `press`, `type`, `scroll` and `click` reach whatever app
     is frontmost, so they fail with `ExecError::NotFrontmost` unless the
     snapshot says the target is frontmost. No snapshot counts as not
     frontmost. The engine never activates the app on its own: activation
     is an action with effects of its own and must be an earlier, gated
     step.
5. **Gate.** `SafetyGate::assess_in(input, &GateContext)`, with where the
   target lives, from the same path walk as the dialog text:
   `in_web_area` is `Some(true)` when the target or an ancestor has a
   `WebArea` role, `Some(false)` only when the target was found in a tree
   read whole, else `None`; `bundle_id` is the tree's app when it reads as
   a bundle identifier; a short name (the macOS reader names a registered
   app `textedit`, `notes`) is turned into its bundle id by the executor's
   `AppControl::bundle_id`, and gives `None` only when that does not know
   it or answers no reverse-DNS id. A gate that does not
   implement `assess_in` falls back to `assess`; `WordGate` classifies the
   surface (`Surface::classify`), and its native-only rules (full read,
   text edit) apply only when both facts are known and native. Unknown
   asks (tests/gate_context.rs). On `Confirm` in a live mode the
   `Confirmer` is asked with a short sentence; written text, and a key press
   that types a character, is redacted when the target is secure or
   unknown. No means `NotConfirmed`: nothing is delivered, the routine
   stops, nothing escalates or demotes. Dry run records the decision and
   never asks. A confirmation belongs to its step: a route that was
   confirmed and then turned out not to exist does not lend it to the next
   route, which asks for its own action.
6. **Re-check right before delivery.** After the confirmation (and any
   user-activity wait), for every action whose effect depends on the screen
   (an element target, the focused node, or drive-mode input), the engine
   takes a fresh snapshot, resolves the target again and compares its
   identity with what the gate judged: path, role, title, identifier,
   secure, enabled, frontmost, the dialog text, and the process the tree
   was read from (`AxTree::pid`). If anything differs, the gate runs again
   on the fresh state and asks again when it says so. After
   `ExecConfig::max_regates` (3) such rounds the step is `Stopped`. The
   extra snapshot time goes to `observation_us`, not `dispatch_us`;
   `StepOutcome::regates` counts the rounds.
7. **Deliver.** Dry run never calls the sink. Background calls
   `perform(app, action, true)`, drive `perform(app, action, false)`. An
   element action is handed to the sink with a pinned selector: the gated
   node's exact role, title and identifier plus its index among matches,
   so a sink using `find` semantics can only act on the node the gate
   judged. The gated tree's process id goes with each delivery (a
   crate-internal per-call value, `src/delivery.rs`; the `InputSink` trait
   is unchanged), and `MacInput` acts on that process only.
8. **Check.** A predicate is waited for with the step's `timeout_ms` or 2000
   ms (configurable). The stop key also cuts the wait short. An unchecked
   step is recorded with kind `unchecked`; a step that declares
   `check: model` is recorded with kind `model`. This crate calls no model,
   so a `model` step is not checked here; both count as debt in
   `RunOutcome`.
9. **Recover.** See below.
10. **Record.** One `ActionRecord` per step: rendered action (redacted when
   it reveals text, `StepAction::reveals_text`, and the target is secure or
   unknown; the check's predicate is then printed with
   `Predicate::redacted_of` over the step's secrets: the written text as
   templated and rendered, and the slot values it used), rung, mode, gate
   decision, confirmation, retries, check, `ok`, error. Clocks:
   `dispatch_us` (from the step being taken to `perform` returning, without
   the user pause and the confirmation wait), `app_response_us` and
   `feedback_us` from the checker. `connection_us`, `observation_us`,
   `transport_us` and `inference_us` come from `RunContext::upstream`: they
   go into the first record of a routine run, and into every `run_step`
   record. A route skipped before it had any effect is not recorded; it is
   listed in `RunOutcome::skipped`.
11. **Pace.** After a passed step, a pause by speed mode: Fast 0 ms,
   Balanced 150 ms, Deliberate 600 ms (all configurable in
   `ExecConfig::pauses`). Never in dry run, never after the last step of a
   routine, and it never changes a check, a timeout or the gate.

## Amendment 2: goals, time-to-done, PREPARE

**Goals.** Before acting, `run_routine` evaluates `Routine::goal_predicate()`
on a fresh snapshot. When it already holds, nothing is done: the first route
that exists is reported with every step `Skipped`, and the run is `Done`.
Otherwise each step is evaluated just before it runs: a step with a
deterministic predicate check and no risk label whose postcondition already
holds is `Skipped` (`ActionRecord.skipped = true`, no gate, no input). A step
without a predicate check, or with a risk label, always runs: its effect may
not show in the predicate (a second message with the same text). In a route
with a risk-labelled step, no step before it is skipped: a loose check (a
title that `contains`, a window that exists) can hold for another
conversation, and the risky step would act there. Nothing is skipped, and
no goal is "already true", on a partial tree. A step with `Step::always`
(a step that creates something, "new note") is never skipped: it runs,
gated, and its check is evaluated after it; a route holding such a step is
never skipped as a whole because the goal already holds. Skipping only removes
actions; every action that runs is gated and checked as before. Streamed
plan steps are never skipped.

The goal is rendered with the slot values (`Predicate::render`) before it
is evaluated; a goal that cannot be rendered fails the run
(`ExecError::Render`) before anything is delivered. When it holds before
acting, `RunOutcome::notes` says "goal already true, nothing sent" (also for
an irreversible routine). After the last step the goal is waited for with
the checker; its passing ends time-to-done. Before a failure is final the
tree is read once more (a partial read is noted). A goal that does not hold
is `RunStatus::GoalNotReached` (escalate and demote), even if every step
check passed, unless a risk-labelled step was delivered: then it is
`RunStatus::DeliveredGoalUnverified` ("delivered, goal unverified"), which
never escalates, and no other end of that run escalates either, so a
fallback cannot repeat the risky action. The goal's explanation uses
`Predicate::redacted_of` with the secrets of the run's redacted steps.

**Risky confirmations** name the run's resolved targets: the values of the
routine's non-secret slots whose type is not free text or a number (a
contact, a channel, a file), for example `(person: "Maria Garcia")`.

**Asked once.** When the caller already asked the user about a corrected
target (a correction prompt), it passes that on the run context:
`RunContext::with_confirmed(PriorConfirmation { step, target, description })`.
It stands in for the gate's confirmation only for that step index, only when
the step declares no risk label, and only when the node the gate judged
matches `target` (an empty selector covers nothing); any other confirmation
is asked as usual. The record shows an approved confirmation with no wait;
the description goes to the outcome notes, never to the record.

**Secure slots.** A step whose text uses a slot with `SlotSpec::secure` is
treated like writing into a secure field even when the target is known not
to be secure: the action is recorded and confirmed with the value masked,
and the value joins the step's secrets for `redacted_of` and scrubbing.

**Route choice.** Routes are tried in `routes_by_time_to_done` order.
`RunOutcome::route_result` returns the committed route's key
(`Routine::route_key`), whether it reached its goal, and its time-to-done,
for the caller to fold into `Stats.routes`. The executor never writes the
store. Dry run returns no route result.

**Request record.** `run_routine` and `finish_plan` send one `RequestRecord`
through `Recorder::record_request` (also in `RunOutcome::request`). Times
count from `RunContext::request_end_unix_ms` (`with_request_end`); without
it, from the call. First action = the first delivery that returned
(`StepOutcome::delivered_unix_ms`); done = the goal seen true, or without a
goal the end of a passing run. Steps run and skipped, and confirmations
(including those for routes that turned out not to exist), are counted.

**Opening and activating an app.** `launch` in `MacInput` is a direct
LaunchServices launch by bundle id (`NSWorkspace
openApplicationAtURL:configuration:completionHandler:` after
`URLForApplicationWithBundleIdentifier:`), never by display name or through
Spotlight or the Dock, with `promptsUserIfNeeded = NO` and `activates = YES`
outside background mode. The completion handler is waited for (15 s,
`MacInput::with_timeouts`): its error fails the step, so a launch that did
not happen is never reported as done. An app that is already running is
activated explicitly. Either way, outside background mode the step returns
only once the **system** says the app is frontmost (`reflex_ax::front_pid`,
LaunchServices' front process; unknown counts as not frontmost; never the
app's own `AXFrontmost`, which Obsidian reports wrongly), within 2 s;
otherwise it fails and names the app that stayed in front.

In drive mode, before each keyboard step, a target that lost the front is
activated once more through `AppControl::activate` and verified; only then
is the step refused (`NotFrontmost`, before the gate). Right before each
event the sink checks the system's frontmost process again and posts
nothing when it is not the target; it never activates on its own. Keys
never go to whatever is in front.

Activating a running app works from a host that is not the active app (a
terminal running `reflex run`, the menu-bar app in the background):
LaunchServices `openApplicationAtURL` on the bundle URL of the target
process, `activates = YES`, no new instance (with several copies of one
bundle id, that URL selects the copy). Only when the app is still not in
front: `AXRaise` and `AXMain` on its main window and `AXFrontmost` on the
app. Measured on the fixture from a `cargo test` process, with another
app in front: LaunchServices brought it forward in 40 to 60 ms; the
accessibility fallback alone in 15 to 30 ms (see the round report). An
embedding app that is the active app can also set
`MacInput::with_activation_hook(hook)`, where `hook(pid)` runs on its main
thread and calls `reflex_act::mac::yield_activation_to(pid, mtm)`
(`NSApplication yieldActivationToApplication:`); the sink then also calls
`activateFromApplication:options:`, before LaunchServices.

**A prepared app is not ready until it has a main window.** A hidden launch
may show only a splash window, or none, for seconds (Calendar, Obsidian).
`Executor::app_ready(app)` says whether the app runs with a main window
(`AXMainWindow`), and `run_routine` waits for one (at most the check
timeout) before its first step when the app runs without one, with a note.

**PREPARE.** `Executor::prepare` is the only thing allowed on a partial
transcript. It starts the target app hidden through an `AppControl` (a trait
of this crate; `MacInput` implements it), unless the app is running. It
never goes through the step engine: no gate, no confirmation, no input, no
focus change. A `Preparation` per utterance remembers what Reflex launched
and what was running before; `mark_used` keeps an app, and `release` quits
only launched apps that were not used. An app running before the utterance
is never quit. Each launch is logged as an `ActionRecord` of kind
`prepare` and each quit of an unused launch as kind `undo` (a process
starts or ends); a step's own actions are kind `run`. Neither is a step of
the request. PREPARE is refused (`ExecError::PrepareRefused`) for an
irreversible routine (`reversible: false`) or verb frame
(`RiskClass::Irreversible`), and does nothing in dry run, after a stop, or
without an `AppControl`.

**Launches that land late, and quits.** A hidden launch can still be in
flight when the request commits (a cold start takes seconds;
LaunchServices finishes a launch it did not confirm within the launch
timeout, and queues one for an app still terminating). The executor keeps
one record of app lifecycles across requests (`prepare::AppLife`):

- PREPARE is also refused for a routine or frame whose effect does not
  need the app running (`prepare::no_launch_reason`: a `quit`, `close`,
  `hide`, `exit`, `minimize`... verb or alias; a `quit` step or a
  `window.close`, `window.minimize`, `app.hide` call in any route; a goal
  that holds only with the app not running or hidden), whatever the caller
  asks, and for an app Reflex quit in the last `RECENT_QUIT` (10 s).
- A launch whose call returned an error still counts as launched.
  `release` undoes every unused launch: with `AppControl::processes`, it
  quits now only the one process that can be nothing but Reflex's hidden
  launch (launched since it started, hidden, not active), via
  `AppControl::quit_process`; without, the app (it was not running when
  this utterance launched it). A watcher then waits for the launch to land,
  at most `UNDO_WINDOW` (20 s), quits that one process and ends. It never
  quits a process the user activated or showed, one launched before
  Reflex's launch, or anything when it cannot tell whose launch it is (no
  process list, several candidates). It stops at once on the kill switch
  (read again right before the quit) and when a launch step of the app
  wants it (under one lock with the quit). A launch step of the app in the
  same request counts as use (an open routine whose app is a slot is not
  marked used by the caller).
- A quit step (done, or skipped because the app is not running, also when
  the whole routine is skipped as "goal already true") neutralizes the
  launch of the app Reflex itself has in flight (the watcher above) and
  waits a settle (the check timeout, at most `QUIT_SETTLE_CAP`, 1 s) for
  the app to stay gone. Only after a delivered (gated) quit is an app that
  comes back quit once more directly, logged as an `ActionRecord`; still
  running at the end, the step fails. After a skipped quit nothing is quit
  directly: an app running at the end of the settle runs the quit step
  again through the whole engine (gate, confirmation, check). The kill
  switch or cancel ends the settle at once (`Stopped`), and is checked
  again right before the second quit. A later launch step of the app
  cancels the undo.
- Apps are compared by bundle identifier (`AppControl::bundle_id`, default
  none: by name), so `chrome` and `com.google.Chrome` are one app.
- On macOS a quit the app refuses while it finishes launching
  (`terminate` returns NO) is reported at once as not accepted, never
  retried in the sink: the engine's gated path decides.
- The retry rule re-sends a `launch` only when no later step of the route
  quits an app.
- `no_launch_reason(routine, frame)` is public: the one rule for "this
  effect does not need the app running".

Tests: tests/app_lifecycle.rs. On macOS the hidden launch uses an
`NSWorkspaceOpenConfiguration` with `activates = NO`, `hides = YES`,
`addsToRecentItems = NO`, `promptsUserIfNeeded = NO`,
`createsNewApplicationInstance = NO` (yes when the app is pinned to a bundle
path, so that copy starts even while another copy runs). Verified live on the
native fixture: the launch returns within a few milliseconds and the process
appears. Whether it stays hidden cannot be checked there: the fixture
activates itself when it finishes launching.

**Dialog context.** `GateInput.context` is `reflex_ax::dialog_context`
(shared with the learner), following the contract of
`reflex_types::GateInput`:

- `Some(text)`: the nearest container around the target that is a dialog:
  role `Sheet`, `Dialog`, `Alert`, `SystemDialog` or `Popover`; subrole
  `SystemDialog`, `Alert`, `ApplicationDialog` or `ApplicationAlertDialog`;
  or a node other than a window with subrole `Dialog` (a web dialog).
  The text is its title, then the title and value of every node inside with
  role `StaticText`, `TextArea`, `Heading`, `Group` or `WebArea`, joined by
  newlines. Secure nodes and button titles are left out. Nothing is cut:
  the gate sees the whole text.
- `None` for a window with subrole `Dialog`, `FloatingWindow` or
  `SystemFloatingWindow` nearer than any dialog: Notes and Calendar give
  their main window subrole `Dialog`, and the tree does not say which
  window is the main one or which is modal, so its text (the user's
  content) never reaches the gate.
- `None` (unknown) when that text is empty, or longer than
  20 000 characters (`CONTEXT_CEILING_CHARS`), or when the tree is
  partial, there is no snapshot, or there is no target.
- `Some("")` only when no dialog encloses the target and an enclosing
  window says it is a standard window (role `Window`, subrole
  `StandardWindow`). Any other window, or none, is `None`: modality is not
  in the tree, so only a window that says it is standard is trusted.

A change of this text before delivery counts as a changed target and is
gated again.

**Records keep kinds only.** Check explanations and error messages may
quote text read from the screen. They stay in `StepOutcome` and `RunStatus`
for the caller's own display. `ActionRecord.error`, which the recorder
receives, holds only a kind (`check_failed`, `failed: not_found`, ...;
`ExecError::kind`, `StepStatus::kind`), and `RunOutcome::summary()`
(`RunSummary`, `StepSummary`) gives kinds and counts for anything else
that is written down. A selector identifier in a recorded predicate or
action, or in a confirmation's text, goes through
`reflex_ax::hide_unsafe_identifiers` / `hide_unsafe_identifier` against the
texts of the tree it was judged on: one built from user content (a
calendar name) is shown as `<redacted>`.

**Partial trees.** Every check, goal, skip ("already holds") and late
pass is decided by `reflex_ax::judge` / `proven`, never by plain `eval`:
true, false or unknown. On a complete tree that is `eval`; on a partial
tree a fact that was read can be proven (which element has focus, a value
that was read), while a value, a count, an absence or a negation the walk
did not settle is unknown. Unknown is never a pass, never a reason to skip
a step, never "the goal holds", and a guard that is unknown sends no input.
A check that times out is re-read once; it passes late only when proven,
and otherwise fails with the last truth in its explanation (`fresh state:
false` or `unknown (read only in part)`), the record keeping the kind
only. Also on a partial tree: no dialog context, and a missing target is
`TargetUnknown`; the step notes say `partial`.

**Processes.** `running(app)` is read from the process list
(`AxSource::running`), asked fresh at every read of a check, a goal, a
skip or a late pass (`reflex_ax::RunningFacts::ask` with `judge_knowing` /
`proven_knowing`), never from a tree. A check or goal made only of
`running` and `frontmost` parts reads no tree at all and is polled until
its timeout, so `!running(app)` holds once a quit app is gone although it
has no tree left, and an app not running before a quit routine is a goal
already true. A process list that does not answer is unknown, which
never passes, negated or not: the check or goal fails at its timeout.

**Window and hidden facts.** When the app is known, every check, goal,
skip and late pass asks `reflex_ax::RunningFacts::ask_about(app, predicate,
source)`, so `hidden(app)`, `window.minimized` and `window.full_screen`
are answered from the source (`AxSource::hidden`, `AxSource::window_flags`)
at that moment. A flag the source cannot read stays unknown: a routine
whose goal is `window.full_screen` is skipped only when the flag is read
and true (tests/window_goal.rs).

**Full reads.** A full snapshot of a large app is slow (Calendar's tree
reaches the 3000-node limit, 2601 nodes of them its menu bar: ~0.75 s), so
the engine reads one only when nothing cheaper settles the question, and
never at the cost of the gate, the target binding or redaction:

- The goal before acting, and a step's "already holds" check, are judged
  first without a tree: `frontmost` and `running` from tree-free facts,
  anything else the executor's `QuickCheck` supports (`reflex_ax::MacAx`:
  targeted reads that skip the menu bar). A goal the quick path cannot
  settle is read in full (a routine that toggles must not run when its
  goal holds). A step's check that it tried and could not settle is not
  read for: unknown never skips, so the step runs.
- A routine step that lands on no element reads no tree: `launch`,
  `open`, `quit`, `call`. It is bound to the process `AppControl::pid`
  names (read without the tree, the pid kept as the gated identity's), and
  that is read again right before delivery and before a retry: another
  process, and nothing is sent (`element_process_changed`). A control that
  cannot tell the process makes the step read the tree.
- Every key press reads the tree: the gate needs the focused element's
  secure state and role (`cmd+v` into a password field confirms), and no
  cheaper read gives them yet. An element to resolve, typed text, a
  scroll or a click read it too.
- A live routine step that presses a menu item (`ax_press` with role
  `MenuItem`, no index) is gated on `QuickCheck::target_tree` instead: the
  menu bar alone (`reflex_ax::MacAx::menu_tree`), used for the gate, the
  wait until the item is enabled and the read again before delivery. It is
  kept only when the gate sees in it what a full read gives: the item
  itself, the process, and the same dialog context (the item's ancestors
  hold no window or dialog, so both give "unknown"). A targeted read that
  does not answer or finds no item falls back to the full tree; so does a
  skip check that neither the targeted tree nor the quick path decides.
  The record treats that partial tree as no tree (literal identifiers
  only), and the "state unchanged" retry needs a full read before, so it
  is not taken. Dry runs and plan steps keep the full read.
- In a dry run one read of the app is shared by the goal check and all
  steps. A live run reads fresh state every time (the user may act during
  an idle wait, a confirmation or an activation).
- A routine step keeps no "after" tree. Its record hides identifiers
  against the texts of a tree read for the step; a step that read none
  fails closed: an identifier is kept only when it is a literal of the
  step as written (no slot in it) and safe by its form. Plan steps keep
  their trees for the trace.

**Unanswered reads.** A source error while a step or goal is checked (the
app "did not answer", is not registered yet, has no window yet: a cold
start) is unknown, not a failed check: the check is tried again until the
step's own timeout and then fails with the last reason ("could not be read
within N ms: …"). No permission and several unpinned instances end it at
once, as does the stop key. A check built only from `frontmost` is judged
without the tree: through `ExecutorBuilder::quick` (`reflex_ax::MacAx`,
the system's front process against the app's pinned one) or, without it,
the source's front app name, so a launch step passes as soon as the app is
in front. Any check that needs the tree passes only on a tree.

### Goals on a partial read, pace after a checked planner step

A run's or a plan's goal that has not held after 200 ms
(`GOAL_PARTIAL_PROBE`), on a checker read that is partial and cannot tell
(whole tree, then front window), is waited for through the deeper reader
from then on (a read every 100 ms) instead of polling the partial read to
the timeout; only a goal proven on a read passes. The settle re-read after
a timed-out step reads deeper the same way. A planner's step (tier
`plan`) whose own check passed is not followed by the speed-mode pause:
the check already waited for the app.

### Gate context on a read cut elsewhere

The dialog context and `in_web_area` the gate gets are read when the tree
is whole, or when it is partial only outside the target's front window
(`scope::read_whole_at`: the menu bar of a big app, another window): the
path from the window to the target, and any sheet over it, were read in
full. A cut inside the front window still gives unknown.

### Names shown as values, context menus, a `return` the gate asks about

- **Value as label.** Selectors match a title-less name holder on its
  value (`Selector::matches` with `AxNode::value_label`: not secure,
  identity read, not a document body, one line of at most 128
  characters): a Finder list shows a file's name as the value of a
  title-less `TextField`, and the planner names it `title="name.txt"`.
  The gate reads that value as the label only for a static name holder
  (`resolve::gate_view`: a `StaticText`, or a `TextField` directly in a
  `Row`, `Cell` or outline row), so a drag onto a folder row is judged on
  the folder's name; any other node matched only by its value goes to the
  gate unlabeled, and the action the gate judges loses the selector's
  `title` and `title_contains` too (`resolve::unnamed_for_gate`, for the
  element, `element.show_menu`'s arguments and a drag's drop target), so
  the gate reads the value nowhere and asks (an editable field or an
  untitled button reading "Cancel" is never a "Cancel" button). The gate
  also judges the action as written and the stricter verdict stands, so a
  risk word in the value ("Delete all") still asks with its reason. The
  identity compared before delivery holds the node as read plus the value
  it was matched by (for the target and a drag's drop target; its `Debug`
  form shows `<redacted>`): another file now in that row is gated again.
  The sink gets the node pinned by role and position.
- **Records.** A selector title is recorded only when it finds its
  element by its title in the tree read before or after delivery and by
  its value in neither; found by value in either, found in neither, or no
  tree read, it is recorded as `<redacted>`. A check's predicate is
  written into the record once the tree after delivery is known.
- **Open menus first.** With a context menu open (a `Menu` outside the
  menu bar, `has_open_menu`) and no `index`, a selector's match inside it
  comes before the menu bar's ("Rename" of the context menu, not File >
  Rename, which acts on the selection). A press of a `MenuItem` on a
  partial read that shows no open menu reads once more through the deeper
  reader, and goes on with that read when it shows one.
- **After `element.show_menu`.** When the tree read after the step holds
  no open menu, the app is read again (deeper reader first) and that read
  is the step's `after` tree when it shows the menu; a note says which.
- **A `return` the gate asks about** leaves a note starting with
  `GATE_INPUTS_NOTE` with what the gate's newline rule read, as values
  only: bundle id known, `in_web_area`, the focused element's role,
  secure, dialog context read, label present, risk declared, the focused
  element found, and whether the tree was whole where it matters.

## MVP configuration (D30)

- **Pixel clicks off.** `ExecConfig::allow_click` is `false` by default: a
  `click` step is refused before the gate with `ExecError::ClickDisabled`,
  nothing is delivered and the pointer does not move. A route whose first
  step is a click is skipped like an unsupported route, so the next route
  is tried. `MacInput` never moves the pointer in any configuration (its
  `click` is `Unsupported`); only the pixel route below does, and it is off.
- **Menu commands through accessibility.** A `choose` label holding
  `MENU_SEPARATOR` (`" > "`) is a menu-bar command: `Edit > Search` is the
  `MenuItem` "Search" of the `MenuBarItem` "Edit" of the app's `MenuBar`
  (each level through its `Menu`; deeper submenus add levels). Nothing else
  is picked when a level is missing. The gate judges the menu item itself
  (its role and title, so "Delete Note" confirms), and the sink presses
  that item with `AXPress`, without opening the menu and without the
  pointer. Verified live on the native fixture in background: the fixture
  stayed in the back. The types cannot name a menu path otherwise; the
  minimal change is a `StepAction::Menu(Vec<String>)` variant.
- **URL opens aimed at the app.** `open` goes to the run's target app when
  that app was named (by `RunContext::with_app` or the routine's
  `valid_for.app`): `open -b <bundle id>` through LaunchServices, or
  `open -a <path>` for a pinned copy. When the target was only guessed from
  the frontmost app, the URL goes to its scheme's default handler. No types
  change is needed.
- **Routines without a goal** run, and are done when the last step's check
  passes; time-to-done ends there.

## Pixel route (off by default, D30)

The last fallback for an `ax_press` or `click` step whose element has no
accessibility press: the sink answers `Unsupported` (`MacInput` does so for
an `ax_press` on an element without the `AXPress` action). It is switched
on with `ExecutorBuilder::pixel_route(true)` and needs a `Pointer`
(`ExecutorBuilder::pointer`; `mac::MacPointer` on macOS, `FakePointer` in
tests); a frame reader (`ExecutorBuilder::frames`) is used when set. Off,
nothing changes: the step keeps its own failure and no pointer event is
ever posted.

When on, one left click goes to the centre of the target element's frame,
read through the `FrameReader` at that moment. Its answer decides: a
missing, empty or unusable frame, a changed app, an unreadable element or
any other error refuses. The frame the gated tree read for that node
(`AxNode::frame`) is used only when no reader is set, or when the reader
found the live element but cannot tell it from look-alike siblings
(`reflex_ax::Refusal::Ambiguous`). Every point taken from such a snapshot
frame is hit-tested first (`Pointer::elements_at`; `MacPointer` asks
`AXUIElementCopyElementAtPosition` on the target's app and reads role,
title, identifier, frame and, unless secure, the value; a role or subrole
of `AXSecureTextField`, or a subrole it could not read, is secure, and a
title it could not read is reported as unread). The hit is judged
innermost first: the innermost element must be the gated one, or a passive
part of it (`StaticText`, `Image`, `Cell`, an untitled `Group`, and one of
the roles the snapshot read under it when it read its children) with the
gated element among its three nearest ancestors; anything secure,
interactive or unread on top refuses. Matching takes the role, and the
label the gate judged (its title, or for a name held as a value, the
value); nothing read may contradict the gated node (identifier, the name
held as a value, the frame within 2 points), and an element the gate
judged with no label is accepted only when its identifier, value or frame
tells it apart. No answer refuses. The window under every
point is checked either way. The point is handed to the
pointer and dropped: never stored, never in a note, record or trace. The
step's note says only that a pixel click was used. Nothing is clicked, and
the step fails visibly with a note, when:

- the run is a dry run (it never reaches delivery), or in background mode
  (a click moves the pointer);
- the gate did not allow the step outright (a step the user confirmed
  included);
- the element is secure, unknown, or in the menu bar or a menu, or the
  window server places the point at the menu bar's level (D50);
- no frame can be read, or it is empty, or a snapshot frame's hit test
  does not find the gated element (`NotFound`);
- the target is not the app in front, or the topmost window under the
  point is not the target process's own (`NotFrontmost`; `MacPointer`
  reads `CGWindowListCopyWindowInfo`, front to back, transparent windows
  included; `MacPointer::ignoring(pid)` skips an embedding app's own
  click-through overlay);
- a stop arrives (checked before the frame read and right before the
  click; the step ends `Stopped`).

A pixel click is never sent again after a timeout (D51): the step waits
once more for its check, then fails. Events are built by `MacInput`'s own
event code and carry `REFLEX_EVENT_TAG`, so the kill switch does not take
them for the user's input. Not tried on a real app: the route was tested
on the in-memory fixture with fakes only.

### Pointer gestures

Three step kinds go through the pixel route alone, never through the sink:

- `pointer_click: { target, button, count, hold_ms }`: a right, middle,
  double (`count: 2`) or triple click, or a long press (`hold_ms`, single
  click only, at most 10 s), at the centre of the element;
- `drag: { from, to, from_at, to_at, hold_ms }`: left button down on one
  element, a hold (at least 60 ms), a short straight path of held moves,
  and release on the other; `from_at` and `to_at` are points inside each
  frame given as fractions, as in `[0.5, 0.25]` (centre when absent);
- `stroke: { target, points }`: a free-hand stroke with the left button
  held, through 1 to 500 points given as fractions of the element's frame,
  so it never leaves the element (a canvas).

Positions are fractions of frames read at the moment of the gesture; no
screen position is stored. With the route off a gesture fails as
`Unsupported` before the gate's confirmation and nothing is read or posted;
`ExecConfig::allow_click` off refuses it as `ClickDisabled`. Every refusal
above applies, at both ends of a drag. In addition the window under every
point of the gesture (a drag's path and each move of a stroke included)
must be the target's own, below the menu bar, before the first event goes
out. The gate has rules of its own for gestures (see
`crates/reflex-gate/README.md`, "Pointer gestures"); a drag's drop target
is given to it with the title of the element found. The executor also
judges a click on each element a click or a drag acts on (the drop target
with its own label and dialog), and the stricter verdict stands. A right
click and a stroke are judged by the gate's own rules alone: a native right
click opens a context menu (the item chosen next is its own step), and a
stroke passes only on a native drawing surface such as a canvas. A step that is not allowed outright
is refused before anyone is asked. A stop is checked between every event
and every 50 ms of a wait; a stop or a failed post releases any button
held. `Pointer::post` and `Pointer::wait` carry the events
(`MacPointer` posts `CGEvent`s with the click count, tagged as Reflex's
own); `FakePointer::events` records every one. Only a click of a control
announces a drawn pointer (D50); a drag or a stroke does not. Not tried on
a real app.

## Embedding

The menu-bar app builds one `Executor` at start with
`Executor::builder(sink, source, checker, gate, confirmer, kill)`, then
`.mode(...)`, `.recorder(...)`, `.apps(...)` and `.build()`. The confirmer is
the app's own `Arc<dyn reflex_types::Confirmer>`: `confirm(description,
decision)` shows the sentence with `decision.countdown_ms` and blocks until
the user answers; a countdown that runs out is a no.

- **Tier 1, a committed decision from the matcher:**
  `exec.run_committed(&store, &routine_id, &slots, &ctx, &cancel)` with
  `ctx = RunContext::new(request_id, text, Tier::Reflex)
  .with_request_end(unix_ms).with_route_order(order)`. It looks the routine
  up in the store (routine table, then app maps), runs it, and returns
  `Result<RunOutcome, ExecError>` (`ExecError::UnknownRoutine` for a missing
  id). The `RequestRecord` is `RunOutcome::request` and was sent to
  `Recorder::record_request`. `Executor::run_routine` does the same for a
  routine already in hand.
- **Tier 3, a plan:** for each streamed `PlanStep`,
  `exec.run_plan_step(&plan_step, &ctx, index, &cancel)` returns the
  outcome and the `Feedback` for the planner; at the end,
  `exec.finish_plan(&ctx, &outcomes, goal, &cancel)` returns the
  `RequestRecord` (and sends it to the recorder).
- **PREPARE** on a partial transcript: `exec.prepare(&mut preparation,
  PrepareFor { app, routine, frame })`, and `exec.release(preparation)` at
  the end of the utterance.

`examples/embedding.rs` runs a typed request end to end on the fixture
world with `WordGate`, an in-memory `SqliteStore`, a `MemoryRecorder` and a
printing confirmer:

    CARGO_TARGET_DIR=target/reflex-act cargo run -p reflex-act --example embedding

## Modes

- `DryRun` (the default): logs only. The sink is never called.
- `Background`: acts inside the target app, the pointer stays put.
- `Drive`: real pointer and keyboard; pauses while the user is active.

Live modes refuse to start, delivering nothing, when the kill switch cannot
monitor the stop key (`ExecError::Act(ActError::NoKillSwitch)`) or the
accessibility source is not trusted (`ExecError::Ax(AxError::NotTrusted)`).
Showing a visible indicator for live mode is the app's job (WP12).

**Setting mode and speed from the app's settings.** Both are fixed per
`Executor` and chosen on the builder:
`Executor::builder(..).mode(ExecMode::DryRun | ExecMode::Background |
ExecMode::Drive).speed(SpeedMode::Deliberate | SpeedMode::Balanced |
SpeedMode::Fast)`; `Executor::mode()` and `Executor::speed()` read them
back, and `ExecutorBuilder::config(ExecConfig { pauses, .. })` sets the
pause of each speed. To change either at runtime, build a new executor
from the same parts with the new values and swap it in (the app's
`set_mode` already does this for the mode); a request in progress keeps
the executor it started with, so a change never applies halfway through a
routine. Building is cheap: the parts are shared `Arc`s, and only
`on_target` starts a thread (one per executor).

## Recovery rule (amendment 1 change 5, decision D17)

When the check times out or errors:

1. Re-read fresh state. If the postcondition holds on it, the step passed
   late (`passed_late`, no retry).
2. Otherwise retry the step once, only if a late copy of the first
   delivery, landing at any later point of the run, cannot change the end
   state (D17 as amended after H10; `engine::resend_is_safe`). A state
   unchanged at the timeout cannot tell a lost input from one the app has
   not applied yet, and a late copy may land after a later step:
   - `launch`: always (a running app launched again stays as it is);
   - `ax_focus`: only when every later step of the route is typed text
     (a late focus then moves nothing);
   - `ax_set`: only as the route's last step (a late copy sets the same
     value; before a later step it could undo that step).
   Unknown later steps (a streamed plan step) allow only `launch`. Also
   required: the step is reversible (the gate said `Allow`, no
   confirmation was shown, the step declares no risk) and the precondition
   still holds: the fresh tree equals the tree read just before delivery,
   ignoring the capture time. Before the retry the target is resolved
   again and must have the identity that was gated. The record shows
   `retries: 1` and the outcome a note.
3. Any other step on an unchanged state is never sent twice: `open` (a
   link can have effects of its own, and a late reset undoes the steps
   after it), typed text, key presses (toggles, `delete`, `shift+tab`,
   arrows, `return`), accessibility presses (a toggle, a button, a row),
   `choose`, `scroll`, `click`, `quit`, calls, and a set or focus that
   later steps could be undone by. Instead the check is waited for once
   more (one more check timeout, what a retry's check would have taken;
   note "... is not sent twice (a late input would apply twice): waiting
   once more"). A late input that lands then passes the step with one
   delivery. A plain press of a non-toggle control is not retried either:
   whether pressing it twice is harmless cannot be told from the tree.
4. The resend of the first input after the engine brought the app forward
   (`first_key_lost`) follows the same rule, so a key press or a menu
   press lost while the app was not ready fails its check.
5. If that also fails: `CheckFailed` with an explanation of expected versus
   seen (from `reflex_ax::explain`; after writing into a secure or unknown
   target only the redacted predicate is shown, not the values on screen,
   and error text is scrubbed of the secrets, raw and escaped, as a second
   layer). The routine stops with `escalate` and `demote`
   set.

**Settle.** When any step's first check timed out in a run, a goal that
passed is read once more after a settle (the check timeout, at most
`SETTLE_CAP`, 500 ms) before the run reports success: an input applied
late may land after a later step. Not proven then: `GoalNotReached` (or
`DeliveredGoalUnverified` after a risky step), explanation naming the
settle. A routine without a goal is not settled.

Never retried: a step that showed a confirmation, a step with a risk label,
a step after which the state changed, and any step a late copy of which
could change the end state. Tests: tests/late_input.rs (each class, the
bench's interleaved `c-reset-and-open-wei` case, the settle).

`RunOutcome` flags: `CheckFailed` and `GoalNotReached` escalate and demote.
`DeliveredGoalUnverified` demotes and never escalates. `NoRoute` and a
failed step escalate; a step that failed with `NotFound` also demotes, since
the routine addresses an element that is not there (`TargetUnknown` does
not). `NotConfirmed`, `Stopped` and live-mode refusals do neither. After a
risk-labelled step was delivered, no end escalates.

## System calls (`system` module)

`call` steps named in `system::SYSTEM_CALL_NAMES`: `system.volume_up`,
`system.volume_down` (one sixteenth of the range, as the keys; up unmutes
first), `system.mute`, `system.unmute`, `media.play_pause`, `media.next`,
`media.previous`, `system.brightness_up`, `system.brightness_down`,
`system.lock_screen`, `system.screenshot`, `system.sleep`,
`system.dark_mode_toggle`, `system.mission_control`,
`system.show_desktop`, `system.spotlight`, `system.screenshot_selection`,
`system.screenshot_full`, `finder.empty_trash`, `system.log_out`, `system.restart`,
`system.shut_down`. A key press cannot do these: `MacInput` posts keys to
one app's process. They take no arguments (any argument is `Invalid`).
`SystemCalls` holds the logic over a `SystemControl`; volume, mute and the
appearance are read back after setting, and a value that stayed fails the
step.

On macOS, `mac::MacSystem`, public APIs and documented mechanisms only:

| Call | Route |
|---|---|
| volume, mute | CoreAudio `kAudioDevicePropertyMute`, AudioToolbox virtual main volume |
| media and brightness keys | system-defined events (`NSEvent otherEventWithType:` subtype 8, `NX_KEYTYPE_PLAY/NEXT/PREVIOUS/BRIGHTNESS_UP/BRIGHTNESS_DOWN`) at the HID level |
| lock screen | Control-Command-Q (Apple's documented shortcut), Q translated through the active layout; no public API locks |
| screenshot toolbar | Screenshot.app (`com.apple.screenshot.launcher`) through LaunchServices |
| sleep | `/usr/bin/pmset sleepnow` |
| Mission Control | Mission Control.app (`com.apple.exposelauncher`) through LaunchServices; the user's Mission Control shortcut only when the app is missing |
| show desktop, Spotlight, selection screenshot, full-screen screenshot | the user's own binding from the symbolic hotkeys preference (ids 36, 64, 30, 28), posted at the HID level; the system's screenshot facility saves the full-screen capture to the user's default location, Reflex reads no pixels |
| dark mode, empty trash, log out, restart, shut down | Apple Events through `/usr/bin/osascript` with fixed scripts (System Events, Finder) |

**Shortcut bindings.** A call that relies on a system shortcut reads
`com.apple.symbolichotkeys` / `AppleSymbolicHotKeys` (`CFPreferences`,
synchronized first) at every call: an entry turned off, or with its keys
cleared, is refused (`ShortcutError::Disabled`, delivered as
`Unsupported`, nothing sent); a preference that cannot be read is refused
too. Apple's default binding is used only when the preference was read and
has no entry for that shortcut. The recorded key code is posted as is.

**Automation.** Before any Apple Event, the permission is checked with
`AEDeterminePermissionToAutomateTarget(askUserIfNeeded: false)`: no call
shows the consent prompt. Not granted yet, or refused: `Unsupported`,
nothing sent. System Events is started hidden when it is not running.

For the app (its permission probe and setup step), on macOS:

- `reflex_act::mac::automation_consent(bundle_id) ->
  Result<system::AutomationConsent, ActError>`: `Granted`, `Denied`,
  `NotAsked` or `NotRunning`, read now. Never shows the prompt and starts
  nothing (a target that is not running is `NotRunning`).
- `reflex_act::mac::request_automation(bundle_id) ->
  Result<AutomationConsent, ActError>`: when never asked, shows the macOS
  prompt for that one target and returns the answer; starts the target
  hidden first when it is not running (waits up to 2 s for it). Already
  granted or denied: no prompt, the stored answer. Blocks while the
  prompt is up: call it off the main thread, and only on the user's click.
- Targets: `mac::SYSTEM_EVENTS_BUNDLE` (dark mode, log out, restart, shut
  down) and `mac::FINDER_BUNDLE` (empty trash).

The logic is platform-neutral (`system::automation_consent`,
`system::request_automation`, `system::automation_ready` over an
`AutomationProbe`; `mac::MacAutomation` is the macOS probe) and tested
against a fake.

**Risk.** `system::call_risk` gives `system.lock_screen` (`lock`),
`system.sleep` (`sleep`), `finder.empty_trash` (`erase`), `window.close`
(`close`), log out, restart, shut down (`system`),
`system.screenshot_full` (`capture`) and `window.new` (`new_window`) a
risk of their own.
The engine declares it on any step calling them that declares none
(routine steps, plan steps, the "goal already true" listing), so the gate
always asks, also on the light path that reads no tree; such a step is
never skipped as already done, never retried, and no step before it in its
route is skipped. Dry runs record the gate's decision and ask nothing.

**Left out:** `system.do_not_disturb_toggle`. No public API or documented
mechanism switches a Focus, and its shortcut has no documented id in the
symbolic hotkeys preference. It answers `Unsupported`.

**Window and app calls.** `system::WINDOW_CALL_NAMES`: `window.minimize`,
`window.restore`, `window.full_screen`, `window.exit_full_screen`,
`window.close`, `window.raise`, `app.hide`, `window.new`,
`window.new_by_menu`, and the placements `window.left_half`,
`window.right_half`, `window.top_half`, `window.bottom_half`,
`window.maximize` and `window.center`, on the step's
target app's focused (else main) window; restore acts on its first
minimized window. A placement (`system::Placement`, `place_window` over
`WindowFrames`) reads the window's `AXPosition` and `AXSize`, takes the
display that holds its centre (the nearest one otherwise; `CGDisplayBounds`)
less the app's menu bar height (`AXMenuBar`; the Dock is not taken out),
does nothing when the window is already there, else sets the position,
the size and the position again, and reads the frame back at 0, 150, 400
and 1000 ms: within 24 points on the left edge and width and 64 on the
top edge and height it is placed, otherwise `NotReached`, never a second
try. `window.new_by_menu` presses only the "New Window" menu item (never
`cmd+n`, so no other meaning of the key can run; `NotFound` without one)
and carries no risk, unlike `window.new`.

**Context menus without the pointer.** `system::ELEMENT_SHOW_MENU`
(`element.show_menu`) performs `AXShowMenu` on one element of the target
app, named by the call's arguments as a selector (`role`, `title`,
`title_contains`, `identifier`, `index`; one of role, title,
title_contains or identifier is required, any other argument is refused:
`show_menu_selector`; a role alone names the first element with it, as
when the executor pins a title-less element by role and position). The
element is resolved like a press target: the
deeper front-window read when the first read was partial, and the call's
arguments are pinned to the element found (`show_menu_args`).
Opening a menu commits nothing (no call risk); the
item chosen next is an ordinary `ax_press`, judged by the gate on its
label. An element with no such action is `Unsupported`. Tests:
tests/window_place.rs (every placement over a fake desk, already placed,
no window, no effect, a minimum width, the tolerance, `window.new_by_menu`
with and without the item, the context-menu selector). `window.new` presses the first menu-bar item titled
"New Window" (English titles) through accessibility, located with
`element_at` in the tree read for the delivery; a disabled one fails
(`Platform`, no keys sent); with none in the menu bar it posts `cmd+n`
through the active layout, by the sink's keyboard path (to the judged
process; in drive mode only while it is in front).
`WindowCalls` runs them over `WindowRoutes`: `reflex_ax::MacAx`
(`window_action`, `hide_app`: subscribe, skip when the goal holds, act,
wait for the post-state up to 2 s) on macOS, `reflex_ax::FakeWindows` in
tests. `MacInput` pins a reader to the process the gate judged (the light
path's `AppControl::pid`) and uses the sink's accessibility limits. A
`WindowError` with `keys_may_help()` (attribute missing or not settable,
the app refused) is delivered as `Unsupported` with nothing done: on a
route's first step the run falls through to the next route, the store's
keyboard fallback. `NotReached` (the action was made, the effect not seen:
a "save changes?" sheet after a close) is `Platform` and never falls
through. No window is `NotFound`, an unreachable app is reported
precisely as an accessibility error.

All of it goes through the engine like any step: a dry run never reaches
the sink. None was run on a real machine; the one live test
(`live_volume_up_then_down`) is `#[ignore]`.

**Keyboard layout (plan v2 8.3).** `press` chords are translated through
the user's active keyboard layout before posting (`mac::keys`,
`mac::layout`): Text Input Sources and `UCKeyTranslate` give, per layout,
the key that types each character in the plain, shift and command layers;
`cmd+w` presses the key that types W on AZERTY or Dvorak, the command
layer first ("Dvorak - QWERTY ⌘"), then the current ASCII-capable layout
(Cyrillic layouts). Maps are cached per input source id; the active id is
read at every chord, so a layout switch applies at once. The ANSI table is
used only when no layout can be read; a shortcut on a character no layout
types is refused (`Invalid`). Keys that are not characters (return, tab,
arrows, F-keys, escape, delete) keep their fixed physical codes.

**Target hints for a drawn pointer.** `ExecutorBuilder::on_target(Arc<dyn
Fn(&TargetHint) + Send + Sync>)` and `ExecutorBuilder::frames(Arc<dyn
reflex_ax::FrameReader>)` (`MacAx` on macOS). `TargetHint { frame:
Option<Frame>, role, title, action: TargetAction, secure }`, `TargetAction
{ Press, Click, Type, Focus }` (`ax_press`/`choose` → Press, `click` →
Click, `type`/`ax_set`/a key `press` with a focused element → Type,
`ax_focus` → Focus); `Frame` is re-exported from `reflex-ax`.

- Fired just before the sink is called for a live step (and before its
  retry), after the gate and any confirmation. Never in a dry run, for a
  refused, skipped or unconfirmed step, or for a step with no element
  (launch, open, quit, call, scroll, a key press with nothing focused).
- `title` is the node's own title or description, never its value or the
  typed text; `None` and `secure: true` for a secure field.
- The frame is read on a short-lived thread from the element the step
  addresses (its path in the gated tree; the focused element in the gated
  process for `type` and `press`). Delivery waits at most
  `TARGET_FRAME_BOUND` (25 ms, a target); a slower, failed or panicking
  read gives `frame: None`. No frame reader: always `None`.
- The callback runs on one dispatcher thread per executor, in step order;
  a slow callback never delays delivery and a panic in it is caught.
- No observer: nothing is read or spawned. The frame never reaches a
  record, a trace or a log (`tests/target_hint.rs`).

## Route verification (`ExecutorWorld`)

`ExecutorWorld` implements `reflex_store::VerifyWorld` over an `Executor`,
so `reflex_store::verify_route` (and `SqliteStore::verify_route`) runs a
route through the real step engine:

- `ExecutorWorld::fake(executor)`: `WorldKind::Fake`, for an executor built
  over the fixture world or another fake source and sink.
- `ExecutorWorld::live(executor)`: `WorldKind::Live`. The store refuses it
  (`VerifyError::LiveNotAllowed`) before anything runs unless the caller
  passes `VerifierSwitch { live: true }`; nothing in this crate sets it.
- `.with_versions(Arc<dyn Fn(&str) -> Option<String>>)`: reads the app
  version recorded with the result (none without it).

`run_route` runs only the chosen route, with the routine's goal left out
so a goal that already holds cannot skip the route and pass it unrun; the
executor's gate, confirmer and mode apply unchanged. `holds` judges the
goal on a fresh full read of the app (tree-free facts when it cannot be
read); unknown is `None`. Tests: tests/verify_world.rs.

## macOS (`mac` module)

- `MacInput`: `call` runs a system or window call (above) or goes through a
  pluggable `CallHandler` (`Unsupported` without one); `open` runs `/usr/bin/open [-g] [-a <pinned bundle>] -u
  <url>` with an argument vector (never a shell); `launch`/`quit` by bundle id from a small registry
  (`fixture` is `dev.reflex.fixture`), and quit is a normal terminate;
  `ax_press`, `ax_focus`, `ax_set`, `choose` find the node in the tree the
  gate judged (handed over with each delivery; outside a delivery, a tree
  read now through `MacAx` with the sink's `MacAxConfig`) with
  `find_path`, and reach it only through `reflex_ax::MacAx::element_at`,
  which checks the process and the identity at every level of the path. A
  refusal is final, never followed by another way of finding the element,
  and has its own error kind (`ExecError::Unlocated`: `element_changed`,
  `element_ambiguous`, `element_unreadable`, `element_too_large`,
  `element_bad_path`, `element_process_changed`). Several unpinned
  instances are `AxError::Ambiguous` (`ambiguous_instances`). Values are
  never read. `press` and `type` post keyboard events to the target process
  only (`CGEventPostToPid`), in both modes. In drive mode the engine also
  proves the target is the app in front right before every key delivery
  and every retry (the executor's quick check, or the source), activates
  it once if not, and otherwise sends nothing
  (`ExecError::WrongAppInFront`, kind `wrong_app_in_front`); an earlier
  launch check is never taken as proof. After such an activation the
  stop check runs again and the state is read again: keys leave only if
  what will receive them is what the gate judged; otherwise the gate (and
  a confirmation it asks for) runs again, and a retry is not sent. `type`,
  and a key press without `cmd`/`ctrl`, also need the target's tree to show
  a window (one on another Space or minimised is not listed; an unread
  tree shows none): otherwise nothing is sent (`ExecError::NoWindow`, kind
  `no_window`). Shortcuts with `cmd`/`ctrl` need no window. Neither
  failure, nor `not_frontmost`, is escalated to another route or tier.
  An `ax_press` or `choose` whose target reads disabled when gated is held
  back in drive mode: the target is read again every 25 ms, for at most
  1 s, until it reads enabled, then the gate runs again on what changed.
  Still disabled, it is not pressed: the step fails as unsupported. An app
  keeps the disabled state of its menu items for about a second after they
  were read while it was in the background, even once it is in front, and
  it ignores a press on them during that time. So when the target app is
  not in front at the start of a run (judged without reading its tree),
  routes with no proven time-to-done are reordered: API and link routes,
  then routes that only send keys, then routes that press an element.
  Proven routes keep their measured order first; in front, the given
  order is kept. A press step after the first whose element is missing or
  stayed disabled, with nothing of it sent and no risk label on it or
  before it, hands the run to the next route (`SkipReason::Unusable`); on
  the last route the failure stands. The goal still decides success. The sink checks the system's
  front process (`reflex_ax::front_pid`) again right before every event.
  Scroll in drive mode goes to the HID level, with the same check. The
  target process is the one the gated tree came from; a delivery is
  refused when it is no longer an instance of the app, or, when the tree
  did not say, when several instances run. `pin_bundle(app, path)` and
  `pin_process(app, pid)` tie an app to one copy (for test copies such
  as the fixture: other copies are ignored, not refused). By contrast
  `register_at(app, bundle_id, path)` gives an app the catalogue's
  verified location: launches open that exact bundle folder, URL opens go
  to it, and a process of the bundle counts as the app only when its
  bundle URL, canonicalised, is that path, or the process itself is one
  `reflex_ax::process_is_accepted` accepts (it meets the requirement built
  from the verified copy: valid signature, same non-empty Team ID, same
  bundle id; Discord runs from its own update folder). That check reads
  signatures (about 0.5 s) and is cached by process identity (pid and
  start time: a reused pid is checked again); a process whose identity
  cannot be read is refused unless it runs from the exact path; `register_at` and
  `MacInput::warm_copy_checks(app)` run it off the caller's thread, so a
  timed step finds the answer ready. If any process of the bundle runs
  from any other copy, the app is refused (`ExecError::UnverifiedApp`,
  kind `unverified_app`): not activated, reached, quit or sent input, and
  not escalated; a launched process is checked the same way before the
  step can pass. This fails closed on purpose: a copy run from a
  quarantined location may be translocated by Gatekeeper to a random
  `/private/var/folders/.../AppTranslocation/` path and is refused too,
  as is a copy whose path cannot be read. Without a verified location
  nothing changes. The pins: lookups, launches, URL
  opens, keyboard checks and quits then concern that copy only, and a dead
  pin is `NotFound`, never another instance. Pin a run with one call,
  `MacInput::pin_run(&reader, app, pid)`, which pins the `MacAx` reader
  and the sink to the same process: pinning only one of them lets the
  reader judge one process while the sink resolves another (every delivery
  is then refused). Chords post modifier key
  events around the key; a shortcut (cmd or ctrl) carries no Unicode
  string, or AppKit skips the menu key equivalent. Activation is described
  under "Opening and activating an app". Text with
  a control character is refused here too (newline allowed only into an
  `AXTextArea`), so the sink is safe without the engine. Typing uses
  Unicode strings; `scroll`
  posts line scroll events; `click` is `Unsupported`. Every posted event is
  tagged with `REFLEX_EVENT_TAG`.
- `MacKillSwitch`: a listen-only session event tap on its own thread and run
  loop. Esc twice within 600 ms (configurable) sets the stop flag; any real
  input updates the "last active" time; tagged events are ignored.
  `can_monitor()` is true only when the tap exists and is enabled.

Permissions: Accessibility (for AX actions and posting events) and Input
Monitoring (for the event tap). Nothing here prompts for them:
`AXIsProcessTrusted` and `CGPreflightListenEventAccess` only check.

## Run it

    # dry run of a small routine on the headless fixture, prints the records
    cargo run -p reflex-act --example fixture_demo
    # the same routine acting on the headless fixture (in memory)
    cargo run -p reflex-act --example fixture_demo -- background

## Tests

Default tests use the headless `FixtureWorld` as sink and source,
`reflex_ax::EventChecker` as checker and `reflex_gate::WordGate` as gate. No
permission, no real app, no network:

    CARGO_TARGET_DIR=target/reflex-act cargo test -p reflex-act

Live tests (ignored by default) drive the native fixture and need
Accessibility and Input Monitoring permission for the process running them:

    CARGO_TARGET_DIR=target/reflex-act cargo test -p reflex-act --test live_fixture -- --ignored

They check the permissions first and fail with a clear message when one is
missing, and never prompt. Several packages build a fixture with the same
bundle id and URL scheme (docs/PLAN.md rule 11), so these tests build their
own copy under `target/reflex-act/fixture-bundle` (under a file lock),
start it with `open -n -g`, pin the sink and the tree reader to its pid,
wait (at most 15 s) until it shows its main window, send deep links only to
that copy, and quit only processes started from it, each by its pid
(`kill -TERM <pid>`); nothing is killed by name. They share one lock, so they run one at a
time even with the default parallelism. The drive-mode test posts global
keyboard events, only once the snapshot says the fixture is frontmost.
Bringing the fixture forward is verified against the system's frontmost
process. A locked screen makes `loginwindow` the front app: run live tests
with the session unlocked.

Latency figures in this crate's docs are targets unless a command is given.
