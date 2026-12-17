# Reflex build plan

The orchestrator owns this file. It breaks the consolidated plan v2 into work and records where the build stands. Workers read section 6 and the parts their brief points to.

## 1. What Reflex is

A voice and text computer use agent for macOS. It reads the user's intent, takes the shortest route to the goal, and calls a large model only when nothing cheaper works.
Reflex is the fast, free, private layer for requests the user repeats, with a model behind it for the ones they do not.
On a first-time visual task a monolithic realtime model such as Skydive is faster. Reflex is not a cheaper Skydive.

## 2. Source of truth and deviations

The consolidated plan v2 (`docs/spec/08-consolidated-plan-v2.md`, local, not in git) replaces the original specification, both amendments and the separate instruction blocks. Where an older document disagrees, v2 wins (D49).

Decisions the human made explicitly after the text v2 consolidates still stand. Each is a recorded deviation:

| v2 says | What stands | Decision |
|---|---|---|
| Dry-run is the default (section 2) | In the app, real mode is the default. One-shot `reflex run` stays dry unless `--real`. An unreadable config falls back to dry run. Dry run stays visibly different (DRY/REAL badge, REAL indicator) | D42 |
| Rust; a minimal Swift shim only where a framework requires it (section 2) | The menu-bar shell is a full Swift app ("where swift is better use swift"). It holds no logic; it runs `reflex serve` and speaks JSON lines | D33 |
| No audio written to disk unless logging is on; vectors only (6.3, 12) | An opt-in local switch (`keep_audio`, off by default) keeps voice recordings for development. The log still holds no audio | D43 |
| Investigate, do not build, decode-time hotword biasing (6.4) | Phrase preference in the recognizer is built, under fixed rules | D44 |
| Route registry deferred (13, 14) | The menu-bar scanner is built and switchable (`menus.enabled`, off by default) | D41 |
| Hand-written routes only for the apps and people the human names, each confirmed by him (13) | A Discord message routine by keyboard, `shadow` until one supervised run | D47 |
| Deferred order: tier 2, learner, realtime, overlay, pixels, registry, bench, polish (13) | Built ahead of order at the human's request: learner (crate done, not wired), Settings and History windows, launch at login, a Reflex-drawn pointer (built, D50) | D48 |
| Ask the human for 5 apps, 10 people or channels, system actions (13, 19) | He chose Notes, Obsidian and Apple Calendar and said Reflex must find apps itself (D32). **Open question to the human:** the people and channels list, and the system actions he uses most | open |

## 3. Status by MVP package (v2 section 13)

"Real use" means run on the human's own Mac in normal use, not in tests or orchestrated trials. "Trials" means the supervised real-app trials of D29.

| Package | MVP content | Built | Real use |
|---|---|---|---|
| `reflex-types` | Shared types and traits, deferred parts included | built | not applicable |
| `reflex-app` | Menu-bar app, text field, talk key, overlay line, confirm prompt | built (Swift shell plus `reflex serve`). Since: follow-up answers to an asked slot, practice mode, the drawn pointer (D50), cat menu-bar icon and app icon, Dock menu with Settings. **Open:** a menu-bar click was reported dead on the human's machine; the shell now handles it directly, not yet confirmed on that machine | yes: real talk-key presses (D43) |
| `reflex-match` | Verb frames, request resolution, prepare and commit, tier 1, vocabulary correction | built; matching scope (7.4) built and measured (`docs/HYPOTHESES.md`, H2). Since: front-app phrases, restart rule (stutters, false starts and corrections run the command meant; negations still block), a trigger naming an app in the singular counts as naming it | tier 1: yes, through the app. Vocabulary correction on real speech: unknown |
| `reflex-plan` | One tier 3 backend as the fallback | built: Claude text backend (D28, D30), spend cap (D31), model pick among routines (D38). Since: an OpenAI-compatible adapter (local servers or a cloud), custom instructions, per-app notes, a short memory (off by default), a destinations list, a zoom helper for frames | unknown; measured only on fixture requests. The OpenAI-compatible adapter has not run against a real server |
| `reflex-act` | Launch by bundle id, URL open, menu command via accessibility, keyboard, dry-run and live, kill switch | built. Since: system calls, chords through the active layout, target hints with the element's frame read on demand and never stored | launch, switch, quit: yes. Keyboard: trials. Menu command on a real app: not yet (D48) |
| `reflex-ax` | Tree reader, events, predicate checks, installed-app list | built | trials on Notes, Obsidian, Calendar; in the app: yes |
| `reflex-gate` | Word rules, normalization, confirmation | built; v2 8.5 list audit done, 0 missed of 255 | runs on every real request of the app; false-confirmation rate on real use: not measured |
| `reflex-store` | Hand-edited routes, routines, entities, system routes, vocabulary | built; system routes including System Settings panes (section 4) | yes: start-up loading in the app. Entities: none written (people deferred, D32) |
| `reflex-log` | Section 12 logging | built; section 12 intents and retries in a resolution record per request. Since: confirmations per task in the report; hashed log mode drops action text | the app logs its requests; the labeled week is not done (D28) |
| `reflex-voice` | Benchmark first, then the local setup | local two-model setup built (provisional, D28). Measured on 10 labeled real presses only (`docs/HYPOTHESES.md`); the 100-command benchmark not done. Since: keep audio decided per press, practice takes kept with their label, a dropped press discarded, hands-free behind a wake phrase (off), the speech helper restarts when it dies | yes: real presses (D43). Phrase preference on real speech: not yet (D48). Hands-free: not yet tried live |
| `fixture-app` | Native test app with known elements | built | not applicable |

Owed from the MVP before it counts as used for real (D48): the phrase preference on real speech, the spoken yes, a menu command on a real app, the Discord message. Each waits for the human at the Mac.

Other crates: `reflex-decide` (tier 2, wired into the app behind a switch, off; model not chosen, D54), `reflex-learn` (learner, wired into the app behind `learn.enabled`), `reflex-bench` (in work; `compare` built, not run), `reflex-trials` (real-app trial runner; `check` built, not run), `reflex-mcp` (MCP server over stdio; reaches the running app through the engine socket; dry run unless allowed).

Also: `reflex-ocr` (on-device text recognition and text locating; not wired into the app; screen capture behind a feature that is off).

Built, not yet tried live: shapes (box, circle, arrow, label, numbers, X to close), barge-in (outcome `replaced`), early start (`act_early`, off), show-me, the pixel route and pointer gestures (`pixel_route`, off), sound exemplars (off), hands-free (off), the microphone picker and mute, `reflex-mcp` with a real client, replay as a dry run.

Draw-around (D55): the human's first live try failed on 2026-12-16; a fix is installed but unconfirmed.

Also built since: one engine at a time (lock file), clipboard and Finder routines (copy, cut, show in Finder and the common folders active; the rest shadow, `maps/README.md`), DMG and install scripts with an opt-in hardened runtime (`HARDENED=1`, `docs/INSTALL.md`).

Open, in no order: confirming the draw-around fix, the menu-bar click (handled directly, unconfirmed on the human's Mac), tier 2 model choice, realtime tier 3 provider, wiring `reflex-ocr` into the app, first live tries of the items above, verifier runs on real apps, the benchmark suite and the Freefall comparison (built, not run), a signing identity.

## 4. Gaps against v2

- [x] **7.4 Matching scope.** Candidates are global system routes plus the frontmost app's routes, narrowed by the verb frame; other apps only when named. Built and measured on the hand-written set (`docs/HYPOTHESES.md`, H2). Real use: not measured.
- [x] **9.4 System routes.** v2 asks for about 40 intents (v2's count). Exist, active: switch back, hide, minimize, restore, full screen and exit, web search, volume up and down, mute and unmute, play/pause, next and previous track, dark mode, Spotlight, Mission Control, show desktop, brightness up and down. Exist, shadow until a live run: close window, new window, new tab, lock, screenshot, selection screenshot, sleep, empty trash. Direct calls first, keyboard as fallback where the app is known. System Settings panes are system routes: fourteen open by voice from any app (`maps/system-settings.yaml`), two stay shadow. "Do not disturb" opens the Focus pane: no public URL, call or command turns a Focus on or off, so nothing claims to. Log out, restart and shut down now exist as routes, and the gate asks for them. None of the system calls has run on a real machine yet (`reflex-act` README).
- [x] **9.4 "Previous app"** from app activation notifications: the shell forwards activations and the engine keeps a history. Real use: unknown.
- [ ] **8.3 Keyboard layout and shortcut bindings.** Layout: built; chords go through the active layout (`UCKeyTranslate`), the ANSI table only when no layout can be read. An app's own menu shortcuts are read by the menu scanner. The user's system shortcut bindings: read from the symbolic hotkeys preference for Show Desktop, Spotlight, Mission Control and selection screenshot (`reflex-act`); per-app user key equivalents are not read.
- [x] **6.1 Input trait for sources without text.** `IntentSource` and `IntentCandidate` in `reflex-types` (`input.rs`): a source emits intent candidates with confidence. No source uses it yet.
- [x] **Section 12 logging fields.** Resolved intents with slots and retries are in a resolution record per request (`resolutions.jsonl`); confirmations per task and action clocks landed: raw and corrected text, rule fired, resolved intents with slots, tier, route, time-to-done, retries, confirmations, outcome, tier 3 fall-through flag, pooled speech vectors.
- [x] **8.5 Gate word list** against v2's list. Log out, restart, shut down and lock now ask. The audit added 80 irreversible labels, English and French: 0 missed of 255 (`crates/reflex-gate/README.md`).
- [ ] **6.3 The 100-command benchmark on the human's own recordings.** Not done. 10 labeled real presses are measured (`docs/HYPOTHESES.md`); that sample cannot rank the speech options. Practice mode and `keep_audio` (D43) can supply the recordings.

## 5. Order of work

### Deferred items, v2 order

| # | Item | State |
|---|---|---|
| 1 | Tier 2 local decision model | wired into the app behind a switch, off by default (D54); model choice and the yes to switch it on wait for the human; waits for the logged week at M3 (D49) |
| 2 | Learner | done out of order: `reflex-learn` wired into the app behind `learn.enabled`. Phrases for existing routines live since D38 |
| 3 | Realtime tier 3 | `RealtimePlanner` against the trait and a scripted provider; no provider chosen (D28); frames off by default |
| 4 | Overlay replies, pointing, show-me, spoken replies | out of order: a drawn pointer (yarn ball tied to the pill) shows only for a press or click of an on-screen control (D50), with a Preview in Settings. Replies, annotations, spoken replies, show-me, draw around an element on request (D55) and shapes (box, arrow, label, numbers, X to close) built. Draw-around's first live try failed on 2026-12-16, fix installed, unconfirmed; the rest not yet tried live |
| 5 | Pixel clicking and vision | off (D30); pixel click as a last fallback and pointer gestures (right, middle, double, held click, drag, stroke) built behind `pixel_route`, off, with fixed gate rules, not yet tried live; `reflex-ocr` built, not wired, capture off; zoom helper in `reflex-plan` |
| 6 | Route registry | menu-bar scanner only, out of order, switchable (D41); mining (stored only, D53), verifier and re-verification on app update built; verifier runs on real apps wait for the human |
| 7 | Benchmark suite | in work; fixture task suite, reaction test and H10 injection exist in `reflex-bench`; `reflex-bench compare` and `reflex-trials check` for the Freefall comparison built, not run |
| 8 | Polish: background mode, speed modes, settings, signed build | Settings and History windows, launch at login, cat menu-bar icon and app icon, Dock menu built out of order (D48). Background and speed modes in Settings, engine side built. DMG and install scripts, opt-in hardened runtime built. Signed and notarized build: needs a signing identity |

### Milestones (v2 section 15) and what each needs from the human (section 19)

| Milestone | State | Needs from the human |
|---|---|---|
| M1 MVP | typed requests work end to end; gaps in section 4 open; the menu-bar click is handled directly, unconfirmed on the human's Mac | people and system actions list (open); a go-ahead before each real-input run outside `fixture-app`; confirm each hand-written routine works |
| M2 Voice | local voice and vocabulary correction built; 10 real presses measured; the 100-command benchmark not done | 100 recorded commands, through practice mode or `keep_audio` (D43) |
| M3 Measure | not started; one-week study dropped as a gate (D28), still needed for H1 and the tier 2 choice (D49) | a week of real use, labeled; stop and report if H1 is under 30% |
| M4 Decide | wired into the app behind a switch, off; no model chosen (D54) | model choice and the yes to switch it on |
| M5 Plan complete | text backends: Claude and OpenAI-compatible; no realtime provider | realtime provider and keys; go-ahead before streaming real screen frames; spend above normal use |
| M6 Learn | wired into the app behind `learn.enabled` | API spend within D31 caps |
| M7 Product | Settings, History, launch at login, icons, Dock menu, drawn pointer (D50), replies, annotations, spoken replies, speed and background modes, show-me, draw-around, shapes, replay, microphone picker, DMG and install scripts built; draw-around's fix unconfirmed, the rest of the new items not yet tried live | signing identity; product name before anything public (default Reflex, D2) |
| M8 Registry | scanner, mining (stored only), verifier and re-verification built | test accounts before verifying apps that need sign-in; go-ahead for verifier runs on real apps |
| M9 Compare | harness built (`reflex-bench compare`, `reflex-trials check`), not run | real apps, keys, go-ahead to send real input |

## 6. Rules for every worker

Roles (v2 section 1): the orchestrator owns this plan, the interfaces, integration, review and reports. Each worker owns one package and returns code, tests and notes. Workers do not change the plan or shared types: they stop and report.

1. Touch only the files your brief lists, usually one crate. Never edit `crates/reflex-types`, the root `Cargo.toml`, `docs/` or another crate. Add dependencies only in your own crate's `Cargo.toml`.
2. `crates/reflex-types/src` is the frozen interface. Read it first. If you need a change, stop and say so. No private copy of a shared type.
3. Never run `git stash`, `git checkout`, `git reset`, commit or push. The orchestrator commits after review.
4. Build with your own target directory: `CARGO_TARGET_DIR=target/<your-crate> cargo test -p <your-crate>`.
5. No test touches a real third-party app or the network. Fakes for every provider. The only app a test may drive is `fixture-app`.
6. No live runs on real apps. Dry runs only. Live tests are `#[ignore]` and run on purpose. Never run against Discord (D47).
7. Never open the microphone. Use the test audio source.
8. Never read a password or secure field value. Never log a secret. No secret in the repo, logs or fixtures. No telemetry. No network call from tiers 1 and 2.
9. Every number in a doc or comment is measured by a benchmark in this repo, with its command, or labeled "target".
10. Timestamps on every frame, accessibility event and transcript chunk given to any tier, and the current time in the state.
11. `cargo clippy --all-targets -- -D warnings` and `cargo fmt --check` pass for your crate. `unsafe` needs a comment saying why it is sound. Public items documented. One `README.md` per crate.
12. Run tests only when necessary: the tests of what you changed, once, when done. Report what you did not run (D32).
13. Live fixture tests share one machine: launch your own copy (`open -n <your bundle>`), pin its process id, send links only to that copy, quit only your own process. Never `pkill` by name.
14. No absolute paths, user names or user content (notes, contacts, chats, messages) in any file, log line or fixture.

### Report format

Return exactly: what was built; files changed; how to run the tests; test output (the real tail); known gaps; interface friction with `reflex-types`.

## 7. Shared design

### Layout

```
crates/reflex-types   shared types and traits (frozen, orchestrator only)
crates/<package>      one crate per package
crates/reflex-app     `reflex` binary, `reflex serve`, Swift menu-bar shell in swift/
maps/                 hand-written app maps, loaded as bundled
docs/                 PLAN, DECISIONS, spec/ (local), briefs/
```

### Interfaces

- **Sync traits.** Every trait in `reflex-types` is synchronous. Concurrency is threads and `std::sync::mpsc`. Long calls take a `CancelToken` (D6).
- **Selectors, not coordinates.** `Selector` addresses elements by role, title and identifier. No shared type holds a position.
- **Predicates.** Parsed from text, then slot values are substituted (`Predicate::render`), so on-screen text cannot change a check (D7). The evaluator is in `reflex-ax`. Failed attribute reads are unknown, never absent.
- **Executor owns policy.** `InputSink` only delivers. Modes, ladder, gate, confirmations, kill switch, goal skipping and the retry rule (D17) are in `reflex-act`.
- **The gate judges the state that receives the input** (D24). Keys go only to the proven target app.
- **Seven clocks.** `Clocks`: connection, observation, transport, inference, dispatch, app response, feedback. Every request yields one `RequestRecord` with time-to-first-action and time-to-done.
- **One provider trait for tier 3.** `LlmProvider::connect` opens one warm `LlmSession`; both backends run on it (D15). A planner never posts input (D16). No default backend in the types (D18).
- **Speech behind `Transcriber`.** Push-to-talk `start`/`stop`; events `Partial`, `EndOfUtterance`, `Heard`, `Final`. Nothing else knows the models.
- **Trust comes from where a file is.** Bundled maps and the user's own routes folder keep their status; anything else is `community` and `shadow` and cannot widen what Reflex may do (D13, D21, D25, D30).
- **Swift boundary.** The shell starts `reflex serve` and exchanges JSON lines. It never decides or acts (D33).
- **Prepare early, commit late.** Partials only prepare, invisibly. The visible action happens at end of utterance or submit. Irreversible frames prepare nothing external (D27).

### The fixture contract

App id `fixture`, bundle id `dev.reflex.fixture`, URL scheme `reflexfixture`. `fixture-app` has a headless model (`FixtureWorld`, implements `AxSource` and `InputSink`) and a native AppKit window driven by the same model (D8).

| Element | Role | Identifier | Behaviour |
|---|---|---|---|
| Window | Window | `main` | Title `Fixture`, or `Fixture - <contact name>` with a conversation open |
| Search field | TextField | `search` | `cmd+k` focuses it; its value filters results by case-insensitive substring; empty means no results |
| Results | List | `results` | One Row per matching contact |
| Message field | TextField | `message` | Enabled only with a conversation open |
| Send | Button | `send`, title `Send` | Appends the message to the transcript and clears the field; `return` in the field does the same |
| Transcript | List | `transcript` | One Row per sent message |
| Delete | Button | `delete`, title `Delete` | Clears the transcript |
| Cancel | Button | `cancel`, title `Cancel` | Closes the conversation; `escape` does the same |
| Password | TextField, secure | `password` | Value never readable |
| Mute | CheckBox | `mute`, title `Mute` | Toggles, value `0` or `1` |
| Status | StaticText | `status` | Describes the last action |
| Reaction grid | Group | `reaction` | Buttons `cell-0` to `cell-8`; one enabled, titled `Target`; pressing it moves it and adds one to the counter |
| Reaction counter | StaticText | `reaction-count` | Targets hit since the last reset |

Contacts: `U1` Jack Smith, `U2` Jack Jones, `U3` Maria Garcia, `U4` Wei Chen. `reflexfixture://user?id=U3` opens a conversation by id. An unknown path brings the app forward. `reflexfixture://reset` restores the initial state. `reflexfixture://reaction?seed=7` resets the grid from a seed. The headless model offers the API call `fixture.send_message` (`user_id`, `text`), which can be switched off to test fallthrough.

## 8. Parked items (v2 section 13)

Not built. Revisit only on the trigger.

| Idea | Revisit when |
|---|---|
| Trained intent parser | One week of real use is logged. Build only if exact matching handles under 60% of requests (v2 threshold) |
| Sound cache | The log shows frequent speech errors on names. Entity names first. A hit may only trigger prepare. Its vectors are collected now (D34) |
| Silent or whispered input from earbud motion | After voice is stable |
| Cloud dictation service | Only if local accuracy on long dictation is clearly worse. Never on the tier 1 path |
| Open-mic and "is this addressed to me" | After push-to-talk is solid |
| Public app map protocol and shared registry | When there are users |
| Windows and Linux | After macOS works (D1) |

## 9. Hypotheses

H1 to H13, how each is measured, the measured values and the targets of v2 section 17 are in `docs/HYPOTHESES.md`. Claims and kill thresholds are v2's targets.

| State | Hypotheses |
|---|---|
| Measured on a hand-written set or the fixture only | H2 (0 wrong of 272), H10 (40 of 50 on the fixture, open finding), H11 (fails as of D26; re-run owed) |
| Not measured yet | H1, H3, H4, H5, H6, H7, H8, H9, H12, H13 |
| Measured on real use | none |
