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
| `freefall` | the Freefall comparison (H12) | the human's go-ahead, Freefall installed by the human, a read-only check command; the runner is ready (`compare`, next section) |

## Comparison with Freefall: how to run it

`reflex-bench compare` runs the same typed requests through Reflex and through another agent (Freefall) on the real apps, and times each one until a check on the app's accessibility tree passes. It is built and tested against a fake host only. **It has never been run, and there are no results.** Nothing here starts without the human: `compare run` refuses to start without `--i-am-at-the-keyboard`.

### What is measured

- **Tasks**: `crates/reflex-bench/compare/tasks.yaml`, 20 tasks: 6 in Notes, 5 in Obsidian, 5 in Calendar, 2 app switches, 2 System Settings panes. Each is marked `no_model` (Reflex has a tier 1 routine), `needs_planning` (no routine, so Reflex calls its planner) or `multi_step`. The category is the intent written in the file, not a result.
- **Per run**: success (the check held within the timeout), seconds from the agent's process start to the check first passing, the agent's estimated cost, and the failure kind (`setup_failed`, `check_true_before`, `check_error`, `agent_error`, `agent_exited`, `timeout`).
- **Report**: success rate, median and p90 seconds over successful runs (nearest rank), total cost and cost per run, by agent, by category and by task. It also shows the machine and the load average at start and end; times from a busy machine are marked not quotable.
- **Same clock for both agents**: each agent is one command started per request (`reflex run --real "<request>"`, or the human's Freefall command). The time includes the agent's own process start and the check command's run time. Both agents pay these costs alike.
- **Success is judged without a model**: a predicate on the app's accessibility tree, for example `value(role=RadioButton, id=week-button) == "1"`. The check must be false before the request. If it is already true, the run counts as not exercised and the request is not sent.
- **Cost**: Reflex's cost is read from its spend ledger for the run's time window. Freefall's cost is the figure the human gives per task, or it is recorded as unknown. Reflex spend during setup and cleanup is shown separately. The run stops before a task when the next run's estimate would take the spend past `--budget-usd`.

### Limits the task file keeps (D29, D32)

- **Apps**: only Notes, Obsidian and Calendar. The two System Settings tasks only open a pane and change nothing. They are outside D29, so they run only with `--allow-outside-d29`.
- **Text**: everything the agents type is invented and contains "Bench" and a per-run marker.
- **Nothing destructive**: nothing is sent, shared, moved, renamed or deleted. No Calendar event is created, edited or deleted; the Calendar tasks only switch views.
- **Enforced on load**: the loader refuses requests with such words, apps out of scope, and checks that do not parse.
- **Created notes stay**: the runner never deletes them. They are listed at the end (`left_for_human`) for the human to delete.

### What must exist first

- **A read-only check command.** It is given as `--check-cmd "<cmd> {app} {predicate}"`. It must read the app's accessibility tree, evaluate the predicate, and exit with 0 if it holds, 1 if not, and anything else on error. `reflex-bench` deliberately does not read real trees; `reflex-trials check` does: `--check-cmd "reflex-trials check --app {app} --predicate {predicate} --i-understand-this-drives-real-apps"` (built binary; read-only, raised read limits, exit 1 also when a partial read cannot tell).
- **Read limits for Notes.** The Notes tree needs raised read limits: under the default limits the editor is never reached (`crates/reflex-trials/README.md`).

### Steps (the human)

1. **Pick a time window.** You stay at the keyboard for the whole run. Close other work, and stop builds and other agents so the machine is idle (`--require-idle` refuses to start on a busy machine).
2. **Install Freefall yourself.** The agents in this repository do not install or run it.
   - Clone it and record the commit.
   - Follow its README.
   - Give it its macOS permissions and its API key.
   - Find its one-request command and check two things: does it return when the task is done, and does it need anything on stdin? The runner gives it no stdin and discards its output.
3. **Prepare the apps.**
   - Notes: make a folder named `Reflex Bench` that is not shared, and select it.
   - Obsidian: open a throwaway vault named `Reflex Bench` holding two notes, `Bench welcome` and `Bench scratch`.
   - Calendar: nothing to do.
4. **Build:** `cargo build --release -p reflex-app -p reflex-bench`. Have the check command ready.
5. **Read the plan:**
   ```
   target/release/reflex-bench compare plan --agent external \
     --external-cmd "<freefall command> {request}" \
     --check-cmd "<check command> {app} {predicate}" --repeats N --budget-usd X
   ```
   It prints every request, setup step, check and cleanup, and starts nothing.
6. **Reflex side.**
   - Quit Reflex.app (one engine at a time: `reflex run --real` refuses while the app holds the engine lock) and quit Freefall.
   - Then run:
   ```
   target/release/reflex-bench compare run --agent reflex --reflex-bin target/release/reflex \
     --check-cmd "<check command> {app} {predicate}" --repeats N --budget-usd X \
     --require-idle --machine "<chip>" --out target/reflex-bench/compare/reflex.json \
     --i-am-at-the-keyboard
   ```
7. **Freefall side.**
   - Quit Reflex.app.
   - Start whatever Freefall needs running.
   - Then run:
   ```
   target/release/reflex-bench compare run --agent external --label "freefall <commit> <model>" \
     --external-cmd "<freefall command> {request}" --external-cost-usd <your estimate per task> \
     --reflex-bin target/release/reflex --check-cmd "<check command> {app} {predicate}" \
     --repeats N --budget-usd X --require-idle --machine "<chip>" \
     --out target/reflex-bench/compare/freefall.json --i-am-at-the-keyboard
   ```
   - Setup steps still use `reflex run --real` for a few tier 1 routines, such as switching the Calendar view.
   - Use `--cost-unknown` in place of `--external-cost-usd` to record the cost as unknown. The budget then stops only on Reflex's own spend.
8. **Report:**
   ```
   target/release/reflex-bench compare report target/reflex-bench/compare/reflex.json \
     target/reflex-bench/compare/freefall.json --out target/reflex-bench/compare/report.md
   ```
9. **Tidy up.** Delete the `Reflex Bench` folder in Notes and the `Reflex Bench` vault yourself. Each results file lists what its runs left behind.

**Stopping a run.**
- Ctrl-C stops the runner and the agent it started.
- Esc twice stops Reflex.
- A failed cleanup step, or a spend ledger that cannot be read, stops the run by itself.
- Results are written after every run, so a stopped run keeps what it did.

**Settings.** The defaults are a 60 s timeout per task, a check every 250 ms and a 3 s settle time after the agent's process ends. These are settings, not measurements.
