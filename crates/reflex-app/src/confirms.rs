//! Ask once, then remember (D40). Many everyday routines press Return in a
//! switcher, a palette or a date field, and the gate cannot know what that
//! Return does (`submit:unknown-effect`). After the user said yes once for
//! that step of that routine, the same question for the same step is
//! answered yes without a prompt.
//!
//! Remembered only when all of these hold:
//!
//! - every reason of the gate is one of [`REMEMBERABLE_REASONS`] (never a
//!   declared risk, a chord, a secure or `secure-unknown` field, a word);
//! - the step belongs to a routine run at tier 1 that is active and
//!   reversible, has no step with a declared risk and is not treated as
//!   irreversible by the matcher (never a planner step);
//! - the run is not a dry run.
//!
//! A menu routine ([`crate::menus`]) asks on first use: its command step
//! carries the declared risk `menu` (the store marks it; [`crate::menus::MenuGate`]
//! adds it for a routine stored without the marker), the prompt names the
//! app and the item ("Run Notes's menu item “Show Sidebar”?"), and a yes
//! is remembered like the above: reasons only [`MENU_REASON`] and/or
//! `submit:unknown-effect`, routine id starting with `menu.`, every
//! declared risk of the routine `menu`. Any other declared risk is never
//! remembered.
//!
//! The executor says which step a prompt is for ([`ConfirmAt`], through
//! [`Confirmer::confirm_at`]); nothing here counts steps itself. A yes
//! covers only the same routine, route index, step index, step action as
//! written and reasons: a prompt that differs in any of the five is asked
//! again. A prompt through plain [`Confirmer::confirm`] (planner steps, the
//! session's own prompts) never reads or writes the memory.
//!
//! What is kept: the routine id, the route and step indexes, the step's
//! action as written in the routine (placeholders, never their values) and
//! the reasons. No request text, no slot value. It lives in `confirms.json` in the Reflex
//! support folder; `reflex confirms list | forget <routine> | clear`.

use reflex_types::{ConfirmAt, Confirmer, GateDecision, RoutineId};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// The gate reasons a yes may be remembered for.
pub const REMEMBERABLE_REASONS: &[&str] = &["submit:unknown-effect"];

/// The gate's reason for a menu routine's command step: the declared risk
/// `menu`, remembered for menu routines only.
pub const MENU_REASON: &str = "declared:menu";

/// The file name in the support folder.
pub const FILE_NAME: &str = "confirms.json";

/// One remembered yes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Remembered {
    /// The routine.
    pub routine: RoutineId,
    /// The index of the route within the routine, as written.
    pub route: usize,
    /// The index of the step within that route.
    pub step: usize,
    /// The step's action as written in the routine, before slots are
    /// filled: an edited step no longer matches.
    pub action: String,
    /// The gate's reasons, sorted.
    pub reasons: Vec<String>,
}

/// True when a yes to these reasons may be remembered: not empty, and every
/// one is in [`REMEMBERABLE_REASONS`].
pub fn rememberable(reasons: &[String]) -> bool {
    !reasons.is_empty()
        && reasons
            .iter()
            .all(|r| REMEMBERABLE_REASONS.contains(&r.as_str()))
}

/// True when a yes to these reasons may be remembered in this run: not
/// empty, and each one is in [`REMEMBERABLE_REASONS`], or is
/// [`MENU_REASON`] in a menu routine's run.
pub fn rememberable_in(scope: &RunScope, reasons: &[String]) -> bool {
    !reasons.is_empty()
        && reasons.iter().all(|r| {
            REMEMBERABLE_REASONS.contains(&r.as_str()) || (r == MENU_REASON && scope.menu.is_some())
        })
}

fn sorted(reasons: &[String]) -> Vec<String> {
    let mut r = reasons.to_vec();
    r.sort();
    r.dedup();
    r
}

/// The remembered yeses, in memory and in a file.
#[derive(Debug, Default)]
pub struct ConfirmMemory {
    path: Option<PathBuf>,
    entries: Mutex<Vec<Remembered>>,
}

impl ConfirmMemory {
    /// Kept in memory only (tests, the fixture target).
    pub fn in_memory() -> Self {
        ConfirmMemory::default()
    }

    /// Kept in `path`, read now. A missing or unreadable file is an empty
    /// memory: nothing is answered automatically.
    pub fn at(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let entries = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice::<Vec<Remembered>>(&b).ok())
            .unwrap_or_default();
        ConfirmMemory {
            path: Some(path),
            entries: Mutex::new(entries),
        }
    }

    /// `confirms.json` in the support folder, when there is one.
    pub fn default_location() -> Option<PathBuf> {
        crate::paths::support_dir().map(|d| d.join(FILE_NAME))
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Remembered>> {
        self.entries.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Everything remembered.
    pub fn list(&self) -> Vec<Remembered> {
        self.lock().clone()
    }

    fn entry(routine: &RoutineId, at: &ConfirmAt, reasons: &[String]) -> Remembered {
        Remembered {
            routine: routine.clone(),
            route: at.route,
            step: at.step,
            action: at.action.clone(),
            reasons: sorted(reasons),
        }
    }

    /// True when a yes is remembered for this routine, route, step, action
    /// and exactly these reasons: all five equal.
    pub fn covers(&self, routine: &RoutineId, at: &ConfirmAt, reasons: &[String]) -> bool {
        let wanted = Self::entry(routine, at, reasons);
        self.lock().contains(&wanted)
    }

    /// Remembers a yes and saves.
    pub fn remember(&self, routine: &RoutineId, at: &ConfirmAt, reasons: &[String]) {
        let entry = Self::entry(routine, at, reasons);
        let mut all = self.lock();
        if !all.contains(&entry) {
            all.push(entry);
            all.sort_by(|a, b| {
                (a.routine.as_str(), a.route, a.step).cmp(&(b.routine.as_str(), b.route, b.step))
            });
            let _ = self.save(&all);
        }
    }

    /// Forgets every yes for a routine. The number forgotten.
    pub fn forget(&self, routine: &str) -> Result<usize, String> {
        let mut all = self.lock();
        let before = all.len();
        all.retain(|r| r.routine.as_str() != routine.trim());
        let n = before - all.len();
        if n > 0 {
            self.save(&all)?;
        }
        Ok(n)
    }

    /// Forgets everything. The number forgotten.
    pub fn clear(&self) -> Result<usize, String> {
        let mut all = self.lock();
        let n = all.len();
        all.clear();
        self.save(&all)?;
        Ok(n)
    }

    fn save(&self, all: &[Remembered]) -> Result<(), String> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        write_atomically(
            path,
            &serde_json::to_vec_pretty(all).map_err(|e| e.to_string())?,
        )
    }
}

fn write_atomically(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, bytes).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())
}

/// The routine running, set by the session around each routine run.
#[derive(Debug, Clone)]
pub struct RunScope {
    /// The routine.
    pub routine: RoutineId,
    /// True when a yes for one of its steps may be remembered and used
    /// (see the module documentation).
    pub eligible: bool,
    /// For a menu routine (id `menu.…`): what its prompt names.
    pub menu: Option<MenuPrompt>,
    /// The apps the routine acts on, bundle id and display name: a
    /// question names them by their names (see [`plain_question`]).
    pub apps: Vec<(String, String)>,
}

/// The executor's sentence as a question for the user. Only two known
/// positions are rewritten, and only where the identifier there equals a
/// bundle id of the routine's own `apps` exactly: the target of a leading
/// `Quit`, `Launch` or `Hide`, and a trailing ` in <app>`. Each becomes
/// the app's display name, and the app is said once when it is also the
/// target ("Quit Slack in Slack" is "Quit Slack?"). Nothing else changes:
/// quoted text, typed values, file names, URLs and any dotted word that is
/// not one of those identifiers in those places stay as they are. It ends
/// with a question mark.
pub fn plain_question(description: &str, apps: &[(String, String)]) -> String {
    let name_of = |id: &str| {
        apps.iter()
            .find(|(b, _)| !b.is_empty() && b.eq_ignore_ascii_case(id))
            .map(|(_, n)| n.clone())
    };
    let mut s = description.trim_end().to_owned();
    // The app the step acts in: the whole tail after the last " in ".
    let mut app = None;
    if let Some(i) = s.rfind(" in ") {
        if let Some(n) = name_of(&s[i + 4..]) {
            app = Some(n);
            s.truncate(i);
        }
    }
    // The app a quit, launch or hide targets: the whole rest.
    let mut target = None;
    for verb in ["Quit ", "Launch ", "Hide "] {
        if let Some(rest) = s.strip_prefix(verb) {
            if let Some(n) = name_of(rest) {
                s = format!("{verb}{n}");
                target = Some(n);
            }
            break;
        }
    }
    if let Some(a) = app {
        if target.as_deref() != Some(a.as_str()) {
            s = format!("{s} in {a}");
        }
    }
    if s.ends_with('?') {
        s
    } else {
        format!("{s}?")
    }
}

/// What the first-use prompt of a menu routine names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuPrompt {
    /// The app's display name.
    pub app: String,
    /// The menu item's title as written in the app.
    pub item: String,
}

impl MenuPrompt {
    /// "Run Notes's menu item “Show Sidebar”?"
    pub fn question(&self) -> String {
        format!(
            "Run {}'s menu item \u{201c}{}\u{201d}?",
            self.app, self.item
        )
    }
}

/// The session's view of the routine running, shared with the confirmer.
pub type Scope = Arc<Mutex<Option<RunScope>>>;

/// The executor's confirmer: for a routine step ([`Confirmer::confirm_at`])
/// answers a remembered yes, remembers a new one, and asks `inner`
/// otherwise. Plain [`Confirmer::confirm`] always asks `inner`.
pub struct RememberingConfirmer {
    /// Asks the user.
    pub inner: Arc<dyn Confirmer>,
    /// What was remembered; `None`: nothing is (every prompt asks).
    pub memory: Option<Arc<ConfirmMemory>>,
    /// The routine running.
    pub scope: Scope,
}

impl Confirmer for RememberingConfirmer {
    fn confirm(&self, description: &str, decision: &GateDecision) -> bool {
        let apps = self
            .scope
            .lock()
            .ok()
            .and_then(|s| s.as_ref().map(|s| s.apps.clone()))
            .unwrap_or_default();
        self.inner
            .confirm(&plain_question(description, &apps), decision)
    }

    fn confirm_at(&self, description: &str, decision: &GateDecision, at: &ConfirmAt) -> bool {
        let scope = self.scope.lock().ok().and_then(|s| s.clone());
        // A menu item's prompt names the app and the item.
        let question = scope
            .as_ref()
            .and_then(|s| s.menu.as_ref())
            .filter(|_| decision.reasons.iter().any(|r| r == MENU_REASON))
            .map(MenuPrompt::question);
        let plain = plain_question(
            description,
            scope.as_ref().map(|s| s.apps.as_slice()).unwrap_or(&[]),
        );
        let description = question.as_deref().unwrap_or(&plain);
        let remembering = scope
            .filter(|s| s.eligible && rememberable_in(s, &decision.reasons))
            .zip(self.memory.as_ref());
        let Some((scope, memory)) = remembering else {
            return self.inner.confirm_at(description, decision, at);
        };
        if memory.covers(&scope.routine, at, &decision.reasons) {
            return true;
        }
        let yes = self.inner.confirm_at(description, decision, at);
        if yes {
            memory.remember(&scope.routine, at, &decision.reasons);
        }
        yes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_unknown_effect_submits_are_rememberable() {
        let r = |x: &[&str]| x.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(rememberable(&r(&["submit:unknown-effect"])));
        assert!(!rememberable(&r(&[])));
        for never in [
            "declared:send",
            "chord:cmd+q",
            "ctrl-chord:ctrl+x",
            "secure-field",
            "secure-unknown",
            "word:delete",
            "unknown-target",
        ] {
            assert!(
                !rememberable(&r(&["submit:unknown-effect", never])),
                "{never}"
            );
        }
    }

    #[test]
    fn a_question_names_apps_never_bundle_ids_and_says_the_app_once() {
        let slack = vec![("com.tinyspeck.slackmacgap".to_string(), "Slack".to_string())];
        assert_eq!(
            plain_question(
                "Quit com.tinyspeck.slackmacgap in com.tinyspeck.slackmacgap",
                &slack
            ),
            "Quit Slack?"
        );
        assert_eq!(
            plain_question("Quit com.tinyspeck.slackmacgap", &slack),
            "Quit Slack?"
        );
        assert_eq!(
            plain_question("Press \"Send\" in com.tinyspeck.slackmacgap", &slack),
            "Press \"Send\" in Slack?"
        );
        assert_eq!(plain_question("Did you say it?", &[]), "Did you say it?");
    }

    #[test]
    fn user_content_in_a_question_is_never_rewritten() {
        let slack = vec![("com.tinyspeck.slackmacgap".to_string(), "Slack".to_string())];
        // A typed value holding a dotted token, and the bundle id itself
        // inside quotes: shown as they are.
        assert_eq!(
            plain_question(
                "Type \"notes.final.txt and com.tinyspeck.slackmacgap\" into the focused field in com.tinyspeck.slackmacgap",
                &slack
            ),
            "Type \"notes.final.txt and com.tinyspeck.slackmacgap\" into the focused field in Slack?"
        );
        assert_eq!(
            plain_question("Press \"in com.tinyspeck.slackmacgap\"", &slack),
            "Press \"in com.tinyspeck.slackmacgap\"?"
        );
        // A URL and an id the routine does not list: unchanged.
        assert_eq!(
            plain_question("Open https://example.com/a.b.c", &slack),
            "Open https://example.com/a.b.c?"
        );
        assert_eq!(
            plain_question("Quit com.example.other in com.example.other", &slack),
            "Quit com.example.other in com.example.other?"
        );
        // Not the whole target: left alone.
        assert_eq!(
            plain_question("Launch com.tinyspeck.slackmacgap.helper", &slack),
            "Launch com.tinyspeck.slackmacgap.helper?"
        );
    }

    fn at(route: usize, step: usize, action: &str) -> ConfirmAt {
        ConfirmAt {
            route,
            step,
            action: action.into(),
        }
    }

    #[test]
    fn the_file_holds_ids_positions_actions_and_reasons_only_and_survives_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        let m = ConfirmMemory::at(&path);
        let reasons = vec!["submit:unknown-effect".to_string()];
        let id = RoutineId::from("example.open_note");
        m.remember(&id, &at(0, 2, "press return"), &reasons);
        let again = ConfirmMemory::at(&path);
        assert!(again.covers(&id, &at(0, 2, "press return"), &reasons));
        assert!(!again.covers(&id, &at(0, 1, "press return"), &reasons));
        let text = std::fs::read_to_string(&path).unwrap();
        let v: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            v,
            serde_json::json!([{
                "routine": "example.open_note",
                "route": 0,
                "step": 2,
                "action": "press return",
                "reasons": ["submit:unknown-effect"]
            }])
        );
        assert_eq!(again.forget("example.open_note").unwrap(), 1);
        assert!(ConfirmMemory::at(&path).list().is_empty());
    }

    #[test]
    fn a_file_in_an_older_shape_is_an_empty_memory() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        std::fs::write(
            &path,
            r#"[{"routine":"example.x","step":0,"reasons":["submit:unknown-effect"]}]"#,
        )
        .unwrap();
        assert!(ConfirmMemory::at(&path).list().is_empty());
    }

    /// Counts the prompts and answers yes.
    #[derive(Default)]
    struct Yes(std::sync::atomic::AtomicUsize);

    impl Confirmer for Yes {
        fn confirm(&self, _d: &str, _g: &GateDecision) -> bool {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            true
        }
    }

    fn remembering(eligible: bool) -> (RememberingConfirmer, Arc<Yes>) {
        let yes = Arc::new(Yes::default());
        let c = RememberingConfirmer {
            inner: yes.clone(),
            memory: Some(Arc::new(ConfirmMemory::in_memory())),
            scope: Arc::new(Mutex::new(Some(RunScope {
                routine: RoutineId::from("example.switch"),
                eligible,
                menu: None,
                apps: Vec::new(),
            }))),
        };
        (c, yes)
    }

    fn submit() -> GateDecision {
        GateDecision {
            verdict: reflex_types::Verdict::Confirm,
            reasons: vec!["submit:unknown-effect".into()],
            countdown_ms: 3000,
        }
    }

    fn asked(y: &Yes) -> usize {
        y.0.load(std::sync::atomic::Ordering::SeqCst)
    }

    #[test]
    fn a_yes_covers_only_the_same_route_step_action_and_reasons() {
        let (c, yes) = remembering(true);
        let d = submit();
        assert!(c.confirm_at("x", &d, &at(0, 2, "press return")));
        assert_eq!(asked(&yes), 1, "the first time asks");
        assert!(c.confirm_at("x", &d, &at(0, 2, "press return")));
        assert_eq!(asked(&yes), 1, "the same step is answered");

        c.confirm_at("x", &d, &at(1, 2, "press return"));
        assert_eq!(asked(&yes), 2, "another route asks");
        c.confirm_at("x", &d, &at(0, 2, "press tab"));
        assert_eq!(asked(&yes), 3, "an edited action asks");
        c.confirm_at("x", &d, &at(0, 1, "press return"));
        assert_eq!(asked(&yes), 4, "another step asks");
        let mut other = d.clone();
        other.reasons.push("word:delete".into());
        c.confirm_at("x", &other, &at(0, 2, "press return"));
        assert_eq!(asked(&yes), 5, "other reasons ask");

        c.confirm("x", &d);
        assert_eq!(asked(&yes), 6, "plain confirm always asks");
        let before = c.memory.as_ref().unwrap().list().len();
        c.confirm("x", &d);
        assert_eq!(
            c.memory.as_ref().unwrap().list().len(),
            before,
            "and never remembers"
        );
    }

    #[test]
    fn plain_confirm_never_reads_the_memory() {
        let (c, yes) = remembering(true);
        let d = submit();
        c.confirm_at("x", &d, &at(0, 0, "press return"));
        assert_eq!(asked(&yes), 1);
        c.confirm("x", &d);
        c.confirm("x", &d);
        assert_eq!(asked(&yes), 3, "a remembered yes is not used by confirm");
    }

    #[test]
    fn an_ineligible_run_neither_reads_nor_writes() {
        let (c, yes) = remembering(false);
        let d = submit();
        let a = at(0, 0, "press return");
        c.memory
            .as_ref()
            .unwrap()
            .remember(&RoutineId::from("example.switch"), &a, &d.reasons);
        c.confirm_at("x", &d, &a);
        c.confirm_at("x", &d, &a);
        assert_eq!(asked(&yes), 2);
        assert_eq!(c.memory.as_ref().unwrap().list().len(), 1);
    }
}
