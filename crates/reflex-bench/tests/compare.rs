//! `compare run` and `compare report` against a fake host: no process, no
//! real app, no clock but a virtual one.

use reflex_bench::compare::baseline::{BaseStep, Fingerprint};
use reflex_bench::compare::report::{report, Figures};
use reflex_bench::compare::run::{
    check_tasks, check_tasks_report, check_tasks_summary, PreCheck, APP_SETUP_FAILURES,
};
use reflex_bench::compare::run::{
    run, AgentKind, AgentOutput, AgentStatus, CompareResults, FailureKind, Host, Poll, RunConfig,
    RunRecord, StopReason, Tokens, SCHEMA,
};
use reflex_bench::compare::tasks::{Area, Category, CompareFile, FileCheck, Step};
use reflex_bench::provenance::{Commit, LoadRecord, Machine};
use std::collections::HashMap;
use std::time::Duration;

/// How the fake agent behaves on one task (keyed by task id prefix of the
/// request text, see [`FakeHost::behave`]).
#[derive(Clone, Copy, Default)]
struct Behaviour {
    /// The check holds this long after the agent starts.
    true_after: Option<Duration>,
    /// The process ends this long after it starts, with this status.
    exits_after: Option<(Duration, bool)>,
    /// The agent cannot start.
    start_fails: bool,
    /// The check already holds before the request.
    true_before: bool,
    /// Spend the agent records in Reflex's ledger when it starts.
    spend: f64,
    /// The setup fails.
    setup_fails: bool,
    /// The cleanup fails.
    cleanup_fails: bool,
    /// What the agent prints once its check would hold.
    says: &'static str,
    /// The tree check answers "unknown", before or after the request.
    unknown: Option<Unknown>,
    /// The check fails (the app does not answer) this many times before
    /// the request.
    errors_before: u32,
}

#[derive(Clone, Copy, PartialEq)]
enum Unknown {
    /// After the agent started.
    After,
    /// Before the request.
    Before,
}

#[derive(Default)]
struct FakeHost {
    clock: Duration,
    check_cost: Duration,
    behaviours: HashMap<String, Behaviour>,
    current: Option<(Behaviour, Duration)>,
    stopped: bool,
    ledger: Vec<(u64, f64)>,
    ledger_broken: bool,
    log: Vec<String>,
    errors_seen: u32,
    /// TextEdit documents that are not the bench's.
    foreign_docs: usize,
    /// The baseline never holds (another app stays in front).
    baseline_stuck: bool,
    /// A bench folder entry each setup step makes (the baseline empties
    /// the folder again).
    bench_entry: Option<String>,
    made: Option<String>,
    /// `--external-reset-cmd`'s exit status, when one is given.
    reset: Option<i32>,
    /// Where the next start writes model output, as `reflex run
    /// --model-output-file` would.
    model_output: Option<std::path::PathBuf>,
    /// A run that does not succeed says its planner proposed no action.
    no_action: bool,
}

impl FakeHost {
    fn behave(mut self, request_starts: &str, b: Behaviour) -> Self {
        self.behaviours.insert(request_starts.to_owned(), b);
        self
    }

    fn for_request(&self, request: &str) -> Behaviour {
        self.behaviours
            .iter()
            .find(|(k, _)| request.starts_with(k.as_str()))
            .map(|(_, b)| *b)
            .unwrap_or_default()
    }

    /// The behaviour of the task whose check is being read: the one
    /// started, or the next one (found through the predicate's text).
    fn holds_now(&self, key: &str) -> bool {
        match self.current {
            Some((b, t0)) if !self.stopped => b.true_after.is_some_and(|a| self.clock - t0 >= a),
            _ => self.pending(key).true_before,
        }
    }

    fn pending(&self, predicate: &str) -> Behaviour {
        self.behaviours
            .iter()
            .find(|(k, _)| predicate.contains(k.as_str()))
            .map(|(_, b)| *b)
            .unwrap_or_default()
    }
}

const BASE_UNIX_MS: u64 = 1_800_000_000_000;

impl Host for FakeHost {
    fn now(&self) -> Duration {
        self.clock
    }
    fn unix_ms(&self) -> u64 {
        BASE_UNIX_MS + self.clock.as_millis() as u64
    }
    fn sleep(&mut self, d: Duration) {
        self.clock += d;
    }
    fn start_agent(&mut self, request: &str) -> Result<(), String> {
        self.log.push(format!("start {request}"));
        let b = self.for_request(request);
        if b.start_fails {
            return Err("cannot start".into());
        }
        self.current = Some((b, self.clock));
        self.stopped = false;
        if let Some(p) = &self.model_output {
            // As Reflex does: a new file, 0600, never over an existing one.
            use std::io::Write;
            use std::os::unix::fs::OpenOptionsExt;
            let turns = if request.starts_with("alpha") {
                r#"["{\"done\": true}"]"#
            } else if request.starts_with("beta") {
                r#"["{\"reply\": \"I see no Bench file.\"}"]"#
            } else {
                "[]"
            };
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(p)
                .map_err(|e| format!("model output not written: {e}"))?;
            writeln!(f, r#"{{"truncated":false,"turns":{turns}}}"#).unwrap();
            self.log.push("model output written".into());
        }
        if b.spend > 0.0 {
            let at = self.unix_ms();
            self.ledger.push((at, b.spend));
        }
        Ok(())
    }
    fn agent_status(&mut self) -> AgentStatus {
        match self.current {
            None => AgentStatus::Exited { ok: false },
            Some(_) if self.stopped => AgentStatus::Exited { ok: false },
            Some((b, t0)) => match b.exits_after {
                Some((after, ok)) if self.clock - t0 >= after => AgentStatus::Exited { ok },
                _ => AgentStatus::Running,
            },
        }
    }
    fn stop_agent(&mut self) {
        if self.current.is_some() && !self.stopped {
            self.log.push("stop".into());
            self.stopped = true;
        }
    }
    fn check(&mut self, app: &str, predicate: &str) -> Result<Option<bool>, String> {
        self.log.push(format!("check {app}"));
        self.clock += self.check_cost;
        match self.current {
            Some((b, t0)) if !self.stopped => {
                if b.unknown == Some(Unknown::After) {
                    return Ok(None);
                }
                Ok(Some(b.true_after.is_some_and(|a| self.clock - t0 >= a)))
            }
            _ => {
                let b = self.pending(predicate);
                if self.errors_seen < b.errors_before {
                    self.errors_seen += 1;
                    return Err("accessibility call failed: the app did not answer".into());
                }
                if b.unknown == Some(Unknown::Before) {
                    return Ok(None);
                }
                Ok(Some(b.true_before))
            }
        }
    }
    fn step(&mut self, step: &Step) -> Result<(), String> {
        self.log.push(format!("step {}", step.describe("")));
        self.made.clone_from(&self.bench_entry);
        let fails = |f: fn(&Behaviour) -> bool| {
            self.behaviours
                .iter()
                .any(|(k, b)| f(b) && format!("{step:?}").contains(k.as_str()))
        };
        if fails(|b| b.setup_fails) || fails(|b| b.cleanup_fails) {
            return Err("step failed".into());
        }
        Ok(())
    }
    fn reflex_spend(&mut self, from: u64, to: u64) -> Result<f64, String> {
        if self.ledger_broken {
            return Err("broken".into());
        }
        Ok(self
            .ledger
            .iter()
            .filter(|(at, _)| (from..=to).contains(at))
            .map(|(_, c)| c)
            .sum())
    }
    fn files(&mut self, checks: &[FileCheck]) -> Result<bool, String> {
        self.log.push("files".into());
        let key = checks.first().map(|c| c.path.clone()).unwrap_or_default();
        Ok(self.holds_now(&key))
    }
    fn output_so_far(&mut self) -> String {
        match self.current {
            Some((b, _)) if self.holds_now("") => b.says.to_owned(),
            _ => String::new(),
        }
    }
    fn take_output(&mut self) -> AgentOutput {
        let says = match self.current {
            Some((b, _)) if b.true_after.is_some() => b.says.to_owned(),
            _ if self.no_action => "reflex: the fallback proposed no action".to_owned(),
            _ => String::new(),
        };
        AgentOutput {
            stdout: format!("{says}\nkey sk-abcdefghijklmnop1234\n").into_bytes(),
            stderr: b"Authorization: Bearer abcdefghijklmnopqrstuv\n".to_vec(),
            exit_code: Some(0),
        }
    }
    fn snapshot(&mut self, app: &str) -> Option<String> {
        Some(format!("tree of {app}"))
    }
    fn base_step(&mut self, step: BaseStep) -> Result<Vec<String>, String> {
        self.log.push(format!("base {}", step.describe()));
        if step == BaseStep::ClearBenchFolder {
            self.made = None;
        }
        self.clock += Duration::from_millis(50);
        Ok(match step {
            BaseStep::CloseBenchDocuments if self.foreign_docs > 0 => vec![format!(
                "TextEdit: {} document(s) that are not the bench's were left open",
                self.foreign_docs
            )],
            _ => Vec::new(),
        })
    }
    fn set_model_output(&mut self, path: Option<&std::path::Path>) {
        self.model_output = path.map(std::path::Path::to_path_buf);
    }
    fn reset_external(&mut self) -> Option<Result<i32, String>> {
        let code = self.reset?;
        self.log.push("reset external".into());
        Some(Ok(code))
    }
    fn reflex_tokens(&mut self, from: u64, to: u64) -> Option<Tokens> {
        let calls = self
            .ledger
            .iter()
            .filter(|(at, _)| (from..=to).contains(at))
            .count() as u64;
        Some(Tokens {
            calls,
            input: 100 * calls,
            output: 10 * calls,
            ..Tokens::default()
        })
    }
    fn fingerprint(&mut self) -> Result<Fingerprint, String> {
        self.log.push("fingerprint".into());
        let mut fp = Fingerprint {
            front: Some(if self.baseline_stuck {
                "com.apple.TextEdit".into()
            } else {
                "com.apple.finder".into()
            }),
            ..Fingerprint::default()
        };
        fp.bench.push("Bench vault".into());
        // What the last setup made, as the real host would list it.
        if let Some(e) = &self.made {
            fp.bench.push(e.clone());
        }
        Ok(fp)
    }
}

/// Two tasks. Each task's setup and cleanup name the task so a behaviour
/// keyed by the task's word can make them fail.
const TWO: &str = r#"
allow:
  menus:
    - app: com.apple.Notes
      path: ["View", "alpha setup"]
    - app: com.apple.Notes
      path: ["View", "alpha cleanup"]
tasks:
  - id: alpha
    app: com.apple.Notes
    category: no_model
    request: "alpha Bench {mark}"
    setup:
      - open: com.apple.Notes
      - menu: {app: com.apple.Notes, path: ["View", "alpha setup"]}
    check: 'value(role=TextArea) contains "alpha {mark}"'
    cleanup:
      - menu: {app: com.apple.Notes, path: ["View", "alpha cleanup"]}
      - leave: "alpha note {mark}"
  - id: beta
    app: com.apple.iCal
    category: multi_step
    request: "beta Bench {mark}"
    setup:
      - wait_ms: 10
    check: 'value(role=RadioButton, id=week-button) == "beta {mark}"'
    cleanup:
      - leave: "beta view"
"#;

fn file() -> CompareFile {
    CompareFile::parse(TWO).unwrap()
}

fn config(agent: AgentKind) -> RunConfig {
    let mut c = RunConfig::new(agent);
    c.at_keyboard = true;
    c.budget_usd = 1.0;
    c.repeats = 1;
    c.timeout = Duration::from_secs(5);
    c.poll = Duration::from_millis(250);
    c.settle = Duration::from_millis(500);
    c.session = "4821".into();
    if agent == AgentKind::External {
        c.external_cost_usd = Some(0.0);
    }
    c
}

fn empty(agent: AgentKind) -> CompareResults {
    CompareResults {
        schema: SCHEMA,
        agent,
        label: None,
        agent_command: String::new(),
        check_command: String::new(),
        tasks_file: "t.yaml".into(),
        tasks_per_repeat: 0,
        repeats: 1,
        budget_usd: 1.0,
        external_cost_usd: None,
        timeout_s: 5.0,
        poll_ms: 250,
        settle_ms: 500,
        commit: Commit::default(),
        machine: Machine::default(),
        load: LoadRecord::default(),
        started_unix_ms: 0,
        finished_unix_ms: 0,
        stopped: None,
        spent_usd: 0.0,
        runs: Vec::new(),
        left_for_human: Vec::new(),
    }
}

fn go(host: &mut FakeHost, c: &RunConfig) -> Result<CompareResults, String> {
    let mut seen = 0;
    run(&file(), c, host, empty(c.agent), None, &mut |r| {
        seen += 1;
        assert_eq!(r.runs.len(), seen, "after_each sees every run once");
    })
}

fn ok_quickly() -> Behaviour {
    Behaviour {
        true_after: Some(Duration::from_millis(600)),
        exits_after: Some((Duration::from_millis(700), true)),
        ..Behaviour::default()
    }
}

#[test]
fn refuses_without_the_keyboard_flag_and_touches_nothing() {
    let mut host = FakeHost::default();
    let mut c = config(AgentKind::Reflex);
    c.at_keyboard = false;
    let e = go(&mut host, &c).unwrap_err();
    assert!(e.contains("--i-am-at-the-keyboard"), "{e}");
    assert!(host.log.is_empty(), "{:?}", host.log);
}

#[test]
fn refuses_without_a_budget_or_an_external_cost() {
    let mut host = FakeHost::default();
    let mut c = config(AgentKind::Reflex);
    c.budget_usd = 0.0;
    assert!(go(&mut host, &c).unwrap_err().contains("--budget-usd"));
    let mut c = config(AgentKind::External);
    c.external_cost_usd = None;
    assert!(go(&mut host, &c)
        .unwrap_err()
        .contains("--external-cost-usd"));
    c.cost_unknown_ok = true;
    assert!(go(&mut host, &c).is_ok());
    let mut c = config(AgentKind::Reflex);
    c.repeats = 0;
    assert!(go(&mut FakeHost::default(), &c).is_err());
}

#[test]
fn runs_setup_check_request_cleanup_in_order_repeat_by_repeat() {
    let mut host = FakeHost::default()
        .behave("alpha", ok_quickly())
        .behave("beta", ok_quickly());
    let mut c = config(AgentKind::Reflex);
    c.repeats = 2;
    let r = go(&mut host, &c).unwrap();
    let order: Vec<(String, u32, String)> = r
        .runs
        .iter()
        .map(|x| (x.task.clone(), x.repeat, x.mark.clone()))
        .collect();
    assert_eq!(
        order,
        vec![
            ("alpha".into(), 1, "R1-4821".into()),
            ("beta".into(), 1, "R1-4821".into()),
            ("alpha".into(), 2, "R2-4821".into()),
            ("beta".into(), 2, "R2-4821".into()),
        ]
    );
    assert!(r.runs.iter().all(|x| x.success && x.failure.is_none()));
    // The first run's calls, in order: setup, the check before, the
    // request with its marker, polled checks, then cleanup.
    let first_cleanup = host
        .log
        .iter()
        .position(|l| l.contains("alpha cleanup"))
        .unwrap();
    let first: Vec<&str> = host.log[..=first_cleanup]
        .iter()
        .map(String::as_str)
        .collect();
    assert_eq!(first[0], "step open -b com.apple.Notes");
    assert_eq!(first[1], "step menu View > alpha setup of com.apple.Notes");
    assert_eq!(first[2], "check com.apple.Notes");
    assert_eq!(first[3], "start alpha Bench R1-4821");
    assert!(first[4..first.len() - 1]
        .iter()
        .all(|l| *l == "check com.apple.Notes" || *l == "stop"));
    // `leave` steps are never run; they are listed for the human.
    assert!(!host.log.iter().any(|l| l.contains("leave")));
    assert_eq!(
        r.left_for_human,
        vec![
            "alpha note R1-4821",
            "beta view",
            "alpha note R2-4821",
            "beta view"
        ]
    );
    assert_eq!(r.tasks_per_repeat, 2);
    assert_eq!(r.stopped, None);
}

#[test]
fn seconds_run_from_the_agent_start_to_the_check_holding() {
    let mut host = FakeHost {
        check_cost: Duration::from_millis(40),
        ..FakeHost::default()
    }
    .behave(
        "alpha",
        Behaviour {
            true_after: Some(Duration::from_millis(1200)),
            ..Behaviour::default()
        },
    );
    let r = go(&mut host, &config(AgentKind::Reflex)).unwrap();
    let s = r.runs[0].seconds.unwrap();
    // Polls every 250 ms plus 40 ms per check: checks return at 0.04,
    // 0.33, 0.62, 0.91 and 1.20 s after the start; the last one holds.
    assert!((1.2..=1.2 + 0.29).contains(&s), "{s}");
    assert_eq!(s, 1.2);
}

#[test]
fn a_run_past_its_timeout_fails_and_the_agent_is_stopped() {
    let mut host = FakeHost::default().behave("alpha", Behaviour::default());
    let c = config(AgentKind::Reflex);
    let r = go(&mut host, &c).unwrap();
    let a = &r.runs[0];
    assert!(!a.success);
    assert_eq!(a.seconds, None);
    assert_eq!(a.failure, Some(FailureKind::Timeout));
    assert!(host.log.iter().any(|l| l == "stop"));
    // A check that turns true only after the timeout still fails.
    let mut host = FakeHost::default().behave(
        "alpha",
        Behaviour {
            true_after: Some(Duration::from_secs(6)),
            ..Behaviour::default()
        },
    );
    let r = go(&mut host, &c).unwrap();
    assert_eq!(r.runs[0].failure, Some(FailureKind::Timeout));
    // The run went on to the next task.
    assert_eq!(r.runs.len(), 2);
}

#[test]
fn an_agent_that_ends_without_the_check_fails_after_the_settle_time() {
    let exits = |ok| Behaviour {
        exits_after: Some((Duration::from_millis(300), ok)),
        ..Behaviour::default()
    };
    let c = config(AgentKind::Reflex);
    let mut host = FakeHost::default()
        .behave("alpha", exits(true))
        .behave("beta", ok_quickly());
    let r = go(&mut host, &c).unwrap();
    assert_eq!(r.runs[0].failure, Some(FailureKind::AgentExited));
    // Both runs together end well before one 5 s timeout: the settle time
    // ended the first.
    assert!(host.clock < Duration::from_secs(5), "{:?}", host.clock);
    let mut host = FakeHost::default().behave("alpha", exits(false));
    assert_eq!(
        go(&mut host, &c).unwrap().runs[0].failure,
        Some(FailureKind::AgentError)
    );
    // The check turning true during the settle time is a success.
    let mut host = FakeHost::default().behave(
        "alpha",
        Behaviour {
            true_after: Some(Duration::from_millis(600)),
            exits_after: Some((Duration::from_millis(300), true)),
            ..Behaviour::default()
        },
    );
    assert!(go(&mut host, &c).unwrap().runs[0].success);
}

#[test]
fn a_check_already_true_or_a_failed_setup_never_sends_the_request() {
    let c = config(AgentKind::Reflex);
    let mut host = FakeHost::default().behave(
        "alpha",
        Behaviour {
            true_before: true,
            ..Behaviour::default()
        },
    );
    let r = go(&mut host, &c).unwrap();
    assert_eq!(r.runs[0].failure, Some(FailureKind::CheckTrueBefore));
    assert!(!host.log.iter().any(|l| l.starts_with("start alpha")));
    // Cleanup still ran.
    assert!(host.log.iter().any(|l| l.contains("alpha cleanup")));

    let mut host = FakeHost::default().behave(
        "alpha setup",
        Behaviour {
            setup_fails: true,
            ..Behaviour::default()
        },
    );
    let r = go(&mut host, &c).unwrap();
    assert_eq!(r.runs[0].failure, Some(FailureKind::SetupFailed));
    assert!(!host.log.iter().any(|l| l.starts_with("start alpha")));

    let mut host = FakeHost::default().behave(
        "alpha",
        Behaviour {
            start_fails: true,
            ..Behaviour::default()
        },
    );
    assert_eq!(
        go(&mut host, &c).unwrap().runs[0].failure,
        Some(FailureKind::AgentError)
    );
}

#[test]
fn the_budget_stops_reflex_on_its_ledger_spend() {
    let costly = Behaviour {
        spend: 0.03,
        ..ok_quickly()
    };
    let mut host = FakeHost::default()
        .behave("alpha", costly)
        .behave("beta", costly);
    let mut c = config(AgentKind::Reflex);
    c.repeats = 5;
    c.budget_usd = 0.10;
    let r = go(&mut host, &c).unwrap();
    // 0.03 per run, the next run's estimate is the dearest so far: after 3
    // runs 0.09 + 0.03 would pass 0.10.
    assert_eq!(r.runs.len(), 3);
    assert_eq!(r.stopped, Some(StopReason::Budget));
    assert!((r.spent_usd - 0.09).abs() < 1e-9, "{}", r.spent_usd);
    assert!(r.runs.iter().all(|x| x.cost_usd == Some(0.03)));
}

#[test]
fn the_budget_stops_an_external_agent_on_the_humans_estimate() {
    let mut host = FakeHost::default()
        .behave("alpha", ok_quickly())
        .behave("beta", ok_quickly());
    let mut c = config(AgentKind::External);
    c.repeats = 5;
    c.budget_usd = 0.10;
    c.external_cost_usd = Some(0.04);
    let r = go(&mut host, &c).unwrap();
    assert_eq!(r.runs.len(), 2);
    assert_eq!(r.stopped, Some(StopReason::Budget));
    // With the cost unknown the runs go on, recorded as unknown.
    let mut c = config(AgentKind::External);
    c.repeats = 3;
    c.external_cost_usd = None;
    c.cost_unknown_ok = true;
    let r = go(&mut host, &c).unwrap();
    assert_eq!(r.runs.len(), 6);
    assert!(r.runs.iter().all(|x| x.cost_usd.is_none()));
}

#[test]
fn reflex_spend_in_setup_counts_against_the_budget_as_overhead() {
    let mut host = FakeHost::default().behave("alpha", ok_quickly());
    // A ledger line during the setup window (before the agent starts).
    host.ledger.push((BASE_UNIX_MS, 0.02));
    let mut c = config(AgentKind::External);
    c.external_cost_usd = Some(0.01);
    let r = go(&mut host, &c).unwrap();
    assert!((r.runs[0].overhead_usd - 0.02).abs() < 1e-9);
    assert_eq!(r.runs[0].cost_usd, Some(0.01));
    assert!((r.spent_usd - 0.04).abs() < 1e-9, "{}", r.spent_usd);
}

#[test]
fn a_failed_cleanup_goes_on_but_an_unreadable_ledger_stops_the_run() {
    let mut host = FakeHost::default()
        .behave("alpha", ok_quickly())
        .behave("beta", ok_quickly())
        .behave(
            "alpha cleanup",
            Behaviour {
                cleanup_fails: true,
                ..Behaviour::default()
            },
        );
    let mut c = config(AgentKind::Reflex);
    c.repeats = 3;
    let r = go(&mut host, &c).unwrap();
    assert_eq!(r.runs.len(), 6, "the run went on");
    assert_eq!(r.stopped, None);
    let alpha: Vec<&RunRecord> = r.runs.iter().filter(|x| x.task == "alpha").collect();
    assert!(alpha
        .iter()
        .all(|x| x.cleanup_failed && !x.cleanup_ok && x.success));
    assert!(r
        .runs
        .iter()
        .filter(|x| x.task == "beta")
        .all(|x| !x.cleanup_failed));
    // The human is told, once per failed cleanup.
    assert_eq!(
        r.left_for_human
            .iter()
            .filter(|l| l.contains("alpha #") && l.contains("cleanup failed"))
            .count(),
        3
    );

    let mut host = FakeHost {
        ledger_broken: true,
        ..FakeHost::default()
    }
    .behave("alpha", ok_quickly());
    let r = go(&mut host, &c).unwrap();
    assert_eq!(r.runs.len(), 1);
    assert_eq!(r.stopped, Some(StopReason::SpendUnreadable));
}

#[test]
fn outside_d29_tasks_run_only_when_allowed() {
    let f = CompareFile::builtin();
    let mut host = FakeHost::default();
    let mut c = config(AgentKind::External);
    c.timeout = Duration::from_millis(250);
    c.settle = Duration::from_millis(0);
    let r = run(&f, &c, &mut host, empty(c.agent), None, &mut |_| {}).unwrap();
    assert!(r.runs.iter().all(|x| !x.task.starts_with("settings-")));
    assert!(!host
        .log
        .iter()
        .any(|l| l.contains("com.apple.systempreferences")));
    c.allow_outside_d29 = true;
    let r = run(
        &f,
        &c,
        &mut FakeHost::default(),
        empty(c.agent),
        None,
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(r.runs.len(), f.tasks.len());
}

fn rec(task: &str, cat: Category, ok: bool, secs: Option<f64>, cost: Option<f64>) -> RunRecord {
    RunRecord {
        task: task.into(),
        category: cat,
        repeat: 1,
        mark: "R1-0000".into(),
        success: ok,
        seconds: secs,
        cost_usd: cost,
        overhead_usd: 0.0,
        failure: (!ok).then_some(FailureKind::Timeout),
        cleanup_ok: true,
        cleanup_failed: false,
        area: None,
        difficulty: None,
        app: String::new(),
        request: String::new(),
        setup_start_ms: None,
        setup_end_ms: None,
        agent_start_ms: None,
        agent_exit_ms: None,
        first_true_ms: None,
        polls: Vec::new(),
        exit_code: None,
        artifacts: None,
        fingerprint: None,
        baseline_error: None,
        baseline_notes: Vec::new(),
        tokens: None,
        model_output: None,
        setup_error: None,
    }
}

#[test]
fn report_maths() {
    let runs = vec![
        rec("a", Category::NoModel, true, Some(4.0), Some(0.0)),
        rec("a", Category::NoModel, true, Some(1.0), Some(0.0)),
        rec("b", Category::NeedsPlanning, true, Some(10.0), Some(0.02)),
        rec("b", Category::NeedsPlanning, true, Some(3.0), Some(0.01)),
        rec("c", Category::MultiStep, true, Some(2.0), Some(0.0)),
        rec("c", Category::MultiStep, false, None, Some(0.0)),
    ];
    let f = Figures::of(&runs);
    assert_eq!(f.runs, 6);
    assert_eq!(f.successes, 5);
    assert_eq!(f.rate(), "5 of 6 (83.3%)");
    // Successful times sorted: 1 2 3 4 10. Nearest rank: p50 rank 3 = 3 s,
    // p90 rank ceil(4.5) = 5 = 10 s; both under their sample minimums.
    assert_eq!(f.median_ms, Some(3000));
    assert_eq!(f.p90_ms, Some(10_000));
    assert_eq!(f.median(), "3.000");
    assert_eq!(f.p90(), "10.000*");
    assert!((f.cost_known_usd - 0.03).abs() < 1e-12);
    assert_eq!(f.cost(), "$0.0300");
    assert_eq!(f.cost_per_run(), "$0.0050");
    assert_eq!(f.failure_list(), "timeout 1");

    let mut a = empty(AgentKind::Reflex);
    a.runs = runs.clone();
    a.tasks_per_repeat = 3;
    let mut b = empty(AgentKind::External);
    b.label = Some("freefall test".into());
    b.runs = runs
        .iter()
        .map(|r| RunRecord {
            cost_usd: None,
            ..r.clone()
        })
        .collect();
    b.runs.truncate(4);
    b.tasks_per_repeat = 3;
    b.machine.os = "other".into();
    let md = report(&[("a.json".into(), a.clone()), ("b.json".into(), b)]).unwrap();
    assert!(
        md.contains("|  | reflex | external (freefall test) |"),
        "{md}"
    );
    assert!(
        md.contains("| success | 5 of 6 (83.3%) | 4 of 4 (100.0%) |"),
        "{md}"
    );
    assert!(
        md.contains("| agent cost, total (estimate) | $0.0300 | unknown |"),
        "{md}"
    );
    assert!(md.contains("different machines"), "{md}");
    assert!(md.contains("**Times are not quotable**"), "{md}");
    assert!(
        md.contains("| no_model | 2 of 2 (100.0%), median 1.000* s |"),
        "{md}"
    );
    // Task c ran twice for A and not at all for B (truncated to 4 runs).
    assert!(
        md.contains("| `c` | 1/2, median 2.000* s | not run |"),
        "{md}"
    );

    // One file alone; the load reason is shown.
    a.load = LoadRecord::judge(None, None, Some(10));
    let md = report(&[("a.json".into(), a)]).unwrap();
    assert!(md.contains("load could not be read") || md.contains("could not be read"));
    assert!(report(&[]).is_err());
}

#[test]
fn results_round_trip_and_hold_no_absolute_path() {
    use reflex_bench::compare::run::{shown_command, split_template};
    let home = std::env::var("HOME").unwrap_or_else(|_| "/nonexistent-home".into());
    let argv = split_template(&format!("{home}/bin/freefall run {{request}}")).unwrap();
    let shown = shown_command(&argv);
    assert!(!shown.contains(&home), "{shown}");
    assert!(shown.ends_with("bin/freefall run {request}"), "{shown}");

    let mut host = FakeHost::default().behave("alpha", ok_quickly());
    let mut c = config(AgentKind::External);
    c.agent_command = shown;
    let mut r = go(&mut host, &c).unwrap();
    r.agent_command = c.agent_command.clone();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("x.json");
    std::fs::write(&path, serde_json::to_string_pretty(&r).unwrap()).unwrap();
    let back = CompareResults::load(&path).unwrap();
    assert_eq!(back, r);
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(!text.contains(&home));
}

// ---------------------------------------------------------------- phase 2/3

use reflex_bench::compare::cli::{self, Opts, RunRequest};
use reflex_bench::compare::rundir::{self, Loaded};
use std::path::{Path, PathBuf};

/// Three tagged tasks: a tree check, an expected answer, a file check.
const TAGGED: &str = r#"
tasks:
  - id: alpha
    app: com.apple.Notes
    category: no_model
    area: known_command
    difficulty: 1
    request: "alpha Bench {mark}"
    setup:
      - open: com.apple.Notes
    check: 'value(role=TextArea) contains "alpha {mark}"'
    cleanup:
      - leave: "alpha note {mark}"
  - id: beta
    app: com.apple.iCal
    category: needs_planning
    area: question
    difficulty: 2
    request: "beta which view is this"
    setup:
      - open: com.apple.iCal
    expect_output: '(?i)\bmonth\b'
    cleanup:
      - wait_ms: 0
  - id: gamma
    app: com.apple.finder
    category: needs_planning
    area: drag
    difficulty: 3
    request: "gamma drag it into Bench box {mark} in Reflex Bench"
    setup:
      - bench_dir: "Bench box {mark}"
      - bench_file: {path: "Bench it {mark}.txt", text: "it"}
    files:
      - path: "Bench box {mark}/Bench it {mark}.txt"
        contains: "it"
    cleanup:
      - remove_bench: "Bench box {mark}"
      - remove_bench: "Bench it {mark}.txt"
"#;

fn tagged() -> CompareFile {
    CompareFile::parse(TAGGED).unwrap()
}

fn answers() -> Behaviour {
    Behaviour {
        says: "reply: it is on the month view",
        ..ok_quickly()
    }
}

fn all_ok() -> FakeHost {
    FakeHost::default()
        .behave("alpha", ok_quickly())
        .behave("beta", answers())
        .behave("gamma", ok_quickly())
}

#[test]
fn expected_output_and_file_checks_decide_success() {
    let c = config(AgentKind::Reflex);
    let mut host = all_ok();
    let r = run(&tagged(), &c, &mut host, empty(c.agent), None, &mut |_| {}).unwrap();
    assert_eq!(r.runs.len(), 3);
    assert!(r.runs.iter().all(|x| x.success), "{:?}", r.runs);
    // The file task is checked through the host's file reader, not a tree.
    assert!(host.log.iter().any(|l| l == "files"));
    // Each record carries its tags, request and timeline.
    let g = &r.runs[2];
    assert_eq!(g.area, Some(Area::Drag));
    assert_eq!(g.difficulty, Some(3));
    assert!(g.request.starts_with("gamma drag it into Bench box R1-"));
    assert!(g.setup_end_ms <= g.agent_start_ms);
    assert_eq!(g.polls.first().and_then(|p| p.holds), Some(false));
    assert!(g.first_true_ms.is_some());

    // An agent that never says the answer fails the question task.
    let mut host = FakeHost::default().behave(
        "beta",
        Behaviour {
            says: "reply: no idea",
            ..ok_quickly()
        },
    );
    let r = run(&tagged(), &c, &mut host, empty(c.agent), None, &mut |_| {}).unwrap();
    assert!(!r.runs[1].success);
}

#[test]
fn only_and_difficulty_filter_and_resume_skips_what_ran() {
    let mut c = config(AgentKind::Reflex);
    c.only = Some(vec!["gamma".into(), "alpha".into()]);
    let r = run(
        &tagged(),
        &c,
        &mut all_ok(),
        empty(c.agent),
        None,
        &mut |_| {},
    )
    .unwrap();
    let ids: Vec<&str> = r.runs.iter().map(|x| x.task.as_str()).collect();
    assert_eq!(ids, vec!["alpha", "gamma"], "file order is kept");
    c.only = Some(vec!["nope".into()]);
    assert!(run(
        &tagged(),
        &c,
        &mut all_ok(),
        empty(c.agent),
        None,
        &mut |_| {}
    )
    .is_err());
    c.only = None;
    c.difficulty = Some(2);
    let r = run(
        &tagged(),
        &c,
        &mut all_ok(),
        empty(c.agent),
        None,
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(r.runs.len(), 1);
    assert_eq!(r.runs[0].task, "beta");

    // Resume: runs already recorded are not run again.
    c.difficulty = None;
    let mut first = empty(c.agent);
    first.runs = r.runs.clone();
    let mut host = all_ok();
    let r = run(&tagged(), &c, &mut host, first, None, &mut |_| {}).unwrap();
    assert_eq!(r.runs.len(), 3);
    assert!(!host.log.iter().any(|l| l.starts_with("start beta")));
    assert!(host.log.iter().any(|l| l.starts_with("start alpha")));
}

fn opts(tasks: &Path, extra: &[&str]) -> Opts {
    let mut v: Vec<String> = [
        "--agent",
        "external",
        "--external-cmd",
        "freefall-test {request}",
        "--check-cmd",
        "checker {app} {predicate}",
        "--i-am-at-the-keyboard",
        "--budget-usd",
        "1",
        "--external-cost-usd",
        "0.01",
        "--timeout-s",
        "5",
        "--poll-ms",
        "250",
        "--settle-ms",
        "500",
        "--external-commit",
        "abc123",
        "--models",
        "model-a, model-b",
    ]
    .map(String::from)
    .to_vec();
    v.push("--tasks".into());
    v.push(tasks.display().to_string());
    v.extend(extra.iter().map(|s| s.to_string()));
    Opts::parse(v).unwrap()
}

/// A finished run directory of the tagged tasks.
fn run_dir(root: &Path, name: &str, host: &mut FakeHost, extra: &[&str]) -> PathBuf {
    let tasks = root.join("tagged.yaml");
    if !tasks.exists() {
        std::fs::write(&tasks, TAGGED).unwrap();
    }
    let o = opts(&tasks, extra);
    let s = cli::setup(&o).unwrap();
    let dir = root.join(name);
    cli::run_into_dir(
        RunRequest {
            setup: &s,
            opts: &o,
            run_dir: &dir,
            resume: false,
            parent: None,
            out: None,
        },
        host,
        &mut |_| {},
    )
    .unwrap();
    dir
}

#[test]
fn a_run_directory_holds_manifest_runs_and_masked_artifacts() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = run_dir(tmp.path(), "a", &mut all_ok(), &[]);
    let d = Loaded::read(&dir).unwrap();
    let m = &d.manifest;
    assert_eq!(m.agent, AgentKind::External);
    assert_eq!(m.agent_command, vec!["freefall-test", "{request}"]);
    assert_eq!(m.models, vec!["model-a", "model-b"]);
    assert_eq!(m.external_commit.as_deref(), Some("abc123"));
    assert_eq!(
        m.tasks_sha256,
        reflex_bench::compare::sha256::hex(TAGGED.as_bytes())
    );
    assert!(m.finished_unix_ms >= m.started_unix_ms);
    assert!((m.spent_usd - 0.03).abs() < 1e-9, "{}", m.spent_usd);
    assert!(!m.args.iter().any(|a| a == "--i-am-at-the-keyboard"));
    assert_eq!(d.runs.len(), 3);
    let a = dir.join(d.runs[1].artifacts.as_ref().unwrap());
    let out = std::fs::read_to_string(a.join("stdout.txt")).unwrap();
    assert!(out.contains("month view"), "{out}");
    assert!(
        out.contains("sk-***") && !out.contains("abcdefghijklmnop1234"),
        "{out}"
    );
    let err = std::fs::read_to_string(a.join("stderr.txt")).unwrap();
    assert!(!err.contains("abcdefghijklmnopqrstuv"), "{err}");
    assert_eq!(
        std::fs::read_to_string(a.join("snapshot-before.txt")).unwrap(),
        "tree of com.apple.iCal"
    );
    assert!(dir.join(rundir::RESULTS).is_file());
    assert_eq!(
        std::fs::read_to_string(dir.join(rundir::TASKS_COPY)).unwrap(),
        TAGGED
    );
    // A second run into the same directory is refused without --resume.
    let o = opts(&tmp.path().join("tagged.yaml"), &[]);
    let s = cli::setup(&o).unwrap();
    let again = cli::run_into_dir(
        RunRequest {
            setup: &s,
            opts: &o,
            run_dir: &dir,
            resume: false,
            parent: None,
            out: None,
        },
        &mut all_ok(),
        &mut |_| {},
    );
    assert!(again.unwrap_err().contains("--resume"));
    // With it, nothing is run again.
    let mut host = all_ok();
    let r = cli::run_into_dir(
        RunRequest {
            setup: &s,
            opts: &o,
            run_dir: &dir,
            resume: true,
            parent: None,
            out: None,
        },
        &mut host,
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(r.runs.len(), 3);
    assert!(!host.log.iter().any(|l| l.starts_with("start")));
    assert!(rundir::audit(&dir).is_empty(), "{:?}", rundir::audit(&dir));
}

#[test]
fn a_refused_run_makes_no_directory() {
    let tmp = tempfile::tempdir().unwrap();
    let tasks = tmp.path().join("t.yaml");
    std::fs::write(&tasks, TAGGED).unwrap();
    let mut o = opts(&tasks, &[]);
    o.options.retain(|(k, _)| k != "i-am-at-the-keyboard");
    let s = cli::setup(&o).unwrap();
    let dir = tmp.path().join("never");
    let e = cli::run_into_dir(
        RunRequest {
            setup: &s,
            opts: &o,
            run_dir: &dir,
            resume: false,
            parent: None,
            out: None,
        },
        &mut all_ok(),
        &mut |_| {},
    )
    .unwrap_err();
    assert!(e.contains("--i-am-at-the-keyboard"), "{e}");
    assert!(!dir.exists());
}

#[test]
fn audit_finds_each_kind_of_problem() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = run_dir(tmp.path(), "a", &mut all_ok(), &[]);
    assert!(rundir::audit(&dir).is_empty());
    let has = |needle: &str| {
        let p = rundir::audit(&dir);
        assert!(p.iter().any(|x| x.contains(needle)), "{needle}: {p:?}");
    };

    // A changed task copy.
    std::fs::write(
        dir.join(rundir::TASKS_COPY),
        format!("{TAGGED}\n# edited\n"),
    )
    .unwrap();
    has("SHA-256");
    std::fs::write(dir.join(rundir::TASKS_COPY), TAGGED).unwrap();

    // A missing artifact.
    let d = Loaded::read(&dir).unwrap();
    let a = dir.join(d.runs[0].artifacts.as_ref().unwrap());
    std::fs::remove_file(a.join("stdout.txt")).unwrap();
    has("stdout.txt is missing");

    // A run that started before its setup ended, and a success with no
    // false reading before the request.
    let runs = std::fs::read_to_string(dir.join(rundir::RUNS)).unwrap();
    let mut recs: Vec<RunRecord> = runs
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    recs[1].setup_end_ms = recs[1].agent_start_ms.map(|t| t + 5);
    recs[2].polls = vec![Poll {
        at_ms: recs[2].agent_start_ms.unwrap() + 10,
        holds: Some(true),
        unknown: false,
    }];
    recs[2].cost_usd = Some(5.0);
    let text: String = recs
        .iter()
        .map(|r| serde_json::to_string(r).unwrap() + "\n")
        .collect();
    std::fs::write(dir.join(rundir::RUNS), text).unwrap();
    has("before setup ended");
    has("false before the request");
    has("over the budget");

    // No manifest at all.
    std::fs::remove_file(dir.join(rundir::MANIFEST)).unwrap();
    has("manifest.json");
}

#[test]
fn triage_diff_and_rerun_between_two_run_directories() {
    let tmp = tempfile::tempdir().unwrap();
    // A: alpha fails; B: gamma fails.
    let mut ha = all_ok().behave("alpha", Behaviour::default());
    let a = run_dir(tmp.path(), "a", &mut ha, &[]);
    let mut hb = all_ok().behave("gamma", Behaviour::default());
    let b = run_dir(tmp.path(), "b", &mut hb, &["--label", "other"]);
    let (la, lb) = (Loaded::read(&a).unwrap(), Loaded::read(&b).unwrap());

    let t = rundir::triage(&la, Some(&lb));
    assert!(t.contains("| timeout | 1 |"), "{t}");
    assert!(t.contains("| known_command | 1 |"), "{t}");
    let a_won = t.split("## external passed, other failed").nth(1).unwrap();
    assert!(a_won.contains("`gamma`"), "{t}");
    let b_won = t.split("## other passed, external failed").nth(1).unwrap();
    assert!(b_won.contains("`alpha`"), "{t}");
    assert!(t.contains("artifacts/alpha-1"), "{t}");

    let diff = rundir::diff_tasks(&la.runs, &lb.runs);
    assert_eq!(diff["alpha"].0, rundir::Change::Fixed);
    assert_eq!(diff["gamma"].0, rundir::Change::Regressed);
    assert_eq!(diff["beta"].0, rundir::Change::StillPassing);
    let md = rundir::diff(&la, &lb);
    assert!(
        md.contains("- fixed: 1") && md.contains("- regressed: 1"),
        "{md}"
    );

    // Rerun of A's failures: same task copy, only the failed id, the
    // parent's options without the one-off flags.
    let ro = cli::rerun_opts(&la, true, &Opts::default()).unwrap();
    assert_eq!(ro.get("only"), Some("alpha"));
    assert_eq!(ro.get("agent"), Some("external"));
    assert!(!ro.flag("i-am-at-the-keyboard"));
    assert!(ro.get("tasks").unwrap().ends_with(rundir::TASKS_COPY));
    // Switching the agent drops the external command.
    let extra = Opts::parse(["--agent", "reflex"].map(String::from)).unwrap();
    let ro2 = cli::rerun_opts(&la, true, &extra).unwrap();
    assert_eq!(ro2.get("agent"), Some("reflex"));
    assert_eq!(ro2.get("external-cmd"), None);
    assert!(cli::rerun_opts(&la, false, &Opts::default()).is_err());

    // The rerun itself, into a new directory with its parent recorded.
    let mut ro = ro;
    ro.options.push(("i-am-at-the-keyboard".into(), None));
    let s = cli::setup(&ro).unwrap();
    let child = tmp.path().join("child");
    let r = cli::run_into_dir(
        RunRequest {
            setup: &s,
            opts: &ro,
            run_dir: &child,
            resume: false,
            parent: Some(la.name()),
            out: None,
        },
        &mut all_ok(),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(r.runs.len(), 1);
    let lc = Loaded::read(&child).unwrap();
    assert_eq!(lc.manifest.parent, Some(la.name()));
    assert_eq!(lc.manifest.tasks_sha256, la.manifest.tasks_sha256);
}

#[test]
fn exported_cases_load_back() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = run_dir(tmp.path(), "a", &mut all_ok(), &[]);
    let out = tmp.path().join("cases");
    let d = Loaded::read(&dir).unwrap();
    assert_eq!(rundir::export_cases(&d, &out).unwrap(), 3);
    let cases = rundir::load_cases(&out).unwrap();
    assert_eq!(cases.len(), 3);
    let g = cases.iter().find(|c| c.task == "gamma").unwrap();
    assert_eq!(g.area, Some(Area::Drag));
    assert!(g.files[0].path.starts_with("Bench box "));
    assert!(!g.files[0].path.contains("{mark}"));
    assert_eq!(
        g.before_snapshot.as_deref(),
        Some("tree of com.apple.finder")
    );
    assert!(g.outcome.success);
    let b = cases.iter().find(|c| c.task == "beta").unwrap();
    assert_eq!(b.expect_output.as_deref(), Some("(?i)\\bmonth\\b"));
    // A case of another schema is refused.
    let text = std::fs::read_to_string(out.join(format!("{}.json", g.id))).unwrap();
    std::fs::write(
        out.join("zz.json"),
        text.replace("\"schema\": 1", "\"schema\": 9"),
    )
    .unwrap();
    assert!(rundir::load_cases(&out).is_err());
}

fn tagged_rec(task: &str, area: Area, diff: u8, ok: bool) -> RunRecord {
    RunRecord {
        area: Some(area),
        difficulty: Some(diff),
        ..rec(
            task,
            Category::NeedsPlanning,
            ok,
            ok.then_some(2.0),
            Some(0.0),
        )
    }
}

#[test]
fn the_area_table_puts_the_biggest_external_lead_first() {
    let mut reflex = empty(AgentKind::Reflex);
    reflex.runs = vec![
        tagged_rec("d", Area::Drag, 3, false),
        tagged_rec("k", Area::KnownCommand, 1, true),
        tagged_rec("q", Area::Question, 2, true),
        tagged_rec("v", Area::VagueWording, 2, false),
    ];
    let mut ext = empty(AgentKind::External);
    ext.runs = vec![
        tagged_rec("d", Area::Drag, 3, true),
        tagged_rec("k", Area::KnownCommand, 1, false),
        tagged_rec("q", Area::Question, 2, true),
        tagged_rec("v", Area::VagueWording, 2, false),
    ];
    // Ties (vague_wording and question, both 0) keep the area order. Either order of files gives the same table: Reflex is the base.
    for files in [
        vec![
            ("r".to_owned(), reflex.clone()),
            ("e".to_owned(), ext.clone()),
        ],
        vec![
            ("e".to_owned(), ext.clone()),
            ("r".to_owned(), reflex.clone()),
        ],
    ] {
        let md = report(&files).unwrap();
        let at = |s: &str| md.find(s).unwrap_or_else(|| panic!("{s}: {md}"));
        assert!(md.contains("external minus reflex"), "{md}");
        assert!(
            md.contains("| drag | 0 of 1 (0.0%) | 1 of 1 (100.0%) | +100.0 |"),
            "{md}"
        );
        assert!(at("| drag |") < at("| vague_wording |"));
        assert!(at("| vague_wording |") < at("| question |"));
        assert!(at("| question |") < at("| known_command |"));
        assert!(md.contains("| known_command | 1 of 1 (100.0%) | 0 of 1 (0.0%) | -100.0 |"));
        // By difficulty: 2 is one of two for each.
        assert!(md.contains("### By difficulty"), "{md}");
        let by_d = md.split("### By difficulty").nth(1).unwrap();
        assert!(by_d.contains("| 2 | 1 of 2 (50.0%)"), "{md}");
    }
    // One file: the weakest area first.
    let md = report(&[("r".into(), reflex)]).unwrap();
    let w = md
        .split("### By area (weakest first; judged runs only)")
        .nth(1)
        .unwrap();
    assert!(w.find("| drag |").unwrap() < w.find("| known_command |").unwrap());
}

#[test]
fn a_report_of_run_directories_shows_no_absolute_path() {
    let tmp = tempfile::tempdir().unwrap();
    let a = run_dir(tmp.path(), "a", &mut all_ok(), &[]);
    let md = cli::report(std::slice::from_ref(&a)).unwrap();
    let abs = tmp.path().canonicalize().unwrap();
    for p in [tmp.path(), abs.as_path()] {
        assert!(!md.contains(&p.display().to_string()), "{md}");
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| "/nonexistent-home".into());
    assert!(!md.contains(&home), "{md}");
    assert!(md.contains("### By area"), "{md}");
    // Triage and diff print shortened paths as well.
    let d = Loaded::read(&a).unwrap();
    let t = rundir::triage(&d, None) + &rundir::diff(&d, &d);
    assert!(!t.contains(&tmp.path().display().to_string()), "{t}");
}

#[test]
fn the_hundred_tasks_plan_cleanly() {
    let f = CompareFile::parse(reflex_bench::compare::tasks::HUNDRED).unwrap();
    let mut c = RunConfig::new(AgentKind::External);
    c.tasks_name = reflex_bench::compare::tasks::HUNDRED_NAME.into();
    let plan = reflex_bench::compare::run::plan(&f, &c);
    assert!(plan.contains("100"), "{plan}");
    for t in &f.tasks {
        assert!(plan.contains(&t.id), "{}", t.id);
    }
}

// ---------------------------------------------------------------- after the first real run

#[test]
fn repeated_setup_failures_skip_the_rest_of_that_app_only() {
    // Five Notes tasks whose setup fails, a Calendar task, then more Notes.
    let mut yaml = String::from("tasks:\n");
    for i in 0..7 {
        yaml.push_str(&format!(
            "  - id: n{i}\n    app: com.apple.Notes\n    category: no_model\n    request: \"n{i} Bench {{mark}}\"\n    setup:\n      - new_note: \"Bench n{i} setup\"\n    check: 'value(role=TextArea) contains \"n{i} {{mark}}\"'\n    cleanup:\n      - wait_ms: 0\n"
        ));
        if i == 2 {
            yaml.push_str("  - id: cal\n    app: com.apple.iCal\n    category: no_model\n    request: \"cal Bench {mark}\"\n    setup:\n      - wait_ms: 1\n    check: 'value(role=RadioButton, id=week-button) == \"cal {mark}\"'\n    cleanup:\n      - wait_ms: 0\n");
        }
    }
    let f = CompareFile::parse(&yaml).unwrap();
    let mut host = FakeHost::default().behave("cal", ok_quickly());
    for i in 0..7 {
        host = host.behave(
            &format!("n{i} setup"),
            Behaviour {
                setup_fails: true,
                ..Behaviour::default()
            },
        );
    }
    let c = config(AgentKind::Reflex);
    let r = run(&f, &c, &mut host, empty(c.agent), None, &mut |_| {}).unwrap();
    assert_eq!(r.runs.len(), 8, "every task has a record");
    assert_eq!(r.stopped, None);
    let kind = |id: &str| r.runs.iter().find(|x| x.task == id).unwrap().failure;
    for i in 0..APP_SETUP_FAILURES {
        assert_eq!(
            kind(&format!("n{i}")),
            Some(FailureKind::SetupFailed),
            "n{i}"
        );
    }
    assert_eq!(kind("n5"), Some(FailureKind::SkippedAppUnavailable));
    assert_eq!(kind("n6"), Some(FailureKind::SkippedAppUnavailable));
    // The failed step and its error are in the record.
    let n1 = r.runs.iter().find(|x| x.task == "n1").unwrap();
    assert!(
        n1.setup_error
            .as_deref()
            .is_some_and(|e| e.contains("step failed")),
        "{:?}",
        n1.setup_error
    );
    assert!(r.runs.iter().find(|x| x.task == "cal").unwrap().success);
    assert!(
        !host.log.iter().any(|l| l.contains("n6 setup")),
        "skipped tasks run nothing"
    );
    assert!(r
        .left_for_human
        .iter()
        .any(|l| l.contains("com.apple.Notes: setup failed 5 times")));
    assert_eq!(
        r.left_for_human
            .iter()
            .filter(|l| l.contains("setup failed: ") && l.contains("; what it made"))
            .count(),
        5
    );
}

#[test]
fn an_unknown_check_is_told_apart_from_a_false_one() {
    let c = config(AgentKind::Reflex);
    // Unknown before the request: not sent.
    let mut host = FakeHost::default().behave(
        "alpha",
        Behaviour {
            unknown: Some(Unknown::Before),
            ..ok_quickly()
        },
    );
    let r = go(&mut host, &c).unwrap();
    let a = &r.runs[0];
    assert_eq!(a.failure, Some(FailureKind::CheckUnknown));
    assert!(!host.log.iter().any(|l| l.starts_with("start alpha")));
    assert_eq!(a.polls.len(), reflex_bench::compare::run::BEFORE_TRIES);
    assert!(a.polls.iter().all(|p| p.unknown && p.holds.is_none()));

    // Unknown on every reading after the start: check_unknown, not a
    // timeout.
    let mut host = FakeHost::default().behave(
        "alpha",
        Behaviour {
            unknown: Some(Unknown::After),
            ..Behaviour::default()
        },
    );
    let r = go(&mut host, &c).unwrap();
    let a = &r.runs[0];
    assert_eq!(a.failure, Some(FailureKind::CheckUnknown));
    assert!(host.log.iter().any(|l| l.starts_with("start alpha")));
    assert_eq!(a.polls[0].holds, Some(false), "known false before");
    assert!(a.polls[1..].iter().all(|p| p.unknown));
    // In the results file the flag is written only when set.
    let line = serde_json::to_string(&a.polls[0]).unwrap();
    assert!(!line.contains("unknown"), "{line}");

    // The report counts it as not judged.
    let mut res = empty(AgentKind::Reflex);
    res.runs = vec![
        a.clone(),
        rec("x", Category::NoModel, true, Some(1.0), Some(0.0)),
        rec("y", Category::NoModel, false, None, Some(0.0)),
    ];
    let md = report(&[("r".into(), res)]).unwrap();
    assert!(md.contains("| success | 1 of 3 (33.3%) |"), "{md}");
    assert!(
        md.contains("| success, judged runs only | 1 of 2 (50.0%) |"),
        "{md}"
    );
    assert!(
        md.contains("| not judged (say nothing about the agent) | check_unknown 1 |"),
        "{md}"
    );
}

#[test]
fn check_tasks_finds_bad_checks_without_starting_an_agent() {
    let mut host = FakeHost::default().behave(
        "alpha",
        Behaviour {
            true_before: true,
            ..Behaviour::default()
        },
    );
    let mut c = config(AgentKind::Reflex);
    c.at_keyboard = false;
    assert!(check_tasks(&tagged(), &c, &mut host, &mut |_| {})
        .unwrap_err()
        .contains("--i-am-at-the-keyboard"));
    assert!(host.log.is_empty());
    c.at_keyboard = true;
    let found = check_tasks(&tagged(), &c, &mut host, &mut |_| {}).unwrap();
    let by = |id: &str| found.iter().find(|x| x.task == id).unwrap().outcome.clone();
    assert_eq!(by("alpha"), PreCheck::AlreadyTrue);
    assert_eq!(by("beta"), PreCheck::AnswerOnly);
    assert_eq!(by("gamma"), PreCheck::FalseBefore);
    assert!(!host.log.iter().any(|l| l.starts_with("start")));
    assert!(
        host.log.iter().any(|l| l.contains("remove bench path")),
        "cleanup ran"
    );
    let md = check_tasks_report(&found);
    assert!(md.contains("1 problem(s) in 3 task(s)"), "{md}");
    assert!(md.find("`alpha`").unwrap() < md.find("`beta`").unwrap());

    // An unknown check and a failed setup are problems too.
    let mut host = FakeHost::default()
        .behave(
            "alpha",
            Behaviour {
                unknown: Some(Unknown::Before),
                ..Behaviour::default()
            },
        )
        .behave(
            "Bench box",
            Behaviour {
                setup_fails: true,
                ..Behaviour::default()
            },
        );
    let found = check_tasks(&tagged(), &c, &mut host, &mut |_| {}).unwrap();
    assert_eq!(found[0].outcome, PreCheck::Unknown);
    assert!(
        matches!(found[2].outcome, PreCheck::SetupFailed(_)),
        "{:?}",
        found[2]
    );
}

#[test]
fn reflex_args_reach_every_reflex_run_and_secrets_are_masked() {
    let tmp = tempfile::tempdir().unwrap();
    let tasks = tmp.path().join("t.yaml");
    std::fs::write(&tasks, TAGGED).unwrap();
    let o = Opts::parse(
        [
            "--agent",
            "reflex",
            "--reflex-args",
            "--no-learn",
            "--tasks",
        ]
        .map(String::from)
        .into_iter()
        .chain([tasks.display().to_string()]),
    )
    .unwrap();
    let s = cli::setup(&o).unwrap();
    assert_eq!(
        s.agent.as_deref().unwrap(),
        ["reflex", "run", "--real", "--no-learn", "{request}"]
    );
    assert_eq!(s.reflex_args, vec!["--no-learn"]);

    // A secret in a command is masked in the manifest, results and args;
    // a rerun then asks for the command again.
    let mut host = all_ok();
    let dir = run_dir(
        tmp.path(),
        "a",
        &mut host,
        &[
            "--external-cmd",
            "freefall --token abcdefgh12345678 {request}",
        ],
    );
    let manifest = std::fs::read_to_string(dir.join(rundir::MANIFEST)).unwrap();
    let results = std::fs::read_to_string(dir.join(rundir::RESULTS)).unwrap();
    for text in [&manifest, &results] {
        assert!(!text.contains("abcdefgh12345678"), "{text}");
    }
    let d = Loaded::read(&dir).unwrap();
    assert_eq!(d.manifest.agent_command[2], "***");
    let e = cli::rerun_opts(
        &d,
        false,
        &Opts::parse(["--only", "alpha"].map(String::from)).unwrap(),
    )
    .unwrap_err();
    assert!(e.contains("--external-cmd"), "{e}");
    let again =
        Opts::parse(["--only", "alpha", "--external-cmd", "freefall {request}"].map(String::from))
            .unwrap();
    assert!(cli::rerun_opts(&d, false, &again).is_ok());

    // Owner-only permissions.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(&dir.join(rundir::ARTIFACTS)), 0o700);
        for f in [
            rundir::MANIFEST,
            rundir::RUNS,
            rundir::RESULTS,
            rundir::TASKS_COPY,
        ] {
            assert_eq!(mode(&dir.join(f)), 0o600, "{f}");
        }
        let art = dir.join(d.runs[0].artifacts.as_ref().unwrap());
        assert_eq!(mode(&art), 0o700);
        assert_eq!(mode(&art.join("stdout.txt")), 0o600);
    }
}

// ---------------------------------------------------------------- fixed setup steps

/// A task whose setup waits for a predicate, and an unverifiable one.
const WAITS: &str = r#"
tasks:
  - id: ready
    app: com.apple.Notes
    category: no_model
    request: "ready Bench {mark}"
    setup:
      - open: com.apple.Notes
      - wait_until: { check: 'exists(title="Warm window")', timeout_ms: 2000 }
    check: 'value(role=TextArea) contains "ready {mark}"'
    cleanup:
      - wait_ms: 0
  - id: cold
    app: com.apple.Notes
    category: no_model
    request: "cold Bench {mark}"
    setup:
      - wait_until: { check: 'exists(title="Chilly window")', timeout_ms: 2000 }
    check: 'value(role=TextArea) contains "cold {mark}"'
    cleanup:
      - wait_ms: 0
  - id: never
    app: com.apple.Notes
    category: no_model
    request: "never show the Bench popover"
    setup:
      - wait_ms: 0
    check: unverifiable
    excluded: the state shows in a popover, not the front window
    cleanup:
      - wait_ms: 0
"#;

#[test]
fn wait_until_waits_for_its_predicate_or_fails_the_setup() {
    let f = CompareFile::parse(WAITS).unwrap();
    let ready = Behaviour {
        true_before: true,
        ..Behaviour::default()
    };
    // The warm window is there at once; the chilly one never comes.
    let mut host = FakeHost::default()
        .behave("Warm window", ready)
        .behave("ready", ok_quickly())
        .behave("cold", ok_quickly());
    let c = config(AgentKind::Reflex);
    let r = run(&f, &c, &mut host, empty(c.agent), None, &mut |_| {}).unwrap();
    assert_eq!(r.runs.len(), 2, "the unverifiable task is never run");
    let by = |id: &str| r.runs.iter().find(|x| x.task == id).unwrap();
    assert!(by("ready").success, "{:?}", by("ready"));
    assert_eq!(by("cold").failure, Some(FailureKind::SetupFailed));
    assert!(
        !host.log.iter().any(|l| l.contains("cold Bench")),
        "never sent"
    );
    // The wait is a check on the host, never a step.
    assert!(!host.log.iter().any(|l| l.starts_with("step wait until")));
    let waited = host
        .log
        .iter()
        .filter(|l| *l == "check com.apple.Notes")
        .count();
    assert!(waited > 2, "{waited}");

    // The plan names the excluded task and why.
    let plan = reflex_bench::compare::run::plan(&f, &c);
    assert!(
        plan.contains("never: the state shows in a popover"),
        "{plan}"
    );
}

#[test]
fn check_tasks_ends_with_a_summary_line() {
    let f = CompareFile::parse(WAITS).unwrap();
    let mut host = FakeHost::default().behave(
        "Warm window",
        Behaviour {
            true_before: true,
            ..Behaviour::default()
        },
    );
    let c = config(AgentKind::Reflex);
    let found = check_tasks(&f, &c, &mut host, &mut |_| {}).unwrap();
    assert_eq!(found.len(), 2);
    let line = check_tasks_summary(&found, &f);
    assert_eq!(
        line,
        "check-tasks: 2 task(s): 1 false before (good), 0 answer only, 0 already true, \
         0 unknown, 0 error, 1 setup failed; 0 cleanup(s) failed; 1 excluded as unverifiable"
    );
}

#[test]
fn an_obsidian_note_opens_by_link_with_its_path_encoded() {
    let link = reflex_bench::compare::process::obsidian_link(Path::new("/b/Bench vault/a&b é.md"));
    assert_eq!(
        link,
        "obsidian://open?path=/b/Bench%20vault/a%26b%20%C3%A9.md"
    );
}

#[test]
fn a_check_that_fails_before_the_request_is_read_again() {
    // TextEdit not answering at first (run 2): two failed readings, then a
    // decided one, and the run goes ahead.
    let slow = Behaviour {
        errors_before: 2,
        ..ok_quickly()
    };
    let mut host = FakeHost::default()
        .behave("alpha", slow)
        .behave("beta", ok_quickly());
    let c = config(AgentKind::Reflex);
    let r = go(&mut host, &c).unwrap();
    let alpha = r.runs.iter().find(|x| x.task == "alpha").unwrap();
    assert!(alpha.success, "{alpha:?}");
    // Failing every time it is tried: check_error, never sent.
    let stuck = Behaviour {
        errors_before: u32::MAX,
        ..ok_quickly()
    };
    let mut host = FakeHost::default()
        .behave("alpha", stuck)
        .behave("beta", ok_quickly());
    let r = go(&mut host, &c).unwrap();
    let alpha = r.runs.iter().find(|x| x.task == "alpha").unwrap();
    assert_eq!(alpha.failure, Some(FailureKind::CheckError));
    assert_eq!(alpha.polls.len(), reflex_bench::compare::run::BEFORE_TRIES);
    assert!(!host.log.iter().any(|l| l.starts_with("start alpha")));
}

// ---------------------------------------------------------------- the same ground for both agents

use reflex_bench::compare::baseline::{self as base, BASELINE, BASELINE_WAIT, TIDY};
use reflex_bench::compare::run::{run_pair, Lane};
use std::cell::RefCell;
use std::rc::Rc;

#[test]
fn every_task_run_starts_from_the_baseline_and_records_its_fingerprint() {
    let mut host = FakeHost {
        foreign_docs: 1,
        ..FakeHost::default()
    }
    .behave("alpha", ok_quickly())
    .behave("beta", ok_quickly());
    let mut c = config(AgentKind::Reflex);
    c.baseline = true;
    let r = go(&mut host, &c).unwrap();
    assert!(r.runs.iter().all(|x| x.success), "{:?}", r.runs);
    // The baseline steps, in order, come before each task's setup.
    let base_lines: Vec<String> = BASELINE
        .iter()
        .map(|s| format!("base {}", s.describe()))
        .collect();
    for first_setup in ["step open -b com.apple.Notes", "step wait 10 ms"] {
        let at = host.log.iter().position(|l| l == first_setup).unwrap();
        let before: Vec<&String> = host.log[..at]
            .iter()
            .rev()
            .filter(|l| l.starts_with("base "))
            .take(BASELINE.len())
            .collect();
        let before: Vec<&String> = before.into_iter().rev().collect();
        assert_eq!(
            before,
            base_lines.iter().collect::<Vec<_>>(),
            "{first_setup}"
        );
    }
    for x in &r.runs {
        let fp = x.fingerprint.as_ref().expect("a fingerprint after setup");
        assert_eq!(fp.front.as_deref(), Some("com.apple.finder"));
    }
    // A document that is not the bench's is reported once, never closed.
    let notes = r
        .left_for_human
        .iter()
        .filter(|l| l.contains("not the bench's"))
        .count();
    assert_eq!(notes, 1);
    // Notes, Calendar and Obsidian are never quit; tidy only hides two.
    assert!(BASELINE.contains(&BaseStep::HideApps));
    assert!(BASELINE.contains(&BaseStep::LeaveFullScreen));
    assert!(BASELINE.contains(&BaseStep::ClearNotesSearch));
    assert_eq!(TIDY, BASELINE);
    assert!(!BASELINE.contains(&BaseStep::StopTextEdit));
    let mut host = FakeHost::default();
    base::apply(&mut host, &TIDY, Duration::from_millis(250)).unwrap();
    assert!(host
        .log
        .iter()
        .any(|l| l == "base hide Notes, Calendar and Obsidian"));
    assert!(!host
        .log
        .iter()
        .any(|l| l.contains("quit") && (l.contains("Notes") || l.contains("Calendar"))));
}

#[test]
fn a_baseline_that_does_not_hold_fails_the_setup_and_the_run_goes_on() {
    let mut host = FakeHost {
        baseline_stuck: true,
        ..FakeHost::default()
    }
    .behave("alpha", ok_quickly())
    .behave("beta", ok_quickly());
    let mut c = config(AgentKind::Reflex);
    c.baseline = true;
    let r = go(&mut host, &c).unwrap();
    assert_eq!(r.runs.len(), 2, "the run went on");
    for x in &r.runs {
        assert_eq!(x.failure, Some(FailureKind::SetupFailed));
        assert!(x
            .baseline_error
            .as_deref()
            .unwrap()
            .contains("com.apple.TextEdit is in front"));
    }
    assert!(host.clock >= BASELINE_WAIT, "bounded, and waited for");
    assert!(!host.log.iter().any(|l| l.starts_with("start ")));
    assert!(r
        .left_for_human
        .iter()
        .any(|l| l.contains("setup failed: baseline did not hold")));
}

/// Forwards to a fake host and writes who started what into a shared log.
struct Tap {
    host: FakeHost,
    who: &'static str,
    starts: Rc<RefCell<Vec<String>>>,
}

impl Host for Tap {
    fn now(&self) -> Duration {
        self.host.now()
    }
    fn unix_ms(&self) -> u64 {
        self.host.unix_ms()
    }
    fn sleep(&mut self, d: Duration) {
        self.host.sleep(d)
    }
    fn start_agent(&mut self, request: &str) -> Result<(), String> {
        let task = request.split_whitespace().next().unwrap_or("");
        self.starts
            .borrow_mut()
            .push(format!("{} {task}", self.who));
        self.host.start_agent(request)
    }
    fn agent_status(&mut self) -> AgentStatus {
        self.host.agent_status()
    }
    fn stop_agent(&mut self) {
        self.host.stop_agent()
    }
    fn check(&mut self, app: &str, predicate: &str) -> Result<Option<bool>, String> {
        self.host.check(app, predicate)
    }
    fn step(&mut self, step: &Step) -> Result<(), String> {
        self.host.step(step)
    }
    fn reflex_spend(&mut self, from: u64, to: u64) -> Result<f64, String> {
        self.host.reflex_spend(from, to)
    }
    fn take_output(&mut self) -> AgentOutput {
        self.host.take_output()
    }
    fn base_step(&mut self, step: BaseStep) -> Result<Vec<String>, String> {
        self.host.base_step(step)
    }
    fn fingerprint(&mut self) -> Result<Fingerprint, String> {
        self.host.fingerprint()
    }
}

fn tap(who: &'static str, starts: &Rc<RefCell<Vec<String>>>, spend: f64) -> Tap {
    let b = Behaviour {
        spend,
        ..ok_quickly()
    };
    Tap {
        host: FakeHost::default().behave("alpha", b).behave("beta", b),
        who,
        starts: starts.clone(),
    }
}

#[test]
fn interleaved_agents_take_turns_and_alternate_who_goes_first() {
    let f = file();
    let starts = Rc::new(RefCell::new(Vec::new()));
    let (mut ha, mut hb) = (tap("R", &starts, 0.0), tap("E", &starts, 0.0));
    let mut ca = config(AgentKind::Reflex);
    let mut cb = config(AgentKind::External);
    for c in [&mut ca, &mut cb] {
        c.baseline = true;
        c.repeats = 2;
        c.budget_usd = 1.0;
    }
    cb.external_cost_usd = Some(0.01);
    let (mut fa, mut fb) = (|_: &CompareResults| {}, |_: &CompareResults| {});
    let [ra, rb] = run_pair(
        &f,
        [
            Lane::new(&ca, &mut ha, empty(ca.agent), None, &mut fa, 2),
            Lane::new(&cb, &mut hb, empty(cb.agent), None, &mut fb, 2),
        ],
    )
    .unwrap();
    assert_eq!(
        *starts.borrow(),
        ["R alpha", "E alpha", "E beta", "R beta", "R alpha", "E alpha", "E beta", "R beta"]
    );
    assert_eq!((ra.runs.len(), rb.runs.len()), (4, 4));
    assert!(ra.runs.iter().chain(&rb.runs).all(|x| x.success));
    // Each agent's runs come from the baseline, with a fingerprint.
    assert!(ra.runs.iter().all(|x| x.fingerprint.is_some()));
    assert!(
        ha.host
            .log
            .iter()
            .filter(|l| l.starts_with("base "))
            .count()
            >= 4 * 6
    );

    // The budget is shared: one lane's stop stops both.
    let starts = Rc::new(RefCell::new(Vec::new()));
    let (mut ha, mut hb) = (tap("R", &starts, 0.01), tap("E", &starts, 0.0));
    for c in [&mut ca, &mut cb] {
        c.budget_usd = 0.025;
    }
    let [ra, rb] = run_pair(
        &f,
        [
            Lane::new(&ca, &mut ha, empty(ca.agent), None, &mut fa, 2),
            Lane::new(&cb, &mut hb, empty(cb.agent), None, &mut fb, 2),
        ],
    )
    .unwrap();
    assert_eq!(*starts.borrow(), ["R alpha", "E alpha"]);
    assert_eq!(ra.stopped, Some(StopReason::Budget));
    assert_eq!(rb.stopped, Some(StopReason::Budget));

    // Without the baseline an interleaved run is refused.
    cb.baseline = false;
    let e = run_pair(
        &f,
        [
            Lane::new(&ca, &mut ha, empty(ca.agent), None, &mut fa, 2),
            Lane::new(&cb, &mut hb, empty(cb.agent), None, &mut fb, 2),
        ],
    )
    .err()
    .unwrap();
    assert!(e.contains("baseline"), "{e}");
}

#[test]
fn audit_of_two_run_directories_shows_where_the_start_differs() {
    let tmp = tempfile::tempdir().unwrap();
    let a = run_dir(tmp.path(), "a", &mut all_ok(), &[]);
    let b = run_dir(tmp.path(), "b", &mut all_ok(), &[]);
    let mut stray = all_ok();
    stray.bench_entry = Some("Bench stray".into());
    let c = run_dir(tmp.path(), "c", &mut stray, &[]);
    let (a, b, c) = (
        Loaded::read(&a).unwrap(),
        Loaded::read(&b).unwrap(),
        Loaded::read(&c).unwrap(),
    );
    assert!(a.runs.iter().all(|r| r.fingerprint.is_some()));
    assert!(rundir::start_differences(&a, &b).is_empty());
    let d = rundir::start_differences(&a, &c);
    assert_eq!(d.len(), 3, "{d:?}");
    assert!(d[0].contains("Bench stray"), "{d:?}");

    // A run whose setup failed on one side never started: it keeps a
    // fingerprint for the human, and the audit leaves it out.
    let mut broken = all_ok().behave(
        "Bench box",
        Behaviour {
            setup_fails: true,
            ..ok_quickly()
        },
    );
    let e = Loaded::read(&run_dir(tmp.path(), "e", &mut broken, &[])).unwrap();
    let failed = e.runs.iter().find(|r| r.task == "gamma").unwrap();
    assert_eq!(failed.failure, Some(FailureKind::SetupFailed));
    assert!(failed.fingerprint.is_some());
    assert!(rundir::start_differences(&a, &e).is_empty());
    assert!(rundir::start_differences(&e, &a).is_empty());
}

#[test]
fn agents_option_makes_two_option_sets() {
    let p = |a: &[&str]| cli::pair_opts(&Opts::parse(a.iter().map(|x| (*x).to_owned())).unwrap());
    let [a, b] = p(&["--agents", "reflex,external", "--budget-usd", "1"])
        .unwrap()
        .unwrap();
    assert_eq!(a.get("agent"), Some("reflex"));
    assert_eq!(b.get("agent"), Some("external"));
    assert_eq!(b.get("budget-usd"), Some("1"));
    assert!(a.get("agents").is_none());
    assert!(p(&["--agent", "reflex"]).unwrap().is_none());
    // `--label` names the external agent: the Reflex side keeps its own
    // name.
    let [r, x] = p(&["--agents", "external,reflex", "--label", "freefall abc"])
        .unwrap()
        .unwrap();
    assert_eq!(x.get("agent"), Some("reflex"));
    assert_eq!(x.get("label"), None);
    assert_eq!(r.get("label"), Some("freefall abc"));
    for bad in [
        &["--agents", "reflex"][..],
        &["--agents", "reflex,reflex"],
        &["--agents", "reflex,external", "--agent", "reflex"],
        &["--agents", "reflex,nobody"],
    ] {
        assert!(p(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn the_external_reset_runs_before_every_external_task_and_its_status_is_kept() {
    let mut c = config(AgentKind::External);
    c.baseline = true;
    c.external_cost_usd = Some(0.01);
    let mut host = FakeHost {
        reset: Some(0),
        ..FakeHost::default()
    }
    .behave("alpha", ok_quickly())
    .behave("beta", ok_quickly());
    let r = go(&mut host, &c).unwrap();
    assert!(r.runs.iter().all(|x| x.success));
    assert_eq!(
        host.log.iter().filter(|l| *l == "reset external").count(),
        2
    );
    // After the baseline, before the task's own setup.
    let reset = host.log.iter().position(|l| l == "reset external").unwrap();
    let setup = host
        .log
        .iter()
        .position(|l| l == "step open -b com.apple.Notes")
        .unwrap();
    let base = host
        .log
        .iter()
        .position(|l| l.starts_with("base "))
        .unwrap();
    assert!(base < reset && reset < setup);
    for x in &r.runs {
        assert_eq!(x.fingerprint.as_ref().unwrap().external_reset, Some(0));
    }
    // A failing reset: setup_failed, never sent.
    let mut host = FakeHost {
        reset: Some(3),
        ..FakeHost::default()
    }
    .behave("alpha", ok_quickly())
    .behave("beta", ok_quickly());
    let r = go(&mut host, &c).unwrap();
    assert!(r
        .runs
        .iter()
        .all(|x| x.failure == Some(FailureKind::SetupFailed)));
    assert!(r.runs[0]
        .baseline_error
        .as_deref()
        .unwrap()
        .contains("exited with 3"));
    assert!(!host.log.iter().any(|l| l.starts_with("start ")));
    // Reflex's runs never run it, and its status does not make two
    // agents' starts differ.
    let mut c = config(AgentKind::Reflex);
    c.baseline = true;
    let mut host = FakeHost {
        reset: Some(0),
        ..FakeHost::default()
    }
    .behave("alpha", ok_quickly());
    go(&mut host, &c).unwrap();
    assert!(!host.log.iter().any(|l| l == "reset external"));
    let a = Fingerprint::default();
    let b = Fingerprint {
        external_reset: Some(0),
        ..Fingerprint::default()
    };
    assert!(a.same_ground(&b));
}

#[test]
fn reflex_tokens_come_from_its_ledger_and_show_next_to_cost() {
    let ledger = "v1\t100\tclaude-haiku-5-5\t90\t4\t2362\t0\t121\t0.000356\n\
                  v1\t200\tclaude-haiku-5-5\t190\t4\t523\t1841\t195\t0.000182\n\
                  v1\t900\tclaude-haiku-5-5\t890\t1\t1\t1\t1\t0.000001\n\
                  damaged\n";
    let t = reflex_bench::compare::run::ledger_tokens(ledger, 100, 500);
    assert_eq!(
        t,
        Tokens {
            calls: 2,
            input: 8,
            cache_write: 2885,
            cache_read: 1841,
            output: 316
        }
    );
    let mut host = FakeHost::default().behave(
        "alpha",
        Behaviour {
            spend: 0.002,
            ..ok_quickly()
        },
    );
    let c = config(AgentKind::Reflex);
    let r = go(&mut host, &c).unwrap();
    assert_eq!(r.runs[0].tokens.unwrap().calls, 1);
    let md = report(&[("r.json".into(), r)]).unwrap();
    assert!(
        md.contains("| tokens | from its spend ledger: 1 call(s)"),
        "{md}"
    );
}

#[test]
fn kept_model_output_is_recorded_by_hash_and_triage_classifies_no_action_runs() {
    use reflex_bench::compare::modelout;
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let tasks = tmp.path().join("tagged.yaml");
    std::fs::write(&tasks, TAGGED).unwrap();
    let args = |keep: bool, agent: &str| {
        let mut v: Vec<String> = [
            "--agent",
            agent,
            "--external-cmd",
            "freefall-test {request}",
            "--external-cost-usd",
            "0.01",
            "--check-cmd",
            "checker {app} {predicate}",
            "--i-am-at-the-keyboard",
            "--budget-usd",
            "1",
            "--timeout-s",
            "1",
            "--poll-ms",
            "250",
            "--settle-ms",
            "250",
        ]
        .map(String::from)
        .to_vec();
        v.push("--tasks".into());
        v.push(tasks.display().to_string());
        if keep {
            v.push("--keep-model-output".into());
        }
        Opts::parse(v).unwrap()
    };
    // Opt-in, and for Reflex only.
    assert!(
        !cli::setup(&args(false, "reflex"))
            .unwrap()
            .config
            .keep_model_output
    );
    assert!(
        !cli::setup(&args(true, "external"))
            .unwrap()
            .config
            .keep_model_output
    );
    let o = args(true, "reflex");
    let s = cli::setup(&o).unwrap();
    assert!(s.config.keep_model_output);
    assert!(
        s.config
            .agent_command
            .contains("--model-output-file {model_output}"),
        "{}",
        s.config.agent_command
    );
    let mut host = FakeHost {
        no_action: true,
        ..FakeHost::default()
    };
    let dir = tmp.path().join("kept");
    cli::run_into_dir(
        RunRequest {
            setup: &s,
            opts: &o,
            run_dir: &dir,
            resume: false,
            parent: None,
            out: None,
        },
        &mut host,
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(
        host.log
            .iter()
            .filter(|l| *l == "model output written")
            .count(),
        3
    );
    let d = Loaded::read(&dir).unwrap();
    for r in &d.runs {
        let m = r.model_output.as_ref().expect("model output recorded");
        assert!(m.present);
        assert!(!Path::new(&m.file).is_absolute());
        let p = dir.join(&m.file);
        let bytes = std::fs::read(&p).unwrap();
        assert_eq!(
            m.sha256.as_deref(),
            Some(modelout::sha256_hex(&bytes).as_str())
        );
        assert_eq!(m.bytes, Some(bytes.len() as u64));
        let folder = std::fs::metadata(p.parent().unwrap()).unwrap();
        assert_eq!(folder.permissions().mode() & 0o777, 0o700);
        let file = std::fs::metadata(&p).unwrap();
        assert_eq!(file.permissions().mode() & 0o777, 0o600);
    }
    // The text is not in the records.
    let runs = std::fs::read_to_string(dir.join(rundir::RUNS)).unwrap();
    assert!(!runs.contains("I see no Bench file"), "{runs}");
    let t = rundir::triage(&d, None);
    assert!(t.contains("### Proposed no action: 3 run(s)"), "{t}");
    for k in ["| bare done | 1 |", "| reply | 1 |", "| no plan ran | 1 |"] {
        assert!(t.contains(k), "{k}\n{t}");
    }
    assert!(!t.contains("I see no Bench file"), "{t}");
    let shown = rundir::triage_with(&d, None, true);
    assert!(shown.contains("I see no Bench file"), "{shown}");

    // A second attempt in the same folder gets a fresh name, and a file
    // changed after the run is not classified.
    let first = dir.join(&d.runs[0].model_output.as_ref().unwrap().file);
    std::fs::write(&first, "{\"truncated\":false,\"turns\":[]}\n").unwrap();
    let t = rundir::triage(&Loaded::read(&dir).unwrap(), None);
    assert!(
        t.contains("| model output file changed since the run | 1 |"),
        "{t}"
    );
    let mut sink = rundir::RunDir::create(&dir, true).unwrap();
    let (p, rel) = reflex_bench::compare::run::RunSink::model_output_path(
        &mut sink,
        &d.runs[0].task,
        d.runs[0].repeat,
    )
    .unwrap()
    .unwrap();
    assert!(rel.ends_with("model-output-2.json"), "{rel}");
    assert!(!p.exists());
}

#[test]
fn flaky_shows_tasks_that_flip_across_run_directories() {
    let tmp = tempfile::tempdir().unwrap();
    let a = run_dir(tmp.path(), "a", &mut all_ok(), &[]);
    // In b, alpha fails and gamma's setup fails (not judged).
    let mut host = all_ok().behave("alpha", Behaviour::default()).behave(
        "Bench box",
        Behaviour {
            setup_fails: true,
            ..ok_quickly()
        },
    );
    let b = run_dir(tmp.path(), "b", &mut host, &[]);
    let dirs = [Loaded::read(&a).unwrap(), Loaded::read(&b).unwrap()];
    let s = rundir::flaky(&dirs);
    assert!(s.contains("| `alpha` | P F | yes |"), "{s}");
    assert!(s.contains("| `gamma` | P n | |"), "{s}");
    assert!(s.contains("| `beta` | P P | |"), "{s}");
    // Flips first.
    assert!(s.find("`alpha`").unwrap() < s.find("`beta`").unwrap());
    assert!(
        s.contains("- external: 1 task(s) both passed and failed, 2 passed whenever judged, 0 failed whenever judged."),
        "{s}"
    );
}

#[test]
fn the_report_shows_the_median_over_tasks_both_passed_and_reflex_phases() {
    let tmp = tempfile::tempdir().unwrap();
    let a = run_dir(tmp.path(), "a", &mut all_ok(), &[]);
    let mut host = all_ok().behave("alpha", Behaviour::default());
    let b = run_dir(tmp.path(), "b", &mut host, &[]);
    let md = cli::report(&[a.clone(), b]).unwrap();
    assert!(
        md.contains("| median seconds, the 2 task(s) both passed |"),
        "{md}"
    );
    // No Reflex timing lines in an external agent's output: no section.
    assert!(!md.contains("own timings by phase"), "{md}");
    let d = Loaded::read(&a).unwrap();
    let mut t = reflex_bench::compare::timing::Timing::default();
    t.add("timing ms: match 2 pick 900 tree 100 first_byte 800 first_action 1000 goal 1500\nplan ms: turns 1 connect 10 rtt - turn 1 first_output 400 first_line 600 total 900\n");
    let files = [("a".to_owned(), d.results())];
    let md = reflex_bench::compare::report::report_with_extras(&files, &[], &[Some(t)]).unwrap();
    assert!(
        md.contains("| pick (model choice of a routine) | 900 (1) |"),
        "{md}"
    );
    assert!(md.contains("| passed runs with a plan | 1 |"), "{md}");
}
