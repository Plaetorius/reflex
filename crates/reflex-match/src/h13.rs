//! H13 harness: a simulation of three commit policies on two-clause
//! requests, under a deterministic cost model.
//!
//! This simulates the policy logic with assumed costs. It is not a
//! measurement: no app is launched and nothing is timed. The measured H13
//! comes from `reflex-bench` on the fixture and, later, real apps.
//!
//! Policies:
//!
//! - **prepare-then-commit**: the matcher runs on the partial stream. Its
//!   hidden launches start the target apps in the background as they are
//!   prepared. The request commits at the end-of-utterance signal (or, for
//!   an irreversible step or a request tier 1 cannot resolve, at the final
//!   transcript), with redundant steps dropped.
//! - **act-on-first-match**: each clause runs visibly as soon as a partial
//!   matches it, with no redundancy dropping. A step the final transcript
//!   does not want is undone afterwards (its opposite, at the same cost).
//!   Irreversible steps still wait for the final transcript.
//! - **wait-then-start**: nothing happens until the final transcript; then
//!   the resolved request runs with redundant steps dropped, every app cold.
//!
//! Time-to-done is measured from the end-of-utterance signal to the end of
//! the last step, and is zero when everything finished before it.

use crate::decision::{Action, Prepare};
use crate::matcher::Matcher;
use reflex_types::{
    Route, Routine, RoutineId, SlotValues, StepAction, TranscriptEvent, TranscriptUpdate,
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// The two-clause requests shipped with the crate.
pub const TWO_CLAUSE: &str = include_str!("../data/two_clause.jsonl");

/// One word with the time its audio ended, from the start of the utterance.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimedWord {
    /// The word.
    pub w: String,
    /// When it ended, in milliseconds from the start.
    pub end_ms: u64,
}

/// One two-clause request.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TwoClause {
    /// Unique id.
    pub id: String,
    /// What was said.
    pub text: String,
    /// The words with their end times.
    pub words: Vec<TimedWord>,
    /// When the end-of-utterance signal came, in milliseconds from the start.
    pub eou_ms: u64,
    /// The routines the resolved request should run, in order, redundant
    /// steps dropped.
    pub expected: Vec<String>,
}

/// Parses `two_clause.jsonl`. Lines starting with `//` are skipped.
pub fn parse(jsonl: &str) -> Result<Vec<TwoClause>, serde_json::Error> {
    jsonl
        .lines()
        .filter(|l| !l.trim().is_empty() && !l.trim_start().starts_with("//"))
        .map(serde_json::from_str)
        .collect()
}

/// Assumed costs, in milliseconds. Not measured.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct CostModel {
    /// Launching an app that is not running, until it can take input.
    pub launch_cold_ms: u64,
    /// Bringing forward an app that is already running.
    pub bring_forward_ms: u64,
    /// Opening a deep link in a running app.
    pub link_ms: u64,
    /// One direct API call.
    pub api_ms: u64,
    /// One UI step (key press, element action, scroll, quit).
    pub ui_step_ms: u64,
    /// From the end-of-utterance signal to the final transcript.
    pub final_delay_ms: u64,
}

impl Default for CostModel {
    fn default() -> Self {
        CostModel {
            launch_cold_ms: 1500,
            bring_forward_ms: 150,
            link_ms: 300,
            api_ms: 150,
            ui_step_ms: 200,
            final_delay_ms: 300,
        }
    }
}

/// The simulated machine: when each app is ready, when the input queue is
/// free.
struct Sim<'a> {
    cost: &'a CostModel,
    ready: HashMap<String, u64>,
    busy: u64,
}

impl<'a> Sim<'a> {
    fn new(cost: &'a CostModel) -> Self {
        Sim {
            cost,
            ready: HashMap::new(),
            busy: 0,
        }
    }

    /// A hidden launch started at `t`.
    fn launch_hidden(&mut self, app: &str, t: u64) {
        self.ready
            .entry(app.to_owned())
            .or_insert(t + self.cost.launch_cold_ms);
    }

    /// The app in front and ready, from `t`. Returns when.
    fn ensure(&mut self, app: &str, t: u64) -> u64 {
        match self.ready.get(app) {
            Some(&r) => t.max(r) + self.cost.bring_forward_ms,
            None => {
                let done = t + self.cost.launch_cold_ms;
                self.ready.insert(app.to_owned(), done);
                done
            }
        }
    }

    /// Runs a routine's first route, in time-to-done order, from `t`.
    fn run(&mut self, r: &Routine, t: u64) -> u64 {
        let start = t.max(self.busy);
        let app = r
            .valid_for
            .as_ref()
            .map(|v| v.app.to_string())
            .unwrap_or_default();
        let Some(&first) = r.routes_by_time_to_done().first() else {
            return start;
        };
        let end = match &r.routes[first] {
            Route::Api { .. } => start + self.cost.api_ms,
            Route::Link { then, .. } => {
                self.ensure(&app, start)
                    + self.cost.link_ms
                    + self.cost.ui_step_ms * then.len() as u64
            }
            Route::Ui { steps } => {
                let mut at = start;
                for s in steps {
                    at = match &s.action {
                        StepAction::Launch(a) => self.ensure(a, at),
                        StepAction::Quit(a) => {
                            self.ready.remove(a);
                            at + self.cost.ui_step_ms
                        }
                        _ => at + self.cost.ui_step_ms,
                    };
                }
                at
            }
        };
        self.busy = end;
        end
    }
}

/// One policy's result on one request.
#[derive(Debug, Clone, Serialize)]
pub struct PolicyRun {
    /// Time-to-done in milliseconds, from the end-of-utterance signal.
    pub time_to_done_ms: u64,
    /// Steps run, undos included.
    pub steps_run: usize,
    /// True when the steps that ran and stayed equal the expected ones.
    pub correct: bool,
}

/// The three policies on one request.
#[derive(Debug, Clone, Serialize)]
pub struct RequestRun {
    /// The request id.
    pub id: String,
    /// prepare-then-commit.
    pub prepare_then_commit: PolicyRun,
    /// act-on-first-match.
    pub act_on_first_match: PolicyRun,
    /// wait-then-start.
    pub wait_then_start: PolicyRun,
}

fn events(req: &TwoClause, t0: u64, cost: &CostModel) -> Vec<TranscriptEvent> {
    let mut ev = Vec::new();
    for i in 1..=req.words.len() {
        let text: Vec<&str> = req.words[..i].iter().map(|w| w.w.as_str()).collect();
        ev.push(TranscriptEvent {
            at_unix_ms: t0 + req.words[i - 1].end_ms,
            update: TranscriptUpdate::Partial(text.join(" ")),
        });
    }
    ev.push(TranscriptEvent {
        at_unix_ms: t0 + req.eou_ms,
        update: TranscriptUpdate::EndOfUtterance,
    });
    ev.push(TranscriptEvent {
        at_unix_ms: t0 + req.eou_ms + cost.final_delay_ms,
        update: TranscriptUpdate::final_text(req.text.clone()),
    });
    ev
}

fn ids(v: &[(RoutineId, SlotValues)]) -> Vec<String> {
    v.iter().map(|(r, _)| r.to_string()).collect()
}

/// Runs the three policies on one request. The matcher must be idle (no
/// utterance in progress).
pub fn simulate(matcher: &mut Matcher, req: &TwoClause, cost: &CostModel) -> RequestRun {
    let t0 = 0u64;
    let eou = t0 + req.eou_ms;
    let fin = eou + cost.final_delay_ms;
    let routine = |m: &Matcher, id: &RoutineId| m.tier1().routine(id).cloned();

    // prepare-then-commit, through the real matcher.
    let mut sim = Sim::new(cost);
    let mut fires: Vec<(u64, RoutineId, SlotValues)> = Vec::new();
    for ev in events(req, t0, cost) {
        let at = ev.at_unix_ms;
        let out = matcher.on_event(&ev).unwrap_or_default();
        for d in out {
            match &d.action {
                Action::Prepare(Prepare::LaunchHidden { app, .. }) => {
                    sim.launch_hidden(app.as_str(), at)
                }
                Action::Fire => {
                    if let Some(r) = d.routine {
                        fires.push((at, r, d.slots));
                    }
                }
                _ => {}
            }
        }
    }
    let mut end = eou;
    for (at, id, _) in &fires {
        if let Some(r) = routine(matcher, id) {
            end = end.max(sim.run(&r, *at));
        }
    }
    let ran: Vec<String> = fires.iter().map(|(_, r, _)| r.to_string()).collect();
    let ptc = PolicyRun {
        time_to_done_ms: end - eou,
        steps_run: fires.len(),
        correct: ran == req.expected,
    };

    // act-on-first-match: every clause runs at its first match, no drops.
    let mut sim = Sim::new(cost);
    let mut acted: Vec<(RoutineId, SlotValues)> = Vec::new();
    let mut end = eou;
    let mut steps = 0;
    for i in 1..=req.words.len() {
        let at = t0 + req.words[i - 1].end_ms;
        let text: Vec<&str> = req.words[..i].iter().map(|w| w.w.as_str()).collect();
        for intent in matcher.resolve_intents(&text.join(" ")).unwrap_or_default() {
            let key = (intent.routine.clone(), intent.slots.clone());
            if intent.complete && !intent.irreversible && !acted.contains(&key) {
                if let Some(r) = routine(matcher, &intent.routine) {
                    end = end.max(sim.run(&r, at));
                    steps += 1;
                }
                acted.push(key);
            }
        }
    }
    let wanted: Vec<(RoutineId, SlotValues)> = matcher
        .resolve_intents(&req.text)
        .unwrap_or_default()
        .into_iter()
        .filter(|i| i.complete)
        .map(|i| (i.routine, i.slots))
        .collect();
    for (id, slots) in &acted {
        if !wanted.contains(&(id.clone(), slots.clone())) {
            // Undo at the final transcript: the opposite, or the same cost.
            let undo = matcher
                .tier1()
                .opposite_of(id, slots)
                .ok()
                .flatten()
                .and_then(|(m, _)| routine(matcher, &m.routine))
                .or_else(|| routine(matcher, id));
            if let Some(r) = undo {
                end = end.max(sim.run(&r, fin));
                steps += 1;
            }
        }
    }
    let mut stayed: Vec<(RoutineId, SlotValues)> = acted
        .iter()
        .filter(|a| wanted.contains(a))
        .cloned()
        .collect();
    for w in &wanted {
        if !acted.contains(w) {
            if let Some(r) = routine(matcher, &w.0) {
                end = end.max(sim.run(&r, fin));
                steps += 1;
            }
            stayed.push(w.clone());
        }
    }
    let expected_kept: Vec<String> = req.expected.clone();
    let afm = PolicyRun {
        time_to_done_ms: end - eou,
        steps_run: steps,
        // It ran every clause, so it is correct only when nothing was
        // redundant and nothing needed undoing.
        correct: ids(&stayed) == expected_kept && steps == expected_kept.len(),
    };

    // wait-then-start: the final transcript, resolved, every app cold.
    let mut sim = Sim::new(cost);
    let out = matcher.on_typed(&req.text, fin).unwrap_or_default();
    let mut end = eou;
    let mut ran = Vec::new();
    for d in out.iter().filter(|d| d.fires()) {
        if let Some(r) = d.routine.as_ref().and_then(|id| routine(matcher, id)) {
            end = end.max(sim.run(&r, fin));
            ran.push(r.id.to_string());
        }
    }
    let wts = PolicyRun {
        time_to_done_ms: end - eou,
        steps_run: ran.len(),
        correct: ran == req.expected,
    };

    RequestRun {
        id: req.id.clone(),
        prepare_then_commit: ptc,
        act_on_first_match: afm,
        wait_then_start: wts,
    }
}

/// Median of a list, the lower middle for an even count. Zero when empty.
pub fn median(mut v: Vec<u64>) -> u64 {
    v.sort_unstable();
    if v.is_empty() {
        0
    } else {
        v[(v.len() - 1) / 2]
    }
}

/// The H13 table.
pub fn table(runs: &[RequestRun], cost: &CostModel) -> String {
    let row = |name: &str, f: &dyn Fn(&RequestRun) -> &PolicyRun| {
        let ttd: Vec<u64> = runs.iter().map(|r| f(r).time_to_done_ms).collect();
        let correct = runs.iter().filter(|r| f(r).correct).count();
        let steps: usize = runs.iter().map(|r| f(r).steps_run).sum();
        format!(
            "{name:<22}median time-to-done {:>5} ms   correct plans {correct}/{}   steps run {steps}\n",
            median(ttd),
            runs.len()
        )
    };
    let mut t = format!(
        "H13 policy simulation: assumed costs, not a measurement ({} two-clause requests)\n\
         cost model (ms): launch cold {}, bring forward {}, deep link {}, api call {}, ui step {}, \
         final transcript after end of utterance {}\n",
        runs.len(),
        cost.launch_cold_ms,
        cost.bring_forward_ms,
        cost.link_ms,
        cost.api_ms,
        cost.ui_step_ms,
        cost.final_delay_ms
    );
    t.push_str(&row("prepare-then-commit", &|r| &r.prepare_then_commit));
    t.push_str(&row("act-on-first-match", &|r| &r.act_on_first_match));
    t.push_str(&row("wait-then-start", &|r| &r.wait_then_start));
    t
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_parses() {
        let reqs = parse(TWO_CLAUSE).unwrap();
        assert_eq!(reqs.len(), 30);
        for r in &reqs {
            assert_eq!(r.words.len(), r.text.split_whitespace().count(), "{}", r.id);
            assert!(r.words.windows(2).all(|w| w[0].end_ms < w[1].end_ms));
            assert!(r.eou_ms > r.words.last().unwrap().end_ms);
        }
    }

    #[test]
    fn medians() {
        assert_eq!(median(vec![]), 0);
        assert_eq!(median(vec![3, 1, 2]), 2);
        assert_eq!(median(vec![4, 1, 3, 2]), 2);
    }
}
