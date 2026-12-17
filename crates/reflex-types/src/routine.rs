use crate::{
    placeholders, AppId, FramePoint, MouseButton, ParseError, Predicate, RoutineId, Selector,
    SlotSpec, TemplateError,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// A scroll direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    /// Towards the top.
    Up,
    /// Towards the bottom.
    Down,
    /// Towards the left.
    Left,
    /// Towards the right.
    Right,
}

/// One rung of the actuation ladder, fastest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Rung {
    /// Direct API, MCP server, AppleScript or App Intent.
    Api,
    /// Deep link or URL scheme, and launching an app.
    Link,
    /// Accessibility action on a named element.
    Ax,
    /// Keyboard shortcut or typed text.
    Keyboard,
    /// Pixel click. Needs the vision backend.
    Pixel,
}

/// What one step does. Text fields may hold `{slot}` placeholders.
///
/// In YAML and JSON a step action is one key, as in `press: cmd+k` or
/// `type: "{text}"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepAction {
    /// Call a direct API, MCP tool, AppleScript or App Intent by name.
    Call {
        /// Registered call name, for example `slack.chat.postMessage`.
        name: String,
        /// Arguments by name.
        #[serde(default)]
        args: BTreeMap<String, String>,
    },
    /// Open a URL or deep link.
    Open(String),
    /// Launch or bring forward an app, by short name or bundle identifier.
    Launch(String),
    /// Quit an app.
    Quit(String),
    /// Perform the press action on an element.
    AxPress(Selector),
    /// Give keyboard focus to an element.
    AxFocus(Selector),
    /// Set the value of an element.
    AxSet {
        /// The element.
        target: Selector,
        /// The new value.
        value: String,
    },
    /// Press a key chord, written as [`crate::KeyChord`] parses it.
    Press(String),
    /// Type text into the focused element.
    Type(String),
    /// Pick the item with this label from the list on screen.
    Choose(String),
    /// Scroll the focused area.
    Scroll {
        /// Which way.
        direction: Direction,
        /// How many lines.
        amount: u32,
    },
    /// Click an element by position. The position is found at run time and is
    /// never stored.
    Click(Selector),
    /// Click an element by position with a chosen button, number of clicks
    /// and hold: a right click, a double click, a middle click, a long
    /// press. The position is found at run time and is never stored. Pixel
    /// input: refused unless the pixel route is on.
    PointerClick {
        /// The element.
        target: Selector,
        /// The button. Left when absent.
        #[serde(default, skip_serializing_if = "MouseButton::is_left")]
        button: MouseButton,
        /// Clicks in a row: 1 (default), 2 for a double click, 3 for a
        /// triple click.
        #[serde(default = "one_click", skip_serializing_if = "is_one_click")]
        count: u8,
        /// How long the button stays down, in milliseconds, for a single
        /// click (a long press). 0 when absent.
        #[serde(default, skip_serializing_if = "is_zero")]
        hold_ms: u32,
    },
    /// Press the left button on one element, move to another with the button
    /// held, and release there. Positions are found at run time and are
    /// never stored. Pixel input: refused unless the pixel route is on.
    Drag {
        /// Where the drag starts.
        from: Selector,
        /// Where it is released.
        to: Selector,
        /// The point inside `from`'s frame. Its centre when absent.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from_at: Option<FramePoint>,
        /// The point inside `to`'s frame. Its centre when absent.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to_at: Option<FramePoint>,
        /// How long the button is held before the move starts, in
        /// milliseconds. 0 when absent (a short settle is always kept).
        #[serde(default, skip_serializing_if = "is_zero")]
        hold_ms: u32,
    },
    /// Draw a free-hand stroke inside one element with the left button held:
    /// the pointer goes down at the first point, moves through the others
    /// and is released at the last. Every point is a fraction of the
    /// element's frame, so the stroke never leaves it. Pixel input: refused
    /// unless the pixel route is on.
    Stroke {
        /// The element drawn in (a canvas).
        target: Selector,
        /// The points, in order.
        points: Vec<FramePoint>,
    },
}

fn one_click() -> u8 {
    1
}

fn is_one_click(n: &u8) -> bool {
    *n == 1
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

impl StepAction {
    /// The ladder rung this action uses.
    pub fn rung(&self) -> Rung {
        match self {
            StepAction::Call { .. } => Rung::Api,
            StepAction::Open(_) | StepAction::Launch(_) | StepAction::Quit(_) => Rung::Link,
            StepAction::AxPress(_) | StepAction::AxFocus(_) | StepAction::AxSet { .. } => Rung::Ax,
            StepAction::Choose(_) => Rung::Ax,
            StepAction::Press(_) | StepAction::Type(_) | StepAction::Scroll { .. } => {
                Rung::Keyboard
            }
            StepAction::Click(_)
            | StepAction::PointerClick { .. }
            | StepAction::Drag { .. }
            | StepAction::Stroke { .. } => Rung::Pixel,
        }
    }

    /// True for a pointer gesture that only the pixel route can deliver:
    /// [`StepAction::PointerClick`], [`StepAction::Drag`] and
    /// [`StepAction::Stroke`].
    pub fn is_pointer_gesture(&self) -> bool {
        matches!(
            self,
            StepAction::PointerClick { .. } | StepAction::Drag { .. } | StepAction::Stroke { .. }
        )
    }

    /// Every element selector the action names, in order: the target, and
    /// for a drag the element it starts on, then the one it ends on.
    pub fn selectors(&self) -> Vec<&Selector> {
        match self {
            StepAction::AxPress(s)
            | StepAction::AxFocus(s)
            | StepAction::Click(s)
            | StepAction::AxSet { target: s, .. }
            | StepAction::PointerClick { target: s, .. }
            | StepAction::Stroke { target: s, .. } => vec![s],
            StepAction::Drag { from, to, .. } => vec![from, to],
            StepAction::Call { .. }
            | StepAction::Open(_)
            | StepAction::Launch(_)
            | StepAction::Quit(_)
            | StepAction::Press(_)
            | StepAction::Type(_)
            | StepAction::Choose(_)
            | StepAction::Scroll { .. } => Vec::new(),
        }
    }

    /// The same action with every `{slot}` placeholder filled.
    ///
    /// URLs render through [`crate::render_url`], which percent-encodes each
    /// slot value.
    pub fn render(&self, slots: &crate::SlotValues) -> Result<StepAction, TemplateError> {
        let r = |s: &str| crate::render(s, slots);
        Ok(match self {
            StepAction::Call { name, args } => StepAction::Call {
                name: name.clone(),
                args: args
                    .iter()
                    .map(|(k, v)| Ok((k.clone(), r(v)?)))
                    .collect::<Result<_, TemplateError>>()?,
            },
            StepAction::Open(u) => StepAction::Open(crate::render_url(u, slots)?),
            StepAction::Launch(a) => StepAction::Launch(r(a)?),
            StepAction::Quit(a) => StepAction::Quit(r(a)?),
            StepAction::AxPress(s) => StepAction::AxPress(s.render(slots)?),
            StepAction::AxFocus(s) => StepAction::AxFocus(s.render(slots)?),
            StepAction::AxSet { target, value } => StepAction::AxSet {
                target: target.render(slots)?,
                value: r(value)?,
            },
            StepAction::Press(k) => StepAction::Press(k.clone()),
            StepAction::Type(t) => StepAction::Type(r(t)?),
            StepAction::Choose(c) => StepAction::Choose(r(c)?),
            StepAction::Scroll { direction, amount } => StepAction::Scroll {
                direction: *direction,
                amount: *amount,
            },
            StepAction::Click(s) => StepAction::Click(s.render(slots)?),
            StepAction::PointerClick {
                target,
                button,
                count,
                hold_ms,
            } => StepAction::PointerClick {
                target: target.render(slots)?,
                button: *button,
                count: *count,
                hold_ms: *hold_ms,
            },
            StepAction::Drag {
                from,
                to,
                from_at,
                to_at,
                hold_ms,
            } => StepAction::Drag {
                from: from.render(slots)?,
                to: to.render(slots)?,
                from_at: *from_at,
                to_at: *to_at,
                hold_ms: *hold_ms,
            },
            StepAction::Stroke { target, points } => StepAction::Stroke {
                target: target.render(slots)?,
                points: points.clone(),
            },
        })
    }

    /// The action with any text it writes replaced by a marker.
    ///
    /// Logs and records hold this form whenever the target is a secure field
    /// or its state is unknown, so a typed password is never written down.
    pub fn redacted(&self) -> StepAction {
        const MARK: &str = "<redacted>";
        match self {
            StepAction::Type(_) => StepAction::Type(MARK.to_owned()),
            StepAction::AxSet { target, .. } => StepAction::AxSet {
                target: target.clone(),
                value: MARK.to_owned(),
            },
            // A password typed one key at a time must not be readable from
            // the records either.
            StepAction::Press(_) if self.reveals_text() => StepAction::Press(MARK.to_owned()),
            other => other.clone(),
        }
    }

    /// True when the action carries text that [`StepAction::redacted`]
    /// hides: text it writes, or a key press that types one character.
    pub fn reveals_text(&self) -> bool {
        match self {
            // A chord that does not parse is treated as text: unknown is
            // never printed.
            StepAction::Press(chord) => chord
                .parse::<crate::KeyChord>()
                .map_or(true, |c| c.types_character()),
            other => other.writes_text(),
        }
    }

    /// True when the action writes text into an element.
    pub fn writes_text(&self) -> bool {
        matches!(self, StepAction::Type(_) | StepAction::AxSet { .. })
    }

    /// The app a `launch` step starts, as written (it may hold a slot).
    pub fn launches_app(&self) -> Option<&str> {
        match self {
            StepAction::Launch(app) => Some(app),
            _ => None,
        }
    }

    /// Every template string in the action: each text that may hold a
    /// `{slot}` placeholder.
    pub fn templates(&self) -> Vec<&str> {
        fn sel(s: &Selector) -> Vec<&str> {
            [&s.title, &s.title_contains, &s.identifier]
                .into_iter()
                .filter_map(|f| f.as_deref())
                .collect()
        }
        match self {
            StepAction::Call { args, .. } => args.values().map(String::as_str).collect(),
            StepAction::Open(s)
            | StepAction::Launch(s)
            | StepAction::Quit(s)
            | StepAction::Type(s)
            | StepAction::Choose(s) => vec![s],
            StepAction::AxPress(s)
            | StepAction::AxFocus(s)
            | StepAction::Click(s)
            | StepAction::PointerClick { target: s, .. }
            | StepAction::Stroke { target: s, .. } => sel(s),
            StepAction::Drag { from, to, .. } => {
                let mut v = sel(from);
                v.extend(sel(to));
                v
            }
            StepAction::AxSet { target, value } => {
                let mut v = sel(target);
                v.push(value);
                v
            }
            StepAction::Press(_) | StepAction::Scroll { .. } => Vec::new(),
        }
    }
}

/// How a `choose` step picks its item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChooseVia {
    /// The item whose label equals the text.
    Exact,
    /// The local decision model picks among the items on screen.
    Decide,
}

/// How a step's postcondition is checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckKind {
    /// A deterministic predicate, given in the step's `expect`.
    Predicate,
    /// A model call. Counted and reported as debt.
    Model,
    /// No check. Counted and reported as debt.
    Unchecked,
}

/// One step of a route: an action, its postcondition and its risk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Step {
    /// What to do.
    #[serde(flatten)]
    pub action: StepAction,
    /// For a `choose` step, how the item is picked. Exact when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<ChooseVia>,
    /// Postcondition as predicate text, with `{slot}` placeholders.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expect: Option<String>,
    /// Set to `model` only when the postcondition cannot be a predicate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check: Option<CheckKind>,
    /// Risk label, for example `send`. A label can raise risk, never lower it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub risk: Option<String>,
    /// How long the checker waits for the postcondition, in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    /// Run this step even when its postcondition already holds. Set it on a
    /// step that creates something ("new note"): a check such as "an empty
    /// note has focus" can hold before the step, and skipping it would send
    /// the following steps into content that already exists.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub always: bool,
}

impl Step {
    /// A step with this action and nothing else set.
    pub fn new(action: StepAction) -> Self {
        Step {
            action,
            via: None,
            expect: None,
            check: None,
            risk: None,
            timeout_ms: None,
            always: false,
        }
    }

    /// Marks the step as never skipped (see [`Step::always`]).
    pub fn always(mut self) -> Self {
        self.always = true;
        self
    }

    /// Adds a postcondition.
    pub fn expecting(mut self, predicate: &str) -> Self {
        self.expect = Some(predicate.to_owned());
        self
    }

    /// Adds a risk label.
    pub fn with_risk(mut self, risk: &str) -> Self {
        self.risk = Some(risk.to_owned());
        self
    }

    /// How this step is checked: by predicate when it has an `expect`, by a
    /// model when it says so, and otherwise not at all.
    pub fn check_kind(&self) -> CheckKind {
        match (self.check, &self.expect) {
            (Some(CheckKind::Model), _) => CheckKind::Model,
            (_, Some(_)) => CheckKind::Predicate,
            _ => CheckKind::Unchecked,
        }
    }

    /// Parses the postcondition. Placeholders are still in place: call
    /// [`Predicate::render`] with the slot values before evaluating.
    pub fn predicate(&self) -> Result<Option<Predicate>, ParseError> {
        self.expect.as_deref().map(str::parse).transpose()
    }
}

/// One way to carry out a routine. Routes are tried in ladder order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "via", rename_all = "snake_case")]
pub enum Route {
    /// One direct call, no UI.
    Api {
        /// Registered call name.
        call: String,
        /// Arguments by name, with `{slot}` placeholders.
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        args: BTreeMap<String, String>,
        /// Postcondition, when the app shows the result.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expect: Option<String>,
        /// Risk label.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        risk: Option<String>,
    },
    /// A deep link, then optional UI steps. The link opens a place and does
    /// not write content.
    Link {
        /// URL template. Takes identifiers, never names.
        open: String,
        /// Postcondition of the link itself.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expect: Option<String>,
        /// Steps after the place is open.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        then: Vec<Step>,
    },
    /// UI steps only.
    Ui {
        /// The steps, in order.
        steps: Vec<Step>,
    },
}

impl Route {
    /// The route as a flat list of steps.
    pub fn steps(&self) -> Vec<Step> {
        match self {
            Route::Api {
                call,
                args,
                expect,
                risk,
            } => vec![Step {
                expect: expect.clone(),
                risk: risk.clone(),
                ..Step::new(StepAction::Call {
                    name: call.clone(),
                    args: args.clone(),
                })
            }],
            Route::Link { open, expect, then } => {
                let first = Step {
                    expect: expect.clone(),
                    ..Step::new(StepAction::Open(open.clone()))
                };
                std::iter::once(first).chain(then.iter().cloned()).collect()
            }
            Route::Ui { steps } => steps.clone(),
        }
    }

    /// The ladder rung of the route. A UI route sits on the slowest rung any
    /// of its steps needs.
    pub fn rung(&self) -> Rung {
        match self {
            Route::Api { .. } => Rung::Api,
            Route::Link { .. } => Rung::Link,
            Route::Ui { steps } => steps
                .iter()
                .map(|s| s.action.rung())
                .max()
                .unwrap_or(Rung::Ax),
        }
    }
}

/// Run counters of a routine.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stats {
    /// Times the routine ran.
    #[serde(default)]
    pub runs: u64,
    /// Times every check passed.
    #[serde(default)]
    pub ok: u64,
    /// Median time from request to last check, measured, in milliseconds.
    #[serde(default)]
    pub p50_ms: Option<u64>,
    /// Results per route, keyed by [`Routine::route_key`]. Amendment 2: the
    /// fastest route that has passed its checks is tried first.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub routes: BTreeMap<String, RouteStats>,
}

/// How one route of a routine has done.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouteStats {
    /// Times the route was run.
    #[serde(default)]
    pub runs: u64,
    /// Runs where every check passed and the goal held.
    #[serde(default)]
    pub ok: u64,
    /// Median time-to-done of the successful runs, in milliseconds: from
    /// the end of the request to the goal being true.
    #[serde(default)]
    pub done_p50_ms: Option<u64>,
}

impl RouteStats {
    /// Successful runs a route needs before its measured time may put it
    /// ahead of the default ladder order.
    pub const PROVEN_AFTER: u64 = 3;

    /// The measured time-to-done, when the route has proven itself.
    pub fn proven_ms(&self) -> Option<u64> {
        (self.ok >= Self::PROVEN_AFTER)
            .then_some(self.done_p50_ms)
            .flatten()
    }
}

/// The apps and versions a routine was written or learned for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidFor {
    /// The app.
    pub app: AppId,
    /// Version pattern, for example `4.x`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub versions: Option<String>,
}

/// Where a routine came from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// Compiled by the learner from a verified trace.
    #[default]
    Learned,
    /// Published in an app map.
    AppMap,
    /// From a shared library.
    Community,
}

/// Whether a routine may act.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// Matched and logged, not executed.
    #[default]
    Shadow,
    /// Matched and executed.
    Active,
    /// Failed a check. Not executed until it passes promotion again.
    Demoted,
}

/// Progress of a shadow routine towards `active`.
///
/// Promotion needs one passing replay with a slot value different from the
/// original trace, then two more clean runs.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Promotion {
    /// A replay with a different slot value has passed.
    #[serde(default)]
    pub replay_ok: bool,
    /// Clean runs since that replay.
    #[serde(default)]
    pub clean_runs: u32,
    /// Fingerprint of the slot values of the run the routine was learned
    /// from, so a replay can prove it used different values. `None` for a
    /// routine that was not learned, and for one stored before the
    /// fingerprint was kept (older bodies hold `null` or a bare number,
    /// both read as `None`): a replay then earns no credit.
    #[serde(default, deserialize_with = "learned_from_compat")]
    pub learned_from: Option<SlotFingerprint>,
}

/// Reads [`Promotion::learned_from`]: a fingerprint, or `None` for `null`
/// and for the bare number older versions declared (never written).
fn learned_from_compat<'de, D>(d: D) -> Result<Option<SlotFingerprint>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Stored {
        Print(SlotFingerprint),
        Old(serde::de::IgnoredAny),
    }
    Ok(match Option::<Stored>::deserialize(d)? {
        Some(Stored::Print(p)) => Some(p),
        Some(Stored::Old(_)) | None => None,
    })
}

/// The canonical key of one slot value in a [`SlotFingerprint`]: a 64-bit
/// one-way hash, never the value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SlotKey {
    /// An entity, by its app and its identifiers (never its name).
    Entity(u64),
    /// Literal text, by its normalized words.
    Words(u64),
    /// Cannot be told apart from another value with certainty.
    Unknown,
}

/// A one-way fingerprint of a request's slot values, per slot name. It
/// lets the promotion rule tell "a different slot value" without keeping
/// the values. Built by `reflex-learn` (`fingerprint_of_bindings`,
/// `fingerprint_of_values`); stored in [`Promotion::learned_from`] as
/// `{"slot": {"entity": n} | {"words": n} | "unknown"}`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SlotFingerprint {
    /// The key of each slot, by slot name.
    pub slots: BTreeMap<String, SlotKey>,
}

impl SlotFingerprint {
    /// True only when some slot certainly holds a different value: both
    /// sides know it, in the same form (entity against entity, words
    /// against words), and the keys differ. An entity against words, an
    /// unknown key or a missing slot proves nothing.
    pub fn differs_from(&self, other: &SlotFingerprint) -> bool {
        self.slots
            .iter()
            .any(|(name, a)| match (a, other.slots.get(name)) {
                (SlotKey::Entity(x), Some(SlotKey::Entity(y))) => x != y,
                (SlotKey::Words(x), Some(SlotKey::Words(y))) => x != y,
                _ => false,
            })
    }
}

impl Promotion {
    /// Clean runs needed after the replay.
    pub const CLEAN_RUNS_NEEDED: u32 = 2;

    /// True when the routine has earned `active`.
    pub fn earned(&self) -> bool {
        self.replay_ok && self.clean_runs >= Self::CLEAN_RUNS_NEEDED
    }
}

/// Confidence thresholds of one routine for the tier 2 matcher.
///
/// At or above `accept` the routine fires. Below `escalate` the request goes
/// to tier 3. In between the match is shaky: tier 3 starts in parallel and the
/// loser is cancelled.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Thresholds {
    /// Probability at or above which the routine fires.
    pub accept: f32,
    /// Probability below which the request escalates.
    pub escalate: f32,
}

impl Default for Thresholds {
    fn default() -> Self {
        Thresholds {
            accept: 0.85,
            escalate: 0.5,
        }
    }
}

/// A problem found by [`Routine::validate`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationIssue {
    /// True when the routine must not be stored or run.
    pub fatal: bool,
    /// What is wrong.
    pub message: String,
}

/// Steps of a routine whose check is not a deterministic predicate.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Debt {
    /// Steps checked by a model.
    pub model_checked: usize,
    /// Steps with no check.
    pub unchecked: usize,
    /// All steps, across every route.
    pub total: usize,
}

/// A saved way to carry out a kind of request.
///
/// A routine stores intent, selectors and postconditions. It cannot store a
/// coordinate: no type in it has one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Routine {
    /// Identifier, for example `slack.dm`.
    pub id: RoutineId,
    /// Trigger templates with typed slots, for example
    /// `message {person} on slack`.
    pub triggers: Vec<String>,
    /// Utterances that look close and must not match, for example
    /// `read messages from {person}`.
    #[serde(default)]
    pub negatives: Vec<String>,
    /// Utterances that mean the opposite, for example `close slack` for
    /// `open slack`. At least one is expected.
    #[serde(default)]
    pub opposites: Vec<String>,
    /// Slot declarations by name.
    #[serde(default)]
    pub slots: BTreeMap<String, SlotSpec>,
    /// The goal state as predicate text: what is true when the routine is
    /// done. Amendment 2: it is evaluated before acting (a routine whose
    /// goal already holds does nothing) and it ends the time-to-done clock.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal: Option<String>,
    /// The verb frame the routine belongs to, by the frame's verb, for
    /// example `open` or `send`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verb: Option<String>,
    /// True when running it can be undone at no cost, so it may fire
    /// mid-sentence.
    pub reversible: bool,
    /// Ways to carry it out. Tried in ladder order, not list order.
    pub routes: Vec<Route>,
    /// Run counters.
    #[serde(default)]
    pub stats: Stats,
    /// The app and versions it is valid for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_for: Option<ValidFor>,
    /// Where it came from.
    #[serde(default)]
    pub source: Source,
    /// Whether it may act.
    #[serde(default)]
    pub status: Status,
    /// Tier 2 confidence thresholds.
    #[serde(default)]
    pub thresholds: Thresholds,
    /// Progress towards `active`.
    #[serde(default)]
    pub promotion: Promotion,
}

impl Routine {
    /// Routes sorted fastest rung first. Ties keep list order.
    pub fn routes_by_rung(&self) -> Vec<&Route> {
        let mut routes: Vec<&Route> = self.routes.iter().collect();
        routes.sort_by_key(|r| r.rung());
        routes
    }

    /// The key of route `index` in [`Stats::routes`]: its kind and its
    /// position among the routes of that kind, for example `ui#1`. It stays
    /// the same when a route of another kind is added.
    pub fn route_key(&self, index: usize) -> Option<String> {
        let kind = |r: &Route| match r {
            Route::Api { .. } => "api",
            Route::Link { .. } => "link",
            Route::Ui { .. } => "ui",
        };
        let route = self.routes.get(index)?;
        let nth = self.routes[..index]
            .iter()
            .filter(|r| kind(r) == kind(route))
            .count();
        Some(format!("{}#{nth}", kind(route)))
    }

    /// Route indexes in the order to try them: routes with a proven
    /// time-to-done first, fastest first, then the rest in ladder order.
    /// The ladder is the default order only (amendment 2).
    pub fn routes_by_time_to_done(&self) -> Vec<usize> {
        let proven = |i: usize| {
            self.route_key(i)
                .and_then(|k| self.stats.routes.get(&k))
                .and_then(RouteStats::proven_ms)
        };
        let mut order: Vec<usize> = (0..self.routes.len()).collect();
        order.sort_by_key(|&i| match proven(i) {
            Some(ms) => (0, ms, self.routes[i].rung()),
            None => (1, 0, self.routes[i].rung()),
        });
        order
    }

    /// The goal as a predicate, when the routine declares one.
    pub fn goal_predicate(&self) -> Option<Result<Predicate, ParseError>> {
        self.goal.as_deref().map(str::parse)
    }

    /// Counts the steps that are not checked by a deterministic predicate.
    pub fn debt(&self) -> Debt {
        let mut debt = Debt::default();
        for step in self.routes.iter().flat_map(Route::steps) {
            debt.total += 1;
            match step.check_kind() {
                CheckKind::Predicate => {}
                CheckKind::Model => debt.model_checked += 1,
                CheckKind::Unchecked => debt.unchecked += 1,
            }
        }
        debt
    }

    /// Checks the routine against the rules of the schema.
    ///
    /// Fatal issues: no trigger, no route, a malformed template, predicate or
    /// key chord, a placeholder with no slot declaration, thresholds out of
    /// order, a routine marked reversible that has a step with a declared
    /// risk (it would fire mid-sentence), and a learned or community routine
    /// that is active without having earned promotion. Non-fatal issues: no negative
    /// example, no opposite.
    ///
    /// A routine from outside the process is untrusted. Validation does not
    /// make its `status`, `stats` or `promotion` true: whoever imports one
    /// sets those itself.
    pub fn validate(&self) -> Vec<ValidationIssue> {
        let mut issues = Vec::new();
        let mut fatal = |message: String| {
            issues.push(ValidationIssue {
                fatal: true,
                message,
            })
        };

        if self.id.as_str().trim().is_empty() {
            fatal("id is empty".into());
        }
        if self.triggers.is_empty() {
            fatal("no trigger".into());
        }
        if self.routes.is_empty() {
            fatal("no route".into());
        }
        let t = self.thresholds;
        if !(0.0..=1.0).contains(&t.escalate)
            || !(0.0..=1.0).contains(&t.accept)
            || t.escalate > t.accept
        {
            fatal(format!(
                "thresholds out of order: escalate {} accept {}",
                t.escalate, t.accept
            ));
        }

        let mut check_template = |what: &str, text: &str| match placeholders(text) {
            Err(e) => fatal(format!("{what}: {e}")),
            Ok(names) => {
                for name in names.iter().filter(|n| !self.slots.contains_key(*n)) {
                    fatal(format!("{what}: slot {name:?} is not declared"));
                }
            }
        };
        for text in self
            .triggers
            .iter()
            .chain(&self.negatives)
            .chain(&self.opposites)
        {
            check_template("trigger", text);
        }
        if let Some(goal) = &self.goal {
            check_template("goal", goal);
        }
        let steps: Vec<Step> = self.routes.iter().flat_map(Route::steps).collect();
        for step in &steps {
            for text in step.action.templates() {
                check_template("step", text);
            }
            if let Some(expect) = &step.expect {
                check_template("expect", expect);
            }
        }
        for step in &steps {
            if let Err(e) = step.predicate() {
                fatal(format!("expect: {e}"));
            }
            if let StepAction::Press(chord) = &step.action {
                if let Err(e) = chord.parse::<crate::KeyChord>() {
                    fatal(format!("press: {e}"));
                }
            }
        }

        if let Some(Err(e)) = self.goal_predicate() {
            fatal(format!("goal: {e}"));
        }

        if self.reversible {
            if let Some(step) = steps.iter().find(|s| s.risk.is_some()) {
                fatal(format!(
                    "marked reversible but a step declares risk {:?}",
                    step.risk.as_deref().unwrap_or_default()
                ));
            }
        }
        // Only a routine shipped in an app map may be active without having
        // earned it. Whoever imports a file sets `source` from where the file
        // came from, never from what the file says.
        if self.status == Status::Active
            && self.source != Source::AppMap
            && !self.promotion.earned()
        {
            fatal("routine is active without having earned promotion".into());
        }

        if self.goal.is_none() {
            issues.push(ValidationIssue {
                fatal: false,
                message: "no goal".into(),
            });
        }
        for (list, name) in [
            (&self.negatives, "negative example"),
            (&self.opposites, "opposite"),
        ] {
            if list.is_empty() {
                issues.push(ValidationIssue {
                    fatal: false,
                    message: format!("no {name}"),
                });
            }
        }
        issues
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_proven_faster_route_goes_first_and_the_ladder_is_the_default() {
        let mut r: Routine = serde_json::from_str(
            r#"{"id":"open-dm","triggers":["open dm"],"reversible":true,
                "goal":"exists(role=Window)",
                "routes":[{"via":"link","open":"slack://x"},
                          {"via":"ui","steps":[{"press":"cmd+k"}]},
                          {"via":"ui","steps":[{"press":"cmd+t"}]}]}"#,
        )
        .unwrap();
        assert_eq!(r.route_key(0).as_deref(), Some("link#0"));
        assert_eq!(r.route_key(2).as_deref(), Some("ui#1"));
        assert_eq!(r.route_key(3), None);
        assert_eq!(r.routes_by_time_to_done(), vec![0, 1, 2]);
        assert!(r.validate().iter().all(|i| !i.fatal));

        let fast = RouteStats {
            runs: 3,
            ok: 3,
            done_p50_ms: Some(120),
        };
        r.stats.routes.insert("ui#1".into(), fast);
        assert_eq!(r.routes_by_time_to_done(), vec![2, 0, 1]);
        // Not proven yet: two successes do not reorder.
        r.stats
            .routes
            .insert("ui#1".into(), RouteStats { ok: 2, ..fast });
        assert_eq!(r.routes_by_time_to_done(), vec![0, 1, 2]);

        r.goal = Some("nonsense(".into());
        assert!(r
            .validate()
            .iter()
            .any(|i| i.fatal && i.message.starts_with("goal")));
        r.goal = None;
        assert!(r
            .validate()
            .iter()
            .any(|i| !i.fatal && i.message == "no goal"));
    }

    #[test]
    fn key_presses_that_type_a_character_are_redacted() {
        for chord in [
            "a",
            "shift+a",
            "space",
            "7",
            "alt+space",
            "alt+shift+e",
            "not a chord",
        ] {
            let press = StepAction::Press(chord.into());
            assert!(press.reveals_text(), "{chord}");
            assert_eq!(press.redacted(), StepAction::Press("<redacted>".into()));
        }
        for chord in ["return", "cmd+k", "ctrl+a", "tab", "escape", "cmd+alt+e"] {
            let press = StepAction::Press(chord.into());
            assert!(!press.reveals_text(), "{chord}");
            assert_eq!(press.redacted(), press);
        }
        assert!(StepAction::Type("x".into()).reveals_text());
        assert!(!StepAction::Open("https://example.com".into()).reveals_text());
    }
    use crate::{Missing, Resolve, SlotType};

    /// The routine from section 7.1 of the specification, as written there.
    const SPEC_YAML: &str = r#"
id: slack.dm
triggers:
  - "message {person} on slack"
  - "dm {person}"
  - "send a message to {person}"
negatives:
  - "don't message {person}"
  - "read messages from {person}"
slots:
  person: { type: Contact, app: slack, resolve: entity_cache }
  text:   { type: String, missing: ask }
reversible: false
routes:
  - via: api        # used when a Slack connection exists
    call: slack.chat.postMessage
  - via: link
    open: "slack://user?team={person.team_id}&id={person.user_id}"
    then:
      - { type: "{text}" }
      - { press: return, risk: send }
    expect: 'window.title contains {person.name}'
  - via: ui
    steps:
      - { press: cmd+k,        expect: 'focused(role=TextField)' }
      - { type: "{person}",    expect: 'list.count > 0' }
      - { choose: "{person}",  via: decide }
      - { press: return,       expect: 'window.title contains {person.name}' }
      - { type: "{text}" }
      - { press: return,       risk: send }
stats: { runs: 0, ok: 0, p50_ms: null }
valid_for: { app: slack, versions: "4.x" }
source: learned   # learned | app_map | community
status: shadow    # shadow | active | demoted
"#;

    fn spec_routine() -> Routine {
        serde_yaml_ng::from_str(SPEC_YAML).unwrap()
    }

    #[test]
    fn the_spec_routine_parses_as_written() {
        let r = spec_routine();
        assert_eq!(r.id.as_str(), "slack.dm");
        assert_eq!(r.triggers.len(), 3);
        assert!(!r.reversible);
        assert_eq!(r.status, Status::Shadow);
        assert_eq!(r.source, Source::Learned);
        let person = &r.slots["person"];
        assert_eq!(person.ty, SlotType::Contact);
        assert_eq!(person.resolve, Resolve::EntityCache);
        assert_eq!(r.slots["text"].missing, Missing::Ask);
        assert_eq!(r.slots["text"].resolve, Resolve::Literal);
        assert_eq!(
            r.valid_for.as_ref().unwrap().versions.as_deref(),
            Some("4.x")
        );

        assert!(
            matches!(&r.routes[0], Route::Api { call, .. } if call == "slack.chat.postMessage")
        );
        let link = r.routes[1].steps();
        assert_eq!(link.len(), 3);
        assert!(matches!(&link[0].action, StepAction::Open(u) if u.starts_with("slack://user")));
        assert_eq!(
            link[0].expect.as_deref(),
            Some("window.title contains {person.name}")
        );
        assert_eq!(link[2].risk.as_deref(), Some("send"));
        let ui = r.routes[2].steps();
        assert_eq!(ui.len(), 6);
        assert_eq!(ui[0].action, StepAction::Press("cmd+k".into()));
        assert_eq!(ui[2].via, Some(ChooseVia::Decide));
        assert_eq!(ui[2].action, StepAction::Choose("{person}".into()));
    }

    #[test]
    fn routes_sort_by_rung() {
        let r = spec_routine();
        let rungs: Vec<Rung> = r.routes_by_rung().iter().map(|r| r.rung()).collect();
        assert_eq!(rungs, vec![Rung::Api, Rung::Link, Rung::Keyboard]);
    }

    #[test]
    fn yaml_and_json_round_trip() {
        let r = spec_routine();
        let yaml = serde_yaml_ng::to_string(&r).unwrap();
        assert_eq!(serde_yaml_ng::from_str::<Routine>(&yaml).unwrap(), r);
        let json = serde_json::to_string(&r).unwrap();
        assert_eq!(serde_json::from_str::<Routine>(&json).unwrap(), r);
    }

    #[test]
    fn the_spec_routine_is_valid_but_lacks_an_opposite() {
        let issues = spec_routine().validate();
        assert!(issues.iter().all(|i| !i.fatal), "{issues:?}");
        // The routine in the specification predates goals (amendment 2).
        let messages: Vec<&str> = issues.iter().map(|i| i.message.as_str()).collect();
        assert_eq!(messages, ["no goal", "no opposite"]);
    }

    #[test]
    fn debt_counts_steps_without_a_predicate() {
        let debt = spec_routine().debt();
        assert_eq!(debt.total, 10);
        assert_eq!(debt.model_checked, 0);
        // api call, two typed texts and two returns in each UI route, one choose.
        assert_eq!(debt.unchecked, 6);
    }

    #[test]
    fn validation_catches_fatal_problems() {
        let mut r = spec_routine();
        r.triggers.push("call {stranger}".into());
        r.routes.push(Route::Ui {
            steps: vec![
                Step::new(StepAction::Press("hyper+x".into())),
                Step::new(StepAction::Type("x".into())).expecting("not a predicate"),
            ],
        });
        r.thresholds = Thresholds {
            accept: 0.4,
            escalate: 0.6,
        };
        let fatal: Vec<String> = r
            .validate()
            .into_iter()
            .filter(|i| i.fatal)
            .map(|i| i.message)
            .collect();
        assert_eq!(fatal.len(), 4, "{fatal:?}");
        assert!(fatal.iter().any(|m| m.contains("stranger")));
        assert!(fatal.iter().any(|m| m.contains("hyper")));
        assert!(fatal.iter().any(|m| m.contains("unknown predicate")));
        assert!(fatal.iter().any(|m| m.contains("thresholds")));
    }

    #[test]
    fn a_reversible_routine_cannot_hold_a_risky_step() {
        let mut r = spec_routine();
        r.reversible = true;
        assert!(r
            .validate()
            .iter()
            .any(|i| i.fatal && i.message.contains("reversible")));
    }

    #[test]
    fn a_learned_routine_cannot_be_active_unearned() {
        let mut r = spec_routine();
        r.status = Status::Active;
        assert!(r
            .validate()
            .iter()
            .any(|i| i.fatal && i.message.contains("earned")));
        r.promotion = Promotion {
            replay_ok: true,
            clean_runs: 2,
            learned_from: None,
        };
        assert!(r.validate().iter().all(|i| !i.fatal));
        r.promotion = Promotion::default();
        r.source = Source::Community;
        assert!(r
            .validate()
            .iter()
            .any(|i| i.fatal && i.message.contains("earned")));
        r.source = Source::AppMap;
        assert!(r.validate().iter().all(|i| !i.fatal));
    }

    #[test]
    fn redaction_hides_written_text_only() {
        assert_eq!(
            StepAction::Type("hunter2".into()).redacted(),
            StepAction::Type("<redacted>".into())
        );
        let press = StepAction::Press("return".into());
        assert_eq!(press.redacted(), press);
        assert!(StepAction::Type(String::new()).writes_text() && !press.writes_text());
    }

    #[test]
    fn step_actions_cover_every_rung_and_render() {
        let slots = crate::SlotValues::from([(
            "name".to_owned(),
            crate::SlotValue::Text("Send".to_owned()),
        )]);
        let press = StepAction::AxPress(Selector::role("Button").with_title("{name}"));
        assert_eq!(press.rung(), Rung::Ax);
        assert_eq!(
            press.render(&slots).unwrap(),
            StepAction::AxPress(Selector::role("Button").with_title("Send"))
        );
        assert_eq!(StepAction::Click(Selector::default()).rung(), Rung::Pixel);
        assert_eq!(StepAction::Launch("slack".into()).rung(), Rung::Link);
        let json = serde_json::to_string(&Step::new(press).with_risk("send")).unwrap();
        assert_eq!(
            json,
            r#"{"ax_press":{"role":"Button","title":"{name}"},"risk":"send"}"#
        );
    }

    #[test]
    fn promotion_needs_a_replay_and_two_clean_runs() {
        let mut p = Promotion {
            replay_ok: false,
            clean_runs: 5,
            learned_from: None,
        };
        assert!(!p.earned());
        p.replay_ok = true;
        p.clean_runs = 1;
        assert!(!p.earned());
        p.clean_runs = 2;
        assert!(p.earned());
    }

    #[test]
    fn learned_from_round_trips_and_old_bodies_still_load() {
        let print = SlotFingerprint {
            slots: BTreeMap::from([
                ("contact".to_owned(), SlotKey::Entity(u64::MAX)),
                ("text".to_owned(), SlotKey::Words(7)),
                ("other".to_owned(), SlotKey::Unknown),
            ]),
        };
        let p = Promotion {
            replay_ok: true,
            clean_runs: 1,
            learned_from: Some(print.clone()),
        };
        let json = serde_json::to_string(&p).unwrap();
        assert!(json.contains(r#""contact":{"entity":18446744073709551615}"#));
        assert_eq!(serde_json::from_str::<Promotion>(&json).unwrap(), p);
        // Bodies written before the fingerprint was kept.
        for old in [
            r#"{"replay_ok":true,"clean_runs":1}"#,
            r#"{"replay_ok":true,"clean_runs":1,"learned_from":null}"#,
            r#"{"replay_ok":true,"clean_runs":1,"learned_from":12345}"#,
        ] {
            let p: Promotion = serde_json::from_str(old).unwrap();
            assert_eq!((p.replay_ok, p.clean_runs, p.learned_from), (true, 1, None));
        }
        assert!(serde_json::from_str::<Promotion>("{}").unwrap() == Promotion::default());
    }

    #[test]
    fn pointer_gestures_read_from_yaml_with_their_defaults() {
        let steps: Vec<Step> = serde_yaml_ng::from_str(
            r#"
- pointer_click: { target: { title: "{name}" }, button: right }
- pointer_click: { target: { identifier: file }, count: 2 }
- pointer_click: { target: { identifier: key }, hold_ms: 800 }
- drag: { from: { title: a.txt }, to: { title: Archive }, to_at: [0.5, 0.25] }
- stroke: { target: { role: Canvas }, points: [[0.1, 0.1], [0.9, 0.9]] }
"#,
        )
        .unwrap();
        let StepAction::PointerClick {
            button,
            count,
            hold_ms,
            ..
        } = &steps[0].action
        else {
            panic!("{:?}", steps[0]);
        };
        assert_eq!((*button, *count, *hold_ms), (MouseButton::Right, 1, 0));
        assert!(matches!(
            steps[1].action,
            StepAction::PointerClick {
                button: MouseButton::Left,
                count: 2,
                ..
            }
        ));
        let StepAction::Drag { from_at, to_at, .. } = &steps[3].action else {
            panic!("{:?}", steps[3]);
        };
        assert_eq!(*from_at, None);
        assert_eq!(*to_at, FramePoint::new(0.5, 0.25));
        assert_eq!(steps[3].action.selectors().len(), 2);
        for s in &steps {
            assert!(s.action.is_pointer_gesture());
            assert_eq!(s.action.rung(), Rung::Pixel);
            let yaml = serde_yaml_ng::to_string(s).unwrap();
            assert_eq!(&serde_yaml_ng::from_str::<Step>(&yaml).unwrap(), s);
        }
        // Defaults are left out when saved.
        let json = serde_json::to_string(&steps[1]).unwrap();
        assert!(
            !json.contains("button") && !json.contains("hold_ms"),
            "{json}"
        );
        // A slot in a gesture's selector is a template and renders.
        assert_eq!(steps[0].action.templates(), vec!["{name}"]);
        let mut slots = crate::SlotValues::new();
        slots.insert("name".into(), crate::SlotValue::Text("notes.txt".into()));
        let rendered = steps[0].action.render(&slots).unwrap();
        assert_eq!(rendered.selectors()[0].title.as_deref(), Some("notes.txt"));
        // A point outside the element is refused when read.
        assert!(serde_yaml_ng::from_str::<Step>(
            "stroke: { target: { role: Canvas }, points: [[1.5, 0.1]] }"
        )
        .is_err());
    }
}
