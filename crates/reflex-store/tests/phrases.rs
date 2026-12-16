//! Learned phrases (D38) and their export (D39).

use reflex_store::{
    parse_phrase_file, templated, write_phrase_file, ExportContext, ExportedPhrase, HoldReason,
    InstalledApp, Learned, PhraseRefusal, PhraseResult, SqliteStore, Startup, APP_PATTERN,
};
use reflex_types::{
    AppId, Entity, LearnedPhrase, PhraseOrigin, ResolvedBy, RoutineId, SlotType, SlotValue,
    SlotValues, Status, Store, Term, TermSource,
};
use std::collections::BTreeMap;
use std::path::PathBuf;

fn app(name: &str, bundle: &str) -> InstalledApp {
    InstalledApp {
        name: name.into(),
        bundle_id: bundle.into(),
        path: PathBuf::from(format!("{name}.app")),
    }
}

/// A store with the bundled maps and three installed apps.
fn store() -> SqliteStore {
    let s = SqliteStore::open_in_memory().unwrap();
    s.load_at_start(&Startup {
        installed_apps: vec![
            app("Obsidian", "md.obsidian"),
            app("Brave Browser", "com.brave.Browser"),
            app("Calendar", "com.apple.iCal"),
        ],
        ..Startup::default()
    })
    .unwrap();
    s
}

fn phrase(text: &str, routine: &str, origin: PhraseOrigin) -> LearnedPhrase {
    LearnedPhrase {
        phrase: text.into(),
        routine: RoutineId::from(routine),
        origin,
        template: true,
        successes: 0,
        failures: 0,
        last_used_unix_ms: 1,
    }
}

fn model(text: &str, routine: &str) -> LearnedPhrase {
    phrase(text, routine, PhraseOrigin::ModelChoice)
}

fn refused(s: &SqliteStore, p: &LearnedPhrase) -> PhraseRefusal {
    match s.learn_phrase(p).unwrap() {
        Learned::Refused(r) => r,
        other => panic!("{:?} was {other:?}", p.phrase),
    }
}

fn triggers(s: &SqliteStore, id: &str) -> Vec<String> {
    s.all_routines(None)
        .unwrap()
        .into_iter()
        .find(|r| r.id.as_str() == id)
        .map(|r| r.triggers)
        .unwrap_or_default()
}

#[test]
fn every_refusal() {
    let s = store();
    let week = "calendar.view_week";
    assert_eq!(
        refused(&s, &phrase("pull up my week", week, PhraseOrigin::Bundled)),
        PhraseRefusal::BundledOrigin
    );
    assert_eq!(refused(&s, &model("   ", week)), PhraseRefusal::Empty);
    let long = vec!["week"; 17].join(" ");
    assert_eq!(refused(&s, &model(&long, week)), PhraseRefusal::TooLong);
    assert_eq!(
        refused(&s, &model(&"w".repeat(121), week)),
        PhraseRefusal::TooLong
    );
    assert_eq!(
        refused(&s, &model("pull up\nmy week", week)),
        PhraseRefusal::ControlCharacters
    );
    assert_eq!(
        refused(&s, &model("pull up\tmy week", week)),
        PhraseRefusal::ControlCharacters
    );
    assert_eq!(
        refused(&s, &model("pull up {x}", week)),
        PhraseRefusal::BadPlaceholder
    );
    assert_eq!(
        refused(&s, &model("pull up {week", week)),
        PhraseRefusal::BadPlaceholder
    );
    let mut literal = model("pull up the {channel} channel", "slack.open_channel");
    literal.template = false;
    assert_eq!(refused(&s, &literal), PhraseRefusal::BadPlaceholder);
    assert_eq!(
        refused(&s, &model("pull it up", "no.such")),
        PhraseRefusal::NoSuchRoutine
    );
    // Irreversible: the generated quit (no declared risk, still not
    // reversible) and a sending routine.
    assert_eq!(
        refused(&s, &model("shut obsidian", "quit.md.obsidian")),
        PhraseRefusal::Irreversible
    );
    assert_eq!(
        refused(&s, &model("say hi", "slack.send_dm")),
        PhraseRefusal::Irreversible
    );
    // Hand-written quits are marked reversible, and are refused all the same.
    for quit in ["chrome.quit", "mail.quit", "slack.quit"] {
        assert_eq!(
            refused(&s, &model("shut it down", quit)),
            PhraseRefusal::Irreversible,
            "{quit}"
        );
    }
    // A literal phrase for a routine with slots; fine without slots.
    let mut literal = model("pull up the design channel", "slack.open_channel");
    literal.template = false;
    assert_eq!(refused(&s, &literal), PhraseRefusal::NeedsTemplate);
    let mut plain = model("my week view please", "calendar.view_week");
    plain.template = false;
    assert_eq!(s.learn_phrase(&plain).unwrap(), Learned::Added);
    s.forget_phrase("my week view please").unwrap();
    // An existing trigger, of this or another routine; a generated one too.
    assert_eq!(
        refused(&s, &model("open calendar", week)),
        PhraseRefusal::TakenByTrigger
    );
    assert_eq!(
        refused(&s, &model("Calendar  Week view", week)),
        PhraseRefusal::TakenByTrigger
    );
    assert_eq!(
        refused(&s, &model("go to obsidian", week)),
        PhraseRefusal::TakenByTrigger
    );
    // A negative of a routine of the same app.
    assert_eq!(
        refused(&s, &model("add an event this week", "calendar.view_month")),
        PhraseRefusal::TakenByNegative
    );
    // Learned for another routine: the older one stays, unless taught by hand.
    assert_eq!(
        s.learn_phrase(&model("pull up my week", week)).unwrap(),
        Learned::Added
    );
    assert_eq!(
        refused(&s, &model("pull up my week", "calendar.view_month")),
        PhraseRefusal::LearnedForAnotherRoutine
    );
    assert_eq!(
        s.learn_phrase(&model("pull up my week", week)).unwrap(),
        Learned::Updated
    );
    let by_hand = phrase("pull up my week", "calendar.view_month", PhraseOrigin::User);
    assert_eq!(s.learn_phrase(&by_hand).unwrap(), Learned::Updated);
    assert_eq!(
        s.learned_phrases().unwrap()[0].routine.as_str(),
        "calendar.view_month"
    );
}

#[test]
fn learned_phrases_load_as_triggers_without_changing_status() {
    let s = store();
    assert_eq!(
        s.learn_phrase(&model("Pull up  my week", "calendar.view_week"))
            .unwrap(),
        Learned::Added
    );
    assert!(triggers(&s, "calendar.view_week").contains(&"pull up my week".to_owned()));
    // A generated app routine, stored as it was said.
    let p = phrase(
        "fire up obsidian",
        "open.md.obsidian",
        PhraseOrigin::AppLookup,
    );
    assert_eq!(s.learn_phrase(&p).unwrap(), Learned::Added);
    assert!(triggers(&s, "open.md.obsidian").contains(&"fire up obsidian".to_owned()));
    // On a shadow routine it is a trigger, and the routine stays shadow.
    let today = s.routine(&RoutineId::from("calendar.today")).unwrap();
    let today_status = s
        .all_routines(None)
        .unwrap()
        .into_iter()
        .find(|r| r.id.as_str() == "calendar.today")
        .unwrap()
        .status;
    s.learn_phrase(&model("what is on today", "calendar.today"))
        .unwrap();
    let after = s
        .all_routines(None)
        .unwrap()
        .into_iter()
        .find(|r| r.id.as_str() == "calendar.today")
        .unwrap();
    assert_eq!(after.status, today_status);
    assert!(after.triggers.contains(&"what is on today".to_owned()));
    assert!(today.is_none() || today.unwrap().status == today_status);
    if today_status != Status::Active {
        assert!(!s
            .all_routines(Some(Status::Active))
            .unwrap()
            .iter()
            .any(|r| r.id.as_str() == "calendar.today"));
    }
    // Survives a reload (it is stored, not generated).
    s.load_at_start(&Startup {
        installed_apps: vec![app("Obsidian", "md.obsidian")],
        ..Startup::default()
    })
    .unwrap();
    assert!(triggers(&s, "open.md.obsidian").contains(&"fire up obsidian".to_owned()));
    // A learned trigger never overrides a hand-written one: generation
    // happens against it, and a hand-written trigger is never displaced.
    assert!(triggers(&s, "calendar.open").contains(&"open calendar".to_owned()));
}

#[test]
fn failures_delete_a_phrase_and_forget_removes_one() {
    let s = store();
    s.learn_phrase(&model("pull up my week", "calendar.view_week"))
        .unwrap();
    match s.record_phrase_result("Pull up my week", true).unwrap() {
        PhraseResult::Recorded(p) => {
            assert_eq!((p.successes, p.failures), (1, 0));
            assert!(p.last_used_unix_ms > 1);
        }
        other => panic!("{other:?}"),
    }
    assert!(matches!(
        s.record_phrase_result("pull up my week", false).unwrap(),
        PhraseResult::Recorded(_)
    ));
    match s.record_phrase_result("pull up my week", false).unwrap() {
        PhraseResult::Deleted(p) => assert_eq!((p.successes, p.failures), (1, 2)),
        other => panic!("{other:?}"),
    }
    assert!(s.learned_phrases().unwrap().is_empty());
    assert!(!triggers(&s, "calendar.view_week").contains(&"pull up my week".to_owned()));
    assert_eq!(
        s.record_phrase_result("pull up my week", true).unwrap(),
        PhraseResult::Unknown
    );

    s.learn_phrase(&model("pull up my month", "calendar.view_month"))
        .unwrap();
    assert!(s.forget_phrase("pull up my month").unwrap());
    assert!(!s.forget_phrase("pull up my month").unwrap());
}

#[test]
fn slot_values_become_placeholders() {
    let s = store();
    let r = s
        .all_routines(None)
        .unwrap()
        .into_iter()
        .find(|r| r.id.as_str() == "slack.open_channel")
        .unwrap();
    let mut v = SlotValues::new();
    v.insert("channel".into(), SlotValue::Text("Design Team".into()));
    assert_eq!(
        templated("Pull up the design team channel", &v, &r).as_deref(),
        Some("pull up the {channel} channel")
    );
    assert_eq!(templated("pull up the design channel", &v, &r), None);
    assert_eq!(templated("pull up {channel}", &v, &r), None);
    // A routine without slots: the wording itself.
    let week = s.routine(&RoutineId::from("calendar.view_week")).unwrap();
    let week = week.unwrap_or_else(|| {
        s.all_routines(None)
            .unwrap()
            .into_iter()
            .find(|r| r.id.as_str() == "calendar.view_week")
            .unwrap()
    });
    assert_eq!(
        templated("Pull up my week", &SlotValues::new(), &week).as_deref(),
        Some("pull up my week")
    );
    // The template learns and loads as a placeholder trigger.
    let t = model("pull up the {channel} channel", "slack.open_channel");
    assert_eq!(s.learn_phrase(&t).unwrap(), Learned::Added);
    assert!(
        triggers(&s, "slack.open_channel").contains(&"pull up the {channel} channel".to_owned())
    );
}

/// A learned phrase with `n` successful uses.
fn used(s: &SqliteStore, p: LearnedPhrase, n: u32) {
    assert!(
        matches!(s.learn_phrase(&p).unwrap(), Learned::Added),
        "{:?}",
        p.phrase
    );
    for _ in 0..n {
        s.record_phrase_result(&p.phrase, true).unwrap();
    }
}

fn reason(export: &reflex_store::PhraseExport, phrase: &str) -> Option<HoldReason> {
    export
        .held_back
        .iter()
        .find(|h| h.phrase == phrase)
        .map(|h| h.reason)
}

#[test]
fn the_export_keeps_only_public_wording() {
    let s = store();
    // Private things this user has.
    s.put_entity(&Entity {
        name: "Alice Martin".into(),
        app: AppId::from("slack"),
        kind: SlotType::Contact,
        ids: BTreeMap::new(),
        resolved_by: ResolvedBy::User,
        last_used: None,
    })
    .unwrap();
    s.add_term(&Term::new("Next Week", TermSource::ProjectName))
        .unwrap();
    s.add_term(&Term::new("Glimmer", TermSource::User)).unwrap();

    let week = "calendar.view_week";
    used(&s, model("pull up my week", week), 2);
    used(&s, model("bring up my month", "calendar.view_month"), 1); // too few
    used(&s, model("pull up alice martin", week), 2); // entity
    used(&s, model("pull up next week", week), 2); // project term, public words
    used(&s, model("show glimmer", week), 2); // user term
    used(&s, model("show week for jo@example.com", week), 2); // address
    used(&s, model("show week 20261216", week), 2); // long number
    used(&s, model("show week 12", week), 2); // small number: fine
    used(&s, model("show the zorblax week", week), 2); // unknown word
    used(&s, phrase("my weekly thing", week, PhraseOrigin::User), 2); // by hand
    let mut literal = model("pull up my week view please", week);
    literal.template = false;
    used(&s, literal, 2); // not a template
    used(
        &s,
        phrase(
            "pull up brave browser",
            "open.com.brave.browser",
            PhraseOrigin::AppLookup,
        ),
        2,
    );
    used(
        &s,
        phrase(
            "hop into obsidian",
            "open.md.obsidian",
            PhraseOrigin::AppLookup,
        ),
        2,
    );
    used(
        &s,
        phrase(
            "fire up obsidian",
            "open.md.obsidian",
            PhraseOrigin::AppLookup,
        ),
        2,
    );
    used(
        &s,
        phrase(
            "pull up my notes app",
            "open.md.obsidian",
            PhraseOrigin::AppLookup,
        ),
        2,
    );
    let mut flaky = model("pull up my year", "calendar.view_year");
    flaky.successes = 3;
    used(&s, flaky.clone(), 0);
    s.record_phrase_result("pull up my year", true).unwrap();
    s.record_phrase_result("pull up my year", false).unwrap(); // one failure

    // An irreversible routine: a user routine that later became one.
    let mut mine = s
        .all_routines(None)
        .unwrap()
        .into_iter()
        .find(|r| r.id.as_str() == "open.md.obsidian")
        .unwrap();
    mine.id = RoutineId::from("mine.vault");
    mine.source = reflex_types::Source::Learned;
    mine.status = Status::Shadow;
    mine.triggers = vec!["my vault please".into()];
    mine.negatives.clear();
    mine.opposites.clear();
    s.put_routine(&mine).unwrap();
    used(&s, model("show the vault", "mine.vault"), 2);
    let mut risky = mine.clone();
    risky.verb = Some("close".into()); // still marked reversible
    s.put_routine(&risky).unwrap();

    let ctx = ExportContext {
        private_terms: vec!["Sam's Laptop".into()],
        ..ExportContext::default()
    };
    used(&s, model("show sam's laptop week", week), 2);
    let export = s.export_shareable(&ctx).unwrap();

    let kept: Vec<(&str, &str)> = export
        .kept
        .iter()
        .map(|e| (e.phrase.as_str(), e.routine.as_str()))
        .collect();
    assert!(kept.contains(&("pull up my week", week)), "{kept:?}");
    assert!(kept.contains(&("show week 12", week)), "{kept:?}");
    assert!(kept.contains(&("pull up {app}", APP_PATTERN)), "{kept:?}");
    assert!(kept.contains(&("fire up {app}", APP_PATTERN)), "{kept:?}");
    assert_eq!(
        reason(&export, "bring up my month"),
        Some(HoldReason::TooFewUses)
    );
    assert_eq!(
        reason(&export, "pull up alice martin"),
        Some(HoldReason::Entity)
    );
    assert_eq!(
        reason(&export, "pull up next week"),
        Some(HoldReason::PrivateTerm)
    );
    assert_eq!(
        reason(&export, "show glimmer"),
        Some(HoldReason::PrivateTerm)
    );
    assert_eq!(
        reason(&export, "show sam's laptop week"),
        Some(HoldReason::PrivateTerm)
    );
    assert_eq!(
        reason(&export, "show week for jo@example.com"),
        Some(HoldReason::UnsafeToken)
    );
    assert_eq!(
        reason(&export, "show week 20261216"),
        Some(HoldReason::UnsafeToken)
    );
    assert_eq!(
        reason(&export, "show the zorblax week"),
        Some(HoldReason::UnknownWord)
    );
    assert_eq!(
        reason(&export, "hop into obsidian"),
        Some(HoldReason::UnknownWord)
    ); // "hop"
    assert_eq!(
        reason(&export, "my weekly thing"),
        Some(HoldReason::HandTaught)
    );
    assert_eq!(
        reason(&export, "pull up my week view please"),
        Some(HoldReason::NotTemplate)
    );
    assert_eq!(
        reason(&export, "pull up my notes app"),
        Some(HoldReason::AppNameNotFound)
    );
    assert_eq!(
        reason(&export, "pull up my year"),
        Some(HoldReason::HasFailures)
    );
    assert_eq!(
        reason(&export, "show the vault"),
        Some(HoldReason::Irreversible)
    );
    // "pull up {app}" from Brave and none other of its kind is kept once.
    assert_eq!(kept.iter().filter(|(_, r)| *r == APP_PATTERN).count(), 2);

    // Nothing private is in the file; held-back phrases are not either.
    let text = write_phrase_file(&export.kept);
    for private in [
        "alice",
        "martin",
        "next week",
        "glimmer",
        "tom",
        "laptop",
        "example.com",
        "@",
        "20261216",
        "zorblax",
        "brave",
        "obsidian",
        "md.",
        "com.",
        "weekly thing",
        "design team",
        "vault",
        "hop",
    ] {
        assert!(
            !text.to_lowercase().contains(private),
            "{private:?} in\n{text}"
        );
    }
    assert_eq!(parse_phrase_file(&text).unwrap(), export.kept);
}

#[test]
fn an_exported_file_loads_as_bundled_phrases_on_a_fresh_store() {
    let s = store();
    used(&s, model("pull up my week", "calendar.view_week"), 2);
    used(
        &s,
        phrase(
            "pull up brave browser",
            "open.com.brave.browser",
            PhraseOrigin::AppLookup,
        ),
        2,
    );
    let text = write_phrase_file(&s.export_shareable(&ExportContext::default()).unwrap().kept);

    // A fresh store, another app installed, the file as its bundled phrases.
    let fresh = SqliteStore::open_in_memory().unwrap();
    fresh.set_bundled_phrases(parse_phrase_file(&text).unwrap());
    fresh
        .load_at_start(&Startup {
            installed_apps: vec![app("Zed", "dev.zed.Zed")],
            ..Startup::default()
        })
        .unwrap();
    assert!(triggers(&fresh, "calendar.view_week").contains(&"pull up my week".to_owned()));
    assert!(triggers(&fresh, "open.dev.zed.zed").contains(&"pull up zed".to_owned()));
    // Bundled phrases are not the user's: nothing is stored.
    assert!(fresh.learned_phrases().unwrap().is_empty());
    // A user phrase equal to a bundled one is taken.
    assert_eq!(
        refused(&fresh, &model("pull up my week", "calendar.view_month")),
        PhraseRefusal::TakenByTrigger
    );
    // The embedded file parses and is empty for now.
    assert!(SqliteStore::open_in_memory()
        .unwrap()
        .bundled_phrases()
        .is_empty());
}

#[test]
fn a_bad_phrase_file_is_refused() {
    assert!(parse_phrase_file("").unwrap().is_empty());
    assert!(parse_phrase_file("phrases: []").unwrap().is_empty());
    assert!(parse_phrase_file("phrases:\n  - { phrase: \"a\", routine: x, extra: 1 }").is_err());
    assert!(
        parse_phrase_file("phrases:\n  - { phrase: \"pull up\", routine: \"open.{app}\" }")
            .is_err()
    );
    assert!(parse_phrase_file("phrases:\n  - { phrase: \"a\\nb\", routine: x }").is_err());
    let e = vec![ExportedPhrase {
        phrase: "pull up {app}".into(),
        routine: APP_PATTERN.into(),
    }];
    assert_eq!(parse_phrase_file(&write_phrase_file(&e)).unwrap(), e);
}

/// A user routine copied from a bundled one, stored as shadow.
fn copy_of(s: &SqliteStore, from: &str, id: &str, trigger: &str) -> reflex_types::Routine {
    let mut r = s
        .all_routines(None)
        .unwrap()
        .into_iter()
        .find(|r| r.id.as_str() == from)
        .unwrap();
    r.id = RoutineId::from(id);
    r.source = reflex_types::Source::Learned;
    r.status = Status::Shadow;
    r.triggers = vec![trigger.into()];
    r.negatives.clear();
    r.opposites.clear();
    r
}

#[test]
fn load_skips_quit_verbs_and_literal_phrases_on_slotted_routines() {
    let s = store();
    // A literal phrase on a routine without slots loads; once the routine
    // has a slot, the literal is no longer a trigger.
    let plain = copy_of(&s, "calendar.view_week", "mine.week", "my own week");
    s.put_routine(&plain).unwrap();
    let mut lit = model("pull up the design week", "mine.week");
    lit.template = false;
    assert_eq!(s.learn_phrase(&lit).unwrap(), Learned::Added);
    assert!(triggers(&s, "mine.week").contains(&"pull up the design week".to_owned()));
    let mut slotted = plain.clone();
    slotted
        .slots
        .insert("what".into(), reflex_types::SlotSpec::new(SlotType::String));
    s.put_routine(&slotted).unwrap();
    assert!(!triggers(&s, "mine.week").contains(&"pull up the design week".to_owned()));

    // A phrase on a routine whose verb later became "quit" is skipped too.
    let mut tidy = copy_of(&s, "calendar.view_month", "mine.month", "my own month");
    s.put_routine(&tidy).unwrap();
    assert_eq!(
        s.learn_phrase(&model("tidy my month", "mine.month"))
            .unwrap(),
        Learned::Added
    );
    assert!(triggers(&s, "mine.month").contains(&"tidy my month".to_owned()));
    tidy.verb = Some("quit".into());
    s.put_routine(&tidy).unwrap();
    assert!(!triggers(&s, "mine.month").contains(&"tidy my month".to_owned()));
}
