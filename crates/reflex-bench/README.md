# reflex-bench

Benchmarks for Reflex, run on the **headless fixture model** (`fixture-app`,
in memory). No real app, no real input, no network. The fixture's "app
response" is its configured delay, not a real app's response time; every
number below is about that model.

## State when paused (MVP first, D30)

The suite was deferred when the scope changed to "MVP first". This section
says where it stopped.

**What the MVP should reuse:** `JsonlRecorder` and the reader, in
`src/log.rs`. `JsonlRecorder` implements `reflex_types::Recorder`. It writes
one JSON object per line, with a `kind` discriminator: `action` (an
`ActionRecord`), `request` (a `RequestRecord`, from
`Recorder::record_request`) or `run`. It creates the parent directory,
appends, flushes after each record, and is safe to share across threads
through one `Arc`. `read_logs` / `read_lines` skip corrupt lines and count
them without printing their content. Logs written before `request` lines
existed, or without `ActionRecord.skipped`, still read. Tests:
`tests/log_and_metrics.rs` (round trip, concurrency, corrupt lines) and
`tests/amendment2.rs` (request records, old logs). Printed paths go through
`log::shown_path`, which never shows an absolute path or the user's name.

| Part | State |
|---|---|
| Recorder and reader (action and request records) | done, tested |
| `summarize`: time-to-done per task, route, app and tier, then the clocks per path; tier 3 split | done |
| Task suite: 51 fixture tasks, 17 of them compound (H12), each with a goal | done; every task reaches its goal on t1, t3/text and t3/realtime |
| Confirmation metrics | done |
| Route learning check (`routes`) | done: the faster route goes first after 3 successes |
| Reaction benchmark | done (time-to-done column included) |
| H10 failure injection | done for dropped and late (`late:MS`) input |
| H13 on the fixture (`h13`) | runs end to end on a **simulated** cost model with a policy-driven decision source. **Unfinished:** the real matcher (`reflex-match`) is not plugged in behind `DecisionSource`, and PREPARE is simulated by `CostSink`, not by the executor's `Executor::prepare` and `AppControl` |
| Real-app target | not built; it plugs in behind `target::Target` |

**What to do first on resume:**

1. Plug `reflex_match::Matcher` into `h13::DecisionSource`. This needs fixture
   routines with triggers for the H13 utterances.
2. Drive PREPARE through `Executor::prepare` with an `AppControl` for the
   fixture, in place of `CostSink::prepare`.
3. Re-check D17 under late delivery (see "Open finding").

## The results command

`reflex-bench results` is the one command that produces the numbers for
the docs. It runs everything that can run offline, without a real app and
without the user's voice, and writes `results.json` (for `compare`),
`results.md` (for the docs) and the raw logs `suite.jsonl`, `inject.jsonl`
and `inject-late.jsonl` into one directory, with the commit (read from the
`.git` files; uncommitted changes are not checked, since this crate starts
no process), the machine (OS, version, architecture, threads, build
profile, an optional `--machine` label; never a host name or path), the
load average at the start and the end, and the settings.

```
reflex-bench results [--out DIR] [--runs N] [--delay-ms MS] [--failures N] [--late-ms MS]
                     [--tasks FILE] [--utterances FILE] [--machine LABEL] [--require-idle] [--json]
reflex-bench compare A.json B.json [--json]
reflex-bench voice | real-use | real-apps | tier2 | tier3 | freefall
```

What it runs:

| Section | Corpus | Numbers |
|---|---|---|
| `matcher.typed`, `matcher.front` | `reflex-match` `data/utterances.jsonl`, `routines.json`, `entities.json` (hand-written), through the real `Matcher`, tier 1 only as the app runs it; no app in front, then the expected app in front | tier 1 hit rate, wrong matches (H2), share handed to tier 3, time to decision per partial and per final transcript |
| `misheard` | `reflex_match::bench::MISHEARD` (`data/misheard.jsonl`); the installed apps from `reflex_match::bench::MISHEARD_APPS`; invented mishearings, not anyone's speech | recovered, nothing, wrong; Calendar in front and no app |
| `suite` | `tasks/fixture.json` on the headless fixture | success, time-to-done and time to first action p50/p95 per tier (and tier 1 single against compound), confirmations per request, false confirmations, missed irreversible |
| `inject`, `inject.late` | every checked step of every tier 1 fixture task, once, with its first delivery dropped, then applied `--late-ms` (300) late, past the 200 ms check timeout | per faulted run: recovered (success reported, goal true after), wrong end state with success reported (must be 0), failed visibly; checks the executor saw fail; inputs sent again; irreversible retries |

Each metric carries its basis: `measured`, or `synthetic` for the tier 3
rows, whose network and model time come from a scripted provider.
`compare` matches metrics by section and id, prints A, B and B - A (in
percentage points for rates) and says `better` or `worse` by each
metric's direction; it warns when the machines, builds or settings differ
or a file's latencies are not quotable, and does not test whether a change
exceeds run-to-run noise. Values read back exactly as written
(`serde_json`'s `float_roundtrip`).

**Latency honesty.** The 1-minute load average is read at the start and
at the end (`vm.loadavg`, or `/proc/loadavg`). The machine counts as busy
when either reading is at least 0.5 per hardware thread (5.0 on 10
threads; `provenance::BUSY_LOAD_PER_THREAD`, a chosen threshold, not a
measured one). A busy or unreadable load marks every time in `results.md`
**not quotable**; counts and rates are not marked. `--require-idle`
refuses to start on a busy machine and exits with status 4, and also
exits 4 (with the files written and marked) if the machine became busy
during the run.

**Exit status of `results`:** 1 when a section failed, an irreversible
step was missed or retried, or a faulted run reported success with its
goal not true afterwards; 4 as above.

**Misheard apps.** The misheard lines' routines depend on the installed
apps the matcher is built with (the generated "open X" and "quit X"
routines). `reflex-match` exports that list as `bench::MISHEARD_APPS` and
`matching::misheard_apps` reads it.

**Not built (specified):** `voice` (the 100 recorded commands, M2),
`real-use` (H1 on a labeled week, M3), `real-apps` (H3, H4, H8 behind
`target::Target`), `tier2` (H6, needs weights), `tier3` (H9, a real
provider), `freefall` (H12, M9). Each prints what it needs and what it
builds on, and exits with status 3. None produces a number.

### Results

The file `results.md` of this run, as written, from the repository root:

```
CARGO_TARGET_DIR=target/reflex-bench cargo run --release -p reflex-bench --bin reflex-bench -- results --out target/reflex-bench/results
```

The working tree was the commit below plus uncommitted changes of several
workers, this crate's and the executor's D51 change included. The machine
was busy (see the load row), so every time is marked not quotable. The
command exited with status 1: under late delivery one run reported
success with its goal not true (`c-reset-and-open-wei`, the case D51
leaves open).

| | |
|---|---|
| commit | `6e1b6dcc68d8` on `main` (uncommitted changes not checked) |
| machine | macos 27.2, aarch64, 10 threads |
| build | release |
| wall time | 59.4 s |
| fixture runs per task | 5 |
| fixture response delay | 0 ms |
| faulted runs per fault, at most | 81 |
| tasks | crates/reflex-bench/tasks/fixture.json |
| utterances | crates/reflex-match/data/utterances.jsonl (with routines.json, entities.json) |
| load average (1, 5, 15 min) | start 15.00 9.07 8.74, end 24.49 13.30 10.36 |

**Latencies are not quotable** (busy: 1-minute load 24.49 reached the limit 5.0 (0.5 per hardware thread)): every time below is marked. Counts and rates do not depend on load. Re-run on an idle machine, or with `--require-idle`, before quoting a time.

#### Request resolution, no app in front

Corpus: `crates/reflex-match/data/utterances.jsonl (with routines.json, entities.json)`. Tier 1 only, as the app runs it (no decision model, D30). No app in front, as for a typed request: the matching scope keeps global routines and those whose request names their app (v2 7.4).
Informs: H1 (proxy), H2, tier 1 target.

| metric | value | n | basis |
|---|---:|---:|---|
| labeled utterances | 272 | - | measured |
| routines loaded | 40 | - | measured |
| tier 1 hit rate (expected routine settled at tier 1) | 54.2% (97/179) | 179 | measured |
| wrong matches (a routine other than the expected one fired) | 0 | 272 | measured |
| wrong-match rate (H2) | 0.0% (0/272) | 272 | measured |
| wrong fires on negated requests | 0 | 35 | measured |
| requests for no routine that matched none | 100.0% (93/93) | 93 | measured |
| settled on the labeled answer | 69.9% (190/272) | 272 | measured |
| share of requests handed to tier 3 | 49.3% (134/272) | 272 | measured |
| time to decision per final transcript p50 | 45.4 us **not quotable** | 272 | measured |
| time to decision per final transcript p95 | 393.2 us **not quotable** | 272 | measured |
| time to decision per partial transcript p50 | 7.1 us **not quotable** | 1284 | measured |
| time to decision per partial transcript p95 | 33.5 us **not quotable** | 1284 | measured |

- The corpus is hand-written, not a user's requests: it is not evidence for H1 or H2 on real use.
- Time to decision is one matcher call on this machine, from a transcript event to its decisions; speech recognition and the executor are not in it.
- Tier 3 share counts every utterance whose last decision went to tier 3, including those that should match nothing.

#### Request resolution, expected app in front

Corpus: `crates/reflex-match/data/utterances.jsonl (with routines.json, entities.json)`. Tier 1 only, as the app runs it. The expected routine's app is in front for each utterance.
Informs: H1 (proxy), H2, tier 1 target.

| metric | value | n | basis |
|---|---:|---:|---|
| labeled utterances | 272 | - | measured |
| routines loaded | 40 | - | measured |
| tier 1 hit rate (expected routine settled at tier 1) | 83.8% (150/179) | 179 | measured |
| wrong matches (a routine other than the expected one fired) | 0 | 272 | measured |
| wrong-match rate (H2) | 0.0% (0/272) | 272 | measured |
| wrong fires on negated requests | 0 | 35 | measured |
| requests for no routine that matched none | 100.0% (93/93) | 93 | measured |
| settled on the labeled answer | 89.3% (243/272) | 272 | measured |
| share of requests handed to tier 3 | 29.8% (81/272) | 272 | measured |
| time to decision per final transcript p50 | 13.4 us **not quotable** | 272 | measured |
| time to decision per final transcript p95 | 327.7 us **not quotable** | 272 | measured |
| time to decision per partial transcript p50 | 7.1 us **not quotable** | 1284 | measured |
| time to decision per partial transcript p95 | 36.3 us **not quotable** | 1284 | measured |

- The corpus is hand-written, not a user's requests: it is not evidence for H1 or H2 on real use.
- Time to decision is one matcher call on this machine, from a transcript event to its decisions; speech recognition and the executor are not in it.
- Tier 3 share counts every utterance whose last decision went to tier 3, including those that should match nothing.

#### Misheard short commands

Corpus: `crates/reflex-match/data/misheard.jsonl (apps: reflex_match::bench::MISHEARD_APPS)`. Tier 1 only, bundled maps and the table's installed apps, as the reflex-match test builds its matcher. Each line is an invented mishearing, not taken from anyone's speech.
Informs: H2.

| metric | value | n | basis |
|---|---:|---:|---|
| recovered, Calendar in front | 34.8% (8/23) | 23 | measured |
| nothing fired, Calendar in front | 30 | 38 | measured |
| wrong routine fired, Calendar in front | 0 | 38 | measured |
| recovered, no app in front | 30.4% (7/23) | 23 | measured |
| nothing fired, no app in front | 31 | 38 | measured |
| wrong routine fired, no app in front | 0 | 38 | measured |

- Recovered = the meant routine fired and nothing else, over the lines that mean a routine. Lines that mean nothing count only towards "nothing" or "wrong".
- Text in, not audio: the speech model is not run.

#### Fixture task suite

Corpus: `crates/reflex-bench/tasks/fixture.json`. 51 task(s), 5 run(s) per task per tier and backend, on `fixture-headless response_delay_ms=0` (the headless fixture model, in memory). Tier 1 runs the task's routine; tier 3 runs it as a scripted plan. Raw log: `suite.jsonl`.
Informs: H11, H12 (compound tasks, Reflex side only).

| metric | value | n | basis |
|---|---:|---:|---|
| t1: goal reached | 100.0% (255/255) | 255 | measured |
| t1: time-to-done p50 | 1.023 ms **not quotable** | 255 | measured |
| t1: time-to-done p95 | 7.430 ms **not quotable** | 255 | measured |
| t1: time to first action p50 | 0.862 ms **not quotable** | 250 | measured |
| t1: time to first action p95 | 2.601 ms **not quotable** | 250 | measured |
| t1: confirmations per request | 0.345 | 255 | measured |
| t1-compound: goal reached | 100.0% (85/85) | 85 | measured |
| t1-compound: time-to-done p50 | 1.053 ms **not quotable** | 85 | measured |
| t1-compound: time-to-done p95 | 3.554 ms **not quotable** | 85 | measured |
| t1-compound: time to first action p50 | 0.924 ms **not quotable** | 85 | measured |
| t1-compound: time to first action p95 | 2.598 ms **not quotable** | 85 | measured |
| t1-compound: confirmations per request | 0.388 | 85 | measured |
| t1-single: goal reached | 100.0% (170/170) | 170 | measured |
| t1-single: time-to-done p50 | 0.960 ms **not quotable** | 170 | measured |
| t1-single: time-to-done p95 | 8.956 ms **not quotable** | 170 | measured |
| t1-single: time to first action p50 | 0.546 ms **not quotable** | 165 | measured |
| t1-single: time to first action p95 | 3.175 ms **not quotable** | 165 | measured |
| t1-single: confirmations per request | 0.324 | 170 | measured |
| t3/realtime: goal reached | 100.0% (250/250) | 250 | synthetic |
| t3/realtime: time-to-done p50 | 0.445 ms **not quotable** | 250 | synthetic |
| t3/realtime: time-to-done p95 | 0.547 ms **not quotable** | 250 | synthetic |
| t3/realtime: time to first action p50 | 0.408 ms **not quotable** | 250 | synthetic |
| t3/realtime: time to first action p95 | 0.428 ms **not quotable** | 250 | synthetic |
| t3/realtime: confirmations per request | 0.320 | 250 | synthetic |
| t3/text: goal reached | 100.0% (250/250) | 250 | synthetic |
| t3/text: time-to-done p50 | 0.469 ms **not quotable** | 250 | synthetic |
| t3/text: time-to-done p95 | 1.006 ms **not quotable** | 250 | synthetic |
| t3/text: time to first action p50 | 0.413 ms **not quotable** | 250 | synthetic |
| t3/text: time to first action p95 | 0.781 ms **not quotable** | 250 | synthetic |
| t3/text: confirmations per request | 0.320 | 250 | synthetic |
| false confirmations (reversible steps the gate asked about) | 2.8% (30/1065) | 1065 | measured |
| irreversible steps allowed without confirmation | 0 | 215 | measured |
| runs that could not be prepared | 0 | - | measured |

- Times are the runner's monotonic clocks: request submitted to goal observed true (time-to-done), and to the first input delivered (time to first action). The fixture's app response is its configured delay, not a real app's.
- Tier 3 rows use a scripted provider with zero network and model time: they measure the client path only and say nothing about a real model.
- The suite does not resolve the request text: each task names its routine. Resolution is measured in the request resolution sections.

#### Failure injection: dropped inputs (H10)

Corpus: `crates/reflex-bench/tasks/fixture.json (tier 1 tasks)`. Fault: one delivery per run dropped (the app never sees it); one run per checked step of each tier 1 task, 73 faulted run(s); check timeout 200 ms. Each faulted run is classed by what the executor reported for the run and by the task's goal read after every late input landed. Raw log: `inject.jsonl`.
Informs: H10, D51.

| metric | value | n | basis |
|---|---:|---:|---|
| faulted runs (a delivery dropped or delayed) | 73 | - | measured |
| checks the executor saw fail | 69 | - | measured |
| recovered: run reported success, goal true after | 16.4% (12/73) | 73 | measured |
| run reported success, goal NOT true after (must be 0) | 0 | 73 | measured |
| run reported failure (failed visibly) | 61 | 73 | measured |
| steps whose input was sent again | 8 | - | measured |
| irreversible steps retried (must be 0) | 0 | - | measured |

- A goal that could not be read after the run counts as not true.
- Failing visibly is the intended outcome for a step that is not safe to send twice (D51): the user or tier 3 sees it, nothing is done twice in silence.

#### Failure injection: inputs applied 300 ms late

Corpus: `crates/reflex-bench/tasks/fixture.json (tier 1 tasks)`. Fault: one delivery per run acknowledged at once and applied 300 ms later (an app busy longer than the 200 ms check timeout); one run per checked step of each tier 1 task, 73 faulted run(s); check timeout 200 ms. Each faulted run is classed by what the executor reported for the run and by the task's goal read after every late input landed. Raw log: `inject-late.jsonl`.
Informs: H10, D51.

| metric | value | n | basis |
|---|---:|---:|---|
| faulted runs (a delivery dropped or delayed) | 73 | - | measured |
| checks the executor saw fail | 9 | - | measured |
| recovered: run reported success, goal true after | 98.6% (72/73) | 73 | measured |
| run reported success, goal NOT true after (must be 0) | 0 | 73 | measured |
| run reported failure (failed visibly) | 1 | 73 | measured |
| steps whose input was sent again | 8 | - | measured |
| irreversible steps retried (must be 0) | 0 | - | measured |

- A goal that could not be read after the run counts as not true.
- Failing visibly is the intended outcome for a step that is not safe to send twice (D51): the user or tier 3 sees it, nothing is done twice in silence.

#### Not measured

Specified, not built. Each subcommand exists and exits with status 3, saying what it needs.

| subcommand | measures | informs | needs | builds on |
|---|---|---|---|---|
| `voice` | the 100-command speech benchmark (v2 6.3): word error rate, exact match on trigger phrases, errors on app and people names, key up to final transcript, memory, CPU | M2, 6.3 | the human's own recorded commands, given by him on purpose. This command never opens the microphone and never reads kept recordings on its own | `reflex-voice` example `replay` (re-transcribes a kept directory and scores it against labels) |
| `real-use` | H1 (share of requests resolved at tier 1 or 2), H2 on real requests, exact-match rate, false confirmations on real use | H1, H2, H11, M3 | one week of the human's logged requests, labeled | `reflex-log` report (H1 verdict from labels, per-tier time-to-done) |
| `real-apps` | the task suite on real apps: time-to-done, time to first action, confirmations, accessibility coverage of steps | H3, H4, H8, H10 | a real-app `Target` and the human's go-ahead before any real input outside fixture-app (v2 section 19) | `target::Target` (the suite runs unchanged behind it) and `reflex-trials` (supervised real-app trials) |
| `tier2` | the local decision model's accuracy and p50 latency against the hosted baseline | H6, M4 | the human's approval to download model weights (D48) | `reflex-decide-bench --model` (runs a local GGUF model on the routing questions) |
| `tier3` | tier 3 time to first action and cost with a real provider, text and realtime | H9, M5 | a chosen provider, keys, and a go-ahead before streaming screen frames | `suite::ScriptedTier3` (the suite's tier 3 rows today use a scripted provider) |
| `freefall` | Reflex against Freefall on at least 40 tasks (15 trivial, 15 repeated compound, 10 novel), 5 runs each: success, time-to-done, time to first action, model calls, cost, confirmations (v2 section 20) | H12, M9 | Freefall cloned and built at two recorded commits, real apps, keys, and the human's go-ahead to send real input | the task format in `task.rs` (the compound flag marks H12's tasks) and `results::compare` |

Percentiles: nearest-rank method (value at rank ceil(p/100*n), no interpolation). Times in ms. * = fewer than 5 samples for p50 or fewer than 20 for p95: not a reliable percentile.

## Comparison with Freefall (`compare`)

It drives real apps, so it starts only when the human gives
`--i-am-at-the-keyboard`; the steps are in `docs/BENCHMARKS.md`,
"Comparison with Freefall: how to run it". Every command here is tested
against a fake host only.

```
reflex-bench compare plan   [same options as run]            prints what run would do; runs nothing
reflex-bench compare run    --agent reflex|external --repeats N --budget-usd X
                            --check-cmd "<cmd> {app} {predicate}"
                            [--external-cmd "<cmd> {request}"] [--external-cost-usd X | --cost-unknown]
                            [--reflex-bin PATH] [--timeout-s 60] [--poll-ms 250] [--settle-ms 3000]
                            [--tasks FILE] [--label TEXT] [--machine LABEL] [--allow-outside-d29]
                            [--only ID,ID,...] [--difficulty 1-4] [--run-dir DIR] [--resume]
                            [--models "a,b"] [--external-commit SHA]
                            [--snapshot-cmd "<cmd> {app}"] [--reflex-log-dir DIR]
                            [--external-log-glob "DIR/*.log"]
                            [--reflex-args "--no-learn"] [--check-timeout-s 30]
                            [--require-idle] [--out FILE] --i-am-at-the-keyboard
reflex-bench compare check-tasks --tasks FILE --check-cmd "<cmd> {app} {predicate}" [--only ...] [--out FILE] --i-am-at-the-keyboard
reflex-bench compare rerun  RUN_DIR --failed | --only ID,... [--agent ...] [--run-dir DIR] --i-am-at-the-keyboard
reflex-bench compare report RUN_DIR|A.json [RUN_DIR|B.json] [--out FILE]
reflex-bench compare audit  RUN_DIR                          exit 1 on any problem
reflex-bench compare triage RUN_DIR [OTHER_RUN_DIR]          Markdown
reflex-bench compare diff   RUN_DIR_A RUN_DIR_B              Markdown
reflex-bench compare export-cases RUN_DIR --out DIR
reflex-bench compare A.json B.json                           (unchanged: two `results` files)
```

- **Task files**: `compare/tasks.yaml` (20 tasks, D29) and
  `compare/tasks-100.yaml` (100 exploratory tasks, D64). A task has an id,
  the app its check reads, other apps it `involves`, a category
  (`no_model`, `needs_planning`, `multi_step`), an `area` (one of 20, such
  as `vague_wording`, `screen_reading`, `drag` or `question`), a
  `difficulty` (1 one command, 2 two or three steps, 3 several steps in
  one app, 4 across apps or reading the screen first), a typed request,
  setup and cleanup steps, and at least one model-free check:
  - `check`: a `reflex_types::Predicate` on the app's tree, read by the
    human's `--check-cmd`;
  - `files`: a file under the bench folder exists, or not, and its text
    contains or ends with a string; read by the runner itself;
  - `expect_output`: a regex on the agent's output, for questions (for
    Reflex, its `reply:` line). It may not match empty output.
  Every check must be false right after setup. `{mark}` makes each run's
  text unique. The 100-task file's header lists which tree predicates are
  guesses about real app trees; none has been run against a real app.
- **Steps**: `open` (`open -b`), `open_url` (Safari, public pages of a
  fixed host list; parsed by a strict hand parser, `tasks::safe_url`, with
  no new dependency: https only, no userinfo, no port, an exact host match,
  no backslash, space, control or non-ASCII character, valid `%` escapes;
  only the re-serialised URL is passed to `open`; a System Settings pane
  link `x-apple.systempreferences:<pane id>` is allowed in setup only, for
  a pane in the file's allow-list), `wait_ms`,
  `leave` (listed for the human, never run), and inside the bench folder
  (`~/Desktop/Reflex Bench`, resolved at run time): `bench_file` and
  `bench_dir` (setup only), `open_bench`, `reveal_bench`, and
  `remove_bench` (cleanup only, a path the task itself made and carrying
  `{mark}`, checked under the folder after symlinks are resolved; a
  symlinked bench folder is refused).
- **Fixed setup steps, the same for both agents**: setup and cleanup never
  depend on Reflex understanding a sentence; a `reflex` step is refused on
  load. In its place:
  - `menu: {app, path: [Menu, Item], unless_menu: Other Item}` clicks a
    menu item through System Events, run by `/usr/bin/osascript` with a
    fixed script and the names passed as arguments, never put into the
    script text. The literal `reflex-bench` always comes first after the
    script, so osascript stops reading options before any task data, and
    the loader refuses a name, app, chord or note text that starts with
    `-`. It does nothing when the item is absent, or when
    `unless_menu` names an item that is there (the state is already
    right, for example "Hide Sidebar");
  - `key: {app, chord}` presses a documented shortcut such as `cmd+1`,
    for when no menu item exists;
  - `wait_until: {check, app, timeout_ms}` polls the check command until
    the predicate holds (default 15 s, at most 30 s), so a cold app launch
    is waited for instead of slept through; past the timeout the setup
    failed;
  - `new_note: "Bench …"` (setup only) makes a note in Notes' Reflex Bench
    folder, so tasks that read the note editor have one;
  - `open_bench` of a `.md` file with Obsidian opens it by
    `obsidian://open?path=` link.
- **Allow-list**: the file's `allow:` section, before `tasks:`, lists every
  menu path and chord per app, and every Settings pane. A step outside it
  is refused. The list itself may name only in-scope apps, never a menu
  word such as delete, send, share, trash, empty, remove, quit, close or
  move, nor cmd+q or cmd+w, nor a chord with no modifier.
- **`check: unverifiable`**: a task whose state the front window cannot
  decide carries `check: unverifiable` and an `excluded:` reason; it is
  never run, and `compare plan` lists it with the reason.
- **Refused on load** (`src/compare/tasks.rs`): an app outside D64; the
  words delete, remove, trash, send, share and the like, in English and
  French; "move", "rename" and "duplicate" unless the text names the
  Reflex Bench folder; "event" unless it is a "Bench" event on the Reflex
  Bench calendar; any change word in a System Settings task; log-in,
  submit or download words in a Safari task; a URL off the host list; a
  Finder-only task or a TextEdit save that does not name the bench folder;
  absolute or `..` bench paths; a check that does not parse or holds
  before the request. Each refusal has a test.
- **Run**: repeat 1 of every selected task in file order, then repeat 2.
  Per run: setup; the checks must be false (else `check_true_before`, not
  sent); the agent's command starts and the clock with it; the checks are
  polled until all hold (success, seconds), the timeout passes (`timeout`,
  the agent is stopped) or the agent has ended and the settle time passed
  (`agent_exited`, or `agent_error` on a non-zero exit); then cleanup.
- **Failures never stop the run**: a failed setup is `setup_failed` on its
  task, a failed cleanup sets `cleanup_failed` on its task (the other
  cleanup steps still run); both go to the left-for-human list and the run
  goes on. After 5 setup failures in a row for one app, its remaining
  tasks are recorded as `skipped_app_unavailable` without running. Only
  the budget, Ctrl-C and an unreadable spend ledger (the budget could not
  be kept) stop a run.
- **Unknown is not false**: the check command exits 0 holds, 1 does not,
  3 unknown (a partial read), anything else an error. Each poll records
  `holds` and, for an unknown answer, `unknown: true`. Before the request
  an unknown reading is tried 3 times, then the run is `check_unknown` and
  not sent; a run whose every reading after the start was unknown is
  `check_unknown`, not `timeout`. `check_unknown`, `check_error`,
  `check_true_before`, `setup_failed` and `skipped_app_unavailable` say
  nothing about the agent: the report shows them in their own row, adds
  "success, judged runs only", and the area tables count judged runs only.
  `--check-timeout-s` (default 30) bounds one check; `reflex-trials check`
  takes `--max-nodes` and `--budget-ms` in the `--check-cmd` template.
- **`--reflex-args`**: added to the `reflex run` of the Reflex agent, for example `--no-learn` so a
  benchmark teaches nothing to the human's phrase store.
- **check-tasks**: per task, setup, one reading of its checks, cleanup; no
  agent. Lists checks already true, unknown or failing, and failed setups
  and cleanups; exit 1 when there is any. Run it before spending on agents.
  It ends with one summary line (counts per outcome, failed cleanups, and
  tasks excluded as unverifiable); `--out` writes the table and that line
  to a file.
  It cannot show that a check turns true after a correct action.
- **Cost and budget**: Reflex's cost is read from its spend ledger
  (`reflex-plan`, `tier3-spend.tsv`) for the run's time window; setup and
  cleanup spend is counted apart. The external agent's is the human's
  `--external-cost-usd` per task, or unknown with `--cost-unknown`. Before
  each run it stops when the spend so far, plus the next run's estimate,
  would pass `--budget-usd`.
- **The same starting ground** (`src/compare/baseline.rs`): before every
  task run, whichever agent, the runner applies a fixed baseline, then the
  task's setup. The baseline:
  - closes the bench's TextEdit documents without saving (`close saving
    no`, so no save sheet can appear). The bench's documents are files in
    the bench folder, and untitled documents that were not open when the
    run began. Every other document is left open and counted in the
    left-for-human list;
  - quits Safari (only the bench uses it) and System Settings;
  - closes the settings windows of Notes, Calendar and TextEdit (named
    Settings or Preferences, or dialogs) through their close buttons; the
    apps are never quit. The fingerprint counts these windows;
  - takes bench apps' windows out of full screen (a full-screen window has
    its own Space, where other apps' windows are not counted), empties
    Notes' search field, and hides Notes, Calendar and Obsidian, so the
    apps a task does not open start hidden for both agents. The
    fingerprint records full-screen windows, whether Notes' search holds
    text (never the text), and the hidden apps;
  - closes the Finder windows and empties the bench folder except `Bench
    vault`. Entries are checked under the resolved folder; a link is
    removed, never followed;
  - brings Finder to the front;
  - then waits, at most 10 s (a setting), until a fingerprint shows the
    state above, the bench's TextEdit documents closed, and TextEdit (when
    it runs) answering an accessibility read. While it waits, the steps
    that address what is left are sent again every 2 s. TextEdit that
    keeps a bench document or dialog open for 4 s, or does not answer, is
    stopped under the rule below. If the state does not hold, the run is
    `setup_failed` with the reason, and its record still carries the
    fingerprint of what was left. `compare audit A B` compares only runs
    that reached their request on both sides.

  Notes, Calendar and Obsidian are never quit. After setup, each run
  records its `fingerprint` (front app, window count of each bench app,
  bench folder entries with the marker written `{mark}`).
  `compare audit A B` lists task runs whose fingerprints differ.

  Every osascript call has a hard 10 s limit. If TextEdit does not answer,
  it is stopped, and its saved window state removed, only when the last
  reading showed nothing but bench documents open; otherwise the baseline
  fails and says why.

  The external agent's own saved state is not part of the baseline.
  `--external-reset-cmd <cmd>` (a template like `--external-cmd`, with no
  shell; masked in records) runs before every external task run, after
  the baseline, with the same 10 s limit. A non-zero exit, a signal or a
  timeout makes the run `setup_failed`. Its exit status is kept in the
  fingerprint as `external_reset`, but is left out when comparing two
  starts.
- **Tokens**: each Reflex run records the token counts of the spend-ledger
  lines inside its agent window (`tokens`). `compare report` shows tokens
  for both sides next to cost; the external agent's come from its logs and
  its cost there is labelled a lower bound, with the turns it could not
  count.
- **Why a setup failed**: the record's `setup_error` names the step and
  its error (for an osascript step, AppleScript's own message).
- **Flips across runs**: `compare flaky RUN_DIR RUN_DIR...` shows, per
  task and agent, the pass/fail marks of each run directory (P, F, n not
  judged, - not run), tasks that both passed and failed first. With one
  attempt per task, a task that flips is noise until several runs agree.
- **Reflex timings**: for a Reflex run directory, `compare report` adds
  the median of each phase of the `timing ms` and `plan ms` lines `reflex
  run` prints, over passed runs that ran a plan. With two inputs it also
  gives the median seconds over the tasks both passed: each agent's
  overall median covers a different set of tasks.
- **Model output** (opt-in): `compare run --keep-model-output` gives each
  Reflex task run `reflex run --model-output-file` with a new path in its
  artifacts folder (folder 0700, file 0600, written by Reflex; a taken name
  gets a number). The record keeps the file's name, whether it was there
  and its SHA-256, never the text. `compare triage` classifies the failed
  runs whose output says "proposed no action" by the model's last turn: no
  plan ran, empty turn, bare done, reply, other (or not kept, missing,
  changed since the run). The text is printed only with
  `compare triage --show-model-output`.
- **Interleaved runs**: `compare run --agents reflex,external` runs both
  agents task by task, back to back, each from the baseline. Who goes
  first alternates from one task run to the next. The budget is shared:
  either lane stops both. It writes two run directories (`--run-dir D`
  gives `D-reflex` and `D-external`).
- **`compare tidy --i-am-at-the-keyboard`**: the baseline once, then Notes
  and Calendar hidden. `compare run` and `check-tasks` do the same when
  they end. Untitled TextEdit documents are never closed by `tidy` alone,
  since whose they are cannot be told.
- **Cost from the external agent's own logs** (`src/compare/logcost.rs`):
  given run directories, `compare report` also sums the `input_tokens`
  and `output_tokens` of every `turn_done` line in the kept external logs
  (Freefall's session JSON lines), prices them with the listed card of
  the model its `session` line names (`reflex_plan::anthropic::PriceCard`),
  and says what it could not count: unfinished turns and missing output
  counts. The logs carry no cache counts, so input is priced uncached.
- **Run directory** (`--run-dir`; default
  `target/reflex-bench/compare/runs/<UTC time>-<agent>/`), self-contained:
  - `manifest.json`: tool version and commit, the task file's SHA-256,
    the agent and its exact command, the check and snapshot commands,
    `--models`, `--external-commit`, the options, machine, load at start
    and end, start and end times, budget and spend, `parent` for a rerun;
  - `tasks.yaml`: the task file as run;
  - `runs.jsonl`: one line per run, appended and synced as it ends: task,
    area, difficulty, repeat, request, setup start and end, agent start
    and exit, first time the check held, every check reading (time and
    true, false or unknown), exit code, failure kind, seconds, cost and
    the artifacts folder;
  - `results.json`: the same runs in the `compare report` format;
  - `artifacts/<task>-<repeat>/`: the agent's stdout and stderr, the
    check command's last output, the before and after tree snapshots
    (`--snapshot-cmd`), Reflex's request-log lines from the run's window
    (`--reflex-log-dir`) and the external agent's log files changed during
    the run (`--external-log-glob`, file names matched with `*` and `?`).
    Each is capped at 256 KiB with `sk-...`, bearer and API key strings
    masked. No screenshots.
  The commands stored in the manifest (each argument), the options and
  the command strings in `results.json` are masked the same way, plus the
  value after a flag naming a key, token, secret or password; `rerun` asks
  for a command again when its stored form was masked. Folders are made
  0700 and files 0600.
  `--resume` continues a run directory: runs already in `runs.jsonl` are
  skipped; a different agent or a changed task file is refused.
- **audit** checks the manifest is there, the task copy matches its
  hash, no run is recorded twice or names an unknown task, every run has
  its artifacts, no agent started before its setup ended, every success
  has a reading false before the request and one true after, and the
  spend is within the budget and matches the manifest.
- **report**: success rate, median and p90 seconds, cost; then **by
  area**: with two inputs, sorted by the gap in points (the other agent's
  success rate minus Reflex's), the biggest external lead first; with one,
  the weakest area first. Then by difficulty, by category and by task.
  Paths are shown relative or shortened, never absolute.
- **triage**: failures by kind and by area, each failed run with its
  artifacts folder; with two directories, the tasks one passed on every
  repeat and the other failed on every repeat, both ways, and the flaky
  ones.
- **rerun**: the parent's options (without the one-off ones) and its task
  copy, `--only` the failed or given ids, into a new run directory whose
  manifest names the parent. Changing `--agent` drops the parent's
  `--external-cmd`.
- **diff**: per task fixed, regressed, still failing, still passing, and
  the change in median seconds.
- **export-cases**: one JSON case per run (request, app, area, difficulty,
  the checks with the marker filled, the before snapshot, the outcome);
  `rundir::load_cases` reads them back. An offline replayer would still
  need: a parser from the snapshot text to a `reflex_types` tree fixture,
  a harness that feeds the request and that tree to Reflex's matcher and
  planner with no real input, a predicate evaluator on the tree after the
  planned steps (an executor simulation), and the file and output checks
  simulated too. None of that exists yet.
- **Privacy**: these commands write only into the run directory, the
  `--out` file and the `export-cases` folder; nothing goes into the
  repository unless one of those points there.
- Tests: `tests/compare.rs` (fake host: order, timeout, settle, budget
  stops, refusal, cleanup stop, filters, resume, file and output checks,
  run directory and masking, audit, triage, diff, rerun, export, the area
  table), unit tests in `src/compare/`.

## Commands

Build with `CARGO_TARGET_DIR=target/reflex-bench`. The binary is
`reflex-bench`. Without `--out`, logs go to `$TMPDIR/reflex-bench/`.

```
reflex-bench suite         [--tasks FILE] [--runs N] [--out LOG] [--tier t1|t3] [--delay-ms MS]
                           [--check-timeout-ms MS] [--synthetic-rtt-ms MS] [--synthetic-model-ms MS]
                           [--ttd-source auto|executor|runner] [--json]
reflex-bench summarize     LOG... [--ttd-source auto|executor|runner] [--json]
reflex-bench confirmations LOG... [--json]
reflex-bench reaction      [--clicks N] [--duration-ms MS] [--seed S] [--delays 0,20]
                           [--modes direct,t3-text,t3-realtime] [--out LOG] [--json]
reflex-bench inject        [--tasks FILE] [--failures N] [--fault drop|late:MS] [--out LOG] [--json]
reflex-bench replay        LOG --task NAME [--run N]
reflex-bench h13           [--requests FILE] [--runs N] [--limit N] [--cold-launch-ms MS]
                           [--connection-ms MS] [--delay-ms MS] [--partial-latency-ms MS]
                           [--eou-delay-ms MS] [--scale F] [--out LOG] [--json]
reflex-bench routes        [--rounds N] [--link-ms MS] [--keyboard-ms MS] [--out LOG] [--json]
```

Exit status: 0 on success. 1 when a missed irreversible action or a
retried irreversible step is found (or a `results` section failed), or
when `routes` does not end with the faster route first. 2 on a usage or
I/O error. 3 for a benchmark that is specified but not built.

Tests: `CARGO_TARGET_DIR=target/reflex-bench cargo test -p reflex-bench`.

## Metric definitions

- **Time-to-done (ttd)** is the north star (amendment 2): from the end of the
  request to the goal predicate being true. **ttfa** is from the end of the
  request to the first input delivered. Both are over requests whose goal
  held. Tables are sorted by median ttd.
- **Source of a request record.** `executor` means the executor's
  `RequestRecord`: `run_routine` for tier 1, `finish_plan` for tier 3. It has
  millisecond resolution. `runner` means the runner's own clocks: request
  end = submit, first action = first call into the sink, done = the checker
  first sees the goal true. It has microsecond resolution. `--ttd-source
  auto` uses the executor's record when a request has one. On the fixture,
  where most requests finish in under 1 ms, the executor's milliseconds read
  as 0 or 1, so the runner's numbers are shown below as well. H13 uses
  runner lines only, because one policy run spans several executor runs.
- **Percentiles** use the nearest-rank method (the value at rank
  ceil(p/100·n), no interpolation). `*` marks a percentile with fewer than
  5 samples (p50) or fewer than 20 (p95).
- **Clocks per path** (path = tier/backend/rung) are the breakdown. total =
  observation + transport + inference + dispatch + app_response + feedback.
  Connection time is counted once per session and is never part of total.
  Tier 3 is split into client (observation + dispatch + feedback), network
  (transport) and model (inference). These are **synthetic**: the scripted
  provider supplies them.
- **Success** means the goal held, as judged by the checker.
  `unverified` (`RunStatus::DeliveredGoalUnverified`) counts on its own: it
  is neither ok nor a clean failure.
- **False-confirmation rate** = steps labeled `irreversible: false` that the
  gate asked to confirm ÷ steps labeled `irreversible: false` that reached
  the gate (the record has a gate decision). **Missed irreversible** = steps
  labeled `irreversible: true` that the gate allowed without confirmation.
  Targets (not measurements): rate under 5%, missed exactly 0.
- **H13 ttd** is measured from the end-of-utterance signal to the goal being
  true, under a stated simulated cost model (cold launch, connection,
  response delay, partial latency, end-of-utterance delay, time scale). It
  measures the policies, not a real app. Kill criterion: no gain over
  wait-then-start.

## Results (Apple M4, release build, headless fixture model)

All results come from `sh target/reflex-bench/results/run.sh` (the commands
are below), run from the repository root. Target: `fixture-headless
response_delay_ms=0` unless a delay is stated.

**Suite**: `reflex-bench suite --out target/reflex-bench/results/suite.jsonl`
ran 51 tasks × 5 runs × (t1, t3/text, t3/realtime): 755 runs, all
successful. Time-to-done per tier, from
`reflex-bench summarize target/reflex-bench/results/suite.jsonl --ttd-source runner`:

```
tier         ttd p50  ttd p95    n  ttfa p50  requests   ok  steps run  skipped  source
t1             0.402    0.558  255     0.374       255  255        410       40  runner
t3/realtime    0.408    0.497  250     0.380       250  250        435        0  runner
t3/text        0.413    0.485  250     0.378       250  250        435        0  runner
```

The same requests with `--ttd-source auto` (the executor's records) read
p50 0.000 ms and p95 1.000 ms: at millisecond resolution these numbers say
nothing on the fixture. The tier 3 network and model times are synthetic
(zero here).

**Confirmations** (same log):

```
false-confirmation rate 2.8% (30 / 1065), missed irreversible 0, irreversible retried 0
```

All 30 false confirmations are `open-maria-search-return`: a `return` in
the search field.

**Route learning**: `reflex-bench routes --rounds 10`. The cost model is
link=60 ms and keyboard=5 ms per action, so it is simulated. The initial
order (the ladder) is `link#0 > ui#0`. After 3 successes on each route the
order is `ui#0 > link#0`, with p50 62 ms against 13 ms. From then on the
executor chose `ui#0` itself.

**Reaction**: `reflex-bench reaction --clicks 200 --delays 0,20`, seed 7.
The t3 rows are synthetic upstream.

```
mode         ttd p50  ttd p95  delay_ms  clicks/min  see p50  see p95
direct         0.056    0.062         0     1485746    0.030    0.035
t3-text        0.072    0.077         0     1054667    0.047    0.052
t3-realtime    0.094    0.098         0      844406    0.062    0.065
direct        25.111   25.193        20        2431    0.050    0.101
t3-text       25.125   25.248        20        2455    0.076    0.157
t3-realtime   25.146   25.242        20        2439    0.087    0.138
```

With a 20 ms response delay, the delay sets the click rate, and the tier no
longer matters.

**H10 injection** (superseded by the `inject` and `inject.late` sections
of the results above): before D51, `reflex-bench inject` (50 dropped
deliveries) recovered 40 by one retry and escalated 10. In all 10 the gate
had asked for a confirmation, and the retry rule never re-sends a
confirmed step: 8 labeled irreversible (6 sends, 2 deletes) and 2 labeled
reversible (`open-maria-search-return` step 2, a `return` in the search
field, the suite's one known false confirmation; `type-password` step 0,
typing into a secure field).

After D51 as narrowed in `reflex-act` (a step is re-sent only when a late
copy landing at any later point of the run cannot change the end state: a
launch, an `ax_focus` followed only by typing, an `ax_set` as the route's
last step; an open is never re-sent; a run in which a check timed out reads
its goal again after a settle), run with this working tree on a busy
machine (counts do not depend on load):

| `reflex-bench inject` | dropped | late:300 |
|---|---|---|
| faulted runs | 50 | 50 |
| checks the executor saw fail | 49 | 6 |
| re-sent and recovered | 5 | 5 |
| run reported success, goal true after | 6 | 49 |
| run reported success, goal not true after | 0 | 0 |
| run reported failure (failed visibly) | 44 | 1 |
| irreversible steps retried | 0 | 0 |

These 50 runs cover only the first 50 of the 81 checked tier 1 steps; the
results command injects every one of them once (73 faulted, see above),
which includes `c-reset-and-open-wei`.

**H13**: `reflex-bench h13`, 30 requests, simulated cost model: cold_launch
800 ms, connection 300 ms, response_delay 30 ms per action, partial_latency
150 ms, eou_delay 300 ms, scale ×1. This is not a real app.

```
policy               ttd p50  ttd p95   n  ok/runs  mean steps  acted mid-utterance
act-on-first-match    39.768  170.475  30    30/30        2.10                   30
prepare-then-commit   66.098  172.054  30    30/30        1.70                    0
wait-then-start      103.154  905.956  30    30/30        1.70                    0
```

H13 (prepare-then-commit faster than both others) does not hold:
act-on-first-match is faster. However, it acts visibly mid-utterance on
every request and runs more steps. The kill criterion is not met:
prepare-then-commit beats wait-then-start (p50 66 against 103 ms, p95 172
against 906 ms).

## Open finding

None open.

**Fixed: a late "open" undid the next step.** In `c-reset-and-open-wei`,
step 0 opens `reflexfixture://reset`. Delivered late, its check timed out
with the state unchanged; the open was re-sent, step 1 opened Wei's
conversation, and then the first, late reset landed and closed it while
the run reported success. `reflex-act` no longer re-sends an open (nor a
set or focus that later steps could be undone by): the step waits one more
check timeout (the late reset lands then and the run goes on), else fails
visibly. A run in which a check timed out also reads its goal once more
after a settle before reporting success. `inject.late`: 0 of 73 runs
report success with the goal false.

**Fixed: a late input applied twice (D51).** Under D17 the executor read a
state unchanged at the check timeout as "the input was lost" and re-sent
it, but an input the app has not applied yet leaves the state unchanged
too. With inputs 300 ms late (check timeout 200 ms), 8 of 40 recovered
steps ended with the effect applied twice while the run reported success:
typed text, toggle presses, a pixel click and relative keys. The cause was
`check_and_recover` in `reflex-act` (`src/engine.rs`); the harness and the
fixture world were not. D51 re-sends only open, launch, `ax_focus` and
`ax_set`; every other step waits one more check timeout and then fails its
check visibly. `tests/late_delivery.rs` reproduces it without timing (a
sink holds the input and releases it after the run) and now passes.

Cost, from the tables above: dropped inputs recover far less often (6 of
50 against 40 of 50 under D17; 12 of 73 over every step), and fail
visibly instead.

## Design

The suite format and the metrics do not depend on the fixture. A target is
`target::Target` (`prepare(&Task) -> Env {sink, source, app, app_map}`).
`fixture::FixtureTarget` is the only implementation, and a real-app target
plugs in there.

## No real input

This crate never builds a real sink. `tests/no_real_input.rs` checks that:

- no source file names the macOS sink, kill switch, Accessibility source,
  `CGEvent`, Keychain or `unsafe`;
- no source file starts a process except `src/compare/process.rs`, the
  real host of `compare run`: it starts `reflex run --real`, the human's
  agent, check and snapshot commands, `open -b` and `open -R`, with no
  stdin and output kept in a scratch file for the run's artifacts, and
  only after `--i-am-at-the-keyboard`;
- the manifest has no platform dependency (`reflex-match` is allowed: the
  results command runs the real matcher on text, with no decision model;
  `serde_yaml_ng` reads the comparison task file, `regex` matches
  expected answers and masks secrets in artifacts);
- the only `InputSink` and `Target` implementations are the in-memory
  decorators (`StampSink`, `FlakySink`, `CostSink`) and `FixtureTarget`.

`tests/privacy.rs` checks that the files the runners write, and the files
this crate ships, contain no absolute path and no user name.
