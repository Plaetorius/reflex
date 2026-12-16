//! The repository is public: nothing this crate writes or ships may carry
//! an absolute path or the user's name. Runs each runner into a temp
//! directory and reads back every file it wrote.

use reflex_bench::fixture::FixtureTarget;
use reflex_bench::h13::{self, H13Config, H13File, Timing};
use reflex_bench::inject::{run_injection, InjectConfig};
use reflex_bench::learn;
use reflex_bench::log::shown_path;
use reflex_bench::reaction::{run_reaction, ReactionConfig, ReactionMode};
use reflex_bench::suite::{run_suite, SuiteConfig};
use reflex_bench::target::Target;
use reflex_bench::task::TaskFile;
use reflex_bench::JsonlRecorder;
use reflex_types::Tier;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

/// Strings that must not appear: absolute path roots of this machine, the
/// home and temp directories, and the user name.
fn forbidden() -> Vec<String> {
    // Built from pieces so a grep of the crate for these roots stays empty.
    let mut v: Vec<String> = [
        ("/Us", "ers/"),
        ("/ho", "me/"),
        ("/pri", "vate/"),
        ("/var/fo", "lders/"),
        ("/tm", "p/"),
    ]
    .iter()
    .map(|(a, b)| format!("{a}{b}"))
    .collect();
    if let Some(home) = std::env::var_os("HOME") {
        v.push(home.to_string_lossy().into_owned());
    }
    v.push(std::env::temp_dir().to_string_lossy().into_owned());
    for var in ["USER", "LOGNAME"] {
        if let Ok(u) = std::env::var(var) {
            // The name is looked for as a path component, not as a bare
            // word: a login such as "runner" is also an ordinary word of
            // this crate's own text, and a name can only leak through a
            // path.
            if !u.is_empty() {
                v.push(format!("/{u}/"));
            }
        }
    }
    v.retain(|s| !s.is_empty() && s != "/");
    v
}

fn assert_clean(name: &str, text: &str) {
    for f in forbidden() {
        assert!(!text.contains(&f), "{name} contains {f:?}");
    }
}

#[test]
fn every_file_the_runners_write_is_free_of_paths_and_names() {
    let dir = tempfile::tempdir().unwrap();
    let file = |n: &str| dir.path().join(n);
    let open = |n: &str| Arc::new(JsonlRecorder::open_keeping(file(n)).unwrap());
    let tasks: Vec<_> = TaskFile::fixture().tasks.into_iter().take(6).collect();

    let quick = SuiteConfig {
        runs: 1,
        check_timeout: Duration::from_millis(300),
        end_timeout: Duration::from_millis(100),
        ..SuiteConfig::default()
    };
    run_suite(
        &FixtureTarget::default(),
        &tasks,
        &quick,
        &open("suite.jsonl"),
    );

    let inject = InjectConfig {
        failures: 2,
        check_timeout: Duration::from_millis(100),
        end_timeout: Duration::from_millis(100),
        ..InjectConfig::default()
    };
    let t1: Vec<_> = tasks
        .iter()
        .filter(|t| t.tiers.contains(&Tier::Reflex))
        .cloned()
        .collect();
    run_injection(
        &FixtureTarget::default(),
        &t1,
        &inject,
        &open("inject.jsonl"),
    )
    .unwrap();

    learn::run_learning(2, &learn::default_cost(), &open("routes.jsonl")).unwrap();

    let h = H13File::builtin();
    let config = H13Config {
        timing: Timing {
            scale: 0.02,
            ..Timing::default()
        },
        ..H13Config::default()
    };
    h13::run_h13(&h.requests[..1], &config, &open("h13.jsonl")).unwrap();

    let reaction = TaskFile::parse(
        r#"{"tasks": [{"name": "r", "app": "fixture", "request": "r",
        "setup": [{"open": "reflexfixture://reaction?seed=3"}],
        "steps": [{"press": "cmd+k", "irreversible": false}], "goal": "exists(id=reaction)"}]}"#,
    )
    .unwrap()
    .tasks
    .remove(0);
    let env = FixtureTarget::default().prepare(&reaction).unwrap();
    let rc = ReactionConfig {
        clicks: 3,
        ..ReactionConfig::default()
    };
    run_reaction(
        &env,
        ReactionMode::Direct,
        &rc,
        &open("reaction.jsonl"),
        None,
    )
    .unwrap();

    let mut seen = 0;
    for entry in std::fs::read_dir(dir.path()).unwrap() {
        let path = entry.unwrap().path();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.is_empty(), "{} is empty", path.display());
        assert_clean(&path.file_name().unwrap().to_string_lossy(), &text);
        seen += 1;
    }
    assert_eq!(seen, 5);
}

#[test]
fn the_results_files_are_free_of_paths_and_names() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = reflex_bench::measure::MeasureConfig::new(dir.path().join("out"));
    config.tasks.truncate(4);
    config.runs = 1;
    config.failures = 1;
    config.machine_label = Some("test machine".into());
    reflex_bench::measure::run(&config).unwrap();
    let mut seen = 0;
    for entry in std::fs::read_dir(dir.path().join("out")).unwrap() {
        let path = entry.unwrap().path();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.is_empty(), "{} is empty", path.display());
        assert_clean(&path.file_name().unwrap().to_string_lossy(), &text);
        seen += 1;
    }
    assert_eq!(
        seen, 5,
        "results.json, results.md, suite.jsonl, inject.jsonl, inject-late.jsonl"
    );
}

#[test]
fn printed_paths_are_never_absolute() {
    let tmp = std::env::temp_dir().join("reflex-bench").join("x.jsonl");
    assert_eq!(shown_path(&tmp), "$TMPDIR/reflex-bench/x.jsonl");
    let here = std::env::current_dir()
        .unwrap()
        .join("target")
        .join("y.jsonl");
    assert_eq!(
        shown_path(&here),
        Path::new("target").join("y.jsonl").display().to_string()
    );
    assert_eq!(shown_path(Path::new("rel/z.jsonl")), "rel/z.jsonl");
    if let Some(home) = std::env::var_os("HOME") {
        let p = Path::new(&home)
            .join("somewhere-else-reflex")
            .join("w.jsonl");
        let shown = shown_path(&p);
        assert!(
            shown.starts_with("~/") || shown.starts_with("$TMPDIR/"),
            "{shown}"
        );
    }
    assert_eq!(
        shown_path(Path::new("/opt/elsewhere/v.jsonl")),
        ".../v.jsonl"
    );
    for p in [tmp, here] {
        assert_clean("shown path", &shown_path(&p));
    }
}

#[test]
fn the_shipped_files_carry_no_path_or_name() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = vec![root.join("Cargo.toml")];
    for dir in ["tasks", "src", "tests"] {
        files.extend(walk(&root.join(dir)));
    }
    let readme = root.join("README.md");
    if readme.exists() {
        files.push(readme);
    }
    for f in files {
        let text = std::fs::read_to_string(&f).unwrap();
        // This file names the roots it looks for; check the others only.
        if f.file_name().is_some_and(|n| n == "privacy.rs") {
            continue;
        }
        assert_clean(&f.strip_prefix(root).unwrap().display().to_string(), &text);
    }
}

fn walk(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let p = entry.unwrap().path();
        if p.is_dir() {
            out.extend(walk(&p));
        } else {
            out.push(p);
        }
    }
    out
}
