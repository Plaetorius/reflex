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
  [--apps ...] [--routines ID_SUFFIX,...] [--map] [--slot NAME=VALUE] [--routes 0,1] [--runs 3] [--budget-ms MS] [--max-nodes N] \
  [--dump] [--real] [--tag NAME] --i-understand-this-drives-real-apps

# one read-only verdict, for reflex-bench compare run --check-cmd
CARGO_TARGET_DIR=target/reflex-trials cargo run -p reflex-trials -- check \
  --app BUNDLE_ID_OR_KEY --predicate PREDICATE [--budget-ms MS] [--max-nodes N] \
  --i-understand-this-drives-real-apps
```

`check` never posts input, never launches or brings an app forward; a
secure field's value is never read, so a predicate on one is unknown. It
answers in steps and stops at the first that decides: a targeted read that
stops once the named elements are found (`reflex-ax`'s `quick_eval`, for
the predicates it supports); then one snapshot judged whole; then, if that
is unknown, the same snapshot judged on the front window only (the app
element, every window as a bare node, and the front window's subtree), so a
cut in the menu bar or another window no longer leaves it unknown. An
element outside the front window then counts as absent. It reads with
raised limits by default (20000 nodes, 10 s); `--max-nodes` and
`--budget-ms` change them and can sit in the bench's `--check-cmd`
template. It prints one word and exits 0 when the predicate holds, 1 when
it does not, 3 when a partial read cannot tell, 2 on an error (bad
predicate, app not running, no permission).

`observe`, `act` and `check` refuse to start without
`--i-understand-this-drives-real-apps`. `act --real` also refuses when the
login window is in front (`lsappinfo front`), that is, when the screen is
locked.

A trial routine may carry two keys that only this runner reads (the store's
parser ignores them):

- `before`: one step run through the same executor before each run, after
  the route's own launch step, so the goal does not already hold when the
  routine starts (a Calendar view routine first switches to another view and
  waits for that view's mark). It is reported apart and never counted in
  time-to-done. A run whose goal still holds after it is reported as
  `not_exercised_goal_holds_after_before`; one whose `before` fails as
  `before_failed`. Neither counts as passed.
- `poll`: predicates read every 50 ms through the reader during the run and
  for 3 s after it. Each run records how long after the last delivery each
  first read true (negative: it already held before the press).

With `--dump`, a Calendar run 1 prints the window outline and the toolbar,
radio group and tab group subtrees, shape only; a value is shown only when it
is exactly `0` or `1`. `--dump` prints a shape-only tree to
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

Calendar views with `before` (2026-12-15, three runs per route, Calendar was
already running and was left running). Time-to-done excludes `before`.

| routine | route | ok/runs | time-to-done (ms) | menu mark first `1` (ms after delivery) | tab button first `1` (ms) |
|---|---|---|---|---|---|
| view_day | menu (AX press) | 2/3 (run 1: `before_failed`) | 1031, 1041 | 932, 936 | 58, 57 |
| view_day | `cmd+1` | 3/3 | 164, 184, 194 | 73, 74, 92 | 73, 74, 92 |
| view_week | menu (AX press) | 3/3 | 545, 984, 1044 | 431, 882, 926 | 48, 45, 41 |
| view_week | `cmd+2` | 3/3 | 156, 165, 167 | 123, 60, 62 | 53, 60, 62 |
| view_month | menu (AX press) | 3/3 | 1065, 1067, 1069 | 900, 902, 903 | 81, 80, 80 |
| view_month | `cmd+3` | 3/3 | 224, 232, 245 | 60, 76, 98 | not polled |
| view_year | menu (AX press) | 3/3 | 1215, 1219, 1221 | 952, 953, 954 | not polled |
| view_year | `cmd+4` | 3/3 | 277, 277, 385 | 132, 133, 162 | not polled |

The AX press on a View menu item blocks for about 900 ms (the app's reply
time) while Calendar redraws; the toolbar's view switcher
(`TabGroup#views-switcher`, `RadioButton#<view>-button`, value `1` when
selected) reads `1` within about 40 to 90 ms of the press, while the menu
mark only reads `1` once the press returns. The menu mark also never reached
`1` while Calendar had no window (17 runs of the first attempt, before the
`before` step ran after the launch step).

Re-run with the view switcher button as the goal and step check
(`results/act-calendar-views-tab.json`, same day, same conditions): every
run acted, no retries, no late passes.

| routine | menu (AX press): ok/runs, time-to-done median (ms) | keyboard: ok/runs, time-to-done median (ms) |
|---|---|---|
| view_day | 3/3, 158 | 3/3, 173 |
| view_week | 3/3, 149 | 3/3, 154 |
| view_month | 3/3, 221 | 3/3, 197 |
| view_year | 3/3, 337 | 3/3, 275 |

In this run the AX press did not block for 900 ms (dispatch about 17 ms),
so that delay is not explained. The menu mark often read `1` before the
press was delivered (about -45 ms), so it is not a reliable check.

## Map trials

`act --map` runs the routines of `maps/<app>.yaml` instead of the trial
file, as `shadow` (the executor refuses an `active` routine that has not
earned promotion in use) and with `frontmost(<app key>)` rewritten to the
bundle id the runner reads trees under. `trials/<app>-map.yaml` holds the
runner-only keys for them by routine id: `before`/`after` (one step or a
list), `expect_modal` (the routine leaves a sheet or palette open) and
`poll`. Slots come from `--slot NAME=VALUE`; any other slot gets the run's
marker line. Return in a palette, switcher or date field, and Notes'
Control-Command-S, are approved (the gate asks for each) and reported. A run
in which no step after the launch delivered input is reported
`not_exercised_nothing_delivered`, never as passed.

`--open-first` brings the app forward with `open -b <bundle id>` before a run
when it is not in front (reported on stdout): the executor's own activation
lost to whatever app the person was using. `--find-roles R1,R2` prints the
shape-only path to every node of those roles (observe, or after each act
run).

## Removing this run's artifacts

At the end of `act --real` the runner removes what that run created and
marked, and nothing else (D29, with the exception the human asked for):

- Obsidian: in each vault Obsidian's own config marks open, a `.md` file
  created after the run started whose name, or whole content (one trailing
  newline allowed), is exactly one of the run's marker lines
  (`Reflex trial <13 digits>`), or an empty `Untitled*.md` created after the
  run started, or an empty `YYYY-MM-DD.md` (a daily note the run opened)
  created after the run started. Each is moved to `~/.Trash` (renamed if the name is taken),
  never unlinked. Dot folders are not entered.
- Notes: a note whose whole text is exactly one of the run's marker lines,
  deleted through AppleScript (Notes moves it to Recently Deleted); one
  already in Recently Deleted is not touched.

Every other new file is counted and left. The output and the results file
list the reason and the marker of each item, never a path.
`--keep-artifacts` skips this step. The reasons also say where Obsidian put
the text: `MarkerContentUntitled` (the body of an Untitled note) or
`MarkerName` (the note's title).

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
