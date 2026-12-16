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
retried irreversible step is found, or when `routes` does not end with the
faster route first. 2 on a usage or I/O error.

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

Under `--fault late:MS`, the input arrives after the check timed out. D17's
"state unchanged" test then reads the late input as lost, the executor
retries, and the effect is applied twice. `retried, then end state failed`
counts these cases.

## Design

The suite format and the metrics do not depend on the fixture. A target is
`target::Target` (`prepare(&Task) -> Env {sink, source, app, app_map}`).
`fixture::FixtureTarget` is the only implementation, and a real-app target
plugs in there.

## No real input

This crate never builds a real sink. `tests/no_real_input.rs` checks that:

- no source file names the macOS sink, kill switch, Accessibility source,
  `CGEvent`, Keychain, `unsafe` or process spawning;
- the manifest has no platform dependency;
- the only `InputSink` and `Target` implementations are the in-memory
  decorators (`StampSink`, `FlakySink`, `CostSink`) and `FixtureTarget`.

`tests/privacy.rs` checks that the files the runners write, and the files
this crate ships, contain no absolute path and no user name.
