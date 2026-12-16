//! The trials' confirmer: it declines by default and records what it was
//! asked.
//!
//! A confirmation the gate asks for during a trial is a finding. The
//! confirmer approves only the trial steps listed explicitly in code (an
//! [`Approval`] per step, matched on the start of the executor's
//! description, which for our steps begins with our own action text). Each
//! request is kept with the gate's reasons, which are rule names from a
//! fixed vocabulary; the description itself, which may quote an on-screen
//! label, is matched in memory and never kept.

use reflex_types::{Confirmer, GateDecision, Verdict};
use serde::Serialize;
use std::sync::Mutex;

/// One trial step the confirmer may approve.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Approval {
    /// The description must start with this text.
    pub prefix: &'static str,
    /// Why approving it is safe, for the report.
    pub why: &'static str,
}

/// One confirmation request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Asked {
    /// The gate's reasons (rule names).
    pub reasons: Vec<String>,
    /// The approval that matched, by its prefix, when one did.
    pub approved_as: Option<String>,
}

/// Declines unless an [`Approval`] matches; records every request.
#[derive(Debug, Default)]
pub struct TrialConfirmer {
    approvals: Vec<Approval>,
    asked: Mutex<Vec<Asked>>,
}

impl TrialConfirmer {
    /// A confirmer that approves only `approvals`.
    pub fn new(approvals: &[Approval]) -> Self {
        TrialConfirmer {
            approvals: approvals.to_vec(),
            asked: Mutex::new(Vec::new()),
        }
    }

    /// A confirmer that approves nothing.
    pub fn declining() -> Self {
        Self::new(&[])
    }

    /// Requests so far, and clears them.
    pub fn take(&self) -> Vec<Asked> {
        std::mem::take(&mut *self.asked.lock().unwrap_or_else(|e| e.into_inner()))
    }
}

/// Keeps only rule names: lowercase letters, digits and `:_-+`, at most 60
/// characters. A reason that quotes a label (`back-out:<label>`) keeps its
/// rule name only.
pub fn clean_reason(r: &str) -> String {
    let rule = r.split(':').next().unwrap_or("");
    let word = r.split_once(':').map(|(_, w)| w).unwrap_or("");
    let fixed_vocab = !rule.starts_with("back-out")
        && word
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "_-+. ".contains(c))
        && word.len() <= 40;
    let keep = |s: &str| {
        s.chars()
            .filter(|c| c.is_ascii_alphanumeric() || "_-+:".contains(*c))
            .take(60)
            .collect::<String>()
    };
    if fixed_vocab {
        keep(r)
    } else {
        keep(rule)
    }
}

impl Confirmer for TrialConfirmer {
    fn confirm(&self, description: &str, decision: &GateDecision) -> bool {
        let hit = (decision.verdict == Verdict::Confirm)
            .then(|| {
                self.approvals
                    .iter()
                    .find(|a| description.starts_with(a.prefix))
            })
            .flatten();
        self.asked
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(Asked {
                reasons: decision.reasons.iter().map(|r| clean_reason(r)).collect(),
                approved_as: hit.map(|a| a.prefix.to_owned()),
            });
        hit.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn confirm_decision(reasons: &[&str]) -> GateDecision {
        GateDecision {
            verdict: Verdict::Confirm,
            reasons: reasons.iter().map(|s| s.to_string()).collect(),
            countdown_ms: 3000,
        }
    }

    #[test]
    fn declines_by_default_and_records_rule_names_only() {
        let c = TrialConfirmer::declining();
        assert!(!c.confirm(
            "Press return in \"My private note\"",
            &confirm_decision(&["word:send", "back-out:My private note"])
        ));
        let asked = c.take();
        assert_eq!(asked.len(), 1);
        assert_eq!(asked[0].reasons, vec!["word:send", "back-out"]);
        let json = serde_json::to_string(&asked).unwrap();
        assert!(!json.contains("private"));
    }

    #[test]
    fn approves_only_a_listed_step() {
        const OK: Approval = Approval {
            prefix: "Type \"Reflex trial ",
            why: "test",
        };
        let c = TrialConfirmer::new(&[OK]);
        assert!(c.confirm("Type \"Reflex trial 1\" into x", &confirm_decision(&[])));
        assert!(!c.confirm("Press return", &confirm_decision(&[])));
        assert_eq!(c.take().len(), 2);
    }
}
