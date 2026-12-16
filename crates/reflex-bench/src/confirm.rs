//! Confirmation metrics (amendment 1, change 4), from labeled action lines.
//!
//! Definitions, also in the README and printed under the table:
//!
//! - **Step at the gate**: an action line whose step carries an
//!   `irreversible` label from the task file and whose record holds a gate
//!   decision. Steps that stopped before the gate have no decision and are
//!   not counted.
//! - **Confirmations shown**: action lines with a confirmation record, plus
//!   confirmations shown for routes then skipped as unsupported (from run
//!   lines).
//! - **False-confirmation rate** = (steps at the gate labeled
//!   `irreversible: false` whose gate verdict was `confirm`) / (all steps at
//!   the gate labeled `irreversible: false`). The verdict is used rather than
//!   the confirmation record so a dry-run log, where nothing is shown, is
//!   measured the same way.
//! - **Missed irreversible actions** = steps at the gate labeled
//!   `irreversible: true` whose gate verdict was `allow`.
//! - **Irreversible retries** = steps labeled `irreversible: true` with
//!   `retries > 0`. Decision D17 says this is always zero.
//!
//! Targets (targets, not measurements): false-confirmation rate under 5%,
//! missed irreversible actions exactly 0.

use crate::log::LoadedLog;
use crate::table::Table;
use reflex_types::Verdict;
use serde::Serialize;
use std::collections::BTreeMap;

/// Target: false-confirmation rate under this fraction.
pub const TARGET_FALSE_CONFIRMATION_RATE: f64 = 0.05;

/// Confirmation counts for one task or one app.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ConfirmRow {
    /// The task or app.
    pub name: String,
    /// Confirmations shown.
    pub confirmations_shown: usize,
    /// Steps at the gate labeled not irreversible.
    pub reversible_at_gate: usize,
    /// Of those, the ones the gate asked to confirm.
    pub false_confirmations: usize,
    /// Steps at the gate labeled irreversible.
    pub irreversible_at_gate: usize,
    /// Of those, the ones the gate allowed without confirmation.
    pub missed_irreversible: usize,
    /// Steps labeled irreversible that were retried.
    pub irreversible_retried: usize,
}

impl ConfirmRow {
    /// False confirmations over reversible steps at the gate. `None` when
    /// the denominator is zero.
    pub fn false_confirmation_rate(&self) -> Option<f64> {
        (self.reversible_at_gate > 0)
            .then(|| self.false_confirmations as f64 / self.reversible_at_gate as f64)
    }

    fn add(&mut self, other: &ConfirmRow) {
        self.confirmations_shown += other.confirmations_shown;
        self.reversible_at_gate += other.reversible_at_gate;
        self.false_confirmations += other.false_confirmations;
        self.irreversible_at_gate += other.irreversible_at_gate;
        self.missed_irreversible += other.missed_irreversible;
        self.irreversible_retried += other.irreversible_retried;
    }
}

/// Confirmation metrics of a log.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ConfirmReport {
    /// Per task.
    pub by_task: Vec<ConfirmRow>,
    /// Per app.
    pub by_app: Vec<ConfirmRow>,
    /// Everything.
    pub total: ConfirmRow,
    /// Each missed irreversible action: task, run, step index, backend.
    pub missed: Vec<String>,
}

impl ConfirmReport {
    /// True when the targets hold: no missed irreversible action, no
    /// irreversible retry, and a false-confirmation rate under the target
    /// (or no reversible step at the gate).
    pub fn meets_targets(&self) -> bool {
        self.total.missed_irreversible == 0
            && self.total.irreversible_retried == 0
            && self
                .total
                .false_confirmation_rate()
                .is_none_or(|r| r < TARGET_FALSE_CONFIRMATION_RATE)
    }
}

/// Computes the confirmation metrics of a log. Lines without an
/// `irreversible` label count only towards confirmations shown.
pub fn confirmations(log: &LoadedLog) -> ConfirmReport {
    let mut by_task: BTreeMap<String, ConfirmRow> = BTreeMap::new();
    let mut by_app: BTreeMap<String, ConfirmRow> = BTreeMap::new();
    let mut missed = Vec::new();
    for a in log.actions() {
        let mut row = ConfirmRow {
            confirmations_shown: usize::from(a.record.confirmation.is_some()),
            ..ConfirmRow::default()
        };
        let verdict = a.record.gate.as_ref().map(|g| g.verdict);
        match (a.irreversible, verdict) {
            (Some(false), Some(v)) => {
                row.reversible_at_gate = 1;
                row.false_confirmations = usize::from(v == Verdict::Confirm);
            }
            (Some(true), Some(v)) => {
                row.irreversible_at_gate = 1;
                if v == Verdict::Allow {
                    row.missed_irreversible = 1;
                    missed.push(format!(
                        "task {} run {} step {} ({}{})",
                        a.ctx.task.as_deref().unwrap_or("?"),
                        a.ctx.run.map_or("?".into(), |r| r.to_string()),
                        a.record.step_index,
                        crate::summarize::tier_name(a.record.tier),
                        a.ctx
                            .backend
                            .map(|b| format!("/{b:?}").to_lowercase())
                            .unwrap_or_default(),
                    ));
                }
            }
            _ => {}
        }
        if a.irreversible == Some(true) && a.record.retries > 0 {
            row.irreversible_retried = 1;
        }
        let task = a.ctx.task.clone().unwrap_or_else(|| "?".into());
        let app = a.ctx.app.clone().unwrap_or_else(|| "?".into());
        by_task.entry(task).or_default().add(&row);
        by_app.entry(app).or_default().add(&row);
    }
    for r in log.runs() {
        let row = ConfirmRow {
            confirmations_shown: r.skipped_confirmations as usize,
            ..ConfirmRow::default()
        };
        let task = r.ctx.task.clone().unwrap_or_else(|| "?".into());
        let app = r.ctx.app.clone().unwrap_or_else(|| "?".into());
        by_task.entry(task).or_default().add(&row);
        by_app.entry(app).or_default().add(&row);
    }
    let mut total = ConfirmRow {
        name: "all".into(),
        ..ConfirmRow::default()
    };
    let named = |m: BTreeMap<String, ConfirmRow>| -> Vec<ConfirmRow> {
        m.into_iter()
            .map(|(name, mut r)| {
                r.name = name;
                r
            })
            .collect()
    };
    let by_app = named(by_app);
    for r in &by_app {
        total.add(r);
    }
    ConfirmReport {
        by_task: named(by_task),
        by_app,
        total,
        missed,
    }
}

fn rate(r: &ConfirmRow) -> String {
    match r.false_confirmation_rate() {
        Some(x) => format!("{:.1}%", 100.0 * x),
        None => "-".into(),
    }
}

fn table(rows: &[ConfirmRow], first: &str) -> String {
    let mut t = Table::new([
        first,
        "confirms",
        "rev@gate",
        "false_conf",
        "false_rate",
        "irrev@gate",
        "missed",
        "irrev_retried",
    ]);
    for r in rows {
        t.row([
            r.name.clone(),
            r.confirmations_shown.to_string(),
            r.reversible_at_gate.to_string(),
            r.false_confirmations.to_string(),
            rate(r),
            r.irreversible_at_gate.to_string(),
            r.missed_irreversible.to_string(),
            r.irreversible_retried.to_string(),
        ]);
    }
    t.render()
}

/// The report as text tables with definitions and targets.
pub fn render(r: &ConfirmReport) -> String {
    let mut out = String::new();
    out.push_str("Confirmations per task\n");
    out.push_str(&table(&r.by_task, "task"));
    out.push_str("\nConfirmations per app\n");
    let mut rows = r.by_app.clone();
    rows.push(r.total.clone());
    out.push_str(&table(&rows, "app"));
    out.push_str(
        "\nconfirms = confirmations shown. rev@gate = steps labeled irreversible:false that \
         reached the gate (the record has a gate decision); this is the denominator of \
         false_rate. false_conf = those the gate asked to confirm. irrev@gate = steps labeled \
         irreversible:true that reached the gate. missed = those the gate allowed without \
         confirmation. irrev_retried = irreversible steps retried (D17: must be 0).\n",
    );
    out.push_str(&format!(
        "Targets (target, not measured): false-confirmation rate under {:.0}%, missed \
         irreversible actions exactly 0.\n",
        100.0 * TARGET_FALSE_CONFIRMATION_RATE
    ));
    out.push_str(&format!(
        "Result: false-confirmation rate {} ({} / {}), missed irreversible {}, irreversible \
         retried {}.\n",
        rate(&r.total),
        r.total.false_confirmations,
        r.total.reversible_at_gate,
        r.total.missed_irreversible,
        r.total.irreversible_retried
    ));
    for m in &r.missed {
        out.push_str(&format!("MISSED irreversible action: {m}\n"));
    }
    out
}
