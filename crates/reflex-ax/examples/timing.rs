//! Times `eval` and the checker's feedback on the headless fixture model.
//!
//! Run: `CARGO_TARGET_DIR=target/reflex-ax cargo run --release -p reflex-ax --example timing`
//!
//! Numbers are measured on the headless model (`FixtureWorld`), not on a
//! real app: they leave out the accessibility round trips of `MacAx`.

use fixture_app::{app_id, FixtureWorld};
use reflex_ax::{eval, EventChecker};
use reflex_types::{
    AxSource, CancelToken, CheckOutcome, Checker, InputSink, Predicate, StepAction,
};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

fn percentile(sorted: &[Duration], p: f64) -> Duration {
    let i = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[i]
}

fn main() {
    let world = Arc::new(FixtureWorld::new());
    let tree = world.snapshot(&app_id()).expect("snapshot");
    let pred: Predicate = "window.title contains Fixture && exists(id=message) && list.count >= 0 && !focused.value contains x"
        .parse()
        .expect("predicate");

    let runs = 10_000;
    let mut times = Vec::with_capacity(runs);
    for _ in 0..runs {
        let t = Instant::now();
        std::hint::black_box(eval(&pred, &tree));
        times.push(t.elapsed());
    }
    times.sort();
    println!(
        "eval, {runs} runs on the headless fixture tree ({} nodes): p50 {:?}, p95 {:?}",
        tree.root.size(),
        percentile(&times, 0.5),
        percentile(&times, 0.95)
    );

    let checker = EventChecker::new(world.clone());
    let wait: Predicate = "window.title contains Maria".parse().expect("predicate");
    let rounds = 200;
    let mut feedback = Vec::with_capacity(rounds);
    for _ in 0..rounds {
        world.reset();
        let w = world.clone();
        let actor = thread::spawn(move || {
            thread::sleep(Duration::from_millis(2));
            w.perform(
                Some(&app_id()),
                &StepAction::Open("reflexfixture://user?id=U3".into()),
                false,
            )
            .expect("open");
        });
        let outcome = checker.wait_for(
            &app_id(),
            &wait,
            Duration::from_secs(2),
            &CancelToken::new(),
        );
        actor.join().expect("actor");
        match outcome {
            CheckOutcome::Passed { feedback: f, .. } => feedback.push(f),
            other => panic!("unexpected outcome {other:?}"),
        }
    }
    feedback.sort();
    println!(
        "checker feedback (event arrival to verdict), {rounds} rounds on the headless fixture: p50 {:?}, p95 {:?}, max {:?}",
        percentile(&feedback, 0.5),
        percentile(&feedback, 0.95),
        feedback[feedback.len() - 1]
    );
}
