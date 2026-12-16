//! Ask once, then remember (D40), through the session against the headless
//! fixture world. A fake gate decides which reasons each step carries; a
//! counting prompt answers. No test touches a real app.

use fixture_app::FixtureWorld;
use reflex_act::{ManualKillSwitch, MemoryRecorder};
use reflex_app::cli::confirms_command;
use reflex_app::confirms::ConfirmMemory;
use reflex_app::pick::RoutinePicker;
use reflex_app::setup::fixture_parts;
use reflex_app::{Input, Parts, Session, UiEvent};
use reflex_plan::pick::{PickError, RoutineOption, RoutinePick};
use reflex_types::{
    CancelToken, ConfirmAt, Confirmer, ExecMode, GateDecision, GateInput, RoutineId, SafetyGate,
    Verdict,
};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// Asks for a confirmation on every step, with the reasons the test sets.
struct Gate(Mutex<Vec<String>>);

impl Gate {
    fn new(reasons: &[&str]) -> Arc<Self> {
        Arc::new(Gate(Mutex::new(
            reasons.iter().map(|r| r.to_string()).collect(),
        )))
    }
}

impl SafetyGate for Gate {
    fn assess(&self, _input: &GateInput) -> GateDecision {
        GateDecision {
            verdict: Verdict::Confirm,
            reasons: self.0.lock().unwrap().clone(),
            countdown_ms: 3000,
        }
    }
}

/// Answers every prompt the same way and counts them.
struct Prompt {
    yes: bool,
    asked: AtomicUsize,
}

impl Confirmer for Prompt {
    fn confirm(&self, _description: &str, _decision: &GateDecision) -> bool {
        self.asked.fetch_add(1, Ordering::SeqCst);
        self.yes
    }
}

struct H {
    session: Session,
    world: Arc<FixtureWorld>,
    prompt: Arc<Prompt>,
    memory: Arc<ConfirmMemory>,
    _events: Arc<Mutex<Vec<UiEvent>>>,
}

fn harness(mode: ExecMode, yes: bool, reasons: &[&str], tweak: impl FnOnce(&mut Parts)) -> H {
    let world = Arc::new(FixtureWorld::new());
    let prompt = Arc::new(Prompt {
        yes,
        asked: AtomicUsize::new(0),
    });
    let memory = Arc::new(ConfirmMemory::in_memory());
    let recorder = Arc::new(MemoryRecorder::new());
    let mut parts = fixture_parts(world.clone(), mode, prompt.clone(), recorder).unwrap();
    parts.kill = Arc::new(ManualKillSwitch::new());
    parts.gate = Gate::new(reasons);
    parts.confirm_memory = Some(memory.clone());
    tweak(&mut parts);
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = {
        let e = events.clone();
        Arc::new(move |x: UiEvent| e.lock().unwrap().push(x))
    };
    H {
        session: Session::new(parts, sink).unwrap(),
        world,
        prompt,
        memory,
        _events: events,
    }
}

impl H {
    fn typed(&mut self, text: &str) {
        self.session.handle(Input::Typed(text.into()));
    }
    fn asked(&self) -> usize {
        self.prompt.asked.load(Ordering::SeqCst)
    }
    fn muted(&self) -> bool {
        self.world.model().muted()
    }
}

const SUBMIT: &[&str] = &["submit:unknown-effect"];

#[test]
fn the_first_time_asks_and_a_yes_is_not_asked_again() {
    let mut h = harness(ExecMode::Drive, true, SUBMIT, |_| {});
    h.typed("mute fixture");
    assert_eq!(h.asked(), 1, "the first time asks");
    assert!(h.muted());
    h.typed("unmute fixture");
    assert_eq!(h.asked(), 2, "another routine asks for itself");
    assert!(!h.muted());
    h.typed("mute fixture");
    assert_eq!(h.asked(), 2, "the second time runs without a prompt");
    assert!(h.muted(), "and it still ran");
    let ids: Vec<_> = h
        .memory
        .list()
        .into_iter()
        .map(|r| (r.routine.as_str().to_owned(), r.route, r.step, r.reasons))
        .collect();
    let submit = vec!["submit:unknown-effect".to_string()];
    assert_eq!(
        ids,
        vec![
            ("fixture.mute".into(), 0, 0, submit.clone()),
            ("fixture.unmute".into(), 0, 0, submit),
        ]
    );
    for r in h.memory.list() {
        assert!(!r.action.is_empty(), "{r:?}");
    }
}

#[test]
fn a_no_is_not_remembered() {
    let mut h = harness(ExecMode::Drive, false, SUBMIT, |_| {});
    h.typed("mute fixture");
    assert_eq!(h.asked(), 1);
    assert!(!h.muted(), "declined, so nothing ran");
    h.typed("mute fixture");
    assert_eq!(h.asked(), 2, "asked again");
    assert!(h.memory.list().is_empty());
}

/// Says yes to `mute`, `unmute`, `mute` and expects three prompts and an
/// empty memory.
fn never_remembered(mode: ExecMode, reasons: &[&str]) {
    let mut h = harness(mode, true, reasons, |_| {});
    for line in ["mute fixture", "unmute fixture", "mute fixture"] {
        h.typed(line);
    }
    if mode == ExecMode::Drive {
        assert_eq!(h.asked(), 3, "{reasons:?}");
    }
    assert!(h.memory.list().is_empty(), "{reasons:?}");
}

#[test]
fn a_declared_risk_is_never_remembered() {
    never_remembered(ExecMode::Drive, &["declared:delete"]);
    never_remembered(ExecMode::Drive, &["submit:unknown-effect", "declared:send"]);
}

#[test]
fn secure_and_chord_reasons_are_never_remembered() {
    for reasons in [
        &["secure-field"][..],
        &["secure-unknown"],
        &["submit:unknown-effect", "secure-unknown"],
        &["chord:cmd+q"],
        &["submit:unknown-effect", "chord:cmd+w"],
        &["ctrl-chord:ctrl+c"],
        &["unknown-target"],
    ] {
        never_remembered(ExecMode::Drive, reasons);
    }
}

#[test]
fn different_reasons_ask_again() {
    let mut h = harness(ExecMode::Drive, true, SUBMIT, |_| {});
    h.typed("mute fixture");
    h.typed("unmute fixture");
    assert_eq!(h.asked(), 2);
    // The same step now carries another reason as well.
    let mut h2 = harness(
        ExecMode::Drive,
        true,
        &["submit:unknown-effect", "word:delete"],
        |p| p.confirm_memory = Some(h.memory.clone()),
    );
    h2.typed("mute fixture");
    assert_eq!(h2.asked(), 1, "the remembered yes covers only its reasons");
    assert_eq!(h.memory.list().len(), 2, "and nothing new is remembered");
}

#[test]
fn a_dry_run_never_records() {
    never_remembered(ExecMode::DryRun, SUBMIT);
}

#[test]
fn an_irreversible_routine_is_never_remembered() {
    // `fixture.quit` is irreversible (and its step declares a risk); the
    // fake gate gives it only the rememberable reason.
    let mut h = harness(ExecMode::Drive, true, SUBMIT, |p| {
        p.apps = None;
    });
    h.typed("open the fixture app");
    h.memory.clear().unwrap();
    let before = h.asked();
    h.typed("quit the fixture app");
    h.typed("open the fixture app");
    h.memory.clear().unwrap();
    h.typed("quit the fixture app");
    assert_eq!(h.asked(), before + 3, "quit asked both times");
    assert!(
        h.memory
            .list()
            .iter()
            .all(|r| r.routine.as_str() != "fixture.quit"),
        "{:?}",
        h.memory.list()
    );
}

/// Picks `fixture.mute` for every request.
struct PicksMute;

impl RoutinePicker for PicksMute {
    fn pick(
        &self,
        _request: &str,
        _options: &[RoutineOption],
        _cancel: &CancelToken,
    ) -> Result<RoutinePick, PickError> {
        Ok(RoutinePick {
            routine: Some(RoutineId::from("fixture.mute")),
            ..RoutinePick::default()
        })
    }
}

#[test]
fn a_model_pick_is_never_remembered() {
    let mut h = harness(ExecMode::Drive, true, SUBMIT, |p| {
        p.picker = Some(Arc::new(PicksMute));
    });
    h.typed("Make the Fixture quiet");
    // "Did you mean" and then the step's own prompt.
    assert_eq!(h.asked(), 2);
    assert!(h.muted(), "the pick ran");
    assert!(h.memory.list().is_empty(), "{:?}", h.memory.list());
}

#[test]
fn forget_asks_again() {
    let mut h = harness(ExecMode::Drive, true, SUBMIT, |_| {});
    h.typed("mute fixture");
    h.typed("unmute fixture");
    assert_eq!(h.asked(), 2);
    assert_eq!(h.memory.forget("fixture.mute"), Ok(1));
    h.typed("mute fixture");
    assert_eq!(h.asked(), 3, "forgotten, so it asks");
    h.typed("unmute fixture");
    assert_eq!(h.asked(), 3, "the other routine is still remembered");
}

#[test]
fn the_confirms_command_lists_forgets_and_clears_a_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("confirms.json");
    let memory = ConfirmMemory::at(&path);
    let reasons = vec!["submit:unknown-effect".to_string()];
    let at = |route, step| ConfirmAt {
        route,
        step,
        action: "press return".into(),
    };
    memory.remember(&RoutineId::from("fixture.mute"), &at(0, 0), &reasons);
    memory.remember(&RoutineId::from("fixture.unmute"), &at(0, 0), &reasons);
    memory.remember(&RoutineId::from("fixture.unmute"), &at(1, 2), &reasons);

    let run = |memory: &ConfirmMemory, args: &[&str]| {
        let mut out = Vec::new();
        let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        confirms_command(memory, &args, &mut out).map(|()| String::from_utf8(out).unwrap())
    };
    // A restart reads the same file.
    let again = ConfirmMemory::at(&path);
    let list = run(&again, &["list"]).unwrap();
    assert!(
        list.contains("fixture.mute  route 0 step 0  press return  (submit:unknown-effect)"),
        "{list}"
    );
    assert!(list.ends_with("3 remembered confirmations\n"), "{list}");

    let forgot = run(&again, &["forget", "fixture.unmute"]).unwrap();
    assert_eq!(forgot, "Forgot 2 for fixture.unmute: it asks again\n");
    assert!(
        run(&again, &["forget", "fixture.unmute"]).is_err(),
        "nothing left"
    );
    assert!(run(&again, &["forget"]).is_err(), "an id is needed");
    assert_eq!(ConfirmMemory::at(&path).list().len(), 1, "saved");

    let cleared = run(&again, &["clear"]).unwrap();
    assert_eq!(cleared, "Forgot 1: every confirmation asks again\n");
    assert!(ConfirmMemory::at(&path).list().is_empty());
    assert!(run(&again, &["bogus"]).is_err());
}
