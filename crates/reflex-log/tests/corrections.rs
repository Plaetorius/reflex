//! Tests for the correction log (D35), its report section, the review step
//! of `label`, and pruning of the sound log.

use reflex_log::corrections::{CorrectionLog, CorrectionReview, TermVerdict};
use reflex_log::hash::Hasher;
use reflex_log::sound;
use reflex_log::{
    forget, label_session, render_text, LogOptions, Report, RequestLog, Store, CORRECTIONS_FILE,
    SOUNDS_FILE,
};
use reflex_types::{
    Correction, CorrectionRecord, CorrectionRule, EntitySound, Recorder, RequestRecord,
    SoundRecord, TermSource, Tier,
};
use serde_json::Value;
use std::fs;
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

/// A temp directory removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        static N: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "reflex-log-cor-{}-{}-{name}",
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

    fn corrections(&self) -> PathBuf {
        self.0.join("logs").join(CORRECTIONS_FILE)
    }

    fn sounds(&self) -> PathBuf {
        self.0.join("logs").join(SOUNDS_FILE)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn run(id: &str, text: &str, ok: bool) -> RequestRecord {
    RequestRecord {
        request_id: id.into(),
        request: text.into(),
        tier: Tier::Reflex,
        routine: None,
        app: None,
        route: None,
        request_end_unix_ms: 1_765_800_000_000,
        first_action_unix_ms: None,
        done_unix_ms: None,
        steps_run: 1,
        steps_skipped: 0,
        confirmations: 0,
        ok,
        source: None,
        dry_run: false,
        outcome: None,
    }
}

fn fix(heard: &str, canonical: &str, rule: CorrectionRule, first: usize) -> Correction {
    Correction {
        heard: heard.into(),
        canonical: canonical.into(),
        rule,
        confidence: 0.9,
        source: TermSource::Project,
        first_word: first,
        last_word: first + heard.split(' ').count() - 1,
    }
}

fn record(
    id: &str,
    raw: &str,
    corrected: &str,
    fixes: Vec<Correction>,
    undone: bool,
) -> CorrectionRecord {
    CorrectionRecord {
        request_id: id.into(),
        raw: raw.into(),
        corrected: corrected.into(),
        corrections: fixes,
        undone,
    }
}

/// The hand-built log with known answers.
fn fill(log: &RequestLog) {
    use CorrectionRule::*;
    let rr = [
        ("q1", "open next j s docs", true),
        ("q2", "open next js for jack smyth", true),
        ("q3", "open slak", false),
        ("q4", "open x", true),
        ("q5", "open y", false),
    ];
    for (id, text, ok) in rr {
        log.record_request(&run(id, text, ok));
    }
    let cs = [
        record(
            "q1",
            "open next j s docs",
            "open NextJS docs",
            vec![fix("next j s", "NextJS", Alias, 1)],
            false,
        ),
        record(
            "q2",
            "open next js for jack smyth",
            "open NextJS for Jack Smith",
            vec![
                fix("next js", "NextJS", Alias, 1),
                fix("jack smyth", "Jack Smith", Phonetic, 4),
            ],
            true,
        ),
        record(
            "q3",
            "open slak",
            "open Slack",
            vec![fix("slak", "Slack", Fuzzy, 1)],
            false,
        ),
        record("q4", "open x", "open x", vec![], false),
        record("q5", "open y", "open y", vec![], false),
        // No request record for this one.
        record(
            "q6",
            "open vs code",
            "open VS Code",
            vec![fix("vs code", "VS Code", Alias, 1)],
            false,
        ),
    ];
    for c in &cs {
        log.record_correction(c);
    }
    assert_eq!(log.errors(), 0);
}

#[test]
fn correction_records_round_trip_one_line_per_request() {
    let dir = TempDir::new("roundtrip");
    let log = RequestLog::open(dir.log(), LogOptions::default()).unwrap();
    assert_eq!(log.corrections_path(), Some(dir.corrections().as_path()));
    fill(&log);
    let raw = fs::read_to_string(dir.corrections()).unwrap();
    let lines: Vec<CorrectionRecord> = raw
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 6);
    assert_eq!(lines[1].corrections.len(), 2);
    assert!(lines[1].undone);
    assert_eq!(lines[1].corrections[1].rule, CorrectionRule::Phonetic);
    assert_eq!(
        (
            lines[1].corrections[1].first_word,
            lines[1].corrections[1].last_word
        ),
        (4, 5)
    );
    let loaded = CorrectionLog::load(&Store::new(dir.corrections())).unwrap();
    assert_eq!(loaded.records().len(), 6);
    assert_eq!(loaded.get("q3").unwrap().corrected, "open Slack");
    // Each line holds only CorrectionRecord's fields.
    for line in raw.lines() {
        let v: Value = serde_json::from_str(line).unwrap();
        for k in v.as_object().unwrap().keys() {
            assert!(
                ["request_id", "raw", "corrected", "corrections", "undone"].contains(&k.as_str()),
                "{k}"
            );
        }
    }
}

#[test]
fn report_corrections_match_known_answers_and_proxies_are_named() {
    let dir = TempDir::new("report");
    let log = RequestLog::open(dir.log(), LogOptions::default()).unwrap();
    fill(&log);
    let store = Store::new(dir.log());

    // Review through label: q1 all right; q2 one wrong (an invalid pick
    // first), heard text was right, one missed term; q3 review skipped;
    // q4 intended text typed with nothing corrected; q5 quit.
    let answers = concat!(
        "1\nnextjs.docs\ny\n",
        "\n",
        "\n",
        "1\nslack.dm\ny\n",
        "w\n",
        "9\n",
        "2\n",
        "y\n",
        "1\n",
        "3\n\nn\n",
        "s\n",
        "1\nx.y\ny\n",
        "t\n",
        "open x\n",
        "\n",
        "q\n",
    );
    let mut out = Vec::new();
    let s = label_session(
        &store,
        &mut Cursor::new(answers.as_bytes().to_vec()),
        &mut out,
    )
    .unwrap();
    assert_eq!((s.labeled, s.quit), (4, true));
    let out = String::from_utf8(out).unwrap();
    assert!(
        out.contains("heard:     open next js for jack smyth"),
        "{out}"
    );
    assert!(
        out.contains("2. \"jack smyth\" -> \"Jack Smith\" (phonetic, 0.90)"),
        "{out}"
    );
    assert!(out.contains("please give numbers from the list"), "{out}");

    let loaded = store.load().unwrap();
    let reviews: Vec<Option<CorrectionReview>> = loaded
        .records()
        .map(|r| r.correction_review.clone())
        .collect();
    assert_eq!(reviews[0], Some(CorrectionReview::all_right(1, 0)));
    let q2 = reviews[1].clone().unwrap();
    assert_eq!(
        q2.verdicts,
        [
            TermVerdict {
                raw_right: false,
                corrected_right: true
            },
            TermVerdict {
                raw_right: true,
                corrected_right: false
            }
        ]
    );
    assert_eq!(q2.missed, 1);
    assert_eq!(reviews[2], None, "review skipped");
    assert_eq!(
        reviews[3].as_ref().unwrap().intended.as_deref(),
        Some("open x")
    );
    assert_eq!(reviews[4], None);

    let corrections = CorrectionLog::load(&Store::new(dir.corrections())).unwrap();
    let report = Report::build_with(&loaded, &corrections);
    let c = &report.corrections;
    assert_eq!((c.records, c.with_correction, c.corrupt_lines), (6, 4, 0));
    let alias = &c.per_rule["alias"];
    assert_eq!(
        (alias.corrections, alias.undone, alias.without_request),
        (3, 0, 1)
    );
    assert_eq!((alias.success.numerator, alias.success.denominator), (2, 2));
    let phon = &c.per_rule["phonetic"];
    assert_eq!((phon.corrections, phon.undone), (1, 1));
    assert_eq!((phon.success.numerator, phon.success.denominator), (0, 1));
    let fuzzy = &c.per_rule["fuzzy"];
    assert_eq!((fuzzy.corrections, fuzzy.undone), (1, 0));
    assert_eq!((fuzzy.success.numerator, fuzzy.success.denominator), (0, 1));
    let top: Vec<(&str, usize)> = c
        .top_canonical
        .iter()
        .map(|t| (t.canonical.as_str(), t.count))
        .collect();
    assert_eq!(
        top,
        [
            ("NextJS", 2),
            ("Jack Smith", 1),
            ("Slack", 1),
            ("VS Code", 1)
        ]
    );

    // Term error rate on the 3 reviewed requests: q1 1 term (wrong, then
    // right); q2 2 terms + 1 missed (before: alias wrong, phonetic right,
    // missed wrong; after: alias right, phonetic wrong, missed wrong); q4
    // reviewed with no term at stake.
    let t = &c.term_error_rate;
    assert_eq!(t.reviewed_requests, 3);
    assert_eq!((t.before.numerator, t.before.denominator), (3, 4));
    assert_eq!((t.after.numerator, t.after.denominator), (2, 4));
    assert_eq!(
        (t.before.percent, t.after.percent),
        (Some(75.0), Some(50.0))
    );

    let p = &c.proxies;
    assert_eq!(
        (p.corrections_kept.numerator, p.corrections_kept.denominator),
        (4, 5)
    );
    assert_eq!(
        (
            p.success_with_correction.numerator,
            p.success_with_correction.denominator
        ),
        (1, 3)
    );
    assert_eq!(
        (
            p.success_without_correction.numerator,
            p.success_without_correction.denominator
        ),
        (1, 2)
    );

    let text = render_text(&report);
    assert!(text.contains("requests corrected 4 of 6"), "{text}");
    assert!(text.contains("before correction  3/4 = 75.0%"), "{text}");
    assert!(text.contains("after correction   2/4 = 50.0%"), "{text}");
    assert!(
        text.contains("reviewed requests only (3 reviewed"),
        "{text}"
    );
    for (proxy, value) in [
        ("corrections kept", "4/5 = 80.0%"),
        ("success with a correction", "1/3 = 33.3%"),
        ("success with nothing corrected", "1/2 = 50.0%"),
    ] {
        let line = text.lines().find(|l| l.contains(proxy)).unwrap();
        assert!(
            line.trim_start().starts_with("proxy:") && line.contains(value),
            "{line}"
        );
    }
    // No proxy value is ever on a line that says "error rate".
    for l in text.lines().filter(|l| l.contains("error rate")) {
        for v in ["80.0%", "33.3%", "50.0%", "75.0%"] {
            assert!(!l.contains(v), "{l}");
        }
    }
    assert!(text.contains("not error rates"));
    assert!(text
        .lines()
        .any(|l| l.starts_with("alias") && l.contains("2/2 = 100.0%")));

    let json: Value = serde_json::from_str(&report.to_json()).unwrap();
    assert_eq!(json["corrections"]["per_rule"]["phonetic"]["undone"], 1);
    assert_eq!(
        json["corrections"]["term_error_rate"]["after"]["percent"],
        50.0
    );
    assert_eq!(
        json["corrections"]["proxies"]["corrections_kept"]["numerator"],
        4
    );
    assert_eq!(
        json["corrections"]["top_canonical"][0]["canonical"],
        "NextJS"
    );
}

#[test]
fn intended_text_gives_the_verdicts() {
    let rec = record(
        "q",
        "open next j s for jack smyth",
        "open NextJS for Jack Smith",
        vec![
            fix("next j s", "NextJS", CorrectionRule::Alias, 1),
            fix("jack smyth", "Jack Smith", CorrectionRule::Phonetic, 5),
        ],
        false,
    );
    let r = CorrectionReview::from_intended(&rec, "Open the NextJS docs for Jack Smyth!", 2);
    assert_eq!(
        r.verdicts,
        [
            TermVerdict {
                raw_right: false,
                corrected_right: true
            },
            TermVerdict {
                raw_right: true,
                corrected_right: false
            }
        ]
    );
    assert_eq!(r.missed, 2);

    // And through label, with `t`.
    let dir = TempDir::new("intended");
    let log = RequestLog::open(dir.log(), LogOptions::default()).unwrap();
    log.record_request(&run("q", "open next j s for jack smyth", true));
    log.record_correction(&rec);
    label_session(
        &Store::new(dir.log()),
        &mut Cursor::new(b"1\n\ny\nt\nOpen the NextJS docs for Jack Smyth!\n2\n".to_vec()),
        &mut Vec::new(),
    )
    .unwrap();
    let got = Store::new(dir.log()).load().unwrap();
    assert_eq!(got.records().next().unwrap().correction_review, Some(r));
}

#[test]
fn hashed_mode_hashes_the_texts_and_label_skips_the_review() {
    let dir = TempDir::new("hashed");
    let opts = LogOptions {
        hash_requests: true,
        ..LogOptions::default()
    };
    let log = RequestLog::open(dir.log(), opts).unwrap();
    fill(&log);
    let raw = fs::read_to_string(dir.corrections()).unwrap();
    for word in ["next", "NextJS", "Jack", "smyth", "slak", "Slack", "open"] {
        assert!(!raw.contains(word), "{word} stored in clear");
    }
    let salt = Hasher::load_or_create(dir.log().parent().unwrap()).unwrap();
    let got = CorrectionLog::load(&Store::new(dir.corrections())).unwrap();
    let q2 = got.get("q2").unwrap();
    assert_eq!(q2.raw, salt.hash("open next js for jack smyth"));
    assert_eq!(q2.corrected, salt.hash("open NextJS for Jack Smith"));
    assert_eq!(q2.corrections[1].heard, salt.hash("jack smyth"));
    assert_eq!(q2.corrections[1].canonical, salt.hash("Jack Smith"));
    assert_eq!(q2.corrections[1].rule, CorrectionRule::Phonetic);
    assert_eq!(q2.corrections[1].source, TermSource::Project);
    assert!(q2.undone);

    // No review question for hashed requests: three answers per request.
    let s = label_session(
        &Store::new(dir.log()),
        &mut Cursor::new(b"1\n\ny\n1\n\ny\n".to_vec()),
        &mut Vec::new(),
    )
    .unwrap();
    assert_eq!(s.labeled, 2);
}

#[test]
fn off_writes_nothing_and_forget_removes_the_correction_log() {
    let off = RequestLog::off();
    assert_eq!(off.corrections_path(), None);
    off.record_correction(&record("q", "a", "b", vec![], false));
    off.write_correction(&record("q", "a", "b", vec![], false))
        .unwrap();
    assert_eq!(off.errors(), 0);

    let dir = TempDir::new("forget");
    let log = RequestLog::open(dir.log(), LogOptions::default()).unwrap();
    fill(&log);
    assert!(dir.corrections().exists());
    let removed = forget(&dir.log()).unwrap();
    assert!(removed.contains(&CORRECTIONS_FILE), "{removed:?}");
    assert!(!dir.corrections().exists() && !dir.log().exists());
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
fn binary_report_counts_corrupt_correction_lines_without_their_text() {
    let home = TempDir::new("cli");
    let logs = home.0.join("Library/Application Support/Reflex/logs");
    let log = RequestLog::open(logs.join("requests.jsonl"), LogOptions::default()).unwrap();
    fill(&log);
    let mut f = fs::OpenOptions::new()
        .append(true)
        .open(logs.join(CORRECTIONS_FILE))
        .unwrap();
    f.write_all(b"{\"request_id\":\"bad\",\"raw\":\"SECRET_RAW\"}\n")
        .unwrap();
    drop(f);
    let out = bin(&home.0, &["report"], b"");
    assert_eq!(out.status.code(), Some(0));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("corrections line 7 skipped"), "{err}");
    assert!(!err.contains("SECRET_RAW"));
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("unreadable lines 1"), "{text}");

    let out = bin(&home.0, &["forget", "--yes"], b"");
    assert!(String::from_utf8_lossy(&out.stdout).contains("corrections.jsonl"));
    assert!(!logs.join(CORRECTIONS_FILE).exists());
}

fn sample(id: &str, encoder: &str, routine: Option<&str>, entities: &[&str]) -> SoundRecord {
    SoundRecord {
        request_id: id.into(),
        encoder: encoder.into(),
        routine: routine.map(Into::into),
        ok: true,
        utterance: vec![0.25; 8],
        entities: entities
            .iter()
            .map(|e| EntitySound {
                slot: "contact".into(),
                entity: (*e).into(),
                vector: vec![0.5; 8],
            })
            .collect(),
    }
}

fn ids(path: &Path) -> Vec<String> {
    fs::read_to_string(path)
        .unwrap()
        .lines()
        .filter_map(|l| sound::decode(l).ok().map(|r| r.request_id))
        .collect()
}

#[test]
fn prune_keeps_the_newest_n_per_routine_and_per_entity() {
    let dir = TempDir::new("prune");
    let log = RequestLog::open(dir.log(), LogOptions::default()).unwrap();
    let plan: [(&str, Option<&str>, &[&str]); 7] = [
        ("L1", Some("A"), &["E"]),
        ("L2", Some("A"), &[]),
        ("L3", Some("A"), &["E"]),
        ("L4", Some("B"), &[]),
        ("L5", Some("A"), &[]),
        ("L6", Some("A"), &["F"]),
        ("L7", Some("B"), &["E"]),
    ];
    for (id, routine, ents) in plan {
        log.write_sound(&sample(id, "enc", routine, ents)).unwrap();
    }
    // Another encoder's samples are pruned on their own.
    log.write_sound(&sample("O1", "other", Some("A"), &[]))
        .unwrap();
    let mut f = fs::OpenOptions::new()
        .append(true)
        .open(dir.sounds())
        .unwrap();
    f.write_all(b"not a sound line\n").unwrap();
    drop(f);
    // Nothing is pruned by writing: all samples are there.
    assert_eq!(ids(&dir.sounds()).len(), 8);

    let store = Store::new(dir.sounds());
    let p = sound::prune(&store, 2).unwrap();
    assert_eq!((p.kept, p.removed), (7, 2));
    assert_eq!(ids(&dir.sounds()), ["L3", "L4", "L5", "L6", "L7", "O1"]);
    assert!(fs::read_to_string(dir.sounds())
        .unwrap()
        .contains("not a sound line"));

    // Pruning again changes nothing, byte for byte.
    let before = fs::read(dir.sounds()).unwrap();
    let p = sound::prune(&store, 2).unwrap();
    assert_eq!(p.removed, 0);
    assert_eq!(fs::read(dir.sounds()).unwrap(), before);
    let counts = sound::count(&store).unwrap();
    assert_eq!(counts.encoders["enc"].routines["A"].samples, 3);
}

#[test]
fn binary_sounds_prune_only_when_asked() {
    let home = TempDir::new("cli-prune");
    let logs = home.0.join("Library/Application Support/Reflex/logs");
    let log = RequestLog::open(logs.join("requests.jsonl"), LogOptions::default()).unwrap();
    for i in 0..5 {
        log.write_sound(&sample(&format!("s{i}"), "enc", Some("A"), &[]))
            .unwrap();
    }
    let out = bin(&home.0, &["sounds"], b"");
    assert!(!String::from_utf8_lossy(&out.stdout).contains("pruned"));
    assert_eq!(ids(&logs.join(SOUNDS_FILE)).len(), 5);

    let out = bin(&home.0, &["sounds", "--prune"], b"");
    assert!(String::from_utf8_lossy(&out.stdout).contains("kept 5 samples, removed 0"));
    let out = bin(&home.0, &["sounds", "--prune", "--keep", "2"], b"");
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(text.contains("kept 2 samples, removed 3"), "{text}");
    assert_eq!(ids(&logs.join(SOUNDS_FILE)), ["s3", "s4"]);
    let out = bin(&home.0, &["sounds", "--keep=0"], b"");
    assert_eq!(out.status.code(), Some(2));
}
