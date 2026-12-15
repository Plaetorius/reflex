#![doc = "Integration tests for the fixture app's observable behavior."]

use fixture_app::{
    app_id, ids, titles, Contact, FixtureModel, FixtureWorld, Focus, CONTACTS, REDACTED,
};
use reflex_types::{
    ActError, AxError, AxEventKind, AxSource, Direction, InputSink, Selector, StepAction,
};
use std::collections::BTreeMap;
use std::sync::mpsc::TryRecvError;
use std::thread;
use std::time::{Duration, Instant};

fn act(world: &FixtureWorld, action: StepAction) -> Result<(), ActError> {
    world.perform(Some(&app_id()), &action, false)
}

fn node_count(tree: &reflex_types::AxTree, selector: &Selector) -> usize {
    let mut count = 0;
    tree.root
        .walk(&mut |node| count += usize::from(selector.matches(node)));
    count
}

fn kinds(rx: &std::sync::mpsc::Receiver<reflex_types::AxEvent>) -> Vec<AxEventKind> {
    rx.try_iter().map(|event| event.kind).collect()
}

#[test]
fn results_filtering() {
    let world = FixtureWorld::new();
    for (query, names) in [
        ("JACK", vec!["Jack Smith", "Jack Jones"]),
        ("a", vec!["Jack Smith", "Jack Jones", "Maria Garcia"]),
        ("chen", vec!["Wei Chen"]),
        ("zzz", vec![]),
        ("", vec![]),
    ] {
        world.reset();
        if !query.is_empty() {
            act(&world, StepAction::Type(query.into())).unwrap();
        }
        assert_eq!(
            world
                .model()
                .results()
                .iter()
                .map(|c| c.name)
                .collect::<Vec<_>>(),
            names
        );
    }
}

#[test]
fn conversation_by_ui() {
    let world = FixtureWorld::new();
    act(&world, StepAction::Type("jack".into())).unwrap();
    act(&world, StepAction::Press("return".into())).unwrap();
    assert_eq!(world.open_conversation(), None);
    assert_eq!(world.model().results().len(), 2);
    act(&world, StepAction::AxPress(Selector::id("result-U2"))).unwrap();
    assert_eq!(world.open_conversation().unwrap().id, "U2");
    assert_eq!(world.focus(), Some(Focus::Message));
    let tree = world.snapshot(&app_id()).unwrap();
    assert!(tree.root.find(&Selector::id("result-U2")).unwrap().selected);
    assert!(!tree.root.find(&Selector::id("result-U1")).unwrap().selected);
    act(&world, StepAction::Type("hello".into())).unwrap();
    act(&world, StepAction::AxPress(Selector::id(ids::SEND))).unwrap();
    assert_eq!(world.transcript(), ["hello"]);
    assert_eq!(world.model().message(), "");
    act(&world, StepAction::AxPress(Selector::id(ids::CANCEL))).unwrap();
    assert_eq!(world.open_conversation(), None);
    let tree = world.snapshot(&app_id()).unwrap();
    assert_eq!(tree.window_title.as_deref(), Some("Fixture"));
    assert!(tree.root.find(&Selector::id(ids::SEARCH)).unwrap().focused);
}

#[test]
fn empty_search_and_message_return_are_noops() {
    let world = FixtureWorld::new();
    act(&world, StepAction::Press("return".into())).unwrap();
    assert_eq!(world.open_conversation(), None);
    act(
        &world,
        StepAction::Open("reflexfixture://user?id=U1".into()),
    )
    .unwrap();
    for text in ["", "   "] {
        act(&world, StepAction::Type(text.into())).unwrap();
        act(&world, StepAction::Press("return".into())).unwrap();
    }
    assert!(world.transcript().is_empty());
    assert!(world.sent_messages().is_empty());
}

#[test]
fn tab_order_and_single_focus() {
    let world = FixtureWorld::new();
    for focus in [
        Focus::Delete,
        Focus::Cancel,
        Focus::Password,
        Focus::Mute,
        Focus::Search,
    ] {
        act(&world, StepAction::Press("tab".into())).unwrap();
        assert_eq!(world.focus(), Some(focus));
        assert_eq!(
            world.snapshot(&app_id()).unwrap().root.walk_count_focused(),
            1
        );
    }
    act(
        &world,
        StepAction::Open("reflexfixture://user?id=U1".into()),
    )
    .unwrap();
    act(&world, StepAction::Press("tab".into())).unwrap();
    assert_eq!(world.focus(), Some(Focus::Send));
    act(&world, StepAction::Press("shift+tab".into())).unwrap();
    assert_eq!(world.focus(), Some(Focus::Message));
    act(&world, StepAction::Quit("fixture".into())).unwrap();
    assert_eq!(
        world.snapshot(&app_id()).unwrap().root.walk_count_focused(),
        0
    );
}

#[test]
fn editing_search_and_key_chords() {
    let world = FixtureWorld::new();
    act(&world, StepAction::Type("jack".into())).unwrap();
    act(&world, StepAction::Press("delete".into())).unwrap();
    assert_eq!(world.model().search(), "jac");
    act(&world, StepAction::Press("backspace".into())).unwrap();
    assert_eq!(world.model().search(), "ja");
    act(&world, StepAction::Press("w".into())).unwrap();
    act(&world, StepAction::Press("shift+e".into())).unwrap();
    act(&world, StepAction::Press("space".into())).unwrap();
    assert_eq!(world.model().search(), "jawE ");
    let before = world.model();
    act(&world, StepAction::Press("cmd+shift+p".into())).unwrap();
    assert_eq!(world.model(), before);
    for chord in ["hyper+k", "cmd+bogus", ""] {
        assert!(matches!(
            act(&world, StepAction::Press(chord.into())),
            Err(ActError::Invalid(_))
        ));
    }
}

#[test]
fn type_requires_a_text_field_and_frontmost_app() {
    let world = FixtureWorld::new();
    act(&world, StepAction::AxFocus(Selector::id(ids::MUTE))).unwrap();
    assert!(matches!(
        act(&world, StepAction::Type("x".into())),
        Err(ActError::NotFound(_))
    ));
    act(&world, StepAction::Quit("fixture".into())).unwrap();
    assert!(matches!(
        act(&world, StepAction::Type("x".into())),
        Err(ActError::NotFound(_))
    ));
}

#[test]
fn choose_matches_contact_names() {
    let world = FixtureWorld::new();
    act(&world, StepAction::Type("jack".into())).unwrap();
    for name in ["Wei Chen", "Jack"] {
        assert!(matches!(
            act(&world, StepAction::Choose(name.into())),
            Err(ActError::NotFound(_))
        ));
    }
    act(&world, StepAction::Choose("jack jones".into())).unwrap();
    assert_eq!(world.open_conversation().unwrap().id, "U2");
    assert_eq!(world.focus(), Some(Focus::Message));
}

#[test]
fn axpress_errors_and_mute_toggle() {
    let world = FixtureWorld::new();
    assert!(matches!(
        act(&world, StepAction::AxPress(Selector::id("unknown"))),
        Err(ActError::NotFound(_))
    ));
    assert!(matches!(
        act(&world, StepAction::AxPress(Selector::id("result-U1"))),
        Err(ActError::NotFound(_))
    ));
    for selector in [
        Selector::id(ids::SEARCH),
        Selector::id(ids::STATUS),
        Selector::role("Application"),
    ] {
        assert!(matches!(
            act(&world, StepAction::AxPress(selector)),
            Err(ActError::Invalid(_))
        ));
    }
    assert!(matches!(
        act(&world, StepAction::AxPress(Selector::id(ids::SEND))),
        Err(ActError::Invalid(_))
    ));
    let mute = Selector::role("CheckBox").with_title("mute");
    act(&world, StepAction::AxPress(mute.clone())).unwrap();
    assert!(world.model().muted());
    act(&world, StepAction::AxPress(mute)).unwrap();
    assert!(!world.model().muted());
}

#[test]
fn axfocus_and_axset_validation() {
    let world = FixtureWorld::new();
    act(&world, StepAction::AxFocus(Selector::id(ids::PASSWORD))).unwrap();
    assert_eq!(world.focus(), Some(Focus::Password));
    for id in [ids::RESULTS, ids::STATUS] {
        assert!(matches!(
            act(&world, StepAction::AxFocus(Selector::id(id))),
            Err(ActError::Invalid(_))
        ));
    }
    assert!(matches!(
        act(&world, StepAction::AxFocus(Selector::id(ids::MESSAGE))),
        Err(ActError::Invalid(_))
    ));
    assert!(matches!(
        act(&world, StepAction::AxFocus(Selector::id("unknown"))),
        Err(ActError::NotFound(_))
    ));
    assert!(matches!(
        act(
            &world,
            StepAction::AxSet {
                target: Selector::id(ids::SEND),
                value: "x".into()
            }
        ),
        Err(ActError::Invalid(_))
    ));
    assert!(matches!(
        act(
            &world,
            StepAction::AxSet {
                target: Selector::id("unknown"),
                value: "x".into()
            }
        ),
        Err(ActError::NotFound(_))
    ));
    assert!(matches!(
        act(
            &world,
            StepAction::AxSet {
                target: Selector::id(ids::MESSAGE),
                value: "x".into()
            }
        ),
        Err(ActError::Invalid(_))
    ));
    assert!(matches!(
        act(
            &world,
            StepAction::AxSet {
                target: Selector::id(ids::MUTE),
                value: "yes".into()
            }
        ),
        Err(ActError::Invalid(_))
    ));
    act(
        &world,
        StepAction::AxSet {
            target: Selector::id(ids::MUTE),
            value: "1".into(),
        },
    )
    .unwrap();
    assert!(world.model().muted());
    let focus = world.focus();
    act(
        &world,
        StepAction::AxSet {
            target: Selector::id(ids::SEARCH),
            value: "wei".into(),
        },
    )
    .unwrap();
    assert_eq!(
        world
            .model()
            .results()
            .iter()
            .map(|c| c.name)
            .collect::<Vec<_>>(),
        ["Wei Chen"]
    );
    assert_eq!(world.focus(), focus);
}

#[test]
fn click_is_gated_by_pixel_capability() {
    let world = FixtureWorld::new();
    act(&world, StepAction::Type("jack".into())).unwrap();
    assert!(matches!(
        act(&world, StepAction::Click(Selector::id("result-U1"))),
        Err(ActError::Unsupported(_))
    ));
    assert_eq!(world.open_conversation(), None);
    world.set_pixel_enabled(true);
    act(&world, StepAction::Click(Selector::id("result-U1"))).unwrap();
    assert_eq!(world.open_conversation().unwrap().id, "U1");
    act(&world, StepAction::Click(Selector::id(ids::PASSWORD))).unwrap();
    assert_eq!(world.focus(), Some(Focus::Password));
    act(&world, StepAction::Click(Selector::id(ids::CANCEL))).unwrap();
    assert_eq!(world.open_conversation(), None);
    assert!(matches!(
        act(&world, StepAction::Click(Selector::id("missing"))),
        Err(ActError::NotFound(_))
    ));
}

#[test]
fn deep_links_frontmost_and_background() {
    let world = FixtureWorld::new();
    world.set_frontmost(false);
    act(
        &world,
        StepAction::Open("reflexfixture://user?id=U3".into()),
    )
    .unwrap();
    assert_eq!(world.open_conversation().unwrap().name, "Maria Garcia");
    assert_eq!(world.focus(), Some(Focus::Message));
    assert!(world.model().frontmost());
    act(
        &world,
        StepAction::Open("reflexfixture://somewhere/else".into()),
    )
    .unwrap();
    assert_eq!(world.open_conversation().unwrap().id, "U3");
    act(
        &world,
        StepAction::Open("reflexfixture://user?id=U99".into()),
    )
    .unwrap();
    assert_eq!(world.open_conversation().unwrap().id, "U3");
    act(&world, StepAction::Open("reflexfixture://reset".into())).unwrap();
    assert_eq!(world.model(), FixtureModel::new());
    assert!(matches!(
        act(&world, StepAction::Open("slack://x".into())),
        Err(ActError::Unsupported(_))
    ));
    world.set_frontmost(false);
    world
        .perform(
            Some(&app_id()),
            &StepAction::Open("reflexfixture://user?id=U4".into()),
            true,
        )
        .unwrap();
    assert_eq!(world.open_conversation().unwrap().id, "U4");
    assert!(!world.model().frontmost());
}

#[test]
fn launch_and_quit_lifecycle() {
    let world = FixtureWorld::new();
    act(
        &world,
        StepAction::Open("reflexfixture://user?id=U1".into()),
    )
    .unwrap();
    act(&world, StepAction::Quit("fixture".into())).unwrap();
    assert_eq!(world.open_conversation(), None);
    assert!(!world.model().frontmost());
    assert!(matches!(world.frontmost(), Err(AxError::AppNotFound(_))));
    act(&world, StepAction::Launch("fixture".into())).unwrap();
    assert!(world.model().frontmost());
    assert_eq!(world.focus(), Some(Focus::Search));
    assert!(matches!(
        act(&world, StepAction::Launch("Safari".into())),
        Err(ActError::Unsupported(_))
    ));
    assert!(matches!(
        act(&world, StepAction::Quit("Slack".into())),
        Err(ActError::Unsupported(_))
    ));
}

#[test]
fn api_call_validation_and_send() {
    let world = FixtureWorld::new();
    let call = |args| StepAction::Call {
        name: "fixture.send_message".into(),
        args,
    };
    let mut args = BTreeMap::new();
    args.insert("text".into(), "hello".into());
    assert!(matches!(act(&world, call(args)), Err(ActError::Invalid(_))));
    let mut args = BTreeMap::new();
    args.insert("user_id".into(), "U1".into());
    assert!(matches!(act(&world, call(args)), Err(ActError::Invalid(_))));
    let mut args = BTreeMap::new();
    args.insert("user_id".into(), "U1".into());
    args.insert("text".into(), "".into());
    assert!(matches!(act(&world, call(args)), Err(ActError::Invalid(_))));
    let mut args = BTreeMap::new();
    args.insert("user_id".into(), "U9".into());
    args.insert("text".into(), "hello".into());
    assert!(matches!(
        act(&world, call(args)),
        Err(ActError::NotFound(_))
    ));
    assert!(matches!(
        act(
            &world,
            StepAction::Call {
                name: "slack.chat.postMessage".into(),
                args: BTreeMap::new()
            }
        ),
        Err(ActError::Unsupported(_))
    ));
    let mut args = BTreeMap::new();
    args.insert("user_id".into(), "U4".into());
    args.insert("text".into(), "hello".into());
    world.set_api_enabled(false);
    assert!(matches!(
        act(&world, call(args.clone())),
        Err(ActError::Unsupported(_))
    ));
    assert!(world.sent_messages().is_empty());
    world.set_api_enabled(true);
    act(&world, call(args)).unwrap();
    assert_eq!(
        world.snapshot(&app_id()).unwrap().window_title.as_deref(),
        Some("Fixture - Wei Chen")
    );
}

#[test]
fn app_routing_errors() {
    let world = FixtureWorld::new();
    assert!(matches!(
        world.perform(
            Some(&"slack".into()),
            &StepAction::Press("return".into()),
            false
        ),
        Err(ActError::Unsupported(_))
    ));
    assert!(matches!(
        world.subscribe(&"slack".into()),
        Err(AxError::AppNotFound(_))
    ));
}

#[test]
fn reset_restores_all_activity() {
    let world = FixtureWorld::new();
    act(
        &world,
        StepAction::Open("reflexfixture://user?id=U1".into()),
    )
    .unwrap();
    act(&world, StepAction::Type("sent".into())).unwrap();
    act(&world, StepAction::Press("return".into())).unwrap();
    act(
        &world,
        StepAction::AxSet {
            target: Selector::id(ids::PASSWORD),
            value: "secret".into(),
        },
    )
    .unwrap();
    act(&world, StepAction::AxPress(Selector::id(ids::MUTE))).unwrap();
    world.reset();
    assert_eq!(world.model(), FixtureModel::new());
    assert!(world.action_log().is_empty());
    assert!(world.sent_messages().is_empty());
}

#[test]
fn failed_actions_leave_model_unchanged() {
    let world = FixtureWorld::new();
    let before = world.model();
    assert!(act(&world, StepAction::Choose("absent".into())).is_err());
    assert_eq!(world.model(), before);
    assert!(act(&world, StepAction::AxPress(Selector::id(ids::SEND))).is_err());
    assert_eq!(world.model(), before);
    assert!(act(&world, StepAction::Press("hyper+k".into())).is_err());
    assert_eq!(world.model(), before);
}

#[test]
fn action_log_records_order_and_results() {
    let world = FixtureWorld::new();
    act(&world, StepAction::Type("x".into())).unwrap();
    let err = act(&world, StepAction::Choose("missing".into()));
    assert!(matches!(err, Err(ActError::NotFound(_))));
    let log = world.action_log();
    assert_eq!(log.len(), 2);
    assert_eq!(log[0].action, StepAction::Type("x".into()));
    assert!(log[0].result.is_ok());
    assert_eq!(log[1].action, StepAction::Choose("missing".into()));
    assert!(matches!(log[1].result, Err(ActError::NotFound(_))));
}

#[test]
fn password_values_are_redacted_everywhere() {
    let world = FixtureWorld::new();
    act(&world, StepAction::AxFocus(Selector::id(ids::PASSWORD))).unwrap();
    act(&world, StepAction::Type("hunter2".into())).unwrap();
    act(&world, StepAction::Press("x".into())).unwrap();
    act(
        &world,
        StepAction::AxSet {
            target: Selector::id(ids::PASSWORD),
            value: "correct horse".into(),
        },
    )
    .unwrap();
    act(
        &world,
        StepAction::AxSet {
            target: Selector::role("TextField").with_title("Password"),
            value: "battery staple".into(),
        },
    )
    .unwrap();
    let tree = world.snapshot(&app_id()).unwrap();
    let status = tree.root.find(&Selector::id(ids::STATUS)).unwrap();
    let log = world.action_log();
    let observable = format!(
        "{tree:?} {} {:?} {:?} {:?} {:?}",
        tree.to_text(100),
        world,
        world.model(),
        status,
        log
    );
    for secret in ["hunter2", "correct horse", "battery staple"] {
        assert!(!observable.contains(secret));
    }
    assert!(format!("{log:?}").contains(REDACTED));
    act(&world, StepAction::AxFocus(Selector::id(ids::SEARCH))).unwrap();
    act(&world, StepAction::Type("visible".into())).unwrap();
    assert!(format!("{:?}", world.action_log()).contains("visible"));
}

#[test]
fn event_kinds_track_each_user_visible_change() {
    let world = FixtureWorld::new();
    let rx = world.subscribe(&app_id()).unwrap();
    act(&world, StepAction::Type("jack".into())).unwrap();
    let first = kinds(&rx);
    assert!(
        first
            .iter()
            .filter(|k| **k == AxEventKind::ValueChanged)
            .count()
            >= 1
    );
    assert_eq!(
        first.iter().filter(|k| **k == AxEventKind::Created).count(),
        2
    );
    assert!(!first.contains(&AxEventKind::FocusChanged));
    act(&world, StepAction::Type(" s".into())).unwrap();
    assert_eq!(
        kinds(&rx)
            .iter()
            .filter(|k| **k == AxEventKind::Destroyed)
            .count(),
        1
    );
    act(&world, StepAction::Press("return".into())).unwrap();
    let opened = kinds(&rx);
    for kind in [
        AxEventKind::TitleChanged,
        AxEventKind::FocusChanged,
        AxEventKind::SelectionChanged,
    ] {
        assert!(opened.contains(&kind));
    }
    act(&world, StepAction::Type("hi".into())).unwrap();
    act(&world, StepAction::Press("return".into())).unwrap();
    assert!(kinds(&rx).contains(&AxEventKind::Created));
    act(&world, StepAction::AxPress(Selector::id(ids::DELETE))).unwrap();
    assert!(kinds(&rx).contains(&AxEventKind::Destroyed));
    act(&world, StepAction::Press("tab".into())).unwrap();
    assert!(kinds(&rx).contains(&AxEventKind::FocusChanged));
    act(&world, StepAction::AxPress(Selector::id(ids::MUTE))).unwrap();
    assert!(kinds(&rx).contains(&AxEventKind::ValueChanged));
    act(&world, StepAction::Quit("fixture".into())).unwrap();
    assert!(kinds(&rx).contains(&AxEventKind::AppActivation));
    act(&world, StepAction::Launch("fixture".into())).unwrap();
    assert!(kinds(&rx).contains(&AxEventKind::AppActivation));
    act(&world, StepAction::AxFocus(Selector::id(ids::PASSWORD))).unwrap();
    act(&world, StepAction::Type("secret".into())).unwrap();
    assert!(kinds(&rx).contains(&AxEventKind::ValueChanged));
    act(
        &world,
        StepAction::Scroll {
            direction: Direction::Up,
            amount: 1,
        },
    )
    .unwrap();
    assert_eq!(kinds(&rx), [AxEventKind::ValueChanged]);
}

#[test]
fn no_op_actions_emit_nothing_and_preserve_ready_status() {
    let world = FixtureWorld::new();
    let rx = world.subscribe(&app_id()).unwrap();
    for action in [
        StepAction::Press("escape".into()),
        StepAction::AxPress(Selector::id(ids::CANCEL)),
        StepAction::AxPress(Selector::id(ids::DELETE)),
        StepAction::Press("return".into()),
        StepAction::Press("cmd+shift+p".into()),
        StepAction::Press("delete".into()),
        StepAction::Type(String::new()),
        StepAction::Launch("fixture".into()),
        StepAction::AxFocus(Selector::id(ids::SEARCH)),
        StepAction::AxSet {
            target: Selector::id(ids::MUTE),
            value: "0".into(),
        },
        StepAction::AxSet {
            target: Selector::id(ids::SEARCH),
            value: String::new(),
        },
        StepAction::Open("reflexfixture://reset".into()),
        StepAction::Open("reflexfixture://unknown".into()),
        StepAction::AxPress(Selector::id("missing")),
    ] {
        let _ = act(&world, action);
    }
    assert_eq!(world.status(), "Ready");
    assert_eq!(rx.try_recv().unwrap_err(), TryRecvError::Empty);
}

#[test]
fn subscribers_receive_same_events_and_dropped_receiver_is_pruned() {
    let world = FixtureWorld::new();
    let first = world.subscribe(&app_id()).unwrap();
    let second = world.subscribe(&app_id()).unwrap();
    act(&world, StepAction::Type("jack".into())).unwrap();
    let first_kinds = kinds(&first);
    let second_kinds = kinds(&second);
    assert_eq!(first_kinds, second_kinds);
    assert_eq!(world.subscriber_count(), 2);
    drop(second);
    act(&world, StepAction::Type("more".into())).unwrap();
    assert_eq!(world.subscriber_count(), 1);
    let kept_kinds = kinds(&first);
    assert!(kept_kinds.contains(&AxEventKind::ValueChanged));
    assert!(!kept_kinds.is_empty());
}

#[test]
fn delayed_actions_respect_deadlines_and_validation() {
    let world = FixtureWorld::new();
    let rx = world.subscribe(&app_id()).unwrap();
    let delay = Duration::from_millis(150);
    world.set_response_delay(delay);
    let start = Instant::now();
    for action in [
        StepAction::Type("maria".into()),
        StepAction::Press("return".into()),
        StepAction::Type("hi".into()),
        StepAction::Press("return".into()),
    ] {
        act(&world, action).unwrap();
    }
    assert!(start.elapsed() < delay);
    assert_eq!(world.model(), FixtureModel::new());
    assert_eq!(rx.try_recv().unwrap_err(), TryRecvError::Empty);
    assert_eq!(world.pending(), 4);
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut first_at = None;
    while world.pending() != 0 {
        if first_at.is_none() {
            first_at = rx.try_recv().ok().map(|event| event.at);
        }
        assert!(Instant::now() < deadline, "delayed work did not finish");
        thread::sleep(Duration::from_millis(5));
    }
    let first_at = first_at
        .or_else(|| rx.try_recv().ok().map(|event| event.at))
        .unwrap();
    assert!(first_at >= start + delay);
    assert_eq!(world.transcript_of("U3"), ["hi"]);

    let focus_world = FixtureWorld::new();
    focus_world.set_response_delay(delay);
    act(&focus_world, StepAction::AxFocus(Selector::id(ids::MUTE))).unwrap();
    assert!(matches!(
        act(&focus_world, StepAction::Type("x".into())),
        Err(ActError::NotFound(_))
    ));
    let password_world = FixtureWorld::new();
    password_world.set_response_delay(delay);
    act(
        &password_world,
        StepAction::AxFocus(Selector::id(ids::PASSWORD)),
    )
    .unwrap();
    act(&password_world, StepAction::Type("x".into())).unwrap();
    assert_eq!(password_world.pending(), 2);
    password_world.reset();
    thread::sleep(Duration::from_millis(200));
    assert_eq!(password_world.model(), FixtureModel::new());
    let dropping = FixtureWorld::new();
    dropping.set_response_delay(delay);
    act(&dropping, StepAction::Type("pending".into())).unwrap();
    drop(dropping);
}

#[test]
fn concurrent_actions_are_serialized() {
    let world = FixtureWorld::new();
    let mut threads = Vec::new();
    for _ in 0..4 {
        let world = world.clone();
        threads.push(thread::spawn(move || {
            for _ in 0..50 {
                act(&world, StepAction::Type("a".into())).unwrap();
                let _ = world.snapshot(&app_id()).unwrap();
            }
        }));
    }
    for thread in threads {
        thread.join().unwrap();
    }
    assert_eq!(world.model().search().len(), 200);
}

#[test]
fn exported_constants_and_accessibility_selectors() {
    assert_eq!(
        CONTACTS.iter().map(|c| (c.id, c.name)).collect::<Vec<_>>(),
        [
            ("U1", "Jack Smith"),
            ("U2", "Jack Jones"),
            ("U3", "Maria Garcia"),
            ("U4", "Wei Chen")
        ]
    );
    assert_eq!(Contact::by_id("u3").unwrap().name, "Maria Garcia");
    assert_eq!(ids::result_row("U1"), "result-U1");
    let world = FixtureWorld::new();
    act(&world, StepAction::Type("jack".into())).unwrap();
    act(&world, StepAction::Choose("Jack Smith".into())).unwrap();
    act(
        &world,
        StepAction::Open("reflexfixture://user?id=U1".into()),
    )
    .unwrap();
    act(&world, StepAction::Type("hi".into())).unwrap();
    act(&world, StepAction::Press("return".into())).unwrap();
    let tree = world.snapshot(&app_id()).unwrap();
    for id in [
        ids::WINDOW,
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
        "result-U1",
        "transcript-0",
    ] {
        assert_eq!(node_count(&tree, &Selector::id(id)), 1, "{id}");
    }
    for selector in [
        Selector::role("Button").with_title(titles::SEND),
        Selector::role("Button").with_title(titles::DELETE),
        Selector::role("Button").with_title(titles::CANCEL),
        Selector::role("CheckBox").with_title(titles::MUTE),
        Selector::role("Row").with_title("Jack Smith"),
        Selector::role("Row").with_title("hi"),
    ] {
        assert_eq!(node_count(&tree, &selector), 1, "{selector}");
    }
}

trait FocusedNodeCount {
    fn walk_count_focused(&self) -> usize;
}
impl FocusedNodeCount for reflex_types::AxNode {
    fn walk_count_focused(&self) -> usize {
        let mut count = 0;
        self.walk(&mut |node| count += usize::from(node.focused));
        count
    }
}
