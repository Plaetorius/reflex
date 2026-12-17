# reflex-learn

The learner (WP10). Tier 1 runs saved routines in about 100 ms (target) with no
model; a request no routine covers goes to tier 3, a cloud model, which is slow
and costs money. The learner turns a tier 3 run that succeeded and was verified
into a routine tier 1 can run, so the second time is fast.

## What it does

| Part | Item | Role |
|---|---|---|
| Trace recorder | `TraceRecorder` | Collects one tier 3 run: each step, the accessibility state before and after it (from an `AxSource`), each check outcome (from the executor's `ActionRecord`, through the `Recorder` trait). Assembly and redaction are `reflex_plan::TraceBuilder`'s. Typed text is always redacted; secure values are scrubbed. |
| Risk | `step_risks`, `UNRECORDED` | Per step: tier 3's risk label; the live gate decision recorded by the executor when it confirmed; `gate:unrecorded` when none was recorded; or a label from the `SafetyGate` asked again with the dialog context (`reflex_ax::dialog_context`, complete trees only). Raise only, deterministic. |
| Lifting | `Lifter`, `system_prompt`, `lift_input`, `parse_output` | One model call through `LlmProvider`. Sends the request and the steps, never a tree. |
| Checks | `check_lifted`, `LiftOutput`, `Checked` | Accepts the model's routine only if it is exactly the trace, generalized. Rules are listed in `src/check.rs`. |
| Learner | `Learner`, `write_entities` | Writes the run's entities to the entity cache, lifts, stores the routine in `shadow` under a unique `learned.<app>.<trigger>` id. |
| Promotion | `next_state`, `record_run`, `SlotFingerprint` (`FingerprintOf`), `Run` | Pure state machine: `active` after a passing replay with a different slot value and two clean runs; `demoted` on a failed check. The learner stores the fingerprint of the values a routine was learned with in its `Promotion::learned_from`, where `record_run` reads it; demotion keeps it. |

Safety rules enforced:

- A learned routine is stored in `shadow`, `source: learned`, with no stats or
  promotion, whatever the model wrote.
- Every step of the routine is a step the trace performed, in order, with the
  check that passed (same predicate once rendered). No step added, dropped or
  changed; no unchecked or model-checked step.
- A risky step keeps its risk label (`menu` cannot replace it). A learned
  routine is never `reversible`, and promotion never touches steps, so an
  active routine still confirms that step on every run.
- Steps, typed text and the slot mapping are proven against the run's real
  values (`TraceSecrets`, in memory only, never sent or stored); without them
  nothing is lifted. Only selector roles and titles compare without regard to
  case; URLs, chords, call names, identifiers and typed text compare exactly.
- Promotion compares slot values in one canonical form (entity: app and ids;
  text: normalized words); an uncertain comparison counts as the same value.
- No typed text, window content or secure value is stored: typed text is a
  slot placeholder only; no routine text may hold a request slot value, a trace
  slot value or an entity name or identifier outside a placeholder; the goal
  must be one of the step checks; one trigger, filled with the claimed values,
  must be the request.
- No element is stored by its content: a step whose selector (or a selector
  of its check) finds its element in the step's tree only through the
  element's value (`Selector::by_value`: a file name in a Finder list) is
  refused, unless that title is a `{slot}` placeholder.

Not wired into `reflex-app` yet.

## Tests

```
CARGO_TARGET_DIR=target/reflex-learn cargo test -p reflex-learn
CARGO_TARGET_DIR=target/reflex-learn cargo clippy -p reflex-learn --all-targets -- -D warnings
```

Tests run on fakes: `reflex_plan::ScriptedProvider` for the model (no network),
an in-memory store, a fake accessibility source and `reflex_gate::WordGate`.
