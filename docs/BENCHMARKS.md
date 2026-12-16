# Benchmarks

Counts and rates measured by `reflex-bench`. Taken from the results section of `crates/reflex-bench/README.md`.

## How the numbers were made

```
CARGO_TARGET_DIR=target/reflex-bench cargo run --release -p reflex-bench --bin reflex-bench -- results --out target/reflex-bench/results
```

- Run on commit `653d8ba` on `main`, plus uncommitted changes of several workers. Release build, Apple Silicon, 10 threads.
- Fixture: the headless model in memory, response delay 0 ms, 5 runs per task.
- **Latencies are withheld.** The machine was busy (other workers building and testing), so times were slower and noisier than on an idle machine. Times will be published after a run on an idle machine. Counts and rates do not depend on load.
- Every corpus here is hand-written or the fixture. None of these numbers is real use.

## Request resolution

Corpus: `crates/reflex-match/data/utterances.jsonl` with `routines.json` and `entities.json` (hand-written, 272 labeled utterances, 40 routines). Tier 1 only, as the app runs it (no decision model, D30).

| Metric | No app in front | Expected app in front |
|---|---|---|
| Tier 1 hit rate (expected routine settled at tier 1) | 54.2% (97/179) | 83.8% (150/179) |
| Wrong matches (H2) | 0 of 272 | 0 of 272 |
| Wrong fires on negated requests | 0 of 35 | 0 of 35 |
| Requests for no routine that matched none | 93 of 93 | 93 of 93 |
| Settled on the labeled answer | 69.9% (190/272) | 89.3% (243/272) |
| Handed to tier 3 | 49.3% (134/272) | 29.8% (81/272) |

- "No app in front" is a typed request: the matching scope keeps global routines and those whose request names their app (v2 7.4).
- The tier 3 share includes utterances that should match nothing.
- These figures come from the `reflex-bench results` run. The `reflex-match` bench reports its own figures for the same corpus (`docs/HYPOTHESES.md`, H2). The two harnesses count "settled" differently.

## Misheard short commands

Corpus: the `CORPUS` table of `crates/reflex-match/tests/misheard.rs`, 38 invented mishearings, made up to exercise the sound rules and not taken from anyone's speech. Text in; the speech model is not run.

| Metric | Calendar in front | No app in front |
|---|---|---|
| Recovered (the meant routine fired, nothing else) | 8 of 23 (34.8%) | 7 of 23 (30.4%) |
| Nothing fired | 30 of 38 | 31 of 38 |
| Wrong routine fired | 0 of 38 | 0 of 38 |

"Recovered" counts only the 23 lines that mean a routine.

## Fixture task suite

Corpus: `crates/reflex-bench/tasks/fixture.json`, 51 tasks, 5 runs per task per tier. Each task names its routine; the suite does not resolve request text.

| Metric | Value | Basis |
|---|---|---|
| Tier 1: goal reached | 255 of 255 | measured |
| Tier 1, compound tasks: goal reached | 85 of 85 | measured |
| Tier 1, single tasks: goal reached | 170 of 170 | measured |
| Tier 1: confirmations per request | 0.345 | measured |
| Tier 3 text: goal reached | 250 of 250 | synthetic |
| Tier 3 realtime: goal reached | 250 of 250 | synthetic |
| False confirmations (reversible steps the gate asked about) | 2.8% (30/1065) | measured |
| Irreversible steps allowed without confirmation | 0 of 215 | measured |

- Tier 3 rows use a scripted provider with no network or model. They test the client path only.
- The false-confirmation rate here is on fixture steps. The gate's own evaluation set gives a different rate (`docs/HYPOTHESES.md`, H11).

## Failure injection (H10)

Corpus: the tier 1 fixture tasks.

| Fault | Failed checks | Recovered by one retry | Escalated | Wrong end state | Irreversible steps retried |
|---|---|---|---|---|---|
| Dropped delivery | 50 | 40 | 10 | 0 | 0 |
| Late delivery, 300 ms (check timeout 200 ms) | 50 | 40 | not reported | 8 of the 40 | not reported |

- Late delivery: `reflex-bench inject --fault late:300`. The 8 wrong end states were typed text (3), toggle presses (2), a pixel click on a toggle (1) and relative keys (2). The input was applied twice while the run reported success. The retry rule is being changed (D51).
- The late-fault rows are in the README's open finding, not yet in the `results` output.
- Both rows are under the old retry rule (D17). Under the new rule (D51, in the working tree, not merged), the executor worker measured on the fixture: dropped inputs, 16 of 50 recovered; inputs delayed 300 ms, 48 of 50 end right, 1 still doubled (a late open undoes the next step). Those runs are not yet in the `results` output. Fewer recoveries from truly lost inputs is the price of no silent double actions.

## Not measured

Each subcommand exists and exits with status 3, saying what it needs. None produces a number.

| Subcommand | Measures | Needs |
|---|---|---|
| `voice` | the 100-command speech benchmark (v2 6.3) | the human's own recorded commands |
| `real-use` | H1, H2 on real requests, false confirmations on real use | a labeled week of logged requests |
| `real-apps` | the task suite on real apps (H3, H4, H8, H10) | a real-app target and the human's go-ahead |
| `tier2` | local decision model accuracy and latency (H6) | the human's yes and a model choice (D54) |
| `tier3` | tier 3 with a real provider (H9) | a provider, keys, a go-ahead for screen frames |
| `freefall` | the Freefall comparison (H12) | Freefall built at two commits, real apps, keys, go-ahead |
