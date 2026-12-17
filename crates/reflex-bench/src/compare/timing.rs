//! Reflex's own phase timings, from the lines `reflex run` prints:
//!
//! ```text
//! timing ms: match 4 pick 1429 tree 184 first_byte 1142 first_action - goal -
//! plan ms: turns 3 truncated_turns 0 trees_reused 0 app_switches 0 connect 15 rtt - turn 1 first_output 553 first_line 849 total 1398 turn 2 ...
//! ```
//!
//! `compare report` shows the median of each phase over the passed runs
//! that ran a plan (a `plan ms` line with at least one turn). A `-` is a
//! phase that did not happen and is left out of that phase's median.

use super::run::RunRecord;
use std::collections::BTreeMap;
use std::path::Path;

/// The phases shown, in order: (key, what it is).
pub const PHASES: &[(&str, &str)] = &[
    ("match", "match (tier 1 lookup)"),
    ("pick", "pick (model choice of a routine)"),
    ("tree", "tree read"),
    ("first_byte", "first byte of the plan"),
    ("first_action", "first action delivered"),
    ("goal", "goal held"),
    ("plan turns", "plan turns (count)"),
    ("plan connect", "plan connect"),
    ("plan rtt", "plan round trip"),
    ("turn 1 first_output", "turn 1: first output"),
    ("turn 1 first_line", "turn 1: first line"),
    ("turn 1 total", "turn 1: total"),
    ("turns total", "all turns: total"),
];

/// The numbers of one run's timing lines (the last of each kind), by key
/// of [`PHASES`]. `None` when it has no `timing ms` line.
pub fn parse(stdout: &str) -> Option<BTreeMap<String, u64>> {
    let timing = stdout
        .lines()
        .rev()
        .find_map(|l| l.trim().strip_prefix("timing ms:"))?;
    let mut out = BTreeMap::new();
    let words: Vec<&str> = timing.split_whitespace().collect();
    for pair in words.chunks(2) {
        if let [k, v] = pair {
            if let Ok(n) = v.parse::<u64>() {
                out.insert((*k).to_owned(), n);
            }
        }
    }
    if let Some(plan) = stdout
        .lines()
        .rev()
        .find_map(|l| l.trim().strip_prefix("plan ms:"))
    {
        let words: Vec<&str> = plan.split_whitespace().collect();
        let mut turn: Option<u64> = None;
        let mut total = 0u64;
        let mut any_total = false;
        let mut i = 0;
        while i + 1 < words.len() {
            let (k, v) = (words[i], words[i + 1]);
            i += 2;
            if k == "turn" {
                turn = v.parse().ok();
                continue;
            }
            let Ok(n) = v.parse::<u64>() else { continue };
            match (turn, k) {
                (Some(t), "first_output" | "first_line" | "total") => {
                    if k == "total" {
                        total += n;
                        any_total = true;
                    }
                    if t == 1 {
                        out.insert(format!("turn 1 {k}"), n);
                    }
                }
                (None, "turns" | "connect" | "rtt") => {
                    out.insert(format!("plan {k}"), n);
                }
                _ => {}
            }
        }
        if any_total {
            out.insert("turns total".into(), total);
        }
    }
    Some(out)
}

/// The timings of one run directory's passed, planned runs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Timing {
    /// Passed runs with a plan.
    pub runs: usize,
    /// Each phase's values, by key of [`PHASES`].
    pub values: BTreeMap<String, Vec<u64>>,
}

impl Timing {
    /// Reads each passed run's `stdout.txt` in a run directory. `None` when
    /// no passed run has a plan with timing lines.
    pub fn of_run_dir(root: &Path, runs: &[RunRecord]) -> Option<Timing> {
        let mut t = Timing::default();
        for r in runs.iter().filter(|r| r.success) {
            let Some(rel) = &r.artifacts else { continue };
            let Ok(text) = std::fs::read_to_string(root.join(rel).join("stdout.txt")) else {
                continue;
            };
            t.add(&text);
        }
        (t.runs > 0).then_some(t)
    }

    /// Adds one passed run's output; only a run that planned counts.
    pub fn add(&mut self, stdout: &str) {
        let Some(m) = parse(stdout) else { return };
        if m.get("plan turns").copied().unwrap_or(0) == 0 {
            return;
        }
        self.runs += 1;
        for (k, v) in m {
            self.values.entry(k).or_default().push(v);
        }
    }

    /// `median ms (n)` of a phase, or `-`.
    pub fn cell(&self, key: &str) -> String {
        let Some(v) = self.values.get(key) else {
            return "-".into();
        };
        let mut v = v.clone();
        v.sort_unstable();
        match crate::stats::nearest_rank(&v, 50.0) {
            Some(m) => format!("{m} ({})", v.len()),
            None => "-".into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OUT: &str = "REAL INPUT\n\
        timing ms: match 4 pick 1429 tree 184 first_byte 1142 first_action - goal -\n\
        plan ms: turns 3 truncated_turns 0 trees_reused 0 app_switches 0 connect 15 rtt - \
        turn 1 first_output 553 first_line 849 total 1398 turn 2 first_output 579 first_line - \
        total 1312 turn 3 first_output 531 first_line 896 total 919 tree_reads 156,116,103\n";

    #[test]
    fn the_timing_lines_are_read_phase_by_phase() {
        let m = parse(OUT).unwrap();
        assert_eq!(m.get("match"), Some(&4));
        assert_eq!(m.get("pick"), Some(&1429));
        assert_eq!(m.get("first_action"), None, "a - is no value");
        assert_eq!(m.get("plan turns"), Some(&3));
        assert_eq!(m.get("plan connect"), Some(&15));
        assert_eq!(m.get("plan rtt"), None);
        assert_eq!(m.get("turn 1 first_output"), Some(&553));
        assert_eq!(m.get("turn 1 total"), Some(&1398));
        assert_eq!(m.get("turns total"), Some(&(1398 + 1312 + 919)));
        assert_eq!(parse("no timing here"), None);
    }

    #[test]
    fn only_runs_that_planned_count_and_medians_are_nearest_rank() {
        let mut t = Timing::default();
        t.add(OUT);
        t.add(&OUT.replace("pick 1429", "pick 1000"));
        t.add(&OUT.replace("pick 1429", "pick 2000"));
        // A tier-1 run: timing line, no plan.
        t.add("timing ms: match 3 pick - tree - first_byte - first_action 20 goal 90\n");
        assert_eq!(t.runs, 3);
        assert_eq!(t.cell("pick"), "1429 (3)");
        assert_eq!(t.cell("goal"), "-");
    }
}
