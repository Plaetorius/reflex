//! Where the time of one request went, for `reflex run`'s timing line:
//! milliseconds from the start of the request to each point it reached.
//! No text, only times.

use std::sync::{Arc, OnceLock};
use std::time::Instant;

/// The points one request reached, stamped as it runs. The tree and the
/// planner's first event are stamped on the planner's thread.
#[derive(Debug, Default, Clone)]
pub(crate) struct Stamps {
    /// The matcher decided the final or typed request.
    pub matched: Option<Instant>,
    /// The routine pick answered.
    pub pick: Option<Instant>,
    /// The planner's first tree read ended.
    pub tree: Arc<OnceLock<Instant>>,
    /// The planner's first event (step, reply) arrived.
    pub first_byte: Arc<OnceLock<Instant>>,
}

/// Milliseconds from the start of a request to each point it reached;
/// `None` for a point it did not reach.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RequestTiming {
    /// The matcher decided.
    pub matched_ms: Option<u64>,
    /// The routine pick answered.
    pub pick_ms: Option<u64>,
    /// The planner's first tree read ended.
    pub tree_ms: Option<u64>,
    /// The planner's first event arrived.
    pub first_byte_ms: Option<u64>,
    /// The first action was delivered.
    pub first_action_ms: Option<u64>,
    /// The goal held (time to done).
    pub goal_ms: Option<u64>,
}

impl RequestTiming {
    /// The stamps of a request that began at `started` (`started_unix_ms`
    /// in Unix milliseconds), with the first action and the time the goal
    /// held from its merged record (Unix milliseconds).
    pub(crate) fn of(
        stamps: &Stamps,
        started: Instant,
        started_unix_ms: u64,
        first_action_unix_ms: Option<u64>,
        done_unix_ms: Option<u64>,
    ) -> Self {
        let since = |t: Option<Instant>| {
            t.map(|t| {
                u64::try_from(t.saturating_duration_since(started).as_millis()).unwrap_or(u64::MAX)
            })
        };
        let unix = |t: Option<u64>| t.map(|t| t.saturating_sub(started_unix_ms));
        RequestTiming {
            matched_ms: since(stamps.matched),
            pick_ms: since(stamps.pick),
            tree_ms: since(stamps.tree.get().copied()),
            first_byte_ms: since(stamps.first_byte.get().copied()),
            first_action_ms: unix(first_action_unix_ms),
            goal_ms: unix(done_unix_ms),
        }
    }

    /// One line: `timing ms: match 3 pick 905 tree 410 first_byte 2100
    /// first_action 2350 goal 2900`, `-` for a point not reached.
    pub fn line(&self) -> String {
        let v = |x: Option<u64>| x.map_or_else(|| "-".to_owned(), |x| x.to_string());
        format!(
            "timing ms: match {} pick {} tree {} first_byte {} first_action {} goal {}",
            v(self.matched_ms),
            v(self.pick_ms),
            v(self.tree_ms),
            v(self.first_byte_ms),
            v(self.first_action_ms),
            v(self.goal_ms),
        )
    }
}

/// The plan's counts and phase times, numbers only: `plan ms: turns 2
/// truncated_turns 0 trees_reused 1 app_switches 0 connect 5 rtt 210
/// turn 1 first_output 640 first_line 700 total 900 ... tree_reads
/// 310,280`; `-` for a time not measured.
pub fn plan_line(s: &reflex_plan::PlanStats) -> String {
    let v = |x: Option<u64>| x.map_or_else(|| "-".to_owned(), |x| x.to_string());
    let t = &s.timings;
    let mut line = format!(
        "plan ms: turns {} truncated_turns {} trees_reused {} app_switches {} connect {} rtt {}",
        s.turns,
        s.truncated_turns,
        s.trees_reused,
        s.app_switches,
        v(t.connect_ms),
        v(t.round_trip_ms),
    );
    for (i, turn) in t.turns.iter().enumerate() {
        line.push_str(&format!(
            " turn {} first_output {} first_line {} total {}{}",
            i + 1,
            v(turn.first_output_ms),
            v(turn.first_line_ms),
            turn.total_ms,
            if turn.output_limit { " limit" } else { "" },
        ));
    }
    let reads: Vec<String> = t.tree_reads_ms.iter().map(u64::to_string).collect();
    line.push_str(&format!(
        " tree_reads {}",
        if reads.is_empty() {
            "-".to_owned()
        } else {
            reads.join(",")
        }
    ));
    line
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn the_line_names_each_point_and_marks_the_ones_not_reached() {
        let start = Instant::now();
        let stamps = Stamps {
            matched: Some(start + Duration::from_millis(3)),
            pick: Some(start + Duration::from_millis(900)),
            ..Stamps::default()
        };
        let _ = stamps.tree.set(start + Duration::from_millis(400));
        let t = RequestTiming::of(&stamps, start, 10_000, Some(12_350), None);
        assert_eq!(
            t.line(),
            "timing ms: match 3 pick 900 tree 400 first_byte - first_action 2350 goal -"
        );
    }

    #[test]
    fn the_plan_line_holds_counts_and_times_only() {
        let mut s = reflex_plan::PlanStats {
            turns: 2,
            truncated_turns: 1,
            trees_reused: 1,
            app_switches: 0,
            ..Default::default()
        };
        s.timings.round_trip_ms = Some(210);
        s.timings.turns.push(reflex_plan::TurnTimes {
            first_output_ms: Some(640),
            first_line_ms: None,
            total_ms: 900,
            output_limit: true,
        });
        s.timings.tree_reads_ms = vec![310, 280];
        assert_eq!(
            plan_line(&s),
            "plan ms: turns 2 truncated_turns 1 trees_reused 1 app_switches 0 connect - rtt 210 \
             turn 1 first_output 640 first_line - total 900 limit tree_reads 310,280"
        );
    }
}
