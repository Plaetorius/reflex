//! The same starting ground for every task run, whichever agent runs it.
//!
//! Before each task run the runner applies a fixed baseline, then the
//! task's own setup:
//! 1. close the TextEdit documents of the bench (a file inside the bench
//!    folder, or an untitled document that was not open when the run
//!    began), never saving; every other document is left open and
//!    reported;
//! 2. quit Safari (only the bench uses it) and System Settings;
//! 3. close the settings windows of Notes, Calendar and TextEdit (never
//!    quitting them);
//! 4. take bench apps' windows out of full screen (a full-screen window
//!    has its own Space, where other apps' windows are not counted);
//! 5. clear Notes' search field (a search left by one agent hides the
//!    next task's note);
//! 6. hide Notes, Calendar and Obsidian, so every task finds the apps it
//!    does not open in the same state (its setup opens the ones it needs);
//! 7. close the Finder windows;
//! 8. empty the bench folder, except `Bench vault`;
//! 9. bring Finder to the front;
//!
//! then waits, at most [`BASELINE_WAIT`], until a fingerprint shows it
//! held. While it does not, the steps that address what is left are sent
//! again every [`AGAIN_EVERY`] (an app busy loading a page may let a quit
//! pass). TextEdit must have closed the bench's documents, and must answer
//! an accessibility read; when it does not, it is stopped under the rule
//! of [`BaseStep::StopTextEdit`]. Notes, Calendar and Obsidian are never
//! quit (the human may be using them). `compare tidy`, and the end of
//! `compare run` and `check-tasks`, apply the same steps.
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

/// TextEdit.
pub const TEXTEDIT: &str = "com.apple.TextEdit";

/// Notes.
pub const NOTES: &str = "com.apple.Notes";

/// The apps the baseline hides (never quits).
pub const HIDDEN_APPS: [&str; 3] = [NOTES, "com.apple.iCal", "md.obsidian"];

/// The apps whose settings windows the baseline closes (never quit).
pub const SETTINGS_WINDOW_APPS: [&str; 3] = ["com.apple.Notes", "com.apple.iCal", TEXTEDIT];

/// A read that holds in any TextEdit that answers: an error means it does
/// not answer.
pub const TEXTEDIT_PROBE: &str = "count(role=Window) >= 0";

/// How often the steps that address what is left are sent again.
pub const AGAIN_EVERY: Duration = Duration::from_secs(2);

/// How long the bench's TextEdit documents may take to close before
/// TextEdit is taken as hung (also a TextEdit dialog that does not
/// close).
pub const TEXTEDIT_GRACE: Duration = Duration::from_secs(4);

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
    /// Hide Notes, Calendar and Obsidian ([`HIDDEN_APPS`]; never quit).
    HideApps,
    /// Take every bench app's full-screen windows out of full screen.
    LeaveFullScreen,
    /// Empty Notes' search field.
    ClearNotesSearch,
    /// Close the settings windows of [`SETTINGS_WINDOW_APPS`] through their
    /// close buttons; the apps keep running.
    CloseSettingsWindows,
    /// TextEdit does not answer or keeps the bench's documents open: stop
    /// it, only when the last reading showed nothing but the bench's
    /// documents open (else an error). Never in a step list: the wait sends
    /// it.
    StopTextEdit,
}

/// The baseline before every task run, in order.
pub const BASELINE: [BaseStep; 10] = [
    BaseStep::CloseBenchDocuments,
    BaseStep::QuitSafari,
    BaseStep::QuitSettings,
    BaseStep::CloseSettingsWindows,
    BaseStep::LeaveFullScreen,
    BaseStep::ClearNotesSearch,
    BaseStep::HideApps,
    BaseStep::CloseFinderWindows,
    BaseStep::ClearBenchFolder,
    BaseStep::FrontFinder,
];

/// `compare tidy`: the baseline (which already hides Notes, Calendar and
/// Obsidian).
pub const TIDY: [BaseStep; 10] = BASELINE;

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
            BaseStep::HideApps => "hide Notes, Calendar and Obsidian",
            BaseStep::LeaveFullScreen => "take bench apps out of full screen",
            BaseStep::ClearNotesSearch => "empty Notes' search field",
            BaseStep::CloseSettingsWindows => {
                "close the settings windows of Notes, Calendar and TextEdit"
            }
            BaseStep::StopTextEdit => "stop TextEdit (only bench documents were open)",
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
    /// Settings windows (named Settings or Preferences, or dialogs) of
    /// [`SETTINGS_WINDOW_APPS`], per app, when any.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub settings: BTreeMap<String, usize>,
    /// Full-screen windows per bench app, when any.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub full_screen: BTreeMap<String, usize>,
    /// Notes' search fields that hold text (never the text).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub notes_search: usize,
    /// Bench apps that run hidden, sorted.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hidden: Vec<String>,
    /// The bench's TextEdit documents still open (the baseline's wait
    /// only; not recorded).
    #[serde(skip)]
    pub textedit_pending: Option<usize>,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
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
        if let Some((b, n)) = self.settings.iter().find(|(_, n)| **n > 0) {
            return Some(format!("{b} still has {n} settings window(s)"));
        }
        if let Some((b, n)) = self.full_screen.iter().find(|(_, n)| **n > 0) {
            return Some(format!("{b} still has {n} full-screen window(s)"));
        }
        if self.notes_search > 0 {
            return Some("Notes' search field still holds text".into());
        }
        if let Some(n) = self.textedit_pending.filter(|n| *n > 0) {
            return Some(format!("TextEdit still has {n} bench document(s) open"));
        }
        if let Some(e) = self.bench.iter().find(|e| *e != KEEP) {
            return Some(format!("the bench folder still holds {e:?}"));
        }
        None
    }

    /// The same ground as another start: app in front, windows, bench
    /// folder (the external reset's status is the external agent's own).
    pub fn same_ground(&self, other: &Fingerprint) -> bool {
        self.front == other.front
            && self.windows == other.windows
            && self.bench == other.bench
            && self.settings == other.settings
            && self.full_screen == other.full_screen
            && self.notes_search == other.notes_search
            && self.hidden == other.hidden
    }

    /// One line, for reports.
    pub fn describe(&self) -> String {
        let w: Vec<String> = self
            .windows
            .iter()
            .filter(|(_, n)| **n > 0)
            .map(|(b, n)| format!("{}={n}", b.rsplit('.').next().unwrap_or(b)))
            .collect();
        let short = |b: &str| b.rsplit('.').next().unwrap_or(b).to_owned();
        let settings: Vec<String> = self
            .settings
            .iter()
            .filter(|(_, n)| **n > 0)
            .map(|(b, n)| format!(" {}={n}", short(b)))
            .collect();
        let mut more = String::new();
        let full: Vec<String> = self
            .full_screen
            .iter()
            .filter(|(_, n)| **n > 0)
            .map(|(b, n)| format!("{}={n}", short(b)))
            .collect();
        if !full.is_empty() {
            more.push_str(&format!("; full screen {}", full.join(" ")));
        }
        if self.notes_search > 0 {
            more.push_str("; Notes search holds text");
        }
        if !self.hidden.is_empty() {
            let h: Vec<String> = self.hidden.iter().map(|b| short(b)).collect();
            more.push_str(&format!("; hidden {}", h.join(" ")));
        }
        format!(
            "front {}; windows {}; bench [{}]{}",
            self.front.as_deref().unwrap_or("?"),
            if w.is_empty() {
                "none".into()
            } else {
                w.join(" ")
            },
            self.bench.join(", "),
            if settings.is_empty() {
                String::new()
            } else {
                format!("; settings windows{}", settings.concat())
            }
        ) + &more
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
    let mut sent = t0;
    let mut stopped = false;
    loop {
        let why = match host.fingerprint() {
            Ok(fp) => match fp.baseline_holds() {
                None if stopped || !fp.windows.contains_key(TEXTEDIT) => return Ok(notes),
                None => match host.check(TEXTEDIT, TEXTEDIT_PROBE) {
                    Ok(_) => return Ok(notes),
                    Err(e) => {
                        stopped = true;
                        notes.extend(host.base_step(BaseStep::StopTextEdit).map_err(|x| {
                            format!("baseline: TextEdit does not answer ({e}); {x}")
                        })?);
                        "TextEdit did not answer and was stopped".to_owned()
                    }
                },
                Some(why) => {
                    let now = host.now();
                    let textedit_stuck = fp.textedit_pending.is_some_and(|n| n > 0)
                        || fp.settings.get(TEXTEDIT).is_some_and(|n| *n > 0);
                    if textedit_stuck && !stopped && now.saturating_sub(t0) >= TEXTEDIT_GRACE {
                        stopped = true;
                        notes.extend(host.base_step(BaseStep::StopTextEdit).map_err(|x| {
                            format!("baseline: TextEdit kept the bench's documents open; {x}")
                        })?);
                    } else if now.saturating_sub(sent) >= AGAIN_EVERY {
                        sent = now;
                        for s in again(&fp, steps) {
                            // The reading after says whether it worked.
                            let _ = host.base_step(s);
                        }
                    }
                    why
                }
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

/// The steps of `steps` that address what `fp` shows is left.
fn again(fp: &Fingerprint, steps: &[BaseStep]) -> Vec<BaseStep> {
    let wins = |b: &str| fp.windows.get(b).copied().unwrap_or(0);
    let mut out = Vec::new();
    let mut want = |s: BaseStep, needed: bool| {
        if needed && steps.contains(&s) {
            out.push(s);
        }
    };
    want(
        BaseStep::CloseBenchDocuments,
        fp.textedit_pending.is_some_and(|n| n > 0),
    );
    want(BaseStep::QuitSafari, wins("com.apple.Safari") > 0);
    want(
        BaseStep::QuitSettings,
        wins("com.apple.systempreferences") > 0,
    );
    want(
        BaseStep::CloseSettingsWindows,
        fp.settings.values().any(|n| *n > 0),
    );
    want(
        BaseStep::LeaveFullScreen,
        fp.full_screen.values().any(|n| *n > 0),
    );
    want(BaseStep::ClearNotesSearch, fp.notes_search > 0);
    want(BaseStep::CloseFinderWindows, wins(FRONT) > 0);
    want(
        BaseStep::ClearBenchFolder,
        fp.bench.iter().any(|e| e != KEEP),
    );
    want(BaseStep::FrontFinder, fp.front.as_deref() != Some(FRONT));
    out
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
            ..Fingerprint::default()
        };
        assert_eq!(fp.baseline_holds(), None, "Notes may keep its windows");
        fp.settings.insert("com.apple.Notes".into(), 1);
        assert!(fp.baseline_holds().unwrap().contains("settings window"));
        let other = Fingerprint {
            settings: BTreeMap::new(),
            ..fp.clone()
        };
        assert!(
            !fp.same_ground(&other),
            "a settings window left open differs"
        );
        assert!(fp.describe().contains("settings windows Notes=1"));
        fp.settings.clear();
        fp.textedit_pending = Some(1);
        assert!(fp.baseline_holds().unwrap().contains("bench document"));
        fp.textedit_pending = Some(0);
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

    use super::super::run::{AgentStatus, Host};
    use super::super::tasks::Step;

    /// A scripted host: what each fingerprint shows, step by step.
    #[derive(Default)]
    struct Script {
        clock: Duration,
        log: Vec<String>,
        /// Safari keeps its window until this many quits were sent.
        safari_quits_needed: usize,
        quits: usize,
        /// TextEdit runs, and answers reads.
        textedit: Option<bool>,
        /// The bench's TextEdit documents that do not close.
        stuck_docs: usize,
        /// Only bench documents were open (TextEdit may be stopped).
        only_bench: bool,
    }

    impl Host for Script {
        fn now(&self) -> Duration {
            self.clock
        }
        fn unix_ms(&self) -> u64 {
            self.clock.as_millis() as u64
        }
        fn sleep(&mut self, d: Duration) {
            self.clock += d;
        }
        fn start_agent(&mut self, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn agent_status(&mut self) -> AgentStatus {
            AgentStatus::Exited { ok: true }
        }
        fn stop_agent(&mut self) {}
        fn check(&mut self, app: &str, _: &str) -> Result<Option<bool>, String> {
            self.log.push(format!("probe {app}"));
            match self.textedit {
                Some(false) => Err("com.apple.TextEdit did not answer".into()),
                _ => Ok(Some(true)),
            }
        }
        fn step(&mut self, _: &Step) -> Result<(), String> {
            Ok(())
        }
        fn reflex_spend(&mut self, _: u64, _: u64) -> Result<f64, String> {
            Ok(0.0)
        }
        fn base_step(&mut self, step: BaseStep) -> Result<Vec<String>, String> {
            self.log.push(format!("{step:?}"));
            match step {
                BaseStep::QuitSafari => self.quits += 1,
                BaseStep::StopTextEdit if self.only_bench => {
                    self.textedit = None;
                    self.stuck_docs = 0;
                    return Ok(vec!["TextEdit stopped".into()]);
                }
                BaseStep::StopTextEdit => return Err("other documents may be open".into()),
                _ => {}
            }
            Ok(Vec::new())
        }
        fn fingerprint(&mut self) -> Result<Fingerprint, String> {
            let mut fp = Fingerprint {
                front: Some(FRONT.into()),
                bench: vec![KEEP.into()],
                ..Fingerprint::default()
            };
            if self.quits < self.safari_quits_needed {
                fp.windows.insert("com.apple.Safari".into(), 1);
            }
            if self.textedit.is_some() {
                fp.windows.insert(TEXTEDIT.into(), self.stuck_docs);
                fp.textedit_pending = Some(self.stuck_docs);
            }
            Ok(fp)
        }
    }

    const POLL: Duration = Duration::from_millis(250);

    #[test]
    fn a_quit_that_did_not_take_is_sent_again_within_the_limit() {
        let mut h = Script {
            safari_quits_needed: 3,
            ..Script::default()
        };
        assert!(apply(&mut h, &BASELINE, POLL).is_ok(), "{:?}", h.log);
        assert_eq!(h.quits, 3);
        assert!(h.clock < BASELINE_WAIT);
        // A Safari that never quits still fails, with the reason.
        let mut h = Script {
            safari_quits_needed: 100,
            ..Script::default()
        };
        let e = apply(&mut h, &BASELINE, POLL).unwrap_err();
        assert!(e.contains("com.apple.Safari still has 1 window"), "{e}");
    }

    #[test]
    fn textedit_must_answer_and_close_the_bench_documents() {
        // Answers, nothing open: holds after one read.
        let mut h = Script {
            textedit: Some(true),
            ..Script::default()
        };
        assert!(apply(&mut h, &BASELINE, POLL).is_ok());
        assert!(h.log.iter().any(|l| l == "probe com.apple.TextEdit"));
        assert!(!h.log.iter().any(|l| l == "StopTextEdit"));
        // Does not answer: stopped (only bench documents), then it holds.
        let mut h = Script {
            textedit: Some(false),
            only_bench: true,
            ..Script::default()
        };
        let notes = apply(&mut h, &BASELINE, POLL).unwrap();
        assert_eq!(notes, ["TextEdit stopped"]);
        // A bench document that does not close: stopped after the grace.
        let mut h = Script {
            textedit: Some(true),
            stuck_docs: 1,
            only_bench: true,
            ..Script::default()
        };
        assert!(apply(&mut h, &BASELINE, POLL).is_ok());
        assert!(h.clock >= TEXTEDIT_GRACE && h.clock < BASELINE_WAIT);
        assert!(h.log.iter().filter(|l| *l == "CloseBenchDocuments").count() >= 2);
        // Other documents may be open: never stopped; the baseline fails.
        let mut h = Script {
            textedit: Some(false),
            ..Script::default()
        };
        let e = apply(&mut h, &BASELINE, POLL).unwrap_err();
        assert!(e.contains("does not answer"), "{e}");
    }
}
