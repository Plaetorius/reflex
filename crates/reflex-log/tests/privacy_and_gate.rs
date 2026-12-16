//! Typed text never reaches the action log, the files and folders the log
//! makes are private, and the report counts confirmations per task and the
//! false-confirmation rate.

use reflex_log::{redact_typed, Label, LogOptions, Record, Report, RequestLog, Store, REDACTED};
use reflex_types::{
    ActionRecord, CheckKind, CheckRecord, Clocks, ExecMode, LlmUsage, Recorder, RequestRecord,
    Rung, Selector, StepAction, Tier,
};
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        static N: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "reflex-log-priv-{}-{}-{name}",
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

fn action(a: StepAction, predicate: &str, error: Option<&str>) -> ActionRecord {
    ActionRecord {
        request_id: "q1".into(),
        kind: reflex_types::ActionKind::Run,
        ts_unix_ms: 1,
        request: "tell jack the launch code".into(),
        tier: Tier::Reflex,
        routine: None,
        step_index: 0,
        action: a,
        rung: Rung::Keyboard,
        mode: ExecMode::Background,
        clocks: Clocks {
            connection_us: Some(1),
            observation_us: Some(2),
            transport_us: Some(3),
            inference_us: Some(4),
            dispatch_us: Some(5),
            app_response_us: Some(6),
            feedback_us: Some(7),
        },
        check: Some(CheckRecord {
            predicate: predicate.into(),
            kind: CheckKind::Predicate,
            passed: true,
        }),
        gate: None,
        confirmation: None,
        retries: 1,
        usage: LlmUsage::default(),
        local_model_calls: 0,
        skipped: false,
        ok: true,
        error: error.map(str::to_owned),
    }
}

const SECRET: &str = "orange falcon 42";

#[test]
fn typed_text_is_never_written_to_the_action_log() {
    let dir = TempDir::new("typed");
    let log = RequestLog::open(
        dir.0.join("logs").join("requests.jsonl"),
        LogOptions {
            record_actions: true,
            ..LogOptions::default()
        },
    )
    .unwrap();
    let field = Selector::role("TextField");
    let mut args = BTreeMap::new();
    args.insert("channel".to_owned(), "general".to_owned());
    args.insert("Text".to_owned(), SECRET.to_owned());
    let records = [
        action(
            StepAction::Type(SECRET.into()),
            &format!("focused.value == \"{SECRET}\""),
            Some(&format!("value was not {SECRET}")),
        ),
        action(
            StepAction::AxSet {
                target: field,
                value: SECRET.into(),
            },
            &format!("focused.value contains \"{SECRET}\""),
            None,
        ),
        action(
            StepAction::Call {
                name: "slack.chat.postMessage".into(),
                args,
            },
            "",
            Some(&format!("api refused: {SECRET}")),
        ),
        action(StepAction::Press("x".into()), "", None),
    ];
    for r in &records {
        log.record(r);
    }
    assert_eq!(log.errors(), 0);
    let written = fs::read_to_string(log.actions_path().unwrap()).unwrap();
    assert!(!written.contains(SECRET), "{written}");
    let lines: Vec<ActionRecord> = written
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 4);
    assert_eq!(lines[0].action, StepAction::Type(REDACTED.into()));
    assert_eq!(
        lines[0].check.as_ref().unwrap().predicate,
        format!("focused.value == \"{REDACTED}\"")
    );
    // The call keeps its name and its non-text arguments.
    let StepAction::Call { name, args } = &lines[2].action else {
        panic!("{:?}", lines[2].action)
    };
    assert_eq!(name, "slack.chat.postMessage");
    assert_eq!(args["channel"], "general");
    assert_eq!(args["Text"], REDACTED);
    // A key that types one character is hidden.
    assert_eq!(lines[3].action, StepAction::Press(REDACTED.into()));
    // The clocks, the retries and the request (text logging on) are kept:
    // client, network and model time stay separable.
    for l in &lines {
        assert_eq!(l.clocks, records[0].clocks);
        assert_eq!(l.retries, 1);
        assert_eq!(l.request, "tell jack the launch code");
    }
}

#[test]
fn redaction_keeps_actions_without_typed_text() {
    let press = action(StepAction::Press("cmd+n".into()), "window.count == 2", None);
    assert_eq!(redact_typed(&press), press);
    let open = action(StepAction::Open("slack://open".into()), "", None);
    assert_eq!(redact_typed(&open), open);
}

#[cfg(unix)]
#[test]
fn files_and_folders_the_log_makes_are_private() {
    use std::os::unix::fs::PermissionsExt;
    let mode = |p: &std::path::Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
    let dir = TempDir::new("perms");
    let logs = dir.0.join("Reflex").join("logs");
    let log = RequestLog::open(
        logs.join("requests.jsonl"),
        LogOptions {
            hash_requests: true,
            record_actions: true,
        },
    )
    .unwrap();
    log.record(&action(StepAction::Press("tab".into()), "", None));
    log.record_request(&run("q1", 0));
    assert_eq!(log.errors(), 0);
    // Folders it created: 0700. Every file in them: 0600.
    assert_eq!(mode(&dir.0.join("Reflex")), 0o700);
    assert_eq!(mode(&logs), 0o700);
    let mut files = 0;
    for entry in fs::read_dir(&logs).unwrap() {
        let p = entry.unwrap().path();
        assert_eq!(mode(&p), 0o600, "{}", p.display());
        files += 1;
    }
    assert!(files >= 5, "log, actions, salt and their lock files");

    // A log file that exists with looser bits (moved from an older place,
    // made by hand) is made private on the next append, and so is the salt.
    let loose = logs.join("requests.jsonl");
    fs::set_permissions(&loose, fs::Permissions::from_mode(0o644)).unwrap();
    let salt = logs.join(".request-hash-salt");
    fs::set_permissions(&salt, fs::Permissions::from_mode(0o644)).unwrap();
    let again = RequestLog::open(
        &loose,
        LogOptions {
            hash_requests: true,
            ..LogOptions::default()
        },
    )
    .unwrap();
    again.record_request(&run("q2", 0));
    assert_eq!(again.errors(), 0);
    assert_eq!(mode(&loose), 0o600);
    assert_eq!(mode(&salt), 0o600);

    // A folder that already exists is not ours to change.
    let shared = dir.0.join("shared");
    fs::create_dir(&shared).unwrap();
    fs::set_permissions(&shared, fs::Permissions::from_mode(0o755)).unwrap();
    Store::new(shared.join("try.jsonl"))
        .add(reflex_log::Source::Typed, "x")
        .unwrap();
    assert_eq!(mode(&shared), 0o755);
    assert_eq!(mode(&shared.join("try.jsonl")), 0o600);
}

fn run(id: &str, confirmations: u32) -> RequestRecord {
    RequestRecord {
        request_id: id.into(),
        request: format!("request {id}"),
        tier: Tier::Reflex,
        routine: None,
        app: None,
        route: Some("r#a".into()),
        request_end_unix_ms: 1_765_800_000_000,
        first_action_unix_ms: Some(1_765_800_000_100),
        done_unix_ms: Some(1_765_800_000_200),
        steps_run: 1,
        steps_skipped: 0,
        confirmations,
        ok: true,
        source: None,
        dry_run: false,
        outcome: None,
    }
}

#[test]
fn report_counts_confirmations_per_task_and_false_confirmations() {
    let dir = TempDir::new("confirm");
    let path = dir.0.join("requests.jsonl");
    let store = Store::new(&path);
    // (confirmations, label: Some(reversible))
    let cases: [(u32, Option<bool>); 7] = [
        (0, Some(true)),  // reversible, no question: right
        (1, Some(true)),  // reversible, asked: a false confirmation
        (0, Some(true)),  // reversible, no question: right
        (0, Some(true)),  // reversible, no question: right
        (2, Some(false)), // irreversible, asked: right
        (0, Some(false)), // irreversible, never asked: a miss
        (1, None),        // unlabeled: counts per task, not in the rates
    ];
    for (i, (n, reversible)) in cases.iter().enumerate() {
        let mut rec = Record::from_run(&run(&format!("q{i}"), *n));
        rec.label = reversible.map(|r| Label {
            tier: Tier::Reflex,
            routine: None,
            reversible: r,
        });
        store.append(&rec).unwrap();
    }
    // A dry run never counts.
    let mut dry = run("dry", 3);
    dry.dry_run = true;
    dry.ok = false;
    store.append(&Record::from_run(&dry)).unwrap();

    let report = Report::build(&store.load().unwrap());
    let c = &report.runs.confirmations;
    assert_eq!(c.total, 4);
    assert_eq!(c.tasks, 7);
    assert_eq!(c.per_task, Some(0.57));
    assert_eq!(
        (c.tasks_confirmed.numerator, c.tasks_confirmed.denominator),
        (3, 7)
    );
    assert_eq!(
        (
            c.false_confirmations.numerator,
            c.false_confirmations.denominator
        ),
        (1, 4)
    );
    assert_eq!(c.false_confirmations.percent, Some(25.0));
    assert_eq!(c.missed_irreversible, 1);

    let text = reflex_log::render_text(&report);
    assert!(text.contains("false confirmations 1/4 = 25.0%"), "{text}");
    assert!(text.contains("missed irreversible 1"), "{text}");
    let json: serde_json::Value = serde_json::from_str(&report.to_json()).unwrap();
    assert_eq!(json["runs"]["confirmations"]["missed_irreversible"], 1);
}
