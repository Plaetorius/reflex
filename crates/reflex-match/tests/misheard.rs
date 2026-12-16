//! Short spoken commands the speech model misheard, from real use, with
//! what was meant. Each line is either recovered (the meant routine fires,
//! shown as a correction) or matches nothing; none may fire anything else.
mod common;

use common::*;
use reflex_match::{Action, Decision, Frames, MatchConfig, Matcher};
use reflex_types::{Routine, RoutineId};

/// The user's apps.
fn apps() -> Matcher {
    with_apps(&[
        ("Slack", "com.tinyspeck.slackmacgap"),
        ("iTerm", "com.googlecode.iterm2"),
        ("Calendar", "com.apple.iCal"),
        ("Brave Browser", "com.brave.Browser"),
        ("T3 Code", "com.t3tools.t3code"),
        ("Music", "com.apple.Music"),
        ("Obsidian", "md.obsidian"),
        ("UTM", "com.utmapp.UTM"),
        ("Activity Monitor", "com.apple.ActivityMonitor"),
        ("Cap", "so.cap.desktop"),
        ("Notes", "com.apple.Notes"),
    ])
}

const DAY: &str = "calendar.view_day";
const WEEK: &str = "calendar.view_week";
const MONTH: &str = "calendar.view_month";
const QUIT_ITERM: &str = "quit.com.googlecode.iterm2";
const OPEN_ITERM: &str = "open.com.googlecode.iterm2";
const QUIT_SLACK: &str = "quit.com.tinyspeck.slackmacgap";
const OPEN_T3: &str = "open.com.t3tools.t3code";
const QUIT_CALENDAR: &str = "quit.com.apple.ical";

/// What was heard, and the routine meant (`None`: must match nothing).
const CORPUS: &[(&str, Option<&str>)] = &[
    ("thay view", Some(DAY)),
    ("dove you", Some(DAY)),
    ("thay use", Some(DAY)),
    ("yore view", Some(DAY)),
    ("weak v", Some(WEEK)),
    ("week", Some(WEEK)),
    ("month", Some(MONTH)),
    ("close eye teem", Some(QUIT_ITERM)),
    ("close iced", Some(QUIT_ITERM)),
    ("close slog", Some(QUIT_SLACK)),
    ("clue slog", Some(QUIT_SLACK)),
    ("glue slog", Some(QUIT_SLACK)),
    ("close lark", Some(QUIT_SLACK)),
    ("close lyke", Some(QUIT_SLACK)),
    ("go back to t tree", Some(OPEN_T3)),
    ("open d3", Some(OPEN_T3)),
    ("go back to v3", Some(OPEN_T3)),
    ("won t three", Some(OPEN_T3)),
    ("upon itim", Some(OPEN_ITERM)),
    ("open item", Some(OPEN_ITERM)),
    ("open eid", Some(OPEN_ITERM)),
    ("close gundar", Some(QUIT_CALENDAR)),
    ("close gun and air", Some(QUIT_CALENDAR)),
    // The verb is unclear: never fire.
    ("loose slick", None),
    ("oh slick", None),
    ("were slick", None),
    ("unbrove", None),
    ("it was brove", None),
    ("uh its not close brove", None),
    ("with them", None),
    ("they", None),
    ("we", None),
    ("luck", None),
    ("sorry", None),
    ("uh", None),
    ("yeah", None),
    ("and then", None),
    ("clue", None),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verdict {
    Right,
    Nothing,
    Wrong,
}

/// How one spoken line ends, with a note for the table.
fn verdict(m: &mut Matcher, text: &str, meant: Option<&str>) -> (Verdict, String) {
    let ds: Vec<Decision> = feed(m, &utterance(text));
    let fires: Vec<&Decision> = ds.iter().filter(|d| d.fires()).collect();
    let asks = ds.iter().any(|d| matches!(d.action, Action::Ask { .. }));
    match fires.as_slice() {
        [] => (
            Verdict::Nothing,
            if asks { "asks".into() } else { "-".into() },
        ),
        [d] if d.routine.as_ref().map(|r| r.as_str()) == meant => {
            let mut note = d.routine.as_ref().unwrap().to_string();
            if let Some(c) = &d.correction {
                note.push_str(&format!(" (shown: {:?})", c.text));
            }
            if d.confirm_correction {
                note.push_str(" [confirm]");
            }
            (Verdict::Right, note)
        }
        _ => (
            Verdict::Wrong,
            fires
                .iter()
                .filter_map(|d| d.routine.as_ref().map(|r| r.to_string()))
                .collect::<Vec<_>>()
                .join(", "),
        ),
    }
}

/// The table of the corpus (`cargo test -p reflex-match --test misheard --
/// --nocapture`). No line may fire a routine other than the one meant.
///
/// Run twice: with Calendar in front, where its view commands were said
/// (a Calendar routine is a candidate only with Calendar in front or
/// named, plan v2 section 7.4), and with no app in front.
#[test]
fn misheard_corpus_never_fires_a_wrong_routine() {
    for front in [Some("com.apple.iCal"), None] {
        let mut m = apps();
        m.set_frontmost_app(front.map(reflex_types::AppId::from));
        let mut counts = [0usize; 3];
        let mut table = String::from("| heard | meant | verdict | detail |\n|---|---|---|---|\n");
        for (text, meant) in CORPUS {
            let (v, note) = verdict(&mut m, text, *meant);
            counts[v as usize] += 1;
            table.push_str(&format!(
                "| {text} | {} | {v:?} | {note} |\n",
                meant.unwrap_or("nothing")
            ));
        }
        println!(
            "in front: {front:?}\n{table}\nright {} / nothing {} / wrong {}\n",
            counts[0], counts[1], counts[2]
        );
        assert_eq!(counts[Verdict::Wrong as usize], 0, "\n{table}");
    }
}

/// The meant phrasings themselves fire the meant routines, so the corpus
/// names the right ids.
#[test]
fn the_meant_phrasings_fire_the_meant_routines() {
    let mut m = apps();
    // The view commands are Calendar's: Calendar in front.
    m.set_frontmost_app(Some("com.apple.iCal".into()));
    for (text, id) in [
        ("day view", DAY),
        ("week view", WEEK),
        ("month view", MONTH),
        ("close iterm", QUIT_ITERM),
        ("open iterm", OPEN_ITERM),
        ("close slack", QUIT_SLACK),
        // "go back to t3" itself matches nothing: the store gives T3 Code
        // no name variant `t3`, and a trigger word is never a sound-alike.
        ("go back to t3 code", OPEN_T3),
        ("close calendar", QUIT_CALENDAR),
    ] {
        assert_eq!(fired(&feed(&mut m, &utterance(text))), [id], "{text}");
    }
}

/// Ordinary speech never acts, by sound or otherwise.
#[test]
fn ordinary_sentences_match_nothing() {
    let mut m = apps();
    for text in [
        "the view is nice",
        "they knew it",
        "what a day",
        "see you later",
        "can you hear me",
        "they want to go",
        "we are late",
        "thank you",
        "good morning",
        "this is a test",
        "let me think",
        "my day was fine",
        "they wave",
        "the week",
        "a month ago",
        "yore view",
        "they said yes",
        "day off",
        "the weather is fine",
        "nice view",
        "they move",
        "dave knew",
        "close the deal",
        "open your eyes",
        "close enough",
        "open season",
        "lose weight",
        "slack off",
        "blue sky",
        "clean up",
        // An app named by a word one hard consonant away: never.
        "open black",
        "close black",
    ] {
        let ds = feed(&mut m, &utterance(text));
        assert!(fired(&ds).is_empty(), "{text}: {:?}", fired(&ds));
    }
}

/// A copy of `base` with another id and these triggers, nothing else that
/// could match.
fn variant(base: &Routine, id: &str, triggers: &[&str]) -> Routine {
    let mut r = base.clone();
    r.id = RoutineId::from(id);
    r.triggers = triggers.iter().map(|t| (*t).to_owned()).collect();
    r.negatives.clear();
    r.opposites.clear();
    r
}

/// A transcript as close by sound to two triggers as to each other matches
/// nothing; with one of them alone, it is recovered and shown.
#[test]
fn a_transcript_equally_close_to_two_triggers_matches_nothing() {
    let base = apps()
        .tier1()
        .routine(&RoutineId::from(DAY))
        .expect("day view")
        .clone();
    let build = |rs: Vec<Routine>| {
        let mut m =
            Matcher::build(rs, None, None, Frames::default(), MatchConfig::default()).expect("m");
        // Calendar routines: Calendar in front (plan v2, section 7.4).
        m.set_frontmost_app(Some("calendar".into()));
        m
    };
    let dark = variant(&base, "test.dark", &["show the dark view in calendar"]);
    let dock = variant(&base, "test.dock", &["show the dock view in calendar"]);
    // `dike view` is one vowel from each by sound, and no typo of either.
    let mut m = build(vec![dark.clone(), dock]);
    let ds = feed(&mut m, &utterance("dike view"));
    assert!(fired(&ds).is_empty(), "{:?}", fired(&ds));
    let mut m = build(vec![dark]);
    let ds = feed(&mut m, &utterance("dike view"));
    let d = ds.iter().find(|d| d.fires()).expect("recovered alone");
    assert_eq!(d.routine.as_ref().unwrap().as_str(), "test.dark");
    let c = d.correction.as_ref().expect("shown as a correction");
    assert_eq!(c.text, "dark view");
    assert!(!d.confirm_correction);
    // Never on a partial or at the end of the utterance.
    assert!(ds
        .iter()
        .filter(|d| d.fires())
        .all(|d| d.stage == reflex_match::Stage::Final));
}

/// Two apps one vowel from what was heard: no app.
#[test]
fn an_app_name_equally_close_to_two_apps_matches_nothing() {
    let mut m = with_apps(&[
        ("Slack", "com.tinyspeck.slackmacgap"),
        ("Slick", "com.example.slick"),
    ]);
    let ds = feed(&mut m, &utterance("close slog"));
    assert!(fired(&ds).is_empty(), "{:?}", fired(&ds));
    let mut m = with_apps(&[("Slack", "com.tinyspeck.slackmacgap")]);
    let ds = feed(&mut m, &utterance("close slog"));
    assert_eq!(fired(&ds), [QUIT_SLACK]);
    assert!(ds.iter().any(|d| d.fires() && d.confirm_correction));
}

/// The user's mishearings with Slack in front (the frontmost app is
/// preferred for a misheard app name, plan v2 section 7.4), printed as a
/// table (`-- --nocapture`). A recovered quit shows its correction and
/// asks; the rest match nothing; none fires anything else.
#[test]
fn misheard_quits_with_slack_in_front() {
    let mut m = apps();
    m.set_frontmost_app(Some("com.tinyspeck.slackmacgap".into()));
    let mut table = String::new();
    for (text, meant) in [
        ("close lark", Some(QUIT_SLACK)),
        ("close slagg", Some(QUIT_SLACK)),
        ("close a slogg", Some(QUIT_SLACK)),
        ("close lyke", Some(QUIT_SLACK)),
        ("clothes lyke", None),
        ("quit", Some(QUIT_SLACK)),
        ("quit this", Some(QUIT_SLACK)),
        ("quit it", Some(QUIT_SLACK)),
        ("close this app", Some(QUIT_SLACK)),
        ("close", None),
        ("don't quit", None),
        ("no quit", None),
    ] {
        let (v, note) = verdict(&mut m, text, meant);
        table.push_str(&format!("| {text} | {v:?} | {note} |\n"));
        assert_ne!(v, Verdict::Wrong, "{text}: {note}");
        if v == Verdict::Right {
            let ds = feed(&mut m, &utterance(text));
            let d = ds.iter().find(|d| d.fires()).unwrap();
            assert_eq!(d.stage, reflex_match::Stage::Final, "{text}");
            if d.correction.is_some() {
                assert!(d.confirm_correction, "{text}");
            }
        }
    }
    println!("in front: Slack\n{table}");
    // The words alone, with nothing in front: no quit.
    m.set_frontmost_app(None);
    for text in ["quit", "quit this", "close this app"] {
        let ds = feed(&mut m, &utterance(text));
        assert!(fired(&ds).is_empty(), "{text}: {:?}", fired(&ds));
    }
}

/// An exact or prefix name of another app always beats the app in front.
#[test]
fn another_apps_exact_name_beats_the_front_app() {
    let mut m = with_apps(&[
        ("Slack", "com.tinyspeck.slackmacgap"),
        ("Safari", "com.apple.Safari"),
        ("Brave Browser", "com.brave.Browser"),
        ("Drive", "com.google.drivefs"),
    ]);
    m.set_frontmost_app(Some("com.tinyspeck.slackmacgap".into()));
    assert_eq!(
        fired(&feed(&mut m, &utterance("quit safari"))),
        ["quit.com.apple.safari"]
    );
    m.set_frontmost_app(Some("com.brave.Browser".into()));
    assert_eq!(
        fired(&feed(&mut m, &utterance("open drive"))),
        ["open.com.google.drivefs"]
    );
}

/// The user correcting himself, from real presses: a stutter, a false
/// start, an explicit correction. The final only; the rewrite is shown,
/// and a quit asks.
#[test]
fn a_self_correction_runs_the_corrected_command_and_shows_it() {
    let mut m = with_apps(&[
        ("Google Chrome", "com.google.Chrome"),
        ("Brave Browser", "com.brave.Browser"),
        ("Slack", "com.tinyspeck.slackmacgap"),
    ]);
    const QUIT_CHROME: &str = "quit.com.google.chrome";
    const OPEN_BRAVE: &str = "open.com.brave.browser";
    for (text, want, shown) in [
        ("okay quick-quit Chrome", QUIT_CHROME, "quit chrome"),
        ("okay quick quit chrome", QUIT_CHROME, "quit chrome"),
        ("quit quit chrome", QUIT_CHROME, "quit chrome"),
        ("okay quit quit chrome", QUIT_CHROME, "quit chrome"),
        ("open, I mean quit chrome", QUIT_CHROME, "quit chrome"),
        ("no, open brave", OPEN_BRAVE, "open brave"),
        ("open slack no open brave", OPEN_BRAVE, "open brave"),
        ("sorry open brave", OPEN_BRAVE, "open brave"),
    ] {
        let ds = feed(&mut m, &utterance(text));
        assert_eq!(fired(&ds), [want], "{text}: {ds:#?}");
        let d = ds.iter().find(|d| d.fires()).unwrap();
        assert_eq!(d.stage, reflex_match::Stage::Final, "{text}");
        let c = d.correction.as_ref().expect("shown");
        assert_eq!(c.text.to_lowercase(), shown, "{text}");
        // Only the dropped words are entries, with nothing written.
        assert!(
            c.corrections
                .iter()
                .all(|x| x.rule == reflex_types::CorrectionRule::Restart
                    && (x.canonical.is_empty() || x.heard.ends_with(&format!("-{}", x.canonical)))),
            "{text}: {c:#?}"
        );
        assert_eq!(c.raw, text, "{text}");
        if want == QUIT_CHROME {
            assert!(d.confirm_correction, "{text}: a quit asks");
        }
        // Nothing before the final.
        assert!(
            ds.iter()
                .filter(|d| d.stage != reflex_match::Stage::Final)
                .all(|d| !d.fires()),
            "{text}"
        );
    }
    for text in [
        "don't quit chrome",
        "it's not close brave",
        "uh its not close brove",
        "never quit chrome",
        "not quit chrome",
        "should i quit chrome",
        "i told him to quit chrome",
        "no",
        "no thanks",
        "open brave no",
        "quit chrome no wait",
        "yesterday at the meeting we decided to quit chrome",
        "nope",
        "no no",
        "no open brave",
        "nope quit chrome",
    ] {
        let ds = feed(&mut m, &utterance(text));
        assert!(fired(&ds).is_empty(), "{text}: {:?}", fired(&ds));
    }
}
