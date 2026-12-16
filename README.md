<img src="assets/icon.svg" width="64" height="64" alt="">

# Reflex

A realtime computer use agent for macOS. Reflex answers each request with the cheapest thing that works, and calls a cloud LLM only on a miss.

**Status: a working prototype on one Mac.** Hold the talk key (Right Option), say a command, release. What works today: opening, switching to and quitting apps, Calendar views, and commands read from an app's menu bar. Opening an app takes about 0.6 to 0.75 s after the end of speech (measured on real presses). Recognition of short commands on real speech is the weak point: about half of real presses were misheard before the recognizer was taught to prefer known commands, and the effect of that change on real speech is not measured yet.

The app starts in real mode and shows it (set `start_mode: dry` to change that); one-shot `reflex run` is a dry run unless `--real` is given. Anything risky (send, delete, log out, a menu item used for the first time) asks first. A clearly heard quit does not ask: the app is quit the normal way, so it shows its own prompt for unsaved work.

## How it works

Two ladders. Understanding tries the cheapest tier first. Acting tries the fastest route first.

| Understanding | Where | Acting |
|---|---|---|
| 1. Reflex: exact match on a saved routine | On the machine | 1. API, MCP, AppleScript or App Intent |
| 2. Decide: a small local model picks among options | On the machine | 2. Deep link |
| 3. Plan: a cloud LLM writes a typed plan | Cloud, only on a miss | 3. Accessibility action |
| | | 4. Keyboard shortcut |
| | | 5. Pixel click |

Every step has a postcondition that is checked against the accessibility tree with no model. A safety gate built from fixed rules asks for confirmation before anything irreversible. A request the LLM solves once becomes a saved routine, so the next time it runs with no model call.

## Layout

See [docs/PLAN.md](docs/PLAN.md) for the work packages and [docs/DECISIONS.md](docs/DECISIONS.md) for the choices made so far.

## Build

```sh
cargo test --workspace
```

Requires Rust 1.85 or later and macOS 14 or later on Apple Silicon.

## License

MIT. See [LICENSE](LICENSE) and [THIRD_PARTY.md](THIRD_PARTY.md).
