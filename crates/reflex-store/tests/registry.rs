//! The offline parts of the route registry: re-verification on app
//! update, the verifier, and mining from URL schemes and landmarks.

use reflex_store::{
    menu_routines_with_skipped, mine_landmarks, mine_url_schemes, InstalledApp, MinedKind,
    SqliteStore, Startup, Unverified, Verification, VerifierSwitch, VerifyError, VerifyResult,
    VerifyWorld, WorldKind, MINED_RISK,
};
use reflex_types::{
    AppId, AxNode, AxTree, MenuItem, Predicate, Route, Routine, RoutineId, SlotValue, SlotValues,
    Source, Status, StepAction, Store,
};
use std::cell::Cell;

fn notes() -> InstalledApp {
    InstalledApp {
        name: "Notes".into(),
        bundle_id: "com.example.Notes".into(),
        path: Default::default(),
    }
}

fn store() -> SqliteStore {
    let s = SqliteStore::open_in_memory().unwrap();
    s.load_at_start(&Startup {
        installed_apps: vec![notes()],
        ..Startup::default()
    })
    .unwrap();
    s
}

fn item(path: &[&str], shortcut: Option<&str>) -> MenuItem {
    MenuItem {
        path: path.iter().map(|p| (*p).to_owned()).collect(),
        shortcut: shortcut.map(str::to_owned),
        enabled: true,
    }
}

fn status_of(s: &SqliteStore, id: &str) -> Option<Status> {
    s.all_routines(None)
        .unwrap()
        .into_iter()
        .find(|r| r.id.as_str() == id)
        .map(|r| r.status)
}

const NOTE: &str = "menu.com.example.notes.file.new_note";

#[test]
fn a_menu_scan_of_another_version_is_shadow_until_scanned_again() {
    let s = store();
    let scan = menu_routines_with_skipped(&notes(), &[item(&["File", "New Note"], Some("cmd+n"))]);
    s.add_menu_scan("com.example.Notes", "v1", &scan).unwrap();
    assert_eq!(status_of(&s, NOTE), Some(Status::Active));
    // The same version: nothing changes.
    let same = s.note_app_version("com.example.Notes", "v1").unwrap();
    assert!(!same.changed() && same.unverified.is_empty());
    assert_eq!(status_of(&s, NOTE), Some(Status::Active));
    // An update: the scan's routines, standard ones included, are shadow.
    let up = s.note_app_version("com.example.Notes", "v2").unwrap();
    assert!(up.changed());
    assert_eq!(up.previous.as_deref(), Some("v1"));
    assert!(up.unverified.iter().any(|(id, why)| id.as_str() == NOTE
        && *why
            == Unverified::MenuScan {
                scanned: "v1".into(),
                current: "v2".into()
            }));
    assert!(up
        .unverified
        .iter()
        .any(|(id, _)| id.as_str() == "menu.com.example.notes.standard.minimize"));
    assert_eq!(status_of(&s, NOTE), Some(Status::Shadow));
    assert!(s
        .all_routines(Some(Status::Active))
        .unwrap()
        .iter()
        .all(|r| !r.id.as_str().starts_with("menu.com.example.notes.")));
    // Other apps' routines are untouched.
    assert_eq!(status_of(&s, "system.volume_up"), Some(Status::Active));
    // A scan of the new version lifts it.
    s.add_menu_scan("com.example.Notes", "v2", &scan).unwrap();
    assert_eq!(status_of(&s, NOTE), Some(Status::Active));
    assert!(s.unverified_routines().unwrap().is_empty());
}

fn record(id: &str, world: WorldKind, version: &str, result: VerifyResult) -> Verification {
    Verification {
        routine: RoutineId::from(id),
        route_key: "ui#0".into(),
        world,
        bundle_id: Some("dev.reflex.fixture".into()),
        app_version: Some(version.into()),
        result,
        verified_ms: 1,
        done_ms: None,
    }
}

const SEARCH: &str = "fixture.search_contacts";

#[test]
fn a_route_verified_live_on_another_version_or_failing_is_shadow() {
    let s = store();
    assert_eq!(status_of(&s, SEARCH), Some(Status::Active));
    s.record_verification(&record(SEARCH, WorldKind::Live, "1", VerifyResult::Pass))
        .unwrap();
    s.note_app_version("dev.reflex.fixture", "1").unwrap();
    assert_eq!(status_of(&s, SEARCH), Some(Status::Active));
    // The app updates: never silently active.
    let up = s.note_app_version("dev.reflex.fixture", "2").unwrap();
    assert!(up.unverified.iter().any(|(id, why)| id.as_str() == SEARCH
        && matches!(why, Unverified::OtherVersion { verified, current, .. }
            if verified == "1" && current == "2")));
    assert_eq!(status_of(&s, SEARCH), Some(Status::Shadow));
    let one = s.routine(&RoutineId::from(SEARCH)).unwrap();
    assert!(one.is_none_or(|r| r.status != Status::Active));
    // A fake pass proves nothing about the real app.
    s.record_verification(&record(SEARCH, WorldKind::Fake, "2", VerifyResult::Pass))
        .unwrap();
    assert_eq!(status_of(&s, SEARCH), Some(Status::Shadow));
    // A live pass on the new version lifts it; a live failure lowers it.
    s.record_verification(&record(SEARCH, WorldKind::Live, "2", VerifyResult::Pass))
        .unwrap();
    assert_eq!(status_of(&s, SEARCH), Some(Status::Active));
    s.record_verification(&record(
        SEARCH,
        WorldKind::Live,
        "2",
        VerifyResult::Fail("goal does not hold".into()),
    ))
    .unwrap();
    assert_eq!(status_of(&s, SEARCH), Some(Status::Shadow));
    assert!(s
        .unverified_routines()
        .unwrap()
        .iter()
        .any(|(id, why)| id.as_str() == SEARCH && matches!(why, Unverified::Failed { .. })));
}

fn record_without_version(id: &str, result: VerifyResult) -> Verification {
    Verification {
        app_version: None,
        ..record(id, WorldKind::Live, "", result)
    }
}

#[test]
fn a_failed_live_verification_gates_with_no_version_noted() {
    let s = store();
    assert!(s.app_version("dev.reflex.fixture").unwrap().is_none());
    s.record_verification(&record(
        SEARCH,
        WorldKind::Live,
        "1",
        VerifyResult::Fail("goal does not hold".into()),
    ))
    .unwrap();
    assert_eq!(status_of(&s, SEARCH), Some(Status::Shadow));
    assert!(s
        .unverified_routines()
        .unwrap()
        .iter()
        .any(|(id, why)| id.as_str() == SEARCH && matches!(why, Unverified::Failed { .. })));
    // An unchecked live record is no pass either.
    s.record_verification(&record(
        SEARCH,
        WorldKind::Live,
        "1",
        VerifyResult::Unchecked("the world cannot tell".into()),
    ))
    .unwrap();
    assert_eq!(status_of(&s, SEARCH), Some(Status::Shadow));
}

#[test]
fn a_live_pass_without_a_version_is_unverified_once_the_version_is_known() {
    let s = store();
    s.record_verification(&record_without_version(SEARCH, VerifyResult::Pass))
        .unwrap();
    // Neither version known: the pass counts.
    assert_eq!(status_of(&s, SEARCH), Some(Status::Active));
    s.note_app_version("dev.reflex.fixture", "2").unwrap();
    assert_eq!(status_of(&s, SEARCH), Some(Status::Shadow));
    assert!(s
        .unverified_routines()
        .unwrap()
        .iter()
        .any(|(id, why)| id.as_str() == SEARCH
            && *why
                == Unverified::VersionUnknown {
                    route_key: "ui#0".into(),
                    verified: None,
                    current: Some("2".into()),
                }));
}

#[test]
fn a_live_pass_on_a_version_while_none_is_noted_is_unverified() {
    let s = store();
    s.record_verification(&record(SEARCH, WorldKind::Live, "1", VerifyResult::Pass))
        .unwrap();
    assert_eq!(status_of(&s, SEARCH), Some(Status::Shadow));
    assert!(s
        .unverified_routines()
        .unwrap()
        .iter()
        .any(|(id, why)| id.as_str() == SEARCH
            && *why
                == Unverified::VersionUnknown {
                    route_key: "ui#0".into(),
                    verified: Some("1".into()),
                    current: None,
                }));
    // Noting the same version lifts it.
    s.note_app_version("dev.reflex.fixture", "1").unwrap();
    assert_eq!(status_of(&s, SEARCH), Some(Status::Active));
}

/// Kept as before, on purpose: routines with no recorded version (the
/// bundled maps, which have no scan and no live record) are never gated,
/// noted version or not; and a menu scan is compared only once the app's
/// version is noted (the app does not note versions yet).
#[test]
fn routines_without_a_recorded_version_stay_as_they_are() {
    let s = store();
    let active_before: Vec<RoutineId> = s
        .all_routines(Some(Status::Active))
        .unwrap()
        .into_iter()
        .map(|r| r.id)
        .collect();
    assert!(active_before.iter().any(|id| id.as_str() == SEARCH));
    s.note_app_version("dev.reflex.fixture", "9").unwrap();
    s.note_app_version("com.apple.Notes", "9").unwrap();
    let active_after: Vec<RoutineId> = s
        .all_routines(Some(Status::Active))
        .unwrap()
        .into_iter()
        .map(|r| r.id)
        .collect();
    assert_eq!(active_before, active_after);
    // A scan with no noted version for its app: not gated.
    let scan = menu_routines_with_skipped(&notes(), &[item(&["File", "New Note"], Some("cmd+n"))]);
    s.add_menu_scan("com.example.Notes", "v1", &scan).unwrap();
    assert_eq!(status_of(&s, NOTE), Some(Status::Active));
}

/// A scripted world: the route "runs" by setting the tree it returns.
struct World {
    kind: WorldKind,
    runs: Cell<usize>,
    run: Result<(), String>,
    tree: AxNode,
    front: bool,
}

impl World {
    fn fake(tree: AxNode) -> Self {
        World {
            kind: WorldKind::Fake,
            runs: Cell::new(0),
            run: Ok(()),
            tree,
            front: true,
        }
    }
}

impl VerifyWorld for World {
    fn kind(&self) -> WorldKind {
        self.kind
    }
    fn app_version(&self, _: &str) -> Option<String> {
        Some("7.0".into())
    }
    fn run_route(&self, _: &Routine, _: usize, _: &SlotValues) -> Result<(), String> {
        self.runs.set(self.runs.get() + 1);
        self.run.clone()
    }
    fn holds(&self, p: &Predicate, _: Option<&AppId>) -> Option<bool> {
        match p {
            Predicate::Frontmost(_) => Some(self.front),
            Predicate::Value { target, op, text } => self
                .tree
                .find(target)
                .and_then(|n| n.value.as_deref())
                .map(|v| op.test(v, text)),
            _ => None,
        }
    }
}

fn search_box(value: &str) -> AxNode {
    let mut field = AxNode::new("SearchField");
    field.identifier = Some("search".into());
    field.value = Some(value.into());
    let mut root = AxNode::new("Application");
    root.children.push(field);
    root
}

fn query(q: &str) -> SlotValues {
    let mut slots = SlotValues::new();
    slots.insert("query".into(), SlotValue::Text(q.into()));
    slots
}

#[test]
fn the_verifier_checks_the_goal_in_a_fake_world_and_stores_the_record() {
    let s = store();
    let id = RoutineId::from(SEARCH);
    let world = World::fake(search_box("jack"));
    let v = s
        .verify_route(&world, &id, 0, &query("jack"), VerifierSwitch::default())
        .unwrap();
    assert_eq!(v.result, VerifyResult::Pass, "{v:?}");
    assert_eq!(v.world, WorldKind::Fake);
    assert_eq!(v.bundle_id.as_deref(), Some("dev.reflex.fixture"));
    assert_eq!(v.app_version.as_deref(), Some("7.0"));
    assert!(v.done_ms.is_some() && v.verified_ms > 0);
    // Another value: the goal does not hold.
    let v = s
        .verify_route(&world, &id, 0, &query("jill"), VerifierSwitch::default())
        .unwrap();
    assert!(matches!(v.result, VerifyResult::Fail(_)), "{v:?}");
    // The last record of the world is stored next to the route.
    let stored = s.verifications(&id).unwrap();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].route_key, v.route_key);
    assert!(matches!(stored[0].result, VerifyResult::Fail(_)));
    // A route that does not run fails; no route is an error.
    let broken = World {
        run: Err("no such element".into()),
        ..World::fake(search_box("jack"))
    };
    let v = s
        .verify_route(&broken, &id, 0, &query("jack"), VerifierSwitch::default())
        .unwrap();
    assert_eq!(v.result, VerifyResult::Fail("no such element".into()));
    assert!(matches!(
        s.verify_route(&world, &id, 9, &query("jack"), VerifierSwitch::default()),
        Err(VerifyError::NoRoute(9))
    ));
    // A fake failure never lowers an active routine.
    assert_eq!(status_of(&s, SEARCH), Some(Status::Active));
}

#[test]
fn the_live_verifier_is_an_entry_point_behind_a_switch() {
    let s = store();
    let id = RoutineId::from(SEARCH);
    let live = World {
        kind: WorldKind::Live,
        ..World::fake(search_box("jack"))
    };
    let off = s.verify_route(&live, &id, 0, &query("jack"), VerifierSwitch::default());
    assert!(matches!(off, Err(VerifyError::LiveNotAllowed)), "{off:?}");
    assert_eq!(live.runs.get(), 0);
    assert!(s.verifications(&id).unwrap().is_empty());
    // Switched on, a step that declares a risk is still never fired.
    let risky = s
        .all_routines(None)
        .unwrap()
        .into_iter()
        .find(|r| r.id.as_str() == "window.close")
        .unwrap();
    let err = reflex_store::verify_route(
        &live,
        &risky,
        0,
        &SlotValues::new(),
        VerifierSwitch { live: true },
        None,
    );
    assert!(matches!(err, Err(VerifyError::LiveRisk(_))), "{err:?}");
    assert_eq!(live.runs.get(), 0);
}

#[test]
fn a_routine_with_no_goal_is_unchecked_and_nothing_runs() {
    let s = store();
    let world = World::fake(AxNode::new("Application"));
    let v = s
        .verify_route(
            &world,
            &RoutineId::from("system.volume_up"),
            0,
            &SlotValues::new(),
            VerifierSwitch::default(),
        )
        .unwrap();
    assert!(matches!(v.result, VerifyResult::Unchecked(_)), "{v:?}");
    assert_eq!(world.runs.get(), 0);
}

fn example() -> InstalledApp {
    InstalledApp {
        name: "Example Pad".into(),
        bundle_id: "com.example.Pad".into(),
        path: Default::default(),
    }
}

#[test]
fn url_schemes_become_shadow_community_candidates_that_widen_nothing() {
    let s = store();
    let schemes: Vec<String> = [
        "examplepad",
        "HTTPS",
        "bad scheme",
        "examplepad",
        "x-pad+v1",
    ]
    .iter()
    .map(|x| (*x).to_owned())
    .collect();
    let mined = mine_url_schemes(&example(), &schemes);
    let ids: Vec<&str> = mined.routines.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(
        ids,
        vec![
            "mined.com.example.pad.scheme.examplepad",
            "mined.com.example.pad.scheme.x_pad_v1"
        ]
    );
    assert_eq!(mined.skipped.len(), 2, "{:?}", mined.skipped);
    for r in &mined.routines {
        assert_eq!(r.source, Source::Community);
        assert_eq!(r.status, Status::Shadow);
        assert!(r.validate().iter().all(|i| !i.fatal), "{}", r.id);
        assert!(matches!(&r.routes[..], [Route::Link { open, then, .. }]
            if open.ends_with("://") && then.is_empty()));
        assert_eq!(r.goal.as_deref(), Some("frontmost(\"com.example.Pad\")"));
    }
    let n = s
        .add_mined_routines(
            "com.example.Pad",
            Some("3.1"),
            MinedKind::UrlScheme,
            &mined.routines,
        )
        .unwrap();
    assert_eq!(n, 2);
    assert_eq!(s.mined_routines(Some("com.example.pad")).unwrap().len(), 2);
    // Never matched, never on the scheme allowlist.
    assert!(s
        .all_routines(None)
        .unwrap()
        .iter()
        .all(|r| !r.id.as_str().starts_with("mined.")));
    assert!(s.apps_for_scheme("examplepad").unwrap().is_empty());
    // A tampered candidate is not stored.
    let mut active = mined.routines[0].clone();
    active.status = Status::Active;
    let mut http = mined.routines[0].clone();
    http.routes = vec![Route::Link {
        open: "https://".into(),
        expect: None,
        then: Vec::new(),
    }];
    let mut call = mined.routines[0].clone();
    call.routes = vec![Route::Api {
        call: "finder.empty_trash".into(),
        args: Default::default(),
        expect: None,
        risk: None,
    }];
    let n = s
        .add_mined_routines(
            "com.example.Pad",
            None,
            MinedKind::UrlScheme,
            &[active, http, call],
        )
        .unwrap();
    assert_eq!(n, 0);
    assert!(s
        .mined_routines(Some("com.example.Pad"))
        .unwrap()
        .is_empty());
}

fn button(id: Option<&str>, title: &str) -> AxNode {
    let mut b = AxNode::new("AXButton");
    b.identifier = id.map(str::to_owned);
    b.title = Some(title.into());
    b
}

fn pad_tree() -> AxTree {
    let mut toolbar = AxNode::new("Toolbar");
    toolbar.children = vec![
        button(Some("newNote"), "New Note…"),
        button(Some("trashNote"), "Delete"),
        button(Some("docTitle"), "Quarterly planning notes for the review"),
        button(None, "Share"),
        button(Some("dup"), "Bold"),
        button(Some("dup"), "Italic"),
        button(Some("has space"), "Search"),
    ];
    let mut window = AxNode::new("Window");
    window.children = vec![toolbar, button(Some("outside"), "Outside")];
    let mut root = AxNode::new("Application");
    root.children.push(window);
    AxTree {
        app: AppId::from("com.example.Pad"),
        captured_unix_ms: 1,
        partial: false,
        cuts: Vec::new(),
        pid: None,
        frontmost: true,
        window_title: None,
        root,
    }
}

#[test]
fn toolbar_landmarks_become_selector_routines_that_always_ask() {
    let mined = mine_landmarks(&example(), &pad_tree());
    assert_eq!(mined.routines.len(), 1, "{:?}", mined.skipped);
    let r = &mined.routines[0];
    assert_eq!(r.id.as_str(), "mined.com.example.pad.landmark.newnote");
    assert_eq!(r.triggers, vec!["new note", "click new note"]);
    assert_eq!(r.source, Source::Community);
    assert_eq!(r.status, Status::Shadow);
    assert!(r.validate().iter().all(|i| !i.fatal));
    let steps = r.routes[0].steps();
    match &steps[1].action {
        StepAction::AxPress(sel) => {
            assert_eq!(sel.identifier.as_deref(), Some("newNote"));
            assert_eq!(sel.role.as_deref(), Some("Button"));
            assert!(sel.title.is_none() && sel.index.is_none());
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(steps[1].risk.as_deref(), Some(MINED_RISK));
    assert!(steps[0]
        .expect
        .as_deref()
        .is_some_and(|e| e.contains("exists(role=Button, id=\"newNote\")")));
    let why: Vec<(&str, &str)> = mined
        .skipped
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();
    assert!(
        why.iter()
            .any(|(a, b)| *a == "trashNote" && b.starts_with("unsafe")),
        "{why:?}"
    );
    assert!(why.contains(&("docTitle", "label too long, may be content")));
    assert!(why.contains(&("dup", "identifier not unique")));
    assert!(why.contains(&("has space", "identifier not plain")));
    assert!(!why.iter().any(|(a, _)| *a == "outside"));
    // The tree of another app gives nothing.
    let mut other = pad_tree();
    other.app = AppId::from("com.example.Other");
    assert!(mine_landmarks(&example(), &other).routines.is_empty());
    // Stored, verified in a fake world, and still shadow.
    let s = store();
    assert_eq!(
        s.add_mined_routines(
            "com.example.Pad",
            Some("3.1"),
            MinedKind::Landmark,
            &mined.routines
        )
        .unwrap(),
        1
    );
    let world = World::fake(AxNode::new("Application"));
    let v = s
        .verify_route(
            &world,
            &r.id,
            0,
            &SlotValues::new(),
            VerifierSwitch::default(),
        )
        .unwrap();
    assert_eq!(v.result, VerifyResult::Pass);
    assert_eq!(v.bundle_id.as_deref(), Some("com.example.pad"));
    let stored = s.mined_routines(None).unwrap();
    assert!(stored.iter().all(|r| r.status == Status::Shadow));
    // No position is ever stored.
    let json = serde_json::to_string(&stored).unwrap();
    for word in ["\"x\"", "\"y\"", "position", "frame"] {
        assert!(!json.contains(word), "{word} in {json}");
    }
}
