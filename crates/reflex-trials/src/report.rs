//! Tables and saved results.
//!
//! Saved JSON goes under `crates/reflex-trials/results/`. Before writing,
//! [`publishable`] refuses any text with an absolute home or temporary path,
//! as a last guard behind the shape-only types.

use crate::observe::Observation;
use crate::stats::fmt;
use serde::Serialize;
use std::path::PathBuf;

/// Machine label for every saved number (D29 reports).
pub const MACHINE: &str = "Apple M4 (this development machine)";

/// Saved results: what produced them and when.
#[derive(Debug, Serialize)]
pub struct Saved<'a, T: Serialize> {
    /// The command that produced the numbers.
    pub command: &'a str,
    /// Where they were measured.
    pub machine: &'a str,
    /// When, in Unix milliseconds.
    pub measured_unix_ms: u64,
    /// The results.
    pub results: T,
}

/// Why a text may not be saved, or `None` when it may.
pub fn publishable(text: &str) -> Option<&'static str> {
    const BAD: [&str; 5] = [
        concat!("/", "Users/"),
        "/home/",
        "/private/",
        "/var/folders/",
        "/Volumes/",
    ];
    BAD.iter()
        .any(|b| text.contains(b))
        .then_some("holds an absolute path")
}

/// Writes `value` as pretty JSON to `results/<name>` in this crate and
/// returns the path relative to the workspace.
pub fn save<T: Serialize>(name: &str, value: &T) -> Result<String, String> {
    let text = serde_json::to_string_pretty(value).map_err(|e| e.to_string())?;
    if let Some(why) = publishable(&text) {
        return Err(format!("refusing to save {name}: it {why}"));
    }
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("results");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    std::fs::write(dir.join(name), text + "\n").map_err(|e| e.to_string())?;
    Ok(format!("crates/reflex-trials/results/{name}"))
}

fn yn(b: Option<bool>) -> &'static str {
    match b {
        Some(true) => "yes",
        Some(false) => "no",
        None => "-",
    }
}

/// The phase 1 table, one row per app.
pub fn observe_table(obs: &[Observation]) -> String {
    let mut out = String::new();
    out.push_str("| app | launched by trial | ready ms | snap p50 ms | snap p95 ms | nodes p50 | max depth | unlabeled | secure | web area | caps hit | frontmost | window title | idle events/s | event kinds | probes true |\n");
    out.push_str("|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|\n");
    for o in obs {
        let last = o.last.as_ref();
        let caps: Vec<&str> = [
            (o.hit_node_cap, "nodes"),
            (o.hit_depth_cap, "depth"),
            (o.hit_time_budget, "time"),
        ]
        .into_iter()
        .filter_map(|(on, w)| on.then_some(w))
        .collect();
        let kinds: Vec<String> = o
            .events
            .kinds
            .iter()
            .map(|(k, n)| format!("{k}:{n}"))
            .collect();
        let probes_true = o.probes.iter().filter(|p| p.outcome == Some(true)).count();
        out.push_str(&format!(
            "| {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {:.2} | {} | {}/{} |\n",
            o.app,
            if o.launched_by_trial { "yes" } else { "no" },
            o.ready_ms.map(|m| m.to_string()).unwrap_or_else(|| "-".into()),
            o.snapshot_ms.p50_text(),
            o.snapshot_ms.p95_text(),
            fmt(o.nodes.p50),
            last.map(|s| s.max_depth.to_string()).unwrap_or_else(|| "-".into()),
            o.unlabeled_share
                .map(|u| format!("{:.0}%", u * 100.0))
                .unwrap_or_else(|| "-".into()),
            last.map(|s| s.secure_fields.to_string()).unwrap_or_else(|| "-".into()),
            yn(last.map(|s| s.web_area)),
            if caps.is_empty() { "none".into() } else { caps.join("+") },
            yn(o.frontmost),
            if o.window_title_present == Some(true) { "present" } else { "absent" },
            o.events.per_sec,
            if kinds.is_empty() { o.events.error.clone().unwrap_or_else(|| "none".into()) } else { kinds.join(" ") },
            probes_true,
            o.probes.len()
        ));
    }
    out
}

/// Per-app probe outcomes and the top roles.
pub fn observe_details(o: &Observation) -> String {
    let mut out = format!("\n## {} ({})\n", o.app, o.bundle_id);
    for p in &o.probes {
        out.push_str(&format!(
            "  probe {:<20} {:<6} {}\n",
            p.name,
            yn(p.outcome),
            p.predicate
        ));
    }
    if let Some(s) = &o.last {
        let mut roles: Vec<(&String, &usize)> = s.roles.iter().collect();
        roles.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
        let top: Vec<String> = roles
            .iter()
            .take(14)
            .map(|(r, n)| format!("{r}:{n}"))
            .collect();
        out.push_str(&format!("  roles (top): {}\n", top.join(" ")));
        out.push_str(&format!(
            "  windows: {}  with identifier: {}  reportable identifiers: {}\n",
            s.windows,
            s.with_identifier,
            s.identifiers.len()
        ));
        match &s.focused {
            Some(f) => out.push_str(&format!("  focused: {}\n", f.line())),
            None => out.push_str("  focused: none in this app's tree\n"),
        }
    }
    out.push_str(&format!(
        "  nodes per snapshot: {:?}  system frontmost after launch: {}\n",
        o.nodes_seq,
        yn(o.system_frontmost)
    ));
    if !o.snapshot_errors.is_empty() {
        out.push_str(&format!("  snapshot errors: {:?}\n", o.snapshot_errors));
    }
    for n in &o.notes {
        out.push_str(&format!("  note: {n}\n"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absolute_paths_are_refused() {
        assert!(publishable(&format!("{{\"a\": \"/{}/x/y\"}}", "Users")).is_some());
        assert!(publishable("{\"a\": \"crates/reflex-trials\"}").is_none());
    }
}
