//! `compare run` and `compare report` against a fake host: no process, no
//! real app, no clock but a virtual one.

use reflex_bench::compare::report::{report, Figures};
use reflex_bench::compare::run::{
    run, AgentKind, AgentStatus, CompareResults, FailureKind, Host, RunConfig, RunRecord,
    StopReason, SCHEMA,
};
use reflex_bench::compare::tasks::{Category, CompareFile, Step};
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
    fn check(&mut self, app: &str, predicate: &str) -> Result<bool, String> {
        self.log.push(format!("check {app}"));
        self.clock += self.check_cost;
        match self.current {
            Some((b, t0)) if !self.stopped => {
                Ok(b.true_after.is_some_and(|a| self.clock - t0 >= a))
            }
            _ => Ok(self.pending(predicate).true_before),
        }
    }
    fn step(&mut self, step: &Step) -> Result<(), String> {
        self.log.push(format!("step {}", step.describe("")));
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
}

/// Two tasks. Each task's setup and cleanup name the task so a behaviour
/// keyed by the task's word can make them fail.
const TWO: &str = r#"
tasks:
  - id: alpha
    app: com.apple.Notes
    category: no_model
    request: "alpha Bench {mark}"
    setup:
      - open: com.apple.Notes
      - reflex: "alpha setup"
    check: 'value(role=TextArea) contains "alpha {mark}"'
    cleanup:
      - reflex: "alpha cleanup"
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
    run(&file(), c, host, empty(c.agent), &mut |r| {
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
    assert_eq!(first[1], "step reflex run --real \"alpha setup\"");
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
fn a_failed_cleanup_or_an_unreadable_ledger_stops_the_run() {
    let mut host = FakeHost::default().behave("alpha", ok_quickly()).behave(
        "alpha cleanup",
        Behaviour {
            cleanup_fails: true,
            ..Behaviour::default()
        },
    );
    let mut c = config(AgentKind::Reflex);
    c.repeats = 3;
    let r = go(&mut host, &c).unwrap();
    assert_eq!(r.runs.len(), 1);
    assert!(!r.runs[0].cleanup_ok);
    assert_eq!(r.stopped, Some(StopReason::CleanupFailed));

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
    let r = run(&f, &c, &mut host, empty(c.agent), &mut |_| {}).unwrap();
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
