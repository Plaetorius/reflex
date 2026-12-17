//! Where data may go: every destination of a planner setup, for display in
//! Settings, and the loopback test that decides what counts as local.
//!
//! The list is computed from configuration alone. It names what *may* be
//! sent under that configuration, not what was sent: a request that never
//! reaches tier 3 sends nothing.

use crate::anthropic::AnthropicConfig;
use crate::engine::PlannerConfig;
use crate::openai::OpenAiConfig;
use reflex_types::{Capabilities, PlanBackend};

/// The host part of a URL, with its port when it has one, lowercased:
/// `https://API.example.com:8443/v1` gives `api.example.com:8443`. `None`
/// when the URL has no `scheme://` or no host, or carries user info.
pub fn url_host(url: &str) -> Option<String> {
    let (_, rest) = url.trim().split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    Some(authority.to_ascii_lowercase())
}

/// The host without its port: `[::1]:8080` gives `::1`, `localhost:1234`
/// gives `localhost`.
fn bare_host(host: &str) -> &str {
    if let Some(rest) = host.strip_prefix('[') {
        return rest.split(']').next().unwrap_or("");
    }
    // A bare IPv6 address has several colons and no port.
    if host.matches(':').count() > 1 {
        return host;
    }
    match host.rsplit_once(':') {
        Some((h, port)) if port.chars().all(|c| c.is_ascii_digit()) => h,
        _ => host,
    }
}

/// True when `host` (with or without a port) is this machine's loopback
/// interface: `localhost`, any `127.x.x.x` address or `::1`.
pub fn is_loopback_host(host: &str) -> bool {
    let h = bare_host(host.trim()).to_ascii_lowercase();
    if h == "localhost" {
        return true;
    }
    match h.parse::<std::net::IpAddr>() {
        Ok(ip) => ip.is_loopback(),
        Err(_) => false,
    }
}

/// True when `url` points at this machine's loopback interface, so data
/// sent there does not leave the machine.
pub fn is_local_url(url: &str) -> bool {
    url_host(url).is_some_and(|h| is_loopback_host(&h))
}

/// A kind of data that may be sent to a destination.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DataKind {
    /// The user's request text.
    RequestText,
    /// The target app's accessibility tree, secure values scrubbed.
    Tree,
    /// The target app's map: landmarks, links, URL schemes.
    AppMap,
    /// Screen frames of the target app's window.
    Frames,
    /// The audio of the held utterance.
    Audio,
    /// Spellings of names the user may say.
    Vocabulary,
    /// The user's custom instructions and the note for the target app.
    Instructions,
    /// Earlier requests' text and how they ended.
    RecentRequests,
    /// Saved routines' ids, sentences and a few phrases (routine picks).
    RoutineList,
    /// Names of installed apps (spoken forms).
    AppNames,
}

impl DataKind {
    /// A short label for Settings.
    pub fn label(self) -> &'static str {
        match self {
            DataKind::RequestText => "request text",
            DataKind::Tree => "accessibility tree",
            DataKind::AppMap => "app map",
            DataKind::Frames => "screen frames",
            DataKind::Audio => "spoken audio",
            DataKind::Vocabulary => "vocabulary",
            DataKind::Instructions => "custom instructions",
            DataKind::RecentRequests => "recent requests",
            DataKind::RoutineList => "routine list",
            DataKind::AppNames => "app names",
        }
    }
}

/// One place data may go.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Destination {
    /// The provider's name, for example `anthropic` or `lm-studio`.
    pub provider: String,
    /// What it is used for: `planning`, `routine pick` or `spoken forms`.
    pub purpose: &'static str,
    /// Host and port, as in the configured base URL.
    pub host: String,
    /// True when the host is this machine's loopback interface: the data
    /// does not leave the machine and nothing is spent.
    pub local: bool,
    /// What may be sent there.
    pub data: Vec<DataKind>,
}

/// A configured provider, as far as data flow is concerned.
#[derive(Debug, Clone, PartialEq)]
pub enum ProviderSetting {
    /// Claude over the Anthropic Messages API (text only).
    Anthropic(AnthropicConfig),
    /// An OpenAI-compatible chat-completions server (text only).
    OpenAiCompatible(OpenAiConfig),
    /// Any other provider the app runs, such as a realtime one.
    Other {
        /// Its name.
        name: String,
        /// Its base URL.
        base_url: String,
        /// What its sessions take besides text.
        capabilities: Capabilities,
    },
}

impl ProviderSetting {
    fn name(&self) -> String {
        match self {
            ProviderSetting::Anthropic(_) => crate::anthropic::PROVIDER_NAME.to_owned(),
            ProviderSetting::OpenAiCompatible(c) => c.label.clone(),
            ProviderSetting::Other { name, .. } => name.clone(),
        }
    }

    fn base_url(&self) -> &str {
        match self {
            ProviderSetting::Anthropic(c) => &c.base_url,
            ProviderSetting::OpenAiCompatible(c) => &c.base_url,
            ProviderSetting::Other { base_url, .. } => base_url,
        }
    }

    fn capabilities(&self) -> Capabilities {
        match self {
            ProviderSetting::Other { capabilities, .. } => *capabilities,
            _ => Capabilities::default(),
        }
    }

    fn destination(&self, purpose: &'static str, data: Vec<DataKind>) -> Destination {
        let host = url_host(self.base_url()).unwrap_or_else(|| "(invalid URL)".to_owned());
        let local = match self {
            ProviderSetting::OpenAiCompatible(c) => c.is_local(),
            _ => is_loopback_host(&host),
        };
        Destination {
            provider: self.name(),
            purpose,
            local,
            host,
            data,
        }
    }
}

/// What the app has switched on, for [`destinations`].
#[derive(Debug, Clone, PartialEq)]
pub struct DataFlowConfig {
    /// The planner's provider; `None` while the cloud fallback is off.
    pub planner: Option<ProviderSetting>,
    /// The planner's settings (app list, frames).
    pub planner_config: PlannerConfig,
    /// The backend the planner runs.
    pub backend: PlanBackend,
    /// A vocabulary block is passed with requests.
    pub vocabulary: bool,
    /// Custom instructions are passed with requests.
    pub instructions: bool,
    /// Recent requests are passed with requests.
    pub recent_requests: bool,
    /// The provider routine picks go to (D38), when on.
    pub routine_pick: Option<ProviderSetting>,
    /// The provider spoken forms go to (D35), when on.
    pub spoken_forms: Option<ProviderSetting>,
}

impl Default for DataFlowConfig {
    fn default() -> Self {
        DataFlowConfig {
            planner: None,
            planner_config: PlannerConfig::default(),
            backend: PlanBackend::Text,
            vocabulary: false,
            instructions: false,
            recent_requests: false,
            routine_pick: None,
            spoken_forms: None,
        }
    }
}

/// Every place data may go under `cfg`, with what may be sent to each.
/// Empty when nothing is switched on. A planner whose app list is empty
/// can plan nothing and is left out. Frames are listed only for the
/// realtime backend on a provider that takes them, with frames allowed and
/// at least one app on the frame list.
pub fn destinations(cfg: &DataFlowConfig) -> Vec<Destination> {
    let mut out = Vec::new();
    let pc = &cfg.planner_config;
    let plans_something = pc.plan_apps.as_ref().is_none_or(|l| !l.is_empty());
    if let (Some(p), true) = (&cfg.planner, plans_something) {
        let mut data = vec![DataKind::RequestText, DataKind::Tree, DataKind::AppMap];
        let caps = p.capabilities();
        let realtime = cfg.backend == PlanBackend::Realtime;
        if realtime && caps.frames && pc.allow_frames && !pc.frame_apps.is_empty() {
            data.push(DataKind::Frames);
        }
        if realtime && caps.audio && caps.frames && pc.allow_frames {
            data.push(DataKind::Audio);
        }
        for (on, kind) in [
            (cfg.vocabulary, DataKind::Vocabulary),
            (cfg.instructions, DataKind::Instructions),
            (cfg.recent_requests, DataKind::RecentRequests),
        ] {
            if on {
                data.push(kind);
            }
        }
        out.push(p.destination("planning", data));
    }
    if let Some(p) = &cfg.routine_pick {
        out.push(p.destination(
            "routine pick",
            vec![DataKind::RequestText, DataKind::RoutineList],
        ));
    }
    if let Some(p) = &cfg.spoken_forms {
        out.push(p.destination("spoken forms", vec![DataKind::AppNames]));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_and_loopback() {
        assert_eq!(
            url_host("https://API.example.com:8443/v1").as_deref(),
            Some("api.example.com:8443")
        );
        assert_eq!(url_host("http://user@host/").as_deref(), None);
        assert_eq!(url_host("no-scheme").as_deref(), None);
        for local in [
            "localhost",
            "localhost:1234",
            "127.0.0.1",
            "127.1.2.3:11434",
            "[::1]:8080",
            "::1",
        ] {
            assert!(is_loopback_host(local), "{local}");
        }
        for remote in [
            "localhost.example.com",
            "128.0.0.1",
            "0.0.0.0",
            "api.openai.com",
            "10.0.0.2:1234",
        ] {
            assert!(!is_loopback_host(remote), "{remote}");
        }
        assert!(is_local_url("http://localhost:1234/v1"));
        assert!(!is_local_url("https://api.example.com/v1"));
    }
}
