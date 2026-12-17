# reflex-ax

The accessibility layer of Reflex and its model-free checker.

- `eval(&Predicate, &AxTree) -> bool`: a pure evaluator for every
  `Predicate` variant. No I/O, no model. A secure node never satisfies a
  value predicate. A missing element satisfies nothing: `list.count == 0`
  is false when there is no list. Two-valued, so `!(value(pw) == x)` is
  true on a secure node: for reports and measurements only, never for a
  decision (use `judge` / `proven`).
- `judge(&Predicate, &AxTree) -> Truth`: the verdict, `True`, `False` or
  `Unknown`, and the one rule for passing. `proven` is `judge == True`.
  - `focused.value` and `value(..)` on a secure node (read as secure, or
    marked secure because the read that would tell failed) are unknown on
    every tree, plain or negated: the value is withheld, so no check
    passes or fails on it. Predicates that do not read the value
    (`exists`, `focused(role=..)`) are unaffected.
  - `running("<app>")` is read from the process list, never from a tree.
    On a tree alone it is true for the tree's own app and unknown for any
    other (`eval`: false), plain or negated. `RunningFacts::ask(predicate,
    source)` asks `AxSource::running` once per app the predicate names, and
    `judge_knowing` / `proven_knowing` use those answers; an error is
    unknown. `EventChecker` does this at every read, and `quick_eval`
    answers `running(..)` from `is_running` without a tree (with no other
    part, without resolving the checked app at all). `MacAx` implements
    `AxSource::running` from `is_running` (unknown is an error).
  - `hidden("<app>")`, `window.minimized` and `window.full_screen` are
    answered by the source only (`AxSource::hidden`,
    `AxSource::window_flags`): on a tree alone they are unknown (`eval`:
    false). `RunningFacts::ask` also asks `hidden(..)`;
    `RunningFacts::ask_about(app, predicate, source)` adds the flags of
    `app`'s front window (focused, else main, else first listed, a
    minimized one included). A flag not read is unknown, plain or negated;
    an app read as having no window has no minimized or full-screen
    window. `EventChecker` and `quick_eval` use `ask_about` for the checked
    app. `MacAx` reads `AXHidden`, and `AXMinimized` / `AXFullScreen` of
    the front window (`front_window_flags`). `WithWindows` wraps any
    source with a `FakeWindows` for tests.
  - Otherwise, on a complete tree, `judge` equals `eval`.
  - On a partial tree, only what was read decides:
    - `exists` is true when a match is present and unknown otherwise;
    - `focused`, `focused.value` and `value(..)` are decided when the node
      is present and its value was read (`Some`). They are unknown when
      the node is absent or its read failed (`None`);
    - a node with a cut at its own path (`AxTree::cuts`; every node whose
      role, subrole, title, value or other attribute failed to read has
      one) gives no verdict from what may be missing: a `focused(..)`
      mismatch on it is unknown. A partial tree with no cut paths
      recorded counts every node as cut. Cuts carry no reason, so a node
      whose value alone failed is treated the same way;
    - `window.title` is decided when it was read;
    - `frontmost` is true when the tree says so, and unknown otherwise;
    - `count` and `children`: the present matches are a lower bound, so
      `>`, `>=` and `!=` can become true, and `<`, `<=` and `==` can become
      false;
    - `!`, `&&` and `||` follow Kleene logic.

    So `focused(role=TextArea) && !(focused.value contains "x")` is decided
    on Notes' always-partial trees. `quick_eval` judges with the same
    function, over the few facts it reads; when any read of the focused
    element fails (an attribute or its value) it gives no answer and the
    caller takes a snapshot.
- `identifier_is_safe_to_record(id, &ShownTexts::of(tree))`: the one rule for
  whether an identifier may be printed, logged or saved. Some apps build
  identifiers from user content; Calendar embeds calendar names in menu
  identifiers. An identifier is kept only when all of these hold:
  - it has the form of a developer constant;
  - it equals no shown text;
  - it contains no shown text of four or more characters;
  - it is not a lowercase prefix with a capitalized name appended.

  The tree itself keeps every identifier, since selectors need them.
  `explain` applies this rule to node descriptions and to the printed
  predicate. `hide_unsafe_identifiers(&predicate, &shown)` and
  `hide_unsafe_identifier(&selector, &shown)` do the same for any caller.
  They replace each refused identifier with `<redacted>`, for printing only.
- `explain(&Predicate, &AxTree) -> String`: what was expected and what was
  seen, for failure reports. It never contains the value of a secure node, and
  it prints the predicate as `Predicate::redacted()` gives it, so the
  expected text of any value comparison is never shown.
  `explain_redacting(p, tree, secrets)` uses `redacted_of(secrets)` and also
  masks on-screen text that contains a secret. The verdict is always
  computed on the unredacted predicate.
- `dialog_context(&root, path) -> Option<String>`: the dialog text around
  the node at `path` that the safety gate is given
  (`GateInput::context`): the nearest sheet, alert, system dialog, popover
  or web dialog's title and text (no buttons, no secure nodes);
  `Some("")` in a standard window outside any dialog; `None` (unknown) in
  a window whose subrole may name the main window (`Dialog`,
  `FloatingWindow`), for text over `CONTEXT_CEILING_CHARS` (20 000), or
  without a path. Pure; the executor and the learner use the same rule.
  Callers pass `None` for a partial tree.
- `EventChecker`: implements `reflex_types::Checker` over any `AxSource`.
  - It subscribes first, then snapshots and evaluates.
  - After that it snapshots again only when the app reports a change. A burst
    of queued events gets one snapshot.
  - It does not poll: with no events the tree is read once.
  - `wait_for_with_tree` also returns the last tree read. For that tree its
    first read is a snapshot, and a pass by the quick path (`with_quick`)
    is followed by one snapshot for the record. `wait_for` keeps no tree.
    It tries the quick path at every read, the first included, and takes a
    snapshot only when the quick path does not decide.
  - It also reads the state at 150 ms, 400 ms and 1 s after the start, even
    with no event (`with_rereads` changes or disables this). Some apps, such
    as Notes, post almost no notifications, and a check whose state is
    already true must not wait for its timeout. That is three reads at most,
    not a poll. A re-read is skipped only when another read started less
    than 50 ms before it was due (counted from the start of the read, so a
    long first snapshot does not stand in for a later re-read).
  - A read passes only on `judge(..) == Truth::True`. False and unknown
    both keep it waiting. A timeout is `TimedOut`, with no last evaluation,
    so an unknown verdict never passes.
- `scan_url_schemes(dir) -> ScanReport`: reads `Contents/Info.plist` (XML or
  binary) of every `*.app` under `dir` and one level of subfolders. It
  returns the bundle id, name and lowercased, deduplicated
  `CFBundleURLSchemes`.
  - Bundles that cannot be read, or that have no `CFBundleIdentifier` (such
    as AppleScript applets), go to `skipped`.
  - It reads files only.
- `MacAx` (macOS only): `AxSource` over `AXUIElement` and `AXObserver`,
  built on `objc2-application-services` and `objc2-core-foundation`.
  - Apps are named by bundle id, or by a short name registered with
    `register` (`fixture` maps to `dev.reflex.fixture`).
  - `resolve_pid(app)` is the one rule for which process an app id means,
    for readers and sinks alike:
    - a pin from `pin_process` wins while that process lives; a dead pin is
      `AppNotFound`, never a silent switch;
    - one running instance is that instance;
    - several instances: the one frontmost, when exactly one is; otherwise
      the error `AxError::Ambiguous { app, instances }`. Pin one.
  - `register_at(app, bundle_id, path)` ties the bundle to one verified
    copy (the `.app` folder at `path`, symlinks resolved), with the
    executor's rule (`MacInput::register_at` in reflex-act):
    - a process counts as the app only when its bundle, canonicalised, is
      that folder. If any process of the bundle runs from another copy, or
      from a location that cannot be read, the app is not identified:
      every read (`resolve_pid`, snapshots, subscriptions, `quick_eval`,
      `element_at`) is `AppNotFound`, never a tree from the other copy;
    - a pinned process must itself come from the verified copy;
    - `AxSource::frontmost` does not name the app for another copy;
    - the location is kept by bundle id, so using the bundle id as the app
      id does not get around it. Without `register_at`, nothing changes.
  - `read_menus(app)` (also `AxSource::menus`): the leaf commands of the
    app's menu bar as `MenuItem { path, shortcut, enabled }`, read from
    `AXMenuBar` alone, never through the window walk. One batched read per
    element, 100 ms messaging timeout, 2 s cap (what was read is returned;
    an error only when nothing was). Skipped: the Apple menu, separators
    and untitled items, the contents of `Open Recent` / `Recent*` and
    `Services`, items after the last separator in `Window`, `History` and
    `Bookmarks`, and anything below 4 menus. Shortcuts come from
    `AXMenuItemCmdChar`, `...Modifiers`, `...Glyph` and `...VirtualKey`,
    and are kept only when `KeyChord` parses them. English titles only.
    `enabled` is the state when read; an app in the background may report
    stale states (AppKit validates menus when they open).
    Measured (`menus_are_read_from_the_menu_bar_quickly`): Finder 180
    items, 111 with shortcuts, 60 ms cold / 14 ms warm; fixture 24 items,
    2 ms.
  - `is_running(app) -> Truth`: true when a process of the app runs (the
    verified copy when one is registered, the pinned process when one is
    pinned), false when none does, unknown when the app id names no bundle
    or a process's location cannot be read. It reads the process list
    only. This is the evaluation of a `running(app)` predicate.
  - `front_pid()` is the one front-process read. It asks LaunchServices
    (`GetFrontProcess`, as `lsappinfo front` does), messages no app, and
    gives `None` when it cannot read, which counts as "not frontmost".
    Trees, `quick_eval`, `resolve_pid` and `AxSource::frontmost` all use it.
    Not used, and why:
    - the app's own `AXFrontmost`: Obsidian reports true while another app
      is in front;
    - the system-wide `AXFocusedApplication` and `NSWorkspace`: in a
      long-running process both stayed on the previous app for seconds.
  - `element_at(&tree, path)` turns a path from one of this crate's
    snapshots into a live `MacElement`. The handle offers `press`, `perform`,
    `focus`, `set_value`, `identity` and `is_secure`.
    - The process must still be `tree.pid`; otherwise it refuses with
      `ProcessChanged`.
    - At each level it lists the live children as the walk does and
      compares their identities (role, identifier, title) with the
      snapshot's.
    - If the identities are the same and in the same order, it takes the
      path index. Otherwise it takes the one child with the target's
      identity.
    - It refuses with `Changed` when no child has that identity, and with
      `Ambiguous` when several do or one could not be read. It never
      guesses.
    - When the target's identity is shared by a sibling, neither the index
      nor the identity is trusted, since look-alike rows can swap content
      (a re-sorted list). It compares the content of the snapshot's
      subtree (roles, titles and values, at most 4 levels and 64 nodes)
      with the same content read live from each look-alike, and takes only
      a single match. The comparison happens in memory and is never logged.
    - That content counts as evidence only when it is complete and unique.
      It refuses with `Ambiguous` when another snapshot look-alike has the
      same content, when the 4-level / 64-node bound left part of the
      target's subtree out, or when a value in it was not read (secure or
      failed). Incomplete content never excludes a row either: a look-alike,
      in the snapshot or live, whose content was not fully read counts as
      a possible match and causes a refusal, unless a part read on both
      sides already differs. The comparison has three answers (same,
      differs, unknown), like `judge`. A node inside a row that the walk
      cut (`AxTree::cuts`) ends that row's content at its place: what the
      cut hid is unknown, so the row is never "different" because of it.
      Rows no cut touched compare exactly, even in a partial tree. A
      partial tree with no cut paths recorded leaves every row unknown.
    - A failed attribute read is unknown, never "absent". A live sibling
      whose role, identifier or title could not be read is a possible match
      (refusal) unless a part that was read differs; a live row whose role
      or title could not be read, or a web area with no children yet, ends
      its content like a cut. A snapshot target with a cut at its own path
      (it may have lost attributes) is only taken through an unchanged list
      of siblings, never by its recorded identity alone.
    - Cost per level of the path: one read per live child; with
      look-alikes, up to 64 more reads, plus value reads, per look-alike.
      All of it counts against `max_nodes`.
  - For an app that is not Apple's, the first full snapshot of a process
    sets `AXManualAccessibility` to true first (not quick checks or menu
    reads). When a snapshot still comes back sparse (a web area with under
    3 descendants, or a window with under 8), once per process: if the app
    did not support that attribute, `AXEnhancedUserInterface` (it can change
    window animation in some apps), and once a switch is set the tree is
    read again, at most 4 times 150 ms apart, until it is not sparse. A
    refusal is a quiet no-op. `MacAxConfig::wake_web_content` (default
    true) turns it all off. See `src/web.rs`.
  - Every tree carries `pid`, the process it was read from. A sink acting on
    what a tree showed must act on `tree.pid` and refuse when its own
    resolution differs.
  - The walk reads what a check needs first, so that limits cut the rest:
    1. the focused element, its ancestors and its subtree;
    2. the windows and the whole menu bar, then the focused window's direct
       children and its toolbars;
    3. everything else, depth first.

    A table, list, outline or grid gives its first `max_rows` (50) children,
    plus the row on the way to focus. The tree is returned in document
    order.
  - A menu item's value is its check mark: `1` or `0`.
  - `value` says whether it was read. `Some("")` means read and empty (or no
    value); `None` means not read, either because the element is secure or
    because the read failed, and the failure is also a cut.
  - `partial` is set when anything was cut or unreadable: node cap, depth
    cap, time budget, row cap, a `WebArea` with no children (not built yet),
    or an accessibility error on any read other than "no value" or
    "attribute unsupported". `snapshot_with_cuts` returns where,
    as `Cut { path, reason }` with paths for `AxNode::at_path`. The tree
    itself carries the same paths in `AxTree::cuts` (no reasons), so
    `partial == !cuts.is_empty()` for every tree this crate builds; the
    small tree behind `quick_eval` has one cut at the root.
  - `quick_eval(app, predicate)` answers `window.title`, `frontmost`,
    `focused(..)` without an index, `focused.value` and `&&`/`||`/`!` over
    them from the focused element and window, without a walk. It also
    answers `running(..)`, `exists(..)` without an index and `value(..)`
    whose selector has an identifier and no index. Those last two use a
    targeted search that stops once every element they name is found. It
    reads the focused element first, then toolbars, the focused window
    (breadth first), the other windows, and long tables last (at most
    `max_rows` rows each). It skips the menu bar and any element listed as
    its own child. Only a match's value is read. A named element that is
    not found leaves the answer unknown, an error, so the checker takes a
    snapshot. Other predicates give `None`.
  - A selector with role `MenuItem` or `MenuBarItem` (and no index) is
    looked up in the menu bar alone (`menu_tree`). Its `value(..)` (the
    check mark, `1`/`0`) needs no identifier. With an identifier the menu
    bar is read level by level. Without one it is read depth first in
    document order, which meets a snapshot's first match. Each menu opened
    on the way is read whole, so the path has a snapshot's shape and
    `element_at` locates it. `QuickCheck::target_tree` gives that tree to
    a caller that needs a path to act on, such as a gate or a sink.
  - An element listed below itself is read once. Calendar's application
    element lists itself as its first child. Followed as given, a snapshot
    repeated the menu bar at every level down to the depth limit: 3000
    nodes, partial, about 720 ms. Every walk now leaves out a child that is
    already on its own path (snapshot, search, menu lookup, menu reader,
    `element_at`), deliberately and not as a cut. Calendar then gives 190
    nodes, complete, in about 46 ms. An element listed twice but not below
    itself is kept, so a well-formed app's snapshot is unchanged.
  - `examples/check_timing.rs` compares, read-only on a running app, the
    time and verdict of both check paths (`menu:<selector>` times
    `menu_tree` against a snapshot). Calendar, View > Week by identifier:
    lookup median 27.6 ms against a snapshot's 728 ms. Same node 9/9,
    located 9/9.
  - Roles lose their `AX` prefix. A secure text field is a `TextField` with
    `secure: true`, and its `AXValue` is never requested. When the read
    that would tell failed (the role, or a text field's subrole), the
    element is treated as secure.
  - The title falls back to `AXDescription` when `AXTitle` is empty. Values
    are rendered as text: check boxes give `0`/`1`.
  - Every window is kept: sheets, dialogs and alerts with their text included.
  - The Apple menu's contents are left out. They belong to the system and list
    other apps and recent documents.
  - The walk is bounded (`MacAxConfig`): depth, node count, a per-call
    messaging timeout, and a total time per snapshot.
  - Notifications come from one observer thread per observed app, shared by
    all its subscribers. The thread ends when no subscriber is left or the
    app quits.
    - A plain `Receiver` from `subscribe` is pruned at the app's next
      notification: `std::sync::mpsc` gives a sender no stable way to see a
      dropped receiver.
    - Value, selected-text and title changes are also registered on the
      focused element, and the registration follows focus.
    - `subscribe_scoped` returns a `MacSubscription` (derefs to the
      receiver) that removes itself on drop; the thread then ends within one
      250 ms run-loop slice, without waiting for a notification.

- App activation history, for "switch back" (`apps.rs`, `mac_apps.rs`):
  - `ActivationHistory`: the apps that became frontmost, newest first, one
    entry per process (bundle id, pid, Unix ms), bounded (default 16).
    `skipping(bundle_id)` never records Reflex's own processes.
    `previous(front, live)` is the rule: the newest entry that is not the
    frontmost process and still runs. Reflex in front gives the app before
    it; an unreadable front skips the newest entry.
  - `AppActivations::previous_app()` / `recent()`; `FakeActivations` for
    tests.
  - `MacActivations::start(history)` (macOS): fed by `NSWorkspace`
    `didActivateApplication` / `didTerminateApplication`, no polling, no
    permission. These notifications are posted on the main thread, so they
    arrive only while the process's main thread runs its run loop. Each
    `previous_app()` also reads the front process (`front_pid`) and records
    it, and `record(bundle_id, pid)` takes activations from another source
    (a host shell). Liveness: the pid exists and still has the recorded
    bundle id. `examples/activations.rs` prints the history while you
    switch apps by hand (read-only).
- Direct window actions (`windows.rs`, `mac_windows.rs`):
  - `WindowAction`: `Minimize`, `Restore`, `EnterFullScreen`,
    `ExitFullScreen`, `Close` (presses `AXCloseButton`), `Raise`
    (`AXRaise`). `done(&WindowState)` is the post-state rule
    (`minimized`, `full_screen`, window gone, `main`), three-valued.
  - `WindowControl` (platform trait): `target_window` (focused, else main
    window; for `Restore`, the first minimized one), `act`, `window_state`,
    `set_hidden` (macOS: `NSRunningApplication.hide`/`unhide`), `is_hidden`
    (the app's live `AXHidden`). `act` checks the attribute is present and
    settable, the close button present and enabled, `AXRaise` listed, and
    otherwise returns a `WindowError` having done nothing.
    `WindowError::keys_may_help()` is true for `Unsupported`, `NotSettable`
    and `Refused`: fall back to the shortcut. Never after `NotReached`:
    the action was made.
  - `perform(control, app, action, events, timeout)` and `perform_hide`:
    skip when the goal holds, act, then read the state at the start, after
    each notification and at 150 ms, 400 ms and 1 s (not a poll).
    `MacAx::window_action` / `MacAx::hide_app` subscribe first, then call
    them. `FakeWindows` for tests.
  - Subscriptions now also register `AXWindowMiniaturized`,
    `AXWindowDeminiaturized`, `AXWindowResized` (as `WindowChanged`) and
    `AXApplicationHidden` / `AXApplicationShown` (as `Other`).
  - `tests/live_windows.rs` (ignored) drives this package's own fixture
    window only.

- One element's frame on demand, for a drawn pointer (`frame.rs`):
  - `Frame { x, y, w, h: f64 }` in global screen points, origin at the
    top-left of the main display (the space of `AXPosition`/`AXSize`).
    The tree never holds one (`AxNode` has no position or size), and
    nothing here stores, records or logs it.
  - `FrameReader::frame(&FrameTarget) -> Result<Option<Frame>,
    FrameError>`. `FrameTarget::Path { tree, path }` is located as
    `MacAx::element_at` locates it (same process, identity at every
    level); `FrameTarget::Focused { app, pid }` is the app's
    `AXFocusedUIElement` in that process. Then `AXPosition` and `AXSize` in
    one batched read; `Ok(None)` when either is missing; the value is
    never read. `MacElement::frame()` reads it on an element in hand.
  - `FakeFrames` for tests (frames by path and for focus, a delay, a
    failure, a read count). The macOS read is not covered by a test here.

## Tests

Default tests need no permission, no real app and no network:

```sh
CARGO_TARGET_DIR=target/reflex-ax cargo test -p reflex-ax
```

The live tests drive the native fixture app and are ignored by default:

```sh
CARGO_TARGET_DIR=target/reflex-ax cargo test -p reflex-ax --test live -- --ignored --test-threads=1 --nocapture
```

They need the **Accessibility permission** for the app that runs them. That
is the terminal or IDE hosting the shell that launched `cargo`, set in System
Settings > Privacy & Security > Accessibility. Without it they fail with a
message saying so. Nothing in this crate requests the permission or shows a
prompt.

Each package builds its own copy of `Fixture.app`, all with the same bundle
id and URL scheme. To stay isolated from other packages' live tests, these
tests:

- launch their own copy with `open -n`;
- pin `MacAx` to that process;
- send deep links to that copy with `open -g -a <bundle> <url>`;
- quit only that process.

A bare `open reflexfixture://...` lets LaunchServices pick any copy and may
start a second instance. A teardown that runs `pkill -x fixture-app` kills
every package's fixture. The tests check that their process is still alive
and say so when something else killed it.

## Diagnostics and timing

- `examples/probe.rs`: `tree`, `events <s>`, `time <n>` and
  `burst <bundle path>` against the fixture. `PROBE_PID` pins a process and
  `PROBE_MAX_NODES` bounds the walk.
- `examples/scan.rs`: URL scheme counts for a folder.
- `examples/observe.rs <bundle id> [n]`: read-only shape and timing of a real
  app under the default limits. It launches the app hidden when it is not
  running and quits it afterwards. It prints roles, counts, flags and times
  only, never on-screen text or identifiers.
- `examples/timing.rs`: `eval` and checker cost on the headless model.

Measured on this machine (Apple Silicon, macOS 27, 2026-12-15). Commands
are above; live numbers come from the release live tests
(`cargo test --release ... --test live -- --ignored --test-threads=1 --nocapture`).

| What | Result |
|---|---|
| `eval` on the 12-node headless tree | p50 250 ns |
| Checker feedback on the headless model | p50 about 22 µs |
| Native fixture snapshot, 73 nodes, at rest | median 4.9 ms (30 runs), 4.95 ms (50 runs) |
| Root-only snapshot at rest | median 0.28 ms |
| Checker on the native fixture, 10 deep links (round 2) | app_response median 162 ms, which includes a 100 ms pause and the `open` command; feedback median 21 ms, max 34 ms |
| `quick_eval` at rest, 7 predicates | medians 74 to 220 µs (30 runs each) |
| Feedback after a deep link, alternating, 10 rounds each | quick path median 16.4 ms (max 20.2 ms); snapshot path median 29.3 ms (max 39.6 ms) |
| Observer end after a scoped subscription drops, no notification | 140 ms (debug build) |
| Notes snapshot, default limits (round 4, `observe com.apple.Notes`, release) | 254 to 356 ms, 836 nodes, File menu and the editor `TextArea` present, partial (1 row cut and 2 attribute read failures); was 2003 ms p50 at the time budget with neither present |
| Obsidian after launch (round 4, `observe md.obsidian 20`) | 143 nodes and no window for 3.2 s, then 551 nodes with the window and web area at once; `frontmost` false while hidden |
| Calendar (round 4, `observe com.apple.iCal`) | 199 nodes, 3 ticked menu items, 54 of 167 identifiers recordable |
| First notification after `open` starts | 46 to 60 ms |
| `scan_url_schemes(/Applications)` | 56 bundles, 47 with schemes, 126 schemes, 4 skipped, 29 ms |

Feedback is above the 10 ms **target**, and the cause is the app, not the
walk:

- Right after the notification, even a root-only snapshot takes 25 to 30 ms,
  against 0.28 ms at rest.
- AX requests are answered on the app's main thread, which is still
  finishing the update that posted the notification.
- The full walk itself costs about 5 ms.
- The quick path skips the walk and cuts the median by about 13 ms, but the
  first targeted read after a notification still waits on the app's main
  thread, so it stays above 10 ms.
