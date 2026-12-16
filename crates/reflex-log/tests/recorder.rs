//! Tests for the app's recorder, the run sections of the report, `tail`,
//! hashing and the default location.

use reflex_log::report::{misses, NO_ROUTE};
use reflex_log::tail::{tail, TailOptions};
use reflex_log::{
    label_session, render_text, LogOptions, Record, Report, RequestLog, Source, Store,
};
use reflex_types::{
    ActionRecord, AppId, Clocks, ExecMode, LlmUsage, Recorder, RequestRecord, Rung, StepAction,
    Tier,
};
use serde_json::Value;
use std::fs;
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A temp directory removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        static N: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "reflex-log-rec-{}-{}-{name}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        TempDir(dir)
    }

    fn log(&self) -> PathBuf {
        self.0.join("logs").join("requests.jsonl")
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const T0: u64 = 1_765_800_000_000; // 2025-12-15T12:00:00Z

#[allow(clippy::too_many_arguments)]
fn run(
    id: &str,
    text: &str,
    tier: Tier,
    route: Option<&str>,
    end: u64,
    first: Option<u64>,
    done: Option<u64>,
    ok: bool,
) -> RequestRecord {
    RequestRecord {
        request_id: id.into(),
        request: text.into(),
        tier,
        routine: route.map(|r| r.split('#').next().unwrap_or(r).into()),
        app: Some(AppId::from("slack")),
        route: route.map(str::to_owned),
        request_end_unix_ms: end,
        first_action_unix_ms: first.map(|f| end + f),
        done_unix_ms: done.map(|d| end + d),
        steps_run: 2,
        steps_skipped: 1,
        confirmations: 0,
        source: None,
        dry_run: false,
        outcome: None,
        ok,
    }
}

fn action(request_id: &str, request: &str, typed: &str) -> ActionRecord {
    ActionRecord {
        request_id: request_id.into(),
        kind: reflex_types::ActionKind::Run,
        ts_unix_ms: T0,
        request: request.into(),
        tier: Tier::Reflex,
        routine: None,
        step_index: 0,
        action: StepAction::Type(typed.into()),
        rung: Rung::Keyboard,
        mode: ExecMode::DryRun,
        clocks: Clocks::default(),
        check: None,
        gate: None,
        confirmation: None,
        retries: 0,
        usage: LlmUsage::default(),
        local_model_calls: 0,
        skipped: false,
        ok: true,
        error: None,
    }
}

/// The hand-built log of the report test, with known answers.
fn known_runs() -> Vec<RequestRecord> {
    let r = Some("slack.dm#url");
    let f = Some("finder.open#menu");
    vec![
        run(
            "a1",
            "dm jack hi",
            Tier::Reflex,
            r,
            T0,
            Some(50),
            Some(100),
            true,
        ),
        run(
            "a2",
            "dm maria hi",
            Tier::Reflex,
            r,
            T0 + 1,
            Some(60),
            Some(200),
            true,
        ),
        run(
            "a3",
            "dm wei hi",
            Tier::Reflex,
            r,
            T0 + 2,
            Some(70),
            Some(300),
            true,
        ),
        run(
            "a4",
            "dm jack yo",
            Tier::Reflex,
            r,
            T0 + 3,
            Some(80),
            Some(400),
            true,
        ),
        run(
            "b1",
            "open downloads",
            Tier::Decide,
            f,
            T0 + 4,
            Some(500),
            Some(900),
            true,
        ),
        run(
            "c1",
            "book a flight",
            Tier::Plan,
            None,
            T0 + 5,
            Some(300),
            Some(1000),
            true,
        ),
        run(
            "c2",
            "book a flight",
            Tier::Plan,
            None,
            T0 + 6,
            Some(800),
            Some(5000),
            true,
        ),
        run(
            "c3",
            "summarize my week",
            Tier::Plan,
            None,
            T0 + 7,
            None,
            None,
            false,
        ),
    ]
}

fn label(tier: Tier) -> Option<reflex_log::Label> {
    Some(reflex_log::Label {
        tier,
        routine: None,
        reversible: true,
    })
}

#[test]
fn recorder_round_trip_through_the_trait() {
    let dir = TempDir::new("roundtrip");
    let log = RequestLog::open(dir.log(), LogOptions::default()).unwrap();
    let recorder: &dyn Recorder = &log;
    let runs = known_runs();
    for r in &runs {
        recorder.record_request(r);
    }
    recorder.record(&action("a1", "dm jack hi", "hi"));
    assert_eq!(log.errors(), 0);
    assert!(log.actions_path().is_none());
    assert!(
        !dir.0.join("logs").join("actions.jsonl").exists(),
        "actions are off by default"
    );

    let loaded = Store::new(dir.log()).load().unwrap();
    let recs: Vec<&Record> = loaded.records().collect();
    assert_eq!(recs.len(), runs.len());
    for (rec, run) in recs.iter().zip(&runs) {
        assert_eq!(rec.id, run.request_id);
        assert_eq!(rec.text, run.request);
        assert_eq!(rec.source, Source::App);
        assert_eq!(rec.kind(), "run");
        assert!(!rec.hashed);
        assert!(rec.label.is_none());
        assert_eq!(rec.run.as_ref(), Some(run));
    }
    assert_eq!(recs[0].ts, "2025-12-15T12:00:00.000Z");

    let raw = fs::read_to_string(dir.log()).unwrap();
    for line in raw.lines() {
        let v: Value = serde_json::from_str(line).unwrap();
        assert_eq!(v["kind"], "run");
        assert!(v.get("request_end_unix_ms").is_some());
        assert!(v.get("text").is_none(), "no field added for the text");
    }

    // Export round trip.
    let mut out = Vec::new();
    loaded.export(&mut out).unwrap();
    let again: Vec<Record> = String::from_utf8(out)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(again.iter().collect::<Vec<_>>(), recs);
}

#[test]
fn actions_go_to_a_second_file_when_enabled() {
    let dir = TempDir::new("actions");
    let opts = LogOptions {
        record_actions: true,
        ..LogOptions::default()
    };
    let log = RequestLog::open(dir.log(), opts).unwrap();
    let a = action("a1", "dm jack hi", "hi there");
    log.record(&a);
    log.record_request(&known_runs()[0]);
    assert_eq!(log.errors(), 0);
    let path = log.actions_path().unwrap().to_path_buf();
    assert_eq!(path, dir.0.join("logs").join("actions.jsonl"));
    let lines: Vec<ActionRecord> = fs::read_to_string(&path)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    // Everything but the typed text is kept as is.
    let mut expected = a.clone();
    expected.action = StepAction::Type("<redacted>".into());
    assert_eq!(lines, [expected]);
    assert!(!fs::read_to_string(&path).unwrap().contains("hi there"));
    // The request log holds only the request.
    assert_eq!(Store::new(dir.log()).load().unwrap().records().count(), 1);
}

#[test]
fn concurrent_appends_from_threads_and_a_label_rewrite_lose_nothing() {
    let dir = TempDir::new("threads");
    let log = Arc::new(RequestLog::open(dir.log(), LogOptions::default()).unwrap());
    let store = Store::new(dir.log());
    store.add(Source::Typed, "seed").unwrap();
    let (threads, each) = (8, 60);

    let writers: Vec<_> = (0..threads)
        .map(|t| {
            let log = Arc::clone(&log);
            std::thread::spawn(move || {
                for i in 0..each {
                    let id = format!("t{t}-{i}");
                    let text = format!("request {t} {i} {}", "x".repeat(i * 7));
                    log.record_request(&run(
                        &id,
                        &text,
                        Tier::Reflex,
                        Some("r#k"),
                        T0,
                        Some(1),
                        Some(2),
                        true,
                    ));
                }
            })
        })
        .collect();
    // Meanwhile, labeling rewrites the file again and again.
    let labeler = std::thread::spawn(move || {
        let mut saves = 0;
        for _ in 0..40 {
            let mut l = store.load().unwrap();
            if let Some(id) = l.unlabeled_ids().first().cloned() {
                l.get_mut(&id).unwrap().label = label(Tier::Reflex);
                store.save(&mut l).unwrap();
                saves += 1;
            }
        }
        saves
    });
    for w in writers {
        w.join().unwrap();
    }
    assert!(labeler.join().unwrap() > 0);
    assert_eq!(log.errors(), 0);

    let loaded = Store::new(dir.log()).load().unwrap();
    assert_eq!(loaded.corrupt().count(), 0, "no torn or interleaved line");
    let mut ids: Vec<&str> = loaded.records().map(|r| r.id.as_str()).collect();
    assert_eq!(
        ids.len(),
        threads * each + 1,
        "every record survived the rewrites"
    );
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), threads * each + 1, "no duplicates");
    for r in loaded.records().filter(|r| r.run.is_some()) {
        let i: usize = r.id.rsplit('-').next().unwrap().parse().unwrap();
        assert!(r.text.ends_with(&"x".repeat(i * 7)));
    }
}

#[test]
fn corrupt_lines_among_runs_are_kept_and_counted() {
    let dir = TempDir::new("corrupt");
    let log = RequestLog::open(dir.log(), LogOptions::default()).unwrap();
    let runs = known_runs();
    log.record_request(&runs[0]);
    let mut f = fs::OpenOptions::new().append(true).open(dir.log()).unwrap();
    f.write_all(b"{\"kind\":\"run\",\"ts\":\"2025-12-15T12:00:00Z\",\"request\":\"SECRET_RUN\"}\n")
        .unwrap();
    f.write_all(b"{\"kind\":\"mystery\",\"text\":\"SECRET_KIND\"}\n")
        .unwrap();
    f.write_all(b"SECRET_GARBAGE no newline").unwrap();
    drop(f);
    log.record_request(&runs[1]);
    assert_eq!(log.errors(), 0);

    let store = Store::new(dir.log());
    let mut loaded = store.load().unwrap();
    assert_eq!(loaded.records().count(), 2);
    let bad: Vec<(usize, String)> = loaded
        .corrupt()
        .map(|c| (c.line, c.reason.clone()))
        .collect();
    assert_eq!(bad.iter().map(|b| b.0).collect::<Vec<_>>(), [2, 3, 4]);
    assert!(bad.iter().all(|b| !b.1.contains("SECRET")), "{bad:?}");
    let report = Report::build(&loaded);
    assert_eq!(report.corrupt_lines, 3);
    assert_eq!(report.runs.overall.requests, 2);

    let id = loaded.unlabeled_ids()[0].clone();
    loaded.get_mut(&id).unwrap().label = label(Tier::Reflex);
    store.save(&mut loaded).unwrap();
    let after = fs::read_to_string(dir.log()).unwrap();
    for needle in ["SECRET_RUN", "SECRET_KIND", "SECRET_GARBAGE no newline"] {
        assert!(after.contains(needle), "lost {needle}");
    }
    let reloaded = store.load().unwrap();
    assert_eq!(reloaded.corrupt().count(), 3);
    let first = reloaded.records().next().unwrap();
    assert!(
        first.label.is_some() && first.run.is_some(),
        "label kept on a run record"
    );
}

#[test]
fn old_files_without_kind_stay_readable_next_to_run_lines() {
    let dir = TempDir::new("old");
    fs::create_dir_all(dir.log().parent().unwrap()).unwrap();
    // Exactly what the previous version wrote.
    let old = concat!(
        r#"{"id":"r1","ts":"2026-12-01T09:00:00.000Z","source":"typed","text":"open slack","label":null}"#,
        "\n",
        r#"{"id":"r2","ts":"2026-12-01T09:01:00.000Z","source":"voice","text":"dm jack","label":{"tier":"reflex","routine":"slack.dm","reversible":false}}"#,
        "\n"
    );
    fs::write(dir.log(), old).unwrap();
    RequestLog::open(dir.log(), LogOptions::default())
        .unwrap()
        .record_request(&known_runs()[4]);
    let loaded = Store::new(dir.log()).load().unwrap();
    assert_eq!(loaded.corrupt().count(), 0);
    let kinds: Vec<(&str, Source)> = loaded.records().map(|r| (r.kind(), r.source)).collect();
    assert_eq!(
        kinds,
        [
            ("captured", Source::Typed),
            ("captured", Source::Voice),
            ("run", Source::App)
        ]
    );
    let r = Report::build(&loaded);
    assert_eq!((r.sources.typed, r.sources.voice, r.sources.app), (1, 1, 1));
    assert_eq!(r.labeled, 1);
    assert_eq!(r.runs.overall.requests, 1);
}

#[test]
fn report_run_numbers_match_known_answers() {
    let dir = TempDir::new("report");
    let log = RequestLog::open(dir.log(), LogOptions::default()).unwrap();
    for r in known_runs() {
        log.write_request(&r).unwrap();
    }
    let report = Report::build(&Store::new(dir.log()).load().unwrap());
    let runs = &report.runs;

    assert_eq!(runs.overall.requests, 8);
    assert_eq!(runs.overall.success.numerator, 7);
    assert_eq!(runs.overall.success.denominator, 8);
    assert_eq!(runs.overall.success.percent, Some(87.5));
    assert_eq!(runs.never_done, 1);
    assert_eq!(runs.fell_through_to_tier3, 3);
    // Overall done: 100 200 300 400 900 1000 5000 -> p50 rank 4, p95 rank 7.
    assert_eq!(runs.overall.time_to_done.samples, 7);
    assert_eq!(runs.overall.time_to_done.median_ms, Some(400));
    assert_eq!(runs.overall.time_to_done.p95_ms, Some(5000));
    // Overall first: 50 60 70 80 300 500 800.
    assert_eq!(runs.overall.time_to_first_action.median_ms, Some(80));
    assert_eq!(runs.overall.time_to_first_action.p95_ms, Some(800));

    let reflex = &runs.per_tier["reflex"];
    assert_eq!(reflex.requests, 4);
    assert_eq!(reflex.time_to_done.median_ms, Some(200));
    assert_eq!(reflex.time_to_done.p95_ms, Some(400));
    assert_eq!(reflex.time_to_first_action.median_ms, Some(60));
    assert_eq!(reflex.time_to_first_action.p95_ms, Some(80));
    let decide = &runs.per_tier["decide"];
    assert_eq!(decide.time_to_done.median_ms, Some(900));
    assert_eq!(decide.success.percent, Some(100.0));
    let plan = &runs.per_tier["plan"];
    assert_eq!(plan.requests, 3);
    assert_eq!(plan.success.percent, Some(66.7));
    assert_eq!(plan.time_to_done.samples, 2);
    assert_eq!(plan.time_to_done.median_ms, Some(1000));
    assert_eq!(plan.time_to_done.p95_ms, Some(5000));
    assert_eq!(plan.time_to_first_action.median_ms, Some(300));

    assert_eq!(
        runs.per_route
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        [NO_ROUTE, "finder.open#menu", "slack.dm#url"]
    );
    assert_eq!(runs.per_route[NO_ROUTE], *plan);
    assert_eq!(runs.per_route["slack.dm#url"], *reflex);

    let slow: Vec<(&str, u64)> = runs
        .slowest
        .iter()
        .map(|s| (s.id.as_str(), s.time_to_done_ms))
        .collect();
    assert_eq!(
        slow,
        [
            ("c2", 5000),
            ("c1", 1000),
            ("b1", 900),
            ("a4", 400),
            ("a3", 300),
            ("a2", 200),
            ("a1", 100)
        ]
    );

    // The table shows the same numbers; the JSON leaves the slow texts out.
    let text = render_text(&report);
    assert!(
        text.contains("succeeded          7/8 = 87.5%, never done 1"),
        "{text}"
    );
    assert!(text.contains("fell to tier 3     3"), "{text}");
    let row = |name: &str| -> Vec<String> {
        text.lines()
            .find(|l| l.starts_with(name))
            .unwrap_or_else(|| panic!("no row {name}: {text}"))[name.len()..]
            .split_whitespace()
            .map(str::to_owned)
            .collect()
    };
    assert_eq!(
        row("tier 1 reflex "),
        ["4", "100.0", "200", "400", "60", "80"]
    );
    assert_eq!(
        row("tier 3 plan "),
        ["3", "66.7", "1000", "5000", "300", "800"]
    );
    assert_eq!(row("all "), ["8", "87.5", "400", "5000", "80", "800"]);
    assert_eq!(
        row("finder.open#menu"),
        ["1", "100.0", "900", "900", "500", "500"]
    );
    assert!(text.contains("slowest 7 by time-to-done"));
    assert!(text
        .lines()
        .any(|l| l.contains("5000") && l.contains("c2") && l.contains("book a flight")));

    let json: Value = serde_json::from_str(&report.to_json()).unwrap();
    assert_eq!(
        json["runs"]["per_tier"]["plan"]["time_to_done"]["p95_ms"],
        5000
    );
    assert_eq!(
        json["runs"]["per_route"]["slack.dm#url"]["time_to_first_action"]["median_ms"],
        60
    );
    assert_eq!(json["runs"]["fell_through_to_tier3"], 3);
    assert_eq!(json["runs"]["slowest"][0]["id"], "c2");
    assert!(!report.to_json().contains("book a flight"));

    assert_eq!(
        misses(&Store::new(dir.log()).load().unwrap()),
        [
            ("book a flight".to_owned(), 2),
            ("summarize my week".to_owned(), 1)
        ]
    );
}

#[test]
fn slowest_lists_ten_and_an_empty_log_reports_no_runs() {
    let dir = TempDir::new("slowest");
    let log = RequestLog::open(dir.log(), LogOptions::default()).unwrap();
    for i in 0..12u64 {
        log.write_request(&run(
            &format!("s{i:02}"),
            "x",
            Tier::Reflex,
            None,
            T0,
            Some(1),
            Some(10 * (i + 1)),
            true,
        ))
        .unwrap();
    }
    let report = Report::build(&Store::new(dir.log()).load().unwrap());
    let ms: Vec<u64> = report
        .runs
        .slowest
        .iter()
        .map(|s| s.time_to_done_ms)
        .collect();
    assert_eq!(ms, [120, 110, 100, 90, 80, 70, 60, 50, 40, 30]);

    let empty = Report::build(&Store::new(dir.0.join("none.jsonl")).load().unwrap());
    assert_eq!(empty.runs.overall.requests, 0);
    assert_eq!(empty.runs.overall.time_to_done.median_ms, None);
    assert!(render_text(&empty).contains("no requests handled by the app yet"));
}

#[test]
fn label_shows_what_the_app_did() {
    let dir = TempDir::new("label");
    let log = RequestLog::open(dir.log(), LogOptions::default()).unwrap();
    log.write_request(&known_runs()[0]).unwrap();
    log.write_request(&known_runs()[7]).unwrap();
    let mut out = Vec::new();
    let s = label_session(
        &Store::new(dir.log()),
        &mut Cursor::new(b"1\nslack.dm\ny\n3\n\nn\n".to_vec()),
        &mut out,
    )
    .unwrap();
    assert_eq!((s.labeled, s.remaining), (2, 0));
    let out = String::from_utf8(out).unwrap();
    assert!(
        out.contains("app: tier 1, route slack.dm#url, ok, done in 100 ms"),
        "{out}"
    );
    assert!(out.contains("app: tier 3, route (none), failed\n"), "{out}");
}

#[test]
fn hashed_mode_keeps_no_words() {
    let dir = TempDir::new("hashed");
    let opts = LogOptions {
        hash_requests: true,
        record_actions: true,
    };
    let log = RequestLog::open(dir.log(), opts).unwrap();
    log.write_request(&run(
        "h1",
        "Book a flight",
        Tier::Plan,
        None,
        T0,
        None,
        None,
        false,
    ))
    .unwrap();
    log.write_request(&run(
        "h2",
        "book  a FLIGHT",
        Tier::Plan,
        None,
        T0,
        None,
        None,
        false,
    ))
    .unwrap();
    log.record(&action("h1", "Book a flight", "my typed words"));
    assert_eq!(log.errors(), 0);

    let all = fs::read_to_string(dir.log()).unwrap()
        + &fs::read_to_string(log.actions_path().unwrap()).unwrap();
    for word in ["flight", "FLIGHT", "my typed words"] {
        assert!(!all.contains(word), "{word} stored in clear: {all}");
    }
    let loaded = Store::new(dir.log()).load().unwrap();
    assert!(loaded
        .records()
        .all(|r| r.hashed && r.text.starts_with("sha256:")));
    let m = misses(&loaded);
    assert_eq!(m.len(), 1, "same request, same hash");
    assert_eq!(m[0].1, 2);
    assert!(all.contains("<redacted>"));
    let salt = fs::read(dir.log().parent().unwrap().join(".request-hash-salt")).unwrap();
    assert_eq!(salt.len(), 32);

    // A second log on the same directory reuses the salt.
    let again = RequestLog::open(dir.log(), opts).unwrap();
    again
        .write_request(&run(
            "h3",
            "book a flight",
            Tier::Plan,
            None,
            T0,
            None,
            None,
            false,
        ))
        .unwrap();
    assert_eq!(misses(&Store::new(dir.log()).load().unwrap())[0].1, 3);
}

#[test]
fn no_absolute_path_is_written_into_the_logs() {
    let dir = TempDir::new("paths");
    let opts = LogOptions {
        hash_requests: true,
        record_actions: true,
    };
    let log = RequestLog::open(dir.log(), opts).unwrap();
    for r in known_runs() {
        log.record_request(&r);
    }
    log.record(&action("a1", "dm jack hi", "hi"));
    Store::new(dir.log())
        .add(Source::Typed, "hand typed")
        .unwrap();
    let mut l = Store::new(dir.log()).load().unwrap();
    let id = l.unlabeled_ids()[0].clone();
    l.get_mut(&id).unwrap().label = label(Tier::Plan);
    Store::new(dir.log()).save(&mut l).unwrap();

    let mut forbidden = vec![
        dir.0.to_string_lossy().into_owned(),
        std::env::temp_dir().to_string_lossy().into_owned(),
        "/Users/".to_owned(),
        "/private/".to_owned(),
        "/var/folders".to_owned(),
        "Application Support".to_owned(),
    ];
    if let Some(home) = std::env::var_os("HOME") {
        forbidden.push(home.to_string_lossy().into_owned());
    }
    let mut files = 0;
    for entry in fs::read_dir(dir.log().parent().unwrap()).unwrap() {
        let path = entry.unwrap().path();
        let bytes = fs::read(&path).unwrap();
        let text = String::from_utf8_lossy(&bytes);
        for f in &forbidden {
            assert!(
                !text.contains(f.as_str()),
                "{} contains {f}",
                path.display()
            );
        }
        files += 1;
    }
    assert!(files >= 3, "requests, actions and the salt were checked");
}

/// A writer shared with the test thread.
struct Shared(Arc<Mutex<Vec<u8>>>);

impl Write for Shared {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn tail_prints_the_last_lines_then_follows() {
    let dir = TempDir::new("tail");
    let log = Arc::new(RequestLog::open(dir.log(), LogOptions::default()).unwrap());
    for r in &known_runs()[..3] {
        log.write_request(r).unwrap();
    }
    let store = Store::new(dir.log());

    let mut out = Vec::new();
    let opts = TailOptions {
        lines: 2,
        follow: false,
        poll: Duration::from_millis(10),
    };
    tail(&store, opts, &mut out, &|| true).unwrap();
    let out = String::from_utf8(out).unwrap();
    assert_eq!(out.lines().count(), 2, "{out}");
    assert!(!out.contains("dm jack hi"));
    assert!(out.contains("dm maria hi") && out.contains("dm wei hi"));
    assert!(out.contains("t1 reflex") && out.contains("slack.dm#url") && out.contains("200 ms"));

    // Follow: a run arrives, a label rewrite happens, then a hand capture.
    // Each new line is printed once; the rewrite prints nothing.
    // The writer starts once the tail follows (its first `keep_going`), so
    // no write lands before the tail's starting point.
    let buf = Arc::new(Mutex::new(Vec::<u8>::new()));
    let following = Arc::new(std::sync::Barrier::new(2));
    let writer = {
        let log = Arc::clone(&log);
        let path = dir.log();
        let following = Arc::clone(&following);
        std::thread::spawn(move || {
            following.wait();
            log.write_request(&known_runs()[7]).unwrap();
            let s = Store::new(&path);
            let mut l = s.load().unwrap();
            let id = l.unlabeled_ids()[0].clone();
            l.get_mut(&id).unwrap().label = label(Tier::Reflex);
            s.save(&mut l).unwrap();
            s.add(Source::Voice, "spoken later").unwrap();
        })
    };
    let deadline = Instant::now() + Duration::from_secs(60);
    let seen = Arc::clone(&buf);
    let first = std::sync::Once::new();
    let keep_going = move || {
        first.call_once(|| {
            following.wait();
        });
        let s = String::from_utf8_lossy(&seen.lock().unwrap()).into_owned();
        !s.contains("spoken later") && Instant::now() < deadline
    };
    let follow = TailOptions {
        lines: 0,
        follow: true,
        poll: Duration::from_millis(10),
    };
    tail(&store, follow, &mut Shared(Arc::clone(&buf)), &keep_going).unwrap();
    writer.join().unwrap();
    let out = String::from_utf8(buf.lock().unwrap().clone()).unwrap();
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 2, "{out}");
    assert!(lines[0].contains("summarize my week"));
    assert!(lines[0].contains("FAILED") && lines[0].contains("not done"));
    assert!(lines[1].contains("voice") && lines[1].contains("spoken later"));
}

fn bin(home: &Path, args: &[&str], input: &[u8]) -> std::process::Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_reflex-log"))
        .env("HOME", home)
        .env_remove(reflex_log::recorder::HASH_ENV)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input).unwrap();
    child.wait_with_output().unwrap()
}

#[test]
fn binary_default_location_migration_tail_misses_and_report() {
    let home = TempDir::new("home");
    let support = home.0.join("Library/Application Support/Reflex");
    fs::create_dir_all(&support).unwrap();
    fs::write(
        support.join("requests.jsonl"),
        "{\"id\":\"old1\",\"ts\":\"2026-12-01T09:00:00Z\",\"source\":\"typed\",\"text\":\"old request\",\"label\":null}\n",
    )
    .unwrap();

    // The first command moves the old log under logs/.
    let out = bin(&home.0, &["add", "new", "request"], b"");
    assert!(out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("moved the log"), "{err}");
    assert!(
        !err.contains(&*home.0.to_string_lossy()),
        "paths are shown with ~: {err}"
    );
    let new_path = support.join("logs/requests.jsonl");
    assert!(new_path.is_file() && !support.join("requests.jsonl").exists());

    // The app writes to the same default file.
    let app = RequestLog::open(&new_path, LogOptions::default()).unwrap();
    for r in known_runs() {
        app.write_request(&r).unwrap();
    }

    let out = bin(&home.0, &["tail", "--no-follow", "-n", "3"], b"");
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    assert_eq!(text.lines().count(), 3, "{text}");
    assert!(text.contains("summarize my week"));

    let out = bin(&home.0, &["misses"], b"");
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.lines()
            .nth(1)
            .unwrap()
            .trim_start()
            .starts_with("2  book a flight"),
        "{text}"
    );

    let out = bin(&home.0, &["report", "--json"], b"");
    assert!(out.status.success());
    let json: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["records"], 10);
    assert_eq!(json["sources"]["app"], 8);
    assert_eq!(json["runs"]["overall"]["requests"], 8);
    assert_eq!(json["runs"]["fell_through_to_tier3"], 3);

    let out = bin(&home.0, &["export"], b"");
    let texts: Vec<String> = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str::<Record>(l).unwrap().text)
        .collect();
    assert_eq!(&texts[..2], ["old request", "new request"]);

    for args in [
        &["tail", "-n", "SECRET_N"][..],
        &["tail", "--follow-me"][..],
    ] {
        let out = bin(&home.0, args, b"");
        assert_eq!(out.status.code(), Some(2));
        assert!(!String::from_utf8_lossy(&out.stderr).contains("SECRET_N"));
    }
}

#[test]
fn binary_hash_switch_for_hand_capture() {
    let home = TempDir::new("hash-env");
    let mut child = Command::new(env!("CARGO_BIN_EXE_reflex-log"))
        .env("HOME", &home.0)
        .env(reflex_log::recorder::HASH_ENV, "1")
        .args(["capture", "--source", "voice"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"call my sister\n")
        .unwrap();
    assert!(child.wait_with_output().unwrap().status.success());
    let path = home
        .0
        .join("Library/Application Support/Reflex/logs/requests.jsonl");
    let raw = fs::read_to_string(&path).unwrap();
    assert!(!raw.contains("sister"), "{raw}");
    let rec: Record = serde_json::from_str(raw.lines().next().unwrap()).unwrap();
    assert!(rec.hashed && rec.text.starts_with("sha256:"));
    assert_eq!(rec.source, Source::Voice);
}
