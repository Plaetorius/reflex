//! macOS Automation consent for the Apple Event calls: the appearance
//! (dark mode) and log out, restart, shut down go to System Events; the
//! trash to the Finder. Each target app needs its own consent.
//!
//! - **Reading** the state ([`AutomationProbe::status`]) never shows the
//!   system prompt: `granted`, `denied` or `not_asked` where the system
//!   says, `unknown` where it does not (the target is not running, or the
//!   check is not available in this build).
//! - **Asking** ([`AutomationProbe::request`]) shows the system prompt, and
//!   only on the user's click in setup (`request_automation`).
//! - **A failed call** for lack of consent says so plainly on the pill
//!   ([`needs_line`]) instead of a generic failure.
//!
//! The probe itself is platform code; `reflex-act` checks the permission
//! before every Apple Event (without a prompt) and refuses when it is
//! missing. The app reads the same state through [`AutomationProbe`].

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Mutex;

/// System Events: the appearance, log out, restart, shut down.
pub const SYSTEM_EVENTS: &str = "com.apple.systemevents";
/// The Finder: emptying the trash.
pub const FINDER: &str = "com.apple.finder";

/// The apps Reflex sends Apple Events to, with the name shown to the user.
pub const TARGETS: &[(&str, &str)] = &[(SYSTEM_EVENTS, "System Events"), (FINDER, "Finder")];

/// The consent for one target app.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutomationState {
    /// Reflex may send it Apple Events.
    Granted,
    /// The user said no (System Settings > Privacy & Security > Automation).
    Denied,
    /// Never asked: the prompt has not been shown.
    NotAsked,
    /// The system does not say now (the app is not running, or this build
    /// cannot read it).
    Unknown,
}

/// Reads and asks for the Automation consent of one target app, by bundle
/// id.
pub trait AutomationProbe: Send + Sync {
    /// The state now. Never shows a prompt, never starts the target.
    fn status(&self, bundle_id: &str) -> AutomationState;
    /// Shows the system's consent prompt when it has not been answered
    /// (starting the target hidden if it must), and returns the state
    /// after. Called only on the user's click.
    fn request(&self, bundle_id: &str) -> AutomationState;
}

/// A probe with set states, for tests and hosts without Apple Events.
/// `request` turns `not_asked` into what [`FakeAutomation::answer`] says,
/// and counts every call.
#[derive(Debug, Default)]
pub struct FakeAutomation {
    states: Mutex<HashMap<String, AutomationState>>,
    answer: Mutex<Option<AutomationState>>,
    requests: Mutex<Vec<String>>,
}

impl FakeAutomation {
    /// Every target `unknown`, and a request answered `granted`.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets a target's state.
    pub fn set(&self, bundle_id: &str, state: AutomationState) {
        lock(&self.states).insert(bundle_id.to_owned(), state);
    }

    /// What the user answers when asked (default `granted`).
    pub fn answer(&self, state: AutomationState) {
        *lock(&self.answer) = Some(state);
    }

    /// The bundle ids asked for, in order.
    pub fn requests(&self) -> Vec<String> {
        lock(&self.requests).clone()
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl AutomationProbe for FakeAutomation {
    fn status(&self, bundle_id: &str) -> AutomationState {
        lock(&self.states)
            .get(bundle_id)
            .copied()
            .unwrap_or(AutomationState::Unknown)
    }

    fn request(&self, bundle_id: &str) -> AutomationState {
        lock(&self.requests).push(bundle_id.to_owned());
        let now = self.status(bundle_id);
        if matches!(now, AutomationState::NotAsked | AutomationState::Unknown) {
            let answer = lock(&self.answer).unwrap_or(AutomationState::Granted);
            self.set(bundle_id, answer);
            return answer;
        }
        now
    }
}

/// The name shown for a target, or `None` for an app Reflex does not
/// automate.
pub fn target_name(bundle_id: &str) -> Option<&'static str> {
    TARGETS
        .iter()
        .find(|(b, _)| b.eq_ignore_ascii_case(bundle_id.trim()))
        .map(|(_, n)| *n)
}

/// The target app of a direct call that sends Apple Events, by call name.
pub fn target_of_call(name: &str) -> Option<&'static str> {
    use reflex_act::system::{DARK_MODE_TOGGLE, EMPTY_TRASH, LOG_OUT, RESTART, SHUT_DOWN};
    match name {
        DARK_MODE_TOGGLE | LOG_OUT | RESTART | SHUT_DOWN => Some(SYSTEM_EVENTS),
        EMPTY_TRASH => Some(FINDER),
        _ => None,
    }
}

/// True when an executor's refusal text is the Automation check's
/// (reflex-act refuses before sending with a line naming the permission):
/// the fallback when no probe can say.
pub fn is_automation_refusal(text: &str) -> bool {
    text.contains("Automation")
}

/// The pill's line when a call failed for lack of consent to control
/// `name`: what is missing, then how to grant it.
pub fn needs_line(name: &str, state: AutomationState) -> String {
    let how = match state {
        AutomationState::Denied => format!(
            "Turn on {name} under Reflex in System Settings > Privacy & Security > Automation."
        ),
        AutomationState::NotAsked | AutomationState::Unknown | AutomationState::Granted => {
            "Click Allow next to Automation in Reflex's setup, or turn it on in System \
             Settings > Privacy & Security > Automation."
                .to_owned()
        }
    };
    format!("Reflex needs permission to control {name}. {how}")
}

/// One row of the `automation` message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetState {
    /// The target's bundle id (what `request_automation` takes).
    pub bundle_id: String,
    /// Its name, for the row ("System Events").
    pub name: String,
    /// Its consent now.
    pub state: AutomationState,
}

/// The state of every target, read without a prompt.
pub fn read_all(probe: &dyn AutomationProbe) -> Vec<TargetState> {
    TARGETS
        .iter()
        .map(|(bundle, name)| TargetState {
            bundle_id: (*bundle).to_owned(),
            name: (*name).to_owned(),
            state: probe.status(bundle),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn reflex_acts_answers_map_to_states_and_not_running_is_unknown() {
        use reflex_act::system::AutomationConsent as C;
        assert_eq!(state_of(Ok(C::Granted)), AutomationState::Granted);
        assert_eq!(state_of(Ok(C::Denied)), AutomationState::Denied);
        assert_eq!(state_of(Ok(C::NotAsked)), AutomationState::NotAsked);
        assert_eq!(state_of(Ok(C::NotRunning)), AutomationState::Unknown);
        assert_eq!(
            state_of(Err(reflex_types::ActError::Unsupported("x".into()))),
            AutomationState::Unknown
        );
    }

    use super::*;

    #[test]
    fn calls_map_to_their_target_and_lines_say_how_to_grant() {
        assert_eq!(
            target_of_call("system.dark_mode_toggle"),
            Some(SYSTEM_EVENTS)
        );
        assert_eq!(target_of_call("system.shut_down"), Some(SYSTEM_EVENTS));
        assert_eq!(target_of_call("finder.empty_trash"), Some(FINDER));
        assert_eq!(target_of_call("media.next"), None);
        assert_eq!(target_name("com.apple.Finder"), Some("Finder"));
        let l = needs_line("System Events", AutomationState::Denied);
        assert!(l.starts_with("Reflex needs permission to control System Events."));
        assert!(l.contains("Privacy & Security > Automation"));
        assert!(needs_line("Finder", AutomationState::NotAsked).contains("setup"));
    }

    #[test]
    fn reading_never_asks_and_a_request_asks_once() {
        let f = FakeAutomation::new();
        f.set(FINDER, AutomationState::NotAsked);
        let all = read_all(&f);
        assert_eq!(all.len(), 2);
        assert_eq!(all[1].state, AutomationState::NotAsked);
        assert!(f.requests().is_empty(), "reading asked nothing");
        assert_eq!(f.request(FINDER), AutomationState::Granted);
        assert_eq!(f.status(FINDER), AutomationState::Granted);
        f.set(SYSTEM_EVENTS, AutomationState::Denied);
        assert_eq!(f.request(SYSTEM_EVENTS), AutomationState::Denied);
    }
}

/// The state for one answer of `reflex-act`'s consent functions: a target
/// that is not running, or an error, is `unknown`.
pub fn state_of(
    consent: Result<reflex_act::system::AutomationConsent, reflex_types::ActError>,
) -> AutomationState {
    use reflex_act::system::AutomationConsent as C;
    match consent {
        Ok(C::Granted) => AutomationState::Granted,
        Ok(C::Denied) => AutomationState::Denied,
        Ok(C::NotAsked) => AutomationState::NotAsked,
        Ok(C::NotRunning) | Err(_) => AutomationState::Unknown,
    }
}

/// The macOS probe, on `reflex_act::mac::automation_consent` (never a
/// prompt, never starts the target) and `reflex_act::mac::request_automation`
/// (the prompt, only on the user's click; blocks while it is up).
#[cfg(target_os = "macos")]
#[derive(Debug, Default, Clone, Copy)]
pub struct MacProbe;

#[cfg(target_os = "macos")]
impl AutomationProbe for MacProbe {
    fn status(&self, bundle_id: &str) -> AutomationState {
        state_of(reflex_act::mac::automation_consent(bundle_id))
    }

    fn request(&self, bundle_id: &str) -> AutomationState {
        state_of(reflex_act::mac::request_automation(bundle_id))
    }
}
