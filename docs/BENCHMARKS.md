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

`reflex-bench compare` runs the same typed requests through Reflex and through another agent (Freefall) on the real apps, and times each one until a check on the app's accessibility tree passes. It is built and tested against a fake host only. **It was first run on 2026-12-16 on 7 of the 20 tasks; see the results just below.** Nothing here starts without the human: `compare run` refuses to start without `--i-am-at-the-keyboard`. The 100-task exploratory file and the run directory tools are described at the end of this section.

### First run, 2026-12-16 (7 of the 20 tasks, 3 repeats, real input)

Measured with `reflex-bench compare run` on one Apple silicon laptop. Only the five Calendar view tasks and the two app-switching tasks ran; the Notes and Obsidian tasks wait for the human to prepare a folder and a vault. Freefall was commit `4ddb9ab`, run from its command line with `anthropic:claude-haiku-5-5` and its local decision model (not its default cloud one). Reflex used the same model for picks. **Times are indicative, not quotable**: the 1-minute load was about 6 during both Reflex runs, above the runner's idle limit of 5.

| | Reflex before D63 | Reflex after D63 (commit `fa2db81`) | Freefall |
|---|---:|---:|---:|
| success | 12 of 21 (57.1%) | 21 of 21 (100%) | 18 of 21 (85.7%) |
| median seconds, successful runs | 0.521 | 0.515 | 1.300 |
| `no_model` tasks (9 runs) | 9 of 9 | 9 of 9 | 9 of 9 |
| `needs_planning` tasks (6 runs) | 0 of 6 | 6 of 6 | 6 of 6 |
| `multi_step` tasks (6 runs) | 3 of 6 | 6 of 6 | 3 of 6 |
| cost, estimate | $0.0026 | $0.0007 | at most $0.42 (a per-task figure of $0.02 given by hand; its token logs suggest less) |

- **Before D63**, Reflex picked the right routine on every `needs_planning` run and then waited on "Did you mean …?", which nobody answers in an unattended run.
- **After D63**, the first run of each `needs_planning` task took 2.0 s and 1.5 s (one model call); the two repeats took about 0.5 s because the phrase had been learned. A fresh phrase costs the model call each time until it is learned.
- **`switch-notes-then-obsidian`**: Freefall's own gate denied its Spotlight key press on all 3 runs. Reflex failed it before the fix because "apple notes" was not a known name for Notes.
- **Not covered:** the other 13 tasks, voice, anything on a web page, and Freefall with its default decision model. Seven tasks on two apps say little about general ability.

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

- **A read-only check command.** It is given as `--check-cmd "<cmd> {app} {predicate}"`. It must read the app's accessibility tree, evaluate the predicate, and exit with 0 if it holds, 1 if not, 3 if it cannot tell (unknown), and anything else on error. `reflex-bench` deliberately does not read real trees; `reflex-trials check` does: `--check-cmd "reflex-trials check --app {app} --predicate {predicate} --i-understand-this-drives-real-apps"` (built binary; read-only, raised read limits, exit 3 when a partial read cannot tell).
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
   - Setup and cleanup steps are fixed steps run by the runner (menus, shortcuts, pane links, waits), the same for both agents. No step depends on Reflex.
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
- A spend ledger that cannot be read stops the run by itself. A failed setup or cleanup step does not: it is recorded on its task.
- Results are written after every run, so a stopped run keeps what it did.

**Settings.** The defaults are a 60 s timeout per task, a check every 250 ms and a 3 s settle time after the agent's process ends. These are settings, not measurements.

### The 100 exploratory tasks (D64): where does one agent work and the other not?

`crates/reflex-bench/compare/tasks-100.yaml` holds 100 tasks written to find gaps, not to score either agent overall. **Not run yet.**

- **Apps (D64)**: Notes, Obsidian, Calendar, Finder, TextEdit, System Settings, and Safari on public pages only. Finder and TextEdit work only inside the `Reflex Bench` folder on the Desktop. New Calendar events are titled "Bench …" and go on a `Reflex Bench` calendar. System Settings panes are opened and never changed. Nothing is sent or deleted, and nothing that existed before is edited.
- **Area**: each task has one of 20 areas: known_command, vague_wording, screen_reading, state_dependent, spatial_reference, multi_app, self_correction, noisy_speech, other_language (French and mixed), dates_numbers, raw_keys, window_management, scroll_zoom, text_editing, in_app_search, menu_by_name, context_menu, drag, question, long_chain. Each area has at least 4 tasks.
- **Difficulty**: each task also has a difficulty from 1 to 4: one command; two or three steps; several steps in one app; across apps or reading the screen first.
- **Checks**: no check uses a model. A check is a predicate on the app's tree, a file check under the bench folder (read by the runner), or, for questions, a regex on the agent's output (Reflex's `reply:` line). Every check must be false right after setup.
- **Guesses**: none of these checks has been run against a real app. Many tree predicates are guesses about real app trees. They are marked `# guess:` in the file and listed in its header. Expect some `check_true_before` or always-failing tasks on a first run. Fix the predicate, not the agent.
- **Before a run**:
  - make the `Reflex Bench` folder on the Desktop (a real folder, not a link);
  - make the Notes folder;
  - make the Obsidian vault as the folder `Bench vault` inside the bench folder, holding `Bench welcome` and `Bench scratch`;
  - make a `Reflex Bench` calendar and set it as the default for new events;
  - set the system language to English.
  The orchestrator may do all of this itself (D64).
- **Spend**: D64 allows $5 for the 100-task run, both agents together. Give each agent its share with `--budget-usd`.
- **Main output**: the per-area table of `compare report`, sorted by gap: the other agent's success rate minus Reflex's, in points, biggest Freefall lead first.

### After the first real run of the 100 tasks

The first run stopped after 6 tasks on a failed cleanup, and the Notes checks came back "unknown (partial read)". What changed:

- **Failures no longer stop a run.** A failed setup or cleanup is recorded on its task (`setup_failed`, `cleanup_failed`) and in the left-for-human list. After 5 setup failures in a row for one app, the rest of that app's tasks are recorded as `skipped_app_unavailable` without running. Only the budget, Ctrl-C and an unreadable spend ledger stop a run.
- **Unknown is told apart from false.** `reflex-trials check` exits 3 for unknown. It first does a targeted read that stops once the named elements are found. Then it judges one snapshot, and when that is unknown, judges only the front window, so a cut in the menu bar or another window no longer leaves it unknown.
  - Runs whose check was only ever unknown are `check_unknown`.
  - The report shows them, with the other runs that say nothing about the agent, in their own row.
  - The area tables count judged runs only.
  - `--check-timeout-s` (default 30) bounds one check. `--max-nodes` and `--budget-ms` can go in the `--check-cmd` template.
- **`--reflex-args "--no-learn"`** is passed to every `reflex run` the runner starts, so a benchmark teaches nothing to your phrase store.
- **`compare check-tasks --tasks FILE --check-cmd ... --i-am-at-the-keyboard`** runs each task's setup and one check reading, with no agent, and lists checks that are already true, unknown or failing. Run it before spending on agents. `kc-settings-displays` (`window.title == "Displays"`) read as "does not hold" in the first run; it and the other System Settings title checks are marked as guesses to verify.
- **Security.** Commands and options are masked in the manifest and results, and run directories are owner-only. Safari URLs go through a strict parser: https only, an exact host match, no userinfo or port.

### After the first dry pass (`check-tasks`)

The dry pass found setup failures. Each one came from a `reflex run --real "<sentence>"` setup step: a cold System Settings launch, and Notes routines that were not active. A few checks also came back unknown. What changed:

- **Setup no longer uses Reflex.** Every `reflex:` setup and cleanup step is replaced by a fixed step that the runner carries out. The steps are the same for both agents:
  - `menu` clicks a menu item by path through System Events, using a fixed script with the names passed as arguments. It does nothing when the item is absent, or when its `unless_menu` alternative shows that the state is already right.
  - `key` presses a documented shortcut.
  - `open_url` with an `x-apple.systempreferences:` link opens a Settings pane. It is allowed in setup only.
  - `wait_until` waits for a predicate, with a timeout, so a cold launch is waited for.
  - `new_note` makes a "Bench" note in Notes' Reflex Bench folder.
  - Obsidian notes are opened by `obsidian://` link.
  A `reflex` step is now refused on load.
- **Allow-list.** Every menu path, chord and pane must be listed in the task file's `allow:` section. That section may not name delete, send, share, trash, empty or similar words, nor quit or close shortcuts.
- **Unknown checks.**
  - `dn-calendar-march` and `mb-safari-reader` are marked `check: unverifiable`, with a reason, and are not run.
  - `mb-textedit-fonts` and `mb-finder-columns` are rewritten to end states the window title shows.
  - The Notes tasks that read the editor now start with a seeded note.
- **`check-tasks`** ends with a one-line count per outcome, and `--out` writes its table to a file.
- **Still guesses:** the menu item names, the Sound pane id, the Notes `show` command and the Obsidian link have not been checked against the real apps.

### Run directories, audit, triage and replay

- **Run directory**: every `compare run` writes a self-contained run directory. Pass `--run-dir` to put it outside the repository; the default is `target/reflex-bench/compare/runs/<UTC time>-<agent>/`. It holds:
  - `manifest.json`: version and commit, the task file's SHA-256, the exact agent command, models, the Freefall commit, options, machine, load, times, budget and spend;
  - a copy of the task file;
  - `runs.jsonl`: one line per run, written as each run ends, with its timeline and every check reading;
  - `results.json`;
  - `artifacts/<task>-<repeat>/`: stdout and stderr, the check output, and optionally tree snapshots (`--snapshot-cmd "<cmd> {app}"`), Reflex's request-log lines (`--reflex-log-dir`) and Freefall's changed log files (`--external-log-glob`). Each artifact is capped, with API keys and bearer tokens masked. There are no screenshots.
- **Choosing tasks**: `--only id,id`, `--difficulty N` and `--resume` (continue a stopped run directory) choose what runs.
- **Example run**:
  ```
  target/release/reflex-bench compare run --agent external --label "freefall <commit> <model>" \
    --tasks crates/reflex-bench/compare/tasks-100.yaml --run-dir <outside the repo>/ff-1 \
    --external-cmd "<freefall command> {request}" --external-commit <commit> --models "<model>" \
    --external-log-glob "<freefall log dir>/*.log" --snapshot-cmd "<tree dump command> {app}" \
    --check-cmd "<check command> {app} {predicate}" --reflex-bin target/release/reflex \
    --cost-unknown --budget-usd <share of $5> --require-idle --i-am-at-the-keyboard
  ```
- **After a run**:
  - `compare audit <run-dir>` exits 1 if the directory does not prove what it claims: the manifest or artifacts are missing, the task file hash does not match, an agent started before its setup ended, a success has no reading that was false before and true after, or spend is over budget.
  - `compare report <reflex-dir> <freefall-dir>` gives the comparison, with the per-area gap table.
  - `compare triage <reflex-dir> <freefall-dir>` lists failures by kind and area, and the tasks one agent passed and the other failed, with artifact paths.
  - `compare rerun <run-dir> --failed --i-am-at-the-keyboard` runs only the failures again into a new directory linked to its parent.
  - `compare diff <a> <b>` shows what was fixed or regressed.
  - `compare export-cases <run-dir> --out <dir>` writes one JSON case per run, for a future offline replayer. What the replayer would still need is listed in `crates/reflex-bench/README.md`.
- **Privacy**: these commands write nothing into the repository unless you point `--run-dir`, `--out` or `export-cases` there. Reports show paths shortened, never absolute.
