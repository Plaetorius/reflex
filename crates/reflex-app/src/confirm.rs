//! Confirmers: the prompt that answers the safety gate.
//!
//! Every confirmer here follows the rule of [`reflex_types::Confirmer`]: only
//! an explicit yes confirms, and a countdown that runs out is a no. The wait
//! is timed on the session's side, so a user interface that never answers
//! still ends in a no.

use reflex_types::{Confirmer, GateDecision};
use std::io::Write;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Extra time given to an answer beyond the countdown, so a click in the
/// last instant still counts. The prompt itself closes at the countdown.
pub const ANSWER_GRACE: Duration = Duration::from_millis(250);

/// The countdown for a decision: the longer of the gate's and the
/// configured one. The gate's default (3 s) is too short to read a prompt
/// and reach for Return after speaking, so the configured value is a floor.
pub fn countdown_of(decision: &GateDecision, configured: Duration) -> Duration {
    Duration::from_millis(decision.countdown_ms).max(configured)
}

/// One confirmation for a user interface to show.
#[derive(Debug)]
pub struct ConfirmRequest {
    /// The executor's plain sentence for the action.
    pub description: String,
    /// The gate's reasons.
    pub reasons: Vec<String>,
    /// How long the prompt stays before it cancels.
    pub countdown: Duration,
    /// Send `true` only on an explicit yes.
    pub reply: Sender<bool>,
}

/// A [`Confirmer`] that hands each confirmation to a user interface through
/// a channel and waits for the answer, at most the countdown.
#[derive(Debug)]
pub struct ChannelConfirmer {
    tx: Mutex<Sender<ConfirmRequest>>,
    /// The countdown when the gate gives none, in milliseconds; shared so
    /// the Settings window can change it while the session runs.
    fallback_ms: Arc<std::sync::atomic::AtomicU64>,
}

impl ChannelConfirmer {
    /// A confirmer sending to `tx`; `fallback` is the countdown when the
    /// gate gives none.
    pub fn new(tx: Sender<ConfirmRequest>, fallback: Duration) -> Self {
        let ms = fallback.as_millis().min(u64::MAX as u128) as u64;
        Self::shared(tx, Arc::new(std::sync::atomic::AtomicU64::new(ms)))
    }

    /// A confirmer whose fallback countdown (milliseconds) is read from
    /// `fallback_ms` at each question.
    pub fn shared(
        tx: Sender<ConfirmRequest>,
        fallback_ms: Arc<std::sync::atomic::AtomicU64>,
    ) -> Self {
        ChannelConfirmer {
            tx: Mutex::new(tx),
            fallback_ms,
        }
    }
}

impl Confirmer for ChannelConfirmer {
    fn confirm(&self, description: &str, decision: &GateDecision) -> bool {
        let fallback =
            Duration::from_millis(self.fallback_ms.load(std::sync::atomic::Ordering::SeqCst));
        let countdown = countdown_of(decision, fallback);
        let (reply, answer) = mpsc::channel();
        let request = ConfirmRequest {
            description: description.to_owned(),
            reasons: decision.reasons.clone(),
            countdown,
            reply,
        };
        let sent = self
            .tx
            .lock()
            .map(|tx| tx.send(request).is_ok())
            .unwrap_or(false);
        if !sent {
            return false;
        }
        // Timeout, a closed channel or anything but `true` is a no.
        matches!(answer.recv_timeout(countdown + ANSWER_GRACE), Ok(true))
    }
}

/// Lines read from standard input by one reader thread, shared by the REPL
/// and the terminal confirmer so they never compete for the terminal.
#[derive(Debug, Clone)]
pub struct StdinLines(Arc<Mutex<Receiver<String>>>);

impl StdinLines {
    /// Starts the reader thread. It ends at end of input.
    pub fn start() -> Self {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let stdin = std::io::stdin();
            let mut line = String::new();
            loop {
                line.clear();
                match stdin.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        if tx
                            .send(line.trim_end_matches(['\n', '\r']).to_owned())
                            .is_err()
                        {
                            break;
                        }
                    }
                }
            }
        });
        StdinLines(Arc::new(Mutex::new(rx)))
    }

    /// The next line, waiting at most `timeout` (forever when `None`).
    /// `None` at end of input or timeout.
    pub fn next(&self, timeout: Option<Duration>) -> Option<String> {
        let rx = self.0.lock().ok()?;
        match timeout {
            None => rx.recv().ok(),
            Some(t) => rx.recv_timeout(t).ok(),
        }
    }
}

/// A [`Confirmer`] for the CLI: prints the sentence, the reasons and the
/// countdown, and confirms only when the user types `y` or `yes` in time.
#[derive(Debug, Clone)]
pub struct TerminalConfirmer {
    lines: StdinLines,
    fallback: Duration,
}

impl TerminalConfirmer {
    /// A confirmer reading from `lines`.
    pub fn new(lines: StdinLines, fallback: Duration) -> Self {
        TerminalConfirmer { lines, fallback }
    }
}

impl Confirmer for TerminalConfirmer {
    fn confirm(&self, description: &str, decision: &GateDecision) -> bool {
        let countdown = countdown_of(decision, self.fallback);
        let mut err = std::io::stderr();
        let _ = writeln!(
            err,
            "confirm: {description}\n  why: {}\n  type y and return within {} s to confirm; anything else cancels",
            decision.reasons.join("; "),
            countdown.as_secs_f32().ceil()
        );
        let started = Instant::now();
        let answer = self.lines.next(Some(countdown));
        let yes = answer.is_some_and(|a| matches!(a.trim().to_lowercase().as_str(), "y" | "yes"))
            && started.elapsed() <= countdown + ANSWER_GRACE;
        let _ = writeln!(err, "  {}", if yes { "confirmed" } else { "cancelled" });
        yes
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reflex_types::Verdict;

    fn decision(ms: u64) -> GateDecision {
        GateDecision {
            verdict: Verdict::Confirm,
            reasons: vec!["word:send".into()],
            countdown_ms: ms,
        }
    }

    #[test]
    fn timeout_is_a_no() {
        let (tx, rx) = mpsc::channel();
        let c = ChannelConfirmer::new(tx, Duration::from_millis(20));
        let started = Instant::now();
        assert!(!c.confirm("send hello", &decision(50)));
        assert!(started.elapsed() < Duration::from_secs(2));
        // The request reached the interface with the gate's countdown,
        // which is the longer of the two here.
        let req = rx.try_recv().unwrap();
        assert_eq!(req.countdown, Duration::from_millis(50));
        // The configured countdown is a floor under the gate's.
        assert_eq!(
            countdown_of(&decision(50), Duration::from_secs(15)),
            Duration::from_secs(15)
        );
        assert_eq!(req.reasons, vec!["word:send".to_owned()]);
    }

    #[test]
    fn only_an_explicit_yes_confirms() {
        for (answer, expected) in [(Some(true), true), (Some(false), false), (None, false)] {
            let (tx, rx) = mpsc::channel::<ConfirmRequest>();
            let c = ChannelConfirmer::new(tx, Duration::from_secs(5));
            let ui = std::thread::spawn(move || {
                let req = rx.recv().unwrap();
                if let Some(a) = answer {
                    req.reply.send(a).unwrap();
                }
                // Dropping the reply without answering is a no too.
            });
            assert_eq!(c.confirm("delete", &decision(2000)), expected);
            ui.join().unwrap();
        }
    }

    #[test]
    fn no_interface_is_a_no() {
        let (tx, rx) = mpsc::channel();
        drop(rx);
        let c = ChannelConfirmer::new(tx, Duration::from_secs(5));
        assert!(!c.confirm("send", &decision(0)));
    }
}
