//! Route verification through the real step runner: [`ExecutorWorld`]
//! implements the store's [`reflex_store::VerifyWorld`] over an
//! [`Executor`].
//!
//! Built over a fake or fixture world (an executor whose source and input
//! sink are the fixture app's model), it is [`WorldKind::Fake`]: its result
//! proves the route runs through the same engine as a real request, not
//! that the real app behaves the same. A world built with
//! [`ExecutorWorld::live`] is refused by `reflex_store::verify_route`
//! unless the caller sets `VerifierSwitch { live: true }`; nothing in this
//! crate sets it.

use crate::{Executor, RunContext, RunStatus};
use reflex_ax::Truth;
use reflex_store::{VerifyWorld, WorldKind};
use reflex_types::{AppId, CancelToken, Predicate, Routine, SlotValues, Tier};
use std::sync::Arc;

/// Reads the installed version of an app by bundle identifier.
pub type VersionReader = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// A [`VerifyWorld`] that runs routes with an [`Executor`] and judges
/// goals on the executor's accessibility source.
///
/// `run_route` runs only the chosen route, with the routine's goal left
/// out so the route really runs (a goal that already holds would skip it
/// and prove nothing); the verifier checks the goal afterwards through
/// [`VerifyWorld::holds`]. The executor's own gate, confirmer and mode
/// apply unchanged: a risky step still asks.
pub struct ExecutorWorld {
    exec: Executor,
    kind: WorldKind,
    versions: Option<VersionReader>,
}

impl ExecutorWorld {
    /// A fake world: `exec` must be built over a fake or fixture source and
    /// input sink.
    pub fn fake(exec: Executor) -> Self {
        ExecutorWorld {
            exec,
            kind: WorldKind::Fake,
            versions: None,
        }
    }

    /// A live world over the user's real apps. The store refuses it unless
    /// its `VerifierSwitch::live` is set, which needs the human's go-ahead.
    pub fn live(exec: Executor) -> Self {
        ExecutorWorld {
            exec,
            kind: WorldKind::Live,
            versions: None,
        }
    }

    /// Reads app versions with `versions` (none are known without it).
    pub fn with_versions(mut self, versions: VersionReader) -> Self {
        self.versions = Some(versions);
        self
    }

    /// The executor that runs the routes.
    pub fn executor(&self) -> &Executor {
        &self.exec
    }
}

impl VerifyWorld for ExecutorWorld {
    fn kind(&self) -> WorldKind {
        self.kind
    }

    fn app_version(&self, bundle_id: &str) -> Option<String> {
        self.versions.as_ref().and_then(|v| v(bundle_id))
    }

    fn run_route(&self, routine: &Routine, index: usize, slots: &SlotValues) -> Result<(), String> {
        let route = routine
            .routes
            .get(index)
            .ok_or_else(|| format!("no route {index}"))?;
        let mut only = routine.clone();
        only.routes = vec![route.clone()];
        only.goal = None;
        let mut ctx = RunContext::new(
            format!("verify-{}-{index}", routine.id),
            String::new(),
            Tier::Reflex,
        )
        .with_routine(routine.id.clone())
        .with_route_order(vec![0]);
        if let Some(v) = &routine.valid_for {
            ctx = ctx.with_app(v.app.clone());
        }
        let out = self
            .exec
            .run_routine(&only, slots, &ctx, &CancelToken::new());
        match out.status {
            RunStatus::Done => Ok(()),
            other => Err(format!("route {index} did not run through: {other:?}")),
        }
    }

    fn holds(&self, predicate: &Predicate, app: Option<&AppId>) -> Option<bool> {
        match crate::engine::truth_now(&self.exec, app, predicate) {
            Truth::True => Some(true),
            Truth::False => Some(false),
            Truth::Unknown => None,
        }
    }
}
