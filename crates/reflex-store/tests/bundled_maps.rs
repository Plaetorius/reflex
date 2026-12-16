//! The hand-written app maps in the repository's `maps/` directory (WP9)
//! load with `Trust::Bundled` and follow the authoring rules in
//! `maps/README.md`.
//!
//! Run with `--nocapture` to see the summary table.

use reflex_store::{parse_yaml_file_with_trust, SqliteStore, Trust, YamlDoc};
use reflex_types::{
    render_url, tokens, AppMap, Entity, Predicate, ResolvedBy, Route, Routine, Rung, SlotType,
    SlotValue, SlotValues, Status, Step, StepAction, Store, Token,
};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

/// The app id of the test app. Its routines are verified end to end, so the
/// rules for unverified real-app routines do not apply to it.
const FIXTURE: &str = "fixture";

/// The verb frames of amendment 2.
const VERBS: &[&str] = &[
    "open",
    "show",
    "switch to",
    "close",
    "quit",
    "search",
    "find",
    "play",
    "pause",
    "type",
    "message",
    "send",
    "reply",
    "delete",
];

/// Frames whose risk class is irreversible (amendment 2: send, delete, pay,
/// post).
const IRREVERSIBLE_VERBS: &[&str] = &["send", "delete", "pay", "post"];

/// Words in a routine id that name an irreversible action.
const IRREVERSIBLE_WORDS: &[&str] = &[
    "send", "delete", "trash", "post", "pay", "sign_out", "archive", "reset",
];

fn maps_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../maps")
}

/// Every map file, parsed with the bundled trust, with its text.
fn maps() -> Vec<(PathBuf, String, AppMap)> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(maps_dir())
        .expect("maps/ exists")
        .map(|e| e.expect("readable entry").path())
        .filter(|p| p.extension().is_some_and(|e| e == "yaml" || e == "yml"))
        // The bundled phrase file is not an app map: see its own test.
        .filter(|p| p.file_name().is_none_or(|n| n != PHRASES_FILE))
        .collect();
    files.sort();
    assert!(!files.is_empty(), "no YAML file in maps/");
    files
        .into_iter()
        .map(|path| {
            let text = std::fs::read_to_string(&path).expect("readable map");
            let parsed = parse_yaml_file_with_trust(&path, Trust::Bundled)
                .unwrap_or_else(|errs| panic!("{} does not load: {errs:#?}", path.display()));
            let YamlDoc::Map(map) = parsed.doc else {
                panic!("{} is not an app map", path.display());
            };
            (path, text, *map)
        })
        .collect()
}

fn routines(maps: &[(PathBuf, String, AppMap)]) -> Vec<(&AppMap, &Routine)> {
    maps.iter()
        .flat_map(|(_, _, m)| m.routines.iter().map(move |r| (m, r)))
        .collect()
}

fn is_fixture(map: &AppMap) -> bool {
    map.app.as_str() == FIXTURE
}

/// Lowercase, every `{slot}` replaced by `{}`, punctuation dropped,
/// whitespace collapsed. Two phrases equal after this are the same trigger.
fn norm(phrase: &str) -> String {
    let mut out = String::new();
    let mut chars = phrase.chars();
    while let Some(c) = chars.next() {
        if c == '{' {
            for inner in chars.by_ref() {
                if inner == '}' {
                    break;
                }
            }
            out.push_str(" {} ");
        } else if c.is_alphanumeric() {
            out.extend(c.to_lowercase());
        } else if c != '\'' {
            out.push(' ');
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn steps(r: &Routine) -> Vec<Step> {
    r.routes.iter().flat_map(Route::steps).collect()
}

fn has_risk(r: &Routine) -> bool {
    steps(r).iter().any(|s| s.risk.is_some())
}

/// True when a route depends on more than a launch, a quit or a URL: an
/// API call (no handler is registered for a real app yet) or any step that
/// needs accessibility, keyboard focus or pixels.
fn depends_on_ui(r: &Routine) -> bool {
    r.routes.iter().any(|route| match route {
        Route::Api { .. } => true,
        _ => route.steps().iter().any(|s| s.action.rung() > Rung::Link),
    })
}

/// The text of a routine's block in its file: from its `- id:` line to the
/// next one.
fn block<'a>(text: &'a str, id: &str) -> &'a str {
    let start = text
        .find(&format!("- id: {id}\n"))
        .unwrap_or_else(|| panic!("routine {id} not found in its file"));
    let rest = &text[start + 1..];
    let end = rest.find("\n  - id: ").map_or(rest.len(), |i| i + 1);
    &rest[..end]
}

/// Sample values for every placeholder of `template`: an entity with every
/// field the template reads, or plain text when it reads none.
fn sample_slots(template: &str) -> SlotValues {
    let mut fields: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for token in tokens(template).expect("template parses") {
        if let Token::Slot { name, field } = token {
            let entry = fields.entry(name).or_default();
            entry.extend(field);
        }
    }
    fields
        .into_iter()
        .map(|(name, fields)| {
            let value = if fields.is_empty() {
                SlotValue::Text("sample value/../?&=#".into())
            } else {
                SlotValue::Entity(Entity {
                    name: "Sample Name".into(),
                    app: "sample".into(),
                    kind: SlotType::Contact,
                    ids: fields
                        .iter()
                        .map(|f| (f.clone(), format!("S{}", f.len())))
                        .collect(),
                    resolved_by: ResolvedBy::Api,
                    last_used: None,
                })
            };
            (name, value)
        })
        .collect()
}

/// Every URL template of a map: its link templates and every `open` step.
fn url_templates(map: &AppMap) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = map
        .links
        .iter()
        .map(|l| (format!("link {}", l.name), l.url.clone()))
        .collect();
    for r in &map.routines {
        for s in steps(r) {
            if let StepAction::Open(url) = &s.action {
                out.push((format!("routine {}", r.id), url.clone()));
            }
        }
    }
    out
}

/// One `# trial-evidence:` line of a routine: a route that passed every run
/// of a real-app trial.
struct TrialEvidence {
    route: String,
}

/// Reads the `# trial-evidence: <date> route=<key> runs=<n> ok=<n>
/// results=<path>[,<path>]` lines of a routine's block. Each line must have
/// an ISO date, at least 3 runs, every run passing, and result files that
/// exist under `crates/reflex-trials/results/`. A malformed line fails.
fn trial_evidence(block: &str) -> Vec<TrialEvidence> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    block
        .lines()
        .filter_map(|l| l.trim().strip_prefix("# trial-evidence:"))
        .map(|line| {
            let mut parts = line.split_whitespace();
            let date = parts.next().unwrap_or_default();
            let ok_date = date.len() == 10
                && date.chars().enumerate().all(|(i, c)| {
                    if i == 4 || i == 7 {
                        c == '-'
                    } else {
                        c.is_ascii_digit()
                    }
                });
            assert!(ok_date, "trial evidence without a date: {line}");
            let fields: HashMap<&str, &str> = parts.filter_map(|p| p.split_once('=')).collect();
            let num = |k: &str| -> u32 {
                fields
                    .get(k)
                    .and_then(|v| v.parse().ok())
                    .unwrap_or_else(|| panic!("trial evidence without {k}: {line}"))
            };
            let (runs, ok) = (num("runs"), num("ok"));
            assert!(
                runs >= 3 && ok == runs,
                "trial evidence is not a clean 3+ runs: {line}"
            );
            let results = fields
                .get("results")
                .unwrap_or_else(|| panic!("trial evidence without results: {line}"));
            for path in results.split(',') {
                assert!(
                    path.starts_with("crates/reflex-trials/results/") && root.join(path).is_file(),
                    "trial result {path} not found"
                );
            }
            TrialEvidence {
                route: fields
                    .get("route")
                    .unwrap_or_else(|| panic!("trial evidence without route: {line}"))
                    .to_string(),
            }
        })
        .collect()
}

#[test]
fn every_map_loads_into_a_store_with_no_fatal_issue() {
    let store = SqliteStore::open_in_memory().unwrap();
    let report = store
        .load_dir_with_trust(&maps_dir(), Trust::Bundled)
        .unwrap();
    assert!(report.errors.is_empty(), "{:#?}", report.errors);
    let maps = maps();
    assert_eq!(report.files.len(), maps.len());
    assert_eq!(report.maps.len(), maps.len());
    let stored = store.all_routines(None).unwrap();
    assert_eq!(stored.len(), routines(&maps).len());
    // Bundled maps keep the status written in the file.
    for (_, r) in routines(&maps) {
        let s = stored.iter().find(|s| s.id == r.id).expect("stored");
        assert_eq!(s.status, r.status, "{}", r.id);
    }
    // The only warning allowed is a missing opposite.
    for w in &report.warnings {
        assert_eq!(w.message, "no opposite", "unexpected warning: {w}");
    }
}

#[test]
fn at_least_twenty_routines_outside_the_fixture() {
    let maps = maps();
    let real = routines(&maps)
        .into_iter()
        .filter(|(m, _)| !is_fixture(m))
        .count();
    assert!(real >= 20, "only {real} routines outside the fixture");
}

#[test]
fn every_routine_has_two_triggers_and_a_negative() {
    for (_, r) in routines(&maps()) {
        assert!(r.triggers.len() >= 2, "{}: fewer than two triggers", r.id);
        assert!(!r.negatives.is_empty(), "{}: no negative", r.id);
        assert!(r.valid_for.is_some(), "{}: no valid_for", r.id);
    }
}

#[test]
fn routine_ids_are_unique_and_prefixed_by_their_app() {
    let maps = maps();
    let mut seen = HashMap::new();
    for (m, r) in routines(&maps) {
        assert!(
            r.id.as_str().starts_with(&format!("{}.", m.app)),
            "{} is not prefixed by {}",
            r.id,
            m.app
        );
        assert_eq!(
            r.valid_for.as_ref().map(|v| v.app.as_str()),
            Some(m.app.as_str()),
            "{}: valid_for names another app",
            r.id
        );
        assert!(
            seen.insert(r.id.clone(), ()).is_none(),
            "duplicate {}",
            r.id
        );
    }
}

#[test]
fn opposites_exist_and_are_mutual() {
    let maps = maps();
    let all = routines(&maps);
    let owner = |phrase: &str| -> Vec<&Routine> {
        all.iter()
            .filter(|(_, r)| r.triggers.iter().any(|t| norm(t) == norm(phrase)))
            .map(|(_, r)| *r)
            .collect()
    };
    for (m, r) in &all {
        for opposite in &r.opposites {
            let owners = owner(opposite);
            assert_eq!(
                owners.len(),
                1,
                "{}: opposite {opposite:?} must be the trigger of exactly one routine",
                r.id
            );
            let other = owners[0];
            assert_ne!(other.id, r.id, "{}: its own opposite", r.id);
            assert_eq!(
                other.valid_for.as_ref().map(|v| &v.app),
                Some(&m.app),
                "{}: opposite in another app",
                r.id
            );
            let back = other
                .opposites
                .iter()
                .any(|o| r.triggers.iter().any(|t| norm(t) == norm(o)));
            assert!(back, "{} names {} as opposite, not mutual", r.id, other.id);
        }
    }
}

#[test]
fn irreversible_means_risk_labelled_and_the_other_way_round() {
    for (_, r) in routines(&maps()) {
        assert_eq!(
            !r.reversible,
            has_risk(r),
            "{}: reversible is {} but a risk label is {}",
            r.id,
            r.reversible,
            if has_risk(r) { "present" } else { "absent" }
        );
        let name = r.id.as_str().rsplit('.').next().unwrap_or_default();
        if IRREVERSIBLE_WORDS.iter().any(|w| name.contains(w)) {
            assert!(!r.reversible, "{} names an irreversible action", r.id);
        }
    }
}

#[test]
fn active_routines_have_no_debt() {
    for (_, r) in routines(&maps()) {
        if r.status == Status::Active {
            let debt = r.debt();
            assert_eq!(
                (debt.unchecked, debt.model_checked),
                (0, 0),
                "{}: active with unchecked steps",
                r.id
            );
        }
    }
}

#[test]
fn every_fixture_routine_is_active_and_fully_checked() {
    let maps = maps();
    let fixture: Vec<_> = routines(&maps)
        .into_iter()
        .filter(|(m, _)| is_fixture(m))
        .collect();
    assert!(fixture.len() >= 10);
    for (_, r) in fixture {
        assert_eq!(r.status, Status::Active, "{}", r.id);
        assert_eq!(r.debt().unchecked, 0, "{}", r.id);
    }
}

#[test]
fn real_app_routines_that_need_the_ui_are_shadow_and_say_so() {
    for (_, text, map) in maps() {
        if is_fixture(&map) {
            continue;
        }
        for r in &map.routines {
            if !r.reversible {
                assert_eq!(r.status, Status::Shadow, "{} must be shadow", r.id);
            }
            if depends_on_ui(r) && r.status != Status::Shadow {
                // The one exception: every route passed a real-app trial,
                // recorded in the map (see `trial_evidence`).
                let evidence = trial_evidence(block(&text, r.id.as_str()));
                for i in 0..r.routes.len() {
                    let key = r.route_key(i).expect("route exists");
                    assert!(
                        evidence.iter().any(|e| e.route == key),
                        "{} is active with UI route {key} and no trial evidence for it",
                        r.id
                    );
                }
            }
            if r.status == Status::Shadow {
                assert!(
                    block(&text, r.id.as_str()).contains("# unverified: needs a live check"),
                    "{}: shadow without an `# unverified: needs a live check` comment",
                    r.id
                );
            }
        }
    }
}

#[test]
fn every_url_template_renders_with_sample_values() {
    for (_, _, map) in maps() {
        for (what, template) in url_templates(&map) {
            let slots = sample_slots(&template);
            let url = render_url(&template, &slots).unwrap_or_else(|e| {
                panic!("{}: {what}: {template:?} does not render: {e}", map.app)
            });
            assert!(!url.contains(['{', '}', ' ']), "{what}: {url}");
            let scheme = template.split_once(':').map(|(s, _)| s).unwrap_or_default();
            assert!(
                scheme == "file" || map.url_schemes.iter().any(|s| s == scheme),
                "{}: {what} uses scheme {scheme:?}, not in url_schemes",
                map.app
            );
            // A slot value can never leave the query or the path it sits in.
            if !slots.is_empty() {
                assert!(!url.contains("/../"), "{what}: {url}");
            }
        }
    }
}

#[test]
fn triggers_are_unique_and_never_negatives_of_their_own_routine() {
    let maps = maps();
    let mut owner: HashMap<String, String> = HashMap::new();
    for (_, r) in routines(&maps) {
        for t in &r.triggers {
            let key = norm(t);
            if let Some(prev) = owner.insert(key.clone(), r.id.to_string()) {
                panic!("trigger {key:?} is shared by {prev} and {}", r.id);
            }
            assert!(
                !r.negatives.iter().any(|n| norm(n) == key),
                "{}: {t:?} is both a trigger and a negative",
                r.id
            );
        }
    }
}

#[test]
fn no_routine_targets_a_secure_field() {
    // What a routine does and checks, not the phrases that must not match
    // it: a negative such as "show my passwords" is fine.
    for (_, r) in routines(&maps()) {
        let acts = format!("{:?} {:?}", steps(r), r.goal).to_lowercase();
        for word in ["password", "passcode", "secure", "keychain"] {
            assert!(!acts.contains(word), "{} acts on {word:?}", r.id);
        }
    }
}

#[test]
fn print_summary_table() {
    let maps = maps();
    println!(
        "\n{:<34} {:>4} {:>4} {:<8} {:<6} {:<5} {:<14} verified",
        "routine", "trig", "neg", "top rung", "status", "rev", "risk"
    );
    let (mut active, mut shadow) = (0, 0);
    for (m, r) in routines(&maps) {
        let top = r
            .routes_by_rung()
            .first()
            .map(|route| format!("{:?}", route.rung()))
            .unwrap_or_default();
        let risks: Vec<String> = steps(r).into_iter().filter_map(|s| s.risk).collect();
        let verified = if is_fixture(m) {
            "e2e fixture"
        } else if r.status == Status::Active && depends_on_ui(r) {
            "real trial"
        } else if r.status == Status::Active {
            "docs"
        } else {
            "no"
        };
        match r.status {
            Status::Active => active += 1,
            _ => shadow += 1,
        }
        println!(
            "{:<34} {:>4} {:>4} {:<8} {:<6} {:<5} {:<14} {verified}",
            r.id.as_str(),
            r.triggers.len(),
            r.negatives.len(),
            top,
            format!("{:?}", r.status).to_lowercase(),
            r.reversible,
            if risks.is_empty() {
                "-".to_owned()
            } else {
                risks.join(",")
            },
        );
    }
    println!(
        "{} maps, {} routines ({} outside the fixture): {active} active, {shadow} shadow",
        maps.len(),
        routines(&maps).len(),
        routines(&maps)
            .iter()
            .filter(|(m, _)| !is_fixture(m))
            .count()
    );
}

#[test]
fn every_routine_has_a_goal_and_a_verb_frame() {
    for (_, r) in routines(&maps()) {
        let goal = r
            .goal_predicate()
            .unwrap_or_else(|| panic!("{}: no goal", r.id));
        goal.unwrap_or_else(|e| panic!("{}: goal does not parse: {e}", r.id));
        let verb = r
            .verb
            .as_deref()
            .unwrap_or_else(|| panic!("{}: no verb", r.id));
        assert!(
            VERBS.contains(&verb),
            "{}: verb {verb:?} is not a frame",
            r.id
        );
        if IRREVERSIBLE_VERBS.contains(&verb) {
            assert!(!r.reversible, "{}: the {verb} frame is irreversible", r.id);
        }
    }
}

#[test]
fn every_open_app_routine_is_a_direct_launch() {
    // A map may leave "open <app>" to the routines the store generates for
    // installed apps; a hand-written one must be the same direct launch.
    let mut seen = 0;
    for (_, _, map) in maps() {
        let id = format!("{}.open", map.app);
        let Some(r) = map.routines.iter().find(|r| r.id.as_str() == id) else {
            continue;
        };
        seen += 1;
        assert_eq!(r.verb.as_deref(), Some("open"), "{id}");
        assert_eq!(
            r.goal.as_deref(),
            Some(format!("frontmost({})", map.app).as_str()),
            "{id}"
        );
        assert_eq!(r.routes.len(), 1, "{id}: one route, the launch");
        let steps = r.routes[0].steps();
        let launches_bundle = matches!(
            steps.as_slice(),
            [only] if only.action == StepAction::Launch(map.bundle_id.clone())
        );
        assert!(
            launches_bundle,
            "{id}: must be one launch of {}",
            map.bundle_id
        );
    }
    assert!(seen > 0);
}

#[test]
fn new_note_steps_are_never_skipped() {
    // The step that creates a note runs even when its check already holds,
    // or the typing that follows would land in an existing note.
    let mut seen = 0;
    for (_, r) in routines(&maps()) {
        if !r.id.as_str().contains("new_note") {
            continue;
        }
        for route in &r.routes {
            let steps = route.steps();
            match steps
                .iter()
                .position(|s| matches!(s.action, StepAction::Type(_)))
            {
                Some(typing) => assert!(
                    typing > 0 && steps[typing - 1].always,
                    "{}: the step before the typing lacks always",
                    r.id
                ),
                // An empty new note: its creating step is the last one.
                None => assert!(
                    steps.last().is_some_and(|s| s.always),
                    "{}: creating step lacks always",
                    r.id
                ),
            }
            seen += 1;
        }
    }
    assert!(seen > 0);
}

#[test]
fn no_route_starts_with_a_step_its_own_deep_link_makes_redundant() {
    for (_, r) in routines(&maps()) {
        for route in &r.routes {
            let steps = route.steps();
            let Some(first_open) = steps
                .iter()
                .position(|s| matches!(s.action, StepAction::Open(_)))
            else {
                continue;
            };
            assert!(
                !steps[..first_open]
                    .iter()
                    .any(|s| matches!(s.action, StepAction::Launch(_))),
                "{}: a launch before a deep link that opens the app anyway",
                r.id
            );
        }
    }
}

#[test]
fn every_trial_evidence_line_is_well_formed_and_cites_existing_results() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut lines = 0;
    for (path, text, map) in maps() {
        for r in &map.routines {
            // Panics on a malformed line or a missing result file.
            for e in trial_evidence(block(&text, r.id.as_str())) {
                assert!(
                    (0..r.routes.len())
                        .any(|i| r.route_key(i).as_deref() == Some(e.route.as_str())),
                    "{}: trial evidence for route {} that the routine does not have",
                    r.id,
                    e.route
                );
                lines += 1;
            }
        }
        // Any result file a map names anywhere, comments included, exists.
        for (i, _) in text.match_indices("crates/reflex-trials/results/") {
            let rest = &text[i..];
            let end = rest
                .find(|c: char| c.is_whitespace() || c == ',' || c == ')')
                .unwrap_or(rest.len());
            let cited = &rest[..end];
            assert!(
                root.join(cited).is_file(),
                "{} cites {cited}, which does not exist",
                path.display()
            );
        }
        // Produced by a stale binary and deleted.
        assert!(!text.contains("act-recheck.json"), "{}", path.display());
    }
    assert!(lines > 0);
}

#[test]
fn every_goal_and_check_parses_and_renders_with_sample_values() {
    for (_, r) in routines(&maps()) {
        let texts = r
            .goal
            .iter()
            .cloned()
            .chain(steps(r).into_iter().filter_map(|s| s.expect));
        for text in texts {
            let predicate: Predicate = text
                .parse()
                .unwrap_or_else(|e| panic!("{}: {text:?} does not parse: {e}", r.id));
            predicate
                .render(&sample_slots(&text))
                .unwrap_or_else(|e| panic!("{}: {text:?} does not render: {e}", r.id));
        }
    }
}

/// The bundled phrase file, `maps/phrases.yaml` (D39). Not an app map.
const PHRASES_FILE: &str = "phrases.yaml";

#[test]
fn the_bundled_phrase_file_parses_and_names_bundled_routines() {
    let text = std::fs::read_to_string(maps_dir().join(PHRASES_FILE)).expect("maps/phrases.yaml");
    let entries = reflex_store::parse_phrase_file(&text)
        .unwrap_or_else(|e| panic!("maps/phrases.yaml does not load: {e}"));
    let all = maps();
    let all_routines = routines(&all);
    for e in &entries {
        if e.routine == reflex_store::APP_PATTERN {
            continue;
        }
        let routine = all_routines
            .iter()
            .find(|(_, r)| r.id.as_str() == e.routine)
            .unwrap_or_else(|| panic!("{:?}: no bundled routine {:?}", e.phrase, e.routine));
        assert!(
            routine.1.reversible,
            "{:?} is for an irreversible routine",
            e.phrase
        );
    }
}

#[test]
fn discord_send_checks_the_recipient_before_any_text_and_asks_before_sending() {
    let maps = maps();
    let (_, r) = routines(&maps)
        .into_iter()
        .find(|(_, r)| r.id.as_str() == "discord.send_dm")
        .expect("discord.send_dm");
    assert!(!r.reversible);
    for route in &r.routes {
        let steps = route.steps();
        let text = steps
            .iter()
            .position(|s| s.action == StepAction::Type("{text}".into()))
            .expect("a step types the text");
        let before = steps[text - 1].expect.as_deref().unwrap_or_default();
        assert!(
            before.contains("window.title == \"{person.title} - Discord\"")
                && before.contains("window.title == \"@{person.title} - Discord\"")
                && before.contains("focused.value == \"\""),
            "the recipient is not checked exactly, or a leftover draft is not refused, before the text: {before}"
        );
        let last = steps.last().expect("steps");
        assert_eq!(
            last.risk.as_deref(),
            Some("send"),
            "the send step lacks risk"
        );
    }
}

#[test]
fn discord_recipients_come_only_from_the_users_list_and_are_checked_exactly() {
    let maps = maps();
    let title = "(window.title == \"{person.title} - Discord\" || window.title == \"@{person.title} - Discord\")";
    for id in ["discord.open_dm", "discord.send_dm"] {
        let (_, r) = routines(&maps)
            .into_iter()
            .find(|(_, r)| r.id.as_str() == id)
            .unwrap_or_else(|| panic!("{id}"));
        assert_eq!(r.status, Status::Shadow, "{id}");
        let person = &r.slots["person"];
        assert_eq!(person.ty, SlotType::Contact, "{id}");
        assert_eq!(person.resolve, reflex_types::Resolve::EntityCache, "{id}");
        assert_eq!(person.app.as_ref().map(|a| a.as_str()), Some("discord"));
        let goal = r.goal.as_deref().unwrap_or_default();
        assert!(goal.starts_with(title), "{id} goal: {goal}");
        assert!(!goal.contains("{person}"), "{id} goal: {goal}");
        for route in &r.routes {
            let steps = route.steps();
            // The switcher gets the exact title, never the spoken name.
            assert!(steps
                .iter()
                .any(|s| s.action == StepAction::Type("{person.title}".into())));
            assert!(!steps
                .iter()
                .any(|s| s.action == StepAction::Type("{person}".into())));
            let ret = steps
                .iter()
                .position(|s| s.action == StepAction::Press("return".into()))
                .expect("return after the name");
            let check = steps[ret].expect.as_deref().unwrap_or_default();
            assert!(check.starts_with(title), "{id}: {check}");
            for s in &steps {
                let e = s.expect.as_deref().unwrap_or_default();
                assert!(
                    !e.contains("{person}"),
                    "{id}: a check on the spoken name: {e}"
                );
                // Role-bound focus checks only.
                if e.contains("focused(") {
                    assert!(
                        e.contains("focused(role=TextField)")
                            || e.contains("focused(role=TextArea)"),
                        "{id}: {e}"
                    );
                }
            }
        }
    }
}
