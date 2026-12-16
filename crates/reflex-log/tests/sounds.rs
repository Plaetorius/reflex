//! Tests for the sound log: vectors only, compact encoding, hashing, the off
//! switch, eligibility counts and `forget`.

use reflex_log::hash::Hasher;
use reflex_log::sound::{self, ELIGIBLE_AT};
use reflex_log::{forget, LogOptions, RequestLog, Store, SOUNDS_FILE};
use reflex_types::{EntitySound, Recorder, RequestRecord, SoundRecord, Tier};
use serde_json::Value;
use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

/// A temp directory removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        static N: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "reflex-log-snd-{}-{}-{name}",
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

    fn sounds(&self) -> PathBuf {
        self.0.join("logs").join(SOUNDS_FILE)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn vector(dim: usize, seed: f32) -> Vec<f32> {
    (0..dim).map(|i| (i as f32 * 0.37 + seed).sin()).collect()
}

fn sound(id: &str, routine: Option<&str>, ok: bool, entities: &[(&str, &str)]) -> SoundRecord {
    SoundRecord {
        request_id: id.into(),
        encoder: "parakeet-tdt-0.6b-v2".into(),
        routine: routine.map(Into::into),
        ok,
        utterance: vector(1024, 0.5),
        entities: entities
            .iter()
            .enumerate()
            .map(|(i, (slot, entity))| EntitySound {
                slot: (*slot).into(),
                entity: (*entity).into(),
                vector: vector(1024, i as f32),
            })
            .collect(),
    }
}

fn request(id: &str, text: &str) -> RequestRecord {
    RequestRecord {
        request_id: id.into(),
        request: text.into(),
        tier: Tier::Reflex,
        routine: Some("slack.dm".into()),
        app: None,
        route: None,
        request_end_unix_ms: 1_765_800_000_000,
        first_action_unix_ms: None,
        done_unix_ms: None,
        steps_run: 0,
        steps_skipped: 0,
        confirmations: 0,
        ok: true,
        source: None,
        dry_run: false,
        outcome: None,
    }
}

fn bits(v: &[f32]) -> Vec<u32> {
    v.iter().map(|x| x.to_bits()).collect()
}

#[test]
fn sounds_round_trip_one_line_per_request_joined_by_id() {
    let dir = TempDir::new("roundtrip");
    let log = RequestLog::open(dir.log(), LogOptions::default()).unwrap();
    assert_eq!(log.sounds_path(), Some(dir.sounds().as_path()));
    let recorder: &dyn Recorder = &log;
    let a = sound("q1", Some("slack.dm"), true, &[("contact", "Jack Smith")]);
    let b = sound("q2", None, false, &[]);
    recorder.record_request(&request("q1", "dm jack smith hello"));
    recorder.record_sound(&a);
    recorder.record_request(&request("q2", "something unclear"));
    recorder.record_sound(&b);
    assert_eq!(log.errors(), 0);

    let raw = fs::read_to_string(dir.sounds()).unwrap();
    let lines: Vec<&str> = raw.lines().collect();
    assert_eq!(lines.len(), 2, "one line per request");
    for (line, want) in lines.iter().zip([&a, &b]) {
        let got = sound::decode(line).unwrap();
        assert_eq!(got.request_id, want.request_id);
        assert_eq!(got.encoder, want.encoder);
        assert_eq!(got.routine, want.routine);
        assert_eq!(got.ok, want.ok);
        assert_eq!(bits(&got.utterance), bits(&want.utterance));
        assert_eq!(got.entities.len(), want.entities.len());
        for (g, w) in got.entities.iter().zip(&want.entities) {
            assert_eq!((&g.slot, &g.entity), (&w.slot, &w.entity));
            assert_eq!(bits(&g.vector), bits(&w.vector));
        }
    }
    // Joined by request_id with the request log.
    let ids: BTreeSet<String> = Store::new(dir.log())
        .load()
        .unwrap()
        .records()
        .map(|r| r.id.clone())
        .collect();
    for line in &lines {
        assert!(ids.contains(&sound::decode(line).unwrap().request_id));
    }
    // The sound log never holds the request text.
    assert!(!raw.contains("hello") && !raw.contains("unclear"));
}

#[test]
fn a_written_line_holds_only_the_sound_record_fields() {
    let dir = TempDir::new("fields");
    let log = RequestLog::open(dir.log(), LogOptions::default()).unwrap();
    log.write_sound(&sound(
        "q1",
        Some("slack.dm"),
        true,
        &[("contact", "Jack Smith"), ("channel", "general")],
    ))
    .unwrap();
    let raw = fs::read_to_string(dir.sounds()).unwrap();
    let v: Value = serde_json::from_str(raw.lines().next().unwrap()).unwrap();
    let keys = |v: &Value| -> BTreeSet<String> { v.as_object().unwrap().keys().cloned().collect() };
    let set = |k: &[&str]| -> BTreeSet<String> { k.iter().map(|s| (*s).to_owned()).collect() };
    assert_eq!(
        keys(&v),
        set(&[
            "request_id",
            "encoder",
            "routine",
            "ok",
            "utterance",
            "entities"
        ])
    );
    assert_eq!(keys(&v["utterance"]), set(&["dim", "f32le"]));
    assert_eq!(v["utterance"]["dim"], 1024);
    for e in v["entities"].as_array().unwrap() {
        assert_eq!(keys(e), set(&["slot", "entity", "vector"]));
        assert_eq!(keys(&e["vector"]), set(&["dim", "f32le"]));
        assert!(
            e["vector"]["f32le"].is_string(),
            "packed, not a number array"
        );
    }
    // A line with an extra field (say, a transcript) is not accepted back.
    let mut extra = v.clone();
    extra["transcript"] = Value::from("hello");
    assert!(sound::decode(&extra.to_string()).is_err());
}

#[test]
fn bytes_per_request_for_1024_dimensions_and_two_entities() {
    let dir = TempDir::new("size");
    let log = RequestLog::open(dir.log(), LogOptions::default()).unwrap();
    log.write_sound(&sound(
        "r18f18bdae817fc60-77e1-0",
        Some("slack.dm"),
        true,
        &[("contact", "Jack Smith"), ("channel", "general")],
    ))
    .unwrap();
    let size = fs::metadata(dir.sounds()).unwrap().len();
    // Three vectors of 4096 bytes are 3 x 5464 base64 characters.
    assert!((16_392..16_392 + 400).contains(&size), "{size}");
    println!("SOUND_LINE_BYTES {size}");
    let year = size * 100 * 365;
    println!("SOUND_YEAR_BYTES {year}");
}

#[test]
fn hashed_mode_hashes_entity_names_with_the_request_salt() {
    let dir = TempDir::new("hashed");
    let opts = LogOptions {
        hash_requests: true,
        ..LogOptions::default()
    };
    let log = RequestLog::open(dir.log(), opts).unwrap();
    log.write_request(&request("q1", "dm jack smith")).unwrap();
    log.write_sound(&sound(
        "q1",
        Some("slack.dm"),
        true,
        &[("contact", "Jack Smith")],
    ))
    .unwrap();
    let raw = fs::read_to_string(dir.sounds()).unwrap();
    assert!(
        !raw.contains("Jack") && !raw.contains("jack"),
        "{}",
        &raw[..200]
    );
    let salt_owner = Hasher::load_or_create(dir.log().parent().unwrap()).unwrap();
    let got = sound::decode(raw.lines().next().unwrap()).unwrap();
    assert_eq!(got.entities[0].entity, salt_owner.hash("Jack Smith"));
    assert_eq!(got.routine.unwrap().as_str(), "slack.dm");
}

#[test]
fn an_off_log_writes_nothing() {
    let home = TempDir::new("off");
    let log = RequestLog::off();
    assert!(!log.is_on());
    assert_eq!(log.sounds_path(), None);
    log.record_request(&request("q1", "dm jack"));
    log.record_sound(&sound("q1", None, true, &[("contact", "Jack Smith")]));
    log.write_sound(&sound("q2", None, true, &[])).unwrap();
    assert_eq!(log.errors(), 0);
    assert_eq!(fs::read_dir(&home.0).unwrap().count(), 0);
}

#[test]
fn large_lines_from_many_threads_never_interleave() {
    let dir = TempDir::new("threads");
    let log = Arc::new(RequestLog::open(dir.log(), LogOptions::default()).unwrap());
    let handles: Vec<_> = (0..4)
        .map(|t| {
            let log = Arc::clone(&log);
            std::thread::spawn(move || {
                for i in 0..25 {
                    log.record_sound(&sound(
                        &format!("t{t}-{i}"),
                        Some("slack.dm"),
                        true,
                        &[("contact", "Jack Smith"), ("channel", "general")],
                    ));
                }
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }
    assert_eq!(log.errors(), 0);
    let raw = fs::read_to_string(dir.sounds()).unwrap();
    let ids: BTreeSet<String> = raw
        .lines()
        .map(|l| sound::decode(l).unwrap().request_id)
        .collect();
    assert_eq!(ids.len(), 100);
    assert_eq!(raw.lines().count(), 100);
}

#[test]
fn counts_give_the_eligibility_numbers() {
    let dir = TempDir::new("counts");
    let log = RequestLog::open(dir.log(), LogOptions::default()).unwrap();
    let mut n = 0;
    let mut put = |routine: Option<&str>, ok: bool, entities: &[(&str, &str)]| {
        n += 1;
        log.write_sound(&sound(&format!("q{n}"), routine, ok, entities))
            .unwrap();
    };
    // slack.dm: 12 samples, 11 successful -> eligible.
    for i in 0..12 {
        put(Some("slack.dm"), i != 0, &[("contact", "Jack Smith")]);
    }
    // notes.new: 10 samples, 9 successful -> not eligible.
    for i in 0..10 {
        put(Some("notes.new"), i != 0, &[("contact", "Maria Garcia")]);
    }
    // Exactly 10 successful: eligible ("at or above").
    for _ in 0..10 {
        put(None, true, &[("channel", "general")]);
    }
    let mut f = fs::OpenOptions::new()
        .append(true)
        .open(dir.sounds())
        .unwrap();
    f.write_all(b"{\"request_id\":\"x\",\"transcript\":\"SECRET_WORDS\"}\n")
        .unwrap();
    drop(f);
    // Another encoder's samples are counted apart.
    let mut other = sound("o1", Some("slack.dm"), true, &[("contact", "Jack Smith")]);
    other.encoder = "whisper-small".into();
    log.write_sound(&other).unwrap();

    let c = sound::count(&Store::new(dir.sounds())).unwrap();
    assert_eq!(c.samples, 33);
    assert_eq!(c.successful, 31);
    assert_eq!(c.corrupt.len(), 1);
    assert_eq!(c.corrupt[0].0, 33);
    assert!(!c.corrupt[0].1.contains("SECRET"));
    let enc = &c.encoders["parakeet-tdt-0.6b-v2"];
    assert_eq!((enc.samples, enc.successful), (32, 30));
    assert_eq!(enc.routines["slack.dm"].samples, 12);
    assert_eq!(enc.routines["slack.dm"].successful, 11);
    assert_eq!(enc.routines["notes.new"].successful, 9);
    assert_eq!(enc.entities["Jack Smith"].successful, 11);
    assert_eq!(enc.entities["Maria Garcia"].successful, 9);
    assert_eq!(enc.entities["general"].successful, ELIGIBLE_AT);
    assert_eq!(enc.eligible_routines, 1);
    assert_eq!(enc.eligible_entities, 2);
    let w = &c.encoders["whisper-small"];
    assert_eq!((w.samples, w.eligible_routines), (1, 0));

    let text = sound::render_counts(&c);
    assert!(text.contains("sound samples      33 (successful 31, unreadable lines 1)"));
    assert!(text.contains("routines at or above 10: 1 of 2"), "{text}");
    assert!(text.contains("entities at or above 10: 2 of 3"), "{text}");
    assert!(text
        .lines()
        .any(|l| l.starts_with("slack.dm") && l.ends_with("eligible")));
    assert!(text
        .lines()
        .any(|l| l.starts_with("notes.new") && !l.ends_with("eligible")));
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
fn binary_sounds_prints_counts_only_and_forget_removes_everything() {
    let home = TempDir::new("cli");
    let logs = home.0.join("Library/Application Support/Reflex/logs");
    let opts = LogOptions {
        hash_requests: true,
        record_actions: true,
    };
    let log = RequestLog::open(logs.join("requests.jsonl"), opts).unwrap();
    for i in 0..3 {
        log.write_request(&request(&format!("q{i}"), "dm jack"))
            .unwrap();
        log.write_sound(&sound(&format!("q{i}"), Some("slack.dm"), true, &[]))
            .unwrap();
    }
    fs::write(logs.join("actions.jsonl"), "{}\n").unwrap();
    let packed = fs::read_to_string(logs.join(SOUNDS_FILE)).unwrap();
    let some_base64 = &serde_json::from_str::<Value>(packed.lines().next().unwrap()).unwrap()
        ["utterance"]["f32le"]
        .as_str()
        .unwrap()[..40]
        .to_owned();

    let out = bin(&home.0, &["sounds"], b"");
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.contains("sound samples      3 (successful 3"),
        "{text}"
    );
    assert!(
        !text.contains(some_base64.as_str()),
        "vectors are never printed"
    );
    assert!(text.len() < 2000);

    // Declined: nothing deleted.
    let out = bin(&home.0, &["forget"], b"no\n");
    assert!(String::from_utf8_lossy(&out.stdout).contains("nothing deleted"));
    assert!(logs.join("requests.jsonl").exists() && logs.join(SOUNDS_FILE).exists());

    // Confirmed: the log and everything beside it go.
    let out = bin(&home.0, &["forget"], b"yes\n");
    assert!(out.status.success());
    let said = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(
        said.contains("requests.jsonl") && said.contains("sounds.jsonl"),
        "{said}"
    );
    assert!(
        !said.contains(&*home.0.to_string_lossy()),
        "no absolute path printed"
    );
    for name in [
        "requests.jsonl",
        SOUNDS_FILE,
        "actions.jsonl",
        ".request-hash-salt",
    ] {
        assert!(!logs.join(name).exists(), "{name} survived forget");
    }
    let out = bin(&home.0, &["forget", "--yes"], b"");
    assert!(String::from_utf8_lossy(&out.stdout).contains("nothing to delete"));

    // The library path does the same.
    log.write_sound(&sound("z", None, true, &[])).unwrap();
    assert_eq!(forget(&logs.join("requests.jsonl")).unwrap(), [SOUNDS_FILE]);
}
