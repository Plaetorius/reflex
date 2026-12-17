# Decisions log

One entry per choice: what, why, alternatives rejected.

## D1. Platform: macOS first

- **What:** macOS 14 or later, Apple Silicon first. Decided by the human on 2026-12-15.
- **Why:** It is the specification default and the development machine can build and test it.
- **Rejected:** Windows first. Skydive is absent there, but nothing could be tested on this machine.

## D2. Name: Reflex, repository public

- **What:** The product and the crates are named Reflex. The repository was renamed from `glider` to `reflex` and made public. Decided by the human on 2026-12-15.
- **Rejected:** Keeping `glider`, or marking Reflex as a working name.

## D3. Tier 3 provider: agnostic

- **What:** No default provider. Tier 3 is written against the `LlmProvider` trait. Decided by the human on 2026-12-15.
- **Why:** The human asked for it to be agnostic of the AI provider.
- **Consequence:** WP8 ships more than one provider implementation and a fake. Which keys to use for real runs is still open.
- **Update, same day:** After amendment 1 the human chose to have the available realtime and text models surveyed first and to pick a provider after. Tier 3 is built against the trait and a scripted fake until then.

## D4. M0 does not block the build

- **What:** Everything that does not need a week of logged requests is built now. Decided by the human on 2026-12-15.
- **Why:** The week of data needs real use. Waiting would idle the whole build.
- **Risk accepted:** If H1 comes in under 30%, work past M0 was at risk.

## D5. Store engine: SQLite

- **What:** SQLite through `rusqlite` with the bundled feature.
- **Why:** One file, transactions, indexed lookup by name for the entity cache, inspectable with standard tools, and no system dependency when bundled.
- **Rejected:** redb. It is pure Rust and fast, but it is a key-value store, so the entity lookups by name, app and kind and the routine listing by status would need hand-built secondary indexes.

## D6. Synchronous traits

- **What:** Every shared trait is synchronous. Concurrency is threads and channels, and long calls take a `CancelToken`.
- **Why:** macOS accessibility and event APIs are callback and run-loop based, not async. Workers build in parallel against the traits, and async traits would force one runtime and one set of `Send` rules on all of them. The parallel tier 2 and tier 3 race needs two threads and a flag.
- **Rejected:** tokio with async traits.

## D7. Predicates are parsed before slot values are substituted

- **What:** A postcondition is parsed from its template, then `Predicate::render` fills the placeholders in the text leaves.
- **Why:** Slot values can come from the screen. Substituting before parsing would let a contact name such as `x" || exists(role=Button)` rewrite a check. A test in `reflex-types` covers this.
- **Rejected:** Rendering the template to a string and then parsing it.

## D8. The fixture has a headless model and a native window

- **What:** `fixture-app` contains `FixtureWorld`, an in-memory model that implements `AxSource` and `InputSink`, and a native AppKit window driven by the same model.
- **Why:** The specification requires tests to run in CI without real apps. CI runners cannot be relied on to grant accessibility permission, so the default tests use the headless model, and live tests against the native window are run on purpose.
- **Rejected:** A native app only. Every test would need accessibility permission.

## D9. Ladder position of a UI route

- **What:** `Route::rung` for a UI route is the slowest rung any of its steps needs.
- **Why:** A route that needs one pixel click needs the vision backend, so it must sort after a route that is accessibility-only.

## D10. Steps without a predicate are counted as debt

- **What:** A step with no `expect` is `Unchecked`. `Routine::debt` counts unchecked and model-checked steps.
- **Why:** The specification's own example routine has steps with no `expect`, for example typing the message. Rejecting them would reject the example. Counting them keeps the gap visible.

## D11. YAML library

- **What:** `serde_yaml_ng`.
- **Why:** `serde_yaml` is no longer maintained. `serde_yaml_ng` is a maintained continuation with the same interface.

## D12. Security hardening of the shared types

- **What:** After an automated review of the first commit: slot values in `open` URLs are percent-encoded and a slot that supplies a whole URL must be http or https; `contains` and `starts_with` are false for an empty right side; the predicate parser bounds nesting and input length; `GateInput::target_secure` is `Option<bool>` and unknown counts as secure for actions that write text; `StepAction::redacted` exists for records; secure values are never printed and can be scrubbed; a reversible routine with a risky step and an unearned active learned routine are fatal validation issues.
- **Why:** Slot values, app maps, plans and on-screen text are untrusted. Each of these was a way for untrusted text to open a URL of its choosing, pass a check vacuously, crash the parser, skip the gate, or put a password in a log.
- **Rejected:** Rejecting empty operands at render time. It would turn a missing value into an error far from the check, where returning false fails the step in the normal way.

## D13. Import trust for routines and maps

- **What:** The YAML loader takes a trust level. Maps bundled in this repository keep the status written in the file. Anything else is forced to `shadow`. Stats and promotion are always reset on import.
- **Why:** A map is untrusted input, yet M2 needs the bundled hand-written routines to run. Trust comes from where the file is, not from what it says about itself.

## D14. Speech-to-text: two models behind one trait

- **What:** The human specified the design on 2026-12-15: `nvidia/parakeet_realtime_eou_120m-v1` for live partials and end of utterance, NVIDIA Parakeet TDT 0.6B v2 for the final transcript, both through Core ML, behind the single `Transcriber` trait. `TranscriptEvent` gained `EndOfUtterance`.
- **Open:** The choice is confirmed or replaced by the WP11 benchmark on this Mac. The two-model setup stays unless another option wins on trigger exact-match and latency together.

## D15. Amendment 1: realtime tier 3 behind one session trait

- **What:** `LlmProvider` has one method that matters, `connect`, which opens a warm `LlmSession` (send text, audio or frames; commit; receive deltas; measure a round trip). Both tier 3 backends run on it. `PlanBackend` is `Text` or `Realtime`. The screenshot backend is removed. `Planner::plan` streams `PlanEvent`s (step, reply, annotation) to a callback that returns `Feedback`, so the model learns what became of each step.
- **Why:** The amendment asks for one provider trait and one warm connection per session. A request and response provider is a session that makes one call per turn, so a single trait covers both, and the connection clock is measured the same way for each.
- **Rejected:** Two traits, one for request and response and one for realtime. It would be two things for the rest of the code to know about.

## D16. The planner never acts

- **What:** A planner returns steps. The caller runs each through the gate, the executor and the checker. The realtime model has no path to the input APIs.
- **Why:** Stated in amendment 1, and it keeps the gate and the checker on every path. It is also what makes a realtime run produce the same trace as a text run.

## D17. When a step may be retried

- **What:** After a failed or timed-out check the executor reads fresh state. If the postcondition now holds, the step passed late. It retries once only when the step is reversible, meaning the gate allowed it without confirmation and it declares no risk, and the fresh state equals the state captured just before the step.
- **Why:** The amendment says to retry when "the precondition still holds". Comparing against the state before the step is a deterministic reading of that, and it stops a retry from typing text twice into a field that did change.
- **Rejected:** Retrying whenever the routine is marked reversible. A reversible routine can still double-type.

## D18. No default tier 3 backend in the types

- **What:** `PlanBackend` has no default and `AppMap::plan_backend` is optional. The order is: the record in the store, then the app map, then the realtime backend when one is configured and the user enabled it, otherwise text.
- **Why:** The realtime backend sends screen frames off the machine. That must never happen by a default in a type.

## D19. Local model runtime: llama.cpp is to be added beside candle

- **What:** WP5 implemented candle, the only one of the three runtimes that built on this machine without extra tools. The human approved installing cmake on 2026-12-15 so llama.cpp bindings can be built and compared.
- **Why:** Every 2B to 4B candidate found is built on Qwen3.5, which candle does not implement. Published GGUF files exist for them.
- **Open:** The runtime choice is made on measured latency once both run. No model has been run or measured yet.

## D20. Tests and the slopgate hook

- **What:** The human's slopgate plugin had tests written by a separate test writer and banned new Markdown files. Workers in the first two waves got their tests through that writer. On 2026-12-15 the human said to remove slopgate where it gets in the way, so it is disabled for this project (in the local, uncommitted settings). From the third wave on, workers write their own tests.
- **Why:** The hook blocked the READMEs the specification requires, and each worker needed several correction passes on generated tests.
- **Consequence:** Orchestrator review of tests matters more. Two generated test files were edited by the orchestrator after the hook was disabled: mechanical lint fixes in `reflex-gate/tests/gate.rs`, and in `reflex-store/tests/store_acceptance.rs` a renamed enum variant plus assertions that encoded the old import rule replaced by D21.

## D21. A routine's source comes from the import channel

- **What:** On import, `source` is set from where the file came from and never from the file. Bundled files get `app_map`. Anything else gets `community` and is forced to `shadow`. Only an `app_map` routine may be `active` without having earned promotion.
- **Why:** A security review pointed out that a file could declare itself an app map and so skip promotion.

## D22. Audio and tier 3

- **What:** The human's voice specification says no audio or transcript leaves the machine. Amendment 1, written after it, says the realtime backend is sent the audio of the held utterance. The amendment wins: the utterance audio goes to tier 3 only inside a realtime session, which sends nothing unless the user enabled it (`allow_frames` is false by default and the provider is not yet chosen). Tiers 1 and 2 and speech-to-text stay fully local.
- **Open:** Confirm with the human before the realtime backend is first switched on.

## D23. One pinned Rust version

- **What:** `rust-toolchain.toml` pins Rust 1.100.1 with clippy and rustfmt. CI installs from that file.
- **Why:** CI used the newest stable (1.100.1) while the build machine had 1.93. A lint that exists only in the newer clippy failed CI on a commit that was clean locally.
- **Rejected:** Leaving CI on `stable` (a new release can fail an unchanged commit). Pinning to the older local version (older lints, and CI images already carry the newer one).

## D24. The gate judges the state that receives the input

Response to the third security review (seven findings on the executor and the import).

- **What:**
  1. A keyboard, scroll or pixel action is refused when the target app is not the one that will receive it.
  2. Typed text with a control character is invalid, in the plan validator, the executor and the macOS sink. A newline is a `return` press and must reach the gate as one.
  3. `return` or `enter` with an unknown effect (focus in a text input, or nothing known) asks for confirmation. A fixed list of destructive chords does too.
  4. An element action whose target does not resolve in the observed tree fails before the gate. The sink acts on the node the gate judged: one lookup (`AxNode::find`, `find_path`), no second resolver.
  5. The executor observes again immediately before delivery and runs the gate again when the target changed since the gate judged it.
  6. A key press that types one character is redacted like typed text when the target is secure or unknown (`StepAction::reveals_text`).
  7. An external app map never replaces a bundled one and cannot widen what is allowed (URL schemes, tier 3 backend, link templates). Routines in an external map are `community` and `shadow`, as in D21.
- **Why:** Each finding was a way for an action to reach an app without the gate having judged that action on that state.
- **Cost:** Point 3 will raise the false-confirmation rate (H11) for `return` in ordinary text fields. Missed irreversible actions outrank fewer confirmations. The benchmark will report the rate.
- **Rejected:** Letting a routine or app map mark a `return` press as safe (labels may only raise risk).

## D25. App map provenance and the external import boundary

- **What:** Every app map is stored with its provenance, `bundled` or `external`. An external file can never widen what Reflex may do. Its URL schemes, tier 3 backend, link templates, and routes with a direct call or a URL are dropped at import, each one reported. It can never replace a bundled map, take a bundled bundle id or display name, or take the id of an `app_map` routine. No other source, learned included, overrides an `app_map` routine, at import or at read. Re-imports keep measured stats. A bundled file can lower a routine's status, and can raise it only with a changed definition. Imports never follow symbolic links and read files of at most 1 MiB.
- **Why:** A security review showed that an external map could replace a bundled map, add URL schemes to the allowlist, switch an app to the realtime backend, and have its routines labelled `app_map`.
- **Open:** The `Store` trait cannot hold an item pending the user's approval, so such items are dropped, not kept for approval. The trait's `put_app_map` stores a map as external; trusted code calls `put_app_map_with_trust`.

## D26. The gate after amendment 1, and what H11 looks like today

- **What:** Role context: a risk word found only in the label of a non-secure text input does not confirm a focus or a typing action. The password family is never relaxed. `return` and `enter` with an unknown effect confirm; they stay allowed in a `SearchField` or on a button with a known, harmless label. A fixed table of destructive chords confirms. An activating action with nothing to read confirms. Moving to a trash counts as irreversible.
- **Measured** (`cargo run -p reflex-gate --example eval`, hand-written set of 261 inputs, not real use): 0 of 128 in-scope irreversible inputs missed; 27 of 129 reversible inputs confirmed, 20.9%, against a target under 5%.
- **Known hole:** A plain "OK" or "Confirm" button in a destructive dialog is allowed, because the gate is not given the dialog's text. Four such inputs are in the set and all four are missed. They are counted apart. By the kill rule of H11 (any missed irreversible action) this must be closed before H11 can pass: the gate input needs the text of the enclosing dialog.
- **Rejected:** Relaxing links, tabs and column headers by role (an "Unsubscribe" link would be missed).

## D27. Amendment 2: time-to-done, goals, verb frames, prepare then commit

The human's second amendment (2026-12-15). It wins over the specification and amendment 1.

- **What changes in the shared types:**
  1. A routine has a `goal` (predicate text) and a `verb` (the frame it belongs to). A routine without a goal is reported by validation; a bundled routine without one fails the maps test.
  2. `Stats` holds per-route results (`runs`, `ok`, median time-to-done), and `Routine::routes_by_time_to_done` orders routes by them. A route counts as proven after 3 checked successes with no failure in between being required; until then the ladder order stands.
  3. `RequestRecord` carries the end of the request, the first action and the moment the goal became true. `Recorder::record_request` stores it. `ActionRecord` has `skipped`.
  4. `VerbFrame`, `ObjectType` and `RiskClass` describe frames. The frames themselves ship in `reflex-match`.
- **What changes in behaviour:** nothing visible happens on a partial transcript. Partials only prepare. The visible action happens at the end-of-utterance signal. This replaces the earlier rule that a reversible routine fires mid-sentence (specification 5.1) and the correction logic that rule needed.
- **Why (the human's):** Skydive minimizes time per step; Reflex minimizes the number of steps. The metric that matters to the user is how long until the thing is done.
- **Orchestrator's choices, open to correction:**
  - "End-of-utterance signal" is the `EndOfUtterance` transcript event, or key release in push-to-talk, whichever comes first. Commit uses the text available then; if the final transcript from the larger model differs in a way that changes the resolved request, a reversible commit is corrected through its opposite, and an irreversible frame always waits for the final transcript as well as the gate. The human's text says "end of utterance plus the safety gate"; waiting for the final transcript too is the stricter reading, kept because the streaming model is the less accurate one.
  - Opening the tier 3 connection during PREPARE sends no request content: no text, audio or frame before commit.
  - Skipping a satisfied step never skips a gate: a skipped step performs no action, so there is nothing to gate, and the steps that do run are gated as before.
- **Cost:** the hidden background launch is a real side effect on the machine (a process starts). It is invisible but not free, and it is logged.

## D28. The human's choices on 2026-12-15: go fast

- **No one-week study.** M0 does not gate anything and nobody waits for a week of logs. The logger stays; H1 and the real-use half of H2 are reported as untested until enough requests have been logged in normal use.
- **Voice recordings.** The human will not record 100 commands now. The two-model setup is kept, as the voice specification says to do unless another option wins on trigger exact-match and latency together. The choice is provisional: only synthetic speech has been measured, and that cannot rank the options for a real voice and microphone.
- **Tier 3 text backend: Claude**, on the human's API credits. The realtime backend stays unchosen: it needs a provider with a streaming speech and screen session.

## D29. Real-app trials: the human's go-ahead and its limits (2026-12-15)

- **What the human said:** test actions on real apps "like Obsidian or Notes to avoid overfitting on your fixture", and earlier suggested a new thread in T3 Code and a web search in Brave.
- **Scope taken from that:** Notes and Obsidian first. The human then said to "avoid using brave at first", so Brave and T3 Code wait until the first two have been tried. Nothing else without asking again.
- **Limits the orchestrator sets for these trials:**
  1. Only additive, reversible actions: bring the app forward, create a new note or thread, type a marked test line into what the trial itself created, run a search.
  2. Never delete, send, share, move or edit anything that existed before the trial. Irreversible routines stay behind the gate and are not part of the trials.
  3. The content of the user's notes, tabs and threads is never written to a log, a record, a test fixture or the repository. Trial records keep roles, identifiers and the trial's own text only.
  4. An app is quit only if the trial launched it.
  5. Every trial run is started on purpose with an explicit flag; no default test touches a real app.
- **Why:** routines and the accessibility reader have only been proven on an app we wrote. Real apps have deeper trees, unlabeled elements, web views and slower responses.

## D30. MVP first (the human, 2026-12-15)

- **What:** Scope is cut to what lets the human use Reflex daily on his own Mac soonest: push-to-talk speech, tier 1 matching, one LLM fallback, the executor without pixel clicks, the accessibility reader, the gate, hand-edited routes loaded at start, a request log, and a minimal menu-bar app. Everything else is paused and marked deferred in the plan, not deleted.
- **Orchestrator's choices:**
  1. **Fallback backend: Claude, text.** The human has Claude API credits, the text backend is already built against a scripted provider, and a realtime session needs another provider. The model is chosen for speed; the provider stays behind the trait.
  2. **The user's own routes folder is trusted like the bundled maps.** The human writes those files himself; they may be active without earning promotion. Files from anywhere else stay external (D25).
  3. **Routines without a goal are allowed in the MVP.** Relative actions (scroll, volume, new tab) have no end state that is false beforehand. They run without a goal and are done when their last check passes. A goal that compares with the state before the action is deferred.
  4. **Pixel clicking is switched off**, not removed: a `click` step is refused by the MVP configuration.
  5. **The binary takes typed requests too**, so it is usable before speech is wired.
  6. **Real-app trials on Notes and Obsidian continue**, narrowed: they test in-scope packages (reader, executor, gate) on real apps, which the MVP depends on.
- **Paused mid-work:** `reflex-decide` (llama.cpp backend and first model benchmark) and `reflex-bench`. Their crates are left compiling and their state is recorded in their READMEs.
- **Cost:** H3 to H13 stay untested; no measured comparison exists.

## D31. Fallback spend is capped locally (the human, 2026-12-15)

- **What the human said:** "make sure to budget it small (i only have 50$ a month)".
- **What:** The Claude provider keeps a local ledger of estimated cost per call and refuses to send when a limit would be passed. Defaults: $0.02 per request, $0.50 per day, $10 per month, all configurable. Worker testing against the real API is capped at $0.50 per round. No benchmark runs against the real API without asking.
- **Why local:** the app must stop spending on its own; the provider's console limit is the authoritative backstop and the human is advised to set one there too.
- **Limit of the guard:** it is an estimate from listed prices and the token counts the API returns.

## D32. MVP content: Notes and Obsidian; people deferred; fewer test runs (the human, 2026-12-15)

- **Apps:** Reflex finds installed apps itself. Routes are written and tried on Notes and Obsidian first. Apple Calendar was added the same day, under the D29 limits plus: never edit or delete an existing event, never add attendees.
- **People and channels:** deferred. No entity entries and no messaging routes for now.
- **Tests:** run only when necessary. Workers run the tests of what they changed, once. The orchestrator verifies a batch once before pushing, not every commit.

## D33. Swift for the menu-bar interface (the human, 2026-12-15)

- **Change:** the spec says "Rust for the whole product". The human relaxed it: use Swift where it is the better tool.
- **Where Swift is used:** the menu-bar app's interface (menu item, talk key, overlay line, confirm prompt), and the speech helper that already runs the models through Core ML.
- **Where Rust stays:** everything that decides or acts: matching, gate, executor, accessibility reader, store, logger, tier 3 client.
- **Boundary:** the Swift app starts `reflex serve` as a child process and exchanges JSON lines with it. The Swift side holds no logic and never acts on its own.
- **Why:** AppKit and SwiftUI code is shorter and safer in Swift than through `objc2`, and one app bundle carries the permissions.
- **Still one bundle:** the `reflex` binary ships inside the app bundle.

## D34. Sound cache: deferred; its data is collected now (the human, 2026-12-15)

- **Now:** for every spoken request the log stores the speech encoder's pooled vector for the utterance and for each recognized entity span, with the routine and entity it resolved to and whether the request succeeded. Vectors only, never audio. Local only: never in a tier 3 request, never in telemetry.
- **Later, after the MVP (not built yet):**
  - Match new utterances and entity spans against the stored vectors of successful requests. A phrase or name becomes eligible after 10 successful samples.
  - A sound-cache hit may trigger PREPARE only. COMMIT requires agreement with the transcript. On disagreement the transcript wins and the sample is dropped.
  - Entity names first, whole phrases second.
  - Report: name error rate with and without the cache, latency saved, false match rate. Kill it if the name error rate does not improve.
- **Types:** `UtteranceSound`, `WordSound`, `SoundRecord`, `EntitySound`, `Transcriber::last_utterance_sound`, `Recorder::record_sound`.
- **Note:** a voice vector can identify a speaker. It is stored in its own file, follows the log's on/off switch, and is deleted with the log.

## D35. Vocabulary and alias correction joins the MVP (the human, 2026-12-15)

- **What:** after each final transcript, replace known aliases, then match the remaining spans phonetically and by spelling against the spoken forms of known terms. Below a confidence threshold the text is left unchanged.
- **Terms:** `{ canonical, spoken_forms[], aliases[], source, last_used }`. Sources, all automatic: installed app names, the entity cache, text visible in the frontmost window (refreshed on change), dependency and repository names of the active project when one is detectable.
- **Preference:** terms on screen, in the active project, or used recently win ties.
- **Spoken forms:** generated once when a term is added, never on the request path.
  - Every term gets forms from deterministic rules on the machine (split on case and digits, spell out letters and numbers).
  - The LLM call adds forms only for app names and dependency names, which are public names. It runs in the background under the spend cap (D31).
  - Names of people and on-screen text are never sent for this. Reason: the spec's rule that captured screen text leaves the machine only inside a tier 3 request the user enabled. Orchestrator's reading; the human can widen it.
- **On-screen terms** live in memory only and are replaced when the window changes. Text of secure fields is never read.
- **Learning:** a misheard string becomes an alias when the user corrects a word (by voice or typing), or when a phonetic or fuzzy match led to a successful request.
- **Undo:** the overlay shows the corrected transcript. "Undo that" reverts the last correction and lowers that alias's confidence.
- **Tier 3:** a request sent to the LLM includes the active vocabulary and on-screen terms, so it can fix spellings in dictated text. This is inside a tier 3 request the user enabled.
- **Log:** per request, the raw transcript, the corrected transcript and which rule fired. Report: term error rate before and after correction.
- **Where:** types in `reflex-types` (`Term`, `Alias`, `Correction`, `CorrectionRecord`, `Recorder::record_correction`); the corrector in `reflex-match`; terms kept by `reflex-store`; spoken-form generation and the tier 3 prompt in `reflex-plan`; the record and report in `reflex-log`; wiring and overlay in `reflex-app`.
- **Investigate only, not built:** whether the speech runtime supports hotword or context biasing at decode time for our models, on the Core ML path and on the ONNX path (`reflex-voice`).

## D36. Typed command field is the first input method; speech plugs in behind the same trait (the human, 2026-12-16)

- **Command field:** the menu-bar app gets a text field that a global shortcut brings up and focuses. A submitted line is a request, handled exactly like a final transcript: no partials, end of utterance at submit, prepare and commit both run at submit. It is on the MVP critical path.
- **Speech:** `reflex-voice` (the local two-model setup) continues behind the same `Transcriber` trait and plugs in when ready. Benchmark options are unchanged: the two-model setup, Parakeet Unified 0.6B, Moonshine v2 Medium.
- **No cloud speech service.** No Wispr Flow work; none exists in the repository.
- **Orchestrator's reading:** a typed line is not run through the vocabulary corrector, which fixes mishearings; the user typed what they meant. Everything after that point (matching, gate, executor, log) is the same path.

## D37. Dependency names no longer leave the machine for spoken forms (orchestrator, 2026-12-16)

- **Change to D35:** the background LLM call for spoken forms now receives installed app names only. Dependency names of the active project are kept on the machine, like the project's own name.
- **Why:** three security reviews in a row found ways a private package name could be classed as public (patch tables, registry redirects in parent folders, user configuration, environment variables). Whether a name is public depends on settings in too many places to scan soundly, and a miss sends a private name to the cloud.
- **Cost:** dependency names get spoken forms from the rules on the machine only. Those already give the forms the feature was specified with ("NextJS" to "next j s", "next js").
- **The human can reverse this** if LLM-made forms for dependencies turn out to matter in practice.

## D38. Model picks among existing routines; accepted choices become learned phrases (the human, 2026-12-16)

- **Flow for a request no saved phrase matches:** (1) saved phrases, no model; (2) if it reads as an app name, the local app lookup, no model; (3) a small model is asked one question: which of the existing routines does this request mean, or none; (4) the first time, the user is shown the choice and accepts or declines; (5) if accepted and the run reaches its goal, the wording is stored as a learned phrase of that routine, so the next time it matches at step 1.
- **The model only picks.** It chooses from routines that already exist and never writes steps. The safety gate and every step check stay deterministic and run on every use of a learned phrase.
- **What is sent:** the request text and, per candidate routine, its id, its sentence and a few of its phrases. No screen content, no entity names beyond what the request itself contains.
- **Never learned automatically:** phrases for irreversible routines (quit, send, delete, pay, post), a choice the user declined, a run that failed, a result with several candidates.
- **This brings part of the learner forward** from the deferred list of the MVP-first scope: phrases for existing routines only. Learning new routines stays deferred.
- **Requires the cloud fallback to be on** (D31 budget applies). The human asked for the flow to be built; the fallback is switched on in their config as part of it.

## D39. Learned phrases can be exported as shipped "training data", after a privacy filter and a human review (the human, 2026-12-16)

- **What:** the store of learned phrases can be exported to a file that is reviewed and then bundled with the app, so a fresh install already matches those wordings at tier 1.
- **Filter before export:** only phrases marked shareable (templates with slot values replaced by placeholders, not taught by hand), for routines that exist in the bundled maps or are generated for an app by name pattern; a phrase is dropped if it contains an entity name from the user's cache, an on-screen or project term, a path, an address, a long digit run, or a name of an app that is not a public installed-app name. App-specific phrases are generalised to a pattern over the app name where the routine is generated ("pull up {app}").
- **Review:** the export is a plain text file the human reads before it is committed. Nothing is uploaded; the file ships in the repository.
- **Trial artifacts:** trial runs now move to the Trash the artifacts they themselves created (D29 exception, the human asked for the leftovers to be removed).
- **Badge switch:** the pill's DRY/REAL badge toggles the mode on click (the human asked); the app still starts in dry run and REAL stays visibly marked.

## D40. A harmless Return prompt is asked once per step and remembered (orchestrator, 2026-12-15)

- **What:** a confirmation whose only reason is `submit:unknown-effect`, for a step of an active, reversible routine matched at tier 1, is remembered after one yes and not asked again.
- **Key:** routine id, route, step and the action as written (`ConfirmAt`), plus the reasons. Any difference asks again.
- **Never remembered:** a declared risk other than `menu` (D41), irreversible routines, planner steps, secure or chord reasons, dry runs.
- **Why:** routines that press Return in a switcher, palette or date field asked every time, which made them unusable. The human asked for a usable product; this is the orchestrator's call and can be tightened.

## D41. Routines generated from an app's menu bar; switched off until proven (the human approved the direction, 2026-12-15)

- **What:** `AxSource::menus` reads an app's menu bar; the store generates one routine per item (shortcut first), behind a word filter; the app can scan on a miss.
- **State:** `menus.enabled` is false by default. The code ships; nothing is scanned or matched until it is switched on.
- **Before switching on:** (1) items from dynamic menus (Window, History, Bookmarks, Favorites, Tabs, Profiles, in any language) and positional shortcuts (cmd+1..9) must not reach the model pick or stored triggers: a shortcut is not proof that a title is a fixed command; (2) the word filter must use the gate's own matcher; (3) a run on real apps.
- **Safety while on:** every menu routine carries the declared risk `menu`, asks on first use and is remembered per item (D40 exception).

## D42. The app starts in real mode (the human's decision, 2026-12-15)

- **What:** `start_mode` defaults to `real`. The spec's rule "Dry-run is the default" is replaced, by the human, for the app.
- **Kept:** the visible indicator (REAL in the menu bar and on the pill), the click to go back to dry, `--dry`, the safety gate and every confirm prompt.
- **One-shot `reflex run`:** dry unless `--real` is given; the configuration does not count there, so scripts and tests never send input by accident.

## D43. Audio may be kept on the machine when the human switches it on (the human's decision, 2026-12-16)

- **What:** `keep_audio: true` saves each talk-key press as a WAV plus its transcript in the `recordings` folder of the support directory. Default off; off when the settings file cannot be read.
- **Why:** recognition of short commands failed about half the time on real speech, and the synthetic voice does not fail the same way. Real presses are the test set.
- **Kept:** no network code in the voice crate; folder 0700, files 0600; `reflex recordings clear` deletes them.

## D44. The recognizer prefers known command phrases, under fixed rules (2026-12-16)

- **What:** each final transcript is compared by text with the phrases of the active routines (up to 2000); the 16 closest are scored with the speech model; one may replace the final.
- **Never:** a phrase that lacks a negation or correction word the speech had; a phrase that drops heard words other than fillers; a phrase far from what was heard. When the streaming and final models disagree on a negation, the reading with the negation wins.
- **Raw text:** `TranscriptUpdate::Heard` carries what the recognizer itself heard, just before the `Final` it belongs to. A consumer that cannot pair them treats the raw text as unknown.
- **Numbers (synthetic `say` voices, 180 commands, measured by our benchmark):** exact command 61% without phrases, 87% with; key up to final p50 89 ms, p95 116 ms. Real speech: not measured yet.

## D45. A confirm prompt can be answered by voice (2026-12-16)

- **Yes words:** "yes", "confirm", "do it", "go ahead", and only as the whole raw transcript. "okay", "yeah" and "yep" are what the model writes for fillers and noise, so they confirm nothing.
- **Conditions for yes:** the prompt open at key down, reported fully shown by the shell, past the same guard time as the Return key (500 ms), raw text known for every final of the press. Anything else can mean no, never yes.
- **No model decides.** The transcript comes from the local speech models only.

## D46. A copy of an app at another path is accepted only by signature (2026-12-16)

- **Why:** self-updating apps (Discord) run from their own update folder, not from the installed path.
- **Rule:** the running process must satisfy a code requirement anchored to Apple's chain, with the Team ID of the verified copy (itself checked first) and the same identifier; all architectures and nested code; ad-hoc signatures refused; trust cached per process identity (pid and start time). An app at its exact verified path pays no check.

## D47. Discord messages (the human asked for it, 2026-12-16)

- **Route:** keyboard: quick switcher, name, Return, text, Return. No ids, no API.
- **Checks:** the switcher field has focus before the name is typed; the window title equals the name exactly before any text; the message box is empty before and holds exactly the text after; the send step has risk `send`, so the gate always asks.
- **State:** `shadow` in the repo until one supervised run. The human fears a bot ban: no trial loops, one supervised run per change, workers never run against Discord.

## D48. Past the MVP list: build the product (the human, 2026-12-16)

- **Why:** every item of the MVP list in `docs/PLAN.md` exists. The human asked to move on to the real app.
- **Still owed from the MVP:** four pieces have run only in dry runs or tests: the phrase preference on real speech, the spoken yes, a menu command on a real app, the Discord message. They wait for the human at the Mac and block nothing else.
- **Now in work:** the learner (WP10, so a request the cloud model solved once runs locally the next time), a Settings and a History window, everyday commands not tied to one app, recovery of misheard short commands, menu presses without a full window read.
- **Still switched off:** the local decision model (tier 2) needs the human's approval to download weights; realtime tier 3 needs approval before screen frames are streamed.

## D49. Consolidated plan v2 is the source of truth; later decisions of the human stand (2026-12-16)

- **What:** the human sent a consolidated plan (v2) that replaces the specification, both amendments and the separate instruction blocks. `docs/PLAN.md` is rewritten against it.
- **Rule:** v2 wins over older documents. Where v2 disagrees with something the human decided explicitly after the text it consolidates, the decision stands until he says otherwise, and the difference is listed here.

| v2 says | What stands | Decision |
|---|---|---|
| Dry-run is the default | In the app real mode is the default; one-shot runs stay dry; a broken config falls back to dry run | D42 |
| Rust, a minimal Swift shim only | The menu-bar shell is a Swift app | the human, 2026-12-15 |
| Nothing written to disk unless logging is on; vectors only | An opt-in local switch keeps voice recordings for development; the log holds no audio | D43 |
| Hotword biasing: investigate, do not build | Phrase preference in the recognizer is built | D44 |
| Route registry deferred | The menu-bar scanner is built, behind a switch | D41 |
| Deferred order: tier 2, learner, realtime, overlay, pixels, registry, bench, polish | Learner, Settings, History and the drawn cursor were started first at the human's request; tier 2 waits for the week of logged use v2 asks for at M3 | D48 |
| Ask the human for 5 apps, 10 people, system actions | He chose Notes, Obsidian and Calendar and wants apps found automatically; the people list is an open question | open |

- **Gaps against v2 now in work:** matching scope (7.4: only the frontmost app's routes and system routes unless the request names an app), system routes (9.4: about 40, direct routes before keys, previous app from activation notifications), the logging fields of section 12, the gate list of 8.5.
- **Not checked yet:** keyboard layout translation and the user's own shortcut bindings (8.3), the input trait for sources without text (6.1).

## D50. The drawn pointer shows only for a press or click of a control on screen (the human, 2026-12-16)

- **What:** the Reflex-drawn pointer (the yarn ball, tied to the pill) appears only when a step presses or clicks a control that is on screen.
- **No pointer for:** typing, focusing a field, keyboard shortcuts, app launches and system calls.
- **Never at the menu bar:** a menu command draws no pointer and nothing points at the menu bar (the human, 2026-12-16: "hard no"). Show-me mode names the menu path in the pill instead, as in "View › Week".
- **Position:** taken from the target element's frame, read on demand and never stored. When no frame can be read, no pointer is drawn. A position is never invented. No pointer in a dry run, and no pointer position in a log or record.
- **Preview:** Settings has a Preview button that rolls the pointer without touching any app.
- **Why:** the pointer should show where Reflex acts. For an action with no on-screen target it would point at nothing true.

## D51. A step is re-sent only when sending it twice equals sending it once (orchestrator, 2026-12-16; changes D17)

- **What:** after a failed or timed-out check, only open, launch, `ax_focus` and `ax_set` are sent again. Every other step (typing, clicks, toggle presses, relative keys such as tab, delete and arrows, choose, scroll) is never re-sent. It waits once more for one check timeout: if the input lands in that window, the step passes with one delivery; otherwise it fails its check visibly. The same restriction applies to the resend of a lost first key.
- **Why:** `reflex-bench` reproduced a late input applied twice while the run reported success. With inputs delayed 300 ms on the fixture (check timeout 200 ms), 8 of 40 recovered steps ended in the wrong state: typed text, toggle presses, a pixel click and relative keys. D17 read "state unchanged at timeout" as "input lost", but an input the app has not applied yet also leaves the state unchanged.
- **Rejected:** retrying a typed step or a toggle by setting the expected value (the orchestrator's first idea). A held keystroke or toggle press still lands later and doubles the effect. Also rejected: keeping D17 with a longer timeout (a slower app still applies input after any fixed wait).
- **Cost, plainly:** fewer automatic recoveries from inputs that were truly lost, in exchange for no silent double actions. Measured on the fixture by the executor worker: dropped inputs, 16 of 50 recovered (was 40 of 50). Inputs delayed 300 ms: 48 of 50 end right (was 40 recovered with 8 doubled).
- **Open:** 1 of 50 is still doubled under late delivery: a late "open" lands after the next step ran and undoes it.
- **State:** built in `reflex-act`, in the working tree, not merged.

## D52. The gate's clearing rules apply only on a surface known to be native (orchestrator, 2026-12-16; security review finding)

- **What:** the rules that lower a verdict (full read, text-edit chords) apply only when the target is known to be a native control: a known app that is not a browser or Electron app, and an element with no web area above it. A web page or an unknown surface asks.
- **Why:** a web page sets its own roles, titles and key handlers, so a label that reads harmless on a page proves nothing.
- **Cost:** false confirmations on the hand-written set stay at 33 of 162 (20.4%); see `docs/HYPOTHESES.md`, H11.
- **State:** gate side done, pending merge. The executor now passes the context (`SafetyGate::assess_in` with a `GateContext`: the app's bundle id and whether a web area was found). The app's `MenuGate` wrapper still drops it: in work. Through that wrapper the gate gets no context and judges the surface as unknown, which asks.

## D53. Mined routes are stored, never matched, until a verifier passes them (orchestrator, 2026-12-16)

- **What:** routes mined from an app (declared URL schemes and other sources beyond the menu bar) are stored as `community` and `shadow`. They are never matched or run until a verifier has fired them on the real app and checked the expected state.
- **Why:** v2 section 14: never fire an unverified route outside the verifier. A mined route is a guess about an app.
- **Needs the human:** a go-ahead for verifier runs on real apps, and test accounts for apps that need a sign-in (v2 section 19).

## D54. Tier 2 is complete up to running a model; it stays off (orchestrator, 2026-12-16)

- **What:** the local decision model is built up to the weights: pinned model files with a checksum check before load, a strict guard, an abstain floor, redaction of screen text, a fetch command that refuses without an explicit flag.
- **Files on disk:** the four candidate model files were downloaded on 2026-12-15. They match their pinned checksums (`reflex-decide verify --all`, 2026-12-16).
- **State:** off. Tier 2 is not wired into the app and no model is run until the human says yes and a model is chosen. H6 is not measured.

## D55. The pointer may draw around an element when the human asks for it (the human, 2026-12-16; extends D50)

- **What:** "draw around my next meeting", "circle the send button", "show me where the save button is": the yarn pointer rolls to the element and draws a loop around it. This is the second use of the drawn pointer, next to a press or click (D50).
- **Only on request:** a loop is drawn only when the request itself asks to be shown something. No step of a routine draws one.
- **Local:** the element is found on this machine from the app's accessibility tree, with no model and no network call. When it cannot be found, Reflex says so. Sending a real app's tree to the cloud planner still needs the human's go-ahead.
- **Never:** the menu bar or a menu (D50), a password field's value, a stored or logged position. The frame is read when the loop is drawn.
- **Calendar:** "next meeting" is the event with the earliest start at or after now, read from the event elements on screen. Events are never edited.
- **Descriptions (the human, 2026-12-16):** a description such as "my latest message" is resolved by local rules only (ordinals over list items, partial word scoring, numbered choices when unsure). No model picks an element, local or cloud, until the human says otherwise. The human's first live try failed on 2026-12-16; a fix is installed and not yet confirmed.

## D56. Pointer gestures sit behind the pixel switch, with fixed gate rules (orchestrator, 2026-12-16; extends D30, D52)

- **What:** right, middle, double and held click, drag, and a free-hand stroke inside one element. All behind `pixel_route`, off by default, with every refusal of a pixel click.
- **Gate, fixed rules, no model:** a right click on a native surface is allowed even on a risky label (the item then chosen is judged on its own). A drag is judged on the element found at both ends; dropping on Trash, Junk, Outbox or AirDrop asks. A stroke is allowed only on a canvas or layout-area role on a native surface, never on an image.
- **Cost accepted:** three false confirmations by design (a right click on a risky label on a web page, a stroke on a web canvas, a stroke on an image).

## D57. Other agents reach Reflex through `reflex-mcp`, as a lesser principal (orchestrator, 2026-12-16)

- **What:** an MCP server over stdio. It uses the running engine's socket (user-only, peer user checked) or starts its own engine with no speech.
- **Limits:** dry run unless the engine was started with `--allow-socket-real`. The session itself declines every confirmation for a socket request, and such a request never uses a remembered yes, never reaches a model, never replaces the human's press, and never runs draw-around or returns text read from the screen.

## D58. An OpenAI-compatible planner, counted like Claude (orchestrator, 2026-12-16; extends D3, D31)

- **What:** any server speaking the chat-completions format. A server on this machine needs no key, spends nothing and ignores proxy settings, so "local" stays local.
- **Spend:** a cloud turn is always counted, at the worst case when the server reports no usage. A model with no listed price refuses before anything is sent.
- **State:** provider `none` by default. Not yet run against a real server.

## D59. Notes and memory for the planner (orchestrator, 2026-12-16)

- **Custom instructions and per-app notes** go only with a step-planning call, only the target app's note, ranked below every safety rule.
- **Short memory** is off by default. It keeps a request's words and outcome only for apps on the plan list, never dictated text, never screen text, and is filtered again at send time.

## D60. Hands-free listening is off by default and needs a wake phrase (orchestrator, 2026-12-16)

- **What:** with the switch on, Reflex acts only on speech that starts with the wake phrase ("reflex"), matched on the local transcript. Anything else is dropped on this machine. A key press wins. Words heard while a confirmation is open are dropped, so a confirmation is never answered hands-free. It never starts early.
- **Why an exception to push-to-talk first:** Freefall has it; it stays opt-in. Not yet tried with a real voice.

## D61. One engine at a time (orchestrator, 2026-12-16)

- **What:** `reflex serve` and any real run take a lock file in the support folder; a second engine refuses with `already_running`. Dry runs need no lock.

## D62. The clipboard's contents are never read (orchestrator, 2026-12-16)

- **What:** copy and cut are checked only by the pasteboard's change count. Paste, select all, undo and redo stay shadow because nothing can check them.

## D63. A safe routine the model picks runs without asking (the human, 2026-12-16; changes D38)

- **What:** when the model picks an existing routine and that routine is undoable, declares no risk, has no step the gate would not allow outright, and takes no value the model invented, it runs straight away. Reflex shows what it understood, and undo works as for any run. Any other pick still asks "Did you mean …?".
- **Why:** in the first head-to-head run against Freefall (2026-12-16, 7 tasks, 3 repeats, real input), Reflex picked the right routine on all 6 runs that needed a pick and then waited on the prompt, so all 6 counted as failures; Freefall acted and passed 6 of 6.
- **Cost accepted:** a wrong pick runs without asking. It is limited to undoable routines with no risky step.

## D64. Wider real-app scope for the comparison benchmark (the human, 2026-12-16; extends D29)

- **Apps both agents may drive with real input:** Notes, Obsidian, Calendar, Finder, TextEdit, System Settings, and Safari for read-only browsing of public pages (no login, no form submitted; not Brave).
- **Content:** only invented "Bench" content. Calendar: new events titled "Bench …" on a separate "Reflex Bench" calendar; no existing event is touched and no attendee is added. Finder and TextEdit: only inside a "Reflex Bench" folder on the Desktop. System Settings: panes are opened, nothing is changed. Nothing is sent to anyone; nothing that existed before is edited or deleted.
- **Step planning:** for these apps, Reflex may send the app's accessibility tree to Claude to plan steps. No screenshots from Reflex.
- **Setup:** the orchestrator may create the "Reflex Bench" Notes folder and Obsidian vault itself.
- **Spend:** $5 for the 100-task run, both agents together.

## D65: positions for the planner, never stored (2026-12-16)

The step planner now sees a coarse position for each element: a cell on a 4 by 6 grid over its window, and siblings in reading order. Frames are read from accessibility with the attributes already fetched. They exist only in memory while a tree is in use: the frame field is skipped by every serializer, so the store, logs, learned phrases and run records never hold a coordinate. Selectors stay non-positional. Reason: the 73-task comparison scored 0 of 4 on requests that name a position.

## D66: Return is a newline in two document editors (2026-12-16)

The gate lets a plain Return through as a text edit only in TextEdit and Notes, in a fully read, non-secure text area of a standard window with no sheet, dialog, alert or popover around it. Every other Return keeps `submit:unknown-effect` and asks, chat and mail apps included. It is an allow-list by bundle id because the gate cannot recognise a message box. Return in a browser address field still asks; the planner opens URLs through the checked open action instead.

## D67: local screen capture and text recognition approved as a fallback (2026-12-16)

The user approved Reflex capturing the screen and recognising text on the Mac when the accessibility tree does not have the answer. No image leaves the machine. Sending screen frames to a provider is still not approved and stays a stop-and-ask. The first choice for web-based apps remains their accessibility tree, which Reflex now asks Electron and Chromium apps to expose.

## D68: planner speed (2026-12-17)

A timing study of the third comparison run found about 2 s of sequential work before Reflex's first planned action. Changes: planner turns run with thinking off by default (`planner_thinking`, switchable so both can be measured); the routine pick and the first planner turn run at the same time, and no planner step is delivered or shown until the pick has answered "none" or been rejected by the existing rules; the provider connection is warmed at start and sends nothing but the connection itself; a complete, fresh tree read is reused as the next observation. Every step's fixed-rule check and the goal check stay. The per-request spend cap covers the pick and the first planner turn together; when it cannot, the old sequential order is used.

## D69: a name held as a value can be selected, with limits (2026-12-17)

Finder holds a file's name as the value of an untitled text field. `title` and `title_contains` now match such a value when the node has no title, is known not to be secure, is not a document or web body, and the value is one line of at most 128 characters. Limits that go with it: the gate takes a value as a label only for a static name holder (static text, or a name field directly inside a row or cell) and sees any other value-matched element as unlabeled, so it asks; a learned routine is refused when a step finds its element only by value, unless the title is a slot; records write such a title as redacted.

## D70: an index is pinned before it leaves the planner (2026-12-17)

The planner shows siblings in reading order and leaves some elements out, while the executor counts `index` in document order over every match. Before a step leaves the planner, an `index` is resolved on the tree that was shown and replaced by the element's identifier or title when that is unique, or rewritten to its document-order position; when the element cannot be determined the line is refused.
