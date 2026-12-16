# reflex-trials

Real-app trials of Reflex (D29, narrowed by D30). They check whether the
accessibility reader (`reflex-ax`), the executor (`reflex-act`) and the gate
(`reflex-gate`) still hold up on apps we did not write. The apps are
**Notes** (`com.apple.Notes`), **Obsidian** (`md.obsidian`, Electron) and
**Calendar** (`com.apple.iCal`, added by the human on 2026-12-15), plus this
crate's own copy of the fixture for comparison.

A browser trial (Brave) is **deferred at the human's request**. No browser
appears in the code.

## What it does

- `observe` (phase 1, read-only). For each app: launch it hidden by bundle id
  if it is not running, take N `MacAx` snapshots, listen to its events while
  idle, evaluate fixed structural probes, then quit it if the trial launched
  it. It reports snapshot time, node counts per snapshot, depth, roles, the
  unlabeled share, secure fields, web areas, cap hits, `frontmost` and window
  title presence, events, and probe outcomes.
- `act` (phase 2). Runs the trial routines in `trials/*.yaml`. They load
  through reflex-store's parser as bundled files; they are not app maps and
  are not in `maps/`. Every route runs separately through the real
  `Executor`, `WordGate`, `EventChecker` and `MacKillSwitch`, in drive mode.
  Each run types one marked line, `Reflex trial <unix ms>`, into a note the
  run itself created. The confirmer declines by default and records what the
  gate asked. Before acting, the runner refuses a run whose new-note check
  already holds: amendment 2 would skip that step, and the typing would then
  land in an existing note. After each run it stops everything if a sheet,
  dialog or alert appeared, or if another app is in front. At the end it
  quits only the apps it launched, and brings back the app that was
  frontmost before.
- `validate`. Loads the trial files and lists routines and routes. It
  touches no app.

## Privacy is built in

Everything printed or saved goes through `shape.rs`. A node is reduced to:

- role and subrole, filtered to safe tokens;
- has-title yes/no and a title length bucket;
- has-value yes/no;
- enabled, focused and secure flags, and its child count.

An identifier is kept only when all of these hold:

- it looks like a developer constant;
- it equals no text shown in the tree;
- it contains no shown text of four or more characters;
- it is not a lowercase constant with a capitalized segment appended (the
  shape of `prefix-<SomeName>`).

That last rule was added after Calendar showed menu identifiers built from
the user's calendar names. Those results were deleted before anything else
was saved.

Run results hold kinds, counts, durations, gate rule names and our own
action kinds. They never hold an error message or a check explanation, since
both may quote on-screen text. `report::save` refuses any text with an
absolute home or temporary path. The tests in `tests/privacy_and_pipeline.rs`
build a tree full of titles, values, a description, a window title and
name-derived identifiers, and assert that none of it reaches the shape dump,
the statistics, a saved observation or the tables.

## How to run

```sh
# default tests: no real app, no permission, no network
CARGO_TARGET_DIR=target/reflex-trials cargo test -p reflex-trials
CARGO_TARGET_DIR=target/reflex-trials cargo run -p reflex-trials -- validate

# this crate's own fixture copy (plan rule 11), needed for the fixture rows
crates/fixture-app/scripts/bundle.sh target/reflex-trials

# phase 1, read-only
CARGO_TARGET_DIR=target/reflex-trials cargo run -p reflex-trials -- observe \
  [--apps fixture,notes,obsidian,calendar] [--snapshots 10] [--interval-ms 300] \
  [--idle-secs 3] [--budget-ms MS] [--max-nodes N] [--dump] [--tag NAME] \
  --i-understand-this-drives-real-apps

# phase 2: a dry run unless --real
CARGO_TARGET_DIR=target/reflex-trials cargo run -p reflex-trials -- act \
  [--apps ...] [--routes 0,1] [--runs 3] [--budget-ms MS] [--max-nodes N] \
  [--dump] [--real] [--tag NAME] --i-understand-this-drives-real-apps
```

`observe` and `act` refuse to start without
`--i-understand-this-drives-real-apps`. `--dump` prints a shape-only tree to
stdout. Results go to `results/*.json`; each file records the command that
produced it.

## Results (Apple M4, this machine, 2026-12-15)

Phase 1. Command: `observe --snapshots 10 --interval-ms 300` (Calendar:
`--interval-ms 1000`). Default `MacAx` limits: 3000 nodes, depth 40, 2 s
budget.

| app | ready ms | snap p50 ms | snap p95 ms | nodes per snapshot | depth | unlabeled | web area | cap hit | AXFrontmost / system frontmost | idle events |
|---|---|---|---|---|---|---|---|---|---|---|
| fixture | 757 | 8.6 | 51.9 | 72 to 73, then 41 | 6 | 24% | no | none | no / no | AppActivation 2 |
| notes | 2710 | 2002.7 | 2005.9 | 755 to 2511, varying | 8 | 22% | no | **time, every snapshot** | no / no | ValueChanged 1 |
| obsidian | 916 | 52.5 | 129.2 | 159 to 161, then 837 to 922 | 19 | 45% | yes | none | **yes / no** | AppActivation 4 |
| calendar | 477 | 46.9 | 51.3 | 199 (splash window only) | 6 | 11% | no | none | no / no | none |

Notes with raised limits (`observe --apps notes --snapshots 3 --budget-ms
30000 --max-nodes 20000`) gave a whole tree of 4430 nodes, p50 3445 ms. Its
single editor `TextArea` comes after a note table of about 4000 nodes. Under
the default limits the editor and the menu bar are never read.

Phase 2. Drive mode, three runs per route, each run once (plan rule 12). The
time-to-done figures are in milliseconds.

| app | route | ok/runs | time-to-done (ms) | first action (ms) | confirmations | late check passes | limits |
|---|---|---|---|---|---|---|---|
| fixture | `cmd+k` > type | 3/3 | 73, 129, 301 | 37 to 124 | 0 | 0 | default |
| fixture | `ax_focus` > `ax_set` | 3/3 | 70, 75, 78 | 45 to 53 | 0 | 0 | default |
| obsidian | `cmd+n` > type | 3/3 | 655, 919, 1496 | 35 to 154 | 0 | 0 | default |
| obsidian | File > New note (AX press) > type | 3/3 | 668, 730, 940 | 31 to 218 | 0 | 0 | default |
| notes | `cmd+n` > type | 1/2, stopped | 77188 | 5815, 7349 | 0 | 3 | 10 s budget, 20000 nodes |
| notes | New Note menu (AX press) > type | not run | | | | | |
| calendar | bring forward | 0/1, stopped | | 328 | 0 | 0 | default |

Each Notes and Calendar stop came from limit 7: after the run, the app that
had been frontmost before the trial was in front again.

## Trial artifacts left on the machine

All are marked by a line starting `Reflex trial ` followed by a 13-digit Unix
millisecond time from 2026-12-15:

- Obsidian: 6 new notes (`Untitled`, `Untitled 1`, …) whose body is the
  marked line.
- Notes: 2 new notes holding the marked line. One more new note may exist,
  empty: run 2 of the second Notes run delivered `cmd+n`, and its check
  failed before the typing step.
- Calendar: nothing. No event was written.

## Tests

`cargo test -p reflex-trials` covers several things, none of which touches a
real app:

- the shape filter and the length buckets;
- the confirmer, which declines, records rule names only, and approves only
  listed steps;
- every probe parsing, and no browser being in scope;
- the privacy tests above;
- every trial file loading without a fatal issue, with no `click` and no
  `quit` step;
- one trial run end to end through the real `Executor`, `WordGate` and
  `EventChecker`, in dry run on the headless fixture.
