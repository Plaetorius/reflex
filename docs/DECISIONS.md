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
