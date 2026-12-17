//! Start-up loading for the MVP (decision D30).
//!
//! One call, [`SqliteStore::load_at_start`], brings the store in line with
//! what ships in the binary and what the user wrote:
//!
//! 1. the bundled app maps, embedded at build time ([`bundled_map_files`]),
//!    with [`Trust::Bundled`];
//! 2. the user's routes folder, `*.yaml` routine and map files, with
//!    [`Trust::User`];
//! 3. the user's `entities.yaml`, people and channels by hand
//!    ([`parse_entities`]);
//! 4. one generated "open X" routine per installed app, holding the
//!    phrasings no hand-written routine has ([`open_routines`]), and one
//!    "quit X" routine per app no hand-written routine quits
//!    ([`quit_routines`]), kept in memory only.
//!
//! [`SqliteStore::reload`] does the same again when a file changed. A broken
//! file is skipped and reported; it never stops the load.

use crate::lookup::{in_trusted, is_agent_bundle, read_app, AppPlaces, FoundAppAdded};
use crate::sqlite::{
    delete_map, delete_table_routine, engine, entity_key, from_json, store_map, store_routines,
    to_json, SqliteStore,
};
use crate::vocab::{sync_hand_written, sync_source, SpokenForms};
use crate::yaml::{collect, parse_text_with_trust, read_limited, FileIssue, Trust, Walk, YamlDoc};
use reflex_types::{
    AppId, AppMap, Entity, ResolvedBy, Route, Routine, RoutineId, SlotType, Source, Status, Step,
    StepAction, Store, StoreError, TermSource, Thresholds, ValidFor,
};
use rusqlite::{params, Connection, OptionalExtension};
use serde_yaml_ng::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt;
use std::path::{Path, PathBuf};

include!(concat!(env!("OUT_DIR"), "/bundled_maps.rs"));

/// The bundled app maps compiled into this build, as `(file name, text)` in
/// file name order: every `*.yaml` of the workspace's `maps/` directory at
/// build time.
///
/// They are embedded rather than read from disk so the binary is
/// self-contained and so bundled trust is given only to what was built in:
/// a maps folder on disk could be changed by anything that can write there.
pub fn bundled_map_files() -> &'static [(&'static str, &'static str)] {
    BUNDLED_MAPS
}

/// The commented `entities.yaml` that [`UserFiles::create_missing`] writes.
/// It holds no entry until the user uncomments one.
pub const ENTITIES_TEMPLATE: &str = include_str!("../data/entities.template.yaml");

/// One installed app, as an app bundle scan finds it.
///
/// The scan itself is `reflex_ax::scan_url_schemes`, which already reads
/// `CFBundleIdentifier`, the display name and the path of every bundle in a
/// folder; run it over [`default_app_dirs`] and pass the result here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledApp {
    /// Display name, for example `Notes`.
    pub name: String,
    /// Bundle identifier, for example `com.example.notes`.
    pub bundle_id: String,
    /// Path of the `.app` bundle.
    pub path: PathBuf,
}

/// The folders apps are installed in: `/Applications`,
/// `/System/Applications` and `~/Applications` (when `HOME` is set). Each
/// is scanned with its direct subfolders, such as `Utilities`.
pub fn default_app_dirs() -> Vec<PathBuf> {
    let mut dirs = vec![
        PathBuf::from("/Applications"),
        PathBuf::from("/System/Applications"),
    ];
    if let Some(home) = std::env::var_os("HOME").filter(|h| !h.is_empty()) {
        dirs.push(PathBuf::from(home).join("Applications"));
    }
    dirs
}

/// Where the user's own files live.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserFiles {
    /// Folder of hand-written routine and app map files, `*.yaml`.
    pub routes_dir: PathBuf,
    /// The hand-written people and channels.
    pub entities_file: PathBuf,
}

impl UserFiles {
    /// `routes/` and `entities.yaml` under `base`.
    pub fn in_dir(base: &Path) -> Self {
        UserFiles {
            routes_dir: base.join("routes"),
            entities_file: base.join("entities.yaml"),
        }
    }

    /// `~/Library/Application Support/Reflex/routes` and
    /// `~/Library/Application Support/Reflex/entities.yaml`. `None` when
    /// `HOME` is not set.
    pub fn default_location() -> Option<Self> {
        let home = std::env::var_os("HOME").filter(|h| !h.is_empty())?;
        Some(Self::in_dir(
            &PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("Reflex"),
        ))
    }

    /// First run: creates the routes folder and writes [`ENTITIES_TEMPLATE`]
    /// as the entities file, each only when missing. An existing file is
    /// never touched. Returns what was created.
    pub fn create_missing(&self) -> std::io::Result<Vec<PathBuf>> {
        let mut created = Vec::new();
        if !self.routes_dir.exists() {
            std::fs::create_dir_all(&self.routes_dir)?;
            created.push(self.routes_dir.clone());
        }
        if let Some(parent) = self.entities_file.parent() {
            std::fs::create_dir_all(parent)?;
        }
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&self.entities_file)
        {
            Ok(mut f) => {
                use std::io::Write;
                f.write_all(ENTITIES_TEMPLATE.as_bytes())?;
                created.push(self.entities_file.clone());
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
        Ok(created)
    }
}

/// What [`SqliteStore::load_at_start`] loads.
#[derive(Debug, Clone, Default)]
pub struct Startup {
    /// The user's files. `None` loads the bundled maps and installed apps
    /// only, and removes what an earlier load took from user files.
    pub user: Option<UserFiles>,
    /// Installed apps, for the generated "open X" routines. An app whose
    /// bundle is an agent or background-only app (`LSUIElement` or
    /// `LSBackgroundOnly` in its `Info.plist`) is left out at load.
    pub installed_apps: Vec<InstalledApp>,
    /// Also report the hints that are noise in daily use: "no goal" on the
    /// user's routines (D30 allows those) and every warning of the bundled
    /// maps.
    pub verbose: bool,
}

/// What a start-up load or reload did, for the app to show.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StartupReport {
    /// Bundled maps stored, by app.
    pub bundled_maps: Vec<AppId>,
    /// User files loaded, in path order.
    pub user_files: Vec<PathBuf>,
    /// App maps stored from user files, by app.
    pub user_maps: Vec<AppId>,
    /// Routines stored from user routine files (routines inside user maps
    /// are not listed: they stay in their map).
    pub user_routines: Vec<RoutineId>,
    /// Entries of `entities.yaml` loaded (an entry with aliases counts once).
    pub entities: usize,
    /// "Open X" routines generated for installed apps.
    pub generated: usize,
    /// "Quit X" routines generated for installed apps.
    pub generated_quit: usize,
    /// Menu routines loaded (see [`SqliteStore::add_menu_routines`]).
    pub generated_menu: usize,
    /// Spoken app names that two installed apps would share: each is used
    /// for neither, or only for the app whose full name it is.
    pub name_collisions: usize,
    /// Those names, listed only when [`Startup::verbose`] is on.
    pub collided_names: Vec<String>,
    /// Bundled things a user file replaced on purpose: a routine of the
    /// same id, or the map of the same app.
    pub overrides: Vec<FileIssue>,
    /// Files and entities entries that were not loaded, and why.
    pub skipped: Vec<FileIssue>,
    /// Non-fatal issues of what was loaded.
    pub warnings: Vec<FileIssue>,
    /// Warnings left out because [`Startup::verbose`] was off.
    pub hidden_warnings: usize,
}

impl StartupReport {
    /// True when nothing was skipped.
    pub fn is_ok(&self) -> bool {
        self.skipped.is_empty()
    }
}

impl fmt::Display for StartupReport {
    /// A one-line summary, then one line per override, skipped item and
    /// warning.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} bundled maps, {} user files ({} routines, {} maps), {} entities, \
             \"open\" routines for {} and \"quit\" routines for {} installed apps",
            self.bundled_maps.len(),
            self.user_files.len(),
            self.user_routines.len(),
            self.user_maps.len(),
            self.entities,
            self.generated,
            self.generated_quit
        )?;
        if self.generated_menu > 0 {
            write!(f, "; {} menu routines", self.generated_menu)?;
        }
        if self.name_collisions > 0 {
            write!(f, "; {} app names shared by two apps", self.name_collisions)?;
        }
        if !self.skipped.is_empty() {
            write!(f, "; {} skipped", self.skipped.len())?;
        }
        for name in &self.collided_names {
            write!(f, "\nshared app name: {name}")?;
        }
        for (label, list) in [
            ("override", &self.overrides),
            ("skipped", &self.skipped),
            ("warning", &self.warnings),
        ] {
            for issue in list {
                write!(f, "\n{label}: {issue}")?;
            }
        }
        Ok(())
    }
}

/// A user file that parsed and validated.
struct UserDoc {
    path: PathBuf,
    doc: YamlDoc,
    warnings: Vec<FileIssue>,
}

impl SqliteStore {
    /// The start-up load (D30). Fails only when the database fails; every
    /// file problem is in the report.
    ///
    /// - Bundled maps: every embedded map is stored with [`Trust::Bundled`],
    ///   except one whose app a user map replaces; a bundled map of an app
    ///   no longer embedded is removed.
    /// - User files: every `*.yaml` under [`UserFiles::routes_dir`] with
    ///   [`Trust::User`] (routines may be `active`). A file with a fatal
    ///   issue is skipped whole and reported with its file, routine and
    ///   reason; an empty or comment-only file is ignored. A routine id
    ///   another user file already brought skips the later file. A user
    ///   routine file may override a bundled routine of the same id, and a
    ///   user map the bundled map of the same app; both are reported in
    ///   [`StartupReport::overrides`]. A user map routine may not take the
    ///   id of another bundled map's routine. Routines and maps an earlier
    ///   load took from user files and this one did not are removed: the
    ///   store holds what the files say now.
    /// - `entities.yaml`: see [`parse_entities`]. Its entries replace the
    ///   ones of the earlier load, keeping their last use; a cached entry is
    ///   never written over them.
    /// - Installed apps: see [`open_routines`] and [`quit_routines`]. Generated routines are held
    ///   in memory, come last in [`Store::all_routines`], and are rebuilt on
    ///   every load.
    ///
    /// Everything stored happens in one transaction.
    pub fn load_at_start(&self, startup: &Startup) -> Result<StartupReport, StoreError> {
        self.load(startup, None)
    }

    /// [`SqliteStore::load_at_start`] plus the vocabulary's automatic
    /// sources (D35), in the same transaction: installed app names
    /// ([`TermSource::InstalledApp`]) and entity names
    /// ([`TermSource::Entity`]: the entries of `entities.yaml` and the
    /// names cached at run time), with each entry's `aliases` stored as
    /// hand-written aliases of its name.
    ///
    /// `spoken_forms` generates the forms of a term when it is first added;
    /// it is never called again for a term already stored. A term gone from
    /// its source is removed, unless its canonical has learned aliases or it
    /// has a `last_used`: then it is kept and marked stale (still in
    /// [`SqliteStore::vocabulary`]; it becomes fresh if it comes back, and
    /// [`SqliteStore::forget_vocabulary`] removes it).
    pub fn load_at_start_with_vocabulary(
        &self,
        startup: &Startup,
        spoken_forms: SpokenForms<'_>,
    ) -> Result<StartupReport, StoreError> {
        self.load(startup, Some(spoken_forms))
    }

    /// The same as [`SqliteStore::load_at_start_with_vocabulary`]: a reload
    /// re-syncs the automatic sources and generates forms only for new
    /// terms.
    pub fn reload_with_vocabulary(
        &self,
        startup: &Startup,
        spoken_forms: SpokenForms<'_>,
    ) -> Result<StartupReport, StoreError> {
        self.load(startup, Some(spoken_forms))
    }

    fn load(
        &self,
        startup: &Startup,
        spoken: Option<SpokenForms<'_>>,
    ) -> Result<StartupReport, StoreError> {
        let mut report = StartupReport::default();
        let verbose = startup.verbose;

        // Bundled maps, parsed from the embedded text.
        let mut bundled: Vec<(PathBuf, AppMap, Vec<FileIssue>)> = Vec::new();
        for (name, text) in bundled_map_files() {
            let path = Path::new("maps").join(name);
            match parse_text_with_trust(&path, text, Trust::Bundled) {
                Ok(p) => match p.doc {
                    YamlDoc::Map(map) => bundled.push((path, *map, p.warnings)),
                    YamlDoc::Routines(_) => report.skipped.push(FileIssue::new(
                        &path,
                        "a bundled file must be an app map".into(),
                    )),
                },
                Err(errs) => report.skipped.extend(errs),
            }
        }
        let bundled_ids: HashMap<RoutineId, AppId> = bundled
            .iter()
            .flat_map(|(_, m, _)| m.routines.iter().map(|r| (r.id.clone(), m.app.clone())))
            .collect();

        // User files, parsed and checked before anything is written.
        let user_docs = match &startup.user {
            Some(u) => read_user_files(&u.routes_dir, &bundled_ids, &mut report),
            None => Vec::new(),
        };
        let user_map_apps: HashSet<AppId> = user_docs
            .iter()
            .filter_map(|d| match &d.doc {
                YamlDoc::Map(m) => Some(m.app.clone()),
                YamlDoc::Routines(_) => None,
            })
            .collect();
        let entities = match &startup.user {
            Some(u) => read_entities(&u.entities_file, &mut report),
            None => Vec::new(),
        };

        self.write(|c| {
            for (path, map, warnings) in &bundled {
                if user_map_apps.contains(&map.app) {
                    continue;
                }
                match savepoint(c, |c| store_map(c, map, Trust::Bundled)) {
                    Ok(notes) => {
                        report.bundled_maps.push(map.app.clone());
                        if verbose {
                            report.warnings.extend(warnings.iter().cloned());
                            report
                                .warnings
                                .extend(notes.into_iter().map(|n| n.into_issue(path)));
                        } else {
                            report.hidden_warnings += warnings.len() + notes.len();
                        }
                    }
                    Err(e) => report.skipped.push(FileIssue::new(path, e.to_string())),
                }
            }
            let embedded: HashSet<&str> = bundled.iter().map(|(_, m, _)| m.app.as_str()).collect();
            for app in stored_maps(c, "bundled")? {
                if !embedded.contains(app.as_str()) {
                    delete_map(c, &app)?;
                }
            }

            let mut kept_maps: HashSet<String> = HashSet::new();
            let mut kept_routines: HashSet<RoutineId> = HashSet::new();
            for d in &user_docs {
                let stored = savepoint(c, |c| match &d.doc {
                    YamlDoc::Map(map) => store_map(c, map, Trust::User),
                    YamlDoc::Routines(rs) => {
                        store_routines(c, rs, Trust::User)?;
                        for r in rs {
                            c.execute(
                                "UPDATE routines SET origin = 'user' WHERE id = ?1",
                                [r.id.as_str()],
                            )
                            .map_err(engine)?;
                        }
                        Ok(Vec::new())
                    }
                });
                let notes = match stored {
                    Ok(notes) => notes,
                    Err(e) => {
                        report.skipped.push(FileIssue::new(&d.path, e.to_string()));
                        continue;
                    }
                };
                match &d.doc {
                    YamlDoc::Map(map) => {
                        if bundled.iter().any(|(_, b, _)| b.app == map.app) {
                            report.overrides.push(FileIssue::new(
                                &d.path,
                                format!("app map {} replaces the bundled map of that app", map.app),
                            ));
                        }
                        kept_maps.insert(map.app.as_str().to_owned());
                        report.user_maps.push(map.app.clone());
                    }
                    YamlDoc::Routines(rs) => {
                        for r in rs {
                            if let Some(app) = bundled_ids.get(&r.id) {
                                report.overrides.push(FileIssue {
                                    file: d.path.clone(),
                                    routine: Some(r.id.clone()),
                                    message: format!(
                                        "overrides the bundled routine of the {app} map with the \
                                         same id"
                                    ),
                                });
                            }
                            kept_routines.insert(r.id.clone());
                            report.user_routines.push(r.id.clone());
                        }
                    }
                }
                for w in d
                    .warnings
                    .iter()
                    .cloned()
                    .chain(notes.into_iter().map(|n| n.into_issue(&d.path)))
                {
                    if !verbose && w.message == "no goal" {
                        report.hidden_warnings += 1;
                    } else {
                        report.warnings.push(w);
                    }
                }
                report.user_files.push(d.path.clone());
            }
            for app in stored_maps(c, "user")? {
                if !kept_maps.contains(&app) {
                    delete_map(c, &app)?;
                }
            }
            let user_ids: Vec<String> = {
                let mut stmt = c
                    .prepare("SELECT id FROM routines WHERE origin = 'user'")
                    .map_err(engine)?;
                let rows = stmt.query_map([], |r| r.get(0)).map_err(engine)?;
                rows.collect::<Result<_, _>>().map_err(engine)?
            };
            for id in user_ids.into_iter().map(RoutineId::from) {
                if !kept_routines.contains(&id) {
                    delete_table_routine(c, &id)?;
                }
            }
            sync_entities(
                c,
                &entities
                    .iter()
                    .flat_map(|(_, es)| es.clone())
                    .collect::<Vec<_>>(),
            )?;
            if let Some(spoken) = spoken {
                sync_vocabulary(c, startup, &entities, spoken, &mut report)?;
            }
            Ok(())
        })?;
        report.entities = entities.len();

        // Generated routines, against everything hand-written.
        let mut generated = self.generated.lock().unwrap_or_else(|e| e.into_inner());
        generated.clear();
        drop(generated);
        let handwritten = self.all_routines(None)?;
        // Agent and background-only apps (menu bar helpers, daemons) get no
        // "open X" or "quit X": they have no window to open or quit.
        let apps: Vec<InstalledApp> = startup
            .installed_apps
            .iter()
            .filter(|a| !is_agent_bundle(&a.path))
            .cloned()
            .collect();
        let collisions = app_name_variants(&apps).collisions;
        let (open, quit, menu) = self.set_generated(apps, &handwritten)?;
        report.generated = open;
        report.generated_quit = quit;
        report.generated_menu = menu;
        report.name_collisions = collisions.len();
        if verbose {
            report.collided_names = collisions;
        }
        Ok(report)
    }

    /// Makes the generated routines those of `apps` against `handwritten`,
    /// plus the stored menu routines, and keeps `apps`. Returns how many
    /// open, quit and menu routines.
    ///
    /// A menu routine loses any trigger that a hand-written, open or quit
    /// routine has, or that is a negative of one; a menu routine left with
    /// no trigger, or whose id is taken, is left out.
    fn set_generated(
        &self,
        apps: Vec<InstalledApp>,
        handwritten: &[Routine],
    ) -> Result<(usize, usize, usize), StoreError> {
        let templates = crate::phrases::app_templates(&self.bundled_phrases());
        let mut fresh = app_routines(AppVerb::Open, &apps, handwritten, &templates);
        let open = fresh.len();
        let quit = quit_routines(&apps, handwritten);
        let quit_n = quit.len();
        fresh.extend(quit);
        let taken: HashSet<String> = handwritten
            .iter()
            .chain(&fresh)
            .flat_map(|r| r.triggers.iter().chain(&r.negatives).map(|t| norm(t)))
            .collect();
        let ids: HashSet<RoutineId> = handwritten
            .iter()
            .chain(&fresh)
            .map(|r| r.id.clone())
            .collect();
        let names = app_name_variants(&apps).variants;
        // Everyday routines (switch back, web search): hand-written
        // triggers and ids win.
        let hand_triggers: HashSet<String> = handwritten
            .iter()
            .flat_map(|r| r.triggers.iter().map(|t| norm(t)))
            .collect();
        let everyday = crate::everyday::everyday_routines(&hand_triggers, &ids);
        // A menu routine keeps a trigger an everyday routine also has ("go
        // back" in an app with a Go Back command): the session runs the
        // front app's own command first.
        let mut ids = ids;
        ids.extend(everyday.iter().map(|r| r.id.clone()));
        fresh.extend(everyday);
        // Menu routines, then the standard window commands of every
        // scanned app that its own menus do not already cover.
        let mut menus = self.stored_menu_routines()?;
        let mut standard = Vec::new();
        let shortcuts = self.menu_scan_shortcuts()?;
        for key in self.menu_scanned_bundles()? {
            let of_app: Vec<Routine> = menus
                .iter()
                .filter(|r| {
                    r.valid_for
                        .as_ref()
                        .is_some_and(|v| v.app.as_str().eq_ignore_ascii_case(&key))
                })
                .cloned()
                .collect();
            // The bundle id as the system writes it, when known.
            let bundle = apps
                .iter()
                .map(|a| a.bundle_id.trim())
                .chain(
                    of_app
                        .iter()
                        .filter_map(|r| r.valid_for.as_ref().map(|v| v.app.as_str())),
                )
                .find(|b| b.eq_ignore_ascii_case(&key))
                .unwrap_or(&key)
                .to_owned();
            let app_names = names.get(&key).cloned().unwrap_or_default();
            // A scan stored without its shortcuts gives no standard command.
            let of_scan = shortcuts.get(&key).and_then(|s| s.as_deref());
            standard.extend(crate::everyday::standard_window_routines(
                &bundle, &app_names, &of_app, of_scan,
            ));
        }
        let standard_ids: HashSet<RoutineId> = standard.iter().map(|r| r.id.clone()).collect();
        menus.extend(standard);
        let menus = crate::menus::admit_menu_routines(menus, &taken, &ids, &names);
        // System commands, and the window and newer system commands (plan
        // v2, 9.4): hand-written triggers win. A menu command of the same
        // words keeps them too: the matcher ranks the front app's own
        // routine first.
        fresh.extend(crate::everyday::system_routines(
            &hand_triggers,
            &ids,
            &HashSet::new(),
        ));
        fresh.extend(crate::everyday::direct_routines(&hand_triggers, &ids));
        // Counted: the routines read from menus, not the standard ones.
        let menu_n = menus
            .iter()
            .filter(|r| !standard_ids.contains(&r.id))
            .count();
        fresh.extend(menus);
        *self.generated.lock().unwrap_or_else(|e| e.into_inner()) =
            fresh.into_iter().map(|r| (r.id.clone(), r)).collect();
        *self.installed.lock().unwrap_or_else(|e| e.into_inner()) = apps;
        Ok((open, quit_n, menu_n))
    }

    /// Rebuilds the generated routines from the apps already known and the
    /// stored menu routines, against every routine that is not generated.
    pub(crate) fn regenerate(&self) -> Result<(), StoreError> {
        let generated_ids: BTreeSet<RoutineId> = self
            .generated
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .cloned()
            .collect();
        let handwritten: Vec<Routine> = self
            .all_routines(None)?
            .into_iter()
            .filter(|r| !generated_ids.contains(&r.id))
            .collect();
        let apps = self
            .installed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        self.set_generated(apps, &handwritten)?;
        Ok(())
    }

    /// Adds an app found after start (see [`find_app`](crate::find_app)) to
    /// the in-memory catalogue, so the next request matches it at tier 1
    /// without a lookup: its generated open and quit routines are made as
    /// at start, with the same precedence, exclusions and name collision
    /// rule against every app already known. Kept until the next load,
    /// which starts again from [`Startup::installed_apps`].
    ///
    /// Only a verified app is added. Its path is resolved (symlinks
    /// followed) and must be in a trusted folder of [`AppPlaces::standard`];
    /// its `Info.plist` is read again there and must give the same bundle
    /// id; and no other copy (another real path) of that bundle id may be in
    /// the catalogue already. Otherwise [`FoundAppAdded::Refused`].
    ///
    /// Returns the routine that now opens it: the generated
    /// `open.<bundle id>` (also for an app with a hand-written open, which
    /// no longer suppresses it), else the hand-written routine without
    /// slots that launches it (every generated trigger was taken).
    ///
    /// The routine launches by bundle id, which the system resolves again
    /// when it runs: this cannot pin the copy that was checked here.
    pub fn add_found_app(&self, app: &InstalledApp) -> Result<FoundAppAdded, StoreError> {
        self.add_found_app_in(app, &AppPlaces::standard())
    }

    /// [`SqliteStore::add_found_app`] with the trusted folders of `places`.
    pub fn add_found_app_in(
        &self,
        app: &InstalledApp,
        places: &AppPlaces,
    ) -> Result<FoundAppAdded, StoreError> {
        let refuse = |why: &str| Ok(FoundAppAdded::Refused(why.to_owned()));
        let Ok(real) = std::fs::canonicalize(&app.path) else {
            return refuse("the bundle cannot be read");
        };
        if places.is_never(&real) || !in_trusted(&real, &places.trusted_roots()) {
            return refuse("the bundle is not in an applications folder");
        }
        let Some(verified) = read_app(&real) else {
            return refuse("the bundle cannot be read or may not be opened");
        };
        if !verified
            .bundle_id
            .eq_ignore_ascii_case(app.bundle_id.trim())
        {
            return refuse("the bundle no longer has the bundle id it was found with");
        }
        let key = verified.bundle_id.to_lowercase();
        let same_id = |a: &&InstalledApp| a.bundle_id.trim().eq_ignore_ascii_case(&key);
        let known: Vec<InstalledApp> = self
            .installed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(other) = known.iter().find(same_id) {
            let other_real = std::fs::canonicalize(&other.path).unwrap_or(other.path.clone());
            if other_real != real {
                return refuse("another copy of this bundle id is already in the catalogue");
            }
        }
        let generated_ids: BTreeSet<RoutineId> = self
            .generated
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .cloned()
            .collect();
        let handwritten: Vec<Routine> = self
            .all_routines(None)?
            .into_iter()
            .filter(|r| !generated_ids.contains(&r.id))
            .collect();
        let mut apps = known;
        if !apps.iter().any(|a| same_id(&a)) {
            apps.push(InstalledApp {
                path: real,
                ..verified
            });
        }
        self.set_generated(apps, &handwritten)?;
        let id = RoutineId::from(format!("open.{key}"));
        if self
            .generated
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&id)
        {
            return Ok(FoundAppAdded::Opens(id));
        }
        Ok(handwritten
            .iter()
            .filter(|r| r.slots.is_empty())
            .find(|r| {
                r.routes
                    .iter()
                    .flat_map(Route::steps)
                    .any(|s| AppVerb::Open.target(&s.action).as_deref() == Some(key.as_str()))
            })
            .map_or(FoundAppAdded::NoRoutine, |r| {
                FoundAppAdded::Opens(r.id.clone())
            }))
    }

    /// Loads again after a file changed: the same as
    /// [`SqliteStore::load_at_start`], which already makes the store match
    /// the files (anything a user file no longer holds is removed). No file
    /// watcher is needed; the app calls this.
    pub fn reload(&self, startup: &Startup) -> Result<StartupReport, StoreError> {
        self.load_at_start(startup)
    }

    /// The generated "open X" routines of the last load, by id.
    pub fn generated_routines(&self) -> Vec<Routine> {
        self.generated
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect()
    }
}

/// At most this many spoken names per app, the full name first.
pub const MAX_NAME_VARIANTS: usize = 6;

/// Trailing words that name a release channel or edition, not the app:
/// "T3 Code Beta" is also "t3 code".
const RELEASE_WORDS: [&str; 11] = [
    "beta", "alpha", "preview", "nightly", "canary", "dev", "insiders", "desktop", "browser",
    "app", "client",
];

/// Words too generic to name an app alone: a shortened name that is only
/// one of these is not used ("Code Insiders" never becomes "code"; an app
/// whose full name is "Code" keeps it).
const GENERIC_WORDS: [&str; 16] = [
    "app", "code", "studio", "editor", "browser", "client", "desktop", "tools", "player", "viewer",
    "helper", "mac", "pro", "beta", "preview", "dev",
];

/// First words that do not name one app: articles and common words, and
/// vendor names that several apps start with ("Google Chrome", "Microsoft
/// Word", "Apple Configurator"). The last word of a name is not checked
/// against these.
const COMMON_FIRST_WORDS: [&str; 24] = [
    "the",
    "my",
    "app",
    "new",
    "open",
    "get",
    "all",
    "one",
    "free",
    "simple",
    "super",
    "smart",
    "quick",
    "easy",
    "google",
    "microsoft",
    "apple",
    "adobe",
    "amazon",
    "mozilla",
    "meta",
    "jetbrains",
    "zoho",
    "ms",
];

/// A word with a digit that may name an app alone: two to eight ASCII
/// letters and digits, at least one of each ("t3", "1password", "x2go").
/// A number alone is never a name.
fn distinctive_with_digit(w: &str) -> bool {
    let n = w.chars().count();
    (2..=8).contains(&n)
        && w.chars().all(|c| c.is_ascii_alphanumeric())
        && w.chars().any(|c| c.is_ascii_digit())
        && w.chars().any(|c| c.is_ascii_alphabetic())
}

/// The spoken names of every installed app, and the names two apps would
/// share.
#[derive(Debug, Default)]
pub(crate) struct AppNameTable {
    /// By lowercased bundle id: the names left after collisions, full
    /// name first. An app whose names all collide has an empty list.
    pub(crate) variants: BTreeMap<String, Vec<String>>,
    /// Names more than one app would have, sorted.
    collisions: Vec<String>,
}

/// A name as it is said: lower case, `&` is "and", `+` is "plus", other
/// punctuation is a word break ("wispr-flow" is "wispr flow").
pub(crate) fn fold_name(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str(" and "),
            '+' => out.push_str(" plus "),
            c if c.is_alphanumeric() || c == '\'' => out.extend(c.to_lowercase()),
            _ => out.push(' '),
        }
    }
    norm(&out)
}

/// The name without parenthetical or bracketed qualifiers.
fn without_brackets(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut depth = 0usize;
    for c in s.chars() {
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' => depth = depth.saturating_sub(1),
            c if depth == 0 => out.push(c),
            _ => {}
        }
    }
    out
}

/// One trailing qualifier off: a release word, "for mac", a version
/// number or year, or digits glued to a word of at least three letters
/// ("iterm2" is "iterm"). `None` when there is nothing to take off.
fn strip_qualifier(words: &[String]) -> Option<Vec<String>> {
    let (last, rest) = words.split_last()?;
    if RELEASE_WORDS.contains(&last.as_str()) || last.chars().all(|c| c.is_ascii_digit()) {
        return Some(rest.to_vec());
    }
    if matches!(last.as_str(), "mac" | "macos") && rest.last().is_some_and(|w| w == "for") {
        return Some(rest[..rest.len() - 1].to_vec());
    }
    let letters = last.trim_end_matches(|c: char| c.is_ascii_digit());
    if letters.len() < last.len()
        && letters.chars().count() >= 3
        && letters.chars().all(char::is_alphabetic)
    {
        let mut out = rest.to_vec();
        out.push(letters.to_owned());
        return Some(out);
    }
    None
}

/// A shortened name may be used: not empty, and not a single generic or
/// one-letter word.
fn usable_short_name(words: &[String]) -> bool {
    match words {
        [] => false,
        [one] => one.chars().count() >= 2 && !GENERIC_WORDS.contains(&one.as_str()),
        _ => true,
    }
}

/// The names of one app, full first, before collisions: the display name
/// and the bundle's file name (when it differs), each folded, without
/// bracketed qualifiers, and with trailing qualifiers taken off one at a
/// time. Returns the full names and every name.
pub(crate) fn name_variants(app: &InstalledApp) -> (Vec<String>, Vec<String>) {
    let mut sources = vec![app.name.clone()];
    if let Some(stem) = app.path.file_stem().and_then(|s| s.to_str()) {
        sources.push(stem.to_owned());
    }
    let mut exact: Vec<String> = Vec::new();
    let mut all: Vec<String> = Vec::new();
    let push = |v: String, list: &mut Vec<String>| {
        if !v.is_empty() && !list.contains(&v) {
            list.push(v);
        }
    };
    for source in &sources {
        push(fold_name(source), &mut exact);
    }
    for source in &sources {
        let full = fold_name(source);
        let bare = fold_name(&without_brackets(source));
        for start in [full, bare] {
            let mut words: Vec<String> = start.split(' ').map(str::to_owned).collect();
            if words.len() > 1 || usable_short_name(&words) || exact.contains(&start) {
                push(start, &mut all);
            }
            while let Some(shorter) = strip_qualifier(&words) {
                if !usable_short_name(&shorter) {
                    break;
                }
                push(shorter.join(" "), &mut all);
                words = shorter;
            }
        }
    }
    // The first and the last word of a name of several words, at least
    // three letters and not a generic or release word ("google chrome" is
    // also "chrome"). The first word may also be a word with a digit ("t3
    // code" is also "t3"), and is never a common or vendor word
    // ([`COMMON_FIRST_WORDS`]: "google", "the"). A word two apps would
    // share is dropped by the collision rule.
    let mut words_of_names: Vec<String> = Vec::new();
    for v in &all {
        let ws: Vec<&str> = v.split(' ').collect();
        if ws.len() < 2 {
            continue;
        }
        let first = ws[0];
        let last = ws[ws.len() - 1];
        for (w, is_first) in [(first, true), (last, false)] {
            let plain = w.chars().count() >= 3
                && w.chars().all(char::is_alphabetic)
                && !GENERIC_WORDS.contains(&w)
                && !RELEASE_WORDS.contains(&w);
            let ok = if is_first {
                (plain || distinctive_with_digit(w)) && !COMMON_FIRST_WORDS.contains(&w)
            } else {
                plain
            };
            if ok && !all.iter().any(|x| x == w) && !words_of_names.iter().any(|x| x == w) {
                words_of_names.push(w.to_owned());
            }
        }
    }
    all.extend(words_of_names);
    // The full display name stays first.
    if let Some(first) = exact.first() {
        all.retain(|v| v != first);
        all.insert(0, first.clone());
    }
    all.truncate(MAX_NAME_VARIANTS);
    (exact, all)
}

/// The names of every installed app (once per bundle id, apps whose name
/// or bundle id cannot be used left out). A name two apps would share
/// is dropped for both unless it is the full name of exactly one of them,
/// which keeps it: "Code" stays VS Code's, and "T3 Code (Beta)" and "T3
/// Code (Nightly)" both lose "t3 code".
pub(crate) fn app_name_variants(apps: &[InstalledApp]) -> AppNameTable {
    let mut per_app: Vec<(String, Vec<String>, Vec<String>)> = Vec::new();
    for app in apps {
        let bundle = app.bundle_id.trim();
        let bad = |s: &str| s.trim().is_empty() || s.contains(['{', '}']);
        if bad(bundle) || bad(&app.name) || bundle.contains(char::is_whitespace) {
            continue;
        }
        let key = bundle.to_lowercase();
        if per_app.iter().any(|(k, _, _)| *k == key) {
            continue;
        }
        let (exact, all) = name_variants(app);
        per_app.push((key, exact, all));
    }
    let mut owners: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    let mut exact_owners: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for (key, exact, all) in &per_app {
        for v in all {
            owners.entry(v).or_default().insert(key);
        }
        for v in exact {
            exact_owners.entry(v).or_default().insert(key);
        }
    }
    let mut table = AppNameTable::default();
    for (v, keys) in &owners {
        if keys.len() > 1 {
            table.collisions.push((*v).to_owned());
        }
    }
    for (key, _, all) in &per_app {
        let kept = all
            .iter()
            .filter(|v| {
                let keys = &owners[v.as_str()];
                if keys.len() == 1 {
                    return true;
                }
                exact_owners
                    .get(v.as_str())
                    .is_some_and(|e| e.len() == 1 && e.contains(key.as_str()))
            })
            .cloned()
            .collect();
        table.variants.insert(key.clone(), kept);
    }
    for (bundle, alias) in APP_ALIASES {
        if owners.contains_key(alias) {
            continue;
        }
        if let Some(names) = table.variants.get_mut(*bundle) {
            names.push((*alias).to_owned());
        }
    }
    table
}

/// Runs `f` inside a savepoint: what it wrote is undone when it fails, and
/// the surrounding transaction goes on.
fn savepoint<T>(
    c: &Connection,
    f: impl FnOnce(&Connection) -> Result<T, StoreError>,
) -> Result<T, StoreError> {
    c.execute_batch("SAVEPOINT user_file").map_err(engine)?;
    match f(c) {
        Ok(v) => {
            c.execute_batch("RELEASE user_file").map_err(engine)?;
            Ok(v)
        }
        Err(e) => {
            c.execute_batch("ROLLBACK TO user_file; RELEASE user_file")
                .map_err(engine)?;
            Err(e)
        }
    }
}

/// The apps of the stored maps with this provenance.
fn stored_maps(c: &Connection, provenance: &str) -> Result<Vec<String>, StoreError> {
    let mut stmt = c
        .prepare("SELECT app FROM app_maps WHERE provenance = ?1")
        .map_err(engine)?;
    let rows = stmt.query_map([provenance], |r| r.get(0)).map_err(engine)?;
    rows.collect::<Result<_, _>>().map_err(engine)
}

/// Reads, parses and checks every user file, skipping (into the report) the
/// ones with a fatal issue.
fn read_user_files(
    dir: &Path,
    bundled_ids: &HashMap<RoutineId, AppId>,
    report: &mut StartupReport,
) -> Vec<UserDoc> {
    if !dir.is_dir() {
        return Vec::new();
    }
    let mut walk = Walk::default();
    collect(dir, &mut walk);
    report.warnings.extend(walk.warnings);
    report.skipped.extend(walk.errors);
    let mut seen: HashMap<RoutineId, PathBuf> = HashMap::new();
    let mut docs = Vec::new();
    for path in walk.files {
        let text = match read_limited(&path) {
            Ok(t) => t,
            Err(m) => {
                report.skipped.push(FileIssue::new(&path, m));
                continue;
            }
        };
        if matches!(serde_yaml_ng::from_str::<Value>(&text), Ok(Value::Null)) {
            continue; // empty or comments only
        }
        let parsed = match parse_text_with_trust(&path, &text, Trust::User) {
            Ok(p) => p,
            Err(errs) => {
                report.skipped.extend(errs);
                continue;
            }
        };
        let mut errors = Vec::new();
        for r in parsed.doc.routines() {
            let issue = |message: String| FileIssue {
                file: path.clone(),
                routine: Some(r.id.clone()),
                message,
            };
            if let Some(first) = seen.get(&r.id) {
                errors.push(issue(format!(
                    "duplicate routine id: already loaded from {}",
                    first.display()
                )));
            }
            if let (YamlDoc::Map(map), Some(owner)) = (&parsed.doc, bundled_ids.get(&r.id)) {
                if *owner != map.app {
                    errors.push(issue(format!(
                        "the id belongs to a routine of the bundled {owner} map; override it \
                         from a routine file, or override the whole {owner} map"
                    )));
                }
            }
        }
        if !errors.is_empty() {
            report.skipped.extend(errors);
            continue;
        }
        for r in parsed.doc.routines() {
            seen.insert(r.id.clone(), path.clone());
        }
        docs.push(UserDoc {
            path,
            doc: parsed.doc,
            warnings: parsed.warnings,
        });
    }
    docs
}

/// Reads the entities file. A missing file is no entries; an unreadable or
/// unparsable one is skipped whole.
fn read_entities(path: &Path, report: &mut StartupReport) -> Vec<(usize, Vec<Entity>)> {
    if !path.exists() {
        return Vec::new();
    }
    let text = match read_limited(path) {
        Ok(t) => t,
        Err(m) => {
            report.skipped.push(FileIssue::new(path, m));
            return Vec::new();
        }
    };
    let (entries, issues) = parse_entities(path, &text);
    report.skipped.extend(issues);
    entries
}

/// Parses an `entities.yaml`: a list of entries such as
///
/// ```yaml
/// - name: Jack Smith
///   aliases: [jack, jacky]
///   app: slack
///   kind: contact
///   id: { team_id: T00000000, user_id: U00000001 }
/// ```
///
/// `name`, `app` and `kind` are required; `kind` is a slot type, written in
/// any case (`contact`, `channel`, `folder`, ...). `id` is a mapping of
/// named ids, or one value stored as `id`; `link` is stored as `link`. An
/// entry gives one [`Entity`] per name and alias, all with
/// [`ResolvedBy::User`]. A bad entry is reported (file, entry number and
/// name, reason) and skipped; the other entries load. An empty or
/// comment-only file has no entries.
///
/// Returns `(entry number, entities)` for each good entry, and the issues.
pub fn parse_entities(path: &Path, text: &str) -> (Vec<(usize, Vec<Entity>)>, Vec<FileIssue>) {
    let mut issues = Vec::new();
    let items = match serde_yaml_ng::from_str::<Value>(text) {
        Ok(Value::Null) => return (Vec::new(), issues),
        Ok(Value::Sequence(items)) => items,
        Ok(_) => {
            issues.push(FileIssue::new(path, "expected a list of entries".into()));
            return (Vec::new(), issues);
        }
        Err(e) => {
            issues.push(FileIssue::new(path, e.to_string()));
            return (Vec::new(), issues);
        }
    };
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for (i, item) in items.iter().enumerate() {
        let n = i + 1;
        match entity_entry(item) {
            Ok(es) => {
                let fresh: Vec<Entity> = es
                    .into_iter()
                    .filter(|e| entity_key(e).is_ok_and(|k| seen.insert(k)))
                    .collect();
                out.push((n, fresh));
            }
            Err(reason) => {
                let name = item
                    .get("name")
                    .and_then(Value::as_str)
                    .map(|s| format!(" ({s})"))
                    .unwrap_or_default();
                issues.push(FileIssue::new(path, format!("entry {n}{name}: {reason}")));
            }
        }
    }
    (out, issues)
}

/// A scalar as text.
fn scalar(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.trim().to_owned()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
    .filter(|s| !s.is_empty())
}

const SLOT_TYPES: [SlotType; 9] = [
    SlotType::String,
    SlotType::Contact,
    SlotType::Channel,
    SlotType::App,
    SlotType::File,
    SlotType::Folder,
    SlotType::Url,
    SlotType::Number,
    SlotType::Setting,
];

fn entity_entry(item: &Value) -> Result<Vec<Entity>, String> {
    let Value::Mapping(m) = item else {
        return Err("expected a mapping with name, app and kind".into());
    };
    for key in m.keys() {
        let k = key.as_str().unwrap_or_default();
        if !["name", "aliases", "app", "kind", "id", "link"].contains(&k) {
            return Err(format!(
                "unknown field {key:?}; the fields are name, aliases, app, kind, id and link",
                key = k
            ));
        }
    }
    let text = |k: &str| m.get(k).and_then(scalar);
    let name = text("name").ok_or("name is missing or empty")?;
    let app = text("app").ok_or("app is missing or empty")?;
    let kind_text = text("kind").ok_or("kind is missing or empty")?;
    let kind = SLOT_TYPES
        .into_iter()
        .find(|t| format!("{t:?}").eq_ignore_ascii_case(&kind_text))
        .ok_or_else(|| format!("unknown kind {kind_text:?}; use contact or channel"))?;
    let mut ids = BTreeMap::new();
    match m.get("id") {
        None | Some(Value::Null) => {}
        Some(Value::Mapping(named)) => {
            for (k, v) in named {
                let (Some(k), Some(v)) = (scalar(k), scalar(v)) else {
                    return Err("id: every id needs a name and a value".into());
                };
                ids.insert(k, v);
            }
        }
        Some(v) => {
            ids.insert("id".to_owned(), scalar(v).ok_or("id: expected a value")?);
        }
    }
    if let Some(v) = m.get("link") {
        ids.insert(
            "link".to_owned(),
            scalar(v).ok_or("link: expected a value")?,
        );
    }
    let aliases: Vec<String> = match m.get("aliases") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Sequence(list)) => list
            .iter()
            .map(|v| scalar(v).ok_or("aliases: every alias must be a non-empty name"))
            .collect::<Result<_, _>>()?,
        Some(v) => vec![scalar(v).ok_or("aliases: expected a list of names")?],
    };
    Ok(std::iter::once(name)
        .chain(aliases)
        .map(|name| Entity {
            name,
            app: AppId::from(app.clone()),
            kind,
            ids: ids.clone(),
            resolved_by: ResolvedBy::User,
            last_used: None,
        })
        .collect())
}

/// Syncs the installed-app and entity terms, and the hand-written aliases.
fn sync_vocabulary(
    c: &Connection,
    startup: &Startup,
    entries: &[(usize, Vec<Entity>)],
    spoken: SpokenForms<'_>,
    report: &mut StartupReport,
) -> Result<(), StoreError> {
    let apps: Vec<String> = startup
        .installed_apps
        .iter()
        .map(|a| a.name.clone())
        .collect();
    sync_source(c, TermSource::InstalledApp, &apps, spoken)?;
    let mut names: Vec<String> = Vec::new();
    let mut aliases: Vec<(String, String)> = Vec::new();
    for (_, es) in entries {
        let Some((first, rest)) = es.split_first() else {
            continue;
        };
        names.push(first.name.clone());
        aliases.extend(rest.iter().map(|a| (a.name.clone(), first.name.clone())));
    }
    let cached: Vec<String> = {
        let mut stmt = c
            .prepare("SELECT body FROM entities WHERE origin IS NULL")
            .map_err(engine)?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(engine)?;
        let mut out = Vec::new();
        for body in rows {
            out.push(from_json::<Entity>(&body.map_err(engine)?)?.name);
        }
        out
    };
    names.extend(cached);
    sync_source(c, TermSource::Entity, &names, spoken)?;
    let file = startup
        .user
        .as_ref()
        .map(|u| u.entities_file.clone())
        .unwrap_or_default();
    let warnings = sync_hand_written(c, &aliases, &file)?;
    report.warnings.extend(warnings);
    Ok(())
}

/// Replaces the entries of the entities file in the cache, keeping each
/// one's last use. An entry the cache already holds becomes a file entry.
fn sync_entities(c: &Connection, entities: &[Entity]) -> Result<(), StoreError> {
    type Key = (String, String, String, String);
    let mut last: HashMap<Key, Option<String>> = HashMap::new();
    {
        let mut stmt = c
            .prepare("SELECT name_key, app, kind, ids_key, last_used FROM entities WHERE origin = 'file'")
            .map_err(engine)?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    (r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?),
                    r.get::<_, Option<String>>(4)?,
                ))
            })
            .map_err(engine)?;
        for row in rows {
            let (k, v) = row.map_err(engine)?;
            last.insert(k, v);
        }
    }
    c.execute("DELETE FROM entities WHERE origin = 'file'", [])
        .map_err(engine)?;
    for e in entities {
        let key = entity_key(e)?;
        let cached: Option<String> = c
            .query_row(
                "SELECT body FROM entities WHERE name_key = ?1 AND app = ?2 AND kind = ?3
                 AND ids_key = ?4",
                params![key.0, key.1, key.2, key.3],
                |r| r.get(0),
            )
            .optional()
            .map_err(engine)?;
        let cached_last = cached
            .as_deref()
            .map(from_json::<Entity>)
            .transpose()?
            .and_then(|e| e.last_used);
        let mut e = e.clone();
        e.name = e.name.trim().to_owned();
        e.last_used = last.get(&key).cloned().flatten().max(cached_last);
        c.execute(
            "INSERT INTO entities (name_key, app, kind, ids_key, last_used, body, origin)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'file')
             ON CONFLICT (name_key, app, kind, ids_key) DO UPDATE
             SET last_used = excluded.last_used, body = excluded.body, origin = 'file'",
            params![key.0, key.1, key.2, key.3, e.last_used, to_json(&e)?],
        )
        .map_err(engine)?;
    }
    Ok(())
}

/// Lowercase, with runs of whitespace made one space.
pub(crate) fn norm(s: &str) -> String {
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// The phrasings of a generated "open X" routine, in trigger order: each
/// is followed by every spoken name of the app. The generated open also
/// has every name alone ("slack"), after these.
pub const OPEN_PHRASINGS: &[&str] = &[
    "open",
    "launch",
    "start",
    "switch to",
    "go to",
    "go back to",
    "back to",
    "show",
    "bring up",
    "focus",
];

/// Spoken names of an app that its name does not give, as (bundle id
/// lowercased, name): each is added to the app's names when that app is
/// installed and no installed app has the name already.
const APP_ALIASES: &[(&str, &str)] = &[
    ("com.apple.music", "itunes"),
    ("com.apple.notes", "apple notes"),
    ("com.apple.ical", "apple calendar"),
    ("com.apple.mail", "apple mail"),
    ("com.apple.music", "apple music"),
    ("com.apple.reminders", "apple reminders"),
];

/// How long a generated quit step waits for the app to exit, in
/// milliseconds. The executor's launch timeout lives in reflex-act, which
/// this crate does not depend on.
pub const QUIT_TIMEOUT_MS: u64 = 5_000;

/// Which generated routine: open or quit an installed app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AppVerb {
    Open,
    Quit,
}

/// Apps never given a generated quit routine: Reflex itself, the Finder
/// and system UI agents (quitting them breaks the session or relaunches
/// them), and the fixture app, which keeps its own `fixture.quit`.
pub const NO_GENERATED_QUIT: [&str; 11] = [
    "dev.reflex.app",
    "dev.reflex.fixture",
    "com.apple.finder",
    "com.apple.loginwindow",
    "com.apple.systemuiserver",
    "com.apple.dock",
    "com.apple.controlcenter",
    "com.apple.notificationcenterui",
    "com.apple.spotlight",
    "com.apple.windowmanager",
    "com.apple.securityagent",
];

impl AppVerb {
    /// The verb, the routine id prefix, and the trigger verbs.
    fn verb(self) -> &'static str {
        match self {
            AppVerb::Open => "open",
            AppVerb::Quit => "quit",
        }
    }
    fn trigger_verbs(self) -> &'static [&'static str] {
        match self {
            AppVerb::Open => OPEN_PHRASINGS,
            AppVerb::Quit => &["quit", "close", "exit"],
        }
    }
    /// Phrasings of the other verb that must never match this routine:
    /// every quit phrasing for open; for quit, the open phrasings closest
    /// to it ("go to x" is never quit).
    fn negative_verbs(self) -> &'static [&'static str] {
        match self {
            AppVerb::Open => &["quit", "close", "exit"],
            AppVerb::Quit => &["open", "launch", "switch to", "go to"],
        }
    }
    /// Triggers of the opposite routine.
    fn opposite_verbs(self) -> &'static [&'static str] {
        match self {
            AppVerb::Open => &["quit", "close"],
            AppVerb::Quit => &["open"],
        }
    }
    fn step(self, bundle: &str) -> StepAction {
        match self {
            AppVerb::Open => StepAction::Launch(bundle.to_owned()),
            AppVerb::Quit => StepAction::Quit(bundle.to_owned()),
        }
    }
    /// The goal and check: in front for open, not running for quit.
    fn goal(self, bundle: &str) -> String {
        match self {
            AppVerb::Open => format!("frontmost({bundle:?})"),
            AppVerb::Quit => format!("!running({bundle:?})"),
        }
    }
    /// The bundle id a hand-written step opens or quits, lowercased.
    fn target(self, action: &StepAction) -> Option<String> {
        match (self, action) {
            (AppVerb::Open, StepAction::Launch(b)) | (AppVerb::Quit, StepAction::Quit(b)) => {
                Some(b.to_lowercase())
            }
            _ => None,
        }
    }
    /// The declared risk of the step: none. A quit is a graceful
    /// terminate, so the app itself asks about unsaved work; a generated
    /// quit said as written runs without the gate's confirmation. A fuzzy
    /// or misheard match still asks through the matcher's own confirm.
    fn risk(self) -> Option<&'static str> {
        match self {
            AppVerb::Open | AppVerb::Quit => None,
        }
    }
    /// True when an active hand-written routine of the same verb for the
    /// app suppresses the generated one whole (quit). An open is only kept
    /// off the hand-written routines' triggers and the app's negatives. A
    /// quit is kept off the active hand-written triggers only: a shadow
    /// routine never answers, so a shadow quit (`slack.quit`) leaves the
    /// generated quit whole, and another routine's negatives ("quit slack"
    /// of `slack.open`) only keep that routine off the phrase.
    fn suppressed_by_hand_written(self) -> bool {
        matches!(self, AppVerb::Quit)
    }
    fn excluded(self, bundle_key: &str) -> bool {
        match self {
            AppVerb::Open => false,
            AppVerb::Quit => NO_GENERATED_QUIT.contains(&bundle_key),
        }
    }
}

/// One "open X" routine per installed app. Each launches the app by bundle
/// id:
///
/// - id `open.<bundle id, lowercased>`, verb `open`, `active`, source
///   `app_map`, `valid_for` the bundle id;
/// - triggers each of [`OPEN_PHRASINGS`] with `x`, then `x` alone, for
///   every spoken name `x` of the app (display name lowercased, short
///   names, and an alias such as "itunes" for Music); negatives `quit x`, `close x`, `exit x`; opposites
///   `quit x`, `close x`;
/// - goal and check `frontmost("<bundle id>")`.
///
/// Hand-written routines win trigger by trigger: a trigger that any
/// hand-written routine (or an earlier app of the list) already has, or
/// that is a negative of one of the app's hand-written routines, is
/// dropped, and an app left with no trigger is left out. A hand-written
/// open routine does not suppress the generated one: "open calendar" stays
/// `calendar.open`'s and `open.com.apple.ical` keeps "go to calendar" and
/// the other phrasings (it is the same launch step, so it runs even when
/// the hand-written one is shadow). An app is left out when the id
/// `open.<bundle id>` is taken. Apps are taken in list order, once per bundle id; a name or bundle
/// id that cannot be a trigger or an id (empty, braces, whitespace in the
/// bundle id) is left out.
pub fn open_routines(apps: &[InstalledApp], handwritten: &[Routine]) -> Vec<Routine> {
    let templates = crate::phrases::app_templates(&crate::phrases::embedded_phrases());
    app_routines(AppVerb::Open, apps, handwritten, &templates)
}

/// One "quit X" routine per installed app, built by the same generator as
/// [`open_routines`], except for the apps in [`NO_GENERATED_QUIT`]. Only
/// active hand-written routines take precedence: an active routine
/// without slots that quits the bundle id suppresses the generated quit
/// whole, and a trigger of an active routine is dropped. A shadow quit
/// (which never answers) and the negatives of other routines change
/// nothing, so every such app keeps one active routine answering
/// "quit x", "close x" and "exit x". A taken id still wins.
///
/// - id `quit.<bundle id, lowercased>`, verb `quit`, `active`, source
///   `app_map`, not reversible, and the step declares no risk: the quit is
///   a graceful terminate, so the app itself asks about unsaved work, and
///   the gate does not confirm it (a fuzzy or misheard match still asks
///   through the matcher's own confirm). The hand-written quits are not
///   changed;
/// - triggers `quit x`, `close x`, `exit x`; negatives `open x`, `launch x`;
///   opposite `open x`;
/// - one `quit: <bundle id>` step with a [`QUIT_TIMEOUT_MS`] timeout;
///   goal and check `!running("<bundle id>")`.
pub fn quit_routines(apps: &[InstalledApp], handwritten: &[Routine]) -> Vec<Routine> {
    app_routines(AppVerb::Quit, apps, handwritten, &[])
}

/// The generated open routine of one app, as [`open_routines`] makes it,
/// for a caller that found the app on demand and runs it through the
/// normal routine (same checks, same gate). `None` when the generator
/// makes none: its name or bundle id cannot be used, the id is taken, or
/// every trigger is taken. An app with a hand-written open routine still
/// gets one, holding the phrasings the hand-written routine does not have.
pub fn open_routine_for(app: &InstalledApp, handwritten: &[Routine]) -> Option<Routine> {
    open_routines(std::slice::from_ref(app), handwritten)
        .into_iter()
        .next()
}

/// The negatives of the hand-written routines of one app (by lowercased
/// bundle id), normalized: routines with a step that launches or quits the
/// bundle, and routines that share their `valid_for` app, or whose
/// `valid_for` app is the bundle id itself.
fn app_negatives(handwritten: &[Routine], bundle_key: &str) -> HashSet<String> {
    let targets_bundle = |r: &Routine| {
        r.routes.iter().flat_map(Route::steps).any(|s| {
            [AppVerb::Open, AppVerb::Quit]
                .iter()
                .any(|k| k.target(&s.action).as_deref() == Some(bundle_key))
        })
    };
    let mut app_ids: HashSet<String> = HashSet::from([bundle_key.to_owned()]);
    for r in handwritten.iter().filter(|r| targets_bundle(r)) {
        if let Some(v) = &r.valid_for {
            app_ids.insert(v.app.as_str().to_lowercase());
        }
    }
    handwritten
        .iter()
        .filter(|r| {
            targets_bundle(r)
                || r.valid_for
                    .as_ref()
                    .is_some_and(|v| app_ids.contains(&v.app.as_str().to_lowercase()))
        })
        .flat_map(|r| r.negatives.iter().map(|n| norm(n)))
        .collect()
}

/// The generator behind [`open_routines`] and [`quit_routines`].
///
/// `app_templates` (open only) are the bundled `open.{app}` phrases: each
/// is added after the phrasings once per name, `{app}` replaced by it.
fn app_routines(
    kind: AppVerb,
    apps: &[InstalledApp],
    handwritten: &[Routine],
    app_templates: &[String],
) -> Vec<Routine> {
    let answers = |r: &&Routine| !kind.suppressed_by_hand_written() || r.status == Status::Active;
    let mut triggers: HashSet<String> = handwritten
        .iter()
        .filter(answers)
        .flat_map(|r| r.triggers.iter().map(|t| norm(t)))
        .collect();
    let ids: HashSet<&RoutineId> = handwritten.iter().map(|r| &r.id).collect();
    let covered: HashSet<String> = handwritten
        .iter()
        .filter(answers)
        .filter(|r| r.slots.is_empty())
        .flat_map(|r| r.routes.iter().flat_map(Route::steps))
        .filter_map(|s| kind.target(&s.action))
        .collect();
    let names = app_name_variants(apps);
    let mut done: BTreeSet<String> = BTreeSet::new();
    let mut out = Vec::new();
    for app in apps {
        let bundle = app.bundle_id.trim();
        let key = bundle.to_lowercase();
        let Some(variants) = names.variants.get(&key).filter(|v| !v.is_empty()) else {
            continue;
        };
        // An active hand-written quit suppresses the generated quit whole; a
        // hand-written open only takes its own triggers (below).
        let suppressed = kind.suppressed_by_hand_written() && covered.contains(&key);
        if kind.excluded(&key) || suppressed || !done.insert(key.clone()) {
            continue;
        }
        let id = RoutineId::from(format!("{}.{key}", kind.verb()));
        if ids.contains(&id) {
            continue;
        }
        // Every verb with every name variant, the full name first.
        let phrase = |verbs: &[&str], names: &[String]| -> Vec<String> {
            names
                .iter()
                .flat_map(|name| verbs.iter().map(move |verb| format!("{verb} {name}")))
                .collect()
        };
        // An open also leaves out the negatives of the app's hand-written
        // routines: what they say must not open the app, it does not.
        let refused: HashSet<String> = if kind.suppressed_by_hand_written() {
            HashSet::new()
        } else {
            app_negatives(handwritten, &key)
        };
        let from_templates = app_templates.iter().flat_map(|t| {
            variants
                .iter()
                .map(move |name| t.replace(crate::phrases::APP_PLACEHOLDER, name))
        });
        // An open also answers to every name alone.
        let bare: &[String] = match kind {
            AppVerb::Open => variants,
            AppVerb::Quit => &[],
        };
        let mut fresh: Vec<String> = Vec::new();
        for t in phrase(kind.trigger_verbs(), variants)
            .into_iter()
            .chain(bare.iter().cloned())
            .chain(from_templates)
        {
            if !triggers.contains(&t) && !refused.contains(&t) && !fresh.contains(&t) {
                fresh.push(t);
            }
        }
        if fresh.is_empty() {
            continue;
        }
        triggers.extend(fresh.iter().cloned());
        let goal = kind.goal(bundle);
        let mut step = Step::new(kind.step(bundle));
        if let Some(risk) = kind.risk() {
            step = step.with_risk(risk);
        }
        step.expect = Some(goal.clone());
        // "Not running" is false for an app in the background too, so the
        // goal never skips a quit that is needed; the app gets time to exit.
        if kind == AppVerb::Quit {
            step.timeout_ms = Some(QUIT_TIMEOUT_MS);
        }
        let goal = Some(goal);
        out.push(Routine {
            id,
            triggers: fresh,
            negatives: phrase(kind.negative_verbs(), variants),
            // Opposites name the app by its full name only.
            opposites: phrase(kind.opposite_verbs(), &variants[..1]),
            slots: BTreeMap::new(),
            goal,
            verb: Some(kind.verb().to_owned()),
            // A quit cannot be undone, risk or not. Validation refuses a
            // reversible routine with a risky step.
            reversible: kind == AppVerb::Open && kind.risk().is_none(),
            routes: vec![Route::Ui { steps: vec![step] }],
            stats: Default::default(),
            valid_for: Some(ValidFor {
                app: AppId::from(bundle.to_owned()),
                versions: None,
            }),
            source: Source::AppMap,
            status: Status::Active,
            thresholds: Thresholds::default(),
            promotion: Default::default(),
        });
    }
    out
}
