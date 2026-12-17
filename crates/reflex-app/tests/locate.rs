//! Locating an element from a spoken description ("draw around the send
//! button", "point at the third row", "draw around my next meeting"):
//! parsing, matching and the next-event resolver, against hand-built
//! accessibility trees with invented content. Nothing here reads a real app
//! or a real screen; frames come from `FakeFrames`.

use reflex_app::locate::{
    clip_paths, find, find_with_frames, names_app, next_event, parse_event_time, parse_locate,
    pick_answer, visible_part, CivilTime, Gesture, LocateOutcome, LocateRequest, Ordinal,
    MAX_CANDIDATES,
};
use reflex_ax::{FakeFrames, Frame};
use reflex_types::{AppId, AxNode, AxTree};

// ---------------------------------------------------------------------------
// Builders
// ---------------------------------------------------------------------------

trait Build {
    fn title(self, t: &str) -> Self;
    fn desc(self, d: &str) -> Self;
    fn value(self, v: &str) -> Self;
    fn id(self, i: &str) -> Self;
    fn sub(self, s: &str) -> Self;
    fn secure(self) -> Self;
    fn focused(self) -> Self;
    fn kids(self, c: Vec<AxNode>) -> Self;
}

impl Build for AxNode {
    fn title(mut self, t: &str) -> Self {
        self.title = Some(t.into());
        self
    }
    fn desc(mut self, d: &str) -> Self {
        self.description = Some(d.into());
        self
    }
    fn value(mut self, v: &str) -> Self {
        self.value = Some(v.into());
        self
    }
    fn id(mut self, i: &str) -> Self {
        self.identifier = Some(i.into());
        self
    }
    fn sub(mut self, s: &str) -> Self {
        self.subrole = Some(s.into());
        self
    }
    fn secure(mut self) -> Self {
        self.secure = true;
        self
    }
    fn focused(mut self) -> Self {
        self.focused = true;
        self
    }
    fn kids(mut self, c: Vec<AxNode>) -> Self {
        self.children = c;
        self
    }
}

fn n(role: &str) -> AxNode {
    AxNode::new(role)
}

fn text(v: &str) -> AxNode {
    n("StaticText").value(v)
}

fn row(cells: &[&str]) -> AxNode {
    n("Row").kids(
        cells
            .iter()
            .map(|c| n("Cell").kids(vec![text(c)]))
            .collect(),
    )
}

fn app(children: Vec<AxNode>) -> AxTree {
    AxTree {
        app: AppId::from("com.example.app"),
        captured_unix_ms: 0,
        partial: false,
        cuts: vec![],
        pid: None,
        frontmost: true,
        window_title: None,
        root: n("Application").title("Example").kids(children),
    }
}

fn menu_bar() -> AxNode {
    n("MenuBar").kids(vec![
        n("MenuBarItem")
            .title("File")
            .kids(vec![n("Menu").kids(vec![
                n("MenuItem").title("Save"),
                n("MenuItem").title("Export"),
            ])]),
        n("MenuBarItem").title("Edit"),
    ])
}

/// A mail-like window. Paths (from the root):
/// - [0] window
///   - [0,0] toolbar: [0,0,0] Send, [0,0,1] Delete, [0,0,2] Reply (desc)
///   - [0,1] sidebar group > [0,1,0] outline > rows [0,1,0,0..3]
///   - [0,2] search field
///   - [0,3] table > rows [0,3,0..4]
///   - [0,4] message group: [0,4,0] Delete, [0,4,1] Archive (with text)
///   - [0,5] password field
///   - [0,6] compose group > [0,6,0] Compose button
/// - [1] menu bar
fn mail() -> AxTree {
    app(vec![
        n("Window").title("Inbox").kids(vec![
            n("Toolbar").desc("Toolbar").kids(vec![
                n("Button").title("Send"),
                n("Button").title("Delete"),
                n("Button").desc("Reply"),
            ]),
            n("Group")
                .desc("Sidebar")
                .kids(vec![n("Outline").sub("SourceList").kids(vec![
                    row(&["Inbox"]),
                    row(&["Sent"]),
                    row(&["Drafts"]),
                ])]),
            n("TextField").sub("SearchField").desc("Search"),
            n("Table").kids(vec![
                row(&["Ada Example", "Quarterly plan"]),
                row(&["Ben Sample", "Lunch on Friday"]),
                row(&["Cleo Placeholder", "Invoice draft"]),
                row(&["Dan Fictional", "Weekend trip"]),
            ]),
            n("Group").desc("Message").kids(vec![
                n("Button").title("Delete"),
                n("Button").title("Archive").kids(vec![text("Archive")]),
            ]),
            n("TextField")
                .title("Password")
                .secure()
                .value("example-secret-value"),
            n("Group")
                .desc("Compose")
                .kids(vec![n("Button").title("Compose")]),
        ]),
        menu_bar(),
    ])
}

fn now() -> CivilTime {
    CivilTime::new(2026, 12, 16, 10, 30).unwrap()
}

fn req(text: &str) -> LocateRequest {
    parse_locate(text).unwrap_or_else(|| panic!("not a locate: {text}"))
}

fn locate(tree: &AxTree, text: &str) -> LocateOutcome {
    find(tree, &req(text), now())
}

fn found(path: &[usize], label: &str) -> LocateOutcome {
    LocateOutcome::Found {
        path: path.to_vec(),
        label: label.into(),
    }
}

fn frame(x: f64, y: f64, w: f64, h: f64) -> Frame {
    Frame { x, y, w, h }
}

// ---------------------------------------------------------------------------
// Parsing
// ---------------------------------------------------------------------------

#[test]
fn commands_are_parsed_into_words_app_and_ordinal() {
    type Row<'a> = (
        &'a str,
        Gesture,
        &'a [&'a str],
        Option<&'a str>,
        Option<Ordinal>,
    );
    let table: &[Row] = &[
        (
            "draw around the send button",
            Gesture::Circle,
            &["send", "button"],
            None,
            None,
        ),
        (
            "Draw a circle around the search field",
            Gesture::Circle,
            &["search", "field"],
            None,
            None,
        ),
        (
            "circle the search field",
            Gesture::Circle,
            &["search", "field"],
            None,
            None,
        ),
        (
            "highlight the sidebar",
            Gesture::Highlight,
            &["sidebar"],
            None,
            None,
        ),
        (
            "point at the third row",
            Gesture::Point,
            &["row"],
            None,
            Some(Ordinal::Nth(3)),
        ),
        (
            "point to the last row",
            Gesture::Point,
            &["row"],
            None,
            Some(Ordinal::Last),
        ),
        (
            "point at row 3",
            Gesture::Point,
            &["row"],
            None,
            Some(Ordinal::Nth(3)),
        ),
        (
            "point at row three",
            Gesture::Point,
            &["row"],
            None,
            Some(Ordinal::Nth(3)),
        ),
        (
            "point at the 2nd tab",
            Gesture::Point,
            &["tab"],
            None,
            Some(Ordinal::Nth(2)),
        ),
        (
            "show me where the save button is",
            Gesture::Show,
            &["save", "button"],
            None,
            None,
        ),
        (
            "Where is the save button?",
            Gesture::Show,
            &["save", "button"],
            None,
            None,
        ),
        (
            "where's the search field",
            Gesture::Show,
            &["search", "field"],
            None,
            None,
        ),
        (
            "show me the send button",
            Gesture::Show,
            &["send", "button"],
            None,
            None,
        ),
        (
            "draw around my next meeting in my calendar",
            Gesture::Circle,
            &["meeting"],
            Some("calendar"),
            Some(Ordinal::Next),
        ),
        (
            "circle the search field in Notes",
            Gesture::Circle,
            &["search", "field"],
            Some("notes"),
            None,
        ),
        (
            "highlight the compose button in the Mail app",
            Gesture::Highlight,
            &["compose", "button"],
            Some("mail"),
            None,
        ),
        (
            "can you please circle the Send button for me",
            Gesture::Circle,
            &["send", "button"],
            None,
            None,
        ),
        (
            "draw around the search field in the sidebar",
            Gesture::Circle,
            &["search", "field", "sidebar"],
            None,
            None,
        ),
        ("point at sign in", Gesture::Point, &["sign"], None, None),
        (
            "show me my next meeting",
            Gesture::Show,
            &["meeting"],
            None,
            Some(Ordinal::Next),
        ),
        // French.
        (
            "entoure le bouton envoyer",
            Gesture::Circle,
            &["bouton", "envoyer"],
            None,
            None,
        ),
        (
            "Montre-moi où est le champ de recherche",
            Gesture::Show,
            &["champ", "recherche"],
            None,
            None,
        ),
        (
            "où est la barre latérale ?",
            Gesture::Show,
            &["barre", "laterale"],
            None,
            None,
        ),
        (
            "pointe sur la troisième ligne",
            Gesture::Point,
            &["ligne"],
            None,
            Some(Ordinal::Nth(3)),
        ),
        (
            "entoure ma prochaine réunion dans calendrier",
            Gesture::Circle,
            &["reunion"],
            Some("calendrier"),
            Some(Ordinal::Next),
        ),
        (
            "montre-moi mon prochain rendez-vous",
            Gesture::Show,
            &["rendezvous"],
            None,
            Some(Ordinal::Next),
        ),
        (
            "surligne l'onglet Général",
            Gesture::Highlight,
            &["onglet", "general"],
            None,
            None,
        ),
        (
            "mets en évidence la dernière ligne",
            Gesture::Highlight,
            &["ligne"],
            None,
            Some(Ordinal::Last),
        ),
    ];
    for (text, gesture, words, app, ordinal) in table {
        let r = req(text);
        assert_eq!(r.gesture, *gesture, "{text}");
        assert_eq!(r.words, words.to_vec(), "{text}");
        assert_eq!(r.app.as_deref(), *app, "{text}");
        assert_eq!(r.ordinal, *ordinal, "{text}");
    }
}

#[test]
fn ordinary_commands_are_not_locates() {
    for text in [
        "open notes",
        "open the send button",
        "open calendar",
        "show me my notes",
        "show me notes",
        "show me the weather",
        "montre-moi mes notes",
        "circle back with the team",
        "draw a picture of a cat",
        "draw",
        "highlight",
        "point at",
        "where is it",
        "what time is it",
        "send a message to Ada",
        "close the window",
        "search for circle",
        "open circle",
        "",
    ] {
        assert_eq!(parse_locate(text), None, "{text:?}");
    }
}

#[test]
fn next_event_descriptions_are_recognised() {
    for text in [
        "draw around my next meeting",
        "circle the next event",
        "point at my upcoming appointment",
        "show me my next call",
        "entoure ma prochaine réunion",
        "où est mon prochain rendez-vous",
    ] {
        assert!(req(text).is_next_event(), "{text}");
    }
    for text in [
        "point at the next button",
        "circle the meeting notes",
        "highlight the first meeting",
    ] {
        assert!(!req(text).is_next_event(), "{text}");
    }
}

#[test]
fn an_unknown_app_part_becomes_a_place() {
    let r = req("circle the photo in the letter");
    assert_eq!(r.app.as_deref(), Some("letter"));
    let place = r.app_as_place();
    assert_eq!(place.app, None);
    assert_eq!(place.words, vec!["photo", "letter"]);
    // "email" names a kind of item: never an app part.
    let r = req("circle the photo in the email");
    assert_eq!(r.app, None);
    assert_eq!(r.words, vec!["photo", "email"]);
}

// ---------------------------------------------------------------------------
// Finding
// ---------------------------------------------------------------------------

#[test]
fn buttons_and_fields_are_found_by_label_and_role() {
    let t = mail();
    assert_eq!(
        locate(&t, "draw around the send button"),
        found(&[0, 0, 0], "Send")
    );
    assert_eq!(locate(&t, "point at send"), found(&[0, 0, 0], "Send"));
    // A description is a label too.
    assert_eq!(
        locate(&t, "circle the reply button"),
        found(&[0, 0, 2], "Reply")
    );
    assert_eq!(
        locate(&t, "circle the search field"),
        found(&[0, 2], "Search")
    );
    assert_eq!(
        locate(&t, "where is the search bar"),
        found(&[0, 2], "Search")
    );
    // Light fuzzy matching.
    assert_eq!(
        locate(&t, "draw around the sned button"),
        found(&[0, 0, 0], "Send")
    );
    assert_eq!(
        locate(&t, "highlight the archives button"),
        found(&[0, 4, 1], "Archive")
    );
}

#[test]
fn the_sidebar_is_the_source_list_not_its_wrapper() {
    let t = mail();
    assert_eq!(
        locate(&t, "highlight the sidebar"),
        found(&[0, 1, 0], "sidebar")
    );
    assert_eq!(
        locate(&t, "où est la barre latérale"),
        found(&[0, 1, 0], "sidebar")
    );
}

#[test]
fn a_control_wins_over_its_text_and_its_container() {
    let t = mail();
    assert_eq!(locate(&t, "circle archive"), found(&[0, 4, 1], "Archive"));
    assert_eq!(locate(&t, "circle compose"), found(&[0, 6, 0], "Compose"));
}

#[test]
fn rows_are_found_by_their_text() {
    let t = mail();
    assert_eq!(
        locate(&t, "point at the row with quarterly plan"),
        found(&[0, 3, 0], "Ada Example Quarterly plan")
    );
    // Without a role word the text itself is smaller than the row.
    assert_eq!(
        locate(&t, "point at lunch on friday"),
        found(&[0, 3, 1, 1, 0], "Lunch on Friday")
    );
}

#[test]
fn duplicate_labels_are_ambiguous_with_their_context() {
    let t = mail();
    assert_eq!(
        locate(&t, "circle the delete button"),
        LocateOutcome::Ambiguous {
            candidates: vec!["Delete (Toolbar)".into(), "Delete (Message)".into()],
        }
    );
    // An ancestor's words settle it.
    assert_eq!(
        locate(&t, "circle delete in the toolbar"),
        found(&[0, 0, 1], "Delete")
    );
}

#[test]
fn role_only_requests_list_at_most_five() {
    let t = mail();
    match locate(&t, "point at the button") {
        LocateOutcome::Ambiguous { candidates } => {
            assert_eq!(candidates.len(), MAX_CANDIDATES);
            assert_eq!(candidates[0], "Send");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn ordinals_count_the_main_group_of_siblings() {
    let t = mail();
    // Three rows in the sidebar, four in the table: the table's rows count.
    assert_eq!(
        locate(&t, "point at the third row"),
        found(&[0, 3, 2], "Cleo Placeholder Invoice draft")
    );
    assert_eq!(
        locate(&t, "point at the last row"),
        found(&[0, 3, 3], "Dan Fictional Weekend trip")
    );
    assert_eq!(
        locate(&t, "point at row 1"),
        found(&[0, 3, 0], "Ada Example Quarterly plan")
    );
    assert_eq!(
        locate(&t, "point at the ninth row"),
        LocateOutcome::NotFound
    );
    assert_eq!(
        locate(&t, "point at the second button"),
        found(&[0, 0, 1], "Delete")
    );
}

#[test]
fn ordinals_follow_positions_when_frames_are_known() {
    let t = mail();
    let frames = FakeFrames::new();
    // The table is sorted bottom to top on screen.
    for k in 0..4 {
        frames.set_path(
            &[0, 3, k],
            frame(300.0, 400.0 - 30.0 * k as f64, 500.0, 24.0),
        );
    }
    let out = find_with_frames(&t, &req("point at the first row"), now(), &frames);
    assert_eq!(out, found(&[0, 3, 3], "Dan Fictional Weekend trip"));

    // Same line: left to right.
    let frames = FakeFrames::new();
    frames.set_path(&[0, 0, 0], frame(300.0, 10.0, 40.0, 20.0));
    frames.set_path(&[0, 0, 1], frame(100.0, 12.0, 40.0, 20.0));
    frames.set_path(&[0, 0, 2], frame(200.0, 10.0, 40.0, 20.0));
    frames.set_path(&[0, 4, 0], frame(100.0, 300.0, 40.0, 20.0));
    frames.set_path(&[0, 4, 1], frame(200.0, 300.0, 40.0, 20.0));
    frames.set_path(&[0, 6, 0], frame(100.0, 600.0, 40.0, 20.0));
    let out = find_with_frames(&t, &req("point at the first button"), now(), &frames);
    assert_eq!(out, found(&[0, 0, 1], "Delete"));
}

#[test]
fn a_label_that_looks_like_an_ordinal_is_still_a_label() {
    let t = app(vec![n("Window").kids(vec![
        n("TextField").title("Last name"),
        n("TextField").title("First name"),
        n("TextField").title("Email"),
    ])]);
    assert_eq!(
        locate(&t, "circle the first name field"),
        found(&[0, 1], "First name")
    );
    assert_eq!(
        locate(&t, "circle the last name field"),
        found(&[0, 0], "Last name")
    );
    assert_eq!(
        locate(&t, "circle the third field"),
        found(&[0, 2], "Email")
    );
}

#[test]
fn a_secure_field_is_found_by_title_and_never_shows_its_value() {
    let t = mail();
    assert_eq!(
        locate(&t, "circle the password field"),
        found(&[0, 5], "Password")
    );
    assert_eq!(locate(&t, "point at password"), found(&[0, 5], "Password"));
    assert_eq!(
        locate(&t, "circle example secret value"),
        LocateOutcome::NotFound
    );
    // Untitled: a role word, never the value.
    let t =
        app(vec![n("Window").kids(vec![n("TextField")
            .secure()
            .value("example-secret-value")])]);
    assert_eq!(
        locate(&t, "circle the password field"),
        found(&[0, 0], "password field")
    );
    match locate(&t, "circle the field") {
        LocateOutcome::Found { label, .. } => assert!(!label.contains("secret")),
        other => panic!("{other:?}"),
    }
}

#[test]
fn nothing_in_the_menu_bar_or_a_menu_is_returned() {
    let t = mail();
    assert_eq!(
        locate(&t, "point at the file menu"),
        LocateOutcome::NotFound
    );
    assert_eq!(locate(&t, "circle export"), LocateOutcome::NotFound);
    assert_eq!(locate(&t, "point at edit"), LocateOutcome::NotFound);
    // A menu open inside the window is a menu too.
    let t = app(vec![n("Window").kids(vec![
        n("Button").title("Share"),
        n("Menu").kids(vec![n("MenuItem").title("Print")]),
    ])]);
    assert_eq!(locate(&t, "circle print"), LocateOutcome::NotFound);
    assert_eq!(locate(&t, "circle share"), found(&[0, 0], "Share"));
}

#[test]
fn zero_size_elements_give_way_to_visible_ones() {
    let t = app(vec![
        n("Window").kids(vec![n("Button").title("Send"), n("Button").title("Send")])
    ]);
    // Without frames: two equal candidates.
    assert!(matches!(
        locate(&t, "circle send"),
        LocateOutcome::Ambiguous { .. }
    ));
    let frames = FakeFrames::new();
    frames.set_path(&[0, 0], frame(0.0, 0.0, 0.0, 0.0));
    frames.set_path(&[0, 1], frame(500.0, 400.0, 60.0, 24.0));
    let out = find_with_frames(&t, &req("circle send"), now(), &frames);
    assert_eq!(out, found(&[0, 1], "Send"));
    // All zero-size: nothing to draw around.
    frames.set_path(&[0, 1], frame(500.0, 400.0, 0.0, 24.0));
    let out = find_with_frames(&t, &req("circle send"), now(), &frames);
    assert_eq!(out, LocateOutcome::NotFound);
}

#[test]
fn the_focused_window_is_searched() {
    let t = app(vec![
        n("Window")
            .title("Back")
            .kids(vec![n("Button").title("Save")]),
        n("Window")
            .title("Front")
            .kids(vec![n("Button").title("Save").focused()]),
        menu_bar(),
    ]);
    assert_eq!(
        locate(&t, "show me where the save button is"),
        found(&[1, 0], "Save")
    );
}

#[test]
fn nested_role_words_and_places() {
    let t = app(vec![n("Window").kids(vec![
        n("Group")
            .desc("Sidebar")
            .kids(vec![n("TextField").sub("SearchField").desc("Filter")]),
        n("TextField").sub("SearchField").desc("Search"),
        n("Button").title("New Tab"),
        n("TabGroup").kids(vec![
            n("RadioButton").title("General"),
            n("RadioButton").title("Advanced"),
        ]),
    ])]);
    assert_eq!(
        locate(&t, "draw around the search field in the sidebar"),
        found(&[0, 0, 0], "Filter")
    );
    assert_eq!(
        locate(&t, "point at the new tab button"),
        found(&[0, 2], "New Tab")
    );
    assert_eq!(
        locate(&t, "highlight the advanced tab"),
        found(&[0, 3, 1], "Advanced")
    );
    assert_eq!(
        locate(&t, "surligne l'onglet général"),
        found(&[0, 3, 0], "General")
    );
    assert_eq!(
        locate(&t, "point at the second tab"),
        found(&[0, 3, 1], "Advanced")
    );
}

#[test]
fn french_commands_find_french_labels() {
    let t = app(vec![n("Window").kids(vec![
        n("Button").title("Envoyer"),
        n("TextField").sub("SearchField").desc("Rechercher"),
        n("CheckBox").title("Se souvenir de moi"),
    ])]);
    assert_eq!(
        locate(&t, "entoure le bouton envoyer"),
        found(&[0, 0], "Envoyer")
    );
    assert_eq!(
        locate(&t, "montre-moi où est le champ de recherche"),
        found(&[0, 1], "Rechercher")
    );
    assert_eq!(
        locate(&t, "pointe sur la case à cocher"),
        found(&[0, 2], "Se souvenir de moi")
    );
}

#[test]
fn nothing_matching_is_not_found() {
    let t = mail();
    assert_eq!(
        locate(&t, "circle the frobnicate button"),
        LocateOutcome::NotFound
    );
    assert_eq!(locate(&t, "point at the slider"), LocateOutcome::NotFound);
}

// ---------------------------------------------------------------------------
// Event times
// ---------------------------------------------------------------------------

fn at(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> CivilTime {
    CivilTime::new(y, mo, d, h, mi).unwrap()
}

#[test]
fn event_times_are_read_in_english_and_french() {
    let table: &[(&str, CivilTime, Option<CivilTime>)] = &[
        (
            "Team sync, 16 December 2026, 14:00 to 15:00",
            at(2026, 12, 16, 14, 0),
            Some(at(2026, 12, 16, 15, 0)),
        ),
        (
            "December 16, 2026 at 2:00 PM",
            at(2026, 12, 16, 14, 0),
            None,
        ),
        (
            "Planning, Starts December 17, 2026 at 9:00 AM, Ends December 17, 2026 at 10:30 AM",
            at(2026, 12, 17, 9, 0),
            Some(at(2026, 12, 17, 10, 30)),
        ),
        ("Wednesday, Dec 16 at 3pm", at(2026, 12, 16, 15, 0), None),
        (
            "12/16/2026 2:00 p.m. - 3:00 p.m.",
            at(2026, 12, 16, 14, 0),
            Some(at(2026, 12, 16, 15, 0)),
        ),
        ("2026-12-16T09:30", at(2026, 12, 16, 9, 30), None),
        ("Lunch today at noon", at(2026, 12, 16, 12, 0), None),
        (
            "Late call, 16 December 2026, 23:00 to 00:30",
            at(2026, 12, 16, 23, 0),
            Some(at(2026, 12, 17, 0, 30)),
        ),
        (
            "December 31, 2026 at 12:00 AM",
            at(2026, 12, 31, 0, 0),
            None,
        ),
        (
            "Réunion d'équipe, mercredi 16 décembre 2026, de 14:00 à 15:00",
            at(2026, 12, 16, 14, 0),
            Some(at(2026, 12, 16, 15, 0)),
        ),
        (
            "Point projet, mer. 16 déc. 2026 11h30–12h00",
            at(2026, 12, 16, 11, 30),
            Some(at(2026, 12, 16, 12, 0)),
        ),
        ("mar. 15 déc. 2026 14 h 30", at(2026, 12, 15, 14, 30), None),
        ("16/12/2026 14h", at(2026, 12, 16, 14, 0), None),
        ("16.12.2026 08:15", at(2026, 12, 16, 8, 15), None),
        ("Dentiste, demain à 9h", at(2026, 12, 17, 9, 0), None),
        ("Vœux, 1er janvier 2027 à midi", at(2027, 1, 1, 12, 0), None),
        (
            "Bilan, aujourd'hui de 16h à 17h",
            at(2026, 12, 16, 16, 0),
            Some(at(2026, 12, 16, 17, 0)),
        ),
    ];
    for (text, start, end) in table {
        let t = parse_event_time(text, now()).unwrap_or_else(|| panic!("unread: {text}"));
        assert_eq!(t.start, *start, "{text}");
        assert_eq!(t.end, *end, "{text}");
    }
}

#[test]
fn texts_without_a_date_and_a_time_are_no_events() {
    for text in [
        "Holiday, all day",
        "Team sync",
        "16 December 2026",
        "14:00",
        "Room 14",
        "Version 2.0",
        "31 February 2026 at 10:00",
        "December 16, 2026 at 25:00",
        "",
    ] {
        assert_eq!(parse_event_time(text, now()), None, "{text:?}");
    }
}

// ---------------------------------------------------------------------------
// The next event
// ---------------------------------------------------------------------------

/// A week view. Paths [0, 1, k] in the order given.
fn calendar(events: &[&str]) -> AxTree {
    app(vec![
        n("Window").title("Calendar").kids(vec![
            n("Toolbar").kids(vec![n("Button").title("Today")]),
            n("Group")
                .desc("Week")
                .kids(events.iter().map(|e| n("StaticText").desc(e)).collect()),
        ]),
        n("MenuBar").kids(vec![n("MenuBarItem").kids(vec![n("Menu").kids(vec![
            // A menu item that reads as an event is never one.
            n("MenuItem").title("Example, 16 December 2026, 10:45 to 11:00"),
        ])])]),
    ])
}

const STANDUP: &str = "Standup, 16 December 2026, 09:00 to 09:15";
const REVIEW: &str = "Design review, 16 December 2026, 10:00 to 11:00";
const SYNC: &str = "Team sync, 16 December 2026, 14:00 to 15:00";
const LATER: &str = "Wrap-up, 16 December 2026, 17:00 to 17:30";
const TOMORROW: &str = "Planning, December 17, 2026 at 9:00 AM";
const YESTERDAY: &str = "Retro, 15 December 2026, 16:00 to 17:00";

#[test]
fn the_next_event_today_comes_first() {
    let t = calendar(&[YESTERDAY, LATER, TOMORROW, STANDUP, SYNC, REVIEW]);
    assert_eq!(next_event(&t, now()), Some(vec![0, 1, 4]));
    assert_eq!(
        find(
            &t,
            &req("draw around my next meeting in my calendar"),
            now()
        ),
        found(&[0, 1, 4], "Team sync")
    );
}

#[test]
fn an_event_starting_now_is_next() {
    let t = calendar(&[SYNC, REVIEW]);
    assert_eq!(next_event(&t, at(2026, 12, 16, 10, 0)), Some(vec![0, 1, 1]));
}

#[test]
fn the_current_event_counts_only_when_nothing_is_later_today() {
    let t = calendar(&[YESTERDAY, TOMORROW, STANDUP, REVIEW]);
    assert_eq!(next_event(&t, now()), Some(vec![0, 1, 3]));
    let t = calendar(&[YESTERDAY, TOMORROW, STANDUP]);
    assert_eq!(next_event(&t, now()), Some(vec![0, 1, 1]));
    let t = calendar(&[YESTERDAY, STANDUP]);
    assert_eq!(next_event(&t, now()), None);
    assert_eq!(
        find(&t, &req("circle my next meeting"), now()),
        LocateOutcome::NotFound
    );
}

#[test]
fn french_events_and_commands() {
    let t = calendar(&[
        "Réunion d'équipe, mercredi 16 décembre 2026, de 14:00 à 15:00",
        "Point projet, mer. 16 déc. 2026 11h30–12h00",
        "Café, mer. 16 déc. 2026 08h00–08h30",
        "Bilan, jeudi 17 décembre 2026, de 09:00 à 10:00",
    ]);
    assert_eq!(next_event(&t, now()), Some(vec![0, 1, 1]));
    assert_eq!(
        find(
            &t,
            &req("entoure ma prochaine réunion dans calendrier"),
            now()
        ),
        found(&[0, 1, 1], "Point projet")
    );
    assert_eq!(
        find(&t, &req("montre-moi mon prochain rendez-vous"), now()),
        found(&[0, 1, 1], "Point projet")
    );
}

#[test]
fn unparsable_events_are_skipped_and_none_is_not_found() {
    let t = calendar(&["Holiday, all day", "Team sync", "Room 14", SYNC]);
    assert_eq!(next_event(&t, now()), Some(vec![0, 1, 3]));
    let t = calendar(&["Holiday, all day", "Team sync", "Room 14"]);
    assert_eq!(next_event(&t, now()), None);
    assert_eq!(
        find(&t, &req("draw around my next meeting"), now()),
        LocateOutcome::NotFound
    );
}

#[test]
fn an_event_title_is_its_label_when_the_date_is_elsewhere() {
    let t = app(vec![n("Window").kids(vec![n("Button")
        .title("Budget review")
        .desc("December 16, 2026 at 4:00 PM to 5:00 PM")])]);
    assert_eq!(
        find(&t, &req("point at my next event"), now()),
        found(&[0, 0], "Budget review")
    );
}

#[test]
fn a_sidebar_known_only_by_its_identifier_is_found() {
    let t = app(vec![n("Window").kids(vec![
        n("ScrollArea")
            .id("main-sidebar")
            .kids(vec![n("List").kids(vec![row(&["Folders"])])]),
        n("ScrollArea")
            .id("content")
            .kids(vec![n("TextArea").title("Body")]),
    ])]);
    assert_eq!(
        locate(&t, "highlight the sidebar"),
        found(&[0, 0], "sidebar")
    );
    assert_eq!(locate(&t, "point at sign in"), LocateOutcome::NotFound);
    let t = app(vec![n("Window").kids(vec![n("Button").title("Sign-In")])]);
    assert_eq!(locate(&t, "point at sign in"), found(&[0, 0], "Sign-In"));
}

// ---------------------------------------------------------------------------
// Ties: what is in front wins (Freefall's tie rules)
// ---------------------------------------------------------------------------

#[test]
fn a_match_in_an_open_sheet_wins_over_one_behind_it() {
    let t = app(vec![n("Window").title("Draft").kids(vec![
        n("Button").title("Save"),
        n("Sheet").kids(vec![n("Button").title("Save"), n("Button").title("Cancel")]),
    ])]);
    assert_eq!(
        locate(&t, "draw around the save button"),
        found(&[0, 1, 0], "Save")
    );
    // Without the sheet, two of them stay a question.
    let t = app(vec![n("Window").kids(vec![
        n("Button").title("Save"),
        n("Group").kids(vec![n("Button").title("Save")]),
    ])]);
    assert!(matches!(
        locate(&t, "draw around the save button"),
        LocateOutcome::Ambiguous { .. }
    ));
}

#[test]
fn a_dialog_or_popover_wins_too_and_menus_stay_out() {
    let t = app(vec![
        n("Window").kids(vec![
            n("Button").title("Done"),
            n("Popover").kids(vec![n("Button").title("Done")]),
        ]),
        n("MenuBar").kids(vec![n("MenuBarItem")
            .title("Edit")
            .kids(vec![n("Menu").kids(vec![n("MenuItem").title("Done")])])]),
    ]);
    assert_eq!(locate(&t, "circle done"), found(&[0, 1, 0], "Done"));
    let t = app(vec![n("Window").kids(vec![
        n("Button").title("Allow"),
        n("Group")
            .sub("AXDialog")
            .kids(vec![n("Button").title("Allow")]),
    ])]);
    assert_eq!(locate(&t, "point at allow"), found(&[0, 1, 0], "Allow"));
    // Only a menu has it: nothing.
    let t = app(vec![
        n("Window").kids(vec![n("Button").title("Open")]),
        menu_bar(),
    ]);
    assert_eq!(locate(&t, "point at export"), LocateOutcome::NotFound);
}

#[test]
fn a_control_wins_a_tie_with_text_that_says_the_same() {
    let t = app(vec![n("Window").kids(vec![
        n("Group").kids(vec![text("Search")]),
        n("Button").title("Search"),
    ])]);
    assert_eq!(locate(&t, "draw around search"), found(&[0, 1], "Search"));
    // A text asked for by its role is still found.
    assert_eq!(
        locate(&t, "draw around the search label"),
        found(&[0, 0, 0], "Search")
    );
}

#[test]
fn the_tie_rules_never_beat_a_better_match() {
    // The label is exactly the words behind the sheet; in the sheet only a
    // part of it: the exact one wins.
    let t = app(vec![n("Window").kids(vec![
        n("Button").title("Save draft"),
        n("Sheet").kids(vec![n("Button").title("Save draft as template")]),
    ])]);
    assert_eq!(
        locate(&t, "circle save draft"),
        found(&[0, 0], "Save draft")
    );
}

// ---------------------------------------------------------------------------
// The app named, the answer to "Which one?", what is on screen
// ---------------------------------------------------------------------------

#[test]
fn an_app_is_named_by_its_name_or_bundle_id() {
    assert!(names_app("calendar", "Calendar"));
    assert!(names_app("calendar", "com.example.calendar"));
    assert!(names_app("calendrier", "Calendrier"));
    assert!(names_app("system settings", "System Settings"));
    assert!(names_app("notes", "Notes app"));
    assert!(!names_app("calendar", "Calendar Helper"));
    assert!(!names_app("", "Calendar"));
    assert!(!names_app("notes", "com.example.calendar"));
    // From a parsed request.
    let r = req("draw around my next meeting in my calendar");
    assert!(names_app(r.app.as_deref().unwrap(), "Calendar"));
}

#[test]
fn an_answer_picks_by_ordinal_number_or_words() {
    let c: Vec<String> = ["Send", "Send (Drafts)", "Cancel"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    assert_eq!(pick_answer("the second one", &c), Some(1));
    assert_eq!(pick_answer("2", &c), Some(1));
    assert_eq!(pick_answer("last", &c), Some(2));
    assert_eq!(pick_answer("le premier", &c), Some(0));
    assert_eq!(pick_answer("the one in drafts", &c), Some(1));
    assert_eq!(pick_answer("cancel", &c), Some(2));
    // "send" is in two labels; one of them is exactly it.
    assert_eq!(pick_answer("send", &c), Some(0));
    assert_eq!(pick_answer("the fourth", &c), None);
    assert_eq!(pick_answer("open notes", &c), None);
    assert_eq!(pick_answer("", &c), None);
}

#[test]
fn a_label_answer_keeps_the_role_words_and_the_app() {
    let r = req("draw around the send button in mail").for_label("Send (Drafts)");
    assert_eq!(r.words, vec!["send", "drafts", "button"]);
    assert_eq!(r.app.as_deref(), Some("mail"));
    assert_eq!(r.ordinal, None);
    // It finds the one in Drafts and not the other.
    let t = app(vec![n("Window").kids(vec![
        n("Group")
            .desc("Inbox")
            .kids(vec![n("Button").title("Send")]),
        n("Group")
            .desc("Drafts")
            .kids(vec![n("Button").title("Send")]),
    ])]);
    let asked = req("draw around the send button");
    assert_eq!(
        find(&t, &asked, now()),
        LocateOutcome::Ambiguous {
            candidates: vec!["Send (Inbox)".into(), "Send (Drafts)".into()]
        }
    );
    assert_eq!(
        find(&t, &asked.for_label("Send (Drafts)"), now()),
        found(&[0, 1, 0], "Send")
    );
}

#[test]
fn what_is_seen_is_cut_by_scroll_areas_window_and_display() {
    let el = frame(100.0, 380.0, 200.0, 40.0);
    // Half below the scroll area: the top half is drawn round.
    let scroll = frame(0.0, 0.0, 800.0, 400.0);
    assert_eq!(
        visible_part(el, &[scroll], &[]),
        Some(frame(100.0, 380.0, 200.0, 20.0))
    );
    // Scrolled out of view.
    let below = frame(100.0, 420.0, 200.0, 40.0);
    assert_eq!(visible_part(below, &[scroll], &[]), None);
    // A sliver is not worth a loop.
    let sliver = frame(100.0, 398.0, 200.0, 40.0);
    assert_eq!(visible_part(sliver, &[scroll], &[]), None);
    // Off every display.
    let display = frame(0.0, 0.0, 1440.0, 900.0);
    assert_eq!(
        visible_part(frame(2000.0, 10.0, 50.0, 20.0), &[], &[display]),
        None
    );
    // A second display to the left (negative x).
    let left = frame(-1920.0, 0.0, 1920.0, 1080.0);
    let there = frame(-500.0, 10.0, 50.0, 20.0);
    assert_eq!(visible_part(there, &[], &[display, left]), Some(there));
    // Displays unknown: not checked.
    assert_eq!(visible_part(there, &[], &[]), Some(there));
}

#[test]
fn the_clips_are_the_scroll_areas_and_window_above_it() {
    let t = app(vec![n("Window")
        .kids(vec![n("SplitGroup").kids(vec![
            n("ScrollArea").kids(vec![n("Table").kids(vec![row(&["One"])])])
        ])])]);
    assert_eq!(
        clip_paths(&t, &[0, 0, 0, 0, 0]),
        vec![vec![0, 0, 0], vec![0]]
    );
    assert!(clip_paths(&t, &[]).is_empty());
}
