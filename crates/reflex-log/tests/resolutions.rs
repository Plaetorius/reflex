//! The resolution log: intents, slots and retries, joined by request id,
//! with slot values following the request text.

use reflex_log::resolutions::{ResolutionLog, ResolutionsReport, NO_ROUTINE};
use reflex_log::{forget, render_text, LogOptions, Report, RequestLog, Store, RESOLUTIONS_FILE};
use reflex_types::{
    ActionRecord, AppId, CheckKind, CheckRecord, Clocks, CorrectionRecord, EntitySound, ExecMode,
    IntentRecord, LlmUsage, Recorder, RequestRecord, ResolutionRecord, Rung, Selector, SlotRecord,
    SlotType, SoundRecord, StepAction, Tier,
};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        static N: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "reflex-log-res-{}-{}-{name}",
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

/// Words that appear only as slot values and in the request text.
const CONTACT: &str = "Zebediah Quill";
const MESSAGE: &str = "meet at the lighthouse";

fn slot(name: &str, ty: SlotType, value: &str) -> SlotRecord {
    SlotRecord {
        name: name.into(),
        ty: Some(ty),
        value: Some(value.into()),
    }
}

fn resolution(id: &str) -> ResolutionRecord {
    ResolutionRecord {
        request_id: id.into(),
        intents: vec![
            IntentRecord {
                routine: Some("slack.dm".into()),
                verb: Some("send".into()),
                app: Some(AppId::from("slack")),
                slots: vec![
                    slot("contact", SlotType::Contact, CONTACT),
                    slot("text", SlotType::String, MESSAGE),
                ],
                skipped: false,
            },
            IntentRecord {
                routine: None,
                verb: Some("open".into()),
                app: None,
                slots: vec![SlotRecord::undeclared("page")],
                skipped: true,
            },
        ],
        retries: 2,
    }
}

fn request(id: &str) -> RequestRecord {
    RequestRecord {
        request_id: id.into(),
        request: format!("dm {CONTACT} {MESSAGE}"),
        tier: Tier::Reflex,
        routine: Some("slack.dm".into()),
        app: Some(AppId::from("slack")),
        route: Some("slack.dm#url".into()),
        request_end_unix_ms: 1_765_800_000_000,
        first_action_unix_ms: Some(1_765_800_000_100),
        done_unix_ms: Some(1_765_800_000_300),
        steps_run: 2,
        steps_skipped: 0,
        confirmations: 0,
        ok: true,
        source: None,
        dry_run: false,
        outcome: None,
    }
}

/// Writes one request through every recorder method, values included.
fn record_everything(log: &RequestLog) {
    let id = "q1";
    log.record_request(&request(id));
    log.record_resolution(&resolution(id));
    log.record_correction(&CorrectionRecord {
        request_id: id.into(),
        raw: format!("dm zebediah quil {MESSAGE}"),
        corrected: format!("dm {CONTACT} {MESSAGE}"),
        corrections: vec![],
        undone: false,
    });
    log.record_sound(&SoundRecord {
        request_id: id.into(),
        encoder: "enc".into(),
        routine: Some("slack.dm".into()),
        ok: true,
        utterance: vec![0.5; 4],
        entities: vec![EntitySound {
            slot: "contact".into(),
            entity: CONTACT.into(),
            vector: vec![0.25; 4],
        }],
    });
    log.record(&ActionRecord {
        request_id: id.into(),
        kind: reflex_types::ActionKind::Run,
        ts_unix_ms: 1,
        request: format!("dm {CONTACT} {MESSAGE}"),
        tier: Tier::Reflex,
        routine: Some("slack.dm".into()),
        step_index: 0,
        action: StepAction::AxPress(Selector::role("Button").with_title(CONTACT)),
        rung: Rung::Ax,
        mode: ExecMode::Background,
        clocks: Clocks::default(),
        check: Some(CheckRecord {
            predicate: format!("window.title == \"{CONTACT}\""),
            kind: CheckKind::Predicate,
            passed: true,
        }),
        gate: None,
        confirmation: None,
        retries: 2,
        usage: LlmUsage::default(),
        local_model_calls: 0,
        skipped: false,
        ok: true,
        error: Some(format!("no {MESSAGE}")),
    });
    log.record(&ActionRecord {
        action: StepAction::Type(MESSAGE.into()),
        check: None,
        error: None,
        ..ActionRecord {
            request_id: id.into(),
            kind: reflex_types::ActionKind::Run,
            ts_unix_ms: 2,
            request: String::new(),
            tier: Tier::Reflex,
            routine: None,
            step_index: 1,
            action: StepAction::Type(String::new()),
            rung: Rung::Keyboard,
            mode: ExecMode::Background,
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
    });
    assert_eq!(log.errors(), 0);
}

/// Every byte of every file in `dir`, as text.
fn all_files(dir: &Path) -> String {
    let mut out = String::new();
    for entry in fs::read_dir(dir).unwrap() {
        let p = entry.unwrap().path();
        out.push_str(&String::from_utf8_lossy(&fs::read(&p).unwrap()));
    }
    out
}

fn assert_no_value(dir: &Path) {
    let all = all_files(dir);
    for word in ["Zebediah", "zebediah", "Quill", "lighthouse"] {
        assert!(!all.contains(word), "{word} reached a file: {all}");
    }
}

fn read_resolutions(log: &RequestLog) -> Vec<ResolutionRecord> {
    ResolutionLog::load(&Store::new(log.resolutions_path().unwrap()))
        .unwrap()
        .records()
        .to_vec()
}

#[test]
fn resolutions_are_written_beside_the_request_log_with_values() {
    let dir = TempDir::new("plain");
    let log = RequestLog::open(dir.log(), LogOptions::default()).unwrap();
    log.record_resolution(&resolution("q1"));
    assert_eq!(log.errors(), 0);
    assert_eq!(
        log.resolutions_path().unwrap(),
        dir.0.join("logs").join(RESOLUTIONS_FILE)
    );
    assert_eq!(read_resolutions(&log), [resolution("q1")]);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(log.resolutions_path().unwrap())
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}

#[test]
fn text_logging_off_writes_no_slot_value_to_any_file() {
    let dir = TempDir::new("notext");
    let log = RequestLog::open(
        dir.log(),
        LogOptions {
            record_actions: true,
            ..LogOptions::default()
        },
    )
    .unwrap()
    .with_text_logging(false);
    record_everything(&log);
    assert_no_value(&dir.0.join("logs"));
    // Slot names, types, routines and retries are kept.
    let kept = read_resolutions(&log);
    assert_eq!(kept, [resolution("q1").without_values()]);
    assert_eq!(kept[0].intents[0].slots[0].name, "contact");
    assert_eq!(kept[0].intents[0].slots[0].ty, Some(SlotType::Contact));
    assert_eq!(kept[0].retries, 2);
    // Corrections are text only: none written.
    assert!(!log.corrections_path().unwrap().exists());
}

#[test]
fn hashed_mode_writes_no_slot_value_to_any_file() {
    let dir = TempDir::new("hashed");
    let log = RequestLog::open(
        dir.log(),
        LogOptions {
            hash_requests: true,
            record_actions: true,
        },
    )
    .unwrap();
    record_everything(&log);
    assert_no_value(&dir.0.join("logs"));
    assert_eq!(read_resolutions(&log), [resolution("q1").without_values()]);
}

#[test]
fn text_logging_can_be_switched_per_record() {
    let dir = TempDir::new("switch");
    let log = RequestLog::open(dir.log(), LogOptions::default()).unwrap();
    assert!(log.text_logging());
    log.set_text_logging(false);
    log.record_resolution(&resolution("q1"));
    log.set_text_logging(true);
    log.record_resolution(&resolution("q2"));
    let got = read_resolutions(&log);
    assert_eq!(got[0], resolution("q1").without_values());
    assert_eq!(got[1], resolution("q2"));
}

#[test]
fn the_log_switched_off_writes_no_resolution() {
    let log = RequestLog::off();
    log.record_resolution(&resolution("q1"));
    assert!(log.resolutions_path().is_none());
    assert_eq!(log.errors(), 0);
}

#[test]
fn report_counts_intents_slot_names_and_retries_and_never_shows_a_value() {
    let dir = TempDir::new("report");
    let log = RequestLog::open(dir.log(), LogOptions::default()).unwrap();
    log.record_request(&request("q1"));
    log.record_resolution(&resolution("q1"));
    log.record_request(&request("q2"));
    log.record_resolution(&ResolutionRecord {
        request_id: "q2".into(),
        intents: vec![IntentRecord {
            routine: Some("finder.open".into()),
            slots: vec![slot("folder", SlotType::Folder, "Quill papers")],
            ..IntentRecord::default()
        }],
        retries: 0,
    });
    // A later line for the same request replaces the earlier one.
    log.record_resolution(&ResolutionRecord {
        request_id: "q2".into(),
        intents: vec![IntentRecord {
            routine: Some("finder.open".into()),
            slots: vec![slot("folder", SlotType::Folder, "Quill papers")],
            ..IntentRecord::default()
        }],
        retries: 1,
    });
    // An unreadable line is counted, never shown.
    fs::OpenOptions::new()
        .append(true)
        .open(log.resolutions_path().unwrap())
        .and_then(|mut f| std::io::Write::write_all(&mut f, b"{not json Quill\n"))
        .unwrap();

    let requests = Store::new(dir.log()).load().unwrap();
    let res = ResolutionLog::load(&Store::new(log.resolutions_path().unwrap())).unwrap();
    let r = ResolutionsReport::build(&res);
    assert_eq!(r.requests, 2);
    assert_eq!(r.intents, 3);
    assert_eq!(r.skipped_intents, 1);
    assert_eq!(r.multi_intent_requests, 1);
    assert_eq!(r.intents_per_request, Some(1.5));
    assert_eq!(r.per_routine["slack.dm"], 1);
    assert_eq!(r.per_routine["finder.open"], 1);
    assert_eq!(r.per_routine[NO_ROUTINE], 1);
    assert_eq!(r.slot_names["contact"], 1);
    assert_eq!(r.slot_names["page"], 1);
    assert_eq!(r.retries, 3);
    assert_eq!(r.requests_retried, 2);
    assert_eq!(r.corrupt_lines, 1);

    let report = Report::build_full(&requests, &Default::default(), &res);
    assert_eq!(report.resolutions, r);
    let json = report.to_json();
    assert!(json.contains("\"retries\": 3"), "{json}");
    for word in ["Quill", "lighthouse"] {
        assert!(!json.contains(word), "{word} in the JSON report");
    }
    let text = render_text(&report);
    assert!(text.contains("Intents and retries"), "{text}");
    assert!(text.contains("retries            3"), "{text}");
    // The text report shows request text in its slowest-ten table, on your
    // terminal only; the intents section never shows a slot value.
    let mut section = String::new();
    r.render(&mut section);
    for word in ["Quill", "lighthouse"] {
        assert!(!section.contains(word), "{section}");
    }
    assert!(section.contains("contact"), "{section}");

    // `forget` removes the resolution log with the rest.
    let removed = forget(&dir.log()).unwrap();
    assert!(removed.contains(&RESOLUTIONS_FILE), "{removed:?}");
    assert!(!log.resolutions_path().unwrap().exists());
}

#[test]
fn the_cli_report_reads_the_resolution_log() {
    let dir = TempDir::new("cli");
    let log = RequestLog::open(dir.log(), LogOptions::default()).unwrap();
    log.record_request(&request("q1"));
    log.record_resolution(&resolution("q1"));
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_reflex-log"))
        .args(["--file", dir.log().to_str().unwrap(), "report", "--json"])
        .env("HOME", &dir.0)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["resolutions"]["intents"], 2);
    assert_eq!(v["resolutions"]["retries"], 2);
}
