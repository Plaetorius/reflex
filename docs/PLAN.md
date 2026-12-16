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
| Deferred order: tier 2, learner, realtime, overlay, pixels, registry, bench, polish (13) | Built ahead of order at the human's request: learner (crate done, not wired), Settings and History windows, launch at login, a Reflex-drawn cursor and animations (in work) | D48 |
| Ask the human for 5 apps, 10 people or channels, system actions (13, 19) | He chose Notes, Obsidian and Apple Calendar and said Reflex must find apps itself (D32). **Open question to the human:** the people and channels list, and the system actions he uses most | open |

## 3. Status by MVP package (v2 section 13)

"Real use" means run on the human's own Mac in normal use, not in tests or orchestrated trials. "Trials" means the supervised real-app trials of D29.

| Package | MVP content | Built | Real use |
|---|---|---|---|
| `reflex-types` | Shared types and traits, deferred parts included | built | not applicable |
| `reflex-app` | Menu-bar app, text field, talk key, overlay line, confirm prompt | built (Swift shell plus `reflex serve`) | yes: real talk-key presses (D43) |
| `reflex-match` | Verb frames, request resolution, prepare and commit, tier 1, vocabulary correction | built; matching scope (7.4) partly | tier 1: yes, through the app. Vocabulary correction on real speech: unknown |
| `reflex-plan` | One tier 3 backend as the fallback | built: Claude text backend (D28, D30), spend cap (D31), model pick among routines (D38) | unknown; measured only on fixture requests |
| `reflex-act` | Launch by bundle id, URL open, menu command via accessibility, keyboard, dry-run and live, kill switch | built | launch, switch, quit: yes. Keyboard: trials. Menu command on a real app: not yet (D48) |
| `reflex-ax` | Tree reader, events, predicate checks, installed-app list | built | trials on Notes, Obsidian, Calendar; in the app: yes |
| `reflex-gate` | Word rules, normalization, confirmation | built; v2 8.5 list audit in work (D49) | runs on every real request of the app; false-confirmation rate on real use: not measured |
| `reflex-store` | Hand-edited routes, routines, entities, system routes, vocabulary | built; system routes partly (section 4) | yes: start-up loading in the app. Entities: none written (people deferred, D32) |
| `reflex-log` | Section 12 logging | built; field audit in work | the app logs its requests; the labeled week is not done (D28) |
| `reflex-voice` | Benchmark first, then the local setup | local two-model setup built (provisional, D28); benchmark run on synthetic speech only | yes: real presses (D43). Phrase preference on real speech: not yet (D48) |
| `fixture-app` | Native test app with known elements | built | not applicable |

Owed from the MVP before it counts as used for real (D48): the phrase preference on real speech, the spoken yes, a menu command on a real app, the Discord message. Each waits for the human at the Mac.

Other crates: `reflex-decide` (tier 2, paused, D30), `reflex-learn` (learner, not wired), `reflex-bench` (paused, D30), `reflex-trials` (real-app trial runner).

## 4. Gaps against v2

- [ ] **7.4 Matching scope.** Candidates are global system routes plus the frontmost app's routes, narrowed by the verb frame; other apps only when named. In work. A menu command without its app's name already matches only when that app is in front.
- [ ] **9.4 System routes.** v2 asks for about 40 intents (v2's count). Exist: switch back, hide, minimize, full screen, web search. In work: volume up and down, mute, media keys, lock, screenshot. Missing: the rest of v2's list (new window, close window, sleep, brightness, dark mode, do not disturb, Spotlight, Mission Control, show desktop, settings panes as system routes, empty trash, log out, restart, shut down, selection screenshot).
- [ ] **9.4 "Previous app"** from app activation notifications with a short history. In work.
- [ ] **8.3 Keyboard layout and shortcut bindings.** State unknown. A first look found key codes from a fixed ANSI table in `reflex-act` and no code that reads the user's shortcut bindings. Needs a proper check.
- [ ] **6.1 Input trait for sources without text.** Not found in `reflex-types`: `Transcriber` carries text events only (partials, end of utterance, heard, final). No source can emit intent candidates with confidence. Confirm before building.
- [ ] **Section 12 logging fields.** Audit in work: raw and corrected text, rule fired, resolved intents with slots, tier, route, time-to-done, retries, confirmations, outcome, tier 3 fall-through flag, pooled speech vectors.
- [ ] **8.5 Gate word list** against v2's list. In work (D49). D26 measured 4 blind misses on its set; re-run the evaluation after the dialog-text rule.
- [ ] **6.3 The 100-command benchmark on the human's own recordings.** Not done on real recordings. Only synthetic speech is measured (D28, D44). `keep_audio` (D43) can supply real presses.

## 5. Order of work

### Deferred items, v2 order

| # | Item | State |
|---|---|---|
| 1 | Tier 2 local decision model | paused (D30); crate compiles; needs approval to download weights (D48); waits for the logged week at M3 (D49) |
| 2 | Learner | done out of order: `reflex-learn` built, not wired into the app. Phrases for existing routines live since D38 |
| 3 | Realtime tier 3 | `RealtimePlanner` against the trait and a scripted provider; no provider chosen (D28); frames off by default |
| 4 | Overlay replies, pointing, show-me, spoken replies | not built; a Reflex-drawn cursor and animations in work out of order (D48) |
| 5 | Pixel clicking and vision | switched off (D30) |
| 6 | Route registry | menu-bar scanner only, out of order, switchable (D41); mining, verifier, re-verification not built |
| 7 | Benchmark suite | paused (D30); fixture task suite, reaction test and H10 injection exist in `reflex-bench`; no real-app target |
| 8 | Polish: background mode, speed modes, settings, signed build | Settings and History windows and launch at login built out of order (D48). Executor has background and drive modes and speed modes. Signed release build: unknown |

### Milestones (v2 section 15) and what each needs from the human (section 19)

| Milestone | State | Needs from the human |
|---|---|---|
| M1 MVP | typed requests work end to end; gaps in section 4 open | people and system actions list (open); a go-ahead before each real-input run outside `fixture-app`; confirm each hand-written routine works |
| M2 Voice | local voice and vocabulary correction built; benchmark on his own recordings not done | real recordings (opt-in `keep_audio`, D43) or 100 recorded commands |
| M3 Measure | not started; one-week study dropped as a gate (D28), still needed for H1 and the tier 2 choice (D49) | a week of real use, labeled; stop and report if H1 is under 30% |
| M4 Decide | not started (paused crate) | approval to download model weights |
| M5 Plan complete | text backend only | realtime provider and keys; go-ahead before streaming real screen frames; spend above normal use |
| M6 Learn | crate built, not wired | API spend within D31 caps |
| M7 Product | Settings, History, launch at login built; cursor in work; replies, pointing, show-me, spoken replies not built | signing identity; product name before anything public (default Reflex, D2) |
| M8 Registry | scanner only | test accounts before verifying apps that need sign-in; go-ahead for verifier runs on real apps |
| M9 Compare | not started | real apps, keys, go-ahead to send real input |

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

Claims and kill thresholds are v2's targets. Results go to `docs/HYPOTHESES.md` with raw data. None is measured on real use.

| # | Claim (target) | Kill | State |
|---|---|---|---|
| H1 | 60% or more of requests resolve at tier 1 or 2 after two weeks | under 30% | not measured; needs the labeled week (D28) |
| H2 | Wrong routine under 1% | over 3% | not measured on real use; a hand-written set run exists in the `reflex-match` README, not recorded as a decision |
| H3 | Accessibility tree covers 80% of steps in the top 10 apps | under 50% | not measured; trials on three apps only |
| H4 | Routines survive an app update | under 70% pass | not measured |
| H5 | One verified trace compiles into a routine that works with new slot values | under 60% | not measured; learner not wired |
| H6 | An open 2B to 4B model within 3 points of the hosted baseline, p50 under 150 ms | over 3 points worse | not measured; no model run (D19) |
| H7 | Prepare on partial input saves a second of perceived wait | under 300 ms | not measured |
| H8 | A hand-written map beats cold exploration | no gain | not measured |
| H9 | Realtime tier 3 reaches first action in under 1 s | slower than text | not measured; no realtime provider |
| H10 | One retry on fresh state recovers half of failed checks | under 20% | not recorded in DECISIONS; a fixture run in the `reflex-bench` README has an open finding |
| H11 | False confirmations under 5%, zero missed irreversible actions | any missed | measured on a hand-written set only (D26): 0 of 128 in-scope missed, 20.9% false confirmations, 4 blind misses; fails as of D26 |
| H12 | 3x lower median time-to-done than Freefall on 15 repeated compound tasks | under 1.5x | not measured |
| H13 | Prepare-then-commit beats act-on-first-match and wait-then-start | no gain over wait-then-start | not measured; only a simulation with assumed costs exists |

### Targets (v2 section 17, all targets)

| Path | Model calls | Target |
|---|---|---|
| Tier 1 hit, link or OS route | 0 | under 20 ms |
| Tier 2 hit | 1 local | under 200 ms |
| Tier 3 | 1 cloud | under 2 s to first action |
| Check per step | 0 | under 10 ms after the app event |
| Frame captured to sent | 0 | under 30 ms |
| Action received to input posted | 0 | under 15 ms |
| Tier 3 connection ready | 0 | under 1 s, once per session |

Measured numbers so far, with their decisions: gate evaluation (D26), recognizer phrase preference on synthetic voices, 61% to 87% exact command, key up to final p50 89 ms (D44), and about half of real short commands misheard before that change (D43).
