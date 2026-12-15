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
//! - a `call` name is one the app map lists, in a routine's API route or a
//!   `call` step. With no app map, no call is allowed.
//!
//! The step's `risk` label is passed through untouched: it can only raise
//! risk downstream, at the gate. The step handed over is the step as the
//! model wrote it, placeholders included; the executor renders it.

use reflex_types::{
    Annotation, AppMap, KeyChord, PlanStep, Predicate, Route, SlotValue, SlotValues, StepAction,
    Store,
};
use std::collections::BTreeSet;
use std::sync::Arc;

/// Schemes never allowed in an `open` step, whatever a map or store says.
pub const DENIED_SCHEMES: &[&str] = &["file", "javascript", "data", "vbscript", "about", "blob"];

/// Schemes always allowed in an `open` step.
pub const WEB_SCHEMES: &[&str] = &["http", "https"];

/// Why a step or annotation was refused. The text is safe to send back to
/// the model and holds no secret.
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
}

impl std::fmt::Debug for Validator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Validator")
            .field("schemes", &self.schemes)
            .field("calls", &self.calls)
            .field("bundle", &self.bundle)
            .field("store", &self.store.is_some())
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
        }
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
    pub fn step(&self, step: &PlanStep) -> Result<(), Rejection> {
        let reject = |m: String| Err(Rejection(m));
        let slots = slot_values(step);
        if let StepAction::Press(chord) = &step.action {
            if let Err(e) = chord.parse::<KeyChord>() {
                return reject(format!("press: {e}"));
            }
        }
        if let Some(expect) = &step.expect {
            let predicate = match expect.parse::<Predicate>() {
                Ok(p) => p,
                Err(e) => return reject(format!("expect does not parse: {}", e.message)),
            };
            if let Err(e) = predicate.render(&slots) {
                return reject(format!("expect does not render with the step's slots: {e}"));
            }
        }
        let rendered = match step.action.render(&slots) {
            Ok(a) => a,
            Err(e) => return reject(format!("action does not render with the step's slots: {e}")),
        };
        match &rendered {
            StepAction::Open(url) => match url_scheme(url) {
                None => return reject("open: the URL has no scheme".into()),
                Some(s) if !self.scheme_allowed(&s) => {
                    return reject(format!("open: scheme {s:?} is not allowed for this app"));
                }
                Some(_) => {}
            },
            StepAction::Call { name, .. } if !self.calls.contains(name) => {
                return reject(format!("call: {name:?} is not a call the app map lists"));
            }
            StepAction::AxPress(s)
            | StepAction::AxFocus(s)
            | StepAction::Click(s)
            | StepAction::AxSet { target: s, .. }
                if s.is_empty() =>
            {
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
        Ok(())
    }
}
