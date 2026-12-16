//! A simulated cost model for the fixture, which has none of its own: the
//! headless world never launches and never connects anywhere.
//!
//! [`CostSink`] wraps the target's sink and, before forwarding a call, waits
//! for whatever the model says that call costs:
//!
//! - **cold launch**: the first visible action of a request on an app that is
//!   not running pays `cold_launch`, unless a PREPARE launched it hidden in
//!   the background earlier (then it pays only what is left of that launch);
//! - **connection**: a request that needs the tier 3 connection pays
//!   `connection` on its first action, unless PREPARE opened it earlier;
//! - **per rung**: every call pays the cost of its action's rung, for
//!   example a slow deep link.
//!
//! PREPARE ([`CostSink::prepare`]) is invisible: it changes nothing in the
//! world and delivers nothing; it only starts the launch and connection
//! clocks on a background thread.
//!
//! Every result computed with this model is a measurement of the policy on a
//! simulated cost model, not of a real app. Its parameters are printed with
//! every result.

use reflex_types::{ActError, AppId, InputSink, Rung, StepAction};
use serde::Serialize;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// The simulated costs.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct CostModel {
    /// Launching the app when it is not running.
    pub cold_launch: Duration,
    /// Opening the tier 3 connection.
    pub connection: Duration,
    /// Extra cost of every call on a rung.
    pub per_rung: BTreeMap<Rung, Duration>,
}

impl CostModel {
    /// The parameters as one line, for printing with results.
    pub fn describe(&self) -> String {
        let rungs: Vec<String> = self
            .per_rung
            .iter()
            .map(|(r, d)| format!("{}={}ms", crate::summarize::rung_name(*r), d.as_millis()))
            .collect();
        format!(
            "simulated cost model: cold_launch={}ms connection={}ms per_rung=[{}]",
            self.cold_launch.as_millis(),
            self.connection.as_millis(),
            rungs.join(" ")
        )
    }
}

/// When a resource (the app, the connection) becomes ready.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ready {
    /// Not started.
    Cold,
    /// Ready at this moment (in the future while it is starting).
    At(Instant),
}

#[derive(Debug)]
struct State {
    app: Ready,
    connection: Ready,
    needs_connection: bool,
}

/// Applies a [`CostModel`] to the calls of an inner sink.
pub struct CostSink {
    inner: Arc<dyn InputSink>,
    model: CostModel,
    state: Mutex<State>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl CostSink {
    /// Wraps `inner`. `app_running` says whether the app starts warm;
    /// `needs_connection` whether this request needs the tier 3 connection.
    pub fn new(
        inner: Arc<dyn InputSink>,
        model: CostModel,
        app_running: bool,
        needs_connection: bool,
    ) -> Self {
        let now = Instant::now();
        CostSink {
            inner,
            model,
            state: Mutex::new(State {
                app: if app_running {
                    Ready::At(now)
                } else {
                    Ready::Cold
                },
                connection: Ready::Cold,
                needs_connection,
            }),
        }
    }

    /// PREPARE: starts the hidden launch and, when the request needs it, the
    /// connection, now. Invisible: nothing is delivered. Returns at once.
    pub fn prepare(&self) {
        let now = Instant::now();
        let mut st = lock(&self.state);
        if st.app == Ready::Cold {
            st.app = Ready::At(now + self.model.cold_launch);
        }
        if st.needs_connection && st.connection == Ready::Cold {
            st.connection = Ready::At(now + self.model.connection);
        }
    }

    /// The moment the call may go out: both resources ready, starting cold
    /// ones now (a visible, synchronous launch).
    fn ready_at(&self) -> Instant {
        let now = Instant::now();
        let mut st = lock(&self.state);
        if st.app == Ready::Cold {
            st.app = Ready::At(now + self.model.cold_launch);
        }
        if st.needs_connection && st.connection == Ready::Cold {
            st.connection = Ready::At(now + self.model.connection);
        }
        let at = |r: Ready| match r {
            Ready::At(t) => t,
            Ready::Cold => now,
        };
        let conn = if st.needs_connection {
            at(st.connection)
        } else {
            now
        };
        at(st.app).max(conn)
    }
}

impl InputSink for CostSink {
    fn perform(
        &self,
        app: Option<&AppId>,
        action: &StepAction,
        background: bool,
    ) -> Result<(), ActError> {
        let ready = self.ready_at();
        let extra = self
            .model
            .per_rung
            .get(&action.rung())
            .copied()
            .unwrap_or_default();
        let until = ready.max(Instant::now()) + extra;
        let wait = until.saturating_duration_since(Instant::now());
        if !wait.is_zero() {
            std::thread::sleep(wait);
        }
        self.inner.perform(app, action, background)
    }
}
