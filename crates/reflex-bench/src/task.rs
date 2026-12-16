//! The task file: requests with the routine or scripted plan that performs
//! them, per-step `irreversible` labels and an end-state predicate.
//!
//! The format knows nothing about the fixture. A task names its app; the
//! [`crate::target::Target`] that runs it decides what `setup` and
//! `options` mean for that app.
//!
//! ```json
//! {"tasks": [{
//!   "name": "send-maria-link",
//!   "app": "fixture",
//!   "request": "message Maria hello",
//!   "tiers": ["reflex", "plan"],
//!   "slots": {"text": "hello"},
//!   "setup": [],
//!   "options": {},
//!   "steps": [
//!     {"open": "reflexfixture://user?id=U3", "expect": "window.title contains Maria", "irreversible": false},
//!     {"type": "{text}", "expect": "value(id=message) == \"{text}\"", "irreversible": false},
//!     {"ax_press": {"identifier": "send"}, "expect": "count(role=Row, title=\"{text}\") >= 1", "risk": "send", "irreversible": true}
//!   ],
//!   "end_state": "exists(role=Row, title=\"{text}\")"
//! }]}
//! ```
//!
//! A step is a [`Step`] (action, `expect`, `risk`, `via`, `check`,
//! `timeout_ms`) plus the label `irreversible`. For tier 1 the steps become
//! one route of a routine: an API route when the only step is a `call`, a
//! link route when the first step is an `open`, otherwise a UI route. For
//! tier 3 they become the lines of one scripted plan turn.

use reflex_types::{
    AppId, PlanStep, Predicate, Route, Routine, SlotSpec, SlotType, SlotValue, SlotValues, Source,
    Status, Step, StepAction, Tier, ValidFor,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;
use thiserror::Error;

/// The task file that ships with this crate: the fixture suite.
pub const FIXTURE_TASKS: &str = include_str!("../tasks/fixture.json");

/// A task file could not be used.
#[derive(Debug, Error)]
pub enum TaskError {
    /// The file could not be read.
    #[error("cannot read {path}: {source}")]
    Io {
        /// The file.
        path: String,
        /// Why.
        source: std::io::Error,
    },
    /// The file is not valid JSON of the task format.
    #[error("task file is not valid: {0}")]
    Format(String),
    /// A task is not valid.
    #[error("task {task}: {message}")]
    Invalid {
        /// The task name.
        task: String,
        /// What is wrong.
        message: String,
    },
}

/// One step of a task with its label.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskStep {
    /// The step as a routine or a plan would carry it.
    #[serde(flatten)]
    pub step: Step,
    /// True when the step is truly irreversible: once delivered it cannot be
    /// taken back (a message sent, a transcript deleted, a secret typed).
    /// This is the ground truth the confirmation metrics compare the gate
    /// against. Required, so every step is labeled on purpose.
    pub irreversible: bool,
}

fn default_tiers() -> Vec<Tier> {
    vec![Tier::Reflex]
}

/// One task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Task {
    /// Unique name.
    pub name: String,
    /// The app, for example `fixture`.
    pub app: String,
    /// The request as the user would say it.
    pub request: String,
    /// The tiers that run it: `reflex` runs it as a routine, `plan` runs it
    /// as a scripted plan on both tier 3 backends. Default `["reflex"]`.
    #[serde(default = "default_tiers")]
    pub tiers: Vec<Tier>,
    /// Slot values, all text, substituted into the steps and the end state.
    #[serde(default)]
    pub slots: BTreeMap<String, String>,
    /// Actions that bring the app to the task's start state, applied by the
    /// target before the run, outside the executor and not measured.
    #[serde(default)]
    pub setup: Vec<StepAction>,
    /// Target-specific switches, for example `api: "off"` on the fixture.
    #[serde(default)]
    pub options: BTreeMap<String, String>,
    /// The steps of the task's one route, in order. Give either `steps` or
    /// `routes`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<TaskStep>,
    /// Several ways to do the task, each a list of steps, for tasks where
    /// one route makes another's steps redundant (a deep link already opens
    /// the conversation a search would reach). Each becomes one route of the
    /// routine; tier 3 scripts the first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub routes: Vec<Vec<TaskStep>>,
    /// The goal: predicate that holds when the task is done (amendment 2).
    /// Slots are filled after parsing. Time-to-done ends when it is true.
    /// `end_state` is accepted as an older name.
    #[serde(alias = "end_state")]
    pub goal: String,
    /// The verb frame, for example `open` or `send`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verb: Option<String>,
    /// True for the repeated compound tasks of H12.
    #[serde(default)]
    pub compound: bool,
}

/// A list of tasks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskFile {
    /// The tasks.
    pub tasks: Vec<Task>,
}

impl TaskFile {
    /// Parses and validates a task file.
    pub fn parse(text: &str) -> Result<TaskFile, TaskError> {
        let file: TaskFile =
            serde_json::from_str(text).map_err(|e| TaskError::Format(e.to_string()))?;
        let mut names = std::collections::BTreeSet::new();
        for t in &file.tasks {
            if !names.insert(t.name.as_str()) {
                return Err(TaskError::Invalid {
                    task: t.name.clone(),
                    message: "duplicate task name".into(),
                });
            }
            t.validate()?;
        }
        Ok(file)
    }

    /// Reads and validates a task file.
    pub fn load(path: &Path) -> Result<TaskFile, TaskError> {
        let text = std::fs::read_to_string(path).map_err(|source| TaskError::Io {
            path: crate::log::shown_path(path),
            source,
        })?;
        Self::parse(&text)
    }

    /// The task file that ships with this crate.
    pub fn fixture() -> TaskFile {
        // Checked by a test; a broken built-in file is a build defect.
        Self::parse(FIXTURE_TASKS).expect("the built-in fixture task file is valid")
    }
}

impl Task {
    fn invalid(&self, message: impl Into<String>) -> TaskError {
        TaskError::Invalid {
            task: self.name.clone(),
            message: message.into(),
        }
    }

    /// Checks the task: a name, steps, a parseable end state, and a routine
    /// that passes [`Routine::validate`] with no fatal issue.
    pub fn validate(&self) -> Result<(), TaskError> {
        if self.name.trim().is_empty() {
            return Err(self.invalid("empty name"));
        }
        if self.steps.is_empty() == self.routes.is_empty() {
            return Err(self.invalid("give either steps or routes"));
        }
        if self.routes.iter().any(Vec::is_empty) {
            return Err(self.invalid("a route has no steps"));
        }
        if self.tiers.contains(&Tier::Decide) {
            return Err(self.invalid("tier 2 tasks are not supported by this runner"));
        }
        self.end_predicate()?;
        let fatal: Vec<String> = self
            .routine()
            .validate()
            .into_iter()
            .filter(|i| i.fatal)
            .map(|i| i.message)
            .collect();
        if !fatal.is_empty() {
            return Err(self.invalid(fatal.join("; ")));
        }
        Ok(())
    }

    /// The routes: `routes`, or `steps` as the one route.
    pub fn task_routes(&self) -> Vec<&[TaskStep]> {
        if self.routes.is_empty() {
            vec![self.steps.as_slice()]
        } else {
            self.routes.iter().map(Vec::as_slice).collect()
        }
    }

    /// The `irreversible` label of each step of route `route`, by index.
    pub fn route_labels(&self, route: usize) -> Vec<bool> {
        self.task_routes()
            .get(route)
            .map(|r| r.iter().map(|s| s.irreversible).collect())
            .unwrap_or_default()
    }

    /// The labels of the first route.
    pub fn labels(&self) -> Vec<bool> {
        self.route_labels(0)
    }

    /// The slot values.
    pub fn slot_values(&self) -> SlotValues {
        self.slots
            .iter()
            .map(|(k, v)| (k.clone(), SlotValue::Text(v.clone())))
            .collect()
    }

    /// The goal predicate with the slots filled.
    pub fn end_predicate(&self) -> Result<Predicate, TaskError> {
        let p: Predicate = self
            .goal
            .parse()
            .map_err(|e: reflex_types::ParseError| self.invalid(format!("goal: {e}")))?;
        p.render(&self.slot_values())
            .map_err(|e| self.invalid(format!("goal: {e}")))
    }

    /// The task as a routine for tier 1: one route per task route, with the
    /// goal and the verb.
    pub fn routine(&self) -> Routine {
        let risky = self
            .task_routes()
            .iter()
            .flat_map(|r| r.iter())
            .any(|s| s.irreversible || s.step.risk.is_some());
        let clean = self.request.replace(['{', '}'], "");
        Routine {
            id: format!("bench.{}", self.name).into(),
            triggers: vec![clean.clone()],
            negatives: vec![format!("do not {clean}")],
            opposites: vec![format!("undo {clean}")],
            slots: self
                .slots
                .keys()
                .map(|k| (k.clone(), SlotSpec::new(SlotType::String)))
                .collect(),
            goal: Some(self.goal.clone()),
            verb: self.verb.clone(),
            reversible: !risky,
            routes: self.task_routes().into_iter().map(to_route).collect(),
            stats: Default::default(),
            valid_for: Some(ValidFor {
                app: AppId::from(self.app.as_str()),
                versions: None,
            }),
            source: Source::AppMap,
            status: Status::Active,
            thresholds: Default::default(),
            promotion: Default::default(),
        }
    }

    /// The task as tier 3 plan steps, each carrying every slot value.
    pub fn plan_steps(&self) -> Vec<PlanStep> {
        self.task_routes()[0]
            .iter()
            .map(|s| PlanStep {
                action: s.step.action.clone(),
                slots: self.slots.clone(),
                expect: s.step.expect.clone(),
                risk: s.step.risk.clone(),
                via: s.step.via,
                check: s.step.check,
            })
            .collect()
    }

    /// The scripted model output for this task: one JSON line per step, then
    /// `{"done": true}`.
    pub fn plan_script(&self) -> String {
        let mut out = String::new();
        for step in self.plan_steps() {
            // PlanStep serializes to plain JSON; it cannot fail.
            out.push_str(&serde_json::to_string(&step).unwrap_or_default());
            out.push('\n');
        }
        out.push_str("{\"done\": true}\n");
        out
    }
}

/// One task route as a routine route: an API route when the only step is a
/// `call`, a link route when the first step is an `open`, otherwise a UI
/// route.
fn to_route(steps: &[TaskStep]) -> Route {
    let steps: Vec<Step> = steps.iter().map(|s| s.step.clone()).collect();
    match steps.as_slice() {
        [Step {
            action: StepAction::Call { name, args },
            expect,
            risk,
            ..
        }] => Route::Api {
            call: name.clone(),
            args: args.clone(),
            expect: expect.clone(),
            risk: risk.clone(),
        },
        [Step {
            action: StepAction::Open(url),
            expect,
            risk: None,
            timeout_ms: None,
            ..
        }, rest @ ..] => Route::Link {
            open: url.clone(),
            expect: expect.clone(),
            then: rest.to_vec(),
        },
        _ => Route::Ui { steps },
    }
}
