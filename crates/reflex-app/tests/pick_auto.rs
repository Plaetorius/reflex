//! A routine the model picks runs straight away when it is safe
//! (`pick_auto_run`, `reflex_app::pick::auto_run`): no "Did you mean …?",
//! the intended line and "Understood as: …", the gate and the executor as
//! for any run, learned only once its check passed, forgotten by an undo
//! right after. A risky, an irreversible pick, or one with a slot value the
//! user never said, still asks. The headless fixture world and a fake
//! picker: no network, no real app.

use fixture_app::FixtureWorld;
use reflex_act::{ManualKillSwitch, MemoryRecorder};
use reflex_app::pick::RoutinePicker;
use reflex_app::session::{Loaded, StoreLoader};
use reflex_app::settings::SessionSetting;
use reflex_app::setup::{fixture_parts, FixtureLoader};
use reflex_app::{Input, Session, Status, UiEvent};
use reflex_plan::pick::{PickError, RoutineOption, RoutinePick};
use reflex_types::{
    ActError, AppId, CancelToken, Confirmer, ExecMode, GateDecision, InputSink, Routine, RoutineId,
    StepAction, Tier,
};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

/// Answers one routine with these slot values, every time.
struct Picks(RoutinePick, Mutex<usize>);

impl RoutinePicker for Picks {
    fn pick(
        &self,
        _: &str,
        _: &[RoutineOption],
        _: &CancelToken,
    ) -> Result<RoutinePick, PickError> {
        *self.1.lock().unwrap() += 1;
        Ok(self.0.clone())
    }
}

fn picks(id: &str, slots: &[(&str, &str)]) -> Arc<Picks> {
    Arc::new(Picks(
        RoutinePick {
            routine: Some(RoutineId::from(id)),
            slots: slots
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect::<BTreeMap<_, _>>(),
            ..RoutinePick::default()
        },
        Mutex::new(0),
    ))
}

/// Says no to every prompt and keeps what it was asked.
#[derive(Default)]
struct No(Mutex<Vec<String>>);

impl Confirmer for No {
    fn confirm(&self, description: &str, _: &GateDecision) -> bool {
        self.0.lock().unwrap().push(description.to_owned());
        false
    }
}

/// The fixture sink, failing every action.
struct Broken;

impl InputSink for Broken {
    fn perform(&self, _: Option<&AppId>, _: &StepAction, _: bool) -> Result<(), ActError> {
        Err(ActError::Platform("broken on purpose".into()))
    }
}

/// Routines no trigger of the fixture says, for the model to pick.
const ROUTINES: &[&str] = &[
    // Safe in every way but its keyboard route: `return` has an unknown
    // effect, the gate asks.
    r#"id: zz.submit_search
verb: search
triggers: ["submit the fixture search"]
reversible: true
source: app_map
status: active
valid_for: { app: fixture }
routes:
  - via: ui
    steps:
      - { press: return }
"#,
    // A menu routine: irreversible, it asks on first use.
    r#"id: menu.fixture.view_compact
verb: show
triggers: ["compact view in fixture"]
reversible: false
source: app_map
status: active
valid_for: { app: fixture }
routes:
  - via: ui
    steps:
      - { press: "cmd+1", risk: menu }
"#,
    // A conversation by its link: safe, with a slot.
    r#"id: zz.show_person
verb: show
triggers: ["show the fixture chat with {person}"]
slots:
  person: { type: Contact, app: fixture, resolve: entity_cache, missing: ask }
reversible: true
source: app_map
status: active
valid_for: { app: fixture }
routes:
  - via: link
    open: "reflexfixture://user?id={person.user_id}"
    expect: 'window.title == "Fixture - {person.name}"'
"#,
];

/// The fixture's routines and the ones above.
struct Loader(FixtureLoader);

impl StoreLoader for Loader {
    fn store(&self) -> Option<Arc<dyn reflex_types::Store>> {
        self.0.store()
    }
    fn load(&self) -> Result<Loaded, String> {
        let loaded = self.0.load()?;
        for y in ROUTINES {
            let r: Routine = serde_yaml_ng::from_str(y).map_err(|e| e.to_string())?;
            loaded.store.put_routine(&r).map_err(|e| e.to_string())?;
        }
        Ok(loaded)
    }
    fn learn_phrase(
        &self,
        p: &reflex_types::LearnedPhrase,
    ) -> Result<reflex_store::Learned, String> {
        self.0.learn_phrase(p)
    }
    fn forget_phrase(&self, phrase: &str) -> Result<bool, String> {
        self.0.forget_phrase(phrase)
    }
    fn learned_phrases(&self) -> Result<Vec<reflex_types::LearnedPhrase>, String> {
        self.0.learned_phrases()
    }
    fn record_phrase_result(
        &self,
        phrase: &str,
        ok: bool,
    ) -> Result<reflex_store::PhraseResult, String> {
        self.0.record_phrase_result(phrase, ok)
    }
}

struct H {
    session: Session,
    events: Arc<Mutex<Vec<UiEvent>>>,
    world: Arc<FixtureWorld>,
    recorder: Arc<MemoryRecorder>,
    prompt: Arc<No>,
    loader: Arc<Loader>,
}

fn harness(picker: Arc<Picks>, tweak: impl FnOnce(&mut reflex_app::Parts)) -> H {
    let world = Arc::new(FixtureWorld::new());
    let recorder = Arc::new(MemoryRecorder::new());
    let prompt = Arc::new(No::default());
    let loader = Arc::new(Loader(FixtureLoader::new().unwrap()));
    let mut parts = fixture_parts(
        world.clone(),
        ExecMode::Drive,
        prompt.clone(),
        recorder.clone(),
    )
    .unwrap();
    parts.loader = loader.clone();
    parts.kill = Arc::new(ManualKillSwitch::new());
    parts.picker = Some(picker);
    tweak(&mut parts);
    let events = Arc::new(Mutex::new(Vec::new()));
    let e = events.clone();
    H {
        session: Session::new(parts, Arc::new(move |x| e.lock().unwrap().push(x))).unwrap(),
        events,
        world,
        recorder,
        prompt,
        loader,
    }
}

impl H {
    fn typed(&mut self, text: &str) {
        self.session.handle(Input::Typed(text.into()));
    }
    fn events(&self) -> Vec<UiEvent> {
        self.events.lock().unwrap().clone()
    }
    fn notices(&self) -> Vec<String> {
        self.events()
            .into_iter()
            .filter_map(|e| match e {
                UiEvent::Notice(n) => Some(n),
                _ => None,
            })
            .collect()
    }
    fn asked(&self) -> Vec<String> {
        self.prompt.0.lock().unwrap().clone()
    }
    fn did_you_mean(&self) -> bool {
        self.asked().iter().any(|a| a.starts_with("Did you mean: "))
    }
    fn learned(&self) -> Vec<String> {
        self.loader
            .learned_phrases()
            .unwrap()
            .into_iter()
            .map(|p| p.phrase)
            .collect()
    }
    fn last_status(&self) -> Option<Status> {
        self.events().into_iter().rev().find_map(|e| match e {
            UiEvent::Status(s) if s.is_final() => Some(s),
            _ => None,
        })
    }
}

/// No trigger says this; the model picks the fixture's mute.
const QUIET: &str = "make the fixture quiet";

#[test]
fn a_safe_pick_runs_straight_away_says_what_it_understood_and_is_learned() {
    let picker = picks("fixture.mute", &[]);
    let mut h = harness(picker.clone(), |_| {});
    h.typed(QUIET);
    assert!(h.asked().is_empty(), "nothing asked: {:?}", h.asked());
    assert!(!h.world.action_log().is_empty(), "the routine ran");
    let e = h.events();
    let intended = e
        .iter()
        .position(|x| matches!(x, UiEvent::Intended(_)))
        .expect("the intended line");
    let UiEvent::Intended(sentence) = &e[intended] else {
        unreachable!()
    };
    assert!(
        h.notices().contains(&format!("Understood as: {sentence}")),
        "{e:?}"
    );
    assert!(matches!(
        h.last_status(),
        Some(Status::Done { dry_run: false, .. })
    ));
    let r = &h.recorder.requests()[0];
    assert_eq!(r.tier, Tier::Plan);
    assert_eq!(r.routine.as_ref().map(|x| x.as_str()), Some("fixture.mute"));
    assert_eq!(r.outcome.as_deref(), Some("done"));
    // Its check passed: the wording is learned, and an undo right after
    // forgets it (the same path as for a confirmed pick).
    assert_eq!(h.learned(), vec![QUIET.to_string()]);
    h.session.handle(Input::Undo);
    assert!(h.learned().is_empty(), "{:?}", h.notices());
}

#[test]
fn a_safe_pick_that_fails_learns_nothing() {
    let picker = picks("fixture.mute", &[]);
    let mut h = harness(picker, |p| p.sink = Arc::new(Broken));
    h.typed(QUIET);
    assert!(h.asked().is_empty());
    assert!(matches!(h.last_status(), Some(Status::Failed(_))));
    assert!(h.learned().is_empty());
}

#[test]
fn with_the_setting_off_every_pick_asks() {
    let picker = picks("fixture.mute", &[]);
    let mut h = harness(picker.clone(), |_| {});
    h.session
        .handle(Input::Setting(SessionSetting::PickAutoRun(false)));
    h.typed(QUIET);
    assert!(h.did_you_mean(), "{:?}", h.asked());
    assert!(h.world.action_log().is_empty(), "declined: nothing ran");
    let mut h = harness(picker, |p| p.pick_auto_run = false);
    h.typed(QUIET);
    assert!(h.did_you_mean());
}

#[test]
fn a_pick_the_gate_would_ask_about_still_asks() {
    let mut h = harness(picks("zz.submit_search", &[]), |_| {});
    h.typed("run the fixture lookup");
    assert!(h.did_you_mean(), "{:?}", h.events());
    assert!(h.world.action_log().is_empty());
    assert_eq!(
        h.recorder.requests()[0].outcome.as_deref(),
        Some("pick_declined")
    );
}

#[test]
fn an_irreversible_pick_still_asks() {
    // Menu routines are in use only with menus on.
    let mut h = harness(picks("menu.fixture.view_compact", &[]), |p| {
        p.menus.enabled = true
    });
    h.typed("make the fixture smaller");
    assert!(h.did_you_mean(), "{:?}", h.events());
    assert!(h.world.action_log().is_empty());
}

#[test]
fn a_slot_value_the_user_never_said_still_asks() {
    // The model filled in a person the request does not name.
    let mut h = harness(
        picks("zz.show_person", &[("person", "maria garcia")]),
        |_| {},
    );
    h.typed("bring up my last chat in fixture");
    assert!(h.did_you_mean(), "{:?}", h.events());
    assert!(h.world.action_log().is_empty());
    // Named by the user: it runs.
    let mut h = harness(
        picks("zz.show_person", &[("person", "maria garcia")]),
        |_| {},
    );
    h.typed("bring up Maria Garcia's chat in fixture");
    assert!(h.asked().is_empty(), "{:?}", h.asked());
    assert!(
        h.notices()
            .iter()
            .any(|n| n.starts_with("Understood as: ") && n.contains("Maria Garcia")),
        "{:?}",
        h.events()
    );
}

/// What `reflex run` prints for a pick that runs straight away: the
/// terminal's lines for the session's events, then the request record.
fn cli_lines(mode: ExecMode) -> Vec<String> {
    let world = Arc::new(FixtureWorld::new());
    let lines = Arc::new(Mutex::new(Vec::new()));
    let recorder = Arc::new(MemoryRecorder::new());
    let mut parts = fixture_parts(world, mode, Arc::new(No::default()), recorder.clone()).unwrap();
    parts.picker = Some(picks("fixture.mute", &[]));
    let l = lines.clone();
    let mut session = Session::new(
        parts,
        Arc::new(move |e: UiEvent| {
            if let Some(line) = reflex_app::cli::event_line(&e) {
                l.lock().unwrap().push(line);
            }
        }),
    )
    .unwrap();
    session.handle(Input::Typed(QUIET.into()));
    let mut out = lines.lock().unwrap().clone();
    out.extend(recorder.requests().iter().map(reflex_app::cli::record_line));
    out
}

#[test]
fn the_command_line_prints_what_it_understood_and_runs_it() {
    // `reflex run` (a dry run without --real): nothing asked.
    assert_eq!(
        cli_lines(ExecMode::DryRun),
        vec![
            "note: Thinking…",
            "note: Understood as: Mute Fixture",
            "intended: Mute Fixture",
            "  would set #<redacted> to \"1\"",
            "Dry run: Mute Fixture (not done)",
            "record: tier Plan, routine fixture.mute, route ui#0, time-to-done -, ok false",
        ]
    );
    // `reflex run --real`.
    let real = cli_lines(ExecMode::Drive);
    assert_eq!(
        real[..4],
        [
            "note: Thinking…",
            "note: Understood as: Mute Fixture",
            "intended: Mute Fixture",
            "  set #<redacted> to \"1\": done",
        ]
    );
    assert_eq!(
        real[4],
        "note: Learned: \u{201c}make the fixture quiet\u{201d}"
    );
    assert!(
        real[5].starts_with("record: tier Plan, routine fixture.mute, route ui#0, time-to-done ")
            && real[5].ends_with(" ok true"),
        "{real:?}"
    );
}

// ---------------------------------------------------------------------------
// A pick that leaves words of the request out
// ---------------------------------------------------------------------------

/// The fixture's mute for a request that also names a room no routine
/// knows: the pick drops "falcon room".
const MORE_THAN_MUTE: &str = "make the fixture quiet in the Falcon room";

struct Yes;

impl Confirmer for Yes {
    fn confirm(&self, _: &str, _: &GateDecision) -> bool {
        true
    }
}

/// Records each request it is asked to plan; plans nothing.
#[derive(Default)]
struct Spy(Mutex<Vec<String>>);

impl reflex_types::Planner for Spy {
    fn backend(&self) -> reflex_types::PlanBackend {
        reflex_types::PlanBackend::Text
    }
    fn connect(&self, _: &CancelToken) -> Result<std::time::Duration, reflex_types::PlanError> {
        Ok(std::time::Duration::ZERO)
    }
    fn plan(
        &self,
        request: &reflex_types::PlanRequest,
        _: &dyn reflex_types::Observer,
        _: &CancelToken,
        _: &mut dyn FnMut(reflex_types::PlanEvent) -> reflex_types::Feedback,
    ) -> Result<reflex_types::LlmUsage, reflex_types::PlanError> {
        self.0.lock().unwrap().push(request.request.clone());
        Err(reflex_types::PlanError::MissingInput("spy".into()))
    }
}

#[test]
fn a_pick_that_leaves_words_out_asks_and_is_never_learned() {
    let mut h = harness(picks("fixture.mute", &[]), |_| {});
    h.typed(MORE_THAN_MUTE);
    assert!(h.did_you_mean(), "{:?}", h.events());
    assert!(h.world.action_log().is_empty(), "declined: nothing ran");
    assert!(!h.notices().iter().any(|n| n.starts_with("Understood as")));

    // Confirmed, it runs, but the wording is not learned: it says more
    // than the routine does.
    let mut h = harness(picks("fixture.mute", &[]), |p| p.confirmer = Arc::new(Yes));
    h.typed(MORE_THAN_MUTE);
    assert!(!h.world.action_log().is_empty(), "confirmed: it ran");
    assert!(h.learned().is_empty(), "{:?}", h.learned());
    assert!(!h.notices().iter().any(|n| n.starts_with("Learned")));
}

#[test]
fn with_step_planning_a_pick_that_leaves_words_out_goes_to_the_planner() {
    let spy = Arc::new(Spy::default());
    let s = spy.clone();
    let mut h = harness(picks("fixture.mute", &[]), move |p| {
        p.planner = Some(s);
        p.plan_apps = vec![fixture_app::BUNDLE_ID.to_owned()];
    });
    h.typed(MORE_THAN_MUTE);
    assert!(h.asked().is_empty(), "{:?}", h.asked());
    assert!(h.world.action_log().is_empty(), "the pick did not run");
    assert_eq!(spy.0.lock().unwrap().len(), 1, "{:?}", h.events());
    assert!(h.learned().is_empty());

    // A pick that covers the request still runs straight away.
    let spy = Arc::new(Spy::default());
    let s = spy.clone();
    let mut h = harness(picks("fixture.mute", &[]), move |p| {
        p.planner = Some(s);
        p.plan_apps = vec![fixture_app::BUNDLE_ID.to_owned()];
    });
    h.typed(QUIET);
    assert!(spy.0.lock().unwrap().is_empty());
    assert!(!h.world.action_log().is_empty());
}

#[test]
fn a_session_that_learns_nothing_runs_a_pick_but_keeps_no_phrase() {
    // `reflex run --no-learn`: the pick runs as usual, nothing is written.
    let mut h = harness(picks("fixture.mute", &[]), |p| {
        p.no_learn = true;
        p.learn.enabled = true;
    });
    h.typed(QUIET);
    assert!(!h.world.action_log().is_empty(), "the routine ran");
    assert!(h.learned().is_empty(), "{:?}", h.learned());
    assert!(!h.notices().iter().any(|n| n.starts_with("Learned")));
    // Nor is a preference remembered.
    h.typed("remember that my browser is Safari");
    assert!(
        h.events().iter().any(|e| matches!(
            e,
            UiEvent::Reply { text, .. } if text == reflex_app::session::NO_LEARN_PREFERENCES
        )),
        "{:?}",
        h.events()
    );
}

/// A session with step planning allowed in the fixture, planning through
/// the spy.
fn planning(picker: Arc<Picks>, spy: Arc<Spy>, menus: bool) -> H {
    harness(picker, move |p| {
        p.planner = Some(spy);
        p.plan_apps = vec![fixture_app::BUNDLE_ID.to_owned()];
        p.menus.enabled = menus;
    })
}

#[test]
fn with_step_planning_a_pick_that_would_only_ask_whether_it_fits_is_planned() {
    // Found in an unattended run: "Did you mean: Minimize in <app>?" and
    // "Did you mean: New note saying …?" were asked, nobody answered, and
    // nothing was done. A menu item never run before, a slot the user did
    // not say: the question is only whether the pick does what was said,
    // and step planning does what was said, each step gated.
    let spy = Arc::new(Spy::default());
    let mut h = planning(picks("menu.fixture.view_compact", &[]), spy.clone(), true);
    h.typed("make the fixture smaller");
    assert!(h.asked().is_empty(), "{:?}", h.asked());
    assert!(h.world.action_log().is_empty(), "the pick did not run");
    assert_eq!(spy.0.lock().unwrap().len(), 1, "{:?}", h.events());

    let spy = Arc::new(Spy::default());
    let mut h = planning(
        picks("zz.show_person", &[("person", "maria garcia")]),
        spy.clone(),
        false,
    );
    h.typed("bring up my last chat in fixture");
    assert!(h.asked().is_empty(), "{:?}", h.asked());
    assert_eq!(spy.0.lock().unwrap().len(), 1, "{:?}", h.events());
}

#[test]
fn with_step_planning_a_pick_the_gate_would_ask_about_still_asks() {
    // A risky step is asked about by the pick, as before.
    let spy = Arc::new(Spy::default());
    let mut h = planning(picks("zz.submit_search", &[]), spy.clone(), false);
    h.typed("run the fixture lookup");
    assert!(h.did_you_mean(), "{:?}", h.events());
    assert!(spy.0.lock().unwrap().is_empty());
}
