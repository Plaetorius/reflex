//! Read-only cost of checking predicates on a running app: the quick path
//! ([`MacAx::quick_eval`], falling back to a snapshot when it does not
//! decide) against a snapshot judged in full, with both verdicts compared.
//!
//! Run: `CARGO_TARGET_DIR=target/reflex-ax cargo run --release -p reflex-ax --example check_timing -- <app id> <bundle id> <rounds> <predicate>...`
//!
//! Observe only: the app must already be running; nothing is launched,
//! activated or sent. Only the predicates given, verdicts, counts and times
//! are printed, nothing read from the app.

#[cfg(target_os = "macos")]
fn main() {
    use reflex_ax::{judge, MacAx, Truth};
    use reflex_types::{AppId, AxSource, Predicate};
    use std::time::{Duration, Instant};

    let args: Vec<String> = std::env::args().skip(1).collect();
    let [app, bid, rounds, predicates @ ..] = args.as_slice() else {
        panic!("usage: check_timing <app id> <bundle id> <rounds> <predicate>...");
    };
    let rounds: usize = rounds.parse().expect("rounds");
    let ax = MacAx::new();
    ax.register(app.as_str(), bid);
    let app = AppId::from(app.as_str());
    assert!(
        ax.resolve_pid(&app).is_ok(),
        "the app is not running: this example never launches it"
    );
    let median = |mut v: Vec<Duration>| {
        v.sort();
        v[v.len() / 2]
    };
    for text in predicates {
        let p: Predicate = text.parse().expect("predicate");
        let (mut full, mut quick) = (Vec::new(), Vec::new());
        let (mut decided, mut same, mut nodes, mut verdict) = (0, 0, 0, None);
        for _ in 0..rounds {
            // Before: a snapshot judged in full.
            let t = Instant::now();
            let tree = ax.snapshot(&app).expect("snapshot");
            let whole = judge(&p, &tree);
            full.push(t.elapsed());
            nodes = tree.root.size();
            // After: the quick path, and a snapshot only when it does not
            // decide (what the checker does).
            let t = Instant::now();
            let fast = match ax.quick_eval(&app, &p) {
                Some(Ok(b)) => {
                    decided += 1;
                    if b {
                        Truth::True
                    } else {
                        Truth::False
                    }
                }
                _ => judge(&p, &ax.snapshot(&app).expect("snapshot")),
            };
            quick.push(t.elapsed());
            same += usize::from(fast == whole);
            verdict = Some((whole, fast));
        }
        let (whole, fast) = verdict.expect("one round");
        println!(
            "{text}\n  snapshot+judge median {:.1} ms ({nodes} nodes) -> {whole:?}\n  \
             quick path median {:.1} ms (decided {decided}/{rounds}) -> {fast:?}; \
             same verdict {same}/{rounds}",
            median(full).as_secs_f64() * 1e3,
            median(quick).as_secs_f64() * 1e3,
        );
    }
}

#[cfg(not(target_os = "macos"))]
fn main() {}
