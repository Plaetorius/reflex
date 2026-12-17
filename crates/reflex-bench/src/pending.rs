//! Benchmarks that are specified but not built: they need real apps, the
//! user's own recordings, a labeled week of real use, model weights or
//! Freefall. Each has a subcommand that exits with [`EXIT_NOT_BUILT`] and
//! says what it needs. None of them produces a number, and none may until
//! it is built and run on what it needs.

use crate::results::Pending;

/// Exit status of a subcommand that is specified but not built.
pub const EXIT_NOT_BUILT: u8 = 3;

/// The pending benchmarks, in the order of the plan's milestones.
pub fn all() -> Vec<Pending> {
    let p = |id: &str, measures: &str, informs: &[&str], needs: &str, builds_on: &str| Pending {
        id: id.into(),
        measures: measures.into(),
        informs: informs.iter().map(|s| (*s).to_owned()).collect(),
        needs: needs.into(),
        builds_on: builds_on.into(),
    };
    vec![
        p(
            "voice",
            "the 100-command speech benchmark (v2 6.3): word error rate, exact match on trigger \
             phrases, errors on app and people names, key up to final transcript, memory, CPU",
            &["M2", "6.3"],
            "the human's own recorded commands, given by him on purpose. This command never \
             opens the microphone and never reads kept recordings on its own",
            "`reflex-voice` example `replay` (re-transcribes a kept directory and scores it \
             against labels)",
        ),
        p(
            "real-use",
            "H1 (share of requests resolved at tier 1 or 2), H2 on real requests, \
             exact-match rate, false confirmations on real use",
            &["H1", "H2", "H11", "M3"],
            "one week of the human's logged requests, labeled",
            "`reflex-log` report (H1 verdict from labels, per-tier time-to-done)",
        ),
        p(
            "real-apps",
            "the task suite on real apps: time-to-done, time to first action, confirmations, \
             accessibility coverage of steps",
            &["H3", "H4", "H8", "H10"],
            "a real-app `Target` and the human's go-ahead before any real input outside \
             fixture-app (v2 section 19)",
            "`target::Target` (the suite runs unchanged behind it) and `reflex-trials` \
             (supervised real-app trials)",
        ),
        p(
            "tier2",
            "the local decision model's accuracy and p50 latency against the hosted baseline",
            &["H6", "M4"],
            "the human's approval to download model weights (D48)",
            "`reflex-decide-bench --model` (runs a local GGUF model on the routing questions)",
        ),
        p(
            "tier3",
            "tier 3 time to first action and cost with a real provider, text and realtime",
            &["H9", "M5"],
            "a chosen provider, keys, and a go-ahead before streaming screen frames",
            "`suite::ScriptedTier3` (the suite's tier 3 rows today use a scripted provider)",
        ),
        p(
            "freefall",
            "Reflex against Freefall on at least 40 tasks (15 trivial, 15 repeated compound, \
             10 novel), 5 runs each: success, time-to-done, time to first action, model calls, \
             cost, confirmations (v2 section 20)",
            &["H12", "M9"],
            "Freefall cloned and built at two recorded commits, real apps, keys, and the \
             human's go-ahead to send real input",
            "`reflex-bench compare plan|run|report` (20 real-app tasks in \
             `compare/tasks.yaml`, ready, not run; needs a read-only check command) and \
             `results::compare`",
        ),
    ]
}

/// The pending benchmark with this id.
pub fn find(id: &str) -> Option<Pending> {
    all().into_iter().find(|p| p.id == id)
}

/// What a pending subcommand prints.
pub fn explain(p: &Pending) -> String {
    format!(
        "reflex-bench {}: specified, not built.\n  measures:  {}\n  informs:   {}\n  needs:     {}\n  builds on: {}\nNo number is produced until it is built and run on what it needs.\n",
        p.id,
        p.measures,
        p.informs.join(", "),
        p.needs,
        p.builds_on
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_unique_and_found() {
        let all = all();
        for p in &all {
            assert_eq!(find(&p.id).as_ref(), Some(p));
            assert!(explain(p).contains("not built"));
        }
        let mut ids: Vec<&str> = all.iter().map(|p| p.id.as_str()).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), all.len());
    }
}
