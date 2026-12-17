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
$R doctor                              # permissions, fallback key present (never printed), routine
                                       # pick on or off, spend, speech helper and models, the files
$R log failures -n 20                  # the last failed real requests (no request text)
$R log failures --text                 # with the request texts (local only)
$R log report                          # outcomes: real/dry, typed/spoken, routines that fail most
$R phrases list                        # learned phrases: routine, successes, failures, origin
$R phrases forget "pull up my week"    # forget one
$R phrases export                      # what may ship (D39) and what is held back, and why
$R phrases export --out phrases.yaml   # also writes the phrase file there (and nowhere else)
$R menus "Notes"                       # read a running app's menu bar now: routines stored, with a
                                       # shortcut, skipped items and why, time taken
$R menus forget "Notes"                # forget the routines read from its menus
$R confirms list                       # yeses remembered for routine steps (D40)
$R confirms forget "notes.search"      # that routine asks again
$R confirms clear                      # every confirmation asks again
$R serve                               # the engine for Reflex.app (see the protocol below)
$R serve --allow-socket-real           # requests from the engine socket may ask for real input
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

Everyday commands (`src/everyday.rs`): "switch back", "go back" and
"previous app" run the open routine of the app that was in front before
the current one, only while it runs, never as an undo; the app's own menu
command of the same words wins. The previous app comes from the app
activation history (plan v2 9.4) the shell feeds with `app_activated`
(the engine's main thread runs the command loop, not a run loop, so
`NSWorkspace` notifications may never reach it); Reflex's own bundle ids
are never recorded. Until a first activation is reported (a one-shot
`reflex run`), it is the app the session itself saw in front at the start
of each request and after each run.
"search for …" and "google …" open a web search in the default browser,
except when the request ends by naming an app ("search for x in notes").
"hide this", "minimize" and "full screen" act on the app in front once
its menus are read (menus on).

## The menu-bar app

### Build and launch

From the workspace root:

```sh
crates/reflex-app/scripts/bundle.sh            # engine, shell and speech helper -> target/reflex-app/Reflex.app
open target/reflex-app/Reflex.app              # runs from the build folder; nothing is installed
```

- `NO_SPEECH=1` skips the speech helper. Reflex still starts and typed
  requests work; the menu shows speech as off.
- `NO_OCR=1` builds the engine without screen capture (the `ocr` cargo
  feature): `ocr_locate` is then not offered (see "Draw around").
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
pill says "Pill hidden. ⌥Space or the menu brings it back." before it goes.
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
in a small line attached above the pill. It shows the intended outcome,
then "Done", "Failed: why" (in red), or in dry run "Dry run: would open
Obsidian. Turn on Real input in the menu to act." While the engine works on
a slow step, "Looking for <app>…" and "Thinking…" show with three pulsing
dots; if nothing else arrives within 10 s the line reads "Still working…".
"Found <App>" stays until the request ends. "Learned: “<phrase>”" is grey
and goes after 2 s. A question such as "Several apps match: …" stays
readable after the failed status that follows it. Lines may stay only
while a request runs: every final status (and `idle`, an engine `error` or
the engine exiting) gives the line a hide time, so the pill never looks
stuck after a request ended. An engine `error` (a line it could not use)
shows on the line too, not only in the menu. Progress notices are not
copied to the menu's note line, where they would outlive the request.
Edit last transcript… with the pill hidden uses the same field near the
top of the screen.

When the pill is shown, the engine's confirm prompt (for example "Did you
mean: open Obsidian?") is attached above it in the same glass: the
question, the gate's reasons, **No esc** and **Yes ⏎**, and a ring that
counts down. The question names the routine's apps by their display names
and names the app once when the target is the app ("Quit Slack?",
`confirms::plain_question`). Only two places are rewritten, and only when
the identifier there is exactly one of the routine's bundle ids: the
target of a leading Quit, Launch or Hide, and a trailing "in <app>".
Quoted text, typed values, file names and URLs are never changed. The
reasons line is plain words: the shell turns each gate code into a short
phrase (`declared:send` "sends a message", `submit:unknown-effect` "may
submit something", `secure-field` "password field"). A code it has no
phrase for still shows: an unknown `declared:<label>` as "marked as risky:
<label>", anything else as "may be risky", so the line is never empty when
the gate gave reasons. The engine's own reasons, already words, are kept
(`ConfirmPrompt.detail`). The question and every reason wrap and are never cut: the
prompt grows upward to fit them, up to 240 pt. A prompt that would not fit
goes to the separate panel instead, which also sizes itself to the whole
text. If even that does not fit on the screen, Confirm is turned off there
and only Cancel remains. Yes is refused while any text is cut.
Return says yes and Esc says no, without a click. So does the talk key:
a press whose transcript is exactly a yes word (yes, yeah, yep, confirm,
do it, go ahead, ok, okay) answers yes, a no word (no, nope, cancel, stop,
don't) answers no. Case and punctuation do not count; anything else, or any
extra word ("yes please …"), answers nothing, runs nothing, and the line
says "say yes or no" while the prompt stays open. The press answers only
the prompt open when the key went down. A spoken yes follows the rule for
Return: it counts only if, at key down, the shell had reported the prompt
fully shown (`confirm_shown`) at least half a second earlier; otherwise the
line says "press Return to confirm", "say yes again", or that only no is
possible (text cut). A yes is judged on the raw text heard, before any
phrase replaced words: every final of the press must carry it, or the press
can answer no but never yes. A spoken no is always taken. The prompt
takes the keyboard while it is open; on an answer it hides and gives the
keyboard back before the answer is sent, then the pill comes back, as on
submit. Return in the first half second does not say yes. A timeout sends
nothing (the engine treats it as no and closes the prompt). With the pill
hidden the separate confirm panel below is used.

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

- **Menu-bar item**: the cat from the pill, as a template image (it follows
  the light or dark menu bar). Real input is the usual mode: a plain cat.
  Dry run shows it as an outline, listening adds a dot beside it, and with
  the engine not running its eyes are closed. The menu's first line and
  the tooltip say the mode in words.
- **Menu**: the state line, a warning line when a required permission is
  missing (it opens Permissions…), the speech status (for example "Speech:
  off (no speech helper); typing works"), the last note, Dry run / Real
  input, Type a request… with its shortcut, Show request pill, Stop, Undo
  last correction, Edit last transcript…, Reload routes, Open routes
  folder, Open log, the fallback's spend figures (when a fallback is
  configured), Permissions…, Test microphone…, Copy diagnostics, Show
  onboarding again, Quit. Copy diagnostics puts a short text on the
  clipboard: app version and commit, permission states, the talk key and
  whether it is seen in other apps, the speech state, and the last 20
  engine events with times, by kind and outcome word only (no request
  text, no transcript, no engine line). Restart engine
  appears when the engine has exited.
- **Talk key** (speech, optional): hold it to talk (default Right Option).
  The engine opens the microphone on key down and ends the utterance on key
  up. If another key is pressed while it is held, it was a shortcut
  (Option+e and so on), so the utterance is dropped. Right Option is the
  default because on its own it types nothing and no common shortcut uses
  the right-hand copy alone. Set it with `talk_key` in config.yaml.
  The shell watches it with NSEvent monitors (listen only). To see it
  while another app is in front, Reflex.app needs Accessibility (or Input
  Monitoring); without it the menu says "Talk key … needs Accessibility",
  and the monitors are started again once it is granted. Right and left
  are told apart by the key's own device bit. Another key or a click while
  it is held sends `talk_cancel` (it was a modifier), and the release still
  sends `talk_up`. A second down without a release is ignored. A release
  the monitors miss (focus moved into a password field) is caught by
  polling the modifier state while the key is held. While the speech models
  load, pressing it sends nothing and the line says "Speech is loading…".
  On the pill: a pulsing red microphone with "Listening…", the live words
  as they come, "Heard: …" after release, then the intended outcome and
  the result. Everything is shown in this one pill; there is no separate
  overlay window. A hidden pill comes back for a request and leaves again
  when it ends.
- **The pill's line**: the live partial, then the intended outcome as soon
  as the request is recognized (before any action), then the result
  ("Done in 412 ms", "Failed: why"), then it fades. A question for one
  missing slot ("Quit which app?") stays until it is answered (see "A
  question and its answer" below). When the fallback's budget is reached,
  the refusal shows here as the failure reason.
- **Confirm prompt** (on the pill; the separate panel only when the text
  is too long to read in full above it): the executor's plain sentence, the gate's reasons, a
  countdown (the gate's, default 8 s), and Confirm and Cancel. Return
  confirms and Esc cancels. The prompt is a non-activating panel: it
  becomes the key window so it gets those keys, but Reflex never becomes
  the active app. The app the action is aimed at stays frontmost and gets
  its key window back when the prompt closes, so there is nothing to
  restore. A timeout is a no. Keys and clicks in the first half second are
  ignored, so a Return already being typed cannot confirm. Only an explicit
  Confirm sends yes.
- If the engine exits, the shell says so on the pill and in the menu,
  offers Restart engine, and does nothing on its own.

When a spoken request fails because Reflex has no microphone permission,
the line is red and ends in **Open Settings ›**. A click opens System
Settings at Privacy & Security, Microphone. With the pill hidden, the same
line is in the menu and clicking it does the same. **Test microphone…** in
the menu runs the bundled speech helper's self-test
(`reflex-voice-coreml --self-test --seconds 3`), recording 3 s only when
you choose it, and shows what it prints in a small window. Nothing is
saved.

Speech is optional. Reflex starts and is fully usable for typed requests
with no microphone permission, no speech helper and no models. Missing
speech shows as the speech line in the menu, never as an alert. Holding
the talk key without microphone permission ends that request with
"Microphone permission needed" (outcome `mic_not_permitted`).

### Dry run and real input

Dry run is the default. In dry run the engine shows what it would do and
sends no input to any app. The result line says so: "Dry run: would open
Obsidian. Turn on Real input in the menu to act." To turn real input on,
choose **Real input** in the menu, or set `start_mode: real` in
config.yaml. Choosing Real input first checks Accessibility and Input
Monitoring. If one is missing, Reflex shows the macOS prompt for it, says
what to allow, opens Permissions…, and stays in dry run. A request that
fails because a permission is missing shows the same guidance instead of
the engine's raw refusal. While it is on, the menu-bar cat is filled (an
outline in dry run) and its tooltip says "Reflex: real input". Choose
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
on hover, listening (with words), "Heard: …", "Speech is loading…",
"Thinking…" / "Looking for …" / "Still working…" with the dots,
"Learned: …", a failure, the microphone-permission line, and the attached
confirm prompt (short, with reasons, and a long one that wraps). It starts no engine, shows no window, registers no shortcut,
and asks for no permission; the permission states are fakes. Glass and
vibrancy do not render offscreen, so the files show a solid stand-in
background.

## Apps found on demand

When tier 1 finds no routine and the request starts with one of the open
phrasings of the generated "open X" routines (`reflex_store::OPEN_PHRASINGS`:
open, launch, start, switch to, go to, show, bring up, focus), the rest is
looked up as an app name (`reflex_store::find_app`: the system's list of
application bundles and the app folders; the query never leaves the
process). Once per request, cancelled by Esc twice. A lookup still running
after 100 ms says "Looking for <query>…".

- One app: the store verifies it and adds it to the catalogue until the
  next load (`add_found_app`). The routine it returns runs directly, as if
  tier 1 had matched it without slots: same sentence ("Open <App
  Name>"), gate, confirmations, dry run and records (tier `reflex`). If
  the app was not known before, the routines are installed again (the same
  path as a reload) and a notice says "Found <name>" first. The query is
  remembered for the session (emptied on reload), so the same request runs
  again without a lookup, even when the query is not one of the app's
  names.
- The store refuses it (not verifiable in an app folder): "Could not
  verify <name>", outcome `no_match`; the store's reason is never shown.
- No routine can open it: outcome `no_match`.
- Only outside the app folders: "Found <name> outside Applications. Open it
  yourself or move it to Applications.", outcome `no_match`; never launched.
- Several: "Several apps match: A, B, C. Say the full name." (at most 5),
  outcome `needs_slot`.
- None: unchanged (fallback, or no match).

Only a single verified app is remembered. The path of a found app is never
recorded or sent to the shell. Quit and close phrasings never trigger a
lookup, nor does a request of several commands (a comma, a semicolon or
"then": "open notes, then open safari and …" is no app name), nor one
whose rest names a place inside an app ("… in …", "… on …"). Every request, found or not, ends with a final `status`.

## The model picks a routine (D38)

With `fallback.provider: anthropic` (and a build with the `anthropic`
feature), a final or typed request that no saved phrase matches and that is
not an app to open goes to the model with one question: which of these
existing routines does it mean, or none. The order is: tier 1 (saved and
learned phrases), the app lookup, the routine pick, then step planning only
when `plan_steps: true`, else "no match".

- **Offered:** active, reversible routines only; never shadow ones, never
  one with a declared risk or a quit step, never a verb such as quit,
  close, exit, send, delete, remove, pay, buy, post or publish, and never
  one declined for the same wording this session. At most 24
  (`pick::MAX_SENT_OPTIONS`), ranked by how many words of the request
  (common words left out) occur in the routine's triggers and sentence;
  at equal score the generated `open.` and `quit.` routines come last (the
  app lookup answers those first), and among routines sharing no word,
  those with slots come first. Each with its sentence, its first phrase
  and its slot names. The planner waits on the pick's "none", so every
  token of it counts: on an invented store of 70 "open" routines, 6
  everyday ones and 5 menu commands, the body went from about 7.2 KB (40
  options, 3 phrases each) to about 4.2 KB (test
  `the_pick_body_stays_small`).
- **Sent:** that list and the request text, as typed or as heard (a
  transcript the vocabulary corrected goes uncorrected). Nothing from the
  screen, the vocabulary or the entity cache. "Thinking…" shows at once.
  Esc twice and cancel stop it. A refusal of the spend guard (typed, from
  `reflex-plan`) says "Daily budget reached", "Monthly budget reached",
  "Request over the per-request budget" or "Spend ledger cannot be read",
  and ends as `no_match` with nothing sent.
- **Run straight away when safe** (`pick_auto_run`, on by default;
  `pick::auto_run`): no question, "Understood as: <sentence>" shows, then
  the usual intended line, and the routine runs through the gate and the
  executor as any run. Safe means all of: active, reversible and not
  irreversible for the matcher (a menu routine is not); no step declares a
  risk or is a built-in action with one, quits an app, types text or sets
  a value holding a slot; a launched app is installed and not named by a
  slot; the gate allows every step of every route on what is known before
  the run (only "unknown-target" and "secure-unknown", which the gate
  checks again with the element read when the step runs, are let through:
  if it asks then, the usual prompt shows); every slot value the model gave
  is in the request word for word; and the pick covers the request
  (`pick::uncovered`): every content word of the request is a word of one
  of the routine's triggers or of its sentence, its verb or an alias of
  it, a name of its app, a slot value, or a word that names nothing
  (function words, "all the way", "whole", "zoom out", "so I can see"),
  after allowing one swapped word per trigger word the request leaves out
  (the matcher's residue rule). "open the Reflex Bench folder on my
  desktop in finder" picked as "Open my desktop folder" leaves out
  "reflex bench": with step planning on and the app on `plan_apps` the
  request goes to the planner instead (the pick is not used); otherwise
  it asks "Did you mean …?". Such a pick is never learned, confirmed or
  not. "zoom my calendar all the way out so I can see the whole year"
  picked as the year view still runs straight away.
- **Planned instead of asked:** with step planning on and the app in
  front on `plan_apps`, a pick that would ask only whether it does what
  was said is not offered either (`pick::AsksFirst::plannable`): one that
  types text the model chose, fills a slot with words the user did not
  say, does one part of a request in several parts, or presses a menu item
  ("Minimize", "Zoom Out") never run before. "“<sentence>” would need a
  yes: working out the steps instead" shows and the request goes to the
  planner, whose every step goes through the gate on its own. An unattended
  run (`reflex run`) has nobody to answer "Did you mean"; a risky pick
  (a declared risk, a quit, a step the gate asks about, an irreversible
  routine) still asks. A word that names another app than the pick's
  ("search my notes for …" picked as Obsidian's vault search) counts as
  left out, unless the request also names the pick's own app.
- **Asked first otherwise:** "Did you mean: <sentence>?" on the confirm
  prompt, with the configured countdown; running out is a no. This is
  besides anything the gate asks later. Declined: outcome `pick_declined`,
  nothing runs, nothing is learned, and that routine is not offered again
  for that wording this session. With `pick_auto_run: false` every pick
  asks.
- **Accepted:** the routine runs through the normal path (gate, dry run,
  records), tier `plan`, with the routine's id in the record. Slot values
  are copied from the request; a trigger is written out with them and
  matched again at tier 1, so entities resolve as for any match.
- **Learned:** when the run reached its goal in real mode (its check
  passed; a pick that ran straight away the same), the wording is
  stored as a learned phrase of the routine (slot values as `{name}`), and
  "Learned: “…”" shows. The next time it matches at tier 1 with no call.
  Dry run never learns. A real tier 1 run through a learned phrase counts a
  success or a failure; the store drops a phrase with more failures than
  successes. "Undo that" right after a learning or a run through a learned
  phrase forgets it (for a pick that ran straight away too: the same
  path).

What `reflex run` prints for a pick that runs straight away (fixture,
without `--real`):

```text
note: Thinking…
note: Understood as: Mute Fixture
intended: Mute Fixture
  would set #<redacted> to "1"
Dry run: Mute Fixture (not done)
record: tier Plan, routine fixture.mute, route ui#0, time-to-done -, ok false
```

Every durable learning goes through one function: the phrase is made from
the request as it may be recorded (own corrections scrubbed, inherited
hidden names redacted), and nothing is stored at all when any correction of
the request came from the screen.

An app found by the lookup and opened for real is stored the same way
(origin `app_lookup`), so the same wording matches at tier 1 after a
restart too (once the start-up scan knows the app).

`reflex phrases export` filters the learned phrases for shipping (D39): the
store's allowlist, plus the login name, full name, computer and host names
and home folder parts of this Mac. It prints what is kept and what is held
back with the reason, writes the phrase file only with `--out`, never sends
anything, and ends by asking you to read the file before committing it.

## Routines read from app menus

**Off by default** (`menus.enabled: false` in `config.yaml`). While off,
no menu is read, on a miss or in the background, and menu routines already
in the store are neither matched nor offered to the model pick.
`reflex menus <app>` still reads and stores, and says the routines are not
used.

No app needs a hand-written map to be usable: Reflex reads an app's menu
bar (`AxSource::menus`: the menu bar only, no input sent, nothing brought
forward) and stores one routine per safe item (`reflex-store`: an item
whose path holds a destroy, send, money, session or similar word, or a
reserved shortcut, is not generated at all). The store makes each one
irreversible with the declared risk `menu`, so it runs only on the final
transcript and asks on first use: "Run Notes's menu item “Show Sidebar”?".
A yes is remembered in the confirms memory (D40: reasons `declared:menu`
and/or `submit:unknown-effect` only, routine id `menu.…`, no other
declared risk; `reflex confirms list` shows it), so it then runs without a
prompt; a no is not. A menu routine stored before the store marked them
asks the same way. Each runs through its
keyboard shortcut first and presses the item by title otherwise, unless a
route has proven faster. Its goal is only that the app is in front.

When it is read:

- A typed or final request that tier 1 does not match, in an app with no
  scan (or a scan of another version): the app the request names at its
  end ("… in Notes", when it runs), else the frontmost app, is read on the
  spot, its routines are put in use and the request is matched again,
  once, before the model pick, with the request's correction carried over
  (a term read on the screen still asks, or is refused as an irreversible
  target, or goes to the planner as heard). "Reading Notes's menus…" shows only when it
  takes more than 300 ms. A request that matched is never held up.
- In the background, at start and after each request, the frontmost app
  when it has no scan, so the next request in it is already fast. One at a
  time, off the request path; the new routines are put in use between
  requests.
- Never Reflex itself. An app whose menus could not be read is left alone
  for a minute.

The version is a hash of the bundle's `Contents/Info.plist` (it changes
with every update); when that cannot be read, the stored scan stands.

The model pick (D38) is offered the menu routines of that app only, and
only those of items with a keyboard shortcut (static commands: a history
entry, bookmark, window or recent file has none, and its title never goes
to the model): first
the other routines that share a word with the request, then the app's menu
routines best first (so "make the text bigger" can reach "Zoom In"), then
the rest, at most 40. An accepted pick is learned as any other.

A request record names a menu routine by its routine id. A record of a
press-by-title step shows `<menu item>` instead of the title, in the action
and in an error.

`reflex routes` counts the menu routines per app (`--all` lists them).

## Ask once, then remember (D40)

Many everyday routines press Return in a switcher, palette, search or date
field, and the gate asks each time with the reason `submit:unknown-effect`.
A yes to such a prompt is remembered as (routine id, route index, step
index, the step's action as written, reasons). The executor says which
route and step a prompt is for; nothing is inferred. The same step with all
five equal runs without a prompt next time.

Only a yes is remembered, and only when all of these hold:

- the reasons are only `submit:unknown-effect` (the gate has no "first time
  for this app" reason);
- the request matched at tier 1 and runs for real (a dry run, a model pick
  and a planned step are never remembered);
- the routine is active and reversible, its verb is not irreversible, and
  no step of it declares a risk.

A secure field (`secure-field`, `secure-unknown`), a chord, a declared risk
or any other reason is asked every time, and a step whose reasons differ
from the remembered ones asks again. The session's own prompts ("Did you
mean", the correction guard) are never remembered.

A route fallback, an edited step or other reasons ask again. Only routine
steps are remembered: a prompt that comes without its position (a planner
step, any other prompt) never reads or writes the memory.

The yeses are kept in `confirms.json` in the Reflex support folder, next to
the config: routine ids, positions, actions as written (placeholders, never
their values) and reason strings, never the request text or a slot value.
`reflex confirms list | forget "<routine id>" | clear` shows and clears
them.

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

The pill shows the corrected transcript with the corrected words
underlined.

**Safety.** When a correction touched what an irreversible action acts on,
the matcher sets `confirm_correction`. Then the prompt is mandatory even
when the gate allows: it shows the corrected name and what was heard, in
dry run too. A decline or a timeout means nothing runs. A term read from
the screen never becomes the target of an irreversible action. The matcher
already refuses that, and the session refuses again before anything runs.

**Self-corrections.** The matcher records a restart ("okay quick quit
chrome", "open, I mean quit chrome") as entries with an empty canonical
covering only the dropped words. The "heard X, doing Y" line shows them as
parts with `heard` and empty `text`, with no stray space ("quit chrome").
For the fallback, the request's own on-screen corrections are put back as
heard; when a name read on the screen is still in the text after that
(written by another entry), the request stays flagged and asks first.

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
  provider: none              # none | anthropic (key in the Keychain or ANTHROPIC_API_KEY, never here) | openai_compatible
  model: ""                   # empty: the provider's default; e.g. claude-haiku-5-5
  plan_steps: false           # true: the model may also plan steps when it picks no routine
  plan_apps: []               # bundle ids step planning may send a tree from; empty: none
  openai_compatible:          # used when provider is openai_compatible (step planning only)
    label: lm-studio          # letters, digits, - _ .
    base_url: http://localhost:1234/v1   # https://, or http:// on this Mac only
    model: ""                 # the model id as the server names it
    output: lines             # lines | tools (servers with reliable function calls)
    input_usd_per_mtok: null  # both prices required for a server off this Mac
    output_usd_per_mtok: null
overlay:
  position: top               # top | bottom
  linger_ms: 2500
confirm_countdown_ms: 8000    # when the gate gives no countdown
project_dirs: []              # e.g. ["~/code/myapp"]: project terms when the window title names one
log_text: true                # false: logs keep routine, outcome and timings, never the request text
keep_audio: false             # true: keep each talk-key press (WAV + transcript) in recordings/, this Mac only
show_cursor: true             # false: no element position is read, no `pointer` is sent
pixel_route: false            # true: click at an element's position when nothing else reaches it (not yet tried; keep off)
show_me: false                # true: before each live step, annotate the control it presses; a menu command is named as text
sound_match_enabled: false    # true: keep sound exemplars (vectors only) of short commands and let the recognizer use them
act_early: false              # true: a clear, safe request starts while the talk key is still held (see "Start before I finish speaking")
mic_device: ""                # the microphone's device id; empty: the system default input (restart to apply)
mic_muted: false              # true: nothing is captured; a press says the microphone is muted
hands_free: false             # true: listen without the key for "Reflex, ..." (see "Hands-free and mute")
instructions: ""              # custom instructions for the planner (see "What the planner is told")
app_notes:                    # a note per app for the planner, by bundle id: com.apple.Notes: "..."
plan_memory: false            # true: the planner sees the last few requests made in plan_apps apps (no slot values)
pick_auto_run: true           # a safe model pick runs without "Did you mean ...?"; false: every pick asks
ocr_locate: false             # true: "draw around ..." reads the front window's text when the tree has nothing (Screen Recording)
act_early_stable_ms: 300      # how long the same match must hold on the words heard so far (a target value, not measured)
speed_mode: balanced          # pause after each passed step: deliberate 0.6 s | balanced 0.15 s | fast none; checks unchanged
background_mode: false        # true: real input acts inside the app (pointer and front app left alone) where it can
menus:
  enabled: false              # true: read app menus and use their routines (off until it has run on real apps)
learn:
  enabled: false              # true: learn a routine from a verified step-planned request (needs the fallback)
tier2:
  enabled: false              # true (a build with the tier2 feature): the local decision model picks when tier 1 cannot
```

With `keep_audio: true` each press is saved in the support folder's
`recordings` folder (nothing is uploaded; an unreadable config keeps it
off). The hello and `reflex doctor` say so. `reflex recordings
path|count|clear` shows the folder, counts the presses, and deletes them
(after saying how many).

At start and after every change of the routines (reload, learned phrase,
menu scan) the recognizer gets the command phrases to prefer: the yes and
no answer words, every trigger of every active routine without a slot,
then the generated app routines' open, quit, close, switch to, go back to
and bare-name triggers (every app's first phrasing before any app's
second), then learned phrases; deduplicated, at most 500. Only the count is
logged. Without `RNNTJoint.mlmodelc` (`download-models.sh tdt`) recognition
runs as before and `doctor` says how to fetch it.

**Front-app phrases** (`src/front.rs`). The recognizer also gets the
commands about the app in front (`set_front_phrases`), so "quit slack" is
easier to hear while Slack is in front. Best first, at most 64 (the
recognizer's own limit): the app's generated quit, close, switch to and
open phrasings with every name variant, then its hand-written triggers,
then its menu routines' triggers (scanned, or standard such as "hide this
app"), then its learned phrases; only active routines without a slot,
through the same grouping as the global list. "hide <name>" is not added
(no routine has it). The table is built after every load, reload, menu
scan and learned phrase; the app in front comes from the shell's
`app_activated` and from the session's own reading at each request and
after each run. A change only looks the app up and queues the list for one
background thread, so a press never waits on the recognizer. The list is
empty when no app is known to be in front, for an app with no phrases, and
for the whole of practice mode; Reflex's own windows change nothing.

`REFLEX_HOME` moves the whole support folder (config, routes, entities,
store, log). The tests use it.

## Logs

The app opens the request log with action records on
(`cli::log_options`): beside `requests.jsonl`, `actions.jsonl` gets one
line per action with the seven clocks of plan v2 section 12 (connection,
observation, transport, inference, dispatch, app response, feedback), the
gate's decision, the confirmation and retries. `reflex-log` never writes
typed text, an `AxSet` value or a free-text call argument there, and keeps
every file at mode 0600. With `log_text: false` no request text reaches
any log file either (`tests/log_text.rs` checks every file of a real log).
With hashed requests (`REFLEX_LOG_HASH=1`) the action records go through
the same text-free path (`record::for_request_log`): URLs, titles, chosen
values, check predicates and errors are dropped, the clocks stay
(`tests/log.rs` checks that no query or contact name reaches any file).

Each request also writes one resolution record (`record_resolution`):
the intents it resolved into (routine, verb, app, slots by name and type,
skipped when the goal already held; a step plan as one intent with no
routine and its slot names only) and `retries`, the sum of its action
records' retries. A slot value is kept only where the log keeps request
text: never for a secure slot or a plan's slot, none at all with
`log_text: false` or hashed requests (`without_values`), none when a
correction came from the screen, and a screen name put back as heard
otherwise. Every wrapper (`Capture`, `TextFree`, `LogTextSwitch`, the
hashed path) passes it on (`tests/resolution.rs`).

## Step planning, for allowed apps only

`fallback.plan_steps: true` lets the fallback plan steps over the
accessibility tree when it picks no routine, with
`reflex_plan::PlannerConfig::step_loop()` (a goal first, an `expect` on
every step, at most 12 steps, 6 turns, 2 re-plans and $0.02 per request)
and the store. It runs only when the app in front is listed in
`fallback.plan_apps` (bundle ids, compared with the app id and its map's
bundle id), checked before anything is asked, connected or sent; otherwise
the request ends `plan_not_allowed` and a notice names the app. The list is empty
by default: sending a real app's tree to the provider needs the human's
go-ahead per app, so the only id used in tests and here is the fixture's,
`dev.reflex.fixture`. The planner's goal is passed to the executor's
end-of-plan wait; a goal that did not hold fails the request as
`check_failed`, one that could not be read as `planner_failed` (the
planner's errors map through `PlanError::outcome`). Each plan writes one stats line to stderr (counts and whether
the goal held, never its text). The pill says "Step planning is off for
this app" (or "Step planning needs an app in front"). The allowlist rule
is `reflex_plan::plan_allowed`, the planner's own.

A plan may move between apps ("open notes, then open safari and …"):
each step acts on the app it moved to, and the planner's next look reads
that app's tree (`fallback::step_app`). A launch step acts on the app it
launches; any other step on the app in front. Only apps on `plan_apps`:
the launch of an app off the list stops the plan before that step
(`plan_not_allowed`, "step planning is not allowed in <App>"), and an app
off the list that comes to the front is neither read nor acted on (the
plan stays on the last allowed app). The goal is judged in the app the
plan ended in.

The plan starts in the allowed app the request names, by its installed
name as whole words (`fallback::request_app`): an app named right after
"in", "dans", "on" or "sur" first ("open the Reflex Bench folder on my
desktop in finder" with Notes in front starts in the Finder); otherwise
the first allowed app named ("open notes, then …" with the Finder in
front starts in Notes), leaving out a name that is part of a file or
folder name (followed within three words by "folder", "file",
"document", "dossier" or "fichier"); otherwise the app in front. An app
off the planning list is never chosen, and does not hide an allowed one
named later. A goal the planner could neither prove nor refute (a partial
read, `PlanStats::goal_unknown`) ends "done, not verified: the goal could
not be read in full" (outcome `check_failed`, as a routine whose goal went
unverified), never "goal not reached". The tree the executor read after a
step whose check passed, when read in full or when it shows an open
context menu (after `element.show_menu`), is handed back as the
planner's next observation (at most 1 s old, used once; a partial one
stays marked partial).

### The pick and the planner at the same time

When the request escalates, step planning is allowed where the plan
would start, nothing needs a correction confirmed, and the spend guard
allows both calls together (`Parts::parallel_spend`,
`fallback::ParallelSpend`: the pick's worst case from its real body plus a
first planner turn of `fallback::FIRST_TURN_BYTES` must fit the
per-request cap, the planner's own request cap and the day and month),
the routine pick, the planner's connection, its tree read and its first
turn go out at once. The planner runs on a thread of its own and every
event it sends waits at a gate: nothing is delivered or shown before the
pick answered nothing or was turned down by the usual rules (coverage,
several parts, another app…). A pick that would be offered cancels the
planner and runs or asks exactly as before. A stop (Esc twice, a new
request, the socket's cancel) cancels both. When the cap does not allow
both, the order stays one after the other. Only Claude has a picker, so
an OpenAI-compatible fallback keeps the old order.

The provider's connection is warmed (`fallback::Warm`, the provider's
`warm`: opens the connection and checks the key and the model, sends
nothing of the user's) when `serve` starts, after a fallback switch, and
while a pick runs; never without a provider. A bad key or model still
fails the request with the same "fallback: …" line.

`fallback.planner_thinking` (`off`, the default, or `default`: the
model's own thinking; also the Settings key `planner_thinking`, and
`reflex run --planner-thinking off|default` for one run) reaches Claude
through `AnthropicConfig::for_planner`.

## Window commands

"minimise this TextEdit window", "put Notes in full screen", "move the
Safari window to the left half", "maximise System Settings", "centre the
Notes window", "open a new Finder window", "unminimise the Notes window"
(`window::parse`). Tier 1, no model, tried when the matcher finds no
routine (before the app lookup and the model pick). A request is a window
command only when every word is accounted for: the command's own words
(British spellings too), at most one app name (installed apps and their
known names, up to three words), and words that name nothing ("the",
"this", "window", "put", "move", "screen", "please", …). Anything else
("minimise all windows", "close the second window", "a new Safari window
with example.org in it") is not one and goes on as before.

Each runs one of the store's global window routines (`window.minimize`,
`window.restore`, `window.full_screen`, `window.exit_full_screen`,
`window.left_half`, `window.right_half`, `window.top_half`,
`window.bottom_half`, `window.maximize`, `window.center`,
`window.new_by_menu`: one direct accessibility call each, no key) on the
named app's focused (else main) window, else the front app's. The app is
not launched or brought forward; a named app that does not run says
"<App> is not open." (`app_unreachable`). The sentence names the app
("Minimize TextEdit's window"). Closing a window is not a window command:
"close this window" stays the shadow routine that asks every time.

## Learning routines (`learn.enabled`, off by default)

With learning on and the fallback on (`src/learn.rs`, `reflex-learn`):

1. A step-planned request in an app on `fallback.plan_apps` is traced
   (`TraceRecorder`): each step as planned, the tree before and after it,
   and the executor's record of it (check, retries, clocks, gate decision),
   through the session's capture after redaction. Not traced: a dry run, or
   a request with a restart correction or a word corrected from the screen
   (own or inherited).
2. When the request ended well and every step passed a deterministic check
   (`Trace::verified`), a background thread asks the fallback's provider,
   once, to lift it into a routine (the same spend guard counts the call;
   with the day's or month's cap reached nothing is asked: "Not learned:
   Daily budget reached"). `reflex-learn` checks the answer against the run
   and stores it in `shadow`; a notice says "Learned a routine from this
   request: it asks before it runs". The run's real values
   (`TraceSecrets`) stay in memory: never logged, stored or sent. Only the
   request and its steps are sent, never a tree.
3. A shadow or demoted learned routine is run only through the learned
   path: the request, matched again, must give exactly one such routine,
   at or above its `accept` threshold, with every slot filled; two
   candidates, an ambiguous or unresolved slot, or an active routine
   (which goes through tier 1's confident match only) run nothing there.
   It always asks "I learned this from last time: <sentence>. Run it?"
   first; no is `not_confirmed`, nothing sent. A learned routine with a
   risky step asks that question even when active, and the gate still
   confirms the step.
4. After each live run of a learned routine its promotion is updated
   (`record_run`): clean (every step delivered or skipped on a check that
   held, at least one delivered, goal held) counts, a failed check or goal
   demotes it, anything else (dry run, declined, goal already true) changes
   nothing. Active after a replay with another value and two clean runs;
   the notices say when it is promoted or demoted.

The fingerprint of the values a routine was learned with (one-way hashes
per slot, never the values) is stored with the routine
(`Promotion::learned_from`), so promotion goes on after a restart; a
demotion clears the progress and keeps it. A routine learned before it was
stored has none: it can be demoted, not promoted. `set_setting learn_enabled`
turns it on or off between requests (`tests/learn.rs`).

## Updated apps (route registry)

When an app comes to the front (each request's front app, and the app in
front at start), the session notes its version with the store
(`note_app_version`), in the menu scans' form (`plist:<hash>` of its
`Info.plist`), only when it changed; a menu scan notes its version too. A
routine scanned or verified on another version is then read as `shadow`,
and the matcher is rebuilt before anything is matched. Nothing is shown
unless a request names such a command and nothing else runs it (a fresh
menu scan lifts a menu routine at once): the pill then says "<App> was
updated; checking this command again", and the request is not sent to the
fallback.

## A question and its answer (follow-up answers)

When a request ends asking for one slot (plan v2 7.1), the question names
what is missing in the user's words: "Quit which app?", "Open which app?",
"Message who?", "Say what?", "Did you mean Maria Garcia?" (`src/ask.rs`).
The next request, spoken or typed, within 20 s is tried as the answer
first:

- After a bare verb, the verb and the answer are matched together ("quit"
  then "chrome" is "quit chrome"), so the matcher's own rules for that
  slot apply; then with the app in front named ("... in fixture"). A text
  slot made only of the answer's words is emptied and asked for in turn.
- For a known routine, the asked slot is filled: an offered candidate (by
  name, or "yes" for the only one), a cached entity of the slot's kind, an
  installed app by name or unique prefix, or the words themselves for a
  text slot. Then the routine runs, or asks for its next empty slot.
- It runs through the same gate and confirmation as if said in one go.
  While a question is open, a spoken answer prepares and commits nothing
  before its final transcript.
- A command of its own (it fires a routine whose verb it says, "open
  slack", or asks for a slot of its own) is a new request and drops the
  question. "cancel" or "never mind" drops it. Esc or a dismissed pill
  (`cancel`), a mode change and practice mode drop it.
- An answer that resolves to nothing is told so and asked once more; the
  next miss drops the question.
- The log holds the question's request (`needs_slot`) and one resolved
  request with the combined words (none with `log_text: false`).

The shell needs nothing new: the question is the existing `ask` message.

## Practice mode

`practice_start` (from the shell) starts a list of about 60 commands this
user can say, built on this Mac (`src/practice.rs`): phrases misheard
before first (the request log's spoken no-match entries, mapped to the
closest known command; read only while `log_text` is on), then the
hand-written and everyday routines' triggers, then open, quit and switch
phrases for the apps (apps recently in front first). The order is the same
for the same routines. Nothing is sent anywhere.

While practice is on, a talk-key press is transcribed and **nothing** is
matched, prepared, executed or sent to the fallback; no request record is
written. Each press is kept in the `recordings` folder with the phrase as
its label, **whatever `keep_audio` says: starting practice is the
consent**. Keeping is decided per press: before each practice press the
session hands the recognizer a one-press target (`set_practice_keep`,
used up by that press even if it fails to start); the standing
`keep_audio` folder is never changed, so nothing outside practice is kept
because of it, and leaving practice leaves no keep state behind. A take
cut short (the talk key used in a shortcut, or practice stopped during a
press) is discarded (`discard_live_keep`); so is any normal press dropped
as part of a shortcut, and a dropped spoken answer to a prompt. The
front-app phrases are off during practice. Each phrase gets one take: after a press
the list moves on, heard right or not (`last_ok`: the final transcript
equals the phrase after the matcher's normalisation); `practice_skip`
moves on without a take, and a skipped phrase is not kept. Practice ends on
`practice_stop`, at the end of the list, or when the shell goes away;
normal behaviour resumes.

`practice_start` with `"set":"short_commands"` practises the short spoken
commands instead (`reflex_store::short_commands`, the first trigger of
each): each is asked five times, shuffled, never the same phrase twice in
a row. With `sound_match_enabled` on, each take heard right becomes a
sound exemplar of its command.

## The serve protocol

`reflex serve` reads JSON lines on stdin and writes JSON lines on stdout.
Each line is one object with a `type`. Nothing goes over the network; the
only socket is the local engine socket below. The reference is `src/protocol.rs`, and the shell's copy is
`swift/Sources/ReflexProtocol`.

The engine speaks first, and its hello carries the protocol version (now
`1`). A shell that does not know the version stops the child. Fields and
messages marked as added in version 1 (`command_key`, `permissions`,
`speech`, `check_permissions`, `get_settings`, `set_setting`, `settings`,
and since then `pointer`, `pointer_hide`, `automation`,
`check_automation`, `request_automation`, `show_cursor`, `circle`,
`circle_move`, `circle_clear`, `shape`, `shape_move`, `shape_clear`,
`drawings_closed`, `listening`, `destinations`) are backward
compatible: optional in the
hello, and an older shell ignores unknown fields and message types, so the
version stays `1`.

Engine to shell:

| type | fields | meaning |
|---|---|---|
| `hello` | `protocol`, `version`, `mode` (`dry_run`/`real`), `talk_key` {`name`, `keycode`}, `command_key`? {`name`, `keycode`, `modifiers` [`command`/`option`/`control`/`shift`]}, `overlay` {`position`, `linger_ms`}, `spend`?, `notes`, `routes_dir`?, `log_file`?, `permissions`? {`accessibility`, `input_monitoring`} (the engine process's own, read at start), `speech`? {`state` (`off`/`loading`/`ready`/`unavailable`), `line`} | first line |
| `status` | `state` (`idle`/`listening`/`working`/`done`/`failed`/`stopped`), `line`, `ms`?, `dry_run`, `reason`? | state changed; `line` is ready to show |
| `partial` | `text` | live transcript |
| `corrected` | `text`, `parts` [{`text`, `heard`?}] | the final transcript after vocabulary correction; a part with `heard` was corrected (the shell underlines it) |
| `heard` | `text`, `parts` | the final words of a press, every time, before the corrected line and the intended outcome |
| `intended` | `text` | intended outcome, before any action |
| `ask` | `text` | question for one missing slot; nothing ran |
| `reply` | `id`, `text`, `speak` | an answer from Reflex itself (what can you do, the time, the app in front, spend); nothing ran |
| `step`, `notice` | `text` | a step ("would …" in dry run); anything else |
| `annotate` | `x`, `y`, `w`, `h`, `label`?, `step`?, `total`? | show-me: a live step is about to press or click this on-screen control (see "Show-me mode") |
| `annotate_menu` | `path` [string], `step`?, `total`? | show-me: a live step runs this menu command; text only, never a position |
| `annotate_clear` | | the request that sent an annotation ended |
| `circle` | `x`, `y`, `w`, `h` (what can be seen of the element, global screen points, origin top left of the main display), `label`? (the element's label, never a secure value), `hold_ms` (6000) | "draw around …": the yarn ball loops yarn round this, for `hold_ms` (see "Draw around") |
| `circle_move` | `x`, `y`, `w`, `h` | the held loop's element moved or changed size: the loop moves with it without being drawn again; ignored when no loop shows |
| `circle_clear` | | take the loop away now: its element went away or left the screen, the request was stopped, or a new request began |
| `shape` | `id` (string, `<request id>-<n>`), `kind` (`box`/`circle`/`arrow`/`label`), `x`, `y`, `w`, `h` (the element as seen, global screen points), `to_x`?, `to_y`? (an arrow's head; then `x`…`h` is its tail, a zero-size frame), `label`? (a label's text), `number`? (from 1, several targets or "number the …"), `hold_ms` (8000) | draw one shape round, at or on an element (see "Drawing shapes") |
| `shape_move` | `id`, `x`, `y`, `w`, `h` | that shape's element moved: the shape moves with it (an arrow's tail moves; the shell shifts its head by the same delta) |
| `shape_clear` | `id`? | take that shape away, or every shape when `id` is absent |
| `listening` | `on` | hands-free listening started (`true`: the microphone is open without the key) or ended |
| `destinations` | `items` [{`name` (provider and purpose, e.g. `anthropic (routine pick)`), `host`, `local`, `sends` [what may be sent, e.g. `request text`, `accessibility tree`, `custom instructions`, `recent requests`]}] | where data may go under the configuration now; after the hello and after every `set_setting`. Empty: nothing leaves the engine |
| `mode` | `mode` | the mode changed |
| `confirm` | `id`, `description`, `reasons`, `countdown_ms` | ask the user |
| `confirm_closed` | `id`, `confirmed`, `reason` (`answered` by the shell or by voice/`timed_out`/`cancelled`) | hide the prompt; always sent before any step the answer allows and before the final status |
| `spend` | `line` | fallback spend figures |
| `error` | `message` | a line from the shell could not be used |
| `bye` | | last line |
| `permissions` | `permissions` {`accessibility`, `input_monitoring`} | answer to `check_permissions`: the engine process's own permissions, read at that moment |
| `speech` | `state`, `line` | the speech status changed (models loaded or failed); a `notice` with the same line is sent too. Speech is optional: typed requests work in every state |
| `practice` | `active`, `phrase` (or null), `index` (from 0), `total`, `last_heard` (or null), `last_ok` (or null) | after `practice_start`, `practice_skip`, `practice_stop` and every press during practice; `active: false` with `phrase: null` when finished or stopped |
| `pointer` | `x`, `y`, `w`, `h` (global screen points, origin top left of the main display), `action` (`press`/`click`), `label` (the control's title, or null) | a live step is about to press or click an on-screen control (see "The drawn cursor") |
| `pointer_hide` | | the request that sent a `pointer` ended, whatever its outcome |
| `automation` | `targets` [{`bundle_id`, `name`, `state` (`granted`/`denied`/`not_asked`/`unknown`)}] | answer to `check_automation` and `request_automation` (see "Automation") |
| `settings` | `settings` {`keep_audio`, `log_text`, `menus_enabled`, `fallback_enabled`, `confirm_countdown_ms`, `show_cursor`, `learn_enabled`, `speed_mode`?, `background_mode`?, `tier2_enabled`? (only in a build with tier 2), `show_me`?, `sound_match_enabled`?, `act_early`?, `mic_device`?, `mic_muted`?, `hands_free`?, `instructions`?, `app_notes`? {bundle id: note}, `plan_memory`?, `pick_auto_run`?, `preferences`? {`nicknames`, `defaults`, `notes`} (read only, see "Things to remember"), `ocr_locate`? (only in a build that can read the screen), `fallback_provider`?, `openai`? {`label`, `base_url`, `model`, `output`, `input_usd_per_mtok`, `output_usd_per_mtok`, `local`, `key_account`, `built_in`}, `recordings`?, `spend_today_usd`?, `spend_month_usd`?} | answer to `get_settings` and to every `set_setting`, applied or not: always the full state. `recordings` is the count of kept presses, the spend figures come from the spend guard's ledger; each is absent when it cannot be read |

Shell to engine: `hello` {`protocol`} (optional), `typed` {`text`},
`talk_down`, `talk_up`, `talk_cancel`, `speaking` {`on`} (see "Reflex's own voice"), `confirm` {`id`, `yes`},
`confirm_shown` {`id`, `fully`} (the prompt is on screen; `fully` when no
text is cut: a spoken yes needs it), `cancel`
(stop the request and decline any open prompt), `set_mode` {`mode`},
`reload`, `undo` (revert the last correction), `edit` {`text`} (the user
corrected the last transcript: learned as a user correction, then run),
`replay` {`id`} (run the stored request with that `request_id` again as a
dry run, whatever the mode: nothing is sent, no model is called (no
fallback, picker, learned routine or tier 2), an open question is not
answered by it and "undo that" is not replayed; it is answered like a
typed request, and recorded as a new dry-run request. A request whose
words were not kept (`log_text: false`, a hashed log) or that is not in
the log gets a `reply` saying it can't be replayed; nothing runs),
`spend`, `check_permissions` (answered with `permissions` in any state,
mid-request included, read afresh and never prompting), `get_settings`,
`set_setting` {`key`, `value`}, `app_activated` {`bundle_id`, `pid`} (an
app became frontmost, as the shell observed it: feeds the history "switch
back" uses and the front-app phrases; Reflex's own bundle ids are
ignored; an empty bundle id means the front app is unknown; never
answered), `check_automation` (answered with `automation`, never
prompting), `request_automation` {`bundle_id`} (setup's button: shows the
system prompt for that app, answered with `automation` once the user
answered),
`practice_start` {`set`? (`short_commands`)}, `practice_skip`, `practice_stop`,
`drawings_closed` (the user closed the drawings: the engine stops following
the loop and every shape; never answered), `quit`. Closing stdin
is the same as `quit`.

### Settings (the Settings window)

`get_settings` and `set_setting` are answered at once, in any state, with
`settings`. Keys: `keep_audio`, `log_text`, `menus_enabled`,
`fallback_enabled`, `show_cursor`, `learn_enabled`, `background_mode`,
`show_me`, `sound_match_enabled`, `act_early`, `tier2_enabled` (only in a
build with tier 2), `mic_muted`, `hands_free`, `plan_memory`,
`pick_auto_run`, `ocr_locate` (only in a build with the `ocr` feature)
(booleans),
`mic_device` (a device id string, empty for
the system default; one line, at most 256 bytes; applies at the next
start), `speed_mode` (`deliberate`, `balanced` or `fast`), `confirm_countdown_ms` (a whole number,
3000 to 60000), `instructions` (a string, at most 1024 bytes),
`app_note` (`{"bundle_id": "com.apple.Notes", "text": "..."}`, at most
1024 bytes; empty text removes the note; written as
`app_notes.<bundle id>`), `fallback_provider` (`none`, `anthropic` or
`openai_compatible`), `openai_label`, `openai_base_url`, `openai_model`
(strings, one line, at most 256 bytes), `openai_output` (`lines` or
`tools`) and `openai_input_usd_per_mtok`, `openai_output_usd_per_mtok` (0
to 1000, or null). An unknown key, a wrong type or a value out of range is
answered with an `error` (its message names `set_setting`, which the shell
treats as a refused change, not a request error), then `settings`;
nothing changes.

A change is written to `config.yaml` first (`src/settings.rs`): only the
one value on its line changes, every other line and comment is kept byte
for byte, an absent key is added (a nested one inside its mapping:
`menus.enabled`, `fallback.provider` as `anthropic` or `none`). The file is
replaced through a temporary file and a rename, with its permissions. A
file that cannot be read or is not valid YAML for Reflex is not touched,
the change is not applied, and a `notice` says why (after a broken file at
start the engine runs in its careful defaults: dry run, no request text,
no audio kept). Only then is the change applied, without a restart:

- `log_text`: from the next record written to the log.
- `keep_audio`: from the next talk-key press that ends (Mac target; the
  fixture target has no microphone).
- `confirm_countdown_ms`: from the next prompt.
- `show_cursor`: between requests, the executor is rebuilt with or without
  the target observer.
- `speed_mode`, `background_mode`: between requests, the executor is
  rebuilt with the new speed or live mode (`Background` instead of
  `Drive`; a dry run stays a dry run). A speed changes only the pause
  after each passed step (`settings::speed_line` has the shell's text:
  deliberate "Pauses 0.6 s after each step, so you can follow it. Checks
  are the same.", balanced "Pauses 0.15 s after each step. Checks are the
  same.", fast "No pause between steps; each step still waits for its
  check.").
- `mic_muted`, `hands_free`: at once, in the recognizer (Mac target).
  Hands-free that turns itself off (it could not record) is shown as off
  in `settings`, with a `notice`; the file keeps what the user chose.
- `instructions`, `app_note`, `plan_memory`, `pick_auto_run`,
  `ocr_locate`: between requests (turning the memory off forgets it;
  turning `ocr_locate` on warms the text recogniser once).
- `fallback_provider` and the `openai_*` keys: the fallback is built again
  as at start (an `openai_*` change only while the provider is
  `openai_compatible`), with a `notice`.
- `learn_enabled` (`learn.enabled`): between requests; a notice says when
  the fallback is off, as nothing is learned then.
- `menus_enabled`, `fallback_enabled`: the session takes them between
  requests (a change during one waits for its end). Turning the fallback on
  builds it exactly as at start: the key must be stored (Keychain or
  `ANTHROPIC_API_KEY`) and the spend guard applies; a `notice` gives the
  result. Its `model` and `plan_steps` are read from the file then.

Privacy settings (`log_text`, `keep_audio`) change only through an
explicit `set_setting`; nothing else writes them.

### Reflex's own voice

`speaking` {`on`} from the shell: while on, the microphone stays closed. A
talk-key press is dropped by the reader (and by the session), a press
still being heard (no final yet) or a spoken answer to a prompt is dropped
and the microphone stopped, so Reflex never transcribes its own voice.
The next press after `speaking` off opens it as usual
(`tests/speaking.rs`).

### The drawn cursor

With `show_cursor` on (`reflex serve` only), the executor gets a target
observer and the Mac's frame reader. Just before a live step presses or
clicks an on-screen control (a frame with a size), the session queues one
`pointer` on the event channel, from the executor's own hint thread,
never on the delivery path. Typing, focus, a hint with no frame and a
control with no size send nothing; a position is never made up. `label`
is the control's title, never for a secure field, never a value or typed
text. When the request ends (any outcome) a `pointer_hide` follows if a
pointer was sent; one lock orders a late hint against that end, so no
pointer follows the hide. The executor hands hints to its own thread, so
a run can return before its last hint arrived: every frame read that
found a frame is counted before its hint is sent, and the end waits for
the session to have received as many (at most 100 ms, only reached when a
read finished after its hint went without it). A press or click of a
menu, menu item or the menu bar is never shown. Dry runs send nothing and read no frame (the
executor fires no hint). With `show_cursor` off no observer is set and no
frame is read. No frame reaches a record or a log.

### Show-me mode

With `show_me` on, before a live step presses or clicks an on-screen
control the session sends `annotate` (its frame, title and the step: "Send
· 1 of 3" in the shell), from the same hints as the drawn cursor (frames
are read when either is on). A menu command is never pointed at: before
the run the session sends `annotate_menu` with its path ("View › Week" in
the pill; a menu routine read from the app's menus is named by the path
stored with its scan, `SqliteStore::menu_item_path`, also when its
shortcut runs, or by its item's title for a scan stored without paths). `annotate_clear` ends the request when
anything was annotated. Dry runs send nothing and read no frame.

### Draw around

"Draw around the send button", "circle the search field", "highlight the
sidebar", "point at the third row", "show me where the save button is",
"where is the search field", "draw around my next meeting in my
calendar"; in French "entoure le bouton envoyer", "montre-moi où est le
champ de recherche", "où est la barre latérale", "pointe sur la troisième
ligne", "entoure ma prochaine réunion dans calendrier". A typed or spoken
request that `locate::parse_locate` accepts is handled by the session
before the matcher (`Session::try_locate`), all on this machine, with no
model: it never reaches the fallback, and a spoken one is decided at its
final only (nothing is prepared on its partials, so an app it names is
never launched).

1. The app: the one named ("in my calendar", by any of its names, from
   the installed apps, the apps found on demand and the apps of the
   routines), else the app in front. A named app that is not running or
   has no window: "Calendar is not open." (never launched). A named app
   behind another is brought to the front (live only, never in a dry
   run); an app not named never is.
2. Its accessibility tree is read and `locate::find_choices` ranks the
   front window's elements (frames rank ordinals by position). Nothing
   found: the app is read again every 250 ms for up to a second (a sheet
   or a list still opening), then "I can't find save button in Mail. I
   looked in Mail's front window for: save, button." (so a mishearing
   can be told from a miss).
3. Several elements fit equally well: "Which one? 1. Archive (Inbox) or
   2. Archive (Drafts)?" The answer ("the second one", "2", "last", "the one
   in drafts", "never mind") draws round the element chosen, read again
   from the app; another request drops the question.
4. Found: its frame is read now, cut by its scroll areas and window, and
   by the display it is on (`CGDisplayBounds`). No part of it can be seen:
   "It is in Mail but scrolled out of view." (nothing scrolls). Else
   `intended` (the pill shows the user's words → the element's label) and
   `circle`.
5. While the loop is held (6 s), the frame is read again eight times a
   second: a move sends `circle_move`, and `circle_clear` goes when the
   element goes away or leaves the screen, on Esc (`cancel`), on Esc twice,
   or when the next request begins.

A dry run reads no frame and draws nothing: the line says "Dry run: draw
around Send (not done)". The request record has routine `locate` and the
app, with outcome `done`, `needs_slot` (asked which one), `unlocated`
(not found, out of view), `app_unreachable` (not open) or `no_window`;
never a position, never the element's label (only the request's own
words, as for any request). The label sent in `circle` follows
`locate.rs`: a password field by its title only, never its value; nothing
in the menu bar or a menu is ever found.

Ties are broken as Freefall does where it helps: an element in an open
sheet, dialog or popover wins over one behind it, then a control over
plain text or an image saying the same.

**Ways of asking.** Besides the forms above: "make / draw / put / add /
place a circle, loop, ring, box, rectangle, arrow or highlight around /
on / at / to X", "circle around X", "outline X", "mark X" (never "mark …
as …"), "show me (where) X (is)", "where is X", "point at / to X", each
with or without "please", "can you", "could you", "I want you to". A box
or an arrow is a shape (`shapes.rs`); the rest a locate request.

**What is dropped from the description.** "my", "the", "this", "that",
"current", and the name of the app in front, whole or by its first words
("T3" for "T3 Code"). A word naming another app right before a list item
("my latest Slack message") makes that app the one searched.

**List items** ("message", "email", "item", "note", "event", "file"; also
in French) have no role of their own: the window's scroll areas are taken
largest first (by frame, else by the words they show), and in the first
that has one, the dominant group of repeated siblings (one parent, one
role: rows, groups, articles, texts; two or more showing text; of similar
width when frames are known; a few big layout blocks holding a list are
skipped) is the list. An email list is rows, tried in every area first.
"latest" / "last" / "bottom" is the bottom-most item in view, "first" /
"top" the top-most, "second" the second; an email's "latest" / "newest"
is the top row (a mailbox lists the newest first). Other description
words narrow the items; a word found in no item at all is left out, so
a misheard app name does not sink the match. No ordinal: the one left,
else "Which one?" over the last few. "line" and "paragraph" are rows and
texts.

**Partial matches.** When no element has every word, each scores the
share of the said words it has (its own words 1, a labelled ancestor's
½, a role word that fits 2 of 2) and needs at least one of its own: the
best is taken when it reaches 0.5 and leads the next by 0.15, else up to
five that reach 0.5 are offered as numbered choices, else nothing.

**Deeper reads.** A locate request reads the app with deeper limits than
other reads (`draw::LOCATE_MAX_DEPTH` 96 levels, 8000 elements, 200 rows
a list, 3 s), as web and Electron windows nest far below the default 40
levels.

**Text on screen** (`ocr_locate`, off by default; `src/ocr_locate.rs`).
When the tree has nothing that fits, and only then, the front window is
captured once (ScreenCaptureKit through `reflex-ocr`, cut to the display
it is mostly on), its text recognised on this Mac (Apple Vision), and the
best match drawn round (`circle`, labelled with the user's own words). The
picture is dropped right after recognition; neither it nor the text read
is sent, logged or stored. Never for a socket request, never in a dry run,
never when the app shows a password field or its front window was read
only in part (a password field could be in the part not read): "… and I
don't read the screen while a password field is showing or could be in a
part of the window I could not read." The app is read again right after
the capture; a password field or a partial read then drops the image
before anything is recognised. Without Screen Recording
nothing is captured: "… Reading the text on screen needs the Screen
Recording permission, which Reflex does not have, so nothing was read."
The text in several places: "I see “…” in 2 places in Mail's window. Say
a few more words of it." Not there either: "I can't find … in Mail: not in
its front window, nor in the text on screen." The recogniser is warmed
once at start when the setting is on (its first call is slow). The real
capture exists only in a build with the `ocr` cargo feature
(`scripts/bundle.sh` turns it on); without it the setting is not offered.
Not yet run on a real screen.

**Several displays.** Accessibility frames, `CGDisplayBounds` and the
shell's drawings share one space: global points, origin top left of the
main display, so a display to the left has negative x and one above
negative y. An element is cut to the display it overlaps most
(`locate::display_of`), and an arrow (`shapes::arrow_at`) comes from the
side with room on that display, its tail kept on it. The pixel route
(reflex-act) clicks at global points too, with no conversion.

### Drawing shapes

"Put a box around the send button", "point an arrow at the search field",
"label the sidebar as navigation", "number the buttons", "circle Archive
and Delete" (several targets, numbered in the order said; at most 5),
"draw a box round Archive and Inbox in Mail". `src/shapes.rs` parses them;
the session handles them exactly as "Draw around" (local only, no model,
decided at the final, the named app brought forward live only, never the
menu bar, never a stored position): each target is found in the app's
front window, the frames read now, and one `shape` per visible element is
sent with its number when there are several. "number the <things>" boxes
every match (singular or plural), numbered top to bottom as ranked. An
unclear target asks "I see several: … Say which one"; a missing one says
"I can't find … in App."; nothing is drawn then. Each shape follows its
element (`shape_move`) and goes (`shape_clear`) when it leaves the screen,
when its hold ends, on Esc, on the next request, or on `drawings_closed`.
A single "circle X" stays the yarn-ball loop (`circle`). A dry run draws
nothing. The record has routine `locate`, never a position or a label.

### Hands-free and mute

Both off by default. `mic_muted` (Settings, or `set_setting`): nothing is
captured; a press then ends with "The microphone is muted (Reflex menu or
Settings)" instead of "Didn't hear anything" (the recognizer's
`last_no_speech_reason` says the press was taken muted).

`hands_free`: the recognizer listens without the key and keeps only
utterances that start with the wake phrase ("Reflex, open Slack"; the rest
is dropped on this Mac). `listening {on}` says when the microphone is open.
Each utterance (end of utterance, final; never a partial) starts a spoken
request exactly as a press would and its "release" comes at once: the same
matcher, gate, confirmations and fallback, recorded as spoken. It is never
started early, has no short-press check, and never stops the recognizer.
A press, a typed request or a run in progress wins (the utterance is
dropped), as does Reflex speaking or practice; while a prompt is open
hands-free words are dropped, so a confirmation is never answered
hands-free. A run that cannot record turns hands-free off; the shell is
told (`notice`, `settings`).

### Things to remember (preferences)

Typed or spoken, at the keyboard only, all on this machine with no model
(`src/prefs.rs`, `Session::try_preference`):

- "remember that diary means Calendar", "remember that call Calendar
  'cal'": a nickname for an installed app. A request then says the app's name in its place
  after an app word ("open diary", "switch to diary"), and the matcher
  knows it.
- "remember that my browser is Safari", "remember that when I say music
  I mean Spotify", "remember that always open links in Safari": the
  default app for `browser`, `music`, `mail` or `notes`,
  used when a request names the category ("open my browser").
- Anything else ("remember that I prefer short replies") is kept as text
  and only passed to the planner below its custom instructions (same
  rules as `instructions`).
- "what do you remember" lists them; "forget that diary means Calendar"
  (or "forget that diary") removes one, "forget everything you remember"
  or "forget my preferences" all.

They live in `preferences.yaml` next to `config.yaml` (written through a
temporary file and a rename, owner-only; at most 50 nicknames and 20
notes of 200 bytes). An unreadable file is left alone and none are used.
`get_settings` lists them for the shell (read only); the engine socket
never gets them, and a socket request to remember, list or forget is
refused with fixed words ("Preferences are only available at the
keyboard.").

### What the planner is told

Only on a planner call (step planning), never on a routine pick or a
spoken-forms call, and only through `reflex_plan::PlanContext`:

- the vocabulary (as before);
- `instructions` and the note of the request's target app (`app_notes`;
  other apps' notes are never sent), placed by the planner below its own
  rules: they can choose among ways to do something, never change a risk,
  a check or a confirmation;
- with `plan_memory` (off by default), the last 5 requests made in an app
  on `fallback.plan_apps` (the request's target app, else the app in
  front; no app known: not kept), each with its outcome kind. A routine
  with slots is kept as its trigger as written (`send {message} to
  {contact}`), never the values said for them; any other request as its
  words as recorded (names read on the screen put back as heard). The
  list is filtered again on every planner call, so an app taken off
  `plan_apps` stops its entries being sent. Not a replay, "undo that" or a
  press with no words.

### An OpenAI-compatible planner

`fallback.provider: openai_compatible` plans steps with an
OpenAI-compatible chat-completions server (LM Studio, Ollama, llama.cpp's
server or a compatible cloud), in a build with the `openai` feature
(`scripts/bundle.sh` turns it on as it does `anthropic`; `NO_OPENAI=1`
leaves it out). Step planning only (`plan_steps`, `plan_apps` as for
Claude): the routine pick and spoken forms are Claude's. A base URL on
this Mac (`localhost`, `127.x`, `::1`) needs no key, costs nothing and is
listed as local in `destinations`. Any other server needs `https://`,
both prices and a key in the Keychain, never in the file: service
`dev.reflex.tier3`, account `openai-compatible.<label>`
(`security add-generic-password -s dev.reflex.tier3 -a
openai-compatible.lm-studio -w`). It then goes through the same spend
guard and budgets as Claude.

### Destinations

`destinations` lists every place data may go under the configuration
(`reflex_plan::destinations`): the planner (only with `plan_steps` on),
the routine pick and spoken forms (Claude), with what each may receive. It
names what may be sent, not what was sent.

### Quitting an app heard approximately

A generated "quit <app>" (`quit.<bundle id>`) runs without a prompt only
when its words match strictly (the trigger as written, the app's name in
full or as known; no fuzzy word, no sound-alike). Heard approximately
("quit crome"), it asks "Quit Chrome? Heard: …" first; no answer is a no
(outcome `not_confirmed`).

### `--no-learn`

`reflex run --no-learn "<request>"` learns and remembers nothing: no
learned phrase is added or counted, the learner is off whatever
`learn.enabled` says, no sound exemplar, no remembered yes, no
vocabulary alias, no planner memory, and "remember that …" / "forget
that …" answer "Nothing is remembered or forgotten in this run
(--no-learn)." The request log is written as usual (the benchmark reads
it).

### `--model-output-file`

`reflex run --model-output-file <path> "<request>"` (one-shot runs only:
refused with `serve`, `repl` or any other command) keeps the step
planner's raw output in memory (`PlannerConfig::keep_model_output`) and,
after the request, writes it to `<path>` as one line of JSON:

```json
{"truncated":false,"turns":["<model output of turn 1>","<turn 2>"]}
```

`turns` is empty when no plan ran; `truncated` is true when the planner's
64 KiB cap cut the output. The file is created new with mode 0600; an
existing file or a symbolic link at the path is refused (never
overwritten, never followed), and the run then exits 1 with "model output
not written: <reason>" on stderr. The text goes to that file only, never
to stdout, stderr or the logs.

When the planner answers, asks or declines without running a step
(`PlanStats::answered_without_steps`), the request fails with the model's
reply as its reason instead of "the fallback proposed no action".

Every planner the app builds (`fallback::planner_config`, serve and run
alike) carries `plan_apps`, so a plan that moves to another allowed app
reads that app's tree.

### The timing and plan lines of `reflex run`

After the request, `reflex run` prints numbers only:

```text
timing ms: match 3 pick 905 tree 410 first_byte 2100 first_action 2350 goal 2900
plan ms: turns 2 truncated_turns 0 trees_reused 1 app_switches 0 connect - rtt 210 turn 1 first_output 640 first_line 700 total 900 tree_reads 310,280
```

Milliseconds from the start of the request to the match, the pick's
answer, the planner's first tree read, its first event, the first action
delivered and the goal held (`-`: not reached; `timing::RequestTiming`,
also `Session::last_timing`). The plan line, when a plan ran, carries
`PlanStats::turns`, `truncated_turns`, `trees_reused`, `app_switches` and
the phase durations (`timing::plan_line`). When a confirmation was asked
and not given (an unattended run), one more line names the gate rules
that asked, by rule id only (`not confirmed, asked by rule: submit`); for
a `return`, the step's line also says what the gate's newline rule read,
as values only (`reflex_act::GATE_INPUTS_NOTE`). When the pixel route is
on for the run, or a step tried a pointer gesture, one more line says
whether one went out: `pointer gesture delivered: yes (tried 1,
delivered 1, pixel route on)` (`cli::gesture_line`).

`reflex run --pixel-route` turns the pixel route on for that one run
(pointer gestures, and the pixel click as the last fallback), whatever
`pixel_route` says; `serve` refuses the flag, and the setting stays off by
default. With the route on, the executor gets the frame reader even when
Reflex's cursor is not drawn. `run` also warms the provider's connection
as it starts (the connection only; nothing is sent).

### `--no-speech`

`reflex serve --no-speech` never starts the speech helper: no microphone,
no hands-free, the hello says speech is off; typed requests work.

### Speech restarting

When the speech helper process dies, the engine notices at once (its pipe
closes) or at the next key down at the latest (the process is checked
before each press). It is restarted on its own, at most 3 times in a row,
after 0, 0.5 and 2 seconds; a press that completes on a restarted helper
resets the count. While it restarts the shell gets `speech` (`loading`,
"Speech: restarting (the speech helper stopped; attempt n of 3)") and a
press shows "Speech is restarting; try again in a moment" instead of
nothing; once it is ready again, `speech` `ready`. After 3 failed restarts
speech is off until Reflex restarts (`speech` `unavailable`); typing works.

### The engine socket

The engine that holds the engine lock (`reflex serve` on this Mac) opens a
unix socket, `engine.sock` in the support folder (`src/socket.rs`), so a
local program (`reflex-mcp`) can use the running engine instead of
starting a second one. It is removed when the engine ends.

- The file is mode 0600, and each connection's peer user id is checked
  against the engine's; any other user is closed at once. One connection
  at a time: a second one gets an `error` and is closed.
- Taken from it: `typed`, `replay`, `cancel` (stops only a request this
  connection started) and `get_settings`. Anything else (`confirm`,
  `set_setting`, `set_mode`, the talk key, `quit`) gets an `error`.
- A request from it is a dry run unless the engine was started with
  `--allow-socket-real` AND the message says `"real": true`; even then the
  engine's mode applies. A replay is always a dry run. It never reaches the
  fallback, the routine picker or learned routines, never answers the
  user's open question, and is never kept for the planner.
- A confirmation for it is never shown and never answered from the socket:
  the session itself declines every question while a socket request runs
  (whatever the socket's bookkeeping says), never uses a remembered yes for
  it, and the connection gets `confirm_declined` (`description` always
  the fixed words "A step that needs the user's confirmation.", `reasons`
  gate codes only: the user's own danger words become `extra`, anything
  that is not a code `other`), the shell a notice with the step.
- A drawing or "where is" request from it never runs: before any tree or
  frame is read, it gets the reply "Drawing on screen is only available at
  the keyboard." (outcome `refused_by_gate`), nothing is drawn, and the
  user's "Which one?" is neither answered nor lost.
- It never replaces what the user does: it is `refused` ("busy: ...")
  while the talk key is held, a press or hands-free utterance is in
  progress, a prompt is open, a request runs or a user input is still
  queued; a press, typed request or hands-free request of the user replaces
  it (stopped if it runs, dropped if it has not begun, checked again once it
  has) and the connection gets `replaced`. A connection that closes stops
  its request first.

What the connection receives, one JSON object per line: `hello`
(`protocol`, `version`, `mode` always `dry_run`, `socket: true`,
`real_allowed`); then, for each request, the session's messages from the
moment the session begins that very request to its final status (`done`, `failed`,
`stopped`, `idle`), or one `refused` (`message`), or `replaced`
(`message`); `settings`; `error` (`message`). The shell sees the socket's
requests too, in full.

No text read from the screen, said or typed by the user, or kept in the
settings ever reaches the connection (`socket::for_socket`): a request's
messages carry fixed words only.

| Message | What the socket gets |
|---|---|
| `status` | `state`, `ms`, `dry_run`; `line` fixed per state ("Done (details at the keyboard).", "Dry run: nothing was done ...", "Failed ...", "Stopped.", "Nothing was done."); `reason` only when it is an outcome kind |
| `intended`, `step`, `ask` | fixed words ("Reflex chose what to do ...", "A step ...", "Reflex asked for a missing detail ...") |
| `reply` | "Reflex answered at the keyboard.", unless it is a fixed reply (the drawing refusal) |
| `error` | fixed words |
| `mode`, `bye` | as they are |
| everything else | withheld: `notice`, `heard`, `partial`, `corrected`, `spend`, `settings`, prompts, drawings, pointers, annotations, speech, permissions, destinations, practice |

`get_settings` answers without `instructions`, `app_notes`,
`preferences` and `mic_device`, and with `openai.label`,
`openai.base_url` and `openai.key_account` empty.

### One engine at a time

Only one engine may act on this Mac (`src/lock.rs`): `reflex serve` (it can
switch to real input at any time) and `reflex run` / `reflex repl` with
`--real` take an exclusive `flock` on `engine.lock` in the support folder,
held until the process ends; the system drops it however the process ends,
a crash included. A second one refuses before anything is loaded:
`reflex <command>: already_running: another Reflex engine is already
acting on this Mac (process N); quit it first`, exit code 75. Dry runs
(`reflex run` without `--real`), the fixture target and the other commands
take no lock.

A held lock is tried again for up to 200 ms (`RETRY_FOR`) before the start
is refused: a lock just let go can outlive its holder for an instant, while
a child it was starting still holds a copy of the descriptor (until the
child runs its program, which closes it). Without the retry, a restart right
after a quit could be refused; the lock tests failed about 1 run in 17 that
way when the child-spawning test overlapped the re-acquire.

### Requests in several parts

"Open notes and then switch to obsidian": the matcher (`reflex-match`,
`Matcher::clauses`) cuts a request at "and then", "after that", "and
also", "and", "then" or "also" (a comma is dropped first, so ", then" is
"then") only when every part matches a routine at tier 1 strictly, no
model; a part that names no app may borrow the app of the part before.
Otherwise the request is one part. The session runs the parts in order,
each through the gate (a risky part asks as usual), and stops at the first
part that did not complete (it failed, was declined, or asked for a slot):
"skipped part 2 of 2: an earlier part did not complete", and the later
parts show no intended line (`tests/compound.rs`).

### Barge-in

A new request while one is still in progress replaces it (`src/session.rs`,
`replace_current`; `serve`'s reader for a request blocked in a run):

- A new press of the talk key (not a repeated key down while it is held)
  or a new typed request ends the running one with the executor's own stop
  (the cancel token, between steps and inside waits): a step already sent
  is never sent again, and the step being asked about is not sent.
- Its unused hidden launch is undone under the usual rules (only a launch
  this request made, of an app that was not running, never shown).
- An open confirmation prompt is closed as "no" (`confirm_closed`,
  `confirmed: false`, reason `cancelled`).
- The replaced request is recorded with outcome `replaced` (not ok), with
  every action it delivered still in the log; nothing delivered is undone.
  A press that heard nothing leaves no record.
- The pill shows no final status for it: it goes straight to listening
  (a press) or working (a typed request). Late words of the replaced press
  are dropped (`Input::TranscriptOf` carries the utterance number).

The talk key while a prompt is open stays the way to answer it by voice
(yes or no), as before; a typed request declines the prompt.

### Start before I finish speaking

Off by default (`act_early`, the Settings switch "Start before I finish
speaking"; `src/early.rs`). What already ran before the key went up: on
partial transcripts the matcher shows the intended outcome and prepares
(hidden launch, never for irreversible, negated or exit verbs); fires wait
for the end of the utterance (key release or `EndOfUtterance`), a short
press checked for low confidence holds its fires to the final, and asks
"Did you say …?" when unsure. With `act_early` on, a request also starts
while the key is held when all of this holds, else it waits exactly as
before:

- tier 1 matches the words so far strictly with a clear lead (no rival
  within the margin), no fuzzy word, no sound-alike name, no negation;
- the routine is active, has no slot (so none can still be being spoken),
  is reversible and not irreversible by its verb or frame;
- no step declares a risk, is a risky built-in or launches or quits an
  app; the gate allows every step on what is known before the run (an
  unknown secure state asks for any step that writes text, so `type` and
  `ax_set` routines wait);
- it has an opposite that is safe to run on its own (the correction rule's
  own test), so more words that change the meaning can be undone;
- the same match has held for `act_early_stable_ms` (300 ms, a target
  value, not measured), on the partials' times or the session's own timer
  (`Input::EarlyCheck`); a press checked for low confidence must also be
  held past a short press (1.2 s).

It runs as a commit at the end of the utterance would, except that nothing
it does reaches a model: a run that misses its goal is not escalated
before the key is released (the fallback, the routine picker and learned
routines also refuse while a spoken request's key is held with no final).
The first decision of the end of the utterance (or the final) settles it:
the same routine is not run again when the early run reached its goal (a
failed one runs again then, and escalates from there with the words of
the whole request); anything else means the meaning changed, and the existing
correction rule undoes the early run with its opposite (outcome
`heard_differently`) before the new decision is handled. A final that
contradicts it later gets the matcher's own correction. A talk key used in
a shortcut undoes it the same way. Requests with no safe undo (open, quit,
anything without an opposite) never start early: there is no safe rule
for their continuation.

### Short spoken commands

On this Mac the recognizer gives each press a verdict
(`wait_press_verdict`: short or not, confidence, the command). Each final
also carries the recognizer's own part (`FinalInfo`: short, low
confidence, audio length): a press the final says was long is never asked
about and waits for no verdict; the verdict adds the personal sound match.
A short press (under 1.2 s) holds the fires the matcher commits at the
key's release until the final, where its verdict is known; a short press
heard with low confidence asks "Did you say “back”?" on the confirm prompt and
runs only on a yes (outcome `not_confirmed` on a no). A routine with a
risky step keeps the gate's own confirmation instead. With no verdict (the
fixture, typed requests) nothing changes.

With `sound_match_enabled` on, a short command (one or two words) that ran
and was not refused, and a practice take heard right, add the press's
pooled encoder vector as an exemplar of the command (vectors only, never
audio), kept in `exemplars.bin` in the support folder and handed to the
recognizer, which may then use the sound match in its verdict. Off, the
recognizer gets none and the file is kept. Undoing a request (`undo`, or
"undo that") takes back the exemplar that request added, and one whose
vectors had not arrived yet is never added. The Settings window's switches
are "Show me before acting" and "Learn the sound of my short commands";
the Practice window's "Short commands" button starts the short set.

While the recognizer still captures the release tail after the talk key
comes up (`is_capturing`), the pill stays on listening; the end of the
utterance turns it to working.

### Automation

The Apple Event calls need macOS Automation consent per target app: System
Events for the appearance (dark mode) and log out, restart, shut down; the
Finder for emptying the trash (`src/automation.rs`). `check_automation`
answers `automation` with each target's state, read without a prompt:
`granted`, `denied`, `not_asked`, or `unknown` where the system does not
say (the target is not running). On a Mac the probe is
`automation::MacProbe`, over `reflex_act::mac::automation_consent` and
`request_automation`.
`request_automation` {`bundle_id`} shows the system prompt for one target,
on the user's click only, off the reader's thread, then answers
`automation`. A call that did not run for lack of consent (the executor's
own check refuses before sending) ends with a plain line on the pill:
"Reflex needs permission to control System Events." and how to grant it
(setup's Allow button, or System Settings > Privacy & Security >
Automation when it was refused). A failure never prompts.

The shell should show a setup row "Automation: System Events, Finder" from
`check_automation`, with a button per target that sends
`request_automation`.

### The Settings and History windows

The shell's Settings window shows the settings above (asked with
`get_settings` when it opens, each control sends one `set_setting`), plus
the shell's own launch at login. The History window reads the request log
named by `log_file` in the hello (an absolute path; under `REFLEX_HOME` it
is `logs/requests.jsonl` there), last requests first. Neither window holds
logic.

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
cargo test -p reflex-app
swift test --package-path crates/reflex-app/swift --scratch-path target/reflex-app/swift
```

- `tests/session.rs`: the session's rules against the headless fixture
  world, with fakes for speech, the fallback model, hidden launches and the
  prompt.
- `tests/serve.rs`: the protocol both ways with a fake shell on two pipes;
  the engine socket in a temporary folder (0600, dry run by default, real
  only with the allow flag and the request asking, refused messages, a
  confirmation declined and reported, refused while the talk key is held,
  one connection at a time, a leftover socket replaced and anything else
  left alone).
- `tests/settings.rs`: each setting written to a temporary `config.yaml`
  (comments kept, permissions kept, absent keys added), refused for a
  broken or unreadable file and for bad values, and applied to the running
  session (fallback and menus on and off, the log text switch).
- `tests/pick.rs`: the routine pick with a recording fake picker (the
  asked path, `pick_auto_run` off).
- `tests/pick_auto.rs`: a safe pick runs straight away, learns only after
  its check passed and is forgotten by an undo; the setting off, a pick
  the gate would ask about, an irreversible (menu) pick and a slot value
  the user never said still ask; the exact `reflex run` lines; a pick that
  leaves words of the request out asks (or goes to the step planner when
  allowed) and is never learned; `no_learn` keeps no phrase; with step
  planning allowed, a menu pick or one with a slot value never said is
  planned instead of asked, and a pick the gate would ask about still
  asks.
- `tests/compound.rs`: requests in several parts, however joined; a failed
  or declined part stops the rest.
- `tests/phrases.rs`: `reflex phrases` on the fixture store.
- `tests/voice_e2e.rs` (`scripts/voice-e2e.sh`): voice to action end to
  end. It starts `reflex --dry serve` in a temporary support folder with
  `REFLEX_VOICE_TEST_DIR` set to WAV files made by `say` at test time (never
  kept), holds the talk key over the protocol for each file, and checks the
  transcript, the routine, the outcome and the time from key up to the
  decision. Nothing is pressed unless the engine says dry run and that the
  test audio source is active; the microphone is never opened. Skipped
  without the speech models or the speech helper.
- `tests/log_text.rs`: `log_text: false` keeps routine, outcome and timings
  and drops every request text from the logs.
- `tests/menus.rs`: menu scans with a fake source returning synthetic
  menus: read on no match then matched and run through the shortcut, not
  read again, read again for a new version, unsafe items neither run nor
  offered, the pick list, nothing read for a direct match or for Reflex,
  the background scan, records, `reflex menus`, and an updated app whose
  menus cannot be read again saying "<App> was updated; checking this
  command again".
- `tests/step_plan.rs`: step planning on the scripted provider: allowed for
  the fixture, refused with nothing sent for an empty list or another app,
  a risky step stops for confirmation, a goal that never holds fails, the
  per-request spend cap, a plan that launches an app off the list stops
  before the launch.
- `tests/plan_calls.rs`: planned global calls through fakes: a context
  menu opened by `element.show_menu`, then its item pressed; a window call
  on the plan's app.
- `tests/everyday.rs` (window commands): "minimise this <app> window",
  "put <app> in full screen", the halves, maximise and a new window run
  the global window routines on the named app's window, the front app's
  when none is named; a named app that does not run opens nothing.
- `tests/learn.rs`: learning on the scripted provider: learned in shadow
  after a verified run; nothing learned when off, unverified or over the
  cap; the question before a shadow run and nothing on no; promotion after
  a replay and two clean runs; demotion on a failed check; an active
  learned routine, two candidates or an unresolved slot never run through
  the learned path; no run value in the store, the log or a notice.
- `tests/speaking.rs`: the microphone stays closed while Reflex speaks
  and a press being heard is dropped; `background_mode` and `speed_mode`
  rebuild the executor.
- `tests/resolution.rs`: one resolution record per request, values kept
  or dropped with the log's text setting, a plan's slots by name only.
- `tests/practice.rs`: practice mode with a fake transcriber: nothing
  matched or run, each take labeled, the list advances, skip and stop,
  normal behaviour after; with a fake of the recognizer's per-press
  keeping: a cancelled take keeps nothing, practice with `keep_audio` off
  keeps only its takes, a press dropped as a shortcut is not kept.
- `tests/front.rs`: the front-app phrases with a recording fake
  recognizer: the right list on activation, from the request's front app,
  cleared when unknown, off during practice, a recognizer that never
  returns blocks no press.
- `tests/pointer.rs`: the drawn cursor with `FakeFrames`: one `pointer`
  then `pointer_hide` for a live press, nothing for a value set, a dry
  run, the setting off or a hint without a frame; no label for a secure
  target; no coordinate in any record. The live-press test has no sleep:
  the end of the request waits for the hints still on their way.
- `tests/show_me.rs`: `annotate` then `annotate_clear` for a live press,
  with the cursor too, nothing when off or in a dry run, the setting
  switched between requests, nothing ever points into a menu, the
  `annotate_menu` wire shape; `tests/menus.rs` checks a menu command is
  named as text with no position.
- `tests/draw.rs`: "draw around" in the session with a fake world, fake
  frames, a fake app control and a test-driven clock: typed and spoken
  (decided at the final, nothing launched), a named app brought forward
  live only, "not open" with no launch, the front app otherwise, a second
  of re-reads before "I can't find …" and an element that appears during
  them, scrolled out of view and off the display, "Which one?" and its
  answers, the record (`locate`, no position, no label), dry run (no frame
  read), the loop followed (`circle_move`, `circle_clear` when gone or
  off screen), cleared by the next request, Esc and the kill switch, and
  followed for its hold only. `tests/locate_lists.rs` has the ways of
  asking (34 phrasings and what is not one), list items in a chat window
  (with and without a scroll area, with frames), a mailbox and a
  calendar, a tree deeper than the default limit, and partial matches.
  `tests/locate.rs` has the ranking, the tie
  rules, the answer to "Which one?" and the visibility geometry.
- `tests/ocr_locate.rs`: the text-on-screen fallback with a
  `FakeScreenSource` (a main display and one to the left) and a fake text
  finder: drawn round when the tree has nothing, the capture cut to the
  window's display, the label the user's words and the text read in no
  event or record, off by default, no capture when the tree has it, no
  Screen Recording, a password field, a socket request, a dry run, text
  in several places or nowhere, a build without a screen, and the warm-up.
- `tests/prefs.rs`: nicknames and default apps remembered, used, listed
  and forgotten; free text; an unknown app; kept across starts; refused
  over the socket with the file unchanged; an unreadable file left alone.
- `tests/barge.rs`: barge-in with a fake app control and transcriber: a
  typed request replaces one waiting on its prompt (declined, nothing sent
  twice, `replaced` with what it delivered), a new press replaces one
  waiting for its final (late words dropped, straight to listening), a
  press that heard nothing leaves no record, a repeated key down replaces
  nothing, a hidden launch of the replaced request is undone, and the
  handle `serve` uses replaces only while busy. `tests/serve.rs` has the
  open prompt closed as `cancelled` by a typed request.
- `tests/shapes.rs`: boxes, arrows, labels, several numbered targets,
  "number the …", follow and clear (next request, `drawings_closed`), dry
  run draws nothing, unclear or missing targets.
- `tests/hands_free.rs`: a hands-free utterance gives the same intended
  outcome, deliveries, confirmations and record as a press; a press in
  progress wins; never started early; a muted press says so; the planner
  gets the instructions, the target app's note only, and the last
  requests, and nothing of the memory when `plan_memory` is off.
  `tests/serve.rs` has `listening`, a hands-free request, hands-free
  turning itself off and `destinations` after a setting change.
- `tests/no_speech.rs`: `reflex --target fixture --no-speech serve` in a
  temporary home: speech off in the hello, `destinations`, and
  `get_settings` right after the hello answered.
- `tests/slot_answer.rs`: a clearly heard "quit chrome" (strict match)
  runs without a prompt; "quit crome" asks first and a no quits nothing.
- `tests/lock.rs`: a second `serve` or `--real` run is refused with
  `already_running` and exit code 75, dry runs and the fixture target take
  no lock, and a lock held by a process killed outright is free again (a
  child test process holds it).
- `tests/replay.rs`: a replay in real mode is a dry run and the mode stays
  real, no model is called (a fake planner the same typed words do reach),
  "undo that" is not replayed, words not kept get the reply, and the words
  are read from a temporary log (kept, blank, hashed, missing);
  `tests/serve.rs` has `replay` over the protocol.
- `tests/early.rs`: "Start before I finish speaking" with test-owned key
  press routines: off by default, a clear match held 300 ms starts once
  and is not run again at the end, a changed match waits again, the
  timer's check, more words that change the meaning undo it by the
  correction rule, a different request at the end undoes then runs, a
  talk-key shortcut undoes it, and irreversible, risky, slotted, open,
  quit, gate-asking, no-opposite, negated and loosely heard requests never
  start early (each for its stated reason), a short press waits, the
  setting, and typed requests.
- `tests/press.rs`: a short press heard with low confidence asks and runs
  only on a yes, a sure press asks nothing, the pill stays on listening
  while the tail is captured, exemplars learned only while
  `sound_match_enabled` is on (a temporary file, a fake encoder vector),
  and the short-commands practice set.
- `tests/automation.rs`: a call refused for lack of consent gets the plain
  line, with a fake probe and without one; consent granted keeps the
  call's own failure; a failure never prompts.
- `tests/log.rs`: `reflex log` on a real log, and hashed requests with
  action records holding no request text.
- `tests/slot_answer.rs`: a question and its answer ("quit" then "chrome",
  "open" then "chrome", "message" then a person then the text), spoken and
  typed, new commands, misses, never mind, mode change, practice, Esc.
- `tests/confirms.rs`: ask once, then remember (D40) with a fake gate, and
  `reflex confirms`.
- The Swift tests cover message decoding (and the encoding of the shell's
  messages), and the shell's pure state: the close, resign key, send order
  on submit (pop-up and pill), nothing sent while the engine is down,
  history recall, the shortcut's key codes, where the panel and the pill
  sit, the dry-run and permission wording, the permission rows (with a fake
  system), and the onboarding's steps.

No test opens a window, registers a hotkey, or touches a real app.

## Not built (deferred)

"Draw around" for an element the local search cannot find is not built,
in two ways that would each send something off this machine and so need
the human's go-ahead first: a text-only model choosing among the front
window's element labels (the labels would leave the machine), and a vision
grounder for elements with no accessibility node (a screenshot would leave
the machine). Today such a request says "I can't find …".

The pixel route is wired but off (`pixel_route: false`): when on, the
executor clicks through a `MacPointer` that leaves out the windows of the
process that started the engine (for `serve` the shell, where Reflex's
drawn pointer lives; for `run` the terminal), in `serve` and `run` alike,
and the step planner is told pointer gestures exist (`PlanContext.pointer`)
only then. Anything specific to people,
channels or messaging beyond what the matcher passes through.

## Which copy of an app is used

After each load, and after an app is found on demand, the input sink learns
every app it may act on. An app whose bundle location the catalogue knows
(the start-up scan of the app folders, or an app the lookup found and the
store verified) is registered at that location: the executor launches that
exact copy and refuses a running copy from anywhere else, with outcome
`unverified_app`. App maps for apps that are not installed are registered
by bundle id alone, as before.

Failures about one app show one short line, from one table
(`outcome::user_line`): "<App> was not in front, so nothing was sent.",
"<App> has no window here to type into.", "<App> is not responding yet.",
"<App> is running from an unexpected location. Quit that copy and try
again."

## Known gaps

- Speech start: the microphone starts at key down. The reflex-voice capture
  line gives the time to the first sample; the hello and `doctor` point to
  it.
- Generated "open X" routines get no hidden-launch PREPARE on partials. The
  matcher only knows bundle ids for apps that have a map.
- Sound records align entities by looking up their canonical name in the
  final transcript. The matcher does not report which words filled a slot,
  so an entity said under another name gets no vector.
- Barge-in by a press while a run is blocked in a step: the new press's
  microphone opens only once the stopped run returns (at the step boundary
  or inside its wait); `serve` does not open it itself.
- "Start before I finish speaking" has no field in the request record
  saying the run started early; the line says so ("started before you
  finished speaking") and the decision's explanation does.
- "Start before I finish speaking" is not tried live: in real mode the
  executor first waits for the user to be idle (the kill switch's
  activity window), and whether the held talk key counts as activity there
  is not measured, so a live early start may in fact wait for the release.
  While an early run is sending, the session reads no new partials (they
  queue, and are weighed when it returns).
- In real mode, the executor waits for 500 ms of user idle before driving,
  which adds latency right after the key is released.
- The shell's settings need a "Learn from planned requests" toggle
  (`set_setting learn_enabled`) and show the learned question in the
  confirm prompt as is.
- `show_cursor` lives in `config.yaml`; the shell's own toggle must send
  `set_setting show_cursor` for the engine to stop reading frames.
- An app slot of a known routine (not a bare verb) is filled by exact name
  or unique prefix of an installed app only, not the matcher's typo and
  sound-alike rules.
