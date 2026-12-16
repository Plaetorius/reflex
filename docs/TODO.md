# Reflex: to-do list against plan v2

One line per element of the consolidated plan (v2). Ticked means built, tested and merged; the path in parentheses is the test that covers it. "Needs the human" means the item cannot be ticked without an action or approval at the Mac (plan section 19); everything else is worked without waiting.

Legend: `[x]` done, `[ ]` open, `[~]` in work.

## A. MVP (M1) and its gaps

- [x] Typed requests end to end (match, gate, act, check, log)
- [x] Menu-bar app, pill, confirm prompt, onboarding with permissions
- [x] Tier 1 matching with verb frames, vocabulary correction, restart rule
- [x] 7.4 matching scope (global routes, front app, named app)
- [x] Follow-up answers to a missing slot
- [ ] 9.4 system routes: log out, restart and shut down added; do not disturb and System Settings panes as system routes still missing
- [x] 9.4 "previous app" from activation history
- [x] 8.3 key chords through the active keyboard layout
- [x] 8.3 user's own shortcut bindings read: exists for system shortcuts (Show Desktop, Spotlight, Mission Control, selection screenshot) from the symbolic hotkeys preference; per-app user key equivalents are not read (crates/reflex-act/src/mac/system.rs, crates/reflex-act/tests/system_calls.rs)
- [x] 6.1 input trait for sources without text: `IntentSource` and `IntentCandidate` in the shared types; no source uses it yet (crates/reflex-types/src/input.rs)
- [x] Section 12 logging: intents and retries in a resolution record per request (crates/reflex-log/tests/resolutions.rs, crates/reflex-app/tests/resolution.rs)
- [ ] 8.5 gate word list audit against v2's list: no audit record found
- [x] Gate clearing rules only on native surfaces, D52 (crates/reflex-gate/tests/assess_in.rs)
- [x] Gate context in the executor, D52; the app's menu gate passes it on (crates/reflex-act/tests/gate_context.rs, crates/reflex-app/src/menus.rs)
- [x] Retry only steps whose second send equals one, D51; a late open is no longer sent again (crates/reflex-act/tests/late_input.rs)
- [x] Window predicates (`window.minimized`, `window.full_screen`, `hidden(app)`) (crates/reflex-ax/tests/window_predicates.rs)
- [x] Plan errors: "goal not reached", "plan not allowed for this app" (crates/reflex-plan/tests/step_loop.rs)
- [x] Automation permission step for Apple Event calls (crates/reflex-app/tests/automation.rs)
- [ ] Menu-bar click reported dead on the human's Mac: now handled directly by the shell; not yet confirmed on the human's Mac — needs the human
- [ ] Menu scanner on by default (`menus.enabled`) — needs the human: one real menu command
- [ ] Spoken "yes" to a prompt — needs the human
- [ ] Discord message to the test chat — needs the human (one supervised run)
- [ ] People and channels to list (section 13) — needs the human

## B. Voice (M2)

- [x] Local two-model speech, push-to-talk, phrase preference
- [x] Front-app phrase bias
- [x] Practice mode with labels; per-press audio keep and discard
- [x] Tests free of fixed holds (CI stability)
- [~] Ask when unsure for short commands: in progress
- [~] Personal sound exemplars behind a switch: in progress
- [~] Short-commands practice set: in progress
- [ ] 6.3 100-command benchmark on real recordings — needs the human (a practice pass)

## C. Measure (M3)

- [~] `reflex-bench`: one command for measured numbers
- [x] Late-fault injection (`--fault late:MS`) in the `results` output (crates/reflex-bench/tests/results.rs)
- [ ] Bench latencies from a run on an idle machine (`docs/BENCHMARKS.md` withholds them)
- [x] `docs/HYPOTHESES.md`
- [ ] A labeled week of real use; H1 — needs the human

## D. Tier 2 (M4)

- [x] Tier 2 up to the weights: pinned models with checksum check, guard, abstain floor, screen text redaction, fetch refuses without a flag (D54)
- [x] Tier 2 wired into the app behind a switch, off by default (crates/reflex-app/tests/tier2.rs)
- [ ] Tier 2 model chosen and switched on — needs the human (yes and model choice; files already on disk, D54)

## E. Tier 3 complete (M5)

- [x] Text backend, spend caps, step planning for listed apps
- [ ] Step planning on real apps — needs the human (go-ahead to send real trees)
- [ ] Realtime backend with a real provider — needs the human (provider, keys, frames go-ahead)

## F. Learn (M6)

- [x] Learner hooks: recorded gate decision, dialog context
- [x] Learner wired into the app behind `learn.enabled` (record, lift, check, promote by runs) (crates/reflex-app/tests/learn.rs)

## G. Product (M7)

- [x] Settings, History, Practice windows; launch at login
- [x] Cat mascot, menu-bar cat, app icon, Dock menu
- [x] Yarn ball pointer for presses and clicks, tied to the pill; preview
- [x] Overlay replies (short answers in the pill), engine side (crates/reflex-app/tests/reply.rs)
- [~] Pointing and "show me": shell side done; engine side in progress
- [x] Spoken replies (local, optional): microphone stays closed while Reflex speaks (crates/reflex-app/tests/speaking.rs)
- [x] Background mode and speed modes in Settings, engine side (crates/reflex-app/tests/speaking.rs)
- [x] Yarn string never drawn over the pill (crates/reflex-app/swift/Tests/ReflexShellCoreTests/YarnTetherTests.swift)
- [ ] Signed release build (identity) — needs the human for anything public

## H. Registry (M8)

- [x] Menu-bar scanner (switchable)
- [x] Route mining beyond menus: mined routes stored only, never matched before a verifier passes them, D53 (crates/reflex-store/tests/registry.rs)
- [x] Verifier and re-verification on app update (crates/reflex-store/tests/registry.rs, crates/reflex-app/tests/menus.rs)
- [ ] Verifier runs on real apps — needs the human (go-ahead, test accounts)

## I. Pixels and vision

- [~] Pixel clicking and vision route behind a switch (off by decision D30): in progress

## J. Compare (M9)

- [ ] Benchmark suite on real apps and the Freefall comparison — needs the human (apps, keys, go-ahead)

## Open, needs the human

- Menu-bar click: confirm on the human's Mac that it now works
- Menu scanner on by default: one real menu command
- Spoken "yes" to a prompt
- Discord message to the test chat (one supervised run)
- People and channels to list (section 13)
- 100-command speech benchmark: a practice pass
- A labeled week of real use (H1)
- Tier 2: model choice and the yes to switch it on
- Step planning on real apps: go-ahead to send real trees
- Realtime backend: provider, keys, frames go-ahead
- Signed release build: signing identity
- Verifier runs on real apps: go-ahead, test accounts
- Benchmark suite on real apps and the Freefall comparison: apps, keys, go-ahead
