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
