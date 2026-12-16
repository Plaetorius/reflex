//! `replay`: the per-action timeline of one task from a log, for debugging.
//!
//! Actions are printed as the log holds them, except that any text an
//! action writes is shown in its redacted form.

use crate::log::LoadedLog;
use crate::stats::ms;
use crate::summarize::{rung_name, tier_name};
use crate::table::Table;

/// The timeline of `task` (all runs, or one run) as a table, or `None`
/// when the log has no action of that task.
pub fn replay(log: &LoadedLog, task: &str, run: Option<u32>) -> Option<String> {
    let actions: Vec<_> = log
        .actions()
        .filter(|a| a.ctx.task.as_deref() == Some(task))
        .filter(|a| run.is_none() || a.ctx.run == run)
        .collect();
    let first = actions.first()?.record.ts_unix_ms;
    let mut t = Table::new([
        "+ms", "bench", "run", "path", "step", "action", "irrev", "gate", "confirm", "check",
        "retries", "dispatch", "app_resp", "feedback", "ok",
    ]);
    for a in &actions {
        let r = &a.record;
        let backend = a
            .ctx
            .backend
            .map(|b| format!("{b:?}").to_lowercase())
            .unwrap_or_else(|| "-".into());
        let action = serde_json::to_string(&r.action.redacted()).unwrap_or_default();
        let opt = |v: Option<u64>| v.map(ms).unwrap_or_else(|| "-".into());
        t.row([
            r.ts_unix_ms.saturating_sub(first).to_string(),
            a.ctx.bench.clone(),
            a.ctx.run.map_or("-".into(), |r| r.to_string()),
            format!("{}/{backend}/{}", tier_name(r.tier), rung_name(r.rung)),
            r.step_index.to_string(),
            action,
            a.irreversible.map_or("-".into(), |b| b.to_string()),
            r.gate
                .as_ref()
                .map_or("-".into(), |g| format!("{:?}", g.verdict).to_lowercase()),
            r.confirmation.as_ref().map_or("-".into(), |c| {
                if c.approved { "yes" } else { "no" }.to_owned()
            }),
            r.check.as_ref().map_or("-".into(), |c| {
                format!(
                    "{}:{}",
                    format!("{:?}", c.kind).to_lowercase(),
                    if c.passed { "pass" } else { "fail" }
                )
            }),
            r.retries.to_string(),
            opt(r.clocks.dispatch_us),
            opt(r.clocks.app_response_us),
            opt(r.clocks.feedback_us),
            if r.ok { "ok".into() } else { "FAIL".into() },
        ]);
    }
    let mut out = format!("Timeline of task {task} ({} action(s))\n", actions.len());
    out.push_str(&t.render());
    for a in actions.iter().filter(|a| a.record.error.is_some()) {
        out.push_str(&format!(
            "run {} step {}: error: {}\n",
            a.ctx.run.map_or("-".into(), |r| r.to_string()),
            a.record.step_index,
            a.record.error.as_deref().unwrap_or_default()
        ));
    }
    for r in log
        .runs()
        .filter(|r| r.ctx.task.as_deref() == Some(task))
        .filter(|r| run.is_none() || r.ctx.run == run)
    {
        out.push_str(&format!(
            "run {} [{}{}]: status {}, end state {}, {} step(s), {} ms\n",
            r.ctx.run.map_or("-".into(), |r| r.to_string()),
            tier_name(r.tier),
            r.ctx
                .backend
                .map(|b| format!("/{b:?}").to_lowercase())
                .unwrap_or_default(),
            r.status,
            r.end_state.map_or("unknown".into(), |b| {
                if b { "passed" } else { "failed" }.to_owned()
            }),
            r.steps,
            ms(r.elapsed_us)
        ));
    }
    Some(out)
}
