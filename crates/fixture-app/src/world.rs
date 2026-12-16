//! `FixtureWorld`: the headless fixture, implementing `AxSource` and
//! `InputSink` in memory.

use crate::model::{Capabilities, Contact, Element, FixtureModel, Focus, SentMessage};
use crate::APP_ID;
use reflex_types::{
    ActError, AppId, AxError, AxEvent, AxEventKind, AxNode, AxSource, AxTree, InputSink, KeyChord,
    StepAction,
};
use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::thread;
use std::time::{Duration, Instant};

/// Text that replaces anything typed into the password field in the log.
pub const REDACTED: &str = "<redacted>";

/// One action the world was asked to perform.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogEntry {
    /// The `app` argument of `perform`.
    pub app: Option<AppId>,
    /// The action. Text typed or set into the password field is replaced by
    /// [`REDACTED`].
    pub action: StepAction,
    /// The `background` argument of `perform`.
    pub background: bool,
    /// What `perform` returned.
    pub result: Result<(), ActError>,
}

/// A queued delayed change.
struct Job {
    due: Instant,
    generation: u64,
    app: Option<AppId>,
    action: StepAction,
    background: bool,
    caps: Capabilities,
}

struct State {
    /// What snapshots show.
    actual: FixtureModel,
    /// `actual` with every queued delayed change applied. `perform` validates
    /// against this, so a quick sequence of actions behaves as it would in
    /// order, even before the delayed changes land.
    projected: FixtureModel,
    subscribers: Vec<Sender<AxEvent>>,
    log: Vec<LogEntry>,
    delay: Duration,
    trusted: bool,
    caps: Capabilities,
    pending: usize,
    generation: u64,
    worker: Option<Sender<Job>>,
}

struct Inner {
    state: Mutex<State>,
}

/// The headless fixture app.
///
/// Cheap to clone: clones share one world, so a test can hand the same world
/// to a checker and an executor. Every state change sends an [`AxEvent`] to
/// each live subscriber. See the crate README for the behaviour of each
/// action.
///
/// [`AxSource::frontmost`] returns `fixture` while the fixture is frontmost.
/// Otherwise it returns [`AxError::AppNotFound`] holding `fixture`: the
/// fixture is the only app this world knows, so there is no other app to
/// name.
#[derive(Clone)]
pub struct FixtureWorld {
    inner: Arc<Inner>,
}

impl Default for FixtureWorld {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for FixtureWorld {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let st = self.lock();
        f.debug_struct("FixtureWorld")
            .field("model", &st.actual)
            .field("pending", &st.pending)
            .finish_non_exhaustive()
    }
}

impl FixtureWorld {
    /// A world in the initial state: trusted, no response delay, API calls
    /// on, pixel clicks off.
    pub fn new() -> Self {
        FixtureWorld {
            inner: Arc::new(Inner {
                state: Mutex::new(State {
                    actual: FixtureModel::new(),
                    projected: FixtureModel::new(),
                    subscribers: Vec::new(),
                    log: Vec::new(),
                    delay: Duration::ZERO,
                    trusted: true,
                    caps: Capabilities::default(),
                    pending: 0,
                    generation: 0,
                    worker: None,
                }),
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        // A panic in another test thread must not cascade: the state is
        // always left consistent between statements.
        self.inner.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    // ----- configuration -----

    /// Simulated app response time. With a non-zero delay, `perform`
    /// returns at once and the change and its events land after the delay on
    /// another thread. Zero (the default) applies the change before `perform`
    /// returns.
    pub fn set_response_delay(&self, delay: Duration) {
        self.lock().delay = delay;
    }

    /// Switches the `fixture.send_message` API call on or off. On by default.
    pub fn set_api_enabled(&self, on: bool) {
        self.lock().caps.api = on;
    }

    /// Switches pixel clicks ([`StepAction::Click`]) on or off. Off by
    /// default, so a click is [`ActError::Unsupported`].
    pub fn set_pixel_enabled(&self, on: bool) {
        self.lock().caps.pixel = on;
    }

    /// Simulates the accessibility permission. When false, `trusted()` is
    /// false and `snapshot` and `subscribe` fail with [`AxError::NotTrusted`].
    pub fn set_trusted(&self, trusted: bool) {
        self.lock().trusted = trusted;
    }

    // ----- inspection -----

    /// A copy of the current state, as snapshots show it.
    pub fn model(&self) -> FixtureModel {
        self.lock().actual.clone()
    }

    /// The transcript on screen (the open conversation's messages).
    pub fn transcript(&self) -> Vec<String> {
        self.lock().actual.transcript().to_vec()
    }

    /// The transcript of one contact by user id, open or not.
    pub fn transcript_of(&self, user_id: &str) -> Vec<String> {
        self.lock().actual.transcript_of(user_id).to_vec()
    }

    /// Every message sent since the last reset, in order.
    pub fn sent_messages(&self) -> Vec<SentMessage> {
        self.lock().actual.sent_messages().to_vec()
    }

    /// The contact whose conversation is open.
    pub fn open_conversation(&self) -> Option<Contact> {
        self.lock().actual.open_conversation()
    }

    /// The focused element.
    pub fn focus(&self) -> Option<Focus> {
        self.lock().actual.focus()
    }

    /// The status line.
    pub fn status(&self) -> String {
        self.lock().actual.status().to_owned()
    }

    /// Index of the reaction cell holding the target, `0..9`. The cell's
    /// identifier is `ids::cell(index)`.
    pub fn reaction_target(&self) -> usize {
        self.lock().actual.reaction_target()
    }

    /// Number of reaction targets hit since the last reset or reseed.
    pub fn reaction_count(&self) -> u64 {
        self.lock().actual.reaction_count()
    }

    /// Every action `perform` was asked for, in order, with its result.
    /// Password text never appears.
    pub fn action_log(&self) -> Vec<LogEntry> {
        self.lock().log.clone()
    }

    /// Number of delayed changes that have not landed yet.
    pub fn pending(&self) -> usize {
        self.lock().pending
    }

    /// Number of subscribers still listening. Dropped receivers are pruned
    /// at the next event.
    pub fn subscriber_count(&self) -> usize {
        self.lock().subscribers.len()
    }

    // ----- direct changes -----

    /// Restores the initial state now, drops pending delayed changes and
    /// clears the action log. Configuration and subscribers are kept.
    /// Subscribers get events for whatever changed.
    pub fn reset(&self) {
        let mut st = self.lock();
        st.generation += 1;
        st.pending = 0;
        st.log.clear();
        st.projected = FixtureModel::new();
        let before = st.actual.clone();
        st.actual = FixtureModel::new();
        emit(&mut st, &before);
    }

    /// Resets the reaction counter to 0 and places the target from `seed`,
    /// now (no response delay). Same seed, same sequence of positions.
    pub fn set_reaction_seed(&self, seed: u64) {
        let mut st = self.lock();
        st.projected.set_reaction_seed(seed);
        let before = st.actual.clone();
        st.actual.set_reaction_seed(seed);
        emit(&mut st, &before);
    }

    /// Simulates the user switching to or away from the fixture.
    pub fn set_frontmost(&self, frontmost: bool) {
        let mut st = self.lock();
        st.projected.set_frontmost(frontmost);
        let before = st.actual.clone();
        st.actual.set_frontmost(frontmost);
        emit(&mut st, &before);
    }

    // ----- internals -----

    fn worker(&self, st: &mut State) -> Sender<Job> {
        if let Some(tx) = &st.worker {
            return tx.clone();
        }
        let (tx, rx) = mpsc::channel::<Job>();
        let weak: Weak<Inner> = Arc::downgrade(&self.inner);
        // The worker holds only a weak reference, and the sender lives in
        // the state, so the thread ends once the last world clone is gone.
        thread::spawn(move || {
            for job in rx {
                let now = Instant::now();
                if job.due > now {
                    thread::sleep(job.due - now);
                }
                let Some(inner) = weak.upgrade() else { return };
                let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
                if job.generation != st.generation {
                    continue;
                }
                st.pending = st.pending.saturating_sub(1);
                let before = st.actual.clone();
                let _ = st
                    .actual
                    .apply(job.app.as_ref(), &job.action, job.background, job.caps);
                emit(&mut st, &before);
            }
        });
        st.worker = Some(tx.clone());
        tx
    }
}

/// Sends one event per change between `before` and the current state.
fn emit(st: &mut State, before: &FixtureModel) {
    let kinds = changes(before, &st.actual);
    if kinds.is_empty() {
        return;
    }
    let app = AppId::from(APP_ID);
    for kind in kinds {
        let event = AxEvent {
            app: app.clone(),
            kind,
            at: Instant::now(),
            at_unix_ms: reflex_types::now_unix_ms(),
        };
        st.subscribers.retain(|tx| tx.send(event.clone()).is_ok());
    }
}

/// The notifications a real app would post for the change from `a` to `b`.
fn changes(a: &FixtureModel, b: &FixtureModel) -> Vec<AxEventKind> {
    if a == b {
        return Vec::new();
    }
    let (ta, tb) = (a.tree(), b.tree());
    let mut out = Vec::new();
    if ta.frontmost != tb.frontmost {
        out.push(AxEventKind::AppActivation);
    }
    let old = flatten(&ta);
    let new = flatten(&tb);
    let old_map: HashMap<&str, &AxNode> = old.iter().map(|(k, n)| (k.as_str(), *n)).collect();
    let new_map: HashMap<&str, &AxNode> = new.iter().map(|(k, n)| (k.as_str(), *n)).collect();
    let (mut focus, mut selection) = (false, false);
    for (key, n) in &new {
        match old_map.get(key.as_str()) {
            None => out.push(AxEventKind::Created),
            Some(o) => {
                // A change of `enabled` alone sends nothing: macOS has no
                // notification for it. In this app it never changes alone
                // (the reaction cells change title with it, the message field
                // changes with the window title).
                if o.title != n.title {
                    out.push(AxEventKind::TitleChanged);
                }
                if o.value != n.value {
                    out.push(AxEventKind::ValueChanged);
                }
                focus |= o.focused != n.focused;
                selection |= o.selected != n.selected;
            }
        }
    }
    for (key, _) in &old {
        if !new_map.contains_key(key.as_str()) {
            out.push(AxEventKind::Destroyed);
        }
    }
    // A secure field's value never shows in the tree, but a real app still
    // posts a value change for it.
    if a.password_differs(b) {
        out.push(AxEventKind::ValueChanged);
    }
    if focus {
        out.push(AxEventKind::FocusChanged);
    }
    if selection {
        out.push(AxEventKind::SelectionChanged);
    }
    out
}

fn flatten(tree: &AxTree) -> Vec<(String, &AxNode)> {
    let mut out = Vec::new();
    tree.root.walk(&mut |n| {
        let key = n.identifier.clone().unwrap_or_else(|| n.role.clone());
        out.push((key, n));
    });
    out
}

/// The action as it may be logged: password text is replaced.
fn redact(model: &FixtureModel, action: &StepAction) -> StepAction {
    let in_password = model.focus() == Some(Focus::Password);
    match action {
        StepAction::Type(_) if in_password => StepAction::Type(REDACTED.into()),
        StepAction::Press(chord) if in_password => {
            // Printable keys typed into the password field are secret.
            let printable = chord
                .parse::<KeyChord>()
                .map(|c| c.key.chars().count() == 1 || c.key == "space")
                .unwrap_or(true);
            if printable {
                StepAction::Press(REDACTED.into())
            } else {
                action.clone()
            }
        }
        StepAction::AxSet { target, .. }
            if matches!(model.resolve(target), Ok((Element::Password, _))) =>
        {
            StepAction::AxSet {
                target: target.clone(),
                value: REDACTED.into(),
            }
        }
        other => other.clone(),
    }
}

fn check_app(app: &AppId) -> Result<(), AxError> {
    if app.as_str() == APP_ID {
        Ok(())
    } else {
        Err(AxError::AppNotFound(app.clone()))
    }
}

impl AxSource for FixtureWorld {
    fn trusted(&self) -> bool {
        self.lock().trusted
    }

    fn frontmost(&self) -> Result<AppId, AxError> {
        let st = self.lock();
        if st.actual.frontmost() {
            Ok(AppId::from(APP_ID))
        } else {
            Err(AxError::AppNotFound(AppId::from(APP_ID)))
        }
    }

    /// `Ok(true)` while the fixture runs (from the start, after a launch or a
    /// deep link), `Ok(false)` after a quit. Any other app is unknown to this
    /// world: [`AxError::AppNotFound`], which callers read as "not known".
    /// Like the process list it stands for, this ignores [`set_trusted`].
    ///
    /// [`set_trusted`]: FixtureWorld::set_trusted
    fn running(&self, app: &AppId) -> Result<bool, AxError> {
        check_app(app)?;
        Ok(self.lock().actual.running())
    }

    fn snapshot(&self, app: &AppId) -> Result<AxTree, AxError> {
        let st = self.lock();
        if !st.trusted {
            return Err(AxError::NotTrusted);
        }
        check_app(app)?;
        let mut tree = st.actual.tree();
        tree.captured_unix_ms = reflex_types::now_unix_ms();
        Ok(tree)
    }

    fn subscribe(&self, app: &AppId) -> Result<Receiver<AxEvent>, AxError> {
        let mut st = self.lock();
        if !st.trusted {
            return Err(AxError::NotTrusted);
        }
        check_app(app)?;
        let (tx, rx) = mpsc::channel();
        st.subscribers.push(tx);
        Ok(rx)
    }
}

impl InputSink for FixtureWorld {
    fn perform(
        &self,
        app: Option<&AppId>,
        action: &StepAction,
        background: bool,
    ) -> Result<(), ActError> {
        let mut st = self.lock();
        let caps = st.caps;
        let logged = redact(&st.projected, action);
        let result = st.projected.apply(app, action, background, caps);
        st.log.push(LogEntry {
            app: app.cloned(),
            action: logged,
            background,
            result: result.clone(),
        });
        result.as_ref().map_err(Clone::clone)?;
        if st.delay.is_zero() && st.pending == 0 {
            let next = st.projected.clone();
            let before = std::mem::replace(&mut st.actual, next);
            emit(&mut st, &before);
        } else {
            let job = Job {
                due: Instant::now() + st.delay,
                generation: st.generation,
                app: app.cloned(),
                action: action.clone(),
                background,
                caps,
            };
            let tx = self.worker(&mut st);
            st.pending += 1;
            if tx.send(job).is_err() {
                st.pending -= 1;
                return Err(ActError::Platform("the fixture worker stopped".into()));
            }
        }
        result
    }
}
