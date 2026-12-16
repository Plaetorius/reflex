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
Every CLI command takes `--file <path>` to use another file. Every file the log
writes (logs, lock files, temp files, the hash salt) has mode `0600`; a file
found with looser bits is set back to `0600` before the next append. Folders
the log creates have mode `0700`; a folder that already exists is left alone.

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
- `record` (one `ActionRecord` per action: the seven clocks, the gate's
  decision, the confirmation, retries) is off by default. Its `kind` is
  `run` (not written), `prepare` (a hidden launch while the user speaks) or
  `undo` (the quit of an unused one); older lines have none and carry the
  interim routine id `prepare` instead, which
  `ActionRecord::effective_kind` reads as `prepare` or, for a quit, `undo`.
  The report counts requests from `requests.jsonl` only, so neither kind
  is ever counted as a request. With
  `LogOptions { record_actions: true, .. }`, actions go to `actions.jsonl` next
  to the request log. Typed text is never written, in any mode
  (`reflex_log::redact_typed`): the text of `Type`, the value of `AxSet`, a
  key that types a character and `Call` arguments under the gate's free-text
  keys (`text`, `body`, `message`, ...) become `<redacted>`, and that text is
  also removed from the check predicate and the error.
- `record_sound` appends one line per spoken request to `sounds.jsonl` beside
  the request log (see "The sound log" below).
- `record_correction` appends one line per request to `corrections.jsonl`
  beside the request log (see "The correction log" below).
- `record_resolution` appends one line per request to `resolutions.jsonl`
  beside the request log (see "The resolution log" below).
- `set_text_logging(false)` (or `with_text_logging(false)`) keeps the log on
  but writes no request text and no slot value, from the next record on:
  requests get an empty text, corrections are not written, sounds lose
  their entity names, actions lose every text but roles and identifiers
  (and their predicate and error), resolutions lose their slot values.
- `RequestLog::off()` is the log switched off. It writes nothing (requests,
  sounds, corrections, actions) and creates no file.
- `Recorder` methods cannot return errors. Failed appends are counted in
  `RequestLog::errors()`; `write_request`, `write_sound`,
  `write_correction` and `write_action` return them.

## The sound log

The data for the sound cache (D34, deferred: nothing here matches sounds) is
`sounds.jsonl` beside the request log. Each line is one spoken request's
`SoundRecord` from `reflex-types`, joined to the request log by `request_id`:

```json
{"request_id":"q42","encoder":"parakeet-tdt-0.6b-v2","routine":"slack.dm","ok":true,"utterance":{"dim":1024,"f32le":"AAA..."},"entities":[{"slot":"contact","entity":"Jack Smith","vector":{"dim":1024,"f32le":"AAA..."}}]}
```

- **Vectors only.** A line holds exactly the fields of `SoundRecord`, which has
  no field for audio or for the transcript. Reading a line back rejects any
  extra field.
- **Compact.** Each vector is written as its dimension plus the base64 of its
  values as little-endian `f32`, not as a JSON number array.
- **Same file discipline as the request log:** an exclusive lock per append,
  one line written at once.
- **Hashed mode** hashes each entity name with the same salt as the requests.
  Routine ids and slot names stay in clear.

Size, measured by the test `bytes_per_request_for_1024_dimensions_and_two_entities`
(`cargo test -p reflex-log --test sounds -- --nocapture`):

- One request with a 1024-dimension encoder and 2 entities: **16,692 bytes**.
- 100 spoken requests a day for a year: **609,258,000 bytes, about 609 MB**.
  There is no size cap yet.

`reflex-log sounds` prints counts only, never vectors:

- all samples and successful samples;
- per encoder, per routine and per entity, the number of samples and of
  successful samples;
- how many routines and entities have at least 10 successful samples. That is
  the eligibility threshold of the sound cache.

Vectors of different encoders are never compared, so the counts are per
encoder.

**Retention.** `reflex-log sounds --prune [--keep N]` (default N = 200) runs
only when you ask, never by itself.

- **What it keeps:** per encoder, a sample stays when it is among the newest N
  of its routine or among the newest N of any of its entities. Samples with no
  routine and no entity form one group of their own. Unreadable lines are kept.
- **How it writes:** through a temp file and a rename, under the exclusive
  lock, so samples the app appends meanwhile are kept.
- **What it brings the size to:** each kept sample is among the newest N of at
  least one group, so after a prune the file holds at most
  N x (routines + entities + 1) samples per encoder, however long you have
  logged. This is a computed upper bound, not a measurement.
  - Assumptions: one encoder, 20 routines, 30 entities, 1024-dimension vectors,
    2 entities per request (16,692 bytes, measured above), N = 200.
  - Then: at most 51 x 200 = 10,200 samples, about **170 MB**
    (170,258,400 bytes).
  - Compared with the 609 MB of a full year at 100 requests a day, a prune at
    the end of that year brings the file to 170 MB or less. Samples count in
    several groups at once, so the real figure is usually lower.

## The resolution log

What each request resolved into (v2 section 12: resolved intents with
slots, retries) is `resolutions.jsonl` beside the request log. Each line is
one request's `ResolutionRecord` from `reflex-types`, joined to the request
log by `request_id`: its intents (routine, verb, app, slots, skipped) and the
retries of its steps. A later line for the same request replaces an earlier
one.

- **Slot values follow the request text.** Slot names and types are always
  kept. In hashed mode, or with text logging off, every value is dropped
  (`ResolutionRecord::without_values`). The record itself never holds the
  value of a secure slot or of an undeclared one.
- **Same file discipline** as the other logs (lock per append, mode 0600).
- **Follows** `RequestLog::off()`. **Deleted by** `forget`.
- **Report:** requests with a record, intents (per request, skipped,
  multi-intent requests), intents per routine (`(none)` for tier 3), how
  often each slot name was filled, retries and requests retried. Never a
  slot value.

In hashed mode the action log also drops every text of the action but roles
and identifiers, and its predicate and error: they can hold slot values.

## The correction log

The record of transcript corrections (D35) is `corrections.jsonl` beside the
request log. Each line is one request's `CorrectionRecord` from `reflex-types`,
joined to the request log by `request_id`. It holds the raw transcript, the
corrected one, each replacement (heard, canonical, rule, confidence, source,
word range) and `undone`.

- **Same file discipline** as the other logs.
- **Follows** `RequestLog::off()`.
- **Deleted by** `forget`.
- **Hashed mode** hashes `raw`, `corrected`, each `heard` and each `canonical`
  with the request salt. Rule, confidence, source and word range stay readable.

**Reviewing corrections in `label`.** When a request has a correction record
(not hashed), `label` shows it after the three usual questions:

```
  heard:     open next j s docs
  corrected: open NextJS docs
  1. "next j s" -> "NextJS" (alias, 0.92)
corrections (enter = all right, w = some wrong, t = type what you meant, s = skip review):
```

- **enter:** every correction was right.
- **`w`:** you give the numbers of the wrong ones, and for each, whether the
  heard text was right.
- **`t`:** you type what you meant; each term's verdict is derived from it.
  A term is right when its words appear in that text, ignoring case and
  punctuation.
- **`s`:** skips the review and keeps any earlier one.
- **Then:** you give how many terms were still wrong without any correction
  touching them.

The review is stored on the request line as `correction_review`.

**What the report says, and what it cannot.** The log sees what the corrector
changed, whether the request succeeded, and whether you undid the correction.
It does not know what you meant. So:

- **Term error rate, before and after correction, on reviewed requests only.**
  - Terms at stake: each corrected span, plus each term you marked as missed.
  - Before: terms wrong in the raw transcript, out of the terms at stake.
  - After: terms wrong in the corrected transcript, out of the same terms.
  - Terms that were right and untouched are not counted, so this is the error
    rate over the terms at stake, not over every word. It is still a fair
    before-and-after comparison.
- **Proxies on all requests, labelled `proxy:` and never shown as error
  rates:**
  - corrections kept (not undone);
  - success of requests with a correction;
  - success of requests where nothing was corrected.
- **Per rule (`alias`, `phonetic`, `fuzzy`):**
  - number of corrections;
  - undo count: the undone correction is the last one of an undone request;
  - success rate: the request succeeded and the correction was not undone,
    over the corrections whose request is in the request log.
- **Other counts:** how many requests had a correction, and the canonical
  terms produced most often (top 10, counts only).

## Privacy

- Request text is your own words. It stays on this machine. Errors and
  warnings never contain it. Only `label`, `tail`, `misses`, `export`, `failures --text`,
  the slowest-ten table and the unmatched-requests list in `report` print it,
  and only to your terminal. The JSON report leaves it out.
- **Outcomes are fixed kinds, never free text.** The report, `tail` and
  `failures` show an outcome only if it is one of the known kinds (the list in
  `reflex_log::outcomes::KNOWN_OUTCOMES`, the same as reflex-act's and
  reflex-app's), `unknown` when the record has none (records from before the
  field existed), and `other` for anything else. A stray string is never
  printed.
- **A voice vector can identify a speaker.** The encoder vectors in
  `sounds.jsonl` are a voiceprint of sorts, even without audio. They stay on
  this machine, follow the log's on/off switch, are never part of a tier 3
  request, and are deleted with the log (`reflex-log forget`).
- **Deleting everything:** `reflex-log forget` deletes `requests.jsonl` and
  everything kept beside it: `sounds.jsonl`, `corrections.jsonl`,
  `resolutions.jsonl`, `actions.jsonl` and the hash salt. It asks for `yes` first, or takes `--yes`. Writers that append later
  start new, empty files.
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
| `label` | Asks about each unlabeled request, hand-captured or handled by the app, and lets you review its transcript corrections. |
| `label --all` | Walks every request so wrong labels can be corrected. |
| `relabel <id>...` | Labels the requests with these ids again (ids from `export`, `tail` or the report). |
| `report [--json]` | H1 and H2; what the app did: per tier and per route, success rate and median and p95 time-to-done and time-to-first-action, the slowest ten, the tier 3 count; transcript corrections: per rule, the term error rate on reviewed requests, and proxies. |
| `misses` | Requests the app sent to tier 3, grouped and most frequent first: the candidates for new hand-written routes. |
| `failures [-n N] [--text]` | The last N failed requests (default 20), newest first: time, tier, routine, outcome, id (the JSON form of `recent_failures` also carries the route). Real runs only: dry runs and successes never appear. No request text unless `--text`. |
| `tail [-n N] [--no-follow]` | Prints the last N requests (default 10), then each new one as it arrives, until Ctrl-C. |
| `sounds [--prune [--keep N]]` | Counts of the sound log: samples, successful samples, per routine and per entity, and how many reach 10 successful samples. Never prints vectors. `--prune` keeps the newest N (default 200) per routine and per entity. |
| `forget [--yes]` | Deletes the request log, `sounds.jsonl`, `corrections.jsonl`, `resolutions.jsonl`, `actions.jsonl` and the hash salt. Asks first without `--yes`. |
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
reflex-log failures -n 10
reflex-log export > backup.jsonl
reflex-log sounds
reflex-log sounds --prune --keep 200
reflex-log forget
reflex-log --file /tmp/try.jsonl report            # any command on another file
```

`tail` prints one line per request. For an app request the line shows the
time, the tier, the route, the time-to-done (or `not done`), and `ok`,
`dry run` or `FAILED <outcome>`, then the text. A dry run is never shown as
failed.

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

- **Dry runs** (the app planned but sent no input) are counted on their own
  line. They are never failures and never enter the success rate, the
  latency percentiles or the slowest ten. Everything below counts real runs.
- Success rate, and the number of requests whose goal was never observed.
- How many requests fell through to tier 3. `misses` lists them.
- **Confirmations**: the total over real runs, confirmations per task, and
  the share of runs that asked. From your labels: the false-confirmation
  rate (runs labeled reversible that asked, over runs labeled reversible;
  the gate's target is under 5%) and the missed irreversible runs (labeled
  irreversible, acted, never asked).
- Per tier that handled the request, and per route: requests, ok%, and the
  median and p95 of time-to-done and of time-to-first-action, in ms.
  Percentiles use the nearest-rank method, so the median of an even count is
  the lower middle sample.
- Time-to-done percentiles and the slowest ten use real runs that succeeded
  only.
- The ten slowest requests by time-to-done, with id, tier, route and outcome.
  The table shows their text; the JSON does not.
- **Outcomes**: one row per outcome kind with its count and share of all
  requests, then the counts among real runs, dry runs, typed, spoken, and
  requests with no source recorded. Old records without an outcome count as
  `unknown`.
- **Top failing routines** (ten at most): real failed runs per routine (or
  `(none)`), with the outcome kinds behind them.
- **Requests with no match**: the count of `no_match` outcomes. The text
  report then lists the unmatched requests, grouped, under a heading marking
  them local only; the JSON keeps only the count.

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
