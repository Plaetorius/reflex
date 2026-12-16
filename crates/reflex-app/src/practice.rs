//! Practice mode: labeled voice samples of the commands this user can say.
//!
//! The shell starts it (`practice_start`); the engine shows one phrase at a
//! time; each talk-key press is transcribed and kept on disk with the
//! phrase as its label (starting practice is the consent, whatever
//! `keep_audio` says), and NOTHING is matched, prepared, executed or sent
//! to the fallback. Each phrase gets one take: after a press the list moves
//! on, heard right or not. `practice_skip` moves on without a take (the
//! skipped phrase is not kept); `practice_stop`, the end of the list or the
//! shell going away end it, and normal behaviour resumes.
//!
//! The list ([`phrase_list`]) is built on this Mac from what the user can
//! say: phrases that were misheard before first (from the request log's
//! no-match entries, read only when request text is logged), then the
//! hand-written and everyday routines' triggers, then open, close and
//! switch phrases for the apps. Nothing is sent anywhere.

use reflex_types::{Routine, RoutineId, Status};
use std::collections::HashSet;
use std::sync::Arc;

/// Most phrases in one practice list.
pub const MAX_PRACTICE: usize = 60;

/// Most hand-written or everyday triggers in the list.
const MAX_HAND: usize = 30;

/// Most triggers taken from one hand-written routine.
const PER_ROUTINE: usize = 2;

/// Keeps the next talk-key press, and that press only, with a label
/// (`Some`), whatever the `keep_audio` setting says; `None` clears a label
/// not yet used. Set before every practice press. Wired to the
/// recognizer's `set_practice_keep` on this Mac: it never changes the
/// standing `keep_audio` folder, so no keep state outlives practice.
pub type KeepLabel = Arc<dyn Fn(Option<String>) + Send + Sync>;

/// Drops the local copy of the live press, if it is kept (the recognizer's
/// `discard_live_keep`): called on every aborted press.
pub type DiscardPress = Arc<dyn Fn() + Send + Sync>;

/// Texts heard before that matched nothing, newest first: read from the
/// request log only when it holds request text.
pub type MisheardSource = Arc<dyn Fn() -> Vec<String> + Send + Sync>;

/// What the shell shows during practice (the `practice` message).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PracticeState {
    /// Practice is on.
    pub active: bool,
    /// The phrase to read now; `None` once the list is finished or stopped.
    pub phrase: Option<String>,
    /// Its position in the list, from zero (the list's length when done).
    pub index: usize,
    /// The list's length.
    pub total: usize,
    /// What was heard for the press just finished.
    pub last_heard: Option<String>,
    /// Whether it was the phrase, after the matcher's normalisation.
    pub last_ok: Option<bool>,
}

/// The practice in progress.
#[derive(Debug, Clone)]
pub struct Practice {
    phrases: Vec<String>,
    index: usize,
    last_heard: Option<String>,
    last_ok: Option<bool>,
    /// The utterance number of the press being transcribed, if any.
    pub press: Option<u64>,
}

impl Practice {
    /// A practice over `phrases`, at the first one.
    pub fn new(phrases: Vec<String>) -> Self {
        Practice {
            phrases,
            index: 0,
            last_heard: None,
            last_ok: None,
            press: None,
        }
    }

    /// The phrase to read now, if any is left.
    pub fn phrase(&self) -> Option<&str> {
        self.phrases.get(self.index).map(String::as_str)
    }

    /// True once every phrase had its take or was skipped.
    pub fn finished(&self) -> bool {
        self.index >= self.phrases.len()
    }

    /// The take of the current phrase ended with `heard` (`None`: nothing
    /// was heard). Moves to the next phrase either way.
    pub fn take(&mut self, heard: Option<String>) {
        let ok = match (&heard, self.phrase()) {
            (Some(h), Some(p)) => same_words(h, p),
            _ => false,
        };
        self.last_heard = heard.filter(|h| !h.trim().is_empty());
        self.last_ok = Some(ok);
        self.press = None;
        self.index = (self.index + 1).min(self.phrases.len());
    }

    /// Skips the current phrase without a take.
    pub fn skip(&mut self) {
        self.last_heard = None;
        self.last_ok = None;
        self.index = (self.index + 1).min(self.phrases.len());
    }

    /// The state to show; `active` false when the list is finished.
    pub fn state(&self) -> PracticeState {
        PracticeState {
            active: !self.finished(),
            phrase: self.phrase().map(str::to_owned),
            index: self.index,
            total: self.phrases.len(),
            last_heard: self.last_heard.clone(),
            last_ok: self.last_ok,
        }
    }

    /// The state once stopped.
    pub fn stopped(&self) -> PracticeState {
        PracticeState {
            active: false,
            phrase: None,
            ..self.state()
        }
    }
}

/// Times each command of the short-commands set is asked.
pub const SHORT_ROUNDS: usize = 5;

/// The "Short commands" practice set: the first trigger of each command
/// (`reflex_store::short_commands`: routine id and its triggers of one or
/// two words), asked [`SHORT_ROUNDS`] times each, shuffled with `seed` so
/// that no phrase follows itself when another order allows it. Each take
/// heard right becomes a sound exemplar of its command while sound
/// matching is on.
pub fn short_list(commands: &[(String, Vec<String>)], seed: u64) -> Vec<String> {
    let mut list: Vec<String> = commands
        .iter()
        .filter_map(|(_, t)| t.first().cloned())
        .flat_map(|p| std::iter::repeat_n(p, SHORT_ROUNDS))
        .collect();
    // Fisher-Yates with a small xorshift: deterministic for one seed.
    let mut x = seed | 1;
    let mut next = move || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    for i in (1..list.len()).rev() {
        let j = (next() % (i as u64 + 1)) as usize;
        list.swap(i, j);
    }
    // No phrase twice in a row: swap a repeat with the next different one.
    for i in 1..list.len() {
        if list[i] == list[i - 1] {
            if let Some(k) = (i + 1..list.len()).find(|&k| list[k] != list[i - 1]) {
                list.swap(i, k);
            }
        }
    }
    list
}

/// True when `heard` and `phrase` are the same words after the matcher's
/// normalisation (case, punctuation, numbers, fillers).
pub fn same_words(heard: &str, phrase: &str) -> bool {
    let h = reflex_match::normalize::normalize(heard);
    !h.is_empty() && h == reflex_match::normalize::normalize(phrase)
}

/// The practice list, deterministic for the same inputs, at most
/// [`MAX_PRACTICE`] phrases, no two with the same normalised words:
///
/// 1. for each misheard text (newest first), the known phrase closest to
///    it in words, when one shares at least half of its words;
/// 2. the triggers of hand-written and everyday routines (active, no slot,
///    no menu routine), by routine id, at most two per routine;
/// 3. the generated app phrases (open, quit, switch to), apps in `recent`
///    first (bundle ids, newest first), then by routine id.
pub fn phrase_list<'a>(
    routines: impl Iterator<Item = &'a Routine>,
    misheard: &[String],
    recent: &[String],
) -> Vec<String> {
    let mut hand: Vec<(&RoutineId, Vec<String>)> = Vec::new();
    let mut apps: Vec<(usize, &RoutineId, String)> = Vec::new();
    for r in routines {
        if r.status != Status::Active || !r.slots.is_empty() {
            continue;
        }
        let id = r.id.as_str();
        if id.starts_with("menu.") {
            continue;
        }
        let triggers: Vec<String> = r
            .triggers
            .iter()
            .filter(|t| !t.contains('{') && !t.trim().is_empty())
            .map(|t| t.trim().to_owned())
            .collect();
        if triggers.is_empty() {
            continue;
        }
        let app = id
            .strip_prefix("open.")
            .or_else(|| id.strip_prefix("quit."));
        match app {
            Some(bundle) => {
                let rank = recent
                    .iter()
                    .position(|b| b.eq_ignore_ascii_case(bundle))
                    .unwrap_or(usize::MAX);
                // "open X" and "switch to X" from an open routine, "quit X"
                // from a quit routine: the first trigger of each verb.
                let mut verbs = HashSet::new();
                for t in triggers {
                    let verb = t.split_whitespace().next().unwrap_or("").to_lowercase();
                    let wanted = matches!(verb.as_str(), "open" | "quit" | "close" | "switch");
                    if wanted && verbs.insert(verb) {
                        apps.push((rank, &r.id, t));
                    }
                }
            }
            None => hand.push((&r.id, triggers)),
        }
    }
    hand.sort_by(|a, b| a.0.as_str().cmp(b.0.as_str()));
    apps.sort_by(|a, b| (a.0, a.1.as_str()).cmp(&(b.0, b.1.as_str())));

    let known: Vec<String> = hand
        .iter()
        .flat_map(|(_, t)| t.iter().cloned())
        .chain(apps.iter().map(|(_, _, t)| t.clone()))
        .collect();
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut push = |p: &str, out: &mut Vec<String>| {
        let words = reflex_match::normalize::normalize(p);
        if out.len() < MAX_PRACTICE && !words.is_empty() && seen.insert(words) {
            out.push(p.to_owned());
        }
    };
    for m in misheard {
        if let Some(p) = closest(m, &known) {
            push(p, &mut out);
        }
    }
    let mut taken = 0;
    for (_, triggers) in &hand {
        for t in triggers.iter().take(PER_ROUTINE) {
            if taken < MAX_HAND {
                let before = out.len();
                push(t, &mut out);
                taken += out.len() - before;
            }
        }
    }
    for (_, _, t) in &apps {
        push(t, &mut out);
    }
    out
}

/// The known phrase sharing the most words with `heard` (as a share of the
/// larger word set), when it shares at least half; the first on a tie.
fn closest<'a>(heard: &str, known: &'a [String]) -> Option<&'a str> {
    let h: HashSet<String> = reflex_match::normalize::normalize(heard)
        .into_iter()
        .collect();
    if h.is_empty() {
        return None;
    }
    let mut best: Option<(f64, &str)> = None;
    for k in known {
        let w: HashSet<String> = reflex_match::normalize::normalize(k).into_iter().collect();
        if w.is_empty() {
            continue;
        }
        let shared = h.intersection(&w).count() as f64;
        let score = shared / h.len().max(w.len()) as f64;
        if score >= 0.5 && best.is_none_or(|(b, _)| score > b) {
            best = Some((score, k.as_str()));
        }
    }
    best.map(|(_, k)| k)
}

/// The no-match voice requests of a request log's JSON lines, newest
/// first, at most `max`: their heard text. Hashed or empty texts are left
/// out. Call it only when the log holds request text (`log_text: true`).
pub fn misheard_in_log(lines: &str, max: usize) -> Vec<String> {
    let mut out: Vec<String> = lines
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .filter(|v| v.get("kind").and_then(|k| k.as_str()) == Some("run"))
        .filter(|v| v.get("outcome").and_then(|k| k.as_str()) == Some(crate::outcome::NO_MATCH))
        .filter(|v| {
            matches!(
                v.get("source").and_then(|k| k.as_str()),
                Some("spoken" | "voice")
            )
        })
        .filter_map(|v| v.get("request").and_then(|r| r.as_str()).map(str::to_owned))
        .filter(|t| !t.trim().is_empty() && !t.starts_with("sha256:"))
        .collect();
    out.reverse();
    out.truncate(max);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_take_moves_on_either_way_and_a_skip_keeps_no_result() {
        let mut p = Practice::new(vec![
            "open notes".into(),
            "switch back".into(),
            "mute".into(),
        ]);
        assert_eq!(p.phrase(), Some("open notes"));
        p.take(Some("Open Notes.".into()));
        assert_eq!(p.state().last_ok, Some(true));
        assert_eq!(p.phrase(), Some("switch back"));
        p.take(Some("which back".into()));
        assert_eq!(p.state().last_ok, Some(false));
        assert_eq!(p.state().last_heard.as_deref(), Some("which back"));
        p.skip();
        assert_eq!(p.state().last_ok, None);
        assert!(p.finished());
        let s = p.state();
        assert!(!s.active && s.phrase.is_none() && s.index == 3 && s.total == 3);
    }

    #[test]
    fn misheard_texts_are_read_only_from_voice_no_matches() {
        let log = [
            r#"{"kind":"run","outcome":"no_match","source":"voice","request":"open no its"}"#,
            r#"{"kind":"run","outcome":"done","source":"voice","request":"open notes"}"#,
            r#"{"kind":"run","outcome":"no_match","source":"typed","request":"typed thing"}"#,
            r#"{"kind":"run","outcome":"no_match","source":"voice","request":"sha256:ab"}"#,
            r#"{"kind":"run","outcome":"no_match","source":"spoken","request":"switch bag"}"#,
        ]
        .join("\n");
        assert_eq!(misheard_in_log(&log, 10), vec!["switch bag", "open no its"]);
    }
}
