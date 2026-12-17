//! Vocabulary correction (D35) through the session, against the headless
//! fixture world, with fakes for the stored terms, the screen, the
//! spoken-forms job and the fallback. The matcher's own corrector does the
//! correcting.

use fixture_app::FixtureWorld;
use reflex_act::MemoryRecorder;
use reflex_app::setup::fixture_parts;
use reflex_app::vocab::{ScreenTerms, SpokenFormsSource, TermStore, VocabParts, VocabularyPlanner};
use reflex_app::{Input, Session, Status, UiEvent};
use reflex_types::{
    ActionRecord, Alias, AliasOrigin, AudioClip, AxTree, CancelToken, Confirmer, CorrectionRecord,
    CorrectionRule, ExecMode, Feedback, GateDecision, GateInput, LlmUsage, Observer, PlanError,
    PlanEvent, PlanRequest, Recorder, RequestRecord, SafetyGate, SoundRecord, Term, TermSource,
    Tier, Transcriber, TranscriptEvent, TranscriptUpdate, UtteranceSound, VoiceError, WordSound,
};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Stored terms in memory; records what the session persists.
#[derive(Default)]
struct Terms {
    terms: Mutex<Vec<Term>>,
    version: AtomicUsize,
    aliases: Mutex<Vec<(String, Alias)>>,
    touched: Mutex<Vec<String>>,
    lacking: Mutex<Vec<Term>>,
    forms_added: Mutex<Vec<String>>,
}

impl TermStore for Terms {
    fn version(&self) -> Option<u64> {
        Some(self.version.load(Ordering::SeqCst) as u64)
    }
    fn vocabulary(&self) -> Vec<Term> {
        self.terms.lock().unwrap().clone()
    }
    fn project_terms(&self, _dir: &Path) -> Vec<Term> {
        Vec::new()
    }
    fn put_alias(&self, canonical: &str, alias: &Alias) -> bool {
        self.aliases
            .lock()
            .unwrap()
            .push((canonical.into(), alias.clone()));
        true
    }
    fn touch(&self, canonical: &str, _now: u64) {
        self.touched.lock().unwrap().push(canonical.into());
    }
    fn lacking_extra_forms(&self) -> Vec<Term> {
        self.lacking.lock().unwrap().clone()
    }
    fn add_spoken_forms(&self, canonical: &str, _forms: &[String]) {
        self.forms_added.lock().unwrap().push(canonical.into());
        self.lacking
            .lock()
            .unwrap()
            .retain(|t| t.canonical != canonical);
    }
}

/// The screen shows these terms.
struct Screen(Vec<Term>);

impl ScreenTerms for Screen {
    fn terms_on_screen(&self, _previous: &[Term], _tree: &AxTree) -> Vec<Term> {
        self.0.clone()
    }
}

/// A gate that allows everything: the correction alone must force the
/// prompt.
struct AllowAll;

impl SafetyGate for AllowAll {
    fn assess(&self, _input: &GateInput) -> GateDecision {
        GateDecision::allow()
    }
}

struct Answer {
    yes: bool,
    asked: Mutex<Vec<String>>,
}

impl Confirmer for Answer {
    fn confirm(&self, description: &str, _d: &GateDecision) -> bool {
        self.asked.lock().unwrap().push(description.into());
        self.yes
    }
}

#[derive(Default)]
struct Mic;

impl Transcriber for Mic {
    fn start(&self) -> Result<Receiver<TranscriptEvent>, VoiceError> {
        let (tx, rx) = mpsc::channel();
        std::mem::forget(tx);
        Ok(rx)
    }
    fn stop(&self) {}
    fn last_utterance_audio(&self) -> Option<AudioClip> {
        None
    }
}

#[derive(Default)]
struct Rec {
    inner: MemoryRecorder,
    corrections: Mutex<Vec<CorrectionRecord>>,
    sounds: Mutex<Vec<SoundRecord>>,
}

impl Recorder for Rec {
    fn record(&self, r: &ActionRecord) {
        self.inner.record(r);
    }
    fn record_request(&self, r: &RequestRecord) {
        self.inner.record_request(r);
    }
    fn record_correction(&self, r: &CorrectionRecord) {
        self.corrections.lock().unwrap().push(r.clone());
    }
    fn record_sound(&self, r: &SoundRecord) {
        self.sounds.lock().unwrap().push(r.clone());
    }
}

struct H {
    session: Session,
    events: Arc<Mutex<Vec<UiEvent>>>,
    world: Arc<FixtureWorld>,
    answer: Arc<Answer>,
    terms: Arc<Terms>,
    rec: Arc<Rec>,
}

fn alias_term(canonical: &str, heard: &str, source: TermSource) -> Term {
    let mut t = Term::new(canonical, source);
    t.aliases.push(Alias {
        heard: heard.into(),
        confidence: 0.9,
        learned_from: AliasOrigin::HandWritten,
    });
    t
}

fn harness(
    mode: ExecMode,
    yes: bool,
    stored: Vec<Term>,
    screen: Vec<Term>,
    tweak: impl FnOnce(&mut reflex_app::Parts),
) -> H {
    let world = Arc::new(FixtureWorld::new());
    let answer = Arc::new(Answer {
        yes,
        asked: Mutex::new(Vec::new()),
    });
    let rec = Arc::new(Rec::default());
    let terms = Arc::new(Terms::default());
    *terms.terms.lock().unwrap() = stored;
    let mut parts = fixture_parts(world.clone(), mode, answer.clone(), rec.clone()).unwrap();
    parts.gate = Arc::new(AllowAll);
    parts.transcriber = Some(Arc::new(Mic));
    parts.vocab = Some(VocabParts {
        terms: Some(terms.clone()),
        screen: Some(Arc::new(Screen(screen))),
        ..VocabParts::default()
    });
    tweak(&mut parts);
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = {
        let e = events.clone();
        Arc::new(move |x: UiEvent| e.lock().unwrap().push(x))
    };
    H {
        session: Session::new(parts, sink).unwrap(),
        events,
        world,
        answer,
        terms,
        rec,
    }
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

impl H {
    fn say(&mut self, text: &str) {
        self.session.handle(Input::TalkDown);
        // The screen is read in the background at key down.
        std::thread::sleep(Duration::from_millis(100));
        let ev = |u| {
            Input::Transcript(TranscriptEvent {
                at_unix_ms: now(),
                update: u,
            })
        };
        self.session
            .handle(ev(TranscriptUpdate::Partial(text.into())));
        self.session.handle(Input::TalkUp);
        self.session.handle(ev(TranscriptUpdate::EndOfUtterance));
        self.session.handle(ev(TranscriptUpdate::final_text(text)));
    }
    fn events(&self) -> Vec<UiEvent> {
        self.events.lock().unwrap().clone()
    }
    fn corrected(&self) -> bool {
        self.events()
            .iter()
            .any(|e| matches!(e, UiEvent::Corrected(_)))
    }
    fn asked(&self) -> Vec<String> {
        self.answer.asked.lock().unwrap().clone()
    }
}

const MISHEARD: &str = "send hello to marie garcia in fixture";
const RIGHT: &str = "send hello to maria garcia in fixture";

fn maria() -> Vec<Term> {
    vec![alias_term(
        "Maria Garcia",
        "marie garcia",
        TermSource::Entity,
    )]
}

#[test]
fn a_correction_on_an_irreversible_target_forces_the_prompt_even_when_the_gate_allows() {
    let mut h = harness(ExecMode::Drive, false, maria(), vec![], |_| {});
    h.say(MISHEARD);
    assert!(h.corrected(), "{:?}", h.events());
    let asked = h.asked();
    assert_eq!(asked.len(), 1, "{:?}", h.events());
    assert!(
        asked[0].contains("Maria Garcia") && asked[0].contains("marie garcia"),
        "{asked:?}"
    );
    assert!(
        h.world.sent_messages().is_empty(),
        "declined: nothing delivered"
    );
    assert!(h.world.action_log().is_empty());
    assert_eq!(h.rec.inner.requests().len(), 1);
    assert!(!h.rec.inner.requests()[0].ok);
    assert_eq!(
        h.rec.inner.requests()[0].outcome.as_deref(),
        Some(reflex_app::outcome::CORRECTION_NOT_CONFIRMED)
    );
}

#[test]
fn without_a_correction_the_gate_alone_decides() {
    let mut h = harness(ExecMode::Drive, false, maria(), vec![], |_| {});
    h.say(RIGHT);
    assert!(!h.corrected());
    assert!(
        h.asked().is_empty(),
        "the gate allowed and nothing was corrected"
    );
    assert_eq!(h.world.sent_messages().len(), 1);
}

#[test]
fn dry_run_shows_the_same_prompt() {
    let mut h = harness(ExecMode::DryRun, false, maria(), vec![], |_| {});
    h.say(MISHEARD);
    assert_eq!(h.asked().len(), 1, "{:?}", h.events());
    assert!(h.world.action_log().is_empty());
}

#[test]
fn a_term_from_the_screen_never_becomes_the_target_of_an_irreversible_action() {
    // The only way "marie garcia" becomes "Maria Garcia" here is a term
    // read from the screen.
    let screen = vec![alias_term(
        "Maria Garcia",
        "marie garcia",
        TermSource::OnScreen,
    )];
    let mut h = harness(ExecMode::Drive, true, vec![], screen, |_| {});
    h.say(MISHEARD);
    assert!(!h.corrected(), "{:?}", h.events());
    assert!(h.world.sent_messages().is_empty(), "{:?}", h.events());
    assert!(h.asked().is_empty());
    assert!(matches!(
        h.events().last(),
        Some(UiEvent::Status(Status::Failed(_)))
    ));
    // Control: the same screen term does correct a reversible request, so
    // the refusal above is the guard, not a term that never arrived.
    h.say("open the fixture conversation with marie garcia");
    assert!(h.corrected(), "{:?}", h.events());
}

#[test]
fn typed_requests_are_not_corrected() {
    let mut h = harness(ExecMode::Drive, false, maria(), vec![], |_| {});
    h.session.handle(Input::Typed(MISHEARD.into()));
    assert!(!h.corrected());
    assert!(h.rec.corrections.lock().unwrap().is_empty());
}

#[test]
fn each_spoken_request_records_its_correction_and_success_reinforces_the_alias() {
    let mut h = harness(ExecMode::Drive, true, maria(), vec![], |_| {});
    h.say(MISHEARD);
    assert_eq!(h.world.sent_messages().len(), 1, "{:?}", h.events());
    let recs = h.rec.corrections.lock().unwrap().clone();
    assert_eq!(recs.len(), 1);
    assert_eq!(recs[0].raw, MISHEARD);
    assert!(recs[0].corrected.contains("Maria Garcia"));
    assert_eq!(recs[0].request_id, h.rec.inner.requests()[0].request_id);
    let aliases = h.terms.aliases.lock().unwrap().clone();
    assert!(
        aliases
            .iter()
            .any(|(c, a)| c == "Maria Garcia" && a.confidence > 0.9),
        "{aliases:?}"
    );
    assert!(h
        .terms
        .touched
        .lock()
        .unwrap()
        .contains(&"Maria Garcia".to_string()));
}

#[test]
fn undo_after_the_action_ran_reverses_nothing_and_lowers_the_alias() {
    let mut h = harness(ExecMode::Drive, true, maria(), vec![], |_| {});
    h.say(MISHEARD);
    let sent = h.world.sent_messages().len();
    let requests = h.rec.inner.requests().len();
    h.say("undo that");
    assert_eq!(
        h.world.sent_messages().len(),
        sent,
        "nothing is reversed or re-sent"
    );
    assert_eq!(
        h.rec.inner.requests().len(),
        requests,
        "an undo is not a request"
    );
    let aliases = h.terms.aliases.lock().unwrap().clone();
    let last = aliases.last().unwrap();
    assert_eq!(last.0, "Maria Garcia");
    assert!(last.1.confidence < 0.9, "{aliases:?}");
    let recs = h.rec.corrections.lock().unwrap().clone();
    assert!(recs.last().unwrap().undone);
    assert!(h
        .events()
        .iter()
        .any(|e| matches!(e, UiEvent::Notice(n) if n.contains("not reversed"))));
}

#[test]
fn a_typed_edit_of_the_transcript_teaches_a_user_correction() {
    let mut h = harness(
        ExecMode::DryRun,
        true,
        vec![Term::new("Maria Garcia", TermSource::Entity)],
        vec![],
        |_| {},
    );
    h.say("open the fixture conversation with mario garcio");
    h.session.handle(Input::Edit(
        "open the fixture conversation with Maria Garcia".into(),
    ));
    let aliases = h.terms.aliases.lock().unwrap().clone();
    assert!(
        aliases
            .iter()
            .any(|(c, a)| c == "Maria Garcia" && a.learned_from == AliasOrigin::UserCorrection),
        "{aliases:?}"
    );
}

/// Records the vocabulary it was given.
#[derive(Default)]
struct VocabPlanner(Mutex<Vec<Vec<String>>>);

impl VocabularyPlanner for VocabPlanner {
    fn plan_with_vocabulary(
        &self,
        _r: &PlanRequest,
        _o: &dyn Observer,
        _c: &CancelToken,
        _e: &mut dyn FnMut(PlanEvent) -> Feedback,
        v: &reflex_plan::Vocabulary,
    ) -> Result<LlmUsage, PlanError> {
        self.0
            .lock()
            .unwrap()
            .push(v.terms.iter().map(|t| t.canonical.clone()).collect());
        Ok(LlmUsage::default())
    }
}

#[test]
fn the_fallback_gets_the_vocabulary() {
    let vp = Arc::new(VocabPlanner::default());
    let v = vp.clone();
    let provider = reflex_plan::ScriptedProvider::new();
    let planner = Arc::new(reflex_plan::TextPlanner::new(
        Arc::new(provider),
        reflex_plan::PlannerConfig::default(),
    ));
    let mut h = harness(ExecMode::DryRun, false, maria(), vec![], move |p| {
        p.planner = Some(planner);
        p.plan_apps = vec![fixture_app::BUNDLE_ID.into()];
        if let Some(vocab) = p.vocab.as_mut() {
            vocab.planner = Some(v);
        }
    });
    h.say("rearrange the zebra sock drawer");
    let seen = vp.0.lock().unwrap().clone();
    assert_eq!(seen.len(), 1, "{:?}", h.events());
    assert!(seen[0].contains(&"Maria Garcia".to_string()));
    assert_eq!(h.rec.inner.requests()[0].tier, Tier::Plan);
}

/// Records which names it was asked about.
#[derive(Default)]
struct Forms(Mutex<Vec<String>>);

impl SpokenFormsSource for Forms {
    fn extra_forms(&self, terms: &[Term]) -> (Vec<(String, Vec<String>)>, Option<String>) {
        let mut asked = self.0.lock().unwrap();
        asked.extend(terms.iter().map(|t| t.canonical.clone()));
        (
            terms
                .iter()
                .map(|t| (t.canonical.clone(), vec![t.canonical.to_lowercase()]))
                .collect(),
            None,
        )
    }
}

#[test]
fn the_spoken_forms_job_sends_only_public_names() {
    let forms = Arc::new(Forms::default());
    let f = forms.clone();
    let h = harness(ExecMode::DryRun, false, vec![], vec![], move |p| {
        if let Some(vocab) = p.vocab.as_mut() {
            vocab.forms = Some(f);
            vocab.forms_every = Duration::from_millis(20);
        }
    });
    *h.terms.lacking.lock().unwrap() = vec![
        Term::new("Obsidian", TermSource::InstalledApp),
        Term::new("Maria Garcia", TermSource::Entity),
        Term::new("NextJS", TermSource::Project),
        Term::new("Secret Plan", TermSource::User),
    ];
    std::thread::sleep(Duration::from_millis(400));
    let asked = forms.0.lock().unwrap().clone();
    assert!(asked.contains(&"Obsidian".to_string()));
    assert!(
        !asked.contains(&"NextJS".to_string()),
        "a dependency name never leaves"
    );
    assert!(
        !asked.contains(&"Maria Garcia".to_string()),
        "a person's name never leaves"
    );
    assert!(!asked.contains(&"Secret Plan".to_string()));
    assert_eq!(h.terms.forms_added.lock().unwrap().len(), 1);
}

// ----- The correction guard on every path (security round 2) -----

/// A fallback that records the request text it was given.
#[derive(Default)]
struct PlanSpy(Mutex<Vec<String>>);

impl VocabularyPlanner for PlanSpy {
    fn plan_with_vocabulary(
        &self,
        r: &PlanRequest,
        _o: &dyn Observer,
        _c: &CancelToken,
        _e: &mut dyn FnMut(PlanEvent) -> Feedback,
        _v: &reflex_plan::Vocabulary,
    ) -> Result<LlmUsage, PlanError> {
        self.0.lock().unwrap().push(r.request.clone());
        Ok(LlmUsage::default())
    }
}

fn with_fallback(spy: Arc<PlanSpy>) -> impl FnOnce(&mut reflex_app::Parts) {
    move |p| {
        p.planner = Some(Arc::new(reflex_plan::TextPlanner::new(
            Arc::new(reflex_plan::ScriptedProvider::new()),
            reflex_plan::PlannerConfig::default(),
        )));
        p.plan_apps = vec![fixture_app::BUNDLE_ID.into()];
        if let Some(vocab) = p.vocab.as_mut() {
            vocab.planner = Some(spy);
        }
    }
}

/// No routine does this, and "post" is an irreversible verb whose object
/// was corrected.
const UNMATCHED_MISHEARD: &str = "post the quarterly report for marie garcia on the team wiki";

#[test]
fn fallback_a_flagged_correction_declined_never_reaches_the_planner() {
    let spy = Arc::new(PlanSpy::default());
    let mut h = harness(
        ExecMode::Drive,
        false,
        maria(),
        vec![],
        with_fallback(spy.clone()),
    );
    h.say(UNMATCHED_MISHEARD);
    assert!(h.corrected(), "{:?}", h.events());
    let asked = h.asked();
    assert_eq!(asked.len(), 1, "{:?}", h.events());
    assert!(
        asked[0].starts_with("Ask the fallback to:") && asked[0].contains("Maria Garcia"),
        "{asked:?}"
    );
    assert!(
        spy.0.lock().unwrap().is_empty(),
        "the planner was not called"
    );
    assert!(h.world.action_log().is_empty());
    assert_eq!(h.rec.inner.requests().len(), 1);
    assert!(!h.rec.inner.requests()[0].ok);
}

#[test]
fn fallback_a_flagged_correction_confirmed_reaches_the_planner_corrected() {
    let spy = Arc::new(PlanSpy::default());
    let mut h = harness(
        ExecMode::DryRun,
        true,
        maria(),
        vec![],
        with_fallback(spy.clone()),
    );
    h.say(UNMATCHED_MISHEARD);
    assert_eq!(h.asked().len(), 1, "{:?}", h.events());
    let seen = spy.0.lock().unwrap().clone();
    assert_eq!(seen.len(), 1, "{:?}", h.events());
    assert!(seen[0].contains("Maria Garcia"), "{seen:?}");
}

#[test]
fn fallback_an_on_screen_term_as_an_irreversible_target_goes_as_heard() {
    let spy = Arc::new(PlanSpy::default());
    let screen = vec![alias_term(
        "Maria Garcia",
        "marie garcia",
        TermSource::OnScreen,
    )];
    let mut h = harness(
        ExecMode::DryRun,
        true,
        vec![],
        screen,
        with_fallback(spy.clone()),
    );
    h.say(UNMATCHED_MISHEARD);
    let seen = spy.0.lock().unwrap().clone();
    assert_eq!(seen.len(), 1, "{:?}", h.events());
    assert_eq!(
        seen[0], UNMATCHED_MISHEARD,
        "the raw words, not the screen's"
    );
}

#[test]
fn a_slot_answer_carries_the_guard_of_the_question() {
    let mut h = harness(ExecMode::Drive, false, maria(), vec![], |_| {});
    // Corrected, then asked for a slot: nothing runs yet.
    h.say("message marie garcia hello in fixture");
    let first = h.asked().len();
    assert!(
        h.events().iter().any(|e| matches!(e, UiEvent::Ask(_))),
        "{:?}",
        h.events()
    );
    // The answer has no correction of its own, and the gate allows, but it
    // continues the corrected request: the prompt is mandatory.
    h.session.handle(Input::Typed(RIGHT.into()));
    assert_eq!(h.asked().len(), first + 1, "{:?}", h.events());
    assert!(h.world.sent_messages().is_empty(), "declined");
}

#[test]
fn undo_rerun_carries_the_remaining_corrections() {
    let mut stored = maria();
    stored.push(alias_term("hello", "helo", TermSource::User));
    let mut h = harness(ExecMode::Drive, false, stored, vec![], |_| {});
    h.say("send helo to marie garcia in fixture");
    let first = h.asked().len();
    assert_eq!(first, 1, "{:?}", h.events());
    // Declined, so it did not run; "undo that" reverts the last correction
    // and runs the rest again. The one left is still a correction.
    h.say("undo that");
    assert!(h.world.sent_messages().is_empty(), "{:?}", h.events());
    // The re-run asks who "marie garcia" is; the answer still carries the
    // correction left ("helo" to "hello"), so the prompt is mandatory.
    h.session.handle(Input::Typed(RIGHT.into()));
    let asked = h.asked();
    assert_eq!(asked.len(), first + 1, "{:?}", h.events());
    assert!(asked.last().unwrap().contains("helo"), "{asked:?}");
    assert!(h.world.sent_messages().is_empty());
}

#[test]
fn a_typed_edit_is_the_users_own_words() {
    let mut h = harness(ExecMode::Drive, false, maria(), vec![], |_| {});
    h.say(MISHEARD);
    assert_eq!(h.asked().len(), 1);
    // The edit says exactly what to do: no correction is carried, the gate
    // alone decides (it allows here).
    h.session.handle(Input::Edit(RIGHT.into()));
    assert_eq!(h.asked().len(), 1, "{:?}", h.events());
    assert_eq!(h.world.sent_messages().len(), 1);
}

// ----- On-screen text never leaves through a record (security round 2) -----

const OPEN_MISHEARD: &str = "open the fixture conversation with marie garcia";

fn words_of(text: &str) -> UtteranceSound {
    UtteranceSound {
        encoder: "fake".into(),
        utterance: vec![0.5, 0.5],
        words: text
            .split_whitespace()
            .enumerate()
            .map(|(i, w)| WordSound {
                word: w.into(),
                start_ms: i as u32 * 100,
                end_ms: i as u32 * 100 + 100,
                vector: vec![i as f32, 1.0],
            })
            .collect(),
    }
}

fn on_screen_open() -> H {
    let screen = vec![alias_term(
        "Maria Garcia",
        "marie garcia",
        TermSource::OnScreen,
    )];
    let mut h = harness(ExecMode::Drive, true, vec![], screen, |p| {
        p.sound_wait = Some(Arc::new(|_| Some(words_of(OPEN_MISHEARD))));
    });
    h.say(OPEN_MISHEARD);
    assert!(h.corrected(), "{:?}", h.events());
    // The sound record is written off the session's thread.
    std::thread::sleep(Duration::from_millis(200));
    h
}

#[test]
fn scrub_the_correction_record_keeps_no_screen_text() {
    let h = on_screen_open();
    let recs = h.rec.corrections.lock().unwrap().clone();
    assert_eq!(recs.len(), 1);
    assert_eq!(recs[0].corrected, OPEN_MISHEARD);
    assert_eq!(recs[0].corrections.len(), 1);
    assert_eq!(recs[0].corrections[0].canonical, "");
    assert_eq!(recs[0].corrections[0].source, TermSource::OnScreen);
}

#[test]
fn scrub_the_request_record_has_the_heard_text() {
    let h = on_screen_open();
    let reqs = h.rec.inner.requests();
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].request, OPEN_MISHEARD, "{:?}", reqs[0]);
    // The outcome is a fixed kind, never request or screen text.
    let o = reqs[0].outcome.clone().unwrap();
    assert!(reflex_app::outcome::ALL.contains(&o.as_str()), "{o}");
    assert!(!o.contains("garcia") && !o.contains("Garcia") && !o.contains("fixture"));
}

#[test]
fn scrub_action_records_have_the_heard_text() {
    let h = on_screen_open();
    let actions = h.rec.inner.records();
    assert!(!actions.is_empty());
    assert!(
        actions.iter().all(|a| a.request == OPEN_MISHEARD),
        "{actions:?}"
    );
}

#[test]
fn scrub_the_sound_record_names_no_screen_entity() {
    let h = on_screen_open();
    let sounds = h.rec.sounds.lock().unwrap().clone();
    assert_eq!(sounds.len(), 1);
    assert!(
        sounds[0]
            .entities
            .iter()
            .all(|e| e.entity != "Maria Garcia"),
        "{:?}",
        sounds[0]
    );
}

#[test]
fn scrub_no_alias_is_learned_and_no_term_touched_for_screen_text() {
    let mut h = on_screen_open();
    assert!(h.terms.aliases.lock().unwrap().is_empty());
    assert!(h.terms.touched.lock().unwrap().is_empty());
    // "Undo that" after it ran: no alias is lowered for a term that may not
    // be stored, and the undone record is scrubbed too.
    h.say("undo that");
    assert!(h.terms.aliases.lock().unwrap().is_empty());
    let recs = h.rec.corrections.lock().unwrap().clone();
    let last = recs.last().unwrap();
    assert!(last.undone);
    assert_eq!(last.corrected, OPEN_MISHEARD);
    assert_eq!(last.corrections[0].canonical, "");
}

// ----- Guard state (security round 3) -----

const ASKING: &str = "message marie garcia hello in fixture";

#[test]
fn a_spoken_answer_with_no_correction_of_its_own_keeps_the_guard() {
    let mut h = harness(ExecMode::Drive, false, maria(), vec![], |_| {});
    h.say(ASKING);
    let first = h.asked().len();
    // Spoken: its own correction set is present and empty.
    h.say(RIGHT);
    assert_eq!(h.asked().len(), first + 1, "{:?}", h.events());
    assert!(h.world.sent_messages().is_empty());
}

#[test]
fn a_dropped_request_or_one_never_heard_keeps_the_guard_for_the_answer() {
    let mut h = harness(ExecMode::Drive, false, maria(), vec![], |_| {});
    h.say(ASKING);
    let first = h.asked().len();
    // Dropped: the talk key was part of a shortcut.
    h.session.handle(Input::TalkDown);
    h.session.handle(Input::TalkCancel);
    h.session.handle(Input::TalkUp);
    h.session.handle(Input::Transcript(TranscriptEvent {
        at_unix_ms: now(),
        update: TranscriptUpdate::final_text("whatever"),
    }));
    // Never heard: an empty final.
    h.session.handle(Input::TalkDown);
    h.session.handle(Input::TalkUp);
    h.session.handle(Input::Transcript(TranscriptEvent {
        at_unix_ms: now(),
        update: TranscriptUpdate::final_text(String::new()),
    }));
    h.session.handle(Input::Typed(RIGHT.into()));
    assert_eq!(h.asked().len(), first + 1, "{:?}", h.events());
    assert!(h.world.sent_messages().is_empty());
}

#[test]
fn only_the_next_request_inherits_a_slot_question() {
    let mut h = harness(ExecMode::Drive, false, maria(), vec![], |_| {});
    h.say(ASKING);
    // The answer, typed and unrelated: it inherits (one prompt at most)...
    h.session.handle(Input::Typed(
        "open the fixture conversation with maria garcia".into(),
    ));
    let after_answer = h.asked().len();
    // ...but the request after it inherits nothing: the gate alone decides.
    h.session.handle(Input::Typed(RIGHT.into()));
    assert_eq!(h.asked().len(), after_answer, "{:?}", h.events());
    assert_eq!(h.world.sent_messages().len(), 1);
}

/// A microphone that can be made to fail to open.
struct Flaky(Arc<std::sync::atomic::AtomicBool>);

impl Transcriber for Flaky {
    fn start(&self) -> Result<Receiver<TranscriptEvent>, VoiceError> {
        if self.0.load(Ordering::SeqCst) {
            return Err(VoiceError::Unavailable("microphone failed".into()));
        }
        let (tx, rx) = mpsc::channel();
        std::mem::forget(tx);
        Ok(rx)
    }
    fn stop(&self) {}
    fn last_utterance_audio(&self) -> Option<AudioClip> {
        None
    }
}

#[test]
fn a_microphone_that_fails_between_the_question_and_the_answer_keeps_the_guard() {
    let fail = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let f = fail.clone();
    let mut h = harness(ExecMode::Drive, false, maria(), vec![], move |p| {
        p.transcriber = Some(Arc::new(Flaky(f)));
    });
    h.say(ASKING);
    let first = h.asked().len();
    assert!(h.events().iter().any(|e| matches!(e, UiEvent::Ask(_))));
    // The talk key goes down and the microphone does not open.
    fail.store(true, Ordering::SeqCst);
    h.session.handle(Input::TalkDown);
    h.session.handle(Input::TalkUp);
    assert!(
        h.events()
            .iter()
            .any(|e| matches!(e, UiEvent::Status(Status::Failed(f)) if f.starts_with("speech"))),
        "{:?}",
        h.events()
    );
    // The answer, typed: still under the question's guard.
    h.session.handle(Input::Typed(RIGHT.into()));
    assert_eq!(h.asked().len(), first + 1, "{:?}", h.events());
    assert!(h.world.sent_messages().is_empty());
}

/// The forms of a hidden name pair by position with the forms of what was
/// heard, even when what was heard needs no encoding at all (so all four of
/// its forms are equal) and the hidden name does.
#[test]
fn every_encoded_form_is_redacted_when_the_heard_text_is_plain() {
    let hidden = vec![("Zed \"Z\" Corp".to_owned(), "zed".to_owned())];
    let text = "a Zed \"Z\" Corp b Zed%20%22Z%22%20Corp c Zed+%22Z%22+Corp d Zed \\\"Z\\\" Corp e";
    let out = reflex_app::vocab::redact_all(text, &hidden);
    assert_eq!(out, "a zed b zed c zed d zed e");
}

// ----- The routine picker (D38) gets the words as heard -----

#[derive(Default)]
struct PickSpy(Mutex<Vec<String>>);

impl reflex_app::pick::RoutinePicker for PickSpy {
    fn pick(
        &self,
        request: &str,
        _options: &[reflex_plan::pick::RoutineOption],
        _cancel: &CancelToken,
    ) -> Result<reflex_plan::pick::RoutinePick, reflex_plan::pick::PickError> {
        self.0.lock().unwrap().push(request.to_owned());
        Ok(reflex_plan::pick::RoutinePick::default())
    }
}

#[test]
fn the_picker_gets_the_raw_transcript_never_the_corrected_form() {
    // Any corrected transcript goes as heard: a correction may come from
    // the screen or the stored vocabulary, and neither leaves the machine.
    let spy = Arc::new(PickSpy::default());
    let s = spy.clone();
    let mut h = harness(ExecMode::DryRun, true, maria(), vec![], move |p| {
        p.picker = Some(s);
    });
    h.say(UNMATCHED_MISHEARD);
    assert!(h.corrected(), "{:?}", h.events());
    let seen = spy.0.lock().unwrap().clone();
    assert_eq!(
        seen,
        vec![UNMATCHED_MISHEARD.to_string()],
        "{:?}",
        h.events()
    );
}

// ----- Nothing read on the screen is ever learned durably -----

/// The fixture loader, keeping every phrase it was asked to learn.
struct SpyLoader {
    inner: reflex_app::setup::FixtureLoader,
    learned: Mutex<Vec<reflex_types::LearnedPhrase>>,
}

impl reflex_app::StoreLoader for SpyLoader {
    fn load(&self) -> Result<reflex_app::session::Loaded, String> {
        self.inner.load()
    }
    fn add_found_app(
        &self,
        app: &reflex_store::InstalledApp,
    ) -> Result<reflex_store::FoundAppAdded, String> {
        self.inner.add_found_app(app)
    }
    fn learn_phrase(
        &self,
        p: &reflex_types::LearnedPhrase,
    ) -> Result<reflex_store::Learned, String> {
        self.learned.lock().unwrap().push(p.clone());
        self.inner.learn_phrase(p)
    }
    fn learned_phrases(&self) -> Result<Vec<reflex_types::LearnedPhrase>, String> {
        self.inner.learned_phrases()
    }
    fn installed_apps(&self) -> Vec<reflex_store::InstalledApp> {
        self.inner.installed_apps()
    }
}

struct OneApp(reflex_store::InstalledApp);

impl reflex_app::lookup::AppFinder for OneApp {
    fn find(&self, _query: &str) -> reflex_store::AppLookup {
        reflex_store::AppLookup::One(self.0.clone())
    }
}

/// Accepts the launch of any bundle; the rest goes to the fixture world.
struct AnyLaunch(Arc<FixtureWorld>);

impl reflex_types::InputSink for AnyLaunch {
    fn perform(
        &self,
        app: Option<&reflex_types::AppId>,
        action: &reflex_types::StepAction,
        background: bool,
    ) -> Result<(), reflex_types::ActError> {
        if matches!(action, reflex_types::StepAction::Launch(_)) {
            return Ok(());
        }
        reflex_types::InputSink::perform(self.0.as_ref(), app, action, background)
    }
}

struct AlwaysFront;

impl reflex_ax::QuickCheck for AlwaysFront {
    fn quick_check(
        &self,
        _app: &reflex_types::AppId,
        _p: &reflex_types::Predicate,
    ) -> Option<Result<bool, reflex_types::AxError>> {
        Some(Ok(true))
    }
}

/// An app bundle "Zorblax Beta" in a temporary folder the loader trusts.
fn zorblax(dir: &Path) -> reflex_store::InstalledApp {
    let path = dir.join("Zorblax Beta.app");
    std::fs::create_dir_all(path.join("Contents")).unwrap();
    std::fs::write(
        path.join("Contents").join("Info.plist"),
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>com.example.zorblax</string>
<key>CFBundleName</key><string>Zorblax Beta</string>
</dict></plist>"#,
    )
    .unwrap();
    reflex_store::InstalledApp {
        name: "Zorblax Beta".into(),
        bundle_id: "com.example.zorblax".into(),
        path,
    }
}

fn found_app_harness(screen: Vec<Term>, dir: &Path) -> (H, Arc<SpyLoader>) {
    let spy = Arc::new(SpyLoader {
        inner: reflex_app::setup::FixtureLoader::new()
            .unwrap()
            .with_app_places(reflex_store::AppPlaces {
                trusted: vec![dir.to_owned()],
                never: Vec::new(),
            }),
        learned: Mutex::new(Vec::new()),
    });
    let (s, app) = (spy.clone(), zorblax(dir));
    let h = harness(ExecMode::Drive, true, vec![], screen, move |p| {
        p.loader = s;
        p.app_finder = Some(Arc::new(OneApp(app)));
        p.quick = Some(Arc::new(AlwaysFront));
        p.sink = Arc::new(AnyLaunch(Arc::new(FixtureWorld::new())));
    });
    (h, spy)
}

#[test]
fn an_open_request_corrected_from_the_screen_is_never_learned() {
    // Control: the same request as heard, with no correction, is learned.
    let dir = tempfile::tempdir().unwrap();
    let (mut h, spy) = found_app_harness(vec![], dir.path());
    h.say("open zorblax beta");
    assert_eq!(spy.learned.lock().unwrap().len(), 1, "{:?}", h.events());
    // Corrected from a term on the screen: it runs, nothing is stored.
    let dir = tempfile::tempdir().unwrap();
    let screen = vec![alias_term(
        "Zorblax Beta",
        "zorb lacks beta",
        TermSource::OnScreen,
    )];
    let (mut h, spy) = found_app_harness(screen, dir.path());
    h.say("open zorb lacks beta");
    assert!(h.corrected(), "{:?}", h.events());
    assert!(
        h.events()
            .iter()
            .any(|e| matches!(e, UiEvent::Status(Status::Done { .. }))),
        "{:?}",
        h.events()
    );
    assert!(spy.learned.lock().unwrap().is_empty(), "{:?}", h.events());
}

#[test]
fn a_pick_on_a_request_corrected_from_the_screen_is_never_learned() {
    struct Picks;
    impl reflex_app::pick::RoutinePicker for Picks {
        fn pick(
            &self,
            _r: &str,
            _o: &[reflex_plan::pick::RoutineOption],
            _c: &CancelToken,
        ) -> Result<reflex_plan::pick::RoutinePick, reflex_plan::pick::PickError> {
            Ok(reflex_plan::pick::RoutinePick {
                routine: Some("fixture.mute".into()),
                ..Default::default()
            })
        }
    }
    let run = |screen: Vec<Term>, said: &str| {
        let spy = Arc::new(SpyLoader {
            inner: reflex_app::setup::FixtureLoader::new().unwrap(),
            learned: Mutex::new(Vec::new()),
        });
        let s = spy.clone();
        let mut h = harness(ExecMode::Drive, true, vec![], screen, move |p| {
            p.loader = s;
            p.picker = Some(Arc::new(Picks));
        });
        h.say(said);
        (h, spy)
    };
    // A pick that covers the request is learned...
    let (h, spy) = run(vec![], "make the fixture quiet");
    assert_eq!(spy.learned.lock().unwrap().len(), 1, "{:?}", h.events());
    // ...one that leaves words out is not, corrected or not (see
    // `pick::uncovered`).
    let (h, spy) = run(vec![], "make zorblax beta quiet in fixture");
    assert!(spy.learned.lock().unwrap().is_empty(), "{:?}", h.events());
    let screen = vec![alias_term(
        "Zorblax Beta",
        "zorb lacks beta",
        TermSource::OnScreen,
    )];
    let (h, spy) = run(screen, "make zorb lacks beta quiet in fixture");
    assert!(h.corrected(), "{:?}", h.events());
    assert!(spy.learned.lock().unwrap().is_empty(), "{:?}", h.events());
}

/// A source with a menu bar over the harness's own, for the re-match after
/// a menu scan.
struct WithMenus {
    inner: Arc<dyn reflex_types::AxSource>,
    items: Vec<reflex_types::MenuItem>,
}

impl reflex_types::AxSource for WithMenus {
    fn trusted(&self) -> bool {
        self.inner.trusted()
    }
    fn frontmost(&self) -> Result<reflex_types::AppId, reflex_types::AxError> {
        self.inner.frontmost()
    }
    fn snapshot(&self, app: &reflex_types::AppId) -> Result<AxTree, reflex_types::AxError> {
        self.inner.snapshot(app)
    }
    fn subscribe(
        &self,
        app: &reflex_types::AppId,
    ) -> Result<Receiver<reflex_types::AxEvent>, reflex_types::AxError> {
        self.inner.subscribe(app)
    }
    fn running(&self, app: &reflex_types::AppId) -> Result<bool, reflex_types::AxError> {
        self.inner.running(app)
    }
    fn menus(
        &self,
        _app: &reflex_types::AppId,
    ) -> Result<Vec<reflex_types::MenuItem>, reflex_types::AxError> {
        Ok(self.items.clone())
    }
}

/// Menus on, the fixture's menu bar holding `titles` (with shortcuts).
fn with_menus(
    titles: &[(&str, &str)],
    loader: Arc<reflex_app::setup::FixtureLoader>,
) -> impl FnOnce(&mut reflex_app::Parts) {
    let items: Vec<reflex_types::MenuItem> = titles
        .iter()
        .map(|(title, key)| reflex_types::MenuItem {
            path: vec!["View".into(), (*title).into()],
            shortcut: Some((*key).into()),
            enabled: true,
        })
        .collect();
    move |p| {
        p.loader = loader;
        p.menus = reflex_app::menus::MenuParts {
            enabled: true,
            background: false,
            version: None,
        };
        p.source = Arc::new(WithMenus {
            inner: p.source.clone(),
            items,
        });
    }
}

#[test]
fn after_a_menu_scan_a_screen_term_still_cannot_be_an_irreversible_target() {
    // "show marie garcia" matches nothing until the menus are read; then
    // the corrected "show maria garcia" is a menu item (irreversible), and
    // its object came from the screen.
    let screen = vec![alias_term(
        "Maria Garcia",
        "marie garcia",
        TermSource::OnScreen,
    )];
    let loader = Arc::new(reflex_app::setup::FixtureLoader::new().unwrap());
    let mut h = harness(
        ExecMode::Drive,
        true,
        vec![],
        screen,
        with_menus(&[("Show Maria Garcia", "cmd+k")], loader.clone()),
    );
    h.say("show marie garcia");
    assert!(read(&loader), "the menus were read");
    assert!(h.corrected(), "{:?}", h.events());
    let pressed = h
        .world
        .action_log()
        .into_iter()
        .any(|e| matches!(e.action, reflex_types::StepAction::Press(_)));
    assert!(!pressed, "{:?}", h.events());
    let r = h.rec.inner.requests();
    assert_eq!(
        r.last().and_then(|r| r.outcome.as_deref()),
        Some(reflex_app::outcome::CORRECTION_REFUSED),
        "{:?}",
        h.events()
    );
}

#[test]
fn after_a_menu_scan_the_planner_still_gets_a_screen_term_as_heard() {
    let spy = Arc::new(PlanSpy::default());
    let screen = vec![alias_term(
        "Maria Garcia",
        "marie garcia",
        TermSource::OnScreen,
    )];
    let fallback = with_fallback(spy.clone());
    let loader = Arc::new(reflex_app::setup::FixtureLoader::new().unwrap());
    let menus = with_menus(&[("Zoom In", "cmd+=")], loader.clone());
    let mut h = harness(ExecMode::DryRun, true, vec![], screen, move |p| {
        fallback(p);
        menus(p);
    });
    h.say(UNMATCHED_MISHEARD);
    assert!(read(&loader), "the menus were read");
    let seen = spy.0.lock().unwrap().clone();
    assert_eq!(seen.len(), 1, "{:?}", h.events());
    assert_eq!(
        seen[0], UNMATCHED_MISHEARD,
        "the raw words, not the screen's"
    );
}

fn read(loader: &reflex_app::setup::FixtureLoader) -> bool {
    use reflex_app::StoreLoader;
    loader.menu_scan_state("fixture").unwrap().is_some()
}

// ----- The web search never carries text read on the screen -----

#[test]
fn an_on_screen_correction_never_reaches_the_search_url() {
    const SAID: &str = "search for zorb lax quantum";
    let screen = vec![alias_term(
        "Zorblax Quantum",
        "zorb lax quantum",
        TermSource::OnScreen,
    )];
    let mut h = harness(ExecMode::Drive, true, vec![], screen, |_| {});
    h.say(SAID);
    assert!(
        h.corrected(),
        "the screen term corrected it: {:?}",
        h.events()
    );
    let log = serde_json::to_string(
        &h.world
            .action_log()
            .into_iter()
            .map(|e| e.action)
            .collect::<Vec<_>>(),
    )
    .unwrap()
    .to_lowercase();
    assert!(!log.contains("zorblax"), "screen text in an action: {log}");
    assert!(
        log.contains("https://www.google.com/search?q=zorb%20lax%20quantum"),
        "the query goes as heard: {log} {:?}",
        h.events()
    );
    // A stored term (not from the screen) still corrects the query.
    let stored = vec![alias_term(
        "Zorblax Quantum",
        "zorb lax quantum",
        TermSource::Entity,
    )];
    let mut h = harness(ExecMode::Drive, true, stored, vec![], |_| {});
    h.say(SAID);
    let log = serde_json::to_string(
        &h.world
            .action_log()
            .into_iter()
            .map(|e| e.action)
            .collect::<Vec<_>>(),
    )
    .unwrap();
    assert!(log.contains("q=Zorblax%20Quantum"), "{log}");
}

/// A restart keeps the vocabulary's own entries and is appended as one
/// more: the on-screen words inside it still go as heard.
#[test]
fn a_restarted_web_search_still_sends_the_on_screen_words_as_heard() {
    const SAID: &str = "search search for zorb lax quantum";
    let screen = vec![alias_term(
        "Zorblax Quantum",
        "zorb lax quantum",
        TermSource::OnScreen,
    )];
    let mut h = harness(ExecMode::Drive, true, vec![], screen, |_| {});
    h.say(SAID);
    let records = h.rec.corrections.lock().unwrap().clone();
    let rules: Vec<(CorrectionRule, TermSource)> = records
        .iter()
        .flat_map(|r| r.corrections.iter())
        .map(|x| (x.rule, x.source))
        .collect();
    assert!(
        rules.contains(&(CorrectionRule::Restart, TermSource::User))
            && rules.iter().any(|(_, s)| *s == TermSource::OnScreen),
        "both entries: {rules:?} {:?}",
        h.events()
    );
    let logged = serde_json::to_string(&records).unwrap().to_lowercase();
    assert!(!logged.contains("zorblax"), "screen text logged: {logged}");
    let log = serde_json::to_string(
        &h.world
            .action_log()
            .into_iter()
            .map(|e| e.action)
            .collect::<Vec<_>>(),
    )
    .unwrap()
    .to_lowercase();
    assert!(!log.contains("zorblax"), "screen text in an action: {log}");
    assert!(
        log.contains("https://www.google.com/search?q=zorb%20lax%20quantum"),
        "the query goes as heard: {log} {:?}",
        h.events()
    );
}

// ----- Turning the fallback off stops every caller of the provider -----

/// Counts its calls and finds nothing, so the job keeps asking.
#[derive(Default)]
struct CountForms(AtomicUsize);

impl SpokenFormsSource for CountForms {
    fn extra_forms(&self, _terms: &[Term]) -> (Vec<(String, Vec<String>)>, Option<String>) {
        self.0.fetch_add(1, Ordering::SeqCst);
        (Vec::new(), None)
    }
}

#[test]
fn after_the_fallback_is_turned_off_nothing_calls_the_provider() {
    use reflex_app::settings::{FallbackSwap, SessionSetting};
    let forms = Arc::new(CountForms::default());
    let plans = Arc::new(PlanSpy::default());
    let picks = Arc::new(PickSpy::default());
    let (f, pl, pk) = (forms.clone(), plans.clone(), picks.clone());
    let mut h = harness(ExecMode::DryRun, true, vec![], vec![], move |p| {
        with_fallback(pl)(p);
        p.picker = Some(pk);
        if let Some(vocab) = p.vocab.as_mut() {
            vocab.forms = Some(f);
            vocab.forms_every = Duration::from_millis(20);
        }
    });
    *h.terms.lacking.lock().unwrap() = vec![Term::new("Obsidian", TermSource::InstalledApp)];
    let until = std::time::Instant::now() + Duration::from_secs(10);
    while forms.0.load(Ordering::SeqCst) == 0 && std::time::Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(forms.0.load(Ordering::SeqCst) > 0, "the job ran while on");

    h.session.handle(Input::Setting(SessionSetting::Fallback(
        FallbackSwap::default(),
    )));
    // A call already under way when the switch came may end; none starts.
    std::thread::sleep(Duration::from_millis(100));
    let after = forms.0.load(Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(forms.0.load(Ordering::SeqCst), after, "no extra_forms call");

    h.say("rearrange the zebra sock drawer");
    assert!(plans.0.lock().unwrap().is_empty(), "no plan");
    assert!(picks.0.lock().unwrap().is_empty(), "no pick");
    assert!(
        matches!(
            h.events().iter().rev().find_map(|e| match e {
                UiEvent::Status(s) if s.is_final() => Some(s.clone()),
                _ => None,
            }),
            Some(Status::Failed(_))
        ),
        "{:?}",
        h.events()
    );
}

// ----- A restart (self-correction) with an on-screen correction -----

const RESTART_OPEN: &str = "okay quick open the fixture conversation with marie garcia";

#[test]
fn a_restart_with_an_on_screen_name_reads_cleanly_and_leaves_no_screen_text() {
    let spy = Arc::new(PlanSpy::default());
    let screen = vec![alias_term(
        "Maria Garcia",
        "marie garcia",
        TermSource::OnScreen,
    )];
    let mut h = harness(ExecMode::DryRun, true, vec![], screen, |p| {
        with_fallback(spy.clone())(p);
        p.sound_wait = Some(Arc::new(|_| Some(words_of(RESTART_OPEN))));
    });
    h.say(RESTART_OPEN);
    std::thread::sleep(Duration::from_millis(200));
    let events = h.events();
    let line: Option<String> = events.iter().find_map(|e| match e {
        UiEvent::Corrected(p) => Some(p.iter().map(|x| x.text.as_str()).collect()),
        _ => None,
    });
    if let Some(line) = &line {
        assert!(!line.starts_with(' ') && !line.contains("  "), "{line:?}");
    }
    let restarted = events
        .iter()
        .any(|e| matches!(e, UiEvent::Corrected(p) if p.iter().any(|x| x.text.is_empty())));
    assert!(restarted, "the restart is shown: {events:?}");
    // Nothing of the screen's spelling reaches the planner or any record.
    for text in spy.0.lock().unwrap().iter() {
        assert!(!text.contains("Maria Garcia"), "{text}");
    }
    for r in h.rec.inner.requests() {
        assert!(!r.request.contains("Maria Garcia"), "{r:?}");
    }
    for a in h.rec.inner.records() {
        assert!(!format!("{a:?}").contains("Maria Garcia"), "{a:?}");
    }
    for c in h.rec.corrections.lock().unwrap().iter() {
        assert!(!format!("{c:?}").contains("Maria Garcia"), "{c:?}");
    }
    for s in h.rec.sounds.lock().unwrap().iter() {
        assert!(
            s.entities.iter().all(|e| e.entity != "Maria Garcia"),
            "{s:?}"
        );
    }
}
