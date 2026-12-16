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

### Build and launch

From the workspace root:

```sh
crates/reflex-app/scripts/bundle.sh            # engine, shell and speech helper -> target/reflex-app/Reflex.app
open target/reflex-app/Reflex.app              # runs from the build folder; nothing is installed
```

- `NO_SPEECH=1` skips the speech helper. Reflex still starts and typed
  requests work; the menu shows speech as off.
- `PROFILE=debug` builds a debug bundle. `bundle.sh` takes an output folder
  as its argument (default `target/reflex-app`).
- To quit, choose Quit Reflex in its menu. That also stops the engine.
- Installing is optional and manual: `cp -R target/reflex-app/Reflex.app
  /Applications/`. To start Reflex at login, add it in System Settings >
  General > Login Items.

For development without a bundle: run `swift run --package-path
crates/reflex-app/swift` with `REFLEX_ENGINE` set to the path of a built
`reflex`.

### Onboarding

On the first run, a compact window (SwiftUI) walks through five steps. It
has progress dots, Back, and a Continue button:

1. **Welcome.** What Reflex does, and that everything runs on this Mac.
2. **Permissions.** One row per permission, with its state, re-checked
   every second. Allow shows the macOS prompt; when macOS will not ask
   again, the button opens the System Settings pane. Continue is enabled
   once the required ones are granted. Skip for now leaves Reflex in dry
   run only.
3. **Reopen Reflex.** Only when a permission was granted during this run:
   a grant reaches the engine only after Reflex is reopened. The button
   stops the engine, quits, and opens Reflex again. The onboarding resumes
   at the next step.
4. **Try it.** Type "open calendar" in the pill and see the result line.
   It explains Dry run and Real input, the REAL indicator, and Esc twice.
   A "Turn on Real input" button is there as an explicit choice. It is
   never the default button.
5. **Done.** Where the menu-bar item is.

The step and whether the onboarding is finished are kept in UserDefaults.
After that, the onboarding shows by itself only when a required permission
is missing. Permissions… and Show onboarding again in the menu bring it
back. The onboarding never turns on Real input by itself.

### The request pill and the command field

The command field is the main way to give Reflex a request. By default it
is the **request pill**: a small capsule, about 168 × 30 pt, reading "Ask
Reflex". It stays on screen, on every Space and over full-screen apps. It
starts at the bottom centre of the main screen, above the Dock. On macOS 26
and later it is Liquid Glass (`NSGlassEffectView`). Earlier versions draw a
vibrancy view of the same shape.

The pill does not take focus just by being there. **Click it** or press
**Option+Space**, and it expands to a one-line field, 320 pt wide.

1. Type the request ("open notes") and press **Return**. The keyboard goes
   back to the app that was in front, then the request goes to the engine,
   and the pill collapses again.
2. **Esc** collapses the pill and gives the keyboard back. Option+Space
   again does the same.
3. **Up** and **Down** recall recent lines. They are kept in memory only,
   never written to disk, and gone when Reflex quits.

**Moving it.** Drag the pill anywhere on its background, including the
edges. A drag that starts on the badge moves it too. The spot is
remembered and kept on a visible screen, also when screens change. Right-click the pill for **Hide pill**, **Reset
position** and **Permissions…**.

**Hiding it.** Hovering shows a small × at the pill's corner. It hides the
pill and unchecks Show request pill in the menu. The first time, the
overlay says "Pill hidden. ⌥Space or the menu brings it back."
Option+Space, a click on the Dock icon, or Type a request… brings it back.

**The DRY / REAL badge** at the pill's left shows the mode, and it is a
switch. Click it once to go to Real input. This is the same path as the
menu: Reflex checks Accessibility and Input Monitoring, shows the macOS
prompt and guidance if one is missing, and stays in dry run. Click it again
to go back to dry run. There is no confirmation dialog. Turning Real input
on shows "Real input ON. Esc Esc stops." once. A click on the badge does not
open the field, and a drag that starts on it still moves the pill. REAL is
red on the pill and in the menu bar. The engine starts in `start_mode` from
config.yaml, which defaults to dry.

Results appear
in a small line attached above the pill, and the line hides after the
linger time. It shows the intended outcome, then "Done", "Failed: why", or
in dry run "Dry run: would open Obsidian. Turn on Real input in the menu to
act." The confirm prompt is still its own panel. Edit last transcript…
with the pill hidden uses the same field near the top of the screen.

The field is a non-activating panel. It takes your typing, but the app that
was in front stays in front, and that app is what the request acts on.
When you press Return, the panel is ordered out and stops being the key
window before the line is sent. The pill comes back after that, unfocused.
Input the engine delivers can never land in the field.

If the engine is not running, the field says so and offers Restart engine.
It sends nothing and never acts on its own.

**The shortcut.** Option+Space is the default because no system shortcut on
a stock macOS uses it. Spotlight is Command+Space, the input-source
switches are Control+Space and Control+Option+Space, and the Finder search
window is Command+Option+Space. While Reflex runs, Option+Space no longer
types a non-breaking space. Some third-party launchers use Option+Space by
default. If another app already holds it, the menu says so, and Type a
request… in the menu still works. The shortcut is registered with the
Carbon hot-key API. That API needs no permission: the system hands Reflex
this one key combination and no other keystroke. The engine can set
another shortcut in its hello (`command_key`, see the protocol). Without
one, the shell uses Option+Space.

### What it shows

- **Menu-bar item**: `Rx`. It reads `● Rx` while listening and turns red as
  `Rx REAL` while real input is on (the visible indicator). It shows
  `(off)` when the engine is not running.
- **Menu**: the state line, a warning line when a required permission is
  missing (it opens Permissions…), the speech status (for example "Speech:
  off (no speech helper); typing works"), the last note, Dry run / Real
  input, Type a request… with its shortcut, Show request pill, Stop, Undo
  last correction, Edit last transcript…, Reload routes, Open routes
  folder, Open log, the fallback's spend figures (when a fallback is
  configured), Permissions…, Show onboarding again, Quit. Restart engine
  appears when the engine has exited.
- **Talk key** (speech, optional): hold it to talk (default Right Option).
  The engine opens the microphone on key down and ends the utterance on key
  up. If another key is pressed while it is held, it was a shortcut
  (Option+e and so on), so the utterance is dropped. Right Option is the
  default because on its own it types nothing and no common shortcut uses
  the right-hand copy alone. Set it with `talk_key` in config.yaml.
- **Overlay** (when the pill is hidden; otherwise the line above the pill):
  one line near the top centre of the main screen. It is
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

Speech is optional. Reflex starts and is fully usable for typed requests
with no microphone permission, no speech helper and no models. Missing
speech shows as the speech line in the menu, never as an alert.

### Dry run and real input

Dry run is the default. In dry run the engine shows what it would do and
sends no input to any app. The result line says so: "Dry run: would open
Obsidian. Turn on Real input in the menu to act." To turn real input on,
choose **Real input** in the menu, or set `start_mode: real` in
config.yaml. Choosing Real input first checks Accessibility and Input
Monitoring. If one is missing, Reflex shows the macOS prompt for it, says
what to allow, opens Permissions…, and stays in dry run. A request that
fails because a permission is missing shows the same guidance instead of
the engine's raw refusal. While it is on, the menu-bar item reads
`Rx REAL` in red and its tooltip says "Reflex: real input is ON". Choose
**Dry run** to turn it off. Esc twice stops a running request.

### Permissions macOS will ask for

Everything runs inside the one bundle, `dev.reflex.app`, so each permission
is granted to Reflex.app once. The engine and the speech helper are plain
child processes of the shell, and macOS attributes their checks to
Reflex.app. The exception is launching `Contents/MacOS/ReflexShell` from a
terminal: then the terminal is responsible, and its permissions apply.

The bundle is ad-hoc signed. Its designated requirement is the code hash,
so each rebuild is a different app to macOS. A grant made to an earlier
build can still show as on in System Settings but no longer apply. Turn
Reflex off and on again in the list, or remove it with the minus button and
allow it again, then reopen Reflex.

| Permission | When | Why |
|---|---|---|
| Accessibility | typed use | The engine reads the windows of the app in front and acts in it. The shell's talk-key monitor also needs it to see the talk key while another app is in front. |
| Input Monitoring | real input | Esc twice, the kill switch. Without it, the engine refuses real input. Dry run does not need it. |
| Microphone | speech only | The speech helper, only while the talk key is held. Audio stays in memory and never leaves the Mac. Typed use never asks. |

For typed use in dry run, Accessibility is the only one. The command-field
shortcut needs none. Reflex does not capture the screen, send Apple Events
to other apps, or read contacts or calendars, so it never asks for those.

`reflex doctor` shows the state of each (run from a terminal, it reports
on the terminal). It does not read the microphone state: reading it needs
the speech helper running, so the first press of the talk key asks.

### Checking the shell without seeing the screen

`REFLEX_SHELL_SELF_CHECK=1` (debug) starts the shell without the engine.
It opens the command field, reads back whether it is visible and key and
whether the field has focus, and submits a line through the real close,
resign key, send path into a recorder. Nothing is sent to the engine or to
any app. It prints the front app (`lsappinfo front`, from a fresh process)
before, during and after, one `selfcheck:` line per fact, then quits.
`REFLEX_SHELL_SELF_CHECK=engine` also starts the engine, waits for its
hello and prints the menu lines. Only the hello is exchanged. Both print
the shell's permission states. The self-check uses the pop-up form and
does not show the onboarding.

```sh
REFLEX_SHELL_SELF_CHECK=1 target/reflex-app/Reflex.app/Contents/MacOS/ReflexShell
```

### Rendering the interface offscreen

```sh
target/reflex-app/swift/debug/Reflex --render-ui /tmp/reflex-ui --icon crates/reflex-app/assets/AppIcon.icns
```

This writes PNG files of every onboarding step, in dark and light, with no
permission granted and with all granted. It also writes the pill
collapsed, collapsed in real mode, expanded with text, with a result line,
and on hover. It starts no engine, shows no window, registers no shortcut,
and asks for no permission; the permission states are fakes. Glass and
vibrancy do not render offscreen, so the files show a solid stand-in
background.

## Apps found on demand

When tier 1 finds no routine and the request starts with one of the open
phrasings of the generated "open X" routines (open, launch, start, switch
to, go to, show, bring up, focus; read from the store's generator, not
copied), the rest is looked up as an app name (`reflex_store::find_app`:
the system's list of application bundles and the app folders; the query
never leaves the process). Once per request, cancelled by Esc twice.

- One app: it is added to the catalogue until the next load, the routines
  are installed again (the same path as a reload), a notice says "Found
  <name>", and the request is matched again at tier 1, so it runs through
  the normal path: same gate, same dry run, same records (tier `reflex`).
  The next identical request matches at once, without a lookup.
- Several: "Several apps match: A, B, C. Say the full name." (at most 5),
  outcome `needs_slot`.
- None, or no routine can open it: unchanged (fallback, or no match).

The path of a found app is never recorded or sent to the shell. Quit and
close phrasings never trigger a lookup.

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
- **Extra spoken forms.** Generated in the background for installed app
  names only, only with the Claude fallback, never during a request, and
  under the spend guard. Dependency names, the project's own name, names
  of people and on-screen text never leave the machine; they get spoken
  forms from rules on the machine.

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
command_key: option+space     # brings up the command field: modifiers (command, option, control, shift) + one key; a key with no modifier is refused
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
`1`). A shell that does not know the version stops the child. Fields and
messages marked as added in version 1 (`command_key`, `permissions`,
`speech`, `check_permissions`) are backward compatible: optional in the
hello, and an older shell ignores unknown fields and message types, so the
version stays `1`.

Engine to shell:

| type | fields | meaning |
|---|---|---|
| `hello` | `protocol`, `version`, `mode` (`dry_run`/`real`), `talk_key` {`name`, `keycode`}, `command_key`? {`name`, `keycode`, `modifiers` [`command`/`option`/`control`/`shift`]}, `overlay` {`position`, `linger_ms`}, `spend`?, `notes`, `routes_dir`?, `log_file`?, `permissions`? {`accessibility`, `input_monitoring`} (the engine process's own, read at start), `speech`? {`state` (`off`/`loading`/`ready`/`unavailable`), `line`} | first line |
| `status` | `state` (`idle`/`listening`/`working`/`done`/`failed`/`stopped`), `line`, `ms`?, `dry_run`, `reason`? | state changed; `line` is ready to show |
| `partial` | `text` | live transcript |
| `corrected` | `text`, `parts` [{`text`, `heard`?}] | the final transcript after vocabulary correction; a part with `heard` was corrected (the shell underlines it) |
| `intended` | `text` | intended outcome, before any action |
| `ask` | `text` | question for one missing slot; nothing ran |
| `reply`, `step`, `notice` | `text` | fallback text; a step ("would …" in dry run); anything else |
| `mode` | `mode` | the mode changed |
| `confirm` | `id`, `description`, `reasons`, `countdown_ms` | ask the user |
| `confirm_closed` | `id`, `confirmed`, `reason` (`answered`/`timed_out`/`cancelled`) | hide the prompt; always sent before any step the answer allows and before the final status |
| `spend` | `line` | fallback spend figures |
| `error` | `message` | a line from the shell could not be used |
| `bye` | | last line |
| `permissions` | `permissions` {`accessibility`, `input_monitoring`} | answer to `check_permissions`: the engine process's own permissions, read at that moment |
| `speech` | `state`, `line` | the speech status changed (models loaded or failed); a `notice` with the same line is sent too. Speech is optional: typed requests work in every state |

Shell to engine: `hello` {`protocol`} (optional), `typed` {`text`},
`talk_down`, `talk_up`, `talk_cancel`, `confirm` {`id`, `yes`}, `cancel`
(stop the request and decline any open prompt), `set_mode` {`mode`},
`reload`, `undo` (revert the last correction), `edit` {`text`} (the user
corrected the last transcript: learned as a user correction, then run),
`spend`, `check_permissions` (answered with `permissions` in any state,
mid-request included, read afresh and never prompting), `quit`. Closing
stdin is the same as `quit`.

The permissions are the engine process's own (`AXIsProcessTrusted` and
the Input Monitoring preflight, as `reflex doctor` reads them): macOS
grants each executable separately, so the shell's own view can differ.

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
  messages), and the shell's pure state: the close, resign key, send order
  on submit (pop-up and pill), nothing sent while the engine is down,
  history recall, the shortcut's key codes, where the panel and the pill
  sit, the dry-run and permission wording, the permission rows (with a fake
  system), and the onboarding's steps.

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
