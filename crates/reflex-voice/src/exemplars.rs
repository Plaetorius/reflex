//! Personal sound matching: the user's own presses of a command, kept as
//! pooled encoder vectors (never audio), compared with a new short press.
//!
//! The app owns the exemplars and their persistence. It feeds them here
//! ([`Exemplars::add`], or [`Exemplars::from_bytes`] at start) and hands the
//! store to the transcriber
//! ([`crate::LocalTranscriber::set_exemplars`]). Each short press is then
//! compared with them, and the transcriber's [`PressVerdict`] says whether
//! the sound and the recognizer agree.
//!
//! **What may be added:** only the vector of a press whose action succeeded
//! and was neither corrected nor undone, or of a practice take that was
//! heard as the command shown ([`PressOutcome::accepts`]).
//!
//! **How a press is compared** (chosen by leave-one-out on real labelled
//! presses through `replay --loo`, README "Short presses"): cosine between
//! the press's whole-clip vector ([`reflex_types::UtteranceSound::utterance`])
//! and each exemplar; a command scores its best exemplar. The words-only
//! vector and the mean over a command's exemplars did no better and
//! sometimes worse.

use std::collections::BTreeMap;

/// Limits and thresholds of the store and of the comparison.
#[derive(Debug, Clone, PartialEq)]
pub struct ExemplarConfig {
    /// Exemplars kept per command; the oldest is dropped beyond it.
    pub per_command: usize,
    /// Commands kept at most; a new command beyond it is refused.
    pub max_commands: usize,
    /// Exemplars a command needs before its match counts at all.
    pub min_to_count: usize,
    /// Exemplars a command needs before its match may stand alone, without
    /// the recognizer's agreement (and only with
    /// [`ExemplarConfig::may_fire_alone`]).
    pub min_to_fire: usize,
    /// The best command's cosine must reach this ...
    pub min_similarity: f32,
    /// ... and lead the next command's by this much.
    pub min_lead: f32,
    /// Whether a sound match alone (the recognizer heard no phrase) may
    /// name the command with high confidence. Off: it is only suggested,
    /// at low confidence.
    pub may_fire_alone: bool,
}

impl Default for ExemplarConfig {
    /// 20 per command, 500 commands; a match counts from 1 exemplar, stands
    /// alone from 3 and only when switched on; cosine at least 0.80 and
    /// leading by 0.10. On 22 weakly labelled real presses these thresholds
    /// kept 15 and got none wrong; every press below them was right too, but
    /// with leads down to 0.026 (README).
    fn default() -> Self {
        Self {
            per_command: 20,
            max_commands: 500,
            min_to_count: 1,
            min_to_fire: 3,
            min_similarity: 0.80,
            min_lead: 0.10,
            may_fire_alone: false,
        }
    }
}

/// What happened after the press an exemplar would come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PressOutcome {
    /// The command's action ran and its check passed.
    pub succeeded: bool,
    /// The user corrected what was understood (said it again differently,
    /// picked another command).
    pub corrected: bool,
    /// The user undid the action.
    pub undone: bool,
    /// A practice take (the app showed the command and the user read it)
    /// that the recognizer heard as the command shown.
    pub practice_heard_right: bool,
}

impl PressOutcome {
    /// Whether a press with this outcome may become an exemplar.
    pub fn accepts(&self) -> bool {
        (self.succeeded || self.practice_heard_right) && !self.corrected && !self.undone
    }
}

/// Why an exemplar was not added.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExemplarError {
    /// The press's outcome does not allow it ([`PressOutcome::accepts`]).
    NotConfirmed,
    /// The vector comes from another encoder than the store's.
    OtherEncoder,
    /// Wrong length, empty, or not finite.
    BadVector,
    /// An empty command.
    NoCommand,
    /// [`ExemplarConfig::max_commands`] reached.
    TooManyCommands,
    /// [`Exemplars::from_bytes`]: not a store this crate wrote.
    Corrupt,
}

impl std::fmt::Display for ExemplarError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NotConfirmed => "the press was not confirmed",
            Self::OtherEncoder => "the vector comes from another encoder",
            Self::BadVector => "the vector is empty, of another length, or not finite",
            Self::NoCommand => "no command",
            Self::TooManyCommands => "too many commands",
            Self::Corrupt => "not an exemplar store",
        })
    }
}

impl std::error::Error for ExemplarError {}

#[derive(Debug, Clone, PartialEq)]
struct Exemplar {
    /// Unit length, quantised to i8 (scale 127).
    v: Vec<i8>,
    added_unix_ms: u64,
}

/// The exemplars of one encoder, by command (normalised: lower case,
/// letters and digits, single spaces).
#[derive(Debug, Clone, PartialEq)]
pub struct Exemplars {
    encoder: String,
    dim: usize,
    config: ExemplarConfig,
    by_command: BTreeMap<String, Vec<Exemplar>>,
}

/// How one press compares with the exemplars.
#[derive(Debug, Clone, PartialEq)]
pub struct SoundMatch {
    /// The closest command (normalised), its cosine and its exemplar count.
    pub command: String,
    /// See `command`.
    pub similarity: f32,
    /// See `command`.
    pub count: usize,
    /// How far it leads the next command (1 when there is none).
    pub lead: f32,
}

/// Lower case, letters and digits, single spaces: how commands are keyed.
pub fn normalize(command: &str) -> String {
    crate::phrase_guard::words(command).join(" ")
}

fn unit(v: &[f32]) -> Option<Vec<f32>> {
    let n = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    (n.is_finite() && n > 0.0 && v.iter().all(|x| x.is_finite()))
        .then(|| v.iter().map(|x| x / n).collect())
}

fn quantise(u: &[f32]) -> Vec<i8> {
    u.iter()
        .map(|x| (x * 127.0).round().clamp(-127.0, 127.0) as i8)
        .collect()
}

fn cosine_q(u: &[f32], q: &[i8]) -> f32 {
    let (mut d, mut n) = (0f32, 0f32);
    for (a, &b) in u.iter().zip(q) {
        let b = f32::from(b);
        d += a * b;
        n += b * b;
    }
    d / n.sqrt().max(1e-9)
}

const MAGIC: &[u8; 6] = b"RXEX1\n";

impl Exemplars {
    /// An empty store for vectors of `encoder` (see
    /// [`reflex_types::UtteranceSound::encoder`]) of length `dim` (1024 for
    /// the current encoder).
    pub fn new(encoder: &str, dim: usize, config: ExemplarConfig) -> Self {
        Self {
            encoder: encoder.to_string(),
            dim,
            config,
            by_command: BTreeMap::new(),
        }
    }

    /// The encoder the vectors come from.
    pub fn encoder(&self) -> &str {
        &self.encoder
    }

    /// The thresholds in use.
    pub fn config(&self) -> &ExemplarConfig {
        &self.config
    }

    /// Replaces the thresholds and limits (the next `add` applies the
    /// limits).
    pub fn set_config(&mut self, config: ExemplarConfig) {
        self.config = config;
    }

    /// Adds the pooled whole-clip vector of a press of `command`. Refused
    /// unless `outcome` accepts it, the encoder matches and the vector is
    /// sound. Beyond [`ExemplarConfig::per_command`], the oldest exemplar
    /// of the command goes.
    pub fn add(
        &mut self,
        command: &str,
        encoder: &str,
        vector: &[f32],
        outcome: PressOutcome,
        added_unix_ms: u64,
    ) -> Result<(), ExemplarError> {
        if !outcome.accepts() {
            return Err(ExemplarError::NotConfirmed);
        }
        if encoder != self.encoder {
            return Err(ExemplarError::OtherEncoder);
        }
        if vector.len() != self.dim {
            return Err(ExemplarError::BadVector);
        }
        let u = unit(vector).ok_or(ExemplarError::BadVector)?;
        let key = normalize(command);
        if key.is_empty() {
            return Err(ExemplarError::NoCommand);
        }
        if !self.by_command.contains_key(&key) && self.by_command.len() >= self.config.max_commands
        {
            return Err(ExemplarError::TooManyCommands);
        }
        let list = self.by_command.entry(key).or_default();
        list.push(Exemplar {
            v: quantise(&u),
            added_unix_ms,
        });
        list.sort_by_key(|e| e.added_unix_ms);
        let over = list.len().saturating_sub(self.config.per_command);
        list.drain(..over);
        Ok(())
    }

    /// Forgets every exemplar of `command`; returns how many there were.
    pub fn forget(&mut self, command: &str) -> usize {
        self.by_command
            .remove(&normalize(command))
            .map_or(0, |l| l.len())
    }

    /// Exemplars of `command`.
    pub fn count(&self, command: &str) -> usize {
        self.by_command.get(&normalize(command)).map_or(0, Vec::len)
    }

    /// Exemplars in all.
    pub fn len(&self) -> usize {
        self.by_command.values().map(Vec::len).sum()
    }

    /// No exemplar.
    pub fn is_empty(&self) -> bool {
        self.by_command.is_empty()
    }

    /// The closest command to `vector`, among the commands `allowed` says
    /// yes to (called with the normalised command) that have at least
    /// [`ExemplarConfig::min_to_count`] exemplars. `None` when there is none
    /// or the vector does not fit.
    pub fn nearest(&self, vector: &[f32], allowed: impl Fn(&str) -> bool) -> Option<SoundMatch> {
        if vector.len() != self.dim {
            return None;
        }
        let u = unit(vector)?;
        let mut scored: Vec<(f32, &str, usize)> = self
            .by_command
            .iter()
            .filter(|(c, l)| l.len() >= self.config.min_to_count.max(1) && allowed(c))
            .map(|(c, l)| {
                let best = l
                    .iter()
                    .map(|e| cosine_q(&u, &e.v))
                    .fold(f32::MIN, f32::max);
                (best, c.as_str(), l.len())
            })
            .collect();
        scored.sort_by(|a, b| b.0.total_cmp(&a.0));
        let (similarity, command, count) = *scored.first()?;
        Some(SoundMatch {
            command: command.to_string(),
            similarity,
            count,
            lead: scored.get(1).map_or(1.0, |s| similarity - s.0),
        })
    }

    /// Whether a match is clear enough to count (thresholds of the config).
    pub fn is_clear(&self, m: &SoundMatch) -> bool {
        m.similarity >= self.config.min_similarity && m.lead >= self.config.min_lead
    }

    /// A compact form for the app to store: about `dim + 30` bytes per
    /// exemplar (vectors quantised to 8 bits; cosine changes by less than
    /// 0.001). No audio, no transcript beyond the command names.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = MAGIC.to_vec();
        let push_str = |out: &mut Vec<u8>, s: &str| {
            out.extend_from_slice(&(s.len() as u16).to_le_bytes());
            out.extend_from_slice(s.as_bytes());
        };
        push_str(&mut out, &self.encoder);
        out.extend_from_slice(&(self.dim as u32).to_le_bytes());
        out.extend_from_slice(&(self.len() as u32).to_le_bytes());
        for (c, list) in &self.by_command {
            for e in list {
                push_str(&mut out, c);
                out.extend_from_slice(&e.added_unix_ms.to_le_bytes());
                out.extend(e.v.iter().map(|&x| x as u8));
            }
        }
        out
    }

    /// Reads [`Exemplars::to_bytes`]' form, applying `config`'s limits.
    pub fn from_bytes(bytes: &[u8], config: ExemplarConfig) -> Result<Self, ExemplarError> {
        let mut r = Reader { bytes, at: 0 };
        if r.take(MAGIC.len())? != MAGIC {
            return Err(ExemplarError::Corrupt);
        }
        let encoder = r.string()?;
        let dim = r.u32()? as usize;
        let n = r.u32()?;
        if dim == 0 || dim > 65_536 {
            return Err(ExemplarError::Corrupt);
        }
        let mut store = Self::new(&encoder, dim, config);
        let ok = PressOutcome {
            succeeded: true,
            ..PressOutcome::default()
        };
        for _ in 0..n {
            let command = r.string()?;
            let ms = u64::from_le_bytes(r.take(8)?.try_into().map_err(|_| ExemplarError::Corrupt)?);
            let v: Vec<f32> = r.take(dim)?.iter().map(|&x| f32::from(x as i8)).collect();
            match store.add(&command, &encoder, &v, ok, ms) {
                Ok(()) | Err(ExemplarError::TooManyCommands) => {}
                Err(_) => return Err(ExemplarError::Corrupt),
            }
        }
        if r.at != bytes.len() {
            return Err(ExemplarError::Corrupt);
        }
        Ok(store)
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], ExemplarError> {
        let s = self
            .bytes
            .get(self.at..self.at + n)
            .ok_or(ExemplarError::Corrupt)?;
        self.at += n;
        Ok(s)
    }
    fn u32(&mut self) -> Result<u32, ExemplarError> {
        Ok(u32::from_le_bytes(
            self.take(4)?
                .try_into()
                .map_err(|_| ExemplarError::Corrupt)?,
        ))
    }
    fn string(&mut self) -> Result<String, ExemplarError> {
        let n = u16::from_le_bytes(
            self.take(2)?
                .try_into()
                .map_err(|_| ExemplarError::Corrupt)?,
        );
        String::from_utf8(self.take(n as usize)?.to_vec()).map_err(|_| ExemplarError::Corrupt)
    }
}

/// How sure the transcriber is of a press's command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Confidence {
    /// Act on it.
    High,
    /// Ask first (or ignore).
    Low,
}

/// Where a press's verdict comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerdictSource {
    /// The recognizer's text is a phrase, or its best-scored phrase when
    /// it chose none, and the sound match names it too.
    Agree,
    /// The recognizer's text (phrase or not) alone; no clear sound match.
    Score,
    /// The sound match alone; the recognizer heard no phrase.
    Exemplars,
    /// The recognizer's phrase and a clear sound match name different
    /// commands.
    Disagree,
}

/// What the transcriber concludes about a press, once its sound vectors
/// are in ([`crate::LocalTranscriber::wait_press_verdict`]).
#[derive(Debug, Clone, PartialEq)]
pub struct PressVerdict {
    /// The press held less audio than the short-press limit.
    pub short: bool,
    /// See [`Confidence`].
    pub confidence: Confidence,
    /// The phrase-score lead of the recognizer's choice
    /// ([`crate::Hypotheses::lead`]), and the sound match's lead in cosine,
    /// when known.
    pub score_lead: Option<f32>,
    /// See `score_lead`.
    pub sound_lead: Option<f32>,
    /// See [`VerdictSource`].
    pub source: VerdictSource,
    /// The command the verdict is about: the final's text, or with
    /// `Exemplars` and `Disagree` the sound match's command (normalised).
    pub command: Option<String>,
    /// The sound match, if any counted.
    pub sound: Option<SoundMatch>,
}

/// What [`verdict`] needs from the recognizer's side.
#[derive(Debug, Clone, PartialEq)]
pub struct RecognizerSide<'a> {
    /// The final's text.
    pub text: &'a str,
    /// Whether the text is one of the caller's phrases.
    pub is_phrase: bool,
    /// The hypotheses of the final, if phrases were compared.
    pub low_confidence: bool,
    /// See [`crate::Hypotheses::lead`].
    pub lead: Option<f32>,
    /// The press held less audio than the short-press limit.
    pub short: bool,
    /// The best-scored phrase when the recognizer chose none (its lead was
    /// too thin), if it scored within the phrase margin of what was heard.
    pub best_candidate: Option<&'a str>,
}

/// Combines the recognizer's side with the sound match (`None` when no
/// exemplar counted). Fail safe: a disagreement, or a sound match alone
/// unless allowed and backed by enough exemplars, is low confidence.
pub fn verdict(
    r: &RecognizerSide<'_>,
    sound: Option<SoundMatch>,
    store: Option<&Exemplars>,
) -> PressVerdict {
    let clear = match (&sound, store) {
        (Some(m), Some(s)) => s.is_clear(m),
        _ => false,
    };
    let text = normalize(r.text);
    let base = PressVerdict {
        short: r.short,
        confidence: Confidence::Low,
        score_lead: r.lead,
        sound_lead: sound.as_ref().map(|m| m.lead),
        source: VerdictSource::Score,
        command: (!text.is_empty()).then(|| r.text.to_string()),
        sound: sound.clone(),
    };
    let recognizer_sure = r.is_phrase && !r.low_confidence;
    match (&sound, clear) {
        (Some(m), true) if r.is_phrase && m.command == text => PressVerdict {
            confidence: Confidence::High,
            source: VerdictSource::Agree,
            ..base
        },
        (Some(m), true) if r.is_phrase => PressVerdict {
            source: VerdictSource::Disagree,
            command: Some(m.command.clone()),
            ..base
        },
        // The recognizer's best phrase, too thin to choose on its own, and a
        // clear sound match name the same command: two independent signals.
        (Some(m), true) if r.best_candidate.is_some_and(|c| normalize(c) == m.command) => {
            PressVerdict {
                confidence: Confidence::High,
                source: VerdictSource::Agree,
                command: r.best_candidate.map(str::to_string),
                ..base
            }
        }
        (Some(m), true) => {
            let cfg = store.map(Exemplars::config);
            let alone = cfg.is_some_and(|c| c.may_fire_alone && m.count >= c.min_to_fire);
            PressVerdict {
                confidence: if alone {
                    Confidence::High
                } else {
                    Confidence::Low
                },
                source: VerdictSource::Exemplars,
                command: Some(m.command.clone()),
                ..base
            }
        }
        _ => PressVerdict {
            confidence: if recognizer_sure {
                Confidence::High
            } else {
                Confidence::Low
            },
            ..base
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENC: &str = "enc-1";

    fn ok() -> PressOutcome {
        PressOutcome {
            succeeded: true,
            ..PressOutcome::default()
        }
    }

    /// A vector near axis `k` (of 8), with a little of axis `k + 1`.
    fn near(k: usize, wobble: f32) -> Vec<f32> {
        let mut v = vec![0.0; 8];
        v[k] = 1.0;
        v[(k + 1) % 8] = wobble;
        v
    }

    fn store(n_per: usize) -> Exemplars {
        let mut s = Exemplars::new(ENC, 8, ExemplarConfig::default());
        for i in 0..n_per {
            s.add("close Slack", ENC, &near(0, 0.1 * i as f32), ok(), i as u64)
                .unwrap();
            s.add("go back", ENC, &near(3, 0.1 * i as f32), ok(), i as u64)
                .unwrap();
        }
        s
    }

    #[test]
    fn only_confirmed_presses_of_the_same_encoder_are_added() {
        let mut s = Exemplars::new(ENC, 8, ExemplarConfig::default());
        let v = near(0, 0.0);
        for bad in [
            PressOutcome::default(),
            PressOutcome {
                succeeded: true,
                corrected: true,
                ..PressOutcome::default()
            },
            PressOutcome {
                succeeded: true,
                undone: true,
                ..PressOutcome::default()
            },
        ] {
            assert_eq!(
                s.add("x", ENC, &v, bad, 0),
                Err(ExemplarError::NotConfirmed)
            );
        }
        let practice = PressOutcome {
            practice_heard_right: true,
            ..PressOutcome::default()
        };
        assert_eq!(s.add("x", ENC, &v, practice, 0), Ok(()));
        assert_eq!(
            s.add("x", "other", &v, ok(), 0),
            Err(ExemplarError::OtherEncoder)
        );
        assert_eq!(
            s.add("x", ENC, &[1.0; 3], ok(), 0),
            Err(ExemplarError::BadVector)
        );
        assert_eq!(
            s.add("x", ENC, &[0.0; 8], ok(), 0),
            Err(ExemplarError::BadVector)
        );
        assert_eq!(
            s.add("x", ENC, &[f32::NAN; 8], ok(), 0),
            Err(ExemplarError::BadVector)
        );
        assert_eq!(s.add(" .", ENC, &v, ok(), 0), Err(ExemplarError::NoCommand));
        assert_eq!(s.count("X"), 1);
    }

    #[test]
    fn the_oldest_goes_beyond_the_limit_and_commands_are_capped() {
        let cfg = ExemplarConfig {
            per_command: 3,
            max_commands: 2,
            ..ExemplarConfig::default()
        };
        let mut s = Exemplars::new(ENC, 8, cfg);
        for t in [5u64, 1, 10, 7] {
            s.add("quit", ENC, &near(t as usize % 8, 0.0), ok(), t)
                .unwrap();
        }
        assert_eq!(s.count("quit"), 3);
        // The exemplar of time 1 (axis 1) went.
        assert!(s.nearest(&near(1, 0.0), |_| true).unwrap().similarity < 0.5);
        s.add("hide", ENC, &near(2, 0.0), ok(), 0).unwrap();
        assert_eq!(
            s.add("mute", ENC, &near(2, 0.0), ok(), 0),
            Err(ExemplarError::TooManyCommands)
        );
        assert_eq!(s.forget("Quit."), 3);
        assert_eq!(s.len(), 1);
    }

    #[test]
    fn nearest_scores_a_command_by_its_best_exemplar() {
        let s = store(3);
        let m = s.nearest(&near(0, 0.05), |_| true).unwrap();
        assert_eq!(m.command, "close slack");
        assert_eq!(m.count, 3);
        assert!(m.similarity > 0.99 && m.lead > 0.9, "{m:?}");
        assert!(s.is_clear(&m));
        // A command the caller does not allow is never named.
        let m = s.nearest(&near(0, 0.05), |c| c != "close slack").unwrap();
        assert_eq!(m.command, "go back");
        assert!(!s.is_clear(&m));
        assert_eq!(s.nearest(&near(0, 0.0), |_| false), None);
        assert_eq!(s.nearest(&[1.0; 3], |_| true), None);
    }

    #[test]
    fn bytes_round_trip() {
        let s = store(4);
        let b = s.to_bytes();
        assert!(b.len() < s.len() * (8 + 40) + 64, "{}", b.len());
        let back = Exemplars::from_bytes(&b, ExemplarConfig::default()).unwrap();
        assert_eq!(back.len(), s.len());
        assert_eq!(back.encoder(), ENC);
        let (a, z) = (
            s.nearest(&near(3, 0.2), |_| true).unwrap(),
            back.nearest(&near(3, 0.2), |_| true).unwrap(),
        );
        assert_eq!(a.command, z.command);
        assert!((a.similarity - z.similarity).abs() < 0.01);
        assert_eq!(
            Exemplars::from_bytes(b"nope", ExemplarConfig::default()),
            Err(ExemplarError::Corrupt)
        );
        assert_eq!(
            Exemplars::from_bytes(&b[..b.len() - 1], ExemplarConfig::default()),
            Err(ExemplarError::Corrupt)
        );
        // Limits apply on load.
        let cfg = ExemplarConfig {
            per_command: 2,
            ..ExemplarConfig::default()
        };
        assert_eq!(Exemplars::from_bytes(&b, cfg).unwrap().count("go back"), 2);
    }

    #[test]
    fn verdicts_fail_safe() {
        let s = store(3);
        let few = store(2);
        let side = |text, is_phrase, low| RecognizerSide {
            text,
            is_phrase,
            low_confidence: low,
            lead: Some(5.0),
            short: true,
            best_candidate: None,
        };
        let m = |s: &Exemplars, k| s.nearest(&near(k, 0.05), |_| true);
        // Agree.
        let v = verdict(&side("close Slack", true, false), m(&s, 0), Some(&s));
        assert_eq!(
            (v.confidence, v.source),
            (Confidence::High, VerdictSource::Agree)
        );
        // Disagree: ask.
        let v = verdict(&side("go back", true, false), m(&s, 0), Some(&s));
        assert_eq!(
            (v.confidence, v.source),
            (Confidence::Low, VerdictSource::Disagree)
        );
        assert_eq!(v.command.as_deref(), Some("close slack"));
        // Sound alone: suggested at low confidence by default ...
        let v = verdict(&side("Back.", false, true), m(&s, 3), Some(&s));
        assert_eq!(
            (v.confidence, v.source),
            (Confidence::Low, VerdictSource::Exemplars)
        );
        assert_eq!(v.command.as_deref(), Some("go back"));
        // ... high only when switched on and with enough exemplars.
        let mut on = s.clone();
        on.set_config(ExemplarConfig {
            may_fire_alone: true,
            ..ExemplarConfig::default()
        });
        let v = verdict(&side("Back.", false, true), m(&on, 3), Some(&on));
        assert_eq!(v.confidence, Confidence::High);
        let mut few_on = few.clone();
        few_on.set_config(ExemplarConfig {
            may_fire_alone: true,
            ..ExemplarConfig::default()
        });
        let v = verdict(&side("Back.", false, true), m(&few_on, 3), Some(&few_on));
        assert_eq!(v.confidence, Confidence::Low);
        // The recognizer's thin best phrase and the sound agree.
        let thin_best = RecognizerSide {
            best_candidate: Some("go back"),
            ..side("Back.", false, false)
        };
        let v = verdict(&thin_best, m(&s, 3), Some(&s));
        assert_eq!(
            (v.confidence, v.source),
            (Confidence::High, VerdictSource::Agree)
        );
        assert_eq!(v.command.as_deref(), Some("go back"));
        let v = verdict(&thin_best, m(&s, 0), Some(&s));
        assert_eq!(
            (v.confidence, v.source),
            (Confidence::Low, VerdictSource::Exemplars)
        );
        // No sound match: the recognizer alone, as before.
        let v = verdict(&side("go back", true, false), None, Some(&s));
        assert_eq!(
            (v.confidence, v.source),
            (Confidence::High, VerdictSource::Score)
        );
        let v = verdict(&side("Back.", false, true), None, None);
        assert_eq!(
            (v.confidence, v.source),
            (Confidence::Low, VerdictSource::Score)
        );
        // A thin sound match is no opinion.
        let thin = SoundMatch {
            command: "close slack".into(),
            similarity: 0.9,
            count: 3,
            lead: 0.02,
        };
        let v = verdict(&side("go back", true, false), Some(thin), Some(&s));
        assert_eq!(
            (v.confidence, v.source),
            (Confidence::High, VerdictSource::Score)
        );
    }
}
