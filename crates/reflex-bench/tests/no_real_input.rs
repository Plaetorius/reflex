//! This crate must never be able to post real input. The only sink it
//! builds is the fixture's in-memory world (`FixtureTarget`), wrapped at
//! most by the decorators in `sinks` and `cost`. These tests check the two things that
//! would have to change for that to stop being true: the source naming a
//! real platform sink, and the manifest pulling in a platform input crate
//! directly.
//!
//! One file may start processes: `src/compare/process.rs`, the real host
//! of `compare run`, which drives real apps only through other programs
//! (`reflex run --real`, the human's agent and check commands, `open -b`)
//! and only after `--i-am-at-the-keyboard`. Every other forbidden name is
//! still forbidden there.

use std::path::{Path, PathBuf};

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// Names that would reach real input or the real accessibility API. Built
/// from pieces so this file does not contain them.
fn forbidden() -> Vec<String> {
    [
        ("Mac", "Input"),
        ("Mac", "KillSwitch"),
        ("Mac", "Ax"),
        ("reflex_act::", "mac"),
        ("reflex_ax::", "mac"),
        ("CG", "Event"),
        ("objc", "2"),
        ("Keychain", "KeySource"),
        ("unsafe", " {"),
    ]
    .iter()
    .map(|(a, b)| format!("{a}{b}"))
    .collect()
}

/// Names that start a process. Built from pieces like [`forbidden`].
fn spawning() -> Vec<String> {
    [("std::process::", "Command"), ("Command::", "new")]
        .iter()
        .map(|(a, b)| format!("{a}{b}"))
        .collect()
}

/// The one file allowed to start processes.
const SPAWNING_FILE: &str = "src/compare/process.rs";

#[test]
fn no_source_file_names_a_real_sink() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    for dir in ["src", "tests", "examples", "benches"] {
        let d = root.join(dir);
        if d.is_dir() {
            rust_files(&d, &mut files);
        }
    }
    assert!(files.len() >= 10, "{files:?}");
    for f in &files {
        let text = std::fs::read_to_string(f).unwrap();
        for word in forbidden() {
            assert!(
                !text.contains(&word),
                "{} names {word:?}: this crate must not reach real input",
                f.display()
            );
        }
        if f != &root.join(SPAWNING_FILE) {
            for word in spawning() {
                assert!(
                    !text.contains(&word),
                    "{} names {word:?}: only {SPAWNING_FILE} may start a process",
                    f.display()
                );
            }
        }
    }
}

#[test]
fn the_spawning_file_exists_and_is_the_only_one() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(root.join(SPAWNING_FILE)).unwrap();
    assert!(spawning().iter().any(|w| text.contains(w)));
    // It refuses nothing itself: the refusal lives in the runner, which
    // checks the flag before the host is touched.
    let runner = std::fs::read_to_string(root.join("src/compare/run.rs")).unwrap();
    assert!(runner.contains("--i-am-at-the-keyboard"));
}

#[test]
fn the_manifest_has_no_platform_dependency() {
    let manifest =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml")).unwrap();
    let deps: Vec<&str> = manifest
        .lines()
        .skip_while(|l| l.trim() != "[dependencies]")
        .skip(1)
        .take_while(|l| !l.trim_start().starts_with('['))
        .filter(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#'))
        .map(|l| l.split(['=', '.']).next().unwrap().trim())
        .collect();
    let allowed = [
        "reflex-types",
        "reflex-act",
        "reflex-ax",
        "reflex-gate",
        "reflex-plan",
        "reflex-store",
        "reflex-match",
        "fixture-app",
        // Read-only system information (the load average).
        "sysctl",
        "serde",
        "serde_json",
        "thiserror",
        // The comparison task file's parser.
        "serde_yaml_ng",
        "regex",
    ];
    for d in &deps {
        assert!(allowed.contains(d), "unexpected dependency {d}");
    }
    assert!(
        !manifest.contains("target.'cfg"),
        "no platform-specific dependency table"
    );
}

#[test]
fn the_only_target_is_the_fixture() {
    // Every `impl Target for` in the crate is the fixture's.
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    rust_files(&root, &mut files);
    let impls: Vec<String> = files
        .iter()
        .flat_map(|f| {
            std::fs::read_to_string(f)
                .unwrap()
                .lines()
                .filter(|l| l.contains("impl Target for") || l.contains("impl InputSink for"))
                .map(|l| l.trim().to_owned())
                .collect::<Vec<_>>()
        })
        .collect();
    let mut impls = impls;
    impls.sort();
    assert_eq!(
        impls,
        vec![
            "impl InputSink for CostSink {",
            "impl InputSink for FlakySink {",
            "impl InputSink for StampSink {",
            "impl Target for FixtureTarget {",
        ]
    );
}
