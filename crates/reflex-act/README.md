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
  the routes in ladder order (`Routine::routes_by_rung`) and uses the first
  that exists. A route does not exist when a slot value it needs is missing
  (for example `{person.user_id}` when the slot is plain text), checked for
  every step before anything runs, or when the sink answers `Unsupported` to
  its first action. Once the first action has been delivered the run is
  committed to that route: a later failure never switches routes. A routine
  with a fatal `validate()` issue is refused. `Routine::status` is not looked
  at; the caller decides about shadow routines.
- `Executor::run_step(step, slots, ctx, index, cancel) -> StepOutcome` for a
  streamed step, and `run_plan_step(plan_step, ctx, index, cancel)`, which
  also returns the `Feedback` for the planner.
- `StepOutcome::to_trace_step(&PlanStep)` builds the learner's `TraceStep`
  (trees before and after, check record, clocks).

## The step engine, in order

1. **Stop.** The stop key or the cancel token ends the step (`Stopped`). In
   drive mode the engine waits while the user was active within 500 ms
   (configurable), re-checking stop and cancel, and reports that wait
   separately (`user_pause`) so it stays out of `dispatch_us`.
2. **Render** the action and the postcondition with the slot values. A
   render error fails the step and is not retried.
3. **Observe.** Snapshot the target app (in dry run too, when the source is
   trusted). The element the action lands on fills the gate input: the
   addressed node for `ax_press`, `ax_focus`, `ax_set` and `click`, the
   focused node for `type` and `press`, the row with that title for
   `choose`. `target_secure` is `None` when the node is unknown. For a
   `press` with focus in a text field the label stays `None`: the tree has no
   reliable "default button" on every app.
4. **Gate.** `SafetyGate::assess`. On `Confirm` in a live mode the
   `Confirmer` is asked with a short sentence; typed text is redacted when the
   target is secure or unknown. No means `NotConfirmed`: nothing is
   delivered, the routine stops, nothing escalates or demotes. Dry run
   records the decision and never asks.
5. **Deliver.** Dry run never calls the sink. Background calls
   `perform(app, action, true)`, drive `perform(app, action, false)`.
6. **Check.** A predicate is waited for with the step's `timeout_ms` or 2000
   ms (configurable). The stop key also cuts the wait short. An unchecked
   step is recorded with kind `unchecked`; a step that declares
   `check: model` is recorded with kind `model`. This crate calls no model,
   so a `model` step is not checked here; both count as debt in
   `RunOutcome`.
7. **Recover.** See below.
8. **Record.** One `ActionRecord` per step: rendered action (redacted when
   it writes text and the target is secure or unknown), rung, mode, gate
   decision, confirmation, retries, check, `ok`, error. Clocks:
   `dispatch_us` (from the step being taken to `perform` returning, without
   the user pause and the confirmation wait), `app_response_us` and
   `feedback_us` from the checker. `connection_us`, `observation_us`,
   `transport_us` and `inference_us` come from `RunContext::upstream`: they
   go into the first record of a routine run, and into every `run_step`
   record. A route skipped before it had any effect is not recorded; it is
   listed in `RunOutcome::skipped`.
9. **Pace.** After a passed step, a pause by speed mode: Fast 0 ms,
   Balanced 150 ms, Deliberate 600 ms (all configurable in
   `ExecConfig::pauses`). Never in dry run, never after the last step of a
   routine, and it never changes a check, a timeout or the gate.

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
   effect. The record shows `retries: 1` and the outcome a note.
3. If that also fails: `CheckFailed` with an explanation of expected versus
   seen (from `reflex_ax::explain`, with typed text scrubbed when the target
   was secure or unknown). The routine stops with `escalate` and `demote`
   set.

Never retried: a step that showed a confirmation, a step with a risk label,
or a step after which the state changed.

`RunOutcome` flags: `CheckFailed` escalates and demotes. `NoRoute` and a
failed step escalate; a step that failed with `NotFound` also demotes, since
the routine addresses an element that is not there. `NotConfirmed`,
`Stopped` and live-mode refusals do neither.

## macOS (`mac` module)

- `MacInput`: `call` goes through a pluggable `CallHandler` (none yet, so
  `Unsupported`); `open` runs `/usr/bin/open [-g] -u <url>` with an argument
  vector (never a shell); `launch`/`quit` by bundle id from a small registry
  (`fixture` is `dev.reflex.fixture`), and quit is a normal terminate;
  `ax_press`, `ax_focus`, `ax_set`, `choose` walk the app's AX tree (role,
  title, identifier; values are never read); `press` and `type` post
  keyboard events to the target process in background (`CGEventPostToPid`)
  and at the HID level in drive mode, typing with Unicode strings; `scroll`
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
