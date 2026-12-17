# Reflex: to-do list against plan v2

One line per element of the consolidated plan (v2). Ticked means built, tested and merged; the path in parentheses is the test that covers it. "Needs the human" means the item cannot be ticked without an action or approval at the Mac (plan section 19); everything else is worked without waiting.

Legend: `[x]` done, `[ ]` open, `[~]` in work.

## A. MVP (M1) and its gaps

- [x] Typed requests end to end (match, gate, act, check, log)
- [x] Menu-bar app, pill, confirm prompt, onboarding with permissions
- [x] Tier 1 matching with verb frames, vocabulary correction, restart rule
- [x] 7.4 matching scope (global routes, front app, named app)
- [x] Follow-up answers to a missing slot
- [x] 9.4 system routes: log out, restart and shut down added; System Settings panes open by voice from any app, and "do not disturb" opens the Focus pane (no public way turns a Focus on or off, so nothing claims to) (maps/system-settings.yaml, crates/reflex-match/tests/front_app.rs, crates/reflex-store/tests/startup.rs)
- [x] 9.4 "previous app" from activation history
- [x] 8.3 key chords through the active keyboard layout
- [x] 8.3 user's own shortcut bindings read: exists for system shortcuts (Show Desktop, Spotlight, Mission Control, selection screenshot) from the symbolic hotkeys preference; per-app user key equivalents are not read (crates/reflex-act/src/mac/system.rs, crates/reflex-act/tests/system_calls.rs)
- [x] 6.1 input trait for sources without text: `IntentSource` and `IntentCandidate` in the shared types; no source uses it yet (crates/reflex-types/src/input.rs)
- [x] Section 12 logging: intents and retries in a resolution record per request (crates/reflex-log/tests/resolutions.rs, crates/reflex-app/tests/resolution.rs)
- [x] 8.5 gate word list audit: 80 more irreversible labels caught, English and French; with the pointer gesture lines, 0 of 273 irreversible missed, 42 of 198 reversible confirmed (21.2%) (crates/reflex-gate/tests/role_and_eval.rs, crates/reflex-gate/README.md)
- [x] Gate rules for pointer gestures: right, double, triple, middle and held clicks, drags, strokes (crates/reflex-gate/tests/pointer.rs)
- [x] Gate clearing rules only on native surfaces, D52 (crates/reflex-gate/tests/assess_in.rs)
- [x] Gate context in the executor, D52; the app's menu gate passes it on (crates/reflex-act/tests/gate_context.rs, crates/reflex-app/src/menus.rs)
- [x] Retry only steps whose second send equals one, D51; a late open is no longer sent again (crates/reflex-act/tests/late_input.rs)
- [x] Window predicates (`window.minimized`, `window.full_screen`, `hidden(app)`) (crates/reflex-ax/tests/window_predicates.rs)
- [x] Plan errors: "goal not reached", "plan not allowed for this app" (crates/reflex-plan/tests/step_loop.rs)
- [x] Automation permission step for Apple Event calls (crates/reflex-app/tests/automation.rs)
- [x] Outcome `replaced` for a request a new press or typed request replaced (crates/reflex-app/src/outcome.rs; its move into the shared outcome list is in the working tree, not yet committed)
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
- [x] Ask when unsure for short commands (crates/reflex-app/tests/press.rs)
- [x] Personal sound exemplars behind a switch, off; undo removes the exemplar; built, not yet tried live (crates/reflex-app/tests/press.rs)
- [x] Short-commands practice set (crates/reflex-app/tests/press.rs)
- [x] Barge-in: a new press or typed request replaces the running one (outcome `replaced`); built, not yet tried live (crates/reflex-app/tests/barge.rs)
- [x] Early start for safe, undoable commands, behind `act_early`, off; an early run never calls a model; built, not yet tried live (crates/reflex-app/tests/early.rs)
- [x] Microphone picker and mute (crates/reflex-app/swift/Tests/ReflexShellCoreTests/MicrophoneTests.swift, crates/reflex-app/tests/hands_free.rs); built, not yet tried live
- [x] Hands-free behind a wake phrase ("Reflex, …"), `hands_free`, off; built, not yet tried live (crates/reflex-voice/tests/hands_free.rs, crates/reflex-app/tests/hands_free.rs)
- [x] Speech helper restarts when it dies, with a backoff (crates/reflex-voice/tests/transcriber.rs)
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
- [x] OpenAI-compatible adapter (local servers such as LM Studio and Ollama, or a cloud); local servers ignore proxy settings; an unpriced model refuses before sending (crates/reflex-plan/tests/openai_http.rs, crates/reflex-plan/tests/proxy_and_spend.rs); not yet run against a real server
- [x] Custom instructions, per-app notes and a short memory of recent requests (memory off by default, allowed apps only), sent only with a planner turn (crates/reflex-plan/tests/plan_context.rs, crates/reflex-app/tests/hands_free.rs)
- [x] Destinations list: where data may go under the current settings (crates/reflex-plan/tests/destinations.rs)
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
- [x] Show-me mode behind a setting: annotates a press, names the full menu path, never points into a menu; built, not yet tried live (crates/reflex-app/tests/show_me.rs)
- [x] Draw around an element on request (D55): local locate, visibility check, re-read for a second before "not found", the loop follows the element, asks when two match; natural phrasings, ordinals over list items, partial scoring (crates/reflex-app/tests/locate.rs, crates/reflex-app/tests/locate_lists.rs, crates/reflex-app/tests/draw.rs). The human's first live try failed on 2026-12-16; a fix is installed but unconfirmed
- [ ] Draw-around fix confirmed on the human's Mac — needs the human
- [x] Shapes on request: box, circle, arrow, label and numbered badges; each followed while held; an X on hover closes a drawing; built, not yet tried live (crates/reflex-app/tests/shapes.rs, crates/reflex-app/swift/Tests/ReflexShellCoreTests/ShapesTests.swift)
- [x] Replay a past request as a dry run from History (crates/reflex-app/tests/replay.rs)
- [x] One engine at a time: a lock file held while the engine runs (crates/reflex-app/tests/lock.rs)
- [x] `reflex-mcp`: MCP server over stdio, dry run unless allowed, never confirms; reaches the running app through the engine socket (crates/reflex-mcp/tests/mcp.rs, crates/reflex-app/tests/serve.rs); built, not yet tried with a real MCP client
- [x] Clipboard and Finder routines: copy, cut, show in Finder and the Downloads, Documents, Desktop and home folders active; paste, paste as plain text, select all, undo, redo, move to trash, empty trash and the other Finder routines shadow (crates/reflex-store/src/everyday.rs, maps/README.md)
- [ ] First live tries of shapes, barge-in, early start, show-me, pointer gestures, pixel route, sound exemplars, hands-free and the microphone picker — needs the human (a go-ahead for each run)
- [x] Spoken replies (local, optional): microphone stays closed while Reflex speaks (crates/reflex-app/tests/speaking.rs)
- [x] Background mode and speed modes in Settings, engine side (crates/reflex-app/tests/speaking.rs)
- [x] Yarn string never drawn over the pill (crates/reflex-app/swift/Tests/ReflexShellCoreTests/YarnTetherTests.swift)
- [x] DMG and install scripts, with an install guide; opt-in hardened runtime (`HARDENED=1`) for a notarized build (crates/reflex-app/scripts/dmg.sh, install.sh, bundle.sh; docs/INSTALL.md)
- [ ] Signed and notarized release build (identity) — needs the human for anything public

## H. Registry (M8)

- [x] Menu-bar scanner (switchable)
- [x] Route mining beyond menus: mined routes stored only, never matched before a verifier passes them, D53 (crates/reflex-store/tests/registry.rs)
- [x] Verifier and re-verification on app update (crates/reflex-store/tests/registry.rs, crates/reflex-app/tests/menus.rs)
- [ ] Verifier runs on real apps — needs the human (go-ahead, test accounts)

## I. Pixels and vision

- [x] Pixel click as a last fallback for a press, behind `pixel_route`, off (D30); built, not yet tried live (crates/reflex-act/tests/pixel_route.rs)
- [x] Pointer gestures behind `pixel_route`: right, middle, double and held clicks, drag, stroke, with fixed gate rules; built, not yet tried live (crates/reflex-act/tests/pointer_gestures.rs)
- [x] Zoom helper: crop a region of a captured frame (crates/reflex-plan/tests/frames.rs); no capture source wired
- [x] `reflex-ocr`: on-device text recognition and text locating (crates/reflex-ocr/tests/recognize.rs); screen capture behind a feature that is off
- [ ] `reflex-ocr` wired into the app as a locate fallback: not wired
- [ ] Screen capture switched on — needs the human (Screen Recording permission and go-ahead)

## J. Compare (M9)

- [x] `reflex-bench compare` and `reflex-trials check`: comparison harness, built, not run (crates/reflex-bench/tests/compare.rs)
- [ ] Benchmark suite on real apps and the Freefall comparison — needs the human (apps, keys, go-ahead)

## Open, needs the human

- Menu-bar click: confirm on the human's Mac that it now works
- Draw-around: confirm the installed fix on the human's Mac (the first live try failed on 2026-12-16)
- First live tries of shapes, barge-in, early start, show-me, pointer gestures, pixel route, sound exemplars, hands-free and the microphone picker: a go-ahead for each run
- Screen capture for `reflex-ocr`: Screen Recording permission and go-ahead
- Menu scanner on by default: one real menu command
- Spoken "yes" to a prompt
- Discord message to the test chat (one supervised run)
- People and channels to list (section 13)
- 100-command speech benchmark: a practice pass
- A labeled week of real use (H1)
- Tier 2: model choice and the yes to switch it on
- Step planning on real apps: go-ahead to send real trees
- Realtime backend: provider, keys, frames go-ahead
- Signed and notarized release build: signing identity
- Verifier runs on real apps: go-ahead, test accounts
- Benchmark suite on real apps and the Freefall comparison: apps, keys, go-ahead
