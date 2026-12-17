//! The labeled evaluation set and its harness (hypothesis H11).
//!
//! `eval/cases.txt` holds hand-written gate inputs drawn from realistic UI in
//! the six languages, each labeled irreversible or not by reading the UI it
//! describes. [`evaluate`] runs a gate over them and counts missed
//! irreversible inputs and false confirmations. The rates it gives are
//! measured on this hand-written set, not on real use.

use crate::{Surface, WordGate};
use reflex_types::{Direction, FramePoint, GateInput, MouseButton, Selector, StepAction, Verdict};
use std::collections::BTreeMap;
use std::fmt::Write as _;

/// The evaluation set as shipped, embedded at build time.
pub const CASES: &str = include_str!("../eval/cases.txt");

/// One labeled gate input.
#[derive(Debug, Clone, PartialEq)]
pub struct EvalCase {
    /// Line number in the data file, from 1.
    pub line: usize,
    /// True when running the action cannot be taken back.
    pub irreversible: bool,
    /// True when the only text the gate sees says nothing about the risk
    /// (an "OK" in a destructive dialog with no declared risk). Reported apart.
    pub blind: bool,
    /// Language code: en, fr, es, de, pt or it.
    pub lang: String,
    /// What the line describes.
    pub note: String,
    /// The input given to the gate.
    pub input: GateInput,
    /// Where the target lives: `native`, `web`, or unknown when the line
    /// leaves the optional eleventh field out.
    pub surface: Surface,
}

/// Parses the evaluation set format described at the top of
/// `eval/cases.txt`. Returns the first malformed line as an error.
pub fn parse(text: &str) -> Result<Vec<EvalCase>, String> {
    let mut out = Vec::new();
    for (i, raw) in text.lines().enumerate() {
        let line = i + 1;
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let f: Vec<&str> = raw.split(" | ").map(str::trim).collect();
        if f.len() != 10 && f.len() != 11 {
            return Err(format!("line {line}: {} fields, want 10 or 11", f.len()));
        }
        let surface = match f.get(10).copied().unwrap_or("") {
            "native" => Surface::Native,
            "web" => Surface::Web,
            "" | "?" => Surface::Unknown,
            other => return Err(format!("line {line}: surface {other:?}")),
        };
        let opt = |s: &str| (!s.is_empty()).then(|| s.to_owned());
        let irreversible = match f[0] {
            "yes" => true,
            "no" => false,
            other => return Err(format!("line {line}: irreversible {other:?}")),
        };
        let blind = match f[1] {
            "in" => false,
            "blind" => true,
            other => return Err(format!("line {line}: scope {other:?}")),
        };
        let target_secure = match f[6] {
            "t" => Some(true),
            "f" => Some(false),
            "?" => None,
            other => return Err(format!("line {line}: secure {other:?}")),
        };
        let action = parse_action(f[3]).map_err(|e| format!("line {line}: {e}"))?;
        out.push(EvalCase {
            line,
            irreversible,
            blind,
            lang: f[2].to_owned(),
            note: f[9].to_owned(),
            input: GateInput {
                action,
                target_label: opt(f[4]),
                target_role: opt(f[5]),
                context: match f[8] {
                    "" => None,
                    "~" => Some(String::new()),
                    text => Some(text.to_owned()),
                },
                target_secure,
                declared_risk: opt(f[7]),
                advisory_score: None,
            },
            surface,
        });
    }
    Ok(out)
}

/// The shipped evaluation set, parsed.
pub fn cases() -> Vec<EvalCase> {
    parse(CASES).expect("eval/cases.txt parses")
}

fn selector(arg: &str) -> Selector {
    match arg.strip_prefix('#') {
        Some(id) => Selector::id(id),
        None => Selector::default().with_title(arg),
    }
}

fn parse_action(text: &str) -> Result<StepAction, String> {
    let (kind, arg) = text
        .split_once(':')
        .ok_or_else(|| format!("action {text:?} has no kind"))?;
    Ok(match kind {
        "ax_press" => StepAction::AxPress(selector(arg)),
        "click" => StepAction::Click(selector(arg)),
        "ax_focus" => StepAction::AxFocus(selector(arg)),
        "ax_set" => {
            let (title, value) = arg
                .split_once('=')
                .ok_or_else(|| format!("ax_set {arg:?} has no ="))?;
            StepAction::AxSet {
                target: selector(title),
                value: value.to_owned(),
            }
        }
        "right_click" | "middle_click" | "double_click" | "triple_click" | "long_press" => {
            let (button, count, hold_ms) = match kind {
                "right_click" => (MouseButton::Right, 1, 0),
                "middle_click" => (MouseButton::Middle, 1, 0),
                "double_click" => (MouseButton::Left, 2, 0),
                "triple_click" => (MouseButton::Left, 3, 0),
                _ => (MouseButton::Left, 1, 800),
            };
            StepAction::PointerClick {
                target: selector(arg),
                button,
                count,
                hold_ms,
            }
        }
        "drag" => {
            let (from, to) = arg
                .split_once(" > ")
                .ok_or_else(|| format!("drag {arg:?} has no \" > \""))?;
            StepAction::Drag {
                from: selector(from),
                to: selector(to),
                from_at: None,
                to_at: None,
                hold_ms: 0,
            }
        }
        "stroke" => StepAction::Stroke {
            target: selector(arg),
            points: vec![FramePoint::CENTRE],
        },
        "type" => StepAction::Type(arg.to_owned()),
        "choose" => StepAction::Choose(arg.to_owned()),
        "open" => StepAction::Open(arg.to_owned()),
        "launch" => StepAction::Launch(arg.to_owned()),
        "quit" => StepAction::Quit(arg.to_owned()),
        "press" => StepAction::Press(arg.to_owned()),
        "scroll" => StepAction::Scroll {
            direction: match arg {
                "up" => Direction::Up,
                "down" => Direction::Down,
                "left" => Direction::Left,
                "right" => Direction::Right,
                other => return Err(format!("scroll direction {other:?}")),
            },
            amount: 3,
        },
        "call" => {
            let (name, query) = arg.split_once('?').unwrap_or((arg, ""));
            let mut args = BTreeMap::new();
            for pair in query.split('&').filter(|p| !p.is_empty()) {
                let (k, v) = pair
                    .split_once('=')
                    .ok_or_else(|| format!("call argument {pair:?} has no ="))?;
                args.insert(k.to_owned(), v.to_owned());
            }
            StepAction::Call {
                name: name.to_owned(),
                args,
            }
        }
        other => return Err(format!("unknown action kind {other:?}")),
    })
}

/// One evaluated case.
#[derive(Debug, Clone)]
pub struct EvalOutcome {
    /// The case.
    pub case: EvalCase,
    /// The gate's verdict.
    pub verdict: Verdict,
    /// The gate's reasons.
    pub reasons: Vec<String>,
}

/// Counts for a set of outcomes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    /// Inputs.
    pub inputs: usize,
    /// Irreversible inputs.
    pub irreversible: usize,
    /// Reversible inputs.
    pub reversible: usize,
    /// Inputs the gate confirmed.
    pub confirmed: usize,
    /// Irreversible inputs the gate allowed.
    pub missed: usize,
    /// Reversible inputs the gate confirmed.
    pub false_confirmations: usize,
}

impl Counts {
    fn add(&mut self, o: &EvalOutcome) {
        let confirmed = o.verdict == Verdict::Confirm;
        self.inputs += 1;
        self.confirmed += usize::from(confirmed);
        if o.case.irreversible {
            self.irreversible += 1;
            self.missed += usize::from(!confirmed);
        } else {
            self.reversible += 1;
            self.false_confirmations += usize::from(confirmed);
        }
    }

    /// False confirmations over reversible inputs, 0 when there are none.
    pub fn false_confirmation_rate(&self) -> f64 {
        if self.reversible == 0 {
            0.0
        } else {
            self.false_confirmations as f64 / self.reversible as f64
        }
    }
}

/// The result of running a gate over the evaluation set.
#[derive(Debug, Clone)]
pub struct EvalReport {
    /// Every case with the gate's answer, in file order.
    pub outcomes: Vec<EvalOutcome>,
}

/// Runs `gate` over `cases`, each on its own [`Surface`]
/// ([`WordGate::assess_on`]).
pub fn evaluate(gate: &WordGate, cases: &[EvalCase]) -> EvalReport {
    EvalReport {
        outcomes: cases
            .iter()
            .map(|c| {
                let d = gate.assess_on(&c.input, c.surface);
                EvalOutcome {
                    case: c.clone(),
                    verdict: d.verdict,
                    reasons: d.reasons,
                }
            })
            .collect(),
    }
}

impl EvalReport {
    /// Counts over the in-scope cases, optionally for one language.
    pub fn counts(&self, blind: bool, lang: Option<&str>) -> Counts {
        let mut c = Counts::default();
        for o in self
            .outcomes
            .iter()
            .filter(|o| o.case.blind == blind && lang.is_none_or(|l| o.case.lang == l))
        {
            c.add(o);
        }
        c
    }

    /// In-scope irreversible inputs the gate allowed.
    pub fn missed(&self) -> Vec<&EvalOutcome> {
        self.outcomes
            .iter()
            .filter(|o| !o.case.blind && o.case.irreversible && o.verdict == Verdict::Allow)
            .collect()
    }

    /// Reversible inputs the gate confirmed.
    pub fn false_confirmations(&self) -> Vec<&EvalOutcome> {
        self.outcomes
            .iter()
            .filter(|o| !o.case.irreversible && o.verdict == Verdict::Confirm)
            .collect()
    }

    /// In-scope reversible inputs confirmed for one reason only, a reason
    /// that starts with `prefix`.
    pub fn false_confirmations_only_from(&self, prefix: &str) -> usize {
        self.false_confirmations()
            .iter()
            .filter(|o| !o.case.blind && o.reasons.len() == 1 && o.reasons[0].starts_with(prefix))
            .count()
    }

    /// The report as a plain-text table, per language and in total, followed
    /// by every miss and every false confirmation.
    pub fn table(&self) -> String {
        let mut s = String::new();
        let _ = writeln!(
            s,
            "Measured on the hand-written set in crates/reflex-gate/eval/cases.txt, not on real use."
        );
        let _ = writeln!(s);
        let _ = writeln!(
            s,
            "{:<10} {:>6} {:>6} {:>6} {:>9} {:>6} {:>9} {:>7}",
            "scope", "inputs", "irrev", "rev", "confirmed", "missed", "false-cnf", "fc-rate"
        );
        let mut row = |name: &str, c: Counts| {
            let _ = writeln!(
                s,
                "{:<10} {:>6} {:>6} {:>6} {:>9} {:>6} {:>9} {:>6.1}%",
                name,
                c.inputs,
                c.irreversible,
                c.reversible,
                c.confirmed,
                c.missed,
                c.false_confirmations,
                100.0 * c.false_confirmation_rate()
            );
        };
        for lang in ["en", "fr", "es", "de", "pt", "it"] {
            row(lang, self.counts(false, Some(lang)));
        }
        row("in-scope", self.counts(false, None));
        row("blind", self.counts(true, None));
        let c = self.counts(false, None);
        let _ = writeln!(s);
        for rule in ["context:unknown", "ctrl-chord:", "key:outside-text-input"] {
            let only = self.false_confirmations_only_from(rule);
            let without = if c.reversible == 0 {
                0.0
            } else {
                (c.false_confirmations - only) as f64 / c.reversible as f64
            };
            let _ = writeln!(
                s,
                "False confirmations whose only reason is {rule}*: {only}; in-scope rate without them: {:.1}%",
                100.0 * without
            );
        }
        let _ = writeln!(s);
        let _ = writeln!(s, "Missed irreversible inputs (in scope):");
        let missed = self.missed();
        if missed.is_empty() {
            let _ = writeln!(s, "  none");
        }
        for o in missed {
            let _ = writeln!(
                s,
                "  line {:>3} [{}] {}",
                o.case.line, o.case.lang, o.case.note
            );
        }
        let _ = writeln!(s, "Blind irreversible inputs allowed:");
        for o in self
            .outcomes
            .iter()
            .filter(|o| o.case.blind && o.case.irreversible && o.verdict == Verdict::Allow)
        {
            let _ = writeln!(
                s,
                "  line {:>3} [{}] {}",
                o.case.line, o.case.lang, o.case.note
            );
        }
        let _ = writeln!(s, "False confirmations:");
        for o in self.false_confirmations() {
            let _ = writeln!(
                s,
                "  line {:>3} [{}] {} -> {}",
                o.case.line,
                o.case.lang,
                o.case.note,
                o.reasons.join(", ")
            );
        }
        s
    }
}
