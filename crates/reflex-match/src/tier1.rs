//! Tier 1: exact and fuzzy matching of an utterance against routine
//! triggers, with no model and no network.
//!
//! Rules, in the order they apply:
//!
//! 1. The utterance is normalized ([`crate::normalize`]). Its leading verb
//!    selects a verb frame ([`crate::frames`]), if one fits.
//! 2. A trigger matches when it lines up with every word of the utterance.
//!    Literal words match exactly, except that a literal that is a known
//!    name (an app, a cached entity, a candidate from the
//!    [`crate::CandidateSource`]) may match fuzzily, and under a frame only
//!    names of the frame's object types may. Slots take one or more words.
//! 3. Vetoes. A match is dropped when a negation word sits inside a slot,
//!    when the utterance starts like one of the routine's negative examples,
//!    or when it matches one of the routine's opposites.
//! 4. If nothing matched and the utterance holds a negation word, the
//!    negations are removed and the triggers tried again. A match there is
//!    reported as vetoed by that negation: `don't open slack` names
//!    `slack.open` and never acts on it.
//! 5. Slots are resolved: literal text, or the entity cache for
//!    `entity_cache` slots (fuzzily only when the frame allows the slot's
//!    type). A slot is needed when the matched trigger or a route uses it;
//!    a needed slot that is missing is asked for, or drops the routine when
//!    its spec says `fail`.
//! 6. Ranking: by confidence, then by the number of literal words (greedy
//!    longest match). Another routine within the ambiguity margin with at
//!    least as many literal words makes the result ambiguous.
//! 7. The best match is confident when its confidence reaches its routine's
//!    `accept` threshold.
//! 8. An utterance that is only a frame's verb (`open`, `message`) asks for
//!    the frame's first required slot.

use crate::candidates::CandidateItem;
use crate::decision::ShadowHit;
use crate::entities::{EntityLookup, EntityResolver};
use crate::frames::{frame_allows, Frames};
use crate::normalize::{fold_numbers, raw_words};
use crate::normalize::{is_correction, is_protected};
use crate::normalize::{is_function_word, is_negation, normalize, without_negations};
use crate::phonetic::{similarity, sound_distance, sound_key, sound_tolerance};
use crate::plan::AppNames;
use crate::template::{
    align, align_relaxed, align_with, Alignment, FuzzyHit, Part, Relax, Template, Typos,
    Vocabulary, APP_PREPOSITIONS,
};
use reflex_types::{
    placeholders, render, AppId, Entity, Missing, ObjectType, Resolve, RiskClass, Route, Routine,
    RoutineId, SlotType, SlotValue, SlotValues, Status, StoreError, VerbFrame,
};
use std::collections::{HashMap, HashSet};

/// A slot that tier 1 could not fill by itself.
#[derive(Debug, Clone, PartialEq)]
pub enum PendingSlot {
    /// The utterance has no words for it and its spec says to ask.
    Missing {
        /// The slot.
        slot: String,
    },
    /// Its spec says to always ask the user.
    AskAlways {
        /// The slot.
        slot: String,
        /// The words heard for it.
        heard: String,
    },
    /// Several cached entities fit.
    Ambiguous {
        /// The slot.
        slot: String,
        /// The words heard for it.
        heard: String,
        /// The entities, best first.
        candidates: Vec<Entity>,
    },
    /// No cached entity fits.
    NotFound {
        /// The slot.
        slot: String,
        /// The words heard for it.
        heard: String,
    },
    /// One cached entity fits, but only fuzzily or phonetically, and the
    /// match may not act on it unconfirmed: the routine is irreversible, or
    /// the name's score is below the routine's `accept` threshold.
    Confirm {
        /// The slot.
        slot: String,
        /// The words heard for it.
        heard: String,
        /// The entity it probably is.
        candidate: Entity,
        /// Similarity of the heard words to its name.
        score: f32,
    },
}

impl PendingSlot {
    /// The slot name.
    pub fn slot(&self) -> &str {
        match self {
            PendingSlot::Missing { slot }
            | PendingSlot::AskAlways { slot, .. }
            | PendingSlot::Ambiguous { slot, .. }
            | PendingSlot::NotFound { slot, .. }
            | PendingSlot::Confirm { slot, .. } => slot,
        }
    }
}

/// One routine that lined up with the utterance.
#[derive(Debug, Clone, PartialEq)]
pub struct Tier1Match {
    /// The routine.
    pub routine: RoutineId,
    /// Its status.
    pub status: Status,
    /// True when it must be treated as irreversible: the routine says so,
    /// its frame is irreversible, or the utterance's verb is.
    pub irreversible: bool,
    /// The app it is valid for.
    pub app: Option<AppId>,
    /// The verb frame selected by the utterance, if any.
    pub frame: Option<String>,
    /// The trigger that matched, as written.
    pub trigger: String,
    /// Its index in the routine's triggers.
    pub trigger_index: usize,
    /// Product of the word scores and the entity scores: 1 for an exact
    /// match, lower for every fuzzy word or name.
    pub confidence: f32,
    /// The routine's `accept` threshold.
    pub accept: f32,
    /// Literal words matched.
    pub literals: usize,
    /// Slots filled.
    pub slots: SlotValues,
    /// Slots not filled.
    pub pending: Vec<PendingSlot>,
    /// Words matched fuzzily.
    pub fuzzy: Vec<FuzzyHit>,
    /// True when a free-text slot (resolved literally or by the model) took
    /// words of the request. Such a match loses to one without.
    pub free_text: bool,
    /// Set when the app was recognized only by how its name sounds (the
    /// last resort, [`Tier1::match_words`]): the words heard and the app's
    /// display name. The app shows it as a correction.
    pub sound_alike: Option<FuzzyHit>,
}

impl Tier1Match {
    /// True when every slot is filled.
    pub fn complete(&self) -> bool {
        self.pending.is_empty()
    }

    /// One line on how it matched.
    pub fn describe(&self) -> String {
        let mut s = format!(
            "trigger {:?} of {} matched {}",
            self.trigger,
            self.routine,
            if self.fuzzy.is_empty() {
                "exactly".to_owned()
            } else {
                format!("with confidence {:.2}", self.confidence)
            }
        );
        for f in &self.fuzzy {
            s.push_str(&format!(" ({:?} heard as {:?})", f.heard, f.name));
        }
        s
    }

    /// The shadow log entry for it.
    pub fn shadow_hit(&self) -> ShadowHit {
        ShadowHit {
            routine: self.routine.clone(),
            slots: self.slots.clone(),
            confidence: self.confidence,
            trigger: self.trigger.clone(),
        }
    }
}

/// What tier 1 made of an utterance, among active routines.
#[derive(Debug, Clone, PartialEq)]
pub enum Tier1Outcome {
    /// One routine, at or above its `accept` threshold, with no rival.
    Match(Tier1Match),
    /// One routine, below its `accept` threshold.
    Weak(Tier1Match),
    /// Several routines within the ambiguity margin, best first.
    Ambiguous(Vec<Tier1Match>),
    /// A routine's trigger is in the utterance but a rule vetoes it.
    Vetoed {
        /// The routine.
        routine: RoutineId,
        /// Which rule, in words.
        rule: String,
    },
    /// The utterance is a frame's verb with nothing after it.
    MissingObject {
        /// The frame's verb.
        verb: String,
        /// The required slot to ask for.
        slot: String,
    },
    /// Nothing matched.
    NoMatch,
}

/// Tier 1's answer for one utterance.
#[derive(Debug, Clone, PartialEq)]
pub struct Tier1Result {
    /// The normalized words.
    pub words: Vec<String>,
    /// The verb frame selected by the leading words.
    pub frame: Option<VerbFrame>,
    /// The outcome among active routines.
    pub outcome: Tier1Outcome,
    /// Shadow and demoted routines that would have matched confidently.
    pub shadow: Vec<Tier1Match>,
}

impl Tier1Result {
    /// The confident match, if any.
    pub fn confident(&self) -> Option<&Tier1Match> {
        match &self.outcome {
            Tier1Outcome::Match(m) => Some(m),
            _ => None,
        }
    }
}

/// A routine with its templates compiled.
#[derive(Debug, Clone)]
pub(crate) struct Compiled {
    pub routine: Routine,
    /// One of the store's generated `open.<bundle>` or `quit.<bundle>`
    /// routines ([`is_generated_app_routine`]).
    pub generated_app: bool,
    /// Generated from the app's menu bar ([`is_menu_routine`]).
    pub menu: bool,
    /// Only launches or quits its app ([`app_level`]).
    pub app_level: bool,
    /// The spoken names of the routine's app (those its app's generated
    /// open and quit routines use), as words.
    pub own_names: Vec<Vec<String>>,
    /// Every name [`AppNames`] knows for the routine's app, as words, for
    /// the matching scope ([`Tier1::names_app`]). Empty for no app or the
    /// `system` app.
    pub scope_names: Vec<Vec<String>>,
    pub triggers: Vec<Template>,
    pub negatives: Vec<Template>,
    pub opposites: Vec<Template>,
    /// Slots used by a route.
    pub route_slots: HashSet<String>,
    /// Slots used by a trigger or a route: what a paraphrase must fill.
    pub needed: HashSet<String>,
    /// Treated as irreversible (routine or frame says so).
    pub irreversible: bool,
    /// The triggers with the parts a loose request may leave out marked
    /// optional ([`Tier1::relaxed`]), each with the index of its trigger.
    pub relaxed: Vec<(usize, Template)>,
    /// What a loose request may add.
    pub relax: Relax,
    /// The verb of the routine's frame: its `verb`, else the verb its
    /// first trigger starts with.
    pub frame_verb: Option<String>,
    /// Each trigger without a slot, as written and as the words a loose
    /// request must keep, with its index and [`sound_key`], for
    /// [`Tier1::sound_alike_trigger`].
    pub sound_forms: Vec<(usize, Vec<String>, String)>,
}

/// Marks the parts of a trigger a loose request may leave out: the
/// `optional_words`; for a reversible routine also the leading verb (when
/// `verb_optional`) and a qualifier naming the app by one of `names`
/// (`in <name>` anywhere, `<name>` at either end), unless the app is then
/// all that is left and `object_fallback` (`launch obsidian`: the app is
/// the object).
fn mark_optional(
    parts: &[Part],
    optional_words: &[&str],
    reversible: bool,
    verb_optional: bool,
    object_fallback: bool,
    frames: &Frames,
    names: &[Vec<String>],
) -> Vec<bool> {
    let lit = |i: usize| match parts.get(i) {
        Some(Part::Lit(w)) => Some(w.as_str()),
        _ => None,
    };
    let mut optional: Vec<bool> = (0..parts.len())
        .map(|i| lit(i).is_some_and(|w| optional_words.contains(&w)))
        .collect();
    if !reversible {
        return optional;
    }
    let lead: Vec<String> = (0..parts.len()).map_while(lit).map(str::to_owned).collect();
    let verb = frames.leading(&lead).map_or(0, |h| h.words);
    if verb_optional {
        optional[..verb].iter_mut().for_each(|o| *o = true);
    }
    let before_app = optional.clone();
    for name in names {
        let n = name.len();
        for i in 0..parts.len().saturating_sub(n - 1) {
            if !(0..n).all(|k| lit(i + k) == Some(name[k].as_str())) {
                continue;
            }
            let prep = i > 0 && lit(i - 1).is_some_and(|w| APP_PREPOSITIONS.contains(&w));
            let edge = i <= verb || i + n == parts.len();
            if prep {
                optional[i - 1..i + n].iter_mut().for_each(|o| *o = true);
            } else if edge {
                optional[i..i + n].iter_mut().for_each(|o| *o = true);
            }
        }
    }
    if object_fallback && !has_required(parts, &optional) {
        optional = before_app;
    }
    optional
}

/// Removes a trailing qualifier naming the app (`in obsidian`, or
/// `obsidian`) from a free-text value, when words are left.
fn strip_app_tail(heard: &mut Vec<String>, names: &[Vec<String>]) {
    for name in names {
        let n = name.len();
        if heard.len() > n && heard[heard.len() - n..] == name[..] {
            let mut cut = heard.len() - n;
            if cut > 1 && APP_PREPOSITIONS.contains(&heard[cut - 1].as_str()) {
                cut -= 1;
            }
            heard.truncate(cut);
            return;
        }
    }
}

/// Confidence of an app recognized only by how its name sounds: just over
/// the default `accept` (0.85), under every other kind of match.
const SOUND_SCORE: f32 = 0.86;

/// An app qualifier found by [`Tier1::app_qualified`]: the name's score,
/// its sound distance when heard only by sound, the app (display name in
/// lower case), the rest of the words and the words heard for the name.
type Qualifier = (f32, Option<f32>, String, Vec<String>, Vec<String>);

/// How much further by [`sound_distance`] than [`sound_tolerance`] the
/// frontmost app's name may be heard in [`Tier1::sound_alike`]: one more
/// vowel or voiced/voiceless swap, no more.
pub const FRONT_SOUND_SLACK: f32 = 0.5;

/// How much further by [`sound_distance`] than the closest candidate every
/// other candidate of a sound-alike match must be.
pub const SOUND_MARGIN: f32 = 0.5;

/// True when a part not marked optional is a literal word.
fn has_required(parts: &[Part], optional: &[bool]) -> bool {
    parts
        .iter()
        .zip(optional)
        .any(|(p, o)| matches!(p, Part::Lit(_)) && !o)
}

/// Words a loose request may hold or leave out for a reversible routine:
/// articles, `my`, politeness, `to`.
const OPTIONAL_WORDS: &[&str] = &["the", "a", "an", "my", "please", "to"];

/// Words that may follow a bare verb before its object (`send a message
/// to`, `open the`): a request of a verb and only these leaves the
/// frame's required slot empty. No pronoun: `close it` names its object.
const LEAD_INS: &[&str] = &["the", "a", "an", "my", "to", "for", "with", "about", "up"];

/// The same for an irreversible routine: articles only.
const OPTIONAL_ARTICLES: &[&str] = &["the", "a", "an", "my"];

/// Every template text of a routine's routes: API arguments, deep links,
/// step actions and step postconditions.
fn route_templates(routine: &Routine) -> Vec<String> {
    let mut out = Vec::new();
    for route in &routine.routes {
        match route {
            Route::Api { args, .. } => out.extend(args.values().cloned()),
            Route::Link { open, .. } => out.push(open.clone()),
            Route::Ui { .. } => {}
        }
        for step in route.steps() {
            out.extend(step.action.templates().into_iter().map(str::to_owned));
            out.extend(step.expect);
        }
    }
    out
}

fn slots_in(texts: &[String]) -> HashSet<String> {
    texts
        .iter()
        .filter_map(|t| placeholders(t).ok())
        .flatten()
        .collect()
}

impl Compiled {
    fn new(routine: Routine, frames: &Frames) -> Self {
        let compile = |list: &[String]| list.iter().filter_map(|t| Template::compile(t)).collect();
        let route_slots = slots_in(&route_templates(&routine));
        let mut needed = slots_in(&routine.triggers);
        needed.extend(route_slots.iter().cloned());
        Compiled {
            triggers: routine
                .triggers
                .iter()
                .map(|t| {
                    Template::compile(t).unwrap_or(Template {
                        text: t.clone(),
                        parts: Vec::new(),
                        optional: Vec::new(),
                    })
                })
                .collect(),
            negatives: compile(&routine.negatives),
            opposites: compile(&routine.opposites),
            route_slots,
            needed,
            irreversible: frames.irreversible(&routine),
            relaxed: Vec::new(),
            relax: Relax::default(),
            frame_verb: None,
            sound_forms: Vec::new(),
            generated_app: is_generated_app_routine(&routine),
            menu: is_menu_routine(&routine),
            app_level: app_level(&routine),
            own_names: Vec::new(),
            scope_names: Vec::new(),
            routine,
        }
    }

    /// Marks what a loose request may leave out of each trigger, and what
    /// it may add: articles for every routine; for a reversible routine
    /// also politeness and `to`, the leading verb, and a qualifier naming
    /// the routine's own app (`in calendar` anywhere, `calendar` at either
    /// end) by any name `apps` knows for it.
    fn relax(&mut self, frames: &Frames, apps: &AppNames) {
        let reversible = !self.irreversible;
        let optional_words = if reversible {
            OPTIONAL_WORDS
        } else {
            OPTIONAL_ARTICLES
        };
        self.frame_verb = frames
            .of_routine(&self.routine)
            .map(|f| f.verb.clone())
            .or_else(|| {
                let lead: Vec<String> = self
                    .triggers
                    .first()
                    .map(|t| t.literals().map(str::to_owned).collect())
                    .unwrap_or_default();
                frames.leading(&lead).map(|h| h.frame.verb)
            });
        let mut all_names: Vec<Vec<String>> = Vec::new();
        if let Some(v) = self.routine.valid_for.as_ref() {
            if v.app.as_str() != "system" {
                for n in apps.names(v.app.as_str()) {
                    let w = fold_numbers(raw_words(&n));
                    if !w.is_empty() && !all_names.contains(&w) {
                        all_names.push(w);
                    }
                }
            }
        }
        // Longest first, so `apple calendar` goes whole.
        all_names.sort_by_key(|n| std::cmp::Reverse(n.len()));
        self.scope_names = all_names.clone();
        let names: Vec<Vec<String>> = if reversible { all_names } else { Vec::new() };
        self.relax = Relax {
            words: optional_words.iter().map(|w| (*w).to_owned()).collect(),
            app_names: names.clone(),
        };
        // With a slot, the app is never the object: no fallback to keeping
        // it required (the slot-named form below is used instead).
        let mark = |parts: &[Part], verb_optional: bool| {
            let object_fallback = !parts.iter().any(|p| matches!(p, Part::Slot(_)));
            mark_optional(
                parts,
                optional_words,
                reversible,
                verb_optional,
                object_fallback,
                frames,
                &names,
            )
        };
        self.relaxed = self
            .triggers
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let optional = mark(&t.parts, true);
                if has_required(&t.parts, &optional) {
                    return (
                        i,
                        Template {
                            text: t.text.clone(),
                            parts: t.parts.clone(),
                            optional,
                        },
                    );
                }
                // Only a verb and a slot would be left (`go to {date} in
                // calendar`): loosely, the slot must be named before its
                // value (`go to date 12/25`), and the verb stays.
                let slot = t.parts.iter().find_map(|p| match p {
                    Part::Slot(s) => Some(s.clone()),
                    Part::Lit(_) => None,
                });
                if let (true, Some(slot)) = (reversible, slot) {
                    let mut parts = Vec::new();
                    for p in &t.parts {
                        if *p == Part::Slot(slot.clone()) {
                            parts.extend(fold_numbers(raw_words(&slot)).into_iter().map(Part::Lit));
                        }
                        parts.push(p.clone());
                    }
                    let optional = mark(&parts, false);
                    if has_required(&parts, &optional) {
                        return (
                            i,
                            Template {
                                text: t.text.clone(),
                                parts,
                                optional,
                            },
                        );
                    }
                }
                // A word of the trigger's own must be said: a trigger left
                // with no required literal (`go to {channel} on slack` is
                // only `{channel}`) is not relaxed.
                (
                    i,
                    Template {
                        text: t.text.clone(),
                        parts: t.parts.clone(),
                        optional: vec![false; t.parts.len()],
                    },
                )
            })
            .collect();
        self.sound_forms = self.sound_forms();
    }

    /// The forms [`Tier1::sound_alike_trigger`] compares with: each trigger
    /// without a slot as written, and its words a loose request must keep
    /// (`day view` of `show the day view in calendar`), of two words or
    /// more, with their sound keys.
    fn sound_forms(&self) -> Vec<(usize, Vec<String>, String)> {
        let lit = |p: &Part| match p {
            Part::Lit(w) => Some(w.clone()),
            Part::Slot(_) => None,
        };
        let no_slot = |t: &Template| !t.parts.iter().any(|p| matches!(p, Part::Slot(_)));
        let mut forms: Vec<(usize, Vec<String>)> = Vec::new();
        for (ti, t) in self.triggers.iter().enumerate().filter(|(_, t)| no_slot(t)) {
            forms.push((ti, t.parts.iter().filter_map(lit).collect()));
        }
        for (ti, t) in self.relaxed.iter().filter(|(_, t)| no_slot(t)) {
            let core: Vec<String> = t
                .parts
                .iter()
                .zip(&t.optional)
                .filter(|(_, o)| !**o)
                .filter_map(|(p, _)| lit(p))
                .collect();
            if !forms.iter().any(|(_, f)| *f == core) {
                forms.push((*ti, core));
            }
        }
        forms
            .into_iter()
            .filter(|(_, f)| f.len() >= 2)
            .map(|(ti, f)| {
                let key = sound_key(&f);
                (ti, f, key)
            })
            .collect()
    }

    fn active(&self) -> bool {
        self.routine.status == Status::Active
    }
}

/// The object type of a cached entity, for the vocabulary.
fn object_of(kind: SlotType) -> ObjectType {
    match kind {
        SlotType::Contact | SlotType::Channel => ObjectType::Conversation,
        SlotType::App => ObjectType::App,
        SlotType::File => ObjectType::File,
        SlotType::Folder => ObjectType::Folder,
        SlotType::Url => ObjectType::Url,
        SlotType::Setting => ObjectType::SettingsPane,
        SlotType::String | SlotType::Number => ObjectType::Text,
    }
}

/// The tier 1 matcher over a fixed set of routines.
#[derive(Debug, Clone)]
pub struct Tier1 {
    routines: Vec<Compiled>,
    vocab: Vocabulary,
    /// `vocab` with app names heard only in full, for partials.
    exact_vocab: Vocabulary,
    resolver: EntityResolver,
    frames: Frames,
    margin: f32,
    /// Display names of apps, for the app qualifier of a loose request.
    apps: AppNames,
    /// The frontmost app, which breaks a tie between loose matches.
    frontmost: Option<AppId>,
    /// Display names (lower case) of the apps with a hand-written app map.
    mapped: HashSet<String>,
}

/// How a request was heard, which decides how leniently app names match.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hearing {
    /// A partial transcript, or the end of the utterance (which acts on
    /// the last partial): the triggers as written only (no loose pass),
    /// app names only in full (no prefix, typo or sound-alike), and a bare
    /// app name (a request of an app's name and no verb) matches nothing.
    Partial,
    /// One clause of a final transcript or typed request: every pass, app
    /// names also by prefix or typo; a bare app name matches nothing.
    Clause,
    /// A whole final transcript or typed request: as [`Hearing::Clause`],
    /// and a bare app name matches when said exactly (a full name or a
    /// full name variant of the store).
    Whole,
}

/// True for the store's generated `open.<bundle>` and `quit.<bundle>`
/// routines: source app map, no slot, verb `open` or `quit`, valid for an
/// app.
pub(crate) fn is_generated_app_routine(r: &Routine) -> bool {
    let id = r.id.as_str();
    r.source == reflex_types::Source::AppMap
        && (id.starts_with("open.") || id.starts_with("quit."))
        && r.slots.is_empty()
        && matches!(r.verb.as_deref(), Some("open" | "quit"))
        && r.valid_for.is_some()
}

/// True for a routine the store generated from an app's menu bar
/// (`reflex_store::menu_routines`, and the standard window commands of
/// `reflex_store::standard_window_routines`): id `menu.<bundle>.<path>`,
/// source app map, valid for an app. Keyed on what the routine is, not on
/// its declared risk: a standard close command carries the risk `close`,
/// not [`reflex_store::MENU_RISK`], and is a menu routine all the same.
pub(crate) fn is_menu_routine(r: &Routine) -> bool {
    r.id.as_str().starts_with("menu.")
        && r.source == reflex_types::Source::AppMap
        && r.valid_for.is_some()
}

/// True for an app-level routine: one of the store's generated open and
/// quit routines, or a routine without slots whose every route only
/// launches (brings forward) or quits an app (`open calendar`, `quit
/// slack`). Not one that does anything after the launch (`show the month
/// view`, whose route launches Calendar and then presses a key).
///
/// Also app-level navigation (plan v2, section 9.4: "open a System Settings
/// pane"): no slots, and every route one link with no further step (`open
/// sound settings`). Its request names what it opens. A link with a slot
/// (a direct message) is not.
pub(crate) fn app_level(r: &Routine) -> bool {
    use reflex_types::StepAction;
    let launch_or_quit =
        |s: &reflex_types::Step| matches!(s.action, StepAction::Launch(_) | StepAction::Quit(_));
    let only_link = |route: &Route| match route {
        Route::Link { then, .. } => then.is_empty(),
        Route::Ui { steps } => {
            matches!(steps.as_slice(), [s] if matches!(s.action, StepAction::Open(_)))
        }
        Route::Api { .. } => false,
    };
    is_generated_app_routine(r)
        || (r.slots.is_empty()
            && !r.routes.is_empty()
            && (r.routes.iter().all(|route| {
                let steps = route.steps();
                matches!(route, Route::Ui { .. })
                    && !steps.is_empty()
                    && steps.iter().all(launch_or_quit)
            }) || r.routes.iter().all(only_link)))
}

enum Candidate {
    Ok(Box<Tier1Match>),
    Vetoed(String),
}

/// Whether the matching scope of plan v2, section 7.4 applies
/// ([`Tier1::in_scope`]). Only the search for an undo leaves it off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scope<'a> {
    /// Applies. The words are the whole request a clause belongs to: an
    /// app named anywhere in it is named for each of its clauses (`open
    /// slack and dm jack`).
    Scoped(&'a [String]),
    /// The routines of one app only, which the request names by a
    /// qualifier taken off its words ([`Tier1::app_qualified`]): `app` is
    /// its display name in lower case. Its menu routines count as named.
    App(&'a str),
    Unscoped,
}

impl Scope<'_> {
    /// The one app whose routines are candidates, if the scope says so.
    fn only_app(&self) -> Option<&str> {
        match self {
            Scope::App(app) => Some(app),
            _ => None,
        }
    }
}

impl Tier1 {
    /// Compiles the routines. `names` are candidates whose names may be
    /// matched fuzzily (installed apps, open tabs, recent files, app map
    /// display names). Each routine's `valid_for.app`, each slot's app and
    /// each cached entity name are added to them.
    pub fn new(
        routines: Vec<Routine>,
        names: &[CandidateItem],
        resolver: EntityResolver,
        frames: Frames,
        margin: f32,
    ) -> Self {
        let mut vocab = Vocabulary::default();
        for n in names {
            vocab.add(&n.name, n.object);
        }
        for r in &routines {
            if let Some(v) = &r.valid_for {
                vocab.add(v.app.as_str(), ObjectType::App);
            }
            for spec in r.slots.values() {
                if let Some(app) = &spec.app {
                    vocab.add(app.as_str(), ObjectType::App);
                }
            }
        }
        for (name, kind) in resolver.names() {
            vocab.add(name, object_of(kind));
        }
        let apps = AppNames::new();
        let mut routines: Vec<Compiled> = routines
            .into_iter()
            .map(|r| Compiled::new(r, &frames))
            .collect();
        for c in &mut routines {
            c.relax(&frames, &apps);
        }
        let mut spoken: HashMap<String, Vec<Vec<String>>> = HashMap::new();
        for c in &routines {
            for t in &c.triggers {
                vocab.add_trigger(t);
            }
            for t in c.negatives.iter().chain(&c.opposites) {
                vocab.add_known(t);
            }
            // The app names of the generated open and quit routines (the
            // store's name variants, such as `iterm` for iTerm2) are app
            // names too: a typo of them is matched like one of the display
            // name.
            if c.generated_app {
                for t in &c.triggers {
                    let lead: Vec<String> = t.literals().map(str::to_owned).collect();
                    let skip = frames.leading(&lead).map_or(0, |h| h.words);
                    if skip < lead.len() {
                        vocab.add(&lead[skip..].join(" "), ObjectType::App);
                        if let Some(v) = &c.routine.valid_for {
                            let names = spoken.entry(v.app.as_str().to_lowercase()).or_default();
                            let name = lead[skip..].to_vec();
                            if !names.contains(&name) {
                                names.push(name);
                            }
                        }
                    }
                }
            }
        }
        for c in routines.iter_mut() {
            if let Some(v) = &c.routine.valid_for {
                c.own_names = spoken
                    .get(&v.app.as_str().to_lowercase())
                    .cloned()
                    .unwrap_or_default();
            }
        }
        Tier1 {
            routines,
            exact_vocab: vocab.exact_apps(),
            vocab,
            resolver,
            frames,
            margin,
            apps,
            frontmost: None,
            mapped: HashSet::new(),
        }
    }

    /// Sets the apps with a hand-written app map, by any id or name: they
    /// win a tie between apps a request names only approximately.
    pub fn set_mapped_apps(&mut self, apps: &[&str]) {
        self.mapped = apps
            .iter()
            .map(|a| self.apps.display(a).to_lowercase())
            .collect();
    }

    /// Sets the display names of apps: a loose request may name a
    /// routine's app by any of them, or leave it out.
    pub fn set_app_names(&mut self, apps: AppNames) {
        for c in &mut self.routines {
            c.relax(&self.frames, &apps);
        }
        self.apps = apps;
    }

    /// Sets the frontmost app: among loose matches that tie, the one for
    /// the frontmost app wins.
    pub fn set_frontmost(&mut self, app: Option<AppId>) {
        self.frontmost = app;
    }

    /// Number of routines loaded, of any status.
    pub fn len(&self) -> usize {
        self.routines.len()
    }

    /// True when no routine is loaded.
    pub fn is_empty(&self) -> bool {
        self.routines.is_empty()
    }

    fn compiled(&self, id: &RoutineId) -> Option<&Compiled> {
        self.routines.iter().find(|c| &c.routine.id == id)
    }

    /// The routine with this id.
    pub fn routine(&self, id: &RoutineId) -> Option<&Routine> {
        self.compiled(id).map(|c| &c.routine)
    }

    /// True when the routine must be treated as irreversible.
    pub fn irreversible(&self, id: &RoutineId) -> bool {
        self.compiled(id).is_none_or(|c| c.irreversible)
    }

    /// True when a request phrased differently from every trigger must fill
    /// the slot: a trigger or a route uses it.
    pub fn needs(&self, routine: &RoutineId, slot: &str) -> bool {
        self.compiled(routine)
            .is_some_and(|c| c.needed.contains(slot))
    }

    /// Every routine, of any status.
    pub fn routines(&self) -> impl Iterator<Item = &Routine> {
        self.routines.iter().map(|c| &c.routine)
    }

    /// The entity resolver.
    pub fn resolver(&self) -> &EntityResolver {
        &self.resolver
    }

    /// The verb frames.
    pub fn frames(&self) -> &Frames {
        &self.frames
    }

    /// The ambiguity margin.
    pub fn margin(&self) -> f32 {
        self.margin
    }

    /// Matches a text.
    pub fn match_text(&self, text: &str) -> Result<Tier1Result, StoreError> {
        self.match_words(normalize(text))
    }

    /// Matches normalized words.
    ///
    /// When nothing matches and the words start with an alias of a
    /// reversible verb frame (`create a`), they are tried once more with the
    /// frame's own verb in its place (`new`): `create a note in obsidian
    /// saying hello` matches `new note in obsidian saying {text}`. Only
    /// within one frame, so a verb never stands for another frame's verb
    /// (`close` is never `open`), and never for an irreversible frame.
    pub fn match_words(&self, words: Vec<String>) -> Result<Tier1Result, StoreError> {
        self.match_words_as(words, Hearing::Whole)
    }

    /// [`Tier1::match_words`] for a request heard as `hearing`. On a
    /// partial only the strict passes run.
    pub fn match_words_as(
        &self,
        words: Vec<String>,
        hearing: Hearing,
    ) -> Result<Tier1Result, StoreError> {
        self.match_as(words, hearing, Scope::Scoped(&[]))
    }

    /// [`Tier1::match_words_as`] for one clause of `request`, the whole
    /// request's words: an app `request` names counts as named by the
    /// clause for the matching scope ([`Tier1::in_scope`]).
    pub fn match_clause_as(
        &self,
        words: Vec<String>,
        hearing: Hearing,
        request: &[String],
    ) -> Result<Tier1Result, StoreError> {
        self.match_as(words, hearing, Scope::Scoped(request))
    }

    /// [`Tier1::match_words_as`], with or without the matching scope.
    fn match_as(
        &self,
        words: Vec<String>,
        hearing: Hearing,
        scope: Scope<'_>,
    ) -> Result<Tier1Result, StoreError> {
        let plain = self.match_plain(words, hearing, scope)?;
        if hearing == Hearing::Whole
            && matches!(
                plain.outcome,
                Tier1Outcome::NoMatch | Tier1Outcome::MissingObject { .. }
            )
        {
            if let Some(m) = self.bare_front_verb(&plain.words)? {
                return Ok(Tier1Result {
                    outcome: Tier1Outcome::Match(m),
                    ..plain
                });
            }
        }
        // An app named by a qualifier (`calendar week view`, `dm jack on
        // slack`): only when the words alone gave no complete match.
        let settled = match &plain.outcome {
            Tier1Outcome::Match(m) => m.complete(),
            Tier1Outcome::Vetoed { .. } | Tier1Outcome::MissingObject { .. } => true,
            Tier1Outcome::Weak(_) | Tier1Outcome::Ambiguous(_) | Tier1Outcome::NoMatch => false,
        };
        if settled || hearing == Hearing::Partial || !matches!(scope, Scope::Scoped(_)) {
            return Ok(plain);
        }
        let plain_matched = matches!(plain.outcome, Tier1Outcome::Match(_));
        if let Some(m) = self.app_qualified(&plain.words, hearing, plain_matched)? {
            return Ok(Tier1Result {
                outcome: Tier1Outcome::Match(m),
                ..plain
            });
        }
        Ok(plain)
    }

    /// [`Tier1::match_as`] without the app qualifier pass.
    fn match_plain(
        &self,
        words: Vec<String>,
        hearing: Hearing,
        scope: Scope<'_>,
    ) -> Result<Tier1Result, StoreError> {
        let strict = self.strict_as(words, hearing, scope)?;
        if hearing == Hearing::Partial {
            return Ok(strict);
        }
        if strict.confident().is_some_and(|m| m.free_text) {
            // A free-text slot took words: a loose match without one wins.
            let loose = self.relaxed(&strict.words, hearing, scope)?;
            if loose.confident().is_some_and(|l| !l.free_text) {
                return Ok(loose);
            }
            return Ok(strict);
        }
        if !matches!(strict.outcome, Tier1Outcome::NoMatch) {
            return Ok(strict);
        }
        let loose = self.relaxed(&strict.words, hearing, scope)?;
        Ok(match loose.outcome {
            Tier1Outcome::NoMatch => Tier1Result {
                shadow: if strict.shadow.is_empty() {
                    loose.shadow
                } else {
                    strict.shadow
                },
                ..strict
            },
            _ => loose,
        })
    }

    /// Loose matching, when the triggers as written match nothing:
    ///
    /// - articles (`the`, `a`, `an`, `my`) may be present or missing on
    ///   either side, for every routine;
    /// - for a reversible routine only: politeness and `to` likewise; the
    ///   leading verb may be missing, or be any verb of a frame that shares
    ///   candidates with the routine's ([`Frames::shares`]: `switch to`
    ///   or `open` for a `show` routine, never `close`); and a qualifier
    ///   naming the routine's own app may be present or missing. A request
    ///   that names another app does not match;
    /// - negatives and opposites still veto, on the words as said;
    /// - matches that tie are ambiguous, unless exactly one is for the
    ///   frontmost app.
    fn relaxed(
        &self,
        words: &[String],
        hearing: Hearing,
        scope: Scope<'_>,
    ) -> Result<Tier1Result, StoreError> {
        let hit = self.frames.leading(words);
        let verb = hit.as_ref().map(|h| &h.frame);
        let mut active = Vec::new();
        let mut inactive = Vec::new();
        let mut vetoes: Vec<(RoutineId, String)> = Vec::new();
        for c in &self.routines {
            if c.relaxed.is_empty() {
                continue;
            }
            // A bare app name is matched by the strict pass only, exactly.
            if c.generated_app && hit.is_none() {
                continue;
            }
            // A menu routine: its app named, or its app in front.
            if c.menu && !self.menu_ok(c, words, None, hearing, scope) {
                continue;
            }
            if !self.app_ok(c, scope) {
                continue;
            }
            let in_scope = self.scope_ok(c, words, None, &[], scope);
            let mut tries: Vec<&[String]> = vec![words];
            if !c.irreversible {
                // Another app named: not this routine's request.
                let own = |w: &String| c.relax.app_names.iter().any(|n| n.contains(w));
                // Function words never count (`the` of `the fixture`).
                let other = |w: &String| {
                    self.vocab.is_app(w)
                        && !own(w)
                        && !is_function_word(w)
                        && !c.relax.words.contains(w)
                };
                if words.iter().any(other) {
                    continue;
                }
                if let Some(h) = hit.as_ref() {
                    let shares = c
                        .frame_verb
                        .as_deref()
                        .is_some_and(|v| self.frames.shares(&h.frame.verb, v));
                    // A verb of another frame is never left to a slot or
                    // dropped: `close slack forever` is not `go to {channel}`.
                    if !shares {
                        continue;
                    }
                    if h.words < words.len() {
                        tries.push(&words[h.words..]);
                    }
                }
            }
            let allowed = verb.map(|f| f.objects.as_slice());
            let typos = if c.irreversible {
                Typos::Off
            } else {
                Typos::Trigger
            };
            let mut best: Option<(usize, Alignment, &[String])> = None;
            for t_words in tries {
                for (i, t) in &c.relaxed {
                    let i = *i;
                    let Some(a) = align_relaxed(
                        t,
                        t_words,
                        self.vocab_for(hearing),
                        allowed,
                        typos,
                        &c.relax,
                    ) else {
                        continue;
                    };
                    let better = best.as_ref().is_none_or(|(_, b, _)| {
                        a.conf > b.conf || (a.conf == b.conf && a.literals > b.literals)
                    });
                    if better {
                        best = Some((i, a, t_words));
                    }
                }
            }
            let Some((ti, a, t_words)) = best else {
                continue;
            };
            // Out of scope: only a veto counts. A typo of the app's name
            // that the alignment took for it names the app.
            let in_scope = in_scope || self.scope_ok(c, words, None, &a.fuzzy, scope);
            match self.finish(c, ti, a, t_words, words, verb)? {
                Some(Candidate::Ok(_)) if !in_scope => {}
                Some(Candidate::Ok(m)) if c.active() => active.push(*m),
                Some(Candidate::Ok(m)) => inactive.push(*m),
                Some(Candidate::Vetoed(rule)) if c.active() => {
                    vetoes.push((c.routine.id.clone(), rule))
                }
                _ => {}
            }
        }
        let shadow = inactive
            .into_iter()
            .filter(|m| m.confidence >= m.accept)
            .collect();
        self.yield_to_front(&mut active, words, None);
        let outcome = if !active.is_empty() {
            self.prefer_frontmost(self.break_app_tie(self.rank(active)))
        } else if let Some((routine, rule)) = vetoes.into_iter().next() {
            Tier1Outcome::Vetoed { routine, rule }
        } else {
            Tier1Outcome::NoMatch
        };
        Ok(Tier1Result {
            words: words.to_vec(),
            frame: hit.map(|h| h.frame),
            outcome,
            shadow,
        })
    }

    /// An app-level verb said with no object, on a whole final transcript
    /// or typed request only, applies to the frontmost app: `quit`, `quit
    /// this`, `quit it`, `quit the app`, `close this app` run its quit
    /// routine (the store's generated `quit.<bundle>`, which confirms as
    /// `quit <app>` does); `hide`, `hide it`, `hide this app` its hide
    /// routine (a routine of the app with the trigger `hide this app`).
    /// A bare `close` is a window or an app: nothing. With no app in
    /// front, nothing.
    fn bare_front_verb(&self, words: &[String]) -> Result<Option<Tier1Match>, StoreError> {
        const QUIT: &[&str] = &[
            "quit",
            "quit this",
            "quit it",
            "quit the app",
            "quit this app",
            "close this app",
            "close the app",
        ];
        const HIDE: &[&str] = &["hide", "hide it", "hide this app", "hide the app"];
        if self.frontmost.is_none() {
            return Ok(None);
        }
        let said = words.join(" ");
        let quit = QUIT.contains(&said.as_str());
        if !quit && !HIDE.contains(&said.as_str()) {
            return Ok(None);
        }
        let Some(c) = self.routines.iter().find(|c| {
            c.active()
                && self.app_in_front(c)
                && if quit {
                    c.generated_app && c.routine.id.as_str().starts_with("quit.")
                } else {
                    c.routine.triggers.iter().any(|t| t == "hide this app")
                }
        }) else {
            return Ok(None);
        };
        let Some(key) = self.app_key(c) else {
            return Ok(None);
        };
        // The routine's own first trigger without a slot, matched among
        // the front app's routines: the same match `quit slack` gives.
        let Some(trigger) = c
            .triggers
            .iter()
            .find(|t| !t.parts.iter().any(|p| matches!(p, Part::Slot(_))))
        else {
            return Ok(None);
        };
        let as_said: Vec<String> = trigger.literals().map(str::to_owned).collect();
        let r = self.match_plain(as_said, Hearing::Whole, Scope::App(&key))?;
        Ok(match r.outcome {
            Tier1Outcome::Match(m) if m.routine == c.routine.id && m.complete() => Some(m),
            _ => None,
        })
    }

    /// An app named by a qualifier at either end of a final transcript or
    /// typed request, and the rest of the words matched among that app's
    /// routines only ([`Scope::App`]), whatever app is in front:
    ///
    /// - `<app> <command>` (`calendar week view`), `<command> <app>`, and
    ///   `<command> in <app>` with any of [`APP_PREPOSITIONS`] (`dm jack
    ///   on slack`, where the slot then stops before the qualifier);
    /// - the app by any name the matcher knows for it (its display names
    ///   and the store's name variants), exactly, or as a typo or the start
    ///   of a name as app names are matched elsewhere; on a whole request
    ///   ([`Hearing::Whole`]) also by sound ([`sound_distance`] within
    ///   [`sound_tolerance`], never a known or trigger word, one app
    ///   closest by [`SOUND_MARGIN`]), carried as `sound_alike` so the app
    ///   shows the correction;
    /// - never on a partial, never with a negation or correction word,
    ///   never when two apps fit equally well, never when the rest is only
    ///   a verb and function words (`close slack` stays a quit of Slack);
    /// - only for a reversible routine: an irreversible one loses only
    ///   its articles, never an app qualifier (as in [`Tier1::relaxed`]).
    ///
    /// The match must be complete, unless `plain_matched` is false (the
    /// words alone matched nothing confidently).
    fn app_qualified(
        &self,
        words: &[String],
        hearing: Hearing,
        plain_matched: bool,
    ) -> Result<Option<Tier1Match>, StoreError> {
        if hearing == Hearing::Partial
            || words.len() < 2
            || words.iter().any(|w| is_negation(w) || is_correction(w))
        {
            return Ok(None);
        }
        // Every name of every app with routines, by app.
        let mut apps: Vec<(String, Vec<Vec<String>>)> = Vec::new();
        for c in &self.routines {
            let Some(key) = self.app_key(c) else { continue };
            let i = match apps.iter().position(|(k, _)| *k == key) {
                Some(i) => i,
                None => {
                    apps.push((key, Vec::new()));
                    apps.len() - 1
                }
            };
            for n in c.own_names.iter().chain(&c.scope_names) {
                if !n.is_empty() && !apps[i].1.contains(n) {
                    apps[i].1.push(n.clone());
                }
            }
        }
        // (score, sound distance, app, rest, heard)
        let mut found: Vec<Qualifier> = Vec::new();
        let app_only = [ObjectType::App];
        let sound_ok = |heard: &[String]| {
            heard.iter().all(|w| {
                !self.vocab.contains(w)
                    && !self.vocab.is_trigger_word(w)
                    && !is_function_word(w)
                    && !is_protected(w)
            })
        };
        let n = words.len();
        // The heard span at either end (1 to 3 words) and the rest, with a
        // preposition before a trailing name taken off.
        let mut spans: Vec<(&[String], Vec<String>)> = Vec::new();
        for j in 1..n.min(4) {
            spans.push((&words[..j], words[j..].to_vec()));
            let mut rest = words[..n - j].to_vec();
            if rest.len() > 1
                && rest
                    .last()
                    .is_some_and(|w| APP_PREPOSITIONS.contains(&w.as_str()))
            {
                rest.pop();
            }
            spans.push((&words[n - j..], rest));
        }
        for (key, names) in &apps {
            for name in names {
                for (heard, rest) in &spans {
                    // As written, or a typo or the start of the name, word
                    // for word.
                    if heard.len() == name.len() {
                        let score = heard
                            .iter()
                            .zip(name)
                            .map(|(h, l)| self.vocab.word_score(h, l, Some(&app_only)))
                            .try_fold(1.0f32, |acc, s| s.map(|s| acc * s));
                        if let Some(score) = score {
                            found.push((score, None, key.clone(), rest.clone(), heard.to_vec()));
                            continue;
                        }
                    }
                    if hearing != Hearing::Whole || !sound_ok(heard) {
                        continue;
                    }
                    let h = sound_key(heard);
                    let hl = h.chars().count();
                    if hl < 3 {
                        continue;
                    }
                    let d = sound_distance(&h, &sound_key(name));
                    if d <= sound_tolerance(hl) {
                        found.push((
                            SOUND_SCORE,
                            Some(d),
                            key.clone(),
                            rest.clone(),
                            heard.to_vec(),
                        ));
                    }
                }
            }
        }
        // A rest of only a verb and function words names no command.
        found.retain(|(_, _, _, rest, _)| {
            let skip = self.frames.leading(rest).map_or(0, |h| h.words);
            rest[skip..]
                .iter()
                .any(|w| !is_function_word(w) && !LEAD_INS.contains(&w.as_str()))
        });
        // Exact or typed names first; by sound only when nothing else.
        let typed: Vec<_> = found.iter().filter(|f| f.1.is_none()).cloned().collect();
        let pool = if typed.is_empty() { found } else { typed };
        let Some(top) = pool.iter().map(|f| f.0).max_by(f32::total_cmp) else {
            return Ok(None);
        };
        let low = pool
            .iter()
            .filter_map(|f| f.1)
            .min_by(f32::total_cmp)
            .unwrap_or(0.0);
        let best: Vec<_> = pool
            .iter()
            .filter(|f| match f.1 {
                None => f.0 == top,
                Some(d) => d < low + SOUND_MARGIN,
            })
            .collect();
        let first = &best[0];
        if best.iter().any(|f| f.2 != first.2) {
            return Ok(None);
        }
        let (score, distance, app, rest, heard) = (*first).clone();
        let r = self.match_plain(rest, hearing, Scope::App(&app))?;
        let Tier1Outcome::Match(mut m) = r.outcome else {
            return Ok(None);
        };
        if (!m.complete() && plain_matched) || m.irreversible {
            return Ok(None);
        }
        let shown = self
            .routine(&m.routine)
            .and_then(|r| r.valid_for.as_ref())
            .map(|v| self.apps.display(v.app.as_str()))
            .unwrap_or_else(|| app.clone());
        if score < 1.0 {
            let hit = FuzzyHit {
                heard: heard.join(" "),
                name: shown,
                score,
            };
            m.confidence = (m.confidence * score).min(score);
            m.fuzzy.push(hit.clone());
            if distance.is_some() {
                m.sound_alike = Some(hit);
            }
        }
        if m.confidence < m.accept {
            return Ok(None);
        }
        Ok(Some(m))
    }

    /// Another routine of `c`'s app, without slots, that `value` asks for
    /// by one of its triggers, as written or loosely.
    fn literal_routine_of_app(&self, c: &Compiled, value: &[String]) -> Option<&RoutineId> {
        let app = |c: &Compiled| {
            c.routine
                .valid_for
                .as_ref()
                .map(|v| self.apps.display(v.app.as_str()).to_lowercase())
        };
        let mine = app(c)?;
        let mut tries: Vec<&[String]> = vec![value];
        if let Some(h) = self.frames.leading(value).filter(|h| h.words < value.len()) {
            tries.push(&value[h.words..]);
        }
        self.routines
            .iter()
            .filter(|d| d.routine.id != c.routine.id && d.routine.slots.is_empty())
            .filter(|d| app(d).as_deref() == Some(mine.as_str()))
            .find(|d| {
                tries.iter().any(|w| {
                    d.triggers
                        .iter()
                        .any(|t| align(t, w, &self.vocab, false, None).is_some())
                        || d.relaxed.iter().any(|(_, t)| {
                            align_relaxed(t, w, &self.vocab, None, Typos::Off, &d.relax).is_some()
                        })
                })
            })
            .map(|d| &d.routine.id)
    }

    /// A tie between apps that the request names only approximately (the
    /// start of a name, `cal` for Calendar and Calculator, or a typo):
    /// the app with a hand-written map wins, then the frontmost app, then
    /// the app Reflex has opened most often (its routines' run counts).
    /// Still tied, the tie stands: no guess.
    fn break_app_tie(&self, outcome: Tier1Outcome) -> Tier1Outcome {
        let Tier1Outcome::Ambiguous(all) = &outcome else {
            return outcome;
        };
        let approximate = all
            .iter()
            .all(|m| !m.fuzzy.is_empty() && m.fuzzy.iter().all(|f| self.vocab.is_app(&f.name)));
        if !approximate {
            return outcome;
        }
        let app_of = |m: &Tier1Match| {
            m.app
                .as_ref()
                .map(|a| self.apps.display(a.as_str()).to_lowercase())
                .unwrap_or_default()
        };
        let mut apps: Vec<String> = Vec::new();
        for m in all {
            let a = app_of(m);
            if !apps.contains(&a) {
                apps.push(a);
            }
        }
        let keep = |apps: &mut Vec<String>, f: &dyn Fn(&String) -> bool| {
            if apps.iter().any(f) {
                apps.retain(|a| f(a));
            }
        };
        keep(&mut apps, &|a| self.mapped.contains(a));
        if let Some(front) = &self.frontmost {
            let front = self.apps.display(front.as_str()).to_lowercase();
            keep(&mut apps, &|a| *a == front);
        }
        if apps.len() > 1 {
            let runs = |a: &String| -> u64 {
                all.iter()
                    .filter(|m| app_of(m) == *a)
                    .filter_map(|m| self.routine(&m.routine))
                    .map(|r| r.stats.runs)
                    .sum()
            };
            let most = apps.iter().map(runs).max().unwrap_or(0);
            if most > 0 {
                apps.retain(|a| runs(a) == most);
            }
        }
        let [app] = apps.as_slice() else {
            return outcome;
        };
        // The app's best match; a hand-written routine before a generated
        // one (`open.<bundle id>`).
        let mut mine: Vec<&Tier1Match> = all.iter().filter(|m| app_of(m) == *app).collect();
        mine.sort_by_key(|m| m.routine.as_str().starts_with("open."));
        match mine.first() {
            Some(m) if m.confidence >= m.accept => Tier1Outcome::Match((*m).clone()),
            _ => outcome,
        }
    }

    /// The last resort for an app command whose app name the speech model
    /// wrote wrong, for a final transcript or a typed request that matched
    /// nothing ([`Tier1::match_words`] never applies it: partials and the
    /// end of the utterance do not act on a sound-alike, and vocabulary
    /// correction of the final goes first) (`open itim` for iTerm, `go back to t tree` for T3 Code,
    /// `close lark` for Slack): when nothing else matched, the words after
    /// an open, switch-to, show, close or quit verb are compared by sound
    /// ([`sound_key`]) with the app names of the routines that only open or
    /// quit their app, under a verb of the same frame group (never across
    /// verbs). A name may also be heard with its first consonant clipped
    /// (`lag`), or as the start of its words (`t3` of `t3 code`). Keys may
    /// differ within [`sound_tolerance`] by [`sound_distance`] (a vowel,
    /// `slog`; a voiced for a voiceless consonant, `d3`) for the store's
    /// generated open and quit routines, whose triggers are only a verb and
    /// a name; other triggers need an equal key.
    ///
    /// Never when a heard word is itself a known name or a trigger word, or
    /// a function word; never for an irreversible routine other than a
    /// quit; only when one app is closest and every other app is at least
    /// [`SOUND_MARGIN`] further; the routine's negatives and opposites
    /// still veto.
    pub fn sound_alike(&self, words: &[String]) -> Option<Tier1Match> {
        let hit = self.frames.leading(words)?;
        let said = hit.frame.verb.as_str();
        if !matches!(said, "open" | "switch to" | "show" | "close" | "quit") {
            return None;
        }
        let mut heard: &[String] = &words[hit.words..];
        while heard
            .first()
            .is_some_and(|w| OPTIONAL_ARTICLES.contains(&w.as_str()))
        {
            heard = &heard[1..];
        }
        if heard.is_empty()
            || heard.len() > 3
            || heard.iter().any(|w| {
                self.vocab.contains(w)
                    || self.vocab.is_trigger_word(w)
                    || is_function_word(w)
                    || is_negation(w)
            })
        {
            return None;
        }
        let h = sound_key(heard);
        let hl = h.chars().count();
        if hl < 2 {
            return None;
        }
        // How far the heard key is from a name's key, the name's first
        // consonant clipped or not; `None` past the tolerance.
        // The frontmost app's name may be FRONT_SOUND_SLACK further: the
        // user most often names the app in front.
        let cost = |n: &str, front: bool| {
            let mut d = sound_distance(&h, n);
            let mut rest = n.chars();
            if hl >= 3 && rest.next().is_some_and(|c| !"aeiou".contains(c)) {
                d = d.min(sound_distance(&h, rest.as_str()));
            }
            let slack = if front { FRONT_SOUND_SLACK } else { 0.0 };
            (d <= sound_tolerance(hl) + slack).then_some(d)
        };
        let quits = |r: &Routine| {
            r.routes
                .iter()
                .flat_map(Route::steps)
                .any(|s| matches!(s.action, reflex_types::StepAction::Quit(_)))
        };
        let mut hits: Vec<(String, usize, usize, f32)> = Vec::new();
        for (ci, c) in self.routines.iter().enumerate() {
            let Some(v) = c.routine.valid_for.as_ref() else {
                continue;
            };
            let Some(verb) = c.frame_verb.as_deref() else {
                continue;
            };
            let closing = matches!(verb, "close" | "quit");
            let kind_ok = if closing {
                quits(&c.routine)
            } else {
                crate::plan::route_opens_app(&c.routine)
            };
            if !c.active()
                || c.menu
                || !self.scope_allows(c, words, None, &[])
                || !c.routine.slots.is_empty()
                || v.app.as_str() == "system"
                || !self.frames.shares(said, verb)
                || (c.irreversible && !closing)
                || !kind_ok
            {
                continue;
            }
            for (ti, t) in c.triggers.iter().enumerate() {
                if t.parts.iter().any(|p| matches!(p, Part::Slot(_))) {
                    continue;
                }
                let lead: Vec<String> = t.literals().map(str::to_owned).collect();
                let skip = self.frames.leading(&lead).map_or(0, |x| x.words);
                let name = &lead[skip..];
                // Only a generated routine's trigger is surely verb and app
                // name (`show or hide the obsidian file list` is not); the
                // others are matched by an equal key only.
                let front = self.app_in_front(c);
                let best = (1..=name.len())
                    .filter_map(|k| cost(&sound_key(&name[..k]), front))
                    .filter(|&d| d == 0.0 || c.generated_app)
                    .min_by(f32::total_cmp);
                if let Some(d) = best {
                    hits.push((self.apps.display(v.app.as_str()), ci, ti, d));
                }
            }
        }
        // One app only: the closest, and every other app at least
        // `SOUND_MARGIN` further.
        let low = hits.iter().map(|x| x.3).min_by(f32::total_cmp)?;
        let mut first = hits.iter().find(|x| x.3 == low)?.0.clone();
        // A tie (within the margin) that the frontmost app is closest in
        // goes to it.
        let front = self
            .frontmost
            .as_ref()
            .map(|f| self.apps.display(f.as_str()));
        if let Some(f) = front.filter(|f| {
            hits.iter()
                .any(|x| x.0.eq_ignore_ascii_case(f) && x.3 == low)
        }) {
            first = f;
        } else if hits
            .iter()
            .any(|x| !x.0.eq_ignore_ascii_case(&first) && x.3 < low + SOUND_MARGIN)
        {
            return None;
        }
        hits.retain(|x| x.0.eq_ignore_ascii_case(&first));
        // The routine of the very frame said, a hand-written one first.
        hits.sort_by_key(|(_, ci, _, _)| {
            let c = &self.routines[*ci];
            let id = c.routine.id.as_str();
            (
                c.frame_verb.as_deref() != Some(said),
                id.starts_with("open.") || id.starts_with("quit."),
            )
        });
        let (app, ci, ti, _) = hits.swap_remove(0);
        let c = &self.routines[ci];
        let vetoed = c
            .negatives
            .iter()
            .any(|t| align(t, words, &self.vocab, true, None).is_some())
            || c.opposites
                .iter()
                .any(|t| align(t, words, &self.vocab, false, None).is_some());
        if vetoed {
            return None;
        }
        let hit_name = FuzzyHit {
            heard: heard.join(" "),
            name: app,
            score: SOUND_SCORE,
        };
        Some(Tier1Match {
            routine: c.routine.id.clone(),
            status: c.routine.status,
            irreversible: c.irreversible,
            app: c.routine.valid_for.as_ref().map(|v| v.app.clone()),
            frame: Some(hit.frame.verb.clone()),
            trigger: c.triggers[ti].text.clone(),
            trigger_index: ti,
            confidence: SOUND_SCORE,
            accept: c.routine.thresholds.accept,
            literals: hit.words,
            slots: SlotValues::new(),
            pending: Vec::new(),
            fuzzy: vec![hit_name.clone()],
            free_text: false,
            sound_alike: Some(hit_name),
        })
    }

    /// The last resort for a whole final transcript the speech model wrote
    /// wrong, after [`Tier1::sound_alike`] (`thay view` for `day view`):
    /// the whole transcript is compared by sound ([`sound_key`],
    /// [`sound_distance`]: vowels and voiced/voiceless swaps only)
    /// with each whole trigger, without slots, of the
    /// active, reversible, hand-written routines (no generated open, quit or
    /// menu routine). The caller applies it to a whole final transcript
    /// only.
    ///
    /// Only for two words or more, a sound key of four letters or more,
    /// within [`sound_tolerance`]; never when a word is a negation or a
    /// correction, names an app, or is `un`/`dis` plus a word of the
    /// trigger, or is a function word (`yore view` is not `year view`) or a
    /// word without a vowel (`wk`) the trigger does not hold, nor for a
    /// trigger holding an app name not said as written, nor when
    /// every word is a function word; never across verbs:
    /// a trigger that starts with a frame's verb needs that verb said as
    /// written, and a request that starts with one needs a trigger that
    /// starts with it; the first word of a trigger as written (a verb's
    /// place, `pull up my week`) must be said as written; triggers of one
    /// word never. Only when one routine is
    /// closest and every other at least [`SOUND_MARGIN`] further; its
    /// negatives and opposites still veto. Each trigger is compared as
    /// written and as the words a loose request must keep (`day view` of
    /// `show the day view in calendar`). The match carries those words as a
    /// [`FuzzyHit`] in `sound_alike`, which the app shows as a correction.
    pub fn sound_alike_trigger(&self, words: &[String]) -> Option<Tier1Match> {
        if words.len() < 2
            || words.iter().all(|w| is_function_word(w))
            || words.iter().any(|w| {
                is_negation(w) || is_correction(w) || (self.vocab.is_app(w) && !is_function_word(w))
            })
        {
            return None;
        }
        let h = sound_key(words);
        let hl = h.chars().count();
        if hl < 4 {
            return None;
        }
        let said = self.frames.leading(words).map(|x| x.words);
        let mut hits: Vec<(usize, usize, f32, Vec<String>)> = Vec::new();
        for (ci, c) in self.routines.iter().enumerate() {
            if !c.active()
                || c.generated_app
                || c.menu
                || c.irreversible
                || !self.scope_allows(c, words, None, &[])
            {
                continue;
            }
            for (ti, lits, key) in &c.sound_forms {
                let (ti, lits) = (*ti, lits);
                if lits == words {
                    continue;
                }
                let verb = self.frames.leading(lits).map(|x| x.words);
                let same_verb = match (said, verb) {
                    (None, None) => true,
                    (Some(n), Some(m)) => n == m && words[..n] == lits[..n],
                    _ => false,
                };
                let negated = words.iter().any(|w| {
                    w.strip_prefix("un")
                        .or_else(|| w.strip_prefix("dis"))
                        .is_some_and(|rest| lits.iter().any(|l| l == rest))
                });
                // A function word is taken as heard; a word with no vowel
                // (`wk`) is a typing, not a hearing.
                let kept = words.iter().all(|w| {
                    lits.contains(w)
                        || (!is_function_word(w) && w.chars().any(|c| "aeiouy".contains(c)))
                });
                // The first word of a trigger as written is its verb's
                // place (`pull up my week`) and is never heard by sound; a
                // loose form that left the verb or the app out is.
                let first = c.triggers[ti].literals().next();
                let verb_place = first == lits.first().map(String::as_str);
                // An app name is left to `sound_alike`, which has its own
                // rules (`open black` is not `open slack`).
                let names_app = lits
                    .iter()
                    .any(|l| self.vocab.is_app(l) && !is_function_word(l) && !words.contains(l));
                if !same_verb
                    || negated
                    || !kept
                    || names_app
                    || (verb_place && words[0] != lits[0])
                {
                    continue;
                }
                let d = sound_distance(&h, key);
                if d <= sound_tolerance(hl) {
                    hits.push((ci, ti, d, lits.clone()));
                }
            }
        }
        let low = hits.iter().map(|x| x.2).min_by(f32::total_cmp)?;
        let (ci, ti, _, form) = hits.iter().find(|x| x.2 == low)?.clone();
        let id = &self.routines[ci].routine.id;
        if hits
            .iter()
            .any(|x| &self.routines[x.0].routine.id != id && x.2 < low + SOUND_MARGIN)
        {
            return None;
        }
        let c = &self.routines[ci];
        let vetoed = c
            .negatives
            .iter()
            .any(|t| align(t, words, &self.vocab, true, None).is_some())
            || c.opposites
                .iter()
                .any(|t| align(t, words, &self.vocab, false, None).is_some());
        if vetoed {
            return None;
        }
        let hit = FuzzyHit {
            heard: words.join(" "),
            name: form.join(" "),
            score: SOUND_SCORE,
        };
        Some(Tier1Match {
            routine: c.routine.id.clone(),
            status: c.routine.status,
            irreversible: c.irreversible,
            app: c.routine.valid_for.as_ref().map(|v| v.app.clone()),
            frame: None,
            trigger: c.triggers[ti].text.clone(),
            trigger_index: ti,
            confidence: SOUND_SCORE,
            accept: c.routine.thresholds.accept,
            literals: 0,
            slots: SlotValues::new(),
            pending: Vec::new(),
            fuzzy: vec![hit.clone()],
            free_text: false,
            sound_alike: Some(hit),
        })
    }

    /// Among tied matches, the only one for the frontmost app wins; with
    /// none or several for it, the tie stands.
    fn prefer_frontmost(&self, outcome: Tier1Outcome) -> Tier1Outcome {
        let (Tier1Outcome::Ambiguous(all), Some(front)) = (&outcome, &self.frontmost) else {
            return outcome;
        };
        let front = self.apps.display(front.as_str()).to_lowercase();
        let mut mine: Vec<&Tier1Match> = all
            .iter()
            .filter(|m| {
                m.app
                    .as_ref()
                    .is_some_and(|a| self.apps.display(a.as_str()).to_lowercase() == front)
            })
            .collect();
        mine.dedup_by(|a, b| a.routine == b.routine);
        match mine.as_slice() {
            [one] if one.confidence >= one.accept => Tier1Outcome::Match((*one).clone()),
            _ => outcome,
        }
    }

    /// The strict passes only: the triggers as written, then with a frame
    /// alias replaced by its verb ([`Tier1::match_words`] without the loose
    /// pass).
    pub fn match_words_strict(&self, words: Vec<String>) -> Result<Tier1Result, StoreError> {
        self.strict_as(words, Hearing::Whole, Scope::Scoped(&[]))
    }

    /// [`Tier1::match_words_strict`] for a request heard as `hearing`.
    pub fn match_words_strict_as(
        &self,
        words: Vec<String>,
        hearing: Hearing,
    ) -> Result<Tier1Result, StoreError> {
        self.strict_as(words, hearing, Scope::Scoped(&[]))
    }

    /// [`Tier1::match_words_strict_as`], with or without the matching scope.
    fn strict_as(
        &self,
        words: Vec<String>,
        hearing: Hearing,
        scope: Scope<'_>,
    ) -> Result<Tier1Result, StoreError> {
        let first = self.match_words_once(words, hearing, scope)?;
        if !matches!(first.outcome, Tier1Outcome::NoMatch) {
            return Ok(first);
        }
        let Some(hit) = self.frames.leading(&first.words) else {
            return Ok(first);
        };
        let verb = crate::normalize::normalize(&hit.frame.verb);
        if hit.frame.risk != RiskClass::Reversible
            || first.words[..hit.words] == verb[..]
            || hit.words == first.words.len()
        {
            return Ok(first);
        }
        let mut swapped = verb;
        swapped.extend_from_slice(&first.words[hit.words..]);
        let second = self.match_words_once(swapped, hearing, scope)?;
        // A veto found with the frame's verb stands.
        Ok(match second.outcome {
            Tier1Outcome::NoMatch | Tier1Outcome::MissingObject { .. } => first,
            _ => second,
        })
    }

    /// The vocabulary for a request heard as `hearing`.
    fn vocab_for(&self, hearing: Hearing) -> &Vocabulary {
        match hearing {
            Hearing::Partial => &self.exact_vocab,
            Hearing::Clause | Hearing::Whole => &self.vocab,
        }
    }

    fn match_words_once(
        &self,
        words: Vec<String>,
        hearing: Hearing,
        scope: Scope<'_>,
    ) -> Result<Tier1Result, StoreError> {
        let frame = self.frames.leading(&words);
        if words.is_empty() {
            return Ok(Tier1Result {
                words,
                frame: None,
                outcome: Tier1Outcome::NoMatch,
                shadow: Vec::new(),
            });
        }
        let verb = frame.as_ref().map(|h| &h.frame);
        let mut active = Vec::new();
        let mut inactive = Vec::new();
        let mut vetoes: Vec<(RoutineId, String)> = Vec::new();
        for c in &self.routines {
            match self.candidate(c, &words, verb, hearing, scope)? {
                Some(Candidate::Ok(m)) if c.active() => active.push(*m),
                Some(Candidate::Ok(m)) => inactive.push(*m),
                Some(Candidate::Vetoed(rule)) if c.active() => {
                    vetoes.push((c.routine.id.clone(), rule))
                }
                _ => {}
            }
        }

        let shadow = inactive
            .into_iter()
            .filter(|m| m.confidence >= m.accept)
            .collect();

        // On a partial the frontmost app's menu routines are no
        // candidates (final only); one that the final would prefer holds
        // a system route back, so nothing is committed before the final.
        let held = if hearing == Hearing::Partial {
            self.front_menu_hold(&words, verb)
        } else {
            None
        };
        self.yield_to_front(&mut active, &words, held);
        let outcome = if !active.is_empty() {
            self.break_app_tie(self.rank(active))
        } else if let Some((routine, rule)) = vetoes.into_iter().next() {
            Tier1Outcome::Vetoed { routine, rule }
        } else if let Some(v) = self.negated(&words)? {
            v
        } else if let Some(m) = self.trailing_slot_empty(&words, hearing, scope) {
            Tier1Outcome::Match(m)
        } else if let Some((h, slot)) = frame.as_ref().and_then(|h| {
            // A required slot left empty: the verb, and at most words that
            // lead to an object (`send a message to`, `open the`).
            let slot = h.frame.required_slots.first()?;
            words[h.words..]
                .iter()
                .all(|w| LEAD_INS.contains(&w.as_str()))
                .then_some((h, slot.clone()))
        }) {
            Tier1Outcome::MissingObject {
                verb: h.frame.verb.clone(),
                slot,
            }
        } else {
            Tier1Outcome::NoMatch
        };
        Ok(Tier1Result {
            words,
            frame: frame.map(|h| h.frame),
            outcome,
            shadow,
        })
    }

    /// A whole request that is a trigger up to its last part, a slot the
    /// request leaves empty (`search the web for`, `google`): that
    /// routine, asking for that slot only (plan v2, section 7.1). Only on a
    /// whole final or typed request (a partial is still being said), for
    /// one active routine in scope whose spec asks for the slot when it is
    /// missing; with several, none.
    fn trailing_slot_empty(
        &self,
        words: &[String],
        hearing: Hearing,
        scope: Scope<'_>,
    ) -> Option<Tier1Match> {
        if hearing != Hearing::Whole || words.is_empty() {
            return None;
        }
        let mut found: Vec<Tier1Match> = Vec::new();
        for c in self.routines.iter().filter(|c| c.active() && !c.menu) {
            if !self.app_ok(c, scope) {
                continue;
            }
            let in_scope = |t: &Template| self.scope_ok(c, words, Some(t), &[], scope);
            for (ti, t) in c.triggers.iter().enumerate() {
                let Some((Part::Slot(slot), head)) = t.parts.split_last() else {
                    continue;
                };
                let asks = c
                    .routine
                    .slots
                    .get(slot)
                    .is_some_and(|spec| spec.missing == Missing::Ask);
                let lits: Vec<&str> = head
                    .iter()
                    .map_while(|p| match p {
                        Part::Lit(w) => Some(w.as_str()),
                        Part::Slot(_) => None,
                    })
                    .collect();
                if !asks
                    || lits.len() != head.len()
                    || lits.len() != words.len()
                    || !lits.iter().zip(words).all(|(l, w)| *l == w.as_str())
                    || !in_scope(t)
                {
                    continue;
                }
                if found.iter().any(|m| m.routine == c.routine.id) {
                    continue;
                }
                found.push(Tier1Match {
                    routine: c.routine.id.clone(),
                    status: c.routine.status,
                    irreversible: c.irreversible,
                    app: c.routine.valid_for.as_ref().map(|v| v.app.clone()),
                    frame: self.frames.leading(words).map(|h| h.frame.verb),
                    trigger: t.text.clone(),
                    trigger_index: ti,
                    confidence: 1.0,
                    accept: c.routine.thresholds.accept,
                    literals: lits.len(),
                    slots: SlotValues::new(),
                    pending: vec![PendingSlot::Missing { slot: slot.clone() }],
                    fuzzy: Vec::new(),
                    free_text: false,
                    sound_alike: None,
                });
            }
        }
        match found.len() {
            1 => found.pop(),
            _ => None,
        }
    }

    /// Plan v2, section 7.4: the frontmost app's routes are the specific
    /// ones. When the request names no app other than the frontmost one,
    /// a system route ([`Tier1::system_route`]) drops out for a routine of
    /// the frontmost app (hand-written or generated from its menu) that
    /// matches the words as well: the same confidence and at least as
    /// many literal words. A system route that matches better stays.
    /// `held` is the best (confidence, literal words) of a frontmost
    /// app's routine that is no candidate yet (a menu routine on a
    /// partial): it holds the system route back the same way.
    fn yield_to_front(
        &self,
        active: &mut Vec<Tier1Match>,
        words: &[String],
        held: Option<(f32, usize)>,
    ) {
        if self.frontmost.is_none() {
            return;
        }
        let compiled = |m: &Tier1Match| self.compiled(&m.routine);
        let system = |m: &Tier1Match| compiled(m).is_some_and(|c| self.system_route(c));
        if !active.iter().any(system) {
            return;
        }
        let best = active
            .iter()
            .filter(|m| compiled(m).is_some_and(|c| self.app_in_front(c) && !self.system_route(c)))
            .map(|m| (m.confidence, m.literals))
            .chain(held)
            .max_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        let Some((conf, literals)) = best else {
            return;
        };
        if self.names_other_app(words) {
            return;
        }
        active.retain(|m| {
            !system(m) || m.confidence > conf || (m.confidence == conf && m.literals > literals)
        });
    }

    /// True when the words name the app of a routine whose app is not in
    /// front ([`Tier1::names_app`]).
    fn names_other_app(&self, words: &[String]) -> bool {
        self.routines.iter().any(|c| {
            self.app_key(c).is_some()
                && !self.app_in_front(c)
                && self.names_app(c, words, None, &[])
        })
    }

    /// The best (confidence, literal words) of an active menu routine of
    /// the frontmost app whose trigger the words say as written: no
    /// candidate on a partial, but the final would match it.
    fn front_menu_hold(&self, words: &[String], frame: Option<&VerbFrame>) -> Option<(f32, usize)> {
        self.frontmost.as_ref()?;
        let allowed = frame.map(|f| f.objects.as_slice());
        self.routines
            .iter()
            .filter(|c| c.menu && c.active() && self.app_in_front(c))
            .flat_map(|c| c.triggers.iter())
            .filter_map(|t| align_with(t, words, &self.exact_vocab, false, allowed, Typos::Off))
            .map(|a| (a.conf, a.literals))
            .max_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)))
    }

    /// Ranks the matches of active routines.
    fn rank(&self, mut matches: Vec<Tier1Match>) -> Tier1Outcome {
        // A match without free text beats one where a free-text slot took
        // the words.
        if matches.iter().any(|m| !m.free_text) {
            matches.retain(|m| !m.free_text);
        }
        // A hand-written routine beats a generated open, quit or menu
        // routine.
        let generated = |m: &Tier1Match| {
            self.compiled(&m.routine)
                .is_some_and(|c| c.generated_app || c.menu)
        };
        if matches.iter().any(|m| !generated(m)) {
            matches.retain(|m| !generated(m));
        }
        matches.sort_by(|a, b| {
            b.confidence
                .total_cmp(&a.confidence)
                .then(b.literals.cmp(&a.literals))
        });
        let best = &matches[0];
        let rivals: Vec<Tier1Match> = matches[1..]
            .iter()
            .filter(|m| {
                m.routine != best.routine
                    && best.confidence - m.confidence < self.margin
                    && m.literals >= best.literals
            })
            .cloned()
            .collect();
        if !rivals.is_empty() {
            let mut all = vec![best.clone()];
            all.extend(rivals);
            return Tier1Outcome::Ambiguous(all);
        }
        let best = matches.swap_remove(0);
        if best.confidence >= best.accept {
            Tier1Outcome::Match(best)
        } else {
            Tier1Outcome::Weak(best)
        }
    }

    /// When the words hold a negation and, once it is removed, an active
    /// routine's trigger matches, the outcome is a veto of that routine.
    fn negated(&self, words: &[String]) -> Result<Option<Tier1Outcome>, StoreError> {
        let Some(neg) = words.iter().find(|w| is_negation(w)) else {
            return Ok(None);
        };
        let stripped = without_negations(words);
        if stripped.is_empty() || stripped.len() == words.len() {
            return Ok(None);
        }
        // The words without the negation, and the words after each
        // negation: `its not close brove` negates `close brove`.
        let mut tries: Vec<Vec<String>> = vec![stripped];
        for (i, w) in words.iter().enumerate() {
            if is_negation(w) && i + 1 < words.len() {
                let after = without_negations(&words[i + 1..]);
                if !after.is_empty() && !tries.contains(&after) {
                    tries.push(after);
                }
            }
        }
        for c in self.routines.iter().filter(|c| c.active()) {
            for t in &c.triggers {
                if tries
                    .iter()
                    .any(|w| align(t, w, &self.vocab, false, None).is_some())
                {
                    return Ok(Some(Tier1Outcome::Vetoed {
                        routine: c.routine.id.clone(),
                        rule: format!("negation {neg:?} negates trigger {:?}", t.text),
                    }));
                }
            }
        }
        Ok(None)
    }

    /// The best match of one routine, or its veto.
    ///
    /// A bare app name (no verb before it) matches a generated open or quit
    /// routine only on a whole final transcript or typed request, and only
    /// exactly: never by prefix, typo or sound.
    fn candidate(
        &self,
        c: &Compiled,
        words: &[String],
        frame: Option<&VerbFrame>,
        hearing: Hearing,
        scope: Scope<'_>,
    ) -> Result<Option<Candidate>, StoreError> {
        let bare = c.generated_app && frame.is_none();
        if bare && hearing != Hearing::Whole {
            return Ok(None);
        }
        let vocab = self.vocab_for(hearing);
        let allowed = frame.map(|f| f.objects.as_slice());
        let mut best: Option<(usize, Alignment)> = None;
        // A one-letter typo in a content word, for reversible routines only.
        let typos = if c.irreversible {
            Typos::Off
        } else {
            Typos::Trigger
        };
        for (i, t) in c.triggers.iter().enumerate() {
            if let Some(a) = align_with(t, words, vocab, false, allowed, typos) {
                let better = best.as_ref().is_none_or(|(_, b)| {
                    a.conf > b.conf || (a.conf == b.conf && a.literals > b.literals)
                });
                if better {
                    best = Some((i, a));
                }
            }
        }
        let Some((ti, a)) = best else {
            return Ok(None);
        };
        if bare && (a.conf < 1.0 || !a.fuzzy.is_empty() || a.typos > 0) {
            return Ok(None);
        }
        if c.menu && !self.menu_ok(c, words, Some(&c.triggers[ti]), hearing, scope) {
            return Ok(None);
        }
        if !self.app_ok(c, scope) {
            return Ok(None);
        }
        let in_scope = self.scope_ok(c, words, Some(&c.triggers[ti]), &a.fuzzy, scope);
        // Out of scope, only a veto counts: a negation or an opposite of
        // another app's routine still means nothing runs.
        Ok(match self.finish(c, ti, a, words, words, frame)? {
            Some(Candidate::Ok(_)) if !in_scope => None,
            other => other,
        })
    }

    /// Vetoes and slots of the alignment `a` of trigger `ti` with `words`.
    /// Negatives and opposites are checked on `said`, the words as said,
    /// and on `words` (the same, unless a loose match left the verb out).
    fn finish(
        &self,
        c: &Compiled,
        ti: usize,
        a: Alignment,
        words: &[String],
        said: &[String],
        frame: Option<&VerbFrame>,
    ) -> Result<Option<Candidate>, StoreError> {
        let template = &c.triggers[ti];
        let trigger = &template.text;

        // Vetoes.
        for (slot, range) in &a.captures {
            if let Some(n) = words[range.clone()].iter().find(|w| is_negation(w)) {
                return Ok(Some(Candidate::Vetoed(format!(
                    "negation {n:?} inside slot {slot:?} of trigger {trigger:?}"
                ))));
            }
        }
        // Vetoes allow the same typo: a typo never escapes a negative.
        if let Some(neg) = c.negatives.iter().find(|t| {
            [said, words]
                .iter()
                .any(|w| align_with(t, w, &self.vocab, true, None, Typos::Veto).is_some())
        }) {
            return Ok(Some(Candidate::Vetoed(format!(
                "negative example {:?} of {}",
                neg.text, c.routine.id
            ))));
        }
        if let Some(opp) = c.opposites.iter().find(|t| {
            [said, words]
                .iter()
                .any(|w| align_with(t, w, &self.vocab, false, None, Typos::Veto).is_some())
        }) {
            return Ok(Some(Candidate::Vetoed(format!(
                "opposite {:?} of {}",
                opp.text, c.routine.id
            ))));
        }

        // Slots. A slot is needed when this trigger or a route uses it.
        let in_trigger: HashSet<&str> = template
            .parts
            .iter()
            .filter_map(|p| match p {
                Part::Slot(s) => Some(s.as_str()),
                Part::Lit(_) => None,
            })
            .collect();
        let irreversible =
            c.irreversible || frame.is_some_and(|f| f.risk == RiskClass::Irreversible);
        let mut slots = SlotValues::new();
        let mut pending = Vec::new();
        let mut conf = a.conf;
        let mut free_text = false;
        for (name, spec) in &c.routine.slots {
            let mut heard: Vec<String> = a
                .captures
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, r)| words[r.clone()].to_vec())
                .unwrap_or_default();
            if !heard.is_empty() && matches!(spec.resolve, Resolve::Literal | Resolve::Decide) {
                free_text = true;
                // The routine's own app at the end is its qualifier, not
                // part of the value: `notes in obsidian` is `notes`.
                strip_app_tail(&mut heard, &c.relax.app_names);
                // A value that is itself a request for another routine of
                // the same app is that routine's, not this slot's: `open
                // the command palette in obsidian` is not a note called
                // "the command palette".
                if self.literal_routine_of_app(c, &heard).is_some() {
                    return Ok(None);
                }
            }
            if heard.is_empty() {
                if !in_trigger.contains(name.as_str()) && !c.route_slots.contains(name) {
                    continue;
                }
                match spec.missing {
                    Missing::Ask => pending.push(PendingSlot::Missing { slot: name.clone() }),
                    Missing::Fail => return Ok(None),
                }
                continue;
            }
            let text = heard.join(" ");
            match spec.resolve {
                Resolve::Literal | Resolve::Decide => {
                    slots.insert(name.clone(), SlotValue::Text(text));
                }
                Resolve::Ask => pending.push(PendingSlot::AskAlways {
                    slot: name.clone(),
                    heard: text,
                }),
                Resolve::EntityCache => {
                    // Under a frame, names of other object types match
                    // exactly only.
                    let fuzzy = frame.is_none_or(|f| frame_allows(f, spec.ty));
                    match self
                        .resolver
                        .resolve(&heard, spec.app.as_ref(), spec.ty, fuzzy)?
                    {
                        // An irreversible routine never acts on a name
                        // heard only approximately: it asks first.
                        EntityLookup::Resolved(e, s) if s < 1.0 && irreversible => {
                            conf *= s;
                            pending.push(PendingSlot::Confirm {
                                slot: name.clone(),
                                heard: text,
                                candidate: e,
                                score: s,
                            });
                        }
                        EntityLookup::Resolved(e, s) => {
                            conf *= s;
                            slots.insert(name.clone(), SlotValue::Entity(e));
                        }
                        EntityLookup::Ambiguous(candidates) => {
                            pending.push(PendingSlot::Ambiguous {
                                slot: name.clone(),
                                heard: text,
                                candidates,
                            })
                        }
                        EntityLookup::NotFound => pending.push(PendingSlot::NotFound {
                            slot: name.clone(),
                            heard: text,
                        }),
                    }
                }
            }
        }
        Ok(Some(Candidate::Ok(Box::new(Tier1Match {
            routine: c.routine.id.clone(),
            status: c.routine.status,
            irreversible,
            app: c.routine.valid_for.as_ref().map(|v| v.app.clone()),
            frame: frame.map(|f| f.verb.clone()),
            trigger: trigger.clone(),
            trigger_index: ti,
            confidence: conf,
            accept: c.routine.thresholds.accept,
            literals: a.literals,
            slots,
            pending,
            fuzzy: a.fuzzy,
            free_text,
            sound_alike: None,
        }))))
    }

    /// The active routine that undoes `fired`: the first of its opposites,
    /// rendered with its slot values, that tier 1 matches confidently.
    pub fn opposite_of(
        &self,
        fired: &RoutineId,
        slots: &SlotValues,
    ) -> Result<Option<(Tier1Match, String)>, StoreError> {
        let Some(c) = self.compiled(fired) else {
            return Ok(None);
        };
        // Opening or quitting an app is never undone by the other: a quit
        // is not undone by launching the app, an open not by quitting it.
        if self.opens_or_quits_app(c) {
            return Ok(None);
        }
        for opp in &c.routine.opposites {
            let Ok(text) = render(opp, slots) else {
                continue;
            };
            // Unscoped: the undo belongs to the routine that ran, whatever
            // app is in front now.
            let found = self.match_as(normalize(&text), Hearing::Whole, Scope::Unscoped)?;
            if let Tier1Outcome::Match(m) = found.outcome {
                let app_step = self
                    .compiled(&m.routine)
                    .is_some_and(|o| self.opens_or_quits_app(o));
                if m.complete() && &m.routine != fired && !app_step {
                    return Ok(Some((m, opp.clone())));
                }
            }
        }
        Ok(None)
    }

    /// Whether a menu routine may match `words`: never on a partial
    /// transcript or at the end of the utterance (final only); from any app
    /// when the request names the routine's app (its words hold one of the
    /// app's names, or `trigger`, aligned with every word, names it);
    /// otherwise only when its app is the frontmost app. With the frontmost
    /// app unknown, a menu trigger that does not name its app matches
    /// nothing.
    fn menu_allowed(
        &self,
        c: &Compiled,
        words: &[String],
        trigger: Option<&Template>,
        hearing: Hearing,
    ) -> bool {
        if hearing == Hearing::Partial {
            return false;
        }
        self.names_app(c, words, trigger, &[]) || self.app_in_front(c)
    }

    /// True when the request names the routine's app: its words hold one of
    /// the app's names, or `trigger`, aligned with every word, holds one
    /// (`new note in obsidian`), or a word the alignment took for a name
    /// (`fuzzy`, a typo of it) is one.
    fn names_app(
        &self,
        c: &Compiled,
        words: &[String],
        trigger: Option<&Template>,
        fuzzy: &[FuzzyHit],
    ) -> bool {
        let names = || {
            c.own_names
                .iter()
                .chain(&c.scope_names)
                .filter(|n| !n.is_empty())
        };
        let holds = |seq: &[String]| names().any(|n| seq.windows(n.len()).any(|w| w == &n[..]));
        // A trigger the words fit may name its app with the last word of
        // a name of two words or more in the other number (`apple note`
        // of Apple Notes). Never a one-word name: `note` names nothing.
        let other_number = |n: &Vec<String>| -> Option<Vec<String>> {
            let (last, head) = n.split_last()?;
            if head.is_empty() || last.chars().count() < 3 {
                return None;
            }
            let flipped = match last.strip_suffix('s') {
                Some(one) if one.chars().count() >= 3 => one.to_owned(),
                _ => format!("{last}s"),
            };
            let mut v = head.to_vec();
            v.push(flipped);
            Some(v)
        };
        let holds_variant = |seq: &[String]| {
            names()
                .filter_map(other_number)
                .any(|n| seq.windows(n.len()).any(|w| w == &n[..]))
        };
        holds(words)
            || trigger.is_some_and(|t| {
                let lits: Vec<String> = t.literals().map(str::to_owned).collect();
                holds(&lits) || holds_variant(&lits)
            })
            || fuzzy.iter().any(|f| {
                let w = fold_numbers(raw_words(&f.name));
                names().any(|n| *n == w)
            })
    }

    /// [`Tier1::menu_allowed`], or, off a partial, the app `scope` keeps
    /// is the routine's: the request names it by a qualifier.
    fn menu_ok(
        &self,
        c: &Compiled,
        words: &[String],
        trigger: Option<&Template>,
        hearing: Hearing,
        scope: Scope<'_>,
    ) -> bool {
        self.menu_allowed(c, words, trigger, hearing)
            || (hearing != Hearing::Partial
                && scope.only_app().is_some()
                && scope.only_app() == self.app_key(c).as_deref())
    }

    /// False when `scope` keeps one app's routines only and `c` is not
    /// one of them.
    fn app_ok(&self, c: &Compiled, scope: Scope<'_>) -> bool {
        scope
            .only_app()
            .is_none_or(|app| self.app_key(c).as_deref() == Some(app))
    }

    /// Whether `c` is a candidate under `scope`: always without it; with
    /// one app kept, when it is that app's; otherwise by
    /// [`Tier1::scope_allows`] on the clause's words, or its app named
    /// anywhere in the whole request.
    fn scope_ok(
        &self,
        c: &Compiled,
        words: &[String],
        trigger: Option<&Template>,
        fuzzy: &[FuzzyHit],
        scope: Scope<'_>,
    ) -> bool {
        match scope {
            Scope::Unscoped => true,
            Scope::App(_) => self.app_ok(c, scope),
            Scope::Scoped(req) => {
                self.scope_allows(c, words, trigger, fuzzy) || self.names_app(c, req, None, &[])
            }
        }
    }

    /// The display name, in lower case, of the routine's app; `None` for
    /// no app or the `system` app.
    fn app_key(&self, c: &Compiled) -> Option<String> {
        c.routine
            .valid_for
            .as_ref()
            .filter(|v| v.app.as_str() != "system")
            .map(|v| self.apps.display(v.app.as_str()).to_lowercase())
    }

    /// True for a system route: no app, or the `system` app. Never a menu
    /// routine.
    fn system_route(&self, c: &Compiled) -> bool {
        !c.menu
            && c.routine
                .valid_for
                .as_ref()
                .is_none_or(|v| v.app.as_str() == "system")
    }

    /// True when the routine's app is the frontmost app.
    fn app_in_front(&self, c: &Compiled) -> bool {
        let (Some(front), Some(v)) = (&self.frontmost, &c.routine.valid_for) else {
            return false;
        };
        self.apps.display(front.as_str()).to_lowercase()
            == self.apps.display(v.app.as_str()).to_lowercase()
    }

    /// True for a routine that is a candidate whatever app is in front
    /// (plan v2, section 7.4): a system route (no app, or the `system`
    /// app), or an app-level routine (`app_level`: launch, bring forward
    /// or quit the app, nothing else). Never a menu routine.
    fn global(&self, c: &Compiled) -> bool {
        !c.menu
            && (c
                .routine
                .valid_for
                .as_ref()
                .is_none_or(|v| v.app.as_str() == "system")
                || c.app_level)
    }

    /// The matching scope (plan v2, section 7.4): a routine is a candidate
    /// when it is global ([`Tier1::global`]), when the request names its
    /// app ([`Tier1::names_app`]), or when its app is the frontmost app.
    /// With no frontmost app known (a typed request from the command
    /// line), only the first two.
    fn scope_allows(
        &self,
        c: &Compiled,
        words: &[String],
        trigger: Option<&Template>,
        fuzzy: &[FuzzyHit],
    ) -> bool {
        self.global(c) || self.app_in_front(c) || self.names_app(c, words, trigger, fuzzy)
    }

    /// True when the routine is in the matching scope for these words
    /// (plan v2, section 7.4): global (a system route, or one that only
    /// opens, brings forward or quits its app), its app named in the
    /// words, or its app in front. The tier 2 shortlist uses it.
    pub fn in_scope(&self, routine: &RoutineId, words: &[String]) -> bool {
        self.compiled(routine)
            .is_some_and(|c| self.scope_allows(c, words, None, &[]))
    }

    /// True when the routine opens or quits an app and does nothing else:
    /// a generated open or quit routine, one that only opens or brings
    /// forward its app, or one with a quit step.
    fn opens_or_quits_app(&self, c: &Compiled) -> bool {
        c.generated_app
            || crate::plan::only_opens_app(&c.routine, &self.frames)
            || c.routine
                .routes
                .iter()
                .flat_map(Route::steps)
                .any(|s| matches!(s.action, reflex_types::StepAction::Quit(_)))
    }

    /// The words of a request that the routine does not account for, after
    /// tier 2 picked it for a paraphrase. Empty when the routine covers the
    /// request.
    ///
    /// A content word is accounted for when it is a literal word of any of
    /// the routine's triggers (or comes phonetically close to one), names
    /// its app, is an alias of its verb frame, lies in `slot_words` (the
    /// words an entity slot was found in), or is a function word
    /// ([`crate::normalize::FUNCTION_WORDS`]). A paraphrase swaps words, so
    /// the unexplained words are offset by the number of content words of
    /// the closest trigger that the request does not use. "silence the sound" swaps
    /// one word for "mute the sound" and leaves nothing; "mute the sound for
    /// an hour" adds "hour", which no trigger explains.
    pub fn residue(
        &self,
        routine: &RoutineId,
        words: &[String],
        slot_words: &HashSet<usize>,
    ) -> Vec<String> {
        let Some(c) = self.compiled(routine) else {
            return Vec::new();
        };
        let app = c.routine.valid_for.as_ref().map(|v| v.app.to_string());
        let frame_words: HashSet<String> = self
            .frames
            .of_routine(&c.routine)
            .map(|f| {
                std::iter::once(f.verb.as_str())
                    .chain(f.aliases.iter().map(String::as_str))
                    .flat_map(normalize)
                    .collect()
            })
            .unwrap_or_default();
        let content: Vec<(usize, &String)> = words
            .iter()
            .enumerate()
            .filter(|(i, w)| {
                !slot_words.contains(i)
                    && !is_function_word(w)
                    && app.as_deref() != Some(w.as_str())
                    && !frame_words.contains(*w)
            })
            .collect();
        let near = |w: &str, l: &str| w == l || similarity(w, l).is_some();
        let lits: Vec<Vec<&str>> = c
            .triggers
            .iter()
            .map(|t| t.literals().filter(|l| !is_function_word(l)).collect())
            .collect();
        // Words no trigger of the routine uses.
        let extra: Vec<String> = content
            .iter()
            .filter(|(_, w)| !lits.iter().flatten().any(|l| near(w, l)))
            .map(|(_, w)| (*w).clone())
            .collect();
        // The fewest trigger words the request leaves out: the words a
        // paraphrase may have swapped for some of the extra ones.
        let swapped = lits
            .iter()
            .map(|t| {
                t.iter()
                    .filter(|l| !words.iter().any(|w| near(w, l)))
                    .count()
            })
            .min()
            .unwrap_or(0);
        extra.into_iter().skip(swapped).collect()
    }

    /// Why tier 2 must not act on the routine for these words, if it must
    /// not: a negation that is not a literal word of any of its triggers, a
    /// match with one of its opposites, a request that starts like one of
    /// its negative examples, or a request that names another app (a word
    /// of a known app name that is neither a function word nor a word of
    /// one of the routine's own app names). Applies whatever the model says.
    pub fn guard_blocks(&self, routine: &RoutineId, words: &[String]) -> Option<String> {
        let c = self.compiled(routine)?;
        for w in words.iter().filter(|w| is_negation(w)) {
            let in_trigger = c
                .triggers
                .iter()
                .any(|t| t.literals().any(|l| l == w.as_str()));
            if !in_trigger {
                return Some(format!("negation {w:?} in the request"));
            }
        }
        // A one-letter typo of a word, a verb included, does not escape an
        // opposite or a negative: tier 2 never runs `open x` for `clsoe x`.
        if let Some(t) = c
            .opposites
            .iter()
            .find(|t| align_with(t, words, &self.vocab, false, None, Typos::Veto).is_some())
        {
            return Some(format!("request matches opposite {:?}", t.text));
        }
        if let Some(t) = c
            .negatives
            .iter()
            .find(|t| align_with(t, words, &self.vocab, true, None, Typos::Veto).is_some())
        {
            return Some(format!("request starts like negative example {:?}", t.text));
        }
        // The request names an app other than the routine's. A function
        // word never names one, even when an app's name holds it (`the` of
        // `restore the example notes`, or of an app called "The ..."); nor
        // does a word of one of the routine's own app names.
        let app = c.routine.valid_for.as_ref().map(|v| v.app.as_str());
        let own = |w: &String| c.scope_names.iter().any(|n| n.contains(w));
        words
            .iter()
            .find(|w| {
                self.vocab.is_app(w) && Some(w.as_str()) != app && !is_function_word(w) && !own(w)
            })
            .map(|w| format!("request names the app {w:?}, the routine is for {app:?}"))
    }
}
