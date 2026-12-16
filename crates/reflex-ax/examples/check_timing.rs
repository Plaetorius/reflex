//! Read-only cost of checking predicates on a running app: the quick path
//! ([`MacAx::quick_eval`], falling back to a snapshot when it does not
//! decide) against a snapshot judged in full, with both verdicts compared.
//!
//! Run: `CARGO_TARGET_DIR=target/reflex-ax cargo run --release -p reflex-ax --example check_timing -- <app id> <bundle id> <rounds> <predicate>...`
//!
//! An argument `menu:<selector>` times [`MacAx::menu_tree`] against a
//! snapshot instead, and counts the rounds where both found the same node
//! (identity, enabled state, check mark) and the same path.
//!
//! Observe only: the app must already be running; nothing is launched,
//! activated or sent. Only the predicates given, verdicts, counts and times
//! are printed, nothing read from the app.

#[cfg(target_os = "macos")]
fn main() {
    use reflex_ax::{judge, MacAx, Truth};
    use reflex_types::{AppId, AxSource, Predicate, Selector};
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
        if let Some(sel) = text.strip_prefix("menu:") {
            let sel: Selector = sel.parse().expect("selector");
            let (mut full, mut menu) = (Vec::new(), Vec::new());
            let (mut same_node, mut same_path, mut found, mut nodes) = (0, 0, 0, 0);
            let mut located = 0;
            for _ in 0..rounds {
                let t = Instant::now();
                let tree = ax.snapshot(&app).expect("snapshot");
                let path = tree.root.find_path(&sel);
                full.push(t.elapsed());
                let t = Instant::now();
                let quick = ax.menu_tree(&app, &sel).expect("menu tree");
                menu.push(t.elapsed());
                let key = |n: &reflex_types::AxNode| {
                    (
                        n.role.clone(),
                        n.title.clone(),
                        n.identifier.clone(),
                        n.enabled,
                        n.value.clone(),
                    )
                };
                let a = path.as_ref().and_then(|p| tree.root.at_path(p)).map(key);
                let b = quick.as_ref().map(|(t, p)| {
                    nodes = t.root.size();
                    (p.clone(), t.root.at_path(p).map(key))
                });
                found += usize::from(b.is_some());
                // Located only, as the sink does before acting: nothing is
                // pressed.
                located += usize::from(
                    quick
                        .as_ref()
                        .is_some_and(|(t, p)| ax.element_at(t, p).is_ok()),
                );
                same_node += usize::from(b.as_ref().map(|(_, n)| n.clone()) == a.clone().map(Some));
                same_path += usize::from(b.map(|(p, _)| p) == path);
            }
            println!(
                "{text}\n  snapshot median {:.1} ms; menu lookup median {:.1} ms ({nodes} nodes); \
                 found {found}/{rounds}; same node {same_node}/{rounds}, same path {same_path}/{rounds}; located {located}/{rounds}",
                median(full).as_secs_f64() * 1e3,
                median(menu).as_secs_f64() * 1e3,
            );
            continue;
        }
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
