//! The streaming matcher: transcript events in, routing decisions out.
//!
//! Prepare early, commit late (amendment 2):
//!
//! - On a partial transcript only invisible work is decided: the intended
//!   outcome sentence, narrowed candidates, entities resolved to ids, deep
//!   links built, the tier 3 connection opened (when no trigger fits), and
//!   the target app launched hidden. An irreversible frame or routine
//!   prepares nothing with an external effect: no launch, no connection.
//! - The commit, the visible action, is decided once, at the
//!   end-of-utterance signal ([`TranscriptUpdate::EndOfUtterance`] or
//!   [`Matcher::on_key_release`], whichever comes first), when tier 1
//!   resolves every clause of the request confidently and none is
//!   irreversible. Anything else waits for the final transcript, where
//!   tier 2 and tier 3 may run.
//! - When the final transcript changes a request already committed, a
//!   correction names the opposite routine, or says that none is known.
//! - Apps launched hidden for this utterance and not used by the request
//!   are listed in a release decision.

use crate::candidates::{CandidateItem, CandidateSource};
use crate::decision::{Action, Decision, Prepare, RaceReport, ShadowHit, Stage, Undo};
use crate::entities::EntityLookup;
use crate::escalate::{
    Clock, EscalateError, Escalation, EscalationRequest, Escalator, SystemClock,
};
use crate::frames::Frames;
use crate::normalize::{is_correction, is_negation, normalize};
use crate::plan::{cuts, only_opens_app, route_opens_app, sentence, AppNames};
use crate::tier1::{Hearing, PendingSlot, Tier1, Tier1Match, Tier1Outcome, Tier1Result};
use crate::vocab::{
    control_request, Context as CorrectionContext, ControlRequest, CorrectConfig, Corrected,
    Corrector, Vocabulary,
};
use crate::EntityResolver;
use reflex_decide::{
    confirm_question, intent_question, read_confirm, read_intent, read_slot, screen_text,
    slot_question, Abstain, ConfirmChoice, IntentChoice, Shortlist, SlotChoice, CONFIRM_YES,
};
use reflex_types::{
    render_url, AppId, CancelToken, DecideAnswer, DecideContext, DecideError, DecisionModel,
    Embedder, Entity, ObjectType, Resolve, RiskClass, Route, Routine, RoutineId, SlotValue,
    SlotValues, Status, Store, StoreError, Tier, TranscriptEvent, TranscriptUpdate,
};
use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use thiserror::Error;

/// Settings of the matcher.
#[derive(Debug, Clone, PartialEq)]
pub struct MatchConfig {
    /// Two candidates whose confidence differs by less than this are
    /// ambiguous. Default 0.05.
    pub ambiguity_margin: f32,
    /// Routines put to the decision model in one intent question, at most.
    /// Default 5.
    pub shortlist_k: usize,
    /// Restrict the tier 2 shortlist to routines of the verb frame the
    /// request starts with. Default true.
    pub restrict_to_frame: bool,
    /// A partial with no trigger match and at least this many words opens
    /// the tier 3 connection. Default 3.
    pub connect_after_words: usize,
    /// After tier 2 picks a routine, escalate instead of acting when the
    /// request has content words the routine does not account for
    /// ([`Tier1::residue`]). Default true.
    pub residue_rule: bool,
}

impl Default for MatchConfig {
    fn default() -> Self {
        MatchConfig {
            ambiguity_margin: 0.05,
            shortlist_k: 5,
            restrict_to_frame: true,
            connect_after_words: 3,
            residue_rule: true,
        }
    }
}

/// The matcher failed.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum MatchError {
    /// The store failed.
    #[error(transparent)]
    Store(#[from] StoreError),
    /// The embedder failed while building or using the shortlist.
    #[error("shortlist: {0}")]
    Shortlist(DecideError),
}

/// An [`Embedder`] behind an `Arc`, so the shortlist can hold any embedder.
#[derive(Clone)]
pub struct SharedEmbedder(pub Arc<dyn Embedder>);

impl Embedder for SharedEmbedder {
    fn name(&self) -> &str {
        self.0.name()
    }

    fn embed(&self, text: &str) -> Result<Vec<f32>, DecideError> {
        self.0.embed(text)
    }
}

#[derive(Debug, Default)]
struct Utterance {
    start: Option<u64>,
    last_partial: String,
    /// End of the request: the first end-of-utterance signal.
    end: Option<u64>,
    /// What was committed at the end signal: routine and slots per fire.
    committed: Option<Vec<(RoutineId, SlotValues)>>,
    /// The words that were committed at the end signal.
    committed_words: Vec<String>,
    /// Keys of prepare and intended decisions already sent.
    sent: HashSet<String>,
    /// Apps prepared with a hidden launch: app and bundle id.
    launched: Vec<(AppId, String)>,
    /// The vocabulary correction of the final being matched, if any: a
    /// restart never drops a word it wrote.
    vocab: Option<Corrected>,
}

/// One step of a request resolved by tier 1 alone.
#[derive(Debug, Clone, PartialEq)]
pub struct Intent {
    /// The routine.
    pub routine: RoutineId,
    /// Its slot values.
    pub slots: SlotValues,
    /// True when every slot is filled.
    pub complete: bool,
    /// True when it must be treated as irreversible.
    pub irreversible: bool,
    /// Why it is dropped from the request, when a later step makes it
    /// redundant.
    pub dropped: Option<String>,
}

/// One clause of a resolved request.
struct Clause {
    words: Vec<String>,
    result: Tier1Result,
}

/// Consumes transcript events and typed requests, returns routing decisions.
///
/// It never executes anything. See the crate documentation for the rules.
pub struct Matcher {
    tier1: Tier1,
    config: MatchConfig,
    bundles: HashMap<String, String>,
    app_names: AppNames,
    decider: Option<Arc<dyn DecisionModel>>,
    shortlist: Option<Shortlist<SharedEmbedder>>,
    escalator: Option<Arc<dyn Escalator>>,
    clock: Arc<dyn Clock>,
    frontmost_app: Option<AppId>,
    /// The front window as tier 2 reads it ([`screen_text`]: secure values
    /// cleared, secrets redacted). Only put into decision questions.
    screen: Option<String>,
    utt: Utterance,
    corrector: Option<Corrector>,
    vocabulary: Arc<Vocabulary>,
    correction_context: CorrectionContext,
}

impl std::fmt::Debug for Matcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Matcher")
            .field("routines", &self.tier1.len())
            .field(
                "decider",
                &self.decider.as_ref().map(|d| d.name().to_owned()),
            )
            .field("escalator", &self.escalator.is_some())
            .field("screen", &self.screen.is_some())
            .finish_non_exhaustive()
    }
}

/// Verbs whose request takes an app away rather than needing it running.
pub const EXIT_VERBS: &[&str] = &[
    "quit", "close", "hide", "minimize", "minimise", "exit", "switch",
];

/// Direct calls that close, minimize or hide the front app's window.
const EXIT_CALLS: &[&str] = &["window.close", "window.minimize", "app.hide"];

/// Apple system UI helpers, by lowercase bundle id. They have no Dock
/// presence of their own: a quit, close or hide routine never targets one
/// by name (a misheard "close chrome" heard as "close control" must not
/// quit Mission Control). Their other routines (show Mission Control)
/// stay.
pub const SYSTEM_HELPERS: &[&str] = &[
    "com.apple.dock",
    "com.apple.exposelauncher",
    "com.apple.launchpad.launcher",
    "com.apple.apps.launcher",
    "com.apple.loginwindow",
    "com.apple.controlcenter",
    "com.apple.spotlight",
    "com.apple.systemuiserver",
    "com.apple.notificationcenterui",
    "com.apple.windowmanager",
    "com.apple.wallpaper.agent",
    "com.apple.coreservices.uiagent",
];

/// True for a system UI helper's bundle id ([`SYSTEM_HELPERS`]).
pub fn system_helper(bundle: &str) -> bool {
    SYSTEM_HELPERS.contains(&bundle.to_lowercase().as_str())
}

/// True when a routine takes its app away instead of needing it running:
/// switch back, a quit routine, an exit verb (its own or its frame's,
/// `frame_verb`), a quit step, a close, minimize or hide call, or a goal
/// that holds only with the app gone or hidden.
pub fn takes_app_away(r: &Routine, frame_verb: Option<&str>) -> bool {
    let id = r.id.as_str();
    id == "switch.back"
        || id.starts_with("quit.")
        || r.verb
            .as_deref()
            .into_iter()
            .chain(frame_verb)
            .any(|v| EXIT_VERBS.contains(&v))
        || r.routes
            .iter()
            .flat_map(Route::steps)
            .any(|s| match &s.action {
                reflex_types::StepAction::Quit(_) => true,
                reflex_types::StepAction::Call { name, .. } => EXIT_CALLS.contains(&name.as_str()),
                _ => false,
            })
        || r.goal.as_deref().is_some_and(|g| {
            let g = g.replace(' ', "");
            g.contains("!frontmost(") || g.contains("!running(") || g.contains("hidden(")
        })
}

/// The app a routine acts on: its `valid_for` app, else the app of its
/// first quit step.
fn routine_app(r: &Routine) -> Option<String> {
    r.valid_for
        .as_ref()
        .map(|v| v.app.as_str().to_owned())
        .or_else(|| {
            r.routes
                .iter()
                .flat_map(Route::steps)
                .find_map(|s| match &s.action {
                    reflex_types::StepAction::Quit(a) => Some(a.clone()),
                    _ => None,
                })
        })
}

/// Most nodes of the front window put into a tier 2 question. A cap on
/// prompt length, not a measured optimum.
pub const SCREEN_NODES: usize = 60;

/// Why tier 2 abstained, for the explanation.
fn abstain_reason(a: &Abstain) -> String {
    match a {
        Abstain::NoneOfThese { prob } => format!("none of these ({prob:.2})"),
        Abstain::BelowFloor { prob, floor, .. } => {
            format!("best option {prob:.2} below {floor:.2}")
        }
        Abstain::Tie { prob } => format!("two options tie at {prob:.2}"),
        Abstain::Invalid(e) => format!("invalid answer: {e}"),
        Abstain::Failed(e) => format!("failed: {e}"),
    }
}

/// Label of an entity in a slot question: name and identifiers.
fn entity_label(e: &reflex_types::Entity) -> String {
    let ids: Vec<String> = e.ids.iter().map(|(k, v)| format!("{k} {v}")).collect();
    if ids.is_empty() {
        e.name.clone()
    } else {
        format!("{} ({})", e.name, ids.join(", "))
    }
}

fn slot_key(slots: &SlotValues) -> String {
    let mut k = String::new();
    for (name, v) in slots {
        k.push_str(&format!("|{name}="));
        match v {
            SlotValue::Text(t) => k.push_str(t),
            SlotValue::Entity(e) => {
                k.push_str(&e.name);
                for (f, id) in &e.ids {
                    k.push_str(&format!(",{f}:{id}"));
                }
            }
        }
    }
    k
}

/// Facts shared by every decision about one request.
struct Req<'a> {
    text: &'a str,
    words: Vec<String>,
    at: u64,
    start: u64,
    end: Option<u64>,
    stage: Stage,
    shadow: Vec<ShadowHit>,
    clause: usize,
    clauses: usize,
}

impl Matcher {
    /// A matcher over these routines. With a store, `entity_cache` slots are
    /// resolved through its entity cache and its app maps give display names
    /// and bundle ids; without one, entity slots stay unresolved.
    pub fn new(
        routines: Vec<Routine>,
        store: Option<Arc<dyn Store>>,
        config: MatchConfig,
    ) -> Result<Self, MatchError> {
        Self::build(routines, store, None, Frames::default(), config)
    }

    /// A matcher over every routine in the store (the routine table and the
    /// app maps' routines), with the store's entity cache.
    pub fn from_store(store: Arc<dyn Store>, config: MatchConfig) -> Result<Self, MatchError> {
        let routines = store.all_routines(None)?;
        Self::new(routines, Some(store), config)
    }

    /// A matcher with every input given: routines, the store, a source of
    /// candidates (installed apps, tabs, recent files) and the verb frames.
    pub fn build(
        routines: Vec<Routine>,
        store: Option<Arc<dyn Store>>,
        candidates: Option<&dyn CandidateSource>,
        frames: Frames,
        config: MatchConfig,
    ) -> Result<Self, MatchError> {
        // A system UI helper is never quit, closed or hidden by name.
        let routines: Vec<Routine> = routines
            .into_iter()
            .filter(|r| {
                !(takes_app_away(r, None) && routine_app(r).is_some_and(|a| system_helper(&a)))
            })
            .collect();
        let mut names: Vec<CandidateItem> = Vec::new();
        let mut app_names = AppNames::new();
        if let Some(src) = candidates {
            for o in [
                ObjectType::App,
                ObjectType::Tab,
                ObjectType::File,
                ObjectType::Folder,
                ObjectType::SettingsPane,
                ObjectType::Window,
                ObjectType::Media,
            ] {
                names.extend(src.candidates(o));
            }
            // Installed apps: the name the system shows, by bundle id.
            for c in names.iter().filter(|c| c.object == ObjectType::App) {
                if let Some(b) = &c.bundle_id {
                    app_names.add(&c.name, &[b]);
                }
            }
        }
        let mut mapped_apps: Vec<String> = Vec::new();
        let resolver = match &store {
            Some(s) => {
                for map in s.app_maps()? {
                    mapped_apps.push(map.bundle_id.clone());
                    let display = map.names.first().map_or(map.app.as_str(), String::as_str);
                    let mut keys: Vec<&str> = vec![&map.bundle_id, map.app.as_str()];
                    keys.extend(map.names.iter().map(String::as_str));
                    app_names.add(display, &keys);
                    names.push(CandidateItem::app(map.app.as_str(), &map.bundle_id));
                    for n in &map.names {
                        names.push(CandidateItem::app(n, &map.bundle_id));
                    }
                }
                EntityResolver::new(s.clone(), config.ambiguity_margin)?
            }
            None => EntityResolver::empty(),
        };
        // An app no candidate or map names (found on demand after the
        // installed list was read): named from its generated open routine.
        for r in &routines {
            app_names.add_from_open_routine(r);
        }
        let mut bundles = HashMap::new();
        for n in &names {
            if let Some(b) = &n.bundle_id {
                bundles
                    .entry(n.name.to_lowercase())
                    .or_insert_with(|| b.clone());
            }
        }
        let mut tier1 = Tier1::new(routines, &names, resolver, frames, config.ambiguity_margin);
        tier1.set_app_names(app_names.clone());
        let mapped: Vec<&str> = mapped_apps.iter().map(String::as_str).collect();
        tier1.set_mapped_apps(&mapped);
        Ok(Matcher {
            tier1,
            config,
            bundles,
            app_names,
            decider: None,
            shortlist: None,
            escalator: None,
            clock: Arc::new(SystemClock),
            frontmost_app: None,
            screen: None,
            utt: Utterance::default(),
            corrector: None,
            vocabulary: Arc::new(Vocabulary::default()),
            correction_context: CorrectionContext::default(),
        })
    }

    /// Adds vocabulary correction of final transcripts (D35). The corrector
    /// protects the matcher's trigger words and verb frames. Correction runs
    /// on the final transcript before matching; every decision made on a
    /// corrected transcript carries the [`Corrected`] result.
    pub fn with_correction(mut self, config: CorrectConfig, vocabulary: Arc<Vocabulary>) -> Self {
        self.corrector = Some(Corrector::for_tier1(config, &self.tier1));
        self.vocabulary = vocabulary;
        self
    }

    /// Replaces the vocabulary, after the terms changed.
    pub fn set_vocabulary(&mut self, vocabulary: Arc<Vocabulary>) {
        self.vocabulary = vocabulary;
    }

    /// Sets what is on screen and in the project, for the next corrections.
    /// Its `now_unix_ms` is replaced by the final transcript's time.
    pub fn set_correction_context(&mut self, context: CorrectionContext) {
        self.correction_context = context;
    }

    /// Corrects a final transcript as the matcher would, without matching.
    pub fn correct(&self, raw: &str, at_unix_ms: u64) -> Option<Corrected> {
        let c = self.corrector.as_ref()?;
        let ctx = CorrectionContext {
            now_unix_ms: at_unix_ms,
            ..self.correction_context.clone()
        };
        Some(c.correct(raw, &self.vocabulary, &ctx))
    }

    fn control(&self, c: ControlRequest, text: &str, at: u64, stage: Stage) -> Decision {
        let req = Req {
            text,
            words: normalize(text),
            at,
            start: self.start(at),
            end: Some(self.utt.end.unwrap_or(at)),
            stage,
            shadow: Vec::new(),
            clause: 0,
            clauses: 1,
        };
        self.decision(
            &req,
            Tier::Reflex,
            Action::Control(c),
            None,
            SlotValues::new(),
            1.0,
            format!("{text:?} is a control request for the app, not a routine"),
        )
    }

    /// A final transcript: control request, or correction then matching.
    fn on_final_raw(&mut self, raw: &str, at: u64) -> Result<Vec<Decision>, MatchError> {
        if let Some(c) = control_request(raw) {
            return Ok(vec![self.control(c, raw, at, Stage::Final)]);
        }
        let corrected = self.correct(raw, at).filter(Corrected::changed);
        let text = corrected
            .as_ref()
            .map_or(raw, |c| c.text.as_str())
            .to_owned();
        self.utt.vocab = corrected.clone();
        let mut out = self.on_final(&text, at)?;
        if let Some(c) = corrected {
            for d in &mut out {
                let irreversible = d
                    .routine
                    .as_ref()
                    .is_some_and(|r| self.tier1.irreversible(r));
                d.confirm_correction =
                    d.confirm_correction || !c.confirm.is_empty() || irreversible;
                d.explanation = format!("corrected {:?} to {:?}; {}", c.raw, c.text, d.explanation);
                // A restart of the corrected text: the vocabulary's own
                // entries are kept as they are (their source decides what
                // may be stored, sent or acted on), and each restart entry
                // (dropped words only, never a word the vocabulary wrote)
                // is moved to the raw transcript's word positions.
                let mut merged = c.clone();
                if let Some(own) = d.correction.as_ref().filter(|o| {
                    o.raw == c.text
                        && !o.corrections.is_empty()
                        && o.corrections
                            .iter()
                            .all(|x| x.rule == reflex_types::CorrectionRule::Restart)
                }) {
                    let to_raw = raw_positions(&c);
                    let moved: Option<Vec<reflex_types::Correction>> = own
                        .corrections
                        .iter()
                        .map(|x| {
                            let first = (*to_raw.get(x.first_word)?)?;
                            let last = (*to_raw.get(x.last_word)?)?;
                            Some(reflex_types::Correction {
                                first_word: first,
                                last_word: last,
                                ..x.clone()
                            })
                        })
                        .collect();
                    match moved {
                        Some(moved) => {
                            merged.text = own.text.clone();
                            merged.corrections.extend(moved);
                            merged.corrections.sort_by_key(|x| x.first_word);
                            // The indexes of `confirm` follow their entries.
                            merged.confirm = c
                                .confirm
                                .iter()
                                .filter_map(|&i| {
                                    let e = c.corrections.get(i)?;
                                    merged.corrections.iter().position(|x| x == e)
                                })
                                .collect();
                        }
                        // Positions that cannot be traced: ask.
                        None => d.confirm_correction = true,
                    }
                }
                d.correction = Some(merged);
            }
        }
        Ok(out)
    }

    /// Adds tier 2: the decision model and the embedder of the shortlist.
    /// The shortlist holds the active routines.
    pub fn with_decider(
        mut self,
        model: Arc<dyn DecisionModel>,
        embedder: Arc<dyn Embedder>,
    ) -> Result<Self, MatchError> {
        let active: Vec<Routine> = self
            .tier1
            .routines()
            .filter(|r| r.status == Status::Active)
            .cloned()
            .collect();
        self.shortlist = Some(
            Shortlist::build(SharedEmbedder(embedder), &active).map_err(MatchError::Shortlist)?,
        );
        self.decider = Some(model);
        Ok(self)
    }

    /// Adds tier 3. Without one, decisions that need tier 3 carry
    /// [`Action::Escalate`] and the caller starts it.
    pub fn with_escalator(mut self, escalator: Arc<dyn Escalator>) -> Self {
        self.escalator = Some(escalator);
        self
    }

    /// Replaces the clock that stamps decisions made after a model call.
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Sets the frontmost app, given to the decision model as context. It
    /// sets the matching scope (plan v2, section 7.4): a routine of an app
    /// is a candidate only when its app is in front or named by the
    /// request, unless it only opens, brings forward or quits its app
    /// ([`Tier1::in_scope`]). It also breaks a tie between loose tier 1
    /// matches ([`Tier1`]). `None` (a typed request from the command line):
    /// only global routines and those whose request names their app.
    pub fn set_frontmost_app(&mut self, app: Option<AppId>) {
        self.tier1.set_frontmost(app.clone());
        self.frontmost_app = app;
    }

    /// Sets the front window's tree for tier 2 questions, or clears it
    /// with `None`. Only its redacted text is kept ([`screen_text`], at most
    /// [`SCREEN_NODES`] nodes), and only with a decision model set: without
    /// one nothing is read. Tier 1 never looks at it.
    pub fn set_screen_tree(&mut self, tree: Option<&reflex_types::AxTree>) {
        self.screen = match (tree, &self.decider) {
            (Some(t), Some(_)) => Some(screen_text(t, SCREEN_NODES)),
            _ => None,
        };
    }

    /// How an app is shown to the user: its display name from the installed
    /// apps or the app maps, else a readable form of its id.
    pub fn app_display_name(&self, app: &AppId) -> String {
        self.app_names.display(app.as_str())
    }

    /// Records the display name of an app, replacing what the matcher had
    /// for any of `keys` (its bundle identifier, other names). For an app
    /// the matcher was not built with: found on demand
    /// (`SqliteStore::add_found_app`) after the installed list was read.
    /// Call it after building or rebuilding the matcher, with the found
    /// app's `name` and `bundle_id`, so its sentence reads `Open Zorblax
    /// (Beta)`. Without it, the name comes from the app's generated open
    /// routine (`Open Zorblax Beta`), never from its bundle identifier.
    pub fn add_app_name(&mut self, display: &str, keys: &[&str]) {
        self.app_names.set(display, keys);
        self.tier1.set_app_names(self.app_names.clone());
    }

    /// The display names of the apps this matcher knows, for
    /// [`crate::plan::sentence`].
    pub fn app_names(&self) -> &AppNames {
        &self.app_names
    }

    /// The tier 1 engine, for direct matching and benchmarks.
    pub fn tier1(&self) -> &Tier1 {
        &self.tier1
    }

    /// The settings.
    pub fn config(&self) -> &MatchConfig {
        &self.config
    }

    /// Changes whether the tier 2 shortlist is restricted to the request's
    /// verb frame.
    pub fn set_restrict_to_frame(&mut self, on: bool) {
        self.config.restrict_to_frame = on;
    }

    /// Handles one transcript event.
    pub fn on_event(&mut self, event: &TranscriptEvent) -> Result<Vec<Decision>, MatchError> {
        let at = event.at_unix_ms;
        self.utt.start.get_or_insert(at);
        match &event.update {
            TranscriptUpdate::Partial(text) => self.on_partial(text, at),
            TranscriptUpdate::EndOfUtterance => self.on_end(at),
            // The raw text of the final that follows: for the caller, which
            // decides which text to hand in as the final.
            TranscriptUpdate::Heard(_) => Ok(Vec::new()),
            TranscriptUpdate::Final { text, .. } => {
                let out = self.on_final_raw(text, at);
                self.utt = Utterance::default();
                // The screen text belongs to this request only.
                self.screen = None;
                out
            }
        }
    }

    /// The push-to-talk key was released: an end-of-utterance signal. Only
    /// the first end signal of an utterance counts.
    pub fn on_key_release(&mut self, at_unix_ms: u64) -> Result<Vec<Decision>, MatchError> {
        self.utt.start.get_or_insert(at_unix_ms);
        self.on_end(at_unix_ms)
    }

    /// Handles a typed request: resolved and committed at once, with no
    /// preparation. An utterance in progress is not affected.
    pub fn on_typed(&mut self, text: &str, at_unix_ms: u64) -> Result<Vec<Decision>, MatchError> {
        let out = match control_request(text) {
            Some(c) => Ok(vec![self.control(c, text, at_unix_ms, Stage::Typed)]),
            None => self.resolve_and_route(text, at_unix_ms, at_unix_ms, at_unix_ms, Stage::Typed),
        };
        // The screen text belongs to this request only.
        self.screen = None;
        out
    }

    /// Reads events until the channel closes and sends every decision.
    /// Stops early when the decision receiver is gone or on an error.
    pub fn run(
        &mut self,
        events: Receiver<TranscriptEvent>,
        decisions: Sender<Decision>,
    ) -> Result<(), MatchError> {
        for event in events {
            for d in self.on_event(&event)? {
                if decisions.send(d).is_err() {
                    return Ok(());
                }
            }
        }
        Ok(())
    }

    fn start(&self, at: u64) -> u64 {
        self.utt.start.unwrap_or(at)
    }

    // ----- Resolving a request into clauses -----

    /// Resolves words into clauses: the whole request when tier 1 matches
    /// it, otherwise the first cut at clause joints whose every clause
    /// tier 1 matches (a clause that names no app may borrow the app of the
    /// clause before it), otherwise the whole request.
    ///
    /// With `partial` (a partial transcript, or the end of the utterance)
    /// app names are heard only in full and only the strict passes run
    /// ([`Hearing::Partial`]); otherwise the whole request is heard as
    /// [`Hearing::Whole`] and each clause of a cut as [`Hearing::Clause`].
    fn clauses(&self, words: &[String], partial: bool) -> Result<Vec<Clause>, MatchError> {
        let (whole_h, clause_h) = if partial {
            (Hearing::Partial, Hearing::Partial)
        } else {
            (Hearing::Whole, Hearing::Clause)
        };
        // The whole request as written first, then its clauses, and only
        // then the whole request loosely: a loose slot would otherwise
        // swallow the second clause (`open {channel}` taking `slack and dm
        // jack smith`).
        let whole = self.tier1.match_words_strict_as(words.to_vec(), whole_h)?;
        // On the final, a match with a slot still open (`dm jack on
        // slack`, the slot holding the app) may do better as clauses or
        // with the app qualifier taken off; on a partial it stands.
        if whole.confident().is_some_and(|m| partial || m.complete()) {
            return Ok(vec![Clause {
                words: words.to_vec(),
                result: whole,
            }]);
        }
        'cuts: for cut in cuts(words) {
            let mut out: Vec<Clause> = Vec::new();
            for part in cut {
                let mut r = self.tier1.match_clause_as(part.clone(), clause_h, words)?;
                let mut used = part.clone();
                if r.confident().is_none() {
                    let app = out
                        .last()
                        .and_then(|c| c.result.confident())
                        .and_then(|m| m.app.clone());
                    let Some(app) = app else { continue 'cuts };
                    let mut found = false;
                    for joint in ["on", "in"] {
                        let mut w = part.clone();
                        w.push(joint.into());
                        w.push(app.to_string());
                        let r2 = self.tier1.match_clause_as(w.clone(), clause_h, words)?;
                        if r2.confident().is_some() {
                            r = r2;
                            used = w;
                            found = true;
                            break;
                        }
                    }
                    if !found {
                        continue 'cuts;
                    }
                }
                out.push(Clause {
                    words: used,
                    result: r,
                });
            }
            return Ok(out);
        }
        Ok(vec![Clause {
            words: words.to_vec(),
            result: self.tier1.match_words_as(words.to_vec(), whole_h)?,
        }])
    }

    /// For each clause, why it is redundant, if it is: an "open X" clause
    /// before a clause whose fastest route opens X itself, or a repeat of an
    /// earlier clause.
    fn redundant(&self, clauses: &[Clause]) -> Vec<Option<String>> {
        let matches: Vec<Option<&Tier1Match>> =
            clauses.iter().map(|c| c.result.confident()).collect();
        let mut out = vec![None; clauses.len()];
        for (i, m) in matches.iter().enumerate() {
            let Some(m) = m else { continue };
            if matches[..i]
                .iter()
                .flatten()
                .any(|p| p.routine == m.routine && p.slots == m.slots)
            {
                out[i] = Some(format!("{} already asked for earlier", m.routine));
                continue;
            }
            let Some(r) = self.tier1.routine(&m.routine) else {
                continue;
            };
            // Only a routine that launches or brings forward its app and
            // does nothing else (`show the week view` does more).
            if !only_opens_app(r, self.tier1.frames()) || !crate::tier1::app_level(r) {
                continue;
            }
            let opens_it = |n: &Tier1Match| {
                n.routine != m.routine
                    && n.app.is_some()
                    && n.app == m.app
                    && self.tier1.routine(&n.routine).is_some_and(route_opens_app)
            };
            // A later step that opens the app itself, or an earlier one
            // that did more than open it (`week view and calendar`: the
            // app's routine wins over merely opening the app).
            let later = matches[i + 1..].iter().flatten().find(|n| opens_it(n));
            let earlier = || {
                matches[..i].iter().flatten().find(|n| {
                    opens_it(n)
                        && self
                            .tier1
                            .routine(&n.routine)
                            .is_some_and(|r| !crate::tier1::app_level(r))
                })
            };
            if let Some(n) = later.or_else(earlier) {
                out[i] = Some(format!(
                    "{}'s fastest route opens {} itself",
                    n.routine,
                    m.app.as_ref().map(AppId::as_str).unwrap_or_default()
                ));
            }
        }
        out
    }

    /// The steps tier 1 resolves a text into, in order, with the redundant
    /// ones marked. Clauses tier 1 does not resolve confidently are left
    /// out. Pure: the utterance state is not touched.
    pub fn resolve_intents(&self, text: &str) -> Result<Vec<Intent>, MatchError> {
        let clauses = self.clauses(&normalize(text), false)?;
        let dropped = self.redundant(&clauses);
        Ok(clauses
            .iter()
            .zip(dropped)
            .filter_map(|(c, d)| {
                c.result.confident().map(|m| Intent {
                    routine: m.routine.clone(),
                    slots: m.slots.clone(),
                    complete: m.complete(),
                    irreversible: m.irreversible,
                    dropped: d,
                })
            })
            .collect())
    }

    // ----- Partials: prepare only -----

    fn send_once(&mut self, key: String) -> bool {
        self.utt.sent.insert(key)
    }

    fn prepare(
        &self,
        req: &Req<'_>,
        routine: Option<RoutineId>,
        p: Prepare,
        conf: f32,
    ) -> Decision {
        self.decision(
            req,
            Tier::Reflex,
            Action::Prepare(p),
            routine,
            SlotValues::new(),
            conf,
            "prepare on a partial transcript: invisible".into(),
        )
    }

    fn bundle_of(&self, app: &AppId) -> Option<String> {
        self.bundles.get(&app.as_str().to_lowercase()).cloned()
    }

    fn on_partial(&mut self, text: &str, at: u64) -> Result<Vec<Decision>, MatchError> {
        self.utt.last_partial = text.to_owned();
        if self.utt.end.is_some() || control_request(text).is_some() {
            return Ok(Vec::new());
        }
        let words = normalize(text);
        let negated = words.iter().any(|w| is_negation(w));
        let clauses = self.clauses(&words, true)?;
        let start = self.start(at);
        let mut out = Vec::new();
        let n = clauses.len();
        let irreversible_verb = clauses.iter().any(|c| {
            c.result
                .frame
                .as_ref()
                .is_some_and(|f| f.risk == RiskClass::Irreversible)
        });
        let dropped = self.redundant(&clauses);
        for (i, c) in clauses.iter().enumerate() {
            let req = Req {
                text,
                words: c.words.clone(),
                at,
                start,
                end: None,
                stage: Stage::Partial,
                shadow: Vec::new(),
                clause: i,
                clauses: n,
            };
            match &c.result.outcome {
                Tier1Outcome::Match(m) => {
                    let Some(routine) = self.tier1.routine(&m.routine).cloned() else {
                        continue;
                    };
                    let key = format!("intent:{}{}", m.routine, slot_key(&m.slots));
                    if self.send_once(key) {
                        out.push(self.decision(
                            &req,
                            Tier::Reflex,
                            Action::Intended {
                                sentence: sentence(
                                    &routine,
                                    &self.literal_slots(text, &m.routine, m.slots.clone()),
                                    &self.app_names,
                                ),
                            },
                            Some(m.routine.clone()),
                            SlotValues::new(),
                            m.confidence,
                            format!("intent recognized on a partial: {}", m.describe()),
                        ));
                    }
                    for (slot, v) in &m.slots {
                        if let SlotValue::Entity(e) = v {
                            let key = format!("entity:{}:{slot}{}", m.routine, slot_key(&m.slots));
                            if self.send_once(key) {
                                out.push(self.prepare(
                                    &req,
                                    Some(m.routine.clone()),
                                    Prepare::Entity {
                                        routine: m.routine.clone(),
                                        slot: slot.clone(),
                                        entity: e.clone(),
                                    },
                                    m.confidence,
                                ));
                            }
                        }
                    }
                    if let Some(url) = first_link(&routine, &m.slots) {
                        if self.send_once(format!("link:{url}")) {
                            out.push(self.prepare(
                                &req,
                                Some(m.routine.clone()),
                                Prepare::DeepLink {
                                    routine: m.routine.clone(),
                                    url,
                                },
                                m.confidence,
                            ));
                        }
                    }
                    // A hidden launch has an external effect: never for an
                    // irreversible frame or routine, never on a negated
                    // request, never for a step made redundant, and never
                    // for a request that takes an app away (quit, close,
                    // hide, minimize, switch back): launching the app it
                    // quits would start it.
                    let frame_verb = c.result.frame.as_ref().map(|f| f.verb.as_str());
                    let launch_ok = !m.irreversible
                        && !irreversible_verb
                        && !negated
                        && dropped[i].is_none()
                        && !c.words.iter().any(|w| EXIT_VERBS.contains(&w.as_str()))
                        && !takes_app_away(&routine, frame_verb)
                        && !self
                            .tier1
                            .frames()
                            .of_routine(&routine)
                            .is_some_and(|f| EXIT_VERBS.contains(&f.verb.as_str()));
                    if let (true, Some(app)) = (launch_ok, &m.app) {
                        if let Some(bundle) = self.bundle_of(app) {
                            if !self.utt.launched.iter().any(|(_, b)| *b == bundle) {
                                self.utt.launched.push((app.clone(), bundle.clone()));
                                out.push(self.prepare(
                                    &req,
                                    Some(m.routine.clone()),
                                    Prepare::LaunchHidden {
                                        app: app.clone(),
                                        bundle_id: bundle,
                                    },
                                    m.confidence,
                                ));
                            }
                        }
                    }
                }
                Tier1Outcome::Ambiguous(ms) => {
                    let ids: Vec<RoutineId> = ms.iter().map(|m| m.routine.clone()).collect();
                    let key = format!("cand:{ids:?}");
                    if self.send_once(key) {
                        out.push(self.prepare(
                            &req,
                            None,
                            Prepare::Candidates { routines: ids },
                            0.0,
                        ));
                    }
                }
                Tier1Outcome::Weak(m) => {
                    let key = format!("cand:{}", m.routine);
                    if self.send_once(key) {
                        out.push(self.prepare(
                            &req,
                            None,
                            Prepare::Candidates {
                                routines: vec![m.routine.clone()],
                            },
                            m.confidence,
                        ));
                    }
                }
                Tier1Outcome::NoMatch => {
                    let long = c.words.len() >= self.config.connect_after_words;
                    if long && !irreversible_verb && !negated && self.send_once("connect".into()) {
                        out.push(self.prepare(&req, None, Prepare::ConnectTier3, 0.0));
                    }
                }
                Tier1Outcome::Vetoed { .. } | Tier1Outcome::MissingObject { .. } => {}
            }
        }
        Ok(out)
    }

    // ----- End of utterance: commit -----

    fn on_end(&mut self, at: u64) -> Result<Vec<Decision>, MatchError> {
        if self.utt.end.is_some() {
            return Ok(Vec::new());
        }
        self.utt.end = Some(at);
        let text = self.utt.last_partial.clone();
        if control_request(&text).is_some() {
            return Ok(Vec::new());
        }
        let words = normalize(&text);
        if words.is_empty() {
            return Ok(Vec::new());
        }
        let clauses = self.clauses(&words, true)?;
        // Commit only when tier 1 resolved every clause completely and none
        // is irreversible. Everything else waits for the final transcript.
        let all_ready = clauses.iter().all(|c| {
            c.result
                .confident()
                .is_some_and(|m| m.complete() && !m.irreversible)
        });
        if !all_ready {
            return Ok(Vec::new());
        }
        let start = self.start(at);
        let mut out =
            self.commit_clauses(&text, &clauses, at, start, Some(at), Stage::EndOfUtterance)?;
        self.utt.committed_words = words;
        self.utt.committed = Some(
            out.iter()
                .filter(|d| d.fires())
                .filter_map(|d| d.routine.clone().map(|r| (r, d.slots.clone())))
                .collect(),
        );
        let release = self.release(&text, &out, at, start, Some(at), Stage::EndOfUtterance);
        out.extend(release);
        Ok(out)
    }

    /// Decisions for resolved clauses: skip the redundant ones, settle the
    /// others.
    fn commit_clauses(
        &self,
        text: &str,
        clauses: &[Clause],
        at: u64,
        start: u64,
        end: Option<u64>,
        stage: Stage,
    ) -> Result<Vec<Decision>, MatchError> {
        let dropped = self.redundant(clauses);
        let n = clauses.len();
        let mut out = Vec::new();
        for (i, c) in clauses.iter().enumerate() {
            let req = Req {
                text,
                words: c.words.clone(),
                at,
                start,
                end,
                stage,
                shadow: c.result.shadow.iter().map(Tier1Match::shadow_hit).collect(),
                clause: i,
                clauses: n,
            };
            if let (Some(reason), Some(m)) = (&dropped[i], c.result.confident()) {
                out.push(self.decision(
                    &req,
                    Tier::Reflex,
                    Action::Skip {
                        reason: reason.clone(),
                    },
                    Some(m.routine.clone()),
                    m.slots.clone(),
                    m.confidence,
                    format!("dropped from the resolved request: {reason}"),
                ));
                continue;
            }
            out.push(self.route(&req, c.result.clone())?);
        }
        Ok(out)
    }

    /// The release decision for apps launched hidden and not used.
    fn release(
        &self,
        text: &str,
        decisions: &[Decision],
        at: u64,
        start: u64,
        end: Option<u64>,
        stage: Stage,
    ) -> Option<Decision> {
        let used: HashSet<AppId> = decisions
            .iter()
            .filter(|d| d.fires())
            .filter_map(|d| d.routine.as_ref())
            .filter_map(|r| self.tier1.routine(r))
            .filter_map(|r| r.valid_for.as_ref().map(|v| v.app.clone()))
            .collect();
        let unused: Vec<String> = self
            .utt
            .launched
            .iter()
            .filter(|(app, _)| !used.contains(app))
            .map(|(_, b)| b.clone())
            .collect();
        if unused.is_empty() {
            return None;
        }
        let req = Req {
            text,
            words: Vec::new(),
            at,
            start,
            end,
            stage,
            shadow: Vec::new(),
            clause: 0,
            clauses: 1,
        };
        Some(self.decision(
            &req,
            Tier::Reflex,
            Action::Release { bundle_ids: unused },
            None,
            SlotValues::new(),
            1.0,
            "apps launched hidden for this utterance that the request does not use".into(),
        ))
    }

    // ----- Final transcript -----

    fn on_final(&mut self, text: &str, at: u64) -> Result<Vec<Decision>, MatchError> {
        let start = self.start(at);
        let end = self.utt.end.unwrap_or(at);
        let Some(committed) = self.utt.committed.take() else {
            let mut out = self.resolve_and_route(text, at, start, end, Stage::Final)?;
            let release = self.release(text, &out, at, start, Some(end), Stage::Final);
            out.extend(release);
            return Ok(out);
        };
        let words = normalize(text);
        // The same words as at the end of the utterance (case and
        // punctuation aside): the same request, confirmed as committed.
        let same = words == self.utt.committed_words;
        let clauses = self.clauses(&words, false)?;
        let now: Vec<(RoutineId, SlotValues)> = if same {
            committed.clone()
        } else {
            let dropped = self.redundant(&clauses);
            clauses
                .iter()
                .zip(&dropped)
                .filter(|(_, d)| d.is_none())
                .filter_map(|(c, _)| c.result.confident())
                .filter(|m| m.complete())
                .map(|m| (m.routine.clone(), m.slots.clone()))
                .collect()
        };
        let req = Req {
            text,
            words: words.clone(),
            at,
            start,
            end: Some(end),
            stage: Stage::Final,
            shadow: Vec::new(),
            clause: 0,
            clauses: 1,
        };
        if now == committed {
            return Ok(vec![self.decision(
                &req,
                Tier::Reflex,
                Action::Confirmed,
                committed.first().map(|(r, _)| r.clone()),
                committed
                    .first()
                    .map(|(_, s)| s.clone())
                    .unwrap_or_default(),
                1.0,
                "the final transcript agrees with what was committed at the end of the utterance"
                    .into(),
            )]);
        }
        let mut out = Vec::new();
        for (fired, slots) in committed.iter().filter(|c| !now.contains(c)) {
            let undo = self.tier1.opposite_of(fired, slots)?;
            let explanation = match &undo {
                Some((m, via)) => format!(
                    "the final transcript contradicts {fired} committed at the end of the \
                     utterance; undo with {} (its opposite {via:?})",
                    m.routine
                ),
                None => format!(
                    "the final transcript contradicts {fired} committed at the end of the \
                     utterance; no opposite routine is known, so it cannot be undone automatically"
                ),
            };
            out.push(self.decision(
                &req,
                Tier::Reflex,
                Action::Correct {
                    fired: fired.clone(),
                    undo: undo.map(|(m, via)| Undo {
                        routine: m.routine,
                        slots: m.slots,
                        via,
                    }),
                },
                Some(fired.clone()),
                slots.clone(),
                1.0,
                explanation,
            ));
        }
        let fresh = self.resolve_and_route(text, at, start, end, Stage::Final)?;
        // A step committed already and still wanted is not run twice.
        out.extend(fresh.into_iter().map(|mut d| {
            let again = d.fires()
                && d.routine
                    .as_ref()
                    .is_some_and(|r| committed.contains(&(r.clone(), d.slots.clone())));
            if again {
                d.action = Action::Confirmed;
                d.explanation = format!("already committed: {}", d.explanation);
            }
            d
        }));
        Ok(out)
    }

    /// The full pipeline on a final transcript or typed request: clauses,
    /// then tier 1, tier 2 and tier 3 per clause.
    fn resolve_and_route(
        &self,
        text: &str,
        at: u64,
        start: u64,
        end: u64,
        stage: Stage,
    ) -> Result<Vec<Decision>, MatchError> {
        let words = normalize(text);
        let clauses = self.clauses(&words, false)?;
        // A false start or a self-correction, on the final only, when the
        // words as said resolve nothing.
        if stage == Stage::Final && clauses.iter().all(|c| c.result.confident().is_none()) {
            // A hyphen joins its parts in matching (`un-mute`); a false
            // start written with one (`quick-quit`) is tried split too.
            let split = normalize(&text.replace(['-', '\u{2010}', '\u{2011}'], " "));
            // `no` followed by a pause in the text (`no, open brave`).
            let paused_no = text.split_whitespace().any(|t| {
                let w = t.trim_end_matches(|c: char| !c.is_alphanumeric());
                w.len() < t.len()
                    && (w.eq_ignore_ascii_case("no") || w.eq_ignore_ascii_case("nope"))
            });
            let restarted = match self.restart(&words, paused_no)? {
                None if split != words => self.restart(&split, paused_no)?,
                r => r,
            };
            // The words dropped, as ranges of the text's tokens.
            let spans = restarted
                .as_ref()
                .and_then(|(rest, _)| dropped_spans(text, rest));
            // A token a vocabulary correction wrote is never dropped: its
            // entry must stay whole and alone over its words.
            let touches_vocab = |spans: &[RestartSpan]| {
                self.utt.vocab.as_ref().is_some_and(|c| {
                    let written = written_tokens(c);
                    spans
                        .iter()
                        .any(|sp| (sp.first..=sp.last).any(|t| written.get(t) == Some(&true)))
                })
            };
            if let (Some((rest, why)), Some((said, spans))) = (restarted, spans) {
                if !touches_vocab(&spans) {
                    let clauses = self.clauses(&rest, false)?;
                    let mut out =
                        self.commit_clauses(&said, &clauses, at, start, Some(end), stage)?;
                    let tokens: Vec<&str> = text.split_whitespace().collect();
                    let shown = Corrected {
                        raw: text.to_owned(),
                        text: said.clone(),
                        corrections: spans
                            .iter()
                            .map(|sp| reflex_types::Correction {
                                heard: tokens[sp.first..=sp.last].join(" "),
                                canonical: sp.kept.clone(),
                                rule: reflex_types::CorrectionRule::Restart,
                                confidence: 1.0,
                                source: reflex_types::TermSource::User,
                                first_word: sp.first,
                                last_word: sp.last,
                            })
                            .collect(),
                        confirm: Vec::new(),
                        irreversible_verb: None,
                    };
                    for d in &mut out {
                        let risky = d.routine.as_ref().is_some_and(|r| self.risky(r));
                        d.confirm_correction = d.confirm_correction || risky;
                        d.explanation =
                            format!("{why}: {:?} taken as {said:?}; {}", text, d.explanation);
                        d.correction = Some(shown.clone());
                    }
                    return Ok(out);
                }
            }
        }
        self.commit_clauses(text, &clauses, at, start, Some(end), stage)
    }

    /// True for a routine that must ask on a rewritten request: it is
    /// irreversible, its frame closes, quits or hides, or a step declares
    /// a risk.
    fn risky(&self, id: &RoutineId) -> bool {
        let Some(r) = self.tier1.routine(id) else {
            return true;
        };
        self.tier1.irreversible(id)
            || self
                .tier1
                .frames()
                .of_routine(r)
                .is_some_and(|f| matches!(f.verb.as_str(), "close" | "quit"))
            || matches!(r.verb.as_deref(), Some("close" | "quit" | "hide"))
            || r.routes
                .iter()
                .flat_map(Route::steps)
                .any(|s| s.risk.is_some())
    }

    /// A complete command said as written: the strict triggers, every word
    /// exact (no typo, prefix, fuzzy or sound-alike name), every slot
    /// filled, no negation or correction word, and not a bare app name.
    fn exact_command(&self, words: &[String]) -> Result<bool, MatchError> {
        if words.is_empty() || words.iter().any(|w| is_negation(w) || is_correction(w)) {
            return Ok(false);
        }
        let r = self
            .tier1
            .match_words_strict_as(words.to_vec(), Hearing::Whole)?;
        Ok(match r.outcome {
            Tier1Outcome::Match(m) => {
                m.complete()
                    && m.fuzzy.is_empty()
                    && m.sound_alike.is_none()
                    && m.confidence >= 1.0
                    && self.tier1.frames().leading(words).is_some()
            }
            _ => false,
        })
    }

    /// The request a final transcript restarts on, with the reason, when
    /// the words as said resolve nothing:
    ///
    /// 1. a stutter: words said twice in a row count once (`quit quit
    ///    chrome`);
    /// 2. an explicit correction: the words after the last `i mean`,
    ///    `sorry`, `actually`, `rather`, `no`, `no no` or `nope`, when they
    ///    are a complete command said as written ([`Matcher::exact_command`]);
    ///    what came before is dropped, a command included (`open slack no
    ///    open brave`). `no` and `nope` count only when the text has a
    ///    pause after them (`no, open brave`: `paused_no`) or a complete
    ///    command before them; `no open slack` stays a negation;
    /// 3. a false start: at most three words before a complete command
    ///    said as written that ends the transcript, none of them a
    ///    negation, a question word or a subject pronoun (`okay quick quit
    ///    chrome`; never `should i quit chrome`, `i told him to quit
    ///    chrome`, `its not close brove`).
    ///
    /// The command must end the transcript (`open brave no` and `quit
    /// chrome no wait` match nothing), and a command starts with a verb
    /// (a bare app name is never one). Negations stay in [`NEGATIONS`];
    /// the markers are an exception here only.
    ///
    /// [`NEGATIONS`]: crate::normalize::NEGATIONS
    fn restart(
        &self,
        words: &[String],
        paused_no: bool,
    ) -> Result<Option<(Vec<String>, &'static str)>, MatchError> {
        const MARKERS: &[&[&str]] = &[
            &["i", "mean"],
            &["sorry"],
            &["actually"],
            &["rather"],
            &["no"],
            &["nope"],
        ];
        const QUESTION: &[&str] = &[
            "should", "can", "could", "would", "did", "do", "does", "is", "are", "why", "what",
            "when", "how",
        ];
        const SUBJECTS: &[&str] = &["i", "he", "she", "they", "we", "you"];
        let mut flat: Vec<String> = words.to_vec();
        flat.dedup();
        let stutter = flat.len() < words.len();
        if stutter && self.exact_command(&flat)? {
            return Ok(Some((flat, "a repeated word counted once")));
        }
        // The last marker followed by a complete command.
        for i in (0..flat.len()).rev() {
            for m in MARKERS {
                let end = i + m.len();
                if end >= flat.len() || flat[i..end].iter().zip(m.iter()).any(|(w, m)| w != m) {
                    continue;
                }
                let rest = &flat[end..];
                // `no` reads as a negation of what follows (`no open
                // slack`) unless a pause follows it in the text or it
                // takes back a command said before it.
                let no = matches!(m, [w] if *w == "no" || *w == "nope");
                if no && !paused_no && !(i > 0 && self.exact_command(&flat[..i])?) {
                    continue;
                }
                if self.exact_command(rest)? {
                    return Ok(Some((rest.to_vec(), "a correction")));
                }
            }
        }
        for k in 1..=3.min(flat.len().saturating_sub(1)) {
            let (head, rest) = flat.split_at(k);
            let blocked = head.iter().any(|w| {
                is_negation(w)
                    || is_correction(w)
                    || QUESTION.contains(&w.as_str())
                    || SUBJECTS.contains(&w.as_str())
            });
            if blocked {
                // A longer head holds the same word.
                break;
            }
            if self.exact_command(rest)? {
                return Ok(Some((rest.to_vec(), "a false start")));
            }
        }
        Ok(None)
    }

    /// One clause through the tiers.
    fn route(&self, req: &Req<'_>, r: Tier1Result) -> Result<Decision, MatchError> {
        // The last resort, on the final or a typed request only: an app
        // named by a word that only sounds like it; then, on a whole final
        // transcript only, a whole trigger that only sounds like it.
        let mut whole_trigger = false;
        let r = match (&r.outcome, req.stage) {
            (Tier1Outcome::NoMatch, Stage::Final | Stage::Typed) => {
                let by_app = self.tier1.sound_alike(&req.words);
                let by_trigger = || {
                    (by_app.is_none() && req.stage == Stage::Final && req.clauses == 1)
                        .then(|| self.tier1.sound_alike_trigger(&req.words))
                        .flatten()
                };
                match by_app.clone().or_else(by_trigger) {
                    Some(m) if m.confidence >= m.accept => {
                        whole_trigger = by_app.is_none();
                        Tier1Result {
                            outcome: Tier1Outcome::Match(m),
                            ..r
                        }
                    }
                    _ => r,
                }
            }
            _ => r,
        };
        let frame = r.frame.clone();
        match r.outcome {
            Tier1Outcome::Match(m) => {
                let mut why = format!("tier 1: {}", m.describe());
                let sound = m.sound_alike.clone();
                if let Some(h) = &sound {
                    let what = if whole_trigger {
                        "the request"
                    } else {
                        "the app"
                    };
                    why.push_str(&format!(
                        "; {what} was recognized by sound: {:?} heard as {}",
                        h.heard, h.name
                    ));
                }
                let routine = m.routine.clone();
                let mut d = self.settle(
                    req,
                    Tier::Reflex,
                    m.routine,
                    m.slots,
                    m.pending,
                    m.confidence,
                    why,
                )?;
                if let Some(h) = sound {
                    let irreversible = self.tier1.irreversible(&routine);
                    let verb = frame.as_ref().map(|f| f.verb.clone());
                    // A whole trigger is no app name; the shared types
                    // have no source for it, and `User` is the nearest.
                    let source = if whole_trigger {
                        reflex_types::TermSource::User
                    } else {
                        reflex_types::TermSource::InstalledApp
                    };
                    d.correction = sound_correction(
                        req.text,
                        &h,
                        if irreversible { verb } else { None },
                        source,
                    );
                    d.confirm_correction = irreversible;
                }
                Ok(d)
            }
            Tier1Outcome::Vetoed { routine, rule } => Ok(self.decision(
                req,
                Tier::Reflex,
                Action::Nothing,
                None,
                SlotValues::new(),
                1.0,
                format!("tier 1: {routine} vetoed: {rule}"),
            )),
            Tier1Outcome::MissingObject { verb, slot } => Ok(self.decision(
                req,
                Tier::Reflex,
                Action::Ask {
                    slot: slot.clone(),
                    heard: None,
                    candidates: Vec::new(),
                },
                None,
                SlotValues::new(),
                1.0,
                format!("tier 1: verb {verb:?} with nothing after it; ask for {slot:?} only"),
            )),
            Tier1Outcome::Weak(m) => {
                let why = format!(
                    "tier 1: {} is below its accept threshold {:.2}",
                    m.describe(),
                    m.accept
                );
                self.tier2(req, frame.map(|f| f.verb), vec![m.routine], why)
            }
            Tier1Outcome::Ambiguous(ms) => {
                let names: Vec<String> = ms
                    .iter()
                    .map(|m| format!("{} ({:.2})", m.routine, m.confidence))
                    .collect();
                let why = format!("tier 1: ambiguous between {}", names.join(", "));
                self.tier2(
                    req,
                    frame.map(|f| f.verb),
                    ms.into_iter().map(|m| m.routine).collect(),
                    why,
                )
            }
            Tier1Outcome::NoMatch => {
                if req.words.is_empty() {
                    return Ok(self.decision(
                        req,
                        Tier::Reflex,
                        Action::Nothing,
                        None,
                        SlotValues::new(),
                        1.0,
                        "empty request".into(),
                    ));
                }
                // A negation or correction that matches no command (`no not
                // that`, `its not close brove`) is not a command: it goes
                // to no model and no plan.
                if let Some(w) = req.words.iter().find(|w| is_correction(w)) {
                    return Ok(self.decision(
                        req,
                        Tier::Reflex,
                        Action::Nothing,
                        None,
                        SlotValues::new(),
                        1.0,
                        format!("tier 1: {w:?} takes the request back; not a command"),
                    ));
                }
                self.tier2(
                    req,
                    frame.map(|f| f.verb),
                    Vec::new(),
                    "tier 1: no trigger matched".into(),
                )
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn decision(
        &self,
        req: &Req<'_>,
        tier: Tier,
        action: Action,
        routine: Option<RoutineId>,
        slots: SlotValues,
        confidence: f32,
        explanation: String,
    ) -> Decision {
        let decided_at = if tier == Tier::Reflex {
            req.at
        } else {
            self.clock.now_unix_ms()
        };
        let route = match (&action, &routine) {
            (Action::Fire, Some(id)) => self.tier1.routine(id).and_then(|r| {
                r.routes_by_time_to_done()
                    .first()
                    .and_then(|&i| r.route_key(i))
            }),
            _ => None,
        };
        let slots = match &routine {
            Some(id) => self.literal_slots(req.text, id, slots),
            None => slots,
        };
        Decision {
            tier,
            action,
            routine,
            slots,
            route,
            clause: req.clause,
            clauses: req.clauses,
            confidence,
            stage: req.stage,
            utterance_start_unix_ms: req.start,
            request_end_unix_ms: req.end,
            decided_at_unix_ms: decided_at,
            explanation,
            would_have_fired: req.shadow.clone(),
            race: None,
            correction: None,
            confirm_correction: false,
        }
    }

    /// The slot values taken literally from the request (resolve
    /// `literal` or `decide`, any type but a number) in the user's own
    /// characters: matching captured them as normalized words, and
    /// [`crate::normalize::literal_span`] finds them back in `text`. A value
    /// not found there as said (corrected, sound-alike) stays as matched.
    fn literal_slots(&self, text: &str, routine: &RoutineId, mut slots: SlotValues) -> SlotValues {
        let Some(r) = self.tier1.routine(routine) else {
            return slots;
        };
        for (name, v) in slots.iter_mut() {
            let SlotValue::Text(t) = v else {
                continue;
            };
            let literal = r.slots.get(name).is_some_and(|spec| {
                matches!(spec.resolve, Resolve::Literal | Resolve::Decide)
                    && spec.ty != reflex_types::SlotType::Number
            });
            if !literal {
                continue;
            }
            let words: Vec<String> = t.split_whitespace().map(str::to_owned).collect();
            if let Some(said) = crate::normalize::literal_span(text, &words) {
                *t = said;
            }
        }
        slots
    }

    fn context(&self, req: &Req<'_>) -> DecideContext {
        DecideContext {
            request: req.text.to_owned(),
            frontmost_app: self.frontmost_app.clone(),
            now_unix_ms: Some(req.at),
            tree_text: None,
        }
    }

    /// The context of an intent question: [`Matcher::context`] with the
    /// front window's text. Only intent questions carry it: screen text is
    /// untrusted, so it may only narrow among the routines the request
    /// itself shortlisted, never fill or pick a slot value, never confirm a
    /// shaky pick, and never decide a risky routine ([`Matcher::tier2`]).
    fn intent_context(&self, req: &Req<'_>) -> DecideContext {
        DecideContext {
            tree_text: self.screen.clone(),
            ..self.context(req)
        }
    }

    /// Turns a known routine with its slots into a decision: fire when every
    /// slot is filled, otherwise settle the first open slot (a slot question
    /// for several entities, tier 3 for an unknown one, the user for a
    /// missing one).
    #[allow(clippy::too_many_arguments)]
    fn settle(
        &self,
        req: &Req<'_>,
        mut tier: Tier,
        routine: RoutineId,
        mut slots: SlotValues,
        pending: Vec<PendingSlot>,
        mut confidence: f32,
        mut why: String,
    ) -> Result<Decision, MatchError> {
        let accept = self
            .tier1
            .routine(&routine)
            .map_or(1.0, |r| r.thresholds.accept);
        for p in pending {
            let (slot, heard, candidates) = match p {
                PendingSlot::Ambiguous {
                    slot,
                    heard,
                    candidates,
                } => {
                    if let Some((i, p)) = self.choose_entity(req, &slot, &candidates, accept) {
                        tier = Tier::Decide;
                        confidence = confidence.min(p);
                        why.push_str(&format!(
                            "; tier 2 chose {:?} for slot {slot:?} with probability {p:.2}",
                            entity_label(&candidates[i])
                        ));
                        slots.insert(slot, SlotValue::Entity(candidates[i].clone()));
                        continue;
                    }
                    if self.decider.is_some() {
                        tier = Tier::Decide;
                    }
                    why.push_str(&format!(
                        "; {} cached entities fit {heard:?} for slot {slot:?}, ask the user",
                        candidates.len()
                    ));
                    (slot, Some(heard), candidates)
                }
                PendingSlot::NotFound { slot, heard } => {
                    why.push_str(&format!(
                        "; no cached entity for {heard:?} in slot {slot:?}, tier 3 can look it up"
                    ));
                    return Ok(self.escalate(req, Some(routine), confidence, why, None));
                }
                PendingSlot::Missing { slot } => {
                    why.push_str(&format!("; slot {slot:?} is missing, ask for it only"));
                    (slot, None, Vec::new())
                }
                PendingSlot::AskAlways { slot, heard } => {
                    why.push_str(&format!("; slot {slot:?} is always asked"));
                    (slot, Some(heard), Vec::new())
                }
                PendingSlot::Confirm {
                    slot,
                    heard,
                    candidate,
                    score,
                } => {
                    why.push_str(&format!(
                        "; {heard:?} only approximately names {:?} (similarity {score:.2}) \
                         in slot {slot:?}, confirm with the user",
                        entity_label(&candidate)
                    ));
                    (slot, Some(heard), vec![candidate])
                }
            };
            return Ok(self.decision(
                req,
                tier,
                Action::Ask {
                    slot,
                    heard,
                    candidates,
                },
                Some(routine),
                slots,
                confidence,
                why,
            ));
        }
        Ok(self.decision(
            req,
            tier,
            Action::Fire,
            Some(routine),
            slots,
            confidence,
            why,
        ))
    }

    /// Asks the decision model which entity fills a slot. The answer counts
    /// when its probability reaches the routine's `accept` threshold.
    fn choose_entity(
        &self,
        req: &Req<'_>,
        slot: &str,
        candidates: &[reflex_types::Entity],
        accept: f32,
    ) -> Option<(usize, f32)> {
        let decider = self.decider.as_ref()?;
        if candidates.len() < 2 {
            return None;
        }
        let labels: Vec<String> = candidates.iter().map(entity_label).collect();
        let q = slot_question(req.text, slot, &labels, &self.context(req));
        let answer = decider.decide(&q, &CancelToken::new());
        // Strict: a candidate offered, no tie, at or above `accept`.
        match read_slot(&q, answer.as_ref(), accept) {
            SlotChoice::Candidate { index, prob } if index < candidates.len() => {
                Some((index, prob))
            }
            _ => None,
        }
    }

    /// Tier 3, through the escalator when there is one.
    fn escalate(
        &self,
        req: &Req<'_>,
        hint: Option<RoutineId>,
        confidence: f32,
        mut why: String,
        race: Option<RaceReport>,
    ) -> Decision {
        let action = match &self.escalator {
            None => Action::Escalate,
            Some(e) => match e.escalate(&self.escalation_request(req, hint), &CancelToken::new()) {
                Ok(esc) => Action::Planned(esc),
                Err(err) => {
                    why.push_str(&format!("; tier 3: {err}"));
                    Action::Escalate
                }
            },
        };
        let mut d = self.decision(
            req,
            Tier::Plan,
            action,
            None,
            SlotValues::new(),
            confidence,
            why,
        );
        d.race = race;
        d
    }

    fn escalation_request(&self, req: &Req<'_>, hint: Option<RoutineId>) -> EscalationRequest {
        EscalationRequest {
            text: req.text.to_owned(),
            utterance_start_unix_ms: req.start,
            now_unix_ms: req.at,
            hint,
        }
    }

    /// The routines put to the decision model for a text: `hints` first,
    /// then the shortlist. With `restrict` and a verb frame, only routines
    /// of that frame or of a frame it shares candidates with
    /// ([`Frames::shares`]), falling back to all when there is none. Only
    /// routines in the matching scope ([`Tier1::in_scope`]: global, their
    /// app named, or their app in front), always.
    pub fn shortlist_for(
        &self,
        text: &str,
        hints: Vec<RoutineId>,
        restrict: bool,
    ) -> Result<Vec<RoutineId>, MatchError> {
        let Some(shortlist) = &self.shortlist else {
            return Ok(hints);
        };
        let k = self.config.shortlist_k.max(1);
        let words = normalize(text);
        let frame = self.tier1.frames().leading(&words).map(|h| h.frame.verb);
        let in_frame = |id: &RoutineId| -> bool {
            let Some(verb) = &frame else { return true };
            self.tier1
                .routine(id)
                .and_then(|r| self.tier1.frames().of_routine(r))
                .is_some_and(|f| self.tier1.frames().shares(verb, &f.verb))
        };
        let all: Vec<_> = shortlist
            .top_k(text, shortlist.len())
            .map_err(MatchError::Shortlist)?
            .into_iter()
            .filter(|c| self.tier1.in_scope(&c.id, &words))
            .collect();
        let restricted = restrict && frame.is_some() && all.iter().any(|c| in_frame(&c.id));
        let mut ids = hints;
        for c in all {
            if ids.len() >= k {
                break;
            }
            if (!restricted || in_frame(&c.id)) && !ids.contains(&c.id) {
                ids.push(c.id);
            }
        }
        Ok(ids)
    }

    /// The routine tier 2 picks for a text and its probability, with or
    /// without the frame restriction. For benchmarks: no thresholds, no
    /// guard, no slots.
    pub fn tier2_pick(
        &self,
        text: &str,
        restrict: bool,
    ) -> Result<Option<(RoutineId, f32)>, MatchError> {
        let Some(decider) = &self.decider else {
            return Ok(None);
        };
        let ids = self.shortlist_for(text, Vec::new(), restrict)?;
        let routines: Vec<&Routine> = ids.iter().filter_map(|id| self.tier1.routine(id)).collect();
        let iq = intent_question(text, &routines, &DecideContext::default());
        let answer = decider.decide(&iq.question, &CancelToken::new());
        Ok(match read_intent(&iq, answer.as_ref(), 0.0) {
            IntentChoice::Routine { id, prob } => Some((id, prob)),
            IntentChoice::Abstain(_) => None,
        })
    }

    /// Tier 2: shortlist, intent question, thresholds.
    fn tier2(
        &self,
        req: &Req<'_>,
        frame: Option<String>,
        hints: Vec<RoutineId>,
        mut why: String,
    ) -> Result<Decision, MatchError> {
        let Some(decider) = &self.decider else {
            why.push_str("; no decision model");
            return Ok(self.escalate(req, hints.into_iter().next(), 0.0, why, None));
        };
        let ids = self.shortlist_for(req.text, hints, self.config.restrict_to_frame)?;
        if let (Some(f), true) = (&frame, self.config.restrict_to_frame) {
            why.push_str(&format!("; shortlist restricted to the {f:?} frame"));
        }
        let routines: Vec<&Routine> = ids
            .iter()
            .filter_map(|id| self.tier1.routine(id))
            .filter(|r| r.status == Status::Active)
            .collect();
        // The strict reading: a routine of the shortlist, no tie for first,
        // a valid answer. Anything else abstains, and an abstention is tier
        // 3. The per-routine thresholds below come on top of it.
        let ask = |ctx: &DecideContext| {
            let iq = intent_question(req.text, &routines, ctx);
            read_intent(
                &iq,
                decider.decide(&iq.question, &CancelToken::new()).as_ref(),
                0.0,
            )
        };
        let mut choice = ask(&self.intent_context(req));
        // Screen text only narrows among reversible routines. A risky pick
        // made with it is put again without it, so the screen never decides
        // a risky routine: the outcome is the one without a screen, with
        // its normal confirmations.
        if self.screen.is_some() {
            if let IntentChoice::Routine { id, .. } = &choice {
                if self.risky(id) {
                    why.push_str(&format!(
                        "; tier 2 picked risky {id} with screen text: decided again without it"
                    ));
                    choice = ask(&self.context(req));
                }
            }
        }
        let (id, p) = match choice {
            IntentChoice::Routine { id, prob } => (id, prob),
            IntentChoice::Abstain(a) => {
                why.push_str(&format!("; tier 2 abstained: {}", abstain_reason(&a)));
                return Ok(self.escalate(req, None, 0.0, why, None));
            }
        };
        if let Some(reason) = self.tier1.guard_blocks(&id, &req.words) {
            why.push_str(&format!(
                "; tier 2 picked {id} ({p:.2}) but it is blocked: {reason}"
            ));
            return Ok(self.escalate(req, None, p, why, None));
        }
        let Some(routine) = self.tier1.routine(&id) else {
            return Ok(self.escalate(req, None, p, why, None));
        };
        if self.config.residue_rule {
            let left = self
                .tier1
                .residue(&id, &req.words, &self.slot_words(routine, &req.words));
            if !left.is_empty() {
                why.push_str(&format!(
                    "; tier 2 picked {id} ({p:.2}) but it does not account for {:?}: \
                     the whole request goes to tier 3",
                    left.join(" ")
                ));
                return Ok(self.escalate(req, Some(id), p, why, None));
            }
        }
        let th = routine.thresholds;
        why.push_str(&format!("; tier 2 picked {id} with probability {p:.2}"));
        if p >= th.accept {
            why.push_str(&format!(" (accept {:.2})", th.accept));
            return self.tier2_fire(req, routine, p, why, None);
        }
        if p < th.escalate {
            why.push_str(&format!(", below escalate {:.2}", th.escalate));
            return Ok(self.escalate(req, Some(id), p, why, None));
        }
        why.push_str(&format!(
            ", shaky (between {:.2} and {:.2}): confirm question raced against tier 3",
            th.escalate, th.accept
        ));
        self.race(req, routine, decider.clone(), p, why)
    }

    /// A routine chosen by tier 2 with probability `p`: find its slots,
    /// then settle.
    ///
    /// The confidence of the decision is the minimum of `p` and the name
    /// score of every entity slot. The minimum, not the product: the model
    /// read the same words the name came from, so the two are not
    /// independent, and the product would turn two signals that each clear
    /// `accept` (0.9 and 0.9) into a refusal (0.81). The minimum says the
    /// decision is as sure as its least sure part. A name below `accept`,
    /// or one heard only approximately for an irreversible routine, is
    /// asked about with that one candidate.
    fn tier2_fire(
        &self,
        req: &Req<'_>,
        routine: &Routine,
        p: f32,
        why: String,
        race: Option<RaceReport>,
    ) -> Result<Decision, MatchError> {
        let irreversible = self.tier1.irreversible(&routine.id)
            || self
                .tier1
                .frames()
                .leading(&req.words)
                .is_some_and(|h| h.frame.risk == RiskClass::Irreversible);
        let (slots, pending, names) =
            self.slots_from_paraphrase(routine, &req.words, irreversible)?;
        let confidence = names.into_iter().fold(p, f32::min);
        let mut d = self.settle(
            req,
            Tier::Decide,
            routine.id.clone(),
            slots,
            pending,
            confidence,
            why,
        )?;
        d.race = race;
        Ok(d)
    }

    /// Positions of the request words that name a cached entity for one of
    /// the routine's entity slots.
    fn slot_words(&self, routine: &Routine, words: &[String]) -> HashSet<usize> {
        let resolver = self.tier1.resolver();
        routine
            .slots
            .values()
            .filter(|spec| spec.resolve == Resolve::EntityCache)
            .flat_map(|spec| resolver.find_in(words, spec.app.as_ref(), spec.ty))
            .flat_map(|span| span.start..span.start + span.words.len())
            .collect()
    }

    /// Slot values of a routine for a request that matched none of its
    /// triggers: entity slots are found by scanning the request for cached
    /// names; other slots cannot be placed and count as missing. Also
    /// returns the name score of each entity slot filled.
    fn slots_from_paraphrase(
        &self,
        routine: &Routine,
        words: &[String],
        irreversible: bool,
    ) -> Result<(SlotValues, Vec<PendingSlot>, Vec<f32>), MatchError> {
        let mut slots = SlotValues::new();
        let mut pending = Vec::new();
        let mut scores = Vec::new();
        let resolver = self.tier1.resolver();
        let accept = routine.thresholds.accept;
        for (name, spec) in &routine.slots {
            if !self.tier1.needs(&routine.id, name) {
                continue;
            }
            let spans = match spec.resolve {
                Resolve::EntityCache => resolver.find_in(words, spec.app.as_ref(), spec.ty),
                _ => Vec::new(),
            };
            if spans.is_empty() {
                pending.push(PendingSlot::Missing { slot: name.clone() });
                continue;
            }
            // Every distinct place in the request that names someone is
            // resolved. Two places naming different entities are ambiguous:
            // the slot is asked, never filled with the first.
            let mut found: Vec<(Entity, f32)> = Vec::new();
            let mut ambiguous: Vec<Entity> = Vec::new();
            let mut not_found = None;
            for span in &spans {
                match resolver.resolve(&span.words, spec.app.as_ref(), spec.ty, true)? {
                    EntityLookup::Resolved(e, s) => {
                        if !found.iter().any(|(f, _)| *f == e) {
                            found.push((e, s));
                        }
                    }
                    EntityLookup::Ambiguous(c) => ambiguous.extend(c),
                    EntityLookup::NotFound => {
                        not_found.get_or_insert_with(|| span.words.join(" "));
                    }
                }
            }
            let heard = spans
                .iter()
                .map(|s| s.words.join(" "))
                .collect::<Vec<_>>()
                .join(", ");
            if !ambiguous.is_empty() || found.len() > 1 {
                let mut candidates: Vec<Entity> = found.into_iter().map(|(e, _)| e).collect();
                for e in ambiguous {
                    if !candidates.contains(&e) {
                        candidates.push(e);
                    }
                }
                pending.push(PendingSlot::Ambiguous {
                    slot: name.clone(),
                    heard,
                    candidates,
                });
                continue;
            }
            match found.pop() {
                Some((e, s)) if s < 1.0 && (irreversible || s < accept) => {
                    scores.push(s);
                    pending.push(PendingSlot::Confirm {
                        slot: name.clone(),
                        heard,
                        candidate: e,
                        score: s,
                    });
                }
                Some((e, s)) => {
                    scores.push(s);
                    slots.insert(name.clone(), SlotValue::Entity(e));
                }
                None => pending.push(PendingSlot::NotFound {
                    slot: name.clone(),
                    heard: not_found.unwrap_or(heard),
                }),
            }
        }
        Ok((slots, pending, scores))
    }

    /// A shaky tier 2 match: tier 3 starts on one thread while the decision
    /// model answers a confirmation question on another. The first
    /// confident answer wins and the other is cancelled.
    fn race(
        &self,
        req: &Req<'_>,
        routine: &Routine,
        decider: Arc<dyn DecisionModel>,
        p: f32,
        mut why: String,
    ) -> Result<Decision, MatchError> {
        enum Msg {
            T2(Result<DecideAnswer, DecideError>),
            T3(Result<Escalation, EscalateError>),
        }
        let trigger = routine.triggers.first().cloned().unwrap_or_default();
        let q = confirm_question(
            req.text,
            &trigger,
            &routine.negatives,
            &routine.opposites,
            &self.context(req),
        );
        let accept = routine.thresholds.accept;
        let c2 = CancelToken::new();
        let c3 = CancelToken::new();
        let esc_req = self.escalation_request(req, Some(routine.id.clone()));

        let (winner, t3_result, yes) = std::thread::scope(|s| {
            let (tx, rx) = mpsc::channel::<Msg>();
            if let Some(e) = &self.escalator {
                let (tx, c3, esc_req) = (tx.clone(), c3.clone(), &esc_req);
                s.spawn(move || {
                    let _ = tx.send(Msg::T3(e.escalate(esc_req, &c3)));
                });
            }
            {
                let (tx, c2, q) = (tx.clone(), c2.clone(), &q);
                s.spawn(move || {
                    let _ = tx.send(Msg::T2(decider.decide(q, &c2)));
                });
            }
            drop(tx);
            let mut t2_done = false;
            let mut t3_done = self.escalator.is_none();
            let mut yes: Option<f32> = None;
            let mut t3: Option<Result<Escalation, EscalateError>> = None;
            let mut winner = None;
            for msg in rx.iter() {
                match msg {
                    Msg::T2(r) => {
                        t2_done = true;
                        // Strict: only a sure yes with no tie confirms.
                        let choice = read_confirm(&q, r.as_ref(), accept);
                        yes = match &choice {
                            ConfirmChoice::Yes { prob } => Some(*prob),
                            _ => r.ok().and_then(|a| a.probs.get(CONFIRM_YES).copied()),
                        };
                        if choice.is_yes() {
                            winner = Some(Tier::Decide);
                            c3.cancel();
                            break;
                        }
                    }
                    Msg::T3(r) => {
                        t3_done = true;
                        if r.is_ok() {
                            winner = Some(Tier::Plan);
                            c2.cancel();
                        }
                        t3 = Some(r);
                        if winner.is_some() {
                            break;
                        }
                    }
                }
                if t2_done && t3_done {
                    break;
                }
            }
            (winner, t3, yes)
            // The scope joins both threads here. The loser was cancelled and
            // returns at its next poll.
        });
        let report = RaceReport {
            winner,
            tier2_cancelled: c2.is_cancelled(),
            tier3_cancelled: c3.is_cancelled(),
        };
        match (winner, t3_result) {
            (Some(Tier::Decide), _) => {
                why.push_str(&format!(
                    "; confirmed yes with probability {:.2}",
                    yes.unwrap_or_default()
                ));
                self.tier2_fire(req, routine, yes.unwrap_or(p), why, Some(report))
            }
            (Some(_), Some(Ok(esc))) => {
                why.push_str("; tier 3 was confident first");
                let mut d = self.decision(
                    req,
                    Tier::Plan,
                    Action::Planned(esc),
                    None,
                    SlotValues::new(),
                    p,
                    why,
                );
                d.race = Some(report);
                Ok(d)
            }
            (_, t3_result) => {
                match yes {
                    Some(y) => why.push_str(&format!("; confirmation not confident ({y:.2})")),
                    None => why.push_str("; confirmation failed"),
                }
                if let Some(Err(e)) = &t3_result {
                    why.push_str(&format!("; tier 3: {e}"));
                }
                let mut d = self.decision(
                    req,
                    Tier::Plan,
                    Action::Escalate,
                    None,
                    SlotValues::new(),
                    p,
                    why,
                );
                d.race = Some(report);
                Ok(d)
            }
        }
    }
}

/// The deep link of the routine's first link route, rendered, when every
/// slot it needs is filled.
fn first_link(routine: &Routine, slots: &SlotValues) -> Option<String> {
    routine
        .routes_by_time_to_done()
        .into_iter()
        .find_map(|i| match &routine.routes[i] {
            Route::Link { open, .. } => render_url(open, slots).ok(),
            _ => None,
        })
}

/// Normalized words of a text, as the matcher sees them.
pub fn words(text: &str) -> Vec<String> {
    normalize(text)
}

/// Words a restart dropped: a range of the text's whitespace tokens, and
/// what is kept of them (empty, or the kept part of a hyphenated token,
/// `quit` of `quick-quit`).
#[derive(Debug, Clone, PartialEq)]
struct RestartSpan {
    first: usize,
    last: usize,
    kept: String,
}

/// The text a restart keeps (the user's own characters) and the ranges of
/// tokens it drops, one per run, or `None` when the kept words cannot be
/// traced back to the text. Tokens are cut at hyphens too (`quick-quit`);
/// a word said again right after itself is dropped (a stutter), then
/// leading units until the rest normalizes to `rest`.
fn dropped_spans(text: &str, rest: &[String]) -> Option<(String, Vec<RestartSpan>)> {
    let tokens: Vec<&str> = text.split_whitespace().collect();
    // (token, part) units.
    let mut units: Vec<(usize, &str)> = Vec::new();
    for (i, t) in tokens.iter().enumerate() {
        for p in t
            .split(['-', '\u{2010}', '\u{2011}'])
            .filter(|p| !p.is_empty())
        {
            units.push((i, p));
        }
    }
    let join = |u: &[(usize, &str)]| {
        let mut out = String::new();
        for (k, (t, p)) in u.iter().enumerate() {
            if k > 0 {
                out.push(if u[k - 1].0 == *t { '-' } else { ' ' });
            }
            out.push_str(p);
        }
        out
    };
    let deduped: Vec<(usize, &str)> = {
        let mut out: Vec<(usize, &str)> = Vec::new();
        for u in &units {
            let w = normalize(u.1);
            let again = out
                .last()
                .is_some_and(|p| !w.is_empty() && normalize(p.1) == w);
            if !again {
                out.push(*u);
            }
        }
        out
    };
    let kept: Vec<(usize, &str)> = [&units, &deduped].into_iter().find_map(|us| {
        (0..us.len())
            .map(|k| &us[k..])
            .find(|k| normalize(&join(k)) == rest || normalize(&join(k).replace('-', " ")) == rest)
            .map(<[_]>::to_vec)
    })?;
    let said = join(&kept);
    let mut spans: Vec<RestartSpan> = Vec::new();
    for t in 0..tokens.len() {
        let all: Vec<&str> = units.iter().filter(|u| u.0 == t).map(|u| u.1).collect();
        let mine: Vec<&str> = kept.iter().filter(|u| u.0 == t).map(|u| u.1).collect();
        if mine.len() == all.len() {
            continue;
        }
        let part = mine.join("-");
        match spans.last_mut() {
            Some(sp) if sp.last + 1 == t && sp.kept.is_empty() && part.is_empty() => sp.last = t,
            _ => spans.push(RestartSpan {
                first: t,
                last: t,
                kept: part,
            }),
        }
    }
    (!spans.is_empty()).then_some((said, spans))
}

/// For each token of `c.text`, true when a correction of `c` wrote it.
fn written_tokens(c: &Corrected) -> Vec<bool> {
    let raw: Vec<&str> = c.raw.split_whitespace().collect();
    let mut sorted: Vec<&reflex_types::Correction> = c.corrections.iter().collect();
    sorted.sort_by_key(|x| x.first_word);
    let mut out = Vec::new();
    let mut i = 0;
    for x in sorted {
        if x.first_word < i || x.last_word >= raw.len() {
            continue;
        }
        out.extend(std::iter::repeat_n(false, x.first_word - i));
        out.extend(std::iter::repeat_n(
            true,
            x.canonical.split_whitespace().count(),
        ));
        i = x.last_word + 1;
    }
    out.extend(std::iter::repeat_n(false, raw.len().saturating_sub(i)));
    out
}

/// For each token of `c.text`, its position in `c.raw` when no correction
/// wrote it; `None` for a written one, and for every token when the text
/// does not rebuild from the raw words and the corrections.
fn raw_positions(c: &Corrected) -> Vec<Option<usize>> {
    let raw: Vec<&str> = c.raw.split_whitespace().collect();
    let text: Vec<&str> = c.text.split_whitespace().collect();
    let mut sorted: Vec<&reflex_types::Correction> = c.corrections.iter().collect();
    sorted.sort_by_key(|x| x.first_word);
    let mut out: Vec<Option<usize>> = Vec::new();
    let mut rebuilt: Vec<String> = Vec::new();
    let mut i = 0;
    for x in sorted {
        if x.first_word < i || x.last_word >= raw.len() {
            continue;
        }
        for (k, w) in raw.iter().enumerate().take(x.first_word).skip(i) {
            out.push(Some(k));
            rebuilt.push((*w).to_owned());
        }
        for w in x.canonical.split_whitespace() {
            out.push(None);
            rebuilt.push(w.to_owned());
        }
        i = x.last_word + 1;
    }
    for (k, w) in raw.iter().enumerate().skip(i) {
        out.push(Some(k));
        rebuilt.push((*w).to_owned());
    }
    if rebuilt != text {
        return vec![None; text.len()];
    }
    out
}

/// The correction shown for an app recognized by sound: the words of the
/// raw transcript that were heard, replaced by the app's display name.
/// For a whole trigger recognized by sound, the heard words are the whole
/// request and the replacement is the trigger.
/// `None` when those words cannot be found in it. With `irreversible_verb`
/// (a quit), the replacement is listed for the confirmation prompt.
fn sound_correction(
    raw: &str,
    hit: &crate::template::FuzzyHit,
    irreversible_verb: Option<String>,
    source: reflex_types::TermSource,
) -> Option<Corrected> {
    let heard: Vec<String> = normalize(&hit.heard);
    // Each normalized word with the index of its whitespace token.
    let mut flat: Vec<(usize, String)> = Vec::new();
    for (i, tok) in raw.split_whitespace().enumerate() {
        for w in crate::normalize::fold_numbers(crate::normalize::raw_words(tok)) {
            flat.push((i, w));
        }
    }
    if heard.is_empty() || flat.len() < heard.len() {
        return None;
    }
    let at = (0..=flat.len() - heard.len()).rev().find(|&s| {
        flat[s..s + heard.len()]
            .iter()
            .map(|(_, w)| w)
            .eq(heard.iter())
    })?;
    let first_word = flat[at].0;
    let last_word = flat[at + heard.len() - 1].0;
    let tokens: Vec<&str> = raw.split_whitespace().collect();
    let mut text: Vec<String> = tokens[..first_word]
        .iter()
        .map(|t| (*t).to_owned())
        .collect();
    // Keep the punctuation that ended the last heard token.
    let tail: String = tokens[last_word]
        .chars()
        .rev()
        .take_while(|c| !c.is_alphanumeric())
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    text.push(format!("{}{tail}", hit.name));
    text.extend(tokens[last_word + 1..].iter().map(|t| (*t).to_owned()));
    let confirm = if irreversible_verb.is_some() {
        vec![0]
    } else {
        Vec::new()
    };
    Some(Corrected {
        raw: raw.to_owned(),
        text: text.join(" "),
        corrections: vec![reflex_types::Correction {
            heard: tokens[first_word..=last_word].join(" "),
            canonical: hit.name.clone(),
            rule: reflex_types::CorrectionRule::Phonetic,
            confidence: hit.score,
            source,
            first_word,
            last_word,
        }],
        confirm,
        irreversible_verb,
    })
}
