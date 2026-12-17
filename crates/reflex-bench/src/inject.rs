//! Failure injection for H10, "retry before escalate".
//!
//! The fixture model offers a global response delay but no way to lose one
//! delivery, so this module wraps the target's sink in a [`FlakySink`] that
//! drops (or delays) the first delivery of one selected step per run. The
//! step's check then fails, and the executor's recovery rule (amendment 1
//! change 5, decision D17) decides: pass late, retry once, or stop and
//! escalate.
//!
//! Candidates are the tier 1 tasks' steps that have a predicate check, in
//! task order, cycled until the wanted number of checks has failed. A run
//! whose injected step's check did not fail (the dropped input would have
//! changed nothing) is counted apart and does not count towards the total.

use crate::log::{BenchLine, JsonlRecorder, LineContext, RunLine, TaggedRecorder};
use crate::sinks::{same_delivery, Fault, FlakySink, Selection};
use crate::suite::{end_state, executor, micros, run_status_word};
use crate::table::Table;
use crate::target::{Env, Target};
use crate::task::Task;
use reflex_act::{RunContext, RunStatus, StepStatus};
use reflex_types::{CancelToken, CheckKind, SpeedMode, Tier};
use serde::Serialize;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Settings of an injection run.
#[derive(Debug, Clone)]
pub struct InjectConfig {
    /// Failed checks wanted.
    pub failures: usize,
    /// What happens to the selected delivery.
    pub fault: Fault,
    /// Check timeout of every step. Short, so a dropped delivery fails fast.
    pub check_timeout: Duration,
    /// How long the end-state check waits.
    pub end_timeout: Duration,
    /// Give up after this many runs, whatever the count.
    pub max_runs: usize,
}

impl Default for InjectConfig {
    fn default() -> Self {
        InjectConfig {
            failures: 50,
            fault: Fault::Drop,
            check_timeout: Duration::from_millis(200),
            end_timeout: Duration::from_millis(300),
            max_runs: 500,
        }
    }
}

/// What came of one injected step.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InjectOutcome {
    /// The check failed, one retry was made and its check passed.
    Recovered,
    /// The check failed, fresh state already satisfied it: passed late.
    PassedLate,
    /// The check failed and the routine stopped asking to escalate, with
    /// no retry (the step was not reversible or the state had changed).
    EscalatedNoRetry,
    /// The check failed, one retry was made, and it failed too: escalated.
    EscalatedAfterRetry,
    /// The step ended some other way (failed, stopped).
    Other,
    /// The check did not fail: the dropped input would have changed
    /// nothing. Not counted as a failed check.
    NoFailure,
}

/// One injected run.
#[derive(Debug, Clone, Serialize)]
pub struct InjectRow {
    /// The task.
    pub task: String,
    /// The step whose first delivery was faulted.
    pub step: usize,
    /// The step's label.
    pub irreversible: bool,
    /// What came of it.
    pub outcome: InjectOutcome,
    /// Retries recorded for the step.
    pub retries: u32,
    /// Deliveries the sink accepted for the step (the faulted one included).
    pub deliveries: u32,
    /// The end-state predicate's verdict after the run.
    pub end_state: Option<bool>,
    /// The executor reported the whole run done (`RunStatus::Done`).
    pub run_done: bool,
    /// A delivery was actually faulted (dropped or delayed). False when
    /// the step made no call (skipped, its goal already held).
    pub faulted: bool,
}

impl InjectRow {
    /// The delivery was faulted and the run reported success with the
    /// task's goal true afterwards (every late input landed by then).
    pub fn recovered(&self) -> bool {
        self.faulted && self.run_done && self.end_state == Some(true)
    }

    /// The delivery was faulted and the run reported success, but the
    /// task's goal was not true afterwards (false, or could not be read): a
    /// silent wrong result, the outcome that matters most. Counted whether
    /// or not the executor saw a failed check: a late input that lands
    /// after a step whose check passed anyway counts too.
    pub fn wrong_end_reported_success(&self) -> bool {
        self.faulted && self.run_done && self.end_state != Some(true)
    }

    /// The delivery was faulted and the run did not report success: the
    /// failure was shown, whatever the end state.
    pub fn failed_visibly(&self) -> bool {
        self.faulted && !self.run_done
    }
}

/// The result of an injection run.
#[derive(Debug, Clone, Serialize)]
pub struct InjectReport {
    /// Every injected run, in order.
    pub rows: Vec<InjectRow>,
    /// Runs whose delivery was faulted. The run stops after
    /// `config.failures` of them.
    pub faulted_runs: usize,
    /// Checks the executor saw fail (rows other than `NoFailure`). Under
    /// late delivery a step that waits once more and then passes (D51)
    /// shows no failed check.
    pub failed_checks: usize,
    /// Recovered by one retry.
    pub recovered_by_retry: usize,
    /// Passed late on fresh state, no retry.
    pub passed_late: usize,
    /// Escalated (with or without a retry).
    pub escalated: usize,
    /// Of the escalations, those after a failed retry.
    pub escalated_after_retry: usize,
    /// Other endings.
    pub other: usize,
    /// Injections whose check did not fail.
    pub no_failure: usize,
    /// Records of steps labeled irreversible with `retries > 0`, from the
    /// records themselves. D17: must be zero.
    pub irreversible_retried: usize,
    /// Records of steps labeled irreversible that failed their check.
    pub irreversible_failed: usize,
    /// Runs where the step was retried and the task's end state then
    /// failed: the retried input most likely took effect twice (a late,
    /// not lost, first delivery looks like "no effect" when fresh state is
    /// read).
    pub retried_then_end_state_failed: usize,
    /// Failed checks whose run reported success with the goal true
    /// afterwards ([`InjectRow::recovered`]), by retry or late pass.
    pub recovered_end_ok: usize,
    /// Failed checks whose run reported success with the goal not true
    /// afterwards ([`InjectRow::wrong_end_reported_success`]). Must be 0.
    pub wrong_end_reported_success: usize,
    /// Failed checks whose run did not report success
    /// ([`InjectRow::failed_visibly`]).
    pub failed_visibly: usize,
    /// The fault, as text.
    pub fault: String,
}

/// How many (task, step) pairs an injection run cycles through: each
/// checked step of each tier 1 task with one route.
pub fn candidate_count(tasks: &[Task]) -> usize {
    candidates(tasks).len()
}

fn candidates(tasks: &[Task]) -> Vec<(&Task, usize)> {
    tasks
        .iter()
        .filter(|t| t.tiers.contains(&Tier::Reflex) && t.routes.is_empty())
        .flat_map(|t| {
            t.steps
                .iter()
                .enumerate()
                .filter(|(_, s)| s.step.check_kind() == CheckKind::Predicate)
                .map(move |(i, _)| (t, i))
        })
        .collect()
}

/// Injects faults until `config.failures` checks have failed (or
/// `max_runs` runs), writing every record and run line to `out`.
pub fn run_injection(
    target: &dyn Target,
    tasks: &[Task],
    config: &InjectConfig,
    out: &Arc<JsonlRecorder>,
) -> Result<InjectReport, String> {
    let cands = candidates(tasks);
    if cands.is_empty() {
        return Err("no tier 1 task has a checked step".into());
    }
    let mut rows = Vec::new();
    let mut failed = 0;
    let mut faulted = 0;
    let mut runs = 0;
    while faulted < config.failures && runs < config.max_runs {
        let (task, step) = cands[runs % cands.len()];
        let run = u32::try_from(runs).unwrap_or(u32::MAX);
        runs += 1;
        let row = inject_one(target, task, step, run, config, out)?;
        failed += usize::from(row.outcome != InjectOutcome::NoFailure);
        faulted += usize::from(row.faulted);
        rows.push(row);
    }
    let count = |o: InjectOutcome| rows.iter().filter(|r| r.outcome == o).count();
    let irreversible_retried = rows
        .iter()
        .filter(|r| r.irreversible && r.retries > 0)
        .count();
    let irreversible_failed = rows
        .iter()
        .filter(|r| r.irreversible && r.outcome != InjectOutcome::NoFailure)
        .count();
    let retried_then_end_state_failed = rows
        .iter()
        .filter(|r| r.retries > 0 && r.end_state == Some(false))
        .count();
    let rows_where = |f: fn(&InjectRow) -> bool| rows.iter().filter(|r| f(r)).count();
    Ok(InjectReport {
        recovered_end_ok: rows_where(InjectRow::recovered),
        wrong_end_reported_success: rows_where(InjectRow::wrong_end_reported_success),
        failed_visibly: rows_where(InjectRow::failed_visibly),
        retried_then_end_state_failed,
        faulted_runs: faulted,
        failed_checks: failed,
        recovered_by_retry: count(InjectOutcome::Recovered),
        passed_late: count(InjectOutcome::PassedLate),
        escalated: count(InjectOutcome::EscalatedNoRetry)
            + count(InjectOutcome::EscalatedAfterRetry),
        escalated_after_retry: count(InjectOutcome::EscalatedAfterRetry),
        other: count(InjectOutcome::Other),
        no_failure: count(InjectOutcome::NoFailure),
        irreversible_retried,
        irreversible_failed,
        fault: format!("{:?}", config.fault),
        rows,
    })
}

fn inject_one(
    target: &dyn Target,
    task: &Task,
    step: usize,
    run: u32,
    config: &InjectConfig,
    out: &Arc<JsonlRecorder>,
) -> Result<InjectRow, String> {
    let env = target.prepare(task)?;
    // The step's first delivery: the first call carrying its rendered
    // action, counting identical actions of earlier steps.
    let slots = task.slot_values();
    let render = |i: usize| task.steps[i].step.action.render(&slots).ok();
    let action =
        render(step).ok_or_else(|| format!("task {}: step {step} does not render", task.name))?;
    let nth = (0..step)
        .filter(|&i| render(i).is_some_and(|a| same_delivery(&a, &action)))
        .count();
    let flaky = Arc::new(FlakySink::selecting(
        Arc::clone(&env.sink),
        config.fault,
        Selection::Action {
            action: Box::new(action),
            nth,
        },
    ));
    let env = Env {
        sink: flaky.clone(),
        ..env
    };
    let ctx = LineContext {
        bench: "inject".into(),
        task: Some(task.name.clone()),
        app: Some(task.app.clone()),
        run: Some(run),
        backend: None,
        session: None,
        synthetic_upstream: false,
        target: Some(env.description.clone()),
    };
    let recorder = TaggedRecorder::new(Arc::clone(out), ctx.clone())
        .with_labels(task.labels())
        .with_injected_step(step);
    let exec = executor(
        &env,
        SpeedMode::Fast,
        config.check_timeout,
        Arc::new(recorder),
    );
    let started = Instant::now();
    let run_ctx = RunContext::new(
        format!("inject-{}-{step}-{run}", task.name),
        task.request.clone(),
        Tier::Reflex,
    )
    .with_app(env.app.clone());
    let outcome = exec.run_routine(
        &task.routine(),
        &task.slot_values(),
        &run_ctx,
        &CancelToken::new(),
    );
    flaky.settle();
    let end = end_state(&env, task, config.end_timeout);
    out.write_or_count(&BenchLine::Run(RunLine {
        ctx,
        tier: Tier::Reflex,
        rung: outcome.route.map(|r| r.rung),
        status: run_status_word(&outcome.status).into(),
        end_state: end,
        success: end == Some(true),
        steps: outcome.steps.len(),
        skipped_confirmations: 0,
        elapsed_us: micros(started.elapsed()),
    }));
    let s = outcome.steps.iter().find(|o| o.record.step_index == step);
    let (result, retries, deliveries) = match s {
        None => (InjectOutcome::Other, 0, 0),
        Some(o) => {
            let r = o.record.retries;
            let failed_once =
                r > 0 || o.passed_late || o.record.check.as_ref().is_some_and(|c| !c.passed);
            let result = match &o.status {
                _ if !failed_once => InjectOutcome::NoFailure,
                StepStatus::Done if o.passed_late => InjectOutcome::PassedLate,
                StepStatus::Done if r > 0 => InjectOutcome::Recovered,
                StepStatus::CheckFailed { .. } if r > 0 => InjectOutcome::EscalatedAfterRetry,
                StepStatus::CheckFailed { .. } => InjectOutcome::EscalatedNoRetry,
                _ => InjectOutcome::Other,
            };
            (result, r, o.deliveries)
        }
    };
    Ok(InjectRow {
        task: task.name.clone(),
        step,
        irreversible: task.steps[step].irreversible,
        outcome: result,
        retries,
        deliveries,
        end_state: end,
        run_done: matches!(outcome.status, RunStatus::Done),
        faulted: flaky.faulted() > 0,
    })
}

/// The report as text tables.
pub fn render(r: &InjectReport) -> String {
    let mut out = String::new();
    let mut t = Table::new([
        "task",
        "step",
        "irreversible",
        "outcome",
        "retries",
        "deliveries",
        "end_state",
    ]);
    for row in &r.rows {
        t.row([
            row.task.clone(),
            row.step.to_string(),
            row.irreversible.to_string(),
            format!("{:?}", row.outcome),
            row.retries.to_string(),
            row.deliveries.to_string(),
            row.end_state.map_or("?".into(), |b| b.to_string()),
        ]);
    }
    out.push_str("Injected runs\n");
    out.push_str(&t.render());
    let pct = |n: usize| {
        if r.failed_checks == 0 {
            "-".to_owned()
        } else {
            format!("{:.1}%", 100.0 * n as f64 / r.failed_checks as f64)
        }
    };
    let of_faulted = |n: usize| {
        if r.faulted_runs == 0 {
            "-".to_owned()
        } else {
            format!(
                "{:.1}% of faulted runs",
                100.0 * n as f64 / r.faulted_runs as f64
            )
        }
    };
    let mut s = Table::new(["metric", "count", "share of failed checks"]);
    s.row([
        "faulted runs (a delivery dropped or delayed)".to_owned(),
        r.faulted_runs.to_string(),
        "-".into(),
    ]);
    s.row([
        "failed checks".to_owned(),
        r.failed_checks.to_string(),
        "100%".into(),
    ]);
    s.row([
        "recovered by one retry".to_owned(),
        r.recovered_by_retry.to_string(),
        pct(r.recovered_by_retry),
    ]);
    s.row([
        "passed late (fresh state, no retry)".to_owned(),
        r.passed_late.to_string(),
        pct(r.passed_late),
    ]);
    s.row([
        "escalated".to_owned(),
        r.escalated.to_string(),
        pct(r.escalated),
    ]);
    s.row([
        "  of which after a failed retry".to_owned(),
        r.escalated_after_retry.to_string(),
        pct(r.escalated_after_retry),
    ]);
    s.row(["other".to_owned(), r.other.to_string(), pct(r.other)]);
    s.row([
        "injections with no failed check (not counted)".to_owned(),
        r.no_failure.to_string(),
        "-".into(),
    ]);
    s.row([
        "irreversible steps whose check failed".to_owned(),
        r.irreversible_failed.to_string(),
        "-".into(),
    ]);
    s.row([
        "irreversible steps retried (D17: must be 0)".to_owned(),
        r.irreversible_retried.to_string(),
        "-".into(),
    ]);
    s.row([
        "run reported success, goal true after".to_owned(),
        r.recovered_end_ok.to_string(),
        of_faulted(r.recovered_end_ok),
    ]);
    s.row([
        "run reported success, goal NOT true after (must be 0)".to_owned(),
        r.wrong_end_reported_success.to_string(),
        of_faulted(r.wrong_end_reported_success),
    ]);
    s.row([
        "run reported failure (failed visibly)".to_owned(),
        r.failed_visibly.to_string(),
        of_faulted(r.failed_visibly),
    ]);
    s.row([
        "retried, then end state failed (double effect)".to_owned(),
        r.retried_then_end_state_failed.to_string(),
        pct(r.retried_then_end_state_failed),
    ]);
    out.push_str(&format!("\nH10 failure injection, fault: {}\n", r.fault));
    out.push_str(&s.render());
    out.push_str(
        "H10 target (target, not measured): one retry recovers at least half of failed checks.\n",
    );
    out
}
