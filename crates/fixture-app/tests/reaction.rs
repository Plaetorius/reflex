//! Tests of the reaction grid: a moving target used by the reaction benchmark.

use fixture_app::{app_id, ids, titles, FixtureModel, FixtureWorld, REACTION_CELLS};
use reflex_types::{
    ActError, AxEventKind, AxNode, AxSource, AxTree, InputSink, Selector, StepAction,
};
use std::time::Duration;

fn snap(w: &FixtureWorld) -> AxTree {
    w.snapshot(&app_id()).unwrap()
}

fn find(t: &AxTree, id: &str) -> AxNode {
    t.root
        .find(&Selector::id(id))
        .unwrap_or_else(|| panic!("no element {id}"))
        .clone()
}

fn press_target(w: &FixtureWorld) -> Result<(), ActError> {
    let id = ids::cell(w.reaction_target());
    w.perform(None, &StepAction::AxPress(Selector::id(&id)), false)
}

/// Checks the grid invariants and returns the enabled cell's index.
fn check_grid(w: &FixtureWorld) -> usize {
    let t = snap(w);
    let group = find(&t, ids::REACTION);
    assert_eq!(group.role, "Group");
    assert_eq!(group.children.len(), REACTION_CELLS);
    let mut enabled = Vec::new();
    for (i, cell) in group.children.iter().enumerate() {
        assert_eq!(cell.role, "Button");
        assert_eq!(cell.identifier.as_deref(), Some(ids::cell(i).as_str()));
        if cell.enabled {
            assert_eq!(cell.title.as_deref(), Some(titles::TARGET));
            enabled.push(i);
        } else {
            assert_eq!(cell.title.as_deref(), Some(""));
        }
    }
    assert_eq!(enabled.len(), 1, "exactly one target");
    assert_eq!(enabled[0], w.reaction_target());
    assert_eq!(
        find(&t, ids::REACTION_COUNT).value,
        Some(w.reaction_count().to_string())
    );
    enabled[0]
}

fn sequence(w: &FixtureWorld, hits: usize) -> Vec<usize> {
    let mut out = vec![w.reaction_target()];
    for _ in 0..hits {
        press_target(w).unwrap();
        out.push(w.reaction_target());
    }
    out
}

#[test]
fn initial_grid_has_one_target_and_zero_count() {
    let w = FixtureWorld::new();
    check_grid(&w);
    assert_eq!(w.reaction_count(), 0);
    assert_eq!(find(&snap(&w), ids::REACTION_COUNT).role, "StaticText");
    assert_eq!(
        find(&snap(&w), ids::REACTION_COUNT).value.as_deref(),
        Some("0")
    );
}

#[test]
fn every_hit_moves_the_target_to_another_cell_and_counts() {
    let w = FixtureWorld::new();
    let mut seen = [false; REACTION_CELLS];
    for n in 1..=300u64 {
        let before = check_grid(&w);
        seen[before] = true;
        press_target(&w).unwrap();
        let after = check_grid(&w);
        assert_ne!(before, after, "target stayed in cell {before}");
        assert_eq!(w.reaction_count(), n);
    }
    assert!(seen.iter().all(|s| *s), "every cell is reached: {seen:?}");
    assert_eq!(w.status(), "Target hit 300 times");
}

#[test]
fn target_can_be_pressed_by_title() {
    let w = FixtureWorld::new();
    let by_title = Selector::role("Button").with_title(titles::TARGET);
    w.perform(None, &StepAction::AxPress(by_title), false)
        .unwrap();
    assert_eq!(w.reaction_count(), 1);
    check_grid(&w);
}

#[test]
fn same_seed_same_sequence() {
    for seed in [0u64, 1, 7, 42, u64::MAX] {
        let a = FixtureWorld::new();
        let b = FixtureWorld::new();
        a.set_reaction_seed(seed);
        b.set_reaction_seed(seed);
        assert_eq!(sequence(&a, 50), sequence(&b, 50), "seed {seed}");
    }
    let distinct: std::collections::HashSet<Vec<usize>> = (0..20u64)
        .map(|seed| {
            let w = FixtureWorld::new();
            w.set_reaction_seed(seed);
            sequence(&w, 10)
        })
        .collect();
    assert!(distinct.len() > 10, "seeds give different sequences");
}

#[test]
fn seed_zero_is_the_initial_grid() {
    let w = FixtureWorld::new();
    let fresh = sequence(&FixtureWorld::new(), 20);
    w.set_reaction_seed(0);
    assert_eq!(sequence(&w, 20), fresh);
}

#[test]
fn non_target_cells_are_rejected_and_change_nothing() {
    let w = FixtureWorld::new();
    let rx = w.subscribe(&app_id()).unwrap();
    let target = w.reaction_target();
    let before = w.model();
    for i in (0..REACTION_CELLS).filter(|i| *i != target) {
        let r = w.perform(
            None,
            &StepAction::AxPress(Selector::id(&ids::cell(i))),
            false,
        );
        assert!(matches!(r, Err(ActError::Invalid(_))), "cell {i}: {r:?}");
        w.set_pixel_enabled(true);
        let r = w.perform(None, &StepAction::Click(Selector::id(&ids::cell(i))), false);
        assert!(matches!(r, Err(ActError::Invalid(_))), "click {i}: {r:?}");
        w.set_pixel_enabled(false);
    }
    assert_eq!(w.model(), before);
    assert!(rx.try_recv().is_err(), "a rejected press sent an event");
    // Out-of-range cells do not exist.
    let r = w.perform(None, &StepAction::AxPress(Selector::id("cell-9")), false);
    assert!(matches!(r, Err(ActError::NotFound(_))));
}

#[test]
fn group_counter_and_cells_are_not_focusable_or_settable() {
    let w = FixtureWorld::new();
    let target = ids::cell(w.reaction_target());
    for id in [ids::REACTION, ids::REACTION_COUNT, target.as_str()] {
        let r = w.perform(None, &StepAction::AxFocus(Selector::id(id)), false);
        assert!(matches!(r, Err(ActError::Invalid(_))), "{id}: {r:?}");
        let r = w.perform(
            None,
            &StepAction::AxSet {
                target: Selector::id(id),
                value: "1".into(),
            },
            false,
        );
        assert!(matches!(r, Err(ActError::Invalid(_))), "{id}: {r:?}");
    }
    let r = w.perform(
        None,
        &StepAction::AxPress(Selector::id(ids::REACTION)),
        false,
    );
    assert!(matches!(r, Err(ActError::Invalid(_))));
}

#[test]
fn click_hits_the_target_only_with_pixel_enabled() {
    let w = FixtureWorld::new();
    let click = || {
        let id = ids::cell(w.reaction_target());
        w.perform(None, &StepAction::Click(Selector::id(&id)), false)
    };
    assert!(matches!(click(), Err(ActError::Unsupported(_))));
    assert_eq!(w.reaction_count(), 0);
    w.set_pixel_enabled(true);
    click().unwrap();
    click().unwrap();
    assert_eq!(w.reaction_count(), 2);
    check_grid(&w);
}

#[test]
fn deep_link_reseeds_and_resets_the_counter() {
    let reference = FixtureWorld::new();
    reference.set_reaction_seed(7);
    let expected = sequence(&reference, 15);

    let w = FixtureWorld::new();
    sequence(&w, 5);
    assert_eq!(w.reaction_count(), 5);
    w.perform(
        None,
        &StepAction::Open("reflexfixture://reaction?seed=7".into()),
        false,
    )
    .unwrap();
    assert_eq!(w.reaction_count(), 0);
    check_grid(&w);
    assert_eq!(sequence(&w, 15), expected);

    // Missing or unparsable seed: seed 0, the initial grid.
    let initial = FixtureModel::new().reaction_target();
    for url in [
        "reflexfixture://reaction",
        "reflexfixture://reaction?seed=abc",
        "reflexfixture://reaction?seed=-3",
    ] {
        sequence(&w, 3);
        w.perform(None, &StepAction::Open(url.into()), false)
            .unwrap();
        assert_eq!(w.reaction_count(), 0, "{url}");
        assert_eq!(w.reaction_target(), initial, "{url}");
    }
}

#[test]
fn reset_and_reset_link_restore_seed_zero() {
    let w = FixtureWorld::new();
    w.set_reaction_seed(99);
    sequence(&w, 4);
    w.perform(
        None,
        &StepAction::Open("reflexfixture://reset".into()),
        false,
    )
    .unwrap();
    assert_eq!(w.model(), FixtureModel::new());

    w.set_reaction_seed(5);
    sequence(&w, 4);
    w.reset();
    assert_eq!(w.model(), FixtureModel::new());
    assert_eq!(w.reaction_count(), 0);
}

#[test]
fn a_hit_sends_title_changes_for_two_cells_and_value_changes() {
    let w = FixtureWorld::new();
    let rx = w.subscribe(&app_id()).unwrap();
    press_target(&w).unwrap();
    let kinds: Vec<AxEventKind> = rx.try_iter().map(|e| e.kind).collect();
    let count = |k: AxEventKind| kinds.iter().filter(|x| **x == k).count();
    // The old and the new target cell change title.
    assert_eq!(count(AxEventKind::TitleChanged), 2, "{kinds:?}");
    // The counter and the status line change value.
    assert_eq!(count(AxEventKind::ValueChanged), 2, "{kinds:?}");
    assert_eq!(kinds.len(), 4, "{kinds:?}");
}

#[test]
fn reseeding_sends_events_only_when_something_changes() {
    let w = FixtureWorld::new();
    let rx = w.subscribe(&app_id()).unwrap();
    // Seed 0 on the initial grid changes nothing.
    w.set_reaction_seed(0);
    assert!(rx.try_recv().is_err());
    press_target(&w).unwrap();
    rx.try_iter().count();
    w.set_reaction_seed(0);
    let kinds: Vec<AxEventKind> = rx.try_iter().map(|e| e.kind).collect();
    assert!(kinds.contains(&AxEventKind::ValueChanged), "{kinds:?}");
    assert!(kinds.contains(&AxEventKind::TitleChanged), "{kinds:?}");
}

#[test]
fn delayed_hits_land_after_the_delay() {
    let w = FixtureWorld::new();
    w.set_response_delay(Duration::from_millis(100));
    let rx = w.subscribe(&app_id()).unwrap();
    let start = std::time::Instant::now();
    let first = w.reaction_target();
    press_target(&w).unwrap();
    assert_eq!(w.reaction_target(), first, "applied before the delay");
    assert_eq!(w.reaction_count(), 0);
    let e = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(e.at.duration_since(start) >= Duration::from_millis(100));
    assert_eq!(w.reaction_count(), 1);
    assert_ne!(w.reaction_target(), first);
}
