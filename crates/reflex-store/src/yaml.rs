//! YAML loading of hand-written app maps and routines.
//!
//! A file holds one of three things:
//!
//! - an app map: a mapping with a top-level `bundle_id` key,
//! - a single routine: any other mapping,
//! - a list of routines: a sequence.
//!
//! One document per file. Parsing and validation need no database:
//! [`parse_yaml`], [`apply_trust`], [`check_doc`] and
//! [`parse_yaml_file_with_trust`].
//!
//! YAML files are untrusted input. The trust fields of a routine (`source`,
//! `status`, `stats`, `promotion`) are never read from the file: they come
//! from the import channel, given as a [`Trust`] (decision D21). An external
//! file can never widen what Reflex may do: see [`apply_trust`].

use crate::sqlite::{engine, SqliteStore};
use reflex_types::{
    AppId, AppMap, KeyChord, Predicate, Promotion, Route, Routine, RoutineId, Source, Stats,
    Status, Step, StepAction, StoreError,
};
use serde_yaml_ng::Value;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::io::Read;
use std::path::{Path, PathBuf};

/// The largest YAML file read, in bytes (1 MiB). Larger files are refused
/// without being read past this limit.
pub const MAX_FILE_BYTES: u64 = 1024 * 1024;

/// The most YAML files one [`SqliteStore::load_dir_with_trust`] call reads.
/// Past this the walk stops and the report says so.
pub const MAX_FILES: usize = 10_000;

/// Where a YAML file comes from, which decides how far it is believed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Trust {
    /// Shipped with Reflex, in this repository's `maps/` directory. Its
    /// routines get `source: app_map` and keep the `status` written in the
    /// file. A bundled map is stored as it is written.
    Bundled,
    /// Anything else. Its routines get `source: community` and
    /// `status: shadow`, and lose every route that needs approval (a direct
    /// call or a URL). An external map loses its URL schemes, plan backend
    /// and link templates, and can never replace a bundled map.
    #[default]
    External,
    /// The user's own folder (`~/Library/Application Support/Reflex/routes`,
    /// decision D30): he writes those files himself, so they are believed
    /// like a bundled map (`source: app_map`, `status` as written, links and
    /// calls kept) but stored with their own provenance, `user`. A user
    /// routine file may override a bundled routine of the same id, and a
    /// user map the bundled map of the same app; the start-up load reports
    /// each override. Files are still validated.
    User,
}

impl Trust {
    /// The provenance text stored with an app map.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Trust::Bundled => "bundled",
            Trust::External => "external",
            Trust::User => "user",
        }
    }

    /// Reads a stored provenance. Anything unknown is external.
    pub(crate) fn from_stored(text: &str) -> Trust {
        match text {
            "bundled" => Trust::Bundled,
            "user" => Trust::User,
            _ => Trust::External,
        }
    }
}

/// Something [`apply_trust`] changed or dropped, so an import is explainable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustNote {
    /// The routine concerned, when the change is inside one.
    pub routine: Option<RoutineId>,
    /// What was changed or dropped, and why.
    pub message: String,
}

impl TrustNote {
    pub(crate) fn into_issue(self, file: &Path) -> FileIssue {
        FileIssue {
            file: file.to_owned(),
            routine: self.routine,
            message: self.message,
        }
    }
}

/// What in a route needs the user's approval before an imported routine may
/// use it: a direct call or a URL. `None` when the route is UI only.
fn needs_approval(route: &Route) -> Option<String> {
    fn step(s: &Step) -> Option<String> {
        match &s.action {
            StepAction::Call { name, .. } => Some(format!("call {name}")),
            StepAction::Open(url) => Some(format!("URL {url}")),
            _ => None,
        }
    }
    match route {
        Route::Api { call, .. } => Some(format!("call {call}")),
        Route::Link { open, .. } => Some(format!("URL {open}")),
        Route::Ui { steps } => steps.iter().find_map(step),
    }
}

/// Applies the trust rules to one routine.
fn trust_routine(r: &mut Routine, trust: Trust, notes: &mut Vec<TrustNote>) {
    let id = r.id.clone();
    let mut note = |message: String| {
        notes.push(TrustNote {
            routine: Some(id.clone()),
            message,
        })
    };
    r.stats = Stats::default();
    r.promotion = Promotion::default();
    match trust {
        Trust::Bundled | Trust::User => r.source = Source::AppMap,
        Trust::External => {
            r.source = Source::Community;
            if r.status != Status::Shadow {
                note(format!(
                    "status {:?} ignored: an external routine starts in shadow",
                    r.status
                ));
                r.status = Status::Shadow;
            }
            let routes = std::mem::take(&mut r.routes);
            for route in routes {
                match needs_approval(&route) {
                    Some(what) => note(format!(
                        "route via {:?} dropped: it uses {what}, which an external file cannot \
                         grant",
                        route.rung()
                    )),
                    None => r.routes.push(route),
                }
            }
        }
    }
}

/// Applies the trust rules to an app map and its routines.
pub(crate) fn trust_map(map: &mut AppMap, trust: Trust) -> Vec<TrustNote> {
    let mut notes = Vec::new();
    if trust == Trust::External {
        let mut note = |message: String| {
            notes.push(TrustNote {
                routine: None,
                message,
            })
        };
        if !map.url_schemes.is_empty() {
            note(format!(
                "url_schemes {:?} ignored: an external map cannot add URL schemes",
                map.url_schemes
            ));
            map.url_schemes.clear();
        }
        if let Some(backend) = map.plan_backend.take() {
            note(format!(
                "plan_backend {backend:?} ignored: an external map cannot choose the tier 3 \
                 backend"
            ));
        }
        for link in std::mem::take(&mut map.links) {
            note(format!(
                "link {} ({}) dropped: link templates from an external map need the user's \
                 approval",
                link.name, link.url
            ));
        }
    }
    for r in &mut map.routines {
        trust_routine(r, trust, &mut notes);
    }
    notes
}

/// Overrides every field of `doc` that a file must not decide for itself,
/// and returns what was changed or dropped.
///
/// Whatever the trust, every routine gets default `stats` and `promotion`;
/// the `source` a file declares is never kept.
///
/// - [`Trust::Bundled`] and [`Trust::User`]: routines get `source = AppMap`
///   and keep their status. Nothing else changes.
/// - [`Trust::External`], in a map file or a routine file alike: routines
///   get `source = Community` and `status = Shadow`, and every route that
///   uses a direct call or opens a URL is dropped, since those need the
///   user's approval and the store has no way to hold an item pending. An
///   external map also loses its `url_schemes`, `plan_backend` and `links`.
///   Risk labels, landmarks, states and UI routes are kept: they cannot
///   widen what Reflex may do, and every step is still checked.
///
/// The function is idempotent.
pub fn apply_trust(doc: &mut YamlDoc, trust: Trust) -> Vec<TrustNote> {
    match doc {
        YamlDoc::Map(map) => trust_map(map, trust),
        YamlDoc::Routines(rs) => {
            let mut notes = Vec::new();
            for r in rs {
                trust_routine(r, trust, &mut notes);
            }
            notes
        }
    }
}

/// What a YAML file holds.
#[derive(Debug, Clone, PartialEq)]
pub enum YamlDoc {
    /// An app map, with its routines inside.
    Map(Box<AppMap>),
    /// One or more routines.
    Routines(Vec<Routine>),
}

impl YamlDoc {
    /// Every routine in the document.
    pub(crate) fn routines(&self) -> &[Routine] {
        match self {
            YamlDoc::Map(map) => &map.routines,
            YamlDoc::Routines(rs) => rs,
        }
    }
}

/// A problem with one file, or with one routine in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileIssue {
    /// The file.
    pub file: PathBuf,
    /// The routine concerned, when the problem is inside one.
    pub routine: Option<RoutineId>,
    /// What is wrong.
    pub message: String,
}

impl FileIssue {
    pub(crate) fn new(file: &Path, message: String) -> Self {
        FileIssue {
            file: file.to_owned(),
            routine: None,
            message,
        }
    }
}

impl fmt::Display for FileIssue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.routine {
            Some(id) => write!(f, "{}: routine {id}: {}", self.file.display(), self.message),
            None => write!(f, "{}: {}", self.file.display(), self.message),
        }
    }
}

/// A file that parsed and passed validation.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedFile {
    /// The file.
    pub path: PathBuf,
    /// Its content, after [`apply_trust`].
    pub doc: YamlDoc,
    /// Non-fatal issues, and what the trust rules changed or dropped.
    pub warnings: Vec<FileIssue>,
}

/// The outcome of [`SqliteStore::load_dir`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LoadReport {
    /// Files that were loaded, in load order.
    pub files: Vec<PathBuf>,
    /// App maps stored, by app.
    pub maps: Vec<AppId>,
    /// Routines stored in the routine table, from routine and list files.
    /// Routines inside maps are not listed here: they stay in their map.
    pub routines: Vec<RoutineId>,
    /// Non-fatal issues of loaded files, what the trust rules changed or
    /// dropped, and entries that were skipped (symbolic links).
    pub warnings: Vec<FileIssue>,
    /// Files that were not loaded, and why. A file with any error is not
    /// loaded at all.
    pub errors: Vec<FileIssue>,
}

impl LoadReport {
    /// True when every file loaded.
    pub fn is_ok(&self) -> bool {
        self.errors.is_empty()
    }
}

/// Parses one YAML document into a map or routines, exactly as written. No
/// validation beyond the shape of the types, and no [`apply_trust`].
pub fn parse_yaml(text: &str) -> Result<YamlDoc, String> {
    let value: Value = serde_yaml_ng::from_str(text).map_err(|e| e.to_string())?;
    // Parse the typed form from the text again, so errors keep their line
    // and column.
    match value {
        Value::Mapping(m) if m.contains_key("bundle_id") => serde_yaml_ng::from_str::<AppMap>(text)
            .map(|m| YamlDoc::Map(Box::new(m)))
            .map_err(|e| format!("app map: {e}")),
        Value::Mapping(_) => serde_yaml_ng::from_str::<Routine>(text)
            .map(|r| YamlDoc::Routines(vec![r]))
            .map_err(|e| format!("routine: {e}")),
        Value::Sequence(_) => serde_yaml_ng::from_str::<Vec<Routine>>(text)
            .map(YamlDoc::Routines)
            .map_err(|e| format!("routine list: {e}")),
        Value::Null => Err("empty document".into()),
        _ => Err("expected an app map, a routine or a list of routines".into()),
    }
}

/// Validates a parsed document. Returns `(warnings, errors)`.
///
/// Every routine is checked with [`Routine::validate`], and duplicate ids in
/// one file are an error. For a map, the `app` and `bundle_id` must not be
/// empty, every landmark shortcut must parse as a key chord, and every state
/// `detect` must parse as a predicate.
pub fn check_doc(path: &Path, doc: &YamlDoc) -> (Vec<FileIssue>, Vec<FileIssue>) {
    let issue = |routine: Option<&RoutineId>, message: String| FileIssue {
        file: path.to_owned(),
        routine: routine.cloned(),
        message,
    };
    let mut warnings = Vec::new();
    let mut errors = Vec::new();

    if let YamlDoc::Map(map) = doc {
        if map.app.as_str().trim().is_empty() {
            errors.push(issue(None, "app is empty".into()));
        }
        if map.bundle_id.trim().is_empty() {
            errors.push(issue(None, "bundle_id is empty".into()));
        }
        for lm in &map.landmarks {
            if let Some(chord) = &lm.shortcut {
                if let Err(e) = chord.parse::<KeyChord>() {
                    errors.push(issue(None, format!("landmark {}: shortcut: {e}", lm.name)));
                }
            }
        }
        for st in &map.states {
            if let Err(e) = st.detect.parse::<Predicate>() {
                errors.push(issue(None, format!("state {}: detect: {e}", st.name)));
            }
        }
    }

    let mut seen = HashSet::new();
    for r in doc.routines() {
        if !seen.insert(&r.id) {
            errors.push(issue(Some(&r.id), "duplicate routine id in file".into()));
        }
        for i in r.validate() {
            if i.fatal {
                errors.push(issue(Some(&r.id), i.message));
            } else {
                warnings.push(issue(Some(&r.id), i.message));
            }
        }
    }
    (warnings, errors)
}

/// Reads a regular file of at most [`MAX_FILE_BYTES`], refusing symbolic
/// links, files that change between the check and the read, and (on Unix)
/// files with other hard links, so a read cannot leave the directory it was
/// pointed at.
pub(crate) fn read_limited(path: &Path) -> Result<String, String> {
    let meta = std::fs::symlink_metadata(path).map_err(|e| format!("cannot read: {e}"))?;
    if meta.file_type().is_symlink() {
        return Err("is a symbolic link; links are never followed".into());
    }
    if !meta.is_file() {
        return Err("is not a regular file".into());
    }
    if meta.len() > MAX_FILE_BYTES {
        return Err(format!(
            "is {} bytes, over the {MAX_FILE_BYTES} byte limit",
            meta.len()
        ));
    }
    let file = std::fs::File::open(path).map_err(|e| format!("cannot read: {e}"))?;
    let opened = file.metadata().map_err(|e| format!("cannot read: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if (opened.dev(), opened.ino()) != (meta.dev(), meta.ino()) {
            return Err("changed while being opened".into());
        }
        if opened.nlink() > 1 {
            return Err("has other hard links; it may live outside the directory".into());
        }
    }
    #[cfg(not(unix))]
    let _ = opened;
    let mut bytes = Vec::new();
    file.take(MAX_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("cannot read: {e}"))?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(format!("grew past the {MAX_FILE_BYTES} byte limit"));
    }
    String::from_utf8(bytes).map_err(|e| format!("not UTF-8: {e}"))
}

/// [`parse_yaml_file_with_trust`] with [`Trust::External`].
pub fn parse_yaml_file(path: &Path) -> Result<ParsedFile, Vec<FileIssue>> {
    parse_yaml_file_with_trust(path, Trust::External)
}

/// Reads and parses one file, applies [`apply_trust`], then validates the
/// result with [`check_doc`]. Any error rejects the whole file.
///
/// The file must be a regular file of at most [`MAX_FILE_BYTES`]; a symbolic
/// link is refused. Validation runs after the trust overrides, so it checks
/// what would be stored: an external routine left with no route is
/// rejected. What the trust rules changed or dropped is in the warnings.
pub fn parse_yaml_file_with_trust(path: &Path, trust: Trust) -> Result<ParsedFile, Vec<FileIssue>> {
    let text = read_limited(path).map_err(|m| vec![FileIssue::new(path, m)])?;
    parse_text_with_trust(path, &text, trust)
}

/// [`parse_yaml_file_with_trust`] on text already read; `path` only names it
/// in issues.
pub(crate) fn parse_text_with_trust(
    path: &Path,
    text: &str,
    trust: Trust,
) -> Result<ParsedFile, Vec<FileIssue>> {
    let mut doc = parse_yaml(text).map_err(|m| vec![FileIssue::new(path, m)])?;
    let notes = apply_trust(&mut doc, trust);
    let (warnings, errors) = check_doc(path, &doc);
    if errors.is_empty() {
        let mut all: Vec<FileIssue> = notes.into_iter().map(|n| n.into_issue(path)).collect();
        all.extend(warnings);
        Ok(ParsedFile {
            path: path.to_owned(),
            doc,
            warnings: all,
        })
    } else {
        Err(errors)
    }
}

fn is_yaml(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("yaml") || e.eq_ignore_ascii_case("yml"))
}

/// What the directory walk found.
#[derive(Default)]
pub(crate) struct Walk {
    pub(crate) files: Vec<PathBuf>,
    pub(crate) warnings: Vec<FileIssue>,
    pub(crate) errors: Vec<FileIssue>,
}

/// Collects YAML files under `dir`, sorted, recursing into subdirectories.
/// Symbolic links are never followed, to a file or a directory: a link to a
/// directory or a YAML file is reported as a warning and skipped.
pub(crate) fn collect(dir: &Path, walk: &mut Walk) {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) => {
            walk.errors
                .push(FileIssue::new(dir, format!("cannot read directory: {e}")));
            return;
        }
    };
    let mut paths: Vec<(PathBuf, Option<std::fs::FileType>)> = entries
        .filter_map(Result::ok)
        .map(|e| (e.path(), e.file_type().ok()))
        .collect();
    paths.sort_by(|a, b| a.0.cmp(&b.0));
    for (path, kind) in paths {
        let Some(kind) = kind else { continue };
        if kind.is_symlink() {
            let target_is_dir = std::fs::metadata(&path).is_ok_and(|m| m.is_dir());
            if target_is_dir || is_yaml(&path) {
                walk.warnings.push(FileIssue::new(
                    &path,
                    "symbolic link skipped: links are never followed".into(),
                ));
            }
        } else if kind.is_dir() {
            collect(&path, walk);
        } else if kind.is_file() && is_yaml(&path) {
            if walk.files.len() >= MAX_FILES {
                walk.errors.push(FileIssue::new(
                    &path,
                    format!("not read: the limit of {MAX_FILES} files was reached"),
                ));
                return;
            }
            walk.files.push(path);
        }
    }
}

impl SqliteStore {
    /// [`SqliteStore::load_dir_with_trust`] with [`Trust::External`], the
    /// safe default.
    pub fn load_dir(&self, dir: &Path) -> Result<LoadReport, StoreError> {
        self.load_dir_with_trust(dir, Trust::External)
    }

    /// Loads every `*.yaml` and `*.yml` file under `dir`, recursively, in
    /// path order.
    ///
    /// Maps go to the app map table (see
    /// [`SqliteStore::put_app_map_with_trust`]), routine and list files to
    /// the routine table (see [`SqliteStore::put_imported_routines`]). A file
    /// with any fatal issue is not loaded at all and is listed in
    /// [`LoadReport::errors`]; the other files still load. Fails only when
    /// `dir` itself cannot be read.
    ///
    /// Every file goes through [`parse_yaml_file_with_trust`] with `trust`.
    /// Symbolic links are never followed, files over [`MAX_FILE_BYTES`] are
    /// refused, and at most [`MAX_FILES`] files are read. A routine id that
    /// an earlier file of the same load already brought is an error for the
    /// later file, which is not loaded: the first file in path order wins and
    /// nothing is silently replaced. Use [`Trust::Bundled`] only for the
    /// `maps/` directory shipped with Reflex; with it, `phrases.yaml` (the
    /// bundled phrase file, see [`parse_phrase_file`](crate::parse_phrase_file))
    /// is not read as a map.
    pub fn load_dir_with_trust(&self, dir: &Path, trust: Trust) -> Result<LoadReport, StoreError> {
        if !dir.is_dir() {
            return Err(StoreError::NotFound(format!("directory {}", dir.display())));
        }
        std::fs::read_dir(dir).map_err(|e| engine(format!("{}: {e}", dir.display())))?;

        let mut walk = Walk::default();
        collect(dir, &mut walk);
        if trust == Trust::Bundled {
            // The bundled phrase file sits with the maps and is not one.
            walk.files
                .retain(|p| p.file_name().and_then(|n| n.to_str()) != Some("phrases.yaml"));
        }
        let mut report = LoadReport {
            warnings: walk.warnings,
            errors: walk.errors,
            ..LoadReport::default()
        };
        let mut loaded: HashMap<RoutineId, PathBuf> = HashMap::new();

        for path in walk.files {
            let parsed = match parse_yaml_file_with_trust(&path, trust) {
                Ok(p) => p,
                Err(errs) => {
                    report.errors.extend(errs);
                    continue;
                }
            };
            let clashes: Vec<FileIssue> = parsed
                .doc
                .routines()
                .iter()
                .filter_map(|r| {
                    loaded.get(&r.id).map(|first| FileIssue {
                        file: path.clone(),
                        routine: Some(r.id.clone()),
                        message: format!(
                            "duplicate routine id: already loaded from {}",
                            first.display()
                        ),
                    })
                })
                .collect();
            if !clashes.is_empty() {
                report.errors.extend(clashes);
                continue;
            }
            let stored = match &parsed.doc {
                YamlDoc::Map(map) => self
                    .put_app_map_with_trust(map, trust)
                    .inspect(|_| report.maps.push(map.app.clone())),
                YamlDoc::Routines(rs) => self.put_imported_routines(rs, trust).map(|()| {
                    report.routines.extend(rs.iter().map(|r| r.id.clone()));
                    Vec::new()
                }),
            };
            match stored {
                Ok(notes) => {
                    for r in parsed.doc.routines() {
                        loaded.insert(r.id.clone(), path.clone());
                    }
                    report.warnings.extend(parsed.warnings);
                    report
                        .warnings
                        .extend(notes.into_iter().map(|n| n.into_issue(&path)));
                    report.files.push(path);
                }
                Err(e) => report.errors.push(FileIssue::new(&path, e.to_string())),
            }
        }
        Ok(report)
    }
}
