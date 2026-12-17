//! End to end through the matcher over what the store generates at start:
//! the bundled maps, the "open X" and "quit X" routines of installed apps
//! with their name variants and extra phrasings, and learned phrases.
mod common;

use common::*;
use reflex_match::{
    Action, CandidateItem, Decision, Frames, MatchConfig, Matcher, Stage, StaticCandidates,
};
use reflex_store::{open_routine_for, InstalledApp, Learned, SqliteStore, Startup};
use reflex_types::{LearnedPhrase, PhraseOrigin, Routine, RoutineId, SlotValue, Store, Tier};
use std::sync::Arc;

fn installed() -> Vec<InstalledApp> {
    vec![
        app("Obsidian", "md.obsidian"),
        app("Calendar", "com.apple.iCal"),
        app("T3 Code (Beta)", "com.t3tools.t3code.beta"),
        app("Code", "com.microsoft.VSCode"),
        app("Notes", "com.apple.Notes"),
    ]
}

/// The store as the app loads it: bundled maps, no user files, the
/// installed apps above.
fn loaded() -> Arc<SqliteStore> {
    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    store
        .load_at_start(&Startup {
            user: None,
            installed_apps: installed(),
            verbose: false,
        })
        .expect("load");
    store
}

/// The matcher as the app builds it: every routine of the store, the
/// installed apps as candidates.
fn matcher_over(store: &Arc<SqliteStore>) -> Matcher {
    let routines = store.all_routines(None).expect("routines");
    matcher_with(store, routines)
}

fn matcher_with(store: &Arc<SqliteStore>, routines: Vec<reflex_types::Routine>) -> Matcher {
    let apps = StaticCandidates(
        installed()
            .iter()
            .map(|a| CandidateItem::app(&a.name, &a.bundle_id))
            .collect(),
    );
    let store: Arc<dyn Store> = store.clone();
    Matcher::build(
        routines,
        Some(store),
        Some(&apps),
        Frames::default(),
        MatchConfig::default(),
    )
    .expect("matcher")
}

/// Every decision for a whole spoken utterance.
fn say(m: &mut Matcher, text: &str) -> Vec<Decision> {
    feed(m, &utterance(text))
}

/// Every routine any decision names, preparation and feedback included.
fn named(ds: &[Decision]) -> Vec<String> {
    ds.iter()
        .filter_map(|d| d.routine.as_ref().map(|r| r.to_string()))
        .collect()
}

/// The sentences shown for `ds`.
fn sentences(ds: &[Decision]) -> Vec<String> {
    ds.iter()
        .filter_map(|d| match &d.action {
            Action::Intended { sentence } => Some(sentence.clone()),
            _ => None,
        })
        .collect()
}

/// The one routine fired for `text`, with its decision.
fn fires_one(m: &mut Matcher, text: &str) -> Decision {
    let ds = say(m, text);
    let fire: Vec<_> = ds.iter().filter(|d| d.fires()).cloned().collect();
    assert_eq!(fire.len(), 1, "{text}:\n{}", dump(&ds));
    fire.into_iter().next().unwrap()
}

/// Puts the app of `routine` in front: a routine of an app is a candidate
/// only with its app in front or named by the request (plan v2, section
/// 7.4).
fn front_of(m: &mut Matcher, routine: &str) {
    let app = m
        .tier1()
        .routine(&RoutineId::from(routine))
        .and_then(|r| r.valid_for.as_ref())
        .map(|v| v.app.clone());
    m.set_frontmost_app(app);
}

fn learn(store: &SqliteStore, phrase: &str, routine: &str, template: bool) {
    let r = store
        .learn_phrase(&LearnedPhrase {
            phrase: phrase.to_owned(),
            routine: RoutineId::from(routine),
            origin: PhraseOrigin::User,
            template,
            successes: 1,
            failures: 0,
            last_used_unix_ms: T0,
        })
        .expect("learn");
    assert!(matches!(r, Learned::Added), "{phrase}: {r:?}");
}

fn dump(ds: &[Decision]) -> String {
    ds.iter()
        .map(|d| {
            format!(
                "{:?} {:?}",
                d.routine.as_ref().map(|r| r.to_string()),
                d.action
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn every_open_phrasing_opens_and_never_quits() {
    let store = loaded();
    let mut m = matcher_over(&store);
    for text in [
        "open obsidian",
        "focus obsidian",
        "go to obsidian",
        "switch to obsidian",
    ] {
        let ds = say(&mut m, text);
        assert_eq!(fired(&ds), ["open.md.obsidian"], "{text}:\n{}", dump(&ds));
        assert!(!named(&ds).iter().any(|r| r.starts_with("quit.")), "{text}");
        assert!(
            sentences(&ds).iter().all(|s| s == "Open Obsidian"),
            "{text}"
        );
    }
}

#[test]
fn every_quit_phrasing_quits_at_the_final_only_and_never_opens() {
    let store = loaded();
    let mut m = matcher_over(&store);
    let quit = RoutineId::from("quit.md.obsidian");
    assert!(m.tier1().irreversible(&quit), "a quit is irreversible");
    for text in ["close obsidian", "quit obsidian", "exit obsidian"] {
        let ds = say(&mut m, text);
        assert_eq!(fired(&ds), ["quit.md.obsidian"], "{text}:\n{}", dump(&ds));
        let f = ds.iter().find(|d| d.fires()).unwrap();
        assert_eq!(
            f.stage,
            Stage::Final,
            "{text}: irreversible waits for the final"
        );
        assert!(!named(&ds).iter().any(|r| r.starts_with("open.")), "{text}");
    }
}

#[test]
fn a_typo_never_crosses_between_open_and_quit() {
    let store = loaded();
    // Tier 1: neither typo reaches the other routine, or any.
    let mut m = matcher_over(&store);
    for (text, never) in [("clsoe obsidian", "open."), ("opne obsidian", "quit.")] {
        let ds = say(&mut m, text);
        assert!(fired(&ds).is_empty(), "{text}:\n{}", dump(&ds));
        assert!(!named(&ds).iter().any(|r| r.starts_with(never)), "{text}");
    }
    // Tier 2: a model that picks the opposite routine with high
    // probability is blocked by the routine's negatives and opposites,
    // which see the typo of the verb.
    for (text, wrong) in [
        ("clsoe obsidian", "open.md.obsidian"),
        ("opne obsidian", "quit.md.obsidian"),
        ("qiut obsidian", "open.md.obsidian"),
    ] {
        let mut m = matcher_over(&store)
            .with_decider(
                Arc::new(Scripted::new(wrong, 0.97)),
                Arc::new(reflex_decide::HashEmbedder::default()),
            )
            .expect("decider");
        let ds = m.on_typed(text, T0).unwrap();
        assert!(
            fired(&ds).is_empty(),
            "{text} must not run {wrong}:\n{}",
            dump(&ds)
        );
        assert!(
            ds.iter().any(|d| d.explanation.contains("blocked")),
            "{text}:\n{}",
            dump(&ds)
        );
    }
}

#[test]
fn a_name_variant_resolves_to_its_app_and_the_short_name_to_the_other() {
    let store = loaded();
    let mut m = matcher_over(&store);
    let d = fires_one(&mut m, "open t3 code");
    assert_eq!(d.routine.unwrap().as_str(), "open.com.t3tools.t3code.beta");
    let d = fires_one(&mut m, "open code");
    assert_eq!(d.routine.unwrap().as_str(), "open.com.microsoft.vscode");
    let ds = say(&mut m, "open t3 code");
    assert!(sentences(&ds).iter().all(|s| s == "Open T3 Code (Beta)"));
}

#[test]
fn learned_phrases_match_exactly_with_a_typo_and_as_templates() {
    let store = loaded();
    learn(&store, "pull up my week", "calendar.view_week", false);
    learn(&store, "jot {text}", "obsidian.new_note_with_text", true);
    let mut m = matcher_over(&store);
    front_of(&mut m, "calendar.view_week");
    for text in ["pull up my week", "pull up my wek", "pull up my weeek"] {
        let d = fires_one(&mut m, text);
        assert_eq!(d.routine.unwrap().as_str(), "calendar.view_week", "{text}");
    }
    let ds = say(&mut m, "pull up my week");
    // The sentence names what runs, from the routine's own first trigger.
    let shown = sentences(&ds);
    assert!(!shown.is_empty(), "{}", dump(&ds));
    assert!(
        shown.iter().all(|s| s == "Show the week view in Calendar"),
        "{shown:?}"
    );
    // The verb position is never a typo, and two letters off is not one.
    // (A word some trigger uses is never taken for a typo either: unit
    // test `one_letter_typos_of_content_words_only`.)
    for text in ["pul up my week", "pull up my wk", "pull up my month"] {
        assert!(fired(&say(&mut m, text)).is_empty(), "{text}");
    }
    front_of(&mut m, "obsidian.new_note_with_text");
    let d = fires_one(&mut m, "jot buy milk");
    assert_eq!(d.routine.unwrap().as_str(), "obsidian.new_note_with_text");
    assert_eq!(
        d.slots.get("text"),
        Some(&SlotValue::Text("buy milk".into()))
    );
}

#[test]
fn go_to_calendar_takes_the_generated_routine_and_open_the_hand_written_one() {
    let store = loaded();
    let mut m = matcher_over(&store);
    let d = fires_one(&mut m, "go to calendar");
    assert_eq!(d.routine.unwrap().as_str(), "open.com.apple.ical");
    let ds = say(&mut m, "go to calendar");
    assert!(
        sentences(&ds).iter().all(|s| s == "Open Calendar"),
        "{}",
        dump(&ds)
    );
    let d = fires_one(&mut m, "open calendar");
    assert_eq!(d.routine.unwrap().as_str(), "calendar.open");
}

#[test]
fn create_a_note_uses_the_new_frame_and_keeps_the_text() {
    let store = loaded();
    let mut m = matcher_over(&store);
    for text in [
        "create a note in obsidian saying hello",
        "create a new note in obsidian saying hello",
        "new note in obsidian saying hello",
    ] {
        let d = fires_one(&mut m, text);
        assert_eq!(
            d.routine.as_ref().unwrap().as_str(),
            "obsidian.new_note_with_text"
        );
        assert_eq!(
            d.slots.get("text"),
            Some(&SlotValue::Text("hello".into())),
            "{text}"
        );
    }
    let ds = say(&mut m, "create a note in obsidian saying hello");
    assert!(sentences(&ds)
        .iter()
        .all(|s| s == "New note in Obsidian saying hello"));
    // The frame's verb never stands for another frame's: "create" is not
    // "delete", and an irreversible verb is never swapped in.
    assert!(fired(&say(&mut m, "create the obsidian note")).is_empty());
}

#[test]
fn an_app_found_after_the_build_is_named_by_its_name_never_its_bundle_id() {
    let store = loaded();
    let found = app("Zorblax (Beta)", "com.zorblax.beta");
    let mut routines = store.all_routines(None).expect("routines");
    // The routine `SqliteStore::add_found_app` makes for it (that call
    // needs a real bundle on disk); the installed list predates it.
    let opens = open_routine_for(&found, &routines).expect("generated");
    routines.push(opens);
    let mut m = matcher_with(&store, routines);
    let ds = say(&mut m, "open zorblax");
    assert_eq!(fired(&ds), ["open.com.zorblax.beta"], "{}", dump(&ds));
    let shown = sentences(&ds);
    assert!(shown.iter().all(|s| s == "Open Zorblax Beta"), "{shown:?}");
    // With the real name given by the app after the rebuild.
    m.add_app_name(&found.name, &[&found.bundle_id]);
    let ds = say(&mut m, "open zorblax");
    assert!(sentences(&ds).iter().all(|s| s == "Open Zorblax (Beta)"));
    assert_eq!(
        m.app_display_name(&"com.zorblax.beta".into()),
        "Zorblax (Beta)"
    );
}

/// The routine tier 1 fires for `text`, with no model behind it.
fn tier1_fires(m: &mut Matcher, text: &str) -> Decision {
    let d = fires_one(m, text);
    assert_eq!(d.tier, Tier::Reflex, "{text}: {}", d.explanation);
    d
}

#[test]
fn calendar_views_match_loosely_at_tier_1() {
    let store = loaded();
    let mut m = matcher_over(&store);
    front_of(&mut m, "calendar.view_week");
    for view in ["day", "week", "month", "year"] {
        let id = format!("calendar.view_{view}");
        for text in [
            format!("show the {view} view"),
            format!("{view} view"),
            format!("show {view} view"),
            format!("switch to {view} view in calendar"),
            format!("go to the {view} view"),
            format!("open {view} view in apple calendar"),
            format!("can you show me the {view} view please"),
            format!("{view} view in calendar"),
            format!("calendar {view} view"),
        ] {
            // "show me": `me` is not optional, so that one is a miss.
            if text.contains(" me ") {
                assert!(fired(&say(&mut m, &text)).is_empty(), "{text}");
                continue;
            }
            let d = tier1_fires(&mut m, &text);
            assert_eq!(d.routine.unwrap().as_str(), id, "{text}");
        }
    }
}

#[test]
fn loose_matching_keeps_vetoes_other_apps_and_opposite_verbs_out() {
    let store = loaded();
    let mut m = matcher_over(&store);
    for text in [
        // Negatives of the view routines.
        "add an event this week",
        "delete my events this week",
        // Another app named.
        "show the week view in obsidian",
        "week view in notes",
        // A verb of another frame never stands for "show".
        "close the week view",
        "delete the week view",
        // Two letters off, or no content word.
        "show the",
        "view",
    ] {
        let ds = say(&mut m, text);
        assert!(
            !fired(&ds).iter().any(|r| r.starts_with("calendar.view_")),
            "{text}:\n{}",
            dump(&ds)
        );
    }
}

#[test]
fn today_is_matched_loosely() {
    let store = loaded();
    let mut m = matcher_over(&store);
    front_of(&mut m, "calendar.today");
    for text in ["today", "show today", "go to today", "today in calendar"] {
        let d = tier1_fires(&mut m, text);
        assert_eq!(d.routine.unwrap().as_str(), "calendar.today", "{text}");
    }
}

#[test]
fn note_routines_match_loosely_and_keep_their_text() {
    let store = loaded();
    let mut m = matcher_over(&store);
    for (text, id, said) in [
        (
            "new note saying hello",
            "obsidian.new_note_with_text",
            "hello",
        ),
        (
            "jot down buy the milk",
            "obsidian.new_note_with_text",
            "buy the milk",
        ),
        (
            "new note in obsidian saying hello",
            "obsidian.new_note_with_text",
            "hello",
        ),
        (
            "make a note that says hello",
            "notes.new_note_with_text",
            "hello",
        ),
        (
            "make a note in apple notes that says hello",
            "notes.new_note_with_text",
            "hello",
        ),
        (
            "create a note that says the plan",
            "notes.new_note_with_text",
            "the plan",
        ),
        (
            "new apple note saying hello",
            "notes.new_note_with_text",
            "hello",
        ),
    ] {
        front_of(&mut m, id);
        let d = tier1_fires(&mut m, text);
        assert_eq!(d.routine.as_ref().unwrap().as_str(), id, "{text}");
        assert_eq!(
            d.slots.get("text"),
            Some(&SlotValue::Text(said.into())),
            "{text}"
        );
    }
    // The other app's name keeps each routine to its own requests.
    front_of(&mut m, "obsidian.new_note_with_text");
    let ds = say(&mut m, "new note in notes saying hello");
    assert!(!fired(&ds).contains(&"obsidian.new_note_with_text".to_owned()));
}

#[test]
fn irreversible_routines_only_lose_articles() {
    let store = loaded();
    let mut m = matcher_over(&store);
    let d = fires_one(&mut m, "quit the obsidian");
    assert_eq!(d.routine.unwrap().as_str(), "quit.md.obsidian");
    // No verb dropped, no other verb of its frame group, no app qualifier.
    for text in ["obsidian", "please quit obsidian in obsidian"] {
        let ds = say(&mut m, text);
        assert!(!fired(&ds).iter().any(|r| r.starts_with("quit.")), "{text}");
    }
}

#[test]
fn a_loose_tie_goes_to_the_frontmost_app_or_to_nobody() {
    let store = loaded();
    let mut routines = store.all_routines(None).expect("routines");
    let other: Routine = serde_json::from_str(
        r#"{"id":"fantastical.view_week","triggers":["show the week view in fantastical"],
        "verb":"show","reversible":true,"status":"active","source":"app_map",
        "valid_for":{"app":"fantastical"},
        "routes":[{"via":"ui","steps":[{"press":"cmd+2"}]}]}"#,
    )
    .expect("routine");
    routines.push(other);
    let mut m = matcher_with(&store, routines);
    // Each app's own wording still goes to it.
    let d = tier1_fires(&mut m, "show the week view in fantastical");
    assert_eq!(d.routine.unwrap().as_str(), "fantastical.view_week");
    let d = tier1_fires(&mut m, "week view in calendar");
    assert_eq!(d.routine.unwrap().as_str(), "calendar.view_week");
    // Neither named: a tie, so no guess.
    assert!(fired(&say(&mut m, "show the week view")).is_empty());
    m.set_frontmost_app(Some("com.apple.iCal".into()));
    let d = tier1_fires(&mut m, "show the week view");
    assert_eq!(d.routine.unwrap().as_str(), "calendar.view_week");
    m.set_frontmost_app(Some("fantastical".into()));
    let d = tier1_fires(&mut m, "week view");
    assert_eq!(d.routine.unwrap().as_str(), "fantastical.view_week");
}

#[test]
fn every_request_reaches_its_own_routine_never_a_free_text_slot() {
    let store = loaded();
    let mut m = matcher_over(&store);
    for (text, id, slot) in [
        (
            "open the command palette in obsidian",
            "obsidian.command_palette",
            None,
        ),
        ("open the command palette", "obsidian.command_palette", None),
        ("command palette", "obsidian.command_palette", None),
        ("open today's daily note", "obsidian.daily_note", None),
        (
            "search obsidian for reflex",
            "obsidian.search_vault",
            Some(("query", "reflex")),
        ),
        (
            "search obsidian for reflex in obsidian",
            "obsidian.search_vault",
            Some(("query", "reflex")),
        ),
        (
            "open note project plan in obsidian",
            "obsidian.open_note",
            Some(("note", "note project plan")),
        ),
        ("today", "calendar.today", None),
        ("next week", "calendar.next_week", None),
        ("tomorrow", "calendar.tomorrow", None),
        (
            "go to date 12/25/2026",
            "calendar.go_to_date",
            Some(("date", "12/25/2026")),
        ),
        (
            "go to 12/25/2026 in calendar",
            "calendar.go_to_date",
            Some(("date", "12/25/2026")),
        ),
        (
            "search calendar for standup",
            "calendar.search",
            Some(("query", "standup")),
        ),
        (
            "toggle the left sidebar",
            "obsidian.toggle_left_sidebar",
            None,
        ),
        (
            "new note in obsidian saying hello",
            "obsidian.new_note_with_text",
            Some(("text", "hello")),
        ),
    ] {
        front_of(&mut m, id);
        let d = tier1_fires(&mut m, text);
        assert_eq!(
            d.routine.as_ref().unwrap().as_str(),
            id,
            "{text}: {}",
            d.explanation
        );
        if let Some((name, value)) = slot {
            assert_eq!(
                d.slots.get(name),
                Some(&SlotValue::Text(value.into())),
                "{text}"
            );
        } else {
            assert!(d.slots.is_empty(), "{text}: {:?}", d.slots);
        }
    }
}

#[test]
fn app_names_prefer_exact_then_a_prefix_then_a_long_typo() {
    let mut m = with_apps(&[
        ("Cap", "so.cap.desktop"),
        ("Calendar", "com.apple.iCal"),
        ("Calculator", "com.apple.calculator"),
        ("Obsidian", "md.obsidian"),
    ]);
    for (text, app, shown) in [
        // `cal` starts Calendar and Calculator, never a typo of Cap;
        // Calendar has a hand-written map.
        ("open cal", "calendar", "Open Calendar"),
        ("open cap", "so.cap.desktop", "Open Cap"),
        ("open calc", "com.apple.calculator", "Open Calculator"),
        ("open calen", "calendar", "Open Calendar"),
        ("open obsidain", "md.obsidian", "Open Obsidian"),
        ("open obs", "md.obsidian", "Open Obsidian"),
    ] {
        let ds = say(&mut m, text);
        let f: Vec<_> = ds.iter().filter(|d| d.fires()).collect();
        assert_eq!(f.len(), 1, "{text}:\n{}", dump(&ds));
        let id = f[0].routine.as_ref().unwrap();
        let r = m.tier1().routine(id).unwrap();
        assert_eq!(
            r.valid_for.as_ref().unwrap().app.as_str().to_lowercase(),
            app.to_lowercase(),
            "{text}: {id}"
        );
        assert!(
            sentences(&ds).iter().all(|s| s == shown),
            "{text}: {:?}",
            sentences(&ds)
        );
    }
    // Two letters is no prefix, and a short name takes no typo.
    for text in ["open ca", "open cav"] {
        assert!(fired(&say(&mut m, text)).is_empty(), "{text}");
    }
}

#[test]
fn a_prefix_tie_without_a_map_is_no_guess_unless_one_app_is_in_front() {
    let mut m = with_apps(&[
        ("Calculator", "com.apple.calculator"),
        ("Calcium", "com.example.calcium"),
    ]);
    let ds = say(&mut m, "open calc");
    assert!(fired(&ds).is_empty(), "{}", dump(&ds));
    m.set_frontmost_app(Some("com.example.calcium".into()));
    let ds = say(&mut m, "open calc");
    assert_eq!(fired(&ds), ["open.com.example.calcium"], "{}", dump(&ds));
}

#[test]
fn spoken_fillers_and_punctuation_never_block_a_match() {
    let mut m = with_apps(&[
        ("Brave Browser", "com.brave.Browser"),
        ("Calendar", "com.apple.iCal"),
        ("Obsidian", "md.obsidian"),
    ]);
    for (text, id) in [
        ("Okay, close calendar.", "quit.com.apple.ical"),
        ("Uh, close brave browser!", "quit.com.brave.browser"),
        ("Well, alright, open obsidian.", "open.md.obsidian"),
        ("Right, open obsidian?", "open.md.obsidian"),
        ("um I want to open obsidian please", "open.md.obsidian"),
        ("I'd like to open obsidian for me", "open.md.obsidian"),
        ("let's open obsidian", "open.md.obsidian"),
        ("can you open obsidian now", "open.md.obsidian"),
        ("er, open obsidian, thanks", "open.md.obsidian"),
        ("Open up obsidian.", "open.md.obsidian"),
    ] {
        assert_eq!(fired(&say(&mut m, text)), [id], "{text}");
    }
    // Either routine that opens Calendar, never anything else.
    let f = fired(&say(&mut m, "open up calendar"));
    assert!(
        f == ["calendar.open"] || f == ["open.com.apple.ical"],
        "open up calendar: {f:?}"
    );
    // "open up" is the open frame's verb for any trigger saying "open".
    let hit = m
        .tier1()
        .frames()
        .leading(&reflex_match::words("open up x"))
        .unwrap();
    assert_eq!((hit.frame.verb.as_str(), hit.words), ("open", 2));
}

#[test]
fn a_negated_or_corrected_command_matches_nothing_and_reaches_no_model() {
    let store = loaded();
    for text in [
        "Uh its not close brove browser.",
        "it's not close calendar",
        "not close calendar",
        "don't close calendar",
        "no not that",
        "no, not open obsidian",
        "Okay, test?",
    ] {
        let mut m = matcher_over(&store)
            .with_decider(
                Arc::new(Scripted::new("quit.com.apple.ical", 0.99)),
                Arc::new(reflex_decide::HashEmbedder::default()),
            )
            .expect("decider");
        let ds = say(&mut m, text);
        assert!(fired(&ds).is_empty(), "{text}:\n{}", dump(&ds));
        if text.starts_with("Okay") {
            continue;
        }
        assert!(
            ds.iter().all(|d| d.tier == Tier::Reflex && !d.fires()),
            "{text} went past tier 1:\n{}",
            dump(&ds)
        );
    }
}

#[test]
fn shut_down_is_never_close_or_quit() {
    let mut m = with_apps(&[
        ("Brave Browser", "com.brave.Browser"),
        ("Calendar", "com.apple.iCal"),
    ]);
    for text in [
        "shut down brave browser",
        "shut brave browser",
        "shut down calendar",
        "shut down",
    ] {
        let ds = say(&mut m, text);
        assert!(fired(&ds).is_empty(), "{text}:\n{}", dump(&ds));
        assert!(!named(&ds).iter().any(|r| r.starts_with("quit.")), "{text}");
    }
}

fn voice_apps() -> Vec<(&'static str, &'static str)> {
    vec![
        ("iTerm", "com.googlecode.iterm2"),
        ("T3 Code (Beta)", "com.t3tools.t3code.beta"),
        ("Slack", "com.tinyspeck.slackmacgap"),
        ("Brave Browser", "com.brave.Browser"),
        ("Canva", "com.canva.CanvaDesktop"),
        ("Calendar", "com.apple.iCal"),
        ("Notes", "com.apple.Notes"),
        ("Zoom", "us.zoom.xos"),
        ("Terminal", "com.apple.Terminal"),
        ("Finder", "com.apple.finder"),
        ("Music", "com.apple.Music"),
        ("Safari", "com.apple.Safari"),
    ]
}

/// The fired decision for `text`, which must be exactly one.
fn the_fire(m: &mut Matcher, text: &str) -> Decision {
    let ds = say(m, text);
    let f: Vec<Decision> = ds.iter().filter(|d| d.fires()).cloned().collect();
    assert_eq!(f.len(), 1, "{text}:\n{}", dump(&ds));
    f.into_iter().next().unwrap()
}

#[test]
fn misheard_app_names_are_recovered_by_sound_and_shown() {
    let mut m = with_apps(&voice_apps());
    // Spelled close enough: the typo rule, before any sound-alike.
    let d = the_fire(&mut m, "Open itim.");
    assert_eq!(d.routine.unwrap().as_str(), "open.com.googlecode.iterm2");
    let d = the_fire(&mut m, "Okay, close brake.");
    assert_eq!(d.routine.unwrap().as_str(), "quit.com.brave.browser");
    // By sound only, marked as a correction the app shows.
    let d = the_fire(&mut m, "Go back to T tree");
    assert_eq!(
        d.routine.as_ref().unwrap().as_str(),
        "open.com.t3tools.t3code.beta"
    );
    let c = d.correction.as_ref().expect("shown as a correction");
    assert_eq!(c.corrections[0].heard, "T tree");
    assert_eq!(c.corrections[0].canonical, "T3 Code (Beta)");
    assert_eq!(
        c.corrections[0].rule,
        reflex_types::CorrectionRule::Phonetic
    );
    assert!(!d.confirm_correction);
    let d = the_fire(&mut m, "Close lark.");
    assert_eq!(
        d.routine.as_ref().unwrap().as_str(),
        "quit.com.tinyspeck.slackmacgap"
    );
    assert_eq!(d.stage, Stage::Final, "a quit waits for the final");
    let c = d.correction.as_ref().expect("shown as a correction");
    assert_eq!(
        (c.corrections[0].heard.as_str(), c.text.as_str()),
        ("lark.", "Close Slack.")
    );
    assert!(
        d.confirm_correction,
        "a quit by sound is confirmed with the name"
    );
    // The verb is never guessed.
    assert!(fired(&say(&mut m, "Then brave.")).is_empty());
    // "cal" is the start of Calendar, never Canva.
    let d = the_fire(&mut m, "open cal");
    assert_eq!(d.routine.unwrap().as_str(), "calendar.open");
}

#[test]
fn a_sound_alike_never_opens_a_wrong_app() {
    // An app really named Item: "open item" is that app.
    let mut apps = voice_apps();
    apps.push(("Item", "com.example.item"));
    let mut m = with_apps(&apps);
    let d = the_fire(&mut m, "open item");
    assert_eq!(d.routine.unwrap().as_str(), "open.com.example.item");
    // Two apps that sound equally close: no match.
    let mut m = with_apps(&[
        ("Slack", "com.tinyspeck.slackmacgap"),
        ("Black", "com.example.black"),
    ]);
    let ds = say(&mut m, "close lark");
    assert!(fired(&ds).is_empty(), "{}", dump(&ds));
    // A word some trigger uses is never taken for an app by sound.
    let mut m = with_apps(&voice_apps());
    assert!(fired(&say(&mut m, "open the week")).is_empty());
}

#[test]
fn the_store_name_variant_counts_for_typos_and_sound() {
    // The real app is "iTerm2"; the store also names it "iterm". "item" is
    // a word of a Finder negative, never of a trigger.
    let mut apps = voice_apps();
    apps[0] = ("iTerm2", "com.googlecode.iterm2");
    let mut m = with_apps(&apps);
    for text in ["Open itim.", "open iterm", "switch to item"] {
        let d = the_fire(&mut m, text);
        assert_eq!(
            d.routine.unwrap().as_str(),
            "open.com.googlecode.iterm2",
            "{text}"
        );
    }
    let d = the_fire(&mut m, "close item");
    assert_eq!(d.routine.unwrap().as_str(), "quit.com.googlecode.iterm2");
    assert!(sentences(&say(&mut m, "Open itim."))
        .iter()
        .all(|s| s == "Open iTerm2"));
    // An app really named Item still wins.
    apps.push(("Item", "com.example.item"));
    let mut m = with_apps(&apps);
    let d = the_fire(&mut m, "open item");
    assert_eq!(d.routine.unwrap().as_str(), "open.com.example.item");
}

/// Partials, end of utterance and final, `t` apart from `T0`.
fn stream(partials: &[&str], last: &str) -> Vec<reflex_types::TranscriptEvent> {
    let mut ev: Vec<_> = partials
        .iter()
        .enumerate()
        .map(|(i, p)| partial(p, T0 + 40 * i as u64))
        .collect();
    let t = T0 + 40 * partials.len() as u64;
    ev.push(eou(t));
    ev.push(fin(last, t + 40));
    ev
}

/// Every routine fired or confirmed, at any stage.
fn run_or_confirmed(ds: &[Decision]) -> Vec<String> {
    ds.iter()
        .filter(|d| d.fires() || matches!(d.action, Action::Confirmed))
        .filter_map(|d| d.routine.as_ref().map(|r| r.to_string()))
        .collect()
}

#[test]
fn the_final_never_corrects_what_the_same_words_committed() {
    let mut m = with_apps(&[
        ("Music", "com.apple.Music"),
        ("Slack", "com.tinyspeck.slackmacgap"),
        ("iTerm2", "com.googlecode.iterm2"),
        ("T3 Code (Beta)", "com.t3tools.t3code.beta"),
        ("Brave Browser", "com.brave.Browser"),
    ]);
    let cases = [
        ("Close iTunes", "quit.com.apple.music"),
        ("close slack", "quit.com.tinyspeck.slackmacgap"),
        ("open itim", "open.com.googlecode.iterm2"),
        ("go back to t tree", "open.com.t3tools.t3code.beta"),
    ];
    for (text, id) in cases {
        let words: Vec<&str> = text.split(' ').collect();
        let partials: Vec<String> = (1..=words.len()).map(|n| words[..n].join(" ")).collect();
        let partials: Vec<&str> = partials.iter().map(String::as_str).collect();
        // The final as said, and with its case and punctuation changed.
        for last in [text.to_owned(), format!("{}.", text.to_uppercase())] {
            let ds = feed(&mut m, &stream(&partials, &last));
            assert!(
                !ds.iter()
                    .any(|d| matches!(d.action, Action::Correct { .. })),
                "{last}: {}",
                dump(&ds)
            );
            let all = run_or_confirmed(&ds);
            assert!(!all.is_empty(), "{last}: {}", dump(&ds));
            assert!(all.iter().all(|r| r == id), "{last}: {}", dump(&ds));
        }
    }
    // The last partial lost the verb: the bare name opens nothing before
    // the final, so the final's quit has nothing to correct.
    let ds = feed(&mut m, &stream(&["iTunes"], "Close iTunes."));
    assert!(
        !ds.iter()
            .any(|d| matches!(d.action, Action::Correct { .. })),
        "{}",
        dump(&ds)
    );
    assert_eq!(
        run_or_confirmed(&ds),
        ["quit.com.apple.music"],
        "{}",
        dump(&ds)
    );
}

#[test]
fn opening_and_quitting_an_app_are_never_undone_by_each_other() {
    let m = with_apps(&[
        ("Music", "com.apple.Music"),
        ("Slack", "com.tinyspeck.slackmacgap"),
    ]);
    for id in [
        "open.com.apple.music",
        "quit.com.apple.music",
        "open.com.tinyspeck.slackmacgap",
        "quit.com.tinyspeck.slackmacgap",
    ] {
        let undo = m
            .tier1()
            .opposite_of(&RoutineId::from(id), &Default::default())
            .expect("opposite");
        assert!(undo.is_none(), "{id}: {undo:?}");
    }
}

#[test]
fn bare_app_names_and_approximate_names_wait_for_the_final() {
    let mut m = with_apps(&[
        ("Activity Monitor", "com.apple.ActivityMonitor"),
        ("Calendar", "com.apple.iCal"),
        ("Music", "com.apple.Music"),
        ("Slack", "com.tinyspeck.slackmacgap"),
    ]);
    m.set_frontmost_app(Some(reflex_types::AppId::from("com.apple.iCal")));
    let before_final = |ds: &[Decision]| {
        ds.iter()
            .filter(|d| d.stage != Stage::Final)
            .filter(|d| {
                d.fires()
                    || matches!(
                        d.action,
                        Action::Intended { .. } | Action::Prepare(_) | Action::Correct { .. }
                    )
            })
            .map(|d| format!("{:?} {:?}", d.routine, d.action))
            .collect::<Vec<_>>()
    };
    let ds = feed(
        &mut m,
        &stream(&["Mon", "Month", "Month view"], "Month view."),
    );
    assert!(before_final(&ds).is_empty(), "{}", dump(&ds));
    assert_eq!(fired(&ds), ["calendar.view_month"], "{}", dump(&ds));

    let ds = feed(&mut m, &stream(&["monitor"], "monitor"));
    assert!(before_final(&ds).is_empty(), "{}", dump(&ds));
    assert_eq!(
        fired(&ds),
        ["open.com.apple.activitymonitor"],
        "{}",
        dump(&ds)
    );

    let ds = feed(&mut m, &stream(&["mon"], "mon"));
    assert!(fired(&ds).is_empty(), "{}", dump(&ds));

    let ds = feed(&mut m, &stream(&["Sla", "Slack"], "Slack."));
    assert!(before_final(&ds).is_empty(), "{}", dump(&ds));
    assert_eq!(
        fired(&ds),
        ["open.com.tinyspeck.slackmacgap"],
        "{}",
        dump(&ds)
    );
}

/// Brave and Safari with their "File > New Tab" menu routines, and Notes.
fn with_menus() -> Matcher {
    let (store, routines) = menu_store();
    menu_matcher(store, routines)
}

/// The store of [`with_menus`] and every routine it generates: the scanned
/// "File > New Tab" of Brave and Safari and their standard window
/// commands.
fn menu_store() -> (Arc<SqliteStore>, Vec<Routine>) {
    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    store
        .load_at_start(&Startup {
            user: None,
            installed_apps: menu_apps(),
            verbose: false,
        })
        .expect("load");
    let items = [reflex_types::MenuItem {
        path: vec!["File".into(), "New Tab".into()],
        shortcut: Some("cmd+t".into()),
        enabled: true,
    }];
    for a in &menu_apps()[..2] {
        let scan = reflex_store::menu_routines_with_skipped(a, &items);
        let n = store
            .add_menu_scan(&a.bundle_id, "1", &scan)
            .expect("menus");
        assert_eq!(n, 1, "{}", a.name);
    }
    let routines = store.all_routines(None).expect("routines");
    (store, routines)
}

fn menu_apps() -> Vec<InstalledApp> {
    vec![
        app("Brave Browser", "com.brave.Browser"),
        app("Safari", "com.apple.Safari"),
        app("Notes", "com.apple.Notes"),
    ]
}

fn menu_matcher(store: Arc<SqliteStore>, routines: Vec<Routine>) -> Matcher {
    let cands = StaticCandidates(
        menu_apps()
            .iter()
            .map(|a| CandidateItem::app(&a.name, &a.bundle_id))
            .collect(),
    );
    let store: Arc<dyn Store> = store;
    Matcher::build(
        routines,
        Some(store),
        Some(&cands),
        Frames::default(),
        MatchConfig::default(),
    )
    .expect("matcher")
}

#[test]
fn a_menu_routine_without_its_app_named_needs_its_app_in_front() {
    let mut m = with_menus();
    let brave = "menu.com.brave.browser.file.new_tab";
    let safari = "menu.com.apple.safari.file.new_tab";
    let cases: [(Option<&str>, &str, Option<&str>); 6] = [
        (Some("com.brave.Browser"), "new tab", Some(brave)),
        (Some("com.apple.Safari"), "new tab", Some(safari)),
        (Some("com.apple.Notes"), "new tab", None),
        (Some("com.apple.Notes"), "new tab in brave", Some(brave)),
        (
            Some("com.apple.Notes"),
            "open a new tab in safari",
            Some(safari),
        ),
        (None, "new tab", None),
    ];
    for (front, text, want) in cases {
        m.set_frontmost_app(front.map(reflex_types::AppId::from));
        let words: Vec<&str> = text.split(' ').collect();
        let partials: Vec<String> = (1..=words.len()).map(|n| words[..n].join(" ")).collect();
        let partials: Vec<&str> = partials.iter().map(String::as_str).collect();
        let ds = feed(&mut m, &stream(&partials, &format!("{text}.")));
        // Final only: nothing before it names a menu routine.
        assert!(
            !ds.iter().filter(|d| d.stage != Stage::Final).any(|d| d
                .routine
                .as_ref()
                .is_some_and(|r| r.as_str().starts_with("menu."))),
            "{front:?} {text}: {}",
            dump(&ds)
        );
        let got = fired(&ds);
        match want {
            Some(id) => assert_eq!(got, [id], "{front:?} {text}: {}", dump(&ds)),
            None => assert!(
                !got.iter().any(|r| r.starts_with("menu.")),
                "{front:?} {text}: {}",
                dump(&ds)
            ),
        }
    }
}

/// The standard close commands carry the risk `close`, not `menu`; they
/// are menu routines all the same, so a bare "close window" is the
/// frontmost app's only, and nothing without a frontmost app.
#[test]
fn a_standard_close_command_needs_its_app_named_or_in_front() {
    let (store, mut routines) = menu_store();
    let brave = "menu.com.brave.browser.standard.close_window";
    let safari = "menu.com.apple.safari.standard.close_window";
    for r in &mut routines {
        if [brave, safari].contains(&r.id.as_str()) {
            // Shadow until a live run; active here so a match fires.
            assert!(
                r.routes
                    .iter()
                    .flat_map(reflex_types::Route::steps)
                    .any(|s| s.risk.as_deref() == Some(reflex_store::CLOSE_RISK)),
                "{}",
                r.id
            );
            r.status = reflex_types::Status::Active;
        }
    }
    let mut m = menu_matcher(store, routines);
    let cases: [(Option<&str>, &str, Option<&str>); 8] = [
        (Some("com.brave.Browser"), "close window", Some(brave)),
        (Some("com.apple.Safari"), "close window", Some(safari)),
        (Some("com.apple.Safari"), "close this window", Some(safari)),
        (Some("com.apple.Notes"), "close window", None),
        (None, "close window", None),
        (None, "close this window", None),
        (
            Some("com.apple.Notes"),
            "close window in brave",
            Some(brave),
        ),
        (
            Some("com.brave.Browser"),
            "close window in safari",
            Some(safari),
        ),
    ];
    for (front, text, want) in cases {
        m.set_frontmost_app(front.map(reflex_types::AppId::from));
        let words: Vec<&str> = text.split(' ').collect();
        let partials: Vec<String> = (1..=words.len()).map(|n| words[..n].join(" ")).collect();
        let partials: Vec<&str> = partials.iter().map(String::as_str).collect();
        let ds = feed(&mut m, &stream(&partials, &format!("{text}.")));
        // On partials nothing fires and nothing names a menu routine.
        let early: Vec<&Decision> = ds.iter().filter(|d| d.stage != Stage::Final).collect();
        assert!(
            !early.iter().any(|d| d.fires()
                || d.routine
                    .as_ref()
                    .is_some_and(|r| r.as_str().starts_with("menu."))),
            "{front:?} {text}: {}",
            dump(&ds)
        );
        let got = fired(&ds);
        match want {
            Some(id) => assert_eq!(got, [id], "{front:?} {text}: {}", dump(&ds)),
            None => assert!(
                !got.iter().any(|r| r.starts_with("menu.")),
                "{front:?} {text}: {}",
                dump(&ds)
            ),
        }
    }
}

/// A scanned menu routine takes the verb `open` when its title starts with
/// no other verb; its sentence is still its own command, never "Open
/// <App>".
#[test]
fn a_menu_routine_reads_as_its_command_not_as_opening_its_app() {
    let m = with_menus();
    let items = [reflex_types::MenuItem {
        path: vec!["View".into(), "Reload Page".into()],
        shortcut: Some("cmd+r".into()),
        enabled: true,
    }];
    let scanned = reflex_store::menu_routines(&menu_apps()[0], &items);
    let [r] = scanned.as_slice() else {
        panic!("one routine: {scanned:?}");
    };
    assert_eq!(r.verb.as_deref(), Some("open"));
    let s = reflex_match::plan::sentence(r, &Default::default(), m.app_names());
    assert_eq!(s, "Reload page in Brave Browser");
    let id = RoutineId::from("menu.com.brave.browser.file.new_tab");
    let r = m.tier1().routine(&id).expect("menu routine").clone();
    let s = reflex_match::plan::sentence(&r, &Default::default(), m.app_names());
    assert_eq!(s, "New tab in Brave Browser");
    let id = RoutineId::from("menu.com.apple.safari.standard.close_window");
    let r = m.tier1().routine(&id).expect("standard routine").clone();
    let s = reflex_match::plan::sentence(&r, &Default::default(), m.app_names());
    assert_eq!(s, "Close window in Safari");
}

/// Normalization is for matching: the search query keeps the user's own
/// characters, typed or spoken.
#[test]
fn a_literal_slot_keeps_the_characters_said() {
    let store = loaded();
    let mut m = matcher_over(&store);
    let cases = [
        ("google rust & co", "rust & co"),
        ("google c++ templates", "c++ templates"),
        ("search for C# vs F#", "C# vs F#"),
        ("google 1+1", "1+1"),
        ("google #rustlang", "#rustlang"),
        ("google 50% off shoes", "50% off shoes"),
        ("google O'Reilly's books", "O'Reilly's books"),
        (
            "google rock\u{2019}n\u{2019}roll",
            "rock\u{2019}n\u{2019}roll",
        ),
        (
            "google cr\u{e8}me br\u{fb}l\u{e9}e",
            "cr\u{e8}me br\u{fb}l\u{e9}e",
        ),
        ("google Z\u{fc}rich weather", "Z\u{fc}rich weather"),
        ("google rust\u{7}\u{1b} co", "rust co"),
        ("google rust um tutorials", "rust tutorials"),
    ];
    for (text, want) in cases {
        let d = fires_one(&mut m, text);
        assert_eq!(
            d.routine.as_ref().map(|r| r.as_str()),
            Some(reflex_store::WEB_SEARCH_ID),
            "{text}"
        );
        assert_eq!(
            d.slots.get("text"),
            Some(&SlotValue::Text(want.to_owned())),
            "{text}"
        );
        let typed = m.on_typed(text, T0).expect("typed");
        let fire = typed.iter().find(|d| d.fires()).expect("typed fire");
        assert_eq!(
            fire.slots.get("text"),
            Some(&SlotValue::Text(want.to_owned())),
            "typed {text}"
        );
    }
    // A negation inside the text still vetoes the request.
    let ds = say(&mut m, "google don't open slack");
    assert!(
        !fired(&ds).contains(&reflex_store::WEB_SEARCH_ID.to_owned()),
        "{}",
        dump(&ds)
    );
}

/// The shadow routines that would have fired for `text`.
fn would_fire(m: &mut Matcher, text: &str) -> Vec<String> {
    say(m, text)
        .iter()
        .flat_map(|d| d.would_have_fired.iter().map(|h| h.routine.to_string()))
        .collect()
}

#[test]
fn clipboard_folders_and_show_in_finder_fire_from_any_app() {
    let store = loaded();
    let mut m = matcher_over(&store);
    // Another app in front: these are global (no app of their own).
    m.set_frontmost_app(Some("com.apple.Notes".into()));
    for (text, id) in [
        ("copy", "clipboard.copy"),
        ("copy this", "clipboard.copy"),
        ("copy the selected text", "clipboard.copy"),
        ("cut", "clipboard.cut"),
        ("cut it", "clipboard.cut"),
        ("show in finder", "finder.reveal_document"),
        ("reveal this file in finder", "finder.reveal_document"),
        ("open downloads", "finder.open_downloads"),
        ("open my downloads folder", "finder.open_downloads"),
        ("go to downloads", "finder.open_downloads"),
        ("open documents", "finder.open_documents"),
        ("show documents in finder", "finder.open_documents"),
        ("open my desktop folder", "finder.open_desktop"),
        ("open my home folder", "finder.open_home"),
    ] {
        let d = tier1_fires(&mut m, text);
        assert_eq!(d.routine.as_ref().unwrap().as_str(), id, "{text}");
    }
}

#[test]
fn editing_keys_and_new_finder_routines_are_shadow_and_reach_their_routine() {
    let store = loaded();
    let mut m = matcher_over(&store);
    m.set_frontmost_app(Some("com.apple.Notes".into()));
    // Global: the front app's editing keys, and the Finder routines whose
    // frame only opens or shows.
    for (text, id) in [
        ("paste", "edit.paste"),
        ("paste from the clipboard", "edit.paste"),
        ("paste as plain text", "edit.paste_plain_text"),
        ("paste and match style", "edit.paste_plain_text"),
        ("select all", "edit.select_all"),
        ("select everything", "edit.select_all"),
        ("undo the last change", "edit.undo"),
        ("redo", "edit.redo"),
        ("open applications", "finder.go_applications"),
        ("new finder window", "finder.new_window"),
        ("go back in finder", "finder.go_back"),
        ("go forward in finder", "finder.go_forward"),
        ("view as list in finder", "finder.view_list"),
        ("view as columns in finder", "finder.view_columns"),
        ("finder icon view", "finder.view_icons"),
    ] {
        let ds = say(&mut m, text);
        assert!(
            ds.iter().all(|d| !d.fires()),
            "{text}: a shadow routine fired:\n{}",
            dump(&ds)
        );
        let hits = would_fire(&mut m, text);
        assert!(
            hits.iter().any(|h| h == id),
            "{text}: {id} not among {hits:?}"
        );
    }
    // Finder's own commands without the app named: only with it in front.
    for (text, id) in [
        ("new folder", "finder.new_folder"),
        ("move this to the trash", "finder.move_to_trash"),
    ] {
        assert!(!would_fire(&mut m, text).iter().any(|h| h == id), "{text}");
        front_of(&mut m, id);
        assert!(would_fire(&mut m, text).iter().any(|h| h == id), "{text}");
        m.set_frontmost_app(Some("com.apple.Notes".into()));
    }
}

#[test]
fn reflex_undo_go_back_and_the_home_app_keep_their_meaning() {
    let store = loaded();
    let mut m = matcher_over(&store);
    m.set_frontmost_app(Some("com.apple.Notes".into()));
    // "undo that" is Reflex's own request: never the editing key.
    for text in ["undo", "undo that"] {
        let ds = say(&mut m, text);
        assert!(!named(&ds).iter().any(|r| r == "edit.undo"), "{text}");
        assert!(!would_fire(&mut m, text).iter().any(|r| r == "edit.undo"));
    }
    // "go back" is still switching back, never the Finder's folder.
    let d = tier1_fires(&mut m, "go back");
    assert_eq!(d.routine.as_ref().unwrap().as_str(), "switch.back");
    // The Home app is not the home folder.
    let ds = say(&mut m, "open the home app");
    assert!(!named(&ds).iter().any(|r| r == "finder.open_home"));
    // "show the desktop" is the system command, not the folder.
    let d = tier1_fires(&mut m, "show the desktop");
    assert_eq!(d.routine.as_ref().unwrap().as_str(), "system.show_desktop");
    // Copy is never paste, and paste never copy.
    let d = tier1_fires(&mut m, "copy");
    assert_ne!(d.routine.as_ref().unwrap().as_str(), "edit.paste");
    assert!(!would_fire(&mut m, "paste")
        .iter()
        .any(|r| r == "clipboard.copy"));
}
