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
