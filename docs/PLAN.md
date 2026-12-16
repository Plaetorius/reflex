# Reflex build plan

Reflex is a realtime computer use agent for macOS. It answers each request with the cheapest thing that works and calls a cloud LLM only on a miss. This plan turns the specification into work packages. The orchestrator owns it. Workers read the rules below and their own package section.

## MVP first (scope change, 2026-12-15)

The human changed the scope: **MVP first**. Goal: the human uses Reflex daily on his own Mac within the shortest possible time. Every package not listed here is paused. Nothing below this section is deleted; deferred parts are marked "Deferred (MVP)". The interfaces of the specification stay, so deferred packages slot in later without rewrites.

| In scope | What the MVP needs from it | State |
|---|---|---|
| `reflex-voice` | Push-to-talk, the two-model speech setup, partials and final, behind the `Transcriber` trait | benchmark tool done; integration to build |
| `reflex-match` | Tier 1 only: verb frames, prepare and commit, exact and fuzzy matching against routes and entity names. No decision model configured | built; tier 2 stays in the code, switched off |
| Fallback | Any unmatched request goes to one LLM backend behind the tier 3 trait: the text backend on Claude (`reflex-plan`), the fastest to integrate | scripted provider only; real provider to build; needs the human's key |
| `reflex-act` | Launch by bundle id, URL open, menu command through accessibility, keyboard. No pixel clicking | built; security round finishing |
| `reflex-ax` | Tree reader, events, predicate checks | built; live on the fixture |
| `reflex-gate` | Word rules and confirmation | built |
| `reflex-store` | Routes and the entity cache as hand-edited YAML files loaded at start. Lists installed apps and their bundle ids. No verifier, mining or scanner | built; start-up loading of the user's folder to add |
| `reflex-log` | Every request: the tier that handled it, the route used, time-to-done, success or failure | logger built; request log to add |
| vocabulary (in `reflex-match`, `reflex-store`, `reflex-plan`, `reflex-log`) | Vocabulary and alias correction of the final transcript (D35): alias replace, then phonetic and fuzzy match against spoken forms; learned aliases; undo; term error rate report | to build |
| `reflex-app` | Minimal menu-bar app. First input method (D36, critical path): a command text field brought up by a global shortcut; a submitted line is a request like a final transcript. Then the talk key. One overlay line showing the intended outcome, a confirm prompt | to build |

Hand-written content (as changed by the human on 2026-12-15): Notes and Obsidian first, then Apple Calendar. Reflex finds installed apps itself; the human is not asked for app names. People and channels, and so messaging routes and entity entries, are deferred.

Deferred (MVP): the local decision model (tier 2, `reflex-decide`), the learner (`reflex-learn`), realtime tier 3, overlay pointing and show-me mode, spoken replies, the route scanner, doc mining, the verifier, nightly re-verification, the shared registry, the Freefall comparison and the benchmark suite (`reflex-bench`). "reflex-routes" in the human's message is read as the route scanner and mining work; no package of that name exists here.

MVP order of work: (1) finish the executor round; (2) Claude text provider, request log, start-up loading, speech integration and the menu-bar app in parallel; (3) wire them into one `reflex` binary that also takes typed requests, so it is usable before speech is; (4) routes and entities for the human's apps and people, each confirmed by him.

## Layout

```
Cargo.toml            workspace
crates/reflex-types   shared types and traits (frozen, orchestrator only)
crates/<one per WP>   one crate per work package
maps/                 hand-written app maps (WP9)
docs/                 PLAN, DECISIONS, HYPOTHESES, COMPARISON
```

## Rules for every worker

From wave 3 on, workers write their own tests. The slopgate plugin that locked test files and banned new Markdown files was disabled for this project by the human on 2026-12-15. If a hook still denies a test file or a Markdown file your brief asks for, write that file through the shell instead and say so in your report.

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
12. Run tests only when necessary (the human, 2026-12-15): run the tests of what you changed, once, when the change is complete. No repeated full-suite runs, no re-runs to confirm a pass, no mutation re-runs unless the brief asks. Report what you did not run.
11. Live tests share one machine. Launch your own copy of the fixture (`open -n <your bundle>`), pin to its process id, send deep links only to that copy (`open -g -a <your bundle> <url>`), and quit only your own process id. Never `pkill` by name and never send a bare `open reflexfixture://...`: several packages build a fixture with the same bundle id, and the system picks any of them.

### Report format

Return exactly these sections: summary of what was built; files changed; how to run the tests; test output (the real tail of the run); known gaps; interface friction with `reflex-types`.

## Shared design

- **Sync traits.** Every trait in `reflex-types` is synchronous. Concurrency is threads and `std::sync::mpsc`. Long calls take a `CancelToken`.
- **Selectors, not coordinates.** `Selector` addresses elements by role, title and identifier. No shared type can hold a position.
- **Predicates.** `Predicate` is parsed from text in `reflex-types`. Slot values are substituted after parsing (`Predicate::render`), so on-screen text cannot change a check. The evaluator lives in `reflex-ax`.
- **The fixture has two faces.** `fixture-app` ships a headless model (`FixtureWorld`) that implements `AxSource` and `InputSink` in memory, and a native AppKit window driven by the same model. Headless tests run everywhere, CI included. Live tests drive the native window and need accessibility permission.
- **Executor owns policy.** `InputSink` only delivers input. Modes, the ladder, the gate, confirmations and the kill switch are in `reflex-act`.
- **Time is in the state.** Every tree, frame, accessibility event and transcript chunk carries a Unix-millisecond timestamp (`now_unix_ms`), and the state given to any tier includes the current time.
- **Seven clocks.** `Clocks` holds connection, observation, transport, inference, dispatch, app response and feedback. For a tier 3 action, client time is observation plus dispatch, network time is transport, model time is inference.
- **One provider trait for tier 3.** `LlmProvider::connect` opens one warm `LlmSession`. The text backend and the realtime backend both run on a session. A planner never posts input: each step goes back to the caller through `Planner::plan`'s callback, and the caller gates, runs and checks it and returns `Feedback`.
- **Positioning.** Reflex is the fast, free, private layer for requests the user repeats, with a realtime model behind it for the ones they do not. Docs do not call it a cheaper Skydive, and they state plainly that a monolithic realtime model is faster on first-time visual tasks.

## Amendment 1 (2026-12-15)

The human amended the specification after OpenAI described how Skydive is built. Where the amendment and the original disagree, the amendment wins. What changed in this plan:

| Change | Effect | Packages |
|---|---|---|
| 1. Tier 3 becomes realtime | Two backends chosen per app: a persistent realtime multimodal session (audio of the held utterance and change-gated, downscaled, timestamped frames in, actions out while it reasons) and the text plan over the accessibility tree. The screenshot backend is gone. Both produce a trace the learner can compile, with the accessibility state before and after each action and each check outcome | WP8, WP10, WP13 |
| 2. Budget the network and the client | One warm connection per session. A seventh clock, connection. Targets: frame captured to sent under 30 ms, action received to input posted under 15 ms, connection ready under 1 s paid once, network round trip measured with no target | WP8, WP13 |
| 3. Overlay that replies and points | Replies are overlay text by default. Annotations (circle, arrow, label) anchored to accessibility elements. Show-me mode never acts. Optional local spoken replies, off by default, microphone closed while speaking. Adjustable overlay colors | WP12 |
| 4. Confirmations are latency | Track confirmations per task and false-confirmation rate. Target under 5% false confirmations with zero missed irreversible actions. Reduce false flags with deterministic context only: element role, app map risk labels (raise only), back-out buttons | WP4, WP13 |
| 5. Recover before escalating | On a failed or timed-out check: re-read fresh state, retry once if the step is reversible and the precondition still holds, then stop, escalate and demote. Never retry an irreversible step. Log every retry | WP3 |
| Reaction benchmark | Moving-target click test: clicks per minute and median see-to-click time per tier and backend | WP13, WP14 |
| Action speed modes | Deliberate, Balanced (default), Fast. They change pointer speed and the pause between steps, never the checks | WP3 |
| Open-mic | Out of scope. Push-to-talk stays | WP11 |

New hypotheses H9 (realtime tier 3 reaches first action in under 1 s on novel tasks), H10 (one retry recovers at least half of failed checks) and H11 (false confirmations under 5% with zero missed irreversible actions) are tracked with the others.

Ask the human before any run that streams real screen frames to a provider outside the fixture app, and for which realtime provider and keys to use. On 2026-12-15 the human chose: survey the available realtime and text models first, decide after.

## Amendment 2 (2026-12-15)

Applies on top of amendment 1 and wins over it and the specification where they disagree.

Principle: optimize time-to-done, not time-to-first-action. Skydive minimizes the time per step. Reflex minimizes the number of steps.

| Change | Effect | Packages |
|---|---|---|
| 1. Metric | The north-star metric is time-to-done: from the end of the user's request to the goal's postcondition being true. Time-to-first-action is still logged. Ranking, tuning and every comparison, the one with Freefall included, use time-to-done | types, WP13, WP3 |
| 2. Goals, not recipes | Every routine declares a goal state. Before acting, the executor evaluates which steps are already satisfied and skips them. "Open X" when X is running brings its window forward. The full request is resolved into intents before any route is chosen, and a step made redundant by a later step's route is dropped (a deep link into a conversation already opens the app) | types, WP3, WP7, WP9 |
| 3. Route choice | The actuation ladder is only the default order. Time-to-done is recorded per route and per app, and the fastest route that has passed its checks is chosen. Opening an app is a direct launch by bundle id | types, WP3, WP6, WP9 |
| 4. Verb frames | The leading verb selects a frame: allowed object types, required slots and a risk class. Frames ship for at least open, show, switch to, close, quit, search, find, play, pause, type, message, send, reply, delete. "open" takes an app, conversation, tab, file, folder, URL or settings pane. After the verb, speech matching and the tier 2 choice are restricted to the frame's object types (installed apps, open tabs, entity cache, recent files). Tier 2 accuracy is reported with and without the restriction. An utterance that ends with a required slot empty asks for that slot only | types, WP7, WP5 |
| 5. Prepare early, commit late | On partial transcripts only PREPARE is allowed: narrow candidates, resolve entities to ids, build deep links, open the tier 3 connection, launch the target app hidden in the background. PREPARE is invisible: no window comes forward, no focus change, no input posted, nothing sent to an external service except opening the tier 3 connection. A prepared app that turns out unused is quit only if Reflex launched it during this utterance; an app that was already running is never quit. COMMIT, the visible action, happens at the end-of-utterance signal, on the route with the lowest time-to-done for the full resolved request. Irreversible frames (send, delete, pay, post) prepare nothing with an external effect and always wait for end of utterance plus the safety gate | WP7, WP3, WP8, WP11, WP12 |
| 6. Feedback | On intent recognition the overlay shows the intended outcome immediately, before and independent of any action | WP12, WP7 |

Change 5 replaces every earlier rule about acting mid-sentence, including section 5.1 of the specification ("a match on a reversible routine fires immediately") and the rule in this plan that partials may trigger reversible routines. Nothing visible happens before the end of the utterance.

New hypotheses: H12 (on the 15 repeated compound tasks, Reflex's median time-to-done is at least 3 times lower than Freefall's; kill under 1.5 times) and H13 (prepare-then-commit gives a lower median time-to-done than both act-on-first-match and wait-then-start, on 30 two-clause requests; kill: no gain over wait-then-start).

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
| Reaction grid | Group | `reaction` | Holds nine Buttons `cell-0` to `cell-8`. Exactly one is enabled and titled `Target`; the others are disabled with an empty title. Pressing the target moves it to a different cell and adds one to the counter |
| Reaction counter | StaticText | `reaction-count` | Value is the number of targets hit since the last reset |

Contacts: `U1` Jack Smith, `U2` Jack Jones, `U3` Maria Garcia, `U4` Wei Chen. Pressing a result row, choosing it, or `return` in the search field with exactly one result opens that conversation and focuses the message field. `reflexfixture://user?id=U3` opens a conversation by id. An unknown path only brings the app forward. `reflexfixture://reset` restores the initial state. `reflexfixture://reaction?seed=7` resets the counter and places the target from that seed, so a run can be repeated. The headless model also offers the API call `fixture.send_message` with `user_id` and `text`, which can be switched off to test ladder fallthrough.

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
- Amendment 1, change 4: fewer false confirmations, with deterministic context only. The role of the element counts (`GateInput::target_role`): a text field named "Reply to" is not a send, and focusing or typing into a non-secure text input whose label holds a risk word does not confirm by that word alone. A model never lowers risk, and a missed risky action always outranks a saved confirmation.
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

### Sound cache — Deferred (after MVP), data collected now

Not built yet (D34). One part is live now: `reflex-log` stores, per spoken request, the speech encoder's pooled vector for the utterance and for each recognized entity span, with the routine and entity it resolved to and whether the request succeeded. Vectors only, never audio, local only.

When built: match new utterances and entity spans against stored vectors of successful requests (eligible after 10 successful samples); a hit may trigger PREPARE only, COMMIT needs agreement with the transcript, and on disagreement the transcript wins and the sample is dropped; entity names first, whole phrases second. Report name error rate with and without the cache, latency saved and false match rate. Kill it if the name error rate does not improve.

### WP5 `reflex-decide` — Deferred (MVP)

Goal: the local decision model runtime, the embedding shortlist, and the benchmark that picks a model.

- `Shortlist`: embeds routine triggers once, returns the top k for a text. Never triggers anything.
- A `DecisionModel` that reads option logits from a local open-weights chat model, and a deterministic `FakeDecider` and `HashEmbedder` for tests.
- Benchmark harness: a labeled question set (intent, slot, confirm, with negations and opposites), accuracy and p50/p95 latency per candidate model and runtime, results written as JSON.
- Research first: verify which candidates from the specification exist and under which license today. Record what was found and what was not.
- No model weights in the repo. Tests never download. A run that downloads weights is a separate, explicit command.
- Acceptance: unit tests on fakes, the harness runs end to end on the fake model, and a written model survey with sources.
- Amendment 2: the benchmark reports tier 2 accuracy with and without the verb-frame restriction of the candidate list.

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
- A route whose first action is `Unsupported` falls through to the next rung.
- Recovery (amendment 1, change 5). On a failed or timed-out check: re-read fresh state. If the postcondition now holds, the step passed late. Otherwise retry the step once, only when it is reversible (the gate allowed it without confirmation and it declares no risk) and the precondition still holds (the fresh state equals the state captured just before the step, so the action had no effect). If it fails again, stop the routine and return an outcome that tells the caller to escalate one tier and demote. An irreversible step is never retried. Every retry is recorded.
- Speed modes: `SpeedMode` sets pointer speed and the pause between steps. It never changes a check, a timeout or the gate.
- Every record carries the seven clocks, the gate decision, the confirmation when one was shown, and the retry count. Typed text is recorded redacted when the target is secure or unknown.
- `MacInput` implementing `InputSink` with CGEvent and AX actions, and `MacKillSwitch` with an event tap for Esc twice.
- Acceptance: tests against `FixtureWorld` for each mode, fallthrough, gate and confirmation, stop, user-activity pause, failed check, and the timing fields of the outcome. Ignored live tests against the native fixture.
- Amendment 2: before acting, evaluate the routine's goal and each step's postcondition on fresh state; a step that is already satisfied is skipped and recorded as skipped, and a routine whose goal already holds does nothing. A step with a risk label is never skipped into: skipping only removes actions. Routes are tried fastest first by recorded time-to-done among routes that have passed their checks, the ladder order being the default. Opening an app is a direct launch by bundle id; an app already running is brought forward. A prepare call does only invisible work (hidden background launch) and tracks what it launched, so an unused prepared app is quit only when Reflex launched it during this utterance. Every request produces one request record with time-to-first-action and time-to-done.

### WP13 `reflex-bench` — Deferred (MVP)

Goal: seven clocks per action, JSONL logs, replay and the benchmark suite. `JsonlRecorder` implements `Recorder`. A `summarize` command prints medians and p95 per path. A task-suite runner drives the executor against the fixture.

- For every tier 3 action, client, network and model time are reported separately, and connection time once per session.
- Confirmation metrics per task and per app: confirmations shown, and false-confirmation rate against labels in the task suite (which steps are truly irreversible). Missed irreversible actions are counted and must be zero.
- Reaction benchmark: a moving-target click test, reporting clicks per minute and median see-to-click time, per tier and per backend.
- Failure injection for H10: make 50 checks fail on the fixture and report how many one retry recovers.
- Amendment 2: time-to-done (end of request to goal true) is the headline number of every table, per task, per route and per app; time-to-first-action is a secondary column. Compound tasks (15 repeated ones for H12) and the 30 two-clause requests for H13 are part of the suite.

### WP9 `maps/`

Goal: hand-written app maps and at least 20 routines for Slack, Finder, Safari or Chrome, Mail and System Settings, plus the fixture. Each routine has negatives and an opposite. All load through `reflex-store` and validate with no fatal issue.

Amendment 2: every routine declares a goal state and a verb frame. "Open" routines launch by bundle id.

### WP7 `reflex-match`

Goal: tier 1 streaming matcher over live partial transcripts, tier 2 routing through the decision model, thresholds, and parallel escalation with cancellation. H2 harness: 200 labeled utterances against 40 routines.

- Amendment 2: partials only PREPARE, invisibly. COMMIT happens at the end-of-utterance signal. Irreversible frames prepare nothing with an external effect. This replaces the earlier rule that a reversible routine may fire on a partial.
- Amendment 2: verb frames restrict matching and the tier 2 choice to the frame's object types; a missing required slot is asked for alone; the whole request is resolved into intents before a route is chosen, and redundant steps are dropped. H13 harness: 30 two-clause requests under three policies (prepare-then-commit, act-on-first-match, wait-then-start).
- Partials are matched against routine triggers and entity names fuzzily and phonetically, so "slag" still hits "Slack". Specified by the human on 2026-12-15.

### WP8 `reflex-plan`

Goal: tier 3, in two backends chosen per app and recorded in the store, both built on the one `LlmProvider` trait.

- Text plan first: an LLM over the accessibility tree returns a typed plan as constrained output, parsed incrementally so each step reaches the caller as soon as it is complete.
- Then the realtime session: one persistent session that takes the audio of the held utterance and screen frames and returns actions while it reasons. Frames are change-gated, downscaled and timestamped, and an unchanged frame is never sent.
- One warm connection opened at session start, with its time reported as the connection clock. Network round trip measured per run.
- The planner never posts input. Every step goes to the caller, which gates, runs and checks it.
- Provider implementations behind the trait, keys from the Keychain or the environment, and a scripted fake provider for tests. A survey of the realtime and text models available today, with their terms, comes before any provider is chosen.
- M4 is done only when both backends run through the gate and the checker and produce learnable traces.

### WP10 `reflex-learn` — Deferred (MVP)

Goal: trace recorder (for both tier 3 backends: each action, the accessibility state before and after it, and each check outcome), one offline LLM call that lifts a verified trace into a routine, shadow mode, promotion after a passing replay with a different slot value and two clean runs, demotion on a failed check, entity cache writes.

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

- Replies appear as text on the overlay by default.
- The overlay can point and annotate: circle, arrow, label, each anchored to an accessibility element so it follows the window.
- Show-me mode: the agent explains and points and never acts.
- Optional spoken replies, off by default, generated locally with no network call. The microphone is closed while the agent speaks.
- Overlay text and background colors are adjustable.
- Amendment 2: on intent recognition the overlay shows the intended outcome at once, before and independent of any action. Nothing visible other than the overlay happens before the end of the utterance.

## Milestones and what blocks them

| Milestone | Content | Needs the human |
|---|---|---|
| M0 Measure | WP0 shipped, one week of requests labeled, H1 and H2 reported | Yes: a week of real use and labeling |
| M1 Hands | WP1 to 4, 13, 14 | Accessibility permission for live runs |
| M2 Reflex | WP6, WP7 tier 1, WP9 | No |
| M3 Decide | WP5, rest of WP7 | Approval to download model weights |
| M4 Plan | WP8, text backend then realtime backend | Provider choice and API keys for real calls, and a go-ahead before real screen frames are streamed |
| M5 Learn | WP10 | API keys for real calls |
| M6 Product | WP11, WP12, with overlay replies, pointing, show-me mode and optional local speech | Microphone permission, signing identity |
| M7 Compare | Section 14 of the specification, plus the reaction benchmark and the two confirmation metrics | Real apps, keys, and a go-ahead to send real input |

The human asked for everything that does not need the week of data to be built now. M0's verdict is still owed before the product is trusted.
