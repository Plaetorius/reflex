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
   the gate with role `None`, never a guess. `return`/`space` carry the
   focused control's title as label only on a button-like role.
4. **Refuse before the gate**, nothing delivered, in this order:
   - In a live mode, an element action (`ax_press`, `ax_focus`, `ax_set`,
     `click`, `choose`) whose target is not in the snapshot, or with no
     snapshot, fails as `NotFound`. Dry run reports it with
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
5. **Gate.** `SafetyGate::assess`. On `Confirm` in a live mode the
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
   secure, enabled, and frontmost. If anything differs, the gate runs again
   on the fresh state and asks again when it says so. After
   `ExecConfig::max_regates` (3) such rounds the step is `Stopped`. The
   extra snapshot time goes to `observation_us`, not `dispatch_us`;
   `StepOutcome::regates` counts the rounds.
7. **Deliver.** Dry run never calls the sink. Background calls
   `perform(app, action, true)`, drive `perform(app, action, false)`. An
   element action is handed to the sink with a pinned selector: the gated
   node's exact role, title and identifier plus its index among matches,
   so a sink using `find` semantics can only act on the node the gate
   judged.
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
not show in the predicate (a second message with the same text). Skipping
only removes actions; every action that runs is gated and checked as
before. Streamed plan steps are never skipped. After the last step the goal
is waited for with the checker; its passing ends time-to-done. A goal that
does not hold is `RunStatus::GoalNotReached` (escalate and demote), even if
every step check passed.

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

**Opening an app.** `launch` in `MacInput` is a direct LaunchServices launch
by bundle id (`NSWorkspace openApplicationAtURL:configuration:completionHandler:`
after `URLForApplicationWithBundleIdentifier:`), never by display name or
through Spotlight or the Dock, with `promptsUserIfNeeded = NO`. An app that
is already running is brought forward instead (`unhide`, then
`activateWithOptions(ActivateAllWindows)`; in background mode only
`unhide`).

**PREPARE.** `Executor::prepare` is the only thing allowed on a partial
transcript. It starts the target app hidden through an `AppControl` (a trait
of this crate; `MacInput` implements it), unless the app is running. It
never goes through the step engine: no gate, no confirmation, no input, no
focus change. A `Preparation` per utterance remembers what Reflex launched
and what was running before; `mark_used` keeps an app, and `release` quits
only launched apps that were not used. An app running before the utterance
is never quit. Each launch and quit is logged as an `ActionRecord` (a
process starts). PREPARE is refused (`ExecError::PrepareRefused`) for an
irreversible routine (`reversible: false`) or verb frame
(`RiskClass::Irreversible`), and does nothing in dry run, after a stop, or
without an `AppControl`. On macOS the hidden launch uses an
`NSWorkspaceOpenConfiguration` with `activates = NO`, `hides = YES`,
`addsToRecentItems = NO`, `promptsUserIfNeeded = NO`,
`createsNewApplicationInstance = NO`. Not verified live (no Accessibility
permission on the build machine).

**Dialog context.** `GateInput.context` is the text of the nearest dialog,
sheet or alert enclosing the target (role `Sheet`, `Dialog`, `Alert`,
`SystemDialog`, or a window with subrole `Dialog`, `SystemDialog`, `Alert`
or `FloatingWindow`): its title, then every static text inside, joined by
newlines, at most 400 characters, secure nodes left out. `Some("")` when
the tree was read and no such container encloses the target; `None` only
when there is no snapshot, or when nothing is focused and the tree holds a
dialog. A change of this text before delivery counts as a changed target
and is gated again.

## Modes

- `DryRun` (the default): logs only. The sink is never called.
- `Background`: acts inside the target app, the pointer stays put.
- `Drive`: real pointer and keyboard; pauses while the user is active.

Live modes refuse to start, delivering nothing, when the kill switch cannot
monitor the stop key (`ExecError::Act(ActError::NoKillSwitch)`) or the
accessibility source is not trusted (`ExecError::Ax(AxError::NotTrusted)`).
Showing a visible indicator for live mode is the app's job (WP12).

## Recovery rule (amendment 1 change 5, decision D17)

When the check times out or errors:

1. Re-read fresh state. If the postcondition holds on it, the step passed
   late (`passed_late`, no retry).
2. Otherwise retry the step once, only if it is reversible (the gate said
   `Allow`, no confirmation was shown, the step declares no risk) and the
   precondition still holds: the fresh tree equals the tree read just before
   delivery, ignoring the capture time, so the action visibly had no
   effect. Before the retry the target is resolved again and must have the
   identity that was gated. The record shows `retries: 1` and the outcome a
   note.
3. If that also fails: `CheckFailed` with an explanation of expected versus
   seen (from `reflex_ax::explain`; after writing into a secure or unknown
   target only the redacted predicate is shown, not the values on screen,
   and error text is scrubbed of the secrets, raw and escaped, as a second
   layer). The routine stops with `escalate` and `demote`
   set.

Never retried: a step that showed a confirmation, a step with a risk label,
or a step after which the state changed.

`RunOutcome` flags: `CheckFailed` and `GoalNotReached` escalate and demote. `NoRoute` and a
failed step escalate; a step that failed with `NotFound` also demotes, since
the routine addresses an element that is not there. `NotConfirmed`,
`Stopped` and live-mode refusals do neither.

## macOS (`mac` module)

- `MacInput`: `call` goes through a pluggable `CallHandler` (none yet, so
  `Unsupported`); `open` runs `/usr/bin/open [-g] -u <url>` with an argument
  vector (never a shell); `launch`/`quit` by bundle id from a small registry
  (`fixture` is `dev.reflex.fixture`), and quit is a normal terminate;
  `ax_press`, `ax_focus`, `ax_set`, `choose` resolve on a mirror of the
  tree `reflex_ax::MacAx` builds (same root, walk order, `MacAxConfig`
  limits, role normalization and title rule, so paths match the gated
  tree) with `find_path`, then re-read the element's role, title,
  identifier and secure state and refuse if they changed; values are never
  read. `press` and `type` post keyboard events to the target process in
  background (`CGEventPostToPid`) and at the HID level in drive mode, where
  the focused application's pid (`AXFocusedApplication`) must be the
  target's right before every event, or nothing more is posted. Text with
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

Live tests (ignored by default) drive the native fixture bundle and need
Accessibility and Input Monitoring permission for the process running them:

    crates/fixture-app/scripts/bundle.sh
    CARGO_TARGET_DIR=target/reflex-act cargo test -p reflex-act -- --ignored

They check the permissions first and fail with a clear message when one is
missing. They never prompt, and they only send input to the fixture.

Latency figures in this crate's docs are targets unless a command is given.
