//! Scans a folder of apps for URL schemes and prints counts only (no app
//! names, so the output can be pasted into a report).
//!
//! Run: `CARGO_TARGET_DIR=target/reflex-ax cargo run --release -p reflex-ax --example scan -- /Applications`

use reflex_ax::scan_url_schemes;
use std::path::PathBuf;
use std::time::Instant;

fn main() {
    let dir = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/Applications"));
    let t = Instant::now();
    let report = scan_url_schemes(&dir);
    let took = t.elapsed();
    let with = report.apps.iter().filter(|a| !a.schemes.is_empty()).count();
    let schemes: usize = report.apps.iter().map(|a| a.schemes.len()).sum();
    println!(
        "{}: {} bundles read, {} with URL schemes, {} schemes in total, {} skipped, in {:?}",
        dir.display(),
        report.apps.len(),
        with,
        schemes,
        report.skipped.len(),
        took
    );
}
