//! Checks every step from the model before it reaches the caller.
//!
//! Model output is untrusted. A step is handed over only when:
//!
//! - a `press` chord parses as a [`KeyChord`];
//! - an `expect` parses as a [`Predicate`] and renders against the step's
//!   slots (substitution after parsing, so a slot value cannot change the
//!   predicate's structure);
//! - every `{placeholder}` in the action is covered by the step's `slots`
//!   (checked by rendering the action with [`StepAction::render`]);
//! - an `open` URL, rendered with [`StepAction::render`] semantics (slot
//!   values percent-encoded, so they cannot change the scheme or the host),
//!   has a scheme on the allowlist: `http`, `https`, the schemes the target
//!   app's map lists, and the schemes the store records for the app's
//!   bundle. `file`, `javascript`, `data`, `vbscript`, `about` and `blob` are
//!   refused even when listed;
//! - no control character in typed text, call arguments, URLs, app names,
//!   choose labels or selector fields (`\n` alone is allowed in an
//!   `ax_set` value, for multi-line text areas; the executor decides by
//!   role), and no invisible direction or zero-width character in choose
//!   labels and selector titles (see [`is_invisible_format`]);
//! - a `call` name is one the app map lists, in a routine's API route or a
//!   `call` step. With no app map, no call is allowed;
//! - in strict mode ([`Validator::strict`], used by the step loop): the step
//!   has an `expect`, its `check` is absent or `predicate` (never `model` or
//!   `unchecked`), and a `choose` is never `via: decide`. No model decides
//!   whether a step worked or which item it lands on.
//!
//! The step's `risk` label is passed through untouched: it can only raise
//! risk downstream, at the gate. The step handed over is the step as the
//! model wrote it, placeholders included; the executor renders it.

use reflex_types::{
    Annotation, AppMap, CheckKind, ChooseVia, KeyChord, KeyError, PlanStep, Predicate, Route,
    Selector, SlotValue, SlotValues, StepAction, Store, TemplateError,
};
use std::collections::BTreeSet;
use std::sync::Arc;

/// Why a pointer gesture is refused when the pixel route is off.
pub const POINTER_OFF: &str = "pointer gestures (pointer_click, drag, stroke) are off for this \
     request: the pixel route is not on. Use ax_press, ax_set, keys or a URL";

/// Most points in one `stroke`.
pub const MAX_STROKE_POINTS: usize = 200;

/// Longest hold of a pointer gesture, in milliseconds.
pub const MAX_HOLD_MS: u32 = 5_000;

/// Bounds of a pointer gesture: a stroke has 2 to [`MAX_STROKE_POINTS`]
/// points (each already a fraction from 0 to 1 of the element's frame: a
/// point outside fails to parse), a click 1 to 3 clicks, a hold at most
/// [`MAX_HOLD_MS`], and a held click is a single click.
fn check_gesture(action: &StepAction) -> Result<(), Rejection> {
    let reject = |m: &str| Err(Rejection(m.to_owned()));
    match action {
        StepAction::Stroke { points, .. } => {
            if points.len() < 2 {
                return reject("stroke: at least two points");
            }
            if points.len() > MAX_STROKE_POINTS {
                return reject("stroke: at most 200 points");
            }
        }
        StepAction::PointerClick { count, hold_ms, .. } => {
            if !(1..=3).contains(count) {
                return reject("pointer_click: count is 1, 2 or 3");
            }
            if *hold_ms > MAX_HOLD_MS {
                return reject("pointer_click: hold_ms is at most 5000");
            }
            if *hold_ms > 0 && *count != 1 {
                return reject("pointer_click: a held click is a single click");
            }
        }
        StepAction::Drag { hold_ms, .. } if *hold_ms > MAX_HOLD_MS => {
            return reject("drag: hold_ms is at most 5000");
        }
        _ => {}
    }
    Ok(())
}

/// Schemes never allowed in an `open` step, whatever a map or store says.
pub const DENIED_SCHEMES: &[&str] = &["file", "javascript", "data", "vbscript", "about", "blob"];

/// Schemes always allowed in an `open` step.
pub const WEB_SCHEMES: &[&str] = &["http", "https"];

/// Why a step or annotation was refused.
///
/// The text names the rule, slot names and code points, never text the
/// model wrote into a field, so it is safe both to send back to the model
/// and to log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rejection(pub String);

impl std::fmt::Display for Rejection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// What a step is checked against for one request.
#[derive(Clone, Default)]
pub struct Validator {
    schemes: BTreeSet<String>,
    calls: BTreeSet<String>,
    bundle: Option<String>,
    store: Option<Arc<dyn Store>>,
    strict: bool,
    pointer: bool,
}

impl std::fmt::Debug for Validator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Validator")
            .field("schemes", &self.schemes)
            .field("calls", &self.calls)
            .field("bundle", &self.bundle)
            .field("store", &self.store.is_some())
            .field("strict", &self.strict)
            .field("pointer", &self.pointer)
            .finish()
    }
}

/// The step's slot values as plain text values.
pub fn slot_values(step: &PlanStep) -> SlotValues {
    step.slots
        .iter()
        .map(|(k, v)| (k.clone(), SlotValue::Text(v.clone())))
        .collect()
}

/// The lowercase scheme of a URL, when it has a syntactically valid one.
pub fn url_scheme(url: &str) -> Option<String> {
    let (scheme, _) = url.trim().split_once(':')?;
    let mut chars = scheme.chars();
    let first_ok = chars.next().is_some_and(|c| c.is_ascii_alphabetic());
    let rest_ok = chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    (first_ok && rest_ok).then(|| scheme.to_ascii_lowercase())
}

fn call_names(map: &AppMap) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for routine in &map.routines {
        for route in &routine.routes {
            if let Route::Api { call, .. } = route {
                names.insert(call.clone());
            }
            for step in route.steps() {
                if let StepAction::Call { name, .. } = &step.action {
                    names.insert(name.clone());
                }
            }
        }
    }
    names
}

impl Validator {
    /// A validator for a request about the app this map describes, if any.
    /// `extra_schemes` are further URL schemes the caller allows for the
    /// target app; denied schemes are dropped from them.
    pub fn new(map: Option<&AppMap>, extra_schemes: &[String]) -> Self {
        let mut schemes: BTreeSet<String> = WEB_SCHEMES.iter().map(|s| s.to_string()).collect();
        let mut calls = BTreeSet::new();
        let mut bundle = None;
        if let Some(map) = map {
            schemes.extend(map.url_schemes.iter().map(|s| s.to_ascii_lowercase()));
            calls = call_names(map);
            bundle = Some(map.bundle_id.clone());
        }
        schemes.extend(extra_schemes.iter().map(|s| s.to_ascii_lowercase()));
        schemes.retain(|s| !DENIED_SCHEMES.contains(&s.as_str()));
        Validator {
            schemes,
            calls,
            bundle,
            store: None,
            strict: false,
            pointer: false,
        }
    }

    /// Strict mode: every step must carry a deterministic `expect`, its
    /// `check` must be the predicate (a `model` or `unchecked` check is
    /// refused), and `choose` may not use the decision model. So only the
    /// model-free checker decides whether a step worked.
    pub fn strict(mut self, on: bool) -> Self {
        self.strict = on;
        self
    }

    /// Accepts the pointer gestures `pointer_click`, `drag` and `stroke`:
    /// only when the pixel route is on for this request. Off by default:
    /// every such step is refused.
    pub fn pointer(mut self, on: bool) -> Self {
        self.pointer = on;
        self
    }

    /// Also allows a scheme when the store records it for the target app's
    /// bundle (from the app map). Has no effect without an app map.
    pub fn with_store(mut self, store: Arc<dyn Store>) -> Self {
        self.store = Some(store);
        self
    }

    fn scheme_allowed(&self, scheme: &str) -> bool {
        if DENIED_SCHEMES.contains(&scheme) {
            return false;
        }
        if self.schemes.contains(scheme) {
            return true;
        }
        match (&self.store, &self.bundle) {
            (Some(store), Some(bundle)) => store
                .apps_for_scheme(scheme)
                .is_ok_and(|apps| apps.iter().any(|b| b == bundle)),
            _ => false,
        }
    }

    /// The schemes an `open` step may use, besides those the store adds.
    pub fn allowed_schemes(&self) -> impl Iterator<Item = &str> {
        self.schemes.iter().map(String::as_str)
    }

    /// The call names a `call` step may use.
    pub fn allowed_calls(&self) -> impl Iterator<Item = &str> {
        self.calls.iter().map(String::as_str)
    }

    /// Checks one step. `Ok` when it may be handed to the caller.
    ///
    /// The rules for text are checked on the action as rendered with the
    /// step's slots, so a slot value cannot bring in what a literal may not.
    pub fn step(&self, step: &PlanStep) -> Result<(), Rejection> {
        let reject = |m: String| Err(Rejection(m));
        let slots = slot_values(step);
        if self.strict {
            if step.expect.as_deref().is_none_or(|e| e.trim().is_empty()) {
                return reject(
                    "every step needs \"expect\": a predicate the checker evaluates; a step \
                     without one is not run"
                        .into(),
                );
            }
            if matches!(step.check, Some(CheckKind::Model | CheckKind::Unchecked)) {
                return reject(
                    "\"check\" must be the predicate in \"expect\": no model decides whether \
                     a step worked"
                        .into(),
                );
            }
            if step.via == Some(ChooseVia::Decide) {
                return reject(
                    "choose \"via\": \"decide\" is not allowed: write the exact label".into(),
                );
            }
        }
        if step.action.is_pointer_gesture() {
            if !self.pointer {
                return reject(POINTER_OFF.into());
            }
            check_gesture(&step.action)?;
        }
        if let StepAction::Press(chord) = &step.action {
            if let Err(e) = chord.parse::<KeyChord>() {
                return reject(format!("press: {}", key_error_kind(&e)));
            }
        }
        if let Some(expect) = &step.expect {
            let predicate = match expect.parse::<Predicate>() {
                Ok(p) => p,
                Err(e) => {
                    return reject(format!(
                        "expect does not parse: {}{}",
                        e.message,
                        predicate_hint(&e.message)
                    ))
                }
            };
            if let Err(e) = predicate.render(&slots) {
                return reject(format!(
                    "expect does not render with the step's slots: {}",
                    template_error_kind(&e)
                ));
            }
        }
        let rendered = match step.action.render(&slots) {
            Ok(a) => a,
            Err(e) => {
                return reject(format!(
                    "action does not render with the step's slots: {}",
                    template_error_kind(&e)
                ))
            }
        };
        check_text(&rendered)?;
        match &rendered {
            StepAction::Open(url) => match url_scheme(url) {
                None => return reject("open: the URL has no scheme".into()),
                Some(s) if !self.scheme_allowed(&s) => {
                    return reject(format!("open: scheme {s:?} is not allowed for this app"));
                }
                Some(_) => {}
            },
            StepAction::Call { name, args } if GLOBAL_CALLS.contains(&name.as_str()) => {
                check_global_call(name, args)?;
            }
            StepAction::Call { name, .. } if !self.calls.contains(name) => {
                return reject(format!(
                    "call: {name:?} is not a call the app map lists, nor one of the window \
                     and menu calls"
                ));
            }
            StepAction::AxPress(s)
            | StepAction::AxFocus(s)
            | StepAction::Click(s)
            | StepAction::AxSet { target: s, .. }
                if s.is_empty() =>
            {
                return reject("the target selector is empty".into());
            }
            a if a.is_pointer_gesture() && a.selectors().iter().any(|s| s.is_empty()) => {
                return reject("the target selector is empty".into());
            }
            _ => {}
        }
        Ok(())
    }

    /// Checks one annotation: its selector must address something.
    pub fn annotation(&self, annotation: &Annotation) -> Result<(), Rejection> {
        if annotation.target.is_empty() {
            return Err(Rejection("annotate: the target selector is empty".into()));
        }
        check_selector("annotate target", &annotation.target)?;
        if let Some(text) = &annotation.text {
            if let Some(c) = text.chars().find(|c| c.is_control() && *c != '\n') {
                return Err(control_rejection("annotate text", c, ""));
            }
        }
        Ok(())
    }
}

/// Invisible direction and zero-width format characters: they can make a
/// label read differently from what the safety gate's word list sees.
///
/// The gate's normalization (`reflex-gate`, `is_invisible`) already strips
/// all of these before matching. The validator refuses them anyway, so such
/// a label never reaches the gate, the executor or a trace.
pub fn is_invisible_format(c: char) -> bool {
    matches!(
        c,
        '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{200B}'..='\u{200F}' | '\u{FEFF}'
    )
}

/// The rejection for a forbidden character. Names the character by code
/// point only, never the text around it, so the message is safe to log.
fn control_rejection(what: &str, c: char, hint: &str) -> Rejection {
    Rejection(format!(
        "{what} contains the control or format character U+{:04X}{hint}",
        u32::from(c)
    ))
}

const RETURN_HINT: &str =
    "; press return (or tab, escape) as a separate step with {\"press\": \"return\"}";

fn no_control(what: &str, text: &str) -> Result<(), Rejection> {
    match text.chars().find(|c| c.is_control()) {
        Some(c) => Err(control_rejection(what, c, "")),
        None => Ok(()),
    }
}

fn no_control_or_invisible(what: &str, text: &str) -> Result<(), Rejection> {
    match text
        .chars()
        .find(|c| c.is_control() || is_invisible_format(*c))
    {
        Some(c) => Err(control_rejection(what, c, "")),
        None => Ok(()),
    }
}

fn check_selector(what: &str, s: &Selector) -> Result<(), Rejection> {
    for field in [&s.title, &s.title_contains].into_iter().flatten() {
        no_control_or_invisible(&format!("{what} title"), field)?;
    }
    for field in [&s.role, &s.identifier].into_iter().flatten() {
        no_control(&format!("{what} field"), field)?;
    }
    Ok(())
}

/// Text rules on a rendered action:
///
/// - `type`: no control character at all (a newline would submit a form
///   without a `return` press reaching the gate);
/// - `ax_set` value: no control character except `\n`, which the executor
///   allows only in a multi-line text area, deciding by role;
/// - `choose` labels and selector titles: no control character and no
///   invisible direction or zero-width character;
/// - selector roles and identifiers, `open` URLs, `launch` and `quit` names,
///   call names and call arguments: no control character.
fn check_text(action: &StepAction) -> Result<(), Rejection> {
    match action {
        StepAction::Type(text) => match text.chars().find(|c| c.is_control()) {
            Some(c) => Err(control_rejection("type text", c, RETURN_HINT)),
            None => Ok(()),
        },
        StepAction::AxSet { target, value } => {
            check_selector("ax_set target", target)?;
            match value.chars().find(|c| c.is_control() && *c != '\n') {
                Some(c) => Err(control_rejection("ax_set value", c, RETURN_HINT)),
                None => Ok(()),
            }
        }
        StepAction::Choose(label) => no_control_or_invisible("choose label", label),
        StepAction::AxPress(s) | StepAction::AxFocus(s) | StepAction::Click(s) => {
            check_selector("target", s)
        }
        StepAction::PointerClick { .. } | StepAction::Drag { .. } | StepAction::Stroke { .. } => {
            action
                .selectors()
                .into_iter()
                .try_for_each(|s| check_selector("target", s))
        }
        StepAction::Open(url) => no_control("open URL", url),
        StepAction::Launch(name) => no_control("launch name", name),
        StepAction::Quit(name) => no_control("quit name", name),
        StepAction::Call { name, args } => {
            no_control("call name", name)?;
            for (k, v) in args {
                no_control("call argument name", k)?;
                no_control("call argument", v)?;
            }
            Ok(())
        }
        StepAction::Press(_) | StepAction::Scroll { .. } => Ok(()),
    }
}

/// A key-chord error without the chord text: an unparsable chord may be a
/// typed character.
fn key_error_kind(e: &KeyError) -> &'static str {
    match e {
        KeyError::MissingKey(_) => "the chord has no key",
        KeyError::UnknownModifier(_) => {
            "unknown modifier (use cmd, ctrl, alt, shift)"
        }
        KeyError::UnknownKey(_) => {
            "unknown key (use return, tab, space, escape, delete, up, down, left, right, home, end, pageup, pagedown, f1-f12 or one character)"
        }
    }
}

/// A template error without the template text, which may hold typed text.
/// Slot and field names are kept: they are names, not values.
fn template_error_kind(e: &TemplateError) -> String {
    match e {
        TemplateError::Unbalanced(_) => {
            "unbalanced brace (write a literal brace as {{ or }})".into()
        }
        TemplateError::BadPlaceholder(_) => "bad placeholder (letters, digits, _ and one .)".into(),
        TemplateError::MissingSlot(name) => format!("no value for slot {name:?}"),
        TemplateError::MissingField { slot, field } => {
            format!("slot {slot:?} has no field {field:?}")
        }
        TemplateError::EmptyOperand(_) => "a text operand is empty".into(),
        TemplateError::UnsafeUrl(name) => {
            format!("slot {name:?} would change the URL's scheme or host, or is not an http(s) URL")
        }
    }
}

/// A fixed hint for the predicate mistakes models make most: selectors
/// written as in an action (`identifier`, `title_contains`, a bare role) or
/// with `:`. Empty for other errors.
pub(crate) fn predicate_hint(message: &str) -> &'static str {
    if message.contains("expected contains") {
        return " (text comparisons are contains, ==, equals and starts_with; there is no \
                ends_with: use contains)";
    }
    if message.contains("trailing text") {
        return " (a predicate is one expression: negate with !(...), join with && or ||; \
                never compare it with == true or == false)";
    }
    if message.contains("expected \"=\"") || message.contains("unknown selector key") {
        " (a predicate selector is key=value pairs joined by commas, keys role, title, id, \
         index, or title~= for part of a title: exists(role=Button, title=\"Bold\"); not \
         identifier= or title_contains= as in an action. An identifier is copied exactly from \
         the tree: #ListView is id=ListView, never id=\"list view\")"
    } else {
        ""
    }
}

/// Opens the context menu of the element its arguments name (a selector:
/// `role`, `title`, `title_contains`, `identifier`, `index`): the
/// accessibility route to a right-click menu. The item is then pressed with
/// an ordinary `ax_press`, gated on its label. The executor's
/// `reflex_act::system::ELEMENT_SHOW_MENU`.
pub const SHOW_MENU_CALL: &str = "element.show_menu";

/// The window calls a plan may use in any allowed app, with no argument:
/// each acts on the window of the app in front. Names as in
/// `reflex_act::system`.
pub const WINDOW_CALLS: &[&str] = &[
    "window.minimize",
    "window.full_screen",
    "window.left_half",
    "window.right_half",
    "window.top_half",
    "window.bottom_half",
    "window.maximize",
    "window.center",
    "window.new_by_menu",
];

/// Every call allowed whatever the app map lists: [`SHOW_MENU_CALL`] and
/// [`WINDOW_CALLS`].
pub const GLOBAL_CALLS: &[&str] = &[
    SHOW_MENU_CALL,
    "window.minimize",
    "window.full_screen",
    "window.left_half",
    "window.right_half",
    "window.top_half",
    "window.bottom_half",
    "window.maximize",
    "window.center",
    "window.new_by_menu",
];

/// The arguments of a global call: none for a window call; a selector for
/// [`SHOW_MENU_CALL`], naming its element by role, title, title_contains or
/// identifier, never by position. A role alone is enough here (the
/// executor opens the menu of the first such element, as a right click on
/// "the text area" would); a press still needs more than a role.
fn check_global_call(
    name: &str,
    args: &std::collections::BTreeMap<String, String>,
) -> Result<(), Rejection> {
    let reject = |m: String| Err(Rejection(m));
    if name != SHOW_MENU_CALL {
        if !args.is_empty() {
            return reject(format!("call: {name} takes no arguments"));
        }
        return Ok(());
    }
    for (k, v) in args {
        match k.as_str() {
            "role" | "title" | "title_contains" | "identifier" => {}
            "index" if v.trim().parse::<usize>().is_ok() => {}
            "index" => return reject(format!("call: {name}: index must be a number")),
            _ => {
                return reject(format!(
                    "call: {name} takes a selector: role, title, title_contains, identifier, \
                     index"
                ))
            }
        }
    }
    let names = ["role", "title", "title_contains", "identifier"]
        .iter()
        .any(|k| args.get(*k).is_some_and(|v| !v.trim().is_empty()));
    if !names {
        return reject(format!(
            "call: {name} needs a role, title, title_contains or identifier"
        ));
    }
    Ok(())
}
