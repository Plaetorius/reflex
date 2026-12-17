//! The session: the UI-free core of Reflex.
//!
//! A [`Session`] owns the store, the matcher, the executor and the optional
//! transcriber and fallback planner. It takes [`Input`]s (a typed request,
//! the talk key, transcript events) and sends [`UiEvent`]s (status, the live
//! partial, the intended outcome, a question, steps). Everything is
//! synchronous: the session runs on one worker thread, the transcriber's
//! events are forwarded into the same input channel, and a long call takes a
//! [`CancelToken`].
//!
//! The rules it applies (amendment 2 and the MVP brief):
//!
//! - On a partial transcript only PREPARE happens, through
//!   [`Executor::prepare`]: invisible, nothing delivered. A `Fire` decision
//!   on a partial is refused even if a matcher emitted one.
//! - The visible action commits at the end-of-utterance signal (the
//!   `EndOfUtterance` event or the talk key coming up). An irreversible
//!   routine is never run before the final transcript, and then only
//!   through the safety gate and the confirmer.
//! - Apps prepared and not used are released (quit only if Reflex launched
//!   them) when the request ends.
//! - The intended outcome is shown as soon as it is known, before any
//!   action.
//! - An unmatched request goes to the fallback planner when one is
//!   configured; otherwise the session says "no match".
//! - Every request ends with exactly one [`reflex_types::RequestRecord`]
//!   ([`crate::record`]).
//! - The kill switch (Esc twice) and [`StopHandle::stop`] stop everything:
//!   the executor checks both, the planner's token is cancelled, and no
//!   further decision of the request runs.

use crate::events::{EventSink, Input, Status, UiEvent, NOTHING_HEARD};
use crate::record::{merge, Capture, RequestFacts};
use reflex_act::{AppControl, ExecConfig, Executor, Preparation, PrepareFor, RunContext};
use reflex_act::{RunOutcome, RunStatus, StepOutcome, StepStatus};
use reflex_match::vocab::{
    Context as CorrectionContext, ControlRequest, CorrectConfig, Corrected as MCorrected,
    Vocabulary,
};
use reflex_match::Stage;
use reflex_match::{Action, CandidateSource, Decision, Frames, MatchConfig, Matcher, Prepare};
use reflex_types::{
    now_unix_ms, AppId, AxSource, AxTree, CancelToken, Checker, Clocks, Confirmer, CorrectionRule,
    Entity, ExecMode, Feedback, Frame, InputSink, KillSwitch, Observer, PlanBackend, PlanEvent,
    PlanRequest, Planner, Recorder, Routine, RoutineId, SafetyGate, Selector, SlotValue,
    SlotValues, SpeedMode, StepAction, Store, Term, Tier, Transcriber, TranscriptUpdate, Verdict,
};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// What a load of the routes found, for `reflex routes` and the menu.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LoadSummary {
    /// Where routes came from, one line each.
    pub sources: Vec<String>,
    /// App maps loaded.
    pub maps: usize,
    /// Routines the matcher sees (maps and routine files).
    pub routines: usize,
    /// Of those, active ones (the only ones that act).
    pub active: usize,
    /// Entities in the cache.
    pub entities: usize,
    /// Files not loaded, and why.
    pub skipped: Vec<(String, String)>,
    /// Non-fatal issues.
    pub warnings: Vec<String>,
}

/// A loaded store and what the load found.
pub struct Loaded {
    /// The store.
    pub store: Arc<dyn Store>,
    /// What was loaded.
    pub summary: LoadSummary,
}

/// Reads the fallback's spend: today and this month, in US dollars.
pub type SpendFigures = Arc<dyn Fn() -> Option<(f64, f64)> + Send + Sync>;

/// Reads the local time: hours and minutes.
pub type LocalTime = Arc<dyn Fn() -> Option<(u32, u32)> + Send + Sync>;

/// Loads the routes, at start and on "Reload routes".
pub trait StoreLoader: Send + Sync {
    /// Loads everything afresh.
    fn load(&self) -> Result<Loaded, String>;

    /// The store every load fills, before any load: for parts built ahead
    /// of the session (the step planner reads app maps and URL schemes
    /// from it). `None` by default.
    fn store(&self) -> Option<Arc<dyn Store>> {
        None
    }

    /// Records how one route of a routine did, for the time-to-done route
    /// choice. `done_ms` is `None` when it failed. Does nothing by default.
    fn record_route(
        &self,
        _routine: &RoutineId,
        _route_key: &str,
        _ok: bool,
        _done_ms: Option<u64>,
    ) {
    }

    /// Adds an app found on demand to the store the last load returned
    /// (`SqliteStore::add_found_app`), until the next load. Says which
    /// routine opens it, that none does, or why it was refused (a reason
    /// that may name a path: never shown or recorded). By default this
    /// loader keeps no catalogue: no routine.
    fn add_found_app(
        &self,
        _app: &reflex_store::InstalledApp,
    ) -> Result<reflex_store::FoundAppAdded, String> {
        Ok(reflex_store::FoundAppAdded::NoRoutine)
    }

    /// Learns a phrase for an existing routine (D38,
    /// `SqliteStore::learn_phrase`). By default this loader keeps no
    /// phrases: refused.
    fn learn_phrase(
        &self,
        _phrase: &reflex_types::LearnedPhrase,
    ) -> Result<reflex_store::Learned, String> {
        Ok(reflex_store::Learned::Refused(
            reflex_store::PhraseRefusal::NoSuchRoutine,
        ))
    }

    /// Counts one run through a learned phrase; the store drops a phrase
    /// with more failures than successes.
    fn record_phrase_result(
        &self,
        _phrase: &str,
        _ok: bool,
    ) -> Result<reflex_store::PhraseResult, String> {
        Ok(reflex_store::PhraseResult::Unknown)
    }

    /// Forgets a learned phrase. True when there was one.
    fn forget_phrase(&self, _phrase: &str) -> Result<bool, String> {
        Ok(false)
    }

    /// The installed apps in the catalogue with their verified bundle
    /// location: the start-up scan and the apps added on demand since the
    /// last load. Empty by default (no installed app is known).
    fn installed_apps(&self) -> Vec<reflex_store::InstalledApp> {
        Vec::new()
    }

    /// The menu path of a menu routine read from an app's menus, top menu
    /// first (`SqliteStore::menu_item_path`): `["View", "Zoom In"]`.
    /// `None` by default, and for a scan stored without paths.
    fn menu_item_path(&self, _id: &RoutineId) -> Option<Vec<String>> {
        None
    }

    /// The version and time (Unix ms) of the last menu scan of an app
    /// (`SqliteStore::menu_scan_state`). By default no app has one.
    fn menu_scan_state(&self, _bundle_id: &str) -> Result<Option<(String, u64)>, String> {
        Ok(None)
    }

    /// Stores a scan of an app's menus, replacing its earlier one, with the
    /// version it was read from (`SqliteStore::add_menu_scan`): its routines
    /// and the shortcuts of every item (the standard window commands need
    /// them). They are in the store at once. How many routines were
    /// stored. By default this loader keeps none.
    fn add_menu_scan(
        &self,
        _bundle_id: &str,
        _version: &str,
        _scan: &reflex_store::MenuRoutines,
    ) -> Result<usize, String> {
        Ok(0)
    }

    /// Forgets an app's menu routines and scan. True when there were any.
    fn forget_menu_routines(&self, _bundle_id: &str) -> Result<bool, String> {
        Ok(false)
    }

    /// Records the version an app reports now
    /// (`SqliteStore::note_app_version`): routines whose scan or live
    /// verification was made on another version are then read as
    /// `shadow` until checked again. By default this loader keeps no
    /// versions: `None`.
    fn note_app_version(
        &self,
        _bundle_id: &str,
        _version: &str,
    ) -> Result<Option<reflex_store::VersionChange>, String> {
        Ok(None)
    }

    /// Every learned phrase.
    fn learned_phrases(&self) -> Result<Vec<reflex_types::LearnedPhrase>, String> {
        Ok(Vec::new())
    }

    /// The learned phrases that may be exported, and the ones held back
    /// (D39). Writes and sends nothing.
    fn export_phrases(
        &self,
        _ctx: &reflex_store::ExportContext,
    ) -> Result<reflex_store::PhraseExport, String> {
        Ok(reflex_store::PhraseExport::default())
    }
}

/// A [`StoreLoader`] that always returns the same store, for tests.
pub struct FixedStore(pub Arc<dyn Store>);

impl StoreLoader for FixedStore {
    fn load(&self) -> Result<Loaded, String> {
        Ok(Loaded {
            store: self.0.clone(),
            summary: summarize(self.0.as_ref(), vec!["fixed store".into()]),
        })
    }
}

/// Counts what a store holds.
pub fn summarize(store: &dyn Store, sources: Vec<String>) -> LoadSummary {
    let routines = store.all_routines(None).unwrap_or_default();
    LoadSummary {
        sources,
        maps: store.app_maps().map(|m| m.len()).unwrap_or(0),
        active: routines
            .iter()
            .filter(|r| r.status == reflex_types::Status::Active)
            .count(),
        routines: routines.len(),
        entities: store.entities().map(|e| e.len()).unwrap_or(0),
        skipped: Vec::new(),
        warnings: Vec::new(),
    }
}

/// Called after every load and after an app found on demand was added,
/// with the store and the installed apps whose bundle location the
/// catalogue knows ([`StoreLoader::installed_apps`]): the platform layer
/// registers app ids, bundle ids and verified locations there.
pub type OnLoad = Arc<dyn Fn(&dyn Store, &[reflex_store::InstalledApp]) + Send + Sync>;

/// Says whether the last press was taken while muted.
pub type MutedProbe = Arc<dyn Fn() -> bool + Send + Sync>;

/// What a press says while the speech helper restarts.
pub const RESTARTING_LINE: &str = "Speech is restarting; try again in a moment";

/// What a press taken while the microphone is muted says.
pub const MUTED_LINE: &str = "The microphone is muted (Reflex menu or Settings)";

/// Reads, and clears, the cause of a failed press of the talk key.
pub type SpeechError = Arc<dyn Fn() -> Option<reflex_types::VoiceError> + Send + Sync>;

/// Gives the recognizer the command phrases it should prefer (see
/// [`command_phrases`]). Called at start and after every change of the
/// routines; must return quickly.
pub type PhraseSink = Arc<dyn Fn(Vec<String>) + Send + Sync>;

/// What a request says when a final's raw text is not known.
pub const SAY_AGAIN: &str = "say that again";

/// The most phrases the recognizer is given.
pub const MAX_PHRASES: usize = 2000;

/// The reply to "remember that …" or "forget that …" in a session that
/// learns nothing (`reflex run --no-learn`).
pub const NO_LEARN_PREFERENCES: &str =
    "Nothing is remembered or forgotten in this run (--no-learn).";

/// The reply to a preference command from the engine socket: preferences
/// are neither changed nor listed for another program.
pub const REMOTE_PREFERENCES_REFUSED: &str = "Preferences are only available at the keyboard.";

/// The reply to a drawing or "where is" request from the engine socket:
/// it never runs (no tree is read, nothing is drawn).
pub const REMOTE_DRAWING_REFUSED: &str = "Drawing on screen is only available at the keyboard.";

/// The phrasings of a generated open or quit routine said most, in order:
/// every app's "open X" before any app's "quit X", and so on, the bare
/// name (`None`) last; the other phrasings ("launch X") after them all. So
/// the cap, when reached, drops the phrasings said least.
const APP_PHRASINGS: &[Option<&str>] = &[
    Some("open "),
    Some("quit "),
    Some("close "),
    Some("switch to "),
    Some("go back to "),
    None,
];

/// The phrases the recognizer should prefer, best first, deduplicated
/// (case ignored) and capped at [`MAX_PHRASES`]: every trigger of every
/// active routine without a slot (hand-written first, then the generated
/// open and quit routines, whose triggers already hold every phrasing and
/// spoken name the matcher accepts, ordered by [`APP_PHRASINGS`]); then the
/// learned phrases of such routines. The yes and no words are not here:
/// they are context phrases, given only while a prompt is open
/// ([`crate::serve::ANSWER_PHRASES`]). A routine with a slot gives nothing, not even its
/// literal words.
pub fn command_phrases<'a>(
    routines: impl Iterator<Item = &'a Routine>,
    learned: impl Iterator<Item = (&'a String, &'a RoutineId)>,
) -> Vec<String> {
    let g = phrase_groups(routines, learned, |t| Some(app_phrasing(t)));
    capped_phrases(
        g.hand
            .into_iter()
            .map(|(_, t)| t)
            .chain(g.generated)
            .chain(g.learned),
        MAX_PHRASES,
    )
}

/// The phrases of a set of routines, by kind, for [`command_phrases`] and
/// the front-app list ([`crate::front`]). Only active routines without a
/// slot give phrases, and only their triggers without a slot.
pub(crate) struct PhraseGroups {
    /// Triggers of hand-written and menu routines, in the routines' order;
    /// `true` for a menu routine's.
    pub hand: Vec<(bool, String)>,
    /// Triggers of the generated open and quit routines, ordered by the
    /// rank function (stable), those it gives no rank left out.
    pub generated: Vec<String>,
    /// Learned phrases of these routines, sorted.
    pub learned: Vec<String>,
}

/// Splits `routines` and their learned phrases into [`PhraseGroups`];
/// `rank` orders the generated routines' triggers (`None`: left out).
pub(crate) fn phrase_groups<'a>(
    routines: impl Iterator<Item = &'a Routine>,
    learned: impl Iterator<Item = (&'a String, &'a RoutineId)>,
    rank: impl Fn(&str) -> Option<usize>,
) -> PhraseGroups {
    let generated = |id: &RoutineId| {
        let id = id.as_str();
        id.starts_with("open.") || id.starts_with("quit.")
    };
    let mut slotless: HashMap<&RoutineId, bool> = HashMap::new();
    let (mut hand, mut auto) = (Vec::new(), Vec::new());
    for r in routines {
        let ok = r.status == reflex_types::Status::Active && r.slots.is_empty();
        slotless.insert(&r.id, ok);
        if !ok {
            continue;
        }
        let triggers = r.triggers.iter().filter(|t| !t.contains('{'));
        if !generated(&r.id) {
            let menu = crate::menus::is_menu_routine(r);
            hand.extend(triggers.map(|t| (menu, t.clone())));
            continue;
        }
        auto.extend(triggers.filter_map(|t| rank(t).map(|n| (n, t.clone()))));
    }
    // Stable: within a phrasing, the routines' own order.
    auto.sort_by_key(|(rank, _)| *rank);
    let mut learned: Vec<String> = learned
        .filter(|(p, id)| !p.contains('{') && slotless.get(id).copied().unwrap_or(false))
        .map(|(p, _)| p.clone())
        .collect();
    learned.sort();
    PhraseGroups {
        hand,
        generated: auto.into_iter().map(|(_, t)| t).collect(),
        learned,
    }
}

/// Trimmed, without empty ones, deduplicated (case ignored, first kept),
/// at most `cap`.
pub(crate) fn capped_phrases(phrases: impl Iterator<Item = String>, cap: usize) -> Vec<String> {
    let mut seen = HashSet::new();
    phrases
        .map(|p| p.trim().to_owned())
        .filter(|p| !p.is_empty() && seen.insert(p.to_lowercase()))
        .take(cap)
        .collect()
}

/// The rank in [`APP_PHRASINGS`] of a generated routine's trigger, after
/// them all for another phrasing. The bare name is a trigger with none of
/// the open or quit verbs.
fn app_phrasing(trigger: &str) -> usize {
    let lower = trigger.to_lowercase();
    let starts = |v: &str| lower.starts_with(&format!("{v} "));
    let verb = reflex_store::OPEN_PHRASINGS
        .iter()
        .chain(&["quit", "close", "exit"])
        .any(|v| starts(v));
    APP_PHRASINGS
        .iter()
        .position(|p| match p {
            Some(p) => lower.starts_with(p),
            None => !verb,
        })
        .unwrap_or(APP_PHRASINGS.len())
}

/// Waits up to a timeout for the vectors of the last utterance.
pub type SoundWait = Arc<dyn Fn(Duration) -> Option<reflex_types::UtteranceSound> + Send + Sync>;

/// Everything a session is built from.
pub struct Parts {
    /// Loads the routes.
    pub loader: Arc<dyn StoreLoader>,
    /// Delivers input.
    pub sink: Arc<dyn InputSink>,
    /// Reads accessibility trees.
    pub source: Arc<dyn AxSource>,
    /// Waits for postconditions.
    pub checker: Arc<dyn Checker>,
    /// Answers checks that need no tree (which app is in front) from the
    /// system, for the executor: a launch into an app that does not answer
    /// accessibility yet (a cold start) is then judged correctly. `None`
    /// where there is no such reader (the fixture world).
    pub quick: Option<Arc<dyn reflex_ax::QuickCheck>>,
    /// The safety gate.
    pub gate: Arc<dyn SafetyGate>,
    /// Answers the gate.
    pub confirmer: Arc<dyn Confirmer>,
    /// Esc twice.
    pub kill: Arc<dyn KillSwitch>,
    /// Hidden launches for PREPARE, when the platform has them.
    pub apps: Option<Arc<dyn AppControl>>,
    /// The request log.
    pub recorder: Arc<dyn Recorder>,
    /// Speech, when it is wired.
    pub transcriber: Option<Arc<dyn Transcriber>>,
    /// Why the last press of the talk key produced nothing (microphone
    /// refused, helper or models missing), read once when its transcript
    /// channel closes without a final. `LocalTranscriber::take_error`.
    pub speech_error: Option<SpeechError>,
    /// Whether the last press was taken while the microphone was muted
    /// (`LocalTranscriber::last_no_speech_reason`): its empty result says
    /// so instead of "Didn't hear anything".
    pub mic_muted: Option<MutedProbe>,
    /// Waits for the encoder's vectors of the last utterance
    /// (`LocalTranscriber::wait_utterance_sound`); without it the session
    /// reads `Transcriber::last_utterance_sound` at once.
    pub sound_wait: Option<SoundWait>,
    /// The fallback model, when one is configured.
    pub planner: Option<Arc<dyn Planner>>,
    /// Installed apps and other names for the matcher.
    pub candidates: Option<Arc<dyn CandidateSource>>,
    /// Dry run (default) or a live mode.
    pub mode: ExecMode,
    /// Speed of the executor.
    pub speed: SpeedMode,
    /// Real input acts inside the app (`ExecMode::Background`) instead of
    /// driving the pointer and keyboard (`ExecMode::Drive`): config
    /// `background_mode`. Dry run is never changed.
    pub background_mode: bool,
    /// Tier 2, the local decision model (see [`crate::tier2`]).
    pub tier2: crate::tier2::Tier2Parts,
    /// The fallback's spend today and this month in US dollars, for "what's
    /// my spend" (see [`crate::reply`]). `None`: no fallback.
    pub spend: Option<SpendFigures>,
    /// The local time, hours and minutes. `None`: this Mac's clock.
    pub local_time: Option<LocalTime>,
    /// Executor durations.
    pub exec_config: ExecConfig,
    /// Called after each load.
    pub on_load: Option<OnLoad>,
    /// Finds an app tier 1 does not know, for "open X" (see
    /// [`crate::lookup`]). `None`: no lookup.
    pub app_finder: Option<Arc<dyn crate::lookup::AppFinder>>,
    /// Yeses remembered for `submit:unknown-effect` steps of reversible
    /// routines (D40, see [`crate::confirms`]). `None`: every such step
    /// asks every time.
    pub confirm_memory: Option<Arc<crate::confirms::ConfirmMemory>>,
    /// Picks an existing routine for a request nothing else matched (D38,
    /// see [`crate::pick`]). `None`: no pick.
    pub picker: Option<Arc<dyn crate::pick::RoutinePicker>>,
    /// Whether the per-request cap allows a routine pick (the words sent
    /// and the routines offered) and the planner's first turn together:
    /// then both go out at the same time (see
    /// [`crate::fallback::ParallelSpend`]). `None`: never, one after the
    /// other.
    pub parallel_spend: Option<crate::fallback::ParallelSpend>,
    /// The provider's warm-up: opens its connection and checks the key and
    /// the model, sending nothing of the user's ([`crate::fallback::Warm`]).
    /// Called at `serve` start and while a pick runs. `None`: none.
    pub warm: Option<crate::fallback::Warm>,
    /// A safe pick runs straight away, "Understood as: …" (config
    /// `pick_auto_run`, on by default; see [`crate::pick::auto_run`]).
    /// Off: every pick asks "Did you mean …?".
    pub pick_auto_run: bool,
    /// Vocabulary correction (D35), when wired.
    pub vocab: Option<crate::vocab::VocabParts>,
    /// Routines read from app menus (see [`crate::menus`]).
    pub menus: crate::menus::MenuParts,
    /// Where the command phrases go (the recognizer). `None`: nowhere.
    pub phrases: Option<PhraseSink>,
    /// The recognizer's front-app phrases, kept in step with the app in
    /// front (see [`crate::front`]); shared with the protocol reader,
    /// which reports activations. `None`: none.
    pub front_phrases: Option<Arc<crate::front::FrontPhrases>>,
    /// A phrase list is set for the transcriber, so a final may differ
    /// from what was heard: each final is paired with the `Heard` sent
    /// before it (see [`crate::events::RawPairing`]). A final whose raw text
    /// holds a negation is matched as heard, so a replacement can never
    /// drop a "don't"; one whose raw text is unknown runs nothing. `false`:
    /// a final with no `Heard` is taken as given.
    pub phrases_active: bool,
    /// The app activation history for "switch back" (plan v2 9.4), fed by
    /// the shell's `app_activated` messages. `None`, or nothing reported
    /// yet: the session's own record of the apps it saw in front.
    pub activations: Option<Arc<crate::everyday::Activations>>,
    /// The apps step planning may send a tree from (`fallback.plan_apps`,
    /// bundle ids). Empty: the planner is never asked, in any app.
    pub plan_apps: Vec<String>,
    /// The planner's stats after each plan: its goal, and whether it held.
    /// `None`: no goal is known, so the executor waits for none.
    pub plan_stats: Option<crate::fallback::PlanStatsSource>,
    /// Keeps practice presses with their phrase as the label, whatever
    /// `keep_audio` says (see [`crate::practice`]). `None`: practice
    /// presses are transcribed but not kept.
    pub keep_label: Option<crate::practice::KeepLabel>,
    /// The shell's drawn cursor (see [`PointerParts`]).
    pub pointer: PointerParts,
    /// Show-me (config `show_me`): before each live step the element it
    /// presses is annotated (`annotate`), and a menu command is shown as
    /// its path with no position (`annotate_menu`). Reads frames as the
    /// cursor does; never in a dry run.
    pub show_me: bool,
    /// The executor's pixel route (config `pixel_route`, off by default):
    /// switched on only with a pointer to click with.
    pub pixel: PixelParts,
    /// Short presses: ask when unsure, sound exemplars, the release tail
    /// (see [`crate::press`]).
    pub press: crate::press::PressParts,
    /// Reads the Automation consent, for the line of a call refused for
    /// lack of it (see [`crate::automation`]). `None`: the line names the
    /// target with no state.
    pub automation: Option<Arc<dyn crate::automation::AutomationProbe>>,
    /// Drops the kept copy of the live press (see
    /// [`crate::practice::DiscardPress`]), on a press dropped as part of a
    /// shortcut or a practice take aborted. `None`: nothing is kept.
    pub discard_press: Option<crate::practice::DiscardPress>,
    /// Texts misheard before, for the practice list (only when the log
    /// holds request text). `None`: none.
    pub practice_misheard: Option<crate::practice::MisheardSource>,
    /// Learning routines from step-planned requests (see [`crate::learn`]).
    /// Off by default.
    pub learn: crate::learn::LearnParts,
    /// "Draw around …": waits, the clock, the displays and the hold (see
    /// [`crate::draw`]).
    pub draw: crate::draw::DrawParts,
    /// "Start before I finish speaking" (config `act_early`, off by
    /// default; see [`crate::early`]).
    pub early: crate::early::EarlyParts,
    /// What the planner is told besides the request (config
    /// `instructions`, `app_notes`, `plan_memory`).
    pub plan_context: PlanContextParts,
    /// Preferences stated in words, "remember that …" (see
    /// [`crate::prefs`]).
    pub preferences: crate::prefs::PreferenceParts,
    /// When a locate request finds nothing in the accessibility tree, read
    /// the front window's text on this machine (config `ocr_locate`, off by
    /// default; see [`crate::ocr_locate`]).
    pub ocr_locate: bool,
    /// The screen and the recogniser for [`Parts::ocr_locate`]. Default:
    /// no screen, so nothing is ever captured.
    pub ocr: crate::ocr_locate::OcrParts,
    /// Nothing is learned in this session (`reflex run --no-learn`): no
    /// learned phrase is added or counted, the learner is off whatever
    /// `learn_enabled` says, no sound exemplar, no remembered yes, no
    /// vocabulary alias, no planner memory and no preference is written.
    /// The request log is still written.
    pub no_learn: bool,
}

/// What a planner call carries besides the request: the user's custom
/// instructions (only the target app's note is sent) and, when on, the
/// last few requests (their words as recorded and how they ended; never
/// text read from the screen). Passed on planner calls only, never on a
/// routine pick or a spoken-forms call.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlanContextParts {
    /// Custom instructions and per-app notes.
    pub instructions: reflex_plan::CustomInstructions,
    /// Keep and pass the last few requests (config `plan_memory`, off by
    /// default). Only requests made in an app on `fallback.plan_apps` are
    /// kept, and only those whose app is still on it are passed.
    pub memory: bool,
}

/// The shell's drawn cursor: just before a live step acts on an element,
/// the session sends where it is ([`UiEvent::Pointer`]), and when the
/// request ends, [`UiEvent::PointerHide`]. Never in a dry run (the
/// executor fires no hint there), never written to a log or a record.
#[derive(Clone, Default)]
pub struct PointerParts {
    /// The setting "Show Reflex's cursor" (config `show_cursor`). When
    /// false the executor gets no observer, so no frame is ever read.
    pub enabled: bool,
    /// Reads an element's frame on screen (`MacAx` on macOS). `None`: no
    /// hint has a frame, so nothing is sent.
    pub frames: Option<Arc<dyn reflex_ax::FrameReader>>,
}

/// The pixel route (see [`Parts::pixel`]). Default: off, no pointer.
#[derive(Clone, Default)]
pub struct PixelParts {
    /// Config `pixel_route`.
    pub enabled: bool,
    /// Posts the click and reads what is under a point (`MacPointer`,
    /// ignoring the shell's own windows). `None`: the route stays off.
    pub pointer: Option<Arc<dyn reflex_act::Pointer>>,
}

/// Whether pointers may be sent now (a request is running) and whether
/// one was: one lock orders a late hint against the request's end.
#[derive(Debug, Default)]
struct PointerState {
    live: bool,
    shown: bool,
    /// Show-me: the last step annotated, the route's step count, and
    /// whether anything was annotated (cleared at the end).
    step: usize,
    total: usize,
    annotated: bool,
}

/// The pointer state, and the count that lets the end of a request wait
/// for the hints still on their way: the executor hands hints to its own
/// dispatcher thread, so a run can return before its last hint reached the
/// session. Every frame read that found a frame is counted before its hint
/// is sent; the session counts the hints with a frame it received; the end
/// waits (bounded) until they agree.
#[derive(Debug, Default)]
struct PointerCell {
    state: Mutex<PointerState>,
    arrived: Condvar,
    /// Frame reads that found a frame.
    framed: AtomicUsize,
    /// Hints with a frame the session received.
    seen: AtomicUsize,
}

/// Longest the end of a request waits for hints still on their way. Only
/// a frame read that finished after its hint went without it (slower than
/// `reflex_act::TARGET_FRAME_BOUND`) leaves the counts apart.
const HINT_SETTLE: Duration = Duration::from_millis(100);

impl PointerCell {
    fn lock(&self) -> std::sync::LockResult<std::sync::MutexGuard<'_, PointerState>> {
        self.state.lock()
    }
}

/// A frame reader that counts the frames it found (see [`PointerCell`]).
struct CountingFrames {
    inner: Arc<dyn reflex_ax::FrameReader>,
    cell: Arc<PointerCell>,
}

impl reflex_ax::FrameReader for CountingFrames {
    fn frame(
        &self,
        target: &reflex_ax::FrameTarget<'_>,
    ) -> Result<Option<reflex_ax::Frame>, reflex_ax::FrameError> {
        let found = self.inner.frame(target);
        if matches!(found, Ok(Some(_))) {
            self.cell.framed.fetch_add(1, Ordering::SeqCst);
        }
        found
    }
}

/// Stops the request in progress from any thread.
#[derive(Debug, Clone, Default)]
pub struct StopHandle(Arc<Mutex<CancelToken>>);

impl StopHandle {
    /// Cancels the request in progress, if any.
    pub fn stop(&self) {
        if let Ok(t) = self.0.lock() {
            t.cancel();
        }
    }

    fn fresh(&self) -> CancelToken {
        let t = CancelToken::new();
        if let Ok(mut slot) = self.0.lock() {
            *slot = t.clone();
        }
        t
    }
}

/// Barge-in: a new press of the talk key, or a new typed request, while a
/// request is still in progress replaces it. From the thread that reads
/// the shell, before the new input is queued: [`Barge::replace`] stops the
/// running request at once (the executor's stop: the step being sent is
/// not sent again, D51) and marks it replaced; the session then ends it
/// (record `replaced`, its unused hidden launch undone, no final status)
/// and starts the new one.
#[derive(Debug, Clone)]
pub struct Barge {
    busy: Arc<AtomicBool>,
    replaced: Arc<AtomicBool>,
    stop: StopHandle,
}

impl Barge {
    /// True while a request is in progress (from its start to its final
    /// status).
    pub fn busy(&self) -> bool {
        self.busy.load(Ordering::SeqCst)
    }

    /// Stops the request in progress and marks it replaced. Nothing when
    /// none is in progress.
    pub fn replace(&self) {
        if self.busy() {
            self.replaced.store(true, Ordering::SeqCst);
            self.stop.stop();
        }
    }
}

/// Tells the engine socket which confirmation was declined for its request:
/// the description and the gate's reasons.
pub type DeclineReport = Arc<dyn Fn(String, Vec<String>) + Send + Sync>;

/// Set for the whole of a request from the engine socket
/// ([`Session::remote`]): every confirmation asked meanwhile is declined.
#[derive(Default)]
pub struct RemoteGuard {
    running: AtomicBool,
    report: Mutex<Option<DeclineReport>>,
}

impl RemoteGuard {
    fn begin(&self, report: DeclineReport) {
        if let Ok(mut r) = self.report.lock() {
            *r = Some(report);
        }
        self.running.store(true, Ordering::SeqCst);
    }

    fn end(&self) {
        self.running.store(false, Ordering::SeqCst);
        if let Ok(mut r) = self.report.lock() {
            *r = None;
        }
    }

    /// True while a request from the engine socket runs.
    pub fn running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }
}

/// The session's confirmer: the configured one, except while a request from
/// the engine socket runs, when every question is declined at once (the
/// user is told, the socket gets `confirm_declined`).
struct DeclineRemote {
    inner: Arc<dyn Confirmer>,
    guard: Arc<RemoteGuard>,
    events: EventSink,
}

impl DeclineRemote {
    fn declined(&self, description: &str, decision: &reflex_types::GateDecision) -> bool {
        if !self.guard.running() {
            return false;
        }
        let report = self.guard.report.lock().ok().and_then(|r| r.clone());
        if let Some(report) = report {
            report(description.to_owned(), decision.reasons.clone());
        }
        (self.events)(UiEvent::Notice(format!(
            "declined for another program (confirm it yourself if you want it): {description}"
        )));
        true
    }
}

impl Confirmer for DeclineRemote {
    fn confirm(&self, description: &str, decision: &reflex_types::GateDecision) -> bool {
        !self.declined(description, decision) && self.inner.confirm(description, decision)
    }

    fn confirm_at(
        &self,
        description: &str,
        decision: &reflex_types::GateDecision,
        at: &reflex_types::ConfirmAt,
    ) -> bool {
        !self.declined(description, decision) && self.inner.confirm_at(description, decision, at)
    }
}

/// The session could not start.
#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    /// Loading the routes failed.
    #[error("loading routes: {0}")]
    Load(String),
    /// Building the matcher failed.
    #[error("building the matcher: {0}")]
    Matcher(String),
}

/// The outcome line of a plan whose goal could be neither proven nor
/// refuted at the end (`PlanStats::goal_unknown`): not verified.
pub const PLAN_NOT_VERIFIED: &str = "done, not verified: the goal could not be read in full";

/// What one routine pick sends ([`Session::pick_options`]).
struct PickAsk {
    picker: Arc<dyn crate::pick::RoutinePicker>,
    /// The words as heard.
    sent: String,
    /// Their phrase, for the user's declines.
    wording: String,
    options: Vec<reflex_plan::pick::RoutineOption>,
}

/// A routine pick sent and not settled yet.
struct PendingPick {
    rx: Receiver<Result<reflex_plan::pick::RoutinePick, reflex_plan::pick::PickError>>,
    options: Vec<reflex_plan::pick::RoutineOption>,
    wording: String,
}

/// How waiting for a pick ended.
enum PickWait {
    Answer(Result<reflex_plan::pick::RoutinePick, reflex_plan::pick::PickError>),
    /// A stop request: the pick was cancelled and the request stopped.
    Stopped,
    /// The picker's thread ended without an answer.
    Lost,
}

/// What [`Session::offer_pick`] would do with a pick.
enum PickRoute {
    /// Not offered: the request goes on as for no match.
    NotOffered,
    /// Given to the planner, with the line saying why.
    Planned(String),
    /// Offered: run straight away or asked about.
    Offer(Box<Offered>),
}

/// A pick to offer, with what deciding on it found.
struct Offered {
    id: RoutineId,
    routine: Routine,
    slots: SlotValues,
    sentence: String,
    left_out: Vec<String>,
    unasked: Result<(), crate::pick::AsksFirst>,
}

/// Opens the planner's connection: the one place it is opened, ahead of
/// a request ([`Session::warm`], a prepared connection) or at its start.
fn open_planner(
    planner: &dyn Planner,
    cancel: &CancelToken,
) -> Result<Duration, reflex_types::PlanError> {
    planner.connect(cancel)
}

/// How a pick sent beside the planner was settled.
enum Beside {
    /// The planner goes on: the pick answered nothing, or was turned down.
    Plan,
    /// The pick is offered: the planner is cancelled.
    Pick(reflex_plan::pick::RoutinePick),
    /// The request ended: stopped, or the pick was refused by the budget.
    Ended,
}

/// The gate a planner run in parallel with a pick waits at before its
/// first event: nothing it plans is run or shown before the pick is
/// settled (see [`Session::fallback_with`]).
#[derive(Default)]
struct PlanGate {
    state: Mutex<Option<bool>>,
    changed: Condvar,
}

impl PlanGate {
    /// Opens (`true`: the planner goes on) or closes (`false`) the gate.
    fn settle(&self, go: bool) {
        if let Ok(mut s) = self.state.lock() {
            s.get_or_insert(go);
        }
        self.changed.notify_all();
    }

    /// Waits until the gate is settled or `cancel` fires; `true` to go on.
    fn pass(&self, cancel: &CancelToken) -> bool {
        let Ok(mut s) = self.state.lock() else {
            return false;
        };
        loop {
            if let Some(go) = *s {
                return go && !cancel.is_cancelled();
            }
            if cancel.is_cancelled() {
                return false;
            }
            s = match self.changed.wait_timeout(s, Duration::from_millis(20)) {
                Ok((s, _)) => s,
                Err(_) => return false,
            };
        }
    }
}

/// One request in progress.
struct Request {
    id: String,
    text: String,
    voice: bool,
    /// Number of the utterance, for the transcriber's channel.
    utterance: u64,
    end_ms: Option<u64>,
    prep: Option<Preparation>,
    cancel: CancelToken,
    shown: HashSet<String>,
    /// The tier of the last decision, for a record when nothing ran.
    tier: Tier,
    /// Runs and plans started.
    runs: usize,
    failure: Option<String>,
    /// The outcome kind of `failure` (see [`crate::outcome`]), set with it
    /// from a typed result, never from its text.
    failure_kind: Option<&'static str>,
    /// The goal already held when a routine was run: nothing was sent.
    already: bool,
    /// The app lookup ran for this request (at most once).
    looked_up: bool,
    /// The routine picker ran for this request (at most once).
    picked: bool,
    /// The menus of the app in question were considered for this request
    /// (at most once).
    menus_tried: bool,
    /// The learned phrase this request learned or ran through, for "undo
    /// that" right after.
    phrase: Option<String>,
    asked: bool,
    /// The question this request leaves open for the next one (see
    /// [`crate::ask`]).
    ask: Option<crate::ask::PendingAsk>,
    /// Decisions held back while this request may be the answer to an
    /// open question: weighed at the final.
    held: Vec<Decision>,
    stopped: bool,
    /// The talk key was part of a shortcut: run nothing.
    dropped: bool,
    /// Entities the matcher resolved for the routines that fired, by slot,
    /// for the sound record.
    entities: Vec<(String, Entity)>,
    /// The final transcript before and after correction.
    corrected: Option<MCorrected>,
    /// "Undo that" came instead of a request.
    undo: bool,
    /// Corrections of the request this one continues: the slot question
    /// asked just before, or the request "undo that" re-runs. Each is non
    /// empty. The guard weighs them with the request's own.
    inherited: Vec<MCorrected>,
    /// What the user confirmed, exactly: a prompt is skipped only for the
    /// same target, the same sentence and the same corrections.
    confirmed: Vec<Confirmed>,
    /// A final transcript or a typed line was decided on.
    reached: bool,
    /// The routines this request ran, and whether a run delivered anything
    /// (see [`delivered_something`]): only that can be undone.
    delivered: HashMap<RoutineId, bool>,
    /// The verified trace of this request's step plan and the run's real
    /// values, learned from once the request ended well (see
    /// [`crate::learn`]). In memory only.
    learn: Option<(reflex_types::Trace, reflex_learn::TraceSecrets)>,
    /// A learned routine run through `try_learned`: it asks first, always.
    ask_learned: Option<RoutineId>,
    /// A short press heard with low confidence was asked about (see
    /// [`crate::press`]): `Some(true)` yes or not asked, `Some(false)` no.
    /// `None`: not checked yet.
    press_sure: Option<bool>,
    /// What the recognizer said of the press at its last final (short,
    /// low confidence, audio length). Default until a final arrives.
    final_info: reflex_types::FinalInfo,
    /// What the request resolved into, for its resolution record.
    intents: Vec<reflex_types::IntentRecord>,
    /// The intended outcome last shown, for the dry-run line.
    last_intended: Option<String>,
    /// The bundle id each prepared launch used, by the matcher's app name.
    prep_ids: HashMap<AppId, AppId>,
    /// The request was a question, answered with a reply: nothing ran,
    /// and that is a success.
    replied: bool,
    /// Time of the matcher call tier 2 decided, in microseconds: the run's
    /// inference clock.
    decide_us: Option<u64>,
    /// The sentence the next run shows instead of its routine's own (the
    /// open routine "switch back" runs reads "Back to <App>").
    say_as: Option<String>,
    /// The app the next run acts on instead of its routine's own (a window
    /// command for a named app, [`crate::window`]).
    run_app: Option<AppId>,
    /// When the request began (the talk key went down for speech).
    started: Instant,
    /// Where its time went, for the timing line ([`crate::timing`]).
    timing: crate::timing::Stamps,
    /// How long the talk key was held, once released.
    held_ms: Option<u64>,
    /// The press ended with no words ([`is_silent`]): nothing was matched
    /// or run, and the user sees a neutral line, not a failure.
    nothing_heard: bool,
    /// A locate request ("draw around …"): how it ended (see
    /// [`Session::try_locate`]).
    locate: Option<Located>,
    /// A new request replaced this one (barge-in): it is recorded as
    /// `replaced` and shows no final status.
    replaced: bool,
    /// The routine the words heard so far may start early, the time of
    /// the partial it was first seen on, and its number (see
    /// [`crate::early`]).
    early_seen: Option<(RoutineId, u64, u64)>,
    /// The run started before the key was released, until the end of the
    /// utterance or the final settles it.
    early: Option<Early>,
    /// An early run is in progress (see [`Session::start_early`]): nothing
    /// it does may call a model.
    in_early: bool,
    /// A replay as a dry run (see [`crate::replay`]): nothing it does may
    /// call a model.
    replay: bool,
    /// A request from the engine socket (see [`crate::socket`]): nothing
    /// it does may call a model, and it is not kept for the planner.
    remote: bool,
    /// Started by a hands-free utterance, not a press: never started
    /// early, no press verdict, and the transcriber's run is not stopped
    /// at its end.
    hands_free: bool,
}

/// A run started before the key was released (see [`crate::early`]).
#[derive(Debug, Clone)]
struct Early {
    routine: RoutineId,
    undo: reflex_match::Undo,
    /// The decision it ran with, for its undo.
    decision: Decision,
    /// The end of the utterance or the final decided on it.
    settled: bool,
    /// The run did not reach its goal. It was not escalated (nothing goes
    /// to a model before the key is released): the end of the utterance
    /// runs the routine as usual, and escalates from there with the words
    /// heard by then.
    failed: bool,
}

/// How a locate request ended, for its record and its line.
#[derive(Debug, Clone)]
struct Located {
    /// The app searched, when one was picked.
    app: Option<AppId>,
    /// `None`: drawn (or, in a dry run, would have been). Else the
    /// outcome kind.
    outcome: Option<&'static str>,
    /// What was done, for the dry-run line and "what did you just do".
    what: Option<String>,
}

/// "Which one?" after a locate request found several elements.
#[derive(Debug, Clone)]
struct LocateAsk {
    request: crate::locate::LocateRequest,
    app: AppId,
    named: bool,
    /// The labels asked about.
    candidates: Vec<String>,
    /// Each candidate's path and own label in the snapshot asked about: an
    /// answer draws round that element when it is still there.
    pins: Vec<(Vec<usize>, String)>,
    asked_at: Instant,
}

impl LocateAsk {
    fn live(&self) -> bool {
        self.asked_at.elapsed() <= crate::ask::ASK_WINDOW
    }
}

/// True when a routine needs its app running: not one that quits,
/// closes, hides or minimizes it, by the executor's own rule
/// ([`reflex_act::no_launch_reason`]).
pub fn needs_app_running(routine: &Routine) -> bool {
    reflex_act::no_launch_reason(Some(routine), None).is_none()
}

/// The menu path a step picks, when it is a menu command: a `choose` or a
/// press whose label holds the menu separator ("View > Week" is
/// `["View", "Week"]`), or the item a menu routine presses by title.
fn menu_path_of(action: &StepAction, menu_routine: bool) -> Option<Vec<String>> {
    let label = match action {
        StepAction::Choose(label) => label.clone(),
        StepAction::AxPress(sel) => sel.title.clone()?,
        _ => return None,
    };
    // A menu routine's item is pressed by its own title: shown alone.
    if !label.contains(reflex_act::MENU_SEPARATOR) && !menu_routine {
        return None;
    }
    Some(
        label
            .split(reflex_act::MENU_SEPARATOR)
            .map(|p| p.trim().to_owned())
            .filter(|p| !p.is_empty())
            .collect(),
    )
}

/// Notes the time of a matcher call that tier 2 decided.
fn note_decide(req: &mut Request, decisions: &[Decision], asked_at: Instant) {
    if decisions.iter().any(|d| d.tier == Tier::Decide) {
        req.decide_us = Some(u64::try_from(asked_at.elapsed().as_micros()).unwrap_or(u64::MAX));
    }
}

/// A press held for less than this, with no words, was an accidental tap:
/// nothing at all is shown for it.
pub const TAP_MS: u64 = 150;

/// Fillers that alone are not a request.
const FILLERS: &[&str] = &[
    "uh", "um", "uhm", "erm", "er", "ah", "hmm", "hm", "mm", "mhm",
];

/// True for a final transcript with no words: empty, whitespace or
/// punctuation only, or fillers only ("uh", "um"). Such a press never
/// reaches the matcher's decisions or the fallback.
pub fn is_silent(text: &str) -> bool {
    reflex_match::normalize::normalize(text)
        .iter()
        .all(|w| FILLERS.contains(&w.as_str()))
}

/// The UI-free core. See the module documentation.
pub struct Session {
    parts: Parts,
    events: EventSink,
    store: Arc<dyn Store>,
    summary: LoadSummary,
    matcher: Matcher,
    exec: Arc<Executor>,
    capture: Arc<Capture>,
    mode: ExecMode,
    input_tx: Option<Sender<Input>>,
    /// Pairs each spoken final with what was heard for it.
    raw: crate::events::RawPairing,
    current: Option<Request>,
    stop: StopHandle,
    next_id: u64,
    utterances: u64,
    /// Numbers the matches seen for an early start (see
    /// [`crate::early`]), for the timer's check.
    early_seq: u64,
    /// A replay is running (see [`Session::replay`]).
    replaying: bool,
    /// A request from the engine socket is running (see
    /// [`Session::remote`]).
    remote: bool,
    /// Declines every confirmation while a request from the engine socket
    /// runs, whatever the socket's own bookkeeping says.
    remote_guard: Arc<RemoteGuard>,
    /// Set when the user took over the socket's request: checked again
    /// once the request has begun (and its stop can reach it).
    remote_withdrawn: Option<Arc<AtomicBool>>,
    /// User inputs queued by the reader and not handled yet (see
    /// [`Session::queued_handle`]).
    queued: Arc<std::sync::atomic::AtomicUsize>,
    /// The last few requests, for the planner (see [`PlanContextParts`]).
    memory: std::collections::VecDeque<MemoryEntry>,
    connected: Arc<AtomicBool>,
    connecting: Option<JoinHandle<()>>,
    /// Cancels the background connection when the fallback is switched.
    connect_cancel: CancelToken,
    /// Where the last request's time went ([`Session::last_timing`]).
    last_timing: Option<crate::timing::RequestTiming>,
    vocab: VocabState,
    /// App queries resolved by an on-demand lookup ("zorb" → the routine
    /// that opens Zorblax Beta), so the same request runs again without
    /// a lookup. Names only; emptied on reload, which also drops the apps
    /// found on demand from the store.
    found: HashMap<String, RoutineId>,
    /// Display names and bundle ids of the apps found on demand since the
    /// last reload, given to every matcher built until then.
    found_names: Vec<(String, String)>,
    /// "Which one?" asked by the last locate request.
    locate_ask: Option<LocateAsk>,
    /// Set (with the stop) by [`Barge::replace`] when a new request
    /// arrives while one runs: the running one ends as `replaced`.
    replaced: Arc<AtomicBool>,
    /// The loop being held round an element, followed.
    follow: Option<crate::draw::Follow>,
    /// The shapes held round elements (see [`crate::shapes`]).
    shape_follows: Vec<crate::draw::Follow>,
    /// The routine running, for the confirmer that remembers (D40).
    scope: crate::confirms::Scope,
    /// Learned phrases (normalized, slot values as `{name}`) and their
    /// routines, as last loaded: a tier 1 run through one is counted.
    learned: HashMap<String, RoutineId>,
    /// Wordings whose suggested routine the user declined this session:
    /// not offered again for the same wording.
    declined: HashSet<(String, RoutineId)>,
    /// The phrase the last request learned or ran through, for "undo
    /// that".
    last_phrase: Option<String>,
    /// Reads and stores menu routines.
    menu_scanner: Arc<crate::menus::MenuScanner>,
    /// The frontmost app when the current request began, as the matcher
    /// knows it (a menu routine matches without its app's name only when
    /// its app is in front). Kept across a new matcher (a reload, a menu
    /// scan's re-match).
    front: Option<AppId>,
    /// The frontmost apps seen at the start of each request and after each
    /// run: "switch back" goes to the previous one.
    fronts: crate::everyday::FrontHistory,
    /// Practice mode, while it is on: presses are labeled samples, nothing
    /// is matched or run.
    practice: Option<crate::practice::Practice>,
    /// The sound exemplars of this Mac (see [`crate::press`]).
    bank: Arc<crate::press::ExemplarBank>,
    /// The question the last request left open (see [`crate::ask`]).
    pending_ask: Option<crate::ask::PendingAsk>,
    /// A background scan stored routines the matcher does not have yet.
    menus_pending: Arc<AtomicBool>,
    /// A background scan is running.
    menus_scanning: Arc<AtomicBool>,
    /// Settings changed during a request, applied once it ends.
    settings_pending: Vec<crate::settings::SessionSetting>,
    /// The drawn cursor's state, shared with the executor's hint observer.
    pointer: Arc<PointerCell>,
    /// The learning job in progress, off the request path.
    learning: Option<JoinHandle<()>>,
    /// Reflex's own voice is playing: no press opens the microphone.
    speaking: bool,
    /// The version last noted with the store, per bundle id (lowercase).
    versions_noted: HashMap<String, String>,
    /// Routines read as `shadow` because their app was updated since they
    /// were checked, with their app: a request they would have run says
    /// so.
    updated: HashMap<RoutineId, AppId>,
    /// Apps (bundle id, lowercase) whose new version could not be handled:
    /// the store refused to note it, or the matcher could not be rebuilt
    /// after it did. Their routines are refused until a later request
    /// handles the version (it is tried again at each).
    unchecked: HashMap<String, AppId>,
    /// The decision model, once loaded (kept when tier 2 is switched off,
    /// so switching it on again does not load it again).
    decider: Option<Arc<dyn reflex_types::DecisionModel>>,
    /// Tier 2 is in use: the matcher has the decider.
    tier2_on: bool,
    /// Replies sent, numbering the next.
    replies: u64,
    /// The sentence of the last request that ran, for "what did you do".
    last_done: Option<String>,
    /// What the user asked to remember (see [`crate::prefs`]).
    prefs: crate::prefs::Preferences,
}

/// The line of a request whose command is held back because its app was
/// updated since it was checked.
pub fn updated_line(app_name: &str) -> String {
    format!("{app_name} was updated; checking this command again")
}

/// What the session keeps for vocabulary correction.
#[derive(Default)]
struct VocabState {
    /// True when vocabulary correction is wired.
    on: bool,
    /// The store's vocabulary version the matcher's index was built from.
    version: Option<u64>,
    /// The stored terms (shared with the screen reader thread, which builds
    /// the next index from them).
    stored: Arc<Mutex<Vec<Term>>>,
    /// On-screen and project terms of the current window (memory only).
    screen: Arc<Mutex<ScreenState>>,
    /// An index and context built off the request path, applied to the
    /// matcher before the next final transcript.
    pending: Arc<Mutex<Option<Built>>>,
    /// The last spoken request's correction, for "undo that" and edits.
    last: Option<LastSpoken>,
    /// The corrections of a request that ended on a slot question, for the
    /// next request only (its answer). A next request that was dropped or
    /// had no transcript puts them back: the failure mode is "ask again",
    /// never "forget".
    slot_answer: Option<Vec<MCorrected>>,
    /// True while a request is in progress: the spoken-forms job waits.
    busy: Arc<AtomicBool>,
    /// Stops the spoken-forms job when the session ends.
    stop_job: Arc<AtomicBool>,
}

#[derive(Default)]
struct ScreenState {
    window: Option<(AppId, Option<String>)>,
    on_screen: Vec<Term>,
    project: Vec<Term>,
}

struct LastSpoken {
    request_id: String,
    corrected: MCorrected,
    ran: bool,
    undone: bool,
}

/// An index and the corrector's context that go with it.
type Built = (Arc<Vocabulary>, CorrectionContext);

/// The index over stored, on-screen and project terms, and the
/// corrector's context for them.
fn index_of(stored: &[Term], st: &ScreenState) -> Built {
    let all: Vec<Term> = stored
        .iter()
        .chain(&st.on_screen)
        .chain(&st.project)
        .cloned()
        .collect();
    let names = |t: &[Term]| t.iter().map(|t| t.canonical.clone()).collect();
    (
        Arc::new(Vocabulary::build(all)),
        CorrectionContext {
            on_screen: names(&st.on_screen),
            project: names(&st.project),
            now_unix_ms: 0,
        },
    )
}

impl Drop for Session {
    fn drop(&mut self) {
        self.vocab.stop_job.store(true, Ordering::SeqCst);
    }
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("mode", &self.mode)
            .field("summary", &self.summary)
            .finish_non_exhaustive()
    }
}

/// Builds the matcher; with `correction`, it corrects final transcripts
/// over that index before matching.
fn build_matcher(
    store: &Arc<dyn Store>,
    candidates: Option<&Arc<dyn CandidateSource>>,
    correction: Option<Arc<Vocabulary>>,
    menus: bool,
    decider: Option<&Arc<dyn reflex_types::DecisionModel>>,
) -> Result<Matcher, SessionError> {
    let mut routines = store
        .all_routines(None)
        .map_err(|e| SessionError::Matcher(e.to_string()))?;
    // Menu routines are not used while menus are off: never matched, never
    // offered to the pick (which takes the matcher's routines).
    if !menus {
        routines.retain(|r| !crate::menus::is_menu_routine(r));
    }
    Matcher::build(
        routines,
        Some(store.clone()),
        candidates.map(|c| c.as_ref() as &dyn CandidateSource),
        Frames::default(),
        MatchConfig::default(),
    )
    .map(|m| match correction {
        Some(index) => m.with_correction(CorrectConfig::default(), index),
        None => m,
    })
    .and_then(|m| match decider {
        Some(model) => m.with_decider(
            model.clone(),
            Arc::new(reflex_decide::HashEmbedder::default()),
        ),
        None => Ok(m),
    })
    .map_err(|e| SessionError::Matcher(e.to_string()))
}

fn build_executor(
    parts: &Parts,
    mode: ExecMode,
    capture: &Arc<Capture>,
    scope: &crate::confirms::Scope,
    pointer: (&EventSink, &Arc<PointerCell>),
) -> Arc<Executor> {
    // Always wrapped: a menu routine's prompt names its app and item even
    // when nothing is remembered.
    let confirmer: Arc<dyn Confirmer> = Arc::new(crate::confirms::RememberingConfirmer {
        inner: parts.confirmer.clone(),
        memory: parts.confirm_memory.clone(),
        scope: scope.clone(),
    });
    // A menu routine's command step always asks on first use, marked by
    // the store or not.
    let gate: Arc<dyn SafetyGate> = Arc::new(crate::menus::MenuGate {
        inner: parts.gate.clone(),
        scope: scope.clone(),
    });
    let mut b = Executor::builder(
        parts.sink.clone(),
        parts.source.clone(),
        parts.checker.clone(),
        gate,
        confirmer,
        parts.kill.clone(),
    )
    .mode(mode)
    .speed(parts.speed)
    .config(parts.exec_config)
    .recorder(capture.clone());
    if let Some(apps) = &parts.apps {
        b = b.apps(apps.clone());
    }
    if let Some(q) = &parts.quick {
        b = b.quick(q.clone());
    }
    // The reader with the locate request's raised limits
    // (`draw::locate_ax_config`, the one planning reads with): asked once
    // when a step's check is unknown on a partial read.
    if let Some(deep) = &parts.draw.source {
        b = b.deep_source(deep.clone());
    }
    // The pixel route only with a pointer; off by default.
    match (&parts.pixel.pointer, parts.pixel.enabled) {
        (Some(p), true) => b = b.pixel_route(true).pointer(p.clone()),
        _ => b = b.pixel_route(false),
    }
    if parts.pointer.enabled || parts.show_me {
        let (events, state) = (pointer.0.clone(), pointer.1.clone());
        let (cursor, show_me) = (parts.pointer.enabled, parts.show_me);
        // On the executor's own hint thread, never on the delivery path;
        // the event sink only queues.
        let cell = state.clone();
        b = b.on_target(Arc::new(move |hint: &reflex_act::TargetHint| {
            let Ok(mut st) = state.lock() else {
                return;
            };
            if hint.frame.is_some() {
                state.seen.fetch_add(1, Ordering::SeqCst);
                state.arrived.notify_all();
            }
            // A press or click with a frame of its own: never a position
            // made up, never a menu item (closed menus have no size).
            let Some(target) = crate::events::PointerTarget::of(hint) else {
                return;
            };
            if !st.live {
                return;
            }
            if show_me && st.total > 0 {
                st.step = (st.step + 1).min(st.total);
                st.annotated = true;
                events(UiEvent::Annotate {
                    target: target.clone(),
                    step: st.step,
                    total: st.total,
                });
            }
            if cursor {
                st.shown = true;
                events(UiEvent::Pointer(target));
            }
        }));
        if let Some(f) = &parts.pointer.frames {
            b = b.frames(Arc::new(CountingFrames {
                inner: f.clone(),
                cell,
            }));
        }
    } else if parts.pixel.enabled {
        // The pixel route reads its frames now, drawn cursor or not.
        if let Some(f) = &parts.pointer.frames {
            b = b.frames(f.clone());
        }
    }
    Arc::new(b.build())
}

/// The executor's mode for `mode` with `background_mode`: real input is
/// `Background` or `Drive`; a dry run stays a dry run.
pub fn live_mode(mode: ExecMode, background_mode: bool) -> ExecMode {
    match (mode, background_mode) {
        (ExecMode::DryRun, _) => ExecMode::DryRun,
        (_, true) => ExecMode::Background,
        (_, false) => ExecMode::Drive,
    }
}

/// The pill's line when step planning was refused for the app in front
/// (not on `fallback.plan_apps`). Names no app.
pub const PLAN_OFF_LINE: &str = "Step planning is off for this app";

/// The pill's line when step planning was refused because no app is known
/// to be in front.
pub const PLAN_NO_APP_LINE: &str = "Step planning needs an app in front";

/// What a request says when the microphone may not be used.
const MIC_LINE: &str = "Microphone permission needed";

/// A lookup still running after this long says so ("Looking for X…").
const LOOKING_NOTICE_AFTER: Duration = Duration::from_millis(100);

impl Session {
    /// Loads the routes and builds the matcher and the executor.
    pub fn new(mut parts: Parts, events: EventSink) -> Result<Session, SessionError> {
        let loaded = parts.loader.load().map_err(SessionError::Load)?;
        // Every question goes through the guard: one asked for a request
        // from the engine socket is declined here, never shown.
        let remote_guard = Arc::new(RemoteGuard::default());
        parts.confirmer = Arc::new(DeclineRemote {
            inner: parts.confirmer.clone(),
            guard: remote_guard.clone(),
            events: events.clone(),
        });

        if let Some(on_load) = &parts.on_load {
            on_load(loaded.store.as_ref(), &parts.loader.installed_apps());
        }
        let correction = parts
            .vocab
            .as_ref()
            .map(|_| Arc::new(Vocabulary::build(Vec::new())));
        // Tier 2 loads once, at start when it is on. A failure is said and
        // the session runs without it.
        let parts_prefs = parts.preferences.loaded.clone();
        if parts.no_learn {
            parts.learn.enabled = false;
            parts.confirm_memory = None;
        }
        let mut tier2_note = None;
        let decider = match (&parts.tier2.load, parts.tier2.enabled) {
            (Some(load), true) => match load() {
                Ok(model) => Some(model),
                Err(e) => {
                    tier2_note = Some(e);
                    None
                }
            },
            _ => None,
        };
        let matcher = build_matcher(
            &loaded.store,
            parts.candidates.as_ref(),
            correction,
            parts.menus.enabled,
            decider.as_ref(),
        )?;
        let capture = Arc::new(Capture::new(parts.recorder.clone()));
        let mode = live_mode(parts.mode, parts.background_mode);
        let scope = crate::confirms::Scope::default();
        let pointer = Arc::new(PointerCell::default());
        let exec = build_executor(&parts, mode, &capture, &scope, (&events, &pointer));
        let menu_scanner = Arc::new(crate::menus::MenuScanner::new(
            parts.loader.clone(),
            parts.source.clone(),
            parts.menus.version.clone(),
        ));
        let raw = crate::events::RawPairing::new(parts.phrases_active);
        let bank = crate::press::ExemplarBank::new(parts.press.clone());
        let mut session = Session {
            bank,
            raw,
            parts,
            events,
            store: loaded.store,
            summary: loaded.summary,
            matcher,
            exec,
            capture,
            mode,
            input_tx: None,
            current: None,
            stop: StopHandle::default(),
            next_id: 0,
            utterances: 0,
            early_seq: 0,
            replaying: false,
            remote: false,
            remote_guard,
            remote_withdrawn: None,
            queued: Arc::default(),
            memory: Default::default(),
            connected: Arc::new(AtomicBool::new(false)),
            connecting: None,
            connect_cancel: CancelToken::new(),
            last_timing: None,
            vocab: VocabState::default(),
            found: HashMap::new(),
            found_names: Vec::new(),
            locate_ask: None,
            replaced: Arc::new(AtomicBool::new(false)),
            follow: None,
            shape_follows: Vec::new(),
            scope,
            learned: HashMap::new(),
            declined: HashSet::new(),
            last_phrase: None,
            menu_scanner,
            front: None,
            fronts: Default::default(),
            practice: None,
            pending_ask: None,
            menus_pending: Arc::new(AtomicBool::new(false)),
            menus_scanning: Arc::new(AtomicBool::new(false)),
            settings_pending: Vec::new(),
            pointer,
            learning: None,
            speaking: false,
            versions_noted: HashMap::new(),
            updated: HashMap::new(),
            unchecked: HashMap::new(),
            tier2_on: decider.is_some(),
            decider,
            replies: 0,
            last_done: None,
            prefs: parts_prefs,
        };
        if let Some(note) = tier2_note {
            session.emit(UiEvent::Notice(note));
        }
        session.refresh_learned();
        // The version of the app in front at start (see `note_version`).
        // A failure holds the app's routines back (see `unchecked`).
        if let Some(app) = session.frontmost() {
            let _ = session.note_version(&app);
        }
        session.start_vocabulary();
        session.scan_in_background();
        // The first recognition is slow (Vision loads its models): warmed
        // once at start when the fallback is on. No screen is read.
        if session.parts.ocr_locate {
            session.parts.ocr.warm_in_background();
        }
        Ok(session)
    }

    /// Gives the session its own input channel, so transcript events can be
    /// forwarded into it. [`Session::run`] needs it for speech.
    pub fn attach(&mut self, tx: Sender<Input>) {
        self.input_tx = Some(tx);
    }

    /// Handles inputs until [`Input::Shutdown`] or until every sender is
    /// gone.
    pub fn run(mut self, rx: Receiver<Input>) {
        for input in rx {
            if input == Input::Shutdown {
                break;
            }
            self.handle(input);
        }
    }

    /// The count of user inputs (see [`Input::is_user_request`]) queued
    /// and not handled yet: the reader adds one before it queues such an
    /// input, the session takes it off once handled. The engine socket
    /// starts nothing while it is above zero.
    pub fn queued_handle(&self) -> Arc<std::sync::atomic::AtomicUsize> {
        self.queued.clone()
    }

    /// A handle that stops the request in progress from another thread.
    pub fn stop_handle(&self) -> StopHandle {
        self.stop.clone()
    }

    /// Whether words heard so far would start early (see
    /// [`crate::early`]): the routine, or why they wait. The rule on the
    /// words and the routes only, whatever the setting and the press.
    pub fn early_verdict(&self, text: &str) -> Result<RoutineId, crate::early::Wait> {
        crate::early::candidate(self.matcher.tier1(), self.parts.gate.as_ref(), text)
            .map(|c| c.matched.routine)
    }

    /// Barge-in from another thread (`serve`'s reader): whether a request
    /// is in progress, and replacing it (see [`Barge`]).
    pub fn barge_handle(&self) -> Barge {
        Barge {
            busy: self.vocab.busy.clone(),
            replaced: self.replaced.clone(),
            stop: self.stop.clone(),
        }
    }

    /// The execution mode.
    pub fn mode(&self) -> ExecMode {
        self.mode
    }

    /// Where the last finished request's time went: milliseconds from its
    /// start to the match, the pick, the planner's tree and first event,
    /// the first action and the goal. `None` before any request ended.
    pub fn last_timing(&self) -> Option<crate::timing::RequestTiming> {
        self.last_timing
    }

    /// Opens the planner's connection in the background, ahead of the
    /// first request (`serve`), and keeps it for the requests that follow.
    /// Only when a step planner is configured with at least one app it
    /// may plan in: no provider, or step planning off, connects nothing.
    /// Opening the connection sends nothing of the user's.
    pub fn warm(&mut self) {
        if self.parts.planner.is_some() && !self.parts.plan_apps.is_empty() {
            self.connect_in_background();
        }
        if self.parts.planner.is_some() || self.parts.picker.is_some() {
            self.warm_provider(self.connect_cancel.clone());
        }
    }

    /// The provider's warm-up on a thread of its own: the one place it is
    /// called ([`Parts::warm`]). Its failure is not shown: a bad key or
    /// model fails the request's own call, with the same line as before.
    fn warm_provider(&self, cancel: CancelToken) {
        if let Some(warm) = self.parts.warm.clone() {
            std::thread::spawn(move || {
                let _ = warm(&cancel);
            });
        }
    }

    /// What the last load found.
    pub fn summary(&self) -> &LoadSummary {
        &self.summary
    }

    /// The store in use.
    pub fn store(&self) -> &Arc<dyn Store> {
        &self.store
    }

    /// True when a fallback planner is configured.
    pub fn has_fallback(&self) -> bool {
        self.parts.planner.is_some()
    }

    fn emit(&self, e: UiEvent) {
        (self.events)(e);
    }

    /// Handles one input.
    pub fn handle(&mut self, input: Input) {
        let user = input.is_user_request();
        self.handle_one(input);
        if user {
            let mut n = self.queued.load(Ordering::SeqCst);
            while n > 0 {
                match self
                    .queued
                    .compare_exchange(n, n - 1, Ordering::SeqCst, Ordering::SeqCst)
                {
                    Ok(_) => break,
                    Err(now) => n = now,
                }
            }
        }
    }

    fn handle_one(&mut self, input: Input) {
        if self.current.is_none() && !self.settings_pending.is_empty() {
            for s in std::mem::take(&mut self.settings_pending) {
                self.apply_setting(s);
            }
        }
        match input {
            Input::Typed(text) => self.typed(&text, Vec::new()),
            Input::PracticeStart => self.practice_start(),
            Input::PracticeShortCommands => self.practice_short(),
            Input::PracticeSkip => self.practice_skip(),
            Input::PracticeStop => self.practice_stop(),
            Input::Speaking(on) => self.set_speaking(on),
            // Reflex is speaking: the microphone stays closed.
            Input::TalkDown if self.speaking => {}
            Input::TalkDown if self.practice.is_some() => self.practice_down(),
            Input::TalkUp if self.practice_press().is_some() => self.practice_up(),
            Input::TalkCancel if self.practice_press().is_some() => self.practice_cancel(),
            Input::Transcript(ev) if self.practice_press().is_some() => self.practice_event(ev),
            Input::TranscriptClosed(n) if self.practice_press() == Some(n) => {
                self.practice_take(None)
            }
            // The rest of a practice press after its final: dropped, never
            // matched.
            Input::Transcript(_) if self.practice.is_some() && self.current.is_none() => {}
            Input::HandsFree(ev) => self.hands_free(ev),
            Input::TalkDown => self.talk_down(),
            Input::TalkUp => self.talk_up(),
            Input::TalkCancel => self.talk_cancel(),
            Input::Transcript(ev) => {
                // A `Heard` only says what the next final really was.
                let heard = matches!(ev.update, TranscriptUpdate::Heard(_));
                match self.raw.feed(&ev.update) {
                    _ if heard => {}
                    Some(raw) => {
                        let ev = self.as_heard(ev, raw);
                        self.transcript(ev)
                    }
                    None => self.transcript(ev),
                }
            }
            Input::TranscriptClosed(n) => self.transcript_closed(n),
            // A replaced press's late words: dropped.
            Input::TranscriptOf(n, _) if n != self.utterances => {}
            Input::TranscriptOf(_, ev) => self.handle_one(Input::Transcript(ev)),
            Input::EarlyCheck(n, seq) => self.early_check(n, seq),
            Input::SetMode(mode) => self.set_mode(mode),
            Input::Reload => self.reload(),
            Input::Undo => self.undo_correction(false),
            Input::Edit(text) => self.edit(&text),
            Input::Replay(id, stored) => self.replay(&id, stored),
            Input::Remote(r) => self.remote(r),
            Input::DrawingsClosed => self.drawings_closed(),
            Input::MenusScanned => {
                if self.current.is_none() {
                    self.apply_menus();
                }
            }
            Input::Setting(s) if self.current.is_some() => self.settings_pending.push(s),
            Input::Setting(s) => self.apply_setting(s),
            Input::Shutdown => self.practice_stop(),
        }
    }

    // ----- A question for one slot, and its answer -----

    /// The open question, taken, when it may still be answered.
    fn live_question(&mut self) -> Option<crate::ask::PendingAsk> {
        self.pending_ask.take().filter(|p| p.live())
    }

    /// A routine by id, from the routine table or the app maps.
    fn routine_by_id(&self, id: &RoutineId) -> Option<Routine> {
        match self.store.routine(id) {
            Ok(Some(r)) => Some(r),
            _ => self
                .store
                .all_routines(None)
                .ok()?
                .into_iter()
                .find(|r| &r.id == id),
        }
    }

    /// Tries this request as the answer to `p`. True when it was taken as
    /// the answer (run, re-asked or dropped); false when it is a request of
    /// its own (`own` are its decisions), and the question is dropped.
    fn answer(&mut self, req: &mut Request, p: crate::ask::PendingAsk, own: &[Decision]) -> bool {
        let said = req.text.trim().to_owned();
        if said.is_empty() {
            return false;
        }
        if crate::ask::is_never_mind(&said) {
            self.emit(UiEvent::Notice("OK, never mind.".into()));
            req.dropped = true;
            self.emit(UiEvent::Status(Status::Idle));
            return true;
        }
        if self.is_own_command(own, &said) {
            return false;
        }
        let end = req.end_ms.unwrap_or_else(now_unix_ms);
        let resolved = match &p.decision.routine {
            // A bare verb: the verb and the answer said together, through
            // the matcher's own rules for that slot (app names: exact,
            // prefix, typo, sound-alike); with the app in front named when
            // the words alone name nothing.
            None => self.compose(&p.text, &said, end),
            Some(id) => self.fill(&p, id, &said),
        };
        match resolved {
            Some((text, decisions)) => {
                req.text = text;
                self.capture.set_text(Some(req.text.clone()));
                self.process(req, decisions);
            }
            None if p.retries == 0 => {
                let q = format!("I didn't find \"{said}\". {}", p.question);
                req.asked = true;
                req.fail_once(crate::outcome::NEEDS_SLOT, || format!("needs {}", p.slot));
                req.ask = Some(crate::ask::PendingAsk {
                    asked_at: Instant::now(),
                    cancel: req.cancel.clone(),
                    retries: 1,
                    ..p
                });
                self.emit(UiEvent::Ask(q));
            }
            None => {
                self.emit(UiEvent::Notice(format!(
                    "I didn't find \"{said}\" either: question dropped"
                )));
                req.fail(crate::outcome::NO_MATCH, "no match");
            }
        }
        true
    }

    /// True when the words are a command of their own: they fire a routine
    /// whose verb they say ("open slack"), or ask for a slot of their own.
    fn is_own_command(&self, own: &[Decision], said: &str) -> bool {
        let words = crate::ask::words(said);
        let has = |verb: &str| {
            let v = crate::ask::words(verb);
            !v.is_empty() && format!(" {words} ").contains(&format!(" {v} "))
        };
        own.iter().any(|d| match &d.action {
            Action::Fire => d
                .routine
                .as_ref()
                .and_then(|id| self.routine_by_id(id))
                .is_some_and(|r| r.verb.as_deref().is_some_and(has)),
            Action::Ask { .. } => true,
            Action::Control(_) => true,
            _ => false,
        })
    }

    /// The verb of a bare-verb question and the answer, said together; then
    /// with the app in front named. The first that runs or asks for a
    /// routine's slot.
    fn compose(&mut self, asked: &str, said: &str, end: u64) -> Option<(String, Vec<Decision>)> {
        let mut texts = vec![format!("{} {}", asked.trim(), said)];
        if let Some(front) = self.front.clone() {
            let name = self.matcher.app_display_name(&front);
            texts.push(format!(
                "{} {} in {}",
                asked.trim(),
                said,
                name.to_lowercase()
            ));
        }
        let answer: HashSet<String> = reflex_match::normalize::normalize(said)
            .into_iter()
            .collect();
        for text in texts {
            let Ok(mut ds) = self.matcher.on_typed(&text, end) else {
                continue;
            };
            // The answer fills the slot asked for, and no other: a text
            // slot made only of the answer's words ("message" + "maria
            // garcia" read as person "maria", text "garcia") is emptied, so
            // it is asked for in turn.
            for d in ds.iter_mut().filter(|d| d.routine.is_some()) {
                let over: Vec<String> = d
                    .slots
                    .iter()
                    .filter(|(_, v)| match v {
                        SlotValue::Text(t) => {
                            let w = reflex_match::normalize::normalize(t);
                            !w.is_empty() && w.iter().all(|x| answer.contains(x))
                        }
                        SlotValue::Entity(_) => false,
                    })
                    .map(|(k, _)| k.clone())
                    .collect();
                if over.is_empty() {
                    continue;
                }
                for k in &over {
                    d.slots.remove(k);
                }
                if matches!(d.action, Action::Fire) {
                    d.action = Action::Ask {
                        slot: over[0].clone(),
                        heard: None,
                        candidates: Vec::new(),
                    };
                }
            }
            let usable = ds.iter().any(|d| {
                d.routine.is_some() && matches!(d.action, Action::Fire | Action::Ask { .. })
            });
            if usable {
                return Some((text, ds));
            }
        }
        None
    }

    /// The asked slot of a known routine, filled from the answer: one of
    /// the offered candidates (by name, or "yes" for the only one), a cached
    /// entity of the slot's kind, an installed app, or the words themselves
    /// for a text slot. Then the routine runs, or asks for its next empty
    /// slot.
    fn fill(
        &mut self,
        p: &crate::ask::PendingAsk,
        id: &RoutineId,
        said: &str,
    ) -> Option<(String, Vec<Decision>)> {
        let routine = self.routine_by_id(id)?;
        let spec = routine.slots.get(p.slot.as_str())?;
        let words = crate::ask::words(said);
        let named = |e: &Entity| crate::ask::words(&e.name) == words;
        let value = if let Some(e) = p.candidates.iter().find(|e| named(e)) {
            SlotValue::Entity(e.clone())
        } else if crate::ask::is_yes(said) && p.candidates.len() == 1 {
            SlotValue::Entity(p.candidates[0].clone())
        } else {
            match spec.ty {
                reflex_types::SlotType::String => SlotValue::Text(said.to_owned()),
                reflex_types::SlotType::App => {
                    let apps = self.parts.loader.installed_apps();
                    let exact: Vec<_> = apps
                        .iter()
                        .filter(|a| crate::ask::words(&a.name) == words)
                        .collect();
                    let prefix: Vec<_> = apps
                        .iter()
                        .filter(|a| crate::ask::words(&a.name).starts_with(&words))
                        .collect();
                    match (exact.as_slice(), prefix.as_slice()) {
                        ([a], _) | ([], [a]) => SlotValue::Text(a.bundle_id.clone()),
                        _ => return None,
                    }
                }
                ty => {
                    let found = self
                        .store
                        .find_entities(said, spec.app.as_ref(), Some(ty))
                        .ok()?;
                    let exact: Vec<&Entity> = found.iter().filter(|e| named(e)).collect();
                    let one = match (exact.as_slice(), found.as_slice()) {
                        ([e], _) => *e,
                        ([], [e]) => e,
                        _ => return None,
                    };
                    SlotValue::Entity(one.clone())
                }
            }
        };
        let mut slots = p.decision.slots.clone();
        slots.insert(p.slot.clone(), value);
        let mut d = p.decision.clone();
        let next = routine
            .slots
            .iter()
            .find(|(name, _)| !slots.contains_key(name.as_str()))
            .map(|(name, _)| name.clone());
        d.action = match next {
            Some(slot) => Action::Ask {
                slot,
                heard: None,
                candidates: Vec::new(),
            },
            None => Action::Fire,
        };
        d.slots = slots;
        Some((p.text.clone(), vec![d]))
    }

    // ----- Practice mode -----

    /// The utterance number of the practice press being transcribed.
    fn practice_press(&self) -> Option<u64> {
        self.practice.as_ref().and_then(|p| p.press)
    }

    fn discard_press(&self) {
        if let Some(d) = &self.parts.discard_press {
            d();
        }
    }

    fn set_keep_label(&self, label: Option<String>) {
        if let Some(k) = &self.parts.keep_label {
            k(label);
        }
    }

    fn practice_start(&mut self) {
        self.pending_ask = None;
        let misheard = self
            .parts
            .practice_misheard
            .as_ref()
            .map(|f| f())
            .unwrap_or_default();
        let recent = self
            .parts
            .activations
            .as_ref()
            .map(|a| a.recent_bundles())
            .unwrap_or_default();
        let list =
            crate::practice::phrase_list(self.matcher.tier1().routines(), &misheard, &recent);
        self.practice_begin(list);
    }

    /// Practice over the short spoken commands, five times each, shuffled.
    fn practice_short(&mut self) {
        self.pending_ask = None;
        let list = crate::practice::short_list(&reflex_store::short_commands(), now_unix_ms());
        self.practice_begin(list);
    }

    fn practice_begin(&mut self, list: Vec<String>) {
        let practice = crate::practice::Practice::new(list);
        let state = practice.state();
        if practice.finished() {
            self.emit(UiEvent::Notice("nothing to practice yet".into()));
            self.practice = None;
        } else {
            self.practice = Some(practice);
            self.practice_phrases(true);
        }
        self.emit(UiEvent::Practice(state));
    }

    fn practice_skip(&mut self) {
        let Some(p) = self.practice.as_mut() else {
            return;
        };
        if p.press.is_some() {
            // A press is being transcribed: it is that phrase's take.
            return;
        }
        p.skip();
        let state = p.state();
        if p.finished() {
            self.end_practice();
        }
        self.emit(UiEvent::Practice(state));
    }

    fn practice_stop(&mut self) {
        let Some(p) = self.practice.take() else {
            return;
        };
        if p.press.is_some() {
            // A take cut short by stopping practice: not kept.
            if let Some(t) = &self.parts.transcriber {
                t.stop();
            }
            self.discard_press();
        }
        self.set_keep_label(None);
        self.practice_phrases(false);
        self.emit(UiEvent::Practice(p.stopped()));
        self.emit(UiEvent::Status(Status::Idle));
    }

    fn end_practice(&mut self) {
        self.practice = None;
        self.set_keep_label(None);
        self.practice_phrases(false);
    }

    /// A press during practice: the transcriber listens and the press is
    /// kept with the phrase as its label. Nothing else starts: no request,
    /// no preparation, no front-app read.
    fn practice_down(&mut self) {
        if self.current.is_some() || self.practice_press().is_some() {
            return;
        }
        let Some(phrase) = self
            .practice
            .as_ref()
            .and_then(|p| p.phrase().map(str::to_owned))
        else {
            return;
        };
        let Some(transcriber) = self.parts.transcriber.clone() else {
            self.emit(UiEvent::Notice(
                "speech is not wired yet: practice needs the talk key".into(),
            ));
            return;
        };
        self.set_keep_label(Some(phrase));
        self.utterances += 1;
        let n = self.utterances;
        match transcriber.start() {
            Ok(rx) => {
                if let Some(tx) = self.input_tx.clone() {
                    std::thread::spawn(move || {
                        for ev in rx {
                            if tx.send(Input::Transcript(ev)).is_err() {
                                return;
                            }
                        }
                        let _ = tx.send(Input::TranscriptClosed(n));
                    });
                }
                if let Some(p) = self.practice.as_mut() {
                    p.press = Some(n);
                }
                self.emit(UiEvent::Status(Status::Listening));
            }
            Err(e) => {
                self.emit(UiEvent::Status(Status::Failed(format!("speech: {e}"))));
            }
        }
    }

    fn practice_up(&mut self) {
        if let Some(t) = &self.parts.transcriber {
            t.stop();
        }
        self.emit(UiEvent::Status(Status::Working));
    }

    fn practice_cancel(&mut self) {
        if let Some(t) = &self.parts.transcriber {
            t.stop();
        }
        // The take is dropped: its audio is not kept.
        self.discard_press();
        if let Some(p) = self.practice.as_mut() {
            p.press = None;
        }
        self.emit(UiEvent::Notice(
            "talk key used in a shortcut: take dropped".into(),
        ));
        self.emit(UiEvent::Status(Status::Idle));
    }

    /// One transcript event of a practice press: shown, never matched.
    fn practice_event(&mut self, ev: reflex_types::TranscriptEvent) {
        match ev.update {
            TranscriptUpdate::Partial(t) => self.emit(UiEvent::Partial(t)),
            TranscriptUpdate::Final { text: t, .. } => self.practice_take(Some(t)),
            TranscriptUpdate::EndOfUtterance | TranscriptUpdate::Heard(_) => {}
        }
    }

    /// The take of the current phrase ended: on to the next one.
    fn practice_take(&mut self, heard: Option<String>) {
        let Some(p) = self.practice.as_mut() else {
            return;
        };
        let right = match (&heard, p.phrase()) {
            (Some(h), Some(phrase)) => {
                crate::practice::same_words(h, phrase).then(|| phrase.to_owned())
            }
            _ => None,
        };
        p.take(heard);
        let state = p.state();
        let finished = p.finished();
        // A take heard right is an exemplar of its phrase.
        if let Some(phrase) = right {
            let outcome = reflex_voice::exemplars::PressOutcome {
                practice_heard_right: true,
                ..Default::default()
            };
            self.learn_sound(&phrase, outcome);
        }
        if finished {
            self.end_practice();
        }
        self.emit(UiEvent::Practice(state));
        self.emit(UiEvent::Status(Status::Idle));
    }

    /// Adds the sound of the press just finished as an exemplar of
    /// `command`, when sound matching is on and `command` is a short
    /// command (at most `reflex_store::SHORT_COMMAND_WORDS` words). The
    /// vectors come a little after the final: waited for off the session's
    /// thread. Vectors only, never audio.
    fn learn_sound(&self, command: &str, outcome: reflex_voice::exemplars::PressOutcome) {
        let words = command.split_whitespace().count();
        if self.parts.no_learn
            || !self.bank.enabled()
            || words == 0
            || words > reflex_store::SHORT_COMMAND_WORDS
        {
            return;
        }
        let bank = self.bank.clone();
        let command = command.to_owned();
        let press = self.next_id;
        if let Some(wait) = self.parts.sound_wait.clone() {
            std::thread::spawn(move || {
                if let Some(sound) = wait(Duration::from_millis(500)) {
                    bank.learn(&command, &sound, outcome, press);
                }
            });
        } else if let Some(sound) = self
            .parts
            .transcriber
            .as_ref()
            .and_then(|t| t.last_utterance_sound())
        {
            bank.learn(&command, &sound, outcome, press);
        }
    }

    /// Keeps a finished request for the planner's short memory, with its
    /// target app: only when step planning is allowed in that app now
    /// (`fallback.plan_apps`; no app known: not kept). What is kept: a
    /// routine with slots by its trigger as written (`send {message} to
    /// {contact}`), never the values said for them; anything else by its
    /// words as recorded (on-screen names put back as heard); and the
    /// outcome kind. Not a replay, a control ("undo that") or a press with
    /// no words.
    fn remember(&mut self, req: &Request, record: &reflex_types::RequestRecord) {
        if !self.parts.plan_context.memory
            || self.parts.no_learn
            || req.replay
            || req.remote
            || req.dropped
            || req.nothing_heard
        {
            return;
        }
        let Some(app) = record
            .app
            .clone()
            .or_else(|| self.parts.source.frontmost().ok())
        else {
            return;
        };
        let bundle = self.store.app_map(&app).ok().flatten().map(|m| m.bundle_id);
        if !crate::fallback::plan_allowed(&self.parts.plan_apps, Some(&app), bundle.as_deref()) {
            return;
        }
        let slotted = req.intents.iter().any(|i| !i.slots.is_empty())
            || record
                .routine
                .as_ref()
                .and_then(|id| self.routine_by_id(id))
                .is_some_and(|r| !r.slots.is_empty());
        let text = if slotted {
            // The routine's own words, never the values said for its slots.
            let Some(trigger) = record
                .routine
                .as_ref()
                .and_then(|id| self.routine_by_id(id))
                .and_then(|r| r.triggers.first().cloned())
            else {
                return;
            };
            trigger
        } else {
            record.request.clone()
        };
        let outcome = match record.outcome.as_deref() {
            Some(k) => k,
            None if record.ok && record.dry_run => crate::outcome::DRY_RUN,
            None if record.ok => crate::outcome::DONE,
            None => crate::outcome::ENGINE_ERROR,
        };
        let Some(outcome) = reflex_types::outcome::ALL
            .iter()
            .find(|k| **k == outcome)
            .copied()
        else {
            return;
        };
        while self.memory.len() >= reflex_plan::DEFAULT_MEMORY_LEN {
            self.memory.pop_front();
        }
        self.memory.push_back(MemoryEntry {
            app,
            bundle,
            text,
            outcome,
        });
    }

    /// The short memory as the planner may see it now: the entries whose
    /// app is still on `fallback.plan_apps`, oldest first.
    fn allowed_memory(&self) -> reflex_plan::ShortMemory {
        let mut m = reflex_plan::ShortMemory::default();
        for e in &self.memory {
            if crate::fallback::plan_allowed(
                &self.parts.plan_apps,
                Some(&e.app),
                e.bundle.as_deref(),
            ) {
                m.push(&e.text, e.outcome);
            }
        }
        m
    }

    /// The planner's short memory as kept, oldest first: `request ->
    /// outcome` (before the filter of [`Self::allowed_memory`]).
    pub fn plan_memory(&self) -> Vec<String> {
        self.memory
            .iter()
            .map(|e| format!("{} -> {}", e.text, e.outcome))
            .collect()
    }

    /// Applies a setting from the Settings window, between requests.
    fn apply_setting(&mut self, s: crate::settings::SessionSetting) {
        use crate::settings::SessionSetting;
        match s {
            SessionSetting::Instructions(i) => self.parts.plan_context.instructions = i,
            SessionSetting::PickAutoRun(on) => self.parts.pick_auto_run = on,
            SessionSetting::OcrLocate(on) => {
                if on && !self.parts.ocr_locate {
                    self.parts.ocr.warm_in_background();
                }
                self.parts.ocr_locate = on;
            }
            SessionSetting::PlanMemory(on) => {
                self.parts.plan_context.memory = on;
                if !on {
                    self.memory.clear();
                }
            }
            SessionSetting::Menus(on) => {
                if self.parts.menus.enabled == on {
                    return;
                }
                self.parts.menus.enabled = on;
                // The matcher takes or drops the menu routines.
                if let Err(e) = self.install(self.store.clone()) {
                    self.emit(UiEvent::Notice(format!("menus: {e}")));
                }
                self.scan_in_background();
            }
            SessionSetting::ShowCursor(on) => {
                if self.parts.pointer.enabled == on {
                    return;
                }
                self.parts.pointer.enabled = on;
                self.exec = build_executor(
                    &self.parts,
                    self.mode,
                    &self.capture,
                    &self.scope,
                    (&self.events, &self.pointer),
                );
            }
            SessionSetting::Learn(on) => self.parts.learn.enabled = on && !self.parts.no_learn,
            SessionSetting::ShowMe(on) => {
                if self.parts.show_me == on {
                    return;
                }
                self.parts.show_me = on;
                self.exec = build_executor(
                    &self.parts,
                    self.mode,
                    &self.capture,
                    &self.scope,
                    (&self.events, &self.pointer),
                );
            }
            SessionSetting::ActEarly(on) => self.parts.early.enabled = on,
            SessionSetting::SoundMatch(on) => {
                self.parts.press.sound_match = on;
                self.bank.set_enabled(on);
            }
            SessionSetting::Tier2(on) => self.set_tier2(on),
            SessionSetting::Speed(speed) => {
                if self.parts.speed == speed {
                    return;
                }
                self.parts.speed = speed;
                self.exec = build_executor(
                    &self.parts,
                    self.mode,
                    &self.capture,
                    &self.scope,
                    (&self.events, &self.pointer),
                );
            }
            SessionSetting::Background(on) => {
                if self.parts.background_mode == on {
                    return;
                }
                self.parts.background_mode = on;
                let mode = live_mode(self.mode, on);
                if mode != self.mode {
                    self.mode = mode;
                    self.exec = build_executor(
                        &self.parts,
                        mode,
                        &self.capture,
                        &self.scope,
                        (&self.events, &self.pointer),
                    );
                }
            }
            SessionSetting::Countdown(ms) => {
                if let Some(v) = self.parts.vocab.as_mut() {
                    v.confirm_countdown_ms = ms;
                }
            }
            SessionSetting::Fallback(f) => {
                // Every holder of the old fallback stops: the spoken-forms
                // job, and a warm connection being opened. A pick or a plan
                // runs only inside a request, and this applies between
                // requests, so none is in flight.
                self.vocab.stop_job.store(true, Ordering::SeqCst);
                self.vocab.stop_job = Arc::new(AtomicBool::new(false));
                self.connect_cancel.cancel();
                self.connect_cancel = CancelToken::new();
                self.connected = Arc::new(AtomicBool::new(false));
                self.connecting = None;
                self.parts.planner = f.planner;
                self.parts.picker = f.picker;
                self.parts.parallel_spend = f.parallel_spend;
                self.parts.warm = f.warm;
                self.parts.plan_apps = f.plan_apps;
                self.parts.plan_stats = f.plan_stats;
                self.parts.learn.source = f.learn;
                if let Some(v) = self.parts.vocab.as_mut() {
                    v.planner = f.vocab_planner;
                    v.forms = f.forms;
                }
                if self.vocab.on {
                    self.start_forms_job();
                }
                // The new planner's connection, ahead of the next request.
                self.warm();
            }
        }
    }

    /// True when menu routines are in use.
    pub fn menus_enabled(&self) -> bool {
        self.parts.menus.enabled
    }

    fn set_mode(&mut self, mode: ExecMode) {
        if self.current.is_some() {
            self.emit(UiEvent::Notice(
                "the mode changes when the request in progress ends".into(),
            ));
        }
        let mode = live_mode(mode, self.parts.background_mode);
        self.mode = mode;
        self.pending_ask = None;
        self.exec = build_executor(
            &self.parts,
            mode,
            &self.capture,
            &self.scope,
            (&self.events, &self.pointer),
        );
        self.emit(UiEvent::Mode(mode));
    }

    fn reload(&mut self) {
        let loaded = match self.parts.loader.load() {
            Ok(l) => l,
            Err(e) => {
                self.emit(UiEvent::Notice(format!("reload failed: {e}")));
                return;
            }
        };
        // Apps found on demand are gone from a fresh load.
        self.found_names.clear();
        match self.install(loaded.store) {
            Ok(()) => {
                self.found.clear();
                self.summary = loaded.summary;
                self.emit(UiEvent::Notice(format!(
                    "routes reloaded: {} routines ({} active), {} skipped files",
                    self.summary.routines,
                    self.summary.active,
                    self.summary.skipped.len()
                )));
            }
            Err(e) => self.emit(UiEvent::Notice(format!("reload failed: {e}"))),
        }
    }

    /// Puts a store's routines in use: the load hook, a new matcher, the
    /// vocabulary index rebuilt. The one path for a reload and for an app
    /// found on demand.
    fn install(&mut self, store: Arc<dyn Store>) -> Result<(), String> {
        if let Some(on_load) = &self.parts.on_load {
            on_load(store.as_ref(), &self.parts.loader.installed_apps());
        }
        let correction = self
            .vocab
            .on
            .then(|| Arc::new(Vocabulary::build(Vec::new())));
        let m = build_matcher(
            &store,
            self.parts.candidates.as_ref(),
            correction,
            self.parts.menus.enabled,
            self.decider.as_ref().filter(|_| self.tier2_on),
        )
        .map_err(|e| e.to_string())?;
        self.matcher = m;
        self.matcher.set_frontmost_app(self.front.clone());
        for (name, bundle) in &self.found_names {
            self.matcher.add_app_name(name, &[bundle]);
        }
        self.vocab.version = None;
        self.enable_correction();
        self.store = store;
        self.refresh_learned();
        Ok(())
    }

    fn refresh_learned(&mut self) {
        self.learned = self
            .parts
            .loader
            .learned_phrases()
            .unwrap_or_default()
            .into_iter()
            .map(|p| (p.phrase, p.routine))
            .collect();
        self.publish_phrases();
    }

    /// Gives the recognizer the command phrases of the routines in use
    /// (after every load, reload, menu scan and learned phrase). Logs the
    /// count, never the phrases. Sent from a background thread: the
    /// session never waits on the recognizer.
    fn publish_phrases(&self) {
        if let Some(front) = &self.parts.front_phrases {
            let maps = self.store.app_maps().unwrap_or_default();
            front.set_table(crate::front::FrontTable::build(
                self.matcher.tier1().routines(),
                &maps,
                self.learned.iter(),
            ));
        }
        let Some(sink) = self.parts.phrases.clone() else {
            return;
        };
        let started = Instant::now();
        let list = command_phrases(self.matcher.tier1().routines(), self.learned.iter());
        eprintln!(
            "phrases: {} for the recognizer (built in {} ms)",
            list.len(),
            started.elapsed().as_millis()
        );
        std::thread::spawn(move || sink(list));
    }

    /// The countdown of a prompt the session asks itself; 0 lets the
    /// confirmer use the configured one.
    fn own_countdown_ms(&self) -> u64 {
        self.parts
            .vocab
            .as_ref()
            .map_or(0, |v| v.confirm_countdown_ms)
    }

    /// "Open X" where tier 1 knows no X: looks the app up (once per
    /// request, only for a final or typed request in an open phrasing).
    /// One app the store verifies and can open: the routine that opens it
    /// runs directly, as if tier 1 had matched it (gate, dry run, records;
    /// "Found X" first when the app was not known before), and the query
    /// is remembered for the next time. Several: the user is asked for the
    /// full name. Only outside the app folders, refused or no routine: no
    /// match, nothing launched. `false` when nothing was found or this is
    /// not an open request: the caller goes on (fallback or no match).
    /// A window command for the front app or a named one
    /// ([`crate::window`]): runs the store's global window routine on that
    /// app's front window. A named app that does not run is told, never
    /// opened. `false`: not a window command, or no such routine.
    fn try_window(&mut self, req: &mut Request, d: &Decision) -> bool {
        if !matches!(d.stage, Stage::Final | Stage::Typed) {
            return false;
        }
        let mut apps: Vec<(String, String)> = self
            .parts
            .loader
            .installed_apps()
            .into_iter()
            .map(|a| (a.name, a.bundle_id))
            .collect();
        apps.extend(self.found_names.iter().cloned());
        let names = self.matcher.app_names();
        let bundle_of = |said: &str| -> Option<String> {
            apps.iter()
                .find(|(name, bundle)| {
                    name.trim().eq_ignore_ascii_case(said)
                        || names.names(bundle).iter().any(|n| n == said)
                })
                .map(|(_, bundle)| bundle.clone())
        };
        let Some(cmd) = crate::window::parse(&req.text, &|w| bundle_of(w).is_some()) else {
            return false;
        };
        let id = RoutineId::from(cmd.op.routine());
        if self.matcher.tier1().routine(&id).is_none() {
            return false;
        }
        let app = match &cmd.app {
            Some(said) => match bundle_of(said) {
                Some(b) => Some(AppId::from(b)),
                None => return false,
            },
            None => self.parts.source.frontmost().ok(),
        };
        let name = app.as_ref().map_or_else(
            || "the app".to_owned(),
            |a| self.matcher.app_display_name(a),
        );
        if cmd.app.is_some() {
            if let Some(a) = &app {
                if !matches!(self.parts.source.running(a), Ok(true)) {
                    let line = format!("{name} is not open.");
                    self.emit(UiEvent::Notice(line.clone()));
                    req.fail(crate::outcome::APP_UNREACHABLE, line);
                    return true;
                }
            }
        }
        req.say_as = Some(cmd.op.sentence(&name));
        req.run_app = app;
        let mut run = d.clone();
        run.action = Action::Fire;
        run.routine = Some(id.clone());
        run.slots = SlotValues::new();
        run.route = None;
        run.explanation = "a window command".into();
        self.fire(req, &run, &id, &SlotValues::new());
        req.run_app = None;
        true
    }

    fn try_lookup(&mut self, req: &mut Request, d: &Decision) -> bool {
        use reflex_store::{AppLookup, FoundAppAdded};
        if req.looked_up || !matches!(d.stage, Stage::Final | Stage::Typed) {
            return false;
        }
        let Some(query) = crate::lookup::open_query(&req.text) else {
            return false;
        };
        // A routine fits the words (a shadow one, say "show the folders in
        // apple notes"): the request names a thing in an app, not an app
        // to look up.
        if self.strict_hit(&req.text) {
            return false;
        }
        if let Some(id) = self.found.get(&query).cloned() {
            if self.matcher.tier1().routine(&id).is_some() {
                req.looked_up = true;
                self.run_found(req, d, &id);
                return true;
            }
            self.found.remove(&query);
        }
        let Some(finder) = self.parts.app_finder.clone() else {
            return false;
        };
        req.looked_up = true;
        // Off the session's thread, so Esc twice and cancel still count
        // while the system index answers (up to a few seconds).
        let (tx, rx) = std::sync::mpsc::channel();
        let q = query.clone();
        std::thread::spawn(move || {
            let _ = tx.send(finder.find(&q));
        });
        let started = std::time::Instant::now();
        let mut told = false;
        let found = loop {
            if self.stop_requested(req) {
                req.stopped = true;
                return true;
            }
            if !told && started.elapsed() >= LOOKING_NOTICE_AFTER {
                told = true;
                self.emit(UiEvent::Notice(format!("Looking for {query}…")));
            }
            match rx.recv_timeout(Duration::from_millis(20)) {
                Ok(f) => break f,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return false,
            }
        };
        let names = |apps: &[reflex_store::InstalledApp]| {
            apps.iter()
                .take(reflex_store::MAX_LOOKUP_RESULTS)
                .map(|a| a.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        };
        match found {
            AppLookup::None => false,
            AppLookup::Many(apps) => {
                self.emit(UiEvent::Ask(format!(
                    "Several apps match: {}. Say the full name.",
                    names(&apps)
                )));
                req.fail(crate::outcome::NEEDS_SLOT, "several apps match");
                true
            }
            AppLookup::Elsewhere(apps) => {
                // Never opened: a bundle outside the app folders may be a
                // look-alike. Names only, never where it is.
                self.emit(UiEvent::Notice(format!(
                    "Found {} outside Applications. Open it yourself or move it to Applications.",
                    names(&apps)
                )));
                req.fail(crate::outcome::NO_MATCH, "no match");
                true
            }
            AppLookup::One(app) => {
                let id = match self.parts.loader.add_found_app(&app) {
                    Ok(FoundAppAdded::Opens(id)) => id,
                    Ok(FoundAppAdded::NoRoutine) => {
                        req.fail(crate::outcome::NO_MATCH, "no match");
                        return true;
                    }
                    // The reason may name a path: a fixed line instead.
                    Ok(FoundAppAdded::Refused(_)) => {
                        self.emit(UiEvent::Notice(format!("Could not verify {}", app.name)));
                        req.fail(crate::outcome::NO_MATCH, "no match");
                        return true;
                    }
                    Err(_) => {
                        req.fail(crate::outcome::NO_MATCH, "no match");
                        return true;
                    }
                };
                // Known already under a longer name: its sentence says
                // enough ("Open Zorblax Beta").
                let known = self.matcher.tier1().routine(&id).is_some();
                // Its exact display name in every sentence, from now until
                // the next reload ("Open Zorblax (Beta)").
                self.found_names
                    .retain(|(_, b)| !b.eq_ignore_ascii_case(&app.bundle_id));
                self.found_names
                    .push((app.name.clone(), app.bundle_id.clone()));
                if known {
                    self.matcher.add_app_name(&app.name, &[&app.bundle_id]);
                } else {
                    if self.install(self.store.clone()).is_err() {
                        req.fail(crate::outcome::NO_MATCH, "no match");
                        return true;
                    }
                    self.emit(UiEvent::Notice(format!("Found {}", app.name)));
                }
                self.run_found(req, d, &id);
                self.remember_found(req, query, &id);
                true
            }
        }
    }

    /// Remembers what a lookup resolved. In real mode, after a run that
    /// reached its goal, the wording becomes a learned phrase of the routine
    /// (origin `app_lookup`, through [`Session::learn_durably`]), so it
    /// matches at tier 1 from now on, across restarts. In dry run, or when
    /// nothing may be stored, the session keeps it in memory until the next
    /// reload. A failed run teaches nothing.
    fn remember_found(&mut self, req: &mut Request, query: String, id: &RoutineId) {
        if self.mode == ExecMode::DryRun {
            self.found.insert(query, id.clone());
            return;
        }
        if req.failure.is_some() || req.stopped || req.runs == 0 {
            return;
        }
        let learned = self.learn_durably(req, id, reflex_types::PhraseOrigin::AppLookup, |text| {
            Some(phrase_of(text))
        });
        if learned.is_none() {
            self.found.insert(query, id.clone());
        }
    }

    /// The one path to the durable learned-phrase table, for every way a
    /// phrase is learned (app lookup, model pick). The phrase is shaped by
    /// `shape` from the request as it may be recorded ([`storable_text`]):
    /// never from a word read on the screen. Nothing is stored when a
    /// correction of the request may not be stored. Returns the phrase the
    /// store took, after putting it in use; `None` when nothing was stored.
    fn learn_durably(
        &mut self,
        req: &mut Request,
        routine: &RoutineId,
        origin: reflex_types::PhraseOrigin,
        shape: impl FnOnce(&str) -> Option<String>,
    ) -> Option<String> {
        if self.parts.no_learn {
            return None;
        }
        let phrase = shape(&storable_text(req)?)?;
        let lp = reflex_types::LearnedPhrase {
            phrase: phrase.clone(),
            routine: routine.clone(),
            origin,
            template: true,
            successes: 1,
            failures: 0,
            last_used_unix_ms: now_unix_ms(),
        };
        match self.parts.loader.learn_phrase(&lp) {
            Ok(reflex_store::Learned::Added | reflex_store::Learned::Updated) => {
                req.phrase = Some(phrase.clone());
                self.install(self.store.clone()).ok()?;
                Some(phrase)
            }
            Ok(reflex_store::Learned::Refused(_)) | Err(_) => None,
        }
    }

    /// The model picks one of the existing routines (D38): only for a final
    /// or typed request nothing matched, once per request, when a picker is
    /// configured. Offered: active, reversible routines with no declared
    /// risk, no quit step and no irreversible verb, never one the user
    /// declined for the same wording this session; at most
    /// [`crate::pick::MAX_ROUTINE_OPTIONS`], ranked by shared words.
    /// `false`: nothing was picked (or it failed), and the caller goes on
    /// as for no match.
    fn try_pick(&mut self, req: &mut Request, d: &Decision) -> bool {
        if req.picked || early_hold(req) || !matches!(d.stage, Stage::Final | Stage::Typed) {
            return false;
        }
        if self.parts.picker.is_none() {
            return false;
        }
        req.picked = true;
        let Some(ask) = self.pick_options(req) else {
            return false;
        };
        let pending = self.send_pick(req, ask);
        match self.await_pick(req, &pending) {
            PickWait::Answer(answer) => self.settle_pick(req, d, &pending, answer),
            PickWait::Stopped => true,
            PickWait::Lost => false,
        }
    }

    /// What one pick sends: the picker, the words as heard, their phrase
    /// and the routines offered. `None` without a picker or with nothing
    /// to offer. Sends nothing.
    fn pick_options(&self, req: &Request) -> Option<PickAsk> {
        let picker = self.parts.picker.clone()?;
        // Sent: the words as heard. A corrected transcript may hold a term
        // read from the screen or the stored vocabulary: never that form.
        let sent = req
            .corrected
            .as_ref()
            .filter(|c| !c.corrections.is_empty())
            .map_or_else(|| req.text.clone(), |c| c.raw.clone());
        let wording = phrase_of(&sent);
        let tier1 = self.matcher.tier1();
        let routines: Vec<Routine> = tier1
            .routines()
            .filter(|r| {
                crate::pick::offerable(r)
                    && (crate::menus::first_use_only(r) || !tier1.irreversible(&r.id))
                    && !self.declined.contains(&(wording.clone(), r.id.clone()))
            })
            .cloned()
            .collect();
        if routines.is_empty() {
            return None;
        }
        // Menu routines: only those of the app in question, after the
        // other routines that share a word with the request.
        let app = self.named_app(&req.text).or_else(|| self.frontmost());
        let (menus, routines): (Vec<Routine>, Vec<Routine>) = routines
            .into_iter()
            .partition(crate::menus::is_menu_routine);
        let menus: Vec<Routine> = match &app {
            Some(app) => menus
                .into_iter()
                // Static commands only: an item with no shortcut may be
                // user content (a history entry, a window, a recent
                // file), never sent to the model.
                .filter(|r| {
                    crate::menus::is_menu_routine_of(r, app.as_str())
                        && crate::menus::has_shortcut(r)
                })
                .collect(),
            None => Vec::new(),
        };
        let options =
            crate::pick::options_with_menus(&sent, &routines, &menus, self.matcher.app_names());
        Some(PickAsk {
            picker,
            sent,
            wording,
            options,
        })
    }

    /// Sends the pick, off the session's thread: Esc twice and cancel
    /// still count while the model answers. The request's cancel stops it.
    fn send_pick(&self, req: &Request, ask: PickAsk) -> PendingPick {
        self.emit(UiEvent::Notice("Thinking…".into()));
        // The planner may follow: its connection is warmed meanwhile.
        if self.parts.planner.is_some() && self.plan_allowed_for(req) {
            self.warm_provider(req.cancel.clone());
        }
        let (tx, rx) = std::sync::mpsc::channel();
        {
            let (picker, sent, options, cancel) = (
                ask.picker.clone(),
                ask.sent.clone(),
                ask.options.clone(),
                req.cancel.clone(),
            );
            std::thread::spawn(move || {
                let _ = tx.send(picker.pick(&sent, &options, &cancel));
            });
        }
        PendingPick {
            rx,
            options: ask.options,
            wording: ask.wording,
        }
    }

    /// Waits for the pick's answer; a stop request stops it.
    fn await_pick(&self, req: &mut Request, pending: &PendingPick) -> PickWait {
        loop {
            if self.stop_requested(req) {
                req.cancel.cancel();
                req.stopped = true;
                return PickWait::Stopped;
            }
            match pending.rx.recv_timeout(Duration::from_millis(20)) {
                Ok(a) => {
                    req.timing.pick.get_or_insert_with(Instant::now);
                    return PickWait::Answer(a);
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return PickWait::Lost,
            }
        }
    }

    /// The pick's answer, as for a pick asked alone: `true` when it ended
    /// the request (run, asked, declined, stopped, over budget), `false`
    /// when the request goes on as for no match.
    fn settle_pick(
        &mut self,
        req: &mut Request,
        d: &Decision,
        pending: &PendingPick,
        answer: Result<reflex_plan::pick::RoutinePick, reflex_plan::pick::PickError>,
    ) -> bool {
        use crate::pick::Picked;
        match crate::pick::classify(answer) {
            Picked::Cancelled => {
                req.stopped = true;
                true
            }
            Picked::Budget(line) => {
                self.emit(UiEvent::Notice(line.into()));
                req.fail(crate::outcome::NO_MATCH, line);
                true
            }
            Picked::Failed(why) => {
                self.emit(UiEvent::Notice(format!("could not ask the model: {why}")));
                false
            }
            Picked::Nothing => false,
            // Only an offered routine: whatever the picker says beyond the
            // list counts as nothing.
            Picked::Routine(p)
                if !pending
                    .options
                    .iter()
                    .any(|o| Some(&o.id) == p.routine.as_ref()) =>
            {
                false
            }
            Picked::Routine(p) => self.offer_pick(req, d, &pending.wording, p),
        }
    }

    /// Asks "Did you mean: <sentence>?" (always, before and besides
    /// anything the gate asks later), then runs the routine through the
    /// normal path with the picked slots, tier `plan`. A run that reached
    /// its goal in real mode teaches the wording as a learned phrase.
    ///
    /// With step planning allowed in the app in front, a pick that leaves
    /// words out, or that would ask only whether it does what was said
    /// ([`crate::pick::AsksFirst::plannable`]), is not offered: `false`,
    /// and the request goes to the planner.
    fn offer_pick(
        &mut self,
        req: &mut Request,
        d: &Decision,
        wording: &str,
        p: reflex_plan::pick::RoutinePick,
    ) -> bool {
        let Offered {
            id,
            routine,
            slots,
            sentence,
            left_out,
            unasked,
        } = match self.pick_route(req, &p) {
            PickRoute::NotOffered => return false,
            PickRoute::Planned(line) => {
                self.emit(UiEvent::Step(line));
                return false;
            }
            PickRoute::Offer(o) => *o,
        };
        req.tier = Tier::Plan;
        let auto = self.parts.pick_auto_run && left_out.is_empty() && unasked.is_ok();
        let question = format!("Did you mean: {sentence}?");
        let decision = reflex_types::GateDecision {
            verdict: reflex_types::Verdict::Confirm,
            reasons: vec!["a model suggested this routine".into()],
            countdown_ms: self.own_countdown_ms(),
        };
        if auto {
            // The run that follows shows the usual intended line.
            self.emit(UiEvent::Notice(format!("Understood as: {sentence}")));
        } else if !self.parts.confirmer.confirm(&question, &decision) {
            self.declined.insert((wording.to_owned(), id.clone()));
            self.emit(UiEvent::Step(format!("{question} not confirmed")));
            req.fail(
                crate::outcome::PICK_DECLINED,
                "suggestion declined, nothing sent",
            );
            return true;
        }
        let mut picked = d.clone();
        picked.tier = Tier::Plan;
        picked.action = Action::Fire;
        picked.routine = Some(id.clone());
        picked.slots = slots.clone();
        picked.route = None;
        picked.explanation = if auto {
            "picked by the model, safe to run without asking".into()
        } else {
            "picked by the model, confirmed by the user".into()
        };
        let failed_before = req.failure.is_some();
        self.fire(req, &picked, &id, &slots);
        let reached = !failed_before && req.failure.is_none() && !req.stopped && req.runs > 0;
        if reached && self.mode != ExecMode::DryRun && left_out.is_empty() {
            self.learn_pick(req, &slots, &routine);
        }
        true
    }

    /// What [`Session::offer_pick`] does with a pick, decided without
    /// asking, running or showing anything: not offered, given to the
    /// planner (with the line saying why), or offered.
    fn pick_route(&self, req: &Request, p: &reflex_plan::pick::RoutinePick) -> PickRoute {
        let Some(id) = p.routine.clone() else {
            return PickRoute::NotOffered;
        };
        let tier1 = self.matcher.tier1();
        let Some(routine) = tier1.routine(&id).cloned() else {
            return PickRoute::NotOffered;
        };
        if !crate::pick::offerable(&routine)
            || (!crate::menus::first_use_only(&routine) && tier1.irreversible(&id))
        {
            return PickRoute::NotOffered;
        }
        let Some(slots) = self.picked_slots(&routine, &p.slots) else {
            return PickRoute::NotOffered;
        };
        let sentence =
            crate::everyday::sentence(&routine, &slots, self.matcher.app_names(), &req.text);
        // The words of the request the pick leaves out: a pick that drops
        // what carries the meaning never runs unasked and is never learned.
        let left_out = crate::pick::uncovered(
            &req.text,
            &routine,
            &sentence,
            &p.slots,
            self.matcher.app_names(),
        );
        if !left_out.is_empty() && self.parts.planner.is_some() && self.plan_allowed_for(req) {
            // Step planning can do the whole request: the pick was a hint.
            return PickRoute::Planned(format!(
                "the suggested routine leaves out \u{201c}{}\u{201d}: working out the steps instead",
                left_out.join(" ")
            ));
        }
        let unasked = {
            let installed = self.parts.loader.installed_apps();
            let known = |b: &str| {
                installed
                    .iter()
                    .any(|a| a.bundle_id.eq_ignore_ascii_case(b))
            };
            crate::pick::auto_run(
                &routine,
                tier1.irreversible(&id),
                self.parts.gate.as_ref(),
                &p.slots,
                &req.text,
                &known,
            )
        };
        if let Err(why) = &unasked {
            if why.plannable() && self.parts.planner.is_some() && self.plan_allowed_for(req) {
                // The question would only be whether the pick does what was
                // said: step planning does what was said, each step gated.
                return PickRoute::Planned(format!(
                    "\u{201c}{sentence}\u{201d} would need a yes: working out the steps instead"
                ));
            }
        }
        PickRoute::Offer(Box::new(Offered {
            id,
            routine,
            slots,
            sentence,
            left_out,
            unasked,
        }))
    }

    /// True when step planning may run in the app the plan would start in
    /// ([`Session::plan_start_app`], `fallback.plan_apps`), as
    /// [`Session::fallback`] checks it.
    fn plan_allowed_for(&self, req: &Request) -> bool {
        let app = self.plan_start_app(req);
        self.plan_allowed_in(app.as_ref())
    }

    fn plan_allowed_in(&self, app: Option<&AppId>) -> bool {
        let app_map = app.and_then(|a| self.store.app_map(a).ok().flatten());
        crate::fallback::plan_allowed(
            &self.parts.plan_apps,
            app,
            app_map.as_ref().map(|m| m.bundle_id.as_str()),
        )
    }

    /// The app a plan starts in: the first app the request names, by its
    /// name as installed, when step planning is allowed there and it is
    /// not the app in front ("open notes, then …" with the Finder in
    /// front starts in Notes); otherwise the app in front.
    fn plan_start_app(&self, req: &Request) -> Option<AppId> {
        let front = self.parts.source.frontmost().ok();
        let front_bundle = front.as_ref().map(|f| {
            self.store
                .app_map(f)
                .ok()
                .flatten()
                .map_or_else(|| f.as_str().to_owned(), |m| m.bundle_id)
        });
        let allowed = |b: &str| self.plan_allowed_in(Some(&AppId::from(b)));
        let named =
            crate::fallback::request_app(&req.text, &self.parts.loader.installed_apps(), &allowed)
                .map(AppId::from)
                .filter(|a| {
                    !front_bundle
                        .as_deref()
                        .is_some_and(|f| f.eq_ignore_ascii_case(a.as_str()))
                });
        named.or(front)
    }

    /// The picked slot values as tier 1 would have filled them: a trigger
    /// of the routine is written out with the values and matched again, so
    /// entity resolution, `accept` thresholds and the secure flag apply as
    /// for any tier 1 match. `None` when no trigger takes the values or the
    /// match is not complete and confident.
    fn picked_slots(
        &self,
        routine: &Routine,
        values: &std::collections::BTreeMap<String, String>,
    ) -> Option<SlotValues> {
        if routine.slots.is_empty() {
            return Some(SlotValues::new());
        }
        routine.triggers.iter().find_map(|t| {
            let text = fill_trigger(t, values)?;
            let r = self.matcher.tier1().match_text(&text).ok()?;
            match r.outcome {
                reflex_match::Tier1Outcome::Match(m) if m.routine == routine.id && m.complete() => {
                    Some(m.slots)
                }
                _ => None,
            }
        })
    }

    /// Learns the wording of an accepted pick that reached its goal: slot
    /// values replaced by `{name}` (`reflex_store::templated`); nothing
    /// when a value cannot be replaced or the request may not be stored
    /// ([`Session::learn_durably`]). The store may refuse it (a trigger
    /// already, an irreversible routine): then nothing is said.
    fn learn_pick(&mut self, req: &mut Request, slots: &SlotValues, routine: &Routine) {
        let learned = self.learn_durably(
            req,
            &routine.id,
            reflex_types::PhraseOrigin::ModelChoice,
            |text| reflex_store::templated(text, slots, routine),
        );
        if let Some(phrase) = learned {
            self.emit(UiEvent::Notice(format!(
                "Learned: \u{201c}{phrase}\u{201d}"
            )));
        }
    }

    /// Counts a real tier 1 run that came through a learned phrase. A
    /// phrase the store drops (more failures than successes) leaves the
    /// matcher at once.
    fn count_phrase(&mut self, req: &mut Request, routine: &Routine, slots: &SlotValues, ok: bool) {
        if self.parts.no_learn {
            return;
        }
        let Some(key) = reflex_store::templated(&req.text, slots, routine) else {
            return;
        };
        if self.learned.get(&key) != Some(&routine.id) {
            return;
        }
        match self.parts.loader.record_phrase_result(&key, ok) {
            Ok(reflex_store::PhraseResult::Recorded(_)) => req.phrase = Some(key),
            Ok(reflex_store::PhraseResult::Deleted(_)) => {
                self.emit(UiEvent::Notice(format!(
                    "Forgot \u{201c}{key}\u{201d}: it failed more often than it worked"
                )));
                let _ = self.install(self.store.clone());
            }
            Ok(reflex_store::PhraseResult::Unknown) | Err(_) => {}
        }
    }

    /// A request tier 1 did not match, in an app whose menus were never
    /// read (or were read for another version): reads them now, puts the
    /// routines in use and matches the request again, once, before the
    /// model pick. The app is the one the request names ("… in <app>"),
    /// when it runs, else the frontmost app; never Reflex. "Reading <App>'s
    /// menus…" shows only when the scan takes more than
    /// [`crate::menus::NOTICE_AFTER`]. `false`: nothing was scanned (or the
    /// scan failed), and the caller goes on.
    fn try_menus(&mut self, req: &mut Request, d: &Decision) -> bool {
        if !self.parts.menus.enabled
            || req.menus_tried
            || !matches!(d.stage, Stage::Final | Stage::Typed)
        {
            return false;
        }
        req.menus_tried = true;
        let app = match self.named_app(&req.text) {
            Some(app) => {
                if !matches!(self.parts.source.running(&app), Ok(true)) {
                    return false;
                }
                app
            }
            None => match self.frontmost() {
                Some(app) => app,
                None => return false,
            },
        };
        let scanner = self.menu_scanner.clone();
        if !scanner.needs_scan(&app) {
            return false;
        }
        // Off the session's thread, so Esc twice and cancel still count.
        let (tx, rx) = std::sync::mpsc::channel();
        {
            let app = app.clone();
            std::thread::spawn(move || {
                let _ = tx.send(scanner.scan_if_needed(&app));
            });
        }
        let started = std::time::Instant::now();
        let mut told = false;
        let scanned = loop {
            if self.stop_requested(req) {
                req.stopped = true;
                return true;
            }
            if !told && started.elapsed() >= crate::menus::NOTICE_AFTER {
                told = true;
                let name = self.menu_scanner.installed(&app).name;
                self.emit(UiEvent::Notice(format!("Reading {name}'s menus\u{2026}")));
            }
            match rx.recv_timeout(Duration::from_millis(10)) {
                Ok(s) => break s,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return false,
            }
        };
        if matches!(scanned, Some(Err(_))) {
            return false;
        }
        self.menus_pending.store(false, Ordering::SeqCst);
        if self.install(self.store.clone()).is_err() {
            return false;
        }
        let end = req.end_ms.unwrap_or_else(now_unix_ms);
        match self.matcher.on_typed(&req.text.clone(), end) {
            Ok(mut decisions) => {
                // The request's correction goes with the new decisions, as
                // the matcher attaches it to a final transcript's: the
                // guard still asks, refuses a screen term as an
                // irreversible target, and gives the planner the words as
                // heard.
                if let Some(c) = req.corrected.clone().filter(|c| !c.corrections.is_empty()) {
                    for d in &mut decisions {
                        let irreversible = d
                            .routine
                            .as_ref()
                            .is_some_and(|r| self.matcher.tier1().irreversible(r));
                        d.confirm_correction = !c.confirm.is_empty() || irreversible;
                        d.correction = Some(c.clone());
                    }
                }
                self.process(req, decisions);
                true
            }
            Err(_) => false,
        }
    }

    /// The frontmost app, when it can be told.
    fn frontmost(&self) -> Option<AppId> {
        self.parts.source.frontmost().ok()
    }

    /// The request ended (any outcome): no pointer is sent after this, and
    /// one shown is hidden. Under the observer's lock, so a late hint never
    /// follows the hide.
    fn end_pointer(&self) {
        let cell = &self.pointer;
        let Ok(st) = cell.lock() else {
            return;
        };
        // The hints of this run still on the dispatcher thread arrive
        // first, so none is dropped as late.
        let behind = |_: &mut PointerState| {
            cell.seen.load(Ordering::SeqCst) < cell.framed.load(Ordering::SeqCst)
        };
        let Ok((mut st, _)) = cell.arrived.wait_timeout_while(st, HINT_SETTLE, behind) else {
            return;
        };
        // A frame found too late for its hint is not waited for again.
        cell.seen
            .store(cell.framed.load(Ordering::SeqCst), Ordering::SeqCst);
        let (shown, annotated) = (st.shown, st.annotated);
        *st = PointerState::default();
        if annotated {
            self.emit(UiEvent::AnnotateClear);
        }
        if shown {
            self.emit(UiEvent::PointerHide);
        }
    }

    /// Show-me, before a live run of `routine`: the route's step count for
    /// the annotations, and its first menu command as a path (no position:
    /// nothing points at the menu bar).
    fn show_me_before(&self, routine: &Routine, order: Option<&[usize]>) {
        if !self.parts.show_me || self.mode == ExecMode::DryRun {
            return;
        }
        let first = order.and_then(|o| o.first().copied()).unwrap_or(0);
        let Some(route) = routine.routes.get(first).or(routine.routes.first()) else {
            return;
        };
        let steps = route.steps();
        let is_menu = crate::menus::is_menu_routine(routine);
        // A menu routine read from the app's menus: its full path, as
        // stored with the scan ("View", "Zoom In"); else its item title.
        let stored = is_menu
            .then(|| self.parts.loader.menu_item_path(&routine.id))
            .flatten()
            .filter(|p| !p.is_empty());
        let menu = steps
            .iter()
            .enumerate()
            .find_map(|(i, s)| menu_path_of(&s.action, is_menu).map(|p| (i, p)))
            .or_else(|| {
                // A menu routine run by its shortcut: the item it stands
                // for, at the shortcut's step.
                let path = routine
                    .routes
                    .iter()
                    .flat_map(|r| r.steps())
                    .find_map(|s| menu_path_of(&s.action, is_menu))?;
                is_menu.then(|| (steps.len().saturating_sub(1), path))
            })
            .map(|(i, path)| (i, stored.clone().unwrap_or(path)));
        let Ok(mut st) = self.pointer.lock() else {
            return;
        };
        st.total = steps.len();
        st.step = 0;
        if let Some((i, path)) = menu {
            st.annotated = true;
            self.emit(UiEvent::AnnotateMenu {
                path,
                step: i + 1,
                total: steps.len(),
            });
        }
    }

    /// Tells the front-app phrases which app is in front (see
    /// [`crate::front`]); returns at once.
    fn note_front(&self, app: Option<&AppId>) {
        if let Some(f) = &self.parts.front_phrases {
            f.set_front(app.map(AppId::as_str));
        }
    }

    /// Notes the version of `app` with the store when it differs from the
    /// one handled last (one read of its `Info.plist`). When the routines
    /// it holds back change, the matcher is rebuilt at once, before
    /// anything is matched or run: a routine checked on an older version
    /// never fires.
    ///
    /// The version counts as handled only once the store noted it and the
    /// rebuild (when one is needed) succeeded. Until then the app is
    /// [`Session::unchecked`]: `Err` with the line for the user, its
    /// routines are refused, and the next call tries again.
    fn note_version(&mut self, app: &AppId) -> Result<(), String> {
        let Some((bundle, version)) = self.menu_scanner.current_version(app) else {
            return Ok(());
        };
        let key = bundle.trim().to_lowercase();
        if self.versions_noted.get(&key) == Some(&version) && !self.unchecked.contains_key(&key) {
            return Ok(());
        }
        let change = match self.menu_scanner.note_version(&bundle, &version) {
            Ok(Some(change)) => change,
            // This loader keeps no versions: nothing to hold back.
            Ok(None) => return Ok(()),
            Err(_) => {
                self.unchecked.insert(key, app.clone());
                return Err(self.unchecked_line(app));
            }
        };
        let before: HashSet<RoutineId> = self
            .updated
            .iter()
            .filter(|(_, a)| *a == app)
            .map(|(id, _)| id.clone())
            .collect();
        let now: HashSet<RoutineId> = change.unverified.iter().map(|(id, _)| id.clone()).collect();
        // A failed rebuild left the matcher as it was: rebuild again even
        // when the held-back set looks the same.
        if before != now || self.unchecked.contains_key(&key) {
            if self.install(self.store.clone()).is_err() {
                self.unchecked.insert(key, app.clone());
                return Err(self.unchecked_line(app));
            }
            self.updated.retain(|_, a| a != app);
            for id in now {
                self.updated.insert(id, app.clone());
            }
        }
        self.unchecked.remove(&key);
        self.versions_noted.insert(key, version);
        Ok(())
    }

    /// The line of a request refused because its app's new version could
    /// not be handled.
    fn unchecked_line(&self, app: &AppId) -> String {
        format!(
            "{} was updated and its commands could not be checked again; nothing sent, try again",
            self.matcher.app_display_name(app)
        )
    }

    /// Before a routine runs: the version of the app it is for, in front
    /// or not (a background app is never noted at `begin`). `Err` with the
    /// line when the routine must not run: the version could not be
    /// handled, or the routine is held back since its app was updated.
    fn check_version_before_run(&mut self, id: &RoutineId) -> Result<(), String> {
        let Some(app) = self
            .matcher
            .tier1()
            .routine(id)
            .and_then(|r| r.valid_for.as_ref().map(|v| v.app.clone()))
        else {
            return Ok(());
        };
        self.note_version(&app)?;
        // Held back now: the matcher was rebuilt with it as shadow, so
        // the decision came from before the rebuild.
        let held = self.updated.contains_key(id)
            && self
                .matcher
                .tier1()
                .routine(id)
                .is_none_or(|r| r.status != reflex_types::Status::Active);
        if held {
            return Err(updated_line(&self.matcher.app_display_name(&app)));
        }
        Ok(())
    }

    /// Answers a request that asks rather than acts, from what the
    /// session knows (see [`crate::reply`]): a spoken `reply`, nothing
    /// matched or run. False for any other request.
    /// `text` with a nickname or a category word standing for its app (see
    /// [`crate::prefs`]); as said when nothing applies, and for a
    /// preference command itself.
    fn with_preferences(&self, text: &str) -> String {
        if crate::prefs::command(text).is_some() {
            return text.to_owned();
        }
        let installed = self.parts.loader.installed_apps();
        let name_of = |bundle: &str| {
            installed
                .iter()
                .find(|a| a.bundle_id.eq_ignore_ascii_case(bundle))
                .map(|a| a.name.clone())
        };
        self.prefs
            .rewrite(text, &name_of)
            .unwrap_or_else(|| text.to_owned())
    }

    /// A transcript event with [`Session::with_preferences`] applied to its
    /// words.
    fn event_with_preferences(
        &self,
        mut ev: reflex_types::TranscriptEvent,
    ) -> reflex_types::TranscriptEvent {
        if self.prefs.nicknames.is_empty() && self.prefs.defaults.is_empty() {
            return ev;
        }
        match &mut ev.update {
            TranscriptUpdate::Partial(t) | TranscriptUpdate::Final { text: t, .. } => {
                *t = self.with_preferences(t);
            }
            TranscriptUpdate::EndOfUtterance | TranscriptUpdate::Heard(_) => {}
        }
        ev
    }

    /// The installed app `said` names, as its bundle id.
    fn installed_bundle(&self, said: &str) -> Option<String> {
        let said = said.trim();
        let installed = self.parts.loader.installed_apps();
        let plain = |n: &str| {
            n.to_lowercase()
                .trim_start_matches("apple ")
                .trim_end_matches(" app")
                .trim()
                .to_owned()
        };
        let want = plain(said);
        if let Some(a) = installed
            .iter()
            .find(|a| plain(&a.name) == want || a.bundle_id.eq_ignore_ascii_case(said))
        {
            return Some(a.bundle_id.clone());
        }
        let id = self.app_named_by(said)?;
        installed
            .iter()
            .find(|a| a.bundle_id.eq_ignore_ascii_case(id.as_str()))
            .map(|a| a.bundle_id.clone())
    }

    /// The display name of an installed app's bundle id.
    fn bundle_name(&self, bundle: &str) -> String {
        self.parts
            .loader
            .installed_apps()
            .iter()
            .find(|a| a.bundle_id.eq_ignore_ascii_case(bundle))
            .map(|a| a.name.clone())
            .unwrap_or_else(|| {
                self.matcher
                    .app_display_name(&AppId::from(bundle.to_owned()))
            })
    }

    /// "remember that …", "forget that …", "what do you remember": handled
    /// here, with no model (see [`crate::prefs`]). A request from the
    /// engine socket neither changes nor lists them. True when it was one.
    fn try_preference(&mut self, req: &mut Request, said: &str) -> bool {
        use crate::prefs::{command, statement, Command, Statement};
        let Some(cmd) = command(said) else {
            return false;
        };
        if req.remote {
            self.reply(req, REMOTE_PREFERENCES_REFUSED.to_owned());
            req.fail(crate::outcome::REFUSED_BY_GATE, REMOTE_PREFERENCES_REFUSED);
            return true;
        }
        if self.parts.no_learn && !matches!(cmd, Command::List) {
            self.reply(req, NO_LEARN_PREFERENCES.to_owned());
            req.fail(crate::outcome::REFUSED_BY_GATE, NO_LEARN_PREFERENCES);
            return true;
        }
        let mut prefs = self.prefs.clone();
        let line = match cmd {
            Command::List => {
                let line = prefs.listing(&|b| self.bundle_name(b));
                self.reply(req, line);
                return true;
            }
            Command::ForgetAll => {
                if prefs.is_empty() {
                    "There was nothing to forget.".to_owned()
                } else {
                    prefs = crate::prefs::Preferences::default();
                    "Forgotten: everything you asked me to remember.".to_owned()
                }
            }
            Command::Forget(what) => {
                if prefs.forget(&what, &|a| self.installed_bundle(a)) {
                    format!("Forgotten: \u{201c}{what}\u{201d}.")
                } else {
                    format!("I don't remember \u{201c}{what}\u{201d}.")
                }
            }
            Command::Remember(what) => match statement(&what) {
                Statement::Nickname { nickname, app } => match self.installed_bundle(&app) {
                    Some(b) if prefs.set_nickname(&nickname, &b) => format!(
                        "OK: \u{201c}{nickname}\u{201d} means {}.",
                        self.bundle_name(&b)
                    ),
                    Some(_) => "I keep enough nicknames already; forget one first.".to_owned(),
                    None => {
                        self.reply(
                            req,
                            format!("I can't find an app called {app}, so nothing was remembered."),
                        );
                        return true;
                    }
                },
                Statement::Default { category, app } => match self.installed_bundle(&app) {
                    Some(b) => {
                        prefs.set_default(category, &b);
                        format!(
                            "OK: your {} app is {}.",
                            category.key(),
                            self.bundle_name(&b)
                        )
                    }
                    None => {
                        self.reply(
                            req,
                            format!("I can't find an app called {app}, so nothing was remembered."),
                        );
                        return true;
                    }
                },
                Statement::Note(n) => {
                    if prefs.add_note(&n) {
                        format!("OK, I'll remember: \u{201c}{n}\u{201d}.")
                    } else {
                        "I keep enough of those already; forget one first.".to_owned()
                    }
                }
            },
        };
        if prefs != self.prefs {
            if let Some(path) = self.parts.preferences.path.clone() {
                if let Err(e) = prefs.save(&path) {
                    self.reply(req, format!("I couldn't save that ({e}); nothing changed."));
                    req.fail(crate::outcome::ENGINE_ERROR, "preferences not saved");
                    return true;
                }
            }
            self.prefs = prefs;
        }
        self.reply(req, line);
        true
    }

    /// A reply, not an action.
    fn reply(&mut self, req: &mut Request, text: String) {
        self.replies += 1;
        self.emit(UiEvent::Reply {
            id: self.replies,
            text,
            speak: true,
        });
        req.replied = true;
    }

    fn try_reply(&mut self, req: &mut Request) -> bool {
        use crate::reply::{self, Ask};
        let Some(ask) = reply::ask_of(&req.text) else {
            return false;
        };
        let front = self.front.clone();
        let front_name = front.as_ref().map(|a| self.matcher.app_display_name(a));
        let text = match ask {
            Ask::Abilities => {
                let sentences: Vec<String> = front
                    .as_ref()
                    .map(|app| {
                        self.matcher
                            .tier1()
                            .routines()
                            .filter(|r| r.status == reflex_types::Status::Active)
                            .filter(|r| r.valid_for.as_ref().is_some_and(|v| &v.app == app))
                            .filter(|r| !crate::menus::is_menu_routine(r))
                            .map(|r| {
                                crate::everyday::sentence(
                                    r,
                                    &SlotValues::default(),
                                    self.matcher.app_names(),
                                    "",
                                )
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                reply::abilities(front_name.as_deref(), &sentences)
            }
            Ask::LastAction => reply::last_action(self.last_done.as_deref()),
            Ask::Time => reply::time(match &self.parts.local_time {
                Some(f) => f(),
                None => reply::local_time(),
            }),
            Ask::FrontApp => reply::front_app(front_name.as_deref()),
            Ask::Spend => reply::spend(self.parts.spend.as_ref().and_then(|f| f())),
        };
        self.replies += 1;
        self.emit(UiEvent::Reply {
            id: self.replies,
            text,
            speak: true,
        });
        req.replied = true;
        true
    }

    // ----- "Draw around …" (D55) -----

    /// True when these words are decided at the final by
    /// [`Session::try_locate`]: a locate command, or any words while its
    /// "Which one?" waits.
    fn is_locate_words(&self, text: &str) -> bool {
        crate::locate::parse_locate(text).is_some()
            || crate::shapes::parse_drawing(text).is_some()
            || self.locate_ask.as_ref().is_some_and(LocateAsk::live)
    }

    /// Takes the loop held round an element away, if one is.
    fn clear_circle(&mut self) {
        if let Some(f) = self.follow.take() {
            if f.stop() {
                self.emit(UiEvent::CircleClear);
            }
        }
        let shapes = std::mem::take(&mut self.shape_follows);
        let mut live = false;
        for f in shapes {
            live |= f.stop();
        }
        if live {
            self.emit(UiEvent::ShapeClear(None));
        }
    }

    /// The user closed the drawings with their X: stop following them.
    /// The shell already took them away, so nothing is sent.
    fn drawings_closed(&mut self) {
        if let Some(f) = self.follow.take() {
            f.stop();
        }
        for f in std::mem::take(&mut self.shape_follows) {
            f.stop();
        }
    }

    /// A locate request ("draw around the send button", "where is the
    /// search field", "draw around my next meeting in my calendar"), or
    /// the answer to its "Which one?": handled here, before the matcher,
    /// and never sent to the fallback. True when it was.
    fn try_locate(&mut self, req: &mut Request) -> bool {
        use crate::locate::{parse_locate, pick_answer};
        if req.remote {
            // Another program never reads the screen through a drawing: no
            // tree is read, nothing is drawn, and the user's "Which one?"
            // is neither answered nor lost.
            let drawing = crate::shapes::parse_drawing(&req.text).is_some()
                || parse_locate(&req.text).is_some();
            if drawing {
                self.locate_reply(
                    req,
                    None,
                    REMOTE_DRAWING_REFUSED.to_owned(),
                    crate::outcome::REFUSED_BY_GATE,
                );
            }
            return drawing;
        }
        // A command first: a drawing or locate phrasing with no explicit
        // drawing or "where" word ("label …", "number …", "show me …") is
        // left to the matcher when a routine, a menu routine or a learned
        // phrase fits the words (active or shadow).
        let explicit = crate::locate::explicit_form(&req.text);
        if let Some(drawing) = crate::shapes::parse_drawing(&req.text) {
            if explicit || !self.strict_hit(&req.text) {
                self.locate_ask = None;
                self.draw_shapes(req, drawing);
                return true;
            }
            return false;
        }
        let parsed = parse_locate(&req.text);
        // "show me X": a locate request only when no command fits and X is
        // not a part of the view a command shows ("show me the sidebar").
        let soft = parsed.is_some() && crate::locate::soft_opening(&req.text);
        let parsed = parsed.filter(|p| {
            explicit || !(self.strict_hit(&req.text) || (soft && crate::locate::names_view(p)))
        });
        if let Some(ask) = self.locate_ask.take().filter(LocateAsk::live) {
            if parsed.is_none() {
                if crate::ask::is_never_mind(&req.text) {
                    self.emit(UiEvent::Notice("OK, never mind.".into()));
                    req.dropped = true;
                    return true;
                }
                if let Some(i) = pick_answer(&req.text, &ask.candidates) {
                    let request = ask.request.for_label(&ask.candidates[i]);
                    let pin = ask.pins.get(i).cloned();
                    self.locate_in(req, request, ask.app, ask.named, pin, false);
                    return true;
                }
                // Not an answer: a request of its own.
                return false;
            }
        }
        let Some(request) = parsed else {
            return false;
        };
        let request = self.refine_locate(request);
        let named = request.app.as_deref().and_then(|a| self.app_named_by(a));
        let (request, app, named) = match named {
            Some(app) => (request, Some(app), true),
            // Not an app this Mac knows: words of the description ("the
            // photo in the email").
            None if request.app.is_some() => (request.app_as_place(), self.front.clone(), false),
            None => (request, self.front.clone(), false),
        };
        let Some(app) = app else {
            self.locate_reply(
                req,
                None,
                "No app is in front.".into(),
                crate::outcome::APP_UNREACHABLE,
            );
            return true;
        };
        // A soft "show me X" that finds nothing goes on as a request
        // (the picker, the planner) instead of ending in "I can't find".
        self.locate_in(req, request, app, named, None, soft)
    }

    /// True when a routine (active or shadow, a menu routine included) or
    /// a learned phrase fits `text` at tier 1 with confidence (a weak,
    /// below-threshold match does not count): then a phrasing that could be
    /// a locate or drawing request is a command.
    fn strict_hit(&self, text: &str) -> bool {
        if self
            .learned
            .get(&phrase_of(text))
            .is_some_and(|id| self.matcher.tier1().routine(id).is_some())
        {
            return true;
        }
        let Ok(r) = self.matcher.tier1().match_text(text) else {
            return false;
        };
        !r.shadow.is_empty()
            || matches!(
                r.outcome,
                reflex_match::Tier1Outcome::Match(_) | reflex_match::Tier1Outcome::Ambiguous(_)
            )
    }

    /// A locate description without words that name nothing on screen: an
    /// app said right before a list item ("my latest Slack message") is
    /// the app to search, and the name of the app in front (or its first
    /// words, "T3" for "T3 Code") is dropped.
    fn refine_locate(&self, request: crate::locate::LocateRequest) -> crate::locate::LocateRequest {
        use crate::locate::names_app_start;
        let mut request = request;
        if request.app.is_none() {
            for (start, end) in request.app_spans() {
                let said = request.words[start..end].join(" ");
                let front = self.front.as_ref().filter(|f| {
                    let names = self.matcher.app_names();
                    names_app_start(&said, &names.display(f.as_str()))
                        || names
                            .names(f.as_str())
                            .iter()
                            .any(|n| names_app_start(&said, n))
                });
                if front.is_some() || self.app_named_by(&said).is_some() {
                    request = request.with_app_span(start, end);
                    if front.is_some() {
                        // The app in front by its first words: no app part.
                        request.app = None;
                    }
                    break;
                }
            }
        }
        if let Some(front) = &self.front {
            let names = self.matcher.app_names();
            let mut all = vec![names.display(front.as_str())];
            all.extend(names.names(front.as_str()));
            for n in all {
                request = request.drop_name(&n);
            }
        }
        request
    }

    /// The reader of a locate request: deeper limits when set.
    fn locate_source(&self) -> Arc<dyn AxSource> {
        self.parts
            .draw
            .source
            .clone()
            .unwrap_or_else(|| self.parts.source.clone())
    }

    /// The app `said` names (normalized words, `calendar`): the app in
    /// front, an installed or found app, or the app of a routine, by any
    /// of its names.
    fn app_named_by(&self, said: &str) -> Option<AppId> {
        use crate::locate::names_app;
        let names = self.matcher.app_names();
        let fits = |id: &str| {
            names_app(said, id)
                || names_app(said, &names.display(id))
                || names.names(id).iter().any(|n| names_app(said, n))
        };
        if let Some(front) = self.front.as_ref().filter(|f| fits(f.as_str())) {
            return Some(front.clone());
        }
        let installed = self.parts.loader.installed_apps();
        if let Some(a) = installed
            .iter()
            .find(|a| names_app(said, &a.name) || names_app(said, &a.bundle_id))
        {
            return Some(AppId::from(a.bundle_id.clone()));
        }
        if let Some((_, bundle)) = self
            .found_names
            .iter()
            .find(|(name, bundle)| names_app(said, name) || names_app(said, bundle))
        {
            return Some(AppId::from(bundle.clone()));
        }
        self.matcher
            .tier1()
            .routines()
            .filter_map(|r| r.valid_for.as_ref().map(|v| v.app.clone()))
            .find(|app| fits(app.as_str()))
    }

    /// Finds the element `request` describes in `app` and draws round it.
    /// `named`: the user named the app, so it may be brought forward.
    /// `pin`: the element an answer to "Which one?" chose (its path and
    /// label), used while it is still there.
    fn locate_in(
        &mut self,
        req: &mut Request,
        request: crate::locate::LocateRequest,
        app: AppId,
        named: bool,
        pin: Option<(Vec<usize>, String)>,
        soft: bool,
    ) -> bool {
        use crate::locate::{find_choices, label_at, LocateOutcome};
        let name = self.matcher.app_display_name(&app);
        req.intents.push(reflex_types::IntentRecord {
            routine: Some(RoutineId::from(crate::draw::LOCATE_ROUTINE)),
            verb: Some(request.verb().to_owned()),
            app: Some(app.clone()),
            ..Default::default()
        });
        let dry = self.mode == ExecMode::DryRun;
        let front = self.front.as_ref() == Some(&app);
        // Named and not in front: it must be open; it is never launched.
        if named && !front {
            let running = match self.parts.source.running(&app) {
                Ok(r) => Some(r),
                Err(_) => self
                    .parts
                    .apps
                    .as_ref()
                    .and_then(|a| a.is_running(&app).ok()),
            };
            if running == Some(false) {
                let line = format!("{name} is not open.");
                self.locate_reply(req, Some(app), line, crate::outcome::APP_UNREACHABLE);
                return true;
            }
        }
        // Brought forward only when named, only live.
        if named && !front && !dry {
            if let Some(apps) = self.parts.apps.clone() {
                if apps.activate(&app).is_err() {
                    let line = format!("{name} did not come to the front.");
                    self.locate_reply(req, Some(app), line, crate::outcome::APP_UNREACHABLE);
                    return true;
                }
            }
        }
        let now = self.parts.draw.now();
        // Frames rank the matches live; a dry run reads none.
        let frames = if dry {
            None
        } else {
            self.parts.pointer.frames.clone()
        };
        let mut attempt = 0;
        let (tree, outcome, paths) = loop {
            let tree = match self.locate_source().snapshot(&app) {
                Ok(t) => t,
                Err(reflex_types::AxError::NotTrusted) => {
                    let line = "Reflex needs the Accessibility permission to find it.".to_owned();
                    self.locate_reply(
                        req,
                        Some(app),
                        line,
                        crate::outcome::PERMISSION_ACCESSIBILITY,
                    );
                    return true;
                }
                Err(_) if attempt == 0 => {
                    let line = format!("{name} is not open.");
                    self.locate_reply(req, Some(app), line, crate::outcome::APP_UNREACHABLE);
                    return true;
                }
                // Gone between two reads: nothing found.
                Err(_) => break (None, LocateOutcome::NotFound, Vec::new()),
            };
            if attempt == 0 && !has_window(&tree) {
                let line = if named {
                    format!("{name} is not open.")
                } else {
                    format!("{name} has no window open.")
                };
                self.locate_reply(req, Some(app), line, crate::outcome::NO_WINDOW);
                return true;
            }
            let (outcome, paths) = match &pin {
                Some((path, label)) if label_at(&tree, path).as_ref() == Some(label) => (
                    LocateOutcome::Found {
                        path: path.clone(),
                        label: label.clone(),
                    },
                    Vec::new(),
                ),
                _ => match &frames {
                    Some(f) => find_choices(&tree, &request, now, f.as_ref()),
                    None => find_choices(&tree, &request, now, &crate::draw::NoFrames),
                },
            };
            // Not there yet: a sheet or a list may still be opening.
            if outcome != LocateOutcome::NotFound
                || attempt >= crate::draw::RETRIES
                || self.stop_requested(req)
            {
                break (Some(tree), outcome, paths);
            }
            attempt += 1;
            (self.parts.draw.sleep)(crate::draw::RETRY_EVERY);
        };
        if self.stop_requested(req) {
            req.stopped = true;
            req.locate = Some(Located {
                app: Some(app),
                outcome: Some(crate::outcome::STOPPED),
                what: None,
            });
            return true;
        }
        match (tree, outcome) {
            (Some(tree), LocateOutcome::Found { path, label }) => {
                self.draw_round(req, &request, app, tree, path, label, dry)
            }
            (tree, LocateOutcome::Ambiguous { candidates }) => {
                let q = which_one(&candidates);
                let pins = match &tree {
                    Some(t) => paths
                        .into_iter()
                        .filter_map(|p| label_at(t, &p).map(|l| (p, l)))
                        .collect(),
                    None => Vec::new(),
                };
                self.locate_ask = Some(LocateAsk {
                    request,
                    app: app.clone(),
                    named,
                    candidates,
                    pins,
                    asked_at: Instant::now(),
                });
                req.fail(crate::outcome::NEEDS_SLOT, "needs which one");
                req.locate = Some(Located {
                    app: Some(app),
                    outcome: Some(crate::outcome::NEEDS_SLOT),
                    what: None,
                });
                self.emit(UiEvent::Ask(q));
            }
            (tree, _) => {
                if let Some(tree) = tree.filter(|_| self.parts.ocr_locate && !dry && !req.remote) {
                    if self.locate_by_text(req, &request, &app, &tree) {
                        return true;
                    }
                }
                if soft {
                    // Not a locate after all: the request goes on.
                    req.intents.pop();
                    return false;
                }
                let line = format!(
                    "I can't find {} in {name}. I looked in {name}'s front window for: {}.",
                    request.spoken.join(" "),
                    request.searched()
                );
                self.locate_reply(req, Some(app), line, crate::outcome::UNLOCATED);
            }
        }
        true
    }

    /// The last resort of a locate request (see [`crate::ocr_locate`]): the
    /// front window's text, recognised on this machine. True when it
    /// answered (drew, or said why it could not); false leaves the usual
    /// "I can't find" to the caller. The overlay's label is the user's own
    /// words: no recognised text leaves this function.
    fn locate_by_text(
        &mut self,
        req: &mut Request,
        request: &crate::locate::LocateRequest,
        app: &AppId,
        tree: &AxTree,
    ) -> bool {
        use crate::ocr_locate::{front_window, look, unsafe_to_capture, Looked};
        if self.parts.ocr.screen.is_none() || request.words.is_empty() {
            return false;
        }
        let Some(frames) = self.parts.pointer.frames.clone() else {
            return false;
        };
        let Some(index) = front_window(tree) else {
            return false;
        };
        let name = self.matcher.app_display_name(app);
        let said = request.spoken.join(" ");
        if unsafe_to_capture(tree) {
            let line = format!(
                "I can't find {said} in {name}, and I don't read the screen while a password field is showing or could be in a part of the window I could not read."
            );
            self.locate_reply(req, Some(app.clone()), line, crate::outcome::UNLOCATED);
            return true;
        }
        let window = frames
            .frame(&reflex_ax::FrameTarget::Path {
                tree,
                path: &[index],
            })
            .ok()
            .flatten()
            .filter(|f| f.w > 0.0 && f.h > 0.0);
        let Some(window) = window else {
            return false;
        };
        let displays = self.parts.draw.displays();
        // Read again right after the capture: a password field that
        // appeared meanwhile, or a read that is now partial, drops the
        // image unread.
        let source = self.locate_source();
        let mut still_safe = || {
            source
                .snapshot(app)
                .is_ok_and(|fresh| !unsafe_to_capture(&fresh))
        };
        match look(
            &self.parts.ocr,
            window,
            &displays,
            &request.words,
            &mut still_safe,
        ) {
            Looked::Found(frame) => {
                self.emit(UiEvent::Intended(said.clone()));
                let hold_ms = self.parts.draw.hold_ms;
                self.emit(UiEvent::Circle {
                    frame: crate::events::CircleFrame::of(frame),
                    label: Some(said.clone()),
                    hold_ms,
                });
                req.locate = Some(Located {
                    app: Some(app.clone()),
                    outcome: None,
                    what: Some(format!("{} {said}", gesture_words(request.gesture))),
                });
                true
            }
            Looked::Several(n) => {
                let line = format!(
                    "I see “{said}” in {n} places in {name}'s window. Say a few more words of it."
                );
                self.locate_reply(req, Some(app.clone()), line, crate::outcome::UNLOCATED);
                true
            }
            Looked::NotFound => {
                let line = format!(
                    "I can't find {said} in {name}: not in its front window, nor in the text on screen."
                );
                self.locate_reply(req, Some(app.clone()), line, crate::outcome::UNLOCATED);
                true
            }
            Looked::NoPermission => {
                let line = format!(
                    "I can't find {said} in {name}. Reading the text on screen needs the Screen Recording permission, which Reflex does not have, so nothing was read."
                );
                self.locate_reply(req, Some(app.clone()), line, crate::outcome::PERMISSION);
                true
            }
            Looked::Unsafe => {
                let line = format!(
                    "I can't find {said} in {name}, and I don't read the screen while a password field is showing or could be in a part of the window I could not read."
                );
                self.locate_reply(req, Some(app.clone()), line, crate::outcome::UNLOCATED);
                true
            }
            Looked::Unavailable | Looked::Failed => false,
        }
    }

    /// Draws round the element found at `path` (live), or says what
    /// would be drawn round (dry run: no frame is read, nothing drawn).
    #[allow(clippy::too_many_arguments)]
    fn draw_round(
        &mut self,
        req: &mut Request,
        request: &crate::locate::LocateRequest,
        app: AppId,
        tree: AxTree,
        path: Vec<usize>,
        label: String,
        dry: bool,
    ) {
        use crate::draw::{Seen, Target};
        let what = format!("{} {label}", gesture_words(request.gesture));
        if dry {
            self.emit(UiEvent::Intended(label));
            req.locate = Some(Located {
                app: Some(app),
                outcome: None,
                what: Some(what),
            });
            return;
        }
        let name = self.matcher.app_display_name(&app);
        let Some(frames) = self.parts.pointer.frames.clone() else {
            let line = format!("I found {label} but can't see where it is.");
            self.locate_reply(req, Some(app), line, crate::outcome::UNLOCATED);
            return;
        };
        let target = Target::new(tree, path);
        let frame = match target.read(frames.as_ref(), &self.parts.draw.displays()) {
            Seen::Visible(f) => f,
            Seen::Hidden => {
                let line = format!("It is in {name} but scrolled out of view.");
                self.locate_reply(req, Some(app), line, crate::outcome::UNLOCATED);
                return;
            }
            Seen::Gone => {
                let line = format!("I found {label} but can't see where it is.");
                self.locate_reply(req, Some(app), line, crate::outcome::UNLOCATED);
                return;
            }
        };
        self.emit(UiEvent::Intended(label.clone()));
        let hold_ms = self.parts.draw.hold_ms;
        self.emit(UiEvent::Circle {
            frame: crate::events::CircleFrame::of(frame),
            label: Some(label),
            hold_ms,
        });
        self.follow = Some(crate::draw::follow(
            target,
            frame,
            crate::draw::FollowParts {
                frames,
                draw: self.parts.draw.clone(),
                events: self.events.clone(),
                cancel: req.cancel.clone(),
                kill: self.parts.kill.clone(),
            },
        ));
        req.locate = Some(Located {
            app: Some(app),
            outcome: None,
            what: Some(what),
        });
    }

    /// Draws the shapes `drawing` asks for (see [`crate::shapes`]): each
    /// target found in the app in front, or the app named (never
    /// launched, brought forward only when named and live), from one read
    /// of it (read again for up to a second while a target is missing).
    /// A dry run reads no frame and draws nothing; it says what it would
    /// draw. Several matches of one target ask which (except "number the
    /// …", which numbers them all).
    fn draw_shapes(&mut self, req: &mut Request, mut drawing: crate::shapes::Drawing) {
        use crate::locate::{find_choices, LocateOutcome};
        drawing.targets = std::mem::take(&mut drawing.targets)
            .into_iter()
            .map(|t| self.refine_locate(t))
            .collect();
        let first = drawing.targets[0].clone();
        let named = first.app.as_deref().and_then(|a| self.app_named_by(a));
        let place = |t: &crate::locate::LocateRequest, named: bool| {
            if !named && t.app.is_some() {
                t.app_as_place()
            } else {
                t.clone()
            }
        };
        let targets: Vec<_> = drawing
            .targets
            .iter()
            .map(|t| place(t, named.is_some()))
            .collect();
        let app = named.clone().or_else(|| self.front.clone());
        let Some(app) = app else {
            self.locate_reply(
                req,
                None,
                "No app is in front.".into(),
                crate::outcome::APP_UNREACHABLE,
            );
            return;
        };
        let name = self.matcher.app_display_name(&app);
        req.intents.push(reflex_types::IntentRecord {
            routine: Some(RoutineId::from(crate::draw::LOCATE_ROUTINE)),
            verb: Some(drawing.verb().to_owned()),
            app: Some(app.clone()),
            ..Default::default()
        });
        let dry = self.mode == ExecMode::DryRun;
        let front = self.front.as_ref() == Some(&app);
        if named.is_some() && !front && !dry {
            let up = self
                .parts
                .apps
                .clone()
                .is_none_or(|apps| apps.activate(&app).is_ok());
            if !up {
                let line = format!("{name} did not come to the front.");
                self.locate_reply(req, Some(app), line, crate::outcome::APP_UNREACHABLE);
                return;
            }
        }
        let now = self.parts.draw.now();
        let frames = if dry {
            None
        } else {
            self.parts.pointer.frames.clone()
        };
        let mut attempt = 0;
        let (tree, found) = loop {
            let tree = match self.locate_source().snapshot(&app) {
                Ok(t) => t,
                Err(reflex_types::AxError::NotTrusted) => {
                    let line = "Reflex needs the Accessibility permission to find it.".to_owned();
                    self.locate_reply(
                        req,
                        Some(app),
                        line,
                        crate::outcome::PERMISSION_ACCESSIBILITY,
                    );
                    return;
                }
                Err(_) => {
                    let line = format!("{name} is not open.");
                    self.locate_reply(req, Some(app), line, crate::outcome::APP_UNREACHABLE);
                    return;
                }
            };
            if !has_window(&tree) {
                let line = format!("{name} has no window open.");
                self.locate_reply(req, Some(app), line, crate::outcome::NO_WINDOW);
                return;
            }
            let found: Vec<(LocateOutcome, Vec<Vec<usize>>)> = targets
                .iter()
                .map(|t| match &frames {
                    Some(f) => find_choices(&tree, t, now, f.as_ref()),
                    None => find_choices(&tree, t, now, &crate::draw::NoFrames),
                })
                .collect();
            let missing = found.iter().any(|(o, _)| *o == LocateOutcome::NotFound);
            if !missing || attempt >= crate::draw::RETRIES || self.stop_requested(req) {
                break (tree, found);
            }
            attempt += 1;
            (self.parts.draw.sleep)(crate::draw::RETRY_EVERY);
        };
        if self.stop_requested(req) {
            req.stopped = true;
            req.locate = Some(Located {
                app: Some(app),
                outcome: Some(crate::outcome::STOPPED),
                what: None,
            });
            return;
        }
        // Each shape's element: its path and label, in order.
        let mut picked: Vec<(Vec<usize>, String)> = Vec::new();
        for (t, (outcome, paths)) in targets.iter().zip(found) {
            match outcome {
                LocateOutcome::Found { path, label } => picked.push((path, label)),
                LocateOutcome::Ambiguous { candidates } if drawing.all => {
                    for (p, l) in paths.into_iter().zip(candidates) {
                        picked.push((p, l));
                    }
                }
                LocateOutcome::Ambiguous { candidates } => {
                    let line = format!(
                        "I see several: {}. Say which one, for example \"the first {}\".",
                        candidates.join(", "),
                        t.spoken.join(" ")
                    );
                    self.locate_reply(req, Some(app), line, crate::outcome::NEEDS_SLOT);
                    return;
                }
                LocateOutcome::NotFound => {
                    let line = format!(
                        "I can't find {} in {name}. I looked in {name}'s front window for: {}.",
                        t.spoken.join(" "),
                        t.searched()
                    );
                    self.locate_reply(req, Some(app), line, crate::outcome::UNLOCATED);
                    return;
                }
            }
        }
        picked.truncate(crate::shapes::MAX_SHAPES);
        let numbered = drawing.numbered() && picked.len() > 1 || drawing.all;
        let what = format!(
            "{} {}",
            drawing.verb(),
            picked
                .iter()
                .map(|(_, l)| l.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        );
        if dry {
            for (_, label) in &picked {
                self.emit(UiEvent::Intended(label.clone()));
            }
            req.locate = Some(Located {
                app: Some(app),
                outcome: None,
                what: Some(what),
            });
            return;
        }
        let Some(frames) = self.parts.pointer.frames.clone() else {
            let line = "I found it but can't see where it is.".to_owned();
            self.locate_reply(req, Some(app), line, crate::outcome::UNLOCATED);
            return;
        };
        let hold_ms = self.parts.draw.hold_ms;
        let mut drawn = 0;
        // Read once for every shape of the request: an arrow stays on the
        // display of its element, whichever display that is.
        let displays = self.parts.draw.displays();
        for (i, (path, label)) in picked.into_iter().enumerate() {
            let target = crate::draw::Target::new(tree.clone(), path);
            let crate::draw::Seen::Visible(frame) = target.read(frames.as_ref(), &displays) else {
                continue;
            };
            let on = |f: reflex_ax::Frame, displays: &[reflex_ax::Frame]| {
                crate::locate::display_of(f, displays).map(crate::events::CircleFrame::of)
            };
            let id = format!("{}-{}", req.id, i + 1);
            let number = numbered.then(|| u32::try_from(i + 1).unwrap_or(u32::MAX));
            let seen = crate::events::CircleFrame::of(frame);
            let kind = drawing.kind;
            let (shape_frame, to) = match kind {
                crate::events::ShapeKind::Arrow => {
                    let (tail, head) = crate::shapes::arrow_at(seen, on(frame, &displays));
                    (tail, Some(head))
                }
                _ => (seen, None),
            };
            let text = match kind {
                crate::events::ShapeKind::Label => drawing.label.clone(),
                _ => Some(label.clone()),
            };
            self.emit(UiEvent::Intended(label));
            self.emit(UiEvent::Shape(crate::events::Shape {
                id: id.clone(),
                kind,
                frame: shape_frame,
                to,
                label: text,
                number,
                hold_ms,
            }));
            let move_id = id.clone();
            let shown_on = displays.clone();
            let on_move: crate::draw::OnMove = Box::new(move |f| {
                let seen = crate::events::CircleFrame::of(f);
                let frame = match kind {
                    crate::events::ShapeKind::Arrow => {
                        crate::shapes::arrow_at(seen, on(f, &shown_on)).0
                    }
                    _ => seen,
                };
                UiEvent::ShapeMove {
                    id: move_id.clone(),
                    frame,
                }
            });
            self.shape_follows.push(crate::draw::follow_with(
                target,
                frame,
                crate::draw::FollowParts {
                    frames: frames.clone(),
                    draw: self.parts.draw.clone(),
                    events: self.events.clone(),
                    cancel: req.cancel.clone(),
                    kill: self.parts.kill.clone(),
                },
                on_move,
                UiEvent::ShapeClear(Some(id)),
            ));
            drawn += 1;
        }
        if drawn == 0 {
            let line = format!("It is in {name} but scrolled out of view.");
            self.locate_reply(req, Some(app), line, crate::outcome::UNLOCATED);
            return;
        }
        req.locate = Some(Located {
            app: Some(app),
            outcome: None,
            what: Some(what),
        });
    }

    /// Ends a locate request with a spoken line (not found, not open):
    /// recorded with `outcome`.
    fn locate_reply(
        &mut self,
        req: &mut Request,
        app: Option<AppId>,
        text: String,
        outcome: &'static str,
    ) {
        self.replies += 1;
        self.emit(UiEvent::Reply {
            id: self.replies,
            text,
            speak: true,
        });
        req.replied = true;
        req.locate = Some(Located {
            app,
            outcome: Some(outcome),
            what: None,
        });
    }

    /// Switches tier 2 on or off between requests: the model is loaded
    /// the first time it is switched on, then the matcher is rebuilt with
    /// or without it. A load or rebuild that fails is said, and nothing
    /// changes.
    fn set_tier2(&mut self, on: bool) {
        if on == self.tier2_on {
            return;
        }
        if on && self.decider.is_none() {
            let Some(load) = self.parts.tier2.load.clone() else {
                self.emit(UiEvent::Notice("tier 2 is not in this build".into()));
                return;
            };
            match load() {
                Ok(model) => self.decider = Some(model),
                Err(e) => {
                    self.emit(UiEvent::Notice(e));
                    return;
                }
            }
        }
        self.tier2_on = on;
        if let Err(e) = self.install(self.store.clone()) {
            self.tier2_on = !on;
            self.emit(UiEvent::Notice(format!("tier 2 not switched: {e}")));
            return;
        }
        self.parts.tier2.enabled = on;
        if !on {
            self.matcher.set_screen_tree(None);
        }
    }

    /// Ends the request with [`updated_line`] when the command it names is
    /// held back because its app was updated: it is not sent to the
    /// fallback either. False otherwise.
    fn refuse_updated(&mut self, req: &mut Request, d: &Decision) -> bool {
        let Some(line) = self.updated_line_for(d) else {
            return false;
        };
        // Checked again now when its menus can be read: the command runs
        // on the new version's scan, or stays held back.
        if self.try_menus(req, d) {
            return true;
        }
        req.fail_once(crate::outcome::NO_MATCH, || line);
        true
    }

    /// [`updated_line`] when a routine the request would have run is held
    /// back because its app was updated.
    fn updated_line_for(&self, d: &Decision) -> Option<String> {
        d.would_have_fired
            .iter()
            .find_map(|h| self.updated.get(&h.routine))
            .map(|app| updated_line(&self.matcher.app_display_name(app)))
    }

    fn practice_phrases(&self, on: bool) {
        if let Some(f) = &self.parts.front_phrases {
            f.set_practice(on);
        }
    }

    /// The app a request names at its end ("… in <app>"), by an installed
    /// or found app's name or bundle id.
    fn named_app(&self, text: &str) -> Option<AppId> {
        let lower = text.trim().to_lowercase();
        let mut apps: Vec<(String, String)> = self
            .parts
            .loader
            .installed_apps()
            .into_iter()
            .map(|a| (a.name, a.bundle_id))
            .collect();
        apps.extend(self.found_names.iter().cloned());
        // Every " in ", overlapping ones too ("zoom in in notes").
        let starts = (0..lower.len())
            .filter(|&i| lower.is_char_boundary(i) && lower[i..].starts_with(" in "));
        starts.into_iter().find_map(|i| {
            let named = lower[i + 4..]
                .trim()
                .trim_end_matches(['.', '!', '?', ','])
                .trim();
            apps.iter()
                .find(|(name, bundle)| {
                    name.trim().eq_ignore_ascii_case(named) || bundle.eq_ignore_ascii_case(named)
                })
                .map(|(_, bundle)| AppId::from(bundle.clone()))
        })
    }

    /// Puts menu routines stored by a background scan in use.
    fn apply_menus(&mut self) {
        if self.menus_pending.swap(false, Ordering::SeqCst) {
            let _ = self.install(self.store.clone());
        }
    }

    /// Reads the frontmost app's menus off the request path when it has no
    /// scan, so the next request in it is already fast (when
    /// [`crate::menus::MenuParts::background`] is on). One at a time.
    fn scan_in_background(&self) {
        if !self.parts.menus.enabled
            || !self.parts.menus.background
            || self.menus_scanning.swap(true, Ordering::SeqCst)
        {
            return;
        }
        let scanner = self.menu_scanner.clone();
        let source = self.parts.source.clone();
        let pending = self.menus_pending.clone();
        let scanning = self.menus_scanning.clone();
        let tx = self.input_tx.clone();
        std::thread::spawn(move || {
            if let Ok(app) = source.frontmost() {
                if let Some(Ok(_)) = scanner.scan_if_needed(&app) {
                    pending.store(true, Ordering::SeqCst);
                    if let Some(tx) = tx {
                        let _ = tx.send(Input::MenusScanned);
                    }
                }
            }
            scanning.store(false, Ordering::SeqCst);
        });
    }

    /// Runs the routine that opens a found app, as if tier 1 had matched it
    /// without slots: the same fire path (sentence, gate, confirmations,
    /// dry run, records), tier 1.
    fn run_found(&mut self, req: &mut Request, d: &Decision, id: &RoutineId) {
        let mut found = d.clone();
        found.tier = Tier::Reflex;
        found.action = Action::Fire;
        found.routine = Some(id.clone());
        found.slots = SlotValues::default();
        found.route = None;
        found.explanation = "opens an app found by name".into();
        req.tier = Tier::Reflex;
        self.fire(req, &found, id, &SlotValues::default());
    }

    fn begin(&mut self, text: &str, voice: bool, inherit: Vec<MCorrected>) -> Request {
        self.next_id += 1;
        // The next request takes a held loop away.
        self.clear_circle();
        // A replacement asked for after the last request ended is for none.
        self.replaced.store(false, Ordering::SeqCst);
        // What is in front now decides which apps' menu commands match
        // without the app's name.
        self.front = self.frontmost();
        // A failure holds the app's routines back; `fire` says so.
        if let Some(app) = self.front.clone() {
            let _ = self.note_version(&app);
        }
        self.fronts.note(self.front.as_ref());
        self.note_front(self.front.as_ref());
        self.matcher.set_frontmost_app(self.front.clone());
        // The front window, for tier 2's questions only: read only while
        // a decider is set, given to the matcher (which redacts it and
        // drops it when the request ends), never kept or logged here.
        let tree = match (&self.front, self.tier2_on) {
            (Some(app), true) => self.parts.source.snapshot(app).ok(),
            _ => None,
        };
        self.matcher.set_screen_tree(tree.as_ref());
        if let Ok(mut st) = self.pointer.lock() {
            *st = PointerState {
                live: true,
                ..PointerState::default()
            };
        }
        // A stop from an earlier request does not carry over.
        self.parts.kill.reset();
        let cancel = self.stop.fresh();
        self.vocab.busy.store(true, Ordering::SeqCst);
        let id = format!("{}-{}", now_unix_ms(), self.next_id);
        let mut inherited = self.vocab.slot_answer.take().unwrap_or_default();
        inherited.extend(inherit);
        inherited.retain(|c| !c.corrections.is_empty());
        self.capture.set_text(None);
        self.capture.set_hidden(hidden_of(&inherited));
        self.capture.take_retries();
        Request {
            id,
            text: text.to_owned(),
            voice,
            utterance: 0,
            end_ms: None,
            prep: None,
            cancel,
            shown: HashSet::new(),
            tier: Tier::Reflex,
            runs: 0,
            failure: None,
            failure_kind: None,
            already: false,
            looked_up: false,
            picked: false,
            menus_tried: false,
            phrase: None,
            asked: false,
            stopped: false,
            dropped: false,
            entities: Vec::new(),
            corrected: None,
            undo: false,
            ask: None,
            held: Vec::new(),
            inherited,
            confirmed: Vec::new(),
            reached: false,
            delivered: HashMap::new(),
            learn: None,
            ask_learned: None,
            press_sure: None,
            final_info: Default::default(),
            intents: Vec::new(),
            last_intended: None,
            prep_ids: HashMap::new(),
            replied: false,
            decide_us: None,
            say_as: None,
            run_app: None,
            started: Instant::now(),
            timing: Default::default(),
            held_ms: None,
            nothing_heard: false,
            locate: None,
            replaced: false,
            early_seen: None,
            early: None,
            in_early: false,
            replay: self.replaying,
            remote: self.remote,
            hands_free: false,
        }
    }

    // ----- Typed requests -----

    /// Runs request `id`'s stored text again as a dry run (see
    /// [`crate::replay`]): the executor is a dry one for it whatever the
    /// mode, tier 2 is off for it, an open question is not answered by it,
    /// and the fallback, the routine picker and learned routines refuse it
    /// ([`early_hold`]). Words not kept: a reply says so; nothing runs.
    fn replay(&mut self, id: &str, stored: crate::replay::Stored) {
        let text = match stored {
            crate::replay::Stored::Text(t) if !t.trim().is_empty() => t,
            other => {
                let line = other.line().unwrap_or("Nothing to replay.");
                self.replies += 1;
                self.emit(UiEvent::Reply {
                    id: self.replies,
                    text: line.to_owned(),
                    speak: false,
                });
                return;
            }
        };
        self.emit(UiEvent::Notice(format!(
            "replaying request {id} as a dry run"
        )));
        self.replaying = true;
        self.dry_run_typed(&text);
        self.replaying = false;
    }

    /// Runs `text` as a dry run whatever the mode: the executor is a dry
    /// one for it, tier 2 is off for it, and an open question is neither
    /// answered nor lost by it.
    fn dry_run_typed(&mut self, text: &str) {
        let mode = self.mode;
        let tier2 = self.tier2_on;
        if mode != ExecMode::DryRun {
            self.mode = ExecMode::DryRun;
            self.exec = build_executor(
                &self.parts,
                ExecMode::DryRun,
                &self.capture,
                &self.scope,
                (&self.events, &self.pointer),
            );
        }
        if tier2 {
            self.set_tier2(false);
        }
        self.aside(|s| s.typed(text, Vec::new()));
        if tier2 {
            self.set_tier2(true);
        }
        if mode != ExecMode::DryRun {
            self.mode = mode;
            self.exec = build_executor(
                &self.parts,
                mode,
                &self.capture,
                &self.scope,
                (&self.events, &self.pointer),
            );
        }
    }

    /// Runs `f` with the open question and the slot answer put aside, then
    /// puts them back: a request that is not the user's never answers them.
    fn aside(&mut self, f: impl FnOnce(&mut Self)) {
        let ask = self.pending_ask.take();
        let slot_answer = self.vocab.slot_answer.take();
        f(self);
        self.pending_ask = ask;
        self.vocab.slot_answer = slot_answer;
    }

    /// A request from the engine socket (see [`crate::socket`]). Refused
    /// while a press, a hands-free utterance or practice is in progress: it
    /// never replaces what the user is doing. A dry run unless it asked for
    /// real input and the engine allows it (checked by the socket) and the
    /// mode is real input; a replay is always a dry run. It never reaches
    /// the fallback, the routine picker or learned routines ([`early_hold`]),
    /// never answers the user's open question and is never kept for the
    /// planner.
    fn remote(&mut self, r: crate::events::RemoteRequest) {
        if r.withdrawn.load(Ordering::SeqCst) {
            return;
        }
        if self.current.is_some() || self.practice.is_some() {
            (r.refused)("busy: a request of the user is in progress".into());
            return;
        }
        self.remote = true;
        self.remote_withdrawn = Some(r.withdrawn.clone());
        self.remote_guard.begin(r.declined.clone());
        (r.started)();
        match r.what {
            crate::events::RemoteWhat::Replay(id, crate::replay::Stored::Text(t))
                if !t.trim().is_empty() =>
            {
                self.replay(&id, crate::replay::Stored::Text(t))
            }
            crate::events::RemoteWhat::Replay(_, other) => {
                (r.refused)(other.line().unwrap_or("Nothing to replay.").to_owned())
            }
            crate::events::RemoteWhat::Text(text) if r.real => {
                self.aside(|s| s.typed(&text, Vec::new()))
            }
            crate::events::RemoteWhat::Text(text) => self.dry_run_typed(&text),
        }
        self.remote_guard.end();
        self.remote_withdrawn = None;
        self.remote = false;
    }

    fn typed(&mut self, text: &str, inherit: Vec<MCorrected>) {
        let said = text.trim();
        if said.is_empty() {
            return;
        }
        // A nickname or a category stands for its app (see `crate::prefs`).
        let rewritten = self.with_preferences(said);
        let text = rewritten.as_str();
        // Barge-in: a typed request replaces a spoken one in progress.
        self.replace_current();
        self.apply_menus();
        let mut req = self.begin(text, false, inherit);
        // The user took over the socket's request before it began: its stop
        // may have missed the fresh cancel token, so it ends here unseen.
        if self
            .remote_withdrawn
            .as_ref()
            .is_some_and(|w| w.load(Ordering::SeqCst))
        {
            self.abandon(req);
            return;
        }
        let end = now_unix_ms();
        req.end_ms = Some(end);
        self.emit(UiEvent::Status(Status::Working));
        req.reached = true;
        // The words as typed, before anything decided on them.
        self.emit(UiEvent::Heard {
            text: said.to_owned(),
            parts: Vec::new(),
        });
        if self.try_preference(&mut req, said)
            || self.try_reply(&mut req)
            || self.try_locate(&mut req)
        {
            self.finish(req);
            return;
        }
        let pending = self.live_question();
        let asked_at = Instant::now();
        match self.matcher.on_typed(text, end) {
            Ok(decisions) => {
                note_decide(&mut req, &decisions, asked_at);
                let taken = pending.is_some_and(|p| self.answer(&mut req, p, &decisions));
                if !taken {
                    self.process(&mut req, decisions);
                }
            }
            Err(e) => req.fail(crate::outcome::ENGINE_ERROR, format!("matcher: {e}")),
        }
        if req.undo && (req.replay || req.remote) {
            // "Undo that" acts on what ran last: never from a replay or
            // another program.
            req.undo = false;
            let line = match req.replay {
                true => "\"undo that\" is not replayed",
                false => "\"undo that\" is not taken from another program",
            };
            req.fail(crate::outcome::NO_MATCH, line);
        }
        if req.undo {
            req.dropped = true;
            self.finish(req);
            self.undo_correction(true);
            return;
        }
        self.vocab.last = None;
        self.finish(req);
    }

    // ----- Speech -----

    fn talk_down(&mut self) {
        // The key is still held for the press in progress (a repeated key
        // down): nothing new.
        if self.current.as_ref().is_some_and(|r| r.held_ms.is_none()) {
            return;
        }
        // Barge-in: a new press replaces a request still in progress.
        self.replace_current();
        let Some(transcriber) = self.parts.transcriber.clone() else {
            self.emit(UiEvent::Notice(
                "speech is not wired yet: use Type a request".into(),
            ));
            return;
        };
        self.apply_menus();
        self.refresh_screen();
        let mut req = self.begin("", true, Vec::new());
        self.raw.reset();
        self.utterances += 1;
        req.utterance = self.utterances;
        // Its launches and their undo are logged with kind `prepare` and
        // `undo` (the executor sets them), so the log explains every launch
        // and none counts as a step of the request.
        let ctx = RunContext::new(req.id.clone(), "", Tier::Reflex);
        req.prep = Some(Preparation::new(ctx));
        match transcriber.start() {
            Ok(rx) => {
                if let Some(tx) = self.input_tx.clone() {
                    let n = req.utterance;
                    std::thread::spawn(move || {
                        for ev in rx {
                            if tx.send(Input::TranscriptOf(n, ev)).is_err() {
                                return;
                            }
                        }
                        let _ = tx.send(Input::TranscriptClosed(n));
                    });
                }
                self.current = Some(req);
                self.emit(UiEvent::Status(Status::Listening));
            }
            Err(reflex_types::VoiceError::NotPermitted) => {
                // Asked for and refused: a request that ends with why.
                req.fail(crate::outcome::MIC_NOT_PERMITTED, MIC_LINE);
                self.finish(req);
            }
            // The speech helper died and is being restarted: a plain line,
            // never a silent press.
            Err(reflex_types::VoiceError::Runtime(m)) if m == reflex_voice::SPEECH_RESTARTING => {
                self.abandon(req);
                self.emit(UiEvent::Status(Status::Failed(RESTARTING_LINE.into())));
            }
            Err(e) => {
                self.abandon(req);
                self.emit(UiEvent::Status(Status::Failed(format!("speech: {e}"))));
            }
        }
    }

    /// One event of a hands-free utterance. The first starts a spoken
    /// request as a key press does, and its "release" comes at once (the
    /// utterance is over when the recognizer reports it): from there it is
    /// a press's request, through the same matcher, gate and fallback. A
    /// press in progress, Reflex speaking or practice wins: the event is
    /// dropped. Never started early (it has no partials, and its release
    /// time is set from the start).
    fn hands_free(&mut self, ev: reflex_types::TranscriptEvent) {
        // Partials never come hands-free (they come before the wake phrase
        // is known); one that did would be dropped here.
        if self.speaking
            || self.practice.is_some()
            || matches!(ev.update, TranscriptUpdate::Partial(_))
        {
            return;
        }
        match self.current.as_ref() {
            Some(r) if r.hands_free => {}
            // A press, typed request or run in progress: it wins.
            Some(_) => return,
            None => {
                self.apply_menus();
                self.refresh_screen();
                let mut req = self.begin("", true, Vec::new());
                self.raw.reset();
                self.utterances += 1;
                req.utterance = self.utterances;
                req.hands_free = true;
                self.current = Some(req);
                self.emit(UiEvent::Status(Status::Listening));
                self.talk_up();
            }
        }
        self.handle(Input::Transcript(ev));
    }

    /// The last press was taken while the microphone was muted.
    fn muted_press(&self) -> bool {
        self.parts.mic_muted.as_ref().is_some_and(|f| f())
    }

    /// Barge-in: ends the request in progress (a press whose final has not
    /// come yet) as replaced, so a new one can start: its microphone stops,
    /// its late words are dropped ([`Input::TranscriptOf`]), its unused
    /// hidden launch is undone as for any request, and it is recorded as
    /// `replaced` with no final status. Nothing when none is in progress.
    fn replace_current(&mut self) {
        let Some(mut req) = self.current.take() else {
            return;
        };
        if let Some(t) = &self.parts.transcriber {
            t.stop();
        }
        // The matcher's utterance ends here, with nothing decided.
        let _ = self.matcher.on_event(&reflex_types::TranscriptEvent {
            at_unix_ms: now_unix_ms(),
            update: TranscriptUpdate::final_text(String::new()),
        });
        req.held.clear();
        req.replaced = true;
        self.finish(req);
    }

    /// Ends a request that never started (the microphone did not open):
    /// gives back everything `begin` took from the session. The slot
    /// question's corrections go back for the answer still to come, busy
    /// and the capture's text and hidden names are cleared, a preparation is
    /// released. No request record: nothing was asked.
    fn abandon(&mut self, mut req: Request) {
        if let Some(prep) = req.prep.take() {
            let _ = self.exec.release(prep);
        }
        if !req.inherited.is_empty() && self.vocab.slot_answer.is_none() {
            self.vocab.slot_answer = Some(std::mem::take(&mut req.inherited));
        }
        self.capture.set_text(None);
        self.capture.set_hidden(Vec::new());
        self.capture.set_rendering(None);
        self.vocab.busy.store(false, Ordering::SeqCst);
    }

    fn talk_up(&mut self) {
        let Some(mut req) = self.current.take() else {
            return;
        };
        if let Some(t) = self.parts.transcriber.as_ref().filter(|_| !req.hands_free) {
            t.stop();
        }
        let held = u64::try_from(req.started.elapsed().as_millis()).unwrap_or(u64::MAX);
        req.held_ms = Some(held);
        if !req.dropped {
            // Nothing heard yet: the release decides nothing (the final
            // does), and an accidental tap shows nothing at all.
            let silent = is_silent(&req.text);
            // The release tail is still being captured: the pill stays on
            // listening until the capture really ends (the end of the
            // utterance turns it to working).
            let capturing = self.parts.press.capturing.as_ref().is_some_and(|c| c());
            if !(silent && held < TAP_MS) && !capturing {
                self.emit(UiEvent::Status(Status::Working));
            }
            let answering = self.pending_ask.as_ref().is_some_and(|p| p.live());
            // A short press may be asked about at its final (its verdict
            // comes with it): its fires wait for the final.
            let short = self.parts.press.verdict.is_some() && held < crate::press::SHORT_HOLD_MS;
            let locating = self.is_locate_words(&req.text);
            match self.matcher.on_key_release(now_unix_ms()) {
                // Decided at the final (see `transcript`).
                Ok(_) if locating => {}
                // The answer to an open question commits nothing early: it
                // is weighed at the final.
                Ok(d) if answering => req.held.extend(d),
                Ok(_) if silent => {}
                Ok(d) if short => {
                    let (fires, rest): (Vec<_>, Vec<_>) = d
                        .into_iter()
                        .partition(|x| matches!(x.action, Action::Fire));
                    req.held.extend(fires);
                    self.process(&mut req, rest);
                }
                Ok(d) => self.process(&mut req, d),
                Err(e) => req.fail(crate::outcome::ENGINE_ERROR, format!("matcher: {e}")),
            }
        }
        self.current = Some(req);
    }

    /// Reflex's voice started or stopped. When it starts, a press still
    /// being heard (no final yet) is dropped and the microphone stopped.
    fn set_speaking(&mut self, on: bool) {
        self.speaking = on;
        if !on {
            return;
        }
        if self.practice_press().is_some() {
            self.practice_cancel();
            return;
        }
        let listening = self
            .current
            .as_ref()
            .is_some_and(|r| r.voice && !r.reached && !r.dropped);
        if listening {
            if let Some(req) = self.current.as_mut() {
                req.dropped = true;
            }
            if let Some(t) = &self.parts.transcriber {
                t.stop();
            }
            self.discard_press();
        }
    }

    fn talk_cancel(&mut self) {
        let Some(mut req) = self.current.take() else {
            return;
        };
        // The talk key was part of a shortcut: a run started before the
        // key went up is undone as a misheard one would be.
        if let Some(e) = req.early.take().filter(|e| !e.settled) {
            self.correct(&mut req, &e.decision, &e.routine, Some(&e.undo));
        }
        self.current = Some(req);
        let Some(req) = self.current.as_mut() else {
            return;
        };
        req.dropped = true;
        if let Some(t) = &self.parts.transcriber {
            t.stop();
        }
        self.discard_press();
        self.emit(UiEvent::Notice(
            "talk key used in a shortcut: request dropped".into(),
        ));
    }

    /// The final the matcher gets, given what was really heard for it.
    /// Raw text unknown: the final may have been rewritten, so the matcher
    /// gets nothing (an empty final) and the line says [`SAY_AGAIN`]. A
    /// known phrase replaced what was heard and that holds a negation the
    /// matcher would refuse ("don't quit slack" must not become "quit
    /// slack"): the raw text. Otherwise the final as given.
    fn as_heard(
        &self,
        ev: reflex_types::TranscriptEvent,
        raw: crate::events::Raw,
    ) -> reflex_types::TranscriptEvent {
        let TranscriptUpdate::Final { text: t, info } = &ev.update else {
            return ev;
        };
        let (at, info) = (ev.at_unix_ms, *info);
        // Another text, the same press: its info is kept.
        let final_of = |text: String| reflex_types::TranscriptEvent {
            at_unix_ms: at,
            update: TranscriptUpdate::Final { text, info },
        };
        let heard = match raw {
            crate::events::Raw::Known(h) => h,
            crate::events::Raw::Unknown => {
                self.emit(UiEvent::Notice(SAY_AGAIN.into()));
                return final_of(String::new());
            }
        };
        let negated = reflex_match::normalize::normalize(&heard)
            .iter()
            .any(|w| reflex_match::normalize::is_negation(w));
        if heard.trim() != t.trim() && negated {
            return final_of(heard);
        }
        ev
    }

    fn transcript(&mut self, ev: reflex_types::TranscriptEvent) {
        let ev = self.event_with_preferences(ev);
        let Some(mut req) = self.current.take() else {
            // A stray event after the request ended: let the matcher see a
            // final so its utterance state is clean, run nothing.
            if matches!(ev.update, TranscriptUpdate::Final { .. }) {
                let _ = self.matcher.on_event(&ev);
            }
            return;
        };
        if matches!(ev.update, TranscriptUpdate::Final { .. }) {
            self.apply_pending_vocabulary();
        }
        let asked_at = Instant::now();
        let decisions = self.matcher.on_event(&ev);
        if let Ok(ds) = &decisions {
            note_decide(&mut req, ds, asked_at);
        }
        let is_final = matches!(ev.update, TranscriptUpdate::Final { .. });
        match &ev.update {
            TranscriptUpdate::Partial(t) => {
                req.text = t.clone();
                if !req.dropped {
                    self.emit(UiEvent::Partial(t.clone()));
                }
            }
            TranscriptUpdate::Final { text: t, info } => {
                req.text = t.clone();
                req.reached = !t.trim().is_empty();
                req.final_info = *info;
                if self.vocab.on && req.corrected.is_none() {
                    req.corrected = Some(MCorrected {
                        raw: t.clone(),
                        text: t.clone(),
                        corrections: Vec::new(),
                        confirm: Vec::new(),
                        irreversible_verb: None,
                    });
                }
            }
            TranscriptUpdate::EndOfUtterance => {
                let tap = is_silent(&req.text) && req.held_ms.is_some_and(|ms| ms < TAP_MS);
                if !req.dropped && !tap {
                    self.emit(UiEvent::Status(Status::Working));
                }
            }
            TranscriptUpdate::Heard(_) => {}
        }
        let answering = self.pending_ask.as_ref().is_some_and(|p| p.live());
        // A final with no words: the matcher saw it (its utterance state
        // is clean) but nothing is decided, asked, answered or planned.
        if is_final && !req.dropped && is_silent(&req.text) {
            req.held.clear();
            if req.runs == 0 && req.failure.is_none() {
                if self.muted_press() {
                    req.fail(crate::outcome::NO_SPEECH, MUTED_LINE);
                } else {
                    req.nothing_heard = true;
                    req.fail(crate::outcome::NO_SPEECH, NOTHING_HEARD);
                }
            }
            self.finish(req);
            return;
        }
        // The final words, every time, before the corrected line and the
        // intended outcome (one may have gone out early on a partial).
        if is_final && !req.dropped {
            let parts = decisions
                .as_ref()
                .ok()
                .and_then(|ds| ds.iter().find_map(|d| d.correction.clone()))
                .filter(|c| !c.corrections.is_empty())
                .map(|c| crate::vocab::pieces(&c.raw, &c.corrections))
                .unwrap_or_default();
            self.emit(UiEvent::Heard {
                text: req.text.clone(),
                parts,
            });
            let said = req.text.clone();
            if self.try_preference(&mut req, &said)
                || self.try_reply(&mut req)
                || self.try_locate(&mut req)
            {
                req.held.clear();
                self.finish(req);
                return;
            }
        }
        // A locate request ("draw around …"), or the answer to its "Which
        // one?", is decided at the final only: nothing is prepared or run
        // for its words before (an app it names is never launched).
        if !is_final && self.is_locate_words(&req.text) {
            req.held.clear();
            self.current = Some(req);
            return;
        }
        if !req.dropped {
            match decisions {
                // While a question waits, partials prepare nothing and show
                // no intended outcome: the final decides what the words are.
                Ok(d) if answering && !is_final => {
                    req.held
                        .extend(d.into_iter().filter(|x| x.stage != Stage::Partial));
                }
                Ok(d) if answering => {
                    let mut all = std::mem::take(&mut req.held);
                    all.extend(d);
                    let p = self.live_question();
                    let taken = p.is_some_and(|p| self.answer(&mut req, p, &all));
                    if !taken {
                        self.process(&mut req, all);
                    }
                }
                Ok(mut d) => {
                    // A short press's fires held at release: run at the
                    // final unless the final decided a fire of its own.
                    if is_final && !req.held.is_empty() {
                        let held = std::mem::take(&mut req.held);
                        let own = d
                            .iter()
                            .any(|x| x.is_primary() && matches!(x.action, Action::Fire));
                        if !own {
                            d.splice(0..0, held);
                        }
                    }
                    self.process(&mut req, d)
                }
                Err(e) => req.fail(crate::outcome::ENGINE_ERROR, format!("matcher: {e}")),
            }
        }
        if let TranscriptUpdate::Partial(_) = &ev.update {
            self.consider_early(&mut req, ev.at_unix_ms);
        }
        if is_final && req.undo {
            // "Undo that": a control, not a request. It leaves no request
            // record.
            req.dropped = true;
            self.finish(req);
            self.undo_correction(true);
        } else if is_final {
            self.finish(req);
        } else {
            self.current = Some(req);
        }
    }

    fn transcript_closed(&mut self, n: u64) {
        let open = self
            .current
            .as_ref()
            .is_some_and(|r| r.voice && r.utterance == n);
        if !open {
            return;
        }
        // No final came: reset the matcher's utterance and end the request
        // with what was done.
        let _ = self.matcher.on_event(&reflex_types::TranscriptEvent {
            at_unix_ms: now_unix_ms(),
            update: TranscriptUpdate::final_text(String::new()),
        });
        if let Some(mut req) = self.current.take() {
            // A short press's fires held at release, and no final came:
            // they run as they would have at release.
            let answering = self.pending_ask.as_ref().is_some_and(|p| p.live());
            if !req.held.is_empty() && !answering && !req.dropped {
                let held = std::mem::take(&mut req.held);
                self.process(&mut req, held);
            }
            let cause = self.parts.speech_error.as_ref().and_then(|f| f());
            if req.runs == 0 && req.failure.is_none() && !req.dropped {
                match cause {
                    Some(reflex_types::VoiceError::NotPermitted) => {
                        req.fail(crate::outcome::MIC_NOT_PERMITTED, MIC_LINE);
                    }
                    Some(c) => req.fail(crate::outcome::NO_SPEECH, format!("speech: {c}")),
                    None if self.muted_press() => {
                        req.fail(crate::outcome::NO_SPEECH, MUTED_LINE);
                    }
                    None => {
                        req.nothing_heard = true;
                        req.fail(crate::outcome::NO_SPEECH, NOTHING_HEARD);
                    }
                }
            }
            self.finish(req);
        }
    }

    // ----- Decisions -----

    fn stop_requested(&self, req: &Request) -> bool {
        req.cancel.is_cancelled() || self.parts.kill.stop_requested()
    }

    fn process(&mut self, req: &mut Request, decisions: Vec<Decision>) {
        if decisions
            .iter()
            .any(|d| matches!(d.stage, Stage::Final | Stage::Typed))
        {
            req.timing.matched.get_or_insert_with(Instant::now);
        }
        let decisions = self.settle_early(req, decisions);
        if let Some(c) = decisions.iter().find_map(|d| d.correction.clone()) {
            if req.corrected.as_ref().map(|x| &x.corrections) != Some(&c.corrections) {
                self.emit(UiEvent::Corrected(crate::vocab::pieces(
                    &c.raw,
                    &c.corrections,
                )));
                req.text = c.text.clone();
                let scrubbed = crate::vocab::scrub(&c);
                self.capture.set_text(Some(scrubbed.record.text));
                self.capture.add_hidden(scrubbed.hidden);
                req.corrected = Some(c);
            }
        }
        for d in decisions {
            if d.is_primary() {
                // An escalation names the fallback's tier; the request only
                // becomes a fallback request if one runs (see `fallback`).
                if !matches!(d.action, Action::Escalate) {
                    req.tier = d.tier;
                }
                if req.end_ms.is_none() {
                    req.end_ms = d.request_end_unix_ms;
                }
            }
            if self.stop_requested(req) {
                req.stopped = true;
                // Nothing more runs for this request.
                if !matches!(d.action, Action::Prepare(_) | Action::Intended { .. }) {
                    continue;
                }
            }
            // Parts of one request ("open notes and then switch to
            // obsidian") run in order, each through the gate: once one did
            // not complete (failed, declined, asked for a slot), the parts
            // after it do not run.
            if d.clause > 0 && req.failure.is_some() {
                if matches!(d.action, Action::Fire) {
                    self.emit(UiEvent::Step(format!(
                        "skipped part {} of {}: an earlier part did not complete",
                        d.clause + 1,
                        d.clauses
                    )));
                }
                continue;
            }
            match &d.action {
                Action::Prepare(p) => self.prepare(req, &d, p),
                Action::Intended { sentence } => self.intended(req, sentence),
                Action::Fire => {
                    for (slot, value) in &d.slots {
                        if let SlotValue::Entity(e) = value {
                            req.entities.retain(|(s, _)| s != slot);
                            req.entities.push((slot.clone(), e.clone()));
                        }
                    }
                    if let Some(id) = d.routine.clone() {
                        self.fire(req, &d, &id, &d.slots);
                    }
                }
                Action::Skip { reason } => {
                    self.emit(UiEvent::Step(format!("skipped: {reason}")));
                }
                Action::Ask {
                    slot,
                    heard,
                    candidates,
                } => {
                    req.asked = true;
                    req.fail_once(crate::outcome::NEEDS_SLOT, || format!("needs {slot}"));
                    let routine = d.routine.as_ref().and_then(|id| self.routine_by_id(id));
                    let ty = routine
                        .as_ref()
                        .and_then(|r| r.slots.get(slot.as_str()).map(|s| s.ty));
                    let verb = routine.as_ref().and_then(|r| r.verb.clone());
                    let asked_text = req
                        .ask
                        .as_ref()
                        .map_or_else(|| req.text.clone(), |p| p.text.clone());
                    let q = crate::ask::question(
                        &asked_text,
                        verb.as_deref(),
                        slot,
                        ty,
                        heard.as_deref(),
                        candidates,
                    );
                    req.ask = Some(crate::ask::PendingAsk {
                        text: asked_text,
                        decision: d.clone(),
                        slot: slot.clone(),
                        candidates: candidates.clone(),
                        question: q.clone(),
                        asked_at: Instant::now(),
                        cancel: req.cancel.clone(),
                        retries: 0,
                    });
                    self.emit(UiEvent::Ask(q));
                }
                Action::Confirmed | Action::Release { .. } | Action::Planned(_) => {}
                Action::Correct { fired, undo } => self.correct(req, &d, fired, undo.as_ref()),
                Action::Escalate => {
                    if d.stage == Stage::Partial
                        || self.try_learned(req, &d)
                        || self.try_window(req, &d)
                        || self.refuse_updated(req, &d)
                        || self.try_lookup(req, &d)
                        || self.try_menus(req, &d)
                        || self.pick_and_plan(req, &d)
                        || self.try_pick(req, &d)
                    {
                        continue;
                    }
                    self.fallback(req, &d);
                }
                // "Undo that" is caught before matching when vocabulary
                // correction is wired; here it has nothing to act on.
                Action::Control(ControlRequest::UndoCorrection) => req.undo = true,
                Action::Nothing => {
                    let vetoed = d.explanation.contains("vetoed");
                    if d.stage != Stage::Partial
                        && !d.explanation.contains("empty request")
                        && (vetoed || !self.try_learned(req, &d))
                        && (vetoed || !self.try_window(req, &d))
                        && !self.try_lookup(req, &d)
                        && (vetoed || (!self.try_menus(req, &d) && !self.try_pick(req, &d)))
                    {
                        let updated = self.updated_line_for(&d);
                        req.fail_once(crate::outcome::NO_MATCH, || {
                            if d.explanation.contains("vetoed") {
                                "not done (negated or excluded)".into()
                            } else if let Some(line) = updated {
                                line
                            } else {
                                "no match".into()
                            }
                        });
                    }
                }
            }
        }
    }

    /// The final transcript contradicts `fired`, committed at the end of
    /// the utterance. Only a run that delivered something is undone, and
    /// only by an undo that is safe to run unasked-for (see
    /// [`undo_is_safe`]); it still passes the gate like any run. A run that
    /// delivered nothing needs nothing: the final transcript's own
    /// decisions (after this one) are handled as usual. A delivered run
    /// with no safe undo is told to the user.
    fn correct(
        &mut self,
        req: &mut Request,
        d: &Decision,
        fired: &RoutineId,
        undo: Option<&reflex_match::Undo>,
    ) {
        if !req.delivered.get(fired).copied().unwrap_or(false) {
            self.emit(UiEvent::Step(format!(
                "heard differently at the end: {fired} delivered nothing, nothing to undo"
            )));
            return;
        }
        let tier1 = self.matcher.tier1();
        let safe = undo.filter(|u| {
            tier1
                .routine(&u.routine)
                .is_some_and(|r| undo_is_safe(r, tier1.irreversible(&u.routine)))
        });
        match safe {
            Some(u) => {
                self.emit(UiEvent::Notice(format!(
                    "heard differently at the end: undoing {fired}"
                )));
                let mut undo_d = d.clone();
                undo_d.stage = Stage::Final;
                undo_d.route = None;
                self.fire(req, &undo_d, &u.routine.clone(), &u.slots.clone());
                req.fail_once(crate::outcome::HEARD_DIFFERENTLY, || {
                    "heard differently".into()
                });
            }
            None => {
                let msg = format!("{fired} already ran and nothing can undo it automatically");
                self.emit(UiEvent::Notice(msg.clone()));
                req.fail(crate::outcome::HEARD_DIFFERENTLY, msg);
            }
        }
    }

    /// "Start before I finish speaking" (see [`crate::early`]): on a
    /// partial while the key is held, notes the routine the words heard so
    /// far may start early, and starts it once the same match has held for
    /// the configured time (measured on the partials' own times; when no
    /// newer partial comes, the session's timer checks again).
    fn consider_early(&mut self, req: &mut Request, at: u64) {
        let Some(c) = self.early_candidate(req) else {
            req.early_seen = None;
            return;
        };
        let id = c.matched.routine.clone();
        let stable = self.parts.early.stable_ms;
        match &req.early_seen {
            Some((seen, first, _)) if *seen == id => {
                if at.saturating_sub(*first) >= stable {
                    self.start_early(req, c);
                }
            }
            _ => {
                self.early_seq += 1;
                let seq = self.early_seq;
                req.early_seen = Some((id, at, seq));
                if let Some(tx) = self.input_tx.clone() {
                    let n = req.utterance;
                    std::thread::spawn(move || {
                        std::thread::sleep(Duration::from_millis(stable));
                        let _ = tx.send(Input::EarlyCheck(n, seq));
                    });
                }
            }
        }
    }

    /// The session's timer: the match first seen as `seq` in utterance `n`
    /// has held, with no newer partial changing it, for the configured
    /// time. Checked again on the words heard now before it starts.
    fn early_check(&mut self, n: u64, seq: u64) {
        let Some(mut req) = self.current.take() else {
            return;
        };
        let same = req.utterance == n && req.early_seen.as_ref().is_some_and(|s| s.2 == seq);
        if same {
            match self.early_candidate(&req) {
                Some(c)
                    if req
                        .early_seen
                        .as_ref()
                        .is_some_and(|s| s.0 == c.matched.routine) =>
                {
                    self.start_early(&mut req, c)
                }
                _ => req.early_seen = None,
            }
        }
        self.current = Some(req);
    }

    /// The routine the request's words may start early now, if any: the
    /// setting is on, the key is still held for a spoken request that is
    /// not dropped, stopped, answering a question or already started early,
    /// a press checked for low confidence has been held long enough not to
    /// be a short one, and [`crate::early::candidate`] says yes.
    fn early_candidate(&self, req: &Request) -> Option<crate::early::Candidate> {
        let answering = self.pending_ask.as_ref().is_some_and(|p| p.live());
        let short = self.parts.press.verdict.is_some()
            && req.started.elapsed() < Duration::from_millis(crate::press::SHORT_HOLD_MS);
        if !self.parts.early.enabled
            || !req.voice
            || req.hands_free
            || req.held_ms.is_some()
            || req.dropped
            || req.replaced
            || req.early.is_some()
            || req.runs > 0
            || req.ask.is_some()
            || answering
            || short
            || self.stop_requested(req)
            || self.is_locate_words(&req.text)
        {
            return None;
        }
        crate::early::candidate(self.matcher.tier1(), self.parts.gate.as_ref(), &req.text).ok()
    }

    /// Runs `c` before the key is released. It runs as a commit at the end
    /// of the utterance would (an irreversible routine never does), and
    /// waits there to be settled (see [`Session::settle_early`]).
    fn start_early(&mut self, req: &mut Request, c: crate::early::Candidate) {
        let id = c.matched.routine.clone();
        let now = now_unix_ms();
        let started = u64::try_from(req.started.elapsed().as_millis()).unwrap_or(0);
        let d = Decision {
            tier: Tier::Reflex,
            action: Action::Fire,
            routine: Some(id.clone()),
            slots: SlotValues::new(),
            route: None,
            clause: 0,
            clauses: 1,
            confidence: c.matched.confidence,
            // Committed as at the end of the utterance: `fire` refuses a
            // partial, and holds back an irreversible routine here.
            stage: Stage::EndOfUtterance,
            utterance_start_unix_ms: now.saturating_sub(started),
            request_end_unix_ms: None,
            decided_at_unix_ms: now,
            explanation: format!(
                "started before the key was released: {} held for {} ms on the words heard so far",
                c.matched.describe(),
                self.parts.early.stable_ms
            ),
            would_have_fired: Vec::new(),
            race: None,
            correction: None,
            confirm_correction: false,
        };
        req.early_seen = None;
        req.early = Some(Early {
            routine: id.clone(),
            undo: c.undo,
            decision: d.clone(),
            settled: false,
            failed: false,
        });
        self.emit(UiEvent::Step(format!(
            "started before you finished speaking: {id}"
        )));
        req.in_early = true;
        self.fire(req, &d, &id, &SlotValues::new());
        req.in_early = false;
    }

    /// The first decisions of the end of the utterance (or of the final)
    /// after a run started early settle it. A fire of the same routine
    /// among them is not run again. Anything else means more words changed
    /// the meaning: the early run is undone by the existing correction rule
    /// ([`Session::correct`]: only a run that delivered something, only by
    /// an undo safe to run on its own), then the decisions are handled as
    /// usual.
    fn settle_early(&mut self, req: &mut Request, mut decisions: Vec<Decision>) -> Vec<Decision> {
        let Some(early) = req.early.as_mut().filter(|e| !e.settled) else {
            return decisions;
        };
        let Some(first) = decisions
            .iter()
            .position(|d| d.is_primary() && d.stage != Stage::Partial)
        else {
            return decisions;
        };
        early.settled = true;
        let early = early.clone();
        let same = decisions.iter().position(|d| {
            d.is_primary()
                && matches!(d.action, Action::Fire)
                && d.routine.as_ref() == Some(&early.routine)
                && d.slots.is_empty()
        });
        if let Some(i) = same {
            // Run early and reached its goal: not run again. Failed: it runs
            // now as usual (and escalates from here, after the key went up).
            if !early.failed {
                decisions.remove(i);
            }
            return decisions;
        }
        let d = decisions[first].clone();
        self.correct(req, &d, &early.routine, Some(&early.undo));
        decisions
    }

    fn intended(&self, req: &mut Request, sentence: &str) {
        req.last_intended = Some(sentence.to_owned());
        if req.shown.insert(sentence.to_owned()) {
            self.emit(UiEvent::Intended(sentence.to_owned()));
        }
    }

    fn prepare(&mut self, req: &mut Request, d: &Decision, p: &Prepare) {
        match p {
            Prepare::LaunchHidden { app, bundle_id } => {
                let routine = d
                    .routine
                    .as_ref()
                    .and_then(|id| self.matcher.tier1().routine(id))
                    .cloned();
                let frame = routine
                    .as_ref()
                    .and_then(|r| self.matcher.tier1().frames().of_routine(r))
                    .cloned();
                let Some(prep) = req.prep.as_mut() else {
                    return;
                };
                // By bundle id, as the log and the executor name apps; the
                // matcher's name is kept to mark the launch used.
                let target = if bundle_id.trim().is_empty() {
                    app.clone()
                } else {
                    AppId::from(bundle_id.clone())
                };
                req.prep_ids.insert(app.clone(), target.clone());
                // A refusal (irreversible, stopped, no app control, an
                // effect that does not need the app running) only means
                // nothing is prepared.
                let _ = self.exec.prepare(
                    prep,
                    PrepareFor {
                        app: &target,
                        routine: routine.as_ref(),
                        frame: frame.as_ref(),
                    },
                );
            }
            Prepare::ConnectTier3 => self.connect_in_background(),
            Prepare::Candidates { .. } | Prepare::Entity { .. } | Prepare::DeepLink { .. } => {}
        }
    }

    /// Runs one committed routine.
    /// The one guard between a decision and any delivery or planning.
    /// Every path goes through it:
    ///
    /// - `fire`: a matched routine, the undo of a misheard first clause
    ///   (`Action::Correct`), a slot question's answer, the re-run after
    ///   "undo that" and the re-run of a typed edit (the last three reach
    ///   `fire` through `typed` or a new utterance);
    /// - `fallback`: an escalation (`Action::Escalate`) and a routine that
    ///   failed over to the fallback.
    ///
    /// The corrections it weighs (see [`weigh`]) are the decision's own and
    /// those the request inherits: the slot question asked just before (the
    /// next request only), or the ones "undo that" left for its re-run. A
    /// routine is refused when a term read from the screen became what an
    /// irreversible action acts on; for the fallback, the request's own such
    /// span is sent as heard, and an inherited one asks. Only the request's
    /// own corrections ever change the text. A confirmation covers exactly
    /// the target, sentence and corrections shown. When a correction touched what an irreversible action
    /// acts on, the user must confirm the corrected request, whatever the
    /// gate says, before anything runs or the planner is called; no answer
    /// is a no. The steps that follow still pass the gate as usual: nothing
    /// here stands in for the gate's own confirmation of any step.
    fn admit(&mut self, req: &mut Request, d: &Decision, target: Target<'_>) -> Admission {
        let irreversible = match &target {
            Target::Routine { id, .. } => self.matcher.tier1().irreversible(id),
            Target::Plan => false,
        };
        let guard = weigh(
            d.correction.as_ref(),
            d.confirm_correction,
            &req.inherited,
            matches!(target, Target::Plan),
            irreversible,
            &req.text,
        );
        let (text, shown) = match guard {
            Guard::Refuse(why) => {
                req.fail(crate::outcome::CORRECTION_REFUSED, why);
                return Admission::Refused;
            }
            Guard::Go(text) => {
                // Quitting an app takes it away with its unsaved state: a
                // quit heard only approximately asks first.
                if let Target::Routine { id, sentence } = &target {
                    if id.as_str().starts_with("quit.") && !self.heard_clearly(id, &req.text) {
                        return self.confirm_unclear(req, id, sentence, text);
                    }
                }
                return Admission::Go(text);
            }
            Guard::Confirm { text, shown } => (text, shown),
        };
        let (key, what) = match &target {
            Target::Routine { id, sentence } => (id.to_string(), (*sentence).to_owned()),
            Target::Plan => ("planner".to_owned(), format!("Ask the fallback to: {text}")),
        };
        let names: Vec<String> = shown.iter().map(corrected_names).collect();
        let description = format!("{what}. Corrected: {}", names.join(", "));
        let this = Confirmed {
            target: key,
            description: description.clone(),
            corrections: shown.iter().flat_map(|c| c.corrections.clone()).collect(),
        };
        // Only exactly what was shown and confirmed is covered: another
        // clause, another target or the planner after a routine asks again.
        if req.confirmed.contains(&this) {
            return Admission::Go(text);
        }
        let decision = reflex_types::GateDecision {
            verdict: reflex_types::Verdict::Confirm,
            reasons: vec!["a misheard word was corrected".into()],
            countdown_ms: self
                .parts
                .vocab
                .as_ref()
                .map_or(8000, |v| v.confirm_countdown_ms),
        };
        if !self.parts.confirmer.confirm(&description, &decision) {
            self.emit(UiEvent::Step(format!("{what}: not confirmed")));
            req.fail(
                crate::outcome::CORRECTION_NOT_CONFIRMED,
                "correction not confirmed, nothing sent",
            );
            return Admission::Refused;
        }
        req.confirmed.push(this);
        Admission::Go(text)
    }

    /// True when `text` names routine `id` by the strict passes alone:
    /// its triggers as written (or with a frame alias for the verb), no
    /// fuzzy word and no sound-alike.
    fn heard_clearly(&self, id: &RoutineId, text: &str) -> bool {
        let words = reflex_match::normalize::normalize(text);
        match self.matcher.tier1().match_words_strict(words) {
            Ok(r) => matches!(
                r.outcome,
                reflex_match::Tier1Outcome::Match(m)
                    if &m.routine == id && m.fuzzy.is_empty() && m.sound_alike.is_none()
            ),
            Err(_) => false,
        }
    }

    /// Asks "Quit Chrome?" for a routine heard only approximately; no
    /// answer is a no. Asked once per request and routine.
    fn confirm_unclear(
        &mut self,
        req: &mut Request,
        id: &RoutineId,
        sentence: &str,
        text: String,
    ) -> Admission {
        let description = format!("{sentence}? Heard: \"{}\"", req.text.trim());
        let this = Confirmed {
            target: id.to_string(),
            description: description.clone(),
            corrections: Vec::new(),
        };
        if req.confirmed.contains(&this) {
            return Admission::Go(text);
        }
        let decision = reflex_types::GateDecision {
            verdict: reflex_types::Verdict::Confirm,
            reasons: vec!["heard approximately".into()],
            countdown_ms: self
                .parts
                .vocab
                .as_ref()
                .map_or(8000, |v| v.confirm_countdown_ms),
        };
        if !self.parts.confirmer.confirm(&description, &decision) {
            self.emit(UiEvent::Step(format!("{sentence}: not confirmed")));
            req.fail(crate::outcome::NOT_CONFIRMED, "not confirmed, nothing done");
            return Admission::Refused;
        }
        req.confirmed.push(this);
        Admission::Go(text)
    }

    /// A short press the recognizer is not sure of (its verdict: short,
    /// low confidence) fires only after a yes to "Did you say “back”?".
    /// Checked once per request, after the final; a routine with a risky
    /// step is left to the gate's own confirmation. False: not confirmed,
    /// nothing runs.
    fn sure_of_press(&mut self, req: &mut Request, id: &RoutineId) -> bool {
        if let Some(sure) = req.press_sure {
            return sure;
        }
        // A hands-free utterance has no press verdict.
        if !req.voice || !req.reached || req.hands_free {
            return true;
        }
        let Some(verdict) = self.parts.press.verdict.clone() else {
            return true;
        };
        // The final already says the press was not short: nothing to ask,
        // and no wait for the verdict (it adds the sound match, which only
        // short presses use).
        if crate::press::long_by_final(&req.final_info) {
            return true;
        }
        req.press_sure = Some(true);
        let Some(words) = verdict(crate::press::VERDICT_WAIT)
            .and_then(|v| crate::press::unsure_of(&v, &req.text))
        else {
            return true;
        };
        if self
            .routine_by_id(id)
            .is_some_and(|r| crate::tier2::has_risky_step(&r))
        {
            return true;
        }
        let question = crate::press::question(&words);
        let decision = reflex_types::GateDecision {
            verdict: reflex_types::Verdict::Confirm,
            reasons: vec!["a short command heard with low confidence".into()],
            countdown_ms: self.own_countdown_ms(),
        };
        if self.parts.confirmer.confirm(&question, &decision) {
            return true;
        }
        req.press_sure = Some(false);
        self.emit(UiEvent::Step(format!("{question} not confirmed")));
        req.fail(crate::outcome::NOT_CONFIRMED, "not confirmed, nothing sent");
        false
    }

    fn fire(&mut self, req: &mut Request, d: &Decision, id: &RoutineId, slots: &SlotValues) {
        if !self.sure_of_press(req, id) {
            return;
        }
        if d.stage != Stage::Partial && crate::everyday::is_switch_back(id) {
            self.switch_back(req, d);
            return;
        }
        let as_heard;
        let mut slots = slots;
        if crate::everyday::is_web_search(id) {
            if let Some(app) = self.named_app(&req.text) {
                // "search for x in notes" asks for that app's search.
                let name = self.matcher.app_display_name(&app);
                self.emit(UiEvent::Notice(format!(
                    "not searching the web: the request names {name}"
                )));
                req.fail(crate::outcome::NO_MATCH, format!("names {name}"));
                return;
            }
            // The query goes to a third party: text read on the screen
            // never does. Such a correction's words go as heard.
            match web_query_as_heard(slots, d.correction.as_ref(), &req.inherited, &req.text) {
                Ok(None) => {}
                Ok(Some(s)) => {
                    as_heard = s;
                    slots = &as_heard;
                }
                Err(why) => {
                    self.emit(UiEvent::Notice(format!("not searching the web: {why}")));
                    req.fail(crate::outcome::CORRECTION_REFUSED, why);
                    return;
                }
            }
        }
        let Some(routine) = self.matcher.tier1().routine(id).cloned() else {
            req.fail(
                crate::outcome::ENGINE_ERROR,
                format!("unknown routine {id}"),
            );
            return;
        };
        // Nothing visible on a partial, whatever the decision says.
        if d.stage == Stage::Partial {
            self.emit(UiEvent::Notice(format!(
                "refused to run {id} on a partial transcript"
            )));
            return;
        }
        // An irreversible routine waits for the final transcript.
        if d.stage == Stage::EndOfUtterance && self.matcher.tier1().irreversible(id) {
            return;
        }
        if self.stop_requested(req) {
            req.stopped = true;
            return;
        }
        // The routine's own app, in front or not: updated since it was
        // checked, or a version that could not be handled, runs nothing.
        if let Err(line) = self.check_version_before_run(id) {
            self.emit(UiEvent::Notice(line.clone()));
            req.fail_once(crate::outcome::NO_MATCH, || line);
            return;
        }
        let sentence = match req.say_as.take() {
            Some(s) => s,
            None => crate::everyday::sentence(&routine, slots, self.matcher.app_names(), &req.text),
        };
        self.intended(req, &sentence);
        if let Admission::Refused = self.admit(
            req,
            d,
            Target::Routine {
                id,
                sentence: &sentence,
            },
        ) {
            return;
        }
        // A learned routine that has not proven itself, or with a risky
        // step, runs only after a yes (the gate still asks for that step).
        if crate::learn::asks_first(&routine) || req.ask_learned.as_ref() == Some(id) {
            let question = crate::learn::question(&sentence);
            let decision = reflex_types::GateDecision {
                verdict: reflex_types::Verdict::Confirm,
                reasons: vec!["a routine learned from an earlier request".into()],
                countdown_ms: self.own_countdown_ms(),
            };
            if !self.parts.confirmer.confirm(&question, &decision) {
                self.emit(UiEvent::Step(format!("{question} not confirmed")));
                req.fail(crate::outcome::NOT_CONFIRMED, "not confirmed, nothing sent");
                return;
            }
        } else if d.tier == Tier::Decide
            && crate::tier2::asks_first(&routine, self.matcher.tier1().irreversible(id))
        {
            // Tier 2 picked it, and it is risky or not active: asked here,
            // whatever the gate thinks of each step (the gate still runs).
            let question = crate::tier2::question(&sentence);
            let decision = reflex_types::GateDecision {
                verdict: reflex_types::Verdict::Confirm,
                reasons: vec!["picked by the local model".into()],
                countdown_ms: self.own_countdown_ms(),
            };
            if !self.parts.confirmer.confirm(&question, &decision) {
                self.emit(UiEvent::Step(format!("{question} not confirmed")));
                req.fail(crate::outcome::NOT_CONFIRMED, "not confirmed, nothing sent");
                return;
            }
        }
        let app = routine.valid_for.as_ref().map(|v| v.app.clone());
        // A launch prepared for the app is kept only when the routine needs
        // the app running: one that quits, closes or hides it does not, so
        // the launch is undone.
        if let (Some(p), Some(a), true) = (req.prep.as_mut(), &app, needs_app_running(&routine)) {
            p.mark_used(a);
            if let Some(id) = req.prep_ids.get(a) {
                p.mark_used(id);
            }
        }
        let end = d
            .request_end_unix_ms
            .or(req.end_ms)
            .unwrap_or_else(now_unix_ms);
        req.end_ms.get_or_insert(end);
        let mut ctx = RunContext::new(req.id.clone(), req.text.clone(), d.tier)
            .with_routine(id.clone())
            .with_request_end(end);
        if let Some(app) = req.run_app.take() {
            ctx = ctx.with_app(app);
        }
        if let (Tier::Decide, Some(us)) = (d.tier, req.decide_us) {
            ctx = ctx.with_upstream(Clocks {
                inference_us: Some(us),
                ..Clocks::default()
            });
        }
        // A menu routine: the shortcut before the menu item, unless a route
        // proved faster (the matcher's ladder would put the item first).
        if let Some(order) = crate::menus::shortcut_first(&routine)
            .or_else(|| route_order(&routine, d.route.as_deref()))
        {
            ctx = ctx.with_route_order(order);
        }
        req.runs += 1;
        // A quit of an app that is not running delivers nothing: asked
        // before the run, as the run changes it. Unknown counts as running.
        let not_running = self.quit_targets_not_running(&routine);
        let order = crate::menus::shortcut_first(&routine)
            .or_else(|| route_order(&routine, d.route.as_deref()));
        self.show_me_before(&routine, order.as_deref());
        self.capture
            .set_rendering(Some((routine.clone(), slots.clone())));
        self.set_scope(Some(crate::confirms::RunScope {
            routine: id.clone(),
            // A request from the engine socket never uses a remembered yes.
            eligible: !req.remote && self.may_remember_yes(&routine, d.tier),
            menu: self.menu_prompt(&routine),
            apps: self.apps_of(&routine),
        }));
        let out = self.exec.run_routine(&routine, slots, &ctx, &req.cancel);
        let now = self.frontmost();
        self.fronts.note(now.as_ref());
        self.note_front(now.as_ref());
        self.set_scope(None);
        self.capture.set_rendering(None);
        self.report_run(req, &routine, &out);
        req.intents.push(intent_of(&routine, slots, &out));
        if crate::learn::is_learned(&routine) {
            self.record_learned_run(&routine, slots, &out);
        }
        let sent = self.mode != ExecMode::DryRun && delivered_something(&out, &not_running);
        *req.delivered.entry(id.clone()).or_default() |= sent;
        if d.tier == Tier::Reflex && self.mode != ExecMode::DryRun && !self.stop_requested(req) {
            let ok = matches!(out.status, RunStatus::Done);
            self.count_phrase(req, &routine, slots, ok);
        }
        if out.escalate && req.in_early {
            // Started before the key was released: nothing goes to a model
            // now. The end of the utterance decides again.
            if let Some(e) = req.early.as_mut() {
                e.failed = true;
            }
            self.emit(UiEvent::Step(format!(
                "{id} did not reach its goal: waiting for the end of the request"
            )));
            return;
        }
        if out.escalate && self.parts.planner.is_some() && !self.stop_requested(req) {
            self.emit(UiEvent::Notice(format!(
                "{id} did not reach its goal: asking the fallback"
            )));
            req.failure = None;
            req.failure_kind = None;
            self.fallback(req, d);
        }
    }

    /// "Switch back": the frontmost app's own command of the same words
    /// when it has one, else the open routine of the app that was in front
    /// before the current one, only while that app runs. Nothing runs
    /// otherwise; the app switcher's key is never posted.
    fn switch_back(&mut self, req: &mut Request, d: &Decision) {
        let mut via = d.clone();
        via.route = None;
        via.slots = SlotValues::default();
        if let Some(front) = self.front.clone() {
            if let Some(own) = crate::everyday::front_menu_routine(
                self.matcher.tier1().routines(),
                &front,
                &req.text,
            ) {
                via.routine = Some(own.clone());
                self.fire(req, &via, &own, &SlotValues::default());
                return;
            }
        }
        // The activation history once the shell has reported one; until
        // then (a one-shot run) the apps this session saw in front.
        let previous = match &self.parts.activations {
            Some(a) if a.fed() => a.previous_app(),
            _ => self.fronts.previous().cloned(),
        };
        let Some(app) = previous else {
            self.emit(UiEvent::Notice("no earlier app to switch back to".into()));
            req.fail(
                crate::outcome::APP_UNREACHABLE,
                "no earlier app to switch back to",
            );
            return;
        };
        let name = self.matcher.app_display_name(&app);
        if !matches!(self.parts.source.running(&app), Ok(true)) {
            self.emit(UiEvent::Notice(format!(
                "{name} is not running: not switching back"
            )));
            req.fail(
                crate::outcome::APP_UNREACHABLE,
                format!("{name} is not running"),
            );
            return;
        }
        let Some(open) = crate::everyday::open_routine_of(self.matcher.tier1().routines(), &app)
        else {
            req.fail(
                crate::outcome::APP_UNREACHABLE,
                format!("no routine brings {name} forward"),
            );
            return;
        };
        via.routine = Some(open.clone());
        via.explanation = format!("switch back to {name}");
        req.say_as = Some(crate::everyday::back_to(&name));
        self.fire(req, &via, &open, &SlotValues::default());
    }

    /// The apps the routine's quit steps name that are known not to run.
    fn quit_targets_not_running(&self, routine: &Routine) -> Vec<String> {
        let Some(apps) = &self.parts.apps else {
            return Vec::new();
        };
        routine
            .routes
            .iter()
            .flat_map(|r| r.steps())
            .filter_map(|s| match &s.action {
                StepAction::Quit(a) => Some(a.clone()),
                _ => None,
            })
            .filter(|a| matches!(apps.is_running(&AppId::from(a.as_str())), Ok(false)))
            .collect()
    }

    fn set_scope(&self, scope: Option<crate::confirms::RunScope>) {
        if let Ok(mut s) = self.scope.lock() {
            *s = scope;
        }
    }

    /// Whether a yes for a step of this run may be remembered and used
    /// (D40): a tier 1 run, not a dry run, of an active, reversible routine
    /// with no declared risk that the matcher does not treat as
    /// irreversible.
    fn may_remember_yes(&self, routine: &Routine, tier: Tier) -> bool {
        // A menu routine is marked irreversible with the risk `menu`: the
        // one exception, asked on first use then remembered.
        tier == Tier::Reflex
            && self.mode != ExecMode::DryRun
            && (crate::menus::first_use_only(routine)
                || (routine.status == reflex_types::Status::Active
                    && routine.reversible
                    && !self.matcher.tier1().irreversible(&routine.id)
                    && !routine
                        .routes
                        .iter()
                        .flat_map(|r| r.steps())
                        .any(|s| s.risk.is_some())))
    }

    /// What a menu routine's first-use prompt names: the app's display name
    /// and the item's title as written in the app (the press-by-title
    /// step's title, else the routine's trigger). `None` for any other
    /// routine.
    /// The apps `routine` acts on (its own app, and the apps its steps
    /// launch or quit), with their display names, for its questions.
    fn apps_of(&self, routine: &Routine) -> Vec<(String, String)> {
        let mut ids: Vec<String> = routine
            .valid_for
            .iter()
            .map(|v| v.app.as_str().to_owned())
            .collect();
        for step in routine.routes.iter().flat_map(|r| r.steps()) {
            if let StepAction::Launch(a) | StepAction::Quit(a) = &step.action {
                ids.push(a.clone());
            }
        }
        ids.sort();
        ids.dedup();
        ids.into_iter()
            .map(|id| {
                let name = self.matcher.app_display_name(&AppId::from(id.as_str()));
                (id, name)
            })
            .collect()
    }

    fn menu_prompt(&self, routine: &Routine) -> Option<crate::confirms::MenuPrompt> {
        if !crate::menus::is_menu_routine(routine) {
            return None;
        }
        let app = routine
            .valid_for
            .as_ref()
            .map(|v| self.menu_scanner.installed(&v.app).name)
            .unwrap_or_default();
        let item = routine
            .routes
            .iter()
            .flat_map(|r| r.steps())
            .find_map(|s| match &s.action {
                StepAction::AxPress(sel) => sel.title.clone(),
                _ => None,
            })
            .or_else(|| routine.triggers.first().cloned())
            .unwrap_or_default();
        Some(crate::confirms::MenuPrompt { app, item })
    }

    fn report_run(&self, req: &mut Request, routine: &Routine, out: &RunOutcome) {
        if let Some(r) = &out.route_result {
            self.parts
                .loader
                .record_route(&routine.id, &r.key, r.ok, r.time_to_done_ms);
        }
        for s in &out.steps {
            self.emit(UiEvent::Step(describe_step(s)));
        }
        for n in &out.notes {
            self.emit(UiEvent::Notice(n.clone()));
        }
        let fail = |why: String| Some(why);
        let failure = match &out.status {
            RunStatus::Done | RunStatus::DryRun => None,
            RunStatus::NotConfirmed => fail("not confirmed, nothing sent".into()),
            RunStatus::CheckFailed { explanation } => fail(explanation.clone()),
            RunStatus::Failed(e) => fail(e.to_string()),
            RunStatus::Stopped => {
                req.stopped = true;
                None
            }
            RunStatus::NoRoute => fail(format!("no route of {} can run", routine.id)),
            RunStatus::DeliveredGoalUnverified { .. } => fail("delivered, goal unverified".into()),
            RunStatus::GoalNotReached { explanation } => {
                fail(format!("goal not reached: {explanation}"))
            }
        };
        let kind = crate::outcome::of_run(out);
        if let Some(f) = failure {
            let app = match &out.status {
                RunStatus::Failed(e) => crate::outcome::app_of_error(e).cloned(),
                _ => None,
            }
            .or_else(|| routine.valid_for.as_ref().map(|v| v.app.clone()));
            let f = self
                .automation_line(routine, out)
                .or_else(|| self.user_line(kind, app.as_ref()))
                .unwrap_or(f);
            req.fail(kind, f);
        } else if kind == crate::outcome::GOAL_ALREADY_TRUE {
            req.already = true;
        }
    }

    /// The line for a run whose Apple Event call did not happen for lack of
    /// Automation consent: "Reflex needs permission to control System
    /// Events", and how to grant it. `None` for any other failure, and when
    /// the probe says the consent is there.
    fn automation_line(&self, routine: &Routine, out: &RunOutcome) -> Option<String> {
        use crate::automation::{needs_line, target_name, target_of_call, AutomationState};
        let call_of = |a: &reflex_types::StepAction| match a {
            reflex_types::StepAction::Call { name, .. } => target_of_call(name),
            _ => None,
        };
        // The calls that did not happen, with the executor's reason: a
        // failed step, or a route skipped because the sink refused its
        // first action (how the Automation check refuses: nothing sent).
        let mut refused: Vec<(&'static str, String)> = Vec::new();
        for st in &out.steps {
            if let (StepStatus::Failed(e), Some(t)) = (&st.status, call_of(&st.record.action)) {
                refused.push((t, e.to_string()));
            }
        }
        for skip in &out.skipped {
            let reflex_act::SkipReason::Unsupported(why) = &skip.reason else {
                continue;
            };
            let first = routine
                .routes
                .get(skip.index)
                .and_then(|r| r.steps().into_iter().next().map(|s| s.action));
            if let Some(t) = first.as_ref().and_then(call_of) {
                refused.push((t, why.clone()));
            }
        }
        refused.into_iter().find_map(|(target, why)| {
            let state = match &self.parts.automation {
                Some(p) => p.status(target),
                None => AutomationState::Unknown,
            };
            let missing = matches!(state, AutomationState::Denied | AutomationState::NotAsked);
            let said = crate::automation::is_automation_refusal(&why);
            (missing || (said && state != AutomationState::Granted))
                .then(|| needs_line(target_name(target).unwrap_or(target), state))
        })
    }

    /// The table's line for a kind about one app ([`crate::outcome::user_line`]),
    /// the app by its display name.
    fn user_line(&self, kind: &str, app: Option<&AppId>) -> Option<String> {
        let name = app.map_or_else(
            || "The app".to_owned(),
            |a| self.matcher.app_names().display(a.as_str()),
        );
        crate::outcome::user_line(kind, &name)
    }

    // ----- Fallback -----

    fn connect_in_background(&mut self) {
        let Some(planner) = self.parts.planner.clone() else {
            return;
        };
        if self.connected.load(Ordering::SeqCst) || self.connecting.is_some() {
            return;
        }
        let connected = self.connected.clone();
        let cancel = self.connect_cancel.clone();
        self.connecting = Some(std::thread::spawn(move || {
            if open_planner(planner.as_ref(), &cancel).is_ok() && !cancel.is_cancelled() {
                connected.store(true, Ordering::SeqCst);
            }
        }));
    }

    fn ensure_connected(
        &mut self,
        planner: &Arc<dyn Planner>,
        cancel: &CancelToken,
    ) -> Result<(), String> {
        if let Some(h) = self.connecting.take() {
            let _ = h.join();
        }
        if self.connected.load(Ordering::SeqCst) {
            return Ok(());
        }
        open_planner(planner.as_ref(), cancel).map_err(|e| e.to_string())?;
        self.connected.store(true, Ordering::SeqCst);
        Ok(())
    }

    fn fallback(&mut self, req: &mut Request, d: &Decision) {
        self.fallback_with(req, d, None);
    }

    /// True when the planner could start now for this request with
    /// nothing asked first: not held for the end of a spoken request, a
    /// planner, no stop, step planning allowed in the app in front, and no
    /// correction the user must confirm ([`Session::admit`] would go).
    fn plan_can_start(&self, req: &Request, d: &Decision) -> bool {
        !early_hold(req)
            && self.parts.planner.is_some()
            && !self.stop_requested(req)
            && self.plan_allowed_for(req)
            && matches!(
                weigh(
                    d.correction.as_ref(),
                    d.confirm_correction,
                    &req.inherited,
                    true,
                    false,
                    &req.text,
                ),
                Guard::Go(_)
            )
    }

    /// An escalation the routine pick and the planner may both answer:
    /// the pick, the planner's connection, its tree read and its first
    /// turn go out at the same time instead of one after the other, when
    /// the pick may run ([`Session::try_pick`]'s rules), the planner could
    /// start with nothing asked ([`Session::plan_can_start`]), and the
    /// per-request cap allows both calls together
    /// ([`Parts::parallel_spend`]). `false`: none of that holds, nothing
    /// was sent, and the caller goes on one after the other as before.
    ///
    /// Nothing the planner plans is run or shown before the pick is
    /// settled (see [`Session::fallback_with`]).
    fn pick_and_plan(&mut self, req: &mut Request, d: &Decision) -> bool {
        if req.picked || early_hold(req) || !matches!(d.stage, Stage::Final | Stage::Typed) {
            return false;
        }
        let Some(spend) = self.parts.parallel_spend.clone() else {
            return false;
        };
        if !self.plan_can_start(req, d) {
            return false;
        }
        let Some(ask) = self.pick_options(req) else {
            return false;
        };
        if !spend(&ask.sent, &ask.options) {
            return false;
        }
        req.picked = true;
        let pending = self.send_pick(req, ask);
        self.fallback_with(req, d, Some(pending));
        true
    }

    /// The pick sent beside the planner, settled as [`Session::try_pick`]
    /// and [`Session::offer_pick`] would settle it, without running,
    /// asking or offering anything yet.
    fn pick_beside_plan(&mut self, req: &mut Request, pending: &PendingPick) -> Beside {
        use crate::pick::Picked;
        let answer = match self.await_pick(req, pending) {
            PickWait::Answer(a) => a,
            PickWait::Stopped => return Beside::Ended,
            PickWait::Lost => return Beside::Plan,
        };
        match crate::pick::classify(answer) {
            Picked::Cancelled => {
                req.stopped = true;
                Beside::Ended
            }
            Picked::Budget(line) => {
                self.emit(UiEvent::Notice(line.into()));
                req.fail(crate::outcome::NO_MATCH, line);
                Beside::Ended
            }
            Picked::Failed(why) => {
                self.emit(UiEvent::Notice(format!("could not ask the model: {why}")));
                Beside::Plan
            }
            Picked::Nothing => Beside::Plan,
            Picked::Routine(p)
                if !pending
                    .options
                    .iter()
                    .any(|o| Some(&o.id) == p.routine.as_ref()) =>
            {
                Beside::Plan
            }
            Picked::Routine(p) => match self.pick_route(req, &p) {
                PickRoute::NotOffered => Beside::Plan,
                PickRoute::Planned(line) => {
                    self.emit(UiEvent::Step(line));
                    Beside::Plan
                }
                PickRoute::Offer(_) => Beside::Pick(p),
            },
        }
    }

    /// The fallback; with `pending`, a routine pick sent at the same time
    /// ([`Session::pick_and_plan`]). Then the planner runs on a thread of
    /// its own while this one waits for the pick, and every event it sends
    /// waits at a gate: no step is delivered and nothing is shown before
    /// the pick answered nothing or was turned down by the usual rules
    /// (coverage, several parts, another app…). A pick that would be
    /// offered cancels the planner, and runs or asks exactly as a pick
    /// asked alone. A stop cancels both.
    fn fallback_with(&mut self, req: &mut Request, d: &Decision, pending: Option<PendingPick>) {
        // Anything that would stop the planner before it starts settles
        // the pick first, as one after the other.
        let pending = match pending {
            Some(p) if self.plan_can_start(req, d) => Some(p),
            Some(p) => {
                match self.await_pick(req, &p) {
                    PickWait::Answer(a) => {
                        if self.settle_pick(req, d, &p, a) {
                            return;
                        }
                    }
                    PickWait::Stopped => return,
                    PickWait::Lost => {}
                }
                None
            }
            None => None,
        };
        let parallel = pending.is_some();
        // Nothing goes to the planner before the end of a spoken request:
        // not from an early run, not while the key is held before a final.
        if early_hold(req) {
            self.emit(UiEvent::Step(
                "the fallback waits for the end of the request".into(),
            ));
            return;
        }
        let Some(planner) = self.parts.planner.clone() else {
            req.fail_once(crate::outcome::NO_MATCH, || "no match".into());
            return;
        };
        if self.stop_requested(req) {
            req.stopped = true;
            return;
        }
        // Step planning sends the app's tree to the provider: only for an
        // app on `fallback.plan_apps`, checked on the app the plan starts
        // in (the one the request names first, else the one in front)
        // before anything is asked, connected or sent.
        let app = self.plan_start_app(req);
        let app_map = app
            .as_ref()
            .and_then(|a| self.store.app_map(a).ok().flatten());
        if !crate::fallback::plan_allowed(
            &self.parts.plan_apps,
            app.as_ref(),
            app_map.as_ref().map(|m| m.bundle_id.as_str()),
        ) {
            let (line, short) = match &app {
                Some(a) => (
                    format!(
                        "step planning is not allowed in {} (fallback.plan_apps)",
                        self.matcher.app_display_name(a)
                    ),
                    PLAN_OFF_LINE,
                ),
                None => (
                    "step planning needs an app in front".to_owned(),
                    PLAN_NO_APP_LINE,
                ),
            };
            self.emit(UiEvent::Notice(line));
            req.fail_once(crate::outcome::PLAN_NOT_ALLOWED, || short.into());
            return;
        }
        // The planner is called only with what the guard admits: corrections
        // confirmed, on-screen targets put back as heard.
        let Admission::Go(text) = self.admit(req, d, Target::Plan) else {
            return;
        };
        // Beside a pick, the planner has a cancel of its own (a pick that
        // wins cancels it alone), its connection is opened on its thread,
        // and the request is a planned one only once the pick is settled.
        let cancel = if parallel {
            CancelToken::new()
        } else {
            req.cancel.clone()
        };
        let mut warm = None;
        if parallel {
            warm = Some((self.connecting.take(), self.connected.clone()));
        } else {
            req.tier = Tier::Plan;
            self.intended(req, &format!("Working out: {text}"));
            if let Err(e) = self.ensure_connected(&planner, &cancel) {
                req.fail(crate::outcome::PLANNER_FAILED, format!("fallback: {e}"));
                return;
            }
        }
        let backend = planner.backend();
        let plan_req = PlanRequest {
            request: text.clone(),
            now_unix_ms: now_unix_ms(),
            app: app.clone(),
            backend,
            audio: match backend {
                PlanBackend::Realtime => self
                    .parts
                    .transcriber
                    .as_ref()
                    .and_then(|t| t.last_utterance_audio()),
                PlanBackend::Text => None,
            },
            app_map,
            show_only: false,
        };
        // The app the plan acts on: the one in front at the start, then
        // each app the plan moves to, allowed apps only (`step_app`).
        let current = Arc::new(Mutex::new(app.clone()));
        let handed: Arc<Mutex<Option<(Instant, AxTree)>>> = Arc::default();
        let observer = TreeObserver {
            source: self.parts.source.clone(),
            deep: self.parts.draw.source.clone(),
            app: current.clone(),
            read: req.timing.tree.clone(),
            handed: handed.clone(),
        };
        let allowed = {
            let store = self.store.clone();
            let plan_apps = self.parts.plan_apps.clone();
            move |a: &AppId| {
                let map = store.app_map(a).ok().flatten();
                crate::fallback::plan_allowed(
                    &plan_apps,
                    Some(a),
                    map.as_ref().map(|m| m.bundle_id.as_str()),
                )
            }
        };
        let resolve = {
            let installed = self.parts.loader.installed_apps();
            move |name: &str| {
                let name = name.trim();
                installed
                    .iter()
                    .find(|a| a.name.eq_ignore_ascii_case(name))
                    .map_or_else(
                        || AppId::from(name.to_owned()),
                        |a| AppId::from(a.bundle_id.clone()),
                    )
            }
        };
        let front_source = self.parts.source.clone();
        let mut refused: Option<AppId> = None;
        // The model's last reply: the outcome when it answered instead of
        // acting (`PlanStats::answered_without_steps`).
        let mut last_reply: Option<String> = None;
        let end = req.end_ms.unwrap_or_else(now_unix_ms);
        let mut ctx =
            RunContext::new(req.id.clone(), text.clone(), Tier::Plan).with_request_end(end);
        if let Some(a) = &app {
            ctx = ctx.with_app(a.clone());
        }
        // Esc twice cancels the planner too, even while it waits on the
        // network.
        // The request's own cancel (a new request, the socket's cancel,
        // hands-free) reaches a planner beside a pick the same way.
        let watching = Arc::new(AtomicBool::new(true));
        let watcher = {
            let (kill, cancel, watching, outer) = (
                self.parts.kill.clone(),
                cancel.clone(),
                watching.clone(),
                req.cancel.clone(),
            );
            std::thread::spawn(move || {
                while watching.load(Ordering::SeqCst) {
                    if kill.stop_requested() || outer.is_cancelled() {
                        cancel.cancel();
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(25));
                }
            })
        };
        let exec = self.exec.clone();
        let events = self.events.clone();
        let mut steps: Vec<StepOutcome> = Vec::new();
        // The plan's slot names, for the resolution record (no value: a
        // plan's slots have no declaration saying what is secret).
        let mut plan_slots: std::collections::BTreeSet<String> = Default::default();
        if !parallel {
            req.runs += 1;
        }
        // Learning: the run is traced, only in an allowed app (checked
        // above), never for a request with a restart or a word read on the
        // screen. The executor's records reach the trace through the
        // capture, after redaction.
        let tracer = self.tracer(req, &text, app.clone(), backend);
        if let Some(t) = &tracer {
            self.capture.set_tap(Some(t.clone()));
        }
        let vocabulary = self.plan_vocabulary(app.as_ref());
        let vocab_planner = self.parts.vocab.as_ref().and_then(|v| v.planner.clone());
        let mut on_event = |ev: PlanEvent| match ev {
            PlanEvent::Step { step, timing } => {
                if cancel.is_cancelled() {
                    return Feedback::Stop;
                }
                if let Some(t) = &tracer {
                    t.begin_step(step.clone(), timing);
                }
                plan_slots.extend(step.slots.keys().cloned());
                let last = current.lock().ok().and_then(|c| c.clone());
                let target = match crate::fallback::step_app(
                    &step.action,
                    front_source.frontmost().ok(),
                    last.as_ref(),
                    &allowed,
                    &resolve,
                ) {
                    Ok(t) => t,
                    Err(app) => {
                        refused = Some(app);
                        return Feedback::Stop;
                    }
                };
                if let Ok(mut c) = current.lock() {
                    c.clone_from(&target);
                }
                let mut c = ctx.clone();
                if let Some(t) = target {
                    c = c.with_app(t);
                }
                let c = c.with_upstream(Clocks {
                    observation_us: timing.observation_us,
                    transport_us: timing.transport_us,
                    inference_us: timing.inference_us,
                    ..Clocks::default()
                });
                let (o, fb) = exec.run_plan_step(&step, &c, steps.len(), &cancel);
                // The tree the check passed on, read in full or showing an
                // open context menu: the planner's next observation,
                // instead of a read of its own.
                if let (StepStatus::Done, Some(after)) = (&o.status, &o.after) {
                    if handed_over(after) {
                        if let Ok(mut h) = handed.lock() {
                            *h = Some((Instant::now(), after.clone()));
                        }
                    }
                }
                events(UiEvent::Step(describe_step(&o)));
                steps.push(o);
                fb
            }
            PlanEvent::Reply(text) => {
                last_reply = Some(text.clone());
                events(UiEvent::Reply {
                    id: 0,
                    text,
                    speak: true,
                });
                Feedback::Ok
            }
            // Pointing is deferred (MVP): nothing is drawn.
            PlanEvent::Annotate(_) => Feedback::Ok,
        };
        // Custom instructions and the short memory: on planner calls only.
        // The user's free-text preferences go with the custom instructions,
        // under the same rules (D59).
        let mut with_prefs = self.parts.plan_context.instructions.clone();
        let notes = self.prefs.planner_text();
        if !notes.is_empty() {
            let global = with_prefs.global().trim().to_owned();
            with_prefs.set_global(&if global.is_empty() {
                notes
            } else {
                format!("{global}\n\n{notes}")
            });
        }
        let instructions = &with_prefs;
        let memory = self.allowed_memory();
        let context = reflex_plan::PlanContext {
            vocabulary: vocabulary.as_ref(),
            instructions: (!instructions.is_empty()).then_some(instructions),
            memory: (self.parts.plan_context.memory && !memory.is_empty()).then_some(&memory),
            // Pointer gestures only when this executor may send them.
            pointer: self.exec.pixel_route(),
        };
        let has_context = context.vocabulary.is_some()
            || context.instructions.is_some()
            || context.memory.is_some()
            || context.pointer;
        // Every event waits at the gate while a pick beside the planner
        // is not settled.
        let gate = PlanGate::default();
        let first_byte = req.timing.first_byte.clone();
        let mut gated = |ev: PlanEvent| {
            let _ = first_byte.set(Instant::now());
            if parallel && !gate.pass(&cancel) {
                return Feedback::Stop;
            }
            on_event(ev)
        };
        let run = |on_event: &mut dyn FnMut(PlanEvent) -> Feedback| match &vocab_planner {
            Some(vp) if has_context => {
                vp.plan_with_context(&plan_req, &observer, &cancel, on_event, context)
            }
            _ => planner.plan(&plan_req, &observer, &cancel, on_event),
        };
        let (result, beside) = match &pending {
            None => (Ok(run(&mut gated)), Beside::Plan),
            Some(pending) => std::thread::scope(|scope| {
                let planning = scope.spawn(|| {
                    if let Some((connecting, connected)) = warm {
                        if let Some(h) = connecting {
                            let _ = h.join();
                        }
                        if !connected.load(Ordering::SeqCst) {
                            open_planner(planner.as_ref(), &cancel).map_err(|e| e.to_string())?;
                            connected.store(true, Ordering::SeqCst);
                        }
                    }
                    Ok(run(&mut gated))
                });
                let beside = self.pick_beside_plan(req, pending);
                if matches!(beside, Beside::Plan) {
                    // The request is a planned one from here, as when the
                    // planner starts after the pick.
                    req.tier = Tier::Plan;
                    req.runs += 1;
                    self.intended(req, &format!("Working out: {text}"));
                    gate.settle(true);
                } else {
                    cancel.cancel();
                    gate.settle(false);
                }
                let result = planning
                    .join()
                    .unwrap_or_else(|_| Err("the planner's thread failed".to_owned()));
                (result, beside)
            }),
        };
        watching.store(false, Ordering::SeqCst);
        let _ = watcher.join();
        match beside {
            Beside::Plan => {}
            Beside::Ended => {
                // Stopped, or the pick ended the request (over budget):
                // nothing of the plan ran.
                self.capture.set_tap(None);
                return;
            }
            Beside::Pick(p) => {
                // The pick runs, or asks, as a pick asked alone; the plan
                // was cancelled before any of it ran.
                self.capture.set_tap(None);
                let wording = pending.map(|p| p.wording).unwrap_or_default();
                if !self.offer_pick(req, d, &wording, p) {
                    self.fallback(req, d);
                }
                return;
            }
        }
        let result = match result {
            Ok(r) => r,
            Err(e) => {
                self.capture.set_tap(None);
                req.fail(crate::outcome::PLANNER_FAILED, format!("fallback: {e}"));
                return;
            }
        };
        // The plan moved to an app off the list: stopped before that step,
        // nothing of that app read or sent.
        if let Some(app) = refused {
            self.capture.set_tap(None);
            let line = format!(
                "step planning is not allowed in {} (fallback.plan_apps)",
                self.matcher.app_display_name(&app)
            );
            self.emit(UiEvent::Notice(line));
            req.fail(crate::outcome::PLAN_NOT_ALLOWED, PLAN_OFF_LINE);
            return;
        }
        // The goal the planner declared (step loop): the executor waits for
        // it in a live mode, and a goal that did not hold is a failure.
        let stats = self.parts.plan_stats.as_ref().map(|f| f());
        if let Some(s) = &stats {
            eprintln!("{}", crate::fallback::describe_plan_stats(s));
        }
        let goal_text = stats.as_ref().and_then(|s| s.goal.clone());
        let goal: Option<Result<reflex_types::Predicate, _>> = goal_text.as_deref().map(str::parse);
        // The goal is judged in the app the plan ended in.
        if let Some(last) = current.lock().ok().and_then(|c| c.clone()) {
            ctx = ctx.with_app(last);
        }
        let record = self.exec.finish_plan(
            &ctx,
            &steps,
            goal.as_ref().and_then(|g| g.as_ref().ok()),
            &cancel,
        );
        self.capture.set_tap(None);
        req.intents.push(reflex_types::IntentRecord {
            routine: None,
            verb: None,
            app: app.clone(),
            slots: plan_slots
                .iter()
                .map(|n| reflex_types::SlotRecord::undeclared(n))
                .collect(),
            skipped: false,
        });
        // The trace, kept for the end of the request only when this plan
        // succeeded below.
        let traced = tracer
            .and_then(|t| t.finish(reflex_types::LlmUsage::default()))
            .filter(|(trace, _)| trace.verified());
        if cancel.is_cancelled() || self.stop_requested(req) {
            req.stopped = true;
            return;
        }
        if result.is_err() && stats.as_ref().is_some_and(|s| s.goal_unknown) {
            // The goal could be neither proven nor refuted (a partial
            // read): not verified, never claimed as reached nor as missed.
            // Kind: a check that did not pass, as for a routine whose goal
            // went unverified.
            req.fail(crate::outcome::CHECK_FAILED, PLAN_NOT_VERIFIED);
            return;
        }
        if let Err(e) = result {
            // The planner's own kind: a goal that did not hold is a failed
            // check, a refused app is not allowed, anything else failed.
            req.fail(e.outcome(), format!("fallback: {e}"));
            return;
        }
        if matches!(goal, Some(Err(_))) {
            req.fail(
                crate::outcome::PLANNER_FAILED,
                "the fallback's goal could not be read",
            );
            return;
        }
        if stats.as_ref().and_then(|s| s.goal_reached) == Some(false) {
            req.fail(
                crate::outcome::CHECK_FAILED,
                "the fallback did not reach its goal",
            );
            return;
        }
        if let Some(bad) = steps
            .iter()
            .find(|s| !s.ok() && s.status != StepStatus::Skipped)
        {
            let why = match &bad.status {
                StepStatus::NotConfirmed => "not confirmed, nothing sent".into(),
                StepStatus::CheckFailed { explanation } => explanation.clone(),
                StepStatus::Failed(e) => e.to_string(),
                other => format!("{other:?}"),
            };
            let kind = crate::outcome::of_step(bad);
            let app = match &bad.status {
                StepStatus::Failed(e) => crate::outcome::app_of_error(e).cloned(),
                _ => None,
            };
            let why = self.user_line(kind, app.as_ref()).unwrap_or(why);
            req.fail(kind, why);
        } else if steps.is_empty() {
            // The model answered, asked or declined instead of acting: its
            // reply is the reason, not "no action".
            let answered = stats.as_ref().is_some_and(|s| s.answered_without_steps);
            let why = match last_reply.as_deref().map(str::trim) {
                Some(reply) if answered && !reply.is_empty() => reply.to_owned(),
                _ => "the fallback proposed no action".to_owned(),
            };
            req.fail(crate::outcome::PLANNER_FAILED, why);
        } else if !record.ok && self.mode != ExecMode::DryRun {
            req.fail(
                crate::outcome::PLANNER_FAILED,
                "the fallback did not finish",
            );
        } else if self.mode != ExecMode::DryRun {
            req.learn = traced;
        }
    }

    /// A trace recorder for this step-planned request, when learning is on
    /// with a provider and no correction of the request (own or inherited)
    /// is a restart or a word read on the screen.
    fn tracer(
        &self,
        req: &Request,
        text: &str,
        app: Option<AppId>,
        backend: PlanBackend,
    ) -> Option<Arc<reflex_learn::TraceRecorder>> {
        if !self.parts.learn.active() || self.mode == ExecMode::DryRun {
            return None;
        }
        let corrections = req
            .corrected
            .iter()
            .chain(req.inherited.iter())
            .flat_map(|c| c.corrections.iter());
        if crate::learn::corrections_block(corrections) {
            return None;
        }
        Some(Arc::new(reflex_learn::TraceRecorder::new(
            &req.id,
            text,
            app,
            backend,
            Some(self.parts.source.clone()),
        )))
    }

    /// Learns from a request's verified trace on a thread of its own: the
    /// request is over, nothing waits for it. A routine stored is put in
    /// use before the next request.
    fn learn_in_background(
        &mut self,
        trace: reflex_types::Trace,
        secrets: reflex_learn::TraceSecrets,
    ) {
        let Some(source) = self.parts.learn.source.clone() else {
            return;
        };
        if !self.parts.learn.enabled {
            return;
        }
        // One job at a time: an earlier one is waited for.
        self.wait_learning();
        let lift = self.parts.learn.lift;
        let store = self.store.clone();
        let events = self.events.clone();
        let pending = self.menus_pending.clone();
        let tx = self.input_tx.clone();
        // Cancelled when the fallback is switched or turned off.
        let cancel = self.connect_cancel.clone();
        self.learning = Some(std::thread::spawn(move || {
            let out = crate::learn::learn(&trace, secrets, &source, lift, store, &cancel);
            if matches!(out, crate::learn::Outcome::Learned(_)) {
                pending.store(true, Ordering::SeqCst);
                if let Some(tx) = tx {
                    let _ = tx.send(Input::MenusScanned);
                }
            }
            events(UiEvent::Notice(out.line()));
        }));
    }

    /// Waits for the learning job in progress, if any, and puts what it
    /// stored in use. For tests and the end of a session.
    pub fn wait_learning(&mut self) {
        if let Some(h) = self.learning.take() {
            let _ = h.join();
        }
        if self.current.is_none() {
            self.apply_menus();
        }
    }

    /// Runs a learned routine that tier 1 matched but that is not active
    /// (shadow or demoted): only when learning is on, on a final or typed
    /// request, and always after the user's yes (forced in `fire`,
    /// whatever the routine's status). Only when the request, matched
    /// again, gives exactly one such routine, at or above its `accept`
    /// threshold, with every slot filled: an ambiguous or unresolved slot,
    /// or two candidates, runs nothing here. An active learned routine is
    /// never run through this path: only tier 1's confident match fires it.
    fn try_learned(&mut self, req: &mut Request, d: &Decision) -> bool {
        if !self.parts.learn.enabled
            || early_hold(req)
            || !matches!(d.stage, Stage::Final | Stage::Typed)
        {
            return false;
        }
        let text = d
            .correction
            .as_ref()
            .map_or_else(|| req.text.clone(), |c| c.text.clone());
        let tier1 = self.matcher.tier1();
        let Ok(result) = tier1.match_text(&text) else {
            return false;
        };
        let learned_inactive = |id: &RoutineId| {
            tier1.routine(id).is_some_and(|r| {
                crate::learn::is_learned(r) && r.status != reflex_types::Status::Active
            })
        };
        let candidates: Vec<&reflex_match::Tier1Match> = result
            .shadow
            .iter()
            .filter(|m| learned_inactive(&m.routine))
            .collect();
        let Some(first) = candidates.first() else {
            return false;
        };
        if candidates.iter().any(|m| m.routine != first.routine) {
            return false;
        }
        let Some(m) = candidates
            .iter()
            .find(|m| m.complete() && m.confidence >= m.accept)
        else {
            return false;
        };
        // The decision must have named it too.
        if !d.would_have_fired.iter().any(|h| h.routine == m.routine) {
            return false;
        }
        let (id, slots) = (m.routine.clone(), m.slots.clone());
        let mut via = d.clone();
        via.tier = Tier::Reflex;
        via.action = Action::Fire;
        via.routine = Some(id.clone());
        via.slots = slots.clone();
        via.route = None;
        via.explanation = "a learned routine, not proven yet".into();
        req.tier = Tier::Reflex;
        req.ask_learned = Some(id.clone());
        self.fire(req, &via, &id, &slots);
        req.ask_learned = None;
        true
    }

    /// Updates a learned routine's promotion after a run of it: a clean
    /// run counts, a failed check demotes it, anything else changes
    /// nothing. A change is put in use before the next request.
    fn record_learned_run(&mut self, routine: &Routine, slots: &SlotValues, out: &RunOutcome) {
        if self.mode == ExecMode::DryRun || self.parts.no_learn {
            return;
        }
        let run = reflex_learn::Run {
            result: crate::learn::run_result(out),
            slots: <reflex_learn::SlotFingerprint as reflex_learn::FingerprintOf>::of_values(slots),
        };
        match reflex_learn::record_run(self.store.as_ref(), &routine.id, &run) {
            Ok(t) if t.changed(routine.status, &routine.promotion) => {
                use reflex_learn::Reason;
                let line = match t.reason {
                    Reason::Promoted => {
                        Some("A learned routine has proven itself: it now runs without asking")
                    }
                    Reason::Demoted => {
                        Some("A learned routine failed its check: it asks again before it runs")
                    }
                    _ => None,
                };
                if let Some(line) = line {
                    self.emit(UiEvent::Notice(line.into()));
                }
                self.menus_pending.store(true, Ordering::SeqCst);
            }
            Ok(_) => {}
            Err(e) => self.emit(UiEvent::Notice(format!("learned routine: {e}"))),
        }
    }

    // ----- End of a request -----

    fn finish(&mut self, mut req: Request) {
        self.end_pointer();
        // Replaced by a new request (barge-in), here or from the shell's
        // reader while it ran.
        let replaced = req.replaced || self.replaced.swap(false, Ordering::SeqCst);
        if replaced {
            req.replaced = true;
            req.stopped = true;
            // Its question is not asked any more.
            req.ask = None;
        }
        // The question this request asked stays open for the next one; any
        // other request ends an earlier question.
        // A press with no words leaves an open question open: it was not
        // an answer.
        if !(req.nothing_heard && req.runs == 0) {
            self.pending_ask = req.ask.take().filter(|_| !req.dropped || req.asked);
        }
        if !req.undo {
            self.last_phrase = req.phrase.take();
        }
        if let Some(prep) = req.prep.take() {
            let quit = self.exec.release(prep);
            if !quit.is_empty() {
                let names: Vec<&str> = quit.iter().map(AppId::as_str).collect();
                self.emit(UiEvent::Notice(format!(
                    "quit apps prepared and not used: {}",
                    names.join(", ")
                )));
            }
        }
        let runs = self.capture.take();
        self.vocab.busy.store(false, Ordering::SeqCst);
        let own = req.corrected.clone().filter(|c| !c.corrections.is_empty());
        // What the record says the request was: on-screen names put back as
        // heard, for its own corrections and the inherited ones.
        let record_text = crate::vocab::redact(
            &own.as_ref()
                .map_or_else(|| req.text.clone(), |c| crate::vocab::scrub(c).record.text),
            &hidden_of(&req.inherited),
        );
        self.capture.set_text(None);
        self.capture.set_hidden(Vec::new());
        self.capture.set_rendering(None);
        if req.asked {
            // A slot question: its answer, the next request, is weighed with
            // these corrections (the inherited ones and its own, both kept).
            let mut all = req.inherited.clone();
            all.extend(own);
            if !all.is_empty() {
                self.vocab.slot_answer = Some(all);
            }
        } else if (req.dropped || !req.reached)
            && !req.inherited.is_empty()
            && self.vocab.slot_answer.is_none()
        {
            // Never heard or dropped: the answer is still to come.
            self.vocab.slot_answer = Some(req.inherited.clone());
        }
        if replaced && runs.is_empty() && is_silent(&req.text) {
            // Nothing heard and nothing done: nothing to record.
            return;
        }
        if req.dropped && runs.is_empty() && !replaced {
            self.emit(UiEvent::Status(Status::Idle));
            return;
        }
        if req.stopped || self.parts.kill.stop_requested() || req.cancel.is_cancelled() {
            req.stopped = true;
        }
        let located = req.locate.clone();
        let facts = RequestFacts {
            id: req.id.clone(),
            text: record_text,
            tier: req.tier,
            end_unix_ms: req.end_ms.unwrap_or_else(now_unix_ms),
            failed: match &located {
                Some(l) => l.outcome.is_some() || req.stopped,
                None => req.failure.is_some() || req.stopped || (req.runs == 0 && !req.replied),
            },
            source: if req.voice {
                reflex_types::RequestSource::Spoken
            } else {
                reflex_types::RequestSource::Typed
            },
            dry_run: self.mode == ExecMode::DryRun,
            outcome: if replaced {
                Some(crate::outcome::REPLACED)
            } else if req.stopped {
                Some(crate::outcome::STOPPED)
            } else if let Some(l) = &located {
                l.outcome
            } else if req.failure.is_some() {
                Some(req.failure_kind.unwrap_or(crate::outcome::ENGINE_ERROR))
            } else if req.runs == 0 && !req.replied {
                Some(crate::outcome::NO_MATCH)
            } else if req.already {
                Some(crate::outcome::GOAL_ALREADY_TRUE)
            } else {
                None
            },
        };
        let mut record = merge(&facts, &runs);
        let elapsed = u64::try_from(req.started.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.last_timing = Some(crate::timing::RequestTiming::of(
            &req.timing,
            req.started,
            now_unix_ms().saturating_sub(elapsed),
            record.first_action_unix_ms,
            record.done_unix_ms,
        ));
        if replaced {
            // Whatever its steps ended with: a newer request replaced it.
            // What it had done stays in the record (`steps_run`, and one
            // action record per step delivered); nothing is undone.
            record.outcome = Some(crate::outcome::REPLACED.into());
            record.ok = false;
            record.done_unix_ms = None;
        }
        if let Some(l) = &located {
            // A locate request ran no routine: its records say `locate`
            // and the app, never a position or what was found.
            record.routine = Some(RoutineId::from(crate::draw::LOCATE_ROUTINE));
            record.app = l.app.clone();
        }
        self.capture.write(&record);
        self.remember(&req, &record);
        self.capture
            .write_resolution(&resolution_of(&req, self.capture.take_retries()));
        let status = if req.stopped {
            Status::Stopped
        } else if req.nothing_heard && req.runs == 0 {
            req.failure = None;
            // An accidental tap shows nothing: back to ready.
            match req.held_ms {
                Some(ms) if ms < TAP_MS => Status::Idle,
                _ => Status::NothingHeard,
            }
        } else if let Some(f) = req.failure.take() {
            Status::Failed(f)
        } else if req.replied && req.runs == 0 {
            // An answer is a success, never a dry run: nothing would act.
            Status::Done {
                ms: None,
                dry_run: false,
                what: None,
            }
        } else if let Some(l) = located.as_ref().filter(|l| l.outcome.is_none()) {
            Status::Done {
                ms: None,
                dry_run: self.mode == ExecMode::DryRun,
                what: l.what.clone(),
            }
        } else if req.runs == 0 {
            Status::Failed("no match".into())
        } else {
            Status::Done {
                ms: if self.mode == ExecMode::DryRun {
                    None
                } else {
                    record.time_to_done_ms()
                },
                dry_run: self.mode == ExecMode::DryRun,
                what: req.last_intended.clone(),
            }
        };
        let _ = req.asked;
        let ended_well = matches!(status, Status::Done { dry_run: false, .. }) && !facts.failed;
        if req.runs > 0 && !facts.failed {
            if let Some(s) = req.last_intended.clone() {
                self.last_done = Some(s);
            }
        }
        if let Some(what) = located
            .as_ref()
            .filter(|l| l.outcome.is_none())
            .and_then(|l| l.what.clone())
        {
            self.last_done = Some(what);
        }
        // A replaced request shows nothing: the pill goes straight to the
        // new one (listening, or working on the typed request).
        if !replaced {
            self.emit(UiEvent::Status(status));
        }
        // Learning, after the outcome is shown and the record written: a
        // request that ended well, with a verified trace.
        if let Some((trace, secrets)) = req.learn.take() {
            if ended_well {
                self.learn_in_background(trace, secrets);
            }
        }
        // After the outcome is shown: off the hot path.
        if req.voice && !replaced {
            self.after_spoken(&req, &record);
            self.record_sound(&req, &record);
            // A short command that ran and was not refused: its sound
            // becomes an exemplar (sound matching on only).
            if ended_well && req.press_sure != Some(false) && located.is_none() {
                let outcome = reflex_voice::exemplars::PressOutcome {
                    succeeded: true,
                    ..Default::default()
                };
                self.learn_sound(&req.text, outcome);
            }
        }
        // Learning may have changed the stored vocabulary: rebuild the
        // index now, between requests.
        self.sync_vocabulary();
        // So the next request in this app is already fast.
        self.scan_in_background();
    }

    // ----- Vocabulary (D35) -----

    /// Turns on correction in the matcher and starts the spoken-forms job,
    /// when vocabulary correction is wired.
    fn start_vocabulary(&mut self) {
        if self.parts.vocab.is_none() {
            return;
        }
        self.vocab.on = true;
        self.enable_correction();
        self.start_forms_job();
    }

    /// Starts the spoken-forms job when a source of extra forms is wired,
    /// with the current stop flag.
    fn start_forms_job(&mut self) {
        let Some(vp) = &self.parts.vocab else { return };
        if let (Some(forms), Some(terms)) = (vp.forms.clone(), vp.terms.clone()) {
            let busy = self.vocab.busy.clone();
            let stop = self.vocab.stop_job.clone();
            let every = vp.forms_every;
            std::thread::Builder::new()
                .name("reflex-spoken-forms".into())
                .spawn(move || spoken_forms_job(forms, terms, busy, stop, every))
                .ok();
        }
    }

    /// Gives a newly built matcher (built with correction on) the current
    /// index and context.
    fn enable_correction(&mut self) {
        if !self.vocab.on {
            return;
        }
        let stored = self
            .vocab
            .stored
            .lock()
            .map(|s| s.clone())
            .unwrap_or_default();
        let Ok((index, ctx)) = self.vocab.screen.lock().map(|st| index_of(&stored, &st)) else {
            return;
        };
        self.matcher.set_vocabulary(index);
        self.matcher.set_correction_context(ctx);
        self.sync_vocabulary();
    }

    /// Rebuilds the index when the stored vocabulary changed. Between
    /// requests only.
    fn sync_vocabulary(&mut self) {
        let Some(terms) = self.parts.vocab.as_ref().and_then(|v| v.terms.clone()) else {
            return;
        };
        let version = terms.version();
        if version.is_some() && version == self.vocab.version {
            return;
        }
        let stored = terms.vocabulary();
        if let Ok(st) = self.vocab.screen.lock() {
            let (index, _) = index_of(&stored, &st);
            self.matcher.set_vocabulary(index);
        }
        if let Ok(mut s) = self.vocab.stored.lock() {
            *s = stored;
        }
        self.vocab.version = version;
    }

    /// Applies an index the screen reader built, before a final transcript.
    fn apply_pending_vocabulary(&mut self) {
        let next = self.vocab.pending.lock().ok().and_then(|mut p| p.take());
        if let Some((index, ctx)) = next {
            self.matcher.set_vocabulary(index);
            self.matcher.set_correction_context(ctx);
        }
    }

    /// Reads the frontmost window, in the background, and when it changed
    /// builds the next index with its on-screen and project terms. Memory
    /// only.
    fn refresh_screen(&self) {
        let Some(vp) = self.parts.vocab.as_ref().filter(|_| self.vocab.on) else {
            return;
        };
        let Some(screen) = vp.screen.clone() else {
            return;
        };
        let terms = vp.terms.clone();
        let dirs = vp.project_dirs.clone();
        let source = self.parts.source.clone();
        let (state, stored, pending) = (
            self.vocab.screen.clone(),
            self.vocab.stored.clone(),
            self.vocab.pending.clone(),
        );
        std::thread::spawn(move || {
            let Ok(app) = source.frontmost() else { return };
            let Ok(tree) = source.snapshot(&app) else {
                return;
            };
            let key = (app, tree.window_title.clone());
            let previous = match state.lock() {
                Ok(st) if st.window.as_ref() == Some(&key) => return,
                Ok(st) => st.on_screen.clone(),
                Err(_) => return,
            };
            let on_screen = screen.terms_on_screen(&previous, &tree);
            let dir = crate::vocab::project_dir(
                screen.document_dir(&tree),
                tree.window_title.as_deref(),
                &dirs,
            );
            let project = match (dir, &terms) {
                (Some(d), Some(t)) => t.project_terms(&d),
                _ => Vec::new(),
            };
            let next = ScreenState {
                window: Some(key),
                on_screen,
                project,
            };
            let stored = stored.lock().map(|s| s.clone()).unwrap_or_default();
            let built = index_of(&stored, &next);
            if let Ok(mut st) = state.lock() {
                *st = next;
            }
            if let Ok(mut p) = pending.lock() {
                *p = Some(built);
            }
        });
    }

    /// After a spoken request: its correction record, and what it teaches.
    fn after_spoken(&mut self, req: &Request, record: &reflex_types::RequestRecord) {
        let Some(c) = &req.corrected else {
            self.vocab.last = None;
            return;
        };
        let scrubbed = crate::vocab::scrub(c);
        self.parts
            .recorder
            .record_correction(&reflex_types::CorrectionRecord {
                request_id: record.request_id.clone(),
                raw: c.raw.clone(),
                corrected: scrubbed.record.text.clone(),
                corrections: scrubbed.record.corrections.clone(),
                undone: false,
            });
        let terms = self.parts.vocab.as_ref().and_then(|v| v.terms.clone());
        if record.ok && !c.corrections.is_empty() {
            if let Some(terms) = &terms {
                // Only terms that may be stored are learned.
                let c = &scrubbed.learnable;
                for (canonical, alias) in reflex_match::vocab::learn_from_success(c) {
                    terms.put_alias(&canonical, &alias);
                }
                // (`learnable` holds no restart entry; `learn_from_success`
                // and the alias reinforcement below never see one.)
                for x in c
                    .corrections
                    .iter()
                    .filter(|x| x.rule == CorrectionRule::Alias)
                {
                    if let Some(a) = self.stored_alias(&x.canonical, &x.heard) {
                        terms.put_alias(&x.canonical, &reflex_match::vocab::reinforce(&a));
                    }
                }
                let now = now_unix_ms();
                for x in &c.corrections {
                    terms.touch(&x.canonical, now);
                }
            }
        }
        self.vocab.last = Some(LastSpoken {
            request_id: record.request_id.clone(),
            corrected: c.clone(),
            ran: req.runs > 0,
            undone: false,
        });
    }

    fn stored_alias(&self, canonical: &str, heard: &str) -> Option<reflex_types::Alias> {
        let heard = norm_words(heard).join(" ");
        let stored = self.vocab.stored.lock().ok()?;
        stored
            .iter()
            .filter(|t| t.canonical == canonical)
            .flat_map(|t| &t.aliases)
            .find(|a| norm_words(&a.heard).join(" ") == heard)
            .cloned()
    }

    /// "Undo that": reverts the last correction. Before the request ran,
    /// runs it again with the words as heard; after, reverses nothing and
    /// only lowers the alias.
    /// `asked`: the undo was itself a request ("undo that", said or
    /// typed), so the request undone is the one before it.
    fn undo_correction(&mut self, asked: bool) {
        // The request undone gives back the sound exemplar it added.
        let press = if asked {
            self.next_id.saturating_sub(1)
        } else {
            self.next_id
        };
        let sound = self.bank.undo(&[press]);
        // Right after a request that learned a phrase or ran through one:
        // the phrase is forgotten too.
        let forgot = sound
            | match self.last_phrase.take() {
                Some(p) => {
                    if let Ok(true) = self.parts.loader.forget_phrase(&p) {
                        let _ = self.install(self.store.clone());
                        self.emit(UiEvent::Notice(format!("Forgot \u{201c}{p}\u{201d}")));
                        true
                    } else {
                        false
                    }
                }
                None => false,
            };
        let Some(last) = self.vocab.last.as_mut() else {
            if !forgot {
                self.emit(UiEvent::Notice("nothing to undo".into()));
            }
            return;
        };
        let Some(idx) = last
            .corrected
            .corrections
            .len()
            .checked_sub(1)
            .filter(|_| !last.undone)
        else {
            self.emit(UiEvent::Notice("no correction to undo".into()));
            return;
        };
        last.undone = true;
        let c = last.corrected.corrections[idx].clone();
        let raw = last.corrected.raw.clone();
        let corrections = last.corrected.corrections.clone();
        let ran = last.ran;
        let whole = last.corrected.clone();
        let scrubbed = crate::vocab::scrub(&whole);
        let record = reflex_types::CorrectionRecord {
            request_id: last.request_id.clone(),
            raw: raw.clone(),
            corrected: scrubbed.record.text,
            corrections: scrubbed.record.corrections,
            undone: true,
        };
        let heard = raw
            .split_whitespace()
            .collect::<Vec<_>>()
            .get(c.first_word..=c.last_word)
            .map(|w| w.join(" "))
            .unwrap_or_else(|| c.heard.clone());
        let stored = self.stored_alias(&c.canonical, &c.heard);
        let effect = reflex_match::vocab::undo(&c, stored.as_ref());
        // A restart is no vocabulary match: undoing it stores nothing.
        if c.source.may_be_stored() && reflex_match::vocab::learns(c.rule) && !self.parts.no_learn {
            if let Some(terms) = self.parts.vocab.as_ref().and_then(|v| v.terms.clone()) {
                terms.put_alias(&effect.canonical, &effect.alias);
            }
        }
        self.parts.recorder.record_correction(&record);
        if ran {
            self.emit(UiEvent::Notice(format!(
                "Undid \"{}\" (heard \"{heard}\"): what ran was not reversed; that correction now counts less",
                c.canonical
            )));
        } else {
            let text = crate::vocab::revert(&raw, &corrections, &[idx]);
            self.emit(UiEvent::Notice(format!(
                "Undid \"{}\": running \"{text}\" as heard",
                c.canonical
            )));
            self.vocab.last = None;
            // The corrections not undone are still corrections: the re-run
            // inherits them, so the guard sees them.
            let rest = without_all(&whole, &[idx]);
            self.typed(&text, vec![rest]);
        }
    }

    /// The user edited the last transcript: learn the changed words as a
    /// correction of the user's, then run the edited text.
    fn edit(&mut self, text: &str) {
        // The edited text is the user's own words: nothing is inherited,
        // the gate alone decides (the guard still runs, with no correction).
        self.vocab.slot_answer = None;
        if let Some(last) = &self.vocab.last {
            if let Some((heard, written)) = crate::vocab::edited_span(&last.corrected.raw, text) {
                if let (Some((canonical, alias)), Some(terms)) = (
                    reflex_match::vocab::learn_from_user_correction(&heard, &written),
                    self.parts.vocab.as_ref().and_then(|v| v.terms.clone()),
                ) {
                    terms.put_alias(&canonical, &alias);
                }
            }
        }
        self.typed(text, Vec::new());
    }

    /// The vocabulary for a request to the fallback: stored and project
    /// terms, and the on-screen terms of the frontmost app.
    fn plan_vocabulary(&self, app: Option<&AppId>) -> Option<reflex_plan::Vocabulary> {
        self.parts.vocab.as_ref()?.planner.as_ref()?;
        let st = self.vocab.screen.lock().ok()?;
        let mut terms = st.project.clone();
        if let Ok(stored) = self.vocab.stored.lock() {
            terms.extend(stored.iter().cloned());
        }
        let mut v = reflex_plan::Vocabulary::new(terms);
        if let (Some(app), Some((front, _))) = (app, &st.window) {
            if app == front && !st.on_screen.is_empty() {
                v = v.with_on_screen(
                    app.clone(),
                    st.on_screen.iter().map(|t| t.canonical.clone()).collect(),
                );
            }
        }
        Some(v)
    }

    /// Stores how a spoken request sounded (vectors only), when the
    /// transcriber has the encoder's vectors for it.
    fn record_sound(&self, req: &Request, record: &reflex_types::RequestRecord) {
        // The encoder's words are the raw transcript's, before correction.
        let heard = req
            .corrected
            .as_ref()
            .map_or_else(|| req.text.clone(), |c| c.raw.clone());
        // An entity whose name came from a term that may not be stored is
        // left out.
        let hidden = req
            .corrected
            .as_ref()
            .map(|c| crate::vocab::scrub(c).hidden)
            .unwrap_or_default();
        let entities: Vec<(String, Entity)> = req
            .entities
            .iter()
            .filter(|(_, e)| !hidden.iter().any(|(c, _)| c == &e.name))
            .cloned()
            .collect();
        let record = record.clone();
        let recorder = self.parts.recorder.clone();
        if let Some(wait) = self.parts.sound_wait.clone() {
            // The vectors come a little after the final: wait for them off
            // the session's thread.
            std::thread::spawn(move || {
                if let Some(sound) = wait(Duration::from_millis(500)) {
                    recorder.record_sound(&sound_record(&sound, &heard, &entities, &record));
                }
            });
            return;
        }
        if let Some(sound) = self
            .parts
            .transcriber
            .as_ref()
            .and_then(|t| t.last_utterance_sound())
        {
            recorder.record_sound(&sound_record(&sound, &heard, &entities, &record));
        }
    }
}

impl Request {
    /// Fails the request with `kind` (a [`crate::outcome`] constant) and a
    /// line for the user, replacing an earlier failure.
    fn fail(&mut self, kind: &'static str, why: impl Into<String>) {
        self.failure = Some(why.into());
        self.failure_kind = Some(kind);
    }

    /// Fails the request unless it already failed.
    fn fail_once(&mut self, kind: &'static str, why: impl FnOnce() -> String) {
        if self.failure.is_none() {
            self.fail(kind, why());
        }
    }
}

/// One confirmation the user gave: what was shown, exactly.
#[derive(Debug, Clone, PartialEq)]
struct Confirmed {
    /// The routine id, or "planner".
    target: String,
    /// The prompt as shown: the rendered sentence (slots included) and the
    /// corrected names.
    description: String,
    /// The corrections it covered.
    corrections: Vec<reflex_types::Correction>,
}

/// What the correction guard decided, before any prompt.
#[derive(Debug, PartialEq)]
enum Guard {
    /// Nothing to weigh: go with this text.
    Go(String),
    /// Refused: a term from the screen became what an irreversible routine
    /// acts on.
    Refuse(String),
    /// Go with this text once the user confirms these corrections.
    Confirm {
        /// The request text to act on.
        text: String,
        /// The corrections to show.
        shown: Vec<MCorrected>,
    },
}

/// The correction guard's rule, without the prompt. `own` is the
/// decision's correction (its corrections may be empty), `inherited` those
/// of the request this one continues. Only the request's own corrections
/// ever change `text`: an inherited correction belongs to an earlier
/// transcript, so it can refuse or ask, never rewrite.
/// The request as it may be stored: its own corrections scrubbed (a name
/// read on the screen put back as heard), inherited hidden names redacted.
/// `None` when any correction of the request, its own or inherited, comes
/// from a source that may not be stored: then nothing about it is.
fn storable_text(req: &Request) -> Option<String> {
    let corrections = req.corrected.iter().chain(req.inherited.iter());
    if corrections
        .flat_map(|c| c.corrections.iter())
        .any(|x| !x.source.may_be_stored())
    {
        return None;
    }
    let text = req
        .corrected
        .as_ref()
        .filter(|c| !c.corrections.is_empty())
        .map_or_else(|| req.text.clone(), |c| crate::vocab::scrub(c).record.text);
    Some(crate::vocab::redact(&text, &hidden_of(&req.inherited)))
}

/// One run of a routine as its resolution record keeps it: the routine,
/// its verb, its app and its declared slots (a secure slot without its
/// value); skipped when its goal already held.
fn intent_of(
    routine: &Routine,
    slots: &SlotValues,
    out: &RunOutcome,
) -> reflex_types::IntentRecord {
    reflex_types::IntentRecord {
        routine: Some(routine.id.clone()),
        verb: routine
            .verb
            .as_ref()
            .map(|v| v.trim().to_lowercase())
            .filter(|v| !v.is_empty()),
        app: routine.valid_for.as_ref().map(|v| v.app.clone()),
        slots: routine
            .slots
            .iter()
            .map(|(name, spec)| reflex_types::SlotRecord::declared(name, spec, slots.get(name)))
            .collect(),
        skipped: crate::outcome::of_run(out) == crate::outcome::GOAL_ALREADY_TRUE,
    }
}

/// The request's resolution record, as it may be stored: no slot value
/// at all when a correction of the request came from a source that may
/// not be stored (the screen), else each name read on the screen put back
/// as heard. The log's own text setting applies after this.
/// "Which one? A, B or C?"
/// The question for several matches, numbered so a number answers it:
/// "Which one? 1. Archive (Inbox) or 2. Archive (Drafts)?".
fn which_one(candidates: &[String]) -> String {
    let numbered: Vec<String> = candidates
        .iter()
        .enumerate()
        .map(|(i, c)| format!("{}. {c}", i + 1))
        .collect();
    match numbered.as_slice() {
        [] => "Which one?".into(),
        [one] => format!("Which one? {one}?"),
        [rest @ .., last] => format!("Which one? {} or {last}?", rest.join(", ")),
    }
}

/// What a gesture does, for the line: "draw around", "highlight", ...
fn gesture_words(g: crate::locate::Gesture) -> &'static str {
    use crate::locate::Gesture;
    match g {
        Gesture::Circle | Gesture::Show => "draw around",
        Gesture::Highlight => "highlight",
        Gesture::Point => "point at",
    }
}

/// True when the snapshot holds a window.
fn has_window(tree: &AxTree) -> bool {
    tree.root.children.iter().any(|c| {
        c.role
            .trim_start_matches("AX")
            .eq_ignore_ascii_case("Window")
    })
}

fn resolution_of(req: &Request, retries: u32) -> reflex_types::ResolutionRecord {
    let rec = reflex_types::ResolutionRecord {
        request_id: req.id.clone(),
        intents: req.intents.clone(),
        retries,
    };
    if storable_text(req).is_none() {
        return rec.without_values();
    }
    let all: Vec<MCorrected> = req
        .corrected
        .iter()
        .chain(req.inherited.iter())
        .cloned()
        .collect();
    let hidden = hidden_of(&all);
    if hidden.is_empty() {
        return rec;
    }
    let mut rec = rec;
    for slot in rec.intents.iter_mut().flat_map(|i| i.slots.iter_mut()) {
        if let Some(v) = slot.value.as_mut() {
            *v = crate::vocab::redact_all(v, &hidden);
        }
    }
    rec
}

/// A wording as phrases are stored: lower case, single spaces, without
/// the punctuation that ends a typed line.
fn phrase_of(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .trim_end_matches(|c: char| c.is_ascii_punctuation())
        .trim()
        .to_lowercase()
}

/// A trigger written out with slot values: each `{name}` or
/// `{name.field}` replaced by the value of `name`. `None` when a
/// placeholder has no value.
fn fill_trigger(
    trigger: &str,
    values: &std::collections::BTreeMap<String, String>,
) -> Option<String> {
    let mut out = String::new();
    let mut rest = trigger;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let close = after.find('}')?;
        let name = after[..close].split('.').next().unwrap_or("");
        out.push_str(values.get(name)?);
        rest = &after[close + 1..];
    }
    out.push_str(rest);
    Some(out)
}

fn weigh(
    own: Option<&MCorrected>,
    confirm_correction: bool,
    inherited: &[MCorrected],
    plan: bool,
    irreversible: bool,
    text: &str,
) -> Guard {
    let own = own.filter(|c| !c.corrections.is_empty());
    let inherited: Vec<&MCorrected> = inherited
        .iter()
        .filter(|c| !c.corrections.is_empty())
        .collect();
    if own.is_none() && inherited.is_empty() {
        return Guard::Go(text.to_owned());
    }
    let mut text = text.to_owned();
    let mut flagged = false;
    let mut shown = Vec::new();
    if let Some(orig) = own {
        let mut c = orig.clone();
        flagged = confirm_correction;
        if plan {
            // On-screen text never becomes the target: that span goes to
            // the planner as heard.
            let bad: Vec<usize> = (0..c.corrections.len())
                .filter(|i| {
                    c.corrections[*i].source == reflex_types::TermSource::OnScreen
                        && c.confirm.contains(i)
                })
                .collect();
            if !bad.is_empty() {
                let names: Vec<String> = bad
                    .iter()
                    .map(|&i| c.corrections[i].canonical.trim().to_lowercase())
                    .filter(|n| !n.is_empty())
                    .collect();
                text = crate::vocab::revert(&c.raw, &c.corrections, &bad);
                c = without_all(&c, &bad);
                // Reverting can leave a name read on the screen in the text,
                // written there by another entry (one not asked about, a
                // restart's kept words), not by the words as heard: then it
                // stays flagged, so the user sees it before anything is sent.
                let lower = text.to_lowercase();
                let heard = c.raw.to_lowercase();
                let still = names.iter().any(|n| {
                    (lower.contains(n.as_str()) && !heard.contains(n.as_str()))
                        || c.corrections
                            .iter()
                            .any(|x| x.canonical.to_lowercase().contains(n.as_str()))
                });
                flagged = !c.confirm.is_empty() || still;
                if still && c.corrections.is_empty() {
                    // Shown as it was, so the prompt has something to show.
                    c = orig.clone();
                }
            }
        } else if let Some(refusal) = on_screen_target(&c, irreversible) {
            return Guard::Refuse(refusal);
        }
        if !c.corrections.is_empty() {
            shown.push(c);
        }
    }
    for c in inherited {
        if !plan {
            if let Some(refusal) = on_screen_target(c, irreversible) {
                return Guard::Refuse(refusal);
            }
        }
        let on_screen = c
            .corrections
            .iter()
            .any(|x| x.source == reflex_types::TermSource::OnScreen);
        if irreversible || !c.confirm.is_empty() || (plan && on_screen) {
            flagged = true;
        }
        shown.push(c.clone());
    }
    if flagged && !shown.is_empty() {
        Guard::Confirm { text, shown }
    } else {
        Guard::Go(text)
    }
}

/// The hidden names (see `vocab::scrub`) of several corrections.
fn hidden_of(corrections: &[MCorrected]) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for c in corrections {
        for x in crate::vocab::scrub(c).hidden {
            if !out.contains(&x) {
                out.push(x);
            }
        }
    }
    out
}

/// The web search's slots with every word a correction took from a source
/// that may not be stored (text read on the screen) put back as heard:
/// `None` when no correction of the request, its own or inherited, has such
/// a source. `Err` when that cannot be done cleanly: a slot that is not
/// plain text, or one that, rebuilt, is not words of the request as heard
/// or still holds a hidden name.
fn web_query_as_heard(
    slots: &SlotValues,
    own: Option<&MCorrected>,
    inherited: &[MCorrected],
    text: &str,
) -> Result<Option<SlotValues>, String> {
    let unstorable = own
        .into_iter()
        .chain(inherited)
        .flat_map(|c| c.corrections.iter())
        .any(|x| !x.source.may_be_stored());
    if !unstorable {
        return Ok(None);
    }
    let mut hidden = own
        .map(|c| crate::vocab::scrub(c).hidden)
        .unwrap_or_default();
    for x in hidden_of(inherited) {
        if !hidden.contains(&x) {
            hidden.push(x);
        }
    }
    let base = own
        .filter(|c| !c.corrections.is_empty())
        .map_or_else(|| text.to_owned(), |c| crate::vocab::scrub(c).record.text);
    let heard = format!(" {} ", words_of(&crate::vocab::redact(&base, &hidden)));
    let refuse = || "a word read on the screen could not be taken out of the query".to_owned();
    let mut out = slots.clone();
    for value in out.values_mut() {
        let reflex_types::SlotValue::Text(t) = value else {
            return Err(refuse());
        };
        let rebuilt = crate::vocab::redact(t, &hidden);
        let words = words_of(&rebuilt);
        let leaks = hidden.iter().any(|(canonical, h)| {
            let c = words_of(canonical);
            !c.is_empty() && c != words_of(h) && format!(" {words} ").contains(&format!(" {c} "))
        });
        if leaks || words.is_empty() || !heard.contains(&format!(" {words} ")) {
            return Err(refuse());
        }
        *t = rebuilt;
    }
    Ok(Some(out))
}

/// Lower-case words without the punctuation around them, single spaces.
fn words_of(text: &str) -> String {
    text.split_whitespace()
        .map(|w| {
            w.trim_matches(|c: char| !c.is_alphanumeric())
                .to_lowercase()
        })
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// What a path may do after [`Session::admit`].
enum Admission {
    /// Go ahead; for the fallback, with this request text.
    Go(String),
    /// Nothing runs; the request's failure says why.
    Refused,
}

/// One request in the planner's short memory.
#[derive(Debug, Clone)]
struct MemoryEntry {
    /// The app it was made in.
    app: AppId,
    /// That app's bundle id, from its map, when known.
    bundle: Option<String>,
    /// Its words, or its routine's trigger when it had slots.
    text: String,
    /// How it ended.
    outcome: &'static str,
}

/// What a decision leads to.
enum Target<'a> {
    /// A routine.
    Routine {
        id: &'a RoutineId,
        sentence: &'a str,
    },
    /// The fallback planner.
    Plan,
}

/// The correction without the replacements at `drop` (their spans as
/// heard), with `confirm` renumbered.
fn without_all(c: &MCorrected, drop: &[usize]) -> MCorrected {
    let keep: Vec<usize> = (0..c.corrections.len())
        .filter(|i| !drop.contains(i))
        .collect();
    MCorrected {
        raw: c.raw.clone(),
        text: crate::vocab::revert(&c.raw, &c.corrections, drop),
        corrections: crate::vocab::kept(&c.raw, &c.corrections, drop),
        confirm: c
            .confirm
            .iter()
            .filter_map(|i| keep.iter().position(|k| k == i))
            .collect(),
        irreversible_verb: c.irreversible_verb.clone(),
    }
}

/// The corrected names of a correction, with what was heard.
fn corrected_names(c: &MCorrected) -> String {
    let words: Vec<&str> = c.raw.split_whitespace().collect();
    c.corrections
        .iter()
        .map(|x| {
            let heard = words
                .get(x.first_word..=x.last_word)
                .map(|w| w.join(" "))
                .unwrap_or_else(|| x.heard.clone());
            format!("\"{}\" (heard \"{heard}\")", x.canonical)
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Text on screen is attacker-influenceable (a web page or a message can
/// put a name there): a term read from the screen never becomes what an
/// irreversible action acts on. Returns the refusal when it would.
fn on_screen_target(c: &MCorrected, irreversible: bool) -> Option<String> {
    let bad = c.corrections.iter().enumerate().find(|(i, x)| {
        x.source == reflex_types::TermSource::OnScreen && (irreversible || c.confirm.contains(i))
    })?;
    Some(format!(
        "\"{}\" was taken from text on screen and cannot be the target of this action: say or type it again",
        bad.1.canonical
    ))
}

/// The spoken-forms job: now and then, when no request is in progress,
/// asks for extra spoken forms of stored public names that lack them.
fn spoken_forms_job(
    forms: Arc<dyn crate::vocab::SpokenFormsSource>,
    terms: Arc<dyn crate::vocab::TermStore>,
    busy: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    every: Duration,
) {
    let tick = Duration::from_millis(50).min(every);
    let mut waited = Duration::ZERO;
    while !stop.load(Ordering::SeqCst) {
        std::thread::sleep(tick);
        waited += tick;
        if waited < every || busy.load(Ordering::SeqCst) {
            continue;
        }
        waited = Duration::ZERO;
        let eligible: Vec<Term> = terms
            .lacking_extra_forms()
            .into_iter()
            .filter(|t| t.source.may_leave_the_machine_for_spoken_forms())
            .collect();
        // The fallback may have been turned off meanwhile: nothing leaves.
        if eligible.is_empty() || stop.load(Ordering::SeqCst) {
            continue;
        }
        let (found, _error) = forms.extra_forms(&eligible);
        if stop.load(Ordering::SeqCst) {
            break;
        }
        for (canonical, f) in found {
            if eligible.iter().any(|t| t.canonical == canonical) {
                terms.add_spoken_forms(&canonical, &f);
            }
        }
    }
}

/// Lower case, letters, digits and apostrophes only: the form both the
/// transcript's words and the encoder's words are compared in.
fn norm_words(text: &str) -> Vec<String> {
    text.split_whitespace()
        .map(|w| {
            w.chars()
                .filter(|c| c.is_alphanumeric() || *c == '\'')
                .flat_map(char::to_lowercase)
                .collect::<String>()
        })
        .filter(|w| !w.is_empty())
        .collect()
}

/// Builds the sound record of a spoken request.
///
/// The matcher does not say which words of the transcript filled a slot, so
/// each entity's canonical name is looked up in the final transcript's
/// words; an entity found once gets the vector of those words, any other
/// entity is left out. When the transcript and the encoder disagree on the
/// words, no word index can be trusted: only the utterance vector is kept.
pub fn sound_record(
    sound: &reflex_types::UtteranceSound,
    transcript: &str,
    entities: &[(String, Entity)],
    record: &reflex_types::RequestRecord,
) -> reflex_types::SoundRecord {
    let words = norm_words(transcript);
    let sound_words: Vec<String> = sound
        .words
        .iter()
        .map(|w| norm_words(&w.word).join(" "))
        .collect();
    let aligned = words.len() == sound_words.len() && words == sound_words;
    let mut out = Vec::new();
    if aligned {
        for (slot, entity) in entities {
            let name = norm_words(&entity.name);
            if name.is_empty() || name.len() > words.len() {
                continue;
            }
            let hits: Vec<usize> = (0..=words.len() - name.len())
                .filter(|&i| words[i..i + name.len()] == name[..])
                .collect();
            if let [first] = hits[..] {
                if let Some(vector) = sound.span(first, first + name.len() - 1) {
                    out.push(reflex_types::EntitySound {
                        slot: slot.clone(),
                        entity: entity.name.clone(),
                        vector,
                    });
                }
            }
        }
    }
    reflex_types::SoundRecord {
        request_id: record.request_id.clone(),
        encoder: sound.encoder.clone(),
        routine: record.routine.clone(),
        ok: record.ok,
        utterance: sound.utterance.clone(),
        entities: out,
    }
}

/// The question for one missing slot.
/// The route order for a decided route key: that route first, then the
/// others in time-to-done order.
fn route_order(routine: &Routine, key: Option<&str>) -> Option<Vec<usize>> {
    let key = key?;
    let first =
        (0..routine.routes.len()).find(|&i| routine.route_key(i).as_deref() == Some(key))?;
    let mut order = vec![first];
    order.extend(
        routine
            .routes_by_time_to_done()
            .into_iter()
            .filter(|&i| i != first),
    );
    Some(order)
}

fn selector(s: &Selector) -> String {
    if let Some(id) = &s.identifier {
        return format!("#{id}");
    }
    let role = s.role.as_deref().unwrap_or("element");
    match (&s.title, &s.title_contains) {
        (Some(t), _) => format!("{role} \"{t}\""),
        (None, Some(t)) => format!("{role} containing \"{t}\""),
        _ => role.to_owned(),
    }
}

/// A plain description of an action, as recorded (typed text into a secure
/// or unknown target is already redacted by the executor).
pub fn describe_action(a: &StepAction) -> String {
    match a {
        StepAction::Call { name, .. } => format!("call {name}"),
        StepAction::Open(u) => format!("open {u}"),
        StepAction::Launch(app) => format!("launch {app}"),
        StepAction::Quit(app) => format!("quit {app}"),
        StepAction::AxPress(s) => format!("press {}", selector(s)),
        StepAction::AxFocus(s) => format!("focus {}", selector(s)),
        StepAction::AxSet { target, value } => format!("set {} to \"{value}\"", selector(target)),
        StepAction::Press(k) => format!("press key {k}"),
        StepAction::Type(t) => format!("type \"{t}\""),
        StepAction::Choose(c) => format!("choose \"{c}\""),
        StepAction::Scroll { direction, amount } => {
            format!(
                "scroll {} {amount}",
                format!("{direction:?}").to_lowercase()
            )
        }
        StepAction::Click(s) => format!("click {}", selector(s)),
        StepAction::PointerClick { target, count, .. } => match count {
            2 => format!("double-click {}", selector(target)),
            _ => format!("click at {}", selector(target)),
        },
        StepAction::Drag { from, to, .. } => {
            format!("drag {} to {}", selector(from), selector(to))
        }
        StepAction::Stroke { target, points } => {
            format!("draw {} points in {}", points.len(), selector(target))
        }
    }
}

/// Whether a run delivered anything: a step the sink accepted, other than a
/// quit of an app that was not running (`not_running`). A run whose goal
/// already held delivered nothing. The caller also counts a dry run as
/// nothing.
fn delivered_something(out: &RunOutcome, not_running: &[String]) -> bool {
    if crate::outcome::of_run(out) == crate::outcome::GOAL_ALREADY_TRUE {
        return false;
    }
    out.steps.iter().any(|s| {
        s.deliveries > 0
            && !matches!(
                s.status,
                StepStatus::DryRun | StepStatus::Skipped | StepStatus::NotConfirmed
            )
            && !matches!(&s.record.action, StepAction::Quit(a) if not_running.contains(a))
    })
}

/// True while a request may not reach a model: a replay, a request from
/// the engine socket, an early run in progress, or a spoken request whose key is still held with no final.
fn early_hold(req: &Request) -> bool {
    req.replay || req.remote || req.in_early || (req.voice && req.held_ms.is_none() && !req.reached)
}

/// Whether an undo may run on its own after a misheard request: never one
/// that launches or quits an app (a launch or quit step, or the verb open
/// or quit), and never one that is irreversible or declares a risk (the
/// gate would ask about it). It still passes the gate when it runs.
fn undo_is_safe(routine: &Routine, irreversible: bool) -> bool {
    let app_verb = matches!(routine.verb.as_deref(), Some("open" | "quit"));
    let steps = || routine.routes.iter().flat_map(|r| r.steps());
    !irreversible
        && !app_verb
        && !steps().any(|s| {
            s.risk.is_some() || matches!(s.action, StepAction::Launch(_) | StepAction::Quit(_))
        })
}

/// One line for a step: what it did, or in dry run what it would do.
pub fn describe_step(s: &StepOutcome) -> String {
    let action = describe_action(&s.record.action);
    let confirm = s
        .record
        .gate
        .as_ref()
        .filter(|g| g.verdict == Verdict::Confirm)
        .map(|g| format!(" (asks to confirm: {})", g.reasons.join("; ")))
        .unwrap_or_default();
    match &s.status {
        StepStatus::DryRun => format!("would {action}{confirm}"),
        StepStatus::Done => format!("{action}: done"),
        StepStatus::Skipped => format!("{action}: already true, skipped"),
        StepStatus::NotConfirmed => {
            // What the gate's newline rule read for a `return`: field
            // values only (`reflex_act::GATE_INPUTS_NOTE`).
            match s
                .notes
                .iter()
                .find(|n| n.starts_with(reflex_act::GATE_INPUTS_NOTE))
            {
                Some(n) => format!("{action}: not confirmed ({n})"),
                None => format!("{action}: not confirmed"),
            }
        }
        StepStatus::CheckFailed { explanation } => format!("{action}: check failed: {explanation}"),
        StepStatus::Failed(e) => format!("{action}: failed: {e}"),
        StepStatus::Stopped => format!("{action}: stopped"),
    }
}

/// Fresh state for the planner: the target app's tree, no frames (the
/// realtime backend is not part of the MVP).
struct TreeObserver {
    source: Arc<dyn AxSource>,
    /// The reader with the deeper limits of a locate request
    /// ([`crate::draw::DrawParts::source`]): asked again when the usual
    /// read is partial, so the planner's goal is not judged "not yet" only
    /// because part of the window was not read.
    deep: Option<Arc<dyn AxSource>>,
    /// The app the plan acts on now: it moves with the plan, to allowed
    /// apps only (`crate::fallback::step_app`).
    app: Arc<Mutex<Option<AppId>>>,
    /// When the first read ended, for the request's timing line.
    read: Arc<std::sync::OnceLock<Instant>>,
    /// The tree the executor read after the last step that passed, when
    /// read in full: the next observation, while at most
    /// [`HANDED_TREE_MAX_AGE`] old and of the app the plan acts on.
    handed: Arc<Mutex<Option<(Instant, AxTree)>>>,
}

/// True when a tree the executor read after a step may stand for the
/// planner's next observation: read in full, or holding an open context
/// menu (`reflex_act::has_open_menu`), which a read of the planner's own
/// may no longer show or may cut, and whose items are what the planner
/// must see next. A partial tree keeps its partial mark.
fn handed_over(tree: &AxTree) -> bool {
    !tree.partial || reflex_act::has_open_menu(&tree.root)
}

/// How old a tree the executor read after a step may be to stand for the
/// planner's next observation ([`TreeObserver::handed`]).
const HANDED_TREE_MAX_AGE: Duration = Duration::from_millis(1000);

impl Observer for TreeObserver {
    fn tree(&self) -> Option<AxTree> {
        let tree = self.read_tree();
        let _ = self.read.set(Instant::now());
        tree
    }

    fn changed_frame(&self) -> Option<Frame> {
        None
    }
}

impl TreeObserver {
    fn read_tree(&self) -> Option<AxTree> {
        let app = match self.app.lock().ok().and_then(|a| a.clone()) {
            Some(a) => a,
            None => self.source.frontmost().ok()?,
        };
        let handed = self.handed.lock().ok().and_then(|mut h| h.take());
        if let Some((at, tree)) = handed {
            if handed_over(&tree) && tree.app == app && at.elapsed() <= HANDED_TREE_MAX_AGE {
                return Some(tree);
            }
        }
        let tree = self.source.snapshot(&app).ok()?;
        if !tree.partial {
            return Some(tree);
        }
        match self.deep.as_ref().map(|d| d.snapshot(&app)) {
            // The deeper read reads more; it is not taken only when it says
            // less about where it is incomplete (no cut recorded: anywhere).
            Some(Ok(deeper))
                if !deeper.partial || !deeper.cuts.is_empty() || tree.cuts.is_empty() =>
            {
                Some(deeper)
            }
            _ => Some(tree),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reflex_act::ExecError;
    use reflex_types::{Correction, TermSource};

    fn corrected(source: TermSource, confirm: Vec<usize>) -> MCorrected {
        MCorrected {
            raw: "send hi to marie".into(),
            text: "send hi to Maria".into(),
            corrections: vec![Correction {
                heard: "marie".into(),
                canonical: "Maria".into(),
                rule: CorrectionRule::Alias,
                confidence: 0.9,
                source,
                first_word: 3,
                last_word: 3,
            }],
            confirm,
            irreversible_verb: None,
        }
    }

    // A second guard behind the matcher's: an on-screen term that reached
    // an irreversible action is refused before anything runs.
    fn on_screen(raw: &str, first: usize, last: usize, canonical: &str) -> MCorrected {
        let c = reflex_types::Correction {
            heard: String::new(),
            canonical: canonical.into(),
            rule: reflex_types::CorrectionRule::Alias,
            confidence: 0.9,
            source: reflex_types::TermSource::OnScreen,
            first_word: first,
            last_word: last,
        };
        MCorrected {
            raw: raw.into(),
            text: crate::vocab::pieces(raw, std::slice::from_ref(&c))
                .into_iter()
                .map(|p| p.text)
                .collect(),
            corrections: vec![c],
            confirm: vec![0],
            irreversible_verb: Some("post".into()),
        }
    }

    /// Counts prompts and answers yes.
    #[derive(Default)]
    struct Yes(std::sync::atomic::AtomicUsize);

    impl reflex_types::Confirmer for Yes {
        fn confirm(&self, _d: &str, _g: &reflex_types::GateDecision) -> bool {
            self.0.fetch_add(1, Ordering::SeqCst);
            true
        }
    }

    fn decision(routine: &str, c: &MCorrected) -> Decision {
        Decision {
            tier: Tier::Reflex,
            action: Action::Fire,
            routine: Some(RoutineId::from(routine)),
            slots: Default::default(),
            route: None,
            clause: 0,
            clauses: 1,
            confidence: 1.0,
            stage: Stage::Typed,
            utterance_start_unix_ms: 0,
            request_end_unix_ms: None,
            decided_at_unix_ms: 0,
            explanation: String::new(),
            would_have_fired: Vec::new(),
            race: None,
            correction: Some(c.clone()),
            confirm_correction: true,
        }
    }

    #[test]
    fn a_confirmation_covers_exactly_what_was_shown() {
        let yes = Arc::new(Yes::default());
        let parts = crate::setup::fixture_parts(
            Arc::new(fixture_app::FixtureWorld::new()),
            ExecMode::DryRun,
            yes.clone(),
            Arc::new(reflex_act::MemoryRecorder::new()),
        )
        .unwrap();
        let mut s = Session::new(parts, Arc::new(|_| {})).unwrap();
        let c = corrected(TermSource::Entity, vec![0]);
        let mut req = s.begin(&c.text, false, Vec::new());
        let send = RoutineId::from("fixture.send_message");
        let d = decision("fixture.send_message", &c);
        let routine = |sentence| Target::Routine {
            id: &send,
            sentence,
        };
        let asked = |y: &Yes| y.0.load(Ordering::SeqCst);
        assert!(matches!(
            s.admit(&mut req, &d, routine("Message Maria hi")),
            Admission::Go(_)
        ));
        assert_eq!(asked(&yes), 1);
        // The same target, sentence and corrections: covered.
        s.admit(&mut req, &d, routine("Message Maria hi"));
        assert_eq!(asked(&yes), 1);
        // Another clause (another sentence): asked again.
        s.admit(&mut req, &d, routine("Message Maria bye"));
        assert_eq!(asked(&yes), 2);
        // The planner after the routine: asked again.
        s.admit(&mut req, &d, Target::Plan);
        assert_eq!(asked(&yes), 3);
        // Another routine with the same words: asked again.
        let open = RoutineId::from("fixture.open_conversation");
        let d2 = decision("fixture.open_conversation", &c);
        s.admit(
            &mut req,
            &d2,
            Target::Routine {
                id: &open,
                sentence: "Message Maria hi",
            },
        );
        assert_eq!(asked(&yes), 4);
    }

    #[test]
    fn an_inherited_on_screen_correction_never_changes_the_current_text() {
        let earlier = on_screen("post it to zed corp", 3, 4, "Zed Corp");
        let now = "post the report on the wiki";
        // The planner: the current text stays, and the user must confirm.
        match weigh(
            None,
            false,
            std::slice::from_ref(&earlier),
            true,
            false,
            now,
        ) {
            Guard::Confirm { text, shown } => {
                assert_eq!(text, now);
                assert_eq!(shown, vec![earlier.clone()]);
            }
            other => panic!("{other:?}"),
        }
        // An irreversible routine: refused, nothing rewritten.
        assert!(matches!(
            weigh(
                None,
                false,
                std::slice::from_ref(&earlier),
                false,
                true,
                now
            ),
            Guard::Refuse(_)
        ));
        // The request's own on-screen correction is put back as heard.
        let own = on_screen(now, 4, 5, "The Wiki");
        assert_eq!(
            weigh(Some(&own), true, &[], true, false, now),
            Guard::Go(now.into())
        );
    }

    fn restart(first: usize, last: usize) -> reflex_types::Correction {
        reflex_types::Correction {
            heard: String::new(),
            canonical: String::new(),
            rule: reflex_types::CorrectionRule::Restart,
            confidence: 1.0,
            source: TermSource::User,
            first_word: first,
            last_word: last,
        }
    }

    #[test]
    fn a_restart_with_an_on_screen_correction_goes_to_the_planner_as_heard() {
        let raw = "okay quick post it to zed corp";
        let mut c = on_screen(raw, 5, 6, "Zed Corp");
        c.corrections.push(restart(0, 1));
        c.text = crate::vocab::pieces(raw, &c.corrections)
            .into_iter()
            .map(|p| p.text)
            .collect();
        assert_eq!(c.text, "post it to Zed Corp");
        match weigh(Some(&c), true, &[], true, false, &c.text) {
            Guard::Go(text) => {
                assert_eq!(text, "post it to zed corp");
                assert!(!text.contains("Zed Corp"));
            }
            Guard::Confirm { text, .. } => assert!(!text.contains("Zed Corp"), "{text}"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn an_on_screen_name_left_in_the_text_after_reverting_stays_flagged() {
        // The same name twice: the entry asked about is reverted, the other
        // still writes the screen's spelling.
        let raw = "okay quick post zed corp to zed corp";
        let mut c = on_screen(raw, 3, 4, "Zed Corp");
        let mut other = c.corrections[0].clone();
        other.first_word = 6;
        other.last_word = 7;
        c.corrections.push(other);
        c.corrections.push(restart(0, 1));
        c.confirm = vec![0];
        c.text = crate::vocab::pieces(raw, &c.corrections)
            .into_iter()
            .map(|p| p.text)
            .collect();
        match weigh(Some(&c), false, &[], true, false, &c.text) {
            Guard::Confirm { text, shown } => {
                assert_eq!(text, "post zed corp to Zed Corp");
                assert!(!shown.is_empty());
            }
            other => panic!("must stay flagged: {other:?}"),
        }
    }

    #[test]
    fn own_empty_corrections_keep_the_inherited_ones() {
        let earlier = on_screen("post it to zed corp", 3, 4, "Zed Corp");
        let empty = MCorrected {
            raw: "x".into(),
            text: "x".into(),
            corrections: vec![],
            confirm: vec![],
            irreversible_verb: None,
        };
        assert!(matches!(
            weigh(Some(&empty), false, &[earlier], true, false, "x"),
            Guard::Confirm { .. }
        ));
    }

    #[test]
    fn an_on_screen_term_is_refused_as_an_irreversible_target() {
        assert!(on_screen_target(&corrected(TermSource::OnScreen, vec![0]), false).is_some());
        assert!(on_screen_target(&corrected(TermSource::OnScreen, vec![]), true).is_some());
        assert!(on_screen_target(&corrected(TermSource::OnScreen, vec![]), false).is_none());
        assert!(on_screen_target(&corrected(TermSource::Entity, vec![0]), true).is_none());
    }

    #[test]
    fn the_pixel_route_is_off_by_default_and_needs_a_pointer() {
        let parts = || {
            crate::setup::fixture_parts(
                Arc::new(fixture_app::FixtureWorld::new()),
                ExecMode::Drive,
                Arc::new(Yes::default()),
                Arc::new(reflex_act::MemoryRecorder::new()),
            )
            .unwrap()
        };
        assert!(!crate::config::Config::default().pixel_route);
        let s = Session::new(parts(), Arc::new(|_| {})).unwrap();
        assert!(!s.exec.pixel_route());
        // Switched on with no pointer to click with: still off.
        let mut p = parts();
        p.pixel.enabled = true;
        let s = Session::new(p, Arc::new(|_| {})).unwrap();
        assert!(!s.exec.pixel_route());
        let mut p = parts();
        p.pixel = PixelParts {
            enabled: true,
            pointer: Some(Arc::new(reflex_act::FakePointer::default())),
        };
        let s = Session::new(p, Arc::new(|_| {})).unwrap();
        assert!(s.exec.pixel_route());
    }

    #[test]
    fn a_failed_run_about_one_app_shows_the_tables_line() {
        let parts = crate::setup::fixture_parts(
            Arc::new(fixture_app::FixtureWorld::new()),
            ExecMode::Drive,
            Arc::new(Yes::default()),
            Arc::new(reflex_act::MemoryRecorder::new()),
        )
        .unwrap();
        let s = Session::new(parts, Arc::new(|_| {})).unwrap();
        let routine = s
            .matcher
            .tier1()
            .routine(&RoutineId::from("fixture.mute"))
            .cloned()
            .unwrap();
        let fixture = AppId::from("fixture");
        let display = s.matcher.app_names().display("fixture");
        let cases: Vec<(ExecError, String)> = vec![
            (
                ExecError::UnverifiedApp(fixture.clone()),
                format!(
                    "{display} is running from an unexpected location. Quit that copy and try again."
                ),
            ),
            (
                ExecError::WrongAppInFront(fixture.clone()),
                format!("{display} was not in front, so nothing was sent."),
            ),
            (
                ExecError::NoWindow(fixture.clone()),
                format!("{display} has no window here to type into."),
            ),
            (
                reflex_types::AxError::AppNotFound("fixture".into()).into(),
                format!("{display} is not responding yet."),
            ),
        ];
        for (e, line) in cases {
            let mut s = Session::new(
                crate::setup::fixture_parts(
                    Arc::new(fixture_app::FixtureWorld::new()),
                    ExecMode::Drive,
                    Arc::new(Yes::default()),
                    Arc::new(reflex_act::MemoryRecorder::new()),
                )
                .unwrap(),
                Arc::new(|_| {}),
            )
            .unwrap();
            let mut req = s.begin("mute fixture", false, Vec::new());
            let out = RunOutcome {
                status: RunStatus::Failed(e.clone()),
                route: None,
                skipped: Vec::new(),
                steps: Vec::new(),
                elapsed: Duration::ZERO,
                escalate: false,
                demote: false,
                unchecked: 0,
                model_checked: 0,
                route_result: None,
                request: None,
                notes: Vec::new(),
            };
            s.report_run(&mut req, &routine, &out);
            assert_eq!(req.failure.as_deref(), Some(line.as_str()), "{e:?}");
            assert_eq!(
                req.failure_kind,
                Some(crate::outcome::of_error(&e)),
                "{e:?}"
            );
        }
    }
}

/// The guard on undoing a misheard request (`Action::Correct`), with
/// scripted decisions against the fixture world.
#[cfg(test)]
mod undo_tests {
    use super::*;
    use std::sync::Mutex;

    /// Answers every prompt yes.
    struct Yes;

    impl reflex_types::Confirmer for Yes {
        fn confirm(&self, _d: &str, _g: &reflex_types::GateDecision) -> bool {
            true
        }
    }

    /// Apps that are running or not, as told; records launches and quits.
    struct Apps {
        running: bool,
        launched: Mutex<Vec<AppId>>,
        quit: Mutex<Vec<AppId>>,
    }

    impl AppControl for Apps {
        fn is_running(&self, _app: &AppId) -> Result<bool, reflex_types::ActError> {
            Ok(self.running)
        }
        fn launch_hidden(&self, app: &AppId) -> Result<(), reflex_types::ActError> {
            self.launched.lock().unwrap().push(app.clone());
            Ok(())
        }
        fn quit(&self, app: &AppId) -> Result<(), reflex_types::ActError> {
            self.quit.lock().unwrap().push(app.clone());
            Ok(())
        }
    }

    struct T {
        s: Session,
        world: Arc<fixture_app::FixtureWorld>,
        apps: Arc<Apps>,
        events: Arc<Mutex<Vec<UiEvent>>>,
    }

    fn session(mode: ExecMode, running: bool) -> T {
        let world = Arc::new(fixture_app::FixtureWorld::new());
        let mut parts = crate::setup::fixture_parts(
            world.clone(),
            mode,
            Arc::new(Yes),
            Arc::new(reflex_act::MemoryRecorder::new()),
        )
        .unwrap();
        let apps = Arc::new(Apps {
            running,
            launched: Mutex::new(Vec::new()),
            quit: Mutex::new(Vec::new()),
        });
        parts.apps = Some(apps.clone());
        let events = Arc::new(Mutex::new(Vec::new()));
        let e = events.clone();
        let s = Session::new(parts, Arc::new(move |u| e.lock().unwrap().push(u))).unwrap();
        T {
            s,
            world,
            apps,
            events,
        }
    }

    #[test]
    fn the_memory_passed_holds_only_apps_still_on_plan_apps() {
        let mut t = session(ExecMode::DryRun, true);
        for (app, text) in [
            ("dev.reflex.fixture", "open the inbox"),
            ("com.example.other", "rename the file to secret plans"),
        ] {
            t.s.memory.push_back(MemoryEntry {
                app: AppId::from(app),
                bundle: Some(app.into()),
                text: text.into(),
                outcome: crate::outcome::DONE,
            });
        }
        t.s.parts.plan_apps = vec!["dev.reflex.fixture".into(), "com.example.other".into()];
        assert_eq!(t.s.allowed_memory().len(), 2);
        // The other app was taken off the list: its entry is not sent.
        t.s.parts.plan_apps = vec!["dev.reflex.fixture".into()];
        assert_eq!(
            t.s.allowed_memory().lines(),
            vec!["open the inbox -> done".to_owned()]
        );
        t.s.parts.plan_apps.clear();
        assert!(t.s.allowed_memory().is_empty());
    }

    fn remote(
        text: &str,
        real: bool,
    ) -> (
        crate::events::RemoteRequest,
        Arc<Mutex<Vec<String>>>,
        Arc<AtomicBool>,
    ) {
        let said = Arc::new(Mutex::new(Vec::new()));
        let s = said.clone();
        let withdrawn = Arc::new(AtomicBool::new(false));
        (
            crate::events::RemoteRequest {
                what: crate::events::RemoteWhat::Text(text.into()),
                real,
                refused: Arc::new(move |why| s.lock().unwrap().push(why)),
                withdrawn: withdrawn.clone(),
                started: Arc::new(|| {}),
                declined: Arc::new(|_, _| {}),
            },
            said,
            withdrawn,
        )
    }

    const OPEN: &str = "open the fixture conversation with maria garcia";

    #[test]
    fn a_socket_request_is_a_dry_run_unless_real_and_the_mode_stays() {
        let mut t = session(ExecMode::Drive, true);
        let (r, said, _) = remote(OPEN, false);
        t.s.handle(Input::Remote(r));
        assert!(said.lock().unwrap().is_empty());
        assert!(t.world.action_log().is_empty(), "a dry run sends nothing");
        assert!(t
            .events
            .lock()
            .unwrap()
            .iter()
            .any(|e| matches!(e, UiEvent::Status(Status::Done { dry_run: true, .. }))));
        assert_eq!(t.s.mode, ExecMode::Drive, "the mode is put back");
        let (r, _, _) = remote(OPEN, true);
        t.s.handle(Input::Remote(r));
        assert!(!t.world.action_log().is_empty(), "allowed real input runs");
    }

    #[test]
    fn a_socket_request_never_replaces_a_press_in_progress() {
        let mut t = session(ExecMode::Drive, true);
        let press = t.s.begin("", true, Vec::new());
        t.s.current = Some(press);
        let (r, said, _) = remote(OPEN, true);
        t.s.handle(Input::Remote(r));
        assert_eq!(
            *said.lock().unwrap(),
            vec!["busy: a request of the user is in progress".to_owned()]
        );
        assert!(t.s.current.is_some(), "the press is still in progress");
        assert!(t.world.action_log().is_empty());
    }

    #[test]
    fn a_socket_request_is_declined_by_the_session_even_with_a_yes_confirmer() {
        // The test confirmer answers every prompt yes, and no socket
        // bookkeeping is involved: the session's own guard declines.
        let mut t = session(ExecMode::Drive, true);
        let declined = Arc::new(Mutex::new(Vec::new()));
        let d = declined.clone();
        let (mut r, _, _) = remote("send hello to maria garcia in fixture", true);
        r.declined = Arc::new(move |desc, _| d.lock().unwrap().push(desc));
        t.s.handle(Input::Remote(r));
        assert_eq!(declined.lock().unwrap().len(), 1);
        assert!(t.world.sent_messages().is_empty(), "nothing was sent");
        assert!(!t.s.remote_guard.running());
        // The same request typed by the user is confirmed (yes) and sent.
        t.s.handle(Input::Typed("send hello to maria garcia in fixture".into()));
        assert_eq!(t.world.sent_messages().len(), 1);
    }

    #[test]
    fn a_socket_request_withdrawn_after_it_began_ends_unseen() {
        let mut t = session(ExecMode::Drive, true);
        let (mut r, _, withdrawn) = remote(OPEN, true);
        // The user takes over at the moment the session begins it.
        let w = withdrawn.clone();
        r.started = Arc::new(move || w.store(true, Ordering::SeqCst));
        t.events.lock().unwrap().clear();
        t.s.handle(Input::Remote(r));
        assert!(t.world.action_log().is_empty());
        assert!(!t
            .events
            .lock()
            .unwrap()
            .iter()
            .any(|e| matches!(e, UiEvent::Status(_))));
        assert!(!t.s.vocab.busy.load(Ordering::SeqCst), "not left busy");
    }

    #[test]
    fn handled_user_inputs_are_taken_off_the_queue_count() {
        let mut t = session(ExecMode::DryRun, true);
        let q = t.s.queued_handle();
        q.store(2, Ordering::SeqCst);
        t.s.handle(Input::Typed(OPEN.into()));
        assert_eq!(q.load(Ordering::SeqCst), 1);
        t.s.handle(Input::Reload);
        assert_eq!(q.load(Ordering::SeqCst), 1, "not a user request");
        t.s.handle(Input::Typed(OPEN.into()));
        t.s.handle(Input::Typed(OPEN.into()));
        assert_eq!(q.load(Ordering::SeqCst), 0, "never below zero");
    }

    #[test]
    fn a_withdrawn_socket_request_never_starts() {
        let mut t = session(ExecMode::Drive, true);
        let (r, said, withdrawn) = remote(OPEN, true);
        withdrawn.store(true, Ordering::SeqCst);
        t.events.lock().unwrap().clear();
        t.s.handle(Input::Remote(r));
        assert!(said.lock().unwrap().is_empty());
        assert!(t.events.lock().unwrap().is_empty());
        assert!(t.world.action_log().is_empty());
    }

    #[test]
    fn a_socket_request_keeps_away_from_models_and_the_users_question() {
        let mut t = session(ExecMode::DryRun, true);
        let (r, _, _) = remote("undo that", false);
        t.s.handle(Input::Remote(r));
        assert!(
            t.events.lock().unwrap().iter().any(|e| matches!(
                e,
                UiEvent::Status(Status::Failed(l)) if l.contains("another program")
            )),
            "{:?}",
            t.events.lock().unwrap()
        );
        assert!(!t.s.remote, "the flag is put back");
    }

    fn decision(action: Action, routine: &str) -> Decision {
        Decision {
            tier: Tier::Reflex,
            action,
            routine: Some(RoutineId::from(routine)),
            slots: Default::default(),
            route: None,
            clause: 0,
            clauses: 1,
            confidence: 1.0,
            stage: Stage::Final,
            utterance_start_unix_ms: 0,
            request_end_unix_ms: None,
            decided_at_unix_ms: 0,
            explanation: String::new(),
            would_have_fired: Vec::new(),
            race: None,
            correction: None,
            confirm_correction: false,
        }
    }

    fn fire(routine: &str) -> Decision {
        decision(Action::Fire, routine)
    }

    fn correct(fired: &str, undo: &str) -> Decision {
        decision(
            Action::Correct {
                fired: RoutineId::from(fired),
                undo: Some(reflex_match::Undo {
                    routine: RoutineId::from(undo),
                    slots: Default::default(),
                    via: String::new(),
                }),
            },
            fired,
        )
    }

    impl T {
        fn launches(&self) -> usize {
            let sink = self
                .world
                .action_log()
                .iter()
                .filter(|e| matches!(e.action, StepAction::Launch(_)))
                .count();
            sink + self.apps.launched.lock().unwrap().len()
        }
        fn notices(&self) -> Vec<String> {
            self.events
                .lock()
                .unwrap()
                .iter()
                .filter_map(|e| match e {
                    UiEvent::Notice(n) => Some(n.clone()),
                    _ => None,
                })
                .collect()
        }
    }

    #[test]
    fn a_quit_of_an_app_that_was_not_running_is_never_undone_by_a_launch() {
        // "Close iTunes", Music not running: the quit runs and delivers
        // nothing, then a wrong Correct names the opposite (open).
        let mut t = session(ExecMode::Drive, false);
        let mut req = t.s.begin("close the fixture app", true, Vec::new());
        t.s.process(&mut req, vec![fire("fixture.quit")]);
        assert_eq!(
            req.delivered.get(&RoutineId::from("fixture.quit")),
            Some(&false)
        );
        t.s.process(&mut req, vec![correct("fixture.quit", "fixture.open")]);
        assert_eq!(t.launches(), 0, "{:?}", t.world.action_log());
        assert_eq!(req.failure, None);
    }

    #[test]
    fn an_undo_that_launches_an_app_never_runs_even_after_a_delivered_quit() {
        let mut t = session(ExecMode::Drive, true);
        let mut req = t.s.begin("close the fixture app", true, Vec::new());
        t.s.process(&mut req, vec![fire("fixture.quit")]);
        assert_eq!(
            req.delivered.get(&RoutineId::from("fixture.quit")),
            Some(&true)
        );
        t.s.process(&mut req, vec![correct("fixture.quit", "fixture.open")]);
        assert_eq!(t.launches(), 0);
        assert!(
            t.notices()
                .iter()
                .any(|n| n.contains("nothing can undo it automatically")),
            "{:?}",
            t.notices()
        );
        assert_eq!(req.failure_kind, Some(crate::outcome::HEARD_DIFFERENTLY));
    }

    #[test]
    fn a_safe_undo_runs_only_after_a_run_that_delivered_something() {
        // Delivered: muted, then undone (unmuted).
        let mut t = session(ExecMode::Drive, true);
        let mut req = t.s.begin("mute fixture", true, Vec::new());
        t.s.process(&mut req, vec![fire("fixture.mute")]);
        assert!(t.world.model().muted());
        t.s.process(&mut req, vec![correct("fixture.mute", "fixture.unmute")]);
        assert!(!t.world.model().muted(), "undone");

        // Dry run: nothing delivered, nothing undone.
        let mut t = session(ExecMode::DryRun, true);
        let mut req = t.s.begin("mute fixture", true, Vec::new());
        t.s.process(&mut req, vec![fire("fixture.mute")]);
        t.s.process(&mut req, vec![correct("fixture.mute", "fixture.unmute")]);
        assert_eq!(
            req.delivered.get(&RoutineId::from("fixture.mute")),
            Some(&false)
        );
        assert!(!t.world.action_log().iter().any(|e| e.result.is_ok()));
        assert_eq!(req.failure, None);

        // The goal already held: nothing sent, so the undo does not run.
        let mut t = session(ExecMode::Drive, true);
        let mut first = t.s.begin("mute fixture", true, Vec::new());
        t.s.process(&mut first, vec![fire("fixture.mute")]);
        assert!(t.world.model().muted());
        let mut req = t.s.begin("mute fixture", true, Vec::new());
        t.s.process(&mut req, vec![fire("fixture.mute")]);
        assert_eq!(
            req.delivered.get(&RoutineId::from("fixture.mute")),
            Some(&false)
        );
        t.s.process(&mut req, vec![correct("fixture.mute", "fixture.unmute")]);
        assert!(
            t.world.model().muted(),
            "not undone: this request sent nothing"
        );

        // Never fired in this request: nothing to undo.
        let mut t = session(ExecMode::Drive, true);
        let mut req = t.s.begin("unmute fixture", true, Vec::new());
        t.s.process(&mut req, vec![correct("fixture.unmute", "fixture.mute")]);
        assert!(!t.world.model().muted());
    }

    #[test]
    fn after_a_correct_the_final_transcripts_own_decision_still_runs() {
        let mut t = session(ExecMode::Drive, false);
        let mut req = t.s.begin("mute fixture", true, Vec::new());
        t.s.process(
            &mut req,
            vec![
                correct("fixture.quit", "fixture.open"),
                fire("fixture.mute"),
            ],
        );
        assert!(t.world.model().muted(), "the final decision ran");
        assert_eq!(t.launches(), 0);
        assert_eq!(req.failure, None);
    }

    #[test]
    fn an_undo_that_opens_quits_or_carries_a_risk_is_not_safe() {
        let t = session(ExecMode::DryRun, true);
        let tier1 = t.s.matcher.tier1();
        let safe = |id: &str| {
            let id = RoutineId::from(id);
            undo_is_safe(tier1.routine(&id).unwrap(), tier1.irreversible(&id))
        };
        assert!(!safe("fixture.open"));
        assert!(!safe("fixture.quit"));
        assert!(!safe("chrome.open"));
        assert!(
            !safe("finder.show_sidebar"),
            "brings an app forward or launches it"
        );
        assert!(safe("fixture.unmute"));
        assert!(safe("fixture.mute"));
    }
}

/// The command phrases the recognizer is given.
#[cfg(test)]
mod phrase_tests {
    use super::*;
    use std::sync::Mutex;

    struct No;

    impl reflex_types::Confirmer for No {
        fn confirm(&self, _d: &str, _g: &reflex_types::GateDecision) -> bool {
            false
        }
    }

    fn session(sink: Option<PhraseSink>) -> Session {
        let mut parts = crate::setup::fixture_parts(
            Arc::new(fixture_app::FixtureWorld::new()),
            ExecMode::DryRun,
            Arc::new(No),
            Arc::new(reflex_act::MemoryRecorder::new()),
        )
        .unwrap();
        parts.phrases = sink;
        Session::new(parts, Arc::new(|_| {})).unwrap()
    }

    #[test]
    fn slotless_active_triggers_and_the_answer_words_only() {
        let s = session(None);
        let tier1 = s.matcher.tier1();
        let list = command_phrases(tier1.routines(), std::iter::empty());
        // The answer words are context phrases, not here.
        assert!(!list.iter().any(|p| p == "yes" || p == "don't"));
        for r in tier1.routines() {
            let ok = r.status == reflex_types::Status::Active && r.slots.is_empty();
            for t in &r.triggers {
                let has = list.iter().any(|p| p.eq_ignore_ascii_case(t.trim()));
                if ok && !t.contains('{') {
                    assert!(has, "{t} of {}", r.id);
                }
            }
        }
        // Nothing with a slot, not even its literal part.
        assert!(list.iter().all(|p| !p.contains('{')));
        let send = tier1
            .routine(&RoutineId::from("fixture.send_message"))
            .unwrap();
        assert!(!send.slots.is_empty());
        for t in &send.triggers {
            let literal = t.split('{').next().unwrap().trim();
            assert!(
                !list.iter().any(|p| p == literal),
                "{literal:?} of a slot trigger"
            );
        }
        // Deduplicated, case ignored.
        let mut seen = HashSet::new();
        assert!(list.iter().all(|p| seen.insert(p.to_lowercase())));
    }

    #[test]
    fn the_list_is_capped_and_learned_phrases_need_a_slotless_routine() {
        let s = session(None);
        let tier1 = s.matcher.tier1();
        let mute = RoutineId::from("fixture.mute");
        let send = RoutineId::from("fixture.send_message");
        let learned = [
            ("hush the fixture".to_owned(), mute.clone()),
            ("tell {contact} {message}".to_owned(), send.clone()),
            ("ping maria".to_owned(), send),
        ];
        let list = command_phrases(tier1.routines(), learned.iter().map(|(p, r)| (p, r)));
        assert!(list.iter().any(|p| p == "hush the fixture"));
        assert!(!list.iter().any(|p| p == "ping maria"));

        let mut many = tier1.routine(&mute).unwrap().clone();
        many.triggers = (0..3 * MAX_PHRASES).map(|i| format!("mute {i}")).collect();
        let list = command_phrases(std::iter::once(&many), std::iter::empty());
        assert_eq!(list.len(), MAX_PHRASES);
    }

    #[test]
    fn the_matcher_gets_the_raw_text_of_a_negation_and_nothing_when_it_is_unknown() {
        use crate::events::Raw;
        let s = session(None);
        let final_of = |t: &str| reflex_types::TranscriptEvent {
            at_unix_ms: 0,
            update: TranscriptUpdate::final_text(t),
        };
        let text = |e: reflex_types::TranscriptEvent| match e.update {
            TranscriptUpdate::Final { text: t, .. } => t,
            _ => unreachable!(),
        };
        let known = |h: &str| Raw::Known(h.into());
        // A phrase dropped a "don't": matched as heard.
        assert_eq!(
            text(s.as_heard(final_of("mute fixture"), known("don't mute fixture"))),
            "don't mute fixture"
        );
        // No negation heard: the phrase stands.
        assert_eq!(
            text(s.as_heard(final_of("mute fixture"), known("mute fixtur"))),
            "mute fixture"
        );
        // Nothing replaced.
        assert_eq!(
            text(s.as_heard(final_of("mute fixture"), known("mute fixture"))),
            "mute fixture"
        );
        // Raw text unknown: nothing rewritten reaches the matcher.
        assert_eq!(text(s.as_heard(final_of("mute fixture"), Raw::Unknown)), "");
    }

    #[test]
    fn the_phrases_are_given_at_start_and_after_a_reload() {
        let got: Arc<Mutex<Vec<usize>>> = Arc::default();
        let g = got.clone();
        let mut s = session(Some(Arc::new(move |l: Vec<String>| {
            g.lock().unwrap().push(l.len())
        })));
        let wait = |n: usize| {
            let until = Instant::now() + Duration::from_secs(5);
            while got.lock().unwrap().len() < n && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(5));
            }
            got.lock().unwrap().clone()
        };
        let first = wait(1);
        assert!(first[0] > 13, "{first:?}");
        s.handle(Input::Reload);
        assert_eq!(wait(2).len(), 2);
    }
}

/// Nothing reaches a model before the end of a spoken request (see
/// [`crate::early`]).
#[cfg(test)]
mod early_tests {
    use super::*;
    use std::sync::Mutex;

    /// Records each request it is asked to plan; plans nothing.
    #[derive(Default)]
    struct Spy(Mutex<Vec<String>>);

    impl Planner for Spy {
        fn backend(&self) -> PlanBackend {
            PlanBackend::Text
        }
        fn connect(&self, _: &CancelToken) -> Result<Duration, reflex_types::PlanError> {
            Ok(Duration::ZERO)
        }
        fn plan(
            &self,
            request: &PlanRequest,
            _: &dyn Observer,
            _: &CancelToken,
            _: &mut dyn FnMut(PlanEvent) -> Feedback,
        ) -> Result<reflex_types::LlmUsage, reflex_types::PlanError> {
            self.0.lock().unwrap().push(request.request.clone());
            Err(reflex_types::PlanError::MissingInput("spy".into()))
        }
    }

    struct Yes;

    impl Confirmer for Yes {
        fn confirm(&self, _: &str, _: &reflex_types::GateDecision) -> bool {
            true
        }
    }

    fn escalation() -> Decision {
        Decision {
            tier: Tier::Plan,
            action: Action::Escalate,
            routine: None,
            slots: Default::default(),
            route: None,
            clause: 0,
            clauses: 1,
            confidence: 0.0,
            stage: Stage::Final,
            utterance_start_unix_ms: 0,
            request_end_unix_ms: None,
            decided_at_unix_ms: 0,
            explanation: String::new(),
            would_have_fired: Vec::new(),
            race: None,
            correction: None,
            confirm_correction: false,
        }
    }

    #[test]
    fn the_fallback_refuses_while_the_key_is_held_or_an_early_run_is_on() {
        let spy = Arc::new(Spy::default());
        let mut parts = crate::setup::fixture_parts(
            Arc::new(fixture_app::FixtureWorld::new()),
            ExecMode::Drive,
            Arc::new(Yes),
            Arc::new(reflex_act::MemoryRecorder::new()),
        )
        .unwrap();
        parts.planner = Some(spy.clone());
        parts.plan_apps = vec![fixture_app::BUNDLE_ID.to_owned()];
        let mut s = Session::new(parts, Arc::new(|_| {})).unwrap();
        let d = escalation();
        // Spoken, key still held, no final yet.
        let mut req = s.begin("open the side panel of", true, Vec::new());
        s.fallback(&mut req, &d);
        assert!(spy.0.lock().unwrap().is_empty());
        // Inside an early run, whatever the key.
        req.held_ms = Some(900);
        req.in_early = true;
        s.fallback(&mut req, &d);
        assert!(spy.0.lock().unwrap().is_empty());
        // The key released: the request reaches the planner.
        req.in_early = false;
        s.fallback(&mut req, &d);
        assert_eq!(*spy.0.lock().unwrap(), vec!["open the side panel of"]);
        // A typed request is never held.
        let mut typed = s.begin("open the side panel", false, Vec::new());
        s.fallback(&mut typed, &d);
        assert_eq!(spy.0.lock().unwrap().len(), 2);
    }

    /// One fixed tree per reader.
    struct OneTree(AxTree);

    impl AxSource for OneTree {
        fn trusted(&self) -> bool {
            true
        }
        fn frontmost(&self) -> Result<AppId, reflex_types::AxError> {
            Ok(self.0.app.clone())
        }
        fn snapshot(&self, _: &AppId) -> Result<AxTree, reflex_types::AxError> {
            Ok(self.0.clone())
        }
        fn subscribe(
            &self,
            _: &AppId,
        ) -> Result<std::sync::mpsc::Receiver<reflex_types::AxEvent>, reflex_types::AxError>
        {
            Err(reflex_types::AxError::Platform("none".into()))
        }
        fn running(&self, _: &AppId) -> Result<bool, reflex_types::AxError> {
            Ok(true)
        }
    }

    fn tree(partial: bool, title: &str) -> AxTree {
        AxTree {
            app: AppId::from("com.example.notes"),
            captured_unix_ms: 0,
            partial,
            cuts: vec![],
            pid: None,
            frontmost: true,
            window_title: Some(title.into()),
            root: reflex_types::AxNode::new("Application"),
        }
    }

    #[test]
    fn the_planner_observer_reads_deeper_when_the_usual_read_is_partial() {
        let observer = |shallow: AxTree, deep: Option<AxTree>| TreeObserver {
            source: Arc::new(OneTree(shallow)),
            deep: deep.map(|t| Arc::new(OneTree(t)) as Arc<dyn AxSource>),
            app: Arc::new(Mutex::new(None)),
            read: Arc::default(),
            handed: Arc::default(),
        };
        let o = observer(tree(true, "shallow"), Some(tree(false, "deep")));
        assert!(o.read.get().is_none());
        assert_eq!(o.tree().unwrap().window_title.as_deref(), Some("deep"));
        assert!(o.read.get().is_some(), "the first read is stamped");
        // A complete usual read is used as it is.
        let o = observer(tree(false, "shallow"), Some(tree(false, "deep")));
        assert_eq!(o.tree().unwrap().window_title.as_deref(), Some("shallow"));
        // No deeper reader: the partial read.
        let o = observer(tree(true, "shallow"), None);
        assert_eq!(o.tree().unwrap().window_title.as_deref(), Some("shallow"));
    }

    #[test]
    fn the_tree_read_after_a_passed_step_is_the_next_observation_once() {
        let o = TreeObserver {
            source: Arc::new(OneTree(tree(false, "read"))),
            deep: None,
            app: Arc::new(Mutex::new(Some(AppId::from("com.example.notes")))),
            read: Arc::default(),
            handed: Arc::default(),
        };
        let hand = |t: AxTree, at: Instant| *o.handed.lock().unwrap() = Some((at, t));
        hand(tree(false, "after step"), Instant::now());
        assert_eq!(
            o.tree().unwrap().window_title.as_deref(),
            Some("after step")
        );
        // Used once: the next observation is read.
        assert_eq!(o.tree().unwrap().window_title.as_deref(), Some("read"));
        // Partial, or too old: read afresh.
        hand(tree(true, "after step"), Instant::now());
        assert_eq!(o.tree().unwrap().window_title.as_deref(), Some("read"));
        if let Some(old) = Instant::now().checked_sub(Duration::from_secs(5)) {
            hand(tree(false, "after step"), old);
            assert_eq!(o.tree().unwrap().window_title.as_deref(), Some("read"));
        }
        // Partial but showing an open context menu: handed over, still
        // marked partial.
        let mut menu = tree(true, "menu open");
        let mut item = reflex_types::AxNode::new("MenuItem");
        item.title = Some("Rename".into());
        let mut open = reflex_types::AxNode::new("Menu");
        open.children.push(item);
        menu.root.children.push(open);
        hand(menu, Instant::now());
        let seen = o.tree().unwrap();
        assert_eq!(seen.window_title.as_deref(), Some("menu open"));
        assert!(seen.partial);
    }
}
