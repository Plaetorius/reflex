//! Tests for outcomes: the breakdown (real vs dry run, typed vs spoken),
//! dry runs never counted as failures or latency, top failing routines,
//! unmatched requests, recent failures, and old records without the fields.

use reflex_log::outcomes::{
    outcome_kind, recent_failures, render_failures, OutcomeReport, KNOWN_OUTCOMES, OTHER, UNKNOWN,
};
use reflex_log::tail::{tail, TailOptions};
use reflex_log::{render_text, LogOptions, Report, RequestLog, Store};
use reflex_types::{RequestRecord, RequestSource, Tier};
use serde_json::Value;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

/// A temp directory removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        static N: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "reflex-log-out-{}-{}-{name}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        TempDir(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const T0: u64 = 1_765_800_000_000;

struct R {
    id: &'static str,
    text: &'static str,
    routine: Option<&'static str>,
    source: Option<RequestSource>,
    dry: bool,
    ok: bool,
    done: Option<u64>,
    outcome: Option<&'static str>,
}

fn rec(r: &R, i: u64) -> RequestRecord {
    RequestRecord {
        request_id: r.id.into(),
        request: r.text.into(),
        tier: if r.routine.is_some() {
            Tier::Reflex
        } else {
            Tier::Plan
        },
        routine: r.routine.map(Into::into),
        app: None,
        route: r.routine.map(|x| format!("{x}#url")),
        request_end_unix_ms: T0 + i * 1000,
        first_action_unix_ms: r.done.map(|d| T0 + i * 1000 + d / 2),
        done_unix_ms: r.done.map(|d| T0 + i * 1000 + d),
        steps_run: 1,
        steps_skipped: 0,
        confirmations: 0,
        ok: r.ok,
        source: r.source,
        dry_run: r.dry,
        outcome: r.outcome.map(Into::into),
    }
}

/// Writes the known log; the last record is in the format from before the
/// fields (no source, dry_run or outcome).
fn known(dir: &TempDir) -> PathBuf {
    use RequestSource::{Spoken, Typed};
    let path = dir.0.join("logs").join("requests.jsonl");
    let log = RequestLog::open(&path, LogOptions::default()).unwrap();
    let rows = [
        R {
            id: "d1",
            text: "dm jack hi",
            routine: Some("slack.dm"),
            source: Some(Typed),
            dry: false,
            ok: true,
            done: Some(100),
            outcome: Some("done"),
        },
        R {
            id: "d2",
            text: "dm maria hi",
            routine: Some("slack.dm"),
            source: Some(Spoken),
            dry: false,
            ok: true,
            done: Some(300),
            outcome: Some("done"),
        },
        R {
            id: "d3",
            text: "dm wei hi",
            routine: Some("slack.dm"),
            source: Some(Typed),
            dry: true,
            ok: false,
            done: Some(50),
            outcome: Some("dry_run"),
        },
        R {
            id: "f1",
            text: "new note",
            routine: Some("notes.new"),
            source: Some(Spoken),
            dry: false,
            ok: false,
            done: None,
            outcome: Some("check_failed"),
        },
        R {
            id: "f2",
            text: "new note please",
            routine: Some("notes.new"),
            source: Some(Typed),
            dry: false,
            ok: false,
            done: None,
            outcome: Some("check_failed"),
        },
        R {
            id: "f3",
            text: "dm jack yo",
            routine: Some("slack.dm"),
            source: Some(Typed),
            dry: false,
            ok: false,
            done: None,
            outcome: Some("wrong_app_in_front"),
        },
        R {
            id: "n1",
            text: "make me a sandwich",
            routine: None,
            source: Some(Typed),
            dry: false,
            ok: false,
            done: None,
            outcome: Some("no_match"),
        },
        R {
            id: "n2",
            text: "make me a sandwich",
            routine: None,
            source: Some(Spoken),
            dry: true,
            ok: false,
            done: None,
            outcome: Some("no_match"),
        },
        R {
            id: "o1",
            text: "note thing",
            routine: Some("notes.new"),
            source: Some(Typed),
            dry: false,
            ok: false,
            done: None,
            outcome: Some("SECRET_freeform text"),
        },
    ];
    for (i, r) in rows.iter().enumerate() {
        log.write_request(&rec(r, i as u64)).unwrap();
    }
    // An old line, exactly as the previous version wrote it.
    let mut f = fs::OpenOptions::new().append(true).open(&path).unwrap();
    writeln!(
        f,
        r#"{{"kind":"run","ts":"2025-12-15T12:00:09.000Z","label":null,"request_id":"u1","request":"open finder","tier":"reflex","routine":"finder.open","app":null,"route":"finder.open#url","request_end_unix_ms":{},"first_action_unix_ms":null,"done_unix_ms":{},"steps_run":1,"steps_skipped":0,"confirmations":0,"ok":true}}"#,
        T0 + 9000,
        T0 + 9200
    )
    .unwrap();
    path
}

#[test]
fn old_records_load_and_count_as_unknown() {
    let dir = TempDir::new("old");
    let path = known(&dir);
    let log = Store::new(&path).load().unwrap();
    assert_eq!(log.corrupt().count(), 0);
    let u1 = log.records().find(|r| r.id == "u1").unwrap();
    let run = u1.run.as_ref().unwrap();
    assert_eq!(
        (run.source, run.dry_run, run.outcome.as_deref()),
        (None, false, None)
    );
    assert_eq!(outcome_kind(run), UNKNOWN);
    let o = OutcomeReport::build(&log);
    assert_eq!(o.all.count(UNKNOWN), 1);
    assert_eq!(o.source_unknown.requests, 1);
    assert_eq!(o.source_unknown.count(UNKNOWN), 1);
}

#[test]
fn breakdown_matches_known_answers_and_dry_runs_never_fail() {
    let dir = TempDir::new("breakdown");
    let path = known(&dir);
    let log = Store::new(&path).load().unwrap();
    let report = Report::build(&log);
    let o = &report.outcomes;

    assert_eq!(
        (o.all.requests, o.real.requests, o.dry_run.requests),
        (10, 8, 2)
    );
    assert_eq!(
        (
            o.typed.requests,
            o.spoken.requests,
            o.source_unknown.requests
        ),
        (6, 3, 1)
    );
    let all: Vec<(&str, usize, f64)> = o
        .all
        .outcomes
        .iter()
        .map(|(k, c)| (k.as_str(), c.count, c.percent))
        .collect();
    assert_eq!(
        all,
        [
            ("check_failed", 2, 20.0),
            ("done", 2, 20.0),
            ("dry_run", 1, 10.0),
            ("no_match", 2, 20.0),
            ("other", 1, 10.0),
            ("unknown", 1, 10.0),
            ("wrong_app_in_front", 1, 10.0),
        ]
    );
    assert_eq!(o.real.count("no_match"), 1);
    assert_eq!(o.dry_run.count("no_match"), 1);
    assert_eq!(o.dry_run.count("dry_run"), 1);
    assert_eq!(o.real.count("dry_run"), 0);
    assert_eq!(o.real.outcomes["done"].percent, 25.0);
    assert_eq!(o.spoken.count("check_failed"), 1);
    assert_eq!(o.typed.count("check_failed"), 1);

    // Success and latency: real runs only; dry runs are neither failures
    // nor latency samples (d3 has a done time of 50 ms on purpose).
    let runs = &report.runs;
    assert_eq!(runs.dry_runs, 2);
    assert_eq!(runs.overall.requests, 8);
    assert_eq!(
        (
            runs.overall.success.numerator,
            runs.overall.success.denominator
        ),
        (3, 8)
    );
    assert_eq!(runs.never_done, 5);
    assert_eq!(runs.overall.time_to_done.samples, 3);
    assert_eq!(runs.overall.time_to_done.median_ms, Some(200));
    assert_eq!(runs.overall.time_to_done.p95_ms, Some(300));
    assert!(runs.slowest.iter().all(|s| s.id != "d3"));

    // Top failing routines, real runs only.
    let top: Vec<(&str, usize)> = o
        .top_failing_routines
        .iter()
        .map(|f| (f.routine.as_str(), f.failures))
        .collect();
    assert_eq!(top, [("notes.new", 3), ("(none)", 1), ("slack.dm", 1)]);
    assert_eq!(o.top_failing_routines[0].by_outcome["check_failed"], 2);
    assert_eq!(o.top_failing_routines[0].by_outcome["other"], 1);
    assert_eq!(
        o.top_failing_routines[2].by_outcome["wrong_app_in_front"],
        1
    );

    assert_eq!(o.no_match, 2);
    assert_eq!(o.unmatched_texts, [("make me a sandwich".to_owned(), 2)]);

    let text = render_text(&report);
    assert!(
        text.contains("dry runs           2 (not failures"),
        "{text}"
    );
    assert!(text.contains("succeeded          3/8 = 37.5%"), "{text}");
    assert!(text.contains("requests with no match  2"), "{text}");
    assert!(text.contains("local only"), "{text}");
    assert!(text.contains("make me a sandwich"));
    let row: Vec<&str> = text
        .lines()
        .find(|l| l.starts_with("check_failed "))
        .unwrap()
        .split_whitespace()
        .collect();
    assert_eq!(row, ["check_failed", "2", "20.0%", "2", "0", "1", "1", "0"]);
    assert!(text
        .lines()
        .any(|l| l.contains("notes.new") && l.contains("check_failed 2, other 1")));

    let json = report.to_json();
    assert!(!json.contains("sandwich"), "no request text in the JSON");
    let v: Value = serde_json::from_str(&json).unwrap();
    assert_eq!(v["outcomes"]["no_match"], 2);
    assert_eq!(
        v["outcomes"]["real"]["outcomes"]["check_failed"]["count"],
        2
    );
    assert_eq!(v["outcomes"]["dry_run"]["requests"], 2);
    assert_eq!(v["runs"]["dry_runs"], 2);
}

#[test]
fn outcomes_are_shown_only_as_known_kinds_unknown_or_other() {
    let dir = TempDir::new("privacy");
    let path = known(&dir);
    let log = Store::new(&path).load().unwrap();
    for r in log.records() {
        let k = outcome_kind(r.run.as_ref().unwrap());
        assert!(
            KNOWN_OUTCOMES.contains(&k) || k == UNKNOWN || k == OTHER,
            "{k}"
        );
    }
    let report = Report::build(&log);
    let v: Value = serde_json::from_str(&report.to_json()).unwrap();
    for split in [
        "all",
        "real",
        "dry_run",
        "typed",
        "spoken",
        "source_unknown",
    ] {
        for k in v["outcomes"][split]["outcomes"].as_object().unwrap().keys() {
            assert!(
                KNOWN_OUTCOMES.contains(&k.as_str()) || k == UNKNOWN || k == OTHER,
                "{k}"
            );
        }
    }
    let all = render_text(&report)
        + &report.to_json()
        + &render_failures(&recent_failures(&log, 50), true);
    assert!(
        !all.contains("SECRET"),
        "a stray outcome string is never shown"
    );
}

#[test]
fn recent_failures_lists_real_non_successes_newest_first_without_text() {
    let dir = TempDir::new("failures");
    let path = known(&dir);
    let log = Store::new(&path).load().unwrap();
    let f = recent_failures(&log, 3);
    let got: Vec<(&str, &str, Option<&str>)> = f
        .iter()
        .map(|x| (x.id.as_str(), x.outcome, x.routine.as_deref()))
        .collect();
    assert_eq!(
        got,
        [
            ("o1", "other", Some("notes.new")),
            ("n1", "no_match", None),
            ("f3", "wrong_app_in_front", Some("slack.dm")),
        ]
    );
    assert_eq!(
        recent_failures(&log, 50).len(),
        5,
        "dry runs are never failures"
    );

    let plain = render_failures(&f, false);
    assert_eq!(plain.lines().count(), 3);
    for t in ["note thing", "sandwich", "dm jack yo"] {
        assert!(!plain.contains(t), "{plain}");
    }
    assert!(plain.contains("2025-12-15T12:00:08.000Z") && plain.contains("wrong_app_in_front"));
    let with_text = render_failures(&f, true);
    assert!(with_text.contains("make me a sandwich"));
    let json = serde_json::to_string(&f).unwrap();
    assert!(!json.contains("sandwich"));

    // tail shows dry runs as such and failures with their kind.
    let mut out = Vec::new();
    let opts = TailOptions {
        lines: 10,
        follow: false,
        ..TailOptions::default()
    };
    tail(&Store::new(&path), opts, &mut out, &|| true).unwrap();
    let out = String::from_utf8(out).unwrap();
    let line = |id: &str| out.lines().find(|l| l.contains(id)).unwrap().to_owned();
    assert!(line("dm wei hi").contains("dry run") && !line("dm wei hi").contains("FAILED"));
    assert!(line("new note please").contains("FAILED check_failed"));
}

#[test]
fn only_dry_runs_means_no_failure_at_all() {
    let dir = TempDir::new("dry-only");
    let path = dir.0.join("logs").join("requests.jsonl");
    let log = RequestLog::open(&path, LogOptions::default()).unwrap();
    for (i, id) in ["a", "b"].iter().enumerate() {
        let r = R {
            id,
            text: "x",
            routine: Some("slack.dm"),
            source: None,
            dry: true,
            ok: false,
            done: None,
            outcome: Some("dry_run"),
        };
        log.write_request(&rec(&r, i as u64)).unwrap();
    }
    let loaded = Store::new(&path).load().unwrap();
    let report = Report::build(&loaded);
    assert_eq!(report.runs.overall.requests, 0);
    assert_eq!(report.runs.overall.success.percent, None);
    assert_eq!(report.runs.never_done, 0);
    assert_eq!(report.runs.dry_runs, 2);
    assert!(report.outcomes.top_failing_routines.is_empty());
    assert!(recent_failures(&loaded, 10).is_empty());
    let text = render_text(&report);
    assert!(text.contains("dry runs           2"), "{text}");
    assert!(text.contains("top failing routines: none"), "{text}");
}

fn bin(home: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_reflex-log"))
        .env("HOME", home)
        .env_remove(reflex_log::recorder::HASH_ENV)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .unwrap()
}

#[test]
fn binary_failures_and_report() {
    let home = TempDir::new("cli");
    let support = TempDir(home.0.join("Library/Application Support/Reflex"));
    let path = known(&support);
    assert!(path.ends_with("logs/requests.jsonl"));

    let out = bin(&home.0, &["failures", "-n", "2"]);
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    assert_eq!(text.lines().count(), 2, "{text}");
    assert!(!text.contains("sandwich") && !text.contains("note thing"));
    let out = bin(&home.0, &["failures", "--text"]);
    let text = String::from_utf8(out.stdout).unwrap();
    assert_eq!(text.lines().count(), 5);
    assert!(text.contains("make me a sandwich"));
    assert_eq!(
        bin(&home.0, &["failures", "-n", "x"]).status.code(),
        Some(2)
    );

    let out = bin(&home.0, &["report", "--json"]);
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["outcomes"]["all"]["requests"], 10);
    assert!(!String::from_utf8_lossy(&out.stdout).contains("SECRET"));
    std::mem::forget(support); // removed with `home`
}
