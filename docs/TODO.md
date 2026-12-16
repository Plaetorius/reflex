# Reflex: to-do list against plan v2

One line per element of the consolidated plan (v2). Ticked means built, tested and merged. "Needs the human" means the item cannot be ticked without an action or approval at the Mac (plan section 19); everything else is worked without waiting.

Legend: `[x]` done, `[ ]` open, `[~]` in work.

## A. MVP (M1) and its gaps

- [x] Typed requests end to end (match, gate, act, check, log)
- [x] Menu-bar app, pill, confirm prompt, onboarding with permissions
- [x] Tier 1 matching with verb frames, vocabulary correction, restart rule
- [x] 7.4 matching scope (global routes, front app, named app)
- [x] Follow-up answers to a missing slot
- [~] 9.4 system routes: 31 of about 40 shipped; rest in work
- [x] 9.4 "previous app" from activation history
- [x] 8.3 key chords through the active keyboard layout
- [ ] 8.3 user's own shortcut bindings read (not found in code; needs a check)
- [ ] 6.1 input trait for sources without text (intent candidates with confidence)
- [ ] Section 12 logging: `intents` and `retries` on the request record
- [~] 8.5 gate word list audit against v2's list
- [~] Gate clearing rules only on native surfaces (D52): gate side done, pending merge
- [~] Gate context in the executor (D52): executor passes it; the app's `MenuGate` wrapper still drops it
- [~] Retry only steps whose second send equals one (D51): built in `reflex-act`, not merged; 1 late open still doubles
- [ ] Window predicates (`window.minimized`, `window.full_screen`, `hidden(app)`)
- [ ] Plan errors: "goal not reached", "plan not allowed for this app"
- [~] Automation permission step for Apple Event calls (shell side done)
- [ ] Menu-bar click reported dead on the human's Mac: find the cause
- [ ] Menu scanner on by default (`menus.enabled`) — needs the human: one real menu command
- [ ] Spoken "yes" to a prompt — needs the human
- [ ] Discord message to the test chat — needs the human (one supervised run)
- [ ] People and channels to list (section 13) — needs the human

## B. Voice (M2)

- [x] Local two-model speech, push-to-talk, phrase preference
- [x] Front-app phrase bias
- [x] Practice mode with labels; per-press audio keep and discard
- [x] Tests free of fixed holds (CI stability)
- [ ] 6.3 100-command benchmark on real recordings — needs the human (a practice pass)

## C. Measure (M3)

- [~] `reflex-bench`: one command for measured numbers
- [ ] Late-fault injection (`--fault late:MS`) in the `results` output
- [ ] Bench latencies from a run on an idle machine (`docs/BENCHMARKS.md` withholds them)
- [x] `docs/HYPOTHESES.md`
- [ ] A labeled week of real use; H1 — needs the human

## D. Tier 2 (M4)

- [x] Tier 2 up to the weights: pinned models with checksum check, guard, abstain floor, screen text redaction, fetch refuses without a flag (D54)
- [ ] Tier 2 wired into the app, and a model chosen — needs the human (yes and model choice; files already on disk, D54)

## E. Tier 3 complete (M5)

- [x] Text backend, spend caps, step planning for listed apps
- [ ] Step planning on real apps — needs the human (go-ahead to send real trees)
- [ ] Realtime backend with a real provider — needs the human (provider, keys, frames go-ahead)

## F. Learn (M6)

- [x] Learner hooks: recorded gate decision, dialog context
- [ ] Learner wired into the app (record, lift, check, promote by runs)

## G. Product (M7)

- [x] Settings, History, Practice windows; launch at login
- [x] Cat mascot, menu-bar cat, app icon, Dock menu
- [x] Yarn ball pointer for presses and clicks, tied to the pill; preview
- [ ] Overlay replies (short answers in the pill) — shell side done; engine side open
- [ ] Pointing and "show me" — shell side done (annotations); engine side open
- [ ] Spoken replies (local, optional) — shell side done; engine side open
- [ ] Background mode and speed modes in Settings — shell side done; engine side open
- [ ] Yarn string drawn over the pill text: fix
- [ ] Signed release build (identity) — needs the human for anything public

## H. Registry (M8)

- [x] Menu-bar scanner (switchable)
- [~] Route mining beyond menus: mined routes stored only, never matched before a verifier passes them (D53); in the working tree, not merged
- [ ] Verifier and re-verification on app update
- [ ] Verifier runs on real apps — needs the human (go-ahead, test accounts)

## I. Pixels and vision

- [ ] Pixel clicking and vision route (switched off by decision D30; build behind a switch)

## J. Compare (M9)

- [ ] Benchmark suite on real apps and the Freefall comparison — needs the human (apps, keys, go-ahead)
