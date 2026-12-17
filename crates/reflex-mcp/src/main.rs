//! `reflex-mcp`: the MCP server on stdin and stdout. See the crate README.

use reflex_mcp::{default_socket, serve, Config, ProcessBackend, SocketBackend};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

const USAGE: &str = "\
reflex-mcp: an MCP server (stdio) for Reflex's local routines

Usage: reflex-mcp [options]

Options:
  --allow-real           let reflex_run deliver real input when a call asks
                         for it (default: every request is a dry run)
  --reflex PATH          the reflex binary (default: `reflex` next to this
                         binary, else `reflex` on the PATH)
  --target mac|fixture   passed to reflex (default: mac); fixture acts on the
                         headless fixture world, no real app is touched
  --timeout SECS         longest time one request may take (default: 120)
  --socket PATH          the running engine's socket (default: engine.sock in
                         the Reflex support folder); with --target mac it is
                         used when it is there, else reflex serve is started
  --no-socket            never use the running engine's socket
  --help, --version
";

fn main() {
    let mut config = Config::default();
    let mut program: Option<PathBuf> = None;
    let mut target = "mac".to_owned();
    let mut socket = default_socket();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--allow-real" => config.allow_real = true,
            "--reflex" => match args.next() {
                Some(p) => program = Some(PathBuf::from(p)),
                None => fail("--reflex needs a path"),
            },
            "--target" => match args.next().as_deref() {
                Some(t @ ("mac" | "fixture")) => target = t.to_owned(),
                _ => fail("--target is mac or fixture"),
            },
            "--timeout" => match args.next().and_then(|s| s.parse::<u64>().ok()) {
                Some(s) if (1..=3600).contains(&s) => {
                    config.limits.request = Duration::from_secs(s)
                }
                _ => fail("--timeout is a number of seconds, 1 to 3600"),
            },
            "--socket" => match args.next() {
                Some(p) => socket = Some(PathBuf::from(p)),
                None => fail("--socket needs a path"),
            },
            "--no-socket" => socket = None,
            "--help" | "-h" => {
                print!("{USAGE}");
                return;
            }
            "--version" => {
                println!("reflex-mcp {}", env!("CARGO_PKG_VERSION"));
                return;
            }
            other => fail(&format!("unknown argument: {other}")),
        }
    }
    // The socket's engine acts on this Mac: never for the fixture target.
    let socket = socket.filter(|_| target == "mac");
    let backend = SocketBackend {
        socket,
        fallback: Arc::new(ProcessBackend {
            program: program.unwrap_or_else(ProcessBackend::default_program),
            target,
        }),
    };
    let stdin = std::io::stdin();
    serve(stdin.lock(), std::io::stdout(), Arc::new(backend), config);
}

fn fail(msg: &str) -> ! {
    eprint!("reflex-mcp: {msg}\n\n{USAGE}");
    std::process::exit(2);
}
