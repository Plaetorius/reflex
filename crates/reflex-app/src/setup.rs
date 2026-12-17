//! Building a session for a target: the headless fixture world, or this Mac.

use crate::session::{LoadSummary, Loaded, Parts, StoreLoader};
use fixture_app::{FixtureWorld, CONTACTS};
use reflex_act::{ExecConfig, ManualKillSwitch};
use reflex_ax::EventChecker;
use reflex_gate::WordGate;
use reflex_match::{CandidateItem, CandidateSource};
use reflex_store::{
    default_app_dirs, InstalledApp, SqliteStore, Startup, StartupReport, UserFiles,
};
use reflex_types::{
    AppId, AxSource, Confirmer, Entity, ExecMode, InputSink, ObjectType, Recorder, ResolvedBy,
    RoutineId, SlotType, SpeedMode, Store,
};
use std::path::PathBuf;
use std::sync::Arc;

/// Every app bundle in the standard app folders, from their `Info.plist`.
pub fn installed_apps() -> Vec<InstalledApp> {
    let mut out: Vec<InstalledApp> = Vec::new();
    for dir in default_app_dirs() {
        for a in reflex_ax::scan_url_schemes(&dir).apps {
            if !out
                .iter()
                .any(|o| o.bundle_id.eq_ignore_ascii_case(&a.bundle_id))
            {
                out.push(InstalledApp {
                    name: a.name,
                    bundle_id: a.bundle_id,
                    path: a.path,
                });
            }
        }
    }
    out
}

/// Installed apps as names the matcher may hear after a verb.
#[derive(Debug, Clone, Default)]
pub struct AppCandidates(pub Vec<InstalledApp>);

impl CandidateSource for AppCandidates {
    fn candidates(&self, object: ObjectType) -> Vec<CandidateItem> {
        if object != ObjectType::App {
            return Vec::new();
        }
        self.0
            .iter()
            .map(|a| CandidateItem::app(&a.name, &a.bundle_id))
            .collect()
    }
}

/// The fixture's contacts as cached entities, so `{person}` slots resolve
/// on the fixture target.
pub fn fixture_entities() -> Vec<Entity> {
    CONTACTS
        .iter()
        .map(|c| Entity {
            name: c.name.to_owned(),
            app: AppId::from(fixture_app::APP_ID),
            kind: SlotType::Contact,
            ids: [("user_id".to_owned(), c.id.to_owned())].into(),
            resolved_by: ResolvedBy::Api,
            last_used: None,
        })
        .collect()
}

fn summary_of(store: &SqliteStore, report: &StartupReport, sources: Vec<String>) -> LoadSummary {
    let mut s = crate::session::summarize(store, sources);
    s.skipped = report
        .skipped
        .iter()
        .map(|i| {
            let what = match &i.routine {
                Some(r) => format!("{} ({r})", i.file.display()),
                None => i.file.display().to_string(),
            };
            (what, i.message.clone())
        })
        .collect();
    s.warnings = report
        .warnings
        .iter()
        .chain(report.overrides.iter())
        .map(|i| i.to_string())
        .collect();
    s
}

/// Apps a loader added on demand since its last load, at their resolved
/// bundle location (the store verified it there).
#[derive(Debug, Default)]
struct FoundApps(std::sync::Mutex<Vec<InstalledApp>>);

impl FoundApps {
    fn clear(&self) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }

    /// Keeps an app the store took into its catalogue.
    fn note(&self, app: &InstalledApp, added: &reflex_store::FoundAppAdded) {
        match added {
            reflex_store::FoundAppAdded::Opens(_) | reflex_store::FoundAppAdded::NoRoutine => {
                let path = std::fs::canonicalize(&app.path).unwrap_or_else(|_| app.path.clone());
                let mut found = self.0.lock().unwrap_or_else(|e| e.into_inner());
                found.retain(|a| !a.bundle_id.eq_ignore_ascii_case(&app.bundle_id));
                found.push(InstalledApp {
                    path,
                    ..app.clone()
                });
            }
            reflex_store::FoundAppAdded::Refused(_) => {}
        }
    }

    /// `scanned` and the found apps, one per bundle id.
    fn with(&self, scanned: &[InstalledApp]) -> Vec<InstalledApp> {
        let mut all = scanned.to_vec();
        for a in self.0.lock().unwrap_or_else(|e| e.into_inner()).iter() {
            if !all
                .iter()
                .any(|s| s.bundle_id.eq_ignore_ascii_case(&a.bundle_id))
            {
                all.push(a.clone());
            }
        }
        all
    }
}

/// Loads the bundled maps (embedded in the build), the user's routes folder
/// and `entities.yaml`, and an "open" routine for every installed app, with
/// [`SqliteStore::load_at_start`].
pub struct DiskLoader {
    store: Arc<SqliteStore>,
    startup: Startup,
    found: FoundApps,
}

impl DiskLoader {
    /// A loader over the database at `db` (in memory when `None`), the
    /// user's files when given, and the installed apps.
    pub fn new(
        db: Option<PathBuf>,
        user: Option<UserFiles>,
        apps: Vec<InstalledApp>,
    ) -> Result<Self, String> {
        let store = match db {
            Some(p) => SqliteStore::open(p),
            None => SqliteStore::open_in_memory(),
        }
        .map_err(|e| e.to_string())?;
        if let Some(u) = &user {
            // First run: the routes folder and a commented entities file.
            let _ = u.create_missing();
        }
        Ok(DiskLoader {
            store: Arc::new(store),
            startup: Startup {
                user,
                installed_apps: apps,
                verbose: false,
            },
            found: FoundApps::default(),
        })
    }
}

impl StoreLoader for DiskLoader {
    fn store(&self) -> Option<Arc<dyn Store>> {
        Some(self.store.clone())
    }

    fn load(&self) -> Result<Loaded, String> {
        // Also syncs the vocabulary terms, with deterministic spoken forms
        // for new ones.
        let report = self
            .store
            .load_at_start_with_vocabulary(&self.startup, &reflex_match::vocab::spoken_forms)
            .map_err(|e| e.to_string())?;
        // A load starts again from the scan: apps found on demand are gone.
        self.found.clear();
        let mut sources = vec![format!(
            "bundled maps (built in): {}",
            report.bundled_maps.len()
        )];
        match &self.startup.user {
            Some(u) => sources.push(format!(
                "routes folder {}: {} files loaded",
                u.routes_dir.display(),
                report.user_files.len()
            )),
            None => sources.push("routes folder: not used".into()),
        }
        sources.push(format!("entities file: {} entries", report.entities));
        sources.push(format!(
            "generated \"open\" routines for installed apps: {}",
            report.generated
        ));
        let summary = summary_of(&self.store, &report, sources);
        Ok(Loaded {
            store: self.store.clone(),
            summary,
        })
    }

    fn add_found_app(
        &self,
        app: &reflex_store::InstalledApp,
    ) -> Result<reflex_store::FoundAppAdded, String> {
        let added = self.store.add_found_app(app).map_err(|e| e.to_string())?;
        self.found.note(app, &added);
        Ok(added)
    }

    fn menu_scan_state(&self, bundle_id: &str) -> Result<Option<(String, u64)>, String> {
        self.store
            .menu_scan_state(bundle_id)
            .map_err(|e| e.to_string())
    }

    fn menu_item_path(&self, id: &reflex_types::RoutineId) -> Option<Vec<String>> {
        self.store.menu_item_path(id)
    }

    fn add_menu_scan(
        &self,
        bundle_id: &str,
        version: &str,
        scan: &reflex_store::MenuRoutines,
    ) -> Result<usize, String> {
        self.store
            .add_menu_scan(bundle_id, version, scan)
            .map_err(|e| e.to_string())
    }

    fn forget_menu_routines(&self, bundle_id: &str) -> Result<bool, String> {
        self.store
            .forget_menu_routines(bundle_id)
            .map_err(|e| e.to_string())
    }

    fn note_app_version(
        &self,
        bundle_id: &str,
        version: &str,
    ) -> Result<Option<reflex_store::VersionChange>, String> {
        self.store
            .note_app_version(bundle_id, version)
            .map(Some)
            .map_err(|e| e.to_string())
    }

    fn installed_apps(&self) -> Vec<InstalledApp> {
        self.found.with(&self.startup.installed_apps)
    }

    fn learn_phrase(
        &self,
        phrase: &reflex_types::LearnedPhrase,
    ) -> Result<reflex_store::Learned, String> {
        self.store.learn_phrase(phrase).map_err(|e| e.to_string())
    }

    fn record_phrase_result(
        &self,
        phrase: &str,
        ok: bool,
    ) -> Result<reflex_store::PhraseResult, String> {
        self.store
            .record_phrase_result(phrase, ok)
            .map_err(|e| e.to_string())
    }

    fn forget_phrase(&self, phrase: &str) -> Result<bool, String> {
        self.store.forget_phrase(phrase).map_err(|e| e.to_string())
    }

    fn learned_phrases(&self) -> Result<Vec<reflex_types::LearnedPhrase>, String> {
        self.store.learned_phrases().map_err(|e| e.to_string())
    }

    fn export_phrases(
        &self,
        ctx: &reflex_store::ExportContext,
    ) -> Result<reflex_store::PhraseExport, String> {
        self.store.export_shareable(ctx).map_err(|e| e.to_string())
    }

    fn record_route(&self, routine: &RoutineId, route_key: &str, ok: bool, done_ms: Option<u64>) {
        // A run that passed without a measured time is not evidence either
        // way for the route's time-to-done.
        match (ok, done_ms) {
            (true, Some(ms)) => {
                let _ = self.store.record_route_run(routine, route_key, true, ms);
            }
            (true, None) => {}
            (false, _) => {
                let _ = self.store.record_route_run(routine, route_key, false, 0);
            }
        }
    }
}

impl DiskLoader {
    /// The store's vocabulary, for the corrector and for learning.
    pub fn terms(&self) -> Arc<dyn crate::vocab::TermStore> {
        Arc::new(SqliteTerms(self.store.clone()))
    }
}

/// [`crate::vocab::TermStore`] over the store.
pub struct SqliteTerms(pub Arc<SqliteStore>);

impl crate::vocab::TermStore for SqliteTerms {
    fn version(&self) -> Option<u64> {
        self.0.vocabulary_version().ok()
    }

    fn vocabulary(&self) -> Vec<reflex_types::Term> {
        self.0.vocabulary().unwrap_or_default()
    }

    fn project_terms(&self, dir: &std::path::Path) -> Vec<reflex_types::Term> {
        let Ok(terms) = reflex_store::project_terms(dir) else {
            return Vec::new();
        };
        let _ = self
            .0
            .set_project_terms(dir, &terms, &reflex_match::vocab::spoken_forms);
        terms
    }

    fn put_alias(&self, canonical: &str, alias: &reflex_types::Alias) -> bool {
        match self
            .0
            .set_alias_confidence(canonical, &alias.heard, alias.confidence)
        {
            Ok(_) => true,
            Err(reflex_types::StoreError::NotFound(_)) => {
                matches!(self.0.add_alias(canonical, alias), Ok(None))
            }
            Err(_) => false,
        }
    }

    fn touch(&self, canonical: &str, now_unix_ms: u64) {
        let _ = self.0.touch_term(canonical, now_unix_ms);
    }

    fn lacking_extra_forms(&self) -> Vec<reflex_types::Term> {
        self.0.terms_without_extra_forms(None).unwrap_or_default()
    }

    fn add_spoken_forms(&self, canonical: &str, forms: &[String]) {
        let _ = self.0.add_spoken_forms(canonical, forms);
    }
}

/// The fixture target's loader: the bundled maps in an in-memory store,
/// plus the fixture's contacts as entities. No user file, no installed app.
pub struct FixtureLoader {
    store: Arc<SqliteStore>,
    places: Option<reflex_store::AppPlaces>,
    found: FoundApps,
    installed: Vec<InstalledApp>,
}

impl FixtureLoader {
    /// A fresh in-memory store.
    pub fn new() -> Result<Self, String> {
        Ok(FixtureLoader {
            store: Arc::new(SqliteStore::open_in_memory().map_err(|e| e.to_string())?),
            places: None,
            found: FoundApps::default(),
            installed: Vec::new(),
        })
    }

    /// Loads as if these apps were installed: their generated open and
    /// quit routines, and their spoken names. In memory only; nothing is
    /// read from the disk.
    pub fn with_installed(mut self, apps: Vec<InstalledApp>) -> Self {
        self.installed = apps;
        self
    }

    /// Apps found on demand are verified against these folders instead of
    /// the standard ones (tests put a bundle in a temporary folder).
    pub fn with_app_places(mut self, places: reflex_store::AppPlaces) -> Self {
        self.places = Some(places);
        self
    }
}

impl StoreLoader for FixtureLoader {
    fn store(&self) -> Option<Arc<dyn Store>> {
        Some(self.store.clone())
    }

    fn load(&self) -> Result<Loaded, String> {
        let report = self
            .store
            .load_at_start(&Startup {
                installed_apps: self.installed.clone(),
                ..Startup::default()
            })
            .map_err(|e| e.to_string())?;
        self.found.clear();
        for e in fixture_entities() {
            self.store.put_entity(&e).map_err(|e| e.to_string())?;
        }
        let summary = summary_of(
            &self.store,
            &report,
            vec![
                format!("bundled maps (built in): {}", report.bundled_maps.len()),
                "fixture contacts as entities".into(),
            ],
        );
        Ok(Loaded {
            store: self.store.clone(),
            summary,
        })
    }

    fn add_found_app(
        &self,
        app: &reflex_store::InstalledApp,
    ) -> Result<reflex_store::FoundAppAdded, String> {
        let added = match &self.places {
            Some(places) => self.store.add_found_app_in(app, places),
            None => self.store.add_found_app(app),
        };
        let added = added.map_err(|e| e.to_string())?;
        self.found.note(app, &added);
        Ok(added)
    }

    fn menu_scan_state(&self, bundle_id: &str) -> Result<Option<(String, u64)>, String> {
        self.store
            .menu_scan_state(bundle_id)
            .map_err(|e| e.to_string())
    }

    fn menu_item_path(&self, id: &reflex_types::RoutineId) -> Option<Vec<String>> {
        self.store.menu_item_path(id)
    }

    fn add_menu_scan(
        &self,
        bundle_id: &str,
        version: &str,
        scan: &reflex_store::MenuRoutines,
    ) -> Result<usize, String> {
        self.store
            .add_menu_scan(bundle_id, version, scan)
            .map_err(|e| e.to_string())
    }

    fn forget_menu_routines(&self, bundle_id: &str) -> Result<bool, String> {
        self.store
            .forget_menu_routines(bundle_id)
            .map_err(|e| e.to_string())
    }

    fn note_app_version(
        &self,
        bundle_id: &str,
        version: &str,
    ) -> Result<Option<reflex_store::VersionChange>, String> {
        self.store
            .note_app_version(bundle_id, version)
            .map(Some)
            .map_err(|e| e.to_string())
    }

    fn installed_apps(&self) -> Vec<InstalledApp> {
        self.found.with(&self.installed)
    }

    fn learn_phrase(
        &self,
        phrase: &reflex_types::LearnedPhrase,
    ) -> Result<reflex_store::Learned, String> {
        self.store.learn_phrase(phrase).map_err(|e| e.to_string())
    }

    fn record_phrase_result(
        &self,
        phrase: &str,
        ok: bool,
    ) -> Result<reflex_store::PhraseResult, String> {
        self.store
            .record_phrase_result(phrase, ok)
            .map_err(|e| e.to_string())
    }

    fn forget_phrase(&self, phrase: &str) -> Result<bool, String> {
        self.store.forget_phrase(phrase).map_err(|e| e.to_string())
    }

    fn learned_phrases(&self) -> Result<Vec<reflex_types::LearnedPhrase>, String> {
        self.store.learned_phrases().map_err(|e| e.to_string())
    }

    fn export_phrases(
        &self,
        ctx: &reflex_store::ExportContext,
    ) -> Result<reflex_store::PhraseExport, String> {
        self.store.export_shareable(ctx).map_err(|e| e.to_string())
    }
}

/// The parts of a session against the headless fixture world: nothing
/// leaves this process. Real mode delivers into the world (drive mode).
pub fn fixture_parts(
    world: Arc<FixtureWorld>,
    mode: ExecMode,
    confirmer: Arc<dyn Confirmer>,
    recorder: Arc<dyn Recorder>,
) -> Result<Parts, String> {
    let source: Arc<dyn AxSource> = world.clone();
    let sink: Arc<dyn InputSink> = world;
    Ok(Parts {
        loader: Arc::new(FixtureLoader::new()?),
        sink,
        checker: Arc::new(EventChecker::new(source.clone())),
        quick: None,
        source,
        gate: Arc::new(WordGate::new()),
        confirmer,
        kill: Arc::new(ManualKillSwitch::new()),
        apps: None,
        recorder,
        transcriber: None,
        speech_error: None,
        mic_muted: None,
        sound_wait: None,
        vocab: None,
        planner: None,
        candidates: None,
        mode,
        background_mode: false,
        tier2: Default::default(),
        spend: None,
        show_me: false,
        pixel: Default::default(),
        press: Default::default(),
        local_time: None,
        speed: SpeedMode::Fast,
        exec_config: ExecConfig::default(),
        on_load: None,
        app_finder: None,
        picker: None,
        parallel_spend: None,
        warm: None,
        pick_auto_run: true,
        ocr_locate: false,
        ocr: Default::default(),
        no_learn: false,
        confirm_memory: None,
        menus: crate::menus::MenuParts::default(),
        phrases: None,
        front_phrases: None,
        phrases_active: false,
        activations: None,
        plan_apps: Vec::new(),
        plan_stats: None,
        keep_label: None,
        discard_press: None,
        automation: None,
        pointer: Default::default(),
        practice_misheard: None,
        learn: Default::default(),
        draw: Default::default(),
        early: Default::default(),
        plan_context: Default::default(),
        preferences: Default::default(),
    })
}

/// How often apps started after Reflex are looked for, to warm their copy
/// checks.
#[cfg(target_os = "macos")]
const WARM_EVERY: std::time::Duration = std::time::Duration::from_secs(20);

/// Off the request path, for good: each app in `apps` (registered with a
/// verified location) is warmed once
/// ([`reflex_act::mac::MacInput::warm_copy_checks`]) when first seen
/// running, at start or later, so the first action on a self-updating app
/// does not pay its signature check inside a timed step. Reads only:
/// nothing is launched, activated or sent.
#[cfg(target_os = "macos")]
fn warm_running_copies(
    input: Arc<reflex_act::mac::MacInput>,
    apps: Arc<std::sync::Mutex<Vec<String>>>,
) {
    use reflex_act::AppControl;
    let _ = std::thread::Builder::new()
        .name("reflex-warm-copies".into())
        .spawn(move || {
            let mut warmed = std::collections::HashSet::new();
            loop {
                let names = apps.lock().map(|a| a.clone()).unwrap_or_default();
                for name in names {
                    if warmed.contains(&name) {
                        continue;
                    }
                    if matches!(input.is_running(&AppId::from(name.as_str())), Ok(true)) {
                        input.warm_copy_checks(&name);
                        warmed.insert(name);
                    }
                }
                std::thread::sleep(WARM_EVERY);
            }
        });
}

/// One app name the input sink learns: its bundle id, and the verified
/// location of the bundle when the catalogue knows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Registration {
    /// The name routines use: an app map's app id, or a bundle id.
    pub name: String,
    /// The bundle id.
    pub bundle_id: String,
    /// The `.app` folder the catalogue found it at; `None` for an app map
    /// whose app is not installed (registered without a location).
    pub path: Option<PathBuf>,
}

/// What the input sink is told after a load: each app map's app id, with
/// the installed copy's location when the app is installed, and every
/// installed app by its bundle id (generated routines launch by bundle id)
/// with its location. A location makes the sink strict: it launches that
/// copy and refuses a running copy from anywhere else (`unverified_app`).
/// `maps` holds each app map's app id and bundle id.
pub fn registrations(maps: &[(String, String)], installed: &[InstalledApp]) -> Vec<Registration> {
    let path_of = |bundle: &str| {
        installed
            .iter()
            .find(|a| a.bundle_id.eq_ignore_ascii_case(bundle))
            .map(|a| a.path.clone())
    };
    let mut out: Vec<Registration> = maps
        .iter()
        .map(|(app, bundle)| Registration {
            name: app.clone(),
            bundle_id: bundle.clone(),
            path: path_of(bundle),
        })
        .collect();
    for a in installed {
        if !out
            .iter()
            .any(|r| r.name.eq_ignore_ascii_case(&a.bundle_id))
        {
            out.push(Registration {
                name: a.bundle_id.clone(),
                bundle_id: a.bundle_id.clone(),
                path: Some(a.path.clone()),
            });
        }
    }
    out
}

/// A pin of an app id to one process or one bundle copy (docs/PLAN.md rule
/// 11), from `--pin app=pid` or `--pin-bundle app=path`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pin {
    /// Only this process counts as the app.
    Process(String, i32),
    /// Launches and URL opens for the app use this bundle copy.
    Bundle(String, PathBuf),
}

/// The parts of a session on this Mac: accessibility reader, input sink,
/// kill switch (Esc twice) and app control from `reflex-act` and
/// `reflex-ax`.
#[cfg(target_os = "macos")]
pub fn mac_parts(
    loader: Arc<dyn StoreLoader>,
    mode: ExecMode,
    confirmer: Arc<dyn Confirmer>,
    recorder: Arc<dyn Recorder>,
    candidates: Option<Arc<dyn CandidateSource>>,
    pins: &[Pin],
) -> Parts {
    use reflex_act::mac::{MacInput, MacKillSwitch};
    use reflex_ax::MacAx;
    let ax = Arc::new(MacAx::new());
    // The same apps and pins, with the deeper limits of a locate read.
    let locate_ax = Arc::new(MacAx::with_config(crate::draw::locate_ax_config()));
    let input = Arc::new(MacInput::new());
    for p in pins {
        match p {
            Pin::Process(app, pid) => {
                ax.pin_process(app.as_str(), *pid);
                locate_ax.pin_process(app.as_str(), *pid);
                input.pin_process(app, *pid);
            }
            Pin::Bundle(app, path) => input.pin_bundle(app, path),
        }
    }
    // Apps with a verified location; warmed once each when seen running.
    let verified: Arc<std::sync::Mutex<Vec<String>>> = Arc::default();
    warm_running_copies(input.clone(), verified.clone());
    let on_load = {
        let (ax, locate_ax, input, verified) = (
            ax.clone(),
            locate_ax.clone(),
            input.clone(),
            verified.clone(),
        );
        Arc::new(move |store: &dyn Store, installed: &[InstalledApp]| {
            let maps: Vec<(String, String)> = store
                .app_maps()
                .unwrap_or_default()
                .into_iter()
                .map(|m| {
                    ax.register(m.app.clone(), &m.bundle_id);
                    locate_ax.register(m.app.clone(), &m.bundle_id);
                    (m.app.as_str().to_owned(), m.bundle_id)
                })
                .collect();
            let mut with_path = Vec::new();
            for r in registrations(&maps, installed) {
                match &r.path {
                    Some(path) => {
                        input.register_at(&r.name, &r.bundle_id, path);
                        with_path.push(r.name.clone());
                    }
                    None => input.register(&r.name, &r.bundle_id),
                }
            }
            if let Ok(mut v) = verified.lock() {
                *v = with_path;
            }
        })
    };
    let source: Arc<dyn AxSource> = ax.clone();
    let ax_frames: Arc<dyn reflex_ax::FrameReader> = ax.clone();
    Parts {
        loader,
        sink: input.clone(),
        checker: Arc::new(EventChecker::new(source.clone()).with_quick(ax.clone())),
        quick: Some(ax),
        source,
        gate: Arc::new(WordGate::new()),
        confirmer,
        kill: Arc::new(MacKillSwitch::start()),
        apps: Some(input),
        recorder,
        transcriber: None,
        speech_error: None,
        mic_muted: None,
        sound_wait: None,
        vocab: None,
        planner: None,
        candidates,
        mode,
        background_mode: false,
        tier2: Default::default(),
        spend: None,
        show_me: false,
        pixel: Default::default(),
        press: Default::default(),
        local_time: None,
        speed: SpeedMode::Balanced,
        exec_config: ExecConfig::default(),
        on_load: Some(on_load),
        app_finder: Some(Arc::new(crate::lookup::SystemApps)),
        picker: None,
        parallel_spend: None,
        warm: None,
        pick_auto_run: true,
        ocr_locate: false,
        ocr: Default::default(),
        no_learn: false,
        confirm_memory: crate::confirms::ConfirmMemory::default_location()
            .map(|p| Arc::new(crate::confirms::ConfirmMemory::at(p))),
        menus: crate::menus::MenuParts {
            // Off until the config turns it on.
            enabled: false,
            background: true,
            version: None,
        },
        phrases: None,
        front_phrases: None,
        phrases_active: false,
        // Fed by the shell (`app_activated`) and, where the run loop
        // delivers them, the system's own notifications.
        activations: Some(Arc::new(crate::everyday::Activations::mac())),
        plan_apps: Vec::new(),
        plan_stats: None,
        keep_label: None,
        discard_press: None,
        // The line of a call refused for lack of consent names its state.
        automation: Some(Arc::new(crate::automation::MacProbe)),
        // Off until the configuration says so (`show_cursor`).
        pointer: crate::session::PointerParts {
            enabled: false,
            frames: Some(ax_frames),
        },
        practice_misheard: None,
        // Off until the configuration says so (`learn.enabled`).
        learn: Default::default(),
        // "Draw around": the real clock and this Mac's displays.
        draw: crate::draw::DrawParts {
            displays: crate::draw::system_displays(),
            source: Some(locate_ax),
            ..Default::default()
        },
        // Off until the configuration says so (`act_early`).
        early: Default::default(),
        plan_context: Default::default(),
        preferences: Default::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(name: &str, bundle: &str, path: &str) -> InstalledApp {
        InstalledApp {
            name: name.into(),
            bundle_id: bundle.into(),
            path: PathBuf::from(path),
        }
    }

    #[test]
    fn installed_apps_are_registered_at_their_location_and_others_without() {
        let map = |app: &str, bundle: &str| (app.to_owned(), bundle.to_owned());
        let maps = vec![
            map("notes", "com.example.Notes"),
            map("absent", "com.example.Absent"),
        ];
        let installed = vec![
            app("Notes", "com.example.notes", "/Applications/Notes.app"),
            app(
                "Zorblax",
                "com.example.zorblax",
                "/Applications/Zorblax.app",
            ),
        ];
        let r = registrations(&maps, &installed);
        let find = |n: &str| r.iter().find(|x| x.name == n).cloned().unwrap();
        assert_eq!(
            find("notes").path,
            Some(PathBuf::from("/Applications/Notes.app")),
            "an installed app map: strict"
        );
        assert_eq!(find("absent").path, None, "not installed: no location");
        assert_eq!(
            find("com.example.zorblax").path,
            Some(PathBuf::from("/Applications/Zorblax.app")),
            "launched by bundle id: strict"
        );
        assert_eq!(r.len(), 4, "{r:?}");
    }
}
