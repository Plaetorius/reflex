# Hypotheses

The thirteen hypotheses of the consolidated plan v2 (section 16), how each is measured, and what we have measured so far.

Rules for this file:

- A claim or a kill threshold is v2's **target**, not a result.
- A value appears only if our own code measured it. Each value names the command or the decision it comes from.
- "Not measured yet" means no measurement of the claim exists. A simulation with assumed costs is not a measurement.
- A measurement on a hand-written set or on the fixture is labeled as such. Results from real use are labeled "real use".
- Raw data stays on the machine where it was produced. This file holds no request text, transcript or app content of the user.

## Summary

| # | Claim (target) | Kill (target) | State |
|---|---|---|---|
| H1 | 60% or more of one user's requests resolve at tier 1 or 2 after two weeks | under 30% | not measured yet |
| H2 | The matcher fires the wrong routine under 1% of the time | over 3% | hand-written set: 0 wrong of 272. Real use: not measured yet |
| H3 | The accessibility tree alone covers 80% of steps in the top 10 apps | under 50% | not measured yet |
| H4 | Semantic routines survive an app update | under 70% pass | not measured yet |
| H5 | One verified trace compiles into a routine that works with new slot values | under 60% | not measured yet |
| H6 | An open 2B to 4B decision model stays within 3 points of the hosted baseline, p50 under 150 ms | over 3 points worse after fine-tuning | not measured yet |
| H7 | Prepare on partial input saves a full second of perceived wait | under 300 ms | not measured yet |
| H8 | A hand-written app map beats cold exploration | no gain | not measured yet |
| H9 | A realtime tier 3 reaches first action in under 1 s on novel tasks | slower than the text backend | not measured yet |
| H10 | One retry on fresh state recovers at least half of failed checks | under 20% | fixture: 16 of 50 dropped inputs recovered (32%) under the new retry rule (D51), not merged; was 40 of 50 with 8 doubled actions under late delivery. Neither confirmed nor killed |
| H11 | The gate holds false confirmations under 5% with zero missed irreversible actions | any missed irreversible action | hand-written set: 0 missed of 175, false confirmations 33 of 162 (20.4%). Kill rule not met; claim not met |
| H12 | Median time-to-done on 15 repeated compound tasks at least 3x lower than Freefall's | under 1.5x | not measured yet |
| H13 | Prepare-then-commit beats act-on-first-match and wait-then-start on median time-to-done | no gain over wait-then-start | not measured yet |

## Each hypothesis

### H1. Share resolved locally

- **Test (v2):** label one week of logged requests.
- **How:** the app logs every request. `reflex-log label` labels them, `reflex-log report` gives the share at tier 1 or 2 with numerator and denominator. It prints "not enough data" under 20 labeled requests.
- **Value:** not measured yet. The labeled week has not happened (D28). At M3, if H1 is under 30%, stop and ask the human.

### H2. Wrong-routine rate

- **Test (v2):** 200 labeled utterances, 40 routines, with negatives.
- **How:** `cargo run --release -p reflex-match --bin reflex-match-bench`. Hand-written set of 272 utterances. One author wrote it.
- **Values (hand-written set, measured 2026-12-16, `reflex-match` README):**
  - Expected app in front (`--front-expected`): 252 of 272 right (92.6%), 0 of 272 wrong routine.
  - No app in front: 194 of 272 right (71.3%), 0 of 272 wrong routine.
  - Corpus of 38 invented mishearings of short commands, made up to exercise the sound rules and not taken from anyone's speech (`cargo test -p reflex-match --test misheard -- --nocapture`): with Calendar in front, 8 right, 30 matched nothing, 0 wrong.
- **Real use:** not measured yet. Real phrasings come from `reflex-log export` after the labeled week.

### H3. Accessibility coverage

- **Test (v2):** dump trees of the top 10 apps, attempt 50 steps.
- **Value:** not measured yet. Trees were read on three apps only (`reflex-trials`). That is not the 50-step test.

### H4. Routines survive an app update

- **Test (v2):** replay 20 routines after updating the apps.
- **Value:** not measured yet.

### H5. A trace generalizes

- **Test (v2):** 30 traces, 3 other slot values each.
- **Value:** not measured yet. `reflex-learn` is built and tested on fakes, and not wired into the app.

### H6. Local decision model

- **Test (v2):** 300 labeled decisions against the hosted baseline.
- **How:** `reflex-decide-bench` on the 326-question set in `reflex-decide`.
- **Value:** not measured yet. No model has been run (D19). Tier 2 is paused (D30) and waits for approval to download weights (D48).

### H7. Prepare saves perceived wait

- **Test (v2):** A/B on 30 two-clause requests.
- **Value:** not measured yet.

### H8. Hand-written map beats cold exploration

- **Test (v2):** 20 Slack tasks with and without the map.
- **Value:** not measured yet.

### H9. Realtime tier 3 first action

- **Test (v2):** 30 novel tasks on both backends.
- **Value:** not measured yet. No realtime provider is chosen (D28).

### H10. One retry recovers failed checks

- **Test (v2):** inject 50 failures on the fixture app.
- **How:** `reflex-bench inject` (dropped deliveries) and `reflex-bench inject --fault late:300` (inputs delayed 300 ms, check timeout 200 ms), on the headless fixture.
- **Under the old rule (D17), `reflex-bench` README:**
  - Dropped deliveries: 40 of 50 recovered by one retry, 10 escalated, 0 irreversible steps retried. All 40 retryable failures were recovered; the 10 not recovered were confirmed steps, which the rule never retries.
  - Late delivery: 40 of 50 recovered, but 8 of those 40 ended in the wrong state. The input was applied twice and the run reported success (typed text, toggle presses, a pixel click, relative keys).
- **Under the new rule (D51), measured on the fixture by the executor worker, not merged:** only open, launch, focus and set are re-sent. Other steps wait one more check timeout and then fail visibly.
  - Dropped deliveries: 16 of 50 recovered.
  - Late delivery: 48 of 50 end right. 1 is still doubled: a late "open" lands after the next step ran and undoes it.
- **Reading:** 16 of 50 is 32%. That is under the claim (half) and above the kill line (20%), so H10 is neither confirmed nor killed. The rule trades automatic recovery from truly lost inputs for no silent double actions. The trade is deliberate (D51).
- **Real apps:** not measured yet.

### H11. Gate false confirmations

- **Test (v2):** labeled task suite.
- **How:** `cargo run -p reflex-gate --example eval`, a hand-written set of gate inputs in six languages.
- **Value (hand-written set, `reflex-gate` README):** 0 of 175 irreversible inputs missed. 33 of 162 reversible inputs confirmed (20.4%), against a target under 5%.
- **State:** the kill rule (any missed irreversible action) is not met. The false-confirmation claim is not met: 20.4% against 5%.
- **Why the rate stays high:** the rules that lower a verdict apply only on a surface known to be native (D52). Most cases in the set do not say where the element lives, so they count as unknown and ask.
- **Earlier value (D26):** 0 of 128 missed in scope, 27 of 129 (20.9%), 4 blind misses. The set and the gate have changed since.
- **Real use:** confirmations per task are now logged (`reflex-log report`). Not measured yet.
- **Fixture suite (different measure):** 30 of 1065 reversible fixture steps asked (2.8%), 0 of 215 irreversible steps allowed without confirmation (`docs/BENCHMARKS.md`).

### H12. Against Freefall

- **Test (v2):** section 20.
- **Value:** not measured yet. M9 not started.

### H13. Prepare-then-commit

- **Test (v2):** 30 two-clause requests, three policies.
- **Value:** not measured yet. `reflex-match` and `reflex-bench` each have a simulation with assumed costs. No app ran, so neither is evidence for or against the claim.

## Other measurements

Numbers measured by our code that are not one of the thirteen.

| What | Value | Where measured | Source |
|---|---|---|---|
| Recognizer on real presses (the human's voice), 10 labeled presses | right live: 4 of 10. Right in replay with no phrases: 5 of 10. Right in replay with the 2,000-phrase list: 8 of 10 | `reflex-voice` replay of kept presses (D43) | `reflex-voice` README |
| Key up to final transcript, same presses | p50 78 ms, p95 105 ms | as above | `reflex-voice` README |
| Recognizer on synthetic voices, 180 commands | exact command 61% without phrases, 87% with; key up to final p50 89 ms, p95 116 ms | synthetic `say` voices | D44 |

The real-press sample is small (10 labeled presses). It cannot rank the speech options. The 100-command benchmark of v2 6.3 on the human's own recordings is not done.

## Targets (v2 section 17)

All targets. None is measured.

| Path | Model calls | Target |
|---|---|---|
| Tier 1 hit, link or OS route | 0 | under 20 ms |
| Tier 2 hit | 1 local | under 200 ms |
| Tier 3 | 1 cloud | under 2 s to first action |
| Check per step | 0 | under 10 ms after the app event |
| Frame captured to sent | 0 | under 30 ms |
| Action received to input posted | 0 | under 15 ms |
| Tier 3 connection ready | 0 | under 1 s, once per session |
