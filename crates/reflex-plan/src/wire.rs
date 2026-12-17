//! The line format between the model and the planner.
//!
//! The model writes newline-delimited JSON: one object per line, and one
//! event per object. There are five kinds of line, told apart by their keys:
//!
//! ```text
//! {"goal": "focused(id=search)"}
//! {"action": {"press": "cmd+k"}, "slots": {}, "expect": "focused(role=TextField)", "risk": null}
//! {"reply": "Opening the search field."}
//! {"annotate": {"kind": "circle", "target": {"identifier": "search"}, "text": "Search"}}
//! {"done": true}
//! ```
//!
//! - A **step** line is a [`PlanStep`] as JSON: it has an `action` key, and
//!   may have `slots`, `expect`, `risk`, `via` and `check`. No other key is
//!   accepted.
//! - A **reply** line has exactly one key, `reply`, holding text for the
//!   overlay.
//! - An **annotate** line has exactly one key, `annotate`, holding an
//!   [`Annotation`].
//! - A **goal** line, `{"goal": PREDICATE}`, declares the predicate that is
//!   true once the whole request is done. Literal values only, no `{slot}`.
//!   The planner checks it itself, on a fresh tree, with the model-free
//!   evaluator; the model never decides that the request succeeded.
//! - A **done** line, `{"done": true}`, says the model has nothing more to
//!   write. With a goal, the request ends only when the goal holds.
//!
//! The flat step line is the simplest shape a model emits reliably: it is
//! the step itself, with no wrapper. [`line_schema`] is the JSON Schema of
//! one line, for providers that can constrain output.

use reflex_types::{Annotation, CheckKind, ChooseVia, PlanStep, StepAction};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use thiserror::Error;

/// One parsed line of model output.
#[derive(Debug, Clone, PartialEq)]
pub enum WireLine {
    /// An action. Not yet validated: see [`crate::Validator`].
    Step(PlanStep),
    /// Text for the overlay.
    Reply(String),
    /// Something for the overlay to draw.
    Annotate(Annotation),
    /// The model says it has nothing more to write.
    Done,
    /// The goal predicate of the request, as written. Not yet parsed: the
    /// planner parses it and refuses one it cannot evaluate.
    Goal(String),
    /// A request for a closer look at a region of the screen, as fractions
    /// of the frame. Honoured only where frames may be sent (see
    /// `PlannerConfig::allow_frames`); refused with a fixed message
    /// otherwise.
    Zoom(crate::frames::ZoomRegion),
}

/// A line of model output could not be used.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum LineError {
    /// The line is longer than the limit. Its bytes were discarded.
    #[error("line longer than {limit} bytes")]
    TooLong {
        /// The limit, in bytes.
        limit: usize,
    },
    /// The line is not valid UTF-8.
    #[error("line is not valid UTF-8")]
    NotUtf8,
    /// The line is not one JSON object.
    #[error("line is not a JSON object: {0}")]
    Json(String),
    /// The object is JSON but not one of the four line kinds.
    #[error("line has the wrong shape: {0}")]
    Shape(String),
    /// More step lines than allowed for one request. Fatal for the request.
    #[error("more than {limit} steps in one request")]
    TooManySteps {
        /// The limit.
        limit: usize,
    },
}

impl LineError {
    /// The error without any text copied from the line, safe to log or to
    /// keep in stats. [`LineError`]'s `Display` may quote the line (serde
    /// detail) and is meant only for the model.
    pub fn safe_message(&self) -> String {
        match self {
            LineError::Json(_) => "line is not a JSON object".into(),
            LineError::Shape(_) => {
                "line has the wrong shape (not a valid step, goal, reply, annotate or done line)"
                    .into()
            }
            other => other.to_string(),
        }
    }
}

/// Longest error detail kept, so a hostile line cannot grow an error
/// message without limit.
const MAX_DETAIL: usize = 200;

fn detail(text: impl std::fmt::Display) -> String {
    let s = text.to_string();
    if s.len() <= MAX_DETAIL {
        return s;
    }
    let mut end = MAX_DETAIL;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}...", &s[..end])
}

/// A step line. Mirrors [`PlanStep`] and refuses unknown keys, so a typo in
/// a key is an error the model hears about, not a silently dropped field.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireStep {
    action: StepAction,
    #[serde(default)]
    slots: BTreeMap<String, String>,
    #[serde(default)]
    expect: Option<String>,
    #[serde(default)]
    risk: Option<String>,
    #[serde(default)]
    via: Option<ChooseVia>,
    #[serde(default)]
    check: Option<CheckKind>,
}

/// Parses one complete line, without its newline.
///
/// Blank lines are not lines: the caller skips them (see
/// [`crate::LineParser`]).
pub fn parse_line(line: &str) -> Result<WireLine, LineError> {
    let value: Value = serde_json::from_str(line).map_err(|e| LineError::Json(detail(e)))?;
    let Value::Object(map) = value else {
        return Err(LineError::Json("expected an object".into()));
    };
    if map.contains_key("action") {
        let step: WireStep = serde_json::from_value(Value::Object(map))
            .map_err(|e| LineError::Shape(detail(format!("step: {e}"))))?;
        return Ok(WireLine::Step(PlanStep {
            action: step.action,
            slots: step.slots,
            expect: step.expect,
            risk: step.risk,
            via: step.via,
            check: step.check,
        }));
    }
    if map.len() != 1 {
        let keys: Vec<&str> = map.keys().map(String::as_str).collect();
        return Err(LineError::Shape(detail(format!(
            "expected one of action, goal, reply, annotate, zoom, done; got keys {keys:?}"
        ))));
    }
    let Some((key, value)) = map.into_iter().next() else {
        return Err(LineError::Shape("empty object".into()));
    };
    match key.as_str() {
        "reply" => match value {
            Value::String(s) => Ok(WireLine::Reply(s)),
            _ => Err(LineError::Shape("reply must be a string".into())),
        },
        "annotate" => serde_json::from_value::<Annotation>(value)
            .map(WireLine::Annotate)
            .map_err(|e| LineError::Shape(detail(format!("annotate: {e}")))),
        "goal" => match value {
            Value::String(s) => Ok(WireLine::Goal(s)),
            _ => Err(LineError::Shape("goal must be a predicate string".into())),
        },
        "zoom" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Region {
                x: f64,
                y: f64,
                width: f64,
                height: f64,
            }
            serde_json::from_value::<Region>(value)
                .map(|r| {
                    WireLine::Zoom(crate::frames::ZoomRegion {
                        x: r.x,
                        y: r.y,
                        width: r.width,
                        height: r.height,
                    })
                })
                .map_err(|e| LineError::Shape(detail(format!("zoom: {e}"))))
        }
        "done" => match value {
            Value::Bool(true) => Ok(WireLine::Done),
            _ => Err(LineError::Shape("done must be true".into())),
        },
        other => Err(LineError::Shape(detail(format!("unknown key {other:?}")))),
    }
}

fn selector_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "role": {"type": "string"},
            "title": {"type": "string"},
            "title_contains": {"type": "string"},
            "identifier": {"type": "string"},
            "index": {"type": "integer", "minimum": 0}
        },
        "additionalProperties": false
    })
}

fn one_key(key: &str, value: Value) -> Value {
    json!({
        "type": "object",
        "properties": {key: value},
        "required": [key],
        "additionalProperties": false
    })
}

/// JSON Schema (draft 2020-12) of one output line.
///
/// Put into [`reflex_types::SessionConfig::json_schema`] so a provider that
/// can constrain output enforces it. A provider whose constrained mode needs
/// a narrower dialect (for example every property required) adapts it in
/// its own adapter. The planner validates every line whatever the provider
/// enforced: model output is untrusted.
pub fn line_schema() -> Value {
    let text = json!({"type": "string"});
    let sel = selector_schema();
    let action = json!({
        "oneOf": [
            one_key("call", json!({
                "type": "object",
                "properties": {
                    "name": {"type": "string"},
                    "args": {"type": "object", "additionalProperties": {"type": "string"}}
                },
                "required": ["name"],
                "additionalProperties": false
            })),
            one_key("open", text.clone()),
            one_key("launch", text.clone()),
            one_key("quit", text.clone()),
            one_key("ax_press", sel.clone()),
            one_key("ax_focus", sel.clone()),
            one_key("ax_set", json!({
                "type": "object",
                "properties": {"target": sel.clone(), "value": {"type": "string"}},
                "required": ["target", "value"],
                "additionalProperties": false
            })),
            one_key("press", text.clone()),
            one_key("type", text.clone()),
            one_key("choose", text.clone()),
            one_key("scroll", json!({
                "type": "object",
                "properties": {
                    "direction": {"enum": ["up", "down", "left", "right"]},
                    "amount": {"type": "integer", "minimum": 0}
                },
                "required": ["direction", "amount"],
                "additionalProperties": false
            })),
            one_key("click", sel.clone())
        ]
    });
    let nullable = |v: Value| json!({"anyOf": [v, {"type": "null"}]});
    let step = json!({
        "type": "object",
        "properties": {
            "action": action,
            "slots": {"type": "object", "additionalProperties": {"type": "string"}},
            "expect": nullable(text.clone()),
            "risk": nullable(text.clone()),
            "via": nullable(json!({"enum": ["exact", "decide"]})),
            "check": nullable(json!({"enum": ["predicate", "model", "unchecked"]}))
        },
        "required": ["action"],
        "additionalProperties": false
    });
    let annotation = json!({
        "type": "object",
        "properties": {
            "kind": {"enum": ["circle", "arrow", "label"]},
            "app": nullable(text.clone()),
            "target": sel,
            "text": nullable(text.clone())
        },
        "required": ["kind", "target"],
        "additionalProperties": false
    });
    json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "title": "reflex-plan line",
        "oneOf": [
            step,
            one_key("goal", text.clone()),
            one_key("reply", text),
            one_key("annotate", annotation),
            one_key("done", json!({"const": true}))
        ]
    })
}
