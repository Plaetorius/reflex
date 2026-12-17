//! One engine acts at a time (`src/lock.rs`): a second `serve`, or a `run`
//! with `--real`, is refused with `already_running` and exit code 75; dry
//! runs and the fixture target take no lock; a lock held by a process that
//! dies is free again. Temporary folders only; nothing acts.

use reflex_app::cli::{engine_lock, parse};
use reflex_app::lock::{acquire, EXIT_ALREADY_RUNNING, LOCK_FILE};
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

const HOLD_ENV: &str = "REFLEX_TEST_HOLD_LOCK_IN";

fn opts(args: &[&str]) -> reflex_app::cli::Options {
    parse(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>()).unwrap()
}

#[test]
fn a_second_engine_is_refused_and_dry_runs_need_no_lock() {
    let dir = tempfile::tempdir().unwrap();
    let held = engine_lock(&opts(&["serve"]), "serve", Some(dir.path()))
        .unwrap()
        .expect("serve takes the lock");
    for (args, cmd) in [
        (&["serve"][..], "serve"),
        (&["--real", "run", "x"][..], "run"),
        (&["--real", "repl"][..], "repl"),
    ] {
        let (line, code) = engine_lock(&opts(args), cmd, Some(dir.path())).unwrap_err();
        assert_eq!(code, EXIT_ALREADY_RUNNING, "{args:?}");
        assert!(line.starts_with("already_running: "), "{line}");
        assert!(line.contains(&std::process::id().to_string()), "{line}");
    }
    // Dry runs, the fixture target and other commands take none.
    for (args, cmd) in [
        (&["run", "x"][..], "run"),
        (&["--dry", "run", "x"][..], "run"),
        (&["--target", "fixture", "serve"][..], "serve"),
        (&["--target", "fixture", "--real", "run", "x"][..], "run"),
        (&["log"][..], "log"),
    ] {
        assert!(
            engine_lock(&opts(args), cmd, Some(dir.path()))
                .unwrap()
                .is_none(),
            "{args:?}"
        );
    }
    drop(held);
    assert!(engine_lock(&opts(&["serve"]), "serve", Some(dir.path()))
        .unwrap()
        .is_some());
}

#[test]
fn no_support_folder_refuses_an_engine_that_needs_the_lock() {
    let (_, code) = engine_lock(&opts(&["serve"]), "serve", None).unwrap_err();
    assert_eq!(code, 1);
}

/// Not a test on its own: run by the next test in a child process, it
/// holds the lock in the folder it is given until it is killed.
#[test]
fn hold_the_lock_for_a_parent_test() {
    let Some(dir) = std::env::var_os(HOLD_ENV) else {
        return;
    };
    let _lock = acquire(Path::new(&dir)).unwrap();
    std::fs::write(Path::new(&dir).join("held"), "").unwrap();
    std::thread::sleep(Duration::from_secs(60));
}

#[test]
fn a_lock_held_by_a_process_that_dies_is_free_again() {
    let dir = tempfile::tempdir().unwrap();
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["hold_the_lock_for_a_parent_test", "--exact", "--nocapture"])
        .env(HOLD_ENV, dir.path())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    while !dir.path().join("held").exists() {
        assert!(Instant::now() < deadline, "the child never took the lock");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(acquire(dir.path()).is_err(), "held by the child");
    // Killed outright, as in a crash: the file stays, the lock does not.
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(dir.path().join(LOCK_FILE).exists());
    assert!(acquire(dir.path()).is_ok());
}
