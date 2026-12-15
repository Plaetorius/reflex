# reflex-plan

(Intended path: crates/reflex-plan/README.md. The Markdown hook refused to create it.)

Tier 3 of Reflex: a cloud model, called only when tiers 1 and 2 miss. Reflex is the fast, free, private layer for requests the user repeats, with a realtime model behind it for the ones they do not. On a first-time visual task, a monolithic realtime model is faster than this path. Every request tier 3 solves becomes a trace the learner compiles into a local routine.

**No provider is wired yet.** The human chooses one after the survey in MODELS.md. This crate has no network code and no HTTP or WebSocket dependency. Every test runs on `ScriptedProvider`, a scripted fake.

## What it does

- `TextPlanner`: a model over the accessibility tree returns a typed plan.
- `RealtimePlanner`: one persistent multimodal session takes the audio of the held utterance and change-gated, downscaled, timestamped screen frames, and returns actions while it reasons.

The two share a few things:

- **One session.** Both run on the `reflex_types::LlmProvider` / `LlmSession` trait, through one warm session opened by `Planner::connect`. That call returns the connection clock. Calling `plan` without a session returns `PlanError::NotConnected`; nothing connects lazily.
- **One loop.** Both use the same incremental parser, validator and feedback loop:
  - Each step reaches the caller as soon as its line is complete.
  - The caller gates, runs and checks the step, and returns `Feedback`. The planner sends that feedback back to the model as text.
  - After `CheckFailed`, the planner sends a fresh tree and the model re-plans. The number of re-plans is bounded.
  - `NotConfirmed` and `Stop` end the request.
- **It never acts.** A planner never posts input.

### The realtime backend's extra rules

- `PlannerConfig::allow_frames` is false by default. While it is false, `RealtimePlanner::plan` returns `PlanError::MissingInput` before sending anything. Frames never leave the machine by default.
- The provider must take frames, and audio when the request has audio. Otherwise the planner returns `LlmError::Unsupported`.
- The held utterance's audio is sent once per request. No other audio is ever sent.
- A frame is sent only when the `Observer` returns one, at the start of the turn and after each step's feedback. `ChangeGate` wraps a `FrameSource`:
  - it captures at `max_side` (default 1024);
  - it fingerprints the pixel data with 64-bit FNV-1a;
  - it never returns a frame equal to the last one it returned.
- `PlanStats::frames` gives capture-to-sent time per frame. Compare it with the 30 ms target; this crate has not measured it on a real screen.
- If the session drops, the planner reconnects once per request. The reconnect time is reported as connection time again.

### Validation

Model output is untrusted. Before a step is handed over, it must pass these checks:

- A `press` chord parses.
- `expect` parses as a `Predicate` and renders against the step's slots.
- Every placeholder in the action is in `slots`.
- An `open` URL renders with `StepAction::render` and has an allowed scheme: `http`, `https`, the app map's schemes, the configured extras, or schemes the store records for the app's bundle. `file`, `javascript`, `data`, `vbscript`, `about` and `blob` are never allowed.
- A `call` name is listed in the app map.

An invalid line is not run. The model is told why. After `max_invalid_lines` invalid lines, the request fails with `Malformed`. In show-me mode, steps are dropped and counted, and only replies and annotations reach the caller.

### The rest

- **Prompt.** `prompt` builds the system prompt and the per-request turn.
  - The predicate grammar is copied at build time from the doc comment of `reflex_types::Predicate`, so it cannot drift.
  - Screen text and app maps go inside `<<<UNTRUSTED name>>> ... <<<END UNTRUSTED>>>` blocks. The delimiter is broken up inside the content, and each block has a length bound.
  - Secure values are scrubbed.
  - The tree has a node budget.
- **Backend choice.** `choose_backend(store, map, realtime_enabled)` implements decision D18.
- **Keys.** `KeySource` has two implementations: `EnvKeySource` (one variable per provider) and `KeychainKeySource` (macOS only). `KeychainKeySource` runs `/usr/bin/security find-generic-password -s dev.reflex.tier3 -a <provider> -w` with an argument vector and reads the key from the pipe. Keys are wrapped in `ApiKey`, whose `Debug` prints `***`. They are never written to disk or put in an error.
- **Traces.** `TraceBuilder` assembles a `reflex_types::Trace` from the planner's steps and the executor's per-step records.

## Line format

The model writes newline-delimited JSON, one event per line:

    {"action": {"press": "cmd+k"}, "slots": {}, "expect": "focused(id=search)", "risk": null}
    {"action": {"type": "{person}"}, "slots": {"person": "Maria"}, "expect": "value(id=search) contains {person}", "risk": null}
    {"reply": "Opening the conversation with Maria."}
    {"annotate": {"kind": "circle", "target": {"identifier": "search"}, "text": "Search here"}}
    {"done": true}

- A step line is a `PlanStep` as JSON. It must have `action`, may have `slots`, `expect`, `risk`, `via` and `check`, and nothing else.
- `wire::line_schema()` is the JSON Schema of one line. It goes into `SessionConfig::json_schema`.
- The parser takes bytes. A delta may end mid-line, mid-escape or mid-character.
- Blank lines and code fences are skipped. A trailing line without a newline is parsed at the end of the turn.
- The line length and the number of steps are bounded.

## Running the tests

From the workspace root:

    CARGO_TARGET_DIR=target/reflex-plan cargo test -p reflex-plan
    CARGO_TARGET_DIR=target/reflex-plan cargo clippy -p reflex-plan --all-targets -- -D warnings
    cargo fmt -p reflex-plan -- --check

No test touches the network, a real provider or the real Keychain.
