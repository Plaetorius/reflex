//! Prompt size of trees shaped like real apps, measured offline.
//!
//! The corpus is synthetic: trees built here in the shapes real macOS apps
//! expose (a menu bar, sidebars, long lists and tables, an Electron-style
//! nest of unlabeled groups, a settings pane), plus the fixture app. No
//! real app is read. Run with `--nocapture` to see the sizes.
use fixture_app::FixtureWorld;
use reflex_plan::prompt::{self, compact_tree_text, TurnLimits};
use reflex_plan::tree_budget::{budget_tree_text, request_words, TREE_BUDGET_BYTES};
use reflex_plan::PlannerConfig;
use reflex_types::{AppId, AxNode, AxSource, AxTree, PlanBackend, PlanRequest};

fn node(role: &str, title: Option<&str>) -> AxNode {
    let mut n = AxNode::new(role);
    n.title = title.map(str::to_owned);
    n
}

fn with(mut n: AxNode, children: Vec<AxNode>) -> AxNode {
    n.children = children;
    n
}

fn text(t: &str) -> AxNode {
    let mut n = AxNode::new("StaticText");
    n.value = Some(t.to_owned());
    n
}

fn tree(app: &str, title: &str, window: Vec<AxNode>) -> AxTree {
    let menus = [
        "File", "Edit", "View", "Format", "Window", "Help", "Go", "Tools",
    ]
    .iter()
    .map(|m| {
        with(
            node("MenuBarItem", Some(m)),
            vec![with(
                node("Menu", None),
                (0..25)
                    .map(|i| node("MenuItem", Some(&format!("{m} command {i}"))))
                    .collect(),
            )],
        )
    })
    .collect();
    let root = with(
        node("Application", Some(app)),
        vec![
            with(node("MenuBar", None), menus),
            with(node("Window", Some(title)), window),
        ],
    );
    AxTree {
        app: AppId::from(app),
        captured_unix_ms: 1,
        partial: false,
        pid: None,
        frontmost: true,
        window_title: Some(title.to_owned()),
        cuts: Vec::new(),
        root,
    }
}

fn focused(mut n: AxNode) -> AxNode {
    n.focused = true;
    n
}

/// Notes: folders, 400 notes, an editor with focus.
fn notes() -> (AxTree, &'static str, &'static str) {
    let folders = (0..15).map(|i| with(node("Row", None), vec![text(&format!("Folder {i}"))]));
    let rows = (0..400).map(|i| {
        let name = if i == 350 {
            "Groceries".to_owned()
        } else {
            format!("Note {i}")
        };
        with(
            node("Row", None),
            vec![with(
                node("Cell", None),
                vec![text(&name), text("Yesterday")],
            )],
        )
    });
    let mut editor = focused(node("TextArea", None));
    editor.identifier = Some("editor".into());
    editor.value = Some("Lorem ipsum ".repeat(150));
    let t = tree(
        "notes",
        "Notes",
        vec![
            with(node("Outline", Some("Folders")), folders.collect()),
            with(node("Table", Some("Notes")), rows.collect()),
            with(node("ScrollArea", None), vec![editor]),
        ],
    );
    (t, "open the note Groceries", "Groceries")
}

/// Mail: mailboxes, a table of 800 messages, a preview of 200 texts.
fn mail() -> (AxTree, &'static str, &'static str) {
    let boxes = (0..30).map(|i| with(node("Row", None), vec![text(&format!("Mailbox {i}"))]));
    let rows = (0..800).map(|i| {
        let subject = if i == 700 {
            "Invoice 4411 from ACME".to_owned()
        } else {
            format!("Weekly update {i}")
        };
        with(
            node("Row", None),
            vec![
                with(
                    node("Cell", None),
                    vec![text(&format!("sender{i}@example.com"))],
                ),
                with(node("Cell", None), vec![text(&subject)]),
                with(node("Cell", None), vec![text("12 Dec 2026")]),
            ],
        )
    });
    let preview = (0..200).map(|i| text(&format!("Paragraph {i} of the message body.")));
    let mut search = focused(node("TextField", None));
    search.identifier = Some("search".into());
    let t = tree(
        "mail",
        "Inbox",
        vec![
            with(
                node("Toolbar", None),
                vec![search, node("Button", Some("Reply"))],
            ),
            with(node("Outline", Some("Mailboxes")), boxes.collect()),
            with(node("Table", Some("Messages")), rows.collect()),
            with(node("WebArea", None), preview.collect()),
        ],
    );
    (
        t,
        "reply to the invoice from ACME",
        "Invoice 4411 from ACME",
    )
}

/// Finder: sidebar and a 600-item list view, four columns.
fn finder() -> (AxTree, &'static str, &'static str) {
    let side = (0..25).map(|i| with(node("Row", None), vec![text(&format!("Place {i}"))]));
    let items = (0..600).map(|i| {
        let name = if i == 590 {
            "report-2026.pdf".to_owned()
        } else {
            format!("file-{i}.txt")
        };
        let mut row = with(
            node("Row", None),
            vec![
                with(node("Cell", None), vec![text(&name)]),
                with(node("Cell", None), vec![text("Today")]),
                with(node("Cell", None), vec![text("4 KB")]),
                with(node("Cell", None), vec![text("Document")]),
            ],
        );
        row.selected = i == 3;
        row
    });
    let t = tree(
        "finder",
        "Documents",
        vec![
            with(node("Outline", Some("Sidebar")), side.collect()),
            with(node("Outline", Some("Files")), items.collect()),
        ],
    );
    (t, "open report-2026.pdf", "report-2026.pdf")
}

/// An Electron chat: 300 messages, each four groups deep, with reaction
/// buttons; the composer has focus.
fn chat() -> (AxTree, &'static str, &'static str) {
    let messages = (0..300).map(|i| {
        let body = if i == 120 {
            "the deploy is blocked on review".to_owned()
        } else {
            format!("message number {i} in the channel")
        };
        let inner = with(
            node("Group", None),
            vec![
                text(&format!("user{}", i % 17)),
                text("10:42"),
                text(&body),
                node("Button", Some("Add reaction")),
                node("Button", Some("Reply in thread")),
            ],
        );
        with(
            node("Group", None),
            vec![with(
                node("Group", None),
                vec![with(node("Group", None), vec![inner])],
            )],
        )
    });
    let mut composer = focused(node("TextArea", Some("Message #general")));
    composer.identifier = Some("composer".into());
    let t = tree(
        "chat",
        "general",
        vec![with(
            node("Group", None),
            vec![
                with(node("List", Some("Messages")), messages.collect()),
                composer,
            ],
        )],
    );
    (
        t,
        "reply to the message about the deploy",
        "the deploy is blocked",
    )
}

/// System Settings: 40 panes in the sidebar, 150 controls in groups.
fn settings() -> (AxTree, &'static str, &'static str) {
    let side = (0..40).map(|i| {
        let mut r = with(node("Row", None), vec![text(&format!("Pane {i}"))]);
        r.selected = i == 2;
        r
    });
    let groups = (0..15).map(|g| {
        with(
            node("Group", Some(&format!("Section {g}"))),
            (0..10)
                .map(|c| {
                    let title = if g == 12 && c == 7 {
                        "Bluetooth".to_owned()
                    } else {
                        format!("Option {g}.{c}")
                    };
                    node(
                        if c % 2 == 0 {
                            "CheckBox"
                        } else {
                            "PopUpButton"
                        },
                        Some(&title),
                    )
                })
                .collect(),
        )
    });
    let t = tree(
        "settings",
        "System Settings",
        vec![
            with(node("Outline", Some("Panes")), side.collect()),
            with(node("ScrollArea", None), groups.collect()),
        ],
    );
    (t, "turn on bluetooth", "Bluetooth")
}

fn fixture() -> (AxTree, &'static str, &'static str) {
    let w = FixtureWorld::new();
    (
        w.snapshot(&fixture_app::app_id()).unwrap(),
        "search for Maria",
        "search",
    )
}

fn corpus() -> Vec<(&'static str, AxTree, &'static str, &'static str)> {
    let mut out = Vec::new();
    for (name, f) in [
        ("notes", notes as fn() -> _),
        ("mail", mail),
        ("finder", finder),
        ("chat", chat),
        ("settings", settings),
        ("fixture", fixture),
    ] {
        let (t, req, must) = f();
        out.push((name, t, req, must));
    }
    out
}

#[test]
fn every_tree_fits_the_budget_and_keeps_focus_and_the_requested_element() {
    let old = TurnLimits {
        tree_budget_bytes: None,
        ..TurnLimits::step_loop()
    };
    println!("tree budget: {TREE_BUDGET_BYTES} bytes");
    println!("app      elements  full compact  250-node cap (old)  budgeted  left out  old keeps target/focus");
    for (name, t, req, must) in corpus() {
        let full = compact_tree_text(&t, usize::MAX);
        let capped = old.render(&t, &[]);
        let words = request_words(req);
        let b = budget_tree_text(&t, &words, TREE_BUDGET_BYTES);
        println!(
            "{name:<8} {:>8}  {:>12}  {:>18}  {:>8}  {:>8}  {}/{}",
            t.root.size(),
            full.len(),
            capped.len(),
            b.text.len(),
            b.left_out,
            capped.contains(must),
            capped.contains(" focused") || !full.contains(" focused"),
        );
        assert!(
            b.text.len() <= TREE_BUDGET_BYTES,
            "{name}: {}",
            b.text.len()
        );
        assert!(b.text.contains(must), "{name}: {must} missing");
        let had_focus = full.contains(" focused");
        assert_eq!(b.text.contains(" focused"), had_focus, "{name}: focus");
        let had_selected = full.contains(" selected");
        assert_eq!(b.text.contains(" selected"), had_selected, "{name}");
        if full.len() <= TREE_BUDGET_BYTES {
            assert_eq!(b.text, full, "{name}: a tree that fits is sent whole");
        } else {
            assert!(b.left_out > 0);
            assert!(b.text.contains("more"), "{name}: says what was left out");
        }
    }
}

#[test]
fn the_step_loop_turn_uses_the_budget() {
    let (t, req, must) = mail();
    let request = PlanRequest {
        request: req.into(),
        now_unix_ms: 1,
        app: Some(AppId::from("mail")),
        backend: PlanBackend::Text,
        audio: None,
        app_map: None,
        show_only: false,
    };
    let limits = PlannerConfig::step_loop().limits;
    assert_eq!(limits.tree_budget_bytes, Some(TREE_BUDGET_BYTES));
    let turn = prompt::user_turn(&request, Some(&t), limits);
    assert!(turn.contains(must));
    assert!(turn.len() < TREE_BUDGET_BYTES + 1024, "{}", turn.len());
    // The block was not cut blindly: the budget kept it under the limit.
    assert!(!turn.contains("[cut: content longer than the limit]"));
}

#[test]
fn secure_values_never_survive_pruning() {
    let (mut t, _, _) = notes();
    let mut pw = node("TextField", Some("Password"));
    pw.secure = true;
    pw.value = Some("hunter2".into());
    t.root.children[1].children.push(pw);
    let b = budget_tree_text(&t, &request_words("hunter2 password"), TREE_BUDGET_BYTES);
    assert!(!b.text.contains("hunter2"));
    assert!(b.text.contains("Password"));
}

/// The comparison run's "first link in the opening paragraph": a long
/// article whose paragraph links fell in an elided list, so the model saw
/// only the hatnote link above the paragraph and declined.
#[test]
fn the_first_elements_of_a_role_the_request_names_are_kept() {
    let mut article = vec![with(node("Link", Some("Hatnote target")), vec![])];
    // An infobox before the paragraph, as on an encyclopedia page.
    for i in 0..30 {
        article.push(text(&format!("Infobox line {i}")));
    }
    let mut para = vec![text("An opening sentence with")];
    for i in 0..4 {
        para.push(with(
            node("Link", None),
            vec![text(&format!("Topic {i} word"))],
        ));
        para.push(text("and more words in between"));
    }
    article.push(with(node("Group", Some("Opening paragraph")), para));
    for i in 0..400 {
        article.push(text(&format!(
            "Paragraph {i} of a long article, with enough words to take room in the prompt."
        )));
    }
    let web = with(node("WebArea", Some("Article")), article);
    let t = tree("safari", "Article", vec![web]);
    let words = request_words("click the first blue link in the opening paragraph");
    let b = budget_tree_text(&t, &words, TREE_BUDGET_BYTES);
    assert!(b.text.len() <= TREE_BUDGET_BYTES + 200, "{}", b.text.len());
    assert!(b.left_out > 0, "the budget had to cut");
    for i in 0..4 {
        assert!(b.text.contains(&format!("Topic {i} word")), "{}", b.text);
    }
    // Without the role word, the paragraph's links are not protected.
    let plain = budget_tree_text(
        &t,
        &request_words("summarize the article"),
        TREE_BUDGET_BYTES,
    );
    assert!(!plain.text.contains("Topic 3 word"));
}

fn at(mut n: AxNode, x: i32, y: i32, w: i32, h: i32) -> AxNode {
    n.frame = Some(reflex_types::NodeFrame { x, y, w, h });
    n
}

fn one_window(window: AxNode) -> AxTree {
    let mut t = tree("app", "Main", vec![]);
    t.root.children[1] = window;
    t
}

/// Lays out every node of `n` (inside `x, y, w, h`): children stacked top
/// to bottom, each a slice of its parent's height, or side by side every
/// other level when `across`. Stands in for an app that reports a frame on
/// every element.
fn lay_out(n: &mut AxNode, x: i32, y: i32, w: i32, h: i32, across: bool, depth: usize) {
    n.frame = Some(reflex_types::NodeFrame { x, y, w, h });
    let k = n.children.len().max(1) as i32;
    let side = across && depth % 2 == 1 && k <= 6;
    for (i, c) in n.children.iter_mut().enumerate() {
        let i = i as i32;
        if side {
            let step = (w / k).max(1);
            lay_out(c, x + step * i, y, step, h, across, depth + 1);
        } else {
            let step = (h / k).max(1);
            lay_out(c, x, y + step * i, w, step, across, depth + 1);
        }
    }
}

#[test]
fn a_tree_without_frames_renders_as_before() {
    for (name, t, _, _) in corpus() {
        let text = compact_tree_text(&t, usize::MAX);
        assert!(!text.contains(" @r") && !text.contains(" @off"), "{name}");
    }
}

#[test]
fn positions_are_grid_cells_over_the_window_in_reading_order() {
    // A toolbar whose buttons are listed right to left, and a field below.
    let toolbar = at(
        with(
            node("Toolbar", None),
            vec![
                at(node("Button", Some("Share")), 1100, 105, 30, 30),
                at(node("Button", Some("Back")), 110, 105, 30, 30),
                at(node("Button", Some("Middle")), 600, 108, 30, 24),
            ],
        ),
        100,
        100,
        1200,
        40,
    );
    let field = at(node("TextField", Some("Search")), 120, 800, 300, 30);
    let window = at(
        with(node("Window", Some("Main")), vec![field, toolbar]),
        100,
        100,
        1200,
        800,
    );
    let text = compact_tree_text(&one_window(window), usize::MAX);
    let lines: Vec<&str> = text.lines().collect();
    let pos = |s: &str| lines.iter().position(|l| l.contains(s)).unwrap();
    // Toolbar above the field; inside it, left to right.
    assert!(pos("Toolbar") < pos("Search"), "{text}");
    assert!(pos("Back") < pos("Middle") && pos("Middle") < pos("Share"));
    // The toolbar spans the top row: its centre is in column 4.
    assert!(lines[pos("Toolbar")].ends_with("@r1c4"), "{text}");
    assert!(lines[pos("Back")].ends_with("@r1c1"), "{text}");
    assert!(lines[pos("Middle")].ends_with("@r1c3"), "{text}");
    assert!(lines[pos("Share")].ends_with("@r1c6"), "{text}");
    assert!(lines[pos("Search")].ends_with("@r4c1"), "{text}");
    // The window line has no mark; the menu bar (no frames) has none.
    assert!(lines[pos("Window \"Main\"")].ends_with("\"Main\""));
}

#[test]
fn an_element_scrolled_out_of_view_is_off() {
    let rows = (0..3)
        .map(|i| {
            at(
                node("Row", Some(&format!("Row {i}"))),
                0,
                100 + 400 * i,
                400,
                40,
            )
        })
        .collect();
    let list = at(with(node("List", None), rows), 0, 100, 400, 1200);
    let scroll = at(with(node("ScrollArea", None), vec![list]), 0, 100, 400, 500);
    let window = at(
        with(node("Window", Some("Main")), vec![scroll]),
        0,
        0,
        400,
        1000,
    );
    let text = compact_tree_text(&one_window(window), usize::MAX);
    assert!(
        text.contains("List @r2c4\n"),
        "where its visible rows are: {text}"
    );
    assert!(text.contains("Row \"Row 0\" @r1c4"), "{text}");
    assert!(text.contains("Row \"Row 1\" @r3c4"), "{text}");
    assert!(text.contains("Row \"Row 2\" @off"), "{text}");
}

#[test]
fn look_alikes_keep_document_order_so_an_index_still_counts_right() {
    // Two unlabeled "OK" buttons listed right one first: reading order
    // would swap them, and index=0 means the right one.
    let window = at(
        with(
            node("Window", Some("Main")),
            vec![
                at(node("Button", Some("OK")), 900, 500, 60, 30),
                at(node("Button", Some("OK")), 100, 500, 60, 30),
            ],
        ),
        0,
        0,
        1200,
        800,
    );
    let text = compact_tree_text(&one_window(window), usize::MAX);
    let first = text.find("@r3c5").unwrap();
    let second = text.find("@r3c1").unwrap();
    assert!(first < second, "document order kept: {text}");
}

#[test]
fn windows_are_written_front_to_back_even_with_the_same_title() {
    let win = |kid: &str, x: i32| {
        at(
            with(
                node("Window", Some("Calendar")),
                vec![node("Button", Some(kid))],
            ),
            x,
            0,
            800,
            600,
        )
    };
    let mut t = tree("cal", "Calendar", vec![]);
    // Front window on the right of the screen, listed first by the app.
    t.root.children[1] = win("Front", 900);
    t.root.children.push(win("Back", 0));
    let text = compact_tree_text(&t, usize::MAX);
    assert!(
        text.find("Front").unwrap() < text.find("Back").unwrap(),
        "{text}"
    );
    assert!(prompt::TREE_LEGEND.contains("front to back"));
    assert!(prompt::TREE_LEGEND.contains("@rRcC"));
}

#[test]
fn positions_stay_within_the_budget_and_their_cost_is_measured() {
    println!(
        "app      plain  with positions  (+bytes, ~tokens at 3 B)   budgeted kept plain/positions"
    );
    for ((name, plain, req, must), across) in corpus()
        .into_iter()
        .flat_map(|c| [(c.clone(), false), (c, true)])
    {
        let mut framed = plain.clone();
        for w in framed
            .root
            .children
            .iter_mut()
            .filter(|c| c.role == "Window")
        {
            lay_out(w, 0, 25, 1440, 875, across, 0);
        }
        let name = format!("{name}{}", if across { "/grid" } else { "" });
        let a = compact_tree_text(&plain, usize::MAX);
        let b = compact_tree_text(&framed, usize::MAX);
        let words = request_words(req);
        let ba = budget_tree_text(&plain, &words, TREE_BUDGET_BYTES);
        let bb = budget_tree_text(&framed, &words, TREE_BUDGET_BYTES);
        let lines = |s: &str| s.lines().count();
        println!(
            "{name:<13} {:>6}  {:>14}  (+{}, ~{})   {}/{} lines, {}/{} bytes",
            a.len(),
            b.len(),
            b.len() - a.len(),
            (b.len() - a.len()) / 3,
            lines(&ba.text),
            lines(&bb.text),
            ba.text.len(),
            bb.text.len(),
        );
        println!(
            "  heads {:?}/{:?} left out {}/{}",
            ba.list_head, bb.list_head, ba.left_out, bb.left_out
        );
        assert!(
            bb.text.len() <= TREE_BUDGET_BYTES,
            "{name}: {}",
            bb.text.len()
        );
        assert!(bb.text.contains(must), "{name}");
        assert_eq!(
            bb.text.contains(" focused"),
            a.contains(" focused"),
            "{name}"
        );
    }
}
