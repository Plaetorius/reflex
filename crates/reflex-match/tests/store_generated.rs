//! End to end through the matcher over what the store generates at start:
//! the bundled maps, the "open X" and "quit X" routines of installed apps
//! with their name variants and extra phrasings, and learned phrases.
mod common;

use common::*;
use reflex_match::{
    Action, CandidateItem, Decision, Frames, MatchConfig, Matcher, Stage, StaticCandidates,
};
use reflex_store::{open_routine_for, InstalledApp, Learned, SqliteStore, Startup};
use reflex_types::{LearnedPhrase, PhraseOrigin, RoutineId, SlotValue, Store};
use std::path::PathBuf;
use std::sync::Arc;

fn app(name: &str, bundle: &str) -> InstalledApp {
    InstalledApp {
        name: name.to_owned(),
        bundle_id: bundle.to_owned(),
        path: PathBuf::from(format!("/Applications/{name}.app")),
    }
}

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
