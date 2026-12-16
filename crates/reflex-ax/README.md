# reflex-ax

The accessibility layer of Reflex and its model-free checker.

- `eval(&Predicate, &AxTree) -> bool`: a pure evaluator for every
  `Predicate` variant. No I/O, no model. A secure node never satisfies a
  value predicate. A missing element satisfies nothing: `list.count == 0`
  is false when there is no list.
- `explain(&Predicate, &AxTree) -> String`: what was expected and what was
  seen, for failure reports. It never contains the value of a secure node, and
  it prints the predicate as `Predicate::redacted()` gives it, so the
  expected text of any value comparison is never shown.
  `explain_redacting(p, tree, secrets)` uses `redacted_of(secrets)` and also
  masks on-screen text that contains a secret. The verdict is always
  computed on the unredacted predicate.
- `EventChecker`: implements `reflex_types::Checker` over any `AxSource`.
  - It subscribes first, then snapshots and evaluates.
  - After that it snapshots again only when the app reports a change. A burst
    of queued events gets one snapshot.
  - It does not poll: with no events the tree is read once.
  - `wait_for_with_tree` also returns the last tree read.
  - A partial tree (`AxTree::partial`) never passes: it is unknown, so the
    checker keeps waiting.
  - `with_quick(Arc<dyn QuickCheck>)` answers each event with targeted reads
    before falling back to a snapshot. `MacAx` implements `QuickCheck`. On a
    quick pass one snapshot is still taken, for the record.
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
      an error `Platform("ambiguous: ...")`. Pin one.
  - Every tree carries `pid`, the process it was read from. A sink acting on
    what a tree showed must act on `tree.pid` and refuse when its own
    resolution differs.
  - `partial` is set when anything was cut or unreadable: node cap, depth
    cap, time budget, or an accessibility error on any read other than "no
    value" or "attribute unsupported". `snapshot_with_cuts` returns where,
    as `Cut { path, reason }` with paths for `AxNode::at_path`.
  - `quick_eval(app, predicate)` answers `window.title`, `frontmost`,
    `focused(..)` without an index, `focused.value` and `&&`/`||`/`!` over
    them from the focused element and window, without a walk. Other
    predicates give `None`.
  - Roles lose their `AX` prefix. A secure text field is a `TextField` with
    `secure: true`, and its `AXValue` is never requested.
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
    - `subscribe_scoped` returns a `MacSubscription` (derefs to the
      receiver) that removes itself on drop; the thread then ends within one
      250 ms run-loop slice, without waiting for a notification.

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
