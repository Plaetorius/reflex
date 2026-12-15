# reflex-log

A small local logger for the requests you speak or type, with a labeling CLI
and a report. It tests two hypotheses before the rest of Reflex is trusted:

- **H1**: 60% or more of your requests resolve at tier 1 (reflex: an exact
  routine trigger) or tier 2 (decide: a small local model picks among known
  options) after two weeks. Kill criterion: under 30%.
- **H2**: the matcher fires the wrong routine under 1% of the time (kill: over
  3%). This crate collects H2's inputs (which routine each request maps to).
  The 200-utterance, 40-routine harness that measures H2 lives in
  `reflex-match` (WP7).

Nothing leaves the machine. The crate has no network code.

## Storage

One JSONL file, by default `~/Library/Application Support/Reflex/requests.jsonl`.
Every command takes `--file <path>` to use another file. The file and its
directory are created on first write, with mode `0600`.

Each line is one record:

```json
{"id":"r18f1...-77e1-0","ts":"2026-12-15T09:00:00.000Z","source":"voice","text":"dm jack I'm late","label":{"tier":"reflex","routine":"slack.dm","reversible":false}}
```

`label` is `null` until you label the request. `tier` is `reflex`, `decide`
or `plan` (`reflex_types::Tier`). `ts` is UTC, ISO 8601.

- Each append writes one whole line in a single write call on a file opened in
  append mode, so concurrent appenders do not interleave inside a line.
- Labeling rewrites the file through a temp file and a rename. Lines appended
  by another process while you label are kept. If the file is replaced
  outright, the rewrite stops and writes nothing.
- A line that is not a valid record is reported by line number on stderr
  (`warning: line 3 skipped: invalid JSON at column 12 (the line is kept in the file)`),
  never with its content. It is kept verbatim on rewrite.

Errors and warnings never contain request text. Only `label` (the prompt) and
`export` print requests, to your own terminal.

## Commands

Build with `cargo build -p reflex-log --release`. The binary is
`target/release/reflex-log`.

| Command | What it does |
|---|---|
| `add <text>...` | Records one typed request. Words are joined with spaces. |
| `capture [--source voice\|typed]` | Records one request per stdin line until EOF. Blank lines are skipped. Default source `typed`. |
| `label` | Asks about each unlabeled request. |
| `label --all` | Walks every request so wrong labels can be corrected. |
| `relabel <id>...` | Labels the requests with these ids again (ids come from `export`). |
| `report [--json]` | The H1 and H2 numbers, as a table or as JSON. |
| `export` | All records as JSONL on stdout. |
| `help` | Usage. |

Examples:

```sh
reflex-log add open slack and dm jack
reflex-log add -- -5 degrees on the thermostat     # text starting with '-' goes after --
reflex-log capture                                 # type one request per line, Ctrl-D to end
my-transcriber | reflex-log capture --source voice
reflex-log label
reflex-log label --all
reflex-log relabel r18f18bdae817fc60-77e1-0
reflex-log report
reflex-log report --json > h1.json
reflex-log export > backup.jsonl
reflex-log --file /tmp/try.jsonl report            # any command on another file
```

### Labeling

For each request, `label` shows the time, the source and the text, then asks:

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

The report shows:

- **H1**: labeled requests at tier 1 or 2 over all labeled requests, as
  `numerator/denominator = percent`.
- Under 20 labeled requests it prints `not enough data` next to the counts.
  From 20 on it states the verdict: `supported` (60% or more), `not supported`
  (30% up to under 60%), or `killed` (under 30%).
- Counts per tier, per routine, requests with no routine, and the number of
  distinct routines (H2 inputs).
- The reversible share, counts by source, the first and last timestamps, and
  the number of distinct UTC days.

`--json` prints the same numbers. Exit codes: 0 success, 1 error, 2 usage error.

## Tests

From the workspace root:

```sh
CARGO_TARGET_DIR=target/reflex-log cargo test -p reflex-log
CARGO_TARGET_DIR=target/reflex-log cargo clippy -p reflex-log --all-targets -- -D warnings
cargo fmt -p reflex-log -- --check
```

The tests use temp files only. Several run the built binary end to end.

## How to run the one-week study

The goal is one honest week of your real requests, labeled, so the report can
say whether H1 holds before the rest of Reflex is trusted.

**Every day, as you go.** Each time you want the computer to do something,
log it right away, before doing it by hand. Use `reflex-log add <what you
want>`, or keep a terminal open on `reflex-log capture` and type one request
per line. If you dictate, pipe the transcript into
`reflex-log capture --source voice`. Do not filter: small, odd and failed
requests all count. Write them the way you would say them to an assistant.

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
`reflex-log report --json > h1.json`.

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
