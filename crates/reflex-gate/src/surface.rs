//! Where the target lives: native controls, or web content whose roles,
//! titles and key handlers the page itself sets.
//!
//! The full-read and text-edit rules of [`crate::WordGate`] lower a verdict
//! from the element's role (a `Link` navigates, a `ColumnHeader` sorts, a
//! `TextField` edits text). A web page can give any element any role and
//! bind any key, so those rules clear nothing unless the target is known to
//! be [`Surface::Native`]. Unknown asks.
//!
//! `reflex_types::GateInput` does not carry this fact, so
//! [`reflex_types::SafetyGate::assess`] judges every input as
//! [`Surface::Unknown`]. The executor passes it as a
//! [`reflex_types::GateContext`] to [`reflex_types::SafetyGate::assess_in`],
//! which `WordGate` classifies with [`Surface::classify`];
//! [`crate::WordGate::assess_on`] takes the surface explicitly.

/// Where the target element lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Surface {
    /// A native control: the app is not a browser or an Electron app, and
    /// the element has no `WebArea` ancestor in a fully read tree.
    Native,
    /// Web content: a `WebArea` ancestor, or a browser or Electron app.
    Web,
    /// Not known. Treated as web: the role-based rules do not apply.
    #[default]
    Unknown,
}

/// Bundle identifiers of browsers and of apps built on web content
/// (Electron, CEF), whose whole window is a page. Their elements are web
/// content even when the tree read shows no `WebArea` ancestor. The list is
/// a backstop, not the main test: these apps also show a `WebArea` in their
/// tree, and an app missing here still needs a read path with no `WebArea`
/// ancestor to count as native.
#[rustfmt::skip]
pub const WEB_BUNDLE_IDS: &[&str] = &[
    // Browsers.
    "com.apple.Safari", "com.apple.SafariTechnologyPreview", "com.google.Chrome",
    "com.google.Chrome.beta", "com.google.Chrome.dev", "com.google.Chrome.canary",
    "org.chromium.Chromium", "org.mozilla.firefox", "org.mozilla.firefoxdeveloperedition",
    "org.mozilla.nightly", "com.microsoft.edgemac", "com.brave.Browser",
    "company.thebrowser.Browser", "com.operasoftware.Opera", "com.vivaldi.Vivaldi",
    // Electron and CEF apps.
    "com.tinyspeck.slackmacgap", "com.hnc.Discord", "com.microsoft.VSCode", "notion.id",
    "com.spotify.client", "com.figma.Desktop", "md.obsidian", "com.microsoft.teams2",
    "com.microsoft.teams", "com.github.GitHubClient", "com.anthropic.claudefordesktop",
];

/// Roles that hold web content. Compared ignoring case and a leading `AX`.
pub const WEB_AREA_ROLES: &[&str] = &["WebArea"];

impl Surface {
    /// Classifies a target from two facts the executor can read:
    ///
    /// - `bundle_id`: the target app's bundle identifier, when known;
    /// - `web_area_ancestor`: whether the element has an ancestor whose role
    ///   is in [`WEB_AREA_ROLES`], `None` when the path to it was not read.
    ///
    /// A `WebArea` ancestor or a bundle id in [`WEB_BUNDLE_IDS`] is
    /// [`Surface::Web`]. [`Surface::Native`] needs both facts known: a
    /// bundle id not on the list and no `WebArea` ancestor. Anything else is
    /// [`Surface::Unknown`].
    pub fn classify(bundle_id: Option<&str>, web_area_ancestor: Option<bool>) -> Surface {
        let web_app = bundle_id.is_some_and(|b| {
            let b = b.trim();
            WEB_BUNDLE_IDS.iter().any(|w| w.eq_ignore_ascii_case(b))
        });
        if web_area_ancestor == Some(true) || web_app {
            return Surface::Web;
        }
        match (bundle_id.map(str::trim), web_area_ancestor) {
            (Some(b), Some(false)) if !b.is_empty() => Surface::Native,
            _ => Surface::Unknown,
        }
    }

    /// True when `role` holds web content ([`WEB_AREA_ROLES`]), ignoring
    /// case and a leading `AX`.
    pub fn is_web_area_role(role: &str) -> bool {
        let r = role.trim();
        let r = r
            .strip_prefix("AX")
            .or_else(|| r.strip_prefix("ax"))
            .unwrap_or(r);
        WEB_AREA_ROLES.iter().any(|w| w.eq_ignore_ascii_case(r))
    }
}
