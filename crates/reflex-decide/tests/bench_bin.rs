//! Verifies the command-line behavior of the reflex-decide benchmark binary.

use serde_json::Value;
use std::fs;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

const BENCH: &str = env!("CARGO_BIN_EXE_reflex-decide-bench");

fn fresh_temp_dir() -> std::path::PathBuf {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    // Tests run on threads of one process and the clock can repeat: the
    // counter keeps the names apart.
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "reflex-decide-bench-test-{}-{nonce}-{n}",
        std::process::id()
    ));
    fs::create_dir(&path).unwrap();
    path
}

#[test]
fn default_benchmark_runs_and_writes_json_report() {
    let dir = fresh_temp_dir();
    let json_path = dir.join("report.json");
    let output = Command::new(BENCH)
        .arg("--json")
        .arg(&json_path)
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(0));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("FAKE model"));
    assert!(stdout.contains("overall"));

    let report: Value = serde_json::from_slice(&fs::read(&json_path).unwrap()).unwrap();
    assert_eq!(report["model"], "fake-decider");
    assert!(report["overall"]["n"].as_u64().unwrap() >= 60);

    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn unknown_argument_exits_with_usage_error_code() {
    let output = Command::new(BENCH).arg("--nope").output().unwrap();
    assert_eq!(output.status.code(), Some(2));
}

#[cfg(not(any(feature = "candle", feature = "llama")))]
#[test]
fn model_argument_without_candle_reports_feature_requirement() {
    let output = Command::new(BENCH)
        .args(["--model", "/nonexistent.gguf"])
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("candle"));
}

#[test]
fn a_written_report_holds_no_absolute_path() {
    let dir = fresh_temp_dir();
    let json_path = dir.join("report.json");
    let data = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("data");
    let output = Command::new(BENCH)
        .arg("--routines")
        .arg(data.join("routines.json"))
        .arg("--frames")
        .arg(data.join("frames.json"))
        .arg("--questions")
        .arg(data.join("questions.jsonl"))
        .arg("--json")
        .arg(&json_path)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0));
    let json = fs::read_to_string(&json_path).unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    for text in [json.as_str(), &stdout] {
        assert!(!text.contains(env!("CARGO_MANIFEST_DIR")));
        assert!(!text.contains(&*dir.to_string_lossy()));
        if let Ok(home) = std::env::var("HOME") {
            assert!(!text.contains(&home), "home directory in output");
        }
        // No string value starts like an absolute path.
        assert!(!text.contains("\"/"), "absolute path in output");
        assert!(!text.contains(" /"), "absolute path in output");
    }
    let report: Value = serde_json::from_str(&json).unwrap();
    assert!(report["command"]
        .as_str()
        .unwrap()
        .contains("questions.jsonl"));
    fs::remove_dir_all(dir).unwrap();
}
