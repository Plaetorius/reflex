//! Acceptance tests for the reflex-log library and command-line interface.

use reflex_log::{
    label_session, render_text, Error, Label, Record, Report, Source, Store, Verdict,
};
use reflex_types::Tier;
use serde_json::Value;
use std::fs;
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

fn path(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "reflex-log-{}-{}-{name}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}

fn cleanup(path: &Path) {
    let _ = fs::remove_file(path);
    let temp = std::env::temp_dir();
    let mut parent = path.parent();
    while let Some(dir) = parent {
        if dir == temp || fs::remove_dir(dir).is_err() {
            break;
        }
        parent = dir.parent();
    }
}

fn labeled(n: usize, fast: usize) -> (Store, PathBuf) {
    let p = path("report.jsonl");
    let s = Store::new(&p);
    for i in 0..n {
        let mut r = Record::at(
            format!("2026-01-{:02}T12:00:00Z", i % 28 + 1),
            Source::Typed,
            format!("private request {i}"),
        );
        r.label = Some(Label {
            tier: if i < fast { Tier::Reflex } else { Tier::Plan },
            routine: Some("routine.one".into()),
            reversible: i % 2 == 0,
        });
        s.append(&r).unwrap();
    }
    (s, p)
}

#[test]
fn round_trip_capture_label_report_and_export() {
    let p = path("nested/log.jsonl");
    let s = Store::new(&p);
    let added = s.add(Source::Typed, "  hello world  ").unwrap();
    assert_eq!(added.text, "hello world");
    assert!(matches!(
        s.add(Source::Typed, " \n "),
        Err(Error::EmptyText)
    ));
    assert_eq!(
        s.capture(Cursor::new(b" first \n\n second\n"), Source::Voice)
            .unwrap(),
        2
    );
    assert!(p.parent().unwrap().exists());
    let mut input = Cursor::new(b"1\nslack.dm\ny\n2\n\nn\n3\n\ny\n".to_vec());
    let mut output = Vec::new();
    let summary = label_session(&s, &mut input, &mut output).unwrap();
    assert_eq!(
        (
            summary.labeled,
            summary.skipped,
            summary.quit,
            summary.remaining
        ),
        (3, 0, false, 0)
    );
    let log = s.load().unwrap();
    assert_eq!(log.records().count(), 3);
    assert_eq!(Report::build(&log).labeled, 3);
    let mut exported = Vec::new();
    assert_eq!(log.export(&mut exported).unwrap(), 3);
    let values: Vec<Value> = String::from_utf8(exported)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let records: Vec<Value> = log
        .records()
        .map(|record| serde_json::to_value(record).unwrap())
        .collect();
    assert_eq!(values, records);
    cleanup(&p);
}

#[test]
fn labeling_retries_skips_quits_saves_and_resumes() {
    let p = path("labels.jsonl");
    let s = Store::new(&p);
    s.capture(Cursor::new(b"a\nb\nc\nd\n"), Source::Typed)
        .unwrap();
    let mut input = Cursor::new(b"x\n1\nbad routine\nroutine.ok\nmaybe\ny\ns\n2\nq\n".to_vec());
    let mut out = Vec::new();
    let summary = label_session(&s, &mut input, &mut out).unwrap();
    assert_eq!(
        (
            summary.labeled,
            summary.skipped,
            summary.quit,
            summary.remaining
        ),
        (1, 1, true, 3)
    );
    let log = s.load().unwrap();
    assert_eq!(log.records().filter(|r| r.label.is_some()).count(), 1);
    let mut input = Cursor::new(b"3\n\nn\n".to_vec());
    let summary = label_session(&s, &mut input, &mut Vec::new()).unwrap();
    assert_eq!(
        (summary.labeled, summary.quit, summary.remaining),
        (1, true, 2)
    );
    assert!(
        label_session(&s, &mut Cursor::new(Vec::<u8>::new()), &mut Vec::new())
            .unwrap()
            .quit
    );
    cleanup(&p);
}

#[test]
fn report_shares_verdict_thresholds_and_json() {
    let (s, p) = labeled(19, 19);
    let report = Report::build(&s.load().unwrap());
    assert_eq!(report.h1.verdict, Verdict::NotEnoughData);
    let text = render_text(&report);
    assert!(text.contains("not enough data"));
    assert!(text.contains("19/19 = 100.0%"));
    cleanup(&p);

    let (s, p) = labeled(10, 0);
    let report = Report::build(&s.load().unwrap());
    assert_eq!(report.h1.verdict, Verdict::NotEnoughData);
    assert_eq!(report.h1.tier1_or_2.percent, Some(0.0));
    let text = render_text(&report);
    assert!(text.contains(&report.h1.verdict_text));
    assert!(text.contains("not enough data") && text.contains("0/10 = 0.0%"));
    assert!(!text.contains("private request"));
    let j: Value = serde_json::from_str(&report.to_json()).unwrap();
    assert_eq!(j["h1"]["tier1_or_2"]["denominator"], 10);
    assert_eq!(j["h1"]["tier1_or_2"]["percent"], 0.0);
    assert_eq!(j["h1"]["verdict"], "not_enough_data");
    assert_eq!(j["tiers"]["reflex"], 0);
    assert_eq!(j["tiers"]["plan"], 10);
    assert_eq!(j["routines"]["routine.one"], 10);
    assert_eq!(j["distinct_routines"], 1);
    assert_eq!(j["reversible"]["numerator"], 5);
    assert_eq!(j["dates"]["distinct_days"], 10);
    cleanup(&p);

    for (fast, verdict, pct) in [
        (12, Verdict::Supported, "60.0%"),
        (6, Verdict::NotSupported, "30.0%"),
        (5, Verdict::Killed, "25.0%"),
    ] {
        let (store, p) = labeled(20, fast);
        let report = Report::build(&store.load().unwrap());
        assert_eq!(report.h1.verdict, verdict);
        let text = render_text(&report);
        assert!(text.contains(&report.h1.verdict_text));
        assert!(report.h1.verdict_text.contains(pct));
        assert!(text.contains(pct));
        cleanup(&p);
    }
}

#[test]
fn mixed_report_text_contains_every_reported_number() {
    let p = path("mixed.jsonl");
    let s = Store::new(&p);
    let labels = [
        (
            "2026-02-01T01:00:00Z",
            Tier::Reflex,
            Some("routine.a"),
            true,
        ),
        (
            "2026-02-01T02:00:00Z",
            Tier::Decide,
            Some("routine.a"),
            false,
        ),
        ("2026-02-02T03:00:00Z", Tier::Plan, Some("routine.b"), true),
        ("2026-02-03T04:00:00Z", Tier::Reflex, None, false),
        ("2026-02-03T05:00:00Z", Tier::Plan, None, true),
    ];
    for (i, (ts, tier, routine, reversible)) in labels.iter().enumerate() {
        let mut record = Record::at(*ts, Source::Typed, format!("request {i}"));
        record.label = Some(Label {
            tier: *tier,
            routine: routine.map(Into::into),
            reversible: *reversible,
        });
        s.append(&record).unwrap();
    }
    let mut unlabeled = Record::at("2026-02-04T06:00:00Z", Source::Voice, "unlabeled");
    unlabeled.label = None;
    s.append(&unlabeled).unwrap();

    let report = Report::build(&s.load().unwrap());
    let json: Value = serde_json::from_str(&report.to_json()).unwrap();
    let text = render_text(&report);
    assert_eq!(json["h1"]["tier1_or_2"]["numerator"], 3);
    assert_eq!(json["h1"]["tier1_or_2"]["denominator"], 5);
    assert_eq!(json["h1"]["tier1_or_2"]["percent"], 60.0);
    assert!(text.contains("3/5 = 60.0%"));
    assert!(text.contains(&report.h1.verdict_text));
    assert!(text.contains("records            6 (labeled 5, unlabeled 1, corrupt lines 0)"));
    assert!(text.contains("sources            voice 1, typed 5"));
    assert!(text.contains("claim >= 60%, kill < 30%, verdict from 20 labeled"));
    for key in ["reflex", "decide", "plan"] {
        assert!(text
            .lines()
            .any(|line| line.contains(key) && line.contains(&json["tiers"][key].to_string())));
    }
    for (routine, count) in [("routine.a", 2), ("routine.b", 1)] {
        assert!(text
            .lines()
            .any(|line| line.contains(routine) && line.contains(&count.to_string())));
    }
    assert!(text
        .lines()
        .any(|line| line.contains("distinct routines") && line.contains("2")));
    assert!(text
        .lines()
        .any(|line| line.contains("(none)") && line.contains("2")));
    assert!(text
        .lines()
        .any(|line| line.contains("reversible") && line.contains("3/5 = 60.0%")));
    assert!(text
        .lines()
        .any(|line| line.contains("distinct day(s)") && line.contains("4")));
    assert!(text.contains("2026-02-01T01:00:00Z"));
    assert!(text.contains("2026-02-04T06:00:00Z"));
    cleanup(&p);
}

#[test]
fn corrupt_lines_are_private_preserved_and_concurrent_changes_are_checked() {
    let p = path("corrupt.jsonl");
    let good =
        serde_json::to_vec(&Record::at("2026-01-01T00:00:00Z", Source::Typed, "safe")).unwrap();
    let mut bytes = good.clone();
    bytes.extend_from_slice(b"\nnot-json SECRET\n");
    bytes.extend_from_slice(&[0xff, b'\n']);
    fs::write(&p, &bytes).unwrap();
    let s = Store::new(&p);
    let mut log = s.load().unwrap();
    let corrupt: Vec<_> = log.corrupt().collect();
    assert_eq!(
        corrupt.iter().map(|c| c.line).collect::<Vec<_>>(),
        vec![2, 3]
    );
    assert!(corrupt.iter().all(|c| !c.reason.contains("SECRET")));
    let id = log.records().next().unwrap().id.clone();
    log.get_mut(&id).unwrap().label = Some(Label {
        tier: Tier::Reflex,
        routine: None,
        reversible: true,
    });
    s.save(&mut log).unwrap();
    let saved = fs::read(&p).unwrap();
    assert!(saved
        .windows(b"not-json SECRET\n".len())
        .any(|w| w == b"not-json SECRET\n"));
    assert!(saved.windows(2).any(|w| w == [0xff, b'\n']));
    assert_eq!(s.load().unwrap().records().count(), 1);

    let mut log = s.load().unwrap();
    let mut f = fs::OpenOptions::new().append(true).open(&p).unwrap();
    writeln!(
        f,
        "{}",
        String::from_utf8(serde_json::to_vec(&Record::new(Source::Typed, "later")).unwrap())
            .unwrap()
    )
    .unwrap();
    s.save(&mut log).unwrap();
    assert_eq!(s.load().unwrap().records().count(), 2);
    let mut log = s.load().unwrap();
    fs::write(&p, b"changed prefix\n").unwrap();
    assert!(matches!(s.save(&mut log), Err(Error::FileChanged)));
    assert_eq!(fs::read(&p).unwrap(), b"changed prefix\n");
    cleanup(&p);
}

#[cfg(unix)]
#[test]
fn file_permissions_and_missing_final_newline() {
    use std::os::unix::fs::PermissionsExt;
    let p = path("mode.jsonl");
    let s = Store::new(&p);
    s.add(Source::Typed, "initial").unwrap();
    fs::write(&p, b"partial").unwrap();
    s.add(Source::Typed, "next").unwrap();
    let bytes = fs::read(&p).unwrap();
    assert!(bytes.starts_with(b"partial\n{"));
    assert_eq!(
        fs::metadata(&p).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let mut log = s.load().unwrap();
    s.save(&mut log).unwrap();
    assert_eq!(
        fs::metadata(&p).unwrap().permissions().mode() & 0o777,
        0o600
    );
    cleanup(&p);
}

#[test]
fn binary_cli_runs_commands_and_keeps_usage_errors_private() {
    let p = path("cli.jsonl");
    let bin = env!("CARGO_BIN_EXE_reflex-log");
    let run = |args: &[&str], input: &[u8]| {
        let mut child = Command::new(bin)
            .arg("--file")
            .arg(&p)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(input).unwrap();
        child.wait_with_output().unwrap()
    };
    assert!(run(&["add", "hello"], b"").status.success());
    assert!(run(&["capture", "--source", "voice"], b"spoken\n")
        .status
        .success());
    assert!(run(&["label"], b"1\nroutine\ny\n2\n\nn\n").status.success());
    assert!(run(&["report"], b"").status.success());
    let json = run(&["report", "--json"], b"");
    assert!(json.status.success());
    let report: Value = serde_json::from_slice(&json.stdout).unwrap();
    assert_eq!(report["h1"]["tier1_or_2"]["numerator"], 2);
    assert_eq!(report["h1"]["tier1_or_2"]["denominator"], 2);
    assert_eq!(report["h1"]["tier1_or_2"]["percent"], 100.0);
    let exported = run(&["export"], b"");
    assert!(exported.status.success());
    let exports: Vec<Value> = String::from_utf8(exported.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(exports.len(), 2);
    assert_eq!(exports[0]["label"]["tier"], "reflex");
    assert_eq!(exports[0]["label"]["routine"], "routine");
    assert_eq!(exports[0]["label"]["reversible"], true);
    assert_eq!(exports[1]["label"]["tier"], "decide");
    assert!(exports[1]["label"]["routine"].is_null());
    assert_eq!(exports[1]["label"]["reversible"], false);
    let mut f = fs::OpenOptions::new().append(true).open(&p).unwrap();
    writeln!(f, "CLI_SECRET_CORRUPT").unwrap();
    let report = run(&["report"], b"");
    assert_eq!(report.status.code(), Some(0));
    let err = String::from_utf8_lossy(&report.stderr);
    assert!(err.contains("line 3") && !err.contains("CLI_SECRET_CORRUPT"));
    for args in [
        &["unknown-command", "ARG_SECRET"][..],
        &["--unknown-option", "ARG_SECRET"][..],
    ] {
        let result = run(args, b"");
        assert_eq!(result.status.code(), Some(2));
        assert!(!String::from_utf8_lossy(&result.stdout).contains("ARG_SECRET"));
        assert!(!String::from_utf8_lossy(&result.stderr).contains("ARG_SECRET"));
    }
    cleanup(&p);
}
