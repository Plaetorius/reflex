//! The same starting ground for every task run, whichever agent runs it.
//!
//! Before each task run the runner applies a fixed baseline, then the
//! task's own setup:
//! 1. close the TextEdit documents of the bench (a file inside the bench
//!    folder, or an untitled document that was not open when the run
//!    began), never saving; every other document is left open and
//!    reported;
//! 2. quit Safari (only the bench uses it) and System Settings;
//! 3. close the Finder windows;
//! 4. empty the bench folder, except `Bench vault`;
//! 5. bring Finder to the front;
//!
//! then waits, at most [`BASELINE_WAIT`], until a fingerprint shows it
//! held. Notes, Calendar and Obsidian are never quit (the human may be
//! using them). `compare tidy`, and the end of `compare run` and
//! `check-tasks`, apply the same steps and also hide Notes and Calendar.
//!
//! After baseline and setup the runner records a [`Fingerprint`]: the app
//! in front, the window count of each bench app, and the bench folder's
//! entries (with the run's marker written `{mark}`), so `compare audit`
//! can show that two agents started a task from the same state.

use super::run::Host;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::time::Duration;

/// The folder inside the bench folder the baseline keeps.
pub const KEEP: &str = "Bench vault";

/// How long the baseline may take to hold.
pub const BASELINE_WAIT: Duration = Duration::from_secs(10);

/// The apps whose windows a fingerprint counts.
pub const BENCH_APPS: [&str; 7] = [
    "com.apple.Notes",
    "md.obsidian",
    "com.apple.iCal",
    "com.apple.finder",
    "com.apple.TextEdit",
    "com.apple.systempreferences",
    "com.apple.Safari",
];

/// The neutral app put in front.
pub const FRONT: &str = "com.apple.finder";

/// One fixed baseline step. Never read from a task file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BaseStep {
    /// Close the bench's TextEdit documents without saving; report the
    /// others.
    CloseBenchDocuments,
    /// Quit Safari.
    QuitSafari,
    /// Quit System Settings.
    QuitSettings,
    /// Close every Finder window.
    CloseFinderWindows,
    /// Remove everything in the bench folder but [`KEEP`].
    ClearBenchFolder,
    /// Bring Finder to the front (without opening a window).
    FrontFinder,
    /// Hide Notes and Calendar (tidy only; never quit).
    HideNotesAndCalendar,
}

/// The baseline before every task run, in order.
pub const BASELINE: [BaseStep; 6] = [
    BaseStep::CloseBenchDocuments,
    BaseStep::QuitSafari,
    BaseStep::QuitSettings,
    BaseStep::CloseFinderWindows,
    BaseStep::ClearBenchFolder,
    BaseStep::FrontFinder,
];

/// `compare tidy`: the baseline, then Notes and Calendar hidden.
pub const TIDY: [BaseStep; 7] = [
    BaseStep::CloseBenchDocuments,
    BaseStep::QuitSafari,
    BaseStep::QuitSettings,
    BaseStep::CloseFinderWindows,
    BaseStep::ClearBenchFolder,
    BaseStep::FrontFinder,
    BaseStep::HideNotesAndCalendar,
];

impl BaseStep {
    /// For logs.
    pub fn describe(self) -> &'static str {
        match self {
            BaseStep::CloseBenchDocuments => "close the bench's TextEdit documents, not saving",
            BaseStep::QuitSafari => "quit Safari",
            BaseStep::QuitSettings => "quit System Settings",
            BaseStep::CloseFinderWindows => "close the Finder windows",
            BaseStep::ClearBenchFolder => "empty the bench folder but Bench vault",
            BaseStep::FrontFinder => "bring Finder to the front",
            BaseStep::HideNotesAndCalendar => "hide Notes and Calendar",
        }
    }
}

/// The state a task run started from, after baseline and setup.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fingerprint {
    /// The app in front (bundle id), when read.
    #[serde(default)]
    pub front: Option<String>,
    /// Windows of each running bench app.
    #[serde(default)]
    pub windows: BTreeMap<String, usize>,
    /// The bench folder's entries, sorted, the marker written `{mark}`.
    #[serde(default)]
    pub bench: Vec<String>,
    /// The exit status of `--external-reset-cmd`, when one ran (external
    /// agent only, so it is left out when two agents' starts are compared).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_reset: Option<i32>,
}

impl Fingerprint {
    /// The marker of the run written `{mark}`, so two agents' runs of a
    /// task compare equal.
    pub fn unmarked(mut self, mark: &str) -> Fingerprint {
        if !mark.is_empty() {
            for e in &mut self.bench {
                *e = e.replace(mark, "{mark}");
            }
        }
        self.bench.sort();
        self
    }

    /// The baseline held: Finder in front with no window, Safari and
    /// System Settings without a window, nothing but [`KEEP`] in the
    /// bench folder.
    pub fn baseline_holds(&self) -> Option<String> {
        let wins = |b: &str| self.windows.get(b).copied().unwrap_or(0);
        if self.front.as_deref() != Some(FRONT) {
            return Some(format!(
                "{} is in front, not Finder",
                self.front.as_deref().unwrap_or("no app")
            ));
        }
        for b in [FRONT, "com.apple.Safari", "com.apple.systempreferences"] {
            if wins(b) > 0 {
                return Some(format!("{b} still has {} window(s)", wins(b)));
            }
        }
        if let Some(e) = self.bench.iter().find(|e| *e != KEEP) {
            return Some(format!("the bench folder still holds {e:?}"));
        }
        None
    }

    /// The same ground as another start: app in front, windows, bench
    /// folder (the external reset's status is the external agent's own).
    pub fn same_ground(&self, other: &Fingerprint) -> bool {
        self.front == other.front && self.windows == other.windows && self.bench == other.bench
    }

    /// One line, for reports.
    pub fn describe(&self) -> String {
        let w: Vec<String> = self
            .windows
            .iter()
            .filter(|(_, n)| **n > 0)
            .map(|(b, n)| format!("{}={n}", b.rsplit('.').next().unwrap_or(b)))
            .collect();
        format!(
            "front {}; windows {}; bench [{}]",
            self.front.as_deref().unwrap_or("?"),
            if w.is_empty() {
                "none".into()
            } else {
                w.join(" ")
            },
            self.bench.join(", ")
        )
    }
}

/// Applies `steps`, then (for the baseline) waits until the fingerprint
/// says it held. Returns what the human should know (documents left
/// open). `Err` names what did not hold.
pub fn apply(
    host: &mut dyn Host,
    steps: &[BaseStep],
    poll: Duration,
) -> Result<Vec<String>, String> {
    let mut notes = Vec::new();
    for s in steps {
        let n = host
            .base_step(*s)
            .map_err(|e| format!("baseline: {}: {e}", s.describe()))?;
        notes.extend(n);
    }
    let t0 = host.now();
    loop {
        let why = match host.fingerprint() {
            Ok(fp) => match fp.baseline_holds() {
                None => return Ok(notes),
                Some(why) => why,
            },
            Err(e) => e,
        };
        if host.now().saturating_sub(t0) >= BASELINE_WAIT {
            return Err(format!(
                "baseline did not hold within {} s: {why}",
                BASELINE_WAIT.as_secs()
            ));
        }
        host.sleep(poll.max(Duration::from_millis(100)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_baseline_holds_only_on_neutral_ground() {
        let mut fp = Fingerprint {
            front: Some(FRONT.into()),
            windows: BTreeMap::from([("com.apple.Notes".into(), 2)]),
            bench: vec![KEEP.into()],
            external_reset: None,
        };
        assert_eq!(fp.baseline_holds(), None, "Notes may keep its windows");
        fp.windows.insert("com.apple.Safari".into(), 1);
        assert!(fp.baseline_holds().unwrap().contains("Safari"));
        fp.windows.clear();
        fp.bench.push("Bench x R1-0001.txt".into());
        assert!(fp.baseline_holds().unwrap().contains("Bench x"));
        fp.bench.truncate(1);
        fp.front = Some("com.apple.TextEdit".into());
        assert!(fp.baseline_holds().unwrap().contains("TextEdit"));
    }

    #[test]
    fn the_marker_is_written_out_so_agents_compare_equal() {
        let a = Fingerprint {
            bench: vec!["Bench b R1-0001".into(), "Bench a R1-0001.txt".into()],
            ..Fingerprint::default()
        }
        .unmarked("R1-0001");
        let b = Fingerprint {
            bench: vec!["Bench a E1-0001.txt".into(), "Bench b E1-0001".into()],
            ..Fingerprint::default()
        }
        .unmarked("E1-0001");
        assert_eq!(a, b);
        assert_eq!(a.bench, ["Bench a {mark}.txt", "Bench b {mark}"]);
    }
}
