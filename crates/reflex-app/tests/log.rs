//! `reflex log failures` and `reflex log report` on a request log the
//! session wrote, against the fixture world. Request texts only with
//! `--text`.

use reflex_app::cli::log_command;
use reflex_app::setup::fixture_parts;
use reflex_app::{Input, Session};
use reflex_types::{ActError, AppId, ExecMode, InputSink, StepAction};
use std::sync::Arc;

struct Broken;

impl InputSink for Broken {
    fn perform(
        &self,
        _app: Option<&AppId>,
        _action: &StepAction,
        _background: bool,
    ) -> Result<(), ActError> {
        Err(ActError::Platform("broken on purpose".into()))
    }
}

struct Yes;

impl reflex_types::Confirmer for Yes {
    fn confirm(&self, _d: &str, _g: &reflex_types::GateDecision) -> bool {
        true
    }
}

const FAILING: &str = "mute fixture";
const UNMATCHED: &str = "rearrange the zebra sock drawer";

fn written_log(dir: &std::path::Path) -> std::path::PathBuf {
    let path = dir.join("requests.jsonl");
    let log = reflex_log::RequestLog::open(&path, reflex_log::LogOptions::default()).unwrap();
    let mut parts = fixture_parts(
        Arc::new(fixture_app::FixtureWorld::new()),
        ExecMode::Drive,
        Arc::new(Yes),
        Arc::new(log),
    )
    .unwrap();
    parts.sink = Arc::new(Broken);
    let mut s = Session::new(parts, Arc::new(|_| {})).unwrap();
    s.handle(Input::Typed(FAILING.into()));
    s.handle(Input::Typed(UNMATCHED.into()));
    path
}

fn run(path: &std::path::Path, args: &[&str], text: bool) -> String {
    let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
    let mut w = Vec::new();
    log_command(path, &args, text, &mut w).unwrap();
    String::from_utf8(w).unwrap()
}

#[test]
fn failures_show_the_request_text_only_when_asked() {
    let dir = tempfile::tempdir().unwrap();
    let path = written_log(dir.path());
    let plain = run(&path, &["failures"], false);
    assert!(plain.contains("fixture.mute"), "{plain}");
    assert!(!plain.contains(FAILING), "{plain}");
    let with = run(&path, &["failures", "-n", "5"], true);
    assert!(with.contains(FAILING), "{with}");
    let mut w = Vec::new();
    assert!(log_command(&path, &["failures".into(), "-n".into()], false, &mut w).is_err());
}

#[test]
fn the_report_lists_unmatched_texts_only_when_asked() {
    let dir = tempfile::tempdir().unwrap();
    let path = written_log(dir.path());
    let plain = run(&path, &["report"], false);
    assert!(plain.contains("no_match"), "{plain}");
    assert!(!plain.contains("zebra"), "{plain}");
    let with = run(&path, &["report"], true);
    assert!(with.contains(UNMATCHED), "{with}");
}
