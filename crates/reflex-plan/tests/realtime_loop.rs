//! The realtime backend end to end, up to the provider: the step loop's
//! rules on `RealtimePlanner`, the frame refusals, prepare-time sessions,
//! and the provider-neutral wire layer on the in-memory loopback adapter.
//! No network, no key, no real provider.

use fixture_app::FixtureWorld;
use reflex_gate::WordGate;
use reflex_plan::anthropic::{BudgetLimits, SpendGuard};
use reflex_plan::realtime_wire::{
    ClientEvent, LoopbackAdapter, RealtimePrices, RealtimeProvider, ServerEvent, WireUsage,
};
use reflex_plan::{
    EnvKeySource, FrameRefusal, PlannerConfig, RealtimePlanner, ScriptedProvider, Sent, Turn,
};
use reflex_types::{
    AppId, AudioClip, AxNode, AxSource, AxTree, CancelToken, Capabilities, Feedback, Frame,
    GateInput, InputSink, LlmProvider, Observer, PlanBackend, PlanError, PlanEvent, PlanRequest,
    Planner, Predicate, SafetyGate, SessionConfig, SessionInput, SessionOutput, SlotValue,
    SlotValues, Verdict,
};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

// ----- Observers -----

/// The headless fixture app, with a frame per read that changes when the
/// tree does. The fixture always shows a password field.
struct FixtureScreen {
    world: Arc<FixtureWorld>,
    captures: AtomicUsize,
}

impl Observer for FixtureScreen {
    fn tree(&self) -> Option<AxTree> {
        self.world.snapshot(&fixture_app::app_id()).ok()
    }
    fn changed_frame(&self) -> Option<Frame> {
        let n = self.captures.fetch_add(1, Ordering::SeqCst);
        Some(frame(n as u8, 1000 + n as u64))
    }
}

/// A plain window with no secure field; `secure_after` makes a secure
/// field appear once that many trees have been read.
struct Window {
    app: &'static str,
    reads: AtomicUsize,
    secure_after: Option<usize>,
    partial: bool,
    captures: AtomicUsize,
}

fn window(app: &'static str) -> Window {
    Window {
        app,
        reads: AtomicUsize::new(0),
        secure_after: None,
        partial: false,
        captures: AtomicUsize::new(0),
    }
}

impl Observer for Window {
    fn tree(&self) -> Option<AxTree> {
        let n = self.reads.fetch_add(1, Ordering::SeqCst);
        let mut root = AxNode::new("Application");
        root.title = Some("App".into());
        let mut search = AxNode::new("TextField");
        search.identifier = Some("search".into());
        search.focused = true;
        root.children.push(search);
        if self.secure_after.is_some_and(|k| n >= k) {
            let mut pw = AxNode::new("TextField");
            pw.subrole = Some("SecureTextField".into());
            root.children.push(pw);
        }
        Some(AxTree {
            app: AppId::from(self.app),
            captured_unix_ms: n as u64,
            partial: self.partial,
            pid: None,
            frontmost: true,
            window_title: None,
            root,
            cuts: Vec::new(),
        })
    }
    fn changed_frame(&self) -> Option<Frame> {
        let n = self.captures.fetch_add(1, Ordering::SeqCst);
        Some(frame(n as u8, 2000 + n as u64))
    }
}

fn frame(data: u8, ts: u64) -> Frame {
    Frame {
        captured_unix_ms: ts,
        width: 4,
        height: 3,
        data: vec![data; 12],
        format: "png".into(),
    }
}

fn request(app: &str, audio: bool) -> PlanRequest {
    PlanRequest {
        request: "open the conversation with Maria".into(),
        now_unix_ms: 1,
        app: Some(AppId::from(app)),
        backend: PlanBackend::Realtime,
        audio: audio.then(|| AudioClip {
            started_unix_ms: 5,
            sample_rate: 16_000,
            samples: vec![0; 16_000],
        }),
        app_map: None,
        show_only: false,
    }
}

fn caps() -> Capabilities {
    Capabilities {
        audio: true,
        frames: true,
    }
}

fn scripted() -> ScriptedProvider {
    ScriptedProvider::new().with_capabilities(caps())
}

fn frames_sent(p: &ScriptedProvider) -> usize {
    p.inputs()
        .iter()
        .filter(|i| matches!(i, SessionInput::Frame(_)))
        .count()
}

// ----- A deterministic executor on the fixture (gate, perform, check) -----

#[derive(Default)]
struct Log {
    steps: usize,
    confirmations: usize,
    performed: usize,
}

fn executor(world: Arc<FixtureWorld>, log: Arc<Mutex<Log>>) -> impl FnMut(PlanEvent) -> Feedback {
    let gate = WordGate::new();
    move |ev| {
        let PlanEvent::Step { step, .. } = ev else {
            return Feedback::Ok;
        };
        let mut log = log.lock().unwrap();
        log.steps += 1;
        let slots: SlotValues = step
            .slots
            .iter()
            .map(|(k, v)| (k.clone(), SlotValue::Text(v.clone())))
            .collect();
        let action = step.action.render(&slots).unwrap();
        let app = fixture_app::app_id();
        let before = world.snapshot(&app).unwrap();
        let target = match &action {
            reflex_types::StepAction::AxPress(s) => before.root.find(s).cloned(),
            _ => None,
        };
        let decision = gate.assess(&GateInput {
            action: action.clone(),
            target_label: target.as_ref().and_then(|n| n.title.clone()),
            target_role: target.as_ref().map(|n| n.role.clone()),
            context: Some(String::new()),
            target_secure: Some(false),
            declared_risk: step.risk.clone(),
            advisory_score: None,
        });
        if decision.verdict == Verdict::Confirm {
            log.confirmations += 1;
            return Feedback::NotConfirmed;
        }
        world.perform(Some(&app), &action, false).unwrap();
        log.performed += 1;
        let expect: Predicate = step.expect.as_deref().unwrap().parse().unwrap();
        let after = world.snapshot(&app).unwrap();
        if reflex_ax::eval(&expect.render(&slots).unwrap(), &after) {
            Feedback::Ok
        } else {
            Feedback::CheckFailed(reflex_ax::explain(&expect, &after))
        }
    }
}

fn turn(lines: &[&str]) -> Turn {
    let mut t = lines.join("\n");
    t.push('\n');
    Turn::chunked(&t, 5)
}

const GOAL: &str = r#"{"goal": "window.title contains \"Maria Garcia\""}"#;
const FOCUS: &str = r#"{"action": {"press": "cmd+k"}, "expect": "focused(id=search)"}"#;
const TYPE: &str = r#"{"action": {"type": "{p}"}, "slots": {"p": "Maria"}, "expect": "value(id=search) contains {p}"}"#;
const OPEN: &str = r#"{"action": {"ax_press": {"role": "Row", "title": "Maria Garcia"}}, "expect": "window.title contains \"Maria Garcia\""}"#;
const DONE: &str = r#"{"done": true}"#;

fn fixture_planner(p: &ScriptedProvider) -> RealtimePlanner {
    let x = RealtimePlanner::new(
        Arc::new(p.clone()),
        PlannerConfig::realtime_loop(vec!["fixture".into()]),
    );
    x.prepare(&CancelToken::new()).unwrap();
    x
}

fn run_fixture(
    p: &ScriptedProvider,
    x: &RealtimePlanner,
    w: &Arc<FixtureWorld>,
) -> (Result<reflex_types::LlmUsage, PlanError>, Log) {
    let log = Arc::new(Mutex::new(Log::default()));
    let mut exec = executor(w.clone(), log.clone());
    let screen = FixtureScreen {
        world: w.clone(),
        captures: AtomicUsize::new(0),
    };
    let r = x.plan(
        &request("fixture", true),
        &screen,
        &CancelToken::new(),
        &mut exec,
    );
    drop(exec);
    let _ = p;
    (r, Arc::try_unwrap(log).ok().unwrap().into_inner().unwrap())
}

// ----- The step loop's rules, on the realtime backend -----

#[test]
fn the_realtime_loop_runs_the_fixture_task_and_never_sends_a_frame_of_a_password_window() {
    let p = scripted();
    p.push_turn(turn(&[GOAL, FOCUS, TYPE, OPEN, DONE]));
    let x = fixture_planner(&p);
    let w = Arc::new(FixtureWorld::new());
    let (r, log) = run_fixture(&p, &x, &w);
    r.expect("succeeds");
    assert_eq!(log.performed, 3);
    let stats = x.last_stats();
    assert_eq!(stats.goal_reached, Some(true));
    // The fixture window always holds a password field: no frame left.
    assert_eq!(frames_sent(&p), 0);
    assert!(!stats.frames_refused.is_empty());
    assert!(stats
        .frames_refused
        .iter()
        .all(|f| *f == FrameRefusal::SecureField));
    // The held utterance's audio was sent once.
    let audio = p
        .inputs()
        .iter()
        .filter(|i| matches!(i, SessionInput::Audio(_)))
        .count();
    assert_eq!(audio, 1);
}

#[test]
fn the_realtime_backend_has_the_text_backends_strict_rules() {
    let p = scripted();
    p.push_turn(turn(&[
        "Sure, here you go:",
        FOCUS, // before the goal
        GOAL,
        r#"{"action": {"press": "cmd+k"}}"#,
        r#"{"action": {"press": "cmd+k"}, "expect": "focused(id=search)", "check": "model"}"#,
        DONE, // the goal does not hold
    ]));
    p.push_turn(turn(&[DONE]));
    p.push_turn(turn(&[DONE]));
    let x = RealtimePlanner::new(
        Arc::new(p.clone()),
        PlannerConfig {
            max_invalid_lines: 10,
            ..PlannerConfig::realtime_loop(vec!["fixture".into()])
        },
    );
    x.connect(&CancelToken::new()).unwrap();
    let w = Arc::new(FixtureWorld::new());
    let (r, log) = run_fixture(&p, &x, &w);
    assert!(matches!(r, Err(PlanError::GoalNotReached { .. })), "{r:?}");
    assert_eq!(log.steps, 0, "no invalid step reached the executor");
    let stats = x.last_stats();
    assert_eq!(stats.invalid_lines, 4, "{:?}", stats.rejections);
    assert_eq!(stats.goal_reached, Some(false));
    assert!(w.action_log().is_empty());
}

#[test]
fn a_risky_realtime_step_stops_at_the_gate_whatever_the_model_says() {
    let p = scripted();
    let w = Arc::new(FixtureWorld::new());
    // Open the conversation first.
    p.push_turn(turn(&[GOAL, FOCUS, TYPE, OPEN, DONE]));
    let x = fixture_planner(&p);
    run_fixture(&p, &x, &w).0.unwrap();
    p.push_turn(turn(&[
        r#"{"goal": "count(id=transcript, role=Row) > 0"}"#,
        r#"{"action": {"ax_press": {"role": "Button", "title": "Send"}}, "expect": "count(role=Row) > 0", "risk": null}"#,
        DONE,
    ]));
    let (r, log) = run_fixture(&p, &x, &w);
    r.expect("a refusal is not an error");
    assert_eq!(log.confirmations, 1);
    assert_eq!(log.performed, 0);
    assert!(w.sent_messages().is_empty());
}

// ----- Frames -----

fn plan_window(
    p: &ScriptedProvider,
    config: PlannerConfig,
    obs: &Window,
    app: &str,
) -> Result<(), PlanError> {
    let x = RealtimePlanner::new(Arc::new(p.clone()), config);
    x.connect(&CancelToken::new()).unwrap();
    p.push_turn(turn(&[r#"{"reply": "hi"}"#, DONE]));
    x.plan(&request(app, false), obs, &CancelToken::new(), &mut |_| {
        Feedback::Ok
    })
    .map(|_| ())
}

#[test]
fn frames_go_only_for_listed_apps_and_unlisted_apps_are_never_captured() {
    // Listed: the frame is sent, after a text line with its capture time.
    let p = scripted();
    let obs = window("notes");
    plan_window(
        &p,
        PlannerConfig::realtime_loop(vec!["Notes".into()]),
        &obs,
        "notes",
    )
    .unwrap();
    assert_eq!(frames_sent(&p), 1);
    // Not listed: refused before capture.
    let p = scripted();
    let obs = window("mail");
    plan_window(
        &p,
        PlannerConfig::realtime_loop(vec!["notes".into()]),
        &obs,
        "mail",
    )
    .unwrap();
    assert_eq!(frames_sent(&p), 0);
    assert_eq!(obs.captures.load(Ordering::SeqCst), 0, "never captured");
    // Frames on but no list: no app at all.
    let p = scripted();
    let obs = window("notes");
    plan_window(&p, PlannerConfig::realtime_loop(Vec::new()), &obs, "notes").unwrap();
    assert_eq!(frames_sent(&p), 0);
    // Frames off: the realtime planner refuses before sending anything.
    let p = scripted();
    let x = RealtimePlanner::new(Arc::new(p.clone()), PlannerConfig::step_loop());
    x.connect(&CancelToken::new()).unwrap();
    let r = x.plan(
        &request("notes", false),
        &window("notes"),
        &CancelToken::new(),
        &mut |_| Feedback::Ok,
    );
    assert!(matches!(r, Err(PlanError::MissingInput(_))));
    assert_eq!(p.inputs().len(), 0);
}

#[test]
fn a_secure_field_that_appears_during_capture_or_a_partial_tree_stops_the_frame() {
    let p = scripted();
    // The turn's tree and the check before capture are clean; the check
    // after capture sees a secure field.
    let obs = Window {
        secure_after: Some(2),
        ..window("notes")
    };
    let x = RealtimePlanner::new(
        Arc::new(p.clone()),
        PlannerConfig::realtime_loop(vec!["notes".into()]),
    );
    x.connect(&CancelToken::new()).unwrap();
    p.push_turn(turn(&[DONE]));
    x.plan(
        &request("notes", false),
        &obs,
        &CancelToken::new(),
        &mut |_| Feedback::Ok,
    )
    .unwrap();
    assert_eq!(obs.captures.load(Ordering::SeqCst), 1, "captured once");
    assert_eq!(frames_sent(&p), 0, "but never sent");
    assert_eq!(
        x.last_stats().frames_refused,
        vec![FrameRefusal::SecureField]
    );

    let p = scripted();
    let obs = Window {
        partial: true,
        ..window("notes")
    };
    plan_window(
        &p,
        PlannerConfig::realtime_loop(vec!["notes".into()]),
        &obs,
        "notes",
    )
    .unwrap();
    assert_eq!(frames_sent(&p), 0);
}

#[test]
fn prepare_opens_the_session_and_sends_nothing_of_the_request() {
    let p = scripted();
    let x = RealtimePlanner::new(
        Arc::new(p.clone()),
        PlannerConfig::realtime_loop(vec!["notes".into()]),
    );
    x.prepare(&CancelToken::new()).unwrap();
    assert!(x.is_connected());
    let log = p.log();
    assert_eq!(log.len(), 1);
    assert!(matches!(log[0].sent, Sent::Connect(_)));
    // The strict system prompt is the session's only content.
    let Sent::Connect(cfg) = &log[0].sent else {
        unreachable!()
    };
    assert!(cfg.system.contains("REALTIME"));
    assert!(cfg.system.contains("\"expect\" is required"));
}

// ----- The wire layer, on the loopback adapter -----

fn prices() -> RealtimePrices {
    RealtimePrices {
        text_in: 0.1,
        audio_in: 1.0,
        image_in: 0.1,
        cached_in: 0.01,
        text_out: 0.4,
        audio_out: 2.0,
    }
}

fn keys() -> Arc<EnvKeySource> {
    Arc::new(
        EnvKeySource::with_lookup(|_| Some("sk-test-not-real".into()))
            .var("loopback", "LOOPBACK_KEY"),
    )
}

fn guard(limits: BudgetLimits) -> Arc<SpendGuard> {
    Arc::new(SpendGuard::new(limits, None))
}

/// Answers each response with `text` in pieces cut inside a character,
/// then the turn's end with usage.
fn answering(text: &'static str) -> impl FnMut(&ClientEvent) -> Vec<ServerEvent> + Send {
    move |e| match e {
        ClientEvent::Respond { turn } => {
            let bytes = text.as_bytes();
            let mut out: Vec<ServerEvent> = bytes
                .chunks(3)
                .map(|c| ServerEvent::Text {
                    turn: Some(*turn),
                    bytes: c.to_vec(),
                })
                .collect();
            out.push(ServerEvent::TurnDone {
                turn: Some(*turn),
                usage: Some(WireUsage {
                    text_in: 1000,
                    image_in: 500,
                    text_out: 100,
                    ..WireUsage::default()
                }),
            });
            out
        }
        _ => Vec::new(),
    }
}

#[test]
fn the_planner_runs_over_the_wire_layer_with_stamps_spend_and_no_key_in_sight() {
    let adapter = LoopbackAdapter::new(
        caps(),
        Some(prices()),
        answering("{\"reply\": \"héllo wörld\"}\n{\"done\": true}\n"),
    );
    let g = guard(BudgetLimits::default());
    let provider = Arc::new(RealtimeProvider::new(
        Arc::new(adapter.clone()),
        keys(),
        g.clone(),
    ));
    let x = RealtimePlanner::new(provider, PlannerConfig::realtime_loop(vec!["notes".into()]));
    x.prepare(&CancelToken::new()).unwrap();
    assert_eq!(adapter.opens(), 1);
    assert!(adapter.setups()[0].system.contains("REALTIME"));
    let replies = Mutex::new(Vec::new());
    let obs = window("notes");
    x.plan(
        &request("notes", true),
        &obs,
        &CancelToken::new(),
        &mut |e| {
            if let PlanEvent::Reply(t) = e {
                replies.lock().unwrap().push(t);
            }
            Feedback::Ok
        },
    )
    .unwrap();
    assert_eq!(*replies.lock().unwrap(), vec!["héllo wörld".to_owned()]);
    let sent = adapter.sent();
    // Each image comes right after a text line with its capture time.
    let at = sent
        .iter()
        .position(|e| matches!(e, ClientEvent::Image { .. }))
        .expect("a frame");
    assert!(
        matches!(&sent[at - 1], ClientEvent::Text { text, .. } if text.contains("captured at 2000 Unix ms"))
    );
    assert_eq!(
        sent.iter()
            .filter(|e| matches!(e, ClientEvent::Audio { .. }))
            .count(),
        1
    );
    assert!(!format!("{sent:?}").contains("sk-test"));
    // The turn's end is read when the session closes (or at the next
    // request). Spend: 1000 + 500 input tokens at $0.10/M, 100 output at
    // $0.40/M.
    x.disconnect();
    let report = g.report().unwrap();
    assert!(
        (report.today_usd - 0.00019).abs() < 1e-12,
        "{}",
        report.today_usd
    );
}

fn session(adapter: &LoopbackAdapter, g: Arc<SpendGuard>) -> Box<dyn reflex_types::LlmSession> {
    let provider = RealtimeProvider::new(Arc::new(adapter.clone()), keys(), g);
    provider
        .connect(
            &SessionConfig {
                system: "s".into(),
                max_tokens: 100,
                json_schema: None,
            },
            &CancelToken::new(),
        )
        .unwrap()
}

fn read_turn(s: &mut Box<dyn reflex_types::LlmSession>) -> String {
    let mut out = String::new();
    loop {
        match s.recv(Duration::from_millis(20)).unwrap() {
            SessionOutput::Delta(d) => out.push_str(&d),
            SessionOutput::TurnDone => return out,
            SessionOutput::Idle => {}
            SessionOutput::Closed => panic!("closed"),
        }
    }
}

#[test]
fn output_of_a_cancelled_turn_is_dropped_and_billed_at_the_worst_case() {
    let late = Arc::new(AtomicBool::new(false));
    let late2 = late.clone();
    let adapter = LoopbackAdapter::new(caps(), Some(prices()), move |e| match e {
        ClientEvent::Respond { turn: 2 } => {
            late2.store(true, Ordering::SeqCst);
            vec![
                // Late output and end of turn 1, after it was cancelled.
                ServerEvent::Text {
                    turn: Some(1),
                    bytes: b"STALE".to_vec(),
                },
                ServerEvent::TurnDone {
                    turn: Some(1),
                    usage: None,
                },
                ServerEvent::Text {
                    turn: Some(2),
                    bytes: b"fresh".to_vec(),
                },
                ServerEvent::TurnDone {
                    turn: Some(2),
                    usage: Some(WireUsage::default()),
                },
            ]
        }
        _ => Vec::new(),
    });
    let g = guard(BudgetLimits::default());
    let mut s = session(&adapter, g.clone());
    s.commit().unwrap();
    s.cancel_turn().unwrap();
    s.commit().unwrap();
    assert!(late.load(Ordering::SeqCst));
    assert_eq!(read_turn(&mut s), "fresh");
    assert!(adapter.sent().contains(&ClientEvent::Cancel { turn: 1 }));
    // Turn 1 at the worst case (100 output tokens at $0.40/M at least).
    assert!(g.report().unwrap().today_usd >= 0.00004);
    assert_eq!(s.usage().calls, 2);
}

#[test]
fn the_spend_guard_refuses_before_anything_is_asked() {
    let adapter = LoopbackAdapter::new(caps(), Some(prices()), answering("x"));
    // Per request: an empty turn fits ($0.0002 of output at worst), but
    // not with 3,000 bytes of context on top.
    let tight = BudgetLimits {
        per_request_usd: 0.00025,
        ..BudgetLimits::default()
    };
    let mut s = session(&adapter, guard(tight));
    s.send(SessionInput::Text {
        at_unix_ms: 1,
        text: "x".repeat(3_000),
    })
    .unwrap();
    let err = s.commit().unwrap_err();
    assert!(err.to_string().contains("per-request limit"), "{err}");
    assert!(!adapter
        .sent()
        .iter()
        .any(|e| matches!(e, ClientEvent::Respond { .. })));
    // A day already spent: no connection is opened.
    let spent = guard(BudgetLimits {
        per_day_usd: 0.0,
        ..BudgetLimits::default()
    });
    let adapter = LoopbackAdapter::new(caps(), Some(prices()), answering("x"));
    let provider = RealtimeProvider::new(Arc::new(adapter.clone()), keys(), spent);
    let cfg = SessionConfig {
        system: String::new(),
        max_tokens: 10,
        json_schema: None,
    };
    assert!(provider.connect(&cfg, &CancelToken::new()).is_err());
    assert_eq!(adapter.opens(), 0);
    // No listed price: refused.
    let unpriced = LoopbackAdapter::new(caps(), None, answering("x"));
    let provider = RealtimeProvider::new(
        Arc::new(unpriced.clone()),
        keys(),
        guard(BudgetLimits::default()),
    );
    assert!(provider.connect(&cfg, &CancelToken::new()).is_err());
    assert_eq!(unpriced.opens(), 0);
    // No key: refused, nothing opened.
    let nokey = RealtimeProvider::new(
        Arc::new(unpriced.clone()),
        Arc::new(EnvKeySource::with_lookup(|_| None)),
        guard(BudgetLimits::default()),
    );
    assert!(nokey.connect(&cfg, &CancelToken::new()).is_err());
}

#[test]
fn a_session_refuses_what_its_provider_does_not_take_and_survives_a_ping_mid_turn() {
    let adapter = LoopbackAdapter::new(Capabilities::default(), Some(prices()), answering("ok"));
    let mut s = session(&adapter, guard(BudgetLimits::default()));
    assert!(s.send(SessionInput::Frame(frame(1, 1))).is_err());
    assert!(s
        .send(SessionInput::Audio(AudioClip {
            started_unix_ms: 0,
            sample_rate: 16_000,
            samples: vec![0; 10]
        }))
        .is_err());
    s.commit().unwrap();
    // The turn's output arrives while waiting for the pong: it is kept.
    s.round_trip().unwrap();
    assert_eq!(read_turn(&mut s), "ok");
    s.close();
    assert!(s.commit().is_err());
}
