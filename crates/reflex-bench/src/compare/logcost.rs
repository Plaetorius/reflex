//! The external agent's model spend, computed from its own logs.
//!
//! A run directory keeps the external agent's changed log files under
//! `artifacts/<task>-<n>/external/` (`--external-log-glob`). Freefall
//! writes JSON lines; its `session` line names the provider
//! (`anthropic:<model>`), and each `turn_done` line carries
//! `input_tokens` and `output_tokens`. This sums those and prices them
//! with the listed rate card of `reflex_plan::anthropic::PriceCard`.
//!
//! What it cannot see, and says so: a turn that started and has no
//! `turn_done` (stopped when the check held, or cut off), and a
//! `turn_done` whose output count is missing. Its logs carry no cache
//! counts, so every input token is priced at the uncached input price.
//! Only numbers and the provider name are read; no text is kept.

use super::run::RunRecord;
use reflex_plan::anthropic::{PriceCard, TurnUsage};
use std::path::Path;

/// Token use and cost from the external agent's logs, over one run
/// directory.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LogCost {
    /// Runs with at least one log file.
    pub runs_with_log: usize,
    /// All runs of the directory.
    pub runs: usize,
    /// `turn` lines.
    pub turns: usize,
    /// `turn_done` lines.
    pub finished_turns: usize,
    /// `turn_done` lines without an output count.
    pub missing_output: usize,
    /// Summed input tokens of `turn_done` lines.
    pub input_tokens: u64,
    /// Summed output tokens of `turn_done` lines.
    pub output_tokens: u64,
    /// The model, from the `session` lines (the first seen).
    pub model: Option<String>,
    /// More than one model was seen.
    pub mixed_models: bool,
    /// The cost at the model's listed prices; None when the model has no
    /// listed card (or none was named).
    pub usd: Option<f64>,
}

impl LogCost {
    /// Reads every run's `external/` folder. None when no run has a log
    /// line this understands (a Reflex run directory, or no log glob).
    pub fn of_run_dir(root: &Path, runs: &[RunRecord]) -> Option<LogCost> {
        let mut c = LogCost {
            runs: runs.len(),
            ..LogCost::default()
        };
        let mut usages = Vec::new();
        for r in runs {
            let Some(rel) = &r.artifacts else { continue };
            let dir = root.join(rel).join("external");
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            let mut files: Vec<_> = entries.flatten().map(|e| e.path()).collect();
            files.sort();
            let mut any = false;
            for f in files {
                let Ok(text) = std::fs::read_to_string(&f) else {
                    continue;
                };
                any |= c.read_lines(&text, &mut usages);
            }
            if any {
                c.runs_with_log += 1;
            }
        }
        if c.runs_with_log == 0 {
            return None;
        }
        c.usd = c
            .model
            .as_deref()
            .filter(|_| !c.mixed_models)
            .and_then(PriceCard::listed)
            .map(|card| usages.iter().map(|u| card.cost(u)).sum());
        Some(c)
    }

    /// Reads one log file's lines; true when any line was understood.
    fn read_lines(&mut self, text: &str, usages: &mut Vec<TurnUsage>) -> bool {
        let mut any = false;
        for line in text.lines() {
            let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
                continue;
            };
            match v.get("type").and_then(|t| t.as_str()) {
                Some("session") => {
                    any = true;
                    if let Some(p) = v.get("provider").and_then(|p| p.as_str()) {
                        let m = p.strip_prefix("anthropic:").unwrap_or(p).to_owned();
                        match &self.model {
                            None => self.model = Some(m),
                            Some(old) if *old != m => self.mixed_models = true,
                            Some(_) => {}
                        }
                    }
                }
                Some("turn") => {
                    any = true;
                    self.turns += 1;
                }
                Some("turn_done") => {
                    any = true;
                    self.finished_turns += 1;
                    let n = |k: &str| v.get(k).and_then(|x| x.as_u64());
                    let input = n("input_tokens").unwrap_or(0);
                    let output = n("output_tokens");
                    if output.is_none() {
                        self.missing_output += 1;
                    }
                    let output = output.unwrap_or(0);
                    self.input_tokens += input;
                    self.output_tokens += output;
                    usages.push(TurnUsage {
                        input_tokens: input,
                        cache_creation_input_tokens: 0,
                        cache_read_input_tokens: 0,
                        output_tokens: output,
                    });
                }
                _ => {}
            }
        }
        any
    }

    /// Cost per run, over all runs of the directory.
    pub fn per_run(&self) -> Option<f64> {
        self.usd.map(|u| u / self.runs.max(1) as f64)
    }

    /// The report cell for the total.
    pub fn total_cell(&self) -> String {
        match self.usd {
            Some(u) => {
                let unfinished = self.turns.saturating_sub(self.finished_turns);
                format!(
                    "${u:.4} (not counted: {unfinished} unfinished turn(s), the output of {} turn(s))",
                    self.missing_output
                )
            }
            None => format!(
                "unknown (no listed prices for {})",
                self.model.as_deref().unwrap_or("an unnamed model")
            ),
        }
    }

    /// The report cell for tokens and what the logs could not count.
    pub fn tokens_cell(&self) -> String {
        let mut s = format!(
            "{} in, {} out; {} finished turn(s) in {} of {} run(s)",
            self.input_tokens,
            self.output_tokens,
            self.finished_turns,
            self.runs_with_log,
            self.runs
        );
        let unfinished = self.turns.saturating_sub(self.finished_turns);
        if unfinished > 0 || self.missing_output > 0 {
            s.push_str(&format!(
                "; not counted: {unfinished} unfinished turn(s), output of {} turn(s)",
                self.missing_output
            ));
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_summed_and_priced_from_turn_done_lines() {
        let mut c = LogCost::default();
        let mut u = Vec::new();
        let log = r#"{"type": "session", "provider": "anthropic:claude-haiku-5-5"}
{"type": "turn", "turn": 1}
{"type": "turn_done", "turn": 1, "input_tokens": 3000, "output_tokens": 100, "text": "click 1 2"}
{"type": "turn", "turn": 2}
{"type": "turn_done", "turn": 2, "input_tokens": 1000, "output_tokens": null}
{"type": "turn", "turn": 3}
not json
"#;
        assert!(c.read_lines(log, &mut u));
        assert_eq!((c.turns, c.finished_turns, c.missing_output), (3, 2, 1));
        assert_eq!((c.input_tokens, c.output_tokens), (4000, 100));
        assert_eq!(c.model.as_deref(), Some("claude-haiku-5-5"));
        let card = PriceCard::listed("claude-haiku-5-5").unwrap();
        let usd: f64 = u.iter().map(|x| card.cost(x)).sum();
        let want = (4000.0 * card.normal.input + 100.0 * card.normal.output) / 1e6;
        assert!((usd - want).abs() < 1e-12);
        c.runs_with_log = 1;
        c.runs = 2;
        assert!(c
            .tokens_cell()
            .contains("1 unfinished turn(s), output of 1 turn(s)"));
        assert!(!c.read_lines("{\"type\": \"other\"}", &mut u));
    }

    #[test]
    fn a_run_directory_without_external_logs_has_no_figure() {
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(LogCost::of_run_dir(tmp.path(), &[]), None);
    }
}
