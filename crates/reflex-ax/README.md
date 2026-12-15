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
  It subscribes first, then snapshots and evaluates. After that it snapshots
  again only when the app reports a change, draining a burst of queued events
  into one snapshot. It does not poll: with no events the tree is read once.
  `wait_for_with_tree` also returns the last tree read.
- `scan_url_schemes(dir) -> ScanReport`: reads `Contents/Info.plist` (XML or
  binary) of every `*.app` under `dir` and one level of subfolders. It
  returns the bundle id, name and lowercased, deduplicated
  `CFBundleURLSchemes`. Unreadable bundles go to `skipped`. It reads files
  only.
- `MacAx` (macOS only): `AxSource` over `AXUIElement` and `AXObserver`,
  built on `objc2-application-services` and `objc2-core-foundation`.
  - Roles lose their `AX` prefix. A secure text field becomes a `TextField`
    with `secure: true`, and its `AXValue` is never requested.
  - The title falls back to `AXDescription` when `AXTitle` is empty.
  - Values are rendered as text: check boxes give `0`/`1`.
  - The walk is bounded by depth, node count and a per-call messaging timeout
    (`MacAxConfig`).
  - Each subscription runs its own observer thread with a `CFRunLoop`. That
    thread ends at the first notification after the receiver is dropped, or
    when the app quits.
  - Apps are named by bundle id or by a short name registered with
    `MacAx::register` (`fixture` maps to `dev.reflex.fixture`).

## Tests

Default tests need no permission, no real app and no network:

    CARGO_TARGET_DIR=target/reflex-ax cargo test -p reflex-ax

Live tests drive the native fixture app. They build it with
crates/fixture-app/scripts/bundle.sh, launch it with `open` and quit it
afterwards. They are ignored by default:

    CARGO_TARGET_DIR=target/reflex-ax cargo test -p reflex-ax --test live -- --ignored --test-threads=1

The live tests need the Accessibility permission for the app that runs them.
That is the terminal or IDE hosting the shell that launched `cargo`. Grant it
in System Settings > Privacy & Security > Accessibility. Without it,
`AXIsProcessTrusted()` is false and the live tests fail with a message saying
so. Nothing in this crate requests the permission or shows a prompt.

## Timing

Run:

    CARGO_TARGET_DIR=target/reflex-ax cargo run --release -p reflex-ax --example timing

These numbers come from the headless model, not a real app, on this
development machine (2026-12-15):

- `eval` of a four-part predicate on the 12-node fixture tree: p50 250 ns.
- Checker feedback, from event arrival to verdict: p50 21.5 µs, p95 32 µs
  over 200 rounds.

The step check stays under 10 ms after the app event on a real app; that is a
target, not a measurement. `MacAx` snapshot cost on real apps has not been
measured.
