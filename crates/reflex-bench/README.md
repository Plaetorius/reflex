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
| H10 failure injection | done for dropped input; `late:MS` runs, but see the open finding below |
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
`results.md` (for the docs) and the raw logs `suite.jsonl` and
`inject.jsonl` into one directory, with the commit (read from the `.git`
files; uncommitted changes are not checked, since this crate starts no
process), the machine (OS, version, architecture, threads, build profile,
an optional `--machine` label; never a host name or path) and the
settings.

```
reflex-bench results [--out DIR] [--runs N] [--delay-ms MS] [--failures N]
                     [--tasks FILE] [--utterances FILE] [--machine LABEL] [--json]
reflex-bench compare A.json B.json [--json]
reflex-bench voice | real-use | real-apps | tier2 | tier3 | freefall
```

What it runs:

| Section | Corpus | Numbers |
|---|---|---|
| `matcher.typed`, `matcher.front` | `reflex-match` `data/utterances.jsonl`, `routines.json`, `entities.json` (hand-written), through the real `Matcher`, tier 1 only as the app runs it; no app in front, then the expected app in front | tier 1 hit rate, wrong matches (H2), share handed to tier 3, time to decision per partial and per final transcript |
| `misheard` | the `CORPUS` table of `reflex-match/tests/misheard.rs`, read from that file at compile time (a change of its shape fails a test, not silently) | recovered, nothing, wrong; Calendar in front and no app |
| `suite` | `tasks/fixture.json` on the headless fixture | success, time-to-done and time to first action p50/p95 per tier (and tier 1 single against compound), confirmations per request, false confirmations, missed irreversible |
| `inject` | the tier 1 fixture tasks | H10: failed checks recovered by one retry, irreversible retries |

Each metric carries its basis: `measured`, or `synthetic` for the tier 3
rows, whose network and model time come from a scripted provider.
`compare` matches metrics by section and id, prints A, B and B - A (in
percentage points for rates) and says `better` or `worse` by each
metric's direction; it warns when the machines, builds or settings differ
and does not test whether a change exceeds run-to-run noise.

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
workers, this crate's included. The machine was busy (load average about 9
on 10 threads, other workers building and testing): the fixture and
decision times below are slower and noisier than on an idle machine. An
earlier run of the same command the same day, under less load, gave t1
time-to-done p50 0.427 ms and p95 0.533 ms. Counts and rates do not depend
on load. Re-run on an idle machine before quoting latencies.

| | |
|---|---|
| commit | `653d8ba934d6` on `main` (uncommitted changes not checked) |
| machine | macos 27.2, aarch64, 10 threads |
| build | release |
| wall time | 17.1 s |
| fixture runs per task | 5 |
| fixture response delay | 0 ms |
| injected failures | 50 |
| tasks | crates/reflex-bench/tasks/fixture.json |
| utterances | crates/reflex-match/data/utterances.jsonl (with routines.json, entities.json) |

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
| time to decision per final transcript p50 | 43.8 us | 272 | measured |
| time to decision per final transcript p95 | 197.0 us | 272 | measured |
| time to decision per partial transcript p50 | 6.2 us | 1284 | measured |
| time to decision per partial transcript p95 | 24.3 us | 1284 | measured |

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
| time to decision per final transcript p50 | 12.6 us | 272 | measured |
| time to decision per final transcript p95 | 249.9 us | 272 | measured |
| time to decision per partial transcript p50 | 7.5 us | 1284 | measured |
| time to decision per partial transcript p95 | 26.7 us | 1284 | measured |

- The corpus is hand-written, not a user's requests: it is not evidence for H1 or H2 on real use.
- Time to decision is one matcher call on this machine, from a transcript event to its decisions; speech recognition and the executor are not in it.
- Tier 3 share counts every utterance whose last decision went to tier 3, including those that should match nothing.

#### Misheard short commands

Corpus: `crates/reflex-match/tests/misheard.rs (the CORPUS table)`. Tier 1 only, bundled maps and the table's installed apps, as the reflex-match test builds its matcher. Each line is a transcript as the speech model heard it.
Informs: H2.

| metric | value | n | basis |
|---|---:|---:|---|
| recovered, Calendar in front | 30.4% (7/23) | 23 | measured |
| nothing fired, Calendar in front | 31 | 38 | measured |
| wrong routine fired, Calendar in front | 0 | 38 | measured |
| recovered, no app in front | 26.1% (6/23) | 23 | measured |
| nothing fired, no app in front | 32 | 38 | measured |
| wrong routine fired, no app in front | 0 | 38 | measured |

- Recovered = the meant routine fired and nothing else, over the lines that mean a routine. Lines that mean nothing count only towards "nothing" or "wrong".
- Text in, not audio: the speech model is not run.

#### Fixture task suite

Corpus: `crates/reflex-bench/tasks/fixture.json`. 51 task(s), 5 run(s) per task per tier and backend, on `fixture-headless response_delay_ms=0` (the headless fixture model, in memory). Tier 1 runs the task's routine; tier 3 runs it as a scripted plan. Raw log: `suite.jsonl`.
Informs: H11, H12 (compound tasks, Reflex side only).

| metric | value | n | basis |
|---|---:|---:|---|
| t1: goal reached | 100.0% (255/255) | 255 | measured |
| t1: time-to-done p50 | 1.337 ms | 255 | measured |
| t1: time-to-done p95 | 16.288 ms | 255 | measured |
| t1: time to first action p50 | 0.885 ms | 250 | measured |
| t1: time to first action p95 | 7.459 ms | 250 | measured |
| t1: confirmations per request | 0.345 | 255 | measured |
| t1-compound: goal reached | 100.0% (85/85) | 85 | measured |
| t1-compound: time-to-done p50 | 1.473 ms | 85 | measured |
| t1-compound: time-to-done p95 | 19.665 ms | 85 | measured |
| t1-compound: time to first action p50 | 0.915 ms | 85 | measured |
| t1-compound: time to first action p95 | 14.620 ms | 85 | measured |
| t1-compound: confirmations per request | 0.388 | 85 | measured |
| t1-single: goal reached | 100.0% (170/170) | 170 | measured |
| t1-single: time-to-done p50 | 1.205 ms | 170 | measured |
| t1-single: time-to-done p95 | 9.866 ms | 170 | measured |
| t1-single: time to first action p50 | 0.668 ms | 165 | measured |
| t1-single: time to first action p95 | 5.222 ms | 165 | measured |
| t1-single: confirmations per request | 0.324 | 170 | measured |
| t3/realtime: goal reached | 100.0% (250/250) | 250 | synthetic |
| t3/realtime: time-to-done p50 | 0.494 ms | 250 | synthetic |
| t3/realtime: time-to-done p95 | 1.179 ms | 250 | synthetic |
| t3/realtime: time to first action p50 | 0.424 ms | 250 | synthetic |
| t3/realtime: time to first action p95 | 0.820 ms | 250 | synthetic |
| t3/realtime: confirmations per request | 0.320 | 250 | synthetic |
| t3/text: goal reached | 100.0% (250/250) | 250 | synthetic |
| t3/text: time-to-done p50 | 1.094 ms | 250 | synthetic |
| t3/text: time-to-done p95 | 8.396 ms | 250 | synthetic |
| t3/text: time to first action p50 | 0.884 ms | 250 | synthetic |
| t3/text: time to first action p95 | 4.223 ms | 250 | synthetic |
| t3/text: confirmations per request | 0.320 | 250 | synthetic |
| false confirmations (reversible steps the gate asked about) | 2.8% (30/1065) | 1065 | measured |
| irreversible steps allowed without confirmation | 0 | 215 | measured |
| runs that could not be prepared | 0 | - | measured |

- Times are the runner's monotonic clocks: request submitted to goal observed true (time-to-done), and to the first input delivered (time to first action). The fixture's app response is its configured delay, not a real app's.
- Tier 3 rows use a scripted provider with zero network and model time: they measure the client path only and say nothing about a real model.
- The suite does not resolve the request text: each task names its routine. Resolution is measured in the request resolution sections.

#### Failure injection (H10)

Corpus: `crates/reflex-bench/tasks/fixture.json (tier 1 tasks)`. Fault `Drop`: one delivery dropped per run until 50 checks failed. Raw log: `inject.jsonl`.
Informs: H10.

| metric | value | n | basis |
|---|---:|---:|---|
| failed checks | 50 | - | measured |
| recovered by one retry on fresh state | 80.0% (40/50) | 50 | measured |
| escalated | 10 | - | measured |
| irreversible steps retried (D17: must be 0) | 0 | - | measured |

- Only dropped deliveries are injected. Late delivery has an open finding (README).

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

**H10 injection**: `reflex-bench inject` (50 dropped deliveries):

| metric | count |
|---|---|
| failed checks | 50 |
| recovered by one retry | 40 (80%) |
| escalated | 10 |
| irreversible steps retried (D17) | 0 |

The retried-irreversible count is 0 in the log records too.

The 10 failures not recovered, by cause (from the `gate` and
`confirmation` fields of the injected step's record): in all 10 the gate
asked for a confirmation, and D17 retries only a step the gate allowed
without one. 8 are labeled irreversible (6 sends, by button, return, API
call and search; 2 deletes): not retrying them is the rule working. 2 are
labeled reversible: `open-maria-search-return` step 2 (a `return` in the
search field, gate reason `submit:unknown-effect`, the suite's one known
false confirmation) and `type-password` step 0 (typing into a secure field,
reasons `secure-field`, `word:password`). So one retry recovered 40 of the
40 failures it was allowed to retry; the H10 rate of 80% is bounded by the
gate, not by the retry.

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

**A late input is applied twice, and the run reports success.** The cause
is the retry rule D17 in `reflex-act` (`check_and_recover`,
`src/engine.rs`, the `reversible && (unchanged || first_key_lost)` branch):
a state unchanged at the check timeout is read as "the input was lost",
but a delivered input the app has not applied yet leaves the state
unchanged too. The harness (`FlakySink`, which joins its late deliveries
before the end-state check) and the fixture world (which applies typed
text and toggles as a real app does) are not the cause.

Sequence: the step's input is delivered and acknowledged; the app holds
it; the check times out; the fresh state equals the state before the step;
the step is reversible, so the executor sends the input again; the retry's
check passes and the step is `Done`; the app then applies the first input.

Reproduced without timing in `tests/late_delivery.rs`: a sink holds the
input and releases it after the run. `a_late_typed_input_is_retried_and_lands_twice_today`
pins today's sequence (retries 1, deliveries 2, every step `Done`, search
field `MariaMaria`). `a_late_typed_input_is_applied_once` and
`a_late_toggle_is_applied_once` state the correct behaviour and fail today;
they are `#[ignore]`d until the fix lands (`cargo test -p reflex-bench
--test late_delivery -- --ignored`).

`reflex-bench inject --fault late:300` (check timeout 200 ms): 40 of 50
recovered, 8 of them with a wrong end state, all actions that are not
idempotent: `type` (3: `search-maria`, `search-jack-two-results`,
`draft-risky-words`), a toggle `ax_press` (2: `toggle-mute`, `unmute`), a
pixel `click` on the toggle (`pixel-click-mute`), and relative keys
(`delete` in `delete-key-in-search`, `shift+tab` in
`shift-tab-to-search`). Every idempotent retry (open, set, focus, launch,
pressing a row that opens a conversation) ended right.

Suggested fix, in `reflex-act` (a change to D17, the orchestrator's call):
retry only when sending the input twice equals sending it once. Open,
launch, `ax_focus` and `ax_set` qualify. A typed step whose check is
`value(...) == v` on a settable field retries as `ax_set` to `v` instead
of typing again. A toggle press whose check is `value(...) == v` retries
as a set to `v` where the element is settable. `type`, `click`, a toggle
`ax_press` and relative keys (tab, delete, arrows) are otherwise not
retried. The same restriction applies to the `first_key_lost` resend. On
the drop run, 16 of today's 40 recoveries are idempotent by kind (open 10,
`ax_set` 4, `ax_focus` 1, launch 1); the 10 typed steps can keep recovering
through the set; the other 14 (presses, choose, scroll, click) need a
look at each before the H10 rate is quoted again.

## Design

The suite format and the metrics do not depend on the fixture. A target is
`target::Target` (`prepare(&Task) -> Env {sink, source, app, app_map}`).
`fixture::FixtureTarget` is the only implementation, and a real-app target
plugs in there.

## No real input

This crate never builds a real sink. `tests/no_real_input.rs` checks that:

- no source file names the macOS sink, kill switch, Accessibility source,
  `CGEvent`, Keychain, `unsafe` or process spawning;
- the manifest has no platform dependency (`reflex-match` is allowed: the
  results command runs the real matcher on text, with no decision model);
- the only `InputSink` and `Target` implementations are the in-memory
  decorators (`StampSink`, `FlakySink`, `CostSink`) and `FixtureTarget`.

`tests/privacy.rs` checks that the files the runners write, and the files
this crate ships, contain no absolute path and no user name.
