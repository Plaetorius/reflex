# Reflex build plan

Reflex is a realtime computer use agent for macOS. It answers each request with the cheapest thing that works and calls a cloud LLM only on a miss. This plan turns the specification into work packages. The orchestrator owns it. Workers read the rules below and their own package section.

## Layout

```
Cargo.toml            workspace
crates/reflex-types   shared types and traits (frozen, orchestrator only)
crates/<one per WP>   one crate per work package
maps/                 hand-written app maps (WP9)
docs/                 PLAN, DECISIONS, HYPOTHESES, COMPARISON
```

## Rules for every worker

1. Touch only the files your package lists. Never edit `crates/reflex-types`, the root `Cargo.toml`, `docs/` or another crate. Add dependencies only in your own crate's `Cargo.toml`.
2. `crates/reflex-types/src` is the frozen interface. Read it before writing code. If you need it changed, stop and say so in your report. Do not work around it with a private copy of a shared type.
3. Do not commit, push, or run git commands that change state. The orchestrator commits after review.
4. Build with your own target directory so parallel workers do not block each other: `CARGO_TARGET_DIR=target/<your-crate> cargo test -p <your-crate>`.
5. No test may touch a real third-party app or the network. Use fakes. The only app a test may drive is `fixture-app`.
6. Never send input to a real app other than `fixture-app`, and never in a test that runs by default. Live tests are marked `#[ignore]` and are run on purpose with `--ignored`.
7. Never read the value of a secure field. Never log a secret. No telemetry, no network call from tiers 1 and 2.
8. Every latency or accuracy number you write in a doc or comment is either measured by a benchmark in this repo, with the command that produced it, or carries the word "target".
9. `unsafe` needs a comment that says why it is sound. Public items are documented. `cargo clippy --all-targets -- -D warnings` and `cargo fmt --check` pass for your crate.
10. Write a `README.md` in your crate: what it does, how to run it, how to run its tests.

### Report format

Return exactly these sections: summary of what was built; files changed; how to run the tests; test output (the real tail of the run); known gaps; interface friction with `reflex-types`.

## Shared design

- **Sync traits.** Every trait in `reflex-types` is synchronous. Concurrency is threads and `std::sync::mpsc`. Long calls take a `CancelToken`.
- **Selectors, not coordinates.** `Selector` addresses elements by role, title and identifier. No shared type can hold a position.
- **Predicates.** `Predicate` is parsed from text in `reflex-types`. Slot values are substituted after parsing (`Predicate::render`), so on-screen text cannot change a check. The evaluator lives in `reflex-ax`.
- **The fixture has two faces.** `fixture-app` ships a headless model (`FixtureWorld`) that implements `AxSource` and `InputSink` in memory, and a native AppKit window driven by the same model. Headless tests run everywhere, CI included. Live tests drive the native window and need accessibility permission.
- **Executor owns policy.** `InputSink` only delivers input. Modes, the ladder, the gate, confirmations and the kill switch are in `reflex-act`.

## The fixture contract

Every package tests against this. App id `fixture`, bundle id `dev.reflex.fixture`, URL scheme `reflexfixture`.

| Element | Role | Identifier | Behaviour |
|---|---|---|---|
| Window | Window | `main` | Title `Fixture`, or `Fixture - <contact name>` when a conversation is open |
| Search field | TextField | `search` | `cmd+k` focuses it. Its value filters the results by case-insensitive substring. Empty value means no results |
| Results | List | `results` | One Row per matching contact, title is the contact name |
| Message field | TextField | `message` | Enabled only when a conversation is open |
| Send | Button | `send`, title `Send` | Appends the message to the transcript and clears the field. `return` in the message field does the same |
| Transcript | List | `transcript` | One Row per sent message, title is the text |
| Delete | Button | `delete`, title `Delete` | Clears the transcript |
| Cancel | Button | `cancel`, title `Cancel` | Closes the conversation. `escape` does the same |
| Password | TextField, secure | `password` | Value is never readable |
| Mute | CheckBox | `mute`, title `Mute` | Toggles, value `0` or `1` |
| Status | StaticText | `status` | Describes the last action |

Contacts: `U1` Jack Smith, `U2` Jack Jones, `U3` Maria Garcia, `U4` Wei Chen. Pressing a result row, choosing it, or `return` in the search field with exactly one result opens that conversation and focuses the message field. `reflexfixture://user?id=U3` opens a conversation by id. An unknown path only brings the app forward. `reflexfixture://reset` restores the initial state. The headless model also offers the API call `fixture.send_message` with `user_id` and `text`, which can be switched off to test ladder fallthrough.

## Work packages

Status values: todo, running, review, done.

| WP | Crate | Milestone | Depends on | Wave |
|---|---|---|---|---|
| 1 | `reflex-types` | M1 | none | done by orchestrator |
| 0 | `reflex-log` | M0 | none | 1 |
| 4 | `reflex-gate` | M1 | 1 | 1 |
| 6 | `reflex-store` | M2 | 1 | 1 |
| 14 | `fixture-app` | M1 | 1 | 1 |
| 5 | `reflex-decide` | M3 | 1 | 1 |
| 2 | `reflex-ax` | M1 | 1, 14 | 2 |
| 3 | `reflex-act` | M1 | 1, 4, 14 | 2 |
| 13 | `reflex-bench` | M1 | 3 | 3 |
| 9 | `maps/` | M2 | 6 | 3 |
| 7 | `reflex-match` | M2, M3 | 5, 6 | 3 |
| 8 | `reflex-plan` | M4 | 1, 2 | 3 |
| 10 | `reflex-learn` | M5 | 7, 8 | 4 |
| 11 | `reflex-voice` | M6 | 1 | 1 (benchmark first) |
| 12 | `reflex-app` | M6 | 3, 7 | 5 |

Packages in the same wave run in parallel. WP2 and WP3 wait for the fixture so their integration tests have something to drive.

### WP0 `reflex-log`

Goal: a tiny logger that records every request the user speaks or types for a week, and a labeling CLI. It answers H1 and H2 before the product is trusted.

- Binary `reflex-log` with subcommands: `add <text>` (one request, typed), `capture` (reads requests from stdin, one per line, until EOF), `label` (interactive: shows each unlabeled request and asks which tier would resolve it, the routine it maps to, and whether it is reversible), `report` (H1 and H2 inputs: share of requests labeled tier 1 or 2, per-routine counts, count of distinct routines, as a table and as JSON), `export` (JSONL).
- Storage: one JSONL file under `~/Library/Application Support/Reflex/requests.jsonl`, overridable with `--file`. Nothing leaves the machine.
- Depends only on `reflex-types` for `Tier`.
- Acceptance: add, capture, label (driven through stdin in a test), report and export round trip on a temp file. The report states H1 as a percentage with its numerator and denominator, and prints "not enough data" under 20 labeled requests.

### WP4 `reflex-gate`

Goal: the deterministic safety gate, `WordGate`, implementing `SafetyGate`.

- Normalization before matching: Unicode compatibility folding (NFKC), case folding, removal of invisible and zero-width characters, stripping of combining marks, and Cyrillic and Greek lookalikes mapped to Latin.
- A multilingual word list of irreversible actions: send, submit, post, delete, remove, erase, buy, pay, transfer, password, credentials, sign in, unsubscribe, cancel subscription. At least English, French, Spanish, German, Portuguese, Italian.
- Text scanned: the target label, selector titles, URL, call name and arguments, the declared risk label. Typed text is not scanned, since a message may say "send" freely, and typing into a secure field always confirms.
- Any declared risk label confirms. An advisory score at or above a threshold confirms. Neither can lower a verdict.
- Back-out buttons (Cancel, No, Close and translations) never ask, when the whole normalized label is a back-out word. "Cancel subscription" still confirms.
- Extra words from configuration can only add confirmations. There is no allow list.
- Whole-word matching, so "postpone" does not match "post".
- Acceptance: table-driven tests for each rule, homoglyph and zero-width evasion cases, every language, false-positive cases, and a property test that adding words or raising the score never turns Confirm into Allow.
- Freefall's `src/freefall/decide/local.py` is reference reading. If code is ported, keep its MIT notice beside the code and report it so `THIRD_PARTY.md` can list it.

### WP6 `reflex-store`

Goal: `SqliteStore`, implementing `Store`, on SQLite through `rusqlite` with the bundled feature.

- Tables for routines, entities, app maps, per-app plan backend and URL schemes. Routines and maps are stored as JSON with indexed key columns.
- `open(path)` and `open_in_memory()`. Schema version table and migrations from zero.
- `record_run` keeps the last 50 durations per routine and stores the median in `stats.p50_ms`.
- Loader for YAML routines and app maps from a directory (`load_dir`), used by WP9. Reject routines with fatal validation issues, return non-fatal ones as warnings.
- Acceptance: every trait method, ambiguity (two Jacks, most recent first), case-insensitive name lookup, persistence across reopen, rejection of invalid routines, concurrent access from two threads.

### WP14 `fixture-app`

Goal: the test app, following the fixture contract above.

- Library: `FixtureWorld`, a headless model implementing `AxSource` and `InputSink`. `subscribe` delivers an `AxEvent` for every state change. A configurable response delay simulates app response time. `set_api_enabled(bool)`.
- Binary `fixture-app`: a native AppKit window built with `objc2`, rendering the same model, with real accessibility roles, titles and identifiers matching the contract, and the `reflexfixture` URL scheme. A script builds `Fixture.app` with an `Info.plist` that declares the scheme.
- Acceptance: headless tests for every row of the contract table and every event. The binary builds and the bundle script produces a launchable app. A live smoke test, ignored by default, launches the bundle and quits it.

### WP5 `reflex-decide`

Goal: the local decision model runtime, the embedding shortlist, and the benchmark that picks a model.

- `Shortlist`: embeds routine triggers once, returns the top k for a text. Never triggers anything.
- A `DecisionModel` that reads option logits from a local open-weights chat model, and a deterministic `FakeDecider` and `HashEmbedder` for tests.
- Benchmark harness: a labeled question set (intent, slot, confirm, with negations and opposites), accuracy and p50/p95 latency per candidate model and runtime, results written as JSON.
- Research first: verify which candidates from the specification exist and under which license today. Record what was found and what was not.
- No model weights in the repo. Tests never download. A run that downloads weights is a separate, explicit command.
- Acceptance: unit tests on fakes, the harness runs end to end on the fake model, and a written model survey with sources.

### WP2 `reflex-ax`

Goal: the macOS accessibility layer and the model-free checker.

- `eval(&Predicate, &AxTree) -> bool`, pure, for every predicate variant.
- `EventChecker<S: AxSource>` implementing `Checker`: evaluate once, then on each event from `subscribe`, until true, timeout or cancel. Reports app response and feedback durations.
- `MacAx` implementing `AxSource` with `AXUIElement` and `AXObserver`. Roles normalized. Secure field values never requested.
- URL scheme scan: read `CFBundleURLTypes` from each app's `Info.plist` under a directory.
- Acceptance: evaluator table tests, checker tests against `FixtureWorld` including a delayed change and a timeout, scan tests on a temp directory of fake bundles, and ignored live tests against the native fixture.

### WP3 `reflex-act`

Goal: the executor.

- `Executor` runs a routine or a stream of plan steps: orders routes by rung, renders slots, asks the gate, asks the `Confirmer` on Confirm, delivers through an `InputSink`, waits on the `Checker`, records to a `Recorder`.
- Modes: dry-run (default, the sink is never called), background, drive. Drive pauses while the user is active. A stop request aborts. Live modes refuse to start when `KillSwitch::can_monitor` is false.
- A route whose first action is `Unsupported` falls through to the next rung. A failed check stops the routine and returns an outcome that tells the caller to escalate and demote.
- `MacInput` implementing `InputSink` with CGEvent and AX actions, and `MacKillSwitch` with an event tap for Esc twice.
- Acceptance: tests against `FixtureWorld` for each mode, fallthrough, gate and confirmation, stop, user-activity pause, failed check, and the timing fields of the outcome. Ignored live tests against the native fixture.

### WP13 `reflex-bench`

Goal: six clocks per action, JSONL logs, replay and the benchmark suite. `JsonlRecorder` implements `Recorder`. A `summarize` command prints medians and p95 per path. A task-suite runner drives the executor against the fixture.

### WP9 `maps/`

Goal: hand-written app maps and at least 20 routines for Slack, Finder, Safari or Chrome, Mail and System Settings, plus the fixture. Each routine has negatives and an opposite. All load through `reflex-store` and validate with no fatal issue.

### WP7 `reflex-match`

Goal: tier 1 streaming matcher over live partial transcripts, tier 2 routing through the decision model, thresholds, and parallel escalation with cancellation. H2 harness: 200 labeled utterances against 40 routines.

- Partials may only trigger reversible routines. Irreversible ones wait for the final transcript.
- Partials are matched against routine triggers and entity names fuzzily and phonetically, so "slag" still hits "Slack". Specified by the human on 2026-12-15.

### WP8 `reflex-plan`

Goal: tier 3. `Planner` built on `LlmProvider`, constrained typed-plan output parsed incrementally so steps stream, text and vision backends chosen per app, provider implementations behind the trait with keys from the Keychain or the environment, and a scripted fake provider for tests.

### WP10 `reflex-learn`

Goal: trace recorder, one offline LLM call that lifts a verified trace into a routine, shadow mode, promotion after a passing replay with a different slot value and two clean runs, demotion on a failed check, entity cache writes.

### WP11 `reflex-voice`

Goal: push-to-talk and local speech-to-text behind `Transcriber`. English only, local, macOS on Apple Silicon. Specified by the human on 2026-12-15.

- Two models. Live partials and end of utterance: `nvidia/parakeet_realtime_eou_120m-v1`, feeding tier 1. Final transcript: NVIDIA Parakeet TDT 0.6B v2, run on the full utterance once the end-of-utterance token fires, feeding tiers 2 and 3.
- Push-to-talk first. The microphone is open only while the key is held.
- One Rust trait, `Transcriber`: partials, an end-of-utterance event, a final transcript. Nothing else in the codebase knows which model is behind it.
- Both models run through Core ML on the Neural Engine. A minimal Swift shim behind the trait is allowed. No Python at runtime.
- No audio or transcript leaves the machine. Nothing is written to disk unless logging is switched on.
- **First task, before any integration: a benchmark on this Mac.** 100 spoken commands of the kind we target. Per option: word error rate, exact-match rate on trigger phrases, time to first partial, time from end of speech to final transcript, memory, CPU. Options: the two-model setup, Parakeet Unified 0.6B alone, Moonshine v2 Medium (MIT, ONNX, CPU). Pick by the numbers and log it in `docs/DECISIONS.md`. Keep the two-model setup unless another option wins on trigger exact-match and latency together.
- Before starting, verify each model's name, availability and license on its Hugging Face card, and flag anything that blocks commercial use.

### WP12 `reflex-app`

Goal: the `reflex` binary and menu-bar app: overlay showing the next action, confirmations with countdown, settings, history.

## Milestones and what blocks them

| Milestone | Content | Needs the human |
|---|---|---|
| M0 Measure | WP0 shipped, one week of requests labeled, H1 and H2 reported | Yes: a week of real use and labeling |
| M1 Hands | WP1 to 4, 13, 14 | Accessibility permission for live runs |
| M2 Reflex | WP6, WP7 tier 1, WP9 | No |
| M3 Decide | WP5, rest of WP7 | Approval to download model weights |
| M4 Plan | WP8 | API keys for real calls |
| M5 Learn | WP10 | API keys for real calls |
| M6 Product | WP11, WP12 | Microphone permission, signing identity |
| M7 Compare | Section 14 of the specification | Real apps, keys, and a go-ahead to send real input |

The human asked for everything that does not need the week of data to be built now. M0's verdict is still owed before the product is trusted.
