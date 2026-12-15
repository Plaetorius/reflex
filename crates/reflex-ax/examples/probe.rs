//! Diagnostic probe for `MacAx` against a running app (the fixture only).
//!
//! Run: `CARGO_TARGET_DIR=target/reflex-ax cargo run -p reflex-ax --example probe -- <cmd> [app]`
//!
//! Commands:
//! - `tree`: print the tree of the app (default `fixture`).
//! - `events <seconds>`: print every notification for that long.
//! - `time <n>`: median and p95 snapshot time over `n` snapshots.
//! - `burst <bundle path>`: sends `reflexfixture://user?id=U3` to that
//!   fixture copy (after a reset) and times each snapshot taken on the
//!   notifications that follow, until the window title holds `Maria`.
//!
//! Set `PROBE_MAX_NODES` to bound the walk (1 reads the root only).
//! Set `PROBE_PID` to read one process (see `MacAx::pin_process`), for
//! example the fixture copy you launched, when several copies run.

#[cfg(target_os = "macos")]
fn main() {
    use reflex_ax::MacAx;
    use reflex_types::{AppId, AxSource};
    use std::time::{Duration, Instant};

    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = args.first().map(String::as_str).unwrap_or("tree");
    let mut config = reflex_ax::MacAxConfig::default();
    if let Some(n) = std::env::var("PROBE_MAX_NODES")
        .ok()
        .and_then(|p| p.parse().ok())
    {
        config.max_nodes = n;
    }
    let ax = MacAx::with_config(config);
    let app = AppId::from("fixture");
    if let Some(pid) = std::env::var("PROBE_PID").ok().and_then(|p| p.parse().ok()) {
        ax.pin_process(app.clone(), pid);
    }
    println!("trusted: {}", ax.trusted());
    match cmd {
        "tree" => {
            let t0 = Instant::now();
            let tree = ax.snapshot(&app).expect("snapshot");
            println!(
                "snapshot in {:?}, {} nodes, frontmost={}, window_title={:?}",
                t0.elapsed(),
                tree.root.size(),
                tree.frontmost,
                tree.window_title
            );
            print!("{}", tree.to_text(10_000));
        }
        "events" => {
            let secs: u64 = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(10);
            let t0 = Instant::now();
            let rx = ax.subscribe(&app).expect("subscribe");
            println!("subscribed in {:?}", t0.elapsed());
            let end = Instant::now() + Duration::from_secs(secs);
            while let Some(left) = end.checked_duration_since(Instant::now()) {
                match rx.recv_timeout(left) {
                    Ok(e) => println!(
                        "+{:>8.1?} {:?} at_unix_ms={}",
                        e.at.duration_since(t0),
                        e.kind,
                        e.at_unix_ms
                    ),
                    Err(e) => {
                        println!("recv: {e:?}");
                        break;
                    }
                }
            }
        }
        "time" => {
            let n: usize = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(50);
            let mut times = Vec::with_capacity(n);
            let mut size = 0;
            for _ in 0..n {
                let t0 = Instant::now();
                let tree = ax.snapshot(&app).expect("snapshot");
                times.push(t0.elapsed());
                size = tree.root.size();
            }
            times.sort();
            println!(
                "snapshot of {size} nodes, n={n}: median {:?}, p95 {:?}, max {:?}",
                times[n / 2],
                times[(n * 95 / 100).min(n - 1)],
                times[n - 1]
            );
        }
        "burst" => {
            let bundle = args.get(1).expect("bundle path").clone();
            let open = |url: &str| {
                std::process::Command::new("open")
                    .args(["-g", "-a", &bundle, url])
                    .status()
                    .expect("open");
            };
            for round in 0..5 {
                open("reflexfixture://reset");
                std::thread::sleep(Duration::from_millis(500));
                let rx = ax.subscribe(&app).expect("subscribe");
                open("reflexfixture://user?id=U3");
                let first = rx.recv_timeout(Duration::from_secs(5)).expect("event");
                let mut line = format!("round {round}:");
                loop {
                    let queued = rx.try_iter().count();
                    let t = Instant::now();
                    let tree = ax.snapshot(&app).expect("snapshot");
                    let ok = tree
                        .window_title
                        .as_deref()
                        .is_some_and(|t| t.contains("Maria"));
                    line += &format!(
                        " [+{:?} drained {queued}, snapshot {:?} -> {ok}]",
                        t.duration_since(first.at),
                        t.elapsed()
                    );
                    if ok {
                        break;
                    }
                    if rx.recv_timeout(Duration::from_secs(2)).is_err() {
                        line += " no more events";
                        break;
                    }
                }
                println!("{line}");
            }
        }
        other => eprintln!("unknown command {other}"),
    }
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("probe needs macOS");
}
