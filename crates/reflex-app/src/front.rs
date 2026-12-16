//! The recognizer's front-app phrases: the commands about the app in front
//! now, so "quit slack" is easier to hear while Slack is in front
//! (`LocalTranscriber::set_front_phrases`, reflex-voice README, "Preferring
//! known phrases").
//!
//! - **Which phrases**, best first, at most [`MAX_FRONT_PHRASES`]: the
//!   app's generated quit and open routines' triggers in the phrasings
//!   [`FRONT_PHRASINGS`], with every name variant the store generated
//!   ("quit slack", "close slack", "switch to slack", "open slack"); then
//!   the triggers of its hand-written routines; then those of its menu
//!   routines (scanned, or the standard ones such as "hide this app"); then
//!   its learned phrases. Only active routines without a slot, only
//!   triggers without a slot: the same rules as the global list
//!   ([`crate::session::command_phrases`], whose grouping this reuses).
//!   "hide <name>" is not added: no routine has it as a trigger, and the
//!   recognizer is given only phrases the matcher knows.
//! - **When:** the session builds the table off the request path, after
//!   every load, reload, menu scan and learned phrase; the front app is
//!   set by the shell's `app_activated` messages (on the protocol reader's
//!   thread) and by the session's own reading of the front app at the start
//!   of each request and after each run. A change looks the app up in the
//!   table and hands the list to one background thread, which gives the
//!   recognizer the newest list only: nothing here waits on the
//!   recognizer, so a press is never delayed.
//! - **Cleared** (an empty list) when no app is known to be in front, when
//!   the app has no phrases, and for the whole of practice mode (practice
//!   measures recognition as it is).

use crate::session::{capped_phrases, phrase_groups};
use reflex_types::{AppMap, Routine, RoutineId};
use std::collections::HashMap;
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};

/// The most front-app phrases given; the recognizer uses at most 64.
pub const MAX_FRONT_PHRASES: usize = 64;

/// The phrasings of an app's generated routines given for the front app,
/// in this order: quitting or closing it is what is said to an app in
/// front, then switching to it and opening it (a window, from another
/// space). The rest ("launch x", "exit x", the bare name) are left out.
pub const FRONT_PHRASINGS: &[&str] = &["quit ", "close ", "hide ", "switch to ", "open "];

/// Gives the recognizer the front-app phrases
/// (`LocalTranscriber::set_front_phrases`); an empty list clears them.
pub type FrontSink = Arc<dyn Fn(Vec<String>) + Send + Sync>;

/// The front-app phrases of every app, by bundle id (lowercased), and the
/// app ids of the app maps that stand for a bundle ("chrome" for
/// `com.google.chrome`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FrontTable {
    by_bundle: HashMap<String, Vec<String>>,
    aliases: HashMap<String, String>,
}

impl FrontTable {
    /// The table of `routines` (as the matcher has them), their learned
    /// phrases, and the app maps that name each app's bundle id.
    pub fn build<'a>(
        routines: impl Iterator<Item = &'a Routine>,
        maps: &[AppMap],
        learned: impl Iterator<Item = (&'a String, &'a RoutineId)>,
    ) -> FrontTable {
        let aliases: HashMap<String, String> = maps
            .iter()
            .map(|m| {
                (
                    m.app.as_str().trim().to_lowercase(),
                    m.bundle_id.trim().to_lowercase(),
                )
            })
            .collect();
        let key = |app: &str| {
            let app = app.trim().to_lowercase();
            aliases.get(&app).cloned().unwrap_or(app)
        };
        let mut by_app: HashMap<String, Vec<&Routine>> = HashMap::new();
        for r in routines {
            if let Some(v) = &r.valid_for {
                by_app.entry(key(v.app.as_str())).or_default().push(r);
            }
        }
        let learned: Vec<(&String, &RoutineId)> = learned.collect();
        let by_bundle = by_app
            .into_iter()
            .map(|(bundle, rs)| {
                let g = phrase_groups(rs.into_iter(), learned.iter().copied(), front_rank);
                let (menu, hand): (Vec<_>, Vec<_>) = g.hand.into_iter().partition(|(m, _)| *m);
                let list = capped_phrases(
                    g.generated
                        .into_iter()
                        .chain(hand.into_iter().map(|(_, t)| t))
                        .chain(menu.into_iter().map(|(_, t)| t))
                        .chain(g.learned),
                    MAX_FRONT_PHRASES,
                );
                (bundle, list)
            })
            .filter(|(_, list)| !list.is_empty())
            .collect();
        FrontTable { by_bundle, aliases }
    }

    /// The phrases of an app, by bundle id or app map id (case ignored);
    /// empty when it has none.
    pub fn phrases(&self, app: &str) -> &[String] {
        let app = app.trim().to_lowercase();
        let bundle = self.aliases.get(&app).unwrap_or(&app);
        self.by_bundle.get(bundle).map_or(&[], Vec::as_slice)
    }
}

/// The rank in [`FRONT_PHRASINGS`] of a generated routine's trigger;
/// `None` (left out) for another phrasing.
fn front_rank(trigger: &str) -> Option<usize> {
    let lower = trigger.trim().to_lowercase();
    FRONT_PHRASINGS.iter().position(|p| lower.starts_with(p))
}

#[derive(Default)]
struct State {
    table: FrontTable,
    /// The app in front, as last reported; `None`: unknown.
    front: Option<String>,
    practicing: bool,
    /// The list last handed to the background thread.
    sent: Option<Vec<String>>,
}

/// Keeps the recognizer's front-app phrases in step with the app in front.
/// Shared by the session and the protocol reader; every method returns at
/// once (the recognizer is called from one background thread).
pub struct FrontPhrases {
    state: Mutex<State>,
    tx: Mutex<Sender<Vec<String>>>,
}

impl std::fmt::Debug for FrontPhrases {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FrontPhrases").finish_non_exhaustive()
    }
}

impl FrontPhrases {
    /// Phrases go to `sink`, from a thread of their own, newest only.
    pub fn new(sink: FrontSink) -> FrontPhrases {
        let (tx, rx) = mpsc::channel::<Vec<String>>();
        let _ = std::thread::Builder::new()
            .name("reflex-front-phrases".into())
            .spawn(move || {
                while let Ok(mut list) = rx.recv() {
                    while let Ok(newer) = rx.try_recv() {
                        list = newer;
                    }
                    sink(list);
                }
            });
        FrontPhrases {
            state: Mutex::new(State::default()),
            tx: Mutex::new(tx),
        }
    }

    /// A new table (after a load, a reload, a menu scan, a learned phrase).
    pub fn set_table(&self, table: FrontTable) {
        self.update(|st| st.table = table);
    }

    /// The app in front now, by bundle id or app id; `None` or an empty id
    /// when it is not known. Reflex's own processes change nothing (the
    /// pill or a prompt in front is not the app the user speaks about).
    pub fn set_front(&self, app: Option<&str>) {
        let app = app.map(str::trim).filter(|a| !a.is_empty());
        if app.is_some_and(crate::everyday::is_reflex_bundle) {
            return;
        }
        let app = app.map(str::to_owned);
        self.update(|st| st.front = app);
    }

    /// Practice mode on or off: while on, the list is empty.
    pub fn set_practice(&self, on: bool) {
        self.update(|st| st.practicing = on);
    }

    /// The list the recognizer was last given (or is about to be).
    pub fn current(&self) -> Vec<String> {
        self.state
            .lock()
            .ok()
            .and_then(|st| st.sent.clone())
            .unwrap_or_default()
    }

    fn update(&self, change: impl FnOnce(&mut State)) {
        let Ok(mut st) = self.state.lock() else {
            return;
        };
        change(&mut st);
        let list = match (&st.front, st.practicing) {
            (Some(app), false) => st.table.phrases(app).to_vec(),
            _ => Vec::new(),
        };
        // Nothing sent yet counts as an empty list given.
        if st.sent.as_ref().unwrap_or(&Vec::new()) == &list {
            return;
        }
        st.sent = Some(list.clone());
        // Under the state lock, so lists are queued in the order decided.
        if let Ok(tx) = self.tx.lock() {
            let _ = tx.send(list);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranks_keep_only_the_front_phrasings() {
        assert_eq!(front_rank("quit slack"), Some(0));
        assert_eq!(front_rank("Close Slack"), Some(1));
        assert_eq!(front_rank("switch to slack"), Some(3));
        assert_eq!(front_rank("open slack"), Some(4));
        assert_eq!(front_rank("launch slack"), None);
        assert_eq!(front_rank("slack"), None);
    }
}
