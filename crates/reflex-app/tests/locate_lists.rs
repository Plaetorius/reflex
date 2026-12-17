//! Locating list items and loosely said elements: the natural ways of asking
//! for a drawing, "my latest message" in a chat window, "the latest email"
//! in a mailbox, "the first event" in a calendar, partial matches when a
//! word was misheard, and deep web-view trees. Hand-built trees with
//! invented content; frames from `FakeFrames`. Nothing reads a real app.

use reflex_app::draw::LOCATE_MAX_DEPTH;
use reflex_app::locate::{
    find, find_choices, find_with_frames, parse_locate, CivilTime, Gesture, LocateOutcome, Ordinal,
    MAX_CANDIDATES,
};
use reflex_app::shapes::parse_drawing;
use reflex_ax::{FakeFrames, Frame};
use reflex_types::{AppId, AxNode, AxTree};

fn n(role: &str) -> AxNode {
    AxNode::new(role)
}

fn kids(mut x: AxNode, c: Vec<AxNode>) -> AxNode {
    x.children = c;
    x
}

fn desc(mut x: AxNode, d: &str) -> AxNode {
    x.description = Some(d.into());
    x
}

fn title(mut x: AxNode, t: &str) -> AxNode {
    x.title = Some(t.into());
    x
}

fn text(v: &str) -> AxNode {
    let mut t = n("StaticText");
    t.value = Some(v.into());
    t
}

fn app(window: AxNode) -> AxTree {
    AxTree {
        app: AppId::from("com.example.app"),
        captured_unix_ms: 0,
        partial: false,
        cuts: vec![],
        pid: None,
        frontmost: true,
        window_title: None,
        root: kids(title(n("Application"), "Example"), vec![window]),
    }
}

fn now() -> CivilTime {
    CivilTime::new(2026, 12, 16, 10, 30).unwrap()
}

fn locate(tree: &AxTree, text: &str) -> LocateOutcome {
    find(tree, &parse_locate(text).unwrap(), now())
}

fn label_of(o: &LocateOutcome) -> String {
    match o {
        LocateOutcome::Found { label, .. } => label.clone(),
        other => panic!("not found: {other:?}"),
    }
}

fn path_of(o: &LocateOutcome) -> Vec<usize> {
    match o {
        LocateOutcome::Found { path, .. } => path.clone(),
        other => panic!("not found: {other:?}"),
    }
}

/// One chat message as a web view shows it: groups in groups, the author
/// and time in one, the text in another.
fn message(author: &str, time: &str, body: &str) -> AxNode {
    kids(
        n("Group"),
        vec![
            kids(n("Group"), vec![text(author), text(time)]),
            kids(n("Group"), vec![kids(n("Group"), vec![text(body)])]),
        ],
    )
}

const MESSAGES: [(&str, &str, &str); 4] = [
    ("Ada", "09:01", "Morning, the build is green again"),
    (
        "Ben",
        "09:05",
        "Great, can someone review the parser change",
    ),
    ("Ada", "09:12", "On it, leaving comments in a bit"),
    ("Cleo", "09:20", "Ship it after lunch please"),
];

/// An Electron-style chat window. Paths from the root:
/// - [0] window > [0,0] web area >
///   - [0,0,0] sidebar group > [0,0,0,0] list > channel links
///   - [0,0,1] scroll area > [0,0,1,0] list > messages [0,0,1,0,0..3]
///   - [0,0,2] message input
fn chat(scroll: bool) -> AxTree {
    let list = kids(
        n("Group"),
        MESSAGES.iter().map(|(a, t, b)| message(a, t, b)).collect(),
    );
    let pane = if scroll {
        kids(n("ScrollArea"), vec![list])
    } else {
        kids(n("Group"), vec![list])
    };
    app(kids(
        title(n("Window"), "T3 Code"),
        vec![kids(
            n("WebArea"),
            vec![
                desc(
                    kids(
                        n("Group"),
                        vec![kids(
                            n("Group"),
                            ["general", "random", "design", "ops", "help"]
                                .iter()
                                .map(|c| title(n("Link"), c))
                                .collect(),
                        )],
                    ),
                    "Channels",
                ),
                pane,
                desc(n("TextArea"), "Message input"),
            ],
        )],
    ))
}

const LIST: [usize; 4] = [0, 0, 1, 0];

fn msg_path(i: usize) -> Vec<usize> {
    let mut p = LIST.to_vec();
    p.push(i);
    p
}

/// A mailbox: rows in a table in a scroll area, newest first, and a
/// preview pane with a longer text.
fn mailbox() -> AxTree {
    let row = |from: &str, subject: &str| {
        kids(
            n("Row"),
            vec![
                kids(n("Cell"), vec![text(from)]),
                kids(n("Cell"), vec![text(subject)]),
            ],
        )
    };
    app(kids(
        title(n("Window"), "Inbox"),
        vec![
            kids(
                n("ScrollArea"),
                vec![kids(
                    n("Table"),
                    vec![
                        row("Ada Example", "Quarterly plan"),
                        row("Ben Sample", "Lunch on Friday"),
                        row("Cleo Placeholder", "Invoice draft"),
                    ],
                )],
            ),
            kids(
                n("ScrollArea"),
                vec![kids(
                    n("WebArea"),
                    vec![
                        kids(n("Group"), vec![text("Hello team, here is the plan for the quarter with every detail we discussed")]),
                        kids(n("Group"), vec![text("Second paragraph of the preview with even more words than the list shows")]),
                    ],
                )],
            ),
        ],
    ))
}

/// A calendar week: events as texts in a group.
fn calendar() -> AxTree {
    app(kids(
        title(n("Window"), "Calendar"),
        vec![
            kids(n("Toolbar"), vec![title(n("Button"), "Today")]),
            desc(
                kids(
                    n("Group"),
                    vec![
                        desc(n("StaticText"), "Standup, 16 December 2026, 09:00 to 09:15"),
                        desc(
                            n("StaticText"),
                            "Design review, 16 December 2026, 11:00 to 12:00",
                        ),
                        desc(n("StaticText"), "Retro, 16 December 2026, 16:00 to 17:00"),
                    ],
                ),
                "Week",
            ),
        ],
    ))
}

// ---------------------------------------------------------------------------
// Phrasing
// ---------------------------------------------------------------------------

/// Every natural way of asking for a drawing reaches locate (as a shape or
/// a locate request), with the right description.
#[test]
fn every_natural_way_of_asking_for_a_drawing_reaches_locate() {
    let table: &[(&str, &[&str])] = &[
        (
            "Make a circle around my latest T3 message.",
            &["t3", "message"],
        ),
        ("Circle around my latest T3 message.", &["t3", "message"]),
        ("Draw a circle around the send button", &["send", "button"]),
        ("Draw a box around the send button", &["send", "button"]),
        ("Put a circle on the send button", &["send", "button"]),
        ("Add a circle to the send button", &["send", "button"]),
        ("Make a box around the send button", &["send", "button"]),
        ("Add an arrow to the send button", &["send", "button"]),
        ("Put an arrow at the send button", &["send", "button"]),
        (
            "Draw an arrow pointing to the send button",
            &["send", "button"],
        ),
        ("Make a loop around the send button", &["send", "button"]),
        ("Draw a loop around the search field", &["search", "field"]),
        ("Put a ring around the search field", &["search", "field"]),
        (
            "Make a rectangle around the search field",
            &["search", "field"],
        ),
        ("Add a highlight to the send button", &["send", "button"]),
        ("Highlight the search field", &["search", "field"]),
        ("Please highlight the search field", &["search", "field"]),
        ("Can you circle the send button please", &["send", "button"]),
        (
            "Could you draw a circle around the send button?",
            &["send", "button"],
        ),
        ("I want you to circle the send button", &["send", "button"]),
        ("Show me the send button", &["send", "button"]),
        ("Show me where the send button is", &["send", "button"]),
        ("Where is the send button?", &["send", "button"]),
        ("Point at the send button", &["send", "button"]),
        ("Point to the search field", &["search", "field"]),
        ("Mark the send button", &["send", "button"]),
        ("Can you mark the search field", &["search", "field"]),
        ("Circle the latest message", &["message"]),
        ("Draw around the first email", &["email"]),
        ("Highlight the last row", &["row"]),
        ("Put a box on the second row", &["row"]),
        ("Make a circle around the most recent message", &["message"]),
        ("Show me my latest message", &["message"]),
        ("Outline the send button", &["send", "button"]),
    ];
    for (text, words) in table {
        let words: Vec<String> = words.iter().map(|w| w.to_string()).collect();
        let got = match parse_drawing(text) {
            Some(d) => d.targets[0].words.clone(),
            None => match parse_locate(text) {
                Some(r) => r.words,
                None => panic!("never reaches locate: {text}"),
            },
        };
        assert_eq!(got, words, "{text}");
    }
    // The shape and gesture are the ones asked for.
    assert_eq!(
        parse_drawing("Make a box around the send button")
            .unwrap()
            .kind,
        reflex_app::events::ShapeKind::Box
    );
    assert_eq!(
        parse_drawing("Add an arrow to the send button")
            .unwrap()
            .kind,
        reflex_app::events::ShapeKind::Arrow
    );
    let r = parse_locate("Make a circle around my latest T3 message.").unwrap();
    assert_eq!(
        (r.gesture, r.ordinal),
        (Gesture::Circle, Some(Ordinal::Latest))
    );
    let r = parse_locate("Add a highlight to the send button").unwrap();
    assert_eq!(r.gesture, Gesture::Highlight);
    assert_eq!(
        parse_locate("make a circle around the most recent message")
            .unwrap()
            .ordinal,
        Some(Ordinal::Latest)
    );
}

#[test]
fn commands_that_only_look_like_drawings_are_left_alone() {
    for text in [
        "mark all as read",
        "mark this as done",
        "mark it as unread",
        "open notes",
        "show me my notes",
        "show me my messages",
        "circle back to me",
        "make a note",
        "add a reminder",
        "put the kettle on",
    ] {
        assert!(
            parse_drawing(text).is_none() && parse_locate(text).is_none(),
            "{text}"
        );
    }
}

// ---------------------------------------------------------------------------
// List items
// ---------------------------------------------------------------------------

#[test]
fn my_latest_message_in_a_chat_window_is_the_bottom_one() {
    for scroll in [true, false] {
        let t = chat(scroll);
        let o = locate(&t, "circle around my latest message");
        assert_eq!(path_of(&o), msg_path(3), "scroll area: {scroll}");
        assert_eq!(label_of(&o), "Cleo 09:20 Ship it after lunch please");
        assert_eq!(
            path_of(&locate(&t, "circle the first message")),
            msg_path(0)
        );
        assert_eq!(
            path_of(&locate(&t, "circle the second message")),
            msg_path(1)
        );
        assert_eq!(path_of(&locate(&t, "circle the last message")), msg_path(3));
        assert_eq!(path_of(&locate(&t, "circle the top message")), msg_path(0));
    }
}

#[test]
fn description_words_narrow_the_messages_and_a_misheard_word_is_left_out() {
    let t = chat(true);
    // From Ada: the latest of hers.
    assert_eq!(
        path_of(&locate(&t, "circle the latest message from ada")),
        msg_path(2)
    );
    // "review" is in one message only.
    assert_eq!(
        path_of(&locate(&t, "circle the message about review")),
        msg_path(1)
    );
    // A garbled app name ("tea three" for "T3") is in no message: left out.
    assert_eq!(
        path_of(&locate(&t, "circle my latest tea three message")),
        msg_path(3)
    );
}

#[test]
fn a_message_with_no_ordinal_and_no_words_asks_which_among_the_last_ones() {
    let t = chat(true);
    let (o, paths) = find_choices(
        &t,
        &parse_locate("circle the message").unwrap(),
        now(),
        &FakeFrames::new(),
    );
    match o {
        LocateOutcome::Ambiguous { candidates } => {
            assert_eq!(candidates.len(), 4);
            assert!(candidates.len() <= MAX_CANDIDATES);
            assert_eq!(paths.len(), 4);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn with_frames_the_latest_is_the_bottom_one_in_view() {
    let t = chat(true);
    let frames = FakeFrames::new();
    let f = |x, y, w, h| Frame { x, y, w, h };
    frames.set_path(&[0, 0, 1], f(200.0, 100.0, 800.0, 400.0));
    frames.set_path(&[0, 0, 0], f(0.0, 100.0, 200.0, 600.0));
    // Document order is not screen order here: message 0 is drawn lowest,
    // message 3 is scrolled below the bottom of the area.
    frames.set_path(&msg_path(0), f(210.0, 420.0, 780.0, 60.0));
    frames.set_path(&msg_path(1), f(210.0, 220.0, 780.0, 60.0));
    frames.set_path(&msg_path(2), f(210.0, 300.0, 780.0, 60.0));
    frames.set_path(&msg_path(3), f(210.0, 900.0, 780.0, 60.0));
    let r = parse_locate("circle my latest message").unwrap();
    assert_eq!(
        path_of(&find_with_frames(&t, &r, now(), &frames)),
        msg_path(0)
    );
    let r = parse_locate("circle the first message").unwrap();
    assert_eq!(
        path_of(&find_with_frames(&t, &r, now(), &frames)),
        msg_path(1)
    );
}

#[test]
fn the_latest_email_is_the_top_row_and_the_last_one_the_bottom_row() {
    let t = mailbox();
    let rows = |i: usize| vec![0, 0, 0, i];
    // The preview holds more words, but an email is a row.
    assert_eq!(path_of(&locate(&t, "circle my latest email")), rows(0));
    assert_eq!(path_of(&locate(&t, "circle the newest email")), rows(0));
    assert_eq!(path_of(&locate(&t, "circle the last email")), rows(2));
    assert_eq!(path_of(&locate(&t, "point at the second email")), rows(1));
    assert_eq!(
        path_of(&locate(&t, "highlight the email from ben")),
        rows(1)
    );
    assert_eq!(
        label_of(&locate(&t, "circle the last email")),
        "Cleo Placeholder Invoice draft"
    );
}

#[test]
fn the_first_and_last_event_of_a_calendar_week() {
    let t = calendar();
    let ev = |i: usize| vec![0, 1, i];
    assert_eq!(path_of(&locate(&t, "circle the first event")), ev(0));
    assert_eq!(path_of(&locate(&t, "circle the last event")), ev(2));
    assert_eq!(path_of(&locate(&t, "circle the event retro")), ev(2));
}

#[test]
fn a_message_deeper_than_the_default_snapshot_limit_is_found() {
    // The default snapshot stops at level 40: a web view nests deeper.
    let depth = LOCATE_MAX_DEPTH - 8;
    assert!(depth > 40);
    let t = chat(true);
    let mut window = t.root.children[0].clone();
    let mut pane = window.children.remove(0);
    for _ in 0..depth - 6 {
        pane = kids(n("Group"), vec![pane]);
    }
    window.children.insert(0, pane);
    let mut deep = t.clone();
    deep.root.children[0] = window;
    let o = locate(&deep, "circle my latest message");
    assert!(path_of(&o).len() > 40, "{o:?}");
    assert_eq!(label_of(&o), "Cleo 09:20 Ship it after lunch please");
}

// ---------------------------------------------------------------------------
// Partial matches
// ---------------------------------------------------------------------------

fn toolbar() -> AxTree {
    app(kids(
        title(n("Window"), "Editor"),
        vec![
            kids(
                n("Toolbar"),
                vec![
                    title(n("Button"), "Send"),
                    title(n("Button"), "Delete"),
                    title(n("Button"), "Reply all"),
                ],
            ),
            kids(n("Group"), vec![title(n("Button"), "Delete")]),
            desc(n("TextField"), "Search"),
        ],
    ))
}

#[test]
fn a_misheard_word_does_not_sink_a_match_that_stands_out() {
    let t = toolbar();
    // "buton": no element has every word, the Send button has most.
    assert_eq!(label_of(&locate(&t, "circle the send buton")), "Send");
    assert_eq!(
        label_of(&locate(&t, "circle the reply everyone button")),
        "Reply all"
    );
}

#[test]
fn close_partial_matches_are_offered_as_choices_and_poor_ones_are_not() {
    let t = toolbar();
    match locate(&t, "circle the delete thing") {
        LocateOutcome::Ambiguous { candidates } => assert_eq!(candidates.len(), 2),
        other => panic!("{other:?}"),
    }
    assert_eq!(
        locate(&t, "circle the purple elephant button"),
        LocateOutcome::NotFound
    );
    // A role word alone never matches partly.
    assert_eq!(
        locate(&t, "circle the save button"),
        LocateOutcome::NotFound
    );
}

#[test]
fn what_was_searched_is_the_description_as_said() {
    let r = parse_locate("circle my latest T3 message").unwrap();
    assert_eq!(r.searched(), "latest, t3, message");
    // The name of the app in front, or its first word, is dropped.
    assert_eq!(r.drop_name("T3 Code").searched(), "latest, message");
    assert_eq!(r.drop_name("T3 Code").words, vec!["message"]);
    // Never the whole description.
    let only = parse_locate("circle the notes button").unwrap();
    assert_eq!(only.drop_name("Notes").words, vec!["button"]);
    let r = parse_locate("circle notes").unwrap();
    assert_eq!(r.drop_name("Notes").words, vec!["notes"]);
    // A word before a list item may name an app.
    let r = parse_locate("circle my latest slack message").unwrap();
    assert_eq!(r.app_spans()[0], (0, 1));
    let r = r.with_app_span(0, 1);
    assert_eq!(
        (r.app.as_deref(), r.words.clone()),
        (Some("slack"), vec!["message".to_owned()])
    );
}
