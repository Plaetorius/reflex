# reflex-mcp

An MCP server (Model Context Protocol) for Reflex, so other agents can run
Reflex's local routines. Transport: stdio, JSON-RPC 2.0, one message per
line. The JSON-RPC handling is written by hand on `serde_json`; there are no
other dependencies.

The server does not act by itself. On the first `reflex_run` it uses the
running Reflex's engine socket, `engine.sock` in the support folder
(`$REFLEX_HOME`, else `~/Library/Application Support/Reflex`), when it is
there and an engine listens on it (`crates/reflex-app/README.md`, "The
engine socket"). Otherwise it starts `reflex --dry --target <t> --no-speech
serve` as a child process (no microphone) and speaks its line-JSON protocol
(same README, "The serve protocol"). The connection or engine is kept for
later calls; an engine of its own is stopped when the client closes stdin,
and closing the socket stops a request it started. The socket is never
used with `--target fixture` (the running engine acts on this Mac);
`--socket PATH` names another socket, `--no-socket` never uses one.

## Tools

| tool | arguments | what it does |
|---|---|---|
| `reflex_run` | `text` (string, required), `real` (bool, default false) | runs one request in plain words |
| `reflex_list_routines` | `app` (string, optional) | lists routines: id, status, first trigger, first step |
| `reflex_stop` | none | stops the request in progress |

Every result is plain text. The first line of a `reflex_run` result is
`outcome: <kind>`, then `mode:`, then what Reflex said (`intended:`,
`steps:`, `reply:`, `question:`, `notice:`, `line:`):

| kind | meaning | `isError` |
|---|---|---|
| `dry_run` | what would happen was shown; nothing was sent | no |
| `done` | real input reached the goal | no |
| `replied` | Reflex answered in words; nothing ran | no |
| `needs_confirmation` | a step needed a yes and was declined | no |
| `needs_slot` | Reflex asked for a missing detail; answer with another `reflex_run` | no |
| `stopped` | stopped (`reflex_stop`, or Esc twice on the Mac) | no |
| `dropped` | the engine dropped the request ("never mind") | no |
| `failed` | it failed; `line` says why | yes |
| `refused` | refused before anything was sent (bad arguments, real input not allowed, busy) | yes |
| `timeout` | no end in time (`--timeout`); a stop was sent | yes |
| `engine_error` | the engine could not start or went away | yes |

`reflex_stop` answers `outcome: stop_sent` or `outcome: nothing_running`;
the running `reflex_run` call then reports how it ended. A client's
`notifications/cancelled` for the running call also stops it.

## Safety

- **Dry run by default.** `reflex_run` delivers real input only when the
  call says `"real": true` AND the server was started with `--allow-real`.
  Otherwise it is refused and no engine is started. The engine starts with
  `--dry`; for a real request it gets `set_mode real`, and `set_mode
  dry_run` right after. An engine that cannot be put back in dry run is
  stopped.
- **No confirmation from a caller.** A `confirm` prompt from the engine is
  answered no at once, whatever the mode. The result says "needs
  confirmation at the keyboard": the user must run that request in Reflex
  themselves.
- **Untrusted arguments.** `text` is at most 1000 characters, `app` at most
  200; line breaks and tabs become spaces; other control characters and
  bidi overrides are refused; unknown argument names are refused. Nothing
  is passed to a shell: the text goes to the engine as a JSON string.
- One request at a time; a second `reflex_run` while one runs is refused.
- Over the engine socket the running engine enforces its own rules: every
  request is a dry run unless the engine was started with
  `--allow-socket-real` (and is in real input); `real: true` (still only
  with `--allow-real` here) is sent with the request, never as `set_mode`.
  A confirmation is declined by the engine (`needs_confirmation`), a busy
  engine refuses (`refused`, "busy: ..."), and a request the user's own
  press replaced reports `stopped`. Another program already connected:
  `engine_error`. The running engine sends nothing read from the screen,
  the user's words or settings over its socket: the report's intended
  line, steps, replies and question are fixed words ("A step (shown at the
  keyboard).") and say only what kind of thing happened; a drawing request
  is refused ("Drawing on screen is only available at the keyboard.").
- Only one Reflex engine may act on this Mac (`engine.lock`). The engine
  that holds it opens the socket; an older engine without one makes
  `reflex serve` here refuse with `already_running`, and `reflex_run`
  reports `engine_error` with that line. `reflex_list_routines` still
  works (`reflex routes` takes no lock).

## Routines

There is no routine listing in the serve protocol. `reflex_list_routines`
runs `reflex routes` and reads its listing, which has, for each routine,
its id, status, first trigger phrase and first step, but no description.
Without `app`, the generated "open <app>" and menu routines are left out
(their count is given); with `app`, `reflex routes --all` is read and only
routines whose id or first trigger contains `app` (any case) are listed.
At most 300 are listed.

## Build and run

```sh
cargo build -p reflex-mcp -p reflex-app      # reflex-mcp and reflex
target/debug/reflex-mcp --help
```

Options: `--allow-real`, `--reflex PATH` (default: `reflex` next to the
`reflex-mcp` binary, else `reflex` on the `PATH`), `--target mac|fixture`
(passed to `reflex`; `fixture` acts on the headless fixture world in
memory, no real app is touched), `--timeout SECS` (default 120),
`--socket PATH` (default: `engine.sock` in the support folder),
`--no-socket`.

## Registering it in an MCP client

Most clients take a `command` and `args`. Paths here are relative to the
repository; use the paths that fit your client (many need an absolute
path, which you fill in yourself).

Dry run only (the safe default):

```json
{
  "mcpServers": {
    "reflex": {
      "command": "target/debug/reflex-mcp",
      "args": ["--reflex", "target/debug/reflex"]
    }
  }
}
```

Real input allowed when a call asks for it (confirm prompts are still
always declined):

```json
{
  "mcpServers": {
    "reflex": {
      "command": "target/debug/reflex-mcp",
      "args": ["--reflex", "target/debug/reflex", "--allow-real"]
    }
  }
}
```

Trying it without touching any app:

```json
{
  "mcpServers": {
    "reflex-fixture": {
      "command": "target/debug/reflex-mcp",
      "args": ["--reflex", "target/debug/reflex", "--target", "fixture"]
    }
  }
}
```

macOS grants Accessibility to each executable: for real input, the `reflex`
binary the server starts needs it (see `reflex doctor`).

## Protocol details

- MCP versions `2025-06-18` (offered by default), `2025-03-26` and
  `2024-11-05`: the client's version is echoed when known.
- Methods: `initialize`, `ping`, `tools/list`, `tools/call`. Notifications
  are never answered (`notifications/initialized`, `notifications/cancelled`).
- Errors: invalid JSON `-32700` (id `null`); not a request object, a batch,
  a bad id or `jsonrpc` not `"2.0"` `-32600`; unknown method `-32601`; an
  unknown tool or bad `tools/call` params `-32602`. Bad tool arguments are a
  tool result with `isError: true`, so the calling model sees why. A line
  over 1 MiB is refused unread.

## Tests

`cargo test -p reflex-mcp`. `tests/mcp.rs` drives the server over two pipes
with a fake engine behind the `Backend`/`Engine` traits: the handshake, the
tool list, dry runs (with a reply and a question), real input refused
without the flag, real input switched on and back with it, a confirmation
declined, malformed lines, unknown tools and bad arguments, routine
listing, `reflex_stop` during a run, an engine that cannot start, and the
binary itself on stdio with a `reflex` that does not exist. With a
scripted engine socket in a temporary folder: the socket is used when an
engine listens (real input asked per request, a refusal and a confirmation
declined by the engine reported), an engine of its own is started when
there is no socket or only a leftover file, a socket that turns it away
says why, and the engine of its own gets `--dry ... --no-speech serve`.
