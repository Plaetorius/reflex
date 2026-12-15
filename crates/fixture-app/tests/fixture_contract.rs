//! Contract tests of the headless fixture world.

use fixture_app::{app_id, ids, FixtureModel, FixtureWorld, Focus, REDACTED};
use reflex_types::{
    ActError, AppId, AxError, AxEventKind, AxSource, Direction, InputSink, Selector, StepAction,
};
use std::collections::BTreeMap;
use std::sync::mpsc::TryRecvError;
use std::time::{Duration, Instant};

fn act(world: &FixtureWorld, action: StepAction) -> Result<(), ActError> {
    world.perform(Some(&app_id()), &action, false)
}

fn node<'a>(tree: &'a reflex_types::AxTree, id: &str) -> &'a reflex_types::AxNode {
    tree.root
        .find(&Selector::id(id))
        .expect("contract node exists")
}

fn count(tree: &reflex_types::AxTree, selector: &Selector) -> usize {
    let mut n = 0;
    tree.root
        .walk(&mut |node| n += usize::from(selector.matches(node)));
    n
}

#[test]
fn initial_snapshot_and_search_results_follow_the_contract() {
    fn send_sync<T: Send + Sync>() {}
    send_sync::<FixtureWorld>();
    let world = FixtureWorld::new();
    assert_eq!(world.model(), FixtureModel::new());
    let tree = world.snapshot(&app_id()).unwrap();
    assert_eq!(tree.app, AppId::from("fixture"));
    assert!(tree.frontmost);
    assert_eq!(tree.window_title.as_deref(), Some("Fixture"));
    assert_eq!(tree.root.role, "Application");
    assert_eq!(tree.root.children.len(), 1);
    let window = node(&tree, ids::WINDOW);
    assert_eq!(window.role, "Window");
    assert_eq!(window.title.as_deref(), Some("Fixture"));
    // Ten original contract elements plus the reaction grid and its counter.
    assert_eq!(window.children.len(), 12);
    for id in [
        ids::SEARCH,
        ids::RESULTS,
        ids::MESSAGE,
        ids::SEND,
        ids::TRANSCRIPT,
        ids::DELETE,
        ids::CANCEL,
        ids::PASSWORD,
        ids::MUTE,
        ids::STATUS,
        ids::REACTION,
        ids::REACTION_COUNT,
    ] {
        assert_eq!(count(&tree, &Selector::id(id)), 1, "{id}");
    }
    assert_eq!(node(&tree, ids::SEARCH).value.as_deref(), Some(""));
    assert!(node(&tree, ids::SEARCH).focused);
    assert_eq!(node(&tree, ids::MESSAGE).value.as_deref(), Some(""));
    assert!(!node(&tree, ids::MESSAGE).enabled);
    assert!(!node(&tree, ids::SEND).enabled);
    assert!(node(&tree, ids::PASSWORD).secure);
    assert_eq!(node(&tree, ids::PASSWORD).value, None);
    assert_eq!(node(&tree, ids::MUTE).value.as_deref(), Some("0"));
    assert_eq!(node(&tree, ids::STATUS).value.as_deref(), Some("Ready"));
    act(&world, StepAction::Type("jack".into())).unwrap();
    let tree = world.snapshot(&app_id()).unwrap();
    let rows = &node(&tree, ids::RESULTS).children;
    assert_eq!(
        rows.iter()
            .map(|r| r.identifier.as_deref().unwrap())
            .collect::<Vec<_>>(),
        ["result-U1", "result-U2"]
    );
    assert_eq!(
        rows.iter()
            .map(|r| r.title.as_deref().unwrap())
            .collect::<Vec<_>>(),
        ["Jack Smith", "Jack Jones"]
    );
    assert!(rows.iter().all(|r| r.role == "Row" && !r.selected));
    assert_eq!(
        count(&tree, &Selector::role("CheckBox").with_title("mute")),
        1
    );
}

#[test]
fn conversation_send_delete_cancel_and_keyboard_focus_are_observable() {
    let world = FixtureWorld::new();
    act(&world, StepAction::Type("Maria".into())).unwrap();
    act(&world, StepAction::Press("return".into())).unwrap();
    assert_eq!(world.open_conversation().unwrap().id, "U3");
    assert_eq!(world.focus(), Some(Focus::Message));
    let tree = world.snapshot(&app_id()).unwrap();
    assert_eq!(tree.window_title.as_deref(), Some("Fixture - Maria Garcia"));
    assert_eq!(
        node(&tree, ids::WINDOW).title.as_deref(),
        Some("Fixture - Maria Garcia")
    );
    assert!(node(&tree, "result-U3").selected);
    act(&world, StepAction::Type(" hello ".into())).unwrap();
    act(&world, StepAction::Press("return".into())).unwrap();
    assert_eq!(world.transcript(), [" hello "]);
    assert_eq!(
        node(&world.snapshot(&app_id()).unwrap(), "transcript-0")
            .title
            .as_deref(),
        Some(" hello ")
    );
    assert_eq!(world.sent_messages()[0].text, " hello ");
    act(&world, StepAction::AxPress(Selector::id(ids::DELETE))).unwrap();
    assert!(world.transcript().is_empty());
    assert_eq!(world.sent_messages().len(), 1);
    act(&world, StepAction::Press("escape".into())).unwrap();
    assert_eq!(world.open_conversation(), None);
    assert_eq!(world.focus(), Some(Focus::Search));
    assert_eq!(
        node(&world.snapshot(&app_id()).unwrap(), ids::MESSAGE)
            .value
            .as_deref(),
        Some("")
    );
    assert!(act(&world, StepAction::Press("hyper+k".into())).is_err());
}

#[test]
fn actions_errors_and_open_launch_quit_are_observable() {
    let world = FixtureWorld::new();
    assert!(matches!(
        act(&world, StepAction::Choose("absent".into())),
        Err(ActError::NotFound(_))
    ));
    assert!(matches!(
        act(&world, StepAction::Open("https://example.test".into())),
        Err(ActError::Unsupported(_))
    ));
    act(
        &world,
        StepAction::Open("reflexfixture://user?id=U3".into()),
    )
    .unwrap();
    assert_eq!(world.open_conversation().unwrap().id, "U3");
    let mut args = BTreeMap::new();
    args.insert("user_id".into(), "U1".into());
    args.insert("text".into(), "API message".into());
    act(
        &world,
        StepAction::Call {
            name: "fixture.send_message".into(),
            args,
        },
    )
    .unwrap();
    assert_eq!(world.transcript_of("U1"), ["API message"]);
    act(&world, StepAction::Quit("fixture".into())).unwrap();
    assert!(matches!(world.frontmost(), Err(AxError::AppNotFound(_))));
    act(&world, StepAction::Launch("dev.reflex.fixture".into())).unwrap();
    assert_eq!(world.frontmost().unwrap(), app_id());
}

#[test]
fn accessibility_events_and_noops_are_reported() {
    let world = FixtureWorld::new();
    let events = world.subscribe(&app_id()).unwrap();
    act(&world, StepAction::Type("Wei".into())).unwrap();
    let got = events.try_iter().collect::<Vec<_>>();
    assert!(got.iter().any(|e| e.kind == AxEventKind::ValueChanged));
    assert!(got.iter().any(|e| e.kind == AxEventKind::Created));
    assert!(got.iter().all(|e| e.app == app_id()));
    let status = world.status();
    act(&world, StepAction::Press("cmd+k".into())).unwrap();
    assert_eq!(world.status(), status);
    assert_eq!(events.try_recv().unwrap_err(), TryRecvError::Empty);
    act(&world, StepAction::Choose("Wei Chen".into())).unwrap();
    assert!(events
        .try_iter()
        .any(|e| e.kind == AxEventKind::TitleChanged));
    assert!(events
        .try_iter()
        .any(|e| e.kind == AxEventKind::SelectionChanged));
}

#[test]
fn delayed_actions_and_secure_values_are_observable_without_leaking() {
    let world = FixtureWorld::new();
    let events = world.subscribe(&app_id()).unwrap();
    let delay = Duration::from_millis(120);
    world.set_response_delay(delay);
    let start = Instant::now();
    act(&world, StepAction::AxFocus(Selector::id(ids::PASSWORD))).unwrap();
    act(&world, StepAction::Type("top-secret".into())).unwrap();
    assert!(start.elapsed() < delay);
    assert_eq!(world.pending(), 2);
    assert!(!world.model().has_password());
    assert_eq!(events.try_recv().unwrap_err(), TryRecvError::Empty);
    std::thread::sleep(delay + Duration::from_millis(80));
    assert!(world.model().has_password());
    let tree = world.snapshot(&app_id()).unwrap();
    let rendered = format!(
        "{tree:?} {} {:?} {:?}",
        tree.to_text(100),
        world,
        world.model()
    );
    assert!(!rendered.contains("top-secret"));
    assert!(world
        .action_log()
        .iter()
        .any(|e| format!("{:?}", e.action).contains(REDACTED)));
    assert!(events.try_iter().all(|e| e.at >= start + delay));
}

#[test]
fn trust_and_app_identity_errors_are_reported() {
    let world = FixtureWorld::new();
    let other = AppId::from("other");
    assert_eq!(
        world.snapshot(&other),
        Err(AxError::AppNotFound(other.clone()))
    );
    world.set_trusted(false);
    assert!(!world.trusted());
    assert_eq!(world.snapshot(&app_id()), Err(AxError::NotTrusted));
    assert!(matches!(
        world.subscribe(&app_id()),
        Err(AxError::NotTrusted)
    ));
}

#[test]
fn scroll_updates_status_and_clone_shares_state() {
    let world = FixtureWorld::new();
    let clone = world.clone();
    act(
        &clone,
        StepAction::Scroll {
            direction: Direction::Down,
            amount: 3,
        },
    )
    .unwrap();
    assert_eq!(world.status(), "Scrolled down 3");
    assert_eq!(clone.model(), world.model());
}
