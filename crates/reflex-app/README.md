# reflex-app

The `reflex` binary (the Rust engine) and Reflex.app (a thin Swift menu-bar
shell around it).

- `src/session.rs`: the UI-free `Session`. It owns the store, matcher,
  executor, gate, checker, recorder, and the optional transcriber and fallback
  planner. Inputs go in (typed request, talk key down and up, transcript
  events) and UI events come out (status, live partial, intended outcome,
  question, steps). The whole crate is synchronous: threads, channels and
  cancel tokens, no async.
- `src/cli.rs`: the command line.
- `src/serve.rs` and `src/protocol.rs`: `reflex serve`, the engine as a
  child process of the shell, speaking JSON lines on stdin and stdout.
- `swift/`: the menu-bar shell (SwiftPM, no Xcode project). It holds no
  logic: no matching, no gate, no routes.
- `scripts/bundle.sh`: builds all of it into `Reflex.app`.

Dry run is the default everywhere. No telemetry. This crate makes no network
calls. The fallback's transport lives in `reflex-plan`, behind the
`anthropic` feature.

## Commands

```sh
export CARGO_TARGET_DIR=target/reflex-app
cargo build -p reflex-app                       # add --features anthropic for the fallback transport
R=target/reflex-app/debug/reflex

$R run "open notes"                    # dry run: prints the intended outcome and what would happen
$R --real run "open notes"             # delivers real input (Esc twice stops)
$R --target fixture run "open the fixture conversation with maria garcia"
                                       # the headless fixture world in memory; no real app is touched
$R repl                                # one typed request per line
$R routes                              # sources, counts, skipped files and why, the routines
$R routes --all                        # also the generated "open <app>" routines
$R apps                                # installed apps and their bundle ids
$R doctor                              # permissions, fallback key present (never printed), spend,
                                       # speech helper and models, where the files are
$R serve                               # the engine for Reflex.app (see the protocol below)
```

Every request ends with exactly one request record (tier, routine, route,
time-to-done, ok). The CLI prints it. On this Mac it goes to the request log
(`reflex-log`). A fixture run is not logged.

`--pin APP=PID` and `--pin-bundle APP=PATH` limit an app id to one process
or one bundle copy. They are for live tests on your own copy of the fixture
(docs/PLAN.md, rule 11).

No route needs to be written for "open X". The store generates an "open"
routine for every installed app from its bundle id, so `reflex run "open
notes"` works as it comes.

## The menu-bar app

```sh
crates/reflex-app/scripts/bundle.sh            # release build of engine, shell and speech helper
open target/reflex-app/Reflex.app
```

`bundle.sh` installs nothing. To install, run
`cp -R target/reflex-app/Reflex.app /Applications/`. To start Reflex at
login, add it in System Settings > General > Login Items. `NO_SPEECH=1`
skips the speech helper. `PROFILE=debug` builds a debug bundle.

For development without a bundle: run `swift run --package-path
crates/reflex-app/swift` with `REFLEX_ENGINE` set to the path of a built
`reflex`.

What it shows:

- **Menu-bar item**: `Rx`. It reads `● Rx` while listening and turns red as
  `Rx REAL` while real input is on (the visible indicator). It shows
  `(off)` when the engine is not running.
- **Menu**: the state line, the last note, Dry run / Real input, Type a
  request…, Stop, Reload routes, Open routes folder, Open log, the
  fallback's spend figures (when a fallback is configured), Quit. Restart
  engine appears when the engine has exited.
- **Talk key**: hold it to talk (default Right Option). The engine opens
  the microphone on key down and ends the utterance on key up. If another
  key is pressed while it is held, it was a shortcut (Option+e and so on),
  so the utterance is dropped. Right Option is the default because on its
  own it types nothing and no common shortcut uses the right-hand copy
  alone. Set it with `talk_key` in config.yaml.
- **Overlay**: one line near the top centre of the main screen. It is
  borderless, never takes focus, lets clicks through, and floats above
  other windows. It shows the live partial, then the intended outcome as
  soon as the request is recognized (before any action), then the result
  ("Done in 412 ms", "Failed: why"), then fades. When the fallback's budget
  is reached, the refusal shows here as the failure reason.
- **Confirm prompt**: the executor's plain sentence, the gate's reasons, a
  countdown (the gate's, default 8 s), and Confirm and Cancel. Return
  confirms and Esc cancels. The prompt is a non-activating panel: it
  becomes the key window so it gets those keys, but Reflex never becomes
  the active app. The app the action is aimed at stays frontmost and gets
  its key window back when the prompt closes, so there is nothing to
  restore. A timeout is a no. Keys and clicks in the first half second are
  ignored, so a Return already being typed cannot confirm. Only an explicit
  Confirm sends yes.
- If the engine exits, the shell says so on the overlay and in the menu,
  offers Restart engine, and does nothing on its own.

### Permissions macOS will ask for

Everything runs inside the one bundle, `dev.reflex.app`, so each permission
is granted to Reflex.app once.

| Permission | Why |
|---|---|
| Accessibility | The engine reads the windows of the app you are talking to and acts in it. The shell's talk-key monitor needs it to see keys while another app is in front. |
| Input Monitoring | Esc twice, the kill switch. Without it, the engine refuses real input. |
| Microphone | The speech helper, only while the talk key is held. Audio stays in memory and never leaves the Mac. |

`reflex doctor` shows the state of each (run from a terminal, it reports
on the terminal). It does not read the microphone state: reading it needs
the speech helper running, so the first press of the talk key asks.

## Vocabulary correction (D35)

`reflex serve` corrects each final transcript through the matcher
(`Matcher::with_correction`). The matcher checks for "undo that" first,
then applies the correction, then matches. Typed requests are not
corrected. The terms come from four places:

- **Stored terms.** Installed apps, entities, user terms, and learned
  aliases, kept by the store. The index is rebuilt between requests when
  the store's vocabulary version moves.
- **On-screen terms.** Read from the frontmost window when the talk key
  goes down and the window changed. They are kept in memory only, never
  stored, and never sent anywhere.
- **Project terms.** Dependency and repository names of the project in
  front. The project comes from the document's folder when the tree gives
  one, else from a `project_dirs` entry whose name is in the window title.
- **Extra spoken forms.** Generated in the background for app and
  dependency names only, only with the Claude fallback, never during a
  request, and under the spend guard.

The overlay shows the corrected transcript with the corrected words
underlined.

**Safety.** When a correction touched what an irreversible action acts on,
the matcher sets `confirm_correction`. Then the prompt is mandatory even
when the gate allows: it shows the corrected name and what was heard, in
dry run too. A decline or a timeout means nothing runs. A term read from
the screen never becomes the target of an irreversible action. The matcher
already refuses that, and the session refuses again before anything runs.

**Undo.** "Undo that" (spoken or typed, or Undo last correction in the
menu) reverts the last correction:

- If the request had not run, it runs again with the words as heard.
- If it had run, nothing is reversed. The alias only counts less, and the
  overlay says so.

**Learning.**

- A request that succeeded after a sound or spelling correction learns
  that alias.
- Editing the last transcript (Edit last transcript… in the menu) learns
  a user correction.
- Nothing is ever inferred from re-speaking.

**Records.** Each spoken request writes one correction record. An undo
writes it again, marked undone.

## Configuration

`~/Library/Application Support/Reflex/config.yaml` is created with comments
on first run and never overwritten. An unknown key is an error, so a typo
is not silently ignored.

```yaml
talk_key: right_option        # right_option | right_command | right_control | right_shift | fn
start_mode: dry               # dry | real
fallback:
  provider: none              # none | anthropic (key in the Keychain or ANTHROPIC_API_KEY, never here)
  model: ""                   # empty: the provider's default
overlay:
  position: top               # top | bottom
  linger_ms: 2500
confirm_countdown_ms: 8000    # when the gate gives no countdown
project_dirs: []              # e.g. ["~/code/myapp"]: project terms when the window title names one
```

`REFLEX_HOME` moves the whole support folder (config, routes, entities,
store, log). The tests use it.

## The serve protocol

`reflex serve` reads JSON lines on stdin and writes JSON lines on stdout.
Each line is one object with a `type`. Nothing goes over a socket or the
network. The reference is `src/protocol.rs`, and the shell's copy is
`swift/Sources/ReflexProtocol`.

The engine speaks first, and its hello carries the protocol version (now
`1`). A shell that does not know the version stops the child.

Engine to shell:

| type | fields | meaning |
|---|---|---|
| `hello` | `protocol`, `version`, `mode` (`dry_run`/`real`), `talk_key` {`name`, `keycode`}, `overlay` {`position`, `linger_ms`}, `spend`?, `notes`, `routes_dir`?, `log_file`?, `speech`? {`state` (`off`/`loading`/`ready`/`unavailable`), `line`} | first line |
| `status` | `state` (`idle`/`listening`/`working`/`done`/`failed`/`stopped`), `line`, `ms`?, `dry_run`, `reason`? | state changed; `line` is ready to show |
| `partial` | `text` | live transcript |
| `corrected` | `text`, `parts` [{`text`, `heard`?}] | the final transcript after vocabulary correction; a part with `heard` was corrected (the shell underlines it) |
| `intended` | `text` | intended outcome, before any action |
| `ask` | `text` | question for one missing slot; nothing ran |
| `reply`, `step`, `notice` | `text` | fallback text; a step ("would …" in dry run); anything else |
| `mode` | `mode` | the mode changed |
| `confirm` | `id`, `description`, `reasons`, `countdown_ms` | ask the user |
| `confirm_closed` | `id`, `confirmed`, `reason` (`answered`/`timed_out`/`cancelled`) | hide the prompt |
| `spend` | `line` | fallback spend figures |
| `error` | `message` | a line from the shell could not be used |
| `bye` | | last line |
| `speech` | `state`, `line` | the speech status changed (models loaded or failed); a `notice` with the same line is sent too. Speech is optional: typed requests work in every state |

Shell to engine: `hello` {`protocol`} (optional), `typed` {`text`},
`talk_down`, `talk_up`, `talk_cancel`, `confirm` {`id`, `yes`}, `cancel`
(stop the request and decline any open prompt), `set_mode` {`mode`},
`reload`, `undo` (revert the last correction), `edit` {`text`} (the user
corrected the last transcript: learned as a user correction, then run),
`spend`, `quit`. Closing stdin is the same as `quit`.

```
< {"type":"hello","protocol":1,"version":"0.1.0","mode":"dry_run","talk_key":{"name":"right_option","keycode":61},"overlay":{"position":"top","linger_ms":2500},"notes":[]}
> {"type":"typed","text":"send hello to maria garcia in fixture"}
< {"type":"status","state":"working","line":"Working","dry_run":false}
< {"type":"intended","text":"Message Maria Garcia hello in fixture"}
< {"type":"confirm","id":1,"description":"Call fixture.send_message(...)","reasons":["declared:send"],"countdown_ms":3000}
> {"type":"confirm","id":1,"yes":false}
< {"type":"confirm_closed","id":1,"confirmed":false,"reason":"answered"}
< {"type":"status","state":"failed","line":"Failed: not confirmed, nothing sent","dry_run":false,"reason":"not confirmed, nothing sent"}
```

Only `{"type":"confirm","id":N,"yes":true}` for an open prompt confirms. The
engine closes each prompt when its countdown ends. After that, a late yes is
answered with an `error` and nothing runs.

## Tests

```sh
CARGO_TARGET_DIR=target/reflex-app cargo test -p reflex-app
swift test --package-path crates/reflex-app/swift --scratch-path target/reflex-app/swift
```

- `tests/session.rs`: the session's rules against the headless fixture
  world, with fakes for speech, the fallback model, hidden launches and the
  prompt.
- `tests/serve.rs`: the protocol both ways with a fake shell on two pipes.
- The Swift tests cover message decoding (and the encoding of the shell's
  messages).

No test opens a window, registers a hotkey, or touches a real app.

## Not built (deferred)

Overlay pointing and annotations, show-me mode, spoken replies, a settings
UI beyond the menu, a history UI, tier 2, the learner, the sound cache's
matching (only sound records are written), anything specific to people,
channels or messaging beyond what the matcher passes through.

## Known gaps

- About 0.3 s of audio after the talk key goes down is lost while the
  microphone opens (speech crate). The engine says so in its hello, and the
  menu shows it.
- Generated "open X" routines get no hidden-launch PREPARE on partials. The
  matcher only knows bundle ids for apps that have a map.
- Sound records align entities by looking up their canonical name in the
  final transcript. The matcher does not report which words filled a slot,
  so an entity said under another name gets no vector.
- In real mode, the executor waits for 500 ms of user idle before driving,
  which adds latency right after the key is released.
