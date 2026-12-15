# reflex-ax

The accessibility layer of Reflex and its model-free checker.

- `eval(&Predicate, &AxTree) -> bool`: a pure evaluator for every
  `Predicate` variant. No I/O, no model. A secure node never satisfies a
  value predicate. A missing element satisfies nothing: `list.count == 0`
  is false when there is no list.
- `explain(&Predicate, &AxTree) -> String`: what was expected and what was
  seen, for failure reports. It never contains the value of a secure node, and
  it redacts the expected text of a comparison against a secure node.
- `EventChecker`: implements `reflex_types::Checker` over any `AxSource`.
  - It subscribes first, then snapshots and evaluates.
  - After that it snapshots again only when the app reports a change. A burst
    of queued events gets one snapshot.
  - It does not poll: with no events the tree is read once.
  - `wait_for_with_tree` also returns the last tree read.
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
  - `pin_process` ties an app id to one process. Use it when several copies
    of a bundle may run.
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
    all its subscribers. A dropped receiver is pruned at the app's next
    notification. The thread ends when no subscriber is left or the app quits.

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
| Checker on the native fixture, 10 deep links | app_response median 162 ms, which includes a 100 ms pause and the `open` command; feedback median 21 ms, max 34 ms |
| First notification after `open` starts | 46 to 60 ms |
| `scan_url_schemes(/Applications)` | 56 bundles, 47 with schemes, 126 schemes, 4 skipped, 29 ms |

Feedback is above the 10 ms **target**, and the cause is the app, not the
walk:

- Right after the notification, even a root-only snapshot takes 25 to 30 ms,
  against 0.28 ms at rest.
- AX requests are answered on the app's main thread, which is still
  finishing the update that posted the notification.
- The full walk itself costs about 5 ms.
