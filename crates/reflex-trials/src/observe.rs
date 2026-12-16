//! Phase 1: read-only observation of one app through an [`AxSource`].
//!
//! Platform-neutral: the same code observes the headless fixture in tests
//! and a real app through `MacAx` in the `observe` command. Nothing here
//! sends input or changes an app. Every number it keeps is a count, a
//! duration or a flag; every text it keeps is ours (probe names and
//! predicates) or passed [`crate::shape`]'s filters.

use crate::shape::{safe_token, TreeStats};
use crate::stats::Summary;
use reflex_ax::proven;
use reflex_types::{AppId, AxError, AxEventKind, AxSource, AxTree, Predicate};
use serde::Serialize;
use std::collections::BTreeMap;
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};

/// A structural question asked of a tree, written by us.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Probe {
    /// Short name.
    pub name: &'static str,
    /// Predicate text in the `reflex-types` grammar.
    pub predicate: &'static str,
}

/// The limits the source applies to one snapshot, to tell a capped tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Caps {
    /// Most nodes in one snapshot.
    pub max_nodes: usize,
    /// Deepest level read.
    pub max_depth: usize,
    /// Longest walk.
    pub budget: Duration,
}

/// What one observation does.
#[derive(Debug, Clone)]
pub struct ObserveConfig {
    /// Snapshots to take.
    pub snapshots: usize,
    /// How long to listen to events while idle.
    pub idle: Duration,
    /// Probes to evaluate on the last snapshot.
    pub probes: Vec<Probe>,
    /// The source's limits.
    pub caps: Caps,
    /// Pause between snapshots.
    pub interval: Duration,
}

/// Outcome of one probe.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ProbeResult {
    /// Probe name.
    pub name: String,
    /// Our predicate text.
    pub predicate: String,
    /// Its value on the last snapshot; `None` when there was no snapshot or
    /// the predicate did not parse.
    pub outcome: Option<bool>,
    /// Evaluation time in microseconds.
    pub eval_us: Option<u64>,
}

/// Change notifications received while idle.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct EventStats {
    /// Listening time in milliseconds.
    pub listened_ms: u64,
    /// Time to subscribe in milliseconds.
    pub subscribe_ms: Option<f64>,
    /// Events received.
    pub total: usize,
    /// Events per kind.
    pub kinds: BTreeMap<String, usize>,
    /// Events per second.
    pub per_sec: f64,
    /// Why subscribing failed, as an error kind.
    pub error: Option<String>,
}

/// Everything phase 1 keeps about one app. Shape only.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Observation {
    /// Short app key (`notes`, `obsidian`, `fixture`).
    pub app: String,
    /// Bundle identifier.
    pub bundle_id: String,
    /// The trial launched the app (and so quits it afterwards).
    pub launched_by_trial: bool,
    /// Time from the hidden launch to a first snapshot with a window, ms.
    pub ready_ms: Option<u64>,
    /// Snapshots taken.
    pub snapshots: usize,
    /// Snapshot errors by kind.
    pub snapshot_errors: BTreeMap<String, usize>,
    /// Snapshot time in milliseconds.
    pub snapshot_ms: Summary,
    /// Nodes per snapshot.
    pub nodes: Summary,
    /// Nodes of each snapshot, in order (a tree that grows shows a lazily
    /// built accessibility tree).
    pub nodes_seq: Vec<usize>,
    /// Whether the system's frontmost app (`AXFocusedApplication`) was
    /// this app right after the launch; set by the caller.
    pub system_frontmost: Option<bool>,
    /// Statistics of the last snapshot.
    pub last: Option<TreeStats>,
    /// Share of unlabeled nodes in the last snapshot.
    pub unlabeled_share: Option<f64>,
    /// A snapshot reached the node cap.
    pub hit_node_cap: bool,
    /// A snapshot reached the depth cap.
    pub hit_depth_cap: bool,
    /// A snapshot took at least the time budget.
    pub hit_time_budget: bool,
    /// `frontmost` was true in the last snapshot.
    pub frontmost: Option<bool>,
    /// The last snapshot had a window title (presence only).
    pub window_title_present: Option<bool>,
    /// Idle events.
    pub events: EventStats,
    /// Probe outcomes.
    pub probes: Vec<ProbeResult>,
    /// Plain notes: unexpected states, stops.
    pub notes: Vec<String>,
}

/// An [`AxError`] as a kind word. Never the message: a platform message
/// could, in principle, carry app text.
pub fn ax_error_kind(e: &AxError) -> String {
    match e {
        AxError::NotTrusted => "not_trusted".into(),
        AxError::AppNotFound(_) => "app_not_found".into(),
        AxError::Ambiguous { .. } => "ambiguous_instances".into(),
        AxError::Platform(m) if m.contains("did not answer") => "timeout".into(),
        AxError::Platform(_) => "platform".into(),
    }
}

/// An event kind as a name.
pub fn event_kind_name(k: &AxEventKind) -> String {
    match k {
        AxEventKind::Other(name) => {
            format!("Other:{}", safe_token(name).unwrap_or_else(|| "?".into()))
        }
        other => format!("{other:?}"),
    }
}

/// Listens to the app's events for `idle` and counts them.
pub fn listen(source: &dyn AxSource, app: &AppId, idle: Duration) -> EventStats {
    let mut st = EventStats::default();
    let t0 = Instant::now();
    let rx = match source.subscribe(app) {
        Ok(rx) => rx,
        Err(e) => {
            st.error = Some(ax_error_kind(&e));
            return st;
        }
    };
    st.subscribe_ms = Some(t0.elapsed().as_secs_f64() * 1e3);
    let start = Instant::now();
    let end = start + idle;
    while let Some(left) = end.checked_duration_since(Instant::now()) {
        match rx.recv_timeout(left) {
            Ok(e) => {
                st.total += 1;
                *st.kinds.entry(event_kind_name(&e.kind)).or_default() += 1;
            }
            Err(RecvTimeoutError::Timeout) => break,
            Err(RecvTimeoutError::Disconnected) => {
                st.error = Some("stream_closed".into());
                break;
            }
        }
    }
    let secs = start.elapsed().as_secs_f64();
    st.listened_ms = (secs * 1e3) as u64;
    st.per_sec = if secs > 0.0 {
        st.total as f64 / secs
    } else {
        0.0
    };
    st
}

/// Evaluates every probe on `tree`.
pub fn run_probes(probes: &[Probe], tree: Option<&AxTree>) -> Vec<ProbeResult> {
    probes
        .iter()
        .map(|p| {
            let parsed = p.predicate.parse::<Predicate>().ok();
            let (outcome, eval_us) = match (parsed, tree) {
                (Some(pred), Some(t)) => {
                    let t0 = Instant::now();
                    let v = proven(&pred, t);
                    (Some(v), Some(t0.elapsed().as_micros() as u64))
                }
                _ => (None, None),
            };
            ProbeResult {
                name: p.name.to_owned(),
                predicate: p.predicate.to_owned(),
                outcome,
                eval_us,
            }
        })
        .collect()
}

/// Takes the snapshots, listens to events, evaluates the probes.
///
/// `app_key` and `bundle_id` label the result; `app` is the id the source
/// reads. `launched_by_trial` and `ready_ms` come from the caller.
pub fn observe(
    source: &dyn AxSource,
    app_key: &str,
    bundle_id: &str,
    app: &AppId,
    config: &ObserveConfig,
) -> Observation {
    let mut times = Vec::new();
    let mut sizes = Vec::new();
    let mut errors: BTreeMap<String, usize> = BTreeMap::new();
    let mut last: Option<AxTree> = None;
    let (mut node_cap, mut depth_cap, mut budget) = (false, false, false);
    let mut notes = Vec::new();
    for i in 0..config.snapshots {
        if i > 0 && !config.interval.is_zero() {
            std::thread::sleep(config.interval);
        }
        let t0 = Instant::now();
        match source.snapshot(app) {
            Ok(tree) => {
                let took = t0.elapsed();
                times.push(took.as_secs_f64() * 1e3);
                let stats = TreeStats::of(&tree);
                sizes.push(stats.nodes as f64);
                node_cap |= stats.nodes >= config.caps.max_nodes;
                depth_cap |= stats.max_depth >= config.caps.max_depth;
                budget |= took >= config.caps.budget;
                last = Some(tree);
            }
            Err(e) => *errors.entry(ax_error_kind(&e)).or_default() += 1,
        }
    }
    let stats = last.as_ref().map(TreeStats::of);
    if let Some(s) = &stats {
        if s.modal_nodes > 0 {
            notes.push("a sheet, dialog or alert (by role) is present".into());
        }
        if s.dialog_subrole_windows > 0 {
            notes.push(format!(
                "{} window(s) with a dialog subrole: reflex-act's dialog context treats every target inside as in a dialog",
                s.dialog_subrole_windows
            ));
        }
    }
    let events = listen(source, app, config.idle);
    let probes = run_probes(&config.probes, last.as_ref());
    Observation {
        app: app_key.to_owned(),
        bundle_id: bundle_id.to_owned(),
        launched_by_trial: false,
        ready_ms: None,
        snapshots: config.snapshots,
        snapshot_errors: errors,
        snapshot_ms: Summary::of(&times),
        nodes: Summary::of(&sizes),
        nodes_seq: sizes.iter().map(|&n| n as usize).collect(),
        system_frontmost: None,
        unlabeled_share: stats.as_ref().map(TreeStats::unlabeled_share),
        last: stats,
        hit_node_cap: node_cap,
        hit_depth_cap: depth_cap,
        hit_time_budget: budget,
        frontmost: last.as_ref().map(|t| t.frontmost),
        window_title_present: last.as_ref().map(|t| t.window_title.is_some()),
        events,
        probes,
        notes,
    }
}
