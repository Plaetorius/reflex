//! The boundary between the benchmark and the thing it drives.
//!
//! The runner, the log, the metrics and the task format only see a
//! [`Target`]: something that, for one run of one task, hands back a fresh
//! environment ([`Env`]) with an input sink, an accessibility source and the
//! app's map. This crate has exactly one implementation,
//! [`crate::fixture::FixtureTarget`], over the headless fixture model.
//!
//! A real-app target (milestone M7, not built here) would implement
//! [`Target`] in its own crate: `prepare` would bring the real app to the
//! task's start state and return the platform sink and source. Nothing in
//! the runner changes. This crate never builds one.

use crate::task::Task;
use reflex_types::{AppId, AppMap, AxSource, InputSink};
use std::sync::Arc;

/// One fresh environment for one run of one task.
#[derive(Clone)]
pub struct Env {
    /// Delivers input. On the fixture this is the in-memory world.
    pub sink: Arc<dyn InputSink>,
    /// Reads trees and change notifications.
    pub source: Arc<dyn AxSource>,
    /// The app the task targets.
    pub app: AppId,
    /// The app's map, for the tier 3 validator (URL schemes, call names).
    pub app_map: Option<AppMap>,
    /// What the target is, for the log and the printed results, for
    /// example `fixture-headless response_delay_ms=0`.
    pub description: String,
}

impl std::fmt::Debug for Env {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Env")
            .field("app", &self.app)
            .field("description", &self.description)
            .finish_non_exhaustive()
    }
}

/// Something the benchmark can run tasks against.
pub trait Target {
    /// A fresh environment in the task's start state: its `setup` applied
    /// and its `options` honoured. Called once per run.
    fn prepare(&self, task: &Task) -> Result<Env, String>;

    /// A short description for the printed results.
    fn describe(&self) -> String;
}
