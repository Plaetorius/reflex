//! `reflex doctor`: permissions, the fallback key (present or not, never
//! printed), spend, speech models and where the files are. Nothing here
//! prompts for a permission or changes anything.

use crate::config::Config;
use crate::{fallback, paths};

/// One line of the report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    /// What was checked.
    pub name: String,
    /// True when it is fine.
    pub ok: bool,
    /// What was found, and what to do when it is not fine.
    pub detail: String,
}

fn check(name: &str, ok: bool, detail: impl Into<String>) -> Check {
    Check {
        name: name.to_owned(),
        ok,
        detail: detail.into(),
    }
}

/// True when this process runs from inside an app bundle
/// (`….app/Contents/MacOS/reflex`), which is the process macOS asks about.
pub fn in_bundle() -> bool {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.ends_with("Contents/MacOS")))
        .unwrap_or(false)
}

/// Speech is optional: typed requests work without it. A missing helper or
/// missing models is one status line (marked fine), never a failure.
pub fn speech_checks() -> Vec<Check> {
    let helper = reflex_voice::locate::locate_helper();
    let models = reflex_voice::locate::models_dir().map(|d| {
        let eou = d.join("parakeet-eou-120m-coreml").is_dir();
        let tdt = d.join("parakeet-tdt-0.6b-v2-coreml").is_dir();
        (d, eou, tdt)
    });
    match (helper, models) {
        (Ok(p), Ok((d, true, true))) => vec![
            check("Speech helper", true, format!("found at {}", p.display())),
            check(
                "Speech models",
                true,
                format!("{} (both present)", d.display()),
            ),
            check("Speech start", true, crate::cli::SPEECH_GAP),
            if crate::cli::phrase_model_present(&d) {
                check(
                    "Phrases",
                    true,
                    "the recognizer prefers the command phrases of your routines",
                )
            } else {
                check(
                    "Phrases",
                    true,
                    format!(
                        "off (recognition works without): {} is missing; run {}",
                        crate::cli::PHRASE_MODEL,
                        crate::cli::PHRASE_MODEL_COMMAND
                    ),
                )
            },
        ],
        (helper, models) => {
            let mut why = Vec::new();
            if let Err(e) = helper {
                why.push(e.to_string());
            }
            match models {
                Ok((d, eou, tdt)) if !(eou && tdt) => why.push(format!(
                    "models missing in {}: run {}",
                    d.display(),
                    reflex_voice::locate::DOWNLOAD_COMMAND
                )),
                Err(e) => why.push(e.to_string()),
                Ok(_) => {}
            }
            vec![check(
                "Speech",
                true,
                format!(
                    "off (optional: typed requests work without it). To turn it on: {}",
                    why.join("; ")
                ),
            )]
        }
    }
}

/// Reads the permissions of this process. Behind a trait so the serve
/// protocol can be tested without real permissions.
pub trait PermissionSource: Send + Sync {
    /// The permissions now. Never prompts and never caches.
    fn read(&self) -> crate::protocol::Permissions;
}

/// The real checks, the same `doctor` makes: `AXIsProcessTrusted` and the
/// Input Monitoring preflight, both from reflex-act, neither prompting.
#[derive(Debug, Default, Clone, Copy)]
pub struct ProcessPermissions;

impl PermissionSource for ProcessPermissions {
    fn read(&self) -> crate::protocol::Permissions {
        #[cfg(target_os = "macos")]
        return crate::protocol::Permissions {
            accessibility: reflex_act::mac::accessibility_trusted(),
            input_monitoring: reflex_act::mac::input_monitoring_permitted(),
        };
        #[cfg(not(target_os = "macos"))]
        crate::protocol::Permissions {
            accessibility: false,
            input_monitoring: false,
        }
    }
}

/// The permission checks. `who` names the process macOS asks about: the
/// terminal for the CLI, Reflex.app for the bundle.
pub fn permissions() -> Vec<Check> {
    let mut out = Vec::new();
    #[cfg(target_os = "macos")]
    {
        let who = if in_bundle() {
            "Reflex.app"
        } else {
            "the terminal (or app) running this command"
        };
        let ax = reflex_act::mac::accessibility_trusted();
        out.push(check(
            "Accessibility",
            ax,
            if ax {
                "granted: Reflex can read and act on apps".to_owned()
            } else {
                format!(
                    "not granted: System Settings > Privacy & Security > Accessibility, add {who}. \
                     Needed to read apps, act on them, and catch the talk key and Return/Esc of the \
                     confirm prompt"
                )
            },
        ));
        let im = reflex_act::mac::input_monitoring_permitted();
        out.push(check(
            "Input Monitoring",
            im,
            if im {
                "granted: Esc twice can stop Reflex".to_owned()
            } else {
                format!(
                    "not granted: System Settings > Privacy & Security > Input Monitoring, add \
                     {who}. Without it real input is refused (Esc twice cannot be watched)"
                )
            },
        ));
        out.push(check(
            "Microphone",
            true,
            format!(
                "not read here (reading it needs the speech helper running): the first press of \
                 the talk key asks for {who}; if refused, System Settings > Privacy & Security > \
                 Microphone"
            ),
        ));
    }
    #[cfg(not(target_os = "macos"))]
    out.push(check("Permissions", false, "only macOS is supported"));
    out
}

/// Every check, in report order.
pub fn checks(config: &Config) -> Vec<Check> {
    let mut out = permissions();
    let fb = fallback::build(&config.fallback);
    out.push(check(
        "Fallback",
        fb.planner.is_some() || config.fallback.provider == crate::config::FallbackProvider::None,
        fb.note,
    ));
    out.push(check(
        "Routine pick",
        true,
        match (&fb.picker, config.fallback.plan_steps) {
            (Some(_), false) => "on: the model picks among existing routines; step planning off",
            (Some(_), true) => "on, then step planning when no routine fits (plan_steps)",
            (None, _) => "off: needs fallback.provider anthropic in a build with that feature",
        },
    ));
    let key = fallback::key_present();
    out.push(check(
        "Anthropic key",
        key,
        if key {
            "present (Keychain or ANTHROPIC_API_KEY); not shown"
        } else {
            "absent: add it with `security add-generic-password -s dev.reflex.tier3 -a anthropic -w` \
             or set ANTHROPIC_API_KEY"
        },
    ));
    out.push(check("Spend", true, fallback::spend_line()));
    out.extend(speech_checks());
    out.push(check(
        "Keep audio",
        true,
        if config.keep_audio {
            "on: each talk-key press and its transcript are kept in the recordings folder \
             on this Mac, nothing is uploaded (`reflex recordings count|clear`)"
        } else {
            "off"
        },
    ));
    let shown = |p: Option<std::path::PathBuf>| {
        p.map(|p| {
            let state = if p.exists() { "" } else { " (not created yet)" };
            format!("{}{state}", p.display())
        })
        .unwrap_or_else(|| "unknown: HOME is not set".into())
    };
    out.push(check("Routes folder", true, shown(paths::routes_dir())));
    out.push(check("Entities file", true, shown(paths::entities_file())));
    out.push(check("Config file", true, shown(paths::config_file())));
    out.push(check("Request log", true, shown(paths::log_file())));
    out
}

/// The report as text.
pub fn render(checks: &[Check]) -> String {
    let mut s = String::new();
    for c in checks {
        s.push_str(&format!(
            "{:<4} {:<17} {}\n",
            if c.ok { "ok" } else { "--" },
            c.name,
            c.detail
        ));
    }
    s
}
