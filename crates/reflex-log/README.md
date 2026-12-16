# reflex-log

The local request log of Reflex. It records every request: the ones the
running app handled (the tier that handled it, the route used,
time-to-done, time-to-first-action, success or failure) and the ones you
capture by hand. A CLI labels them, reports on them and follows the log live.

The report answers two hypotheses before the rest of Reflex is trusted:

- **H1**: 60% or more of your requests resolve at tier 1 (reflex: an exact
  routine trigger) or tier 2 (decide: a small local model picks among known
  options) after two weeks. Kill criterion: under 30%.
- **H2**: the matcher fires the wrong routine under 1% of the time (kill: over
  3%). This crate collects H2's inputs (which routine each request maps to).
  The 200-utterance, 40-routine harness that measures H2 lives in
  `reflex-match` (WP7).

Nothing leaves the machine. The crate has no network code.

## Storage

One JSONL file, by default
`~/Library/Application Support/Reflex/logs/requests.jsonl`. The home directory
is resolved at run time, and no absolute path is ever written into a record.
Every CLI command takes `--file <path>` to use another file. The file and its
directory are created on first write, with mode `0600`.

Each line has a `kind`:

- `captured`: a request you added by hand. A line with no `kind` is read as
  `captured`, so files from earlier versions stay readable.

  ```json
  {"kind":"captured","id":"r18f1...","ts":"2026-12-15T09:00:00.000Z","source":"voice","text":"dm jack I'm late","label":null}
  ```

- `run`: a request the app handled. It is the app's `RequestRecord` from
  `reflex-types`, with `kind`, `ts` (the end of the request, UTC) and `label`
  added. No other field is added.

  ```json
  {"kind":"run","ts":"2026-12-15T09:00:00.000Z","label":null,"request_id":"q42","request":"dm jack I'm late","tier":"reflex","routine":"slack.dm","app":"slack","route":"slack.dm#url","request_end_unix_ms":1765789200000,"first_action_unix_ms":1765789200120,"done_unix_ms":1765789200410,"steps_run":2,"steps_skipped":0,"confirmations":0,"ok":true}
  ```

`label` is `null` until you label the request. `tier` is `reflex`, `decide` or
`plan` (`reflex_types::Tier`).

Earlier versions kept the hand-captured log at
`~/Library/Application Support/Reflex/requests.jsonl`. The first CLI command
that uses the default location moves that file to the new place. If both
files exist, the CLI warns and prints the command that merges them.

How the file is written:

- A sidecar lock file (`.requests.jsonl.lock`) coordinates writers:
  - Each append takes it exclusively, opens the log afresh and writes the
    whole line in one call. Appends from several threads or processes never
    interleave inside a line.
  - Reading takes the lock shared, so a reader never sees half a line.
  - Labeling rewrites the file through a temp file and a rename, holding the
    lock from reading the file to the rename. Lines the app appends while you
    label are kept, and no append can land on the file being replaced.
- A line that is not a valid record is reported by line number on stderr
  (`warning: line 3 skipped: invalid JSON at column 12 (the line is kept in the file)`),
  never with its content. It is counted in the report and kept verbatim on
  rewrite.

## The app's recorder

`RequestLog` implements `reflex_types::Recorder`. The app creates one and
shares it between threads:

```rust
use reflex_log::{LogOptions, RequestLog};
let log = RequestLog::open_default(LogOptions::from_env())?;
// executor: recorder.record_request(&request_record);
```

- `record_request` appends one `run` line per request.
- `record` (one `ActionRecord` per action) is off by default. With
  `LogOptions { record_actions: true, .. }`, actions go to `actions.jsonl` next
  to the request log. Action records hold the actions as rendered, which can
  include typed text; the caller redacts secure fields.
- `Recorder` methods cannot return errors. Failed appends are counted in
  `RequestLog::errors()`; `write_request` and `write_action` return them.

## Privacy

- Request text is your own words. It stays on this machine. Errors and
  warnings never contain it. Only `label`, `tail`, `misses`, `export` and the
  slowest-ten table in `report` print it, and only to your terminal. The JSON
  report leaves it out.
- **Hashed mode** (off by default): set `REFLEX_LOG_HASH=1` (read by
  `LogOptions::from_env()` and by `add` and `capture`), or set
  `hash_requests: true` in `LogOptions`.
  - Each request is stored as `sha256:<hex>`: the hash of a per-install random
    salt plus the request, after trimming, lowercasing and collapsing spaces.
  - The salt sits in `.request-hash-salt` beside the log (mode 0600).
  - Identical requests still group together in `misses`. Labeling is
    impractical, because you see hashes, so leave it off during the H1 study.
  - In hashed mode the action log also hashes the request and redacts the
    text of typing actions.
  - Hashing protects a copied log file, not a compromised machine: whoever has
    the salt can test guesses.

## Commands

Build with `cargo build -p reflex-log --release`. The binary is
`target/release/reflex-log`.

| Command | What it does |
|---|---|
| `add <text>...` | Records one typed request by hand. Words are joined with spaces. |
| `capture [--source voice\|typed]` | Records one request per stdin line until EOF. Blank lines are skipped. Default source `typed`. |
| `label` | Asks about each unlabeled request, hand-captured or handled by the app. |
| `label --all` | Walks every request so wrong labels can be corrected. |
| `relabel <id>...` | Labels the requests with these ids again (ids from `export`, `tail` or the report). |
| `report [--json]` | H1 and H2, and what the app did: per tier and per route, success rate and median and p95 time-to-done and time-to-first-action; the slowest ten; the tier 3 count. |
| `misses` | Requests the app sent to tier 3, grouped and most frequent first: the candidates for new hand-written routes. |
| `tail [-n N] [--no-follow]` | Prints the last N requests (default 10), then each new one as it arrives, until Ctrl-C. |
| `export` | All records as JSONL on stdout. |
| `help` | Usage. |

Examples:

```sh
reflex-log add open slack and dm jack
reflex-log add -- -5 degrees on the thermostat     # text starting with '-' goes after --
reflex-log capture                                 # type one request per line, Ctrl-D to end
my-transcriber | reflex-log capture --source voice
reflex-log tail                                    # watch the app while you try things
reflex-log label
reflex-log label --all
reflex-log relabel q42
reflex-log report
reflex-log report --json > report.json
reflex-log misses
reflex-log export > backup.jsonl
reflex-log --file /tmp/try.jsonl report            # any command on another file
```

`tail` prints one line per request. For an app request the line shows the
time, the tier, the route, the time-to-done (or `not done`), `ok` or `FAILED`,
and the text.

### Labeling

For each request, `label` shows the time, the source and the text. For an
app request it also shows what the app did (`app: tier 1, route slack.dm#url,
ok, done in 410 ms`). Then it asks:

1. `tier (1/2/3, s = skip, q = quit)`: the cheapest tier that would resolve it.
   1 = a fixed trigger phrase would catch it exactly; 2 = a small local model
   choosing among known routines and contacts would get it; 3 = it needs a
   cloud LLM to write a plan.
2. `routine id`: for example `slack.dm`. Leave it empty when there is none
   (common for tier 3). Ids have no spaces.
3. `reversible (y/n)`: could the action be undone?

Invalid answers are asked again. Each label is saved as soon as it is
complete. `q` or end of input stops; the request in progress is not saved.
With `label --all` and `relabel`, the current label is shown first; a new
answer replaces it and `s` keeps it. Answers are read from stdin, so you can
pipe them in.

### Report

From your labels:

- **H1**: labeled requests at tier 1 or 2 over all labeled requests, as
  `numerator/denominator = percent`.
- Under 20 labeled requests it prints `not enough data` next to the counts.
  From 20 on it states the verdict: `supported` (60% or more), `not supported`
  (30% up to under 60%), or `killed` (under 30%).
- Labeled requests per tier, per routine, with no routine, and the number of
  distinct routines (H2 inputs). The reversible share.

From the app's run records:

- Success rate, and the number of requests whose goal was never observed.
- How many requests fell through to tier 3. `misses` lists them.
- Per tier that handled the request, and per route: requests, ok%, and the
  median and p95 of time-to-done and of time-to-first-action, in ms.
  Percentiles use the nearest-rank method, so the median of an even count is
  the lower middle sample.
- The ten slowest requests by time-to-done, with id, tier, route and outcome.
  The table shows their text; the JSON does not.

Overall: counts by source (voice, typed, app), the first and last timestamps,
and the number of distinct UTC days.

`--json` prints the same numbers. Exit codes: 0 success, 1 error, 2 usage error.

## Tests

From the workspace root:

```sh
CARGO_TARGET_DIR=target/reflex-log cargo test -p reflex-log
CARGO_TARGET_DIR=target/reflex-log cargo clippy -p reflex-log --all-targets -- -D warnings
cargo fmt -p reflex-log -- --check
```

The tests use temp files and temp `HOME` directories only. Several run the built binary
end to end.

## How to run the one-week study

The goal is one honest week of your real requests, labeled, so the report can
say whether H1 holds before the rest of Reflex is trusted.

**Every day, as you go.** Requests you give the Reflex app are logged by the
app itself. For anything you do without the app, log it right away, before
doing it by hand: `reflex-log add <what you want>`, or keep a terminal open on
`reflex-log capture` and type one request per line. If you dictate, pipe the
transcript into `reflex-log capture --source voice`. Do not filter: small, odd
and failed requests all count. Write them the way you would say them to an
assistant. `reflex-log tail` in a spare terminal shows each request as it
lands.

**Every evening, about five minutes.** Run `reflex-log label` while you still
remember the context.

- Be strict about tier 1. Say 1 only if a fixed trigger phrase would have
  caught the request exactly.
- Say 2 if a small model choosing among routines you would plausibly have
  would get it right.
- Otherwise say 3.
- Use the same routine id every time for the same action (`slack.dm`,
  `finder.open`, `mail.reply`). The H2 inputs depend on it.
- Fix mistakes with `reflex-log label --all` or `reflex-log relabel <id>`.

**After seven days.** Run `reflex-log report`, then save the numbers with
`reflex-log report --json > h1.json`. `reflex-log misses` lists what the app
had to send to tier 3: the first routes worth writing by hand.

- Check that the date range spans seven days and that at least 20 requests are
  labeled. The verdict needs 20 and is more trustworthy with many more.
- H1 is supported at 60% or more at tier 1 or 2. It is killed under 30%.
  Anything in between means not supported yet; another week may decide it.
- H2 (wrong routine under 1%, kill over 3%) is not measured here. The routine
  counts, and the real phrasings from `reflex-log export`, are the material for
  its 200-utterance set in `reflex-match`. `export` prints your private
  requests, so keep its output on this machine.

Days are counted in UTC, so a late-evening request west of UTC counts on the
next day.
