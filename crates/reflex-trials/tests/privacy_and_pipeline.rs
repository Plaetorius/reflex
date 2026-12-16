//! Default tests: no real app, no permission, no network.
//!
//! - The shape dump, the tree statistics and a whole saved observation of a
//!   tree full of titles, values, descriptions and a window title contain
//!   none of that text and no absolute path.
//! - Every trial file loads with reflex-store's parser with no fatal issue.
//! - One trial runs end to end through the real `Executor`, `WordGate` and
//!   `EventChecker` in dry run on the headless fixture, and its saved
//!   result holds no on-screen text.

use fixture_app::FixtureWorld;
use reflex_act::{Executor, ManualKillSwitch, MemoryRecorder};
use reflex_ax::EventChecker;
use reflex_gate::WordGate;
use reflex_trials::apps;
use reflex_trials::confirm::TrialConfirmer;
use reflex_trials::observe::{observe, Caps, ObserveConfig};
use reflex_trials::shape::{shape_dump, TreeStats};
use reflex_trials::trials::{self, run_once, summarize, RunSpec, TRIALS};
use reflex_types::{AppId, AxError, AxEvent, AxNode, AxSource, AxTree, ExecMode};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::time::Duration;

/// On-screen texts a real app could show. Each word of six letters or
/// more is distinctive, so finding one anywhere in output is a leak.
const SECRETS: [&str; 6] = [
    "Zorblat appointment",
    "quuxbank passhint",
    "Frobnicated folderly",
    "glorpbody notetext",
    "Wibbletitle notename",
    "Homebase",
];

fn node(role: &str, title: Option<&str>, value: Option<&str>) -> AxNode {
    let mut n = AxNode::new(role);
    n.title = title.map(str::to_owned);
    n.value = value.map(str::to_owned);
    n
}

fn private_tree() -> AxTree {
    let mut area = node("TextArea", None, Some(SECRETS[3]));
    area.focused = true;
    area.description = Some(SECRETS[1].into());
    let mut row = node("Row", Some(SECRETS[0]), None);
    row.children = vec![node("StaticText", None, Some(SECRETS[2]))];
    let mut item = node("MenuItem", Some(SECRETS[5]), None);
    item.identifier = Some(format!("merge-calendar-with-{}", SECRETS[5]));
    let mut quoted = node("Button", Some("x"), None);
    quoted.identifier = Some(SECRETS[0].replace(' ', "-"));
    let mut window = node("Window", Some(SECRETS[4]), None);
    window.children = vec![row, area, item, quoted];
    let mut root = node("Application", Some("App"), None);
    root.children = vec![window];
    let mut tree: AxTree =
        serde_json::from_str(r#"{"app":"com.example.private","root":{"role":"Application"}}"#)
            .unwrap();
    tree.window_title = Some(SECRETS[4].into());
    tree.root = root;
    tree
}

fn assert_clean(text: &str) {
    for s in SECRETS {
        assert!(!text.contains(s), "leaked {s:?} in {text}");
        for word in s.split(' ').filter(|w| w.len() >= 6) {
            assert!(!text.contains(word), "leaked {word:?} in {text}");
        }
    }
    assert!(!text.contains(&format!("/{}/", "Users")));
}

#[test]
fn the_shape_dump_holds_no_title_value_or_window_title() {
    let tree = private_tree();
    let dump = shape_dump(&tree, 100, 10);
    assert_clean(&dump);
    assert!(dump.contains("TextArea"));
    assert!(dump.contains("title=yes(9-32)"));
    assert!(dump.contains("window_title=present"));
    let stats = serde_json::to_string(&TreeStats::of(&tree)).unwrap();
    assert_clean(&stats);
}

struct Fake(AxTree);

impl AxSource for Fake {
    fn trusted(&self) -> bool {
        true
    }
    fn frontmost(&self) -> Result<AppId, AxError> {
        Ok(self.0.app.clone())
    }
    fn snapshot(&self, _app: &AppId) -> Result<AxTree, AxError> {
        Ok(self.0.clone())
    }
    fn subscribe(&self, _app: &AppId) -> Result<Receiver<AxEvent>, AxError> {
        let (_tx, rx) = mpsc::channel();
        Ok(rx)
    }
}

#[test]
fn a_saved_observation_holds_no_user_text_and_no_absolute_path() {
    let source = Fake(private_tree());
    let config = ObserveConfig {
        snapshots: 3,
        idle: Duration::from_millis(20),
        probes: apps::NOTES.probes.to_vec(),
        caps: Caps {
            max_nodes: 3000,
            max_depth: 40,
            budget: Duration::from_secs(2),
        },
        interval: Duration::ZERO,
    };
    let obs = observe(&source, "notes", "com.apple.Notes", &"x".into(), &config);
    assert_eq!(obs.nodes_seq, vec![7, 7, 7]);
    assert!(obs.probes.iter().any(|p| p.outcome == Some(true)));
    let json = serde_json::to_string_pretty(&obs).unwrap();
    assert_clean(&json);
    assert!(reflex_trials::report::publishable(&json).is_none());
    let table = reflex_trials::report::observe_table(std::slice::from_ref(&obs))
        + &reflex_trials::report::observe_details(&obs);
    assert_clean(&table);
}

#[test]
fn every_trial_file_loads_without_a_fatal_issue() {
    for t in TRIALS {
        let (routines, _) = trials::load(&t).unwrap();
        assert!(!routines.is_empty(), "{}", t.file);
        for r in &routines {
            assert!(r.validate().iter().all(|i| !i.fatal), "{}", r.id);
            assert!(r.routes.iter().flat_map(|x| x.steps()).all(|s| {
                !matches!(
                    s.action,
                    reflex_types::StepAction::Click(_) | reflex_types::StepAction::Quit(_)
                )
            }));
        }
    }
}

#[test]
fn a_trial_runs_through_the_real_executor_in_dry_run() {
    let world = Arc::new(FixtureWorld::new());
    let source: Arc<dyn AxSource> = world.clone();
    let confirmer = Arc::new(TrialConfirmer::declining());
    let exec = Executor::builder(
        world.clone(),
        source.clone(),
        Arc::new(EventChecker::new(source.clone())),
        Arc::new(WordGate::new()),
        confirmer.clone(),
        Arc::new(ManualKillSwitch::new()),
    )
    .mode(ExecMode::DryRun)
    .recorder(Arc::new(MemoryRecorder::new()))
    .build();
    let trial = trials::trial_for("fixture").unwrap();
    let (routines, _) = trials::load(&trial).unwrap();
    let mut runs = Vec::new();
    for route in 0..routines[0].routes.len() {
        runs.push(run_once(
            &exec,
            &*source,
            &confirmer,
            &RunSpec {
                trial: &trial,
                routine: &routines[0],
                route,
                run: 1,
                app: "fixture".into(),
                front_before: None,
                extras: Default::default(),
                slots: Vec::new(),
                guard: true,
            },
        ));
    }
    assert!(runs.iter().all(|r| r.status == "dry_run"), "{runs:?}");
    assert!(world.action_log().is_empty(), "dry run delivered input");
    let rows = summarize(&runs);
    assert_eq!(rows.len(), 2);
    let json = serde_json::to_string(&(&rows, &runs)).unwrap();
    for c in fixture_app::CONTACTS {
        assert!(!json.contains(c.name));
    }
    assert!(trials::act_table(&rows).contains("dryrun"));
}
