//! The fixture-specific part: [`FixtureTarget`], which runs tasks against a
//! fresh headless [`FixtureWorld`] per run.
//!
//! The world is the only thing input is ever delivered to. It lives in
//! memory: no real app, no window, no permission, no system input.

use crate::target::{Env, Target};
use crate::task::Task;
use fixture_app::FixtureWorld;
use reflex_types::{AppMap, AxSource, InputSink, Route, Routine, Source, Status};
use std::sync::Arc;
use std::time::Duration;

/// Task option: `api` = `off` switches the `fixture.send_message` call off.
pub const OPT_API: &str = "api";
/// Task option: `pixel` = `on` lets the world take pixel clicks.
pub const OPT_PIXEL: &str = "pixel";
/// Task option: `response_delay_ms` overrides the target's response delay
/// for this task.
pub const OPT_DELAY_MS: &str = "response_delay_ms";

/// Runs tasks on the headless fixture model, a fresh world per run.
#[derive(Debug, Clone, Default)]
pub struct FixtureTarget {
    /// Simulated app response time: the world's response delay.
    pub response_delay: Duration,
}

impl FixtureTarget {
    /// A target with this response delay.
    pub fn new(response_delay: Duration) -> Self {
        FixtureTarget { response_delay }
    }

    /// A fresh world in the task's start state, with the world itself, for
    /// callers that need to inspect it.
    pub fn prepare_world(&self, task: &Task) -> Result<(Arc<FixtureWorld>, Env), String> {
        if task.app != fixture_app::APP_ID {
            return Err(format!(
                "task {} targets app {:?}; this target only runs {:?}",
                task.name,
                task.app,
                fixture_app::APP_ID
            ));
        }
        let world = Arc::new(FixtureWorld::new());
        let app = fixture_app::app_id();
        for action in &task.setup {
            world
                .perform(Some(&app), action, false)
                .map_err(|e| format!("task {} setup failed: {e}", task.name))?;
        }
        let mut delay = self.response_delay;
        for (k, v) in &task.options {
            match (k.as_str(), v.as_str()) {
                (OPT_API, "off") => world.set_api_enabled(false),
                (OPT_API, "on") => world.set_api_enabled(true),
                (OPT_PIXEL, "on") => world.set_pixel_enabled(true),
                (OPT_PIXEL, "off") => world.set_pixel_enabled(false),
                (OPT_DELAY_MS, ms) => {
                    delay = Duration::from_millis(ms.parse().map_err(|_| {
                        format!("task {}: {OPT_DELAY_MS} is not a number", task.name)
                    })?)
                }
                _ => return Err(format!("task {}: unknown option {k}={v}", task.name)),
            }
        }
        // Set after setup, so the start state is in place before the run.
        world.set_response_delay(delay);
        let sink: Arc<dyn InputSink> = world.clone();
        let source: Arc<dyn AxSource> = world.clone();
        Ok((
            world,
            Env {
                sink,
                source,
                app,
                app_map: Some(app_map()),
                description: describe(delay),
            },
        ))
    }
}

fn describe(delay: Duration) -> String {
    format!("fixture-headless response_delay_ms={}", delay.as_millis())
}

impl Target for FixtureTarget {
    fn prepare(&self, task: &Task) -> Result<Env, String> {
        self.prepare_world(task).map(|(_, env)| env)
    }

    fn describe(&self) -> String {
        describe(self.response_delay)
    }
}

/// The fixture's app map, as tier 3 sees it: its URL scheme and its one API
/// call, so the planner's validator accepts `reflexfixture:` links and
/// `fixture.send_message`.
pub fn app_map() -> AppMap {
    AppMap {
        app: fixture_app::app_id(),
        bundle_id: fixture_app::BUNDLE_ID.into(),
        names: vec!["Fixture".into()],
        versions: None,
        url_schemes: vec![fixture_app::URL_SCHEME.into()],
        plan_backend: None,
        entities: Vec::new(),
        links: Vec::new(),
        landmarks: Vec::new(),
        states: Vec::new(),
        routines: vec![Routine {
            id: "fixture.send_message".into(),
            triggers: vec!["send a message".into()],
            negatives: Vec::new(),
            opposites: Vec::new(),
            slots: Default::default(),
            goal: None,
            verb: Some("send".into()),
            reversible: false,
            routes: vec![Route::Api {
                call: fixture_app::SEND_MESSAGE_CALL.into(),
                args: Default::default(),
                expect: None,
                risk: Some("send".into()),
            }],
            stats: Default::default(),
            valid_for: None,
            source: Source::AppMap,
            status: Status::Shadow,
            thresholds: Default::default(),
            promotion: Default::default(),
        }],
    }
}
