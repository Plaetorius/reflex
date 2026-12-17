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

`reflex-bench compare` runs the same typed requests through Reflex and through another agent (Freefall) on the real apps, and times each one until a check on the app's accessibility tree passes. It is built and tested against a fake host only. **It was first run on 2026-12-16 on 7 of the 20 tasks, then three times on 73 of the 100 exploratory tasks (the third and fourth runs interleaved, from one baseline); see the results just below.** Nothing here starts without the human: `compare run` refuses to start without `--i-am-at-the-keyboard`. The 100-task exploratory file and the run directory tools are described at the end of this section.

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

### Second run, 2026-12-16: 73 exploratory tasks

Measured with `reflex-bench compare run` on one Apple silicon laptop (macOS 27.2, release builds), one repeat of 73 of the 100 tasks in `tasks-100.yaml`, timeout 90 s, check every 250 ms. Both run directories pass `compare audit`. The 1-minute load stayed under the runner's idle limit of 5 (at most 4.33 for Reflex, 4.14 for Freefall).

**Read this first:**
- **73 of the 100 ran.** Held back: 16 Obsidian tasks, 4 Calendar event tasks, the 2 `check: unverifiable` tasks, and 5 tasks whose checks were not sound.
- **One repeat.** Every per-task figure is one run.
- **Reflex**: commit `4577342`, with step planning on for six apps and learning off (`--no-learn`).
- **Freefall**: commit `4ddb9ab`, run from its command line with `anthropic:claude-haiku-5-5` and its **local** decision model, not its default cloud one. 25 of its 44 failed runs end with its own gate denying a `type` or `press` action. **Its score here probably understates Freefall as shipped.**
  - In all 66 runs where it started, its first prompt also listed tasks queued from earlier sessions.
- **Freefall's cost** in the estimate rows is a hand-given $0.03 per task that started, not a measurement. The "from its logs" rows are measured but are a lower bound (see below). **These figures do not show which agent is cheaper.**
- **Small samples.** Most areas have 2 to 4 judged tasks, so a per-area percentage moves by one or two tasks either way. A median marked * has fewer than 5 samples, a p90 fewer than 10.
- **Some checks and setups were wrong** (listed below the tables). They have since been fixed in `tasks-100.yaml`, so these figures belong to the task file copy kept in each run directory, not to the current file.

| | Reflex | Freefall |
|---|---:|---:|
| success | 29 of 73 (39.7%) | 29 of 73 (39.7%) |
| success, judged runs only | 29 of 70 (41.4%) | 29 of 66 (43.9%) |
| not judged (say nothing about the agent) | check_true_before 2, check_unknown 1 | check_true_before 1, check_error 3, check_unknown 3 |
| median seconds (successful runs) | 4.441 | 2.539 |
| p90 seconds (successful runs) | 9.750 | 11.721 |
| agent cost, total (estimate) | $0.1015 (spend ledger) | $1.9800 ($0.03 per task, given by hand) |
| agent cost per run (estimate) | $0.0014 | $0.0271 |
| tokens | from its spend ledger, over the agent's run windows: 159 calls; input 211493 uncached, 337932 cache write, 353772 cache read; output 69053 | from its logs: 451063 in, 26121 out; 114 finished turns in 66 of 73 runs; not counted: 19 unfinished turns, the output of 4 turns |
| agent cost, total, from its logs (lower bound; listed prices) | - | $0.0582 |
| agent cost per run, from its logs (lower bound) | - | $0.0008 |
| failures | check_true_before 2, agent_error 41, check_unknown 1 | check_true_before 1, check_error 3, agent_error 30, agent_exited 7, check_unknown 3 |

**Where the cost and token figures come from.**
- **Freefall, from its logs.** The `input_tokens` and `output_tokens` of every `turn_done` line in its own session logs (kept in the run directory), priced at the listed `claude-haiku-5-5` card in `crates/reflex-plan/src/anthropic/mod.rs` ($0.10 per million input tokens, $0.50 per million output). `compare report` adds these rows by itself when given run directories.
- **Reflex, from its spend ledger.** Token counts and cost come from the ledger lines that fall inside each run's agent window. The ledger's total matches the $0.1015 above. Runs recorded by this runner did not keep token counts, so these were summed from the ledger afterwards; newer runs record them.
- **Why Freefall's figure is a lower bound.**
  - Turns cut off before `turn_done` (19, most often because the check held and the runner stopped Freefall) are not counted, nor is the output of 4 turns whose count was missing.
  - Its logs carry no cache counts. If its provider read part of the prompt from a cache, those tokens may be missing from the logged input.
- **Screenshots.** All 114 finished Freefall turns sent a screenshot. Their logged input runs from 3121 to 5207 tokens (median 3996.5), and after taking off a rough estimate of the text (characters / 4) at least 2960 tokens are left in every turn. That is consistent with the image being counted in the logged input, but it is not proven: no logged turn went without an image.
- **Why the two costs cannot be compared.** Freefall did less model work than a full attempt would take:
  - 25 of its failed runs ended when its own gate denied an action;
  - 7 runs have no finished turn in its logs.

  Reflex's figure covers every model call it made, including step planning. Neither side's total says what a finished task costs.

**By area, sorted by gap** (Freefall minus Reflex, in points; judged runs only):

| area | Reflex | Freefall | gap (points) | median s Reflex | median s Freefall |
|---|---:|---:|---:|---:|---:|
| spatial_reference | 0 of 4 (0.0%) | 4 of 4 (100.0%) | +100.0 | - | 2.587* |
| context_menu | 0 of 3 (0.0%) | 1 of 2 (50.0%) | +50.0 | - | 5.821* |
| menu_by_name | 2 of 3 (66.7%) | 2 of 2 (100.0%) | +33.3 | 4.049* | 2.692* |
| multi_app | 0 of 3 (0.0%) | 1 of 3 (33.3%) | +33.3 | - | 11.721* |
| drag | 0 of 3 (0.0%) | 1 of 3 (33.3%) | +33.3 | - | 2.284* |
| scroll_zoom | 1 of 4 (25.0%) | 2 of 4 (50.0%) | +25.0 | 4.478* | 1.941* |
| window_management | 0 of 5 (0.0%) | 1 of 5 (20.0%) | +20.0 | - | 1.994* |
| state_dependent | 1 of 3 (33.3%) | 1 of 2 (50.0%) | +16.7 | 6.475* | 1.886* |
| other_language | 2 of 3 (66.7%) | 3 of 4 (75.0%) | +8.3 | 2.936* | 6.713* |
| vague_wording | 1 of 2 (50.0%) | 1 of 2 (50.0%) | +0.0 | 3.550* | 1.861* |
| screen_reading | 1 of 4 (25.0%) | 1 of 4 (25.0%) | +0.0 | 10.408* | 2.600* |
| dates_numbers | 0 of 1 (0.0%) | 0 of 1 (0.0%) | +0.0 | - | - |
| raw_keys | 3 of 4 (75.0%) | 3 of 4 (75.0%) | +0.0 | 4.441* | 2.265* |
| long_chain | 0 of 3 (0.0%) | 0 of 3 (0.0%) | +0.0 | - | - |
| question | 6 of 6 (100.0%) | 5 of 6 (83.3%) | -16.7 | 3.312 | 2.281 |
| self_correction | 1 of 3 (33.3%) | 0 of 3 (0.0%) | -33.3 | 3.329* | - |
| known_command | 4 of 4 (100.0%) | 2 of 3 (66.7%) | -33.3 | 1.276* | 1.241* |
| noisy_speech | 2 of 4 (50.0%) | 0 of 4 (0.0%) | -50.0 | 1.525* | - |
| text_editing | 2 of 4 (50.0%) | 0 of 3 (0.0%) | -50.0 | 7.892* | - |
| in_app_search | 3 of 4 (75.0%) | 1 of 4 (25.0%) | -50.0 | 7.410* | 1.945* |

**By difficulty** (all runs):

| difficulty | Reflex | Freefall |
|---|---:|---:|
| 1 | 9 of 13 (69.2%), median 2.936 s | 7 of 13 (53.8%), median 1.994 s |
| 2 | 10 of 19 (52.6%), median 4.478 s | 6 of 19 (31.6%), median 1.945 s |
| 3 | 4 of 22 (18.2%), median 4.049* s | 6 of 22 (27.3%), median 2.284 s |
| 4 | 6 of 19 (31.6%), median 3.812 s | 10 of 19 (52.6%), median 2.587 s |

**By category** (all runs):

| category | Reflex | Freefall |
|---|---:|---:|
| no_model | 7 of 11 (63.6%), median 2.936 s | 4 of 11 (36.4%), median 1.633* s |
| needs_planning | 22 of 54 (40.7%), median 4.441 s | 24 of 54 (44.4%), median 2.284 s |
| multi_step | 0 of 8 (0.0%), median - s | 1 of 8 (12.5%), median 11.721* s |

Seconds run from the agent's process start to the check first answering "holds". They include each agent's own start-up and the check command's run time, the same for both agents.

**Checks and setups found wrong after the run** (evidence from the two run directories; fixed in `tasks-100.yaml`):
- **`sd-notes-toggle`, `sp-notes-top-left`, `rk-notes-sidebar-keys`.**
  - Fault: the setup step "View > Show Folders" did nothing, because Notes names the item "Show Sidebar". The check `!exists(role=Outline)` was unknown or already true before the request.
  - Evidence: Reflex hid the list by pressing "Hide Sidebar" and read "Show Sidebar" afterwards, yet the check never held.
  - Fix: the setup uses Show/Hide Sidebar and waits until the `Folders` outline shows. The check is now `!exists(role=Outline, title="Folders")`.
- **`ol-calendar-fr`** was already true before Reflex's run, because the Month view had not taken. Fix: each Calendar view setup now waits until that view's button is selected.
- **`te-textedit-word`, `mb-textedit-fonts`, `cm-textedit-spelling`** were `check_error` for Freefall: TextEdit did not answer the check (error -25204).
  - In **`q-textedit-word`**, Freefall answered from another window that was in front.
  - Fix: every TextEdit and Finder setup now waits until that app is in front showing the task's window. A check that fails before the request is read again, like an unknown one.
- **`wm-textedit-minimise`** checked `window.minimized`. After a minimise, the front window is another TextEdit window left from an earlier task.
  - Evidence: Freefall pressed cmd+m and reported it done; the same check passed for System Settings.
  - Fix: the check is now the bench window existing while not in front. This is still a guess.
- **`wm-finder-close-one`**: the absence half of the check came back unknown. Fix: the check is now only the window left in front.
- **`te-textedit-bold`** looked for the text `\b Bench`. TextEdit's RTF does not write it that way. Freefall reported bolding and saving. Fix: the check now looks for `\b0`, which is still a guess.
- **Not changed, judged unclear:**
  - `wm-notes-full`: Freefall pressed the full-screen shortcut twice, which may have toggled it back.
  - `sz-calendar-out`: Freefall zoomed the time scale; the check wants the Year view.
  - `kc-finder-open-bench`: Freefall's check was unknown, probably because other "Reflex Bench" Finder windows were left open.
- **Windows pile up.** Cleanup steps that only list a window for the human leave it open, so later tasks start among windows from earlier ones.

### Third run, 2026-12-17: 73 tasks, interleaved from one baseline

Measured with `reflex-bench compare run --agents reflex,external` on one Apple silicon laptop (macOS 27.2, release builds). It ran the same 73 tasks as the second run, one repeat each, with timeout 90 s and a check every 250 ms. The two agents took turns task by task, and who went first alternated. Before every task run, each agent's run started from the same baseline:
- the bench's TextEdit documents were closed unsaved;
- Safari and System Settings were quit;
- Finder windows were closed and the bench folder emptied;
- Finder was put in front.

Freefall's task queue was also emptied before each of its runs (`--external-reset-cmd`). Reflex's model output was kept per run (`--keep-model-output`). Both run directories pass `compare audit`. Every task both agents ran shares one start fingerprint: this is the audit as fixed after the run (see below).

**Read this first:**
- **One repeat.** Every per-task figure is one run. Most areas have 2 to 5 judged tasks, so a per-area percentage moves by 20 to 50 points with one task.
- **Times are not quotable.** The 1-minute load was 13.81 at the start and 2.45 at the end, above the runner's idle limit of 5. Times are left out of the tables below.
- **Reflex**: commit `64e94b5`, step planning on for six apps, learning off (`--no-learn`).
- **Freefall**: commit `4ddb9ab`, from its command line with `anthropic:claude-haiku-5-5` and its **local** decision model, not its default cloud one. 25 of its 35 runs that ended without the check holding (`agent_error`, `agent_exited`) end with its own gate denying a `type` or `press` action (breakdown below). **Its score here probably understates Freefall as shipped.**
- **Cost figures are as the report labels them.**
  - Reflex's comes from its spend ledger.
  - Freefall's "estimate" row is a hand-given $0.005 per task that started, not a measurement.
  - Freefall's "from its logs" row is a lower bound (same reasons as in the second run).
  - **These figures do not show which agent is cheaper.**
- **Not judged: 5 Reflex runs and 7 Freefall runs** (the reasons are below the tables).
- **The task file changed between the second and third run:** checks and setups were fixed, Calendar menu names corrected. A task that changed between the runs mixes a change of check with a change of agent.

| | Reflex | Freefall |
|---|---:|---:|
| success | 33 of 73 (45.2%) | 31 of 73 (42.5%) |
| success, judged runs only | 33 of 68 (48.5%) | 31 of 66 (47.0%) |
| not judged (say nothing about the agent) | setup_failed 4, check_true_before 1 | setup_failed 7 |
| failures | setup_failed 4, check_true_before 1, agent_error 33, agent_exited 2 | setup_failed 7, agent_error 29, agent_exited 6 |
| agent cost, total (estimate) | $0.1073 (spend ledger) | $0.3300 ($0.005 per task that started, given by hand) |
| tokens | from its spend ledger: 161 calls; input 195870 uncached, 368905 cache write, 472219 cache read; output 73766 | from its logs: 411180 in, 27100 out; 133 finished turns in 66 of 73 runs; not counted: 16 unfinished turns, the output of 7 turns |
| agent cost, total, from its logs (lower bound; listed prices) | - | $0.0547 |

**By area, sorted by gap** (Freefall minus Reflex, in points; judged runs only):

| area | Reflex | Freefall | gap (points) |
|---|---:|---:|---:|
| drag | 0 of 3 (0.0%) | 2 of 3 (66.7%) | +66.7 |
| context_menu | 0 of 2 (0.0%) | 1 of 2 (50.0%) | +50.0 |
| spatial_reference | 2 of 5 (40.0%) | 4 of 5 (80.0%) | +40.0 |
| screen_reading | 0 of 4 (0.0%) | 1 of 4 (25.0%) | +25.0 |
| vague_wording | 1 of 2 (50.0%) | 1 of 2 (50.0%) | +0.0 |
| state_dependent | 1 of 3 (33.3%) | 1 of 3 (33.3%) | +0.0 |
| multi_app | 1 of 3 (33.3%) | 1 of 3 (33.3%) | +0.0 |
| self_correction | 1 of 3 (33.3%) | 1 of 3 (33.3%) | +0.0 |
| other_language | 3 of 4 (75.0%) | 3 of 4 (75.0%) | +0.0 |
| dates_numbers | 0 of 1 (0.0%) | 0 of 1 (0.0%) | +0.0 |
| raw_keys | 2 of 4 (50.0%) | 2 of 4 (50.0%) | +0.0 |
| scroll_zoom | 0 of 4 (0.0%) | 0 of 3 (0.0%) | +0.0 |
| text_editing | 1 of 3 (33.3%) | 1 of 3 (33.3%) | +0.0 |
| question | 5 of 5 (100.0%) | 4 of 4 (100.0%) | +0.0 |
| long_chain | 0 of 3 (0.0%) | 0 of 3 (0.0%) | +0.0 |
| window_management | 4 of 5 (80.0%) | 3 of 5 (60.0%) | -20.0 |
| known_command | 3 of 4 (75.0%) | 2 of 4 (50.0%) | -25.0 |
| in_app_search | 3 of 4 (75.0%) | 2 of 4 (50.0%) | -25.0 |
| menu_by_name | 2 of 2 (100.0%) | 1 of 2 (50.0%) | -50.0 |
| noisy_speech | 4 of 4 (100.0%) | 1 of 4 (25.0%) | -75.0 |

**By difficulty** (all runs):

| difficulty | Reflex | Freefall |
|---|---:|---:|
| 1 | 10 of 13 (76.9%) | 8 of 13 (61.5%) |
| 2 | 12 of 19 (63.2%) | 7 of 19 (36.8%) |
| 3 | 6 of 22 (27.3%) | 8 of 22 (36.4%) |
| 4 | 5 of 19 (26.3%) | 8 of 19 (42.1%) |

**By category** (all runs):

| category | Reflex | Freefall |
|---|---:|---:|
| no_model | 9 of 11 (81.8%) | 5 of 11 (45.5%) |
| needs_planning | 23 of 54 (42.6%) | 24 of 54 (44.4%) |
| multi_step | 1 of 8 (12.5%) | 2 of 8 (25.0%) |

**How Freefall's 35 failed runs ended** (its own result line in each run's output):

| how it ended | runs |
|---|---:|
| its gate denied `type` (not confirmed) | 17 |
| its gate denied `press` (not confirmed) | 8 |
| said done, the check did not hold | 3 |
| the planner returned no text | 2 |
| a network error (TLS) | 2 |
| the turn limit | 2 |
| asked the human a question | 1 |

Each gate denial waited on a confirmation prompt that nobody answers in an unattended run. The reasons given were "the focused element is unknown" (16) and "multiline text presses Return" (9). Two more runs passed after a denial (`wm-finder-close-one`, `is-safari-find`).

**Reflex, against the second run** (`compare diff`): 12 tasks fixed, 8 regressed.
- **Fixed:**
  - `is-notes-pantry`, `ma-notes-then-safari`, `mb-finder-columns`, `ns-notes-new`;
  - `ns-notes-search`, `ol-calendar-fr`, `sp-calendar-leftmost`, `sp-settings-under-wifi`;
  - `wm-finder-close-one`, `wm-safari-new-window`, `wm-settings-minimise`, `wm-textedit-minimise`.
  - The checks or setups of `ol-calendar-fr`, `wm-finder-close-one` and `wm-textedit-minimise` changed between the runs.
- **Regressed:**
  - 3 tasks never reached Reflex, because their setup failed: `te-textedit-word`, `mb-textedit-fonts`, `q-textedit-word`.
  - `rk-notes-cmd-comma` was already true before the request.
  - That leaves 4 that are Reflex's own: `is-settings-search`, `kc-finder-open-bench`, `sr-notes-below`, `sz-calendar-in`.

**Found in the run records, and fixed in the runner after the run** (not checked on the real Mac yet):
- **TextEdit stopped answering**, both sides:
  - Affected runs: 4 TextEdit tasks on both sides (`te-textedit-word`, `mb-textedit-fonts`, `cm-textedit-spelling`, `q-textedit-word`).
  - What happened: the baseline held each time. Then the setup's wait for the document window timed out after 15 s, with "TextEdit did not answer (error -25204)".
  - When it started: every TextEdit task after `te-textedit-bold`. In that task Freefall pressed cmd+b and cmd+s in an RTF document, and the cleanup then removed the file. Whether that caused it is not known.
  - In the second run, the first three of these tasks failed with the same error, in the check instead of the setup.
  - Fix: the baseline now waits until the bench's TextEdit documents are closed. Before it holds, it checks that TextEdit answers an accessibility read. When TextEdit keeps a bench document or a dialog open, or does not answer, it is stopped, but only if nothing but bench documents was open (the existing rule). Otherwise the baseline fails and says why.
- **Safari did not quit within 10 s**:
  - Affected runs: 3 Freefall runs (`rk-safari-cmd-f`, `sz-safari-see-also`, `q-calendar-view`), each right after a Safari task.
  - Fix: while the baseline does not hold, the step that addresses what is left (here the quit) is sent again every 2 s, within the same 10 s limit.
- **A settings window left open**:
  - `rk-notes-cmd-comma` was already true before Reflex's run, because Notes' Settings window was in front. Notes showed 2 windows in every recorded fingerprint, from the first task on, so the window count did not change and the fingerprint comparison did not catch it.
  - Fix: the baseline now closes the settings windows of Notes, Calendar and TextEdit (named Settings or Preferences, or dialogs) through their close buttons, without quitting the apps. The fingerprint counts these windows, and two starts that differ in them now differ in the audit.
- **"A fingerprint on one side only"** (`rk-safari-cmd-f`, `sz-safari-see-also`, `q-calendar-view`): these were the Safari baseline failures above. A run whose baseline or setup fails now records the fingerprint of what it left, and the audit compares only runs that reached their request on both sides.
- **The report named both sides with `--label`.** With `--agents`, the label now names the external side only. These run directories still carry the label on both sides, so the tables above were renamed by hand.

### Fourth run, 2026-12-17: 73 tasks, interleaved, load under the limit

Same set-up as the third run: the same 73 tasks, one repeat, interleaved from one baseline, Freefall's queue emptied before each of its runs, Reflex's model output kept. Reflex was at commit `bd311b1`; Freefall at `4ddb9ab` with its local decision model, as before. Both run directories pass `compare audit`. One start differed (`wm-notes-full`, below).

**What changed in Reflex between the third and fourth run:**
- the planner's thinking was turned off;
- the pick runs beside the first planner turn, not before it;
- the model connection is kept warm;
- trees are reused within a plan;
- the baseline closes settings windows and waits for TextEdit.

**Read this first:**
- **One repeat.** The same Freefall commit gave 11 tasks fixed and 6 regressed from the third run to this one (`compare diff`), with no change on its side. That is the run-to-run noise of one attempt per task. A swing of a few tasks either way says nothing; `compare flaky` (below) shows which tasks flip.
- **Times are quotable this time.** The 1-minute load was 1.88 at the start and 4.47 at most, under the runner's idle limit of 5.
- **Medians over all passed runs compare different sets of tasks.** Each agent's median covers the tasks it passed. The row "tasks both passed" is the like-for-like figure.
- **Not judged: 7 Reflex runs and 6 Freefall runs** (the reasons are below the tables).
- **Freefall**: 20 of its 31 runs that ended without the check holding end with its own gate denying an action nobody confirmed. **Its score here probably understates Freefall as shipped.**
- **Cost figures are as the report labels them.**
  - Reflex's comes from its spend ledger.
  - Freefall's "estimate" is a hand-given $0.005 per task that started.
  - Freefall's "from its logs" figure is a lower bound.
  - **These figures do not show which agent is cheaper.**

| | Reflex | Freefall |
|---|---:|---:|
| success | 30 of 73 (41.1%) | 36 of 73 (49.3%) |
| success, judged runs only | 30 of 66 (45.5%) | 36 of 67 (53.7%) |
| not judged (say nothing about the agent) | setup_failed 4, check_true_before 1, check_unknown 2 | setup_failed 4, check_unknown 2 |
| median seconds, successful runs | 2.070 | 1.853 |
| p90 seconds, successful runs | 7.304 | 6.360 |
| median seconds, the 19 tasks both passed | 1.798 | 1.665 |
| failures | setup_failed 4, check_true_before 1, agent_error 36, check_unknown 2 | setup_failed 4, agent_error 25, agent_exited 6, check_unknown 2 |
| agent cost, total (estimate) | $0.1242 (spend ledger) | $0.3350 ($0.005 per task that started, given by hand) |
| tokens | from its spend ledger: 207 calls; input 197008 uncached, 406614 cache write, 867821 cache read; output 89935 | from its logs: 380622 in, 21268 out; 124 finished turns in 67 of 73 runs; not counted: 20 unfinished turns, the output of 5 turns |
| agent cost, total, from its logs (lower bound; listed prices) | - | $0.0487 |

Seconds run from the agent's process start to the check first answering "holds". They include each agent's own start-up and the check command's run time, the same for both agents.

**Reflex's own timings by phase** (median ms over the 21 passed runs that ran a plan, from the `timing ms` and `plan ms` lines `reflex run` prints; in brackets, the runs where that phase happened):

| phase | median ms |
|---|---:|
| match (tier 1 lookup) | 2 (21) |
| pick (model choice of a routine) | 1021 (21) |
| tree read | 188 (21) |
| first byte of the plan | 1146 (21) |
| first action delivered | 1348 (15) |
| goal held | 2010 (9) |
| plan connect | 16 (21) |
| turn 1: first output | 558 (21) |
| turn 1: first line | 837 (19) |
| turn 1: total | 1271 (21) |
| all turns: total | 1807 (21) |

The median plan took one turn. A round-trip time was not recorded.

**By area, sorted by gap** (Freefall minus Reflex, in points; judged runs only; medians in seconds over that area's passed runs, * = fewer than 5):

| area | Reflex | Freefall | gap (points) | median s Reflex | median s Freefall |
|---|---:|---:|---:|---:|---:|
| text_editing | 1 of 3 (33.3%) | 3 of 3 (100.0%) | +66.7 | 4.828* | 2.289* |
| menu_by_name | 1 of 3 (33.3%) | 3 of 3 (100.0%) | +66.7 | 2.815* | 1.855* |
| context_menu | 0 of 3 (0.0%) | 2 of 3 (66.7%) | +66.7 | - | 3.435* |
| vague_wording | 0 of 2 (0.0%) | 1 of 2 (50.0%) | +50.0 | - | 1.752* |
| spatial_reference | 1 of 5 (20.0%) | 3 of 5 (60.0%) | +40.0 | 1.798* | 1.556* |
| drag | 0 of 3 (0.0%) | 1 of 3 (33.3%) | +33.3 | - | 1.777* |
| scroll_zoom | 1 of 4 (25.0%) | 2 of 4 (50.0%) | +25.0 | 1.765* | 1.665* |
| raw_keys | 2 of 5 (40.0%) | 3 of 5 (60.0%) | +20.0 | 4.622* | 1.568* |
| known_command | 2 of 4 (50.0%) | 2 of 4 (50.0%) | +0.0 | 0.455* | 1.473* |
| screen_reading | 1 of 3 (33.3%) | 1 of 3 (33.3%) | +0.0 | 7.373* | 1.890* |
| state_dependent | 1 of 3 (33.3%) | 1 of 3 (33.3%) | +0.0 | 1.685* | 1.909* |
| other_language | 2 of 3 (66.7%) | 2 of 3 (66.7%) | +0.0 | 2.173* | 1.909* |
| dates_numbers | 0 of 1 (0.0%) | 0 of 1 (0.0%) | +0.0 | - | - |
| question | 6 of 6 (100.0%) | 6 of 6 (100.0%) | +0.0 | 1.527 | 1.528 |
| long_chain | 0 of 2 (0.0%) | 0 of 2 (0.0%) | +0.0 | - | - |
| window_management | 4 of 4 (100.0%) | 4 of 5 (80.0%) | -20.0 | 1.204* | 1.779* |
| in_app_search | 3 of 4 (75.0%) | 2 of 4 (50.0%) | -25.0 | 2.073* | 1.949* |
| multi_app | 1 of 3 (33.3%) | 0 of 3 (0.0%) | -33.3 | 34.805* | - |
| self_correction | 1 of 2 (50.0%) | 0 of 2 (0.0%) | -50.0 | 1.819* | - |
| noisy_speech | 3 of 3 (100.0%) | 0 of 3 (0.0%) | -100.0 | 2.871* | - |

**By difficulty** (all runs):

| difficulty | Reflex | Freefall |
|---|---:|---:|
| 1 | 7 of 13 (53.8%), median 1.472 s | 6 of 13 (46.2%), median 1.587 s |
| 2 | 11 of 19 (57.9%), median 2.871 s | 10 of 19 (52.6%), median 1.855 s |
| 3 | 5 of 22 (22.7%), median 2.815 s | 10 of 22 (45.5%), median 1.853 s |
| 4 | 7 of 19 (36.8%), median 1.775 s | 10 of 19 (52.6%), median 1.752 s |

**By category** (all runs):

| category | Reflex | Freefall |
|---|---:|---:|
| no_model | 6 of 11 (54.5%), median 1.472 s | 3 of 11 (27.3%), median 1.587* s |
| needs_planning | 23 of 54 (42.6%), median 2.070 s | 33 of 54 (61.1%), median 1.855 s |
| multi_step | 1 of 8 (12.5%), median 34.805* s | 0 of 8 (0.0%), median - s |

**Reflex, against the third run** (`compare diff`): 6 tasks fixed, 9 regressed.
- **Fixed:** `is-settings-search`, `mb-textedit-fonts`, `q-textedit-word`, `sr-textedit-code`, `sz-calendar-in`, `te-textedit-bold`. Two of them never reached Reflex in the third run because their setup failed.
- **Regressed:**
  - 2 never reached Reflex this time, because their setup failed: `ns-notes-new`, `ol-notes-fr`.
  - That leaves 7 that are Reflex's own: `is-notes-pantry`, `kc-settings-displays`, `mb-calendar-year`, `mb-finder-columns`, `sp-settings-under-wifi`, `te-textedit-todo`, `vw-safari-eiffel`.

**Reading.**
- **Faster.** The median over the tasks Reflex passed in both runs fell from 4.508 s to 1.798 s (24 tasks). The third run's load was high, so part of that drop may be load.
- **Not more accurate.**
  - 30 passes against 33, inside the noise above.
  - Runs that ended with "plan output is not valid" rose from 3 to 12.
  - Runs that ended with "the goal did not hold when the plan ended" rose from 4 to 6.
- Against Freefall in this run, Reflex is about 0.13 s slower on the 19 tasks both passed and passes 6 fewer tasks.

**How Freefall's 31 failed runs ended:**

| how it ended | runs |
|---|---:|
| its gate denied an action (not confirmed) | 20 |
| said done, the check did not hold | 4 |
| the planner returned no text | 2 |
| a network error (TLS) | 2 |
| asked the human a question | 2 |
| unverified after the turn limit | 1 |

**Not judged, from the run records, and what was changed in the runner** (none of it checked on the real Mac yet):
- **`wm-notes-full`, Reflex: check_true_before.** Freefall ran first and left Notes in full screen. The baseline did not leave full screen, so the check held before Reflex's request.
  - Fix: the baseline now takes bench apps' full-screen windows out of full screen, and the fingerprint counts them.
- **The audit's one start that differed (`wm-notes-full`)**: Reflex's start showed Calendar and Obsidian with no window, Freefall's showed one each. This is the same full-screen window: it has its own Space, and other apps' windows were not counted from there. Most fingerprints after it show Calendar and Obsidian with no window.
  - Decision: the baseline makes the state equal, and the fingerprint keeps every bench app, because this difference was real.
  - The baseline now also hides Notes, Calendar and Obsidian (never quits them), so the apps a task does not open start hidden on both sides. The fingerprint records which apps are hidden.
- **`ns-notes-new`, `ol-notes-fr`, `te-notes-second-line`, `lc-safari-notes`: setup_failed on both sides.** All four make a note with the `new_note` step. That step worked in every task run before `ns-notes-search` and failed in every one after it. The run records hold no error text for a failed setup step.
  - The failures began right after `ns-notes-search`, where Reflex left text in Notes' search field. A search left behind may hide the new note from the step's "show". This is a likely cause, not a proven one.
  - Fixes:
    - the baseline now empties Notes' search field, and the fingerprint records whether it holds text (never the text);
    - a failed setup step now records the step and its error (for osascript, its own message) as `setup_error`.
- **`sr-safari-title-note`, `sc-notes-text`: check_unknown on both sides.** Both make a note, then read the note's text area before the request. Both reads came back "unknown (partial read)": the walk of Notes' tree was cut before the text area. The records do not say why this differs from the third run, where both were judged. Not fixed.

**Pass and fail across runs** (`compare flaky` over the second, third and fourth runs; one attempt each):
- Reflex: 23 tasks both passed and failed, 20 passed whenever judged, 30 failed whenever judged.
- Freefall: 15 tasks both passed and failed, 27 passed whenever judged, 31 failed whenever judged.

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

`crates/reflex-bench/compare/tasks-100.yaml` holds 100 tasks written to find gaps, not to score either agent overall. 73 of them ran once on 2026-12-16; see "Second run" above.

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

### The same starting ground for both agents

In the first two runs, all of Reflex's tasks ran, then all of Freefall's. Each task ran only its own setup, so leftovers from earlier tasks differed between the two agents: open documents, tabs, Finder windows, files in the bench folder, and the app in front.

**The baseline.** Before every task run, whichever agent, the runner now applies a fixed baseline, then the task's own setup:
- close the bench's TextEdit documents without saving;
- quit Safari and System Settings;
- close the Finder windows;
- empty the bench folder except `Bench vault`;
- bring Finder to the front;
- wait until a fingerprint shows that state.

**What is never touched.** Notes, Calendar and Obsidian are never quit. A TextEdit document that is not the bench's is left open and reported.

**Fingerprints.** Each run records a fingerprint after setup: the front app, the window count of each bench app, and the bench folder's entries. `compare audit A B` lists the task runs whose fingerprints differ between the two agents.

**Interleaving.** `compare run --agents reflex,external` runs the two agents task by task, alternating which one goes first. The budget is shared, and the run writes two run directories.

**No hangs.** Every AppleScript call has a hard time limit, and closing a document never saves, so no save sheet can appear.

**Tidying.** `compare tidy` applies the baseline once and hides Notes and Calendar. `compare run` and `check-tasks` do the same when they end.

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
