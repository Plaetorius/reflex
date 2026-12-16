# fixture-app

The Reflex test app (WP14): a small app with known elements, so every Reflex test runs without touching a real app. It has two faces that share one state machine, `FixtureModel`:

- **`FixtureWorld`** (library): a thread-safe headless model that implements `reflex_types::AxSource` and `reflex_types::InputSink` in memory. It builds on every platform and is what the default tests of other packages drive. Clones share one world, so a test can hand the same world to a checker and an executor.
- **`fixture-app`** (binary, macOS only): a native AppKit window built with `objc2`. Its controls carry the contract's roles, titles and accessibility identifiers. Every UI action goes through `FixtureModel`, then the views are redrawn from the model, so the window and the headless world cannot drift.

## The contract

App id `fixture`, bundle id `dev.reflex.fixture`, URL scheme `reflexfixture`. Every string below is exported (`APP_ID`, `BUNDLE_ID`, `URL_SCHEME`, `SEND_MESSAGE_CALL`, `ARG_USER_ID`, `ARG_TEXT`, `WINDOW_TITLE`, `ids::*`, `titles::*`, `CONTACTS`, `REACTION_CELLS`), so other crates never retype them.

| Element | Role | Identifier | Behaviour |
|---|---|---|---|
| Window | Window | `main` | Title `Fixture`, or `Fixture - <contact name>` when a conversation is open |
| Search field | TextField | `search` | `cmd+k` focuses it. Filters results by case-insensitive substring. Empty means no results |
| Results | List | `results` | One Row per matching contact: title = name, identifier `result-<user id>` (`ids::result_row`), `selected` on the open contact |
| Message field | TextField | `message` | Enabled only while a conversation is open |
| Send | Button | `send`, title `Send` | Appends the message to the transcript and clears the field. `return` in the message field does the same. Enabled only while a conversation is open. An empty message does nothing |
| Transcript | List | `transcript` | One Row per sent message of the open conversation: title = text, identifier `transcript-<n>` (`ids::transcript_row`) |
| Delete | Button | `delete`, title `Delete` | Clears the open conversation's transcript |
| Cancel | Button | `cancel`, title `Cancel` | Closes the conversation. `escape` does the same |
| Password | TextField, secure | `password` | `secure: true`, subrole `SecureTextField`, `value: None` always |
| Mute | CheckBox | `mute`, title `Mute` | Value `0` or `1` |
| Status | StaticText | `status` | Describes the last action. Starts as `Ready` |
| Reaction grid | Group | `reaction` | Nine Buttons `cell-0` to `cell-8` (`ids::cell`). Exactly one is enabled and titled `Target`; the others are disabled with an empty title. Pressing the target moves it to a different cell and adds one to the counter |
| Reaction counter | StaticText | `reaction-count` | Value is the number of targets hit since the last reset or reseed |

Contacts: `U1` Jack Smith, `U2` Jack Jones, `U3` Maria Garcia, `U4` Wei Chen.

Initial state: frontmost, search focused and empty, no conversation, not muted, reaction grid at seed 0 with count 0. At most one node is focused at a time.

### The reaction grid

The model holds a SplitMix64 generator. A seed places the first target (`next % 9`); each hit moves it by `1 + next % 8` cells (mod 9), so it always lands on a different cell, and the same seed always gives the same sequence of positions. `reflexfixture://reaction?seed=7` and `FixtureWorld::set_reaction_seed(7)` reset the counter to 0 and place the target from that seed; a missing or unparsable seed means 0. `reset()` and `reflexfixture://reset` return to seed 0. `FixtureWorld::reaction_target()` gives the target's cell index (its identifier is `ids::cell(index)`) and `reaction_count()` the count. A hit sets the status to `Target hit <n> time(s)`.

### `InputSink::perform` in the headless world

`app` must be `None` or `Some("fixture")`; anything else is `Unsupported`. An action that fails leaves the state unchanged.

| Action | Behaviour |
|---|---|
| `Press(chord)` | Bad chord: `Invalid`. `cmd+k` focuses search. `return` in search opens the only result (0 or 2+ results: nothing); in message it sends. `escape` closes the conversation. `tab` / `shift+tab` cycle focus over search, message, send, delete, cancel, password, mute (disabled ones skipped). `delete` removes the last character of the focused text field. A plain one-character key (or `space`) types into the focused text field; `space` on a focused button or checkbox presses it. Other valid chords do nothing |
| `Type(text)` | Appends to the focused text field. No focused text field: `NotFound` |
| `Choose(label)` | Opens the result row whose title equals the label ignoring case; `NotFound` otherwise |
| `AxPress(sel)` | Result row opens the conversation and focuses message; `send`, `delete`, `cancel`, `mute` act; the reaction target is hit. Disabled (non-target cells included) or not pressable: `Invalid`. No match: `NotFound` |
| `AxFocus(sel)` | Focuses search, message, send, delete, cancel, password or mute. Anything else, or disabled: `Invalid` |
| `AxSet{target,value}` | Sets search, message or password text, or mute to `0`/`1`. Focus does not move. Anything else: `Invalid` |
| `Click(sel)` | `Unsupported` unless `set_pixel_enabled(true)`. Then like `AxPress`, except a click on a text field focuses it |
| `Open(url)` | `reflexfixture://user?id=U3` opens that conversation, focuses message, brings the app forward. `reflexfixture://reaction?seed=N` reseeds the grid. `reflexfixture://reset` restores the initial state. Any other `reflexfixture:` URL (an unknown user included) only brings the app forward. Other schemes: `Unsupported`. With `background = true` the app is not brought forward |
| `Launch(name)` | `fixture` or `dev.reflex.fixture` makes it frontmost. Others: `Unsupported` |
| `Quit(name)` | Same names: resets, not running, not frontmost, nothing focused |
| `Call` | `fixture.send_message` with `user_id` and `text` opens that conversation and sends in one step (focus untouched). Off with `set_api_enabled(false)`: `Unsupported`. Missing or empty args: `Invalid`. Unknown user: `NotFound`. Other names: `Unsupported` |
| `Scroll` | No visible effect except the status line |

### Events, delay and other switches

- Every state change sends `AxEvent`s to every live subscriber, computed by comparing the tree before and after: focus moved `FocusChanged`; a value changed (search, message, mute, status, reaction counter, and the password even though its value is hidden) `ValueChanged`; a title changed (window, reaction cells) `TitleChanged`; row added `Created` / removed `Destroyed` (one per row); row selection `SelectionChanged`; frontmost `AppActivation`. A change of `enabled` alone sends nothing, as macOS has no notification for it; in this app it always comes with a title change, so a reaction hit sends two `TitleChanged` (old and new target cell) and two `ValueChanged` (counter and status). A no-op sends nothing and leaves the status line alone. Dropped receivers are pruned at the next event.
- `set_response_delay(d)`: with a non-zero delay `perform` returns at once and the change and its events land after `d` on a worker thread. Actions are validated in order against the state with queued changes applied. `pending()` counts queued changes; `reset()` drops them. The direct helpers (`reset`, `set_frontmost`, `set_reaction_seed`) apply at once.
- `set_trusted(false)`: `trusted()` is false and `snapshot`/`subscribe` return `AxError::NotTrusted`. Another app id gives `AxError::AppNotFound`.
- `AxSource::running(&app)` returns `Ok(true)` while the fixture runs (from the start, after `Launch`, after a deep link or `reset()`), `Ok(false)` after `Quit`, and `AxError::AppNotFound` (meaning "not known") for any other app. It ignores `set_trusted`, like the process list it stands for.
- `AxSource::frontmost()` returns `fixture` when frontmost, else `AxError::AppNotFound("fixture")`: the fixture is the only app this world knows.
- Inspection: `model()`, `transcript()`, `transcript_of(id)`, `sent_messages()`, `open_conversation()`, `focus()`, `status()`, `reaction_target()`, `reaction_count()`, `action_log()`, `pending()`, `subscriber_count()`.
- The password is never readable: not in snapshots, `Debug` output, the status line or the action log, where typed or set password text is replaced by `REDACTED`.

## Running the headless tests

From the workspace root:

```sh
CARGO_TARGET_DIR=target/fixture-app cargo test -p fixture-app
CARGO_TARGET_DIR=target/fixture-app cargo clippy -p fixture-app --all-targets -- -D warnings
cargo fmt -p fixture-app -- --check
```

## Building and launching the native app

```sh
crates/fixture-app/scripts/bundle.sh            # -> target/fixture-app/Fixture.app
crates/fixture-app/scripts/bundle.sh /some/dir  # -> /some/dir/Fixture.app
PROFILE=release crates/fixture-app/scripts/bundle.sh
open -n -g target/fixture-app/Fixture.app
open -g -a target/fixture-app/Fixture.app 'reflexfixture://user?id=U3'
open -g -a target/fixture-app/Fixture.app 'reflexfixture://reaction?seed=7'
kill <pid of that copy>
```

Several packages build a fixture with the same bundle id, so (PLAN rule 11) launch your own copy with `open -n`, pin its process id, send deep links to that copy with `open -g -a <bundle> <url>`, and quit only that pid. Never `pkill` by name, never a bare `open reflexfixture://...`, never quit by bundle id.

The native app never activates itself. At launch it builds its window before launch finishes, puts it on screen behind other windows (`orderBack`) and makes it the app's key window with the search field as first responder. Neither changes the active or front app, yet the accessibility tree then shows the window as the focused window and the search field as the focused element, even while the app stays in the background. Deep links are handled without activating. Whoever activates the app (a click, `open` without `-g`) brings the window forward.

The script builds the binary, writes `Info.plist` (bundle id `dev.reflex.fixture`, `CFBundleURLTypes` with `reflexfixture`), checks it with `plutil` and signs the bundle ad hoc (`codesign -s -`).

Two live tests, ignored by default, each bundle their own copy into a temporary directory, launch it with `open -n -g`, pin its pid and quit only that pid:

- `live_smoke`: the process starts and stops.
- `live_background` (needs accessibility permission for the test process): for 2 s after a background launch, the system front app (`lsappinfo front`) is never the fixture, and the tree shows the window `main` as focused window, `search` as focused element and `mute` present. Then a background deep link to `user?id=U3` changes the window title and focus without activating.

```sh
CARGO_TARGET_DIR=target/fixture-app cargo test -p fixture-app --test live_smoke -- --ignored
CARGO_TARGET_DIR=target/fixture-app cargo test -p fixture-app --test live_background -- --ignored --nocapture
```

### `REFLEX_FIXTURE_TRACE`

To check that the window follows the model without accessibility permission, set `REFLEX_FIXTURE_TRACE` to a file path:

```sh
open --env REFLEX_FIXTURE_TRACE=/path/trace.txt target/fixture-app/Fixture.app
```

After each change the app appends one tab-separated line: window title, status line, transcript length, reaction target cell, reaction count. The password is never written.

### Native window notes

- Result and transcript rows are views with the accessibility role set to `AXRow` inside `NSStackView`s exposed as `AXList`. Result rows are `NSButton`s, so they can be pressed.
- The reaction grid is a 3x3 stack of `NSButton`s; the outer stack is exposed as `AXGroup` `reaction`, so the nine cells are its direct accessibility children.
- The window keeps only the password's length in the model, as a mask; the text stays in AppKit.
- Reading the native window's accessibility tree (the live tests of other packages) needs accessibility permission for the reading process.
