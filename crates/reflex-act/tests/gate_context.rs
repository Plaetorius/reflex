//! The executor tells the gate where the target lives
//! (`SafetyGate::assess_in` with a `GateContext`): the gate's native-only
//! clearing rules apply to a native target on a fully read path, and never
//! inside web content or on a path not read whole. A context never makes a
//! decision more lenient than `assess` on a risky word outside those rules.
//! Scripted trees only; nothing touches a real app.

use reflex_act::{AutoConfirmer, Executor, ManualKillSwitch, RunContext, StepStatus};
use reflex_ax::EventChecker;
use reflex_gate::WordGate;
use reflex_types::*;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};

const NATIVE: &str = "com.example.native";

/// One fixed tree.
struct Scripted(AxTree);

impl AxSource for Scripted {
    fn trusted(&self) -> bool {
        true
    }
    fn frontmost(&self) -> Result<AppId, AxError> {
        Ok(self.0.app.clone())
    }
    fn snapshot(&self, _: &AppId) -> Result<AxTree, AxError> {
        Ok(self.0.clone())
    }
    fn subscribe(&self, _: &AppId) -> Result<Receiver<AxEvent>, AxError> {
        Err(AxError::Platform("no events".into()))
    }
}

#[derive(Default)]
struct Sink(Mutex<Vec<StepAction>>);

impl InputSink for Sink {
    fn perform(&self, _: Option<&AppId>, action: &StepAction, _: bool) -> Result<(), ActError> {
        self.0.lock().unwrap().push(action.clone());
        Ok(())
    }
}

/// Records what the inner gate was asked, and with which context.
struct Spy {
    inner: WordGate,
    seen: Mutex<Vec<(GateDecision, GateDecision, GateContext)>>,
}

impl SafetyGate for Spy {
    fn assess(&self, input: &GateInput) -> GateDecision {
        self.inner.assess(input)
    }
    fn assess_in(&self, input: &GateInput, context: &GateContext) -> GateDecision {
        let plain = self.inner.assess(input);
        let d = self.inner.assess_in(input, context);
        self.seen
            .lock()
            .unwrap()
            .push((plain, d.clone(), context.clone()));
        d
    }
}

fn button(title: &str) -> AxNode {
    let mut b = AxNode::new("Button");
    b.title = Some(title.into());
    b
}

/// Application > standard Window > [WebArea >] Button `title`.
fn tree(app: &str, title: &str, in_web: bool, partial: bool) -> AxTree {
    let mut window = AxNode::new("Window");
    window.subrole = Some("AXStandardWindow".into());
    window.title = Some("Main".into());
    if in_web {
        let mut web = AxNode::new("AXWebArea");
        web.children.push(button(title));
        window.children.push(web);
    } else {
        window.children.push(button(title));
    }
    let mut root = AxNode::new("Application");
    root.children.push(window);
    AxTree {
        app: app.into(),
        captured_unix_ms: 0,
        partial,
        cuts: if partial { vec![vec![0, 5]] } else { vec![] },
        pid: Some(42),
        frontmost: true,
        window_title: Some("Main".into()),
        root,
    }
}

/// Presses `title` in `tree` (dry run: the gate is asked, nothing is sent)
/// and returns the gate's plain decision, its decision with context, and
/// the context.
fn press(tree: AxTree, title: &str) -> (GateDecision, GateDecision, GateContext) {
    let source: Arc<dyn AxSource> = Arc::new(Scripted(tree));
    let spy = Arc::new(Spy {
        inner: WordGate::new(),
        seen: Mutex::new(Vec::new()),
    });
    let exec = Executor::builder(
        Arc::new(Sink::default()),
        source.clone(),
        Arc::new(EventChecker::new(source)),
        spy.clone(),
        Arc::new(AutoConfirmer::no()),
        Arc::new(ManualKillSwitch::new()),
    )
    .mode(ExecMode::DryRun)
    .speed(SpeedMode::Fast)
    .build();
    let step = Step::new(StepAction::AxPress(
        Selector::role("Button").with_title(title),
    ));
    let ctx = RunContext::new("g1", "press it", Tier::Reflex).with_app(NATIVE);
    let out = exec.run_step(&step, &SlotValues::new(), &ctx, 0, &CancelToken::new());
    assert!(
        !matches!(out.status, StepStatus::Failed(_)),
        "{:?}",
        out.status
    );
    let seen = spy.seen.lock().unwrap();
    assert_eq!(seen.len(), 1, "the gate was asked once, with context");
    seen[0].clone()
}

#[test]
fn a_native_target_on_a_fully_read_path_gets_the_clearing_rule() {
    let (plain, d, c) = press(tree(NATIVE, "Remove filter", false, false), "Remove filter");
    assert_eq!(c.bundle_id.as_deref(), Some(NATIVE));
    assert_eq!(c.in_web_area, Some(false));
    assert_eq!(plain.verdict, Verdict::Confirm, "{:?}", plain.reasons);
    assert_eq!(d.verdict, Verdict::Allow, "{:?}", d.reasons);
    assert!(
        d.reasons.iter().any(|r| r.starts_with("reversible:")),
        "{:?}",
        d.reasons
    );
}

#[test]
fn a_web_area_ancestor_asks() {
    let (_, d, c) = press(tree(NATIVE, "Remove filter", true, false), "Remove filter");
    assert_eq!(c.in_web_area, Some(true));
    assert_eq!(d.verdict, Verdict::Confirm, "{:?}", d.reasons);
}

#[test]
fn a_path_not_read_whole_asks() {
    let (_, d, c) = press(tree(NATIVE, "Remove filter", false, true), "Remove filter");
    assert_eq!(c.in_web_area, None);
    assert_eq!(d.verdict, Verdict::Confirm, "{:?}", d.reasons);
}

#[test]
fn a_browser_or_an_app_known_only_by_name_asks() {
    let (_, d, _) = press(
        tree("com.google.Chrome", "Remove filter", false, false),
        "Remove filter",
    );
    assert_eq!(d.verdict, Verdict::Confirm, "{:?}", d.reasons);
    let (_, d, c) = press(
        tree("Native", "Remove filter", false, false),
        "Remove filter",
    );
    assert_eq!(c.bundle_id, None);
    assert_eq!(d.verdict, Verdict::Confirm, "{:?}", d.reasons);
}

#[test]
fn context_is_never_more_lenient_than_assess_on_a_risky_word_outside_the_rules() {
    for title in [
        "Delete",
        "Send",
        "Pay now",
        "Delete account",
        "Remove filter now",
    ] {
        for (in_web, partial) in [(false, false), (true, false), (false, true)] {
            let (plain, d, _) = press(tree(NATIVE, title, in_web, partial), title);
            assert_eq!(
                plain.verdict,
                Verdict::Confirm,
                "{title}: {:?}",
                plain.reasons
            );
            assert_eq!(d.verdict, Verdict::Confirm, "{title}: {:?}", d.reasons);
        }
    }
}
